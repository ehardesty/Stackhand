use super::*;
use crate::{
    app::view_model::row_state,
    tui::{Dialog, RowState},
};
use ratatui::text::Line;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Navigation {
    names: Vec<String>,
    states: Vec<RowState>,
    unseen: Vec<bool>,
    previous: Option<usize>,
    last: Option<usize>,
    pub zoomed: bool,
}
impl Navigation {
    pub(super) fn name(&self, i: usize) -> &str {
        &self.names[i]
    }
    pub(super) fn sync(&mut self, s: &ProjectSnapshot, selected: usize) -> bool {
        if self.names.len() != s.processes.len() {
            self.names = s.processes.iter().map(|p| p.name.clone()).collect();
            self.states = s.processes.iter().map(row_state).collect();
            self.unseen = vec![false; self.names.len()];
        }
        for (i, p) in s.processes.iter().enumerate() {
            let next = row_state(p);
            self.unseen[i] = i != selected && (self.unseen[i] || self.states[i] != next);
            self.states[i] = next;
        }
        if let Some(last) = self.last.replace(selected)
            && last != selected
        {
            self.previous = Some(last);
            return true;
        }
        false
    }
    fn matches(&self, text: &str) -> Vec<usize> {
        let query = text.to_lowercase();
        let mut results = self
            .names
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                let n = n.to_lowercase();
                n.contains(&query)
                    .then(|| ((n != query, !n.starts_with(&query)), i))
            })
            .collect::<Vec<_>>();
        results.sort_unstable();
        results.into_iter().map(|(_, i)| i).collect()
    }

    pub(super) fn dialog(&self, query: &str, cursor: usize) -> Dialog {
        let matches = self.matches(query);
        let mut d = Dialog {
            title: if query.is_empty() {
                "Find Process · type a name".into()
            } else {
                format!("Find Process · {query}▏")
            },
            width: Some(54),
            hint: "Tab/↑↓ cycle · Enter jump · Esc cancel".into(),
            ..Default::default()
        };
        if matches.is_empty() {
            d.lines.push("No matches".into());
        } else {
            d.selected = Some(cursor % matches.len());
            d.lines
                .extend(matches.into_iter().enumerate().map(|(n, i)| {
                    let selected = Some(n) == d.selected;
                    let marker = if selected { "›" } else { " " };
                    let name = &self.names[i];
                    let spaces = 25usize.saturating_sub(name.width()).max(1);
                    let state = self.states[i];
                    let status = if selected {
                        state.label().into()
                    } else {
                        state.status_span()
                    };
                    Line::from(vec![
                        format!("{marker} {name}{:spaces$}", "").into(),
                        status,
                    ])
                }));
        }
        d
    }
    fn problem(&self, current: usize, reverse: bool) -> Option<usize> {
        let n = self.states.len();
        (1..=n)
            .map(|d| {
                if reverse {
                    (current + n - d) % n
                } else {
                    (current + d) % n
                }
            })
            .find(|&i| self.states[i].problem() || self.states[i] == RowState::Waiting)
    }
}
impl ProjectInteraction {
    pub(in crate::app) fn selection_pending(&self) -> bool {
        self.console.selection_pending()
    }
    pub(in crate::app) fn zoomed(&self) -> bool {
        self.nav.zoomed
    }
    pub(in crate::app) fn mark_rows(&self, rows: &mut [crate::tui::ProcessRowView]) {
        for (i, row) in rows.iter_mut().enumerate() {
            row.marked = self.reading.marked.contains(&i);
            row.unseen = self.nav.unseen[i];
        }
    }
    pub(super) fn navigate(&mut self, c: char) -> bool {
        match c {
            'g' => self.panel = Panel::Find(String::new(), 0),
            'z' => {
                self.nav.zoomed = !self.nav.zoomed;
            }
            'e' | 'E' => {
                if let Some(i) = self.nav.problem(self.selected, c == 'E') {
                    self.selected = i;
                } else {
                    self.notice = Some("No problems or waiting Processes".into());
                }
            }
            '-' => {
                if let Some(i) = self.nav.previous {
                    self.selected = i;
                } else {
                    self.notice = Some("No previous Process".into());
                }
            }
            _ => return false,
        }
        true
    }
    pub(super) fn find_input(&mut self, key: &KeyEvent) -> InputResult {
        let Panel::Find(query, cursor) = &mut self.panel else {
            return InputResult::Ignored;
        };
        let count = self.nav.matches(query).len().max(1);
        match key.code {
            KeyCode::Esc => self.panel = Panel::Closed,
            KeyCode::Tab | KeyCode::Down => *cursor = (*cursor + 1) % count,
            KeyCode::BackTab | KeyCode::Up => *cursor = (*cursor + count - 1) % count,
            KeyCode::Enter => {
                if let Some(&i) = self.nav.matches(query).get(*cursor) {
                    self.selected = i;
                    self.panel = Panel::Closed;
                }
            }
            KeyCode::Backspace => {
                query.pop();
                *cursor = 0;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !c.is_control()
                    && query.len() + c.len_utf8() <= 256 =>
            {
                query.push(c);
                *cursor = 0;
            }
            _ => return InputResult::Ignored,
        }
        InputResult::Changed
    }
}
