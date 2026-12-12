use super::{Project, Terminal, wait_until};
use serde_json::Value;
use std::{
    fs,
    process::{Command, Stdio},
};

fn command(p: &Project, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stackhand"));
    cmd.current_dir(p.config.parent().unwrap())
        // Exercise discovery from an agent with a different temporary directory.
        .env("TMPDIR", &p.root)
        .args(args)
        .arg("--json")
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    cmd
}

fn call(p: &Project, args: &[&str]) -> Value {
    let output = command(p, args).output().unwrap();
    let v: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{args:?}: {output:?}"));
    assert_eq!(output.status.code().unwrap(), v["exit"], "{v}");
    assert!(!v.to_string().contains("PROBE_SECRET"), "{v}");
    v
}

fn start(p: &Project, args: &[&str]) -> Terminal {
    let mut t = Terminal::start(p, args, None);
    wait_until(
        || {
            assert!(t.child.try_wait().unwrap().is_none(), "{}", t.text());
            call(p, &["status"])["exit"] == 0
        },
        "session registration",
    );
    t
}

#[test]
fn duplicate_sessions_require_exact_selection_even_after_config_edits() {
    let p = Project::new();
    let mut a = start(&p, &["--no-autostart"]);
    let id = call(&p, &["status"])["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let cursor = call(&p, &["logs", "--cursor"]);
    let mut b = Terminal::start(&p, &["--no-autostart"], None);
    wait_until(
        || call(&p, &["status"])["result"] == "ambiguous",
        "duplicate discovery",
    );
    let ambiguous = call(&p, &["status"]);
    let matches = ambiguous["sessions"].as_array().unwrap();
    assert_eq!(matches.len(), 2);
    assert!(matches.iter().all(|s| s["matches_cwd"] == true));
    assert_ne!(matches[0]["pid"], matches[1]["pid"]);
    let short = matches.iter().find(|s| s["id"] == id).unwrap()["short_id"]
        .as_str()
        .unwrap();
    wait_until(|| a.text().contains(&id[..8]), "TUI session ID");
    assert_eq!(call(&p, &["--session", short, "status"])["session"], id);
    fs::write(&p.config, "invalid: [").unwrap();
    assert_eq!(call(&p, &["start", "pty"])["result"], "ambiguous");
    let status = call(&p, &["status", "--session", &id]);
    assert_eq!(status["processes"][0]["lifecycle"], "idle", "{status}");
    a.send(b"q");
    assert!(a.wait().success());
    assert_eq!(
        call(&p, &["start", "pty", "--session", &id])["result"],
        "missing"
    );
    assert_eq!(
        call(&p, &["restart", "pty", "--session", short])["result"],
        "missing"
    );
    assert_ne!(call(&p, &["status"])["session"], id);
    assert_eq!(
        call(&p, &["logs", "--after", cursor["cursor"].as_str().unwrap()])["result"],
        "wrong_session"
    );
    b.send(b"q");
    assert!(b.wait().success());
}

#[test]
fn batch_restarts_follow_the_new_ready_run_and_preserve_setup() {
    let p = Project::new();
    fs::write(
        &p.config,
        r#"version: 1
processes:
  worker:
    depends_on: {api: ready, prepare: completed_successfully}
    shell: 'echo worker-start; exec sleep 60'
  api:
    depends_on: {prepare: completed_successfully}
    ready:
      log: {contains: listening}
    shell: 'sleep 0.3; echo listening; exec sleep 60'
  prepare:
    kind: one-shot
    success_exit_codes: [7]
    shell: 'exit 7'
  retry:
    autostart: false
    kind: one-shot
    restart: {policy: on_failure, backoff: 50ms, max_restarts: 2}
    shell: 'if [ ! -f retried ]; then touch retried; exit 1; fi'
  slow:
    autostart: false
    ready:
      log: {contains: serving}
      startup_timeout: 1s
    restart: {policy: on_failure, backoff: 50ms, max_restarts: 1}
    shell: 'if [ -f attempted ]; then echo serving; else touch attempted; fi; exec sleep 60'
  broken:
    kind: one-shot
    autostart: false
    restart: {policy: on_failure, backoff: 50ms, max_restarts: 1}
    shell: 'exit 9'
  dependent:
    depends_on: {broken: completed_successfully}
    autostart: false
    shell: 'exit 0'
"#,
    )
    .unwrap();
    let mut t = start(&p, &[]);
    let ready = call(&p, &["wait", "worker", "prepare", "--timeout", "8s"]);
    assert_eq!(ready["targets"][1]["exit_code"], 7, "{ready}");
    assert_eq!(ready["exit"], 0, "{ready}");
    let bad = call(&p, &["restart", "worker", "absent"]);
    assert_eq!(bad["targets"][0]["result"], "skipped", "{bad}");
    let before = call(&p, &["logs", "--cursor"]);
    let result = call(
        &p,
        &[
            "restart",
            "worker",
            "api",
            "worker",
            "--wait",
            "--timeout",
            "8s",
        ],
    );
    assert_eq!(result["exit"], 0, "{result}");
    let targets = result["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0]["run"], 2, "{result}");
    assert_eq!(targets[1]["result"], "ready", "{result}");
    let logs = call(
        &p,
        &[
            "logs",
            "api",
            "worker",
            "--after",
            before["cursor"].as_str().unwrap(),
        ],
    );
    let rows = logs["records"].as_array().unwrap();
    let ready = rows
        .iter()
        .position(|r| r["text"] == "listening" && r["run"] == 2)
        .unwrap();
    let worker = rows
        .iter()
        .position(|r| r["process"] == "worker" && r["marker"] == "start")
        .unwrap();
    assert!(ready < worker, "{logs}");
    assert_eq!(call(&p, &["wait", "prepare"])["targets"][0]["run"], 1);
    let retried = call(&p, &["start", "retry", "--wait", "--timeout", "5s"]);
    assert_eq!(retried["targets"][0]["first_run"], 1, "{retried}");
    assert_eq!(retried["targets"][0]["run"], 2, "{retried}");
    assert_eq!(retried["exit"], 0, "{retried}");
    let recovered = call(&p, &["start", "slow", "--wait", "--timeout", "8s"]);
    assert_eq!(recovered["targets"][0]["result"], "ready", "{recovered}");
    assert_eq!(recovered["targets"][0]["first_run"], 1);
    assert_eq!(recovered["targets"][0]["run"], 2);
    let failed = call(
        &p,
        &[
            "restart",
            "dependent",
            "broken",
            "--wait",
            "--timeout",
            "5s",
        ],
    );
    assert_eq!(failed["exit"], 1, "{failed}");
    assert_eq!(failed["targets"][0]["result"], "blocked", "{failed}");
    assert_eq!(failed["targets"][0]["blocked_on"][0], "broken");
    assert_eq!(failed["targets"][1]["result"], "exhausted", "{failed}");
    assert_eq!(failed["targets"][1]["run"], 2);
    assert!(t.text().contains("CLI"));
    t.send(b"q");
    assert!(t.wait().success());
}

#[test]
fn failed_checks_stay_private_and_quit_releases_waits_and_process_trees() {
    let mut p = Project::new();
    let mut config = fs::read_to_string(&p.config).unwrap();
    config.push_str(
        r#"  unhealthy:
    shell: 'exec sleep 60'
    ready:
      all:
        - exec: {shell: 'echo PROBE_SECRET; echo PROBE_SECRET >&2; exit 17'}
        - log: {contains: never}
      interval: 100ms
      failure_threshold: 1
  blocked:
    depends_on: {unhealthy: ready}
    shell: 'exit 1'
"#,
    );
    fs::write(&p.config, config).unwrap();
    let mut t = start(&p, &[]);
    p.capture_trees();
    wait_until(
        || {
            let why = call(&p, &["why", "blocked"]);
            let cause = &why["why"]["unsatisfied"][0]["dependency"];
            cause["readiness"]["children"][0]["failures"]
                .as_u64()
                .unwrap_or(0)
                > 0
        },
        "failed nested check",
    );
    let why = call(&p, &["why", "blocked"]);
    assert_eq!(
        why["why"]["unsatisfied"][0]["dependency"]["readiness"]["children"][0]["last_failure"]["code"],
        17
    );
    let text = Command::new(env!("CARGO_BIN_EXE_stackhand"))
        .current_dir(&p.root)
        .args(["why", "blocked"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&text.stdout).contains("PROBE_SECRET"));
    let timed = call(
        &p,
        &[
            "wait",
            "absent",
            "blocked",
            "unhealthy",
            "--timeout",
            "50ms",
        ],
    );
    assert_eq!(timed["exit"], 4, "{timed}");
    assert_eq!(timed["targets"][1]["blocked_on"][0], "unhealthy");
    assert_eq!(
        timed["targets"][2]["readiness"]["children"][0]["last_failure"]["code"],
        17
    );
    let waiting = command(&p, &["restart", "blocked", "--wait"])
        .spawn()
        .unwrap();
    wait_until(|| t.text().contains("CLI"), "CLI notice");
    let registry = call(&p, &["sessions"]);
    let path = format!(
        "{}/{}.sock",
        registry["directory"].as_str().unwrap(),
        timed["session"].as_str().unwrap()
    );
    let _slow = std::os::unix::net::UnixStream::connect(path).unwrap();
    t.send(b"q");
    assert!(t.wait().success());
    p.assert_trees_gone();
    let lost = waiting.wait_with_output().unwrap();
    assert_eq!(lost.status.code(), Some(3), "{lost:?}");
}

#[test]
fn cursor_tracks_partial_lines_across_streams_and_pages() {
    let p = Project::new();
    fs::write(
        &p.config,
        r#"version: 1
processes:
  api:
    shell: |
      printf partial
      while [ ! -f finish ]; do sleep 0.05; done
      printf '%s\n' '-complete'
      awk 'BEGIN { for(i=0;i<1150;i++) print "line-"i }'
  web:
    terminal: {mode: pipe, input: disabled}
    autostart: false
    kind: one-shot
    shell: 'echo intervening >&2'
"#,
    )
    .unwrap();
    let mut t = start(&p, &[]);
    wait_until(
        || {
            call(&p, &["logs", "api"])["records"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["partial"] == true))
        },
        "partial output",
    );
    let before = call(&p, &["logs", "--cursor"]);
    assert_eq!(call(&p, &["start", "web", "--wait"])["exit"], 0);
    fs::write(p.root.join("finish"), "").unwrap();
    wait_until(
        || {
            call(&p, &["logs", "api", "--tail", "4"])["records"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["text"] == "line-1149"))
        },
        "burst retained",
    );
    let mut after = before["cursor"].as_str().unwrap().to_owned();
    let mut data = Vec::new();
    for _ in 0..4 {
        let page = call(&p, &["logs", "api", "web", "--after", &after]);
        assert_eq!(page["result"], "ok");
        data.extend(
            page["records"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["stream"].is_string())
                .cloned(),
        );
        after = page["cursor"].as_str().unwrap().into();
        if page["more"] == false {
            break;
        }
    }
    let actual: Vec<_> = data
        .iter()
        .skip(2)
        .map(|r| r["text"].as_str().unwrap())
        .collect();
    let expected: Vec<_> = (0..1150).map(|n| format!("line-{n}")).collect();
    assert_eq!(actual, expected);
    assert_eq!(data[0]["text"], "partial-complete");
    assert_eq!(data[0]["stream"], "combined");
    assert_eq!(data[0]["update"], true);
    assert_eq!(data[1]["stream"], "stderr");
    assert!(
        data.windows(2)
            .all(|w| w[0]["sequence"].as_u64() < w[1]["sequence"].as_u64())
    );
    assert_eq!(
        call(&p, &["logs", "web", "--after", &after])["result"],
        "query_changed"
    );
    t.send(b"q");
    assert!(t.wait().success());
}

