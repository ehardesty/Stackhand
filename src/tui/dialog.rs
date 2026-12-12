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

    pub lines: Vec<Line<'static>>,
    pub selected: Option<usize>,
    /// Center this logical line after fitting text to the viewport.
    pub reveal: Option<usize>,
    pub top: usize,
    pub hint: String,
}
impl Dialog {
    pub fn fit(&mut self, screen: Rect) {
        use unicode_width::UnicodeWidthChar;
        let mut reveal = None;
        if self.selected.is_none() {
            let width = usize::from(screen.width.min(94).saturating_sub(2)).max(1);
            for (index, line) in std::mem::take(&mut self.lines).into_iter().enumerate() {
                if self.reveal == Some(index) {
                    reveal = Some(self.lines.len());
                }
                if line.width() <= width {
                    self.lines.push(line);
                    continue;
                }
                let mut row = String::new();
                let mut n = 0;
                let style = line.spans.first().map(|s| s.style).unwrap_or_default();
                for ch in line.to_string().chars() {
                    let w = ch.width().unwrap_or(0);
                    if n + w > width && !row.is_empty() {
                        self.lines
                            .push(Line::styled(std::mem::take(&mut row), style));
                        n = 0;
                    }
                    row.push(ch);
                    n += w;
                }
                self.lines.push(Line::styled(row, style));
            }
        }
        let rows = usize::from(screen.height.min(36).saturating_sub(2));
        let max = self.lines.len().saturating_sub(rows);
        if let Some(i) = reveal {
            self.top = i.saturating_sub(rows / 2);
        }
        self.top = self.top.min(max);
        if max > 0 && self.selected.is_none() {
            self.title = format!(
                "{}–{} / {} · {}",
                self.top + 1,
                self.top + rows,
                self.lines.len(),
                self.title
            );
        }
    }
    pub fn render(self, frame: &mut Frame) {
        let screen = frame.area();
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
