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
    VisibleActions, pane_inner, process_port_at, process_row_at, project_layout,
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
        self.console.poll_requests(copy)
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
        let process = &snapshot.processes[self.selected];
        self.start_anyway_available = process.lifecycle == Lifecycle::Waiting;
        self.terminal_available = process.terminal_mode == crate::model::TerminalMode::Pty
            && process.current_run.is_some();
        self.input_enabled = process.input_focused;
        let mut commands = std::mem::take(&mut self.project_commands);
        commands.extend(
            self.console
                .take_lifecycle_commands()
                .into_iter()
                .map(|request| match request {
                    LifecycleCommand::Start => Command::Start(process.name.clone()),
                    LifecycleCommand::Stop => Command::Stop(process.name.clone()),
                    LifecycleCommand::Restart
                        if process.kind == crate::model::ProcessKind::OneShot =>
                    {
                        Command::Rerun(process.name.clone())
                    }
                    LifecycleCommand::Restart => Command::Restart(process.name.clone()),
                }),
        );
        ProjectUpdate { changed, commands }
    }

    pub(crate) fn needs_logs(&self, process: &ProcessSnapshot) -> bool {
        process.current_run.is_none()
            || process.terminal_mode == crate::model::TerminalMode::Pipe
            || self.logs[self.selected].representation(true) == OutputRepresentation::Logs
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
        if representation == OutputRepresentation::Logs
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
        view.profile_menu_open = self.profile_menu_available && self.profile_menu.is_open();
        view.profiles_available = self.profile_menu_available;
        view.profile_changes_pending = self.profile_changes_pending;
        view.start_anyway_available = self.start_anyway_available;
        view.terminal_available = self.terminal_available;
        view.input_enabled = self.input_enabled;
        view.logs_filtered = self.logs[self.selected].is_filtered();
        let (lines, logs_status, logs_prompt) = match pane {
            SelectedPane::Logs(_) => {
                let frame = self.logs[self.selected].frame(retained, pane_rows);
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
        if let Event::Key(key) = event
            && key.kind == KeyEventKind::Press
            && self.console.view().mode == crate::tui::ConsoleViewMode::ProcessList
            && !key.modifiers.intersects(
                crossterm::event::KeyModifiers::CONTROL | crossterm::event::KeyModifiers::ALT,
            )
        {
            if matches!(key.code, KeyCode::Char('p') | KeyCode::Char('P'))
                && self.profile_menu_available
            {
                return self.route_profile_menu_key(key);
            }
            let command = match key.code {
                KeyCode::Char('R') if self.profile_changes_pending => {
                    Some(Command::RestartProfiledAutostart)
                }
                KeyCode::Char('S') if process.lifecycle == Lifecycle::Waiting => {
                    Some(Command::StartAnyway(process.name.clone()))
                }
                _ => None,
            };
            if let Some(command) = command {
                self.project_commands.push(command);
                self.console.clear_warning();
                return InputResult::Changed;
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
        if changed {
            InputResult::Changed
        } else {
            InputResult::Ignored
        }
    }

    fn route_mouse(
        &mut self,
        mouse: MouseEvent,
        pane: &SelectedPane<'_>,
        process: &ProcessSnapshot,
        retained: &RetainedOutput,
        repeats: usize,
        console_area: Rect,
    ) -> InputResult {
        let process_count = self.logs.len();
        let screen = self.painted.unwrap_or_else(|| {
            let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
            Rect::new(0, 0, cols, rows)
        });
        let (list, console_outer, _) = project_layout(screen, self.process_list_row_count());
        let console_inner = pane_inner(console_outer);
        let child_tracks_mouse = process.input_focused
            && matches!(pane, SelectedPane::Terminal(view) if view.mouse_tracking());

        if self.visible_actions.is_menu_open() {
            let action = self.visible_actions.handle_mouse(&mouse);
            if action != VisibleActionEvent::Ignored {
                return self.handle_visible_action_event(
                    action,
                    pane,
                    process,
                    retained,
                    console_area,
                );
            }
        }

        if self.profile_menu_available {
            let action = self.profile_menu.handle_mouse(&mouse);
            if action != ProjectProfileMenuAction::Ignored {
                return self.handle_profile_menu_action(action);
            }
            if self.profile_menu.is_open() {
                let action = self.visible_actions.handle_mouse(&mouse);
                if action != VisibleActionEvent::Ignored {
                    return self.handle_visible_action_event(
                        action,
                        pane,
                        process,
                        retained,
                        console_area,
                    );
                }
                if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
                    self.profile_menu.close();
                    return InputResult::Changed;
                }
            }
        }

        let action = self.visible_actions.handle_mouse(&mouse);
        if action != VisibleActionEvent::Ignored {
            return self.handle_visible_action_event(action, pane, process, retained, console_area);
        }

        let terminal_scrollbar_active = self.console.terminal_scrollbar_gesture_active();
        if terminal_scrollbar_active && !matches!(pane, SelectedPane::Terminal(_)) {
            self.console.cancel_terminal_scrollbar_gesture();
        }
        if (terminal_scrollbar_active
            || matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)))
            && let SelectedPane::Terminal(view) = pane
            && view
                .with(|session| {
                    self.console
                        .handle_terminal_scrollbar_mouse(mouse, console_inner, session)
                })
                .unwrap_or(false)
        {
            return InputResult::Changed;
        }

        if matches!(pane, SelectedPane::Logs(_))
            && self.logs[self.selected].scrollbar_gesture_active()
            && matches!(mouse.kind, MouseEventKind::Drag(_) | MouseEventKind::Up(_))
            && let SelectedPane::Logs(retained) = pane
        {
            let changed = self.console.handle_read_only_mouse(
                mouse,
                console_inner,
                repeats,
                &mut self.logs[self.selected],
                retained,
            );
            return mouse_result(changed);
        }
        if self.console.mouse_gesture_active()
            && matches!(mouse.kind, MouseEventKind::Drag(_) | MouseEventKind::Up(_))
            && let SelectedPane::Terminal(view) = pane
        {
            let changed = view
                .with(|session| {
                    (0..repeats).fold(false, |changed, _| {
                        self.console
                            .handle_mouse(mouse, console_inner, child_tracks_mouse, session)
                            || changed
                    })
                })
                .unwrap_or(false);
            return mouse_result(changed);
        }
        if rect_contains(list, mouse.column, mouse.row) {
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                && let Some(port) = process_port_at(
                    list,
                    mouse.column,
                    mouse.row,
                    &self.ports_by_process,
                    &self.process_list,
                    self.profiles_visible,
                    self.process_table.offset(),
                )
            {
                if let Some(index) = process_row_at(
                    list,
                    mouse.row,
                    &self.process_list,
                    self.process_table.offset(),
                ) {
                    self.selected = index;
                }
                self.console.clear_pane_warning();
                return InputResult::OpenPort(port);
            }
            if mouse_changes_focus(mouse.kind) {
                match pane {
                    SelectedPane::Terminal(view) => {
                        view.with(|session| self.console.focus_process_list(Some(session)));
                    }
                    SelectedPane::Logs(_) => self.console.focus_process_list(None),
                }
            }
            let previous = self.selected;
            match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    if let Some(index) = process_row_at(
                        list,
                        mouse.row,
                        &self.process_list,
                        self.process_table.offset(),
                    ) {
                        self.selected = index;
                        self.console.clear_pane_warning();
                    }
                }
                MouseEventKind::ScrollUp => self.selected = self.selected.saturating_sub(repeats),
                MouseEventKind::ScrollDown => {
                    self.selected = self
                        .selected
                        .saturating_add(repeats)
                        .min(process_count.saturating_sub(1));
                }
                _ => {}
            }
            return mouse_result(
                previous != self.selected || matches!(mouse.kind, MouseEventKind::Down(_)),
            );
        }
        if !rect_contains(console_outer, mouse.column, mouse.row) {
            return InputResult::Ignored;
        }
        let changed = match pane {
            SelectedPane::Terminal(view) => view
                .with(|session| {
                    if mouse_starts_console_focus(mouse.kind, self.console.view().mode) {
                        self.console.focus_console(Some(session));
                    }
                    (0..repeats).fold(false, |changed, _| {
                        self.console
                            .handle_mouse(mouse, console_inner, child_tracks_mouse, session)
                            || changed
                    })
                })
                .unwrap_or(false),
            SelectedPane::Logs(retained) => {
                if mouse_starts_console_focus(mouse.kind, self.console.view().mode) {
                    self.console.focus_console(None);
                }
                self.console.handle_read_only_mouse(
                    mouse,
                    console_inner,
                    repeats,
                    &mut self.logs[self.selected],
                    retained,
                ) || mouse_changes_focus(mouse.kind)
            }
        };
        mouse_result(changed)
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
mod tests {
    use crossterm::event::{KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;
    use crate::supervisor::{
        DesiredState, Lifecycle, ListeningPortsMetadata, ProcessId, RestartBudgetStatus,
    };

    fn process(name: &str, kind: crate::model::ProcessKind, process_id: u32) -> ProcessSnapshot {
        ProcessSnapshot {
            process_id: ProcessId::new(process_id),
            name: name.to_string(),
            group: None,
            kind,
            enabled: true,
            autostart: true,
            input_focused: false,
            desired: DesiredState::Running,
            lifecycle: Lifecycle::Running,
            terminal_mode: crate::model::TerminalMode::Pipe,
            current_run: Some(1),
            current_profile: None,
            next_profile: None,
            root_pid: None,
            run_started_at_ms: Some(0),
            failure: None,
            metrics: None,
            listening_ports: None,
            blocked_reason: None,
            readiness: None,
            liveness: None,
            restart_backoff: None,
            automatic_restart_budget: RestartBudgetStatus {
                automatic_retries_used: 0,
                max_restarts: 5,
                exhausted: false,
            },
            recent_runs: Vec::new(),
        }
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn left_click(column: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn selection_and_lifecycle_commands_cross_one_state_seam() {
        let snapshot = ProjectSnapshot {
            base_profile_name: "base".to_string(),
            selected_profile: None,
            available_profiles: Vec::new(),
            processes: vec![
                process("api", crate::model::ProcessKind::Service, 0),
                process("setup", crate::model::ProcessKind::OneShot, 1),
            ],
            now_ms: 0,
            shutdown: None,
        };
        let output = crate::output::OutputViews::new(2);
        let first = output.for_process(0).unwrap().snapshot();
        let second = output.for_process(1).unwrap().snapshot();
        let mut interaction = ProjectInteraction::default();
        interaction.update_project(&snapshot);

        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('j')),
                1,
                &SelectedPane::Logs(&first),
                &snapshot.processes[0],
                &first,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        let update = interaction.update_project(&snapshot);
        assert!(update.changed);
        assert_eq!(interaction.selected(), 1);

        interaction.route_input(
            key(KeyCode::Char('r')),
            1,
            &SelectedPane::Logs(&second),
            &snapshot.processes[1],
            &second,
            Rect::new(0, 0, 80, 20),
        );
        let update = interaction.update_project(&snapshot);
        assert_eq!(update.commands, vec![Command::Rerun("setup".to_string())]);
    }

    #[test]
    fn visible_lifecycle_action_uses_the_existing_process_command_path() {
        let snapshot = ProjectSnapshot {
            base_profile_name: "base".to_string(),
            selected_profile: None,
            available_profiles: Vec::new(),
            processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
            now_ms: 0,
            shutdown: None,
        };
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction::default();
        interaction.update_project(&snapshot);

        assert_eq!(
            interaction.route_visible_action(
                VisibleAction::LifecycleStop,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert_eq!(
            interaction.update_project(&snapshot).commands,
            vec![Command::Stop("api".to_string())]
        );
    }

    #[test]
    fn clicking_a_rendered_port_requests_its_local_url() {
        let mut web = process("web", crate::model::ProcessKind::Service, 0);
        web.listening_ports = Some(ListeningPortsMetadata {
            ports: vec![5173, 8080],
            omitted: 0,
            best_effort: false,
        });
        let snapshot = ProjectSnapshot {
            base_profile_name: "base".to_string(),
            selected_profile: None,
            available_profiles: Vec::new(),
            processes: vec![web],
            now_ms: 0,
            shutdown: None,
        };
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction::default();
        interaction.update_project(&snapshot);
        let (list, _, _) = project_layout(Rect::new(0, 0, 80, 24), 1);
        let port_column = (list.x..list.right())
            .find(|column| {
                process_port_at(
                    list,
                    *column,
                    2,
                    &interaction.ports_by_process,
                    &interaction.process_list,
                    interaction.profiles_visible,
                    interaction.process_table.offset(),
                ) == Some(5173)
            })
            .expect("the port has a clickable cell");

        assert_eq!(
            interaction.route_input(
                left_click(port_column, 2),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::OpenPort(5173)
        );
    }

    #[test]
    fn profile_keys_queue_global_selection_and_pending_apply_commands() {
        let mut snapshot = ProjectSnapshot {
            base_profile_name: "base".to_string(),
            selected_profile: None,
            available_profiles: vec!["cloud-dev".to_string(), "local".to_string()],
            processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
            now_ms: 0,
            shutdown: None,
        };
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction::default();
        interaction.update_project(&snapshot);

        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('p')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert!(interaction.profile_menu.is_open());
        for code in [
            KeyCode::Char('j'),
            KeyCode::Char('k'),
            KeyCode::Down,
            KeyCode::Up,
            KeyCode::Down,
        ] {
            assert_eq!(
                interaction.route_input(
                    key(code),
                    1,
                    &pane,
                    &snapshot.processes[0],
                    &retained,
                    Rect::new(0, 0, 80, 20),
                ),
                InputResult::Changed
            );
        }
        assert_eq!(
            interaction.route_input(
                key(KeyCode::Enter),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert!(!interaction.profile_menu.is_open());
        assert_eq!(
            interaction.update_project(&snapshot).commands,
            vec![Command::SelectProjectProfile(Some("cloud-dev".to_string()))]
        );

        snapshot.processes[0].current_run = Some(1);
        snapshot.processes[0].current_profile = Some("local".to_string());
        snapshot.processes[0].next_profile = Some("cloud-dev".to_string());
        interaction.update_project(&snapshot);
        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('R')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert_eq!(
            interaction.update_project(&snapshot).commands,
            vec![Command::RestartProfiledAutostart]
        );
    }

    #[test]
    fn escape_closes_profile_menu_without_queueing_a_command() {
        let snapshot = ProjectSnapshot {
            base_profile_name: "base".to_string(),
            selected_profile: None,
            available_profiles: vec!["cloud-dev".to_string()],
            processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
            now_ms: 0,
            shutdown: None,
        };
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction::default();
        interaction.update_project(&snapshot);

        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('p')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('s')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Ignored
        );
        assert!(interaction.profile_menu.is_open());
        assert!(interaction.update_project(&snapshot).commands.is_empty());

        assert_eq!(
            interaction.route_input(
                key(KeyCode::Esc),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert!(!interaction.profile_menu.is_open());
        assert!(interaction.update_project(&snapshot).commands.is_empty());
    }

    #[test]
    fn profile_mouse_trigger_and_option_selection_are_routed_before_the_process_list() {
        let snapshot = ProjectSnapshot {
            base_profile_name: "base".to_string(),
            selected_profile: None,
            available_profiles: vec!["cloud-dev".to_string()],
            processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
            now_ms: 0,
            shutdown: None,
        };
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction::default();
        interaction.update_project(&snapshot);
        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('p')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );

        let rows = [crate::tui::ProcessRowView {
            name: "api".to_string(),
            status: "Ready".to_string(),
            lifecycle_tone: crate::tui::LifecycleTone::Success,
            profile: None,
            cpu: None,
            memory: None,
            ports: None,
            selected: true,
        }];
        let process_list = [crate::tui::ProcessListRow::Process(0)];
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let render = |terminal: &mut Terminal<TestBackend>,
                      interaction: &mut ProjectInteraction| {
            let (table_state, profile_menu, _) = interaction.render_state();
            terminal
                .draw(|frame| {
                    crate::tui::render_project(
                        frame,
                        &rows,
                        &process_list,
                        table_state,
                        None,
                        None,
                        ConsoleViewState {
                            profile_menu_open: true,
                            ..ConsoleViewState::default()
                        },
                        "Processes · Profile: base ▾",
                        "",
                        profile_menu,
                    );
                })
                .unwrap();
        };
        // Store the wrapper geometry during a real frame render.
        let (state, profile_menu, _) = interaction.render_state();
        terminal
            .draw(|frame| {
                crate::tui::render_project(
                    frame,
                    &rows,
                    &process_list,
                    state,
                    None,
                    None,
                    ConsoleViewState {
                        profile_menu_open: true,
                        ..ConsoleViewState::default()
                    },
                    "Processes · Profile: base ▾",
                    "",
                    profile_menu,
                );
            })
            .unwrap();
        assert_eq!(
            interaction.route_input(
                left_click(15, 0),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert!(!interaction.profile_menu.is_open());

        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('p')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        render(&mut terminal, &mut interaction);
        let option_row = (1..24)
            .find(|row| {
                (0..80)
                    .map(|column| terminal.backend().buffer()[(column, *row)].symbol())
                    .collect::<String>()
                    .contains("cloud-dev")
            })
            .expect("the named profile is rendered in the dropdown");
        assert_eq!(
            interaction.route_input(
                left_click(15, option_row),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert!(!interaction.profile_menu.is_open());
        assert_eq!(
            interaction.update_project(&snapshot).commands,
            vec![Command::SelectProjectProfile(Some("cloud-dev".to_string()))]
        );
    }

    #[test]
    fn start_anyway_is_available_only_for_the_selected_waiting_process() {
        let mut snapshot = ProjectSnapshot {
            base_profile_name: "base".to_string(),
            selected_profile: None,
            available_profiles: Vec::new(),
            processes: vec![process("api", crate::model::ProcessKind::Service, 0)],
            now_ms: 0,
            shutdown: None,
        };
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction::default();
        interaction.update_project(&snapshot);

        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('S')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Ignored
        );

        snapshot.processes[0].lifecycle = Lifecycle::Waiting;
        snapshot.processes[0].blocked_reason = Some("db: ready".to_string());
        interaction.update_project(&snapshot);
        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('S')),
                1,
                &pane,
                &snapshot.processes[0],
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert_eq!(
            interaction.update_project(&snapshot).commands,
            vec![Command::StartAnyway("api".to_string())]
        );
    }

    #[test]
    fn retained_logs_are_labeled_as_logs_when_a_terminal_is_not_available() {
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction {
            logs: vec![ProcessLogs::default()],
            ..Default::default()
        };

        interaction.update_pane(&pane);
        let frame = interaction.frame(&pane, &retained, 20);

        assert_eq!(frame.view.pane, ConsolePaneKind::Pipe);
    }

    #[test]
    fn a_console_tab_click_shows_that_view_and_focuses_it_from_any_focus() {
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let mut pty = process("api", crate::model::ProcessKind::Service, 0);
        pty.terminal_mode = crate::model::TerminalMode::Pty;
        for start_in_console in [false, true] {
            let mut interaction = ProjectInteraction {
                logs: vec![ProcessLogs::default()],
                ..Default::default()
            };
            interaction.logs[0].toggle_representation();
            if start_in_console {
                interaction.console.focus_console(None);
            }

            assert_eq!(
                interaction.route_visible_action(
                    VisibleAction::SwitchView,
                    &SelectedPane::Logs(&retained),
                    &pty,
                    &retained,
                    Rect::new(0, 0, 80, 20),
                ),
                InputResult::Changed
            );
            assert_eq!(
                interaction.logs[0].representation(true),
                OutputRepresentation::Terminal
            );
            assert_eq!(
                interaction.console.view().mode,
                crate::tui::ConsoleViewMode::Console,
                "start_in_console={start_in_console}"
            );
        }
    }

    #[test]
    fn cancel_search_returns_to_the_pty_that_opened_it() {
        let output = crate::output::OutputViews::new(1);
        let retained = output.for_process(0).unwrap().snapshot();
        let mut interaction = ProjectInteraction {
            logs: vec![ProcessLogs::default()],
            ..Default::default()
        };

        interaction.logs[0].handle_key(
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
            true,
            true,
            &retained,
            20,
        );
        assert_eq!(
            interaction.logs[0].representation(true),
            OutputRepresentation::Logs
        );

        interaction.logs[0].handle_key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            true,
            true,
            &retained,
            20,
        );
        assert_eq!(
            interaction.logs[0].representation(true),
            OutputRepresentation::Terminal
        );
    }

    #[test]
    fn pty_logs_fallback_routes_copy_to_the_logs_handler() {
        let output = crate::output::OutputViews::new(1);
        output.for_process(0).unwrap().append_at(
            1,
            crate::runtime::OutputStream::Stdout,
            0,
            b"quadrant log\n",
        );
        let retained = output.for_process(0).unwrap().snapshot();
        let mut process = process("api", crate::model::ProcessKind::Service, 0);
        process.terminal_mode = crate::model::TerminalMode::Pty;
        process.current_run = None;
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction {
            logs: vec![ProcessLogs::default()],
            ..Default::default()
        };
        interaction.console.focus_console(None);

        assert_eq!(
            interaction.route_input(
                key(KeyCode::Char('c')),
                1,
                &pane,
                &process,
                &retained,
                Rect::new(0, 0, 80, 20),
            ),
            InputResult::Changed
        );
        assert_ne!(
            interaction.console.view().warning,
            Some(ConsoleWarning::LogsCommandOnly),
            "copying visible PTY Logs must not be routed as child input"
        );
    }

    #[test]
    fn logs_frame_reports_the_current_follow_state() {
        let output = crate::output::OutputViews::new(1);
        output.for_process(0).unwrap().append_at(
            1,
            crate::runtime::OutputStream::Stdout,
            0,
            (0..30)
                .map(|line| format!("line-{line}\n"))
                .collect::<String>()
                .as_bytes(),
        );
        let retained = output.for_process(0).unwrap().snapshot();
        let pane = SelectedPane::Logs(&retained);
        let mut interaction = ProjectInteraction {
            logs: vec![ProcessLogs::default()],
            ..Default::default()
        };

        interaction.logs[0].scroll_page(20, -1);
        assert!(!interaction.frame(&pane, &retained, 20).view.following);

        interaction.logs[0].scroll_page(20, 1);
        assert!(interaction.frame(&pane, &retained, 20).view.following);
    }
}
