use super::*;

pub(super) fn build_shell(settings: Option<&SettingsFile>) -> Result<ShellConfig, ConfigError> {
    let Some(shell) = settings.and_then(|settings| settings.shell.as_ref()) else {
        return Ok(ShellConfig::default());
    };
    let Some(program) = shell.program.as_deref() else {
        return Err(ConfigError {
            message: "settings.shell.program is required".to_string(),
        });
    };
    if program.trim().is_empty() {
        return Err(ConfigError {
            message: "settings.shell.program must not be empty".to_string(),
        });
    }
    let args = shell.args.clone().unwrap_or_else(|| vec!["-c".to_string()]);
    if args.is_empty() {
        return Err(ConfigError {
            message: "settings.shell.args must contain the arguments needed to evaluate a shell expression".to_string(),
        });
    }
    Ok(ShellConfig {
        program: std::ffi::OsString::from(program),
        args: args.into_iter().map(std::ffi::OsString::from).collect(),
    })
}

fn build_restart(
    process_name: &str,
    file: Option<&RestartFile>,
) -> Result<RestartConfig, ConfigError> {
    let defaults = RestartConfig::default();
    let policy = match file.and_then(|file| file.policy.as_deref()) {
        None => defaults.policy,
        Some(value) => RestartPolicy::from_label(value).ok_or_else(|| ConfigError {
            message: format!(
                "Process '{process_name}': restart.policy must be 'never', 'on_failure', or 'always', got '{value}'"
            ),
        })?,
    };
    let backoff = match file.and_then(|file| file.backoff.as_deref()) {
        Some(value) => {
            let duration = readiness::parse_duration(value).map_err(|detail| ConfigError {
                message: format!("Process '{process_name}': restart.backoff: {detail}"),
            })?;
            if duration.is_zero() {
                return Err(ConfigError {
                    message: format!(
                        "Process '{process_name}': restart.backoff must be greater than zero"
                    ),
                });
            }
            duration
        }
        None => defaults.backoff,
    };
    let max_restarts = file
        .and_then(|file| file.max_restarts)
        .unwrap_or(defaults.max_restarts);
    let on_unhealthy = file
        .and_then(|file| file.on_unhealthy)
        .unwrap_or(defaults.on_unhealthy);
    Ok(RestartConfig {
        policy,
        backoff,
        max_restarts,
        on_unhealthy,
    })
}

pub(super) fn build_success_exit_codes(configured: Option<Vec<i32>>) -> Result<Vec<i32>, String> {
    let codes = configured.unwrap_or_else(|| vec![0]);
    if codes.is_empty() {
        return Err("success_exit_codes must contain at least one exit code".to_string());
    }
    let mut seen = HashSet::with_capacity(codes.len());
    for code in &codes {
        if !(0..=MAX_EXIT_CODE).contains(code) {
            return Err(format!(
                "success_exit_codes values must be unique exit codes from 0 through {MAX_EXIT_CODE}"
            ));
        }
        if !seen.insert(*code) {
            return Err(format!(
                "success_exit_codes values must be unique; {code} is repeated"
            ));
        }
    }
    Ok(codes)
}

pub(super) fn resolve_direct_program(
    command: &mut CommandForm,
    base_dir: &Path,
    context: &str,
) -> Result<(), String> {
    if let CommandForm::Direct { program, .. } = command {
        paths::resolve_program(program, base_dir, context)?;
    }
    Ok(())
}

pub(super) fn build_command_form(
    command: Option<&CommandFile>,
    shell: Option<&str>,
) -> Result<CommandForm, String> {
    match (command, shell) {
        (Some(_), Some(_)) => Err("define exactly one of 'command' or 'shell'".to_string()),
        (Some(CommandFile::Direct(values)), None) => build_direct_command(values),
        (None, Some(text)) if text.trim().is_empty() => {
            Err("shell expression must not be empty".to_string())
        }
        (None, Some(text)) => Ok(CommandForm::Shell {
            text: text.to_string(),
        }),
        (None, None) => Err("define exactly one of 'command' or 'shell'".to_string()),
    }
}

