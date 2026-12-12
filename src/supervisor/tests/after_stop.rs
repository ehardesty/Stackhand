use crate::{
    config,
    output::RetainedChunk,
    supervisor::{self, Command, Lifecycle, SupervisorHandle},
};
use std::{
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct Project(PathBuf);
impl Project {
    fn new(process: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "stackhand-hook-{}-{:?}-{}",
            std::process::id(),
            thread::current().id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        fs::write(
            path.join("stackhand.yaml"),
            format!("version: 1\nprocesses:\n  app:\n    terminal: {{mode: pipe}}\n{process}"),
        )
        .unwrap();
        Self(path)
    }
    fn load(&self) -> crate::model::EffectiveProject {
        config::load(&self.0.join("stackhand.yaml")).unwrap()
    }
    fn lines(&self) -> String {
        fs::read_to_string(self.0.join("order")).unwrap_or_default()
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn wait(s: &SupervisorHandle, ready: impl Fn(&supervisor::ProjectSnapshot) -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        let snap = s.snapshot().unwrap();
        if ready(&snap) {
            return;
        }
        assert!(Instant::now() < end, "timed out: {snap:?}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn cleanup_holds_replacement_uses_original_profile_and_reports_shutdown_failure() {
    let project = Project::new(
        r#"
    shell: 'echo "start $MODE" >> order; exec sleep 15'
    environment: {MODE: first, DELETE: inherited}
    profiles:
      other: {environment: {MODE: next}}
    hooks:
      after_stop:
        shell: |
          echo "cleanup $MODE ${DELETE-missing}" >> order
          if [ "$MODE" = first ]; then
            while [ ! -f release ]; do sleep 0.02; done
          fi
          echo "finished $MODE" >> order
          exit 9
        environment: {DELETE: null}
        timeout: 4s
"#,
    );
    let (s, _, _) = supervisor::start(project.load()).unwrap();
    s.command(Command::StartAutostart);
    wait(&s, |_| project.lines() == "start first\n");
    s.command(Command::SelectProjectProfile(Some("other".into())));
    s.command(Command::Restart("app".into()));
    wait(&s, |snap| {
        snap.processes[0].lifecycle == Lifecycle::Stopping
            && project.lines().contains("cleanup first missing")
    });
    fs::write(project.0.join("release"), "").unwrap();
    wait(&s, |_| project.lines().contains("start next"));
    s.command(Command::Shutdown {
        deadline: Instant::now() + Duration::from_secs(6),
    });
    wait(&s, |snap| {
        snap.shutdown.as_ref().is_some_and(|s| s.complete)
    });
    let shutdown = s.snapshot().unwrap().shutdown.unwrap();
    assert_eq!(shutdown.failures.len(), 1);
    assert!(
        shutdown.failures[0]
            .detail
            .contains("after_stop: exited with code 9")
    );
    assert_eq!(
        project.lines(),
        "start first\ncleanup first missing\nfinished first\nstart next\ncleanup next missing\nfinished next\n"
    );
    s.stop_task();
}

#[test]
fn timeout_reaps_hook_tree_without_rewriting_the_one_shot_result() {
    let project = Project::new(
        r#"
    kind: one-shot
    shell: 'printf root; exit 7'
    success_exit_codes: [7]
    hooks:
      after_stop:
        shell: 'sleep 30 & echo $! > child; echo hook-output; wait'
        timeout: 500ms
"#,
    );
    let (s, _, outputs) = supervisor::start(project.load()).unwrap();
    s.command(Command::StartAutostart);
    wait(&s, |snap| snap.processes[0].lifecycle == Lifecycle::Done);
    let app = &s.snapshot().unwrap().processes[0];
    assert_eq!(app.recent_runs[0].exit_code, Some(7));
    let pid = fs::read_to_string(project.0.join("child"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    wait(&s, |_| {
        // SAFETY: signal zero only checks whether the recorded child exists.
        unsafe {
            libc::kill(pid, 0) == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
        }
    });
    let log = outputs.for_process_id(app.process_id).unwrap().snapshot();
    let lines = log
        .chunks
        .iter()
        .map(|c| match c {
            RetainedChunk::Data { text, .. } => text.trim_end(),
            RetainedChunk::Marker { label, .. } => label.as_str(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut remaining = lines.as_str();
    for entry in [
        "root",
        "after_stop",
        "hook-output",
        "timed out",
        "Run 1 completed · exit 7",
    ] {
        remaining = remaining
            .split_once(entry)
            .unwrap_or_else(|| panic!("{entry} missing or out of order: {lines}"))
            .1;
    }
    s.stop_task();
}

#[test]
fn shutdown_tightens_a_running_hook_deadline_and_spawn_failure_never_runs_cleanup() {
    let project = Project::new(
        r#"
    command: [sh, -c, 'exit 0']
    hooks:
      after_stop: {shell: 'echo hook >> order; exec sleep 30', timeout: 60s}
  missing:
    command: [unknown-stackhand-executable-72148]
    hooks:
      after_stop: {shell: 'echo missing >> order'}
"#,
    );
    let (s, _, _) = supervisor::start(project.load()).unwrap();
    s.command(Command::StartAutostart);
    wait(&s, |snap| {
        snap.processes[0].lifecycle == Lifecycle::Stopping
            && snap.processes[1].failure.is_some()
            && project.lines().contains("hook")
    });
    s.command(Command::Shutdown {
        deadline: Instant::now() + Duration::from_secs(3),
    });
    wait(&s, |snap| {
        snap.shutdown.as_ref().is_some_and(|s| s.complete)
    });
    let shutdown = s.snapshot().unwrap().shutdown.unwrap();
    assert!(!shutdown.timed_out);
    assert!(shutdown.failures[0].detail.contains("after_stop"));
    assert_eq!(project.lines(), "hook\n");
    s.stop_task();
}

#[test]
fn rerun_during_cleanup_preserves_the_first_success_and_defers_the_next_run() {
    let project = Project::new(
        r#"
    kind: one-shot
    shell: 'echo run >> order'
    hooks:
      after_stop:
        shell: 'echo hook >> order; while [ ! -f release ]; do sleep 0.02; done'
        timeout: 4s
"#,
    );
    let (s, _, _) = supervisor::start(project.load()).unwrap();
    s.command(Command::StartAutostart);
    wait(&s, |snap| {
        snap.processes[0].lifecycle == Lifecycle::Stopping && project.lines() == "run\nhook\n"
    });
    s.command(Command::Rerun("app".into()));
    assert_eq!(s.snapshot().unwrap().processes[0].current_run, Some(1));
    fs::write(project.0.join("release"), "").unwrap();
    wait(&s, |snap| {
        snap.processes[0].lifecycle == Lifecycle::Done && snap.processes[0].recent_runs.len() == 2
    });
    assert!(
        s.snapshot().unwrap().processes[0]
            .recent_runs
            .iter()
            .all(|run| run.exit == supervisor::RunExitDisposition::Success)
    );
    assert_eq!(project.lines(), "run\nhook\nrun\nhook\n");
    s.stop_task();
}

#[test]
fn plain_pipe_drains_its_unterminated_tail_before_the_end_marker() {
    let project = Project::new("    kind: one-shot\n    shell: 'printf final-tail'");
    let (s, _, outputs) = supervisor::start(project.load()).unwrap();
    s.command(Command::StartAutostart);
    wait(&s, |snap| snap.processes[0].lifecycle == Lifecycle::Done);
    let log = outputs.for_process(0).unwrap().snapshot();
    let chunks = log.chunks.iter().collect::<Vec<_>>();
    assert!(matches!(
        chunks.last(),
        Some(RetainedChunk::Marker {
            kind: crate::output::MarkerKind::End,
            ..
        })
    ));
    assert!(
        matches!(chunks.get(chunks.len()-2),Some(RetainedChunk::Data{text,..}) if text.trim()=="final-tail")
    );
    s.stop_task();
}
