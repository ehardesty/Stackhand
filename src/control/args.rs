use std::collections::HashSet;
use std::time::Duration;

pub(super) const HELP: &str =
    "stackhand [PROJECT] [--profile NAME] [--override PATH] [--no-autostart]
stackhand config validate|show|explain ...
stackhand sessions
stackhand status [NAME...] | why NAME
stackhand logs [NAME...] [--filter TERMS] [--run N|latest|previous]
               [--since 5m] [--tail N] [--follow]
stackhand logs --cursor | logs [NAME...] --after CURSOR
               [--filter TERMS] [--run N|latest|previous] [--follow]
stackhand wait NAME... [--ready] [--timeout 60s]
stackhand start|stop|restart NAME... [--wait [--ready] [--timeout 60s]]

Live commands accept --json and (except sessions) --session ID.
Use a full session ID or a unique prefix of at least 8 hex digits.
They use an existing TUI. Use ./status for a Project named status.
Logs may contain secrets. See docs/cli.md for limits and exit codes.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Start,
    Stop,
    Restart,
    Wait,
}
impl Action {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Wait => "wait",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Command {
    Sessions,
    Status,
    Why,
    Logs,
    Operate(Action),
}

impl Command {
    pub(super) fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "sessions" => Self::Sessions,
            "status" => Self::Status,
            "why" => Self::Why,
            "logs" => Self::Logs,
            "start" => Self::Operate(Action::Start),
            "stop" => Self::Operate(Action::Stop),
            "restart" => Self::Operate(Action::Restart),
            "wait" => Self::Operate(Action::Wait),
            _ => return None,
        })
    }
}

#[derive(Default)]
pub(crate) struct Logs {
    pub(crate) cursor: bool,
    pub(crate) after: Option<String>,
    pub(crate) follow: bool,
    pub(crate) tail: Option<usize>,
    pub(crate) filter: Option<String>,
    pub(crate) since: Option<Duration>,
    pub(crate) run: Option<String>,
}
pub(super) struct Args {
    pub command: Command,
    pub session: Option<String>,
    pub names: Vec<String>,
    pub logs: Logs,
    pub wait: Option<Duration>,
    pub ready: bool,
}

fn duration(value: &str) -> Option<Duration> {
    let (n, multiplier) = [("ms", 1), ("s", 1000), ("m", 60000), ("h", 3600000)]
        .into_iter()
        .find_map(|(suffix, m)| value.strip_suffix(suffix).map(|n| (n, m)))?;
    Some(Duration::from_millis(
        n.parse::<u64>().ok()?.checked_mul(multiplier)?,
    ))
}

pub(super) const SHORT_ID: usize = 8;

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Args {
    pub(super) fn parse(words: &[String]) -> Option<Self> {
        let mut args = words.iter().map(String::as_str).peekable();
        let mut session = None;
        if args.peek() == Some(&"--session") {
            args.next();
            session = Some(args.next()?.to_owned());
        }
        let command = Command::parse(args.next()?)?;
        let logs = command == Command::Logs;
        let action = matches!(command, Command::Operate(_));
        let mut names = Vec::new();
        let mut seen = HashSet::new();
        let mut flags = HashSet::new();
        let mut wait = command == Command::Operate(Action::Wait);
        let mut ready = false;
        let mut timeout = None;
        let mut l = Logs::default();
        let mut positional = false;
        while let Some(word) = args.next() {
            if positional || !word.starts_with('-') {
                if word.is_empty() || word.len() > 1024 {
                    return None;
                }
                if seen.insert(word) {
                    names.push(word.to_owned());
                }
                continue;
            }
            if !flags.insert(word) {
                return None;
            }
            let mut value = || {
                args.next()
                    .filter(|s| !s.is_empty() && !s.starts_with("--"))
            };
            match word {
                "--" => positional = true,
                "--json" => {}
                "--session" if session.is_none() => session = Some(value()?.to_owned()),
                "--ready" if action && command != Command::Operate(Action::Stop) => ready = true,
                "--timeout" if action => {
                    timeout = Some(duration(value()?).filter(|d| *d <= Duration::from_hours(24))?)
                }
                "--wait" if action && !wait => wait = true,
                "--follow" if logs => l.follow = true,
                "--cursor" if logs => l.cursor = true,
                "--after" if logs => l.after = Some(value()?.to_owned()),
                "--since" if logs => l.since = Some(duration(value()?)?),
                "--filter" if logs => l.filter = Some(value()?.to_owned()),
                "--tail" if logs => {
                    l.tail = Some(value()?.parse().ok().filter(|v| (1..=1000).contains(v))?)
                }
                "--run" if logs => {
                    let run = value()?;
                    if !matches!(run, "latest" | "previous") && run.parse::<u64>().ok()? == 0 {
                        return None;
                    }
                    l.run = Some(run.into());
                }
                _ => return None,
            }
        }
        if names.len() > 256
            || session.as_deref().is_some_and(|s| {
                !(SHORT_ID..=32).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_hexdigit())
            })
            || (command == Command::Sessions && (!names.is_empty() || session.is_some()))
            || (command == Command::Why && names.len() != 1)
            || (action && names.is_empty())
            || (!wait && (ready || timeout.is_some()))
            || (l.cursor
                && (!names.is_empty()
                    || l.after.is_some()
                    || l.follow
                    || l.filter.is_some()
                    || l.since.is_some()
                    || l.tail.is_some()
                    || l.run.is_some()))
            || (l.after.is_some() && (l.tail.is_some() || l.since.is_some()))
        {
            return None;
        }
        Some(Self {
            command,
            session: session.map(|s| s.to_ascii_lowercase()),
            names,
            logs: l,
            wait: wait.then_some(timeout.unwrap_or(Duration::from_secs(60))),
            ready,
        })
    }
}
