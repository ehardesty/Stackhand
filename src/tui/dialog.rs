//! A transient, keyboard-owned surface. Never resizes the child terminal.
use super::theme::TERMINAL_THEME;
use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph},
};
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(crate) struct Dialog {
    pub title: String,
    pub lines: Vec<Line<'static>>,
    pub selected: Option<usize>,
    /// Center this logical line after fitting text to the viewport.
    pub reveal: Option<usize>,
    pub top: usize,
    pub hint: String,
    pub width: Option<u16>,
    pub continuation_indent: usize,
}

impl Dialog {
    fn width(&self, screen: Rect) -> u16 {
        let width = self.width.unwrap_or(92);
        if screen.width.saturating_sub(width) < 16 {
            screen.width
        } else {
            width
        }
    }

    pub fn fit(&mut self, screen: Rect) {
        let width = usize::from(self.width(screen).saturating_sub(4)).max(1);
        let mut reveal = None;
        let selected = self.selected;
        for (index, line) in std::mem::take(&mut self.lines).into_iter().enumerate() {
            if self.reveal == Some(index) {
                reveal = Some(self.lines.len());
            }
            if selected == Some(index) {
                self.selected = Some(self.lines.len());
            }
            if line.width() <= width {
                self.lines.push(line);
            } else {
                wrap(
                    &mut self.lines,
                    line,
                    width,
                    self.continuation_indent.min(width / 2),
                );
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
                "{} · {}–{} / {}",
                self.title,
                self.top + 1,
                self.top + rows,
                self.lines.len()
            );
        }
    }
    pub fn render(self, frame: &mut Frame) {
        let screen = frame.area();
        let width = self.width(screen);
        let height = screen
            .height
            .min(self.lines.len().saturating_add(2).min(36) as u16);
        let area = Rect::new(
            screen.x + (screen.width - width) / 2,
            screen.y + (screen.height - height) / 2,
            width,
            height,
        );
        frame.buffer_mut().set_style(
            screen,
            Style::default()
                .dim()
                .remove_modifier(Modifier::REVERSED | Modifier::BOLD),
        );
        frame.render_widget(Clear, area);
        let block = Block::bordered()
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(TERMINAL_THEME.focus_border())
            .title(format!(" {} ", self.title).bold())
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
                TERMINAL_THEME.focus_border().reversed().bold()
            } else {
                Default::default()
            };
            let row = Rect::new(inner.x, inner.y + y as u16, inner.width, 1);
            frame.buffer_mut().set_style(row, style);
            if inner.width > 2 {
                frame.render_widget(
                    Paragraph::new(line),
                    Rect::new(row.x + 1, row.y, row.width - 2, 1),
                );
            }
        }
    }
}

// Prefer word boundaries, but always advance through an unbroken name or path.
// Preserve grapheme clusters and span styles across continuation rows.
fn wrap(out: &mut Vec<Line<'static>>, line: Line<'static>, width: usize, indent: usize) {
    let glyphs: Vec<_> = line.styled_graphemes(Style::default()).collect();
    let mut start = 0;
    while start < glyphs.len() {
        let padding = if start == 0 { 0 } else { indent };
        let mut cells = padding;
        let mut end = start;
        let mut space = None;
        while let Some(g) = glyphs.get(end) {
            cells += g.symbol.width();
            if cells > width && end > start {
                break;
            }
            if g.symbol == " " && end > start && glyphs[end - 1].symbol != " " {
                space = Some(end);
            }
            end += 1;
        }
        if end < glyphs.len() && glyphs[end].symbol != " " {
            end = space.unwrap_or(end);
        }
        let mut spans: Vec<Span<'static>> = Vec::new();
        if padding > 0 {
            spans.push(Span::raw(" ".repeat(padding)));
        }
        for g in &glyphs[start..end] {
            if let Some(s) = spans.last_mut()
                && s.style == g.style
            {
                s.content.to_mut().push_str(g.symbol);
            } else {
                spans.push(Span::styled(g.symbol.to_owned(), g.style));
            }
        }
        out.push(Line::from(spans));
        start = end;
        while start < glyphs.len() && glyphs[start].symbol == " " {
            start += 1;
        }
    }
}

#[test]
fn narrow_dialog_keeps_the_selected_action_visible_after_wrapping_styled_text() {
    use ratatui::{Terminal, backend::TestBackend, style::Color};
    let mut terminal = Terminal::new(TestBackend::new(19, 5)).unwrap();
    let mut dialog = Dialog {
        lines: vec![
            Line::from(vec!["Restart active ".bold(), "Services".yellow()]),
            "Retry failed".into(),
            "Stop All".into(),
        ],
        selected: Some(2),
        ..Default::default()
    };
    terminal
        .draw(|frame| {
            dialog.fit(frame.area());
            dialog.render(frame);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    assert_eq!(buf[(2, 1)].symbol(), "S");
    assert_eq!(buf[(2, 1)].fg, Color::Yellow);
    assert!(!buf[(2, 2)].modifier.contains(Modifier::REVERSED));
    assert_eq!(buf[(2, 3)].symbol(), "S");
    assert!(buf[(2, 3)].modifier.contains(Modifier::REVERSED));
}
