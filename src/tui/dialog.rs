//! A transient, keyboard-owned surface. Never resizes the child terminal.
use super::theme::TERMINAL_THEME;
use ratatui::{
    Frame,
    layout::Rect,
    text::Line,
    widgets::{Block, Clear, Paragraph},
};

#[derive(Default)]
pub(crate) struct Dialog {
    pub title: String,
    pub notice: bool,
    pub lines: Vec<Line<'static>>,
    pub selected: Option<usize>,
    pub top: usize,
    pub hint: String,
}
impl Dialog {
    pub fn render(self, frame: &mut Frame) {
        let screen = frame.area();
        if self.notice {
            let area = Rect::new(screen.x, screen.bottom().saturating_sub(1), screen.width, 1);
            frame.render_widget(Clear, area);
            frame.render_widget(
                Paragraph::new(self.lines).style(TERMINAL_THEME.focus_border()),
                area,
            );
            return;
        }
        let width = screen.width.min(94);
        let height = screen
            .height
            .min(self.lines.len().saturating_add(2).min(36) as u16);
        let area = Rect::new(
            screen.x + (screen.width - width) / 2,
            screen.y + (screen.height - height) / 2,
            width,
            height,
        );
        frame.render_widget(Clear, area);
        let block = Block::bordered()
            .border_style(TERMINAL_THEME.focus_border())
            .title(format!(" {} ", self.title))
            .title_bottom(format!(" {} ", self.hint));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let rows = inner.height as usize;
        let top = self
            .selected
            .map_or(self.top, |n| (n + 1).saturating_sub(rows))
            .min(self.lines.len().saturating_sub(rows));
        for (y, line) in self.lines.into_iter().skip(top).take(rows).enumerate() {
            let style = if self.selected == Some(top + y) {
                TERMINAL_THEME.selection()
            } else {
                Default::default()
            };
            frame.render_widget(
                Paragraph::new(line).style(style),
                Rect::new(inner.x, inner.y + y as u16, inner.width, 1),
            );
        }
    }
}
