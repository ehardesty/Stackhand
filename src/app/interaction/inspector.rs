//! Live inspection is read-only. Only the Supervisor evaluates startup gates.
use super::*;
use crate::{
    app::view_model::{format_age, row_state},
    supervisor::{ReadinessChildStatus, RunExitDisposition},
    tui::Dialog,
};
use ratatui::{style::Stylize, text::Line};

impl ProjectInteraction {
    pub(super) fn details(&mut self, s: &ProjectSnapshot, top: usize, link: usize) -> Dialog {
        let p = &s.processes[self.selected];
        let base = s.base_profile_name.as_str();
        let mut d = Dialog {
            title: format!("Details · {}", p.name),
            top,
            hint: "↑↓ scroll · Esc close".into(),
            ..Default::default()
        };
        let lines = &mut d.lines;
        lines.push(
            format!(
                "{} · desired {:?} · {} · {}",
                row_state(p).label(),
                p.desired,
                if p.enabled { "enabled" } else { "disabled" },
                if p.autostart {
                    "autostart"
                } else {
                    "manual start"
                }
            )
            .bold()
            .into(),
        );
        if let Some(run) = p.current_run {
            let pid = p.root_pid.map_or("pending".into(), |n| n.to_string());
            let age = p
                .run_started_at_ms
                .map_or("pending".into(), |n| format_age(s.now_ms.saturating_sub(n)));
            lines.push(
                format!(
                    "Run {run} · PID {pid} · {age} · Profile {}",
                    p.current_profile.as_deref().unwrap_or(base)
                )
                .into(),
            );
        }
        let budget = &p.automatic_restart_budget;
        lines.push(
            format!(
                "Automatic retries · {}/{}{}",
                budget.automatic_retries_used,
                budget.max_restarts,
                if budget.exhausted {
                    " · exhausted"
                } else {
                    ""
                }
            )
            .into(),
        );
        if let Some(b) = &p.restart_backoff {
            lines.push(
                format!(
                    "Retry in {}s · {}",
                    b.next_attempt_at_ms.saturating_sub(s.now_ms).div_ceil(1000),
                    b.reason
                )
                .into(),
            );
        }
        if let Some(f) = &p.failure {
            use crate::supervisor::FailureKind::*;
            let kind = match f.kind {
                Configuration => "Configuration",
                Spawn => "Spawn",
                ProcessExit => "Process exit",
                Readiness => "Readiness",
                Liveness => "Liveness",
                Output => "Output",
                Shutdown => "Shutdown",
                RestartLimit => "Restart limit",
            };
            lines.push(format!("{kind} · {}", f.detail).into());
        }
        if let Some(reason) = &p.blocked_reason {
            lines.push(format!("Waiting for {reason}").into());
        }
        if let Some(r) = &p.readiness {
            lines.push(
                format!(
                    "Readiness · {} {:?} · {} attempts · {} elapsed",
                    r.kind.label(),
                    r.state,
                    r.attempts,
                    format_age(r.startup_elapsed_ms)
                )
                .bold()
                .into(),
            );
            probes(
                lines,
                r.consecutive_successes,
                r.consecutive_failures,
                r.last_error.as_deref(),
                &r.children,
            );
        }
        if let Some(r) = &p.liveness {
            lines.push(
                format!(
                    "Liveness · {} {:?} · {} attempts · {} elapsed",
                    r.kind.label(),
                    r.state,
                    r.attempts,
                    format_age(r.elapsed_ms)
                )
                .bold()
                .into(),
            );
            probes(
                lines,
                r.consecutive_successes,
                r.consecutive_failures,
                r.last_error.as_deref(),
                &r.children,
            );
        }
        self.links.clear();
        for (heading, relations) in [
            (
                "Dependencies",
                p.dependencies
                    .iter()
                    .map(|dep| (dep.index, dep))
                    .collect::<Vec<_>>(),
            ),
            (
                "Dependents",
                s.processes
                    .iter()
                    .enumerate()
                    .filter_map(|(i, other)| {
                        other
                            .dependencies
                            .iter()
                            .find(|dep| dep.index == self.selected)
                            .map(|dep| (i, dep))
                    })
                    .collect(),
            ),
        ] {
            if relations.is_empty() {
                continue;
            }
            lines.push(heading.bold().into());
            for (i, dep) in relations {
                let gate = &s.processes[dep.index];
                let state = if !gate.enabled {
                    "disabled"
                } else if dep.satisfied {
                    "satisfied"
                } else {
                    "blocked"
                };
                if top == usize::MAX && self.links.len() == link {
                    d.reveal = Some(lines.len());
                }
                let marker = if self.links.len() == link { "›" } else { " " };
                lines.push(
                    format!(
                        "{marker} {} · {} · {state} ({})",
                        s.processes[i].name,
                        dep.condition.label(),
                        row_state(&s.processes[i]).label()
                    )
                    .into(),
                );
                self.links.push(i);
            }
        }
        if let Some(i) = self.links.get(link) {
            d.hint = format!(
                "Tab · Enter → {} · ↑↓ scroll · Esc close",
                s.processes[*i].name
            );
        }
        lines.push("Recent Runs".bold().into());
        if p.recent_runs.is_empty() {
            lines.push("  No finished Runs".into());
        }
        for r in p.recent_runs.iter().rev() {
            use crate::supervisor::RunTrigger::*;
            let trigger = match r.trigger {
                Manual => "manual",
                Autostart => "autostart",
                StartAnyway => "Start Anyway",
                Restart => "restart",
                Rerun => "rerun",
                AutomaticRestart => "automatic restart",
                Dependency => "Dependency",
            };
            let outcome = match r.exit {
                RunExitDisposition::Stopped => "stopped",
                RunExitDisposition::Success => "completed",
                RunExitDisposition::Failed { .. } => "failed",
            };
            let code = r
                .exit_code
                .map_or(String::new(), |code| format!(" · exit {code}"));
            lines.push(
                format!(
                    "  Run {} {outcome}{code} · {trigger} · {} ago · {} duration",
                    r.run_id,
                    format_age(s.now_ms.saturating_sub(r.ended_at_ms)),
                    format_age(r.ended_at_ms.saturating_sub(r.started_at_ms))
                )
                .into(),
            );
            if let Some(reason) = &r.failure {
                lines.push(format!("    {reason}").into());
            }
        }
        lines.push(
            format!(
                "Next Run · Project Profile {} · Process Profile {}",
                s.selected_profile.as_deref().unwrap_or(base),
                p.next_profile.as_deref().unwrap_or(base)
            )
            .bold()
            .into(),
        );
        if let Some(report) = self.inspection.report(&s.selected_profile, &p.name) {
            lines.extend(
                report
                    .lines()
                    .chain(self.inspection.paths.lines())
                    .map(|s| s.to_owned().into()),
            );
        }
        d
    }

