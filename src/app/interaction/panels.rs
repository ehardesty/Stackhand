use super::*;
use crate::{supervisor::ProjectAction, tui::Dialog};
use ProjectAction::*;
use ratatui::{style::Stylize, text::Line};

const ACTIONS: [(ProjectAction, &str, &str); 5] = [
    (
        StartDefault,
        "Start Default",
        "Start inactive autostart Processes and required Dependencies",
    ),
    (
        StartAll,
        "Start All",
        "Include optional Processes. Completed One-shots stay done.",
    ),
    (
        StopAll,
        "Stop All",
        "Cancel retries and stop every Run. Keep this session and its Logs.",
    ),
    (
        RestartActive,
        "Restart active Services",
        "Restart active Services and start any required Dependencies.",
    ),
    (
        RetryFailed,
        "Retry failed",
        "Retry failed Services and One-shots that have stopped.",
    ),
];

#[derive(Default)]
pub(super) enum Panel {
    #[default]
    Closed,
    Export,
    Help(usize),
    Find(String, usize),
    Inspect {
        top: usize,
        link: usize,
    },
    Actions(usize),
    Confirm(ProjectAction, usize),
}

impl ProjectInteraction {
    pub(in crate::app) fn dialog(
        &mut self,
        snapshot: &ProjectSnapshot,
        screen: Rect,
    ) -> Option<Dialog> {
        self.scroll_limit = None;
        let mut d = if let Panel::Inspect { top, link } = self.panel {
            self.details(snapshot, top, link)
        } else {
            self.build_dialog(snapshot)?
        };
        d.fit(screen);
        self.scroll_limit = Some(
            d.lines
                .len()
                .saturating_sub(screen.height.min(36).saturating_sub(2) as usize),
        );
        match &mut self.panel {
            Panel::Inspect { top, .. } | Panel::Help(top) | Panel::Confirm(_, top) => *top = d.top,
            _ => {}
        }
        Some(d)
    }
    fn build_dialog(&self, snapshot: &ProjectSnapshot) -> Option<Dialog> {
        let (slot, confirm) = match self.panel {
            Panel::Export => {
                let mut dialog = Dialog {
                    title: "Export Logs?".into(),
                    width: Some(76),
                    hint: "y save · n/Esc cancel".into(),
                    ..Default::default()
                };
                dialog
                    .lines
                    .push("Save this scope and filter to a private temporary file.".into());
                dialog.lines.push(
                    "Logs may contain secrets. The file remains after exit."
                        .yellow()
                        .into(),
                );
                if self.combined() {
                    dialog
                        .lines
                        .push("Combined Logs include up to 16,384 records within 4 MiB.".into());
                }
                if let Some(path) = &self.reading.last_export {
                    dialog
                        .lines
                        .push(format!("Last export · {}", path.display()).into());
                }
                return Some(dialog);
            }
            Panel::Closed | Panel::Inspect { .. } => return None,
            Panel::Find(ref query, n) => return Some(self.nav.dialog(query, n)),
            Panel::Help(top) => return Some(self.help(&snapshot.processes[self.selected], top)),
            Panel::Actions(n) => (n, false),
            Panel::Confirm(action, _) => (ACTIONS.iter().position(|(a, _, _)| *a == action)?, true),
        };
        let (action, title, description) = ACTIONS[slot];
        let scheduled = action.scheduled(&snapshot.processes);
        let names = snapshot
            .processes
            .iter()
            .zip(scheduled)
            .filter_map(|(p, included)| {
                if !included {
                    return None;
                }
                if action.targets(p) {
                    return Some(p.name.clone());
                }
                (matches!(p.lifecycle, Lifecycle::Idle | Lifecycle::Stopped)
                    || (p.lifecycle == Lifecycle::Stopping
                        && p.desired == crate::supervisor::DesiredState::Stopped))
                    .then(|| format!("{} (Dependency)", p.name))
            })
            .collect::<Vec<_>>();
        let mut dialog = Dialog {
            width: Some(70),
            ..Default::default()
        };
        if confirm {
            if let Panel::Confirm(_, top) = self.panel {
                dialog.top = top;
            }
            dialog.title = format!("{title}?");
            dialog.lines.push(description.into());
            dialog.lines.push(
                "Applies to all eligible Processes at execution time."
                    .dim()
                    .into(),
            );
            dialog.lines.push(Line::default());
            dialog.lines.push(
                format!("Affected now · {}", names.len())
                    .cyan()
                    .bold()
                    .into(),
            );
            dialog
                .lines
                .extend(names.iter().map(|name| format!("  {name}").into()));
            dialog.hint = "y confirm · n/Esc cancel · ↑↓ scroll".into();
        } else {
            dialog.title = "Project actions".into();
            dialog
                .lines
                .extend(ACTIONS.iter().enumerate().map(|(i, (_, title, _))| {
                    format!("{} {title}", if i == slot { "›" } else { " " }).into()
                }));
            dialog.selected = Some(slot);
            dialog.lines.push("".into());
            dialog.lines.push(description.into());
            dialog.lines.push(if names.is_empty() {
                "No eligible Processes".into()
            } else {
                format!(
                    "{} {} · {}",
                    names.len(),
                    if names.len() == 1 {
                        "target"
                    } else {
                        "targets"
                    },
                    names.join(", ")
                )
                .cyan()
                .into()
            });
            dialog.hint = "↑↓ choose · Enter select · Esc close".into();
        }
        Some(dialog)
    }

