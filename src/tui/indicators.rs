use super::{LifecycleTone, ProcessListRow, ProcessRowView, theme::TERMINAL_THEME};
use ratatui::{Frame, layout::Rect, text::Line};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowState {
    Disabled,
    Stopped,
    Starting,
    Ready,
    Waiting,
    NotReady,
    Unhealthy,
    Failed,
    Stopping,
    Restarting,
    Done,
}

impl RowState {
    pub(crate) fn label(self) -> &'static str {
        use RowState::*;
        match self {
            Disabled => "Disabled",
            Stopped => "Stopped",
            Starting => "Starting",
            Ready => "Ready",
            Waiting => "Waiting",
            NotReady => "Not Ready",
            Unhealthy => "Unhealthy",
            Failed => "Failed",
            Stopping => "Stopping",
            Restarting => "Restarting",
            Done => "Done",
        }
    }
    pub(crate) fn tone(self) -> LifecycleTone {
        use RowState::*;
        match self {
            Disabled | Stopped => LifecycleTone::Muted,
            Starting => LifecycleTone::Info,
            Ready | Done => LifecycleTone::Success,
            Waiting | Stopping | Restarting | NotReady => LifecycleTone::Warning,
            Failed | Unhealthy => LifecycleTone::Error,
        }
    }
    pub(crate) fn problem(self) -> bool {
        matches!(
            self,
            Self::Failed | Self::Unhealthy | Self::NotReady | Self::Restarting
        )
    }
}

/// Use the painted table offset, counting headings for visibility but never
/// including them in the totals. Problems get space before healthy counts.
pub(super) fn render(
    frame: &mut Frame,
    pane: Rect,
    rows: &[ProcessRowView],
    list: &[ProcessListRow],
    offset: usize,
    height: u16,
) {
    if pane.width < 5 || pane.height < 3 {
        return;
    }
    let mut above = 0;
    let mut below = 0;
    for (n, row) in list.iter().enumerate() {
        if let ProcessListRow::Process(i) = row
            && rows[*i].state.problem()
        {
            if n < offset {
                above += 1;
            } else if n >= offset + height as usize {
                below += 1;
            }
        }
    }
    let mut parts = Vec::new();
    if above > 0 {
        parts.push(format!("▲ {above}"));
    }
    if below > 0 {
        parts.push(format!("▼ {below}"));
    }
    use RowState::*;
    for state in [
        Failed, Unhealthy, NotReady, Restarting, Waiting, Starting, Stopping, Ready, Done, Stopped,
        Disabled,
    ] {
        let count = rows.iter().filter(|row| row.state == state).count();
        if count > 0 {
            parts.push(format!("{count} {}", state.label().to_lowercase()));
        }
    }
    let text = format!(" {} ", parts.join(" · "));
    let style = if above + below > 0 {
        TERMINAL_THEME.lifecycle(LifecycleTone::Warning)
    } else {
        TERMINAL_THEME.secondary_text()
    };
    frame.render_widget(
        Line::from(super::footer::fit_text(&text, usize::from(pane.width - 2))).style(style),
        Rect::new(pane.x + 1, pane.bottom() - 1, pane.width - 2, 1),
    );
}
