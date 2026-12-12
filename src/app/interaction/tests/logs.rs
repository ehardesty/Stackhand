use super::*;
use crate::{
    model::ProcessKind,
    output::{OutputViews, ScopeCache},
    runtime::OutputStream,
};

#[test]
fn combined_logs_keep_unread_marks_and_own_selection_without_targeting_a_process() {
    let mut project = ProjectSnapshot {
        base_profile_name: "base".into(),
        selected_profile: None,
        available_profiles: vec![],
        processes: vec![
            process("api", ProcessKind::Service, 0),
            process("db", ProcessKind::Service, 1),
        ],
        now_ms: 0,
        shutdown: None,
    };
    let mut ui = ProjectInteraction::default();
    ui.update_project(&project);
    let views = OutputViews::new(2);
    views
        .for_process(0)
        .unwrap()
        .append(1, OutputStream::Stdout, b"api line\n");
    views
        .for_process(1)
        .unwrap()
        .append(1, OutputStream::Stdout, b"db line\n");
    let mut cache = ScopeCache::default();
    let send = |ui: &mut ProjectInteraction,
                project: &ProjectSnapshot,
                code: KeyCode,
                output: &RetainedOutput| {
        ui.route_input(
            key(code),
            1,
            &SelectedPane::Logs(output),
            &project.processes[ui.selected()],
            output,
            Rect::new(0, 0, 80, 10),
        );
    };
    let first = ui.snapshot(&mut cache, &views, &project);
    for c in [' ', 'j'] {
        send(&mut ui, &project, KeyCode::Char(c), first);
    }
    project.processes[0].lifecycle = Lifecycle::Stopped;
    ui.update_project(&project);
    let mut rows = crate::app::view_model::process_rows(&project, ui.selected());
    ui.mark_rows(&mut rows);
    assert!(rows[0].name.contains('✓') && rows[0].name.contains('•'));
    send(&mut ui, &project, KeyCode::Char('L'), first);
    let output = ui.snapshot(&mut cache, &views, &project);
    ui.refresh_logs(output);
    let lines = ui
        .frame(&SelectedPane::Logs(output), output, 10)
        .lines
        .unwrap();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].text.contains("[api]"));
    let area = Rect::new(0, 0, 80, 10);
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        let mouse = MouseEvent {
            kind,
            column: if matches!(kind, MouseEventKind::Down(_)) {
                0
            } else {
                5
            },
            row: 0,
            modifiers: KeyModifiers::NONE,
        };
        ui.logs[1].handle_mouse(mouse, area, 1, output);
    }
    let selected = |ui: &mut ProjectInteraction| {
        ui.frame(&SelectedPane::Logs(output), output, 10)
            .view
            .logs_selection
    };
    assert!(selected(&mut ui));
    send(&mut ui, &project, KeyCode::Esc, output);
    assert!(ui.combined() && !selected(&mut ui));
    for code in [KeyCode::Char('l'), KeyCode::Esc, KeyCode::Char('r')] {
        send(&mut ui, &project, code, output);
    }
    assert!(ui.combined() && ui.update_project(&project).commands.is_empty());
    send(&mut ui, &project, KeyCode::Char('k'), output);
    ui.update_project(&project);
    assert!(!ui.combined() && ui.selected() == 0);
}

#[test]
fn terminal_fallback_keeps_shutdown_output_while_the_run_is_still_current() {
    let mut worker = process("worker", ProcessKind::Service, 0);
    worker.terminal_mode = crate::model::TerminalMode::Pty;
    let mut project = ProjectSnapshot {
        base_profile_name: "base".into(),
        selected_profile: None,
        available_profiles: vec![],
        processes: vec![worker],
        now_ms: 0,
        shutdown: None,
    };
    let views = OutputViews::new(1);
    let output = views.for_process(0).unwrap();
    output.append(1, OutputStream::Stdout, b"ready\n");
    let mut ui = ProjectInteraction::default();
    let mut cache = ScopeCache::default();
    ui.update_project(&project);
    let retained = ui.snapshot(&mut cache, &views, &project);
    ui.refresh_logs(retained);
    project.processes[0].lifecycle = Lifecycle::Stopping;
    output.append(1, OutputStream::Stdout, b"flushing state\n");
    ui.update_project(&project);
    let retained = ui.snapshot(&mut cache, &views, &project);
    ui.refresh_logs(retained);
    let lines = ui
        .frame(&SelectedPane::Logs(retained), retained, 10)
        .lines
        .unwrap();
    assert!(lines.last().unwrap().text.contains("flushing state"));
}
