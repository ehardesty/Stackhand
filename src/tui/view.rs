use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Paragraph, Row, Scrollbar, ScrollbarOrientation, ScrollbarState, Table,
    TableState,
};

use crate::log_view::LogsPrompt;
use crate::terminal::{OwnedTerminalScrollbar, OwnedTerminalSnapshot};

use super::footer::{VisibleActions, fit_text};
#[cfg(test)]
use super::layout::project_layout;
use super::layout::{layout_for, pane_inner};
use super::profile_menu::ProjectProfileMenu;
use super::theme::TERMINAL_THEME;

/// The active keyboard scope. Stackhand starts in the Process list so
/// navigation and lifecycle keys work immediately. Only Console sends
/// unbound keys to an input-enabled PTY. Copy owns text-selection keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleViewMode {
    ProcessList,
    Console,
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleWarning {
    PasteRejected,
    PasteTooLarge,
    PasteRefused,
    InputRejected,
    InputBackpressure,
    OutputTruncated,
    PasteDeliveryFailed,
    ClipboardFailed,
    CopyTooLarge,
    ClipboardDisabled,
    CopyBusy,
    NothingSelected,
    NoLogsToCopy,
    InputDisabled,
    LogsCommandOnly,
    SelectionUnavailable,
    LinkOpenFailed,
}

/// Which console pane the selected Process currently renders. The footer
/// and the key routing distinguish the pane kinds: only a terminal pane
/// can receive child input, mouse tracking, and text selection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConsolePaneKind {
    #[default]
    Terminal,
    Pipe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleScrollbar {
    pub position: usize,
    pub content_length: usize,
    pub viewport_length: usize,
}

