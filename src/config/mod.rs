//! Configuration: one YAML version 1 file becomes one validated
//! [`EffectiveProject`] or a structured error before any Process starts.
//!
//! The resolver validates named Process Profiles and selects one global
//! profile for future Runs before it lowers the Project model.

mod diagnostics;
mod env;
mod explain;
mod file;
mod hooks;
mod inspection;
pub(crate) use inspection::Inspection;
mod paths;
mod profile;
mod readiness;
mod show;

#[cfg(test)]
mod exit_tests;
#[cfg(test)]
mod local_tests;
#[cfg(test)]
mod output_tests;
#[cfg(test)]
mod path_tests;
#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod schema_tests;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde_yaml::Value;

use anyhow::Context;

use self::env::{build_process_environment, load_files, validate_shapes};
use self::file::{
    CommandFile, ConfigFile, GroupCollection, ProcessCollection, ProcessFile, RestartFile,
    SettingsFile, TerminalFile,
};
use self::profile::{apply_local_override, merge_yaml};

use crate::model::{
    Autostart, CommandForm, DependencyCondition, DependencySpec, EffectiveProject, Enabled,
    InputPolicy, OTHER_PROCESS_GROUP, ProcessKind, ProcessSpec, ProjectError, ProjectSettings,
    RestartConfig, RestartPolicy, ShellConfig, TerminalMode,
};

const MAX_EXIT_CODE: i32 = 255;
pub const BASE_FILE_NAME: &str = "stackhand.yaml";
pub const LOCAL_FILE_NAME: &str = "stackhand.local.yaml";

mod selection;
pub use selection::*;
#[cfg(test)]
fn load_file(path: &Path, profile: Option<&str>) -> Result<EffectiveProject, ConfigError> {
    load_file_with_local(path, profile, None, false, None, None)
}

