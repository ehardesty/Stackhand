//! Interactive Project state.
//!
//! This module owns the state that changes together when the user interacts
//! with the selected Process: focus, warnings, Process selection, and every
//! per-Process Logs view. The event loop supplies immutable Supervisor and
//! output facts and performs the returned Supervisor commands.

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Rect;
use ratatui::widgets::TableState;

use super::view_model::{port_list, process_list_rows, profile_changes_pending, profiles_visible};

use crate::console::{ConsoleInteraction, LifecycleCommand};
use crate::log_view::{LogsPrompt, OutputRepresentation};
use crate::output::RetainedOutput;
use crate::process_logs::{LogsInput, ProcessLogs};
use crate::supervisor::{
    Command, ConsoleView, Consoles, Lifecycle, ProcessSnapshot, ProjectSnapshot,
};
use crate::terminal::{OwnedTerminalSnapshot, TerminalEvent};
use crate::tui::{
    ConsolePaneKind, ConsoleViewState, ConsoleWarning, PipeLine, PortListView, ProcessListRow,
    ProjectProfileMenu, ProjectProfileMenuAction, VisibleAction, VisibleActionEvent,
    VisibleActions, pane_inner, process_port_at, process_row_at,
};

/// The selected Process's visible output owner.
pub(crate) enum SelectedPane<'a> {
    Terminal(ConsoleView),
    Logs(&'a RetainedOutput),
}

/// One result from routing a terminal input event through application state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputResult {
    Ignored,
    Changed,
    OpenPort(u16),
    Quit,
}

/// Immutable values needed to render one frame.
pub(super) struct InteractionFrame {
    pub(super) terminal: Option<OwnedTerminalSnapshot>,
    pub(super) lines: Option<Vec<PipeLine>>,
    pub(super) logs_status: Option<String>,
    pub(super) logs_prompt: Option<LogsPrompt>,
    pub(super) view: ConsoleViewState,
}

/// Effects produced when queued list commands are applied to a snapshot.
pub(crate) struct ProjectUpdate {
    pub(super) changed: bool,
    pub(crate) commands: Vec<Command>,
}

#[derive(Default)]
pub(crate) struct ProjectInteraction {
    console: ConsoleInteraction,
    panel: Panel,
    reading: logs::Reading,
    export: Option<export::Completion>,
    scroll_limit: Option<usize>,
    nav: navigation::Navigation,
    pub(super) inspection: crate::config::Inspection,
    links: Vec<usize>,
    pub(super) notice: Option<String>,
    selected: usize,
    process_table: TableState,
    logs: Vec<ProcessLogs>,
    project_commands: Vec<Command>,
    profile_menu: ProjectProfileMenu,
    visible_actions: VisibleActions,
    profile_menu_available: bool,
    profile_changes_pending: bool,
    start_anyway_available: bool,
    terminal_available: bool,
    input_enabled: bool,
    ports_by_process: Vec<Option<PortListView>>,
    process_list: Vec<ProcessListRow>,
    profiles_visible: bool,
    truncation: Option<(usize, bool)>,
    /// The screen area of the last painted frame. Mouse input targets the
    /// layout the user saw, even when a resize has not been painted yet.
    painted: Option<Rect>,
}

impl ProjectInteraction {
    pub(crate) fn selected(&self) -> usize {
        self.selected
    }

    /// The owned visual Process list row sequence for the latest snapshot.
    pub(super) fn process_list(&self) -> &[ProcessListRow] {
        &self.process_list
    }

    pub(super) fn painted(&mut self, screen: Rect) {
        self.painted = Some(screen);
    }

    pub(super) fn process_list_row_count(&self) -> usize {
        self.process_list.len()
    }

    pub(super) fn render_state(
        &mut self,
    ) -> (
        &mut TableState,
        &mut ProjectProfileMenu,
        &mut VisibleActions,
    ) {
        (
            &mut self.process_table,
            &mut self.profile_menu,
            &mut self.visible_actions,
        )
    }

    pub(super) fn poll_requests(
        &mut self,
        copy: impl FnMut(String) -> crate::host::clipboard::CopyOutcome,
    ) -> bool {
        self.console.poll_requests(copy) | self.poll_export()
    }

    pub(super) fn warn(&mut self, warning: ConsoleWarning) {
        self.console.warn(warning);
    }

