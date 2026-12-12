use super::*;
use crate::supervisor::ProjectAction::*;

fn stopped(name: &str, run: u64) -> SeamEvent {
    let SeamEvent::Finished(mut result) = finished(name, run, None) else {
        unreachable!()
    };
    result.intentional_stop = true;
    SeamEvent::Finished(result)
}

#[test]
fn retry_then_stop_and_start_reuses_successful_setup_and_keeps_optional_services_off() {
    let mut api = depending_completed_on("api", &["setup"]);
    api.autostart = Autostart::Yes;
    let mut h = Harness::new(
        EffectiveProject::new(vec![
            api,
            simple("db", ProcessKind::Service, Enabled::No, Autostart::Yes),
            simple("worker", ProcessKind::Service, Enabled::Yes, Autostart::No),
            simple("setup", ProcessKind::OneShot, Enabled::Yes, Autostart::No),
        ])
        .unwrap(),
    );
    h.command(Command::Project(StartDefault));
    h.event(spawned("setup", 1));
    h.event(finished("setup", 1, Some(7)));
    assert_eq!(h.process("api").lifecycle, Lifecycle::Waiting);
    h.command(Command::Project(RetryFailed));
    h.event(spawned("setup", 2));
    h.event(finished("setup", 2, Some(0)));
    assert_eq!(h.process("api").current_run, Some(1));
    h.command(Command::Project(StopAll));
    h.event(stopped("api", 1));
    assert_eq!(h.process("api").desired, DesiredState::Stopped);
    h.command(Command::Project(StartDefault));
    assert_eq!(h.process("api").current_run, Some(2));
    assert_eq!(h.process("worker").current_run, None);
    h.command(Command::Project(StartAll));
    assert_eq!(h.process("worker").current_run, Some(1));
    assert_eq!(h.process("db").current_run, None);
    assert_eq!(h.process("setup").lifecycle, Lifecycle::Done);
    assert_eq!(h.process("setup").recent_runs.len(), 2);
}

#[test]
fn restart_active_waits_for_the_replacement_dependency_and_skips_manual_stops() {
    let mut h = Harness::new(
        EffectiveProject::new(vec![
            depending_on("api", &["db"]),
            service("db"),
            service("worker"),
        ])
        .unwrap(),
    );
    h.command(Command::Start("api".into()));
    h.event(spawned("db", 1));
    h.event(spawned("api", 1));
    h.runtime.set_hold_stops(true);
    h.command(Command::Project(RestartActive));
    h.event(stopped("api", 1));
    assert_eq!(h.process("api").lifecycle, Lifecycle::Waiting);
    h.event(stopped("db", 1));
    h.event(spawned("db", 2));
    assert_eq!(h.process("api").current_run, Some(2));
    assert_eq!(h.process("worker").current_run, None);
}

#[test]
fn start_default_during_stop_recovers_a_slow_non_autostart_prerequisite() {
    let mut api = depending_on("api", &["db"]);
    api.autostart = Autostart::Yes;
    let db = simple("db", ProcessKind::Service, Enabled::Yes, Autostart::No);
    let mut h = Harness::new(EffectiveProject::new(vec![api, db]).unwrap());
    h.report_spawns();
    h.runtime.set_hold_stops(true);
    h.command(Command::Project(StartDefault));
    h.command(Command::Project(StopAll));
    h.event(stopped("api", 1));
    h.command(Command::Project(StartDefault));
    assert_eq!(h.process("api").lifecycle, Lifecycle::Waiting);
    assert_eq!(h.process("db").current_run, Some(1));
    h.event(stopped("db", 1));
    h.drain();
    assert_eq!(h.process("db").current_run, Some(2));
    assert_eq!(h.process("api").current_run, Some(2));
}

#[test]
fn stopped_failed_prerequisite_can_start_again_without_an_explicit_retry() {
    let mut api = depending_on("api", &["db"]);
    api.autostart = Autostart::Yes;
    let mut db = simple("db", ProcessKind::Service, Enabled::Yes, Autostart::No);
    db.restart.policy = crate::model::RestartPolicy::OnFailure;
    db.restart.max_restarts = 0;
    let mut h = Harness::new(EffectiveProject::new(vec![api, db]).unwrap());
    h.report_spawns();
    h.command(Command::Project(StartDefault));
    h.event(finished("db", 1, Some(7)));
    assert!(h.process("db").automatic_restart_budget.exhausted);
    h.command(Command::Project(StopAll));
    h.command(Command::Project(RetryFailed));
    assert_eq!(h.process("db").current_run, None);
    h.command(Command::Project(StartDefault));
    assert_eq!(h.process("db").current_run, Some(2));
    assert_eq!(h.process("api").current_run, Some(2));
}