fn load_file_with_local(
    path: &Path,
    profile: Option<&str>,
    local_path: Option<&Path>,
    explicit_override: bool,
    mut trace: Option<&mut explain::Trace>,
    mut inspection: Option<&mut Inspection>,
) -> Result<EffectiveProject, ConfigError> {
    let base_dir = path.parent().unwrap_or(Path::new("."));
    let base_source = format!("base Project '{}'", path.display());
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read {}", path.display()))
        .map_err(config_error)?;
    let mut document: Value = serde_yaml::from_str(&text).map_err(|error| {
        config_error(anyhow::anyhow!(diagnostics::format_yaml_error(
            path, &error
        )))
    })?;
    let version =
        read_version(&document).map_err(|error| diagnostics::with_source(error, &base_source))?;
    if version != 1 {
        return Err(diagnostics::with_source(
            config_error(anyhow::anyhow!(
                "unsupported schema version {version}: this Stackhand reads version 1"
            )),
            &base_source,
        ));
    }
    validate_shapes(&document, &base_source)?;
    let mut last_layer = base_source.clone();
    let mut overlay = Value::Null;
    let effective_text = if let Some(local_path) = local_path {
        let kind = if explicit_override {
            "explicit override"
        } else {
            "local override"
        };
        let local_source = format!("{kind} '{}'", local_path.display());
        let local_text = std::fs::read_to_string(local_path)
            .with_context(|| format!("could not read {local_source}"))
            .map_err(config_error)?;
        let local_document: Value = serde_yaml::from_str(&local_text).map_err(|error| {
            config_error(anyhow::anyhow!(diagnostics::format_local_yaml_error(
                &local_source,
                &error
            )))
        })?;
        if let Some(processes) = local_document
            .as_mapping()
            .and_then(|root| root.get(Value::String("processes".to_string())))
        {
            self::env::validate_process_overrides(processes, &local_source)?;
        }
        apply_local_override(&mut document, &local_document)
            .map_err(|error| diagnostics::with_source(error, &local_source))?;
        overlay = local_document;
        last_layer = local_source;
        validate_shapes(&document, &last_layer)?;
        serde_yaml::to_string(&document).map_err(|error| {
            diagnostics::with_source(
                config_error(anyhow::anyhow!(format!(
                    "could not serialize effective YAML: {error}"
                ))),
                &last_layer,
            )
        })?
    } else {
        text
    };
    let file: ConfigFile = serde_yaml::from_str(&effective_text).map_err(|error| {
        let message = if local_path.is_none() {
            diagnostics::format_yaml_error(path, &error)
        } else {
            diagnostics::format_merged_yaml_error(path, &last_layer, &error)
        };
        config_error(anyhow::anyhow!(message))
    })?;
    let port_discovery = file
        .settings
        .as_ref()
        .and_then(|settings| settings.port_discovery)
        .unwrap_or(false);
    let output = file
        .settings
        .as_ref()
        .and_then(|settings| settings.output.as_ref())
        .map(crate::output_settings::OutputSettingsFile::resolve)
        .transpose()
        .map_err(|message| diagnostics::with_source(ConfigError { message }, &last_layer))?
        .unwrap_or_default();
    let shell = build_shell(file.settings.as_ref())
        .map_err(|error| diagnostics::with_source(error, &last_layer))?;
    let raw_processes = document
        .as_mapping()
        .and_then(|root| root.get(Value::String("processes".to_string())))
        .and_then(Value::as_mapping)
        .expect("typed Process parsing requires a Process mapping");
    let (process_order, process_groups) = resolve_process_groups(&file.groups, &file.processes)
        .map_err(|error| diagnostics::with_source(error, &last_layer))?;
    let mut process_profile_names = file
        .processes
        .entries
        .iter()
        .flat_map(|(_, process)| {
            process
                .profiles
                .as_ref()
                .into_iter()
                .flat_map(|profiles| profiles.keys().cloned())
        })
        .collect::<BTreeSet<_>>();
    let base_profile_name = file.base_profile_name.unwrap_or_else(|| "base".to_string());
    if base_profile_name.trim().is_empty() {
        return Err(diagnostics::with_source(
            ConfigError {
                message: "base_profile_name must not be empty".to_string(),
            },
            &last_layer,
        ));
    }
    let project_profiles = file.profiles.unwrap_or_default();
    if project_profiles.contains_key("base") {
        return Err(diagnostics::with_source(
            ConfigError {
                message: "Project Profile name 'base' is reserved for the base Project".to_string(),
            },
            &last_layer,
        ));
    }
    process_profile_names.extend(project_profiles.keys().cloned());
    if base_profile_name != "base" && process_profile_names.contains(&base_profile_name) {
        return Err(diagnostics::with_source(
            ConfigError {
                message: format!(
                    "base_profile_name '{base_profile_name}' conflicts with a named Project Profile"
                ),
            },
            &last_layer,
        ));
    }
    let process_profile_names = process_profile_names.into_iter().collect::<Vec<_>>();
    if let Some(profile) = profile
        && !process_profile_names.iter().any(|name| name == profile)
    {
        return Err(diagnostics::with_source(
            ConfigError {
                message: format!("unknown Project Profile '{profile}'"),
            },
            &last_layer,
        ));
    }
    let process_documents = process_order
        .into_iter()
        .map(|name| {
            let raw = raw_processes
                .get(Value::String(name.clone()))
                .cloned()
                .expect("the raw Process mapping matches typed Process entries");
            (name, raw)
        })
        .collect::<Vec<_>>();
    let base_env_files = file.env_files.unwrap_or_default();
    let mut resolve_profile = |selection: Option<&str>,
                               files: &env::LoadedFiles|
     -> Result<(Vec<ProcessSpec>, Vec<Option<String>>), ConfigError> {
        let mut processes = Vec::with_capacity(process_documents.len());
        let mut labels = Vec::with_capacity(process_documents.len());
        let project_environment = &files.values;
        let variables = variables::resolve(&file.variables, project_environment)?;
        for (name, original) in &process_documents {
            let mut raw = original.clone();
            variables::expand_process(&mut raw, &variables).map_err(|message| ConfigError {
                message: format!("Process '{name}': {message}"),
            })?;
            let process = serde_yaml::from_value(raw.clone()).map_err(|error| ConfigError {
                message: format!("Process '{name}': {error}"),
            })?;
            let profiled =
                build_profiled_process(name.clone(), process, raw, base_dir, project_environment)?;
            let label = match profiled.profile_override.as_deref() {
                Some("base") => None,
                Some(name) => Some(name),
                None => selection.filter(|name| profiled.profiles.contains_key(*name)),
            };
            let selected = label
                .and_then(|name| profiled.profiles.get(name))
                .unwrap_or(&profiled.base);
            if selection == profile
                && let Some(trace) = trace.as_deref_mut()
                && trace.name == *name
            {
                trace.describe(
                    &document,
                    &overlay,
                    label,
                    selection,
                    files,
                    &selected.sources,
                );
            }
            if let Some(capture) = inspection.as_deref_mut() {
                let mut trace = explain::Trace::new(name);
                trace.describe(
                    &document,
                    &overlay,
                    label,
                    selection,
                    files,
                    &selected.sources,
                );
                capture.record(selection, &selected.spec, trace.finish()?);
            }
            processes.push(selected.spec.clone());
            let project_environment_changes = selection.is_some_and(|name| {
                project_profiles
                    .get(name)
                    .is_some_and(|profile| profile.env_files.is_some())
            });
            labels.push(if project_environment_changes {
                selection.map(str::to_owned)
            } else {
                label.map(str::to_owned)
            });
        }
        Ok((processes, labels))
    };
    let base_environment = load_files(base_dir, &base_env_files, "Project")
        .map_err(|error| diagnostics::with_source(error, &last_layer))?;
    let (base_processes, base_labels) = resolve_profile(None, &base_environment)
        .map_err(|error| diagnostics::with_source(error, &last_layer))?;
    let mut processes_by_profile = BTreeMap::new();
    let mut labels_by_profile = BTreeMap::new();
    for name in &process_profile_names {
        let env_files = project_profiles
            .get(name)
            .and_then(|profile| profile.env_files.as_ref())
            .unwrap_or(&base_env_files);
        let owner = format!("Project Profile '{name}'");
        let environment = load_files(base_dir, env_files, &owner)
            .map_err(|error| diagnostics::with_source(error, &last_layer))?;
        let (processes, labels) = resolve_profile(Some(name), &environment).map_err(|error| {
            diagnostics::with_source(error, &format!("{owner} in {last_layer}"))
        })?;
        processes_by_profile.insert(name.clone(), processes);
        labels_by_profile.insert(name.clone(), labels);
    }
    EffectiveProject::with_resolved_profiles(
        base_processes,
        base_labels,
        processes_by_profile,
        labels_by_profile,
        profile.map(str::to_owned),
        base_profile_name,
        ProjectSettings {
            output,
            shell,
            port_discovery,
            process_groups,
        },
    )
    .map_err(|error| {
        let detail = format_project_error(error);
        diagnostics::with_source(config_error(anyhow::anyhow!(detail)), &last_layer)
    })
    .and_then(|project| {
        project
            .output_settings()
            .terminal_limit_for_slots(project.terminal_process_count())
            .map_err(|message| diagnostics::with_source(ConfigError { message }, &last_layer))?;
        Ok(project)
    })
}

