use crossterm::event::{KeyModifiers, MouseEvent};

use super::*;
use crate::output::OutputViews;
use crate::runtime::OutputStream;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

#[test]
fn search_navigation_and_highlight_stay_in_one_process_view() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    output.append_at(1, OutputStream::Stdout, 0, b"one\ntwo\n");
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();

    assert_eq!(
        logs.handle_key(key(KeyCode::Char('/')), true, false, &retained, 10),
        LogsInput::Changed
    );
    assert_eq!(
        logs.handle_key(key(KeyCode::Char('t')), true, false, &retained, 10),
        LogsInput::Changed
    );
    assert_eq!(
        logs.handle_key(key(KeyCode::Enter), true, false, &retained, 10),
        LogsInput::Changed
    );

    let frame = logs.frame(&retained, 10);
    assert!(
        frame
            .status
            .is_some_and(|status| status.contains("/t 1 of 1"))
    );
    assert!(frame.lines.iter().any(|line| line.highlight.is_some()));
    assert!(!frame.following);
}

fn type_text(logs: &mut ProcessLogs, text: &str, retained: &RetainedOutput) {
    for character in text.chars() {
        logs.handle_key(key(KeyCode::Char(character)), true, false, retained, 10);
    }
}

fn shown_text(frame: &LogsFrame) -> Vec<&str> {
    frame
        .lines
        .iter()
        .filter(|line| !line.marker)
        .map(|line| line.text.rsplit(": ").next().unwrap())
        .collect()
}

#[test]
fn a_filter_shows_only_matching_lines_and_search_stays_inside_it() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    output.append_at(
        1,
        OutputStream::Stdout,
        0,
        b"INFO ok 1\nERROR boom 2\nWARN slow 3\nERROR retry boom 4\nINFO boom 5\n",
    );
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();

    logs.handle_key(key(KeyCode::F(4)), true, false, &retained, 10);
    type_text(&mut logs, "error,warn,!retry", &retained);
    let editing = logs.frame(&retained, 10);
    assert_eq!(shown_text(&editing), ["ERROR boom 2", "WARN slow 3"]);
    assert_eq!(
        editing.logs_prompt.map(|prompt| prompt.result),
        Some("2 lines shown".to_string())
    );

    logs.handle_key(key(KeyCode::Enter), true, false, &retained, 10);
    assert!(logs.is_filtered());
    logs.handle_key(key(KeyCode::Char('/')), true, false, &retained, 10);
    type_text(&mut logs, "boom", &retained);
    logs.handle_key(key(KeyCode::Enter), true, false, &retained, 10);
    let frame = logs.frame(&retained, 10);
    let status = frame.status.unwrap();
    assert!(
        status.starts_with("/boom 1 of 1 · filter error,warn,!retry"),
        "{status}"
    );

    logs.handle_key(key(KeyCode::Char('&')), true, false, &retained, 10);
    logs.handle_key(
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        true,
        false,
        &retained,
        10,
    );
    logs.handle_key(key(KeyCode::Enter), true, false, &retained, 10);
    assert!(!logs.is_filtered(), "an empty filter shows every line");
    logs.follow();
    assert_eq!(shown_text(&logs.frame(&retained, 10)).len(), 5);
}

#[test]
fn a_filter_change_keeps_a_held_page_while_its_first_line_is_shown() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    let text: String = (0..30)
        .map(|row| format!("{} {row}\n", if row % 2 == 0 { "even" } else { "odd" }))
        .collect();
    output.append_at(1, OutputStream::Stdout, 0, text.as_bytes());
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();
    logs.frame(&retained, 5);
    logs.scroll_page(5, -1);
    logs.scroll_page(5, -1);
    let held = shown_text(&logs.frame(&retained, 5))[0].to_string();
    assert!(held.starts_with("odd"), "{held}");

    logs.handle_key(key(KeyCode::F(4)), true, false, &retained, 5);
    type_text(&mut logs, "odd", &retained);
    let frame = logs.frame(&retained, 5);
    assert!(!frame.following);
    assert_eq!(shown_text(&frame)[0], held);

    logs.handle_key(
        KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        true,
        false,
        &retained,
        5,
    );
    type_text(&mut logs, "even", &retained);
    let hidden = logs.frame(&retained, 5);
    assert!(hidden.following, "a hidden anchor returns to the live tail");
    assert_eq!(*shown_text(&hidden).last().unwrap(), "even 28");
}

