//! Capture safe launch-time descriptions while the resolver has all layers.
//! No file reads or access to the child's environment in the event loop.
use super::show::duration_label;
use super::*;
use crate::model::{CommandForm, InputPolicy, ProcessKind, TerminalMode};
use std::fmt::Write;

#[derive(Default)]
pub(crate) struct Inspection {
    reports: BTreeMap<Option<String>, BTreeMap<String, String>>,
    pub paths: String,
}

impl Inspection {
    pub fn report(&self, profile: &Option<String>, process: &str) -> Option<&str> {
        Some(self.reports.get(profile)?.get(process)?.as_str())
    }

    pub(super) fn record(&mut self, profile: Option<&str>, p: &ProcessSpec, sources: String) {
        let mut info = String::new();
        match &p.command {
            CommandForm::Direct { program, args } => writeln!(
                info,
                "Program · {} ({} arguments hidden)",
                program.to_string_lossy(),
                args.len()
            ),
            CommandForm::Shell { .. } => writeln!(info, "Shell command · text hidden"),
        }
        .unwrap();
        writeln!(info, "Directory · {}", p.working_dir.display()).unwrap();
        let kind = match p.kind {
            ProcessKind::Service => "Service",
            ProcessKind::OneShot => "One-shot",
        };
        let terminal = match p.terminal_mode {
            TerminalMode::Pty => "PTY",
            TerminalMode::Pipe => "pipe",
        };
        let input = match p.input_policy {
            InputPolicy::Focused => "when focused",
            InputPolicy::Disabled => "disabled",
        };
        writeln!(info, "{kind} · {terminal} · input {input}").unwrap();
        let policy = p.restart.policy.label().replace('_', " ");
        let recovery = if p.restart.on_unhealthy {
            "restart when unhealthy"
        } else {
            "keep running when unhealthy"
        };
        writeln!(
            info,
            "Restart · {policy} · {} backoff · {} retries · {recovery}",
            duration_label(p.restart.backoff),
            p.restart.max_restarts
        )
        .unwrap();
        if let Some(timeout) = p.readiness.as_ref().and_then(|r| r.startup_timeout) {
            writeln!(info, "Startup timeout · {}", duration_label(timeout)).unwrap();
        }
        for (kind, checks) in [
            ("Ready", p.readiness.as_ref().map(|r| &r.checks)),
            ("Live", p.liveness.as_ref().map(|r| &r.checks)),
        ] {
            for c in checks.into_iter().flatten() {
                writeln!(
                    info,
                    "{kind} · {} every {} · timeout {} · pass {} / fail {}",
                    crate::supervisor::ReadinessCheckKind::from(&c.probe).label(),
                    duration_label(c.interval),
                    duration_label(c.timeout),
                    c.success_threshold,
                    c.failure_threshold
                )
                .unwrap();
            }
        }
        if let Some(hook) = &p.after_stop {
            writeln!(
                info,
                "after_stop · {} timeout",
                duration_label(hook.timeout)
            )
            .unwrap();
        }
        info.push_str("\nSources at launch\n");
        info.push_str(&sources);
        self.reports
            .entry(profile.map(str::to_owned))
            .or_default()
            .insert(p.name.clone(), info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_reports_keep_loaded_sources_and_hide_env_shell_and_arguments() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!(
            "stackhand-inspect-{:?}-{}",
            std::thread::current().id(),
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("stackhand.yaml");
        fs::write(dir.join("local.env"), "TOKEN=secret-file-value").unwrap();
        fs::write(
            &path,
            r#"version: 1
profiles:
  local:
    env_files: [local.env]
processes:
  svc:
    command: [echo, secret-argument]
    environment: {PASSWORD: secret-inline}
    hooks: {after_stop: {shell: 'echo secret-cleanup'}}
  setup:
    shell: echo secret-shell
"#,
        )
        .unwrap();
        let (_, capture) = ProjectSelection {
            path: Some(path),
            ..Default::default()
        }
        .resolve_interactive()
        .unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let local = Some("local".into());
        for name in ["svc", "setup"] {
            let base = capture.report(&None, name).unwrap();
            let overlay = capture.report(&local, name).unwrap();
            assert!(!base.contains("local.env"));
            assert!(overlay.contains("local.env") && overlay.contains("TOKEN"));
            assert!(!base.contains("secret-") && !overlay.contains("secret-"));
        }
    }
}
