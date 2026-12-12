//! Per-Process Logs interaction.
//!
//! This module owns the state that must move together for one Process: Logs
//! representation, search, navigation, selection, following, and scrollbar
//! state. Callers send semantic input and receive a frame or an external copy
//! effect. Retained output remains the source of text.

use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::log_view::{LogView, LogViewAction, LogsPrompt, OutputRepresentation};
use crate::output::RetainedOutput;
use crate::pipe_scroll::PipeScroll;
use crate::tui::{ConsoleScrollbar, PipeLine};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LogsInput {
    Ignored,
    Changed,
    Copy(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LogsNavigation {
    Changed,
    Exit,
    Unknown,
}

pub(crate) struct LogsFrame {
    pub(crate) lines: Vec<PipeLine>,
    pub(crate) status: Option<String>,
    pub(crate) logs_prompt: Option<LogsPrompt>,
    pub(crate) match_navigation: bool,
    pub(crate) following: bool,
    pub(crate) has_selection: bool,
    pub(crate) scrollbar: Option<ConsoleScrollbar>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ProcessLogs {
    view: LogView,
    wrap: crate::output::Wrap,
    scroll: PipeScroll,
    generation: Option<u64>,
    unseen_output: bool,
}

impl ProcessLogs {
    pub(crate) fn set_width(&mut self, width: usize, output: &RetainedOutput) {
        if self.wrap.width() == width {
            return;
        }
        let held = (!self.scroll.following()).then(|| self.anchor()).flatten();
        self.scroll = PipeScroll::default();
        self.wrap.resize(width);
        self.wrap.update(self.view.shown(output));
        if let Some(m) = self.view.current_match() {
            self.scroll
                .show_source(self.wrap.target(self.view.shown(output), m));
        } else if let Some(s) = held {
            self.scroll.show_source(self.wrap.first(s));
        }
    }

    pub(crate) fn export_filter(&self) -> Option<crate::output::LineFilter> {
        self.view.export_filter()
    }
    pub(crate) fn reset_page(&mut self) {
        self.scroll = PipeScroll::default();
        self.unseen_output = false;
        self.view.follow();
    }
    pub(crate) fn clear_selection(&mut self) -> bool {
        self.scroll.clear_selection()
    }
    pub(crate) fn anchor(&self) -> Option<(u64, usize)> {
        self.view
            .current_match()
            .map(|m| (m.sequence, m.line))
            .filter(|s| self.visible(*s))
            .or_else(|| {
                self.scroll
                    .visible()
                    .iter()
                    .find_map(|l| l.source.map(|s| self.wrap.raw(s)))
            })
    }
    pub(crate) fn visible(&self, s: (u64, usize)) -> bool {
        self.scroll
            .visible()
            .iter()
            .any(|l| l.source.map(|x| self.wrap.raw(x)) == Some(s))
    }
    pub(crate) fn shows(&self, output: &RetainedOutput, s: (u64, usize)) -> bool {
        use crate::output::LogLines;
        self.view.shown(output).display_position(Some(s)).is_some()
    }
    pub(crate) fn jump(&mut self, s: (u64, usize)) {
        self.view.follow();
        self.scroll.show_source(self.wrap.first(s));
    }
    pub(crate) fn representation(&self, has_terminal: bool) -> OutputRepresentation {
        self.view.representation(has_terminal)
    }

    pub(crate) fn toggle_representation(&mut self) {
        self.view.toggle_representation();
    }

    pub(crate) fn is_filtered(&self) -> bool {
        self.view.is_filtered()
    }

    pub(crate) fn is_prompt_open(&self) -> bool {
        self.view.is_editing()
    }

    pub(crate) fn refresh(&mut self, output: &RetainedOutput) -> bool {
        if self
            .generation
            .is_some_and(|previous| previous != output.content_generation())
            && !self.scroll.following()
        {
            self.unseen_output = true;
        }
        self.generation = Some(output.content_generation());
        let previous = self.view.current_match();
        let changed = self.view.refresh(output);
        let layout = self.view.shown(output);
        let changed = if changed || self.wrap.needs_update(layout) {
            self.wrap.update(layout) | changed
        } else {
            false
        };
        if previous.is_none()
            && let Some(found) = self.view.current_match()
        {
            self.scroll
                .show_source(self.wrap.target(self.view.shown(output), found));
        }
        changed
    }

    pub(crate) fn handle_key(
        &mut self,
        key: KeyEvent,
        command_context: bool,
        has_terminal: bool,
        output: &RetainedOutput,
        pane_rows: usize,
    ) -> LogsInput {
        let action = self
            .view
            .handle_key(key, command_context, has_terminal, output);
        self.apply_view_action(action, output, pane_rows)
    }

    pub(crate) fn paste_prompt(&mut self, text: &str, output: &RetainedOutput) -> bool {
        let action = self.view.paste_prompt(text, output);
        !matches!(
            self.apply_view_action(action, output, 1),
            LogsInput::Ignored
        )
    }

    pub(crate) fn frame(&mut self, output: &RetainedOutput, pane_rows: usize) -> LogsFrame {
        let mut lines = self
            .scroll
            .window(&self.wrap.shown(self.view.shown(output)), pane_rows)
            .to_vec();
        self.wrap.decorate(
            self.view.shown(output),
            &mut lines,
            self.view.current_match(),
        );
        // Most important first: a narrow border cuts the tail.
        let mut status = Vec::new();
        if self.wrap.width() > 0 {
            status.push("wrap".into());
        }
        status.extend(self.view.status());
        if self.scroll.expired() {
            status.push("paused page expired · f: follow · scroll: retained Logs".to_string());
        } else if !self.scroll.following() && self.unseen_output {
            status.push("new output below · f: follow".to_string());
        }
        status.push(output.scope());
        let status = status.join(" · ");
        if self.scroll.following() {
            self.unseen_output = false;
        }
        LogsFrame {
            lines,
            status: Some(status),
            logs_prompt: self.view.prompt(),
            match_navigation: self.view.has_matches(),
            following: self.scroll.following(),
            has_selection: self.scroll.has_selection(),
            scrollbar: self.scroll.scrollbar(),
        }
    }

    pub(crate) fn scroll_page(&mut self, page_rows: u16, direction: isize) {
        self.scroll.scroll_page(page_rows, direction);
    }

    pub(crate) fn follow(&mut self) {
        self.unseen_output = false;
        self.view.follow();
        self.scroll.follow();
    }

    pub(crate) fn handle_navigation_key(
        &mut self,
        key: KeyEvent,
        page_rows: u16,
    ) -> LogsNavigation {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll.scroll_lines(1, -1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll.scroll_lines(1, 1),
            KeyCode::PageUp => self.scroll.scroll_page(page_rows, -1),
            KeyCode::PageDown => self.scroll.scroll_page(page_rows, 1),
            KeyCode::Home => self.scroll.head(),
            KeyCode::End | KeyCode::Char('f') => self.follow(),
            KeyCode::Esc if self.scroll.clear_selection() => return LogsNavigation::Changed,
            KeyCode::Esc | KeyCode::Char('q') => return LogsNavigation::Exit,
            _ => return LogsNavigation::Unknown,
        }
        LogsNavigation::Changed
    }

    pub(crate) fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        area: Rect,
        repeats: usize,
        output: &RetainedOutput,
    ) -> bool {
        if self.scroll.handle_scrollbar_mouse(
            mouse,
            area,
            &self.wrap.shown(self.view.shown(output)),
        ) {
            return true;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let direction = if matches!(mouse.kind, MouseEventKind::ScrollUp) {
                    -1
                } else {
                    1
                };
                self.scroll
                    .scroll_lines(3usize.saturating_mul(repeats), direction);
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let Some((row, column)) = relative_mouse_position(mouse, area) else {
                    return false;
                };
                self.scroll.begin_selection(row, column);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let Some((row, column)) = relative_mouse_position(mouse, area) else {
                    return false;
                };
                if !self.scroll.update_selection(row, column) {
                    return false;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let Some((row, column)) = relative_mouse_position(mouse, area) else {
                    return false;
                };
                if !self.scroll.finish_selection(row, column) {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn following(&self) -> bool {
        self.scroll.following()
    }

    pub(crate) fn scrollbar_gesture_active(&self) -> bool {
        self.scroll.scrollbar_gesture_active()
    }

    fn apply_view_action(
        &mut self,
        action: LogViewAction,
        output: &RetainedOutput,
        pane_rows: usize,
    ) -> LogsInput {
        if matches!(
            action,
            LogViewAction::Refiltered | LogViewAction::ShowMatch(_) | LogViewAction::Changed
        ) {
            self.wrap.update(self.view.shown(output));
        }
        match action {
            LogViewAction::Ignored => LogsInput::Ignored,
            LogViewAction::Changed => LogsInput::Changed,
            LogViewAction::Pause => {
                self.scroll.clear_selection();
                self.scroll.pause();
                LogsInput::Changed
            }
            LogViewAction::Follow => {
                self.follow();
                LogsInput::Changed
            }
            LogViewAction::ShowMatch(found) => {
                self.scroll
                    .show_source(self.wrap.target(self.view.shown(output), found));
                LogsInput::Changed
            }
            // A held page stays put while its first line is still shown.
            // Otherwise it moves to the selected match or the live tail.
            LogViewAction::Refiltered => {
                if !self
                    .scroll
                    .anchor_shown(&self.wrap.shown(self.view.shown(output)))
                {
                    self.scroll.clear_selection();
                    match self.view.current_match() {
                        Some(found) => self
                            .scroll
                            .show_source(self.wrap.target(self.view.shown(output), found)),
                        None => self.follow(),
                    }
                }
                LogsInput::Changed
            }
            LogViewAction::Copy => {
                let text = if self.scroll.has_selection() {
                    let Some(text) = self
                        .scroll
                        .selected_text(&self.wrap.shown(self.view.shown(output)))
                    else {
                        return LogsInput::Changed;
                    };
                    text
                } else {
                    let shown = self.wrap.shown(self.view.shown(output));
                    let mut text = String::new();
                    let mut previous = None;
                    for (i, line) in self.scroll.window(&shown, pane_rows).iter().enumerate() {
                        if i > 0
                            && (line.source.is_none()
                                || line.source.map(|s| self.wrap.raw(s)) != previous)
                        {
                            text.push('\n');
                        }
                        previous = line.source.map(|s| self.wrap.raw(s));
                        text.push_str(&line.text);
                    }
                    text
                };
                LogsInput::Copy(text)
            }
        }
    }
}

fn relative_mouse_position(mouse: MouseEvent, area: Rect) -> Option<(usize, usize)> {
    let row = mouse.row.checked_sub(area.y)?;
    let column = mouse.column.checked_sub(area.x)?;
    (row < area.height && column < area.width).then_some((usize::from(row), usize::from(column)))
}

#[cfg(test)]
mod tests;