impl ConsoleScrollbar {
    pub(crate) fn from_terminal(scrollbar: OwnedTerminalScrollbar) -> Option<Self> {
        (scrollbar.total > scrollbar.len && scrollbar.len > 0).then(|| {
            let max_position = scrollbar.total.saturating_sub(scrollbar.len);
            Self {
                position: scrollbar.offset.min(max_position),
                content_length: max_position.saturating_add(1),
                viewport_length: scrollbar.len,
            }
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleViewState {
    pub zoomed: bool,
    pub combined: bool,
    pub mode: ConsoleViewMode,
    pub following: bool,
    pub warning: Option<ConsoleWarning>,
    pub stackhand_mouse_gesture: bool,
    pub pane: ConsolePaneKind,
    /// The selected Logs search has matches to move between.
    pub match_navigation: bool,
    /// A filter hides some of the selected Process's Logs lines.
    pub logs_filtered: bool,
    pub logs_selection: bool,
    pub logs_scrollbar: Option<ConsoleScrollbar>,
    pub terminal_available: bool,
    /// The selected Process accepts child input in Terminal view.
    pub input_enabled: bool,
    pub profile_menu_open: bool,
    pub profiles_available: bool,
    pub profile_changes_pending: bool,
    pub start_anyway_available: bool,
}

impl Default for ConsoleViewState {
    fn default() -> Self {
        Self {
            zoomed: false,
            combined: false,
            mode: ConsoleViewMode::ProcessList,
            following: true,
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
        }
    }
}

/// One bounded list of listening TCP ports for a Process row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortListView {
    pub ports: Vec<u16>,
    pub omitted: u16,
    pub best_effort: bool,
}

/// One visual Process list row in display order: a non-selectable Process
/// Group heading or a selectable Process. Built once per snapshot; layout,
/// rendering, and hit testing share this one sequence. `Process` carries the
/// Process position into every per-Process view array, including the
/// parallel `ProcessRowView` list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessListRow {
    Heading(String),
    Process(usize),
}

/// One projected Process list row. Labels are projections of structured
/// snapshot state, never stored authoritative strings.
pub struct ProcessRowView {
    pub(crate) marked: bool,
    pub(crate) unseen: bool,
    pub name: String,
    pub status: String,
    pub(crate) state: super::RowState,
    /// Effective profile text when the Process list needs a Profile column.
    pub profile: Option<String>,
    /// Compact aggregate CPU percentage, when the current Run has one.
    pub cpu: Option<String>,
    /// Compact aggregate resident memory, when the current Run has one.
    pub memory: Option<String>,
    /// `None` when Project port discovery is disabled.
    pub ports: Option<PortListView>,
    pub selected: bool,
}

/// One line of retained pipe output for rendering. The marker flag keeps
/// Run-marker identity that flattening to plain strings would lose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipeLine {
    pub bookmarked: bool,
    /// Width in bytes and palette index of a Combined Logs source label.
    pub(crate) label: Option<(usize, usize)>,
    /// Byte range of the stderr tag or failed Run marker, excluding the time.
    pub(crate) error: Option<std::ops::Range<usize>>,
    pub text: String,
    pub marker: bool,
    /// Retained Logs source location: observation sequence and line index.
    /// Synthetic truncation markers have no source.
    pub source: Option<(u64, usize)>,
    /// Byte offset where normalized output text starts after timestamp and
    /// stream chrome.
    pub content_offset: usize,
    /// Byte range of the current literal match in the formatted line.
    pub highlight: Option<(usize, usize)>,
    /// Byte range selected by a Logs mouse gesture.
    pub selection: Option<(usize, usize)>,
}

/// The selected pipe-mode Process's retained output, tail-following: the
/// newest lines fill the pane and older lines stay in the module, not in
/// render state. Run markers render dimmed so attempts stay distinguishable.
fn render_pipe_console(
    frame: &mut Frame<'_>,
    lines: &[PipeLine],
    scrollbar: Option<ConsoleScrollbar>,
    pane: Rect,
) {
    if pane.height == 0 {
        return;
    }
    let text_pane = if scrollbar.is_some() && pane.width > 1 {
        Rect::new(pane.x, pane.y, pane.width - 1, pane.height)
    } else {
        pane
    };
    let start = lines.len().saturating_sub(text_pane.height as usize);
    let tail = &lines[start..];
    let rows: Vec<ratatui::text::Line<'_>> = tail.iter().map(styled_pipe_line).collect();
    frame.render_widget(Paragraph::new(rows), text_pane);

    if pane.x > 0 {
        for (i, line) in tail.iter().enumerate() {
            if line.bookmarked {
                frame.buffer_mut()[(pane.x - 1, pane.y + i as u16)]
                    .set_symbol("◆")
                    .set_style(TERMINAL_THEME.focus_border());
            }
        }
    }
    if let Some(scrollbar) = scrollbar.filter(|_| pane.width > 1) {
        render_scrollbar(frame, scrollbar, pane);
    }
}

fn render_terminal_console(frame: &mut Frame<'_>, snapshot: &OwnedTerminalSnapshot, console: Rect) {
    blit_console(frame, snapshot, console);
    if console.width > 1
        && let Some(scrollbar) = ConsoleScrollbar::from_terminal(snapshot.scrollbar)
    {
        render_scrollbar(frame, scrollbar, console);
    }
}

fn render_scrollbar(frame: &mut Frame<'_>, scrollbar: ConsoleScrollbar, pane: Rect) {
    let mut state = ScrollbarState::new(scrollbar.content_length)
        .position(scrollbar.position)
        .viewport_content_length(scrollbar.viewport_length);
    frame.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_style(TERMINAL_THEME.secondary_text())
            .thumb_style(TERMINAL_THEME.focus_border()),
        pane,
        &mut state,
    );
}

fn styled_pipe_line(line: &PipeLine) -> ratatui::text::Line<'_> {
    use ratatui::text::Span;

    let mut breaks = vec![0, line.text.len(), line.content_offset];
    if let Some((end, _)) = line.label {
        breaks.push(end);
    }
    if let Some(error) = &line.error {
        breaks.extend([error.start, error.end]);
    }
    for (start, end) in [line.highlight, line.selection].into_iter().flatten() {
        breaks.push(start.min(line.text.len()));
        breaks.push(end.min(line.text.len()));
    }
    breaks.sort_unstable();
    breaks.dedup();
    let spans = breaks
        .windows(2)
        .filter(|range| range[0] < range[1])
        .map(|range| {
            let start = range[0];
            let end = range[1];
            let mut style = if let Some((_, index)) = line.label.filter(|(end, _)| start < *end) {
                TERMINAL_THEME.log_source(index)
            } else if line.error.as_ref().is_some_and(|r| r.contains(&start)) {
                TERMINAL_THEME
                    .lifecycle(super::LifecycleTone::Error)
                    .add_modifier(Modifier::BOLD)
            } else if line.marker || start < line.content_offset {
                TERMINAL_THEME.secondary_text().add_modifier(Modifier::DIM)
            } else {
                Style::default()
            };
            if line
                .highlight
                .is_some_and(|(from, to)| start >= from && end <= to)
            {
                style = style.patch(TERMINAL_THEME.search_match());
            }
            if line
                .selection
                .is_some_and(|(from, to)| start >= from && end <= to)
            {
                style = style.patch(TERMINAL_THEME.selection());
            }
            Span::styled(&line.text[start..end], style)
        })
        .collect::<Vec<_>>();
    ratatui::text::Line::from(spans)
}

