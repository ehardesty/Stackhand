//! Private, session-scoped request/reply protocol. Both ends validate CLI
//! syntax. The only mutation path is the Supervisor's named batch command.
mod args;
mod identity;
mod registry;
mod server;
mod status;
mod text;
pub(crate) use args::{Action, Logs};
pub(crate) use server::Server;

use args::{Args, Command};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const VERSION: u32 = 1;
const REQUEST_LIMIT: usize = 64 * 1024;
const RESPONSE_LIMIT: usize = 2 * 1024 * 1024;

fn response(result: &str, exit: u8) -> Value {
    json!({"version":VERSION,"result":result,"exit":exit})
}

fn read_frame<T: serde::de::DeserializeOwned>(
    stream: &mut UnixStream,
    limit: usize,
    wait: Duration,
) -> io::Result<T> {
    let deadline = Instant::now() + wait;
    let mut data = Vec::new();
    let mut buf = [0; 8192];
    while data.len() < limit {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(remaining))?;
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        data.extend_from_slice(&buf[..n]);
        if data.len() <= limit && data.last() == Some(&b'\n') {
            return Ok(serde_json::from_slice(&data)?);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn write_frame(stream: &mut UnixStream, data: &Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(data)?;
    if bytes.len() >= RESPONSE_LIMIT {
        let mut error = response("response_limit", 1);
        error["session"] = data["session"].clone();
        error["request_id"] = data["request_id"].clone();
        bytes = serde_json::to_vec(&error)?;
    }
    bytes.push(b'\n');
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(&bytes)
}

fn io_error(e: io::Error) -> Value {
    response(
        if e.kind() == io::ErrorKind::PermissionDenied {
            "permission_denied"
        } else {
            "unreachable"
        },
        3,
    )
}

fn request(
    socket: &std::path::Path,
    id: &str,
    words: &[String],
    args: &Args,
) -> Result<Value, Value> {
    let request_id = registry::id().map_err(io_error)?;
    let frame = json!([VERSION, id, request_id, words]);
    if frame.to_string().len() >= REQUEST_LIMIT {
        return Err(response("request_limit", 2));
    }
    let mut stream = UnixStream::connect(socket).map_err(io_error)?;
    registry::same_user(&stream).map_err(io_error)?;
    let hello: Value = read_frame(&mut stream, 512, Duration::from_secs(2)).map_err(io_error)?;
    if hello["version"] != VERSION {
        return Err(response("incompatible", 3));
    }
    if hello["session"] != id {
        return Err(response("session_lost", 3));
    }
    if hello["result"] == "busy" {
        return Err(response("busy", 3));
    }
    let lost = || {
        let mut r = response(
            if matches!(args.command,Command::Operate(a) if a!=Action::Wait) {
                "unknown_outcome"
            } else {
                "session_lost"
            },
            3,
        );
        r["request_id"] = json!(request_id);
        r
    };
    write_frame(&mut stream, &frame).map_err(|_| lost())?;
    let timeout = args.wait.unwrap_or_default() + Duration::from_secs(10);
    let result: Value = read_frame(&mut stream, RESPONSE_LIMIT, timeout).map_err(|_| lost())?;
    if result["session"] != id || result["version"] != VERSION || result["request_id"] != request_id
    {
        return Err(lost());
    }
    Ok(result)
}

fn execute(mut words: Vec<String>, json: bool) -> Result<Value, Value> {
    let args = Args::parse(&words).ok_or_else(|| response("usage", 2))?;
    let dir = registry::directory().map_err(io_error)?;
    // Include all neighbours of a prefix, even outside this checkout.
    let selector = args.session.as_deref();
    let sessions =
        registry::list(&dir, selector.map(|id| &id[..args::SHORT_ID])).map_err(io_error)?;
    let listing = args.command == Command::Sessions;
    let inspect = matches!(args.command, Command::Status | Command::Why);
    let base = if selector.is_none() || inspect || sessions.len() > 1 {
        crate::config::discover_base(None)
            .ok()
            .and_then(|p| p.canonicalize().ok())
    } else {
        None
    };
    let base = base.as_deref();
    let selected: Vec<_> = sessions
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (listing || identity::matches(s, base, selector)).then_some(i))
        .collect();
    if listing || selected.len() != 1 {
        let mut r = if listing {
            let mut r = response("ok", 0);
            r["directory"] = json!(dir);
            r
        } else if selected.is_empty() {
            response("missing", 3)
        } else {
            response("ambiguous", 3)
        };
        r["sessions"] = Value::Array(
            selected
                .iter()
                .map(|&i| identity::entry(&sessions, i, base))
                .collect(),
        );
        if let Some(id) = selector {
            let key = if args::valid_id(id) {
                "session"
            } else {
                "session_prefix"
            };
            r[key] = json!(id);
        }
        return Ok(r);
    }
    let index = selected[0];
    let session = &sessions[index];
    let id = &session.id;
    // Pin the exact ID before connecting. The server still requires full
    // IDs on the wire and follow never resolves a selector a second time.
    if selector.is_some() {
        let position = words
            .iter()
            .position(|s| s == "--session")
            .expect("parsed session flag");
        words[position + 1].clone_from(id);
    }
    let socket = dir.join(format!("{id}.sock"));
    let mut first = true;
    let mut busy_retries = 0;
    loop {
        let mut result = if let Some(error) = &session.result {
            response(error, 3)
        } else {
            request(&socket, id, &words, &args).unwrap_or_else(|v| v)
        };
        result["session"] = json!(id);
        result["checkout"] = json!(session.checkout);
        result["base"] = json!(session.base);
        result["override"] = json!(session.local);
        if inspect {
            identity::describe(&mut result, &sessions, index, base);
        }
        if result.get("profile").is_none() {
            result["profile"] = json!(session.profile);
        }
        if args.logs.follow && result["result"] == "busy" && busy_retries < 5 {
            busy_retries += 1;
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        busy_retries = 0;
        if !args.logs.follow || result["exit"] != 0 {
            if args.logs.follow && !first && result["result"] == "unreachable" {
                result["result"] = json!("session_lost");
            }
            return Ok(result);
        }
        if (first || result["records"].as_array().is_some_and(|r| !r.is_empty()))
            && !emit(&result, json, first)
        {
            return Ok(response("canceled", 0));
        }
        first = false;
        words = vec![
            "logs".into(),
            "--after".into(),
            result["cursor"].as_str().unwrap().into(),
        ];
        if let Some(filter) = &args.logs.filter {
            words.extend(["--filter".into(), filter.clone()]);
        }
        if let Some(run) = &args.logs.run {
            words.extend(["--run".into(), run.clone()]);
        }
        words.push("--".into());
        words.extend(args.names.iter().cloned());
        if result["more"] != true {
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn emit(result: &Value, json: bool, show_session: bool) -> bool {
    let mut out = io::stdout().lock();
    let content = if json {
        result.to_string()
    } else {
        text::render(result, show_session)
    };
    writeln!(out, "{content}").and_then(|_| out.flush()).is_ok()
}

/// Handle a live-session command without initializing the terminal or
/// resolving the Project. Return None for the existing launch/config paths.
pub fn try_cli(mut args: impl Iterator<Item = OsString>) -> Option<ExitCode> {
    let first = args.next()?;
    let word = first.to_str()?;
    if !matches!(word, "--help" | "-h" | "--session") && Command::parse(word).is_none() {
        return None;
    }
    let args = std::iter::once(first).chain(args).collect::<Vec<_>>();
    let mut flags = args.iter().take_while(|s| *s != "--");
    let json = flags.clone().any(|s| s == "--json");
    let result = if flags.any(|s| s == "--help" || s == "-h") {
        let mut r = response("ok", 0);
        r["help"] = json!(args::HELP);
        r
    } else if let Ok(words) = args
        .into_iter()
        .map(|s| s.into_string())
        .collect::<Result<Vec<_>, _>>()
    {
        execute(words, json).unwrap_or_else(|v| v)
    } else {
        response("usage", 2)
    };
    emit(&result, json, true);
    Some(ExitCode::from(result["exit"].as_u64().unwrap_or(3) as u8))
}
