use super::*;

impl ProjectInteraction {
    pub(super) fn route_mouse(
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
        let (list, console_outer, _) =
            crate::tui::layout_for(screen, self.process_list_row_count(), self.zoomed());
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

        if self.profile_menu_available && !self.zoomed() && !self.combined() {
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
