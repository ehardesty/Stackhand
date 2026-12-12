// Systems without atomic SOCK_CLOEXEC must exclude managed spawns during
// the short socket creation / fcntl window. Spawns still run concurrently.
#[cfg(not(target_os = "linux"))]
pub(crate) static SPAWN_GUARD: parking_lot::RwLock<()> = parking_lot::RwLock::new(());

mod input_writer;
mod ladder;
mod log_matcher;
mod metrics;
mod outcome;
mod pipe;
mod port_discovery;
mod process_tree;
mod pty;
mod terminal_handle;
// The Run ownership seam is the product interface for Milestone 0B. Some of
// its public surface (resize, natural-exit waiting) is exercised through
// callers and tests rather than this crate's non-test code yet.
#[cfg(test)]
mod log_observer_tests;
#[cfg(test)]
mod metrics_tests;
#[cfg(test)]
mod pressure_tests;
#[allow(dead_code)]
mod run;
#[cfg(test)]
mod run_tests;
#[cfg(test)]
mod sampler_fixture;
#[cfg(test)]
mod shutdown_tests;
mod start;
#[cfg(test)]
pub(crate) use terminal_handle::handle_for_test;

pub(crate) use input_writer::{
    BoundedPtyWriter, PtyWriterEvent, PtyWriterOwner, spawn_bounded_pty_writer,
};
pub(crate) use log_matcher::{LiveLogMatcher, LogPattern};
pub(crate) use pty::{PtyIo, PtyProcess, PtyResizer, SpawnCommand};
// These re-exports form the public Run ownership seam; some are used only by
// callers outside this module tree today.
#[allow(unused_imports)]
pub use metrics::RunMetrics;
#[allow(unused_imports)]
pub use outcome::{ResizeRejected, RunExitDisposition, RunOutcome, ShutdownLadder, StageResult};
#[allow(unused_imports)]
pub use pipe::{
    OUTPUT_QUEUE_BYTES, OUTPUT_QUEUE_SLOTS, OutputStream, RunOutput, RunOutputReceiver,
    RunOutputSender, output_channel,
};
pub use port_discovery::DiscoveredPorts;
#[allow(unused_imports)]
pub use run::{
    InputRejected, OsPid, OwnedRun, ProcessId, RunEvent, RunEventKind, RunId, RunRuntime,
};
pub use start::{RunOutputObserver, RunStartRequest, RunTransport};
pub use terminal_handle::TerminalHandle;

/// Whether one Run's root child has exited but is not yet reaped. The
/// observation never reaps, so Process Group identity stays intact for the
/// Run's own bounded cleanup. Exposed for the Supervisor adapter's
/// natural-exit watchers; the type itself stays inside this module tree.
pub(crate) fn root_exit_pending(root_pid: OsPid) -> bool {
    process_tree::UnixProcessTree::root_exit_pending(root_pid.get())
}
