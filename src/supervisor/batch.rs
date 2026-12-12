//! Named actions and waits share the Supervisor's serialized event order.
//! Only dispatch and state comparisons run here. The socket worker owns I/O.
use super::{
    CheckState, DesiredState, Inbox, Lifecycle, ProjectSnapshot, RunTrigger, SupervisorHandle,
    core::Core,
};
use crate::{control::Action, model::ProcessKind};
use crossbeam_channel::{Receiver, Sender};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(crate) struct Client(Sender<Inbox>);

impl SupervisorHandle {
    pub(crate) fn client(&self) -> Client {
        Client(self.inbox.clone())
    }
}

impl Client {
    pub(crate) fn snapshot(&self) -> Option<ProjectSnapshot> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.0.send(Inbox::Snapshot(tx)).ok()?;
        rx.recv_timeout(super::SNAPSHOT_WAIT).ok()
    }
    pub(crate) fn request(
        &self,
        action: Action,
        names: Vec<String>,
        ready: bool,
        wait: Option<Duration>,
    ) -> Option<Ticket> {
        let (tx, rx) = crossbeam_channel::bounded(names.len() + 1);
        let canceled = Arc::new(AtomicBool::new(false));
        self.0
            .send(Inbox::Batch(Request {
                action,
                names,
                ready,
                deadline: wait.map(|w| Instant::now() + w),
                tx,
                canceled: canceled.clone(),
            }))
            .ok()?;
        Some(Ticket {
            rx,
            canceled,
            inbox: self.0.clone(),
        })
    }
}

pub(crate) struct Ticket {
    pub rx: Receiver<Reply>,
    canceled: Arc<AtomicBool>,
    inbox: Sender<Inbox>,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Release);
        let _ = self.inbox.send(Inbox::Prune);
    }
}
pub(super) struct Request {
    action: Action,
    names: Vec<String>,
    ready: bool,
    deadline: Option<Instant>,
    tx: Sender<Reply>,
    canceled: Arc<AtomicBool>,
}
pub(crate) enum Reply {
    Dispatch(Vec<Target>),
    Finished(Target),
}

#[derive(Clone, serde::Serialize)]
pub(crate) struct Target {
    #[serde(skip)]
    pub index: Option<usize>,
    #[serde(skip)]
    pub readiness: Option<Box<super::ReadinessStatus>>,
    pub name: String,
    pub result: &'static str,
    pub reason: Option<&'static str>,
    pub previous_run: Option<u64>,
    pub run: Option<u64>,
    pub first_run: Option<u64>,
    pub exit_code: Option<i32>,
    pub blocked_on: Option<(String, &'static str)>,
    pub failure: Option<&'static str>,
}

struct Pending {
    index: usize,
    intent: u64,
    target: Target,
    minimum: u64,
    cleanup_failures: u64,
}
pub(super) struct Watch {
    pending: Vec<Pending>,
    stop: bool,
    pub deadline: Instant,
    tx: Sender<Reply>,
    canceled: Arc<AtomicBool>,
}

impl Core {
    fn validate(&self, i: usize, action: Action, ready: bool) -> Result<bool, &'static str> {
        use Lifecycle::*;
        let entry = &self.lifecycles[i];
        if self.shutdown_in_progress() {
            return Err("shutdown");
        }
        if entry.cleanup_unconfirmed {
            return if action == Action::Stop {
                Ok(true)
            } else {
                Err("cleanup_unconfirmed")
            };
        }
        if action == Action::Stop {
            let cleanup = entry.cleanup_decision();
            let may_retry = !cleanup.automatic_restart_suppressed
                && (cleanup.unhealthy
                    || (cleanup.timed_out
                        && self.project.processes()[i].restart.policy
                            != crate::model::RestartPolicy::Never));
            return Ok(entry.desired == DesiredState::Running
                || (entry.current_run.is_some() && (entry.lifecycle != Stopping || may_retry)));
        }
        if !self.is_enabled(i) {
            return Err("disabled");
        }
        if ready && self.project.processes()[i].readiness.is_none() {
            return Err("no_readiness_check");
        }
        if action == Action::Wait {
            return Ok(false);
        }
        match entry.lifecycle {
            // A queued replacement has not read the new code yet. Join it
            // without issuing a second stop or changing the original intent.
            Stopping
                if entry.desired == DesiredState::Running
                    && entry.cleanup_decision().replacement =>
            {
                Ok(false)
            }
            Stopping => Err("stopping"),
            Starting | Running | Waiting | RestartBackoff => Ok(action == Action::Restart),
            Idle | Stopped | Done => Ok(true),
        }
    }

