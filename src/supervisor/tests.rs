//! Supervisor behavior tests. They drive the highest seam only: semantic
//! commands, typed seam events, observable runtime intent, and immutable
//! snapshots — never internal state-machine fields.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use super::ProjectSnapshot;
use super::seam::{AttemptId, FinishedRun, WorkId};
use super::support::{FakeClock, FakeProbes, FakeRuntime, Intent};
use super::{
    Command, Core, DesiredState, FailureKind, Lifecycle, ProcessSnapshot, ReadinessCheckKind,
    ReadinessState, RunExitDisposition, SeamEvent, SeamSender,
};
use crate::model::{
    Autostart, CommandForm, DependencyCondition, EffectiveProject, Enabled, InputPolicy,
    ProcessKind, ProcessSpec, ReadinessCheck, ReadinessConfig, ReadinessProbe, RestartConfig,
    RestartPolicy, ShellConfig, TerminalMode,
};
use crate::runtime::{ProcessId, RunId};
use crate::supervisor::clock::Clock;

fn service(name: &str) -> ProcessSpec {
    simple(name, ProcessKind::Service, Enabled::Yes, Autostart::Yes)
}

fn simple(name: &str, kind: ProcessKind, enabled: Enabled, autostart: Autostart) -> ProcessSpec {
    ProcessSpec {
        after_stop: None,
        name: name.to_string(),
        kind,
        enabled,
        autostart,
        success_exit_codes: vec![0],
        restart: RestartConfig::default(),
        command: CommandForm::Direct {
            program: "sleep".into(),
            args: vec!["1".into()],
        },
        working_dir: std::env::temp_dir(),
        env: Vec::new(),
        env_remove: Vec::new(),
        terminal_mode: TerminalMode::Pipe,
        input_policy: InputPolicy::Disabled,
        dependencies: Vec::new(),
        readiness: None,
        liveness: None,
    }
}

/// A Service gated on a TCP probe against a port nothing listens on; the
/// scripted probes never succeed unless a test reports a passing event.
fn probed_service(name: &str) -> ProcessSpec {
    let mut spec = service(name);
    spec.autostart = Autostart::No;
    spec.readiness = Some(ReadinessConfig {
        checks: vec![ReadinessCheck {
            probe: ReadinessProbe::Tcp {
                host: "127.0.0.1".into(),
                port: 1,
            },
            initial_delay: Duration::ZERO,
            interval: Duration::from_secs(1),
            timeout: Duration::from_millis(100),
            success_threshold: 1,
            failure_threshold: 1,
        }],
        startup_timeout: None,
    });
    spec
}

fn profiled_project() -> EffectiveProject {
    let base = service("api");
    let mut cloud = base.clone();
    cloud.command = CommandForm::Direct {
        program: "echo".into(),
        args: vec!["cloud".into()],
    };
    EffectiveProject::with_process_profiles(
        vec![base],
        vec![BTreeMap::from([("cloud".to_string(), cloud)])],
        vec![None],
        None,
        vec!["cloud".to_string()],
        ShellConfig::default(),
    )
    .expect("the profiled Project is valid")
}

fn profile_enablement_project() -> EffectiveProject {
    let storage = service("storage");
    let mut cloud_storage = storage.clone();
    cloud_storage.enabled = Enabled::No;

    let mut optional = service("optional");
    optional.enabled = Enabled::No;
    let mut cloud_optional = optional.clone();
    cloud_optional.enabled = Enabled::Yes;

    EffectiveProject::with_process_profiles(
        vec![storage, optional],
        vec![
            BTreeMap::from([("cloud".to_string(), cloud_storage)]),
            BTreeMap::from([("cloud".to_string(), cloud_optional)]),
        ],
        vec![None, None],
        None,
        vec!["cloud".to_string()],
        ShellConfig::default(),
    )
    .expect("the profile enablement Project is valid")
}

