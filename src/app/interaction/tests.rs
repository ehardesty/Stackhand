use crossterm::event::{KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::{Terminal, backend::TestBackend};

use super::*;
use crate::supervisor::{
    DesiredState, Lifecycle, ListeningPortsMetadata, ProcessId, RestartBudgetStatus,
};

fn process(name: &str, kind: crate::model::ProcessKind, process_id: u32) -> ProcessSnapshot {
    ProcessSnapshot {
        dependencies: vec![],
        process_id: ProcessId::new(process_id),
        name: name.to_string(),
        group: None,
        kind,
        enabled: true,
        autostart: true,
        input_focused: false,
        desired: DesiredState::Running,
        lifecycle: Lifecycle::Running,
        terminal_mode: crate::model::TerminalMode::Pipe,
        current_run: Some(1),
        current_profile: None,
        next_profile: None,
        root_pid: None,
        run_started_at_ms: Some(0),
        failure: None,
        metrics: None,
        listening_ports: None,
        blocked_reason: None,
        readiness: None,
        liveness: None,
        restart_backoff: None,
        automatic_restart_budget: RestartBudgetStatus {
            automatic_retries_used: 0,
            max_restarts: 5,
            exhausted: false,
        },
        recent_runs: Vec::new(),
    }
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn left_click(column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

#[test]
fn selection_and_lifecycle_commands_cross_one_state_seam() {
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".to_string(),
        selected_profile: None,
        available_profiles: Vec::new(),
        processes: vec![
            process("api", crate::model::ProcessKind::Service, 0),
            process("setup", crate::model::ProcessKind::OneShot, 1),
        ],
        now_ms: 0,
        shutdown: None,
    };
    let output = crate::output::OutputViews::new(2);
    let first = output.for_process(0).unwrap().snapshot();
    let second = output.for_process(1).unwrap().snapshot();
    let mut interaction = ProjectInteraction::default();
    interaction.update_project(&snapshot);

    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('j')),
            1,
            &SelectedPane::Logs(&first),
            &snapshot.processes[0],
            &first,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    let update = interaction.update_project(&snapshot);
    assert!(update.changed);
    assert_eq!(interaction.selected(), 1);

    interaction.route_input(
        key(KeyCode::Char('r')),
        1,
        &SelectedPane::Logs(&second),
        &snapshot.processes[1],
        &second,
        Rect::new(0, 0, 80, 20),
    );
    // A fast rerun followed by a selection move must never restart the
    // newly selected Service instead.
    interaction.route_input(
        key(KeyCode::Char('k')),
        1,
        &SelectedPane::Logs(&second),
        &snapshot.processes[1],
        &second,
        Rect::new(0, 0, 80, 20),
    );
    let update = interaction.update_project(&snapshot);
    assert_eq!(interaction.selected(), 0);
    assert_eq!(update.commands, vec![Command::Rerun("setup".to_string())]);
}

#[test]
fn visible_lifecycle_action_uses_the_existing_process_command_path() {
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".to_string(),
        selected_profile: None,
        available_profiles: Vec::new(),
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction::default();
    interaction.update_project(&snapshot);

    assert_eq!(
        interaction.route_visible_action(
            VisibleAction::LifecycleStop,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert_eq!(
        interaction.update_project(&snapshot).commands,
        vec![Command::Stop("api".to_string())]
    );
}

#[test]
fn clicking_a_rendered_port_requests_its_local_url() {
    let mut web = process("web", crate::model::ProcessKind::Service, 0);
    web.listening_ports = Some(ListeningPortsMetadata {
        ports: vec![5173, 8080],
        omitted: 0,
        best_effort: false,
    });
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".to_string(),
        selected_profile: None,
        available_profiles: Vec::new(),
        processes: vec![web],
        now_ms: 0,
        shutdown: None,
    };
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction::default();
    interaction.update_project(&snapshot);
    let (list, _, _) = crate::tui::project_layout(Rect::new(0, 0, 80, 24), 1);
    let port_column = (list.x..list.right())
        .find(|column| {
            process_port_at(
                list,
                *column,
                2,
                &interaction.ports_by_process,
                &interaction.process_list,
                interaction.profiles_visible,
                interaction.process_table.offset(),
            ) == Some(5173)
        })
        .expect("the port has a clickable cell");

    assert_eq!(
        interaction.route_input(
            left_click(port_column, 2),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::OpenPort(5173)
    );
}

#[test]
fn profile_keys_queue_global_selection_and_pending_apply_commands() {
    let mut snapshot = ProjectSnapshot {
        base_profile_name: "base".to_string(),
        selected_profile: None,
        available_profiles: vec!["cloud-dev".to_string(), "local".to_string()],
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction::default();
    interaction.update_project(&snapshot);

    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('p')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert!(interaction.profile_menu.is_open());
    for code in [
        KeyCode::Char('j'),
        KeyCode::Char('k'),
        KeyCode::Down,
        KeyCode::Up,
        KeyCode::Down,
    ] {
        assert_eq!(
            interaction.route_input(
                key(code),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
    }
    assert_eq!(
        interaction.route_input(
            key(KeyCode::Enter),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert!(!interaction.profile_menu.is_open());
    assert_eq!(
        interaction.update_project(&snapshot).commands,
        vec![Command::SelectProjectProfile(Some("cloud-dev".to_string()))]
    );

    snapshot.processes[0].current_run = Some(1);
    snapshot.processes[0].current_profile = Some("local".to_string());
    snapshot.processes[0].next_profile = Some("cloud-dev".to_string());
    interaction.update_project(&snapshot);
    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('R')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert_eq!(
        interaction.update_project(&snapshot).commands,
        vec![Command::RestartProfiledAutostart]
    );
}

#[test]
fn escape_closes_profile_menu_without_queueing_a_command() {
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".to_string(),
        selected_profile: None,
        available_profiles: vec!["cloud-dev".to_string()],
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction::default();
    interaction.update_project(&snapshot);

    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('p')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('s')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Ignored
    );
    assert!(interaction.profile_menu.is_open());
    assert!(interaction.update_project(&snapshot).commands.is_empty());

    assert_eq!(
        interaction.route_input(
            key(KeyCode::Esc),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert!(!interaction.profile_menu.is_open());
    assert!(interaction.update_project(&snapshot).commands.is_empty());
}

#[test]
fn profile_mouse_trigger_and_option_selection_are_routed_before_the_process_list() {
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".to_string(),
        selected_profile: None,
        available_profiles: vec!["cloud-dev".to_string()],
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction::default();
    interaction.update_project(&snapshot);
    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('p')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );

    let rows = [crate::tui::ProcessRowView {
        marked: false,
        unseen: false,
        name: "api".to_string(),
        status: "Ready".to_string(),
        state: crate::tui::RowState::Ready,
        profile: None,
        cpu: None,
        memory: None,
        ports: None,
        selected: true,
    }];
    let process_list = [crate::tui::ProcessListRow::Process(0)];
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    let render = |terminal: &mut Terminal<TestBackend>, interaction: &mut ProjectInteraction| {
        let (table_state, profile_menu, _) = interaction.render_state();
        terminal
            .draw(|frame| {
                crate::tui::render_project(
                    frame,
                    &rows,
                    &process_list,
                    table_state,
                    None,
                    None,
                    ConsoleViewState {
                        profile_menu_open: true,
                        ..ConsoleViewState::default()
                    },
                    "Processes · Profile: base ▾",
                    "",
                    profile_menu,
                );
            })
            .unwrap();
    };
    // Store the wrapper geometry during a real frame render.
    let (state, profile_menu, _) = interaction.render_state();
    terminal
        .draw(|frame| {
            crate::tui::render_project(
                frame,
                &rows,
                &process_list,
                state,
                None,
                None,
                ConsoleViewState {
                    profile_menu_open: true,
                    ..ConsoleViewState::default()
                },
                "Processes · Profile: base ▾",
                "",
                profile_menu,
            );
        })
        .unwrap();
    assert_eq!(
        interaction.route_input(
            left_click(15, 0),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert!(!interaction.profile_menu.is_open());

    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('p')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    render(&mut terminal, &mut interaction);
    let option_row = (1..24)
        .find(|row| {
            (0..80)
                .map(|column| terminal.backend().buffer()[(column, *row)].symbol())
                .collect::<String>()
                .contains("cloud-dev")
        })
        .expect("the named profile is rendered in the dropdown");
    assert_eq!(
        interaction.route_input(
            left_click(15, option_row),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert!(!interaction.profile_menu.is_open());
    assert_eq!(
        interaction.update_project(&snapshot).commands,
        vec![Command::SelectProjectProfile(Some("cloud-dev".to_string()))]
    );
}

#[test]
fn start_anyway_is_available_only_for_the_selected_waiting_process() {
    let mut snapshot = ProjectSnapshot {
        base_profile_name: "base".to_string(),
        selected_profile: None,
        available_profiles: Vec::new(),
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction::default();
    interaction.update_project(&snapshot);

    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('S')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert!(interaction.notice.as_deref().unwrap().contains("Waiting"));
    assert!(interaction.update_project(&snapshot).commands.is_empty());

    snapshot.processes[0].lifecycle = Lifecycle::Waiting;
    snapshot.processes[0].blocked_reason = Some("db: ready".to_string());
    interaction.update_project(&snapshot);
    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('S')),
            1,
            &pane,
            &snapshot.processes[0],
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert_eq!(
        interaction.update_project(&snapshot).commands,
        vec![Command::StartAnyway("api".to_string())]
    );
}

#[test]
fn retained_logs_are_labeled_as_logs_when_a_terminal_is_not_available() {
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction {
        logs: vec![ProcessLogs::default()],
        ..Default::default()
    };

    interaction.update_pane(&pane);
    let frame = interaction.frame(&pane, &retained, 20);

    assert_eq!(frame.view.pane, ConsolePaneKind::Pipe);
}

#[test]
fn a_console_tab_click_shows_that_view_and_focuses_it_from_any_focus() {
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let mut pty = process("api", crate::model::ProcessKind::Service, 0);
    pty.terminal_mode = crate::model::TerminalMode::Pty;
    for start_in_console in [false, true] {
        let mut interaction = ProjectInteraction {
            logs: vec![ProcessLogs::default()],
            ..Default::default()
        };
        interaction.logs[0].toggle_representation();
        if start_in_console {
            interaction.console.focus_console(None);
        }

        assert_eq!(
            interaction.route_visible_action(
                VisibleAction::SwitchView,
                &SelectedPane::Logs(&retained),
                &pty,
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert_eq!(
            interaction.logs[0].representation(true),
            OutputRepresentation::Terminal
        );
        assert_eq!(
            interaction.console.view().mode,
            crate::tui::ConsoleViewMode::Console,
            "start_in_console={start_in_console}"
        );
    }
}

#[test]
fn cancel_search_returns_to_the_pty_that_opened_it() {
    let output = crate::output::OutputViews::new(1);
    let retained = output.for_process(0).unwrap().snapshot();
    let mut interaction = ProjectInteraction {
        logs: vec![ProcessLogs::default()],
        ..Default::default()
    };

    interaction.logs[0].handle_key(
        KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        true,
        true,
        &retained,
        20,
    );
    assert_eq!(
        interaction.logs[0].representation(true),
        OutputRepresentation::Logs
    );

    interaction.logs[0].handle_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        true,
        true,
        &retained,
        20,
    );
    assert_eq!(
        interaction.logs[0].representation(true),
        OutputRepresentation::Terminal
    );
}

#[test]
fn pty_logs_fallback_routes_copy_to_the_logs_handler() {
    let output = crate::output::OutputViews::new(1);
    output.for_process(0).unwrap().append_at(
        1,
        crate::runtime::OutputStream::Stdout,
        0,
        b"quadrant log\n",
    );
    let retained = output.for_process(0).unwrap().snapshot();
    let mut process = process("api", crate::model::ProcessKind::Service, 0);
    process.terminal_mode = crate::model::TerminalMode::Pty;
    process.current_run = None;
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction {
        logs: vec![ProcessLogs::default()],
        ..Default::default()
    };
    interaction.console.focus_console(None);

    assert_eq!(
        interaction.route_input(
            key(KeyCode::Char('c')),
            1,
            &pane,
            &process,
            &retained,
            Rect::new(0, 0, 80, 20),
        ),
        InputResult::Changed
    );
    assert_ne!(
        interaction.console.view().warning,
        Some(ConsoleWarning::LogsCommandOnly),
        "copying visible PTY Logs must not be routed as child input"
    );
}

#[test]
fn logs_frame_reports_the_current_follow_state() {
    let output = crate::output::OutputViews::new(1);
    output.for_process(0).unwrap().append_at(
        1,
        crate::runtime::OutputStream::Stdout,
        0,
        (0..30)
            .map(|line| format!("line-{line}\n"))
            .collect::<String>()
            .as_bytes(),
    );
    let retained = output.for_process(0).unwrap().snapshot();
    let pane = SelectedPane::Logs(&retained);
    let mut interaction = ProjectInteraction {
        logs: vec![ProcessLogs::default()],
        ..Default::default()
    };

    interaction.logs[0].scroll_page(20, -1);
    assert!(!interaction.frame(&pane, &retained, 20).view.following);

    interaction.logs[0].scroll_page(20, 1);
    assert!(interaction.frame(&pane, &retained, 20).view.following);
}

#[test]
fn project_confirmation_owns_input_and_quit_cancels_without_stopping_the_session() {
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".into(),
        selected_profile: None,
        available_profiles: vec![],
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let mut ui = ProjectInteraction::default();
    ui.update_project(&snapshot);
    let logs = RetainedOutput::default();
    for cancel in [true, false] {
        for code in [
            KeyCode::Char('a'),
            KeyCode::Down,
            KeyCode::Down,
            KeyCode::Enter,
            KeyCode::Char('x'),
            KeyCode::Char(if cancel { 'q' } else { 'y' }),
        ] {
            let result = ui.route_input(
                key(code),
                1,
                &SelectedPane::Logs(&logs),
                &snapshot.processes[0],
                &logs,
                Rect::default(),
            );
            assert_ne!(result, InputResult::Quit);
        }
        let actions = ui.update_project(&snapshot).commands;
        if cancel {
            assert!(actions.is_empty());
        } else {
            assert_eq!(
                actions,
                [Command::Project(crate::supervisor::ProjectAction::StopAll)]
            );
        }
    }
}

#[test]
fn problem_and_name_jumps_preserve_the_previous_selection_and_cancel_is_inert() {
    let mut snapshot = ProjectSnapshot {
        base_profile_name: "base".into(),
        selected_profile: None,
        available_profiles: vec![],
        processes: ["web-api", "api-worker", "api"]
            .into_iter()
            .enumerate()
            .map(|(i, n)| process(n, crate::model::ProcessKind::Service, i as u32))
            .collect(),
        now_ms: 0,
        shutdown: None,
    };
    snapshot.processes[1].lifecycle = Lifecycle::Waiting;
    let mut ui = ProjectInteraction::default();
    ui.update_project(&snapshot);
    let logs = RetainedOutput::default();
    for (keys, expected) in [("gAP\x1b", 0), ("gAPI\n", 2), ("e", 1), ("-", 2), ("E", 1)] {
        for c in keys.chars() {
            let code = match c {
                '\x1b' => KeyCode::Esc,
                '\n' => KeyCode::Enter,
                _ => KeyCode::Char(c),
            };
            ui.route_input(
                key(code),
                1,
                &SelectedPane::Logs(&logs),
                &snapshot.processes[ui.selected()],
                &logs,
                Rect::default(),
            );
            assert!(ui.update_project(&snapshot).commands.is_empty());
        }
        assert_eq!(ui.selected(), expected);
    }
}

#[test]
fn help_closes_without_quitting_and_prompt_text_keeps_ownership_of_shortcuts() {
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".into(),
        selected_profile: None,
        available_profiles: vec![],
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let mut ui = ProjectInteraction::default();
    ui.update_project(&snapshot);
    let logs = RetainedOutput::default();
    let area = Rect::new(0, 0, 40, 10);
    let send = |ui: &mut ProjectInteraction, event| {
        ui.route_input(
            event,
            1,
            &SelectedPane::Logs(&logs),
            &snapshot.processes[0],
            &logs,
            area,
        )
    };
    send(&mut ui, key(KeyCode::Char('s')));
    assert!(ui.notice.is_some());
    assert!(ui.dialog(&snapshot, area).is_none());
    send(&mut ui, left_click(1, 1));
    assert!(ui.notice.is_none());
    for exit in [KeyCode::Esc, KeyCode::Char('q'), KeyCode::Char('?')] {
        send(&mut ui, key(KeyCode::Char('?')));
        for _ in 0..6 {
            send(&mut ui, key(KeyCode::PageDown));
        }
        let end = ui.dialog(&snapshot, area).unwrap().top;
        send(&mut ui, key(KeyCode::Up));
        assert_eq!(ui.dialog(&snapshot, area).unwrap().top, end - 1);
        assert_eq!(send(&mut ui, key(exit)), InputResult::Changed);
        assert!(ui.dialog(&snapshot, area).is_none());
    }
    for c in "/?Ra".chars() {
        send(&mut ui, key(KeyCode::Char(c)));
    }
    assert!(ui.logs[0].is_prompt_open());
    assert!(ui.dialog(&snapshot, area).is_none());
    assert!(ui.update_project(&snapshot).commands.is_empty());
}

#[test]
fn zoom_uses_the_full_console_and_restores_the_list_before_opening_profiles() {
    let snapshot = ProjectSnapshot {
        base_profile_name: "base".into(),
        selected_profile: None,
        available_profiles: vec!["other".into()],
        processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
        now_ms: 0,
        shutdown: None,
    };
    let mut ui = ProjectInteraction::default();
    ui.update_project(&snapshot);
    let logs = RetainedOutput::default();
    for area in [Rect::new(0, 0, 80, 24), Rect::new(0, 0, 180, 32)] {
        let send = |ui: &mut ProjectInteraction, c| {
            ui.route_input(
                key(KeyCode::Char(c)),
                1,
                &SelectedPane::Logs(&logs),
                &snapshot.processes[0],
                &logs,
                area,
            )
        };
        send(&mut ui, 'z');
        let (list, pane, _) = crate::tui::layout_for(area, 1, ui.zoomed());
        assert!(list.is_empty());
        assert_eq!(
            pane_inner(pane),
            Rect::new(1, 1, area.width - 2, area.height - 3)
        );
        send(&mut ui, 'p');
        assert!(ui.profile_menu.is_open() && !ui.zoomed());
        ui.profile_menu.close();
    }
}

mod logs;
