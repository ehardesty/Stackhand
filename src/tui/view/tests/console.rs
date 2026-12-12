use super::*;

#[test]
fn logs_current_match_is_visibly_distinct() {
    let backend = ratatui::backend::TestBackend::new(40, 8);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let mut profile_menu = ProjectProfileMenu::default();
    let lines = [PipeLine {
        bookmarked: false,
        label: None,
        error: None,
        text: "00:00:00.000 out: before needle after".to_string(),
        marker: false,
        source: Some((1, 0)),
        content_offset: 18,
        highlight: Some((25, 31)),
        selection: None,
    }];
    let mut process_table_state = TableState::default();
    terminal
        .draw(|frame| {
            render_project(
                frame,
                &[],
                &[],
                &mut process_table_state,
                None,
                Some(&lines),
                ConsoleViewState {
                    pane: ConsolePaneKind::Pipe,
                    ..ConsoleViewState::default()
                },
                "Processes",
                "Logs · demo · search: /needle · 1/1",
                &mut profile_menu,
            );
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    assert!(
        buffer
            .content()
            .iter()
            .any(|cell| cell.modifier.contains(Modifier::REVERSED) && cell.symbol() == "n")
    );
}

fn render_console_frame(
    view: ConsoleViewState,
    status: Option<&str>,
    visible_actions: &mut VisibleActions,
) -> Buffer {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 16)).unwrap();
    terminal
        .draw(|frame| {
            render_project_with_search(
                frame,
                &[row("api", "Ready", true)],
                &[ProcessListRow::Process(0)],
                &mut TableState::default(),
                ConsoleContent {
                    body: ConsoleBody::Logs(&[]),
                    header: "api · run 1",
                    status,
                    ..ConsoleContent::default()
                },
                view,
                "Processes",
                &mut ProjectProfileMenu::default(),
                visible_actions,
            );
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn click(column: u16, row: u16) -> crossterm::event::MouseEvent {
    crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column,
        row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    }
}

fn text_position(buffer: &Buffer, needle: &str) -> (u16, u16) {
    (0..buffer.area.height)
        .find_map(|row| {
            let line = buffer_line(buffer, row);
            line.find(needle)
                .map(|byte| (line[..byte].chars().count() as u16, row))
        })
        .unwrap_or_else(|| panic!("{needle:?} is not rendered"))
}

#[test]
fn console_tabs_name_both_views_and_the_hidden_one_is_clickable() {
    let mut actions = VisibleActions::default();
    let logs_view = ConsoleViewState {
        pane: ConsolePaneKind::Pipe,
        terminal_available: true,
        ..ConsoleViewState::default()
    };
    let buffer = render_console_frame(logs_view, None, &mut actions);
    let (terminal_x, row) = text_position(&buffer, " Terminal │ Logs  api · run 1 ");
    let (logs_x, _) = text_position(&buffer, " Logs ");

    assert_eq!(
        actions.handle_mouse(&click(terminal_x + 2, row)),
        VisibleActionEvent::Selected(VisibleAction::SwitchView)
    );
    assert_eq!(
        actions.handle_mouse(&click(logs_x + 2, row)),
        VisibleActionEvent::Ignored,
        "the shown view is not a toggle"
    );

    let pipe_only = ConsoleViewState {
        pane: ConsolePaneKind::Pipe,
        ..ConsoleViewState::default()
    };
    let buffer = render_console_frame(pipe_only, None, &mut actions);
    assert!(!buffer_text(&buffer).contains("Terminal"));
    assert!(buffer_text(&buffer).contains(" Logs  api · run 1 "));
}

#[test]
fn console_status_sits_in_the_bottom_border_and_keeps_its_head() {
    let mut actions = VisibleActions::default();
    let status = "Match 2 of 9 · new output below · Run 4 · since 10:00:00 UTC";
    let buffer = render_console_frame(ConsoleViewState::default(), Some(status), &mut actions);
    let (_, console, _) = project_layout(buffer.area, 1);
    let bottom = buffer_line(&buffer, console.bottom() - 1);

    assert!(bottom.starts_with('└') && bottom.ends_with('┘'), "{bottom}");
    assert!(
        bottom.contains("Match 2 of 9 · new output below"),
        "{bottom}"
    );
    assert!(
        bottom.contains('…'),
        "a narrow pane cuts the tail: {bottom}"
    );
}

#[test]
fn terminal_scrollbar_is_rendered_from_ghostty_rows() {
    let backend = ratatui::backend::TestBackend::new(10, 4);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let snapshot = OwnedTerminalSnapshot {
        buffer: Buffer::empty(Rect::new(0, 0, 10, 4)),
        cursor: None,
        mouse_tracking: false,
        scrollbar: OwnedTerminalScrollbar {
            total: 20,
            offset: 10,
            len: 4,
        },
    };

    terminal
        .draw(|frame| render_terminal_console(frame, &snapshot, frame.area()))
        .unwrap();

    let buffer = terminal.backend().buffer();
    assert!(
        (0..4).all(|row| buffer[(9, row)].symbol() != " "),
        "the PTY scrollbar track and thumb must remain visible"
    );
}

#[test]
fn terminal_scrollbar_does_not_replace_the_only_output_column() {
    let backend = ratatui::backend::TestBackend::new(1, 1);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let mut source = Buffer::empty(Rect::new(0, 0, 1, 1));
    source[(0, 0)].set_symbol("x");
    let snapshot = OwnedTerminalSnapshot {
        buffer: source,
        cursor: None,
        mouse_tracking: false,
        scrollbar: OwnedTerminalScrollbar {
            total: 20,
            offset: 10,
            len: 1,
        },
    };

    terminal
        .draw(|frame| render_terminal_console(frame, &snapshot, frame.area()))
        .unwrap();

    assert_eq!(terminal.backend().buffer()[(0, 0)].symbol(), "x");
}

#[test]
fn logs_scrollbar_uses_a_reserved_right_column() {
    let backend = ratatui::backend::TestBackend::new(10, 4);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let lines = (0..4)
        .map(|index| PipeLine {
            bookmarked: false,
            label: None,
            error: None,
            text: format!("line-{index:04}"),
            marker: false,
            source: Some((index, 0)),
            content_offset: 0,
            highlight: None,
            selection: None,
        })
        .collect::<Vec<_>>();

    terminal
        .draw(|frame| {
            render_pipe_console(
                frame,
                &lines,
                Some(ConsoleScrollbar {
                    position: 4,
                    content_length: 5,
                    viewport_length: 4,
                }),
                frame.area(),
            );
        })
        .unwrap();

    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(8, 0)].symbol(), "0");
    assert!(
        (0..4).all(|row| buffer[(9, row)].symbol() != " "),
        "the scrollbar track and thumb must remain visible"
    );
}

