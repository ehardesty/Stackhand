//! Commands owned by Stackhand when the child does not own input.
use super::*;
use crate::{
    model::ProcessKind,
    supervisor::DesiredState,
    tui::{ConsoleViewMode, Dialog},
};
use ratatui::{style::Stylize, text::Line};

impl ProjectInteraction {
    fn unavailable(&self, c: char, p: &ProcessSnapshot) -> Option<&'static str> {
        use Lifecycle::*;
        Some(match c {
            's' | 'S' | 'r' if !p.enabled => "disabled in the selected Profile",
            's' if p.lifecycle == Done => "already completed, use r to rerun",
            's' if matches!(p.lifecycle, Running | Starting) => "already active",
            'x' if p.current_run.is_none() && p.desired != DesiredState::Running => {
                "already stopped"
            }
            'S' if p.lifecycle != Waiting => "requires a Waiting Process",
            'R' if !self.profile_changes_pending => "no pending Profile changes",
            'p' | 'P' if !self.profile_menu_available => "no other Project Profiles",
            'v' if self.console.view().pane == ConsolePaneKind::Pipe => "requires a live Terminal",
            'l' if !self.terminal_available => "no live Terminal",
            _ => return None,
        })
    }

    pub(super) fn shortcut(
        &mut self,
        key: KeyEvent,
        p: &ProcessSnapshot,
        pane: &SelectedPane<'_>,
    ) -> bool {
        if key.kind != KeyEventKind::Press
            || key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            || self.logs[self.selected].is_prompt_open()
        {
            return false;
        }
        let list = self.console.view().mode == ConsoleViewMode::ProcessList;
        let KeyCode::Char(c) = key.code else {
            return false;
        };
        if c == '?'
            && (list
                || (self.console.view().mode == ConsoleViewMode::Console
                    && matches!(pane, SelectedPane::Logs(_))))
        {
            self.panel = Panel::Help(0);
            return true;
        }
        if c == 'z'
            && self.console.view().mode == ConsoleViewMode::Console
            && matches!(pane, SelectedPane::Logs(_))
        {
            return self.navigate(c);
        }
        if !list {
            return false;
        }
        if self.navigate(c) {
            return true;
        }
        if let Some(reason) = self.unavailable(c, p) {
            self.console.clear_warning();
            self.notice = Some(format!("{c} · {reason}"));
            return true;
        }
        match c {
            'i' => {
                self.links.clear();
                self.panel = Panel::Inspect { top: 0, link: 0 };
            }
            'a' => self.panel = Panel::Actions(0),
            'R' => self
                .project_commands
                .push(Command::RestartProfiledAutostart),
            'S' => self
                .project_commands
                .push(Command::StartAnyway(p.name.clone())),
            _ => return false,
        }
        self.console.clear_warning();
        true
    }

    pub(super) fn help(&self, p: &ProcessSnapshot, top: usize) -> Dialog {
        let list = self.console.view().mode == ConsoleViewMode::ProcessList;
        let mut d = Dialog {
            title: format!(
                "Help · {} · {}",
                if list { "Process list" } else { "Logs" },
                p.name
            ),
            width: Some(74),
            continuation_indent: 18,
            hint: "↑↓ scroll · PgUp/PgDn · ?/Esc close".into(),
            top,
            ..Default::default()
        };
        let lines = &mut d.lines;
        if self.combined() {
            heading(lines, "Combined Logs");
            binding(lines, "L", "Close Combined Logs");
            binding(lines, "z", "Zoom or restore the console");
            binding(lines, "Tab / Ctrl-A", "Switch between the list and Logs");
        } else if list {
            heading(lines, "Navigation");
            binding(lines, "j/k or ↓/↑", "Select Process");
            binding(lines, "g / -", "Find Process / previous selection");
            binding(lines, "e / E", "Next / previous problem or wait");
            binding(lines, "z", "Zoom or restore the console");
            binding(lines, "i", "Inspect Runs, Dependencies and configuration");
            binding(
                lines,
                "Tab / Ctrl-A",
                "Focus console / return from child input",
            );
            heading(lines, "Process and Project");
            let restart = if p.kind == ProcessKind::OneShot {
                "Rerun"
            } else {
                "Restart"
            };
            for (key, label) in [
                ('s', "Start"),
                ('x', "Stop"),
                ('r', restart),
                ('S', "Start Anyway"),
                ('a', "Project actions"),
                ('p', "Project Profile"),
                ('R', "Apply Profile"),
                ('l', "Terminal / Logs"),
                ('v', "Terminal Copy mode"),
            ] {
                let key_text = key.to_string();
                if let Some(reason) = self.unavailable(key, p) {
                    lines.push(format!("  {key_text:<16}{label} · {reason}").dim().into());
                } else {
                    binding(lines, &key_text, label);
                }
            }
            binding(lines, "q", "Stop Project and quit");
        } else {
            binding(lines, "Esc/Tab/Ctrl-A", "Return to the Process list");
            binding(lines, "j/k or ↓/↑", "Scroll one row");
        }
        heading(
            lines,
            if self.console.view().pane == ConsolePaneKind::Terminal {
                "Logs · press l to switch from Terminal"
            } else {
                "Logs"
            },
        );
        if !self.combined() {
            binding(lines, "Space / L", "Mark in list / open Combined Logs");
        }
        for (key, action) in [
            ("[ / ] / C", "Previous / next Run start / latest Run only"),
            ("b / ' / \"", "Bookmark line / next / previous bookmark"),
            ("t / w", "Toggle timestamps / soft wrapping"),
            ("o", "Export retained Logs with the current filter"),
            ("PgUp / PgDn", "Scroll a page"),
            ("f", "Follow live output"),
            ("/ or Ctrl-F", "Search Logs · n/N next/previous match"),
            ("& or Ctrl-G", "Filter Logs · Tab switches prompts"),
            ("c / y", "Copy selection in Logs view"),
            ("Ctrl-Q", "Stop Project and quit from any focus"),
        ] {
            binding(lines, key, action);
        }
        d
    }
}

fn heading(lines: &mut Vec<Line<'static>>, title: &'static str) {
    if !lines.is_empty() {
        lines.push(Line::default());
    }
    lines.push(title.cyan().bold().into());
}

fn binding(lines: &mut Vec<Line<'static>>, key: &str, action: &'static str) {
    lines.push(Line::from(vec![
        format!("  {key:<16}").bold(),
        action.into(),
    ]));
}