fn profile_dependency_project() -> EffectiveProject {
    let storage = service("storage");
    let mut cloud_storage = storage.clone();
    cloud_storage.enabled = Enabled::No;

    let mut api = service("api");
    api.restart.policy = RestartPolicy::OnFailure;
    api.dependencies = vec![crate::model::DependencySpec {
        name: "storage".to_string(),
        condition: DependencyCondition::Started,
    }];
    let mut cloud_api = api.clone();
    cloud_api.dependencies.clear();

    EffectiveProject::with_process_profiles(
        vec![api, storage],
        vec![
            BTreeMap::from([("cloud".to_string(), cloud_api)]),
            BTreeMap::from([("cloud".to_string(), cloud_storage)]),
        ],
        vec![None, None],
        Some("cloud".to_string()),
        vec!["cloud".to_string()],
        ShellConfig::default(),
    )
    .expect("each profile Dependency graph is valid")
}

fn configured_readiness_project(
    initial_delay: Duration,
    success_threshold: u32,
    failure_threshold: u32,
) -> EffectiveProject {
    let mut process = probed_service("api");
    let readiness = process.readiness.as_mut().expect("the probe exists");
    let check = &mut readiness.checks[0];
    check.initial_delay = initial_delay;
    check.success_threshold = success_threshold;
    check.failure_threshold = failure_threshold;
    EffectiveProject::new(vec![process]).expect("unique names")
}

/// A Process that starts only after each named Dependency satisfies its
/// `started` condition.
fn depending_on(name: &str, dependencies: &[&str]) -> ProcessSpec {
    let mut spec = simple(name, ProcessKind::Service, Enabled::Yes, Autostart::No);
    spec.dependencies = dependencies
        .iter()
        .map(|dependency| crate::model::DependencySpec {
            name: (*dependency).to_string(),
            condition: crate::model::DependencyCondition::Started,
        })
        .collect();
    spec
}

/// A Process that starts only after each named Service Dependency's
/// readiness probe has passed.
fn depending_ready_on(name: &str, dependencies: &[&str]) -> ProcessSpec {
    let mut spec = depending_on(name, dependencies);
    for dependency in &mut spec.dependencies {
        dependency.condition = DependencyCondition::Ready;
    }
    spec
}

/// A Service that starts only after each named One-shot Dependency reports
/// `completed_successfully`.
fn depending_completed_on(name: &str, dependencies: &[&str]) -> ProcessSpec {
    let mut spec = depending_on(name, dependencies);
    for dependency in &mut spec.dependencies {
        dependency.condition = DependencyCondition::CompletedSuccessfully;
    }
    spec
}

/// A Process that starts after a One-shot ends, regardless of its exit result.
fn depending_exited_on(name: &str, dependencies: &[&str]) -> ProcessSpec {
    let mut spec = depending_on(name, dependencies);
    for dependency in &mut spec.dependencies {
        dependency.condition = DependencyCondition::Exited;
    }
    spec
}

struct Harness {
    core: Core,
    runtime: Arc<FakeRuntime>,
    probes: Arc<FakeProbes>,
    clock: Arc<FakeClock>,
    emitted: crossbeam_channel::Receiver<SeamEvent>,
}

impl Harness {
    fn new(project: EffectiveProject) -> Self {
        Self::with(project, FakeRuntime::shared())
    }

    fn with(project: EffectiveProject, runtime: Arc<FakeRuntime>) -> Self {
        let (tx, rx) = crossbeam_channel::unbounded();
        let clock = Arc::new(FakeClock::new());
        let probes = FakeProbes::shared();
        // The core and the harness share one fake timeline through the
        // clock's interior shared `Instant`.
        let core_clock: Arc<dyn Clock> = Arc::new(clock.as_ref().clone());
        let core = Core::new(
            project,
            Box::new(Arc::clone(&runtime)),
            Box::new(Arc::clone(&probes)),
            core_clock,
            SeamSender::new(tx),
            crate::geometry::TerminalGeometry::DEFAULT,
        );
        Self {
            core,
            runtime,
            probes,
            clock,
            emitted: rx,
        }
    }