#[test]
fn manual_restart_supersedes_a_wait_and_eviction_reports_a_resumable_gap() {
    let p = Project::new();
    fs::write(
        &p.config,
        r#"version: 1
settings:
  output: {per_process_history_bytes: 1MiB}
processes:
  api:
    ready:
      log: {contains: never}
    shell: 'exec sleep 60'
  burst:
    kind: one-shot
    autostart: false
    terminal: {mode: pipe, input: disabled}
    shell: |
      awk 'BEGIN { for(i=0;i<1250;i++) printf "%01000d\n",i }'
"#,
    )
    .unwrap();
    let mut t = start(&p, &[]);
    let pending = command(&p, &["restart", "api", "--wait", "--timeout", "8s"])
        .spawn()
        .unwrap();
    wait_until(
        || call(&p, &["status", "api"])["processes"][0]["run"] == 2,
        "second API Run",
    );
    t.send(b"r");
    let out = pending.wait_with_output().unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["targets"][0]["result"], "superseded", "{result}");
    assert_eq!(result["targets"][0]["run"], 2);
    let cursor = call(&p, &["logs", "--cursor"]);
    let burst = call(&p, &["start", "burst", "--wait", "--timeout", "10s"]);
    assert_eq!(burst["exit"], 0, "{burst}");
    let gap = call(&p, &["logs", "--after", cursor["cursor"].as_str().unwrap()]);
    assert_eq!(gap["result"], "gap");
    assert_eq!(gap["gap"], serde_json::json!(["burst"]));
    let next = call(&p, &["logs", "--after", gap["cursor"].as_str().unwrap()]);
    assert_eq!(next["result"], "ok");
    assert!(next["records"].as_array().is_some_and(|a| !a.is_empty()));
    t.send(b"q");
    assert!(t.wait().success());
}

