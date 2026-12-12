use super::*;

#[test]
fn start_allocates_run_identity_and_records_intent() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));

    assert_eq!(h.process("api").desired, DesiredState::Running);
    assert_eq!(h.process("api").lifecycle, Lifecycle::Starting);
    assert_eq!(h.process("api").current_run, Some(1));
    assert!(matches!(
        h.runtime.intents().as_slice(),
        [Intent::Start { process_id, run_id }]
            if *process_id == ProcessId::new(process_index("api"))
                && *run_id == RunId::new(1)
    ));
}

#[test]
fn spawn_event_makes_service_running_without_a_probe() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    h.event(spawned("api", 1));

    assert_eq!(h.process("api").lifecycle, Lifecycle::Running);
}

#[test]
fn start_is_rejected_while_a_run_is_active_or_desired_running() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    h.command(Command::Start("api".into()));

    assert_eq!(h.runtime.intents().len(), 1);
    assert_eq!(h.process("api").current_run, Some(1));
}

#[test]
fn disabled_processes_cannot_start() {
    let project = EffectiveProject::new(vec![
        simple("api", ProcessKind::Service, Enabled::Yes, Autostart::No),
        simple("db", ProcessKind::Service, Enabled::No, Autostart::Yes),
    ])
    .expect("unique names");
    let mut h = Harness::new(project);
    h.command(Command::StartAutostart);
    h.command(Command::Start("db".into()));

    assert_eq!(h.runtime.intents(), Vec::new());
    assert_eq!(h.process("db").lifecycle, Lifecycle::Idle);
    assert!(!h.process("db").enabled);
}

#[test]
fn autostart_starts_only_enabled_autostart_processes() {
    let project = EffectiveProject::new(vec![
        service("api"),
        simple("db", ProcessKind::Service, Enabled::Yes, Autostart::No),
        simple("worker", ProcessKind::Service, Enabled::No, Autostart::Yes),
    ])
    .expect("unique names");
    let mut h = Harness::new(project);
    h.command(Command::StartAutostart);

    let started: Vec<_> = h.runtime.intents();
    assert_eq!(started.len(), 1);
    assert_eq!(h.process("api").desired, DesiredState::Running);
    assert_eq!(h.process("db").desired, DesiredState::Stopped);
    assert_eq!(h.process("worker").desired, DesiredState::Stopped);
}

#[test]
fn snapshots_surface_enabled_and_autostart_flags() {
    let project = EffectiveProject::new(vec![
        service("api"),
        simple("db", ProcessKind::Service, Enabled::Yes, Autostart::No),
        simple("worker", ProcessKind::Service, Enabled::No, Autostart::Yes),
        simple("cron", ProcessKind::Service, Enabled::No, Autostart::No),
    ])
    .expect("unique names");
    let h = Harness::new(project);

    let api = h.process("api");
    assert!(api.enabled && api.autostart);
    let db = h.process("db");
    assert!(db.enabled && !db.autostart);
    let worker = h.process("worker");
    assert!(!worker.enabled && worker.autostart);
    let cron = h.process("cron");
    assert!(!cron.enabled && !cron.autostart);
}

#[test]
fn a_mixed_project_leaves_manual_and_disabled_processes_available() {
    let project = EffectiveProject::new(vec![
        service("api"),
        simple("setup", ProcessKind::OneShot, Enabled::Yes, Autostart::No),
        simple("debug", ProcessKind::Service, Enabled::No, Autostart::No),
    ])
    .expect("unique names");
    let mut h = Harness::new(project);

    // Autostart touches only the enabled autostart Process.
    h.command(Command::StartAutostart);
    let setup = h.process("setup");
    assert_eq!(setup.lifecycle, Lifecycle::Idle);
    assert_eq!(h.process("debug").lifecycle, Lifecycle::Idle);

    // A disabled Process stays visible and cannot start even manually.
    h.command(Command::Start("debug".into()));
    let debug = h.process("debug");
    assert!(!debug.enabled);
    assert_eq!(debug.desired, DesiredState::Stopped);
    assert_eq!(debug.current_run, None);

    // An enabled non-autostart Process starts only by an explicit Start.
    h.command(Command::Start("setup".into()));
    assert_eq!(h.process("setup").desired, DesiredState::Running);
    assert_eq!(h.process("setup").current_run, Some(1));
}