    /// Apply every event that scripted adapter calls emitted while handling
    /// commands.
    fn drain(&mut self) {
        while let Ok(event) = self.emitted.try_recv() {
            self.core.event(event);
        }
    }

    fn command(&mut self, command: Command) {
        self.core.command(command);
        self.drain();
    }

    /// Start the runtime's spawn reporting: from now on every start sends
    /// its `Spawned` report straight through the core's event path, and
    /// `command`'s drain delivers it before the test reads the next
    /// snapshot.
    fn report_spawns(&mut self) {
        self.runtime.set_report_spawn(true);
    }

    fn event(&mut self, event: SeamEvent) {
        self.core.event(event);
    }

    /// Advance the fake clock, then dispatch every attempt that became due.
    fn advance_and_poll(&mut self, by: Duration) {
        self.clock.advance(by);
        self.core.poll_timers(self.clock.now());
        self.drain();
    }

    fn snapshot(&self) -> ProjectSnapshot {
        self.core.snapshot()
    }

    fn process(&self, name: &str) -> ProcessSnapshot {
        self.snapshot()
            .named(name)
            .cloned()
            .unwrap_or_else(|| panic!("process {name} missing from snapshot"))
    }
}

fn start_probed(h: &mut Harness) {
    h.command(Command::Start("api".into()));
    h.event(spawned("api", 1));
}

fn spawned(process: &str, run: u64) -> SeamEvent {
    SeamEvent::Spawned {
        process_id: ProcessId::new(process_index(process)),
        run_id: RunId::new(run),
        root_pid: None,
    }
}

fn finished(process: &str, run: u64, code: Option<i32>) -> SeamEvent {
    SeamEvent::Finished(FinishedRun {
        process_id: ProcessId::new(process_index(process)),
        run_id: RunId::new(run),
        exit_code: code,
        intentional_stop: false,
        cleanup_confirmed: true,
        detail: None,
        remaining_pids: Vec::new(),
    })
}

fn readiness(process: &str, run: u64, passing: bool, diagnostic: Option<String>) -> SeamEvent {
    readiness_attempt(process, run, 1, passing, diagnostic)
}

fn readiness_attempt(
    process: &str,
    run: u64,
    attempt: u64,
    passing: bool,
    diagnostic: Option<String>,
) -> SeamEvent {
    SeamEvent::Readiness {
        process_id: ProcessId::new(process_index(process)),
        run_id: RunId::new(run),
        work_id: WorkId::new(run),
        attempt_id: AttemptId::new(attempt),
        passing,
        diagnostic: diagnostic.map(Into::into),
    }
}

#[test]
fn shell_intent_uses_the_project_launcher_and_appends_the_expression() {
    let mut process = simple("api", ProcessKind::Service, Enabled::Yes, Autostart::No);
    process.command = CommandForm::Shell {
        text: "printf shell-ok".to_string(),
    };
    let project = EffectiveProject::with_shell(
        vec![process],
        ShellConfig {
            program: "/bin/fish".into(),
            args: vec!["--private", "-c"]
                .into_iter()
                .map(Into::into)
                .collect(),
        },
    )
    .expect("the shell test project is valid");
    let harness = Harness::new(project);
    let intent = harness.core.build_intent(0, RunId::new(1));

    assert_eq!(intent.program, std::ffi::OsString::from("/bin/fish"));
    assert_eq!(
        intent.args,
        [
            std::ffi::OsString::from("--private"),
            std::ffi::OsString::from("-c"),
            std::ffi::OsString::from("printf shell-ok"),
        ]
    );
}

fn process_index(name: &str) -> u32 {
    match name {
        "api" => 0,
        "db" => 1,
        "worker" => 2,
        "setup" => 3,
        other => panic!("unknown test process {other}"),
    }
}

fn four_process_project() -> EffectiveProject {
    EffectiveProject::new(vec![
        service("api"),
        service("db"),
        service("worker"),
        simple("setup", ProcessKind::OneShot, Enabled::Yes, Autostart::No),
    ])
    .expect("unique names")
}