    pub(super) fn inspect_key(&mut self, code: KeyCode, page: usize, limit: usize) -> InputResult {
        let Panel::Inspect { top, link } = &mut self.panel else {
            return InputResult::Ignored;
        };
        let n = self.links.len().max(1);
        if !self.links.is_empty() && matches!(code, KeyCode::Tab | KeyCode::BackTab) {
            *top = usize::MAX;
        }
        match code {
            KeyCode::Tab => *link = (*link + 1) % n,
            KeyCode::BackTab => *link = (*link + n - 1) % n,
            KeyCode::Enter | KeyCode::Char('-') => {
                if code == KeyCode::Enter {
                    if let Some(&index) = self.links.get(*link) {
                        self.selected = index;
                    }
                } else {
                    self.navigate('-');
                }
                self.links.clear();
                self.panel = Panel::Inspect { top: 0, link: 0 };
            }
            KeyCode::Esc | KeyCode::Char('q' | 'i') => self.panel = Panel::Closed,
            KeyCode::End => *top = limit,
            _ => panels::scroll(top, code, page, limit),
        }
        InputResult::Changed
    }
}

fn probes(
    lines: &mut Vec<Line<'static>>,
    pass: u32,
    fail: u32,
    last: Option<&str>,
    children: &[ReadinessChildStatus],
) {
    if children.is_empty() {
        lines.push(format!("  Consecutive · {pass} passing / {fail} failing").into());
        if let Some(detail) = last {
            lines.push(format!("  {detail}").into());
        }
    }
    for child in children {
        lines.push(
            format!(
                "  {}. {} {:?} · {} attempts · {} passing / {} failing",
                child.index,
                child.kind.label(),
                child.state,
                child.attempts,
                child.consecutive_successes,
                child.consecutive_failures
            )
            .into(),
        );
        if let Some(detail) = &child.last_error {
            lines.push(format!("    {detail}").into());
        }
    }
}