#[test]
fn manual_stop_finishes_as_stopped_without_failure() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    // The stop intent is visible before any scripted completion arrives.
    h.core.command(Command::Stop("api".into()));

    assert_eq!(h.process("api").desired, DesiredState::Stopped);

    assert_eq!(h.process("api").lifecycle, Lifecycle::Stopping);
    h.drain();

    let stopped_intents: Vec<_> = h
        .runtime
        .intents()
        .iter()
        .copied()
        .filter(|intent| matches!(intent, Intent::Stop { .. }))
        .collect();
    assert!(matches!(
        stopped_intents.as_slice(),
        [Intent::Stop {
            process_id,
            run_id,
            ..
        }]
            if *process_id == ProcessId::new(process_index("api"))
                && *run_id == RunId::new(1)
    ));

    assert_eq!(h.process("api").lifecycle, Lifecycle::Stopped);
    assert_eq!(h.process("api").current_run, None);
    assert_eq!(h.process("api").failure, None);
}

#[test]
fn unexpected_exit_stays_visible_as_a_failure() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    h.event(spawned("api", 1));
    h.event(finished("api", 1, Some(3)));

    let api = h.process("api");
    assert_eq!(api.desired, DesiredState::Running);
    assert_eq!(api.lifecycle, Lifecycle::Stopped);
    assert_eq!(api.current_run, None);
    assert_eq!(
        api.failure.as_ref().map(|failure| failure.kind),
        Some(FailureKind::ProcessExit)
    );
    assert_eq!(
        api.failure.expect("failure is visible").detail,
        "exited unexpectedly with code 3"
    );
}

#[test]
fn every_new_attempt_receives_the_next_per_process_run_id() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    h.event(spawned("api", 1));
    h.command(Command::Stop("api".into()));
    h.command(Command::Start("api".into()));

    assert_eq!(h.process("api").current_run, Some(2));
    assert_eq!(
        h.process("setup").current_run,
        None,
        "run ids are per-Process"
    );
}

#[test]
fn stale_events_cannot_change_current_state() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    h.event(spawned("api", 1));
    let before = h.snapshot();

    // An older Run's exit, an unknown Run, and an unknown Process are all
    // rejected by the one gate before any state changes.
    h.event(finished("api", 0, Some(9)));
    h.event(finished("db", 1, Some(9)));
    h.event(SeamEvent::Metrics {
        process_id: ProcessId::new(process_index("api")),
        run_id: RunId::new(999),
        cpu_percent: 99.0,
        rss_kib: 1 << 20,
        best_effort: false,
    });
    h.event(SeamEvent::Finished(FinishedRun {
        process_id: ProcessId::new(99),
        run_id: RunId::new(1),
        exit_code: None,
        intentional_stop: false,
        cleanup_confirmed: true,
        detail: None,
        remaining_pids: Vec::new(),
    }));

    let after = h.snapshot();
    assert_eq!(after.named("api").unwrap().lifecycle, Lifecycle::Running);
    assert_eq!(after.named("api").unwrap().failure, None);
    assert_eq!(after.named("api").unwrap().metrics, None);
    assert_eq!(
        after.named("db"),
        before.named("db"),
        "an unknown Process's stale event changed nothing"
    );
}

#[test]
fn current_run_metrics_update_metadata_and_stop_clears_it() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    h.event(SeamEvent::Metrics {
        process_id: ProcessId::new(process_index("api")),
        run_id: RunId::new(1),
        cpu_percent: 12.5,
        rss_kib: 2048,
        best_effort: false,
    });

    assert_eq!(h.process("api").metrics.map(|m| m.cpu_percent), Some(12.5));

    h.command(Command::Stop("api".into()));
    assert_eq!(h.process("api").metrics, None);
}

