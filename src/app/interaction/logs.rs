use super::*;
use crate::{
    output::{LogLines, MarkerKind, OutputViews, RetainedChunk, ScopeCache},
    tui::ConsoleViewMode,
};
use std::collections::BTreeSet;

type Source = (u64, usize);
#[derive(Default)]
pub(super) struct Reading {
    pub marked: BTreeSet<usize>,
    saved: Option<(usize, ProcessLogs)>,
    pub(super) current: bool,
    pub(super) hide_time: bool,
    wrap: bool,
    pub bookmarks: BTreeSet<Source>,
    prune: bool,
    jump: Option<Source>,
    pub revision: u64,
    pub(super) last_export: Option<std::path::PathBuf>,
}

impl ProjectInteraction {
    pub(in crate::app) fn log_width(&mut self, width: u16, output: &RetainedOutput) {
        let width = if self.reading.wrap {
            usize::from(width.saturating_sub(1).max(1))
        } else {
            0
        };
        self.logs[self.selected].set_width(width, output);
    }

    pub(in crate::app) fn log_revision(&self) -> u64 {
        self.reading.revision
    }
    pub(in crate::app) fn combined(&self) -> bool {
        self.reading.saved.is_some()
    }
    pub(in crate::app) fn log_header(&self, s: &ProjectSnapshot) -> Option<String> {
        if !self.combined() {
            return None;
        }
        let names = self
            .members(s)
            .iter()
            .map(|(_, n)| *n)
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!("Combined · L close · {names}"))
    }
    fn members<'a>(&self, s: &'a ProjectSnapshot) -> Vec<(usize, &'a str)> {
        let member = |i: usize| {
            let p = &s.processes[i];
            (p.process_id.get() as usize, p.name.as_str())
        };
        if self.combined() && !self.reading.marked.is_empty() {
            self.reading.marked.iter().copied().map(member).collect()
        } else {
            vec![member(self.selected)]
        }
    }
    pub(in crate::app) fn snapshot<'a>(
        &mut self,
        cache: &'a mut ScopeCache,
        outputs: &OutputViews,
        s: &ProjectSnapshot,
    ) -> &'a RetainedOutput {
        if std::mem::take(&mut self.reading.prune) {
            outputs.prune(&mut self.reading.bookmarks);
        }
        // A PTY with a current Run can fall back to Logs at any time,
        // including during shutdown. Reuse only generation-checked output.
        cache.snapshot(
            outputs,
            &self.members(s),
            self.reading.current,
            self.combined(),
            self.reading.hide_time,
        )
    }
    pub(super) fn reconcile_logs(&mut self) {
        if let Some((index, _)) = self.reading.saved
            && index != self.selected
        {
            self.close_combined();
        }
        self.reading.current = false;
        self.reading.jump = None;
    }
    fn close_combined(&mut self) {
        if let Some((i, saved)) = self.reading.saved.take() {
            self.logs[i] = saved;
        }
        self.reading.revision += 1;
        self.reading.jump = None;
        self.reading.current = false;
        self.console.focus_process_list(None);
    }
    pub(super) fn log_shortcut(
        &mut self,
        key: KeyEvent,
        pane: &SelectedPane<'_>,
        output: &RetainedOutput,
    ) -> bool {
        if key.kind != KeyEventKind::Press
            || self.logs[self.selected].is_prompt_open()
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        let list = self.console.view().mode == ConsoleViewMode::ProcessList;
        let console_logs = matches!(pane, SelectedPane::Logs(_))
            && self.console.view().mode == ConsoleViewMode::Console;
        if !list && !console_logs {
            return false;
        }
        if self.combined() && key.code == KeyCode::Char('l') {
            self.notice = Some("L closes Combined Logs".into());
            return true;
        }
        if self.combined() && key.code == KeyCode::Esc {
            return self.logs[self.selected].clear_selection();
        }
        if self.combined() && key.code == KeyCode::Char('L') {
            self.close_combined();
            return true;
        }
        if self.combined()
            && list
            && matches!(
                key.code,
                KeyCode::Char('s' | 'S' | 'r' | 'R' | 'x' | 'a' | 'p' | 'P' | 'i' | ' ')
            )
        {
            self.notice = Some("L closes Combined Logs before Process actions".into());
            return true;
        }
        if key.code == KeyCode::Char(' ') && list {
            if !self.reading.marked.remove(&self.selected) {
                self.reading.marked.insert(self.selected);
            }
            return true;
        }
        if key.code == KeyCode::Char('L') {
            self.reading.saved =
                Some((self.selected, std::mem::take(&mut self.logs[self.selected])));
            self.reading.current = false;
            self.reading.jump = None;
            self.reading.revision += 1;
            self.console.focus_console(None);
            return true;
        }
        let KeyCode::Char(c) = key.code else {
            return false;
        };
        if !matches!(pane, SelectedPane::Logs(_)) {
            if matches!(c, 'o' | 'C' | 'w' | 't' | '[' | ']' | 'b' | '\'' | '"') {
                self.console.clear_warning();
                self.notice = Some(format!("{c} · press l to show Logs first"));
                return true;
            }
            return false;
        }
        let logs = &mut self.logs[self.selected];
        match c {
            'o' => {
                if self.export.is_some() {
                    self.notice = Some("Export already in progress".into());
                } else {
                    self.panel = Panel::Export;
                }
            }
            'C' => {
                self.reading.current = !self.reading.current;
                self.reading.revision += 1;
                self.reading.jump = None;
                logs.reset_page();
            }
            'w' => {
                self.reading.wrap = !self.reading.wrap;
                self.reading.revision += 1;
            }
            't' => {
                self.reading.hide_time = !self.reading.hide_time;
                self.reading.revision += 1;
                for logs in &mut self.logs {
                    logs.clear_selection();
                }
                if let Some((_, saved)) = &mut self.reading.saved {
                    saved.clear_selection();
                }
            }
            '[' | ']' | 'b' | '\'' | '"' => {
                let Some(anchor) = logs.anchor().or_else(|| output.display_source_at(0)) else {
                    self.notice = Some("No retained lines".into());
                    return true;
                };
                let source = self
                    .reading
                    .jump
                    .filter(|s| logs.visible(*s))
                    .unwrap_or(anchor);
                if c == 'b' {
                    self.reading.prune = true;
                    self.notice = Some(
                        if self.reading.bookmarks.remove(&source) {
                            "Bookmark removed"
                        } else if output.display_position(Some(source)).is_none() {
                            "Line expired"
                        } else if self.reading.bookmarks.len() >= 256 {
                            "Bookmark limit reached · remove a bookmark or retry after refresh"
                        } else {
                            self.reading.bookmarks.insert(source);
                            "Bookmarked"
                        }
                        .into(),
                    );
                    return true;
                }
                let forward = matches!(c, ']' | '\'');
                let target = if matches!(c, '[' | ']') {
                    let mut starts = output.chunks.iter().filter_map(|chunk| match chunk {
                        RetainedChunk::Marker {
                            kind: MarkerKind::Start,
                            sequence,
                            ..
                        } => Some((*sequence, 0)),
                        _ => None,
                    });
                    if forward {
                        starts.find(|s| *s > source)
                    } else {
                        starts.rev().find(|s| *s < source)
                    }
                } else {
                    let mut shown = self
                        .reading
                        .bookmarks
                        .iter()
                        .copied()
                        .filter(|s| logs.shows(output, *s));
                    if forward {
                        shown.find(|s| *s > source)
                    } else {
                        shown.rev().find(|s| *s < source)
                    }
                };
                if let Some(target) = target {
                    logs.jump(target);
                    self.reading.jump = Some(target);
                    // Resolve the new viewport before another queued jump.
                    self.reading.revision += 1;
                } else {
                    self.notice = Some("No further matching lines in this view".into());
                }
            }
            _ => {
                self.reading.jump = None;
                return false;
            }
        }
        true
    }
    pub(super) fn log_status(&self, status: &mut Option<String>) {
        if self.reading.current {
            status
                .get_or_insert_default()
                .insert_str(0, "Current Run · ");
        }
    }
}