fn resolve_process_groups(
    groups: &GroupCollection,
    processes: &ProcessCollection,
) -> Result<(Vec<String>, Vec<Option<String>>), ConfigError> {
    let configured = processes
        .entries
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<HashSet<_>>();
    let mut assigned = HashSet::new();
    let mut order = Vec::with_capacity(processes.entries.len());
    let mut memberships = Vec::with_capacity(processes.entries.len());

    for (group, members) in &groups.entries {
        if group.trim().is_empty() {
            return Err(ConfigError {
                message: "Process Group name must not be empty".to_string(),
            });
        }
        if group.trim() == OTHER_PROCESS_GROUP {
            return Err(ConfigError {
                message: format!(
                    "Process Group name '{OTHER_PROCESS_GROUP}' is reserved for ungrouped Processes"
                ),
            });
        }
        if members.is_empty() {
            return Err(ConfigError {
                message: format!("Process Group '{group}' must contain at least one Process",),
            });
        }
        for name in members {
            if !configured.contains(name.as_str()) {
                return Err(ConfigError {
                    message: format!("Process Group '{group}': Process '{name}' is not configured",),
                });
            }
            if !assigned.insert(name.as_str()) {
                return Err(ConfigError {
                    message: format!("Process '{name}' appears in more than one Process Group"),
                });
            }
            order.push(name.clone());
            memberships.push(Some(group.clone()));
        }
    }

    for (name, _) in &processes.entries {
        if assigned.insert(name.as_str()) {
            order.push(name.clone());
            memberships.push(None);
        }
    }
    Ok((order, memberships))
}

fn format_project_error(error: ProjectError) -> String {
    match error {
        ProjectError::DuplicateName(name) => format!("duplicate Process name '{name}'"),
        ProjectError::UnknownDependency {
            process,
            dependency,
        } => format!(
            "Process '{process}': dependency '{dependency}' does not match any configured Process"
        ),
        ProjectError::InvalidCondition {
            process,
            dependency,
            condition,
        } => format!(
            "Process '{process}': dependency '{dependency}' cannot use condition '{condition}': 'exited' and 'completed_successfully' are valid only when the dependency Process is a One-shot, and 'ready' only when it is a Service"
        ),
        ProjectError::ReadinessOnOneShot { process } => format!(
            "Process '{process}': readiness is valid only on Services; a One-shot completes instead of becoming ready"
        ),
        ProjectError::LivenessOnOneShot { process } => format!(
            "Process '{process}': liveness is valid only on Services; a One-shot cannot have ongoing health checks"
        ),
        ProjectError::InvalidRestartPolicy { process, policy } => {
            format!("Process '{process}': restart.policy '{policy}' is valid only for Services")
        }
        ProjectError::DependencyCycle(path) => {
            format!("dependency cycle: {}", path.join(" -> "))
        }
        ProjectError::InvalidProcessProfileGraph { profile, source } => {
            format!(
                "Process Profile '{profile}' produces an invalid Project: {}",
                format_project_error(*source)
            )
        }
    }
}

fn read_version(document: &Value) -> Result<u64, ConfigError> {
    let Some(root) = document.as_mapping() else {
        return Err(ConfigError {
            message: "configuration must be a mapping".to_string(),
        });
    };
    let Some(version) = root.get(Value::String("version".to_string())) else {
        return Err(ConfigError {
            message: "configuration must define a numeric version".to_string(),
        });
    };
    serde_yaml::from_value(version.clone()).map_err(|error| ConfigError {
        message: format!("configuration version must be an unsigned integer: {error}"),
    })
}

fn config_error(error: anyhow::Error) -> ConfigError {
    ConfigError {
        message: format!("{error:#}"),
    }
}

/// One bounded, user-facing configuration failure.
#[derive(Debug, Clone)]
pub struct ConfigError {
    pub message: String,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ConfigError {}

mod process;
mod variables;
use process::{
    build_command_form, build_profiled_process, build_shell, build_success_exit_codes,
    resolve_direct_program,
};

#[cfg(test)]
mod tests;
