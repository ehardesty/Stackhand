use stackhand::ProjectSelection;
use std::ffi::OsString;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};

fn main() -> std::process::ExitCode {
    if let Some(code) = stackhand::try_cli(std::env::args_os().skip(1)) {
        return code;
    }
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Error: {error:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<std::process::ExitCode> {
    let mode = parse_mode(std::env::args_os().skip(1))?;
    if let Mode::Project {
        selection,
        no_autostart,
    } = mode
    {
        return stackhand::run_selected_project(&selection, !no_autostart)
            .map(|exit| exit.exit_code());
    }
    run_noninteractive(mode)?;
    Ok(std::process::ExitCode::SUCCESS)
}

fn run_noninteractive(mode: Mode) -> Result<()> {
    match mode {
        Mode::Project { .. } => unreachable!("interactive mode handled before dispatch"),
        Mode::ConfigValidate(selection) => {
            let sources = selection
                .validate()
                .map_err(|error| anyhow!("configuration error: {error}"))?;
            println!("Project configuration is valid:");
            print_sources(&sources);
            Ok(())
        }
        Mode::Explain(selection, name) => {
            let (sources, report) = selection
                .explain(&name)
                .map_err(|error| anyhow!("configuration error: {error}"))?;
            print_sources(&sources);
            print!("{report}");
            Ok(())
        }
        Mode::ConfigShow(selection) => {
            let view = selection
                .show()
                .map_err(|error| anyhow!("configuration error: {error}"))?;
            println!("Project sources (precedence order):");
            print_sources(&view.sources);
            println!("Effective Project:");
            print!("{}", view.yaml);
            Ok(())
        }
        Mode::FixtureProject { path, profile } => match path {
            Some(path) => stackhand::project_fixture::run_with_profile(&path, profile.as_deref()),
            None => stackhand::project_fixture::run_discovered_with_profile(profile.as_deref()),
        },
        Mode::FixtureRoundTrip(text) => stackhand::prototype::run_fixture_round_trip(&text),
        Mode::FixtureInput => stackhand::prototype::run_fixture_input(),
        Mode::FixturePaste => stackhand::prototype::run_fixture_paste(),
        Mode::FixtureRendering => stackhand::prototype::run_fixture_rendering(),
        Mode::FixtureScrollback => stackhand::prototype::run_fixture_scrollback(),
        Mode::FixtureMouse => stackhand::prototype::run_fixture_mouse(),
        Mode::FixtureInteraction(path) => stackhand::interaction_fixture::run(&path),
        Mode::FixtureSmoke(path) => stackhand::smoke_fixture::run(&path),
    }
}

#[derive(Debug)]
enum Mode {
    Project {
        selection: ProjectSelection,
        no_autostart: bool,
    },
    ConfigValidate(ProjectSelection),
    ConfigShow(ProjectSelection),
    Explain(ProjectSelection, String),
    FixtureProject {
        path: Option<PathBuf>,
        profile: Option<String>,
    },
    FixtureRoundTrip(String),
    FixtureInput,
    FixturePaste,
    FixtureRendering,
    FixtureScrollback,
    FixtureMouse,
    FixtureInteraction(PathBuf),
    FixtureSmoke(PathBuf),
}

fn parse_mode(mut args: impl Iterator<Item = OsString>) -> Result<Mode> {
    let Some(first) = args.next() else {
        return Ok(Mode::Project {
            selection: ProjectSelection::default(),
            no_autostart: false,
        });
    };

    if first == "config" {
        let command = args.next().context("config requires a subcommand")?;
        if command == "validate" {
            let (selection, _) = parse_options(args.collect(), "config validate")?;
            return Ok(Mode::ConfigValidate(selection));
        }
        if command == "explain" {
            let name = args
                .next()
                .and_then(|s| s.into_string().ok())
                .filter(|name| !name.is_empty() && !name.starts_with("--"))
                .context("config explain requires a Process name")?;
            let (selection, _) = parse_options(args.collect(), "config explain")?;
            return Ok(Mode::Explain(selection, name));
        }
        if command == "show" {
            let (selection, _) = parse_options(args.collect(), "config show")?;
            return Ok(Mode::ConfigShow(selection));
        }
        bail!("unknown config command: {}", command.to_string_lossy());
    }

    if first == "--fixture-project" {
        let (selection, _) = parse_options(args.collect(), "--fixture-project")?;
        return Ok(Mode::FixtureProject {
            path: selection.path,
            profile: selection.profile,
        });
    }

    if first == "--fixture-rendering" {
        return zero_argument_mode(&mut args, "--fixture-rendering", Mode::FixtureRendering);
    }

    if first == "--fixture-input" {
        return zero_argument_mode(&mut args, "--fixture-input", Mode::FixtureInput);
    }

    if first == "--fixture-paste" {
        return zero_argument_mode(&mut args, "--fixture-paste", Mode::FixturePaste);
    }

    if first == "--fixture-scrollback" {
        return zero_argument_mode(&mut args, "--fixture-scrollback", Mode::FixtureScrollback);
    }

    if first == "--fixture-mouse" {
        return zero_argument_mode(&mut args, "--fixture-mouse", Mode::FixtureMouse);
    }

    if first == "--fixture-smoke" {
        let path = args
            .next()
            .context("--fixture-smoke requires a YAML path")?;
        return Ok(Mode::FixtureSmoke(PathBuf::from(path)));
    }

    if first == "--fixture-interaction" {
        let path = args
            .next()
            .context("--fixture-interaction requires a YAML path")?;
        return Ok(Mode::FixtureInteraction(PathBuf::from(path)));
    }

    if first == "--fixture-round-trip" {
        let text = args
            .next()
            .context("--fixture-round-trip requires one text argument")?
            .into_string()
            .map_err(|_| anyhow::anyhow!("fixture text must be valid UTF-8"))?;
        if args.next().is_some() {
            bail!("--fixture-round-trip accepts only one text argument");
        }
        return Ok(Mode::FixtureRoundTrip(text));
    }

    let mut project_arguments = vec![first];
    project_arguments.extend(args);
    let (selection, no_autostart) = parse_options(project_arguments, "Project")?;
    Ok(Mode::Project {
        selection,
        no_autostart,
    })
}

fn zero_argument_mode(
    args: &mut impl Iterator<Item = OsString>,
    flag: &str,
    mode: Mode,
) -> Result<Mode> {
    if args.next().is_some() {
        bail!("{flag} does not accept arguments");
    }
    Ok(mode)
}

fn parse_options(arguments: Vec<OsString>, context: &str) -> Result<(ProjectSelection, bool)> {
    let mut override_path = None;
    let mut path = None;
    let mut profile = None;
    let mut no_autostart = false;
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        if argument == "--no-autostart" && context == "Project" {
            no_autostart = true;
            continue;
        }
        if context != "--fixture-project" {
            let prefix = "--override=";
            let inline = argument.as_encoded_bytes().starts_with(prefix.as_bytes());
            if argument == "--override" || inline {
                let value = if inline {
                    #[cfg(unix)]
                    {
                        use std::os::unix::ffi::OsStringExt;
                        Some(OsString::from_vec(
                            argument.into_vec().split_off(prefix.len()),
                        ))
                    }
                    #[cfg(not(unix))]
                    argument
                        .to_str()
                        .map(|arg| OsString::from(&arg[prefix.len()..]))
                } else {
                    arguments
                        .next()
                        .filter(|v| !v.as_encoded_bytes().starts_with(b"--"))
                }
                .filter(|v| !v.is_empty())
                .context("--override requires a file path")?;
                if override_path.replace(PathBuf::from(value)).is_some() {
                    bail!("--override can be specified only once");
                }
                continue;
            }
        }
        if argument == "--profile" {
            let value = arguments
                .next()
                .context("--profile requires a profile name")?;
            set_profile(&mut profile, profile_name(value)?)?;
            continue;
        }
        if let Some(value) = argument
            .to_str()
            .and_then(|argument| argument.strip_prefix("--profile="))
        {
            set_profile(&mut profile, profile_name(OsString::from(value))?)?;
            continue;
        }
        if argument.to_string_lossy().starts_with('-') {
            bail!("unknown argument: {}", argument.to_string_lossy());
        }
        if path.is_some() {
            bail!("{context} accepts at most one Project path");
        }
        path = Some(PathBuf::from(argument));
    }
    Ok((
        ProjectSelection {
            path,
            profile,
            override_path,
        },
        no_autostart,
    ))
}

fn set_profile(selected: &mut Option<String>, profile: String) -> Result<()> {
    if selected.replace(profile).is_some() {
        bail!("--profile can be specified only once");
    }
    Ok(())
}

fn print_sources(sources: &stackhand::ResolutionSources) {
    println!("  base: {}", sources.base.display());
    if let Some(local) = &sources.local {
        let kind = if sources.explicit_override {
            "explicit"
        } else {
            "local"
        };
        println!("  {kind} override: {}", local.display());
    }
    if let Some(profile) = &sources.profile {
        println!("  profile: {profile}");
    }
}

fn profile_name(value: OsString) -> Result<String> {
    let value = value
        .into_string()
        .map_err(|_| anyhow!("profile name must be valid UTF-8"))?;
    if value.is_empty() {
        bail!("--profile requires a profile name");
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_flag_composes_with_paths_and_both_profile_forms() {
        for arguments in [
            vec!["--no-autostart", "--profile", "local", "project.yaml"],
            vec!["project.yaml", "--profile=local", "--no-autostart"],
        ] {
            let mode = parse_mode(arguments.into_iter().map(OsString::from)).unwrap();
            assert!(
                matches!(mode, Mode::Project { selection: ProjectSelection { path: Some(path), profile: Some(profile), .. }, no_autostart: true }
                if path == std::path::Path::new("project.yaml") && profile == "local")
            );
        }
        let mode = parse_mode([OsString::from("--no-autostart")].into_iter()).unwrap();
        assert!(matches!(
            mode,
            Mode::Project {
                selection: ProjectSelection {
                    path: None,
                    profile: None,
                    ..
                },
                no_autostart: true
            }
        ));
    }

    #[test]
    fn ordinary_launches_keep_autostart() {
        for arguments in [vec![], vec!["project.yaml"], vec!["--profile", "local"]] {
            let mode = parse_mode(arguments.into_iter().map(OsString::from)).unwrap();
            assert!(matches!(
                mode,
                Mode::Project {
                    no_autostart: false,
                    ..
                }
            ));
        }
    }

    #[test]
    fn startup_flag_is_rejected_for_config_commands() {
        for subcommand in ["show", "validate"] {
            let error = parse_mode(
                ["config", subcommand, "--no-autostart"]
                    .into_iter()
                    .map(OsString::from),
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("unknown argument: --no-autostart")
            );
        }
    }
}
