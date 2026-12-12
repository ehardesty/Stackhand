use ratatui::buffer::Buffer;

use super::*;
use crate::tui::{VisibleAction, VisibleActionEvent};

fn row(name: &str, status: &str, selected: bool) -> ProcessRowView {
    ProcessRowView {
        marked: false,
        unseen: false,
        name: name.to_string(),
        status: status.to_string(),
        state: crate::tui::RowState::Ready,
        profile: None,
        cpu: None,
        memory: None,
        ports: None,
        selected,
    }
}

fn row_with_metrics(
    name: &str,
    status: &str,
    cpu: &str,
    memory: &str,
    selected: bool,
) -> ProcessRowView {
    ProcessRowView {
        marked: false,
        unseen: false,
        name: name.to_string(),
        status: status.to_string(),
        state: crate::tui::RowState::Ready,
        profile: None,
        cpu: Some(cpu.to_string()),
        memory: Some(memory.to_string()),
        ports: None,
        selected,
    }
}

/// The visual sequence for tests without Process Groups: one Process row
/// per view row.
fn flat_list(count: usize) -> Vec<ProcessListRow> {
    (0..count).map(ProcessListRow::Process).collect()
}

/// Render one frame into a test buffer for assertions. Small but tall
/// enough that three Process rows stay inside the capped list band.
fn rendered(rows: &[ProcessRowView]) -> ratatui::buffer::Buffer {
    render_rows_at(rows, 60, 18)
}

fn render_rows_at(rows: &[ProcessRowView], width: u16, height: u16) -> ratatui::buffer::Buffer {
    render_list_at(rows, &flat_list(rows.len()), width, height)
}