#[test]
fn failed_spawn_ends_the_run_and_allows_retry() {
    let runtime = FakeRuntime::shared();
    runtime.set_fail_spawn(true);
    let mut h = Harness::with(four_process_project(), Arc::clone(&runtime));
    h.command(Command::Start("api".into()));

    assert_eq!(h.process("api").lifecycle, Lifecycle::Stopped);
    assert!(h.process("api").failure.is_some());

    runtime.set_fail_spawn(false);
    h.command(Command::Start("api".into()));
    assert_eq!(h.process("api").current_run, Some(2));
}

#[test]
fn unconfirmed_cleanup_keeps_a_bounded_reason() {
    let runtime = FakeRuntime::shared();
    runtime
        .fail_cleanup
        .store(true, std::sync::atomic::Ordering::Release);
    let mut h = Harness::with(four_process_project(), Arc::clone(&runtime));
    h.command(Command::Start("api".into()));
    h.command(Command::Stop("api".into()));

    assert_eq!(
        h.process("api").failure.expect("reason is visible").detail,
        "scripted cleanup failure"
    );
    // The held Run identity blocks any replacement Run; only the retry
    // through Stop can release it.
    assert!(h.process("api").current_run.is_some());
    assert_eq!(h.process("api").lifecycle, Lifecycle::Stopped);

    h.command(Command::Start("api".into()));
    assert_eq!(h.process("api").lifecycle, Lifecycle::Stopped);
    assert!(h.process("api").current_run.is_some());
}

#[test]
fn stop_retry_releases_an_unconfirmed_cleanup() {
    let runtime = FakeRuntime::shared();
    runtime
        .fail_cleanup
        .store(true, std::sync::atomic::Ordering::Release);
    let mut h = Harness::with(four_process_project(), Arc::clone(&runtime));
    h.command(Command::Start("api".into()));
    h.command(Command::Stop("api".into()));
    assert!(h.process("api").failure.is_some());

    // The retry succeeds: the Run identity frees and a replacement may
    // start; the failure summary stays visible until the next Run begins.
    runtime
        .fail_cleanup
        .store(false, std::sync::atomic::Ordering::Release);
    h.command(Command::Stop("api".into()));
    assert_eq!(h.process("api").current_run, None);
    assert_eq!(h.process("api").lifecycle, Lifecycle::Stopped);
    assert!(h.process("api").failure.is_some());

    // A replacement Run may start now and receives the next Run ID.
    h.command(Command::Start("api".into()));
    assert!(h.process("api").current_run.is_some());
    assert!(h.process("api").failure.is_none());
}

#[test]
fn stop_all_targets_only_desired_running_processes() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("api".into()));
    h.command(Command::Start("db".into()));
    h.command(Command::StopAll);

    let stops: Vec<_> = h
        .runtime
        .intents()
        .iter()
        .copied()
        .filter(|intent| matches!(intent, Intent::Stop { .. }))
        .collect();
    assert_eq!(stops.len(), 2);
    assert_eq!(h.process("api").desired, DesiredState::Stopped);
    assert_eq!(h.process("db").desired, DesiredState::Stopped);
    assert_eq!(h.process("setup").desired, DesiredState::Stopped);
}

#[test]
fn snapshots_do_not_alias_supervisor_state() {
    let h = Harness::new(four_process_project());
    let mut snap = h.snapshot();
    snap.processes[0].name.clear();
    snap.processes[0].desired = DesiredState::Running;

    assert_eq!(h.process("api").name, "api");
    assert_eq!(h.process("api").desired, DesiredState::Stopped);
}

#[test]
fn unknown_commands_are_ignored() {
    let mut h = Harness::new(four_process_project());
    h.command(Command::Start("missing".into()));
    h.command(Command::Stop("missing".into()));
    assert!(h.runtime.intents().is_empty());
}
