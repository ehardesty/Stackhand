//! Project only typed fields. Never serialize a Supervisor diagnostic.
use crate::model::ProcessKind;
use crate::supervisor::*;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};

fn check_state(state: CheckState) -> &'static str {
    match state {
        CheckState::Inactive => "inactive",
        CheckState::Pending => "pending",
        CheckState::Passing => "passing",
        CheckState::Failing => "failing",
    }
}

fn failure(kind: Option<CheckFailure>) -> Value {
    match kind {
        Some(CheckFailure::Exit(code)) => json!({"result":"exit","code":code}),
        Some(CheckFailure::HttpStatus(code)) => json!({"result":"http_status","code":code}),
        Some(CheckFailure::ConnectionRefused) => json!({"result":"connection_refused"}),
        Some(CheckFailure::Timeout) => json!({"result":"timeout"}),
        Some(CheckFailure::Failed) => json!({"result":"failed"}),
        None => Value::Null,
    }
}

fn check(
    last: Option<CheckFailure>,
    kind: ReadinessCheckKind,
    state: CheckState,
    attempts: u32,
    children: &[ReadinessChildStatus],
) -> Value {
    let children = children
        .iter()
        .map(|child| {
            json!({
                "index": child.index, "kind": child.kind.label(),
                "state": check_state(child.state), "attempts": child.attempts,
                "failures": child.consecutive_failures, "last_failure": failure(child.last_failure)
            })
        })
        .collect::<Vec<_>>();
    json!({
        "kind": kind.label(), "state": check_state(state), "attempts": attempts,
        "last_failure": failure(last), "children": children
    })
}

pub(super) fn readiness(r: &ReadinessStatus) -> Value {
    check(r.last_failure, r.kind, r.state, r.attempts, &r.children)
}

fn process(p: &ProcessSnapshot) -> Value {
    use Lifecycle::*;
    let lifecycle = match p.lifecycle {
        Starting => "starting",
        Running => "running",
        Idle => "idle",
        Stopped => "stopped",
        Stopping => "stopping",
        Waiting => "waiting",
        RestartBackoff => "restart_backoff",
        Done => "done",
    };
    let latest = p.recent_runs.first().map(|r| {
        let result = match r.exit {
            RunExitDisposition::Success => "completed",
            RunExitDisposition::Failed { .. } => "failed",
            RunExitDisposition::Stopped => "stopped",
        };
        json!({"run": r.run_id, "exit_code": r.exit_code, "result": result})
    });
    let ports = p
        .listening_ports
        .as_ref()
        .map(|o| json!({"ports":o.ports,"omitted":o.omitted,"best_effort":o.best_effort}));
    let ready = p.readiness.as_ref().map(readiness);
    let live = p
        .liveness
        .as_ref()
        .map(|r| check(r.last_failure, r.kind, r.state, r.attempts, &r.children));
    let budget = &p.automatic_restart_budget;
    json!({
        "name": p.name,
        "kind": if p.kind == ProcessKind::OneShot { "one-shot" } else { "service" },
        "enabled": p.enabled,
        "desired": if p.desired == DesiredState::Running { "running" } else { "stopped" },
        "lifecycle": lifecycle, "run": p.current_run,
        "current_profile": p.current_profile, "next_profile": p.next_profile,
        "latest": latest, "listening": ports, "failure": p.failure.as_ref().map(|f| f.kind.label()),
        "readiness": ready, "liveness": live,
        "retry": {
            "used": budget.automatic_retries_used, "limit": budget.max_restarts,
            "exhausted": budget.exhausted,
            "next_attempt_ms": p.restart_backoff.as_ref().map(|b| b.next_attempt_at_ms)
        }
    })
}

fn explain(snapshot: &ProjectSnapshot, root: usize) -> Value {
    let mut queue = VecDeque::from([root]);
    let mut visited = HashSet::new();
    let mut edges = Vec::new();
    let mut omitted = false;
    'walk: while let Some(i) = queue.pop_front() {
        if !visited.insert(i) {
            continue;
        }
        let p = &snapshot.processes[i];
        for dep in p.dependencies.iter().filter(|d| !d.satisfied) {
            if edges.len() == 64 {
                omitted = true;
                break 'walk;
            }
            let other = &snapshot.processes[dep.index];
            edges.push(
                json!({"from":p.name,"condition":dep.condition.label(),"dependency":process(other),
                "effect":if p.current_run.is_some(){"next_start_only"}else{"blocks_start"}}),
            );
            if other.lifecycle == Lifecycle::Waiting {
                queue.push_back(dep.index);
            }
        }
    }
    json!({"unsatisfied":edges,"omitted":omitted})
}

pub(super) fn inspect(snapshot: &ProjectSnapshot, indices: &[usize], why: bool) -> Value {
    let mut body = json!({"profile":snapshot.selected_profile,"base_profile":snapshot.base_profile_name,
        "now_ms":snapshot.now_ms,"processes":indices.iter().map(|&i|process(&snapshot.processes[i])).collect::<Vec<_>>()});
    if why {
        body["why"] = explain(snapshot, indices[0]);
    }
    body
}