#[test]
fn a_linked_worktree_tracks_head_without_changing_the_restart_target() {
    let main = Project::new();
    let mut feature = Project::new();
    let git = |cwd: &std::path::Path, args: &[&str]| {
        let output = Command::new("git")
            .current_dir(cwd)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_DEFAULT_REF_FORMAT", "files")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&main.root, &["init", "-b", "main"]);
    git(&main.root, &["commit", "--allow-empty", "-m", "fixture"]);
    let linked = feature.root.join("linked checkout");
    git(
        &main.root,
        &[
            "worktree",
            "add",
            "-b",
            "feature/reports",
            linked.to_str().unwrap(),
        ],
    );
    let nested = linked.join("apps/web");
    fs::create_dir_all(nested.join("src")).unwrap();
    feature.config = nested.join("stackhand.yaml");
    for project in [&main, &feature] {
        fs::write(
            &project.config,
            "version: 1\nbase_profile_name: local\nprocesses:\n  web:\n    command: [sleep, '60']\n",
        )
        .unwrap();
    }
    let mut a = start(&main, &[]);
    let mut b = start(&feature, &[]);
    for project in [&main, &feature] {
        assert_eq!(
            call(project, &["wait", "web", "--timeout", "5s"])["exit"],
            0
        );
    }
    let before = call(&feature, &["status"]);
    assert_eq!(before["worktree"], json_path(&linked));
    assert_eq!(before["checkout"], json_path(&nested));
    assert_eq!(before["branch"], "feature/reports");
    let listing = call(&feature, &["sessions"]);
    let row = listing["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == before["session"])
        .unwrap();
    assert_eq!(row["matches_cwd"], true);
    assert_eq!(row["base_profile"], "local");
    assert_eq!(row["started_at_ms"], before["started_at_ms"]);
    assert!(row["started_at_ms"].is_number());
    git(&linked, &["switch", "--detach"]);
    let restart = command(&feature, &["restart", "web", "--wait", "--timeout", "5s"])
        .current_dir(nested.join("src"))
        .output()
        .unwrap();
    let reply: Value = serde_json::from_slice(&restart.stdout).unwrap();
    assert_eq!(reply["session"], before["session"]);
    assert_eq!(reply["targets"][0]["run"], 2, "{reply}");
    let after = call(
        &main,
        &["status", "--session", row["short_id"].as_str().unwrap()],
    );
    assert!(after["branch"].is_null());
    assert_eq!(after["detached_head"], git(&linked, &["rev-parse", "HEAD"]));
    assert_eq!(after["matches_cwd"], false);
    let untouched = call(&main, &["status"]);
    assert_eq!(untouched["branch"], "main");
    assert_eq!(untouched["processes"][0]["run"], 1);
    // A reftable placeholder is not the branch. Keep the worktree label.
    fs::write(main.root.join(".git/HEAD"), "ref: refs/heads/.invalid\n").unwrap();
    let unknown = call(&main, &["status"]);
    assert_eq!(unknown["worktree"], json_path(&main.root));
    assert!(unknown["branch"].is_null() && unknown["detached_head"].is_null());
    assert_eq!(unknown["session"], untouched["session"]);
    a.send(b"q");
    b.send(b"q");
    assert!(a.wait().success() && b.wait().success());
}

fn json_path(path: &std::path::Path) -> Value {
    serde_json::json!(path.canonicalize().unwrap())
}

#[test]
fn overlapping_restarts_share_the_pending_run_but_respect_a_manual_stop() {
    let p = Project::new();
    fs::write(
        &p.config,
        r#"version: 1
processes:
  api:
    shell: 'echo serving; exec sleep 60'
    ready: {log: {contains: serving}}
    hooks:
      after_stop:
        shell: 'touch cleaning; while [ ! -f release ]; do sleep 0.05; done'
        timeout: 10s
  worker:
    shell: 'exec sleep 60'
"#,
    )
    .unwrap();
    let mut t = start(&p, &[]);
    assert_eq!(
        call(&p, &["wait", "api", "worker", "--timeout", "5s"])["exit"],
        0
    );
    for action in ["restart", "stop"] {
        let _ = fs::remove_file(p.root.join("cleaning"));
        assert_eq!(call(&p, &[action, "api"])["exit"], 0);
        wait_until(|| p.root.join("cleaning").exists(), "API cleanup hook");
        if action == "restart" {
            let start = call(&p, &["start", "api"]);
            assert_eq!(start["targets"][0]["result"], "unchanged", "{start}");
            let batch = command(
                &p,
                &["restart", "api", "worker", "--wait", "--timeout", "8s"],
            )
            .spawn()
            .unwrap();
            wait_until(
                || call(&p, &["status", "worker"])["processes"][0]["run"] == 2,
                "worker replacement",
            );
            fs::write(p.root.join("release"), "").unwrap();
            let output = batch.wait_with_output().unwrap();
            let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(reply["exit"], 0, "{reply}");
            assert_eq!(reply["targets"][0]["first_run"], 2, "{reply}");
            assert_eq!(reply["targets"][0]["run"], 2, "{reply}");
            fs::remove_file(p.root.join("release")).unwrap();
        } else {
            let reject = call(&p, &["restart", "api", "worker"]);
            assert_eq!(reject["targets"][0]["reason"], "stopping", "{reject}");
            assert_eq!(reject["targets"][1]["result"], "skipped", "{reject}");
            fs::write(p.root.join("release"), "").unwrap();
        }
    }
    t.send(b"q");
    assert!(t.wait().success());
}