/// The selected Process's console for one frame.
#[derive(Clone, Copy, Default)]
pub(crate) struct ConsoleContent<'a> {
    pub(crate) body: ConsoleBody<'a>,
    /// The edited search or filter prompt, shown in the footer.
    pub(crate) logs_prompt: Option<&'a LogsPrompt>,
    /// The selected Process and its live Run identity, projected from the
    /// immutable Supervisor snapshot rather than stored UI state.
    pub(crate) header: &'a str,
    /// Logs or terminal-history status, shown in the bottom border.
    pub(crate) status: Option<&'a str>,
}

/// The one output representation a frame renders.
#[derive(Clone, Copy)]
pub(crate) enum ConsoleBody<'a> {
    /// A live terminal; `None` renders an empty terminal pane.
    Terminal(Option<&'a OwnedTerminalSnapshot>),
    Logs(&'a [PipeLine]),
}

impl Default for ConsoleBody<'_> {
    fn default() -> Self {
        Self::Terminal(None)
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn render_project(
    frame: &mut Frame<'_>,
    rows: &[ProcessRowView],
    process_list: &[ProcessListRow],
    process_table_state: &mut TableState,
    console_snapshot: Option<&OwnedTerminalSnapshot>,
    pipe_lines: Option<&[PipeLine]>,
    view: ConsoleViewState,
    process_list_title: &str,
    selected_header: &str,
    profile_menu: &mut ProjectProfileMenu,
) -> Rect {
    let mut visible_actions = VisibleActions::default();
    render_project_with_search(
        frame,
        rows,
        process_list,
        process_table_state,
        ConsoleContent {
            body: pipe_lines.map_or(ConsoleBody::Terminal(console_snapshot), ConsoleBody::Logs),
            header: selected_header,
            ..ConsoleContent::default()
        },
        view,
        process_list_title,
        profile_menu,
        &mut visible_actions,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_project_with_search(
    frame: &mut Frame<'_>,
    rows: &[ProcessRowView],
    process_list: &[ProcessListRow],
    process_table_state: &mut TableState,
    console: ConsoleContent<'_>,
    view: ConsoleViewState,
    process_list_title: &str,
    profile_menu: &mut ProjectProfileMenu,
    visible_actions: &mut VisibleActions,
) -> Rect {
    let area = frame.area();
    let (list, console_pane, footer) = layout_for(area, process_list.len(), view.zoomed);
    let console_inner = pane_inner(console_pane);
    visible_actions.begin_frame();

    let profile_trigger = if view.zoomed {
        None
    } else {
        render_process_table(
            frame,
            rows,
            process_list,
            process_table_state,
            list,
            view.mode,
            process_list_title,
        )
    };
    let console_border = match view.mode {
        ConsoleViewMode::ProcessList => TERMINAL_THEME.inactive_border(),
        ConsoleViewMode::Console => TERMINAL_THEME.focus_border(),
        ConsoleViewMode::Copy => TERMINAL_THEME.copy_border(),
    };
    let mut block = Block::bordered()
        .border_style(console_border)
        .title(visible_actions.console_title(console_pane, view, console.header));
    if let Some(status) = console.status {
        block = block.title_bottom(status_title(status, console_pane.width));
    }
    frame.render_widget(block, console_pane);

    let terminal = match console.body {
        ConsoleBody::Terminal(snapshot) => {
            render_terminal_console(frame, snapshot.unwrap_or(&EMPTY_CONSOLE), console_inner);
            snapshot
        }
        ConsoleBody::Logs(lines) => {
            render_pipe_console(frame, lines, view.logs_scrollbar, console_inner);
            None
        }
    };
    let mouse_tracking = terminal.is_some_and(|snap| snap.mouse_tracking);
    visible_actions.render_footer(
        frame,
        footer,
        area,
        view,
        mouse_tracking,
        console.logs_prompt,
    );
    if let Some(trigger) = profile_trigger.filter(|_| !view.combined) {
        profile_menu.render(frame, trigger, area);
    }
    // A pipe console has no terminal cursor. Console focus shows the child
    // cursor, while Copy mode shows the terminal-owned keyboard copy cursor.
    if matches!(view.mode, ConsoleViewMode::Console | ConsoleViewMode::Copy)
        && let Some(cursor) = terminal.and_then(|snap| snap.cursor)
    {
        let x = console_inner.x.saturating_add(cursor.position.x);
        let y = console_inner.y.saturating_add(cursor.position.y);
        if x < console_inner.right() && y < console_inner.bottom() {
            frame.set_cursor_position((x, y));
        }
    }
    console_inner
}

/// Right-align the status in the bottom border. Status parts come in
/// importance order, so a narrow pane cuts the least important tail.
fn status_title(status: &str, pane_width: u16) -> Line<'static> {
    let room = usize::from(pane_width.saturating_sub(6));
    Line::styled(
        format!(" {} ", fit_text(status, room)),
        TERMINAL_THEME.secondary_text(),
    )
    .right_aligned()
}

static EMPTY_CONSOLE: std::sync::LazyLock<OwnedTerminalSnapshot> =
    std::sync::LazyLock::new(|| OwnedTerminalSnapshot {
        buffer: ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 1, 1)),
        cursor: None,
        mouse_tracking: false,
        scrollbar: OwnedTerminalScrollbar::new(1),
    });

const PROCESS_METRICS_MIN_WIDTH: u16 = 52;
const PROCESS_PORTS_MIN_WIDTH: u16 = 44;
const PROCESS_PORTS_WIDTH: u16 = 18;
/// Extra Process table width a Profile column needs.
const PROCESS_PROFILE_ALLOWANCE: u16 = 24;
/// The Process table width that shows every column, borders excluded.
pub(super) const PROCESS_TABLE_FULL_WIDTH: u16 =
    PROCESS_METRICS_MIN_WIDTH + PROCESS_PROFILE_ALLOWANCE + PROCESS_PORTS_WIDTH + 1;

fn render_process_table(
    frame: &mut Frame<'_>,
    rows: &[ProcessRowView],
    process_list: &[ProcessListRow],
    state: &mut TableState,
    pane: Rect,
    mode: ConsoleViewMode,
    title: &str,
) -> Option<Rect> {
    let inner = pane_inner(pane);
    let (show_profile, show_ports, show_metrics) = table_visibility(rows, inner.width);
    let widths = table_widths(show_profile, show_ports, show_metrics);
    let columns = Layout::horizontal(widths.clone())
        .flex(Flex::Start)
        .spacing(1)
        .split(inner);
    let name_width = usize::from(columns[0].width);
    let status_width = usize::from(columns[1].width);
    let gutter = if name_width >= 9 {
        3
    } else {
        name_width.saturating_sub(3).min(2)
    };
    let mut heading_cells = vec![
        Cell::from(format!("{:gutter$}Process", "")),
        Cell::from("Status"),
    ];
    if show_profile {
        heading_cells.push(Cell::from("Profile"));
    }
    if show_ports {
        heading_cells.push(Cell::from("Ports"));
    }
    if show_metrics {
        heading_cells.push(right_cell("CPU"));
        heading_cells.push(right_cell("Memory"));
    }
    // One column schema: the group headings and every Process row share the
    // heading cell count.
    let column_count = heading_cells.len();
    let mut table_rows = Vec::with_capacity(process_list.len());
    for list_row in process_list {
        match list_row {
            ProcessListRow::Heading(group) => {
                let mut cells = vec![Cell::from(group.as_str())];
                cells.resize_with(column_count, || Cell::from(""));
                table_rows
                    .push(Row::new(cells).style(Style::default().add_modifier(Modifier::BOLD)));
            }
            ProcessListRow::Process(index) => {
                let row = &rows[*index];
                let mut cells = vec![
                    process_name(row, gutter, name_width, mode),
                    Cell::from(fit_text(&row.status, status_width))
                        .style(TERMINAL_THEME.lifecycle(row.state.tone())),
                ];
                if show_profile {
                    cells.push(Cell::from(row.profile.as_deref().unwrap_or("")));
                }
                if show_ports {
                    cells.push(port_cell(row.ports.as_ref()));
                }
                if show_metrics {
                    cells.push(right_cell(row.cpu.as_deref().unwrap_or("")));
                    cells.push(right_cell(row.memory.as_deref().unwrap_or("")));
                }
                table_rows.push(Row::new(cells));
            }
        }
    }
    let headings =
        Row::new(heading_cells).style(TERMINAL_THEME.secondary_text().add_modifier(Modifier::DIM));
    let border_style = if mode == ConsoleViewMode::ProcessList {
        TERMINAL_THEME.focus_border()
    } else {
        TERMINAL_THEME.inactive_border()
    };
    let mut table = Table::new(table_rows, widths).column_spacing(1).block(
        Block::new()
            .borders(Borders::ALL)
            .border_style(border_style)
            .title(format!(" {title} ")),
    );
    if process_table_header_height(pane) == 1 {
        table = table.header(headings);
    }
    // The owned row sequence is the table row order: the selected Process's
    // table position is its sequence position.
    state.select(process_list.iter().position(|list_row| {
        matches!(list_row, ProcessListRow::Process(index) if rows.get(*index).is_some_and(|row| row.selected))
    }));
    frame.render_stateful_widget(table, pane, state);
    super::indicators::render(
        frame,
        pane,
        rows,
        process_list,
        state.offset(),
        inner
            .height
            .saturating_sub(process_table_header_height(pane)),
    );
    profile_title_trigger(pane, title)
}

/// The selected Process has seen its latest change, so the cursor can
/// share the change indicator's column. Marks stay in their own column.
fn process_name(
    row: &ProcessRowView,
    gutter: usize,
    width: usize,
    mode: ConsoleViewMode,
) -> Cell<'static> {
    let mut name = Line::default();
    let selected_style = if mode == ConsoleViewMode::ProcessList {
        TERMINAL_THEME.focus_border()
    } else {
        Style::default()
    }
    .add_modifier(Modifier::BOLD);
    if gutter > 0 {
        name.push_span(if row.selected {
            Span::styled("›", selected_style)
        } else if row.unseen {
            Span::styled("•", TERMINAL_THEME.lifecycle(super::LifecycleTone::Info))
        } else {
            Span::raw(" ")
        });
    }
    if gutter >= 2 {
        name.push_span(if row.marked { "✓" } else { " " });
    }
    if gutter == 3 {
        name.push_span(" ");
    }
    let style = if row.selected {
        selected_style
    } else {
        Style::default()
    };
    name.push_span(Span::styled(fit_text(&row.name, width - gutter), style));
    Cell::from(name)
}