    pub(super) fn dispatch(&mut self, request: Request, watches: &mut Vec<Watch>) {
        let Request {
            names,
            action,
            ready,
            deadline,
            tx,
            canceled,
        } = request;
        let mut targets: Vec<_> = names
            .into_iter()
            .map(|name| {
                let index = self.project.process_index(&name);
                let decision = index
                    .ok_or("unknown_process")
                    .and_then(|i| self.validate(i, action, ready));
                let previous_run =
                    index.and_then(|i| self.lifecycles[i].current_run.map(|r| r.get()));
                let result = match decision {
                    Ok(true) => "accepted",
                    Ok(false) => "unchanged",
                    Err(_) => "rejected",
                };
                Target {
                    index,
                    name,
                    result,
                    reason: decision.err(),
                    readiness: None,
                    previous_run,
                    run: previous_run,
                    first_run: None,
                    exit_code: None,
                    blocked_on: None,
                    failure: None,
                }
            })
            .collect();
        if action != Action::Wait && targets.iter().any(|t| t.reason.is_some()) {
            for t in &mut targets {
                if t.reason.is_none() {
                    t.result = "skipped";
                }
            }
            let _ = tx.try_send(Reply::Dispatch(targets));
            return;
        }
        let mut changed = vec![false; self.lifecycles.len()];
        let mut pending = Vec::new();
        for target in &mut targets {
            if target.reason.is_some() {
                continue;
            }
            let i = target.index.unwrap();
            let entry = &self.lifecycles[i];
            changed[i] = target.result == "accepted";
            // Validation admits a Stopping start/restart only when it joins
            // a replacement. Neither request can succeed on the retiring Run.
            let minimum = if matches!(action, Action::Start | Action::Restart)
                && (changed[i] || entry.lifecycle == Lifecycle::Stopping)
            {
                entry.next_run
            } else if let Some(id) = target.previous_run {
                id
            } else if matches!(entry.lifecycle, Lifecycle::Waiting | Lifecycle::Idle) {
                entry.next_run
            } else {
                entry.next_run.saturating_sub(1)
            };
            if deadline.is_some() {
                pending.push(Pending {
                    index: i,
                    intent: 0,
                    target: target.clone(),
                    minimum,
                    cleanup_failures: entry.cleanup_failures,
                });
            }
        }
        // The worker can time out while this request is still in the inbox.
        // Once admitted, an action runs even if the caller stops waiting.
        if canceled.load(Ordering::Acquire) {
            return;
        }
        if changed.iter().any(|&v| v) {
            self.apply_batch(&changed, action);
        }
        for t in &mut targets {
            if t.result == "accepted" && action != Action::Stop {
                t.run = self.lifecycles[t.index.unwrap()]
                    .current_run
                    .map(|id| id.get())
                    .filter(|id| Some(*id) != t.previous_run);
            }
        }
        if tx.try_send(Reply::Dispatch(targets)).is_err() {
            return;
        }
        if let Some(deadline) = deadline {
            for p in &mut pending {
                p.intent = self.lifecycles[p.index].intent;
                p.target.run = None;
            }
            watches.push(Watch {
                pending,
                deadline,
                tx,
                stop: action == Action::Stop,
                canceled,
            });
        }
    }

    fn apply_batch(&mut self, changed: &[bool], action: Action) {
        if action == Action::Stop {
            for (i, &stop) in changed.iter().enumerate() {
                if stop {
                    self.stop_at(i);
                    self.lifecycles[i].suppress_replacement();
                }
            }
            return;
        }
        let snapshot = self.snapshot();
        let scheduled = super::project_actions::dependencies(&snapshot.processes, changed);
        for (i, &direct) in changed.iter().enumerate() {
            if !scheduled[i] && !direct {
                continue;
            }
            let e = &mut self.lifecycles[i];
            if direct {
                // Invalidate both One-shot conditions before *any* scheduling.
                if e.lifecycle == Lifecycle::Done {
                    e.lifecycle = Lifecycle::Stopped;
                }
                if action == Action::Restart {
                    let trigger = if snapshot.processes[i].kind == ProcessKind::OneShot {
                        RunTrigger::Rerun
                    } else {
                        RunTrigger::Restart
                    };
                    e.require_running(trigger);
                    self.prepare_replacement(i, trigger);
                } else {
                    e.prepare_start_request(RunTrigger::Manual);
                    e.require_running(RunTrigger::Manual);
                }
            } else {
                if e.current_run.is_none() && e.lifecycle == Lifecycle::Stopped {
                    e.prepare_start_request(RunTrigger::Manual);
                }
                e.require_running(RunTrigger::Dependency);
            }
        }
        self.evaluate();
    }
}

