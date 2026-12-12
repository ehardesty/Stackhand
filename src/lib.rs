mod app;
mod byte_budget;
mod config;
mod control;
pub use control::try_cli;
mod console;
mod fixtures;
mod geometry;
mod host;
mod ingest_fixture;
pub mod interaction_fixture;
mod lifecycle_fixture;
mod log_view;
pub mod model;
mod mouse_fixture;
mod output;
mod output_pressure;
pub mod output_settings;
mod pipe_scroll;
mod process_logs;
pub mod project_fixture;
pub mod prototype;
mod runtime;
mod scrollback_fixture;
pub mod smoke_fixture;
mod stress;
pub mod supervisor;
mod sync_fixture;
mod terminal;
mod terminal_control;
mod tui;
mod worker_handle;

pub use app::{
    SessionExit, run_discovered_project, run_discovered_project_with_profile, run_project,
    run_project_cli_session, run_project_session, run_project_with_profile, run_selected_project,
};
pub use config::{
    EffectiveProjectView, ProjectSelection, ResolutionSources, show_project, validate_project,
    validate_project_sources, validate_project_with_profile,
};