#[test]
fn logs_mouse_selection_is_rendered_as_selected_text() {
    let line = PipeLine {
        bookmarked: false,
        label: None,
        error: None,
        text: "select me".to_string(),
        marker: false,
        source: Some((1, 0)),
        content_offset: 0,
        highlight: None,
        selection: Some((0, 6)),
    };
    let styled = styled_pipe_line(&line);

    assert!(
        styled.spans[0]
            .style
            .add_modifier
            .contains(Modifier::REVERSED)
    );
    assert_eq!(styled.spans[0].content, "select");
}

#[test]
fn copy_mode_positions_the_terminal_owned_keyboard_cursor() {
    let backend = ratatui::backend::TestBackend::new(40, 12);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let snapshot = OwnedTerminalSnapshot {
        buffer: ratatui::buffer::Buffer::empty(Rect::new(0, 0, 40, 12)),
        cursor: Some(crate::terminal::OwnedCursorState {
            position: ratatui::layout::Position::new(2, 1),
            shape: crate::terminal::CursorShape::Block,
            blinking: false,
        }),
        mouse_tracking: false,
        scrollbar: OwnedTerminalScrollbar::new(12),
    };
    let mut console_inner = Rect::default();
    let mut process_table_state = TableState::default();
    let mut profile_menu = ProjectProfileMenu::default();

    terminal
        .draw(|frame| {
            console_inner = render_project(
                frame,
                &[],
                &[],
                &mut process_table_state,
                Some(&snapshot),
                None,
                ConsoleViewState {
                    mode: ConsoleViewMode::Copy,
                    ..ConsoleViewState::default()
                },
                "Processes",
                "",
                &mut profile_menu,
            );
        })
        .unwrap();

    assert_eq!(
        terminal.backend().cursor_position(),
        ratatui::layout::Position::new(console_inner.x + 2, console_inner.y + 1)
    );
}

