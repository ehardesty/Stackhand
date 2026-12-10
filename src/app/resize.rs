use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::geometry::TerminalGeometry;
use crate::runtime::ProcessId;

use super::{EVENT_POLL_INTERVAL, RESIZE_SETTLE_INTERVAL};

#[derive(Default)]
pub(super) struct PendingResize {
    latest: Option<(TerminalGeometry, Instant)>,
}

impl PendingResize {
    pub(super) fn update(&mut self, geometry: TerminalGeometry, now: Instant) {
        self.latest = Some((geometry, now + RESIZE_SETTLE_INTERVAL));
    }

    pub(super) fn take_ready(&mut self, now: Instant) -> Option<TerminalGeometry> {
        let (geometry, ready_at) = self.latest?;
        if now < ready_at {
            return None;
        }
        self.latest = None;
        Some(geometry)
    }

    pub(super) fn poll_interval(&self, now: Instant) -> Duration {
        self.latest
            .map(|(_, ready_at)| ready_at.saturating_duration_since(now))
            .unwrap_or(EVENT_POLL_INTERVAL)
            .min(EVENT_POLL_INTERVAL)
    }
}

/// The settled console geometry and the Terminals that already have it.
///
/// Only the visible Terminal is resized. A Terminal that was hidden, shown as
/// Logs, or started by a new Run receives the settled size when it becomes
/// visible, so a layout change never leaves a visible child at a stale size.
#[derive(Default)]
pub(super) struct ConsoleSizing {
    settled: Option<TerminalGeometry>,
    /// The latest sized Run of each Process.
    applied: HashMap<ProcessId, u64>,
}

impl ConsoleSizing {
    /// Record a settled size. Every Terminal then needs the new size.
    pub(super) fn settle(&mut self, geometry: TerminalGeometry) -> bool {
        if self.settled == Some(geometry) {
            return false;
        }
        self.settled = Some(geometry);
        self.applied.clear();
        true
    }

    /// Take the first rendered console size when no resize has settled yet.
    pub(super) fn settle_initial(&mut self, geometry: TerminalGeometry) -> bool {
        self.settled.is_none() && self.settle(geometry)
    }

    /// The size the visible Terminal of this Run still needs, once per
    /// Terminal and settled size.
    pub(super) fn pending_for(
        &mut self,
        process_id: ProcessId,
        run_id: u64,
    ) -> Option<TerminalGeometry> {
        let geometry = self.settled?;
        (self.applied.insert(process_id, run_id) != Some(run_id)).then_some(geometry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_terminal_receives_the_settled_size_once_when_it_becomes_visible() {
        let first = ProcessId::new(1);
        let second = ProcessId::new(2);
        let wide = TerminalGeometry::new(160, 23).unwrap();
        let stacked = TerminalGeometry::new(98, 14).unwrap();
        let mut sizing = ConsoleSizing::default();

        assert_eq!(sizing.pending_for(first, 1), None);
        assert!(sizing.settle_initial(stacked));
        assert_eq!(sizing.pending_for(first, 1), Some(stacked));
        assert_eq!(sizing.pending_for(first, 1), None);

        // A layout change reaches the visible Terminal now, and a hidden
        // Terminal or a restarted Run when it is shown.
        assert!(sizing.settle(wide));
        assert!(!sizing.settle_initial(stacked));
        assert_eq!(sizing.pending_for(first, 1), Some(wide));
        assert_eq!(sizing.pending_for(second, 1), Some(wide));
        assert_eq!(sizing.pending_for(first, 1), None);
        assert_eq!(sizing.pending_for(first, 2), Some(wide));
    }
}