fn render_list_at(
    rows: &[ProcessRowView],
    process_list: &[ProcessListRow],
    width: u16,
    height: u16,
) -> ratatui::buffer::Buffer {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let mut process_table_state = TableState::default();
    let mut profile_menu = ProjectProfileMenu::default();
    terminal
        .draw(|frame| {
            render_project(
                frame,
                rows,
                process_list,
                &mut process_table_state,
                None,
                None,
                ConsoleViewState::default(),
                "Processes",
                "",
                &mut profile_menu,
            );
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
    buffer.content().iter().map(|cell| cell.symbol()).collect()
}

fn buffer_line(buffer: &ratatui::buffer::Buffer, row: u16) -> String {
    (buffer.area.x..buffer.area.right())
        .map(|column| buffer[(column, row)].symbol())
        .collect()
}

fn text_column(line: &str, text: &str) -> Option<usize> {
    use unicode_width::UnicodeWidthStr;
    line.split_once(text).map(|(before, _)| before.width())
}

fn text_end(line: &str, text: &str) -> Option<usize> {
    text_column(line, text).map(|start| start + unicode_width::UnicodeWidthStr::width(text))
}

#[test]
fn every_process_row_shows_its_name_and_status_label() {
    let rows = [
        row("web", "Ready", true),
        row("worker", "Stopped", false),
        row("cron", "Disabled", false),
    ];
    let text = buffer_text(&rendered(&rows));

    assert!(text.contains(" Processes "), "{text:?}");
    for row in &rows {
        assert!(text.contains(&row.name), "{} missing: {text:?}", row.name);
        assert!(
            text.contains(&row.status),
            "{} missing: {text:?}",
            row.status
        );
    }
}

#[test]
fn process_groups_render_as_non_selected_headings_with_indented_members() {
    let rows = [row("database", "Ready", false), row("api", "Ready", true)];
    let process_list = [
        ProcessListRow::Heading("Infrastructure".to_string()),
        ProcessListRow::Process(0),
        ProcessListRow::Heading("Application".to_string()),
        ProcessListRow::Process(1),
    ];

    let buffer = render_list_at(&rows, &process_list, 60, 30);
    assert!(buffer_line(&buffer, 2).contains("Infrastructure"));
    assert!(buffer_line(&buffer, 3).contains("  database"));
    assert!(buffer_line(&buffer, 4).contains("Application"));
    assert!(buffer_line(&buffer, 5).contains("  api"));
    assert_eq!(buffer[(1, 4)].symbol(), "A");
    assert_eq!(buffer[(1, 5)].symbol(), "›");
}

#[test]
fn lifecycle_labels_use_semantic_terminal_palette_roles() {
    let mut rows = [
        row("web", "Ready", false),
        row("worker", "Waiting", false),
        row("api", "Failed", false),
    ];
    rows[0].state = crate::tui::RowState::Ready;
    rows[1].state = crate::tui::RowState::Waiting;
    rows[2].state = crate::tui::RowState::Failed;
    let buffer = rendered(&rows);

    for (row_index, label, color) in [
        (2, "Ready", ratatui::style::Color::Green),
        (3, "Waiting", ratatui::style::Color::Yellow),
        (4, "Failed", ratatui::style::Color::Red),
    ] {
        let line = buffer_line(&buffer, row_index);
        let column = line.find(label).expect("status label renders") as u16;
        assert_eq!(buffer[(column, row_index)].fg, color);
    }
}

#[test]
fn secondary_chrome_uses_the_legible_terminal_palette_role() {
    let rows = [row("web", "Ready", true), row("db", "Stopped", false)];
    let buffer = rendered(&rows);
    let (list, console, footer) = project_layout(buffer.area, rows.len());

    assert_eq!(buffer[(list.x, list.y)].fg, ratatui::style::Color::Cyan);
    assert_eq!(
        buffer[(console.x, console.y)].fg,
        ratatui::style::Color::Reset
    );
    // The mode badge uses the focus role; footer text inherits the host foreground.
    let badge_width = " PROCESSES ".len() as u16;
    assert_eq!(buffer[(footer.x, footer.y)].fg, ratatui::style::Color::Cyan);
    assert_eq!(
        buffer[(footer.x + badge_width, footer.y)].fg,
        ratatui::style::Color::Reset
    );
}

#[test]
fn marks_and_selection_do_not_shift_names_or_obscure_status_colors() {
    let mut rows = [row("web", "Ready", true), row("db", "Waiting", false)];
    rows[1].state = crate::tui::RowState::Waiting;
    let before = rendered(&rows);
    rows[0].selected = false;
    rows[0].marked = true;
    rows[0].unseen = true;
    rows[1].selected = true;
    let after = rendered(&rows);
    assert!(buffer_line(&after, 2).contains("•✓ web"));
    assert!(buffer_line(&after, 3).contains("›  db"));
    for (y, key) in [(2, "w"), (3, "d")] {
        let col = |b: &Buffer| {
            (0..b.area.width)
                .find(|&x| b[(x, y)].symbol() == key)
                .unwrap()
        };
        assert_eq!(col(&before), col(&after));
    }
    let status = (0..after.area.width)
        .find(|&x| after[(x, 3)].symbol() == "W")
        .unwrap();
    assert_eq!(after[(status, 3)].fg, ratatui::style::Color::Yellow);
    assert!(!after[(status, 3)].modifier.contains(Modifier::REVERSED));
}

#[test]
fn metric_cells_render_in_aligned_columns_when_they_fit() {
    let rows = [
        row_with_metrics("web", "Ready", "3.2%", "184M", true),
        row_with_metrics("worker", "Ready", "12%", "2G", false),
    ];
    let buffer = rendered(&rows);
    let header = buffer_line(&buffer, 1);
    let first = buffer_line(&buffer, 2);

    assert_eq!(text_column(&header, "Process"), text_column(&first, "web"));
    assert_eq!(text_column(&header, "Status"), text_column(&first, "Ready"));
    assert_eq!(text_end(&header, "CPU"), text_end(&first, "3.2%"));
    assert_eq!(text_end(&header, "Memory"), text_end(&first, "184M"));
}

#[test]
fn port_cells_render_as_links_and_hit_testing_returns_only_a_port() {
    let mut process = row("web", "Ready", true);
    process.ports = Some(PortListView {
        ports: vec![5173, 8080],
        omitted: 2,
        best_effort: false,
    });
    let buffer = render_rows_at(&[process], 80, 18);
    let header = buffer_line(&buffer, 1);
    let process_line = buffer_line(&buffer, 2);
    let first_column = (buffer.area.x..buffer.area.right())
        .find(|column| {
            let cell = &buffer[(*column, 2)];
            cell.symbol() == "5" && cell.modifier.contains(Modifier::UNDERLINED)
        })
        .expect("first port renders");
    let separator_column = first_column + 4;
    let second_column = (buffer.area.x..buffer.area.right())
        .find(|column| {
            let cell = &buffer[(*column, 2)];
            cell.symbol() == "8" && cell.modifier.contains(Modifier::UNDERLINED)
        })
        .expect("second port renders");
    let (list, _, _) = project_layout(buffer.area, 1);
    let ports = [Some(PortListView {
        ports: vec![5173, 8080],
        omitted: 2,
        best_effort: false,
    })];

    assert!(header.contains("Ports"), "{header:?}");
    assert!(process_line.contains("5173; 8080; +2"), "{process_line:?}");
    assert!(
        buffer[(first_column, 2)]
            .modifier
            .contains(Modifier::UNDERLINED)
    );
    assert_eq!(
        process_port_at(
            list,
            first_column,
            2,
            &ports,
            &[ProcessListRow::Process(0)],
            false,
            0
        ),
        Some(5173)
    );
    assert_eq!(
        process_port_at(
            list,
            separator_column,
            2,
            &ports,
            &[ProcessListRow::Process(0)],
            false,
            0
        ),
        None
    );
    assert_eq!(
        process_port_at(
            list,
            second_column,
            2,
            &ports,
            &[ProcessListRow::Process(0)],
            false,
            0
        ),
        Some(8080)
    );
}

#[test]
fn profile_column_renders_every_profile_when_present() {
    let mut first = row("api", "Ready", true);
    first.profile = Some("local → cloud-dev".to_string());
    let mut second = row("worker", "Ready", false);
    second.profile = Some("cloud-dev".to_string());

    let text = buffer_text(&rendered(&[first, second]));
    assert!(text.contains("Profile"), "{text:?}");
    assert!(text.contains("local → cloud-dev"), "{text:?}");
    assert!(text.contains("cloud-dev"), "{text:?}");
}

#[test]
fn profile_menu_overlay_keeps_title_affordance_visible() {
    let backend = ratatui::backend::TestBackend::new(60, 18);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let rows = [row("api", "Ready", true)];
    let mut process_table_state = TableState::default();
    let mut profile_menu = ProjectProfileMenu::default();
    profile_menu.sync("base", ["dev"], None);
    profile_menu.toggle();

    terminal
        .draw(|frame| {
            render_project(
                frame,
                &rows,
                &flat_list(rows.len()),
                &mut process_table_state,
                None,
                None,
                ConsoleViewState {
                    profile_menu_open: true,
                    ..ConsoleViewState::default()
                },
                "Processes · Profile: base ▾",
                "",
                &mut profile_menu,
            );
        })
        .unwrap();

    let buffer = terminal.backend().buffer();
    let text = buffer_text(buffer);
    assert!(text.contains("Profile: base ▾"), "{text:?}");
    assert!(
        text.contains("dev"),
        "dropdown should overlay the frame: {text:?}"
    );
    assert!(
        buffer_text(buffer).contains("↑/↓: select"),
        "open footer should show menu controls: {text:?}"
    );
}

#[test]
fn metric_cells_degrade_on_a_narrow_layout() {
    let rows = [
        row_with_metrics("web", "Ready", "3.2%", "184M", true),
        row_with_metrics("worker", "Waiting (setup: started)", "12%", "2G", false),
    ];
    // A narrow terminal keeps the essential name and status; the
    // optional metric cells drop out instead of crowding them off.
    let text = buffer_text(&render_rows_at(&rows, 20, 18));
    assert!(text.contains("web"), "{text:?}");
    assert!(text.contains("Ready"), "{text:?}");
    assert!(
        !text.contains("3.2%"),
        "the metric cell must degrade: {text:?}"
    );
    assert!(
        !text.contains("184M"),
        "the memory cell must degrade: {text:?}"
    );
}

#[test]
fn missing_metrics_render_without_metric_cells() {
    let rows = [row("web", "Ready", true), row("worker", "Stopped", false)];
    let text = buffer_text(&render_rows_at(&rows, 40, 18));
    assert!(text.contains("web"), "{text:?}");
    assert!(text.contains("Stopped"), "{text:?}");
}

#[test]
fn the_selected_process_stays_visible_when_the_table_scrolls() {
    let rows = (0..8)
        .map(|index| row(&format!("process-{index}"), "Ready", index == 7))
        .collect::<Vec<_>>();
    let text = buffer_text(&rendered(&rows));

    assert!(text.contains("process-7"), "{text:?}");
    assert!(!text.contains("process-0"), "{text:?}");
}

#[test]
fn process_table_keeps_ratatui_scroll_state_between_frames() {
    let backend = ratatui::backend::TestBackend::new(60, 18);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let mut rows = (0..12)
        .map(|index| row(&format!("process-{index}"), "Ready", index == 7))
        .collect::<Vec<_>>();
    let mut state = TableState::default();
    let mut profile_menu = ProjectProfileMenu::default();
    terminal
        .draw(|frame| {
            render_project(
                frame,
                &rows,
                &flat_list(rows.len()),
                &mut state,
                None,
                None,
                ConsoleViewState::default(),
                "Processes",
                "",
                &mut profile_menu,
            );
        })
        .unwrap();
    assert_eq!(state.offset(), 5);

    rows[7].selected = false;
    rows[6].selected = true;
    terminal
        .draw(|frame| {
            render_project(
                frame,
                &rows,
                &flat_list(rows.len()),
                &mut state,
                None,
                None,
                ConsoleViewState::default(),
                "Processes",
                "",
                &mut profile_menu,
            );
        })
        .unwrap();
    assert_eq!(state.offset(), 5);
}

mod console;

#[test]
fn problems_outside_the_painted_list_point_to_the_hidden_row() {
    let mut rows: Vec<_> = (0..30)
        .map(|n| row(&format!("item{n}"), "Ready", n == 0))
        .collect();
    rows[25].state = crate::tui::RowState::Failed;
    let text = buffer_text(&render_rows_at(&rows, 100, 24));
    assert!(text.contains("▼ 1 · 1 failed"));
    rows[0].selected = false;
    rows[29].selected = true;
    rows[0].state = crate::tui::RowState::NotReady;
    assert!(buffer_text(&render_rows_at(&rows, 100, 24)).contains("▲ 1"));
}
