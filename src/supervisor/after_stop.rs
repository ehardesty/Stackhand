//! The Run worker keeps the reservation while a single non-interactive
//! after_stop command owns its own Process Tree. No hook spawns another hook.
use super::{
    exec::EXEC_CLEANUP_LADDER,
    run_record::RunRecord,
    runtime::drain_retained_output,
    seam::{FinishedRun, StartIntent},
};
use crate::output::ProcessOutput;
use crate::runtime::{
    OwnedRun, RunRuntime, RunStartRequest, RunTransport, SpawnCommand, root_exit_pending,
};
use std::{
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const CLEANUP: Duration = Duration::from_secs(2);
// Leave the Supervisor time to consume Finished before expiring the wave.
const REPORT_MARGIN: Duration = Duration::from_millis(100);
const POLL: Duration = Duration::from_millis(10);

pub(super) struct Cleanup {
    command: SpawnCommand,
    timeout: Duration,
    success: Vec<i32>,
    output: Arc<ProcessOutput>,
    previous: Option<JoinHandle<()>>,
}

impl Cleanup {
    pub fn capture(
        intent: StartIntent,
        output: Arc<ProcessOutput>,
        previous: Option<JoinHandle<()>>,
    ) -> Option<Self> {
        let (hook, shell) = *intent.after_stop?;
        let (program, args) = hook.command.resolve(&shell);
        let mut command = SpawnCommand::new(program)
            .with_current_dir(hook.working_dir.unwrap_or(intent.working_dir));
        for arg in args {
            command = command.arg(arg);
        }
        for key in intent.env_remove {
            command = command.without_env(key);
        }
        for (key, value) in intent.env {
            if !hook.environment.contains_key(&key) {
                command = command.with_env(key, value);
            }
        }
        for (key, value) in hook.environment {
            command = match value {
                Some(value) => command.with_env(key, value),
                None => command.without_env(key),
            };
        }
        Some(Self {
            command,
            timeout: hook.timeout,
            success: hook.success_exit_codes,
            output,
            previous,
        })
    }

    /// Return ownership to the Run's existing cleanup retry path only when
    /// the hook itself has a tree that couldn't be confirmed stopped.
    pub fn execute(self, record: &RunRecord, finished: &mut FinishedRun) -> Option<OwnedRun> {
        let id = finished.run_id.get();
        let output = Arc::clone(&self.output);
        let (failure, held) = self.run(record, finished);
        let label = match failure {
            None => "completed".to_owned(),
            Some(reason) => {
                finished.detail = Some(format!("after_stop: {reason}"));
                format!("failed: {reason}")
            }
        };
        output.hook_marker(id, format!("── after_stop · Run {id} · {label} ──"));
        held
    }

    fn run(
        self,
        record: &RunRecord,
        finished: &mut FinishedRun,
    ) -> (Option<String>, Option<OwnedRun>) {
        // The main Run owner has already joined its readers, so drain their
        // final queued chunks before inserting the hook delimiter.
        if let Some(previous) = self.previous {
            let _ = previous.join();
        }
        let id = finished.run_id.get();
        self.output
            .hook_marker(id, format!("── after_stop · Run {id} ──"));
        let deadline = Instant::now() + self.timeout;
        if record.project_deadline().is_some_and(|end| {
            end.saturating_duration_since(Instant::now()) <= CLEANUP + REPORT_MARGIN
        }) {
            return (
                Some("skipped, insufficient Project shutdown time".into()),
                None,
            );
        }
        let (events, _rx) = mpsc::channel();
        let (output, rx) = crate::runtime::output_channel();
        let request = RunStartRequest {
            process_id: finished.process_id,
            run_id: finished.run_id,
            command: self.command,
            transport: RunTransport::Pipe { output },
            events,
            ladder: EXEC_CLEANUP_LADDER,
            metrics_interval: None,
            output_observer: None,
        };
        let mut run = match RunRuntime.start(request) {
            Ok(run) => run,
            Err(err) => return (Some(format!("spawn failed: {err}")), None),
        };
        let drain = drain_retained_output(rx, self.output);
        let root = run.root_pid();
        let reason = loop {
            let now = Instant::now();
            if record
                .project_deadline()
                .is_some_and(|end| end.saturating_duration_since(now) <= CLEANUP + REPORT_MARGIN)
            {
                break Some("Project shutdown deadline");
            }
            if now >= deadline {
                break Some("timed out");
            }
            let Some(pid) = root else {
                break Some("missing root PID");
            };
            if root_exit_pending(pid) {
                break None;
            }
            thread::sleep(POLL.min(deadline.saturating_duration_since(now)));
        };
        let end = Instant::now() + CLEANUP;
        let end = record
            .project_deadline()
            .map_or(end, |d| d.checked_sub(REPORT_MARGIN).unwrap_or(d).min(end));
        let result = if reason.is_none() {
            run.wait_until(end)
        } else {
            run.shutdown_until(end)
        };
        let outcome = match result {
            Ok(outcome) if outcome.cleanup_confirmed => outcome,
            other => {
                finished.cleanup_confirmed = false;
                let detail = match other {
                    Ok(outcome) => {
                        finished.remaining_pids = outcome.remaining_pids;
                        "Process Tree cleanup unconfirmed".to_string()
                    }
                    Err(err) => format!("cleanup failed: {err}"),
                };
                return (Some(detail), Some(run));
            }
        };
        let _ = drain.join();
        let failure = match (reason, outcome.exit_code) {
            (Some(reason), _) => Some(reason.to_owned()),
            (None, Some(code)) if self.success.contains(&code) => None,
            (None, Some(code)) => Some(format!("exited with code {code}")),
            (None, None) => Some("ended without an exit code".into()),
        };
        (failure, None)
    }
}
