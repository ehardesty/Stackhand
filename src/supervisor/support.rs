//! Private test-only adapters: a scripted fake runtime and a fake clock.
//! They implement the same seams as the production adapters and never
//! become part of the external Supervisor interface.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::runtime::{ProcessId, RunId};
use crate::supervisor::FailureKind;
use crate::supervisor::clock::Clock;
use crate::supervisor::seam::{
    FinishedRun, ProbeIntent, ProbeScope, ProbeSeam, RunSeam, SeamEvent, SeamSender, StartIntent,
    WorkId,
};

/// One observable runtime action the Supervisor requested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Intent {
    Start {
        process_id: ProcessId,
        run_id: RunId,
    },
    Stop {
        process_id: ProcessId,
        run_id: RunId,
        deadline: Option<Instant>,
    },
    Cancel {
        process_id: ProcessId,
        run_id: RunId,
    },
}

/// A scripted runtime. It records every intent so tests assert emitted
/// runtime actions, and it can be told how Runs behave without any real
/// process work.
#[derive(Default)]
pub(crate) struct FakeRuntime {
    intents: Mutex<Vec<Intent>>,
    /// When set, every start reports a spawn failure instead of succeeding.
    pub(crate) fail_spawn: AtomicBool,
    /// When set, stop reports unconfirmed cleanup.
    pub(crate) fail_cleanup: AtomicBool,
    /// When set, every start also reports the spawn through the seam.
    pub(crate) report_spawn: AtomicBool,
    /// When set, stop intents remain pending until the test advances time.
    pub(crate) hold_stops: AtomicBool,
}

impl FakeRuntime {
    pub(crate) fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub(crate) fn set_fail_spawn(&self, value: bool) {
        self.fail_spawn.store(value, Ordering::Release);
    }

    pub(crate) fn set_report_spawn(&self, value: bool) {
        self.report_spawn.store(value, Ordering::Release);
    }

    pub(crate) fn set_hold_stops(&self, value: bool) {
        self.hold_stops.store(value, Ordering::Release);
    }

    pub(crate) fn intents(&self) -> Vec<Intent> {
        self.intents
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn record(&self, intent: Intent) {
        self.intents
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(intent);
    }
}

impl RunSeam for FakeRuntime {
    fn cancel(&self, process_id: ProcessId, run_id: RunId) {
        self.record(Intent::Cancel { process_id, run_id });
    }

    fn start(&self, intent: StartIntent, events: &SeamSender) {
        self.record(Intent::Start {
            process_id: intent.process_id,
            run_id: intent.run_id,
        });
        if self.fail_spawn.load(Ordering::Acquire) {
            events.send(SeamEvent::Failed {
                process_id: intent.process_id,
                run_id: intent.run_id,
                kind: FailureKind::Configuration,
                detail: "scripted spawn failure".to_string(),
            });
            return;
        }
        if self.report_spawn.load(Ordering::Acquire) {
            events.send(SeamEvent::Spawned {
                process_id: intent.process_id,
                run_id: intent.run_id,
                root_pid: Some(crate::runtime::OsPid::new(1)),
            });
        }
    }

    fn stop(
        &self,
        process_id: ProcessId,
        run_id: RunId,
        deadline: Option<Instant>,
        events: &SeamSender,
    ) {
        self.record(Intent::Stop {
            process_id,
            run_id,
            deadline,
        });
        if self.hold_stops.load(Ordering::Acquire) {
            return;
        }
        let cleanup_failed = self.fail_cleanup.load(Ordering::Acquire);
        events.send(SeamEvent::Finished(FinishedRun {
            process_id,
            run_id,
            exit_code: Some(0),
            intentional_stop: true,
            cleanup_confirmed: !cleanup_failed,
            detail: cleanup_failed.then(|| "scripted cleanup failure".to_string()),
            remaining_pids: cleanup_failed
                .then(|| crate::runtime::OsPid::new(99))
                .into_iter()
                .collect(),
        }));
    }
}

/// A controllable clock. Tests advance it explicitly; nothing in a test
/// depends on wall-clock sleeps. Readiness interval scheduling consumes it.
#[derive(Clone)]
pub(crate) struct FakeClock {
    now: Arc<Mutex<Instant>>,
}

impl FakeClock {
    pub(crate) fn new() -> Self {
        Self {
            now: Arc::new(Mutex::new(Instant::now())),
        }
    }

