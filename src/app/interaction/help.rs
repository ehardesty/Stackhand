//! Commands owned by Stackhand when the child does not own input.
use super::*;
use crate::{
    model::ProcessKind,
    supervisor::DesiredState,
    tui::{ConsoleViewMode, Dialog},
};
use ratatui::style::Stylize;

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
            hint: "↑↓ scroll · PgUp/PgDn · ?/Esc close".into(),
            top,
            ..Default::default()
        };
        if self.combined() {
            d.lines.push("Combined Logs".bold().into());
            d.lines
                .push("  L             Close to use individual Process actions".into());
            d.lines
                .push("  z             Zoom / restore console".into());
            d.lines
                .push("  Tab/Ctrl-A    Switch between list and Logs".into());
        } else if list {
            d.lines.push("Process".bold().into());
            d.lines.push("  j/k or ↓/↑    Select Process".into());
            d.lines
                .push("  g / -         Find Process / previous selection".into());
            d.lines
                .push("  e/E           Next / previous problem or wait".into());
            d.lines
                .push("  z             Zoom / restore console".into());
            d.lines
                .push("  i             Inspect Runs, Dependencies and configuration".into());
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
                let action = format!("  {key}             {label}");
                d.lines.push(match self.unavailable(key, p) {
                    Some(reason) => format!("{action} · {reason}").dim().into(),
                    None => action.into(),
                });
            }
            d.lines
                .push("  Tab/Ctrl-A    Focus console · Ctrl-A returns from child input".into());
            d.lines.push("  q             Stop Project and quit".into());
        } else {
            d.lines
                .push("  Esc/Tab/Ctrl-A  Return to Process list for Project commands".into());
            d.lines.push("  j/k or ↓/↑    Scroll one row".into());
        }
        if !self.combined() {
            d.lines
                .push("  Space / L     Mark in list / open Combined Logs".into());
        }
        if self.console.view().pane == ConsolePaneKind::Terminal {
            d.lines.push(
                "Logs · press l to show Logs before using these keys"
                    .bold()
                    .into(),
            );
        } else {
            d.lines.push("Logs".bold().into());
        }
        d.lines.extend([
            "  [ / ] / C     Previous / next Run start / latest Run only".into(),
            "  b / ' / \"     Bookmark line / next / previous bookmark".into(),
            "  t / w         Toggle timestamps / soft wrapping".into(),
            "  o             Export retained Logs with the current filter".into(),
            "  PgUp/PgDn     Scroll a page".into(),
            "  f             Follow live output".into(),
            "  / or Ctrl-F   Search Logs · n/N next/previous match".into(),
            "  & or Ctrl-G   Filter Logs · Tab switches prompts".into(),
            "  c/y           Copy selection in Logs view".into(),
            "  Ctrl-Q        Stop Project and quit from any focus".into(),
        ]);
        d
    }
}
