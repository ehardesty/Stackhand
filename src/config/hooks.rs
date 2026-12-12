use super::{
    CommandFile, ConfigError, build_command_form, build_success_exit_codes, paths, readiness,
    resolve_direct_program,
};
use crate::model::AfterStop;
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HooksFile {
    after_stop: Option<AfterStopFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AfterStopFile {
    command: Option<CommandFile>,
    shell: Option<String>,
    cwd: Option<String>,
    environment: Option<BTreeMap<String, Option<String>>>,
    timeout: Option<String>,
    success_exit_codes: Option<Vec<i32>>,
}

pub(super) fn build(
    name: &str,
    hooks: Option<&HooksFile>,
    base_dir: &Path,
) -> Result<Option<AfterStop>, ConfigError> {
    let Some(file) = hooks.and_then(|hooks| hooks.after_stop.as_ref()) else {
        return Ok(None);
    };
    let fail = |detail: String| ConfigError {
        message: format!("Process '{name}' hooks.after_stop: {detail}"),
    };
    let mut command =
        build_command_form(file.command.as_ref(), file.shell.as_deref()).map_err(fail)?;
    resolve_direct_program(&mut command, base_dir, "command").map_err(fail)?;
    let working_dir = file
        .cwd
        .as_deref()
        .map(|cwd| paths::resolve_directory(base_dir, cwd, "working directory"))
        .transpose()
        .map_err(fail)?;
    let timeout = readiness::parse_duration(file.timeout.as_deref().unwrap_or("10s"))
        .map_err(|e| fail(format!("timeout: {e}")))?;
    if timeout.is_zero() || timeout > Duration::from_secs(60) {
        return Err(fail("timeout must be positive and at most 60s".into()));
    }
    for (key, value) in file.environment.iter().flatten() {
        super::env::validate_key(key).map_err(fail)?;
        if value.as_ref().is_some_and(|value| value.contains('\0')) {
            return Err(fail(format!("environment.{key} cannot contain NUL")));
        }
    }
    Ok(Some(AfterStop {
        command,
        working_dir,
        timeout,
        success_exit_codes: build_success_exit_codes(file.success_exit_codes.clone())
            .map_err(fail)?,
        environment: file.environment.clone().unwrap_or_default(),
    }))
}
