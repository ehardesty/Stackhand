//! Source-only diagnostics. Never format raw YAML scalars or environment values.
use super::{
    ConfigError,
    env::{FileSources, LoadedFiles},
};
use serde_yaml::Value;
use std::fmt::Write;

pub(super) struct Trace<'a> {
    pub name: &'a str,
    report: String,
}

fn layer(value: Option<&Value>) -> &'static str {
    if value.is_some() { "override" } else { "base" }
}

impl<'a> Trace<'a> {
    pub fn new(name: &'a str) -> Self {
        Self {
            name,
            report: String::new(),
        }
    }

    pub fn finish(self) -> Result<String, ConfigError> {
        if self.report.is_empty() {
            Err(ConfigError {
                message: format!(
                    "unknown Process '{}' (usage: config explain PROCESS [PATH])",
                    self.name
                ),
            })
        } else {
            Ok(self.report)
        }
    }

    pub fn describe(
        &mut self,
        document: &Value,
        overlay: &Value,
        profile: Option<&str>,
        project_profile: Option<&str>,
        project: &LoadedFiles,
        files: &FileSources,
    ) {
        let process = &document["processes"][self.name];
        let local = &overlay["processes"][self.name];
        let patch = profile.map_or(&Value::Null, |name| &process["profiles"][name]);
        let patch_local = profile.map_or(&Value::Null, |name| &local["profiles"][name]);
        let out = &mut self.report;
        writeln!(
            out,
            "Process {} (Process Profile {})",
            self.name,
            profile
                .or_else(|| document["base_profile_name"].as_str())
                .unwrap_or("base")
        )
        .unwrap();
        for field in [
            "profile",
            "kind",
            "enabled",
            "autostart",
            "cwd",
            "command",
            "shell",
            "depends_on",
            "ready",
            "liveness",
            "terminal",
            "hooks",
            "restart",
            "env_files",
            "success_exit_codes",
        ] {
            if patch.get(field).is_some_and(Value::is_null) {
                writeln!(
                    out,
                    "  {field} <- removed by Process Profile {}",
                    layer(patch_local.get(field))
                )
                .unwrap();
            } else if let Some(value) = patch.get(field) {
                field_sources(
                    out,
                    field,
                    value,
                    patch_local.get(field),
                    "Process Profile ",
                );
            } else if let Some(value) = process.get(field) {
                field_sources(out, field, value, local.get(field), "");
            } else if local.get(field).is_some_and(Value::is_null) {
                writeln!(out, "  {field} <- removed by override").unwrap();
            } else if matches!(
                field,
                "kind"
                    | "enabled"
                    | "autostart"
                    | "cwd"
                    | "terminal"
                    | "restart"
                    | "success_exit_codes"
            ) {
                writeln!(out, "  {field} <- default").unwrap();
            }
        }
        if let Some(name) =
            project_profile.filter(|name| document["profiles"][*name]["env_files"].is_sequence())
        {
            writeln!(
                out,
                "  Project env_files <- Project Profile {name} ({})",
                layer(overlay["profiles"][name].get("env_files"))
            )
            .unwrap();
        } else if document["env_files"].is_sequence() {
            writeln!(
                out,
                "  Project env_files <- {}",
                layer(overlay.get("env_files"))
            )
            .unwrap();
        }
        for file in &project.files {
            writeln!(out, "  Project file {file}").unwrap();
        }
        for file in &files.files {
            writeln!(out, "  Process file {file}").unwrap();
        }
        if let Some(vars) = document["variables"].as_mapping() {
            for (key, declaration) in vars {
                let Some(name) = key.as_str() else { continue };
                let local = overlay["variables"].get(name);
                let source = match declaration["from_env"].as_str() {
                    Some(input) if project.values.get(input).is_some_and(|s| !s.is_empty()) => {
                        format!("{input} in {}", project.origins[input])
                    }
                    Some(_) => format!("{} default", layer(local.and_then(|d| d.get("default")))),
                    None => layer(local).to_owned(),
                };
                writeln!(out, "  vars.{name} <- {source}").unwrap();
            }
        }
        let mut origins = project.origins.clone();
        origins.extend(files.origins.clone());
        let clear_environment = patch.get("environment").is_some_and(Value::is_null);
        for (yaml, overlay, prefix) in [
            (process, local, ""),
            (patch, patch_local, "Process Profile "),
        ] {
            if clear_environment {
                break;
            }
            if let Some(map) = yaml["environment"].as_mapping() {
                for (key, value) in map {
                    let Some(name) = key.as_str() else { continue };
                    let source = layer(overlay["environment"].get(name));
                    let action = if value.is_null() { " (removed)" } else { "" };
                    origins.insert(name.into(), format!("{prefix}{source}{action}"));
                }
            }
        }
        for (name, origin) in origins {
            writeln!(out, "  environment.{name} <- {origin}").unwrap();
        }
    }
}

// Sequences replace as a unit. Mappings may have different winners at each leaf.
fn field_sources(out: &mut String, path: &str, value: &Value, local: Option<&Value>, prefix: &str) {
    if let Some(map) = value.as_mapping().filter(|map| !map.is_empty()) {
        for (key, child) in map {
            let Some(name) = key.as_str() else { continue };
            field_sources(
                out,
                &format!("{path}.{name}"),
                child,
                local.and_then(|v| v.get(name)),
                prefix,
            );
        }
    } else {
        writeln!(out, "  {path} <- {prefix}{}", layer(local)).unwrap();
    }
}
