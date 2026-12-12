//! The one owner of the Project layout rule. Rendering, interaction, and PTY
//! geometry all derive from it.

use ratatui::layout::{Constraint, Layout, Rect};

use super::view::PROCESS_TABLE_FULL_WIDTH;

pub(super) const FOOTER_HEIGHT: u16 = 1;

/// The narrowest console beside the Process list: an 80-column terminal
/// inside its borders.
const SIDE_CONSOLE_MIN_WIDTH: u16 = 82;
/// The narrowest Process list beside the console. Process, Status, and a
/// Profile column still fit.
const SIDE_LIST_MIN_WIDTH: u16 = 62;
/// The Process list never grows past the width that shows every column.
const SIDE_LIST_MAX_WIDTH: u16 = PROCESS_TABLE_FULL_WIDTH + 2;

/// The Process list, the selected console pane, and one footer line.
///
/// A window at least twice as wide as it is tall, with room for both panes,
/// puts the Process list beside the console so the console gets every row.
/// Other windows stack the Process list above the console. The choice uses
/// only the window size, so it changes only on a terminal resize, which also
/// resizes the console.
pub fn project_layout(area: Rect, process_rows: usize) -> (Rect, Rect, Rect) {
    layout_for(area, process_rows, false)
}
pub(crate) fn layout_for(area: Rect, process_rows: usize, zoomed: bool) -> (Rect, Rect, Rect) {
    if zoomed {
        let [body, footer] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(FOOTER_HEIGHT)]).areas(area);
        return (Rect::default(), body, footer);
    }
    if side_by_side(area) {
        let [body, footer] =
            Layout::vertical([Constraint::Fill(1), Constraint::Length(FOOTER_HEIGHT)]).areas(area);
        let list_width = (area.width - SIDE_CONSOLE_MIN_WIDTH).min(SIDE_LIST_MAX_WIDTH);
        let [list, console] =
            Layout::horizontal([Constraint::Length(list_width), Constraint::Fill(1)]).areas(body);
        return (list, console, footer);
    }
    let available_height = area.height.saturating_sub(2).max(1);
    let list_height = u16::try_from(process_rows)
        .unwrap_or(u16::MAX)
        .saturating_add(3)
        .min((area.height / 3).max(4))
        .min(available_height);
    let [list, console_outer, footer] = Layout::vertical([
        Constraint::Length(list_height),
        Constraint::Min(1),
        Constraint::Length(FOOTER_HEIGHT),
    ])
    .areas(area);
    (list, console_outer, footer)
}

/// Terminal cells are about twice as tall as they are wide, so four columns
/// per row is a window twice as wide as it is tall.
fn side_by_side(area: Rect) -> bool {
    area.width >= SIDE_LIST_MIN_WIDTH + SIDE_CONSOLE_MIN_WIDTH
        && u32::from(area.width) >= u32::from(area.height) * 4
}

/// The inner area of one bordered pane.
pub fn pane_inner(pane: Rect) -> Rect {
    ratatui::widgets::Block::bordered().inner(pane)
}

/// The PTY geometry matching the console pane for a Project with this many
/// Process rows, using the current terminal size.
pub fn project_console_geometry(process_rows: usize) -> crate::geometry::TerminalGeometry {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    let (_, pane, _) = project_layout(Rect::new(0, 0, cols, rows), process_rows);
    crate::geometry::TerminalGeometry::from_pane(pane_inner(pane))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::TerminalGeometry;

    #[test]
    fn the_console_pane_stays_visible_on_small_screens() {
        let (_, console, footer) = project_layout(Rect::new(0, 0, 20, 6), 8);

        // The table keeps room for its header and one Process while the
        // Console remains visible above the footer.
        assert!(console.height >= 1);
        assert_eq!(console.height + footer.height + 4, 6);
        assert_eq!(footer.height, FOOTER_HEIGHT);
    }

    #[test]
    fn resize_geometry_uses_the_console_pane_not_the_full_screen() {
        let area = Rect::new(0, 0, 100, 30);
        let (_, pane, _) = project_layout(area, 4);
        let geometry = TerminalGeometry::from_pane(pane_inner(pane));

        // The list band is excluded from what the child believes its size
        // to be.
        assert!(geometry.rows() < 30);
        assert_eq!(geometry.cols(), 98);
    }

    #[test]
    fn a_wide_short_window_puts_the_console_beside_the_process_list() {
        for (width, height) in [(144, 30), (250, 25)] {
            let area = Rect::new(0, 0, width, height);
            let (list, console, footer) = project_layout(area, 40);
            let geometry = TerminalGeometry::from_pane(pane_inner(console));

            assert_eq!(list.right(), console.x);
            assert_eq!(console.height, height - FOOTER_HEIGHT);
            assert_eq!(list.height, console.height);
            assert_eq!(footer.width, width);
            assert!(geometry.cols() >= 80, "{width}x{height}: {geometry:?}");
            assert!(list.width <= SIDE_LIST_MAX_WIDTH);
        }
    }

    #[test]
    fn a_window_too_narrow_for_both_panes_stays_stacked() {
        for (width, height) in [(143, 20), (150, 40)] {
            let (list, console, _) = project_layout(Rect::new(0, 0, width, height), 3);

            assert_eq!(list.bottom(), console.y, "{width}x{height}");
            assert_eq!(console.width, width);
        }
    }
}