    pub(crate) fn advance(&self, by: Duration) {
        let mut now = self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *now += by;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        *self
            .now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Let tests keep a shared handle to the scripted runtime while the core
/// owns its boxed seam.
impl RunSeam for Arc<FakeRuntime> {
    fn cancel(&self, process_id: ProcessId, run_id: RunId) {
        (**self).cancel(process_id, run_id);
    }

    fn start(&self, intent: StartIntent, events: &SeamSender) {
        (**self).start(intent, events);
    }

    fn stop(
        &self,
        process_id: ProcessId,
        run_id: RunId,
        deadline: Option<Instant>,
        events: &SeamSender,
    ) {
        (**self).stop(process_id, run_id, deadline, events);
    }
}

/// A scripted probe runner. It records every dispatched attempt so tests
/// assert readiness scheduling; results arrive as scripted `Readiness`
/// events through [`Harness`](super::tests)'s event path.
#[derive(Default)]
pub(crate) struct FakeProbes {
    attempts: Mutex<Vec<(ProcessId, RunId)>>,
    requests: Mutex<Vec<ProbeIntent>>,
    cancellations: Mutex<Vec<(ProcessId, RunId, WorkId)>>,
    sender: Mutex<Option<SeamSender>>,
}

impl FakeProbes {
    pub(crate) fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The (process, run) identities of every dispatched attempt in order.
    pub(crate) fn attempts(&self) -> Vec<(ProcessId, RunId)> {
        self.attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn requests(&self) -> Vec<ProbeIntent> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn cancellations(&self) -> Vec<(ProcessId, RunId, WorkId)> {
        self.cancellations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Release one deferred result through the same event path as a
    /// production probe. Tests can release attempts in any order.
    pub(crate) fn release(
        &self,
        process_id: ProcessId,
        run_id: RunId,
        work_id: WorkId,
        attempt_id: crate::supervisor::seam::AttemptId,
        passing: bool,
        diagnostic: Option<String>,
    ) {
        let request = self
            .requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .find(|request| {
                request.process_id == process_id
                    && request.run_id == run_id
                    && request.work_id == work_id
                    && request.attempt_id == attempt_id
            })
            .cloned();
        let Some(request) = request else {
            return;
        };
        if let Some(sender) = self
            .sender
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .cloned()
        {
            let event = match request.scope {
                ProbeScope::Readiness => SeamEvent::Readiness {
                    process_id: request.process_id,
                    run_id: request.run_id,
                    work_id,
                    attempt_id,
                    passing,
                    diagnostic: diagnostic.map(Into::into),
                },
                ProbeScope::Liveness => SeamEvent::Liveness {
                    process_id: request.process_id,
                    run_id: request.run_id,
                    work_id,
                    attempt_id,
                    passing,
                    diagnostic: diagnostic.map(Into::into),
                },
            };
            sender.send(event);
        }
    }
}

impl ProbeSeam for FakeProbes {
    fn probe(&self, intent: ProbeIntent, events: &SeamSender) {
        self.attempts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((intent.process_id, intent.run_id));
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(intent);
        *self
            .sender
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(events.clone());
    }

    fn cancel(&self, process_id: ProcessId, run_id: RunId, work_id: WorkId) {
        self.cancellations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((process_id, run_id, work_id));
    }
}

impl ProbeSeam for Arc<FakeProbes> {
    fn probe(&self, intent: ProbeIntent, events: &SeamSender) {
        (**self).probe(intent, events);
    }

    fn cancel(&self, process_id: ProcessId, run_id: RunId, work_id: WorkId) {
        (**self).cancel(process_id, run_id, work_id);
    }
}