#[test]
fn cancelling_a_filter_edit_restores_the_committed_filter() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    output.append_at(1, OutputStream::Stdout, 0, b"alpha\nbeta\n");
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();
    logs.handle_key(key(KeyCode::Char('\\')), true, false, &retained, 10);
    type_text(&mut logs, "alpha", &retained);
    logs.handle_key(key(KeyCode::Enter), true, false, &retained, 10);

    logs.handle_key(key(KeyCode::F(4)), true, false, &retained, 10);
    type_text(&mut logs, ",beta", &retained);
    assert_eq!(shown_text(&logs.frame(&retained, 10)), ["alpha", "beta"]);
    logs.handle_key(key(KeyCode::Esc), true, false, &retained, 10);
    assert_eq!(shown_text(&logs.frame(&retained, 10)), ["alpha"]);
}

#[test]
fn tab_commits_one_prompt_and_opens_the_other() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    output.append_at(1, OutputStream::Stdout, 0, b"alpha one\nbeta one\n");
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();
    logs.handle_key(
        KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
        true,
        false,
        &retained,
        10,
    );
    logs.handle_key(key(KeyCode::Tab), true, false, &retained, 10);
    type_text(&mut logs, "beta", &retained);
    logs.handle_key(key(KeyCode::Tab), true, false, &retained, 10);
    type_text(&mut logs, "one", &retained);
    let frame = logs.frame(&retained, 10);

    assert_eq!(shown_text(&frame), ["beta one"]);
    assert_eq!(
        frame.logs_prompt.map(|prompt| (prompt.kind, prompt.result)),
        Some((crate::log_view::PromptKind::Search, "1 of 1".to_string()))
    );
}

#[test]
fn mouse_scroll_updates_the_owned_navigation_state() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    output.append_at(
        1,
        OutputStream::Stdout,
        0,
        (0..20)
            .map(|line| format!("line-{line}\n"))
            .collect::<String>()
            .as_bytes(),
    );
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();
    logs.frame(&retained, 5);

    assert!(logs.handle_mouse(
        MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        },
        Rect::new(0, 0, 20, 5),
        1,
        &retained,
    ));
    logs.frame(&retained, 5);
    assert!(!logs.following());
}

#[test]
fn a_match_found_in_a_later_search_batch_becomes_visible_and_selected() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    output.append(1, OutputStream::Stdout, b"needle\n");
    let line = format!("{}\n", "ordinary ".repeat(100));
    for _ in 0..3_000 {
        output.append(1, OutputStream::Stdout, line.as_bytes());
    }
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();
    logs.handle_key(key(KeyCode::Char('/')), true, false, &retained, 5);
    logs.paste_prompt("needle", &retained);
    logs.handle_key(key(KeyCode::Enter), true, false, &retained, 5);
    assert!(
        logs.frame(&retained, 5)
            .status
            .unwrap()
            .contains("searching older")
    );
    for _ in 0..30 {
        logs.refresh(&retained);
        let frame = logs.frame(&retained, 5);
        if frame
            .lines
            .iter()
            .any(|line| line.text.contains("needle") && line.highlight.is_some())
        {
            assert!(!frame.following);
            return;
        }
    }
    panic!("completed incremental search did not reveal its first match");
}