fn profile_title_trigger(pane: Rect, title: &str) -> Option<Rect> {
    let profile_start = title.find("Profile: ")?;
    let affordance_end = title[profile_start..].find(" ▾")? + profile_start + " ▾".len();
    let title_area = Rect::new(
        pane.x.saturating_add(1),
        pane.y,
        pane.width.saturating_sub(2),
        1,
    );
    let trigger_x = title_area
        .x
        .saturating_add(1)
        .saturating_add(Line::from(title[..profile_start].to_owned()).width() as u16);
    let trigger_width = Line::from(title[profile_start..affordance_end].to_owned()).width() as u16;
    let visible_width = title_area.right().saturating_sub(trigger_x);
    (trigger_width > 0 && visible_width > 0).then(|| {
        Rect::new(
            trigger_x,
            title_area.y,
            trigger_width.min(visible_width),
            title_area.height,
        )
    })
}

fn table_visibility(rows: &[ProcessRowView], width: u16) -> (bool, bool, bool) {
    table_visibility_for(
        rows.iter().any(|row| row.profile.is_some()),
        rows.iter().any(|row| row.ports.is_some()),
        width,
    )
}

fn table_visibility_for(has_profile: bool, has_ports: bool, width: u16) -> (bool, bool, bool) {
    let show_ports = has_ports
        && width
            >= PROCESS_PORTS_MIN_WIDTH
                + if has_profile {
                    PROCESS_PROFILE_ALLOWANCE
                } else {
                    0
                };
    let show_metrics = width
        >= PROCESS_METRICS_MIN_WIDTH
            + if has_profile {
                PROCESS_PROFILE_ALLOWANCE
            } else {
                0
            }
            + if show_ports {
                PROCESS_PORTS_WIDTH + 1
            } else {
                0
            };
    (has_profile, show_ports, show_metrics)
}