fn build_direct_command(values: &[serde_yaml::Value]) -> Result<CommandForm, String> {
    let Some(program) = values.first().and_then(serde_yaml::Value::as_str) else {
        return Err("command must contain a non-empty program as its first item".to_string());
    };
    let program = nonempty_program(program)?;
    let args = values
        .iter()
        .skip(1)
        .enumerate()
        .map(|(index, value)| {
            value
                .as_str()
                .map(std::ffi::OsString::from)
                .ok_or_else(|| format!("command argument {index} must be a string"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CommandForm::Direct { program, args })
}

fn nonempty_program(program: &str) -> Result<std::ffi::OsString, String> {
    if program.is_empty() {
        return Err("command program must not be empty".to_string());
    }
    Ok(std::ffi::OsString::from(program))
}

fn build_terminal_settings(
    terminal: Option<&TerminalFile>,
) -> Result<(TerminalMode, InputPolicy), String> {
    let (mode, terminal_input) = match terminal {
        None => (None, None),
        Some(TerminalFile::Settings(settings)) => {
            (settings.mode.as_deref(), settings.input.as_deref())
        }
    };
    let terminal_mode = match mode {
        None | Some("pty") => TerminalMode::Pty,
        Some("pipe") => TerminalMode::Pipe,
        Some(other) => {
            return Err(format!(
                "invalid terminal mode '{other}' (use 'pipe' or 'pty')"
            ));
        }
    };
    let input_policy = match terminal_input {
        None if terminal_mode == TerminalMode::Pty => InputPolicy::Focused,
        None | Some("disabled") => InputPolicy::Disabled,
        Some("focused") => InputPolicy::Focused,
        Some(other) => Err(format!(
            "invalid input policy '{other}' (use 'focused' or 'disabled')"
        ))?,
    };
    Ok((terminal_mode, input_policy))
}

pub(super) struct BuiltProcess {
    pub spec: ProcessSpec,
    pub sources: env::FileSources,
}

pub(super) struct ProfiledProcess {
    pub(super) base: BuiltProcess,
    pub(super) profiles: BTreeMap<String, BuiltProcess>,
    pub(super) profile_override: Option<String>,
}

pub(super) fn build_profiled_process(
    name: String,
    process: ProcessFile,
    mut raw: Value,
    base_dir: &Path,
    project_environment: &BTreeMap<String, String>,
) -> Result<ProfiledProcess, ConfigError> {
    const PROFILE_FIELDS: &[&str] = &[
        "command",
        "shell",
        "cwd",
        "env_files",
        "environment",
        "enabled",
        "depends_on",
    ];

    let profile_override = process.profile.clone();
    let patches = process.profiles.clone().unwrap_or_default();
    if raw.is_null() {
        raw = Value::Mapping(serde_yaml::Mapping::new());
    }
    let Some(base_mapping) = raw.as_mapping_mut() else {
        return Err(ConfigError {
            message: format!("Process '{name}' must define a mapping"),
        });
    };
    base_mapping.remove(Value::String("profile".to_string()));
    base_mapping.remove(Value::String("profiles".to_string()));

    let base_file: ProcessFile =
        serde_yaml::from_value(raw.clone()).map_err(|error| ConfigError {
            message: format!("Process '{name}': invalid base definition: {error}"),
        })?;
    let base = build_spec(&base_file, name.clone(), base_dir, project_environment)?;
    let mut profiles = BTreeMap::new();
    for (profile_name, patch) in patches {
        if profile_name == "base" {
            return Err(ConfigError {
                message: format!(
                    "Process '{name}': Process Profile name 'base' is reserved for the base specification"
                ),
            });
        }
        let Some(mapping) = patch.as_mapping() else {
            return Err(ConfigError {
                message: format!(
                    "Process '{name}' profile '{profile_name}' must be a partial mapping"
                ),
            });
        };
        for field in mapping.keys() {
            let Some(field) = field.as_str() else {
                return Err(ConfigError {
                    message: format!(
                        "Process '{name}' profile '{profile_name}' must use string field names"
                    ),
                });
            };
            if !PROFILE_FIELDS.contains(&field) {
                return Err(ConfigError {
                    message: format!(
                        "Process '{name}' profile '{profile_name}' cannot change field '{field}'; Process Profiles can change only command, shell, cwd, env_files, environment, enabled, and depends_on"
                    ),
                });
            }
        }
        let mut environment_check = serde_yaml::Mapping::new();
        environment_check.insert(Value::String(name.clone()), patch.clone());
        self::env::validate_process_overrides(
            &Value::Mapping(environment_check),
            &format!("Process '{name}' profile '{profile_name}'"),
        )?;
        let mut merged = raw.clone();
        merge_process_profile(&mut merged, patch);
        let profile_file: ProcessFile =
            serde_yaml::from_value(merged).map_err(|error| ConfigError {
                message: format!("Process '{name}' profile '{profile_name}': {error}"),
            })?;
        let spec = build_spec(&profile_file, name.clone(), base_dir, project_environment).map_err(
            |error| ConfigError {
                message: format!(
                    "Process '{name}' profile '{profile_name}': {}",
                    error.message
                ),
            },
        )?;
        profiles.insert(profile_name, spec);
    }

    if let Some(profile) = profile_override.as_deref()
        && profile != "base"
        && !profiles.contains_key(profile)
    {
        return Err(ConfigError {
            message: format!(
                "Process '{name}': profile override '{profile}' does not match a named Process Profile"
            ),
        });
    }

    Ok(ProfiledProcess {
        base,
        profiles,
        profile_override,
    })
}

/// Merge one Process Profile. Dependencies form one coherent startup contract,
/// so a profile replaces the complete mapping instead of inheriting entries.
fn merge_process_profile(base: &mut Value, patch: Value) {
    let depends_on = Value::String("depends_on".to_string());
    if patch
        .as_mapping()
        .is_some_and(|mapping| mapping.contains_key(&depends_on))
        && let Some(base_mapping) = base.as_mapping_mut()
    {
        base_mapping.remove(&depends_on);
    }
    merge_yaml(base, patch);
}

fn build_spec(
    process: &ProcessFile,
    name: String,
    base_dir: &Path,
    project_environment: &BTreeMap<String, String>,
) -> Result<BuiltProcess, ConfigError> {
    let fail = |message: String| Err(ConfigError { message });
    let kind = match process.kind.as_deref() {
        None | Some("service") => ProcessKind::Service,
        Some("one-shot") => ProcessKind::OneShot,
        Some(other) => {
            return fail(format!(
                "Process '{name}': invalid kind '{other}' (use 'service' or 'one-shot')"
            ));
        }
    };
    let mut command_form =
        match build_command_form(process.command.as_ref(), process.shell.as_deref()) {
            Ok(command) => command,
            Err(detail) => return fail(format!("Process '{name}': {detail}")),
        };
    if let Err(detail) = resolve_direct_program(&mut command_form, base_dir, "command") {
        return fail(format!("Process '{name}': {detail}"));
    }
    let working_dir = match process.cwd.as_deref() {
        Some(directory) => paths::resolve_directory(base_dir, directory, "working directory")
            .map_err(|detail| ConfigError {
                message: format!("Process '{name}': {detail}"),
            })?,
        None => base_dir.to_path_buf(),
    };
    let (terminal_mode, input_policy) = match build_terminal_settings(process.terminal.as_ref()) {
        Ok(settings) => settings,
        Err(detail) => return fail(format!("Process '{name}': {detail}")),
    };
    let dependencies = match &process.depends_on {
        None => Vec::new(),
        Some(dependencies) => dependencies
            .entries
            .iter()
            .enumerate()
            .map(|(index, (dependency, condition))| {
                build_dependency(&name, index, dependency, condition)
            })
            .collect::<Result<Vec<_>, ConfigError>>()?,
    };
    let readiness = match &process.ready {
        None => None,
        Some(file) => Some(readiness::build_readiness(&name, file, base_dir)?),
    };
    let liveness = match &process.liveness {
        None => None,
        Some(file) => Some(readiness::build_liveness(&name, file, base_dir)?),
    };
    let success_exit_codes = match build_success_exit_codes(process.success_exit_codes.clone()) {
        Ok(codes) => codes,
        Err(detail) => return fail(format!("Process '{name}': {detail}")),
    };
    let restart = build_restart(&name, process.restart.as_ref())?;
    let environment = build_process_environment(process, &name, base_dir, project_environment)?;
    Ok(BuiltProcess {
        sources: environment.sources,
        spec: ProcessSpec {
            after_stop: hooks::build(&name, process.hooks.as_ref(), base_dir)?,
            name,
            kind,
            enabled: Enabled::flag(process.enabled.unwrap_or(true)),
            autostart: Autostart::flag(process.autostart.unwrap_or(true)),
            success_exit_codes,
            restart,
            command: command_form,
            working_dir,
            env: environment.values,
            env_remove: environment.removals,
            terminal_mode,
            input_policy,
            dependencies,
            readiness,
            liveness,
        },
    })
}

/// One canonical `depends_on` entry. The map key is the dependency Process
/// name and its value is the dependency condition.
fn build_dependency(
    process_name: &str,
    index: usize,
    dependency: &str,
    condition: &Option<Value>,
) -> Result<DependencySpec, ConfigError> {
    let condition = condition
        .as_ref()
        .and_then(serde_yaml::Value::as_str)
        .ok_or_else(|| {
        dependency_error(
            process_name,
            index,
            format!(
                "condition for Dependency '{}' must be a string; use 'dependency-name: condition'",
                dependency
            ),
        )
    })?;
    let condition = match condition {
        "started" => DependencyCondition::Started,
        "ready" => DependencyCondition::Ready,
        // Kind honesty is enforced later against the full Process list: a
        // One-shot dependency supports `exited` and
        // `completed_successfully`, a Service dependency supports `ready`.
        "exited" => DependencyCondition::Exited,
        "completed_successfully" => DependencyCondition::CompletedSuccessfully,
        other => {
            return Err(dependency_error(
                process_name,
                index,
                format!(
                    "unsupported condition '{other}' (this Stackhand supports 'started', 'ready', 'exited', and 'completed_successfully')"
                ),
            ));
        }
    };
    Ok(DependencySpec {
        name: dependency.to_string(),
        condition,
    })
}

fn dependency_error(process_name: &str, index: usize, detail: String) -> ConfigError {
    ConfigError {
        message: format!("Process '{process_name}': invalid depends_on entry {index}: {detail}"),
    }
}
