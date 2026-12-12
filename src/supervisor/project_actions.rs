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
    /// Direct targets plus the transitive prerequisites of the selected Profile.
    pub(crate) fn scheduled(self, processes: &[ProcessSnapshot]) -> Vec<bool> {
        let direct = processes
            .iter()
            .map(|p| self.targets(p))
            .collect::<Vec<_>>();
        if self == Self::StopAll {
            direct
        } else {
            dependencies(processes, &direct)
        }
    }

    pub(crate) fn targets(self, p: &ProcessSnapshot) -> bool {
        use Lifecycle::*;
        match self {
            Self::StopAll => p.current_run.is_some() || p.desired == DesiredState::Running,
            _ if !p.enabled => false,
            Self::StartDefault | Self::StartAll => {
                (self == Self::StartAll || p.autostart)
                    && (matches!(p.lifecycle, Idle | Stopped | Waiting)
                        || (p.lifecycle == Stopping
                            && p.desired == DesiredState::Stopped
                            && p.failure.is_none()))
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
        let scheduled = action.scheduled(&snapshot.processes);
        for (i, p) in snapshot.processes.iter().enumerate() {
            if !scheduled[i] {
                continue;
            }
            let target = action.targets(p);
            if action == ProjectAction::RestartActive && target {
                self.prepare_replacement(i, RunTrigger::Restart);
            } else {
                let trigger = if target {
                    RunTrigger::Manual
                } else {
                    RunTrigger::Dependency
                };
                let entry = &mut self.lifecycles[i];
                // A new explicit request can release an exhausted dependency.
                if p.current_run.is_none() && (target || p.lifecycle == Lifecycle::Stopped) {
                    entry.prepare_start_request(RunTrigger::Manual);
                }
                entry.require_running(trigger);
            }
        }
        self.evaluate();
    }
}

/// Include enabled prerequisites once, preserving completed setup work
/// unless the caller explicitly selected it.
pub(super) fn dependencies(processes: &[ProcessSnapshot], direct: &[bool]) -> Vec<bool> {
    let mut included = vec![false; processes.len()];
    let mut pending = direct
        .iter()
        .enumerate()
        .filter_map(|(i, &yes)| yes.then_some(i))
        .collect::<Vec<_>>();
    while let Some(i) = pending.pop() {
        let p = &processes[i];
        if included[i] || !p.enabled || (!direct[i] && p.lifecycle == Lifecycle::Done) {
            continue;
        }
        included[i] = true;
        pending.extend(p.dependencies.iter().map(|d| d.index));
    }
    included
}