    /// Reconcile queued user commands with the latest immutable Project
    /// snapshot. Selection and Process commands are applied in one place.
    pub(crate) fn update_project(&mut self, snapshot: &ProjectSnapshot) -> ProjectUpdate {
        self.profile_menu.sync(
            &snapshot.base_profile_name,
            &snapshot.available_profiles,
            snapshot.selected_profile.as_deref(),
        );
        self.profile_menu_available = !snapshot.available_profiles.is_empty();
        if !self.profile_menu_available {
            self.profile_menu.close();
        }
        self.profile_changes_pending = profile_changes_pending(snapshot);
        self.profiles_visible = profiles_visible(snapshot);
        self.ports_by_process = snapshot.processes.iter().map(port_list).collect();
        self.process_list = process_list_rows(snapshot);
        self.selected = self
            .selected
            .min(snapshot.processes.len().saturating_sub(1));
        self.logs
            .resize_with(snapshot.processes.len(), ProcessLogs::default);
        let changed = self
            .console
            .apply_selection_moves(&mut self.selected, snapshot.processes.len());
        if self.nav.sync(snapshot, self.selected) {
            self.reconcile_logs();
            self.console.clear_pane_warning();
        }
        let process = &snapshot.processes[self.selected];
        self.start_anyway_available = process.lifecycle == Lifecycle::Waiting;
        self.terminal_available = !self.combined()
            && process.terminal_mode == crate::model::TerminalMode::Pty
            && process.current_run.is_some();
        self.input_enabled = process.input_focused;
        let commands = std::mem::take(&mut self.project_commands);
        ProjectUpdate { changed, commands }
    }

    pub(crate) fn refresh_logs(&mut self, output: &RetainedOutput) -> bool {
        self.logs[self.selected].refresh(output)
    }

