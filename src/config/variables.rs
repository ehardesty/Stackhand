//! Explicit, public substitutions. Only scalar leaves in the allowlist below
//! are expanded. A replacement is data, never YAML or another expression.
use std::collections::BTreeMap;

use serde::Deserialize;
use serde_yaml::Value;

use super::{ConfigError, env::validate_key};

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Literal {
    Text(String),
    Number(i64),
}

impl Literal {
    fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Number(number) => number.to_string(),
        }
    }
}

#[derive(Deserialize)]
#[serde(
    untagged,
    deny_unknown_fields,
    expecting = "a string, integer or {from_env: NAME, default: string or integer}"
)]
pub(super) enum Declaration {
    Constant(Literal),
    Input {
        from_env: String,
        default: Option<Literal>,
    },
}

type Values = BTreeMap<String, String>;

pub(super) fn resolve(
    declarations: &BTreeMap<String, Declaration>,
    project: &Values,
) -> Result<Values, ConfigError> {
    let mut values = Values::new();
    for (name, declaration) in declarations {
        let fail = |detail: String| ConfigError {
            message: format!("Project variable '{name}': {detail}"),
        };
        super::env::validate_identifier(name, "Project variable name")
            .map_err(|message| ConfigError { message })?;
        let value = match declaration {
            Declaration::Constant(value) => value.text(),
            Declaration::Input { from_env, default } => {
                validate_key(from_env).map_err(fail)?;
                project
                    .get(from_env)
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .or_else(|| default.as_ref().map(Literal::text))
                    .ok_or_else(|| {
                        fail(format!(
                            "no nonempty '{from_env}' in Project environment files and no default"
                        ))
                    })?
            }
        };
        if value.contains('\0') {
            return Err(fail("NUL is not allowed".into()));
        }
        values.insert(name.clone(), value);
    }
    Ok(values)
}

const PREFIX: &str = "${vars.";

fn expand(value: &mut Value, vars: &Values, field: &str) -> Result<(), String> {
    let Value::String(text) = value else {
        return Ok(());
    };
    if !text.contains(PREFIX) {
        return Ok(());
    }
    let mut input = text.as_str();
    let mut output = String::new();
    while let Some((before, rest)) = input.split_once(PREFIX) {
        if let Some(escaped) = before.strip_suffix('$') {
            output.push_str(escaped);
            output.push_str(PREFIX);
            input = rest;
            continue;
        }
        let (name, tail) = rest
            .split_once('}')
            .ok_or_else(|| format!("{field}: unterminated variable reference"))?;
        validate_key(name).map_err(|_| format!("{field}: invalid variable reference"))?;
        let replacement = vars
            .get(name)
            .ok_or_else(|| format!("{field}: unknown Project variable '{name}'"))?;
        if output.len() + before.len() + replacement.len() > 1_048_576 {
            return Err(format!("{field}: expanded value exceeds 1 MiB"));
        }
        output.push_str(before);
        output.push_str(replacement);
        input = tail;
    }
    if output.len() + input.len() > 1_048_576 {
        return Err(format!("{field}: expanded value exceeds 1 MiB"));
    }
    output.push_str(input);
    *text = output;
    Ok(())
}

fn command(owner: &mut Value, vars: &Values) -> Result<(), String> {
    if let Some(items) = owner.get_mut("command").and_then(Value::as_sequence_mut) {
        for (i, arg) in items.iter_mut().enumerate().skip(1) {
            expand(arg, vars, &format!("command[{i}]"))?;
        }
    }
    if let Some(map) = owner.get_mut("environment").and_then(Value::as_mapping_mut) {
        for (key, value) in map {
            expand(
                value,
                vars,
                &format!("environment.{}", key.as_str().unwrap_or("?")),
            )?;
        }
    }
    Ok(())
}

fn check(probe: &mut Value, vars: &Values) -> Result<(), String> {
    if let Some(tcp) = probe.get_mut("tcp") {
        if let Some(host) = tcp.get_mut("host") {
            expand(host, vars, "tcp.host")?;
        }
        if let Some(port) = tcp.get_mut("port")
            && port.as_str().is_some_and(|s| s.contains(PREFIX))
        {
            expand(port, vars, "tcp.port")?;
            let number = port
                .as_str()
                .unwrap()
                .parse::<u16>()
                .map_err(|_| "tcp.port must resolve to an integer from 1 through 65535")?;
            *port = Value::from(number);
        }
    }
    if let Some(url) = probe.get_mut("http").and_then(|http| http.get_mut("url")) {
        expand(url, vars, "http.url")?;
    }
    if let Some(exec) = probe.get_mut("exec") {
        command(exec, vars)?;
    }
    Ok(())
}

pub(super) fn expand_process(process: &mut Value, vars: &Values) -> Result<(), String> {
    command(process, vars)?;
    if let Some(hook) = process
        .get_mut("hooks")
        .and_then(|h| h.get_mut("after_stop"))
    {
        command(hook, vars).map_err(|error| format!("hooks.after_stop.{error}"))?;
    }
    if let Some(profiles) = process.get_mut("profiles").and_then(Value::as_mapping_mut) {
        for (key, patch) in profiles {
            command(patch, vars)
                .map_err(|error| format!("profile '{}': {error}", key.as_str().unwrap_or("?")))?;
        }
    }
    for key in ["ready", "liveness"] {
        if let Some(probe) = process.get_mut(key) {
            check(probe, vars).map_err(|error| format!("{key}.{error}"))?;
            if let Some(children) = probe.get_mut("all").and_then(Value::as_sequence_mut) {
                for (i, child) in children.iter_mut().enumerate() {
                    check(child, vars).map_err(|error| format!("{key}.all[{i}].{error}"))?;
                }
            }
        }
    }
    Ok(())
}
