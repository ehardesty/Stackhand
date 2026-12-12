mod dialog;
pub(crate) use dialog::Dialog;
mod footer;
mod indicators;
pub(crate) use indicators::RowState;
mod layout;
mod mouse;
mod profile_menu;
mod restore;
mod theme;
mod view;

pub(crate) use footer::{VisibleAction, VisibleActionEvent, VisibleActions};
pub(crate) use layout::layout_for;
pub use layout::{pane_inner, project_console_geometry, project_layout};
pub use mouse::MouseRouter;
pub(crate) use profile_menu::{ProjectProfileMenu, ProjectProfileMenuAction};
pub(crate) use restore::{OuterTerminal, RenderPhase};
pub(crate) use theme::LifecycleTone;
#[cfg(test)]
pub(crate) use view::render_project;
pub(crate) use view::{ConsoleBody, ConsoleContent, render_project_with_search};
pub use view::{
    ConsolePaneKind, ConsoleScrollbar, ConsoleViewMode, ConsoleViewState, ConsoleWarning, PipeLine,
    PortListView, ProcessListRow, ProcessRowView, process_port_at, process_row_at,
};
