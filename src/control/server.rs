use super::{
    Action, Args, Command, REQUEST_LIMIT, VERSION, read_frame, registry, response, write_frame,
};
use crate::supervisor::{
    OutputViews,
    batch::{Client, Reply, Target},
};
use parking_lot::Mutex;
use rustix::event::{PollFd, PollFlags, poll};
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

struct Host {
    id: String,
    client: Client,
    outputs: Arc<OutputViews>,
    notice: Mutex<Option<(Instant, String)>>,
    closed: AtomicBool,
}
pub(crate) struct Server {
    host: Arc<Host>,
    listener: Option<thread::JoinHandle<()>>,
    profile: Arc<Mutex<Option<String>>>,
    wake: UnixStream,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.host.closed.store(true, Ordering::Release);
        let _ = self.wake.shutdown(std::net::Shutdown::Write);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

impl Server {
    pub(crate) fn start(
        sources: crate::ResolutionSources,
        base_profile: String,
        client: Client,
        outputs: Arc<OutputViews>,
    ) -> io::Result<Self> {
        let (mut registration, listener) = registry::Registration::bind(sources, base_profile)?;
        let host = Arc::new(Host {
            id: registration.session.id.clone(),
            client,
            outputs,
            notice: Mutex::default(),
            closed: AtomicBool::new(false),
        });
        let profile = Arc::new(Mutex::new(registration.session.profile.clone()));
        let selected = Arc::clone(&profile);
        // Wake the listener for Profile changes or Drop without polling an idle TUI.
        let (wake, mut changes) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        let owner = host.clone();
        let listener = thread::Builder::new()
            .name("stackhand-cli".into())
            .spawn(move || {
                while !host.closed.load(Ordering::Acquire) {
                    let mut fds = [
                        PollFd::new(&listener, PollFlags::IN),
                        PollFd::new(&changes, PollFlags::IN),
                    ];
                    match poll(&mut fds, None) {
                        Err(rustix::io::Errno::INTR) => continue,
                        Err(_) => break,
                        Ok(_) => {}
                    }
                    if !fds[1].revents().is_empty() {
                        let mut bytes = [0; 128];
                        if !matches!(changes.read(&mut bytes), Ok(n) if n > 0) {
                            break;
                        }
                        registration.session.profile.clone_from(&selected.lock());
                        if registration.publish().is_err() {
                            break;
                        }
                        continue;
                    }
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            // One owner, one listener and at most sixteen workers.
                            if Arc::strong_count(&host) >= 18 {
                                // A full listener is still alive. Never block accepting
                                // the next connection to deliver the overload notice.
                                if registry::same_user(&stream).is_ok()
                                    && stream.set_nonblocking(true).is_ok()
                                {
                                    let mut busy = response("busy", 3);
                                    busy["session"] = json!(host.id);
                                    let _ = write_frame(&mut stream, &busy);
                                }
                                continue;
                            }
                            let host = host.clone();
                            let _ = thread::Builder::new()
                                .name("stackhand-request".into())
                                .spawn(move || {
                                    let _ = host.serve(stream);
                                });
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            host: owner,
            profile,
            wake,
            listener: Some(listener),
        })
    }

    pub(crate) fn short_id(&self) -> &str {
        &self.host.id[..super::args::SHORT_ID]
    }

    pub(crate) fn sync_profile(&self, profile: &Option<String>) {
        let mut current = self.profile.lock();
        if *current != *profile {
            current.clone_from(profile);
            // If the socket is full there is already a wakeup pending.
            let _ = (&self.wake).write(&[1]);
        }
    }

    pub(crate) fn notice(&self) -> Option<String> {
        if self.listener.as_ref().is_some_and(|t| t.is_finished()) {
            return Some("CLI unavailable".into());
        }
        self.host
            .notice
            .lock()
            .as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(8))
            .map(|(_, text)| text.clone())
    }
}

fn disconnected(stream: &UnixStream) -> bool {
    let mut byte = 0u8;
    // SAFETY: valid descriptor, one writable byte. A second frame is invalid.
    let n = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    n >= 0
        || !matches!(
            io::Error::last_os_error().kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
        )
}

impl Host {
    fn serve(&self, mut stream: UnixStream) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        registry::same_user(&stream)?;
        let hello = json!({"version":VERSION,"session":self.id});
        write_frame(&mut stream, &hello)?;
        let (version, id, request_id, words): (u32, String, String, Vec<String>) =
            read_frame(&mut stream, REQUEST_LIMIT, Duration::from_secs(2))?;
        let mut result = if version != VERSION {
            response("incompatible", 3)
        } else if id != self.id || self.closed.load(Ordering::Acquire) {
            response("session_lost", 3)
        } else if let Some(args) =
            Args::parse(&words).filter(|a| a.session.as_ref().is_none_or(|v| v == &id))
            && super::args::valid_id(&request_id)
        {
            match args.command {
                Command::Operate(action) => self.operate(&stream, &request_id, args, action),
                Command::Sessions => response("usage", 2),
                _ => self.inspect(args),
            }
        } else {
            response("usage", 2)
        };
        result["session"] = json!(self.id);
        result["request_id"] = json!(request_id);
        write_frame(&mut stream, &result)
    }