#[test]
fn snapshots_carry_each_process_stable_session_identity() {
    let snapshot = Harness::new(four_process_project()).snapshot();

    assert_eq!(
        snapshot
            .processes
            .iter()
            .map(|process| process.process_id)
            .collect::<Vec<_>>(),
        vec![
            ProcessId::new(0),
            ProcessId::new(1),
            ProcessId::new(2),
            ProcessId::new(3),
        ]
    );
    assert_eq!(
        snapshot.named("worker").map(|process| process.process_id),
        Some(ProcessId::new(2))
    );
}

#[test]
fn duplicate_names_are_rejected() {
    let error = EffectiveProject::new(vec![service("api"), service("api")])
        .expect_err("duplicates must fail");
    assert_eq!(
        error,
        crate::model::ProjectError::DuplicateName("api".into())
    );
}

#[test]
fn profile_selection_is_deferred_until_bulk_restart() {
    let mut h = Harness::new(profiled_project());
    h.report_spawns();
    h.command(Command::StartAutostart);
    assert_eq!(h.process("api").current_profile, None);

    let intent_count = h.runtime.intents().len();
    h.command(Command::SelectNextProcessProfile);
    let pending = h.process("api");
    assert_eq!(pending.current_profile, None);
    assert_eq!(pending.next_profile.as_deref(), Some("cloud"));
    assert_eq!(h.runtime.intents().len(), intent_count);

    h.command(Command::RestartProfiledAutostart);
    let restarted = h.process("api");
    assert_eq!(restarted.current_run, Some(2));
    assert_eq!(restarted.current_profile.as_deref(), Some("cloud"));
    assert_eq!(restarted.next_profile.as_deref(), Some("cloud"));
}

#[test]
fn direct_project_profile_selection_updates_next_profiles_without_restarting_runs() {
    let mut h = Harness::new(profile_enablement_project());
    h.report_spawns();
    h.command(Command::StartAutostart);
    let runs_before = h
        .snapshot()
        .processes
        .iter()
        .map(|process| (process.name.clone(), process.current_run))
        .collect::<Vec<_>>();
    let intent_count = h.runtime.intents().len();

    h.command(Command::SelectProjectProfile(Some("cloud".into())));
    let cloud = h.snapshot();
    assert_eq!(cloud.selected_profile.as_deref(), Some("cloud"));
    assert_eq!(
        cloud
            .processes
            .iter()
            .map(|process| (process.name.as_str(), process.next_profile.as_deref()))
            .collect::<Vec<_>>(),
        [("storage", Some("cloud")), ("optional", Some("cloud"))]
    );
    assert_eq!(
        cloud
            .processes
            .iter()
            .map(|process| (process.name.clone(), process.current_run))
            .collect::<Vec<_>>(),
        runs_before
    );
    assert_eq!(h.runtime.intents().len(), intent_count);

    h.command(Command::SelectProjectProfile(None));
    let base = h.snapshot();
    assert_eq!(base.selected_profile, None);
    assert!(
        base.processes
            .iter()
            .all(|process| process.next_profile.is_none())
    );
    assert_eq!(
        base.processes
            .iter()
            .map(|process| (process.name.clone(), process.current_run))
            .collect::<Vec<_>>(),
        runs_before
    );
    assert_eq!(h.runtime.intents().len(), intent_count);
}

#[test]
fn invalid_direct_project_profile_selection_is_a_no_op() {
    let mut h = Harness::new(profile_enablement_project());
    h.command(Command::SelectProjectProfile(Some("cloud".into())));
    let before = h.snapshot();
    let intent_count = h.runtime.intents().len();

    h.command(Command::SelectProjectProfile(Some("missing".into())));

    assert_eq!(h.snapshot(), before);
    assert_eq!(h.runtime.intents().len(), intent_count);
}