#[test]
fn explicit_follow_survives_new_output_and_pending_search_results() {
    for delayed in [false, true] {
        for follow in [KeyCode::Char('f'), KeyCode::End] {
            let output = OutputViews::new(1).for_process(0).unwrap();
            output.append(1, OutputStream::Stdout, b"needle\n");
            if delayed {
                let line = format!("{}\n", "ordinary ".repeat(100));
                for _ in 0..3_000 {
                    output.append(1, OutputStream::Stdout, line.as_bytes());
                }
            }
            let retained = output.snapshot();
            let mut logs = ProcessLogs::default();
            logs.handle_key(key(KeyCode::Char('/')), true, false, &retained, 5);
            logs.paste_prompt("needle", &retained);
            logs.handle_key(key(KeyCode::Enter), true, false, &retained, 5);
            if follow == KeyCode::End {
                logs.handle_navigation_key(key(follow), 5);
            } else {
                logs.handle_key(key(follow), true, false, &retained, 5);
            }
            assert!(logs.frame(&retained, 5).following);

            output.append(1, OutputStream::Stdout, b"live tail sentinel\n");
            let latest = output.snapshot();
            for _ in 0..30 {
                logs.refresh(&latest);
                let frame = logs.frame(&latest, 5);
                assert!(frame.following, "{follow:?}, delayed={delayed}");
                assert!(
                    frame
                        .lines
                        .last()
                        .unwrap()
                        .text
                        .contains("live tail sentinel")
                );
                assert!(frame.lines.iter().all(|line| line.highlight.is_none()));
            }
            // Following keeps the query available for explicit navigation.
            logs.handle_key(key(KeyCode::Char('n')), true, false, &latest, 5);
            let frame = logs.frame(&latest, 5);
            assert!(!frame.following);
            assert!(
                frame
                    .lines
                    .iter()
                    .any(|line| line.text.contains("needle") && line.highlight.is_some())
            );
        }
    }
}

#[test]
fn copying_an_unavailable_selection_does_not_substitute_the_frozen_page() {
    let output = OutputViews::new(1).for_process(0).unwrap();
    for row in 0..20 {
        output.append(1, OutputStream::Stdout, format!("line-{row}\n").as_bytes());
    }
    let retained = output.snapshot();
    let mut logs = ProcessLogs::default();
    logs.scroll.head();
    logs.frame(&retained, 5);
    logs.scroll.begin_selection(1, 18);
    logs.scroll.scroll_lines(4, 1);
    logs.frame(&retained, 5);
    logs.scroll.finish_selection(2, 30);
    assert!(matches!(
        logs.handle_key(key(KeyCode::Char('c')), true, false, &retained, 5),
        LogsInput::Copy(_)
    ));
    let expired = RetainedOutput {
        chunks: retained.chunks.iter().skip(10).cloned().collect(),
        truncated: true,
        generation: retained.generation + 1,
        ..retained.clone()
    };
    logs.frame(&expired, 5);
    assert!(logs.scroll.expired());
    assert!(
        !matches!(
            logs.handle_key(key(KeyCode::Char('c')), true, false, &expired, 5),
            LogsInput::Copy(_)
        ),
        "an unavailable selection must not copy unselected text"
    );
}

#[test]
fn wrapped_filtered_lines_follow_search_and_copy_across_wide_characters() {
    let views = OutputViews::new(1);
    let output = views.for_process(0).unwrap();
    output.append_at(
        1,
        OutputStream::Stdout,
        0,
        "exclude\nabc界defghi\n".as_bytes(),
    );
    let mut cache = crate::output::ScopeCache::default();
    let r = cache
        .snapshot(&views, &[(0, "api")], false, false, true)
        .clone();
    let mut logs = ProcessLogs::default();
    logs.set_width(6, &r);
    logs.handle_key(key(KeyCode::F(4)), true, false, &r, 10);
    type_text(&mut logs, "abc", &r);
    logs.handle_key(key(KeyCode::Enter), true, false, &r, 10);
    let tail = logs.frame(&r, 2);
    assert_eq!(shown_text(&tail), ["bc界de", "fghi"]);
    assert!(tail.following);
    logs.scroll.begin_selection(0, 1);
    logs.scroll.finish_selection(1, 1);
    assert_eq!(
        logs.handle_key(key(KeyCode::Char('c')), true, false, &r, 2),
        LogsInput::Copy("c界defg".into())
    );
    logs.handle_key(key(KeyCode::Char('/')), true, false, &r, 10);
    type_text(&mut logs, "defg", &r);
    logs.handle_key(key(KeyCode::Enter), true, false, &r, 10);
    let page = logs.frame(&r, 10);
    let highlighted = page
        .lines
        .iter()
        .filter_map(|l| l.highlight.map(|(a, b)| &l.text[a..b]))
        .collect::<Vec<_>>();
    assert_eq!(highlighted, ["de", "fg"]);
    logs.set_width(60, &r);
    assert_eq!(shown_text(&logs.frame(&r, 10)), ["abc界defghi"]);
}