    fn inspect(&self, args: Args) -> Value {
        let Some(snapshot) = self.client.snapshot() else {
            return response("session_lost", 3);
        };
        let unknown = args
            .names
            .iter()
            .filter(|n| snapshot.named(n).is_none())
            .collect::<Vec<_>>();
        if !unknown.is_empty() {
            let mut r = response("unknown_process", 1);
            r["unknown"] = json!(unknown);
            return r;
        }
        let indices = snapshot
            .processes
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                (args.names.is_empty() || args.names.contains(&p.name)).then_some(i)
            })
            .collect::<Vec<_>>();
        let body = if args.command == Command::Logs {
            match self
                .outputs
                .query(&self.id, &snapshot, &indices, &args.logs)
            {
                Ok(body) => body,
                Err(e) => return response(e, 1),
            }
        } else {
            super::status::inspect(&snapshot, &indices, args.command == Command::Why)
        };
        let mut result = if body["gap"].as_array().is_some_and(|g| !g.is_empty()) {
            response("gap", 1)
        } else if !args.names.is_empty()
            && body["unavailable"]
                .as_array()
                .is_some_and(|u| !u.is_empty())
        {
            response("run_unavailable", 1)
        } else {
            response("ok", 0)
        };
        result
            .as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        result
    }

    fn operate(&self, stream: &UnixStream, id: &str, args: Args, action: Action) -> Value {
        let Some(ticket) = self
            .client
            .request(action, args.names, args.ready, args.wait)
        else {
            return response("session_lost", 3);
        };
        let Ok(Reply::Dispatch(mut targets)) = ticket.rx.recv_timeout(Duration::from_secs(2))
        else {
            return response("unknown_outcome", 3);
        };
        let mut pending = 0;
        let mut notices = Vec::new();
        for t in &mut targets {
            if matches!(t.result, "rejected" | "skipped") {
                continue;
            }
            if action != Action::Wait {
                let run = t.run.or(t.previous_run);
                let suffix = match (action, t.previous_run, t.run) {
                    (Action::Restart, Some(old), Some(_)) if t.result == "unchanged" => {
                        format!(" joining replacement of #{old}")
                    }
                    (Action::Restart, Some(old), None) => format!(" replacing #{old}"),
                    (_, _, Some(current)) => format!(" #{current}"),
                    _ => String::new(),
                };
                let label = format!("{}{} {}", t.name, suffix, t.result);
                notices.push(label.clone());
                if let Some(output) = t.index.and_then(|i| self.outputs.for_process(i as u32)) {
                    output.cli_marker(run, format!("CLI {id} {} {label}", action.label()));
                }
            }
            if args.wait.is_some() {
                pending += 1;
                t.result = "pending";
            }
        }
        if !notices.is_empty() {
            *self.notice.lock() = Some((
                Instant::now(),
                format!("CLI {} {} {}", &id[..8], action.label(), notices.join(", ")),
            ));
        }
        while pending > 0 {
            match ticket.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Reply::Finished(t)) => {
                    let Some(slot) = targets.iter_mut().find(|s| s.index == t.index) else {
                        break;
                    };
                    *slot = t;
                    pending -= 1;
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout)
                    if !self.closed.load(Ordering::Acquire) && !disconnected(stream) =>
                {
                    continue;
                }
                _ => break,
            }
        }
        for t in &mut targets {
            if t.result == "pending" {
                t.result = "session_lost";
            }
        }
        outcomes(action, targets)
    }
}

fn outcomes(action: Action, targets: Vec<Target>) -> Value {
    let mut r = if targets.iter().any(|t| t.result == "session_lost") {
        response("session_lost", 3)
    } else if targets.iter().any(|t| t.result == "timeout") {
        response("timeout", 4)
    } else if targets.iter().all(|t| {
        matches!(
            t.result,
            "accepted" | "unchanged" | "ready" | "running" | "completed"
        ) || (t.result == "stopped" && action == Action::Stop)
    }) {
        response("ok", 0)
    } else {
        response("failed", 1)
    };
    r["targets"] = json!(targets);
    for (index, target) in targets.iter().enumerate() {
        if let Some(check) = target.readiness.as_deref() {
            r["targets"][index]["readiness"] = super::status::readiness(check);
        }
    }
    r
}