#[test]
fn applying_a_profile_stops_newly_disabled_processes_without_starting_newly_enabled_processes() {
    let mut h = Harness::new(profile_enablement_project());
    h.report_spawns();
    h.command(Command::StartAutostart);
    assert_eq!(h.process("storage").lifecycle, Lifecycle::Running);
    assert_eq!(h.process("optional").current_run, None);

    h.command(Command::SelectNextProcessProfile);
    assert!(!h.process("storage").enabled);
    assert!(h.process("optional").enabled);
    assert_eq!(h.process("storage").lifecycle, Lifecycle::Running);
    assert_eq!(h.process("optional").current_run, None);

    h.command(Command::RestartProfiledAutostart);
    assert_eq!(h.process("storage").lifecycle, Lifecycle::Stopped);
    assert_eq!(h.process("storage").current_run, None);
    assert_eq!(h.process("optional").current_run, None);

    h.command(Command::Start("optional".into()));
    assert_eq!(
        h.process("optional").current_profile.as_deref(),
        Some("cloud")
    );
}

#[test]
fn applying_a_profile_starts_dependencies_required_by_affected_processes() {
    let mut h = Harness::new(profile_dependency_project());
    h.report_spawns();
    h.command(Command::StartAutostart);
    assert_eq!(h.process("storage").current_run, None);
    assert_eq!(h.process("api").current_profile.as_deref(), Some("cloud"));

    h.command(Command::SelectNextProcessProfile);
    assert_eq!(h.process("api").next_profile, None);
    h.command(Command::RestartProfiledAutostart);

    assert_eq!(h.process("storage").current_run, Some(1));
    assert_eq!(h.process("storage").lifecycle, Lifecycle::Running);
    assert_eq!(h.process("api").current_profile, None);
    assert_eq!(h.process("api").lifecycle, Lifecycle::Running);
}

#[test]
fn an_automatic_restart_starts_dependencies_from_the_next_profile() {
    let mut h = Harness::new(profile_dependency_project());
    h.report_spawns();
    h.command(Command::StartAutostart);
    h.command(Command::SelectNextProcessProfile);

    h.event(finished("api", 1, Some(7)));
    h.advance_and_poll(Duration::from_secs(2));

    assert_eq!(h.process("storage").current_run, Some(1));
    assert_eq!(h.process("storage").lifecycle, Lifecycle::Running);
    assert_eq!(h.process("api").current_run, Some(2));
    assert_eq!(h.process("api").current_profile, None);
}

#[cfg(test)]
mod liveness;
#[cfg(test)]
mod log_readiness;
#[cfg(test)]
mod readiness;
mod run_state;
#[cfg(test)]
mod startup_timeout;

mod diagnostics;
mod one_shot_lifecycle;
mod one_shot_rerun;
mod project_shutdown;

mod restart;
mod service_lifecycle;

#[cfg(test)]
mod dependency_scheduling;

#[cfg(test)]
mod dependency_recovery;

#[cfg(test)]
mod transition_matrix;

mod after_stop;
mod project_actions;
#[cfg(test)]
mod threaded;

#[test]
fn abandoned_batch_in_the_inbox_cannot_restart_a_service_later() {
    let mut h = Harness::new(EffectiveProject::new(vec![service("api")]).unwrap());
    h.report_spawns();
    h.command(Command::StartAutostart);
    let (inbox, queued) = crossbeam_channel::unbounded();
    let handle = super::SupervisorHandle {
        inbox,
        events: crossbeam_channel::unbounded().0,
        worker: None,
    };
    let ticket = handle
        .client()
        .request(
            crate::control::Action::Restart,
            vec!["api".into()],
            false,
            None,
        )
        .unwrap();
    // The worker times out before the Supervisor can take this request.
    drop(ticket);
    let super::Inbox::Batch(request) = queued.try_recv().unwrap() else {
        panic!("expected the queued restart")
    };
    h.core.dispatch(request, &mut Vec::new());
    h.drain();
    let api = h.process("api");
    assert_eq!(api.lifecycle, Lifecycle::Running);
    assert_eq!(api.current_run, Some(1));
}
