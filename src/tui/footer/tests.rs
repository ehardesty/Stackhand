use crossterm::event::KeyModifiers;
use ratatui::{Terminal, backend::TestBackend};

use super::*;

fn click(column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn direct_footer_action_uses_its_rendered_text_region() {
    let mut actions = VisibleActions::default();
    let mut terminal = Terminal::new(TestBackend::new(100, 5)).unwrap();
    terminal
        .draw(|frame| {
            actions.render_footer(
                frame,
                Rect::new(0, 4, 100, 1),
                frame.area(),
                ConsoleViewState {
                    terminal_available: true,
                    ..ConsoleViewState::default()
                },
                false,
                None,
            );
        })
        .unwrap();
    let line = (0..100)
        .map(|column| terminal.backend().buffer()[(column, 4)].symbol())
        .collect::<String>();
    let start = line[..line.find("l: Logs").unwrap()].chars().count() as u16;

    assert_eq!(
        actions.handle_mouse(&click(start, 4)),
        VisibleActionEvent::Selected(VisibleAction::ToggleView)
    );
}

fn fitted_text(view: ConsoleViewState, width: u16) -> String {
    footer_layout(view, false, None, width)
        .0
        .into_iter()
        .map(|segment| segment.text)
        .collect()
}

#[test]
fn narrow_footers_drop_optional_hints_before_essential_exits() {
    let view = ConsoleViewState {
        terminal_available: true,
        profile_changes_pending: true,
        profiles_available: true,
        ..ConsoleViewState::default()
    };
    let wide = fitted_text(view, 200);
    assert!(wide.contains("q: quit"), "{wide}");
    assert!(wide.contains("p: profiles"), "{wide}");

    for width in [60, 80] {
        let narrow = fitted_text(view, width);
        assert!(
            Line::from(narrow.clone()).width() <= usize::from(width),
            "{narrow}"
        );
        assert!(narrow.starts_with(" PROCESSES "), "{narrow}");
        for essential in ["R: apply profile", "l: Logs", "Ctrl-F /: search"] {
            assert!(narrow.contains(essential), "{width}: {narrow}");
        }
        assert!(!narrow.contains("q: quit"), "{width}: {narrow}");
    }
    let eighty = fitted_text(
        ConsoleViewState {
            terminal_available: true,
            ..ConsoleViewState::default()
        },
        80,
    );
    for important in ["s/x/r: lifecycle", "Ctrl-G &: filter"] {
        assert!(eighty.contains(important), "{eighty}");
    }
    assert!(fitted_text(view, 120).ends_with("LIVE"));
}

#[test]
fn follow_state_yields_only_when_essential_hints_overflow() {
    let view = ConsoleViewState {
        mode: ConsoleViewMode::Console,
        input_enabled: true,
        terminal_available: true,
        ..ConsoleViewState::default()
    };
    let essentials = " INPUT  Ctrl-A: Processes · Ctrl-A l: Logs";
    let fits = Line::from(essentials).width() as u16 + 6;
    assert!(fitted_text(view, fits).ends_with("LIVE"));
    assert!(!fitted_text(view, fits - 1).contains("LIVE"));
}

#[test]
fn terminal_input_footer_always_names_the_exit_and_the_logs_view() {
    let view = ConsoleViewState {
        mode: ConsoleViewMode::Console,
        input_enabled: true,
        terminal_available: true,
        ..ConsoleViewState::default()
    };
    let narrow = fitted_text(view, 50);
    assert!(narrow.starts_with(" INPUT "), "{narrow}");
    assert!(narrow.contains("Ctrl-A: Processes"), "{narrow}");
    assert!(narrow.contains("Ctrl-A l: Logs"), "{narrow}");
    let eighty = fitted_text(view, 80);
    assert!(eighty.contains("Ctrl-A /: search Logs"), "{eighty}");
}

#[test]
fn logs_prompt_replaces_footer_hints_and_owns_the_cursor() {
    let mut actions = VisibleActions::default();
    let mut terminal = Terminal::new(TestBackend::new(60, 3)).unwrap();
    let prompt = LogsPrompt {
        kind: PromptKind::Search,
        query: "timeout".to_string(),
        result: "2/11".to_string(),
    };
    let view = ConsoleViewState {
        warning: Some(ConsoleWarning::LogsCommandOnly),
        ..ConsoleViewState::default()
    };
    terminal
        .draw(|frame| {
            actions.begin_frame();
            actions.render_footer(
                frame,
                Rect::new(0, 2, 60, 1),
                frame.area(),
                view,
                false,
                Some(&prompt),
            );
        })
        .unwrap();
    let line = (0..60)
        .map(|column| terminal.backend().buffer()[(column, 2)].symbol())
        .collect::<String>();
    assert!(line.starts_with(" SEARCH  /timeout · 2/11"), "{line}");
    assert!(!line.contains("WARNING"), "{line}");
    let query_end = line.find("/timeout").unwrap() + "/timeout".len();
    terminal
        .backend_mut()
        .assert_cursor_position((query_end as u16, 2));

    let cancel = line[..line.find("Esc: cancel").unwrap()].chars().count() as u16;
    assert_eq!(
        actions.handle_mouse(&click(cancel + 1, 2)),
        VisibleActionEvent::Selected(VisibleAction::PromptCancel)
    );
}

#[test]
fn a_long_search_query_shows_its_end_and_keeps_the_exit_visible() {
    let prompt = LogsPrompt {
        kind: PromptKind::Search,
        query: "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJ".to_string(),
        result: "no matches".to_string(),
    };
    let (segments, cursor) = footer_layout(ConsoleViewState::default(), false, Some(&prompt), 50);
    let line: String = segments.into_iter().map(|segment| segment.text).collect();

    assert!(Line::from(line.clone()).width() <= 50, "{line}");
    assert!(
        line.contains(" …") && line.contains("ABCDEFGHIJ · "),
        "{line}"
    );
    assert!(line.ends_with("Esc: cancel"), "{line}");
    let query_end = line.find('J').unwrap() + 1;
    assert_eq!(cursor, Some(line[..query_end].chars().count()));
}

#[test]
fn lifecycle_footer_action_opens_a_mouse_selectable_menu() {
    let mut actions = VisibleActions::default();
    let mut terminal = Terminal::new(TestBackend::new(100, 12)).unwrap();
    terminal
        .draw(|frame| {
            actions.begin_frame();
            actions.render_footer(
                frame,
                Rect::new(0, 11, 100, 1),
                frame.area(),
                ConsoleViewState::default(),
                false,
                None,
            );
        })
        .unwrap();
    let line = (0..100)
        .map(|column| terminal.backend().buffer()[(column, 11)].symbol())
        .collect::<String>();
    let start = line[..line.find("s/x/r: lifecycle").unwrap()]
        .chars()
        .count() as u16;
    assert_eq!(
        actions.handle_mouse(&click(start, 11)),
        VisibleActionEvent::Changed
    );
    terminal
        .draw(|frame| {
            actions.begin_frame();
            actions.render_footer(
                frame,
                Rect::new(0, 11, 100, 1),
                frame.area(),
                ConsoleViewState::default(),
                false,
                None,
            );
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let restart_row = (0..12)
        .find(|row| {
            (0..100)
                .map(|column| buffer[(column, *row)].symbol())
                .collect::<String>()
                .contains("Restart / rerun")
        })
        .unwrap();

    assert_eq!(
        actions.handle_mouse(&click(start + 2, restart_row)),
        VisibleActionEvent::Selected(VisibleAction::LifecycleRestart)
    );
}