#[test]
fn apply_profile_control_appears_only_for_pending_changes() {
    let ordinary = footer_text(ConsoleViewState::default(), false);
    assert!(!ordinary.contains("R: apply profile"), "{ordinary}");

    let pending = footer_text(
        ConsoleViewState {
            profile_changes_pending: true,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(pending.contains("R: apply profile"), "{pending}");
}

#[test]
fn start_anyway_control_appears_only_for_a_waiting_selection() {
    let ordinary = footer_text(ConsoleViewState::default(), false);
    assert!(!ordinary.contains("S: start anyway"), "{ordinary}");

    let waiting = footer_text(
        ConsoleViewState {
            start_anyway_available: true,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(waiting.contains("S: start anyway"), "{waiting}");
}

#[test]
fn scrolling_keeps_process_list_focus_and_reports_live_state() {
    let text = footer_text(
        ConsoleViewState {
            zoomed: false,
            combined: false,
            mode: ConsoleViewMode::ProcessList,
            following: false,
            warning: None,
            stackhand_mouse_gesture: false,
            pane: ConsolePaneKind::default(),
            match_navigation: false,
            logs_filtered: false,
            logs_selection: false,
            logs_scrollbar: None,
            terminal_available: false,
            input_enabled: false,
            profile_menu_open: false,
            profiles_available: false,
            profile_changes_pending: false,
            start_anyway_available: false,
        },
        false,
    );

    assert!(text.starts_with("PROCESSES"), "{text}");
    assert!(text.ends_with("PAUSED"), "{text}");
    assert!(text.contains("j/k: select"), "{text}");
}

#[test]
fn footer_hides_match_navigation_without_an_active_search() {
    let text = footer_text(
        ConsoleViewState {
            pane: ConsolePaneKind::Pipe,
            mode: ConsoleViewMode::Console,
            ..ConsoleViewState::default()
        },
        false,
    );

    assert!(!text.contains("n: next"), "{text}");

    let active = footer_text(
        ConsoleViewState {
            pane: ConsolePaneKind::Pipe,
            mode: ConsoleViewMode::Console,
            match_navigation: true,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(active.contains("n/F3: next"), "{active}");
    assert!(active.contains("N/⇧F3: previous"), "{active}");
}

#[test]
fn logs_footer_shows_how_to_return_to_an_available_terminal() {
    let logs = footer_text(
        ConsoleViewState {
            pane: ConsolePaneKind::Pipe,
            mode: ConsoleViewMode::Console,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(!logs.contains("l: Terminal"), "{logs}");

    let pty_logs = footer_text(
        ConsoleViewState {
            pane: ConsolePaneKind::Pipe,
            mode: ConsoleViewMode::Console,
            terminal_available: true,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(pty_logs.contains("l: Terminal"), "{pty_logs}");
}

#[test]
fn logs_selection_footer_shows_copy_and_clear_actions() {
    let text = footer_text(
        ConsoleViewState {
            pane: ConsolePaneKind::Pipe,
            mode: ConsoleViewMode::Console,
            logs_selection: true,
            ..ConsoleViewState::default()
        },
        false,
    );

    assert!(text.starts_with("SELECT"), "{text}");
    assert!(text.contains("c/y: copy"), "{text}");
    assert!(text.contains("Esc: clear"), "{text}");
}

#[test]
fn footer_makes_paste_rejection_visible() {
    let text = footer_text(
        ConsoleViewState {
            zoomed: false,
            combined: false,
            mode: ConsoleViewMode::Console,
            following: true,
            warning: Some(ConsoleWarning::PasteRejected),
            stackhand_mouse_gesture: false,
            pane: ConsolePaneKind::default(),
            match_navigation: false,
            logs_filtered: false,
            logs_selection: false,
            logs_scrollbar: None,
            terminal_available: false,
            input_enabled: false,
            profile_menu_open: false,
            profiles_available: false,
            profile_changes_pending: false,
            start_anyway_available: false,
        },
        false,
    );

    assert!(text.contains("WARNING: paste rejected"));
    assert!(text.contains("focus an input-enabled console"));
}

#[test]
fn footer_makes_admitted_paste_delivery_failure_visible() {
    let text = footer_text(
        ConsoleViewState {
            zoomed: false,
            combined: false,
            mode: ConsoleViewMode::Console,
            following: true,
            warning: Some(ConsoleWarning::PasteDeliveryFailed),
            stackhand_mouse_gesture: false,
            pane: ConsolePaneKind::default(),
            match_navigation: false,
            logs_filtered: false,
            logs_selection: false,
            logs_scrollbar: None,
            terminal_available: false,
            input_enabled: false,
            profile_menu_open: false,
            profiles_available: false,
            profile_changes_pending: false,
            start_anyway_available: false,
        },
        false,
    );
    assert!(text.contains("admitted paste may not have fully reached the child"));
}

#[test]
fn footer_makes_clipboard_failure_visible_and_keeps_selection_controls() {
    let text = footer_text(
        ConsoleViewState {
            zoomed: false,
            combined: false,
            mode: ConsoleViewMode::Copy,
            following: false,
            warning: Some(ConsoleWarning::ClipboardFailed),
            stackhand_mouse_gesture: false,
            pane: ConsolePaneKind::default(),
            match_navigation: false,
            logs_filtered: false,
            logs_selection: false,
            logs_scrollbar: None,
            terminal_available: false,
            input_enabled: false,
            profile_menu_open: false,
            profiles_available: false,
            profile_changes_pending: false,
            start_anyway_available: false,
        },
        true,
    );

    assert!(text.contains("clipboard write failed"));
    assert!(text.contains("selection remains available"));
    assert!(text.starts_with("COPY"), "{text}");
    assert!(!text.contains("MOUSE:"), "{text}");
}

#[test]
fn footer_shows_child_mouse_ownership_and_the_override() {
    let text = footer_text(
        ConsoleViewState {
            mode: ConsoleViewMode::Console,
            ..ConsoleViewState::default()
        },
        true,
    );

    assert!(text.contains("MOUSE: CHILD"));
    assert!(text.contains("Shift+drag: copy"));
}

#[test]
fn footer_shows_a_captured_stackhand_gesture() {
    let text = footer_text(
        ConsoleViewState {
            stackhand_mouse_gesture: true,
            ..ConsoleViewState::default()
        },
        true,
    );

    assert!(
        text.starts_with("PROCESSES MOUSE: STACKHAND · selecting"),
        "{text}"
    );
}

#[test]
fn footer_labels_the_focus_and_the_pane() {
    let console_footer = footer_text(
        ConsoleViewState {
            mode: ConsoleViewMode::Console,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(console_footer.starts_with("TERMINAL"), "{console_footer}");
    assert!(
        console_footer.contains("Ctrl-A: Processes"),
        "{console_footer}"
    );
    assert!(
        console_footer.contains("Ctrl-A l: Logs"),
        "{console_footer}"
    );
    assert!(
        console_footer.contains("Ctrl-A v: copy"),
        "{console_footer}"
    );
    assert!(console_footer.ends_with("LIVE"), "{console_footer}");

    let input_footer = footer_text(
        ConsoleViewState {
            mode: ConsoleViewMode::Console,
            input_enabled: true,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(input_footer.starts_with("INPUT"), "{input_footer}");

    let list_footer = footer_text(
        ConsoleViewState {
            mode: ConsoleViewMode::ProcessList,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(list_footer.starts_with("PROCESSES"), "{list_footer}");
    assert!(list_footer.contains("Tab: console"), "{list_footer}");

    let pipe_footer = footer_text(
        ConsoleViewState {
            mode: ConsoleViewMode::Console,
            pane: ConsolePaneKind::Pipe,
            ..ConsoleViewState::default()
        },
        false,
    );
    assert!(pipe_footer.starts_with("LOGS"), "{pipe_footer}");
    assert!(
        pipe_footer.contains("j/k PgUp/PgDn: scroll"),
        "{pipe_footer}"
    );
    assert!(pipe_footer.contains("Esc: Processes"), "{pipe_footer}");
}

#[test]
fn footer_makes_input_rejections_visible() {
    for (warning, needle) in [
        (ConsoleWarning::InputDisabled, "input is not enabled"),
        (ConsoleWarning::LogsCommandOnly, "Logs is read-only"),
        (
            ConsoleWarning::SelectionUnavailable,
            "terminal selection is available only in Terminal view",
        ),
    ] {
        let state = ConsoleViewState {
            warning: Some(warning),
            ..ConsoleViewState::default()
        };
        let text = footer_text(state, false);
        assert!(text.contains("WARNING:"), "{text}");
        assert!(text.contains(needle), "{text}");
    }
}

#[test]
fn wrapped_combined_logs_accent_only_stderr_tags_and_failed_run_markers() {
    use crate::output::{FilteredOutput, LogLines, OutputViews, ScopeCache, Wrap};
    use crate::runtime::OutputStream;
    use ratatui::style::Color;

    let outputs = OutputViews::new(2);
    let api = outputs.for_process(0).unwrap();
    api.mark_run(1);
    api.append(1, OutputStream::Stdout, b"err: looks like stderr\n");
    api.append(1, OutputStream::Stderr, b"plain message\n");
    api.end_marker(1, true, "── Run 1 failed ──".into());

    let mut cache = ScopeCache::default();
    for hidden in [false, true] {
        let output = cache.snapshot(&outputs, &[(0, "猫"), (1, "worker")], false, true, hidden);
        let base = FilteredOutput {
            output,
            filtered: None,
        };
        let mut wrap = Wrap::default();
        wrap.resize(11);
        wrap.update(base);
        let lines = wrap.shown(base).display_lines(100);
        let mut accented = String::new();
        for line in &lines {
            for span in styled_pipe_line(line).spans {
                if span.style.fg == Some(Color::Red) {
                    accented.push_str(&span.content);
                }
            }
        }
        assert_eq!(accented, "err:── Run 1 failed ──");
    }
}
