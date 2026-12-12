use super::*;
use crate::{supervisor::ProjectAction, tui::Dialog};
use ProjectAction::*;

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
        "Restart running and starting Services and schedule required Dependencies",
    ),
    (
        RetryFailed,
        "Retry failed",
        "Retry settled failures, including failed One-shots",
    ),
];

#[derive(Default)]
pub(super) enum Panel {
    #[default]
    Closed,
    Help(usize),
    Actions(usize),
    Confirm(ProjectAction),
}

impl ProjectInteraction {
    pub(in crate::app) fn dialog(&self, snapshot: &ProjectSnapshot) -> Option<Dialog> {
        let (slot, confirm) = match self.panel {
            Panel::Closed => {
                return self.notice.as_ref().map(|s| Dialog {
                    lines: vec![s.clone().into()],
                    notice: true,
                    ..Default::default()
                });
            }
            Panel::Help(top) => return Some(self.help(&snapshot.processes[self.selected], top)),
            Panel::Actions(n) => (n, false),
            Panel::Confirm(action) => (ACTIONS.iter().position(|(a, _, _)| *a == action)?, true),
        };
        let (action, title, description) = ACTIONS[slot];
        let names = snapshot
            .processes
            .iter()
            .filter(|p| action.targets(p))
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>();
        let mut dialog = Dialog::default();
        if confirm {
            dialog.title = format!("{title}? · {} targets", names.len());
            dialog.lines.push(description.into());
            dialog
                .lines
                .extend(names.iter().map(|name| format!("  {name}").into()));
            dialog.hint = "y confirm · n/Esc cancel".into();
        } else {
            dialog.title = "Project actions".into();
            dialog.lines.extend(
                ACTIONS
                    .iter()
                    .map(|(_, title, _)| format!("  {title}").into()),
            );
            dialog.selected = Some(slot);
            dialog.lines.push("".into());
            dialog.lines.push(description.into());
            dialog.lines.push(if names.is_empty() {
                "No eligible Processes".into()
            } else {
                format!("Targets · {}", names.join(", ")).into()
            });
            dialog.hint = "↑↓ choose · Enter select · Esc close".into();
        }
        Some(dialog)
    }

    pub(super) fn panel_input(&mut self, event: &Event) -> Option<InputResult> {
        if matches!(self.panel, Panel::Closed) {
            return None;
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
        let selected = match &mut self.panel {
            Panel::Closed => return None,
            Panel::Help(top) => {
                if matches!(code, KeyCode::Esc | KeyCode::Char('q' | '?')) {
                    self.panel = Panel::Closed;
                } else {
                    scroll(
                        top,
                        code,
                        self.painted
                            .map_or(12, |a| a.height.saturating_sub(3).max(1) as usize),
                    );
                }
                return Some(InputResult::Changed);
            }
            Panel::Actions(n) => match code {
                KeyCode::Char('j') | KeyCode::Down => {
                    *n = (*n + 1) % ACTIONS.len();
                    return Some(InputResult::Changed);
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    *n = (*n + ACTIONS.len() - 1) % ACTIONS.len();
                    return Some(InputResult::Changed);
                }
                KeyCode::Enter => {
                    let action = ACTIONS[*n].0;
                    if matches!(action, StopAll | RestartActive | StartAll | RetryFailed) {
                        self.panel = Panel::Confirm(action);
                        return Some(InputResult::Changed);
                    }
                    Some(action)
                }
                KeyCode::Esc | KeyCode::Char('q' | 'a') => None,
                _ => return Some(InputResult::Ignored),
            },
            Panel::Confirm(action) => match code {
                KeyCode::Char('y') => Some(*action),
                KeyCode::Esc | KeyCode::Char('q' | 'n') => None,
                _ => return Some(InputResult::Ignored),
            },
        };
        self.panel = Panel::Closed;
        if let Some(action) = selected {
            self.project_commands.push(Command::Project(action));
        }
        Some(InputResult::Changed)
    }
}

pub(super) fn scroll(top: &mut usize, code: KeyCode, page: usize) {
    *top = match code {
        KeyCode::Char('j') | KeyCode::Down => top.saturating_add(1),
        KeyCode::Char('k') | KeyCode::Up => top.saturating_sub(1),
        KeyCode::PageDown => top.saturating_add(page),
        KeyCode::PageUp => top.saturating_sub(page),
        KeyCode::Home => 0,
        _ => *top,
    };
}
