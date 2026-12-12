//! Pure projection of Supervisor snapshots into compact user-visible rows and headers.

use crate::model::OTHER_PROCESS_GROUP;
use crate::supervisor::{Lifecycle, LivenessState, ProcessSnapshot, ProjectSnapshot};
use crate::tui::{PortListView, ProcessListRow, ProcessRowView};

/// The one owner of the Process list's visual row sequence: where the
/// non-selectable Process Group headings sit between the Process rows.
/// Built once per snapshot; layout, rendering, and hit testing share it.
pub(super) fn process_list_rows(snapshot: &ProjectSnapshot) -> Vec<ProcessListRow> {
    let has_groups = snapshot.has_process_groups();
    let mut rows = Vec::with_capacity(snapshot.processes.len());
    for (index, process) in snapshot.processes.iter().enumerate() {
        // A heading opens each contiguous group run; ungrouped Processes in
        // a grouped Project open the synthetic Other section.
        if has_groups && (index == 0 || process.group != snapshot.processes[index - 1].group) {
            rows.push(ProcessListRow::Heading(
                process
                    .group
                    .clone()
                    .unwrap_or_else(|| OTHER_PROCESS_GROUP.to_string()),
            ));
        }
        rows.push(ProcessListRow::Process(index));
    }
    rows
}

pub(super) fn process_rows(snapshot: &ProjectSnapshot, selected: usize) -> Vec<ProcessRowView> {
    let show_profiles = profiles_visible(snapshot);
    snapshot
        .processes
        .iter()
        .enumerate()
        .map(|(index, process)| ProcessRowView {
            marked: false,
            unseen: false,
            name: process.name.clone(),
            status: row_status(snapshot, process),
            state: row_state(process),
            profile: show_profiles
                .then(|| profile_label(process, snapshot.base_profile_name.as_str())),
            cpu: process.metrics.map(|metrics| {
                metric_precision(format_cpu(metrics.cpu_percent), metrics.best_effort)
            }),
            memory: process
                .metrics
                .map(|metrics| metric_precision(format_rss(metrics.rss_kib), metrics.best_effort)),
            ports: port_list(process),
            selected: index == selected,
        })
        .collect()
}

pub(super) fn profiles_visible(snapshot: &ProjectSnapshot) -> bool {
    snapshot.processes.iter().any(|process| {
        process
            .current_profile
            .as_deref()
            .is_some_and(|current| Some(current) != process.next_profile.as_deref())
            || process.current_run.is_some()
                && process.current_profile.is_none()
                && process.next_profile.is_some()
            || process.next_profile.as_deref() != snapshot.selected_profile.as_deref()
    })
}

pub(super) fn port_list(process: &ProcessSnapshot) -> Option<PortListView> {
    process.listening_ports.as_ref().map(|ports| PortListView {
        ports: ports.ports.clone(),
        omitted: ports.omitted,
        best_effort: ports.best_effort,
    })
}

fn profile_label(process: &ProcessSnapshot, base_profile_name: &str) -> String {
    let next = process.next_profile.as_deref().unwrap_or(base_profile_name);
    match process.current_run {
        Some(_)
            if process
                .current_profile
                .as_deref()
                .unwrap_or(base_profile_name)
                != next =>
        {
            format!(
                "{} → {next}",
                process
                    .current_profile
                    .as_deref()
                    .unwrap_or(base_profile_name)
            )
        }
        _ => next.to_string(),
    }
}

pub(super) fn profile_changes_pending(snapshot: &ProjectSnapshot) -> bool {
    snapshot.processes.iter().any(|process| {
        process.current_run.is_some()
            && process.current_profile.as_deref() != process.next_profile.as_deref()
    })
}

pub(super) fn process_list_title(snapshot: &ProjectSnapshot, interactive: bool) -> String {
    if snapshot.available_profiles.is_empty() {
        return "Processes".to_string();
    }
    let selected = snapshot
        .selected_profile
        .as_deref()
        .unwrap_or(snapshot.base_profile_name.as_str());
    let pending = snapshot
        .processes
        .iter()
        .filter(|process| {
            process.current_run.is_some()
                && process.current_profile.as_deref() != process.next_profile.as_deref()
        })
        .count();
    let arrow = if interactive { " ▾" } else { "" };
    if pending == 0 {
        format!("Processes · Profile: {selected}{arrow}")
    } else {
        format!("Processes · Profile: {selected}{arrow} · {pending} pending")
    }
}

/// A compact CPU column: one decimal place at most, no more precision than
/// the sample claims.
pub(super) fn format_cpu(percent: f64) -> String {
    if percent >= 10.0 {
        format!("{}%", percent.round())
    } else {
        format!("{percent:.1}%")
    }
}

/// A compact resident-memory column in powers of 1024.
pub(super) fn metric_precision(value: String, best_effort: bool) -> String {
    if best_effort {
        format!("~{value}")
    } else {
        value
    }
}

pub(super) fn format_rss(kib: u64) -> String {
    const MIB: u64 = 1024;
    const GIB: u64 = 1024 * MIB;
    match kib {
        0 => "0".to_string(),
        value if value < MIB => format!("{kib}K"),
        value if value < GIB => format!("{}M", value / MIB),
        value => format!("{:.1}G", value as f64 / GIB as f64),
    }
}

use crate::tui::RowState;