impl Watch {
    pub(super) fn update(&mut self, core: &Core, now: Instant) -> bool {
        if self.canceled.load(Ordering::Acquire) {
            return false;
        }
        self.pending.retain_mut(|p| {
            let Some(result) = p.observe(core, self.stop, now >= self.deadline) else {
                return true;
            };
            p.target.result = result;
            let _ = self.tx.try_send(Reply::Finished(p.target.clone()));
            false
        });
        !self.pending.is_empty()
    }
}

impl Pending {
    fn observe(&mut self, core: &Core, stop: bool, expired: bool) -> Option<&'static str> {
        let i = self.index;
        let entry = &core.lifecycles[i];
        let t = &mut self.target;
        if core.shutdown_in_progress() {
            return Some("session_lost");
        }
        if entry.intent != self.intent {
            return Some("superseded");
        }
        // Run IDs are consecutive per Process. A range retains every retry
        // even when the eight most recent summaries have already rolled over.
        if let Some(run) = entry
            .current_run
            .map(|id| id.get())
            .filter(|&id| id >= self.minimum)
        {
            t.run = Some(run);
            t.first_run.get_or_insert(run);
        }
        if entry.current_run.is_none()
            && let Some(last) = entry.runs.back().filter(|r| r.run_id >= self.minimum)
        {
            t.run = Some(last.run_id);
            t.first_run.get_or_insert(last.run_id);
            t.exit_code = last.exit_code;
        } else {
            t.exit_code = None;
        }
        t.failure = entry.failure.as_ref().map(|f| f.kind.label());
        if entry.cleanup_failures != self.cleanup_failures {
            return Some("cleanup_unconfirmed");
        }
        if stop {
            if entry.desired == DesiredState::Running {
                return Some("superseded");
            }
            if entry.current_run.is_none() {
                return Some("stopped");
            }
        } else if !core.is_enabled(i) {
            return Some("disabled");
        } else if entry.lifecycle == Lifecycle::Done
            && entry.current_run.is_none()
            && t.run.is_some()
        {
            return Some("completed");
        } else if entry.lifecycle == Lifecycle::Running
            && core.project.processes()[i].kind == ProcessKind::Service
            && t.run.is_some()
        {
            match entry.readiness.as_ref().map(|r| r.state()) {
                None => return Some("running"),
                Some(CheckState::Passing) => return Some("ready"),
                _ => {}
            }
        } else if entry.current_run.is_none()
            && (entry.awaiting_manual_restart || entry.desired == DesiredState::Stopped)
        {
            // A failed startup can temporarily set Desired State to Stopped.
            // Cleanup decides whether the same request gets another Run.
            return Some(if t.failure == Some("restart_limit") {
                "exhausted"
            } else if t.failure.is_some() {
                "failed"
            } else if entry.lifecycle == Lifecycle::Idle {
                "idle"
            } else {
                "stopped"
            });
        }
        if entry.lifecycle == Lifecycle::Waiting
            && let Some((name, condition, reason)) = blocker(core, i, expired)
        {
            t.blocked_on = Some((name, condition));
            t.reason = reason;
            if reason.is_some() {
                return Some("blocked");
            }
        }
        if expired {
            if let (Some(tracking), Some(config)) =
                (&entry.readiness, &core.project.processes()[i].readiness)
                && t.run.is_some()
            {
                t.readiness = Some(Box::new(tracking.snapshot(config, core.now_ms())));
            }
            return Some("timeout");
        }
        None
    }
}

/// Only a Dependency that needs a new manual decision ends a wait early.
/// A failing check on a live Run and an automatic backoff can still recover.
fn blocker(
    core: &Core,
    root: usize,
    expired: bool,
) -> Option<(String, &'static str, Option<&'static str>)> {
    let mut queue = vec![root];
    let mut visited = std::collections::HashSet::new();
    let mut first = None;
    while let Some(i) = queue.pop() {
        if !visited.insert(i) {
            continue;
        }
        for (index, dependency) in core.project.resolved_dependencies(i) {
            let entry = &core.lifecycles[index];
            let reason = if !core.is_enabled(index) {
                "disabled"
            } else if core.condition_satisfied(index, dependency.condition) {
                continue;
            } else if entry.cleanup_unconfirmed {
                "cleanup_unconfirmed"
            } else if entry.awaiting_manual_restart
                || (entry.current_run.is_none()
                    && entry.desired == DesiredState::Stopped
                    && entry.restart_backoff.is_none())
            {
                entry
                    .failure
                    .as_ref()
                    .map_or("stopped", |failure| failure.kind.label())
            } else {
                if expired && first.is_none() {
                    first = Some((dependency.name.clone(), dependency.condition.label(), None));
                }
                if entry.lifecycle == Lifecycle::Waiting {
                    queue.push(index);
                }
                continue;
            };
            return Some((
                dependency.name.clone(),
                dependency.condition.label(),
                Some(reason),
            ));
        }
    }
    first
}