    pub(crate) fn pane<'a>(
        &self,
        consoles: &Consoles,
        process: &ProcessSnapshot,
        retained: &'a RetainedOutput,
    ) -> SelectedPane<'a> {
        let representation = self.logs[self.selected]
            .representation(process.terminal_mode == crate::model::TerminalMode::Pty);
        if self.combined()
            || representation == OutputRepresentation::Logs
            || process.terminal_mode == crate::model::TerminalMode::Pipe
        {
            return SelectedPane::Logs(retained);
        }
        let Some(run_id) = process.current_run else {
            return SelectedPane::Logs(retained);
        };
        consoles
            .view_process(process.process_id, run_id)
            .map(SelectedPane::Terminal)
            .unwrap_or(SelectedPane::Logs(retained))
    }

    /// Apply output-owner facts and project the selected pane into the shared
    /// focus state. This also emits a truncation warning once per transition.
    pub(crate) fn update_pane(&mut self, pane: &SelectedPane<'_>) -> bool {
        let mut changed = false;
        match pane {
            SelectedPane::Terminal(view) => {
                self.truncation = None;
                while let Some(event) = view.poll_event() {
                    match event {
                        TerminalEvent::Failed(_) => {
                            self.console.warn(ConsoleWarning::InputRejected)
                        }
                        TerminalEvent::InputBackpressure { .. } => {
                            self.console.warn(ConsoleWarning::InputBackpressure);
                            changed = true;
                        }
                        TerminalEvent::Exited | TerminalEvent::StateChanged => changed = true,
                    }
                }
                self.console.set_pane(ConsolePaneKind::Terminal);
            }
            SelectedPane::Logs(retained) => {
                let (index, was) = self.truncation.take().unwrap_or((usize::MAX, false));
                if retained.truncated && (index != self.selected || !was) {
                    self.console.warn(ConsoleWarning::OutputTruncated);
                }
                self.truncation = Some((self.selected, retained.truncated));
                self.console.set_pane(ConsolePaneKind::Pipe);
            }
        }
        changed
    }

    pub(super) fn terminal_is_dirty(pane: &SelectedPane<'_>) -> bool {
        matches!(pane, SelectedPane::Terminal(view) if view.is_dirty())
    }

    pub(super) fn frame(
        &mut self,
        pane: &SelectedPane<'_>,
        retained: &RetainedOutput,
        pane_rows: usize,
    ) -> InteractionFrame {
        let terminal = match pane {
            SelectedPane::Terminal(view) => view.snapshot(),
            SelectedPane::Logs(_) => None,
        };
        if let Some(snapshot) = terminal.as_ref() {
            self.console.sync_terminal_following(snapshot.scrollbar);
        }
        let mut view = self.console.view();
        view.zoomed = self.zoomed();
        view.combined = self.combined();
        view.profile_menu_open = self.profile_menu_available && self.profile_menu.is_open();
        view.profiles_available = self.profile_menu_available;
        view.profile_changes_pending = self.profile_changes_pending;
        view.start_anyway_available = self.start_anyway_available;
        view.terminal_available = self.terminal_available;
        view.input_enabled = self.input_enabled;
        view.logs_filtered = self.logs[self.selected].is_filtered();
        let (lines, logs_status, logs_prompt) = match pane {
            SelectedPane::Logs(_) => {
                let mut frame = self.logs[self.selected].frame(retained, pane_rows);
                self.log_status(&mut frame.status);
                for line in &mut frame.lines {
                    line.bookmarked = line
                        .source
                        .is_some_and(|s| self.reading.bookmarks.contains(&s));
                }
                view.following = frame.following;
                view.match_navigation = frame.match_navigation;
                view.logs_selection = frame.has_selection;
                view.logs_scrollbar = frame.scrollbar;
                (Some(frame.lines), frame.status, frame.logs_prompt)
            }
            SelectedPane::Terminal(session) => {
                let status = terminal
                    .as_ref()
                    .filter(|snapshot| !view.following && snapshot.scrollbar.offset == 0)
                    .and_then(|_| session.with(|handle| handle.metrics().scrollback_limit_bytes))
                    .map(|limit| {
                        format!(
                            "Top of retained terminal history · {} KiB target · l: Logs",
                            limit / 1024
                        )
                    });
                (None, status, None)
            }
        };
        InteractionFrame {
            terminal,
            lines,
            logs_status,
            logs_prompt,
            view,
        }
    }

    pub(crate) fn route_input(
        &mut self,
        event: Event,
        repeats: usize,
        pane: &SelectedPane<'_>,
        process: &ProcessSnapshot,
        retained: &RetainedOutput,
        console_area: Rect,
    ) -> InputResult {
        if matches!(
            event,
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(_)
                    | MouseEventKind::ScrollDown
                    | MouseEventKind::ScrollUp,
                ..
            })
        ) || matches!(event, Event::Key(k) if k.kind==KeyEventKind::Press)
        {
            self.notice = None;
        }
        if let Some(result) = self.export_key(&event, retained) {
            return result;
        }
        if let Some(result) = self.panel_input(&event, repeats) {
            return result;
        }
        if let Event::Key(key) = event
            && should_quit(
                key,
                self.console.view(),
                self.logs[self.selected].is_prompt_open(),
            )
        {
            return InputResult::Quit;
        }
        if let Event::Key(key) = event
            && key.kind == KeyEventKind::Press
            && self.visible_actions.is_menu_open()
        {
            let action = self.visible_actions.handle_key(&key);
            return self.handle_visible_action_event(action, pane, process, retained, console_area);
        }
        if let Event::Key(key) = event
            && key.kind == KeyEventKind::Press
            && self.profile_menu_available
            && self.profile_menu.is_open()
        {
            // An open menu owns keyboard input, including keys it does not use.
            return self.route_profile_menu_key(key);
        }
        if let Event::Key(key) = event {
            if self.log_shortcut(key, pane, retained) || self.shortcut(key, process, pane) {
                return InputResult::Changed;
            }
            if key.kind == KeyEventKind::Press
                && !self.logs[self.selected].is_prompt_open()
                && self.console.view().mode == crate::tui::ConsoleViewMode::ProcessList
                && self.profile_menu_available
                && !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                && matches!(key.code, KeyCode::Char('p' | 'P'))
            {
                self.nav.zoomed = false;
                return self.route_profile_menu_key(key);
            }
        }
        match event {
            Event::Key(key) => self.route_key(key, pane, process, retained, console_area.height),
            Event::Paste(data) if self.logs[self.selected].is_prompt_open() => {
                self.console.clear_warning();
                if self.logs[self.selected].paste_prompt(&data, retained) {
                    InputResult::Changed
                } else {
                    InputResult::Ignored
                }
            }
            Event::Paste(data) => {
                match pane {
                    SelectedPane::Terminal(view)
                        if self.console.accepts_child_input(process.input_focused) =>
                    {
                        view.with(|session| self.console.handle_paste(&data, session));
                    }
                    SelectedPane::Terminal(_) if !process.input_focused => {
                        self.console.warn(ConsoleWarning::InputDisabled);
                    }
                    SelectedPane::Terminal(_) | SelectedPane::Logs(_) => {
                        self.console.warn(ConsoleWarning::PasteRejected);
                    }
                }
                InputResult::Changed
            }
            Event::FocusGained | Event::FocusLost => {
                let SelectedPane::Terminal(view) = pane else {
                    return InputResult::Ignored;
                };
                if !process.input_focused {
                    return InputResult::Ignored;
                }
                let gained = matches!(event, Event::FocusGained);
                if view
                    .with(|session| session.send_focus(gained).is_ok())
                    .unwrap_or(false)
                {
                    InputResult::Ignored
                } else {
                    self.console.warn(ConsoleWarning::InputRejected);
                    InputResult::Changed
                }
            }
            Event::Mouse(mouse) => {
                self.route_mouse(mouse, pane, process, retained, repeats, console_area)
            }
            Event::Resize(_, _) => InputResult::Ignored,
        }
    }

    fn route_profile_menu_key(&mut self, key: KeyEvent) -> InputResult {
        let action = self.profile_menu.handle_key(&key);
        self.handle_profile_menu_action(action)
    }

    fn handle_profile_menu_action(&mut self, action: ProjectProfileMenuAction) -> InputResult {
        match action {
            ProjectProfileMenuAction::Ignored => InputResult::Ignored,
            ProjectProfileMenuAction::Changed => {
                self.console.clear_warning();
                InputResult::Changed
            }
            ProjectProfileMenuAction::Selected(profile) => {
                self.profile_menu.close();
                self.project_commands
                    .push(Command::SelectProjectProfile(profile));
                self.console.clear_warning();
                InputResult::Changed
            }
        }
    }

    fn handle_visible_action_event(
        &mut self,
        event: VisibleActionEvent,
        pane: &SelectedPane<'_>,
        process: &ProcessSnapshot,
        retained: &RetainedOutput,
        console_area: Rect,
    ) -> InputResult {
        match event {
            VisibleActionEvent::Ignored => InputResult::Ignored,
            VisibleActionEvent::Changed => InputResult::Changed,
            VisibleActionEvent::Selected(action) => {
                self.route_visible_action(action, pane, process, retained, console_area)
            }
        }
    }

    fn route_visible_action(
        &mut self,
        action: VisibleAction,
        pane: &SelectedPane<'_>,
        process: &ProcessSnapshot,
        retained: &RetainedOutput,
        console_area: Rect,
    ) -> InputResult {
        if action == VisibleAction::Quit {
            return InputResult::Quit;
        }
        if action == VisibleAction::SwitchView {
            match pane {
                SelectedPane::Terminal(view) => {
                    view.with(|session| self.console.focus_console(Some(session)));
                }
                SelectedPane::Logs(_) => self.console.focus_console(None),
            }
            self.logs[self.selected].toggle_representation();
            self.console.clear_warning();
            return InputResult::Changed;
        }
        // Terminal input owns ordinary keys, so a visible action that names
        // a Process-list key first leaves the child, as Ctrl-A does.
        let mode = self.console.view().mode;
        let leaves_terminal_input = match action {
            VisibleAction::EnterCopy => mode == crate::tui::ConsoleViewMode::Console,
            VisibleAction::ToggleView | VisibleAction::SearchEdit | VisibleAction::FilterEdit => {
                matches!(pane, SelectedPane::Terminal(_))
                    && mode != crate::tui::ConsoleViewMode::ProcessList
            }
            _ => false,
        };
        if leaves_terminal_input {
            let focus_list = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
            self.route_input(
                Event::Key(focus_list),
                1,
                pane,
                process,
                retained,
                console_area,
            );
        }
        let key = match action {
            VisibleAction::ApplyProfile => KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE),
            VisibleAction::ChooseProfile
            | VisibleAction::SearchNext
            | VisibleAction::PromptSubmit => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            VisibleAction::ClearSelection
            | VisibleAction::CloseProfileMenu
            | VisibleAction::ExitCopy
            | VisibleAction::PromptCancel => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            VisibleAction::Copy => KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
            VisibleAction::EnterCopy | VisibleAction::ToggleSelection => {
                KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE)
            }
            VisibleAction::FocusConsole => KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            VisibleAction::FocusProcesses => {
                KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)
            }
            VisibleAction::Follow => KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE),
            VisibleAction::LifecycleStart => KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            VisibleAction::LifecycleStop => KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
            VisibleAction::LifecycleRestart => {
                KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)
            }
            VisibleAction::CloseCombined => KeyEvent::new(KeyCode::Char('L'), KeyModifiers::NONE),
            VisibleAction::Zoom => KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
            VisibleAction::Help => KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
            VisibleAction::ProjectActions => KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            VisibleAction::OpenProfiles => KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE),
            VisibleAction::SearchEdit => KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            VisibleAction::FilterEdit => KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
            VisibleAction::PromptSwitch => KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
            VisibleAction::SearchPrevious => KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
            VisibleAction::SelectAll => KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            VisibleAction::StartAnyway => KeyEvent::new(KeyCode::Char('S'), KeyModifiers::NONE),
            VisibleAction::ToggleView => KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE),
            VisibleAction::OpenLifecycleMenu | VisibleAction::Quit | VisibleAction::SwitchView => {
                return InputResult::Ignored;
            }
        };
        self.route_input(Event::Key(key), 1, pane, process, retained, console_area)
    }

    fn route_key(
        &mut self,
        key: KeyEvent,
        pane: &SelectedPane<'_>,
        process: &ProcessSnapshot,
        retained: &RetainedOutput,
        pane_rows: u16,
    ) -> InputResult {
        // Logs commands follow the pane that is rendered. The view toggle is
        // the exception: a PTY Process keeps its Terminal representation
        // available while Logs is rendered.
        let has_terminal = matches!(pane, SelectedPane::Terminal(_))
            || (key.code == KeyCode::Char('l')
                && process.terminal_mode == crate::model::TerminalMode::Pty);
        match self.logs[self.selected].handle_key(
            key,
            self.console.view().mode == crate::tui::ConsoleViewMode::ProcessList,
            has_terminal,
            retained,
            usize::from(pane_rows.max(1)),
        ) {
            LogsInput::Changed => {
                self.console.clear_warning();
                return InputResult::Changed;
            }
            LogsInput::Copy(text) => {
                self.console.clear_warning();
                self.console.copy_logs(text);
                return InputResult::Changed;
            }
            LogsInput::Ignored => {}
        }
        let changed = match pane {
            SelectedPane::Terminal(view) => view
                .with(|session| {
                    self.console.route_pane_key(
                        ConsolePaneKind::Terminal,
                        process.input_focused,
                        key,
                        Some(session),
                        &mut self.logs[self.selected],
                        pane_rows.max(1),
                    )
                })
                .unwrap_or(false),
            SelectedPane::Logs(_) => self.console.route_pane_key(
                ConsolePaneKind::Pipe,
                process.input_focused,
                key,
                None,
                &mut self.logs[self.selected],
                pane_rows.max(1),
            ),
        };
        // Bind each request to the Process that owned the key. A later key
        // in this same batch may change the selection before update_project.
        self.project_commands
            .extend(self.console.take_lifecycle_commands().into_iter().map(
                |request| match request {
                    LifecycleCommand::Start => Command::Start(process.name.clone()),
                    LifecycleCommand::Stop => Command::Stop(process.name.clone()),
                    LifecycleCommand::Restart
                        if process.kind == crate::model::ProcessKind::OneShot =>
                    {
                        Command::Rerun(process.name.clone())
                    }
                    LifecycleCommand::Restart => Command::Restart(process.name.clone()),
                },
            ));
        if changed {
            InputResult::Changed
        } else {
            InputResult::Ignored
        }
    }
}

