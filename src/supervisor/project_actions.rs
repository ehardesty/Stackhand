//! Whole-Project requests are one scheduler transaction. Never release a
//! dependent while a targeted prerequisite is still about to be replaced.
use super::{DesiredState, Lifecycle, ProcessSnapshot, RunTrigger, core::Core};
use crate::model::ProcessKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectAction {
    StartDefault,
    StartAll,
    StopAll,
    RestartActive,
    RetryFailed,
}

impl ProjectAction {
    pub(crate) fn targets(self, p: &ProcessSnapshot) -> bool {
        use Lifecycle::*;
        match self {
            Self::StopAll => p.current_run.is_some() || p.desired == DesiredState::Running,
            _ if !p.enabled => false,
            Self::StartDefault | Self::StartAll => {
                (self == Self::StartAll || p.autostart)
                    && p.current_run.is_none()
                    && matches!(p.lifecycle, Idle | Stopped | Waiting)
            }
            Self::RestartActive => {
                p.kind == ProcessKind::Service
                    && p.current_run.is_some()
                    && matches!(p.lifecycle, Starting | Running)
            }
            Self::RetryFailed => {
                p.current_run.is_none() && p.failure.is_some() && p.lifecycle == Stopped
            }
        }
    }
}
impl Core {
    pub(super) fn project_action(&mut self, action: ProjectAction) {
        if self.shutdown_in_progress() {
            return;
        }
        if action == ProjectAction::StopAll {
            for i in 0..self.lifecycles.len() {
                self.stop_at(i);
                self.lifecycles[i].suppress_replacement();
            }
            return;
        }
        let snapshot = self.snapshot();
        let mut targets = vec![false; self.lifecycles.len()];
        let mut pending = Vec::new();
        for (i, p) in snapshot.processes.iter().enumerate() {
            if action.targets(p) {
                targets[i] = true;
                pending.push(i);
            }
        }
        // A completed One-shot still satisfies its gate. Repeating a setup
        // command with side effects requires an explicit single rerun.
        let mut visited = vec![false; targets.len()];
        while let Some(i) = pending.pop() {
            let p = &snapshot.processes[i];
            if visited[i] || !p.enabled || p.lifecycle == Lifecycle::Done {
                continue;
            }
            visited[i] = true;
            if !targets[i]
                && !matches!(
                    p.lifecycle,
                    Lifecycle::Idle | Lifecycle::Stopped | Lifecycle::Waiting
                )
            {
                continue;
            }
            pending.extend(
                self.project
                    .resolved_dependencies(i)
                    .map(|(index, _)| index),
            );
            if action == ProjectAction::RestartActive && targets[i] {
                self.prepare_replacement(i, RunTrigger::Restart);
            } else {
                let trigger = if targets[i] {
                    RunTrigger::Manual
                } else {
                    RunTrigger::Dependency
                };
                let entry = &mut self.lifecycles[i];
                // A new explicit request can release an exhausted dependency.
                if p.failure.is_some() || targets[i] {
                    entry.prepare_start_request(RunTrigger::Manual);
                }
                entry.require_running(trigger);
            }
        }
        self.evaluate();
    }
}