    pub(super) fn panel_input(&mut self, event: &Event, repeats: usize) -> Option<InputResult> {
        if matches!(self.panel, Panel::Closed) {
            return None;
        }
        if let (Panel::Find(query, cursor), Event::Paste(text)) = (&mut self.panel, event) {
            for c in text.chars().filter(|c| !c.is_control()) {
                if query.len() + c.len_utf8() > 256 {
                    break;
                }
                query.push(c);
            }
            *cursor = 0;
            return Some(InputResult::Changed);
        }
        let Event::Key(key) = event else {
            return Some(InputResult::Ignored);
        };
        if key.kind != KeyEventKind::Press {
            return Some(InputResult::Ignored);
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('q') {
            return Some(InputResult::Quit);
        }
        let code = key.code;
        let page = self
            .painted
            .map_or(12, |a| a.height.min(36).saturating_sub(3).max(1) as usize);
        let limit = self.scroll_limit.unwrap_or(usize::MAX);
        let selected = match &mut self.panel {
            Panel::Export => match code {
                KeyCode::Esc | KeyCode::Char('q' | 'n') => None,
                _ => return Some(InputResult::Ignored),
            },
            Panel::Closed => return None,
            Panel::Inspect { .. } => return Some(self.inspect_key(code, page, limit)),
            Panel::Find(..) => return Some(self.find_input(key)),
            Panel::Help(top) => {
                if matches!(code, KeyCode::Esc | KeyCode::Char('q' | '?')) {
                    self.panel = Panel::Closed;
                } else {
                    scroll(top, code, page, limit);
                }
                return Some(InputResult::Changed);
            }
            Panel::Actions(n) => match code {
                KeyCode::Char('j') | KeyCode::Down => {
                    *n = (*n + repeats) % ACTIONS.len();
                    return Some(InputResult::Changed);
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    *n = (*n + ACTIONS.len() - repeats % ACTIONS.len()) % ACTIONS.len();
                    return Some(InputResult::Changed);
                }
                KeyCode::Enter => {
                    let action = ACTIONS[*n].0;
                    if matches!(action, StopAll | RestartActive | StartAll | RetryFailed) {
                        self.panel = Panel::Confirm(action, 0);
                        return Some(InputResult::Changed);
                    }
                    Some(action)
                }
                KeyCode::Esc | KeyCode::Char('q' | 'a') => None,
                _ => return Some(InputResult::Ignored),
            },
            Panel::Confirm(action, top) => match code {
                KeyCode::Char('y') => Some(*action),
                KeyCode::Esc | KeyCode::Char('q' | 'n') => None,
                _ => {
                    scroll(top, code, page, limit);
                    return Some(InputResult::Changed);
                }
            },
        };
        self.panel = Panel::Closed;
        if let Some(action) = selected {
            self.project_commands.push(Command::Project(action));
        }
        Some(InputResult::Changed)
    }
}

pub(super) fn scroll(top: &mut usize, code: KeyCode, page: usize, limit: usize) {
    *top = match code {
        KeyCode::Char('j') | KeyCode::Down => top.saturating_add(1),
        KeyCode::Char('k') | KeyCode::Up => top.saturating_sub(1),
        KeyCode::PageDown => top.saturating_add(page),
        KeyCode::PageUp => top.saturating_sub(page),
        KeyCode::Home => 0,
        _ => *top,
    }
    .min(limit);
}
