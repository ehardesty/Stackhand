//! Project sequence numbers are assigned when a line starts. Merge immutable
//! snapshots outside the ingestion lock, without changing searchable content.
use super::*;
use std::collections::BinaryHeap;
use unicode_width::UnicodeWidthStr;

// Each entry ends a consecutive group of records from the same Process.
// Store one label per group, even for a burst of thousands of lines.
pub(super) struct Labels(Vec<(u64, usize, Arc<str>)>);
impl Labels {
    pub(super) fn get(&self, sequence: u64) -> Option<(usize, &str)> {
        let i = self.0.partition_point(|(end, ..)| *end < sequence);
        self.0
            .get(i)
            .map(|(_, index, name)| (*index, name.as_ref()))
    }
}

#[derive(Default)]
pub(crate) struct ScopeCache {
    members: Vec<(usize, u64)>,
    current: bool,
    combined: bool,
    generation: u64,
    shown: RetainedOutput,
}
impl ScopeCache {
    pub fn snapshot(
        &mut self,
        outputs: &OutputViews,
        members: &[(usize, &str)],
        current: bool,
        combined: bool,
        hide_time: bool,
    ) -> &RetainedOutput {
        let changed = self.current != current
            || self.combined != combined
            || members.len() != self.members.len()
            || members
                .iter()
                .zip(&self.members)
                .any(|((i, _), (old, g))| i != old || outputs.handles[*i].generation() != *g);
        if changed {
            self.current = current;
            self.combined = combined;
            self.generation = self.generation.wrapping_add(1);
            self.members.clear();
            let mut snapshots = Vec::with_capacity(members.len());
            for &(i, name) in members {
                let mut snapshot = outputs.handles[i].snapshot();
                self.members.push((i, snapshot.generation));
                if current {
                    snapshot.chunks.retain_run(snapshot.latest_run);
                    if matches!(
                        snapshot.chunks.first(),
                        Some(RetainedChunk::Marker {
                            kind: MarkerKind::Start,
                            ..
                        })
                    ) {
                        snapshot.truncated = false;
                    }
                }
                snapshots.push((name, snapshot));
            }
            self.shown = if combined {
                merge(&snapshots, &self.shown)
            } else {
                snapshots.pop().expect("one selected Process").1
            };
            // A view change invalidates the filter and search, but returning
            // to a paused Process is not itself new output.
            self.shown.chunks.content_generation = Some(self.shown.generation);
            self.shown.generation = self.generation;
        }
        self.shown.chunks.hide_time = hide_time;
        &self.shown
    }
}

fn merge(inputs: &[(&str, RetainedOutput)], previous: &RetainedOutput) -> RetainedOutput {
    let mut labels = Vec::new();
    // Bound the padding, not the names. Distinct long Process names must
    // remain identifiable in copied and exported Logs.
    let width = inputs
        .iter()
        .map(|(name, _)| name.width())
        .max()
        .unwrap_or(0)
        .min(12);
    let prefixes = inputs
        .iter()
        .map(|(name, _)| {
            let padding = width.saturating_sub(name.width());
            Arc::<str>::from(format!("[{name}] {:padding$}", ""))
        })
        .collect::<Vec<_>>();
    let mut streams = inputs
        .iter()
        .map(|(_, s)| s.chunks.iter().rev().peekable())
        .collect::<Vec<_>>();
    let mut queue = BinaryHeap::new();
    for (i, it) in streams.iter_mut().enumerate() {
        if let Some(c) = it.peek() {
            queue.push((sequence(c), i));
        }
    }
    let mut records = Vec::new();
    let mut bytes = 0;
    let mut truncated = inputs.iter().any(|(_, s)| s.truncated);
    // A merged view has its own bounded working set. Raw histories retain
    // their individual budgets. Never hold another copy per hidden Process.
    'merge: while let Some((end, i)) = queue.pop() {
        // Drain a whole burst before returning to the heap. Include the
        // next Process only once its sequence is newer than this stream.
        let other = queue.peek().map(|&(seq, _)| seq);
        let stream = &mut streams[i];
        let mut first = true;
        while let Some(c) = stream.next() {
            bytes += retained_size(c);
            if bytes > 4 * 1024 * 1024 || records.len() >= 16384 {
                truncated = true;
                break 'merge;
            }
            if first {
                labels.push((end, i, prefixes[i].clone()));
                first = false;
            }
            records.push(c);
            if let (Some(next), Some(other)) = (stream.peek(), other)
                && sequence(next) < other
            {
                queue.push((sequence(next), i));
                break;
            }
        }
    }
    labels.reverse();
    records.reverse();
    let mut chunks = RetainedChunks::merged(&records, &previous.chunks);
    chunks.labels = Some(Arc::new(Labels(labels)));
    RetainedOutput {
        chunks,
        truncated,
        generation: inputs
            .iter()
            .fold(0u64, |sum, (_, s)| sum.wrapping_add(s.generation)),
        ..Default::default()
    }
}

impl RetainedChunk {
    pub(crate) fn run(&self) -> u64 {
        match self {
            Self::Marker { run_id, .. } | Self::Data { run_id, .. } => *run_id,
        }
    }
}
impl ProcessOutput {
    fn generation(&self) -> u64 {
        self.project.lock().processes[self.process].generation
    }
}

impl OutputViews {
    pub(crate) fn prune(&self, marks: &mut std::collections::BTreeSet<(u64, usize)>) {
        let project = self.handles[0].project.lock();
        marks.retain(|&source| {
            project.processes.iter().any(|p| {
                p.chunks.position(source).is_some()
                    || p.pending
                        .iter()
                        .flatten()
                        .any(|line| line.sequence == source.0)
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn combined_orders_by_project_sequence_and_scopes_runs_independently() {
        let outputs = OutputViews::new(2);
        let a = &outputs.handles[0];
        let b = &outputs.handles[1];
        a.mark_run(1);
        a.append(1, OutputStream::Stdout, b"old\n");
        b.mark_run(1);
        b.append(1, OutputStream::Stdout, b"alpha");
        a.mark_run(2);
        a.append(2, OutputStream::Stdout, b"beta\n");
        b.append(1, OutputStream::Stdout, b" joined\n");
        let mut cache = ScopeCache::default();
        let members = [(0, "api"), (1, "worker")];
        let shown = cache.snapshot(&outputs, &members, true, true, true);
        let rows = shown.display_lines(10);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].text, "[worker] out: alpha joined");
        assert_eq!(rows[3].text, "[api]    out: beta");
        assert_eq!(rows[1].content_offset, rows[3].content_offset);
        assert!(shown.search("worker").matches.is_empty());
        let m = shown.search("joined").matches[0];
        assert_eq!(rows[1].source, Some((m.sequence, m.line)));
        assert_eq!(&rows[1].text[rows[1].content_offset + m.start..], "joined");
        let all = cache.snapshot(&outputs, &members, false, true, false);
        assert_eq!(all.search("old").matches.len(), 1);
    }
}