pub(super) fn row_state(p: &ProcessSnapshot) -> RowState {
    use Lifecycle::*;
    match p.lifecycle {
        _ if !p.enabled && p.current_run.is_none() => RowState::Disabled,
        Done => RowState::Done,
        Running
            if p.liveness
                .as_ref()
                .is_some_and(|s| s.state == LivenessState::Failing) =>
        {
            RowState::Unhealthy
        }
        Stopping => RowState::Stopping,
        RestartBackoff => RowState::Restarting,
        _ if p.failure.is_some() => RowState::Failed,
        Running
            if p.readiness
                .as_ref()
                .is_some_and(|s| s.state != crate::supervisor::ReadinessState::Passing) =>
        {
            RowState::NotReady
        }
        Running => RowState::Ready,
        Starting => RowState::Starting,
        Waiting => RowState::Waiting,
        Idle | Stopped => RowState::Stopped,
    }
}

pub(super) fn status_label(p: &ProcessSnapshot) -> String {
    let state = row_state(p);
    let detail = match state {
        RowState::Waiting => p.blocked_reason.as_deref(),
        RowState::Failed | RowState::Stopping => p.failure.as_ref().map(|f| f.detail.as_str()),
        RowState::Restarting => p.restart_backoff.as_ref().map(|r| r.reason.as_str()),
        _ => None,
    };
    match detail {
        Some(reason) => format!("{} ({})", state.label(), short_reason(reason)),
        None => state.label().to_owned(),
    }
}

fn row_status(project: &ProjectSnapshot, p: &ProcessSnapshot) -> String {
    if row_state(p) == RowState::Waiting
        && let Some(dep) = p.dependencies.iter().find(|d| !d.satisfied)
    {
        let other = &project.processes[dep.index];
        let reason = if !other.enabled {
            "disabled"
        } else if other.failure.is_some() {
            "failed"
        } else {
            use crate::model::DependencyCondition::*;
            match dep.condition {
                Ready => "readiness",
                Started => "start",
                Exited => "exit",
                CompletedSuccessfully => "completion",
            }
        };
        return format!("Waiting: {} {reason}", other.name);
    }
    timed_status(p, project.now_ms)
}

fn timed_status(p: &ProcessSnapshot, now: u64) -> String {
    if row_state(p) == RowState::Restarting
        && let Some(backoff) = &p.restart_backoff
    {
        let seconds = backoff
            .next_attempt_at_ms
            .saturating_sub(now)
            .div_ceil(1000);
        return if seconds == 0 {
            "Restarting now".into()
        } else {
            format!("Restarting in {seconds}s")
        };
    }
    if row_state(p) == RowState::Starting
        && let Some(check) = &p.readiness
    {
        return format!("Starting · {}", format_age(check.startup_elapsed_ms));
    }
    status_label(p)
}

/// A bounded, character-safe reason for one row.
fn short_reason(detail: &str) -> String {
    let mut truncated: String = detail.chars().take(40).collect();
    if detail.chars().count() > 40 {
        truncated.push('…');
    }
    truncated
}

/// Project the selected Process into the console pane's header: name, the
/// live Run identity and PID when one exists, the concise status label,
/// the Run's age and compact metrics when sampled, and the bounded
/// diagnostic (a blocked reason or failure detail) when one is present.
/// The header is a projection of the immutable Supervisor snapshot.
pub(super) fn selected_header(process: &ProcessSnapshot, now_ms: u64) -> String {
    let mut header = process.name.clone();
    if let Some(run_id) = process.current_run {
        header.push_str(&format!(" · run {run_id}"));
    }
    if let Some(pid) = process.root_pid {
        header.push_str(&format!(" · PID {pid}"));
    }
    let status = match row_state(process) {
        RowState::Waiting => RowState::Waiting.label().to_owned(),
        _ => timed_status(process, now_ms),
    };
    header.push_str(&format!(" · {status}"));
    let budget = &process.automatic_restart_budget;
    if budget.automatic_retries_used > 0 || budget.exhausted {
        header.push_str(&format!(
            " · automatic retries {}/{}",
            budget.automatic_retries_used, budget.max_restarts
        ));
    }
    if let Some(started_at_ms) = process.run_started_at_ms
        && !(row_state(process) == RowState::Starting && process.readiness.is_some())
    {
        let age_ms = now_ms.saturating_sub(started_at_ms);
        header.push_str(&format!(" · {}", format_age(age_ms)));
    }
    if let Some(metrics) = &process.metrics {
        header.push_str(&format!(
            " · {}",
            metric_precision(format_rss(metrics.rss_kib), metrics.best_effort)
        ));
        header.push_str(&format!(
            " · {} CPU",
            metric_precision(format_cpu(metrics.cpu_percent), metrics.best_effort)
        ));
    }
    if process.lifecycle == Lifecycle::Waiting {
        if let Some(reason) = &process.blocked_reason {
            header.push_str(&format!(
                " · {}",
                reason.replacen(": completed_successfully", ": successful completion", 1)
            ));
        }
    } else if process.lifecycle == Lifecycle::RestartBackoff {
        if let Some(backoff) = &process.restart_backoff {
            header.push_str(&format!(" · {}", backoff.reason));
        }
    } else if row_state(process) == RowState::Unhealthy {
        if let Some(error) = process
            .liveness
            .as_ref()
            .and_then(|s| s.last_error.as_deref())
        {
            header.push_str(&format!(" · liveness: {}", short_reason(error)));
        }
    } else if let Some(readiness) = &process.readiness
        && let Some(last_error) = &readiness.last_error
    {
        header.push_str(&format!(
            " · readiness attempt {}: {}",
            readiness.attempts,
            short_reason(last_error)
        ));
    }
    header
}

/// A compact Run age: seconds under a minute, then whole minutes.
pub(super) fn format_age(age_ms: u64) -> String {
    let seconds = age_ms / 1000;
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        let minutes = seconds / 60;
        format!("{minutes}m{}s", seconds % 60)
    }
}