fn table_widths(show_profile: bool, show_ports: bool, show_metrics: bool) -> Vec<Constraint> {
    let mut widths = vec![Constraint::Percentage(28), Constraint::Fill(1)];
    if show_profile {
        widths.push(Constraint::Length(22));
    }
    if show_ports {
        widths.push(Constraint::Length(PROCESS_PORTS_WIDTH));
    }
    if show_metrics {
        widths.push(Constraint::Length(8));
        widths.push(Constraint::Length(8));
    }
    widths
}

fn right_cell(text: &str) -> Cell<'_> {
    Cell::from(Line::from(text).right_aligned())
}

fn port_cell(ports: Option<&PortListView>) -> Cell<'static> {
    let Some(ports) = ports else {
        return Cell::from("");
    };
    if ports.ports.is_empty() {
        let marker = if ports.best_effort { "~—" } else { "—" };
        return Cell::from(Span::styled(marker, TERMINAL_THEME.secondary_text()));
    }
    let mut spans = Vec::new();
    if ports.best_effort {
        spans.push(Span::styled("~", TERMINAL_THEME.secondary_text()));
    }
    for (index, port) in ports.ports.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("; ", TERMINAL_THEME.secondary_text()));
        }
        spans.push(Span::styled(port.to_string(), TERMINAL_THEME.link()));
    }
    if ports.omitted > 0 {
        spans.push(Span::styled(
            format!("; +{}", ports.omitted),
            TERMINAL_THEME.secondary_text(),
        ));
    }
    Cell::from(Line::from(spans))
}