pub(super) fn should_quit(key: KeyEvent, view: ConsoleViewState, search_editing: bool) -> bool {
    key.kind == KeyEventKind::Press
        && is_quit(key, view)
        && (!search_editing
            || key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL))
}

pub(super) fn is_quit(key: KeyEvent, view: ConsoleViewState) -> bool {
    key.code == KeyCode::Char('q')
        && (key
            .modifiers
            .contains(crossterm::event::KeyModifiers::CONTROL)
            || (view.mode == crate::tui::ConsoleViewMode::ProcessList && key.modifiers.is_empty()))
}

pub(super) fn mouse_changes_focus(kind: MouseEventKind) -> bool {
    matches!(kind, MouseEventKind::Down(_))
}

pub(super) fn mouse_starts_console_focus(
    kind: MouseEventKind,
    mode: crate::tui::ConsoleViewMode,
) -> bool {
    mouse_changes_focus(kind) && mode == crate::tui::ConsoleViewMode::ProcessList
}

fn rect_contains(area: Rect, column: u16, row: u16) -> bool {
    column >= area.x && column < area.right() && row >= area.y && row < area.bottom()
}

fn mouse_result(changed: bool) -> InputResult {
    if changed {
        InputResult::Changed
    } else {
        InputResult::Ignored
    }
}

#[cfg(test)]
mod tests;

mod mouse;
mod panels;
use panels::Panel;
mod export;
mod help;
mod inspector;
mod logs;
mod navigation;