fn process_table_header_height(pane: Rect) -> u16 {
    u16::from(pane_inner(pane).height > 1)
}

/// Return the Process row under one terminal cell. The offset comes from the
/// `TableState` that Ratatui updated during the last render, and the visual
/// row sequence is the table row order.
pub fn process_row_at(
    pane: Rect,
    row: u16,
    process_list: &[ProcessListRow],
    offset: usize,
) -> Option<usize> {
    let inner = pane_inner(pane);
    let first_row = inner.y.saturating_add(process_table_header_height(pane));
    if row < first_row || row >= inner.bottom() {
        return None;
    }
    match process_list.get(offset.saturating_add(usize::from(row - first_row))) {
        Some(ProcessListRow::Process(index)) => Some(*index),
        _ => None,
    }
}

/// Return the listening port under one Process-table cell. Rendering and hit
/// testing use the same column visibility and width rules.
pub fn process_port_at(
    pane: Rect,
    column: u16,
    row: u16,
    ports_by_process: &[Option<PortListView>],
    process_list: &[ProcessListRow],
    has_profile: bool,
    offset: usize,
) -> Option<u16> {
    let process_index = process_row_at(pane, row, process_list, offset)?;
    let inner = pane_inner(pane);
    let (show_profile, show_ports, show_metrics) = table_visibility_for(
        has_profile,
        ports_by_process.iter().any(Option::is_some),
        inner.width,
    );
    if !show_ports {
        return None;
    }
    let columns = Layout::horizontal(table_widths(show_profile, show_ports, show_metrics))
        .flex(Flex::Start)
        .spacing(1)
        .split(inner);
    let port_column = columns.get(2 + usize::from(show_profile))?;
    if column < port_column.x || column >= port_column.right() {
        return None;
    }
    let ports = ports_by_process.get(process_index)?.as_ref()?;
    let local_column = column - port_column.x;
    let mut cursor = u16::from(ports.best_effort);
    for (index, port) in ports.ports.iter().enumerate() {
        if index > 0 {
            cursor = cursor.saturating_add(2);
        }
        let width = port.to_string().len() as u16;
        if local_column >= cursor && local_column < cursor.saturating_add(width) {
            return Some(*port);
        }
        cursor = cursor.saturating_add(width);
    }
    None
}

fn blit_console(frame: &mut Frame<'_>, snapshot: &OwnedTerminalSnapshot, console: Rect) {
    let source = snapshot.buffer.area();
    let width = source.width.min(console.width);
    let height = source.height.min(console.height);
    for y in 0..height {
        for x in 0..width {
            frame.buffer_mut()[(console.x + x, console.y + y)] =
                snapshot.buffer[(source.x + x, source.y + y)].clone();
        }
    }
}

#[cfg(test)]
fn footer_text(view: ConsoleViewState, child_mouse_tracking: bool) -> String {
    super::footer::footer_text(view, child_mouse_tracking)
}

#[cfg(test)]
mod tests;
