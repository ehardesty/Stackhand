//! CLI reads share the TUI's immutable segments, line parser and filter.
//! A partial line retains its sequence when it grows or becomes complete.
use super::*;
use crate::control::Logs;
use crate::supervisor::ProjectSnapshot;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BinaryHeap};
use std::hash::{Hash, Hasher};

const PAGE_BYTES: usize = 512 * 1024;
const PAGE_RECORDS: usize = 1000;

impl ProcessOutput {
    pub(crate) fn cli_marker(&self, run: Option<u64>, label: String) {
        let mut project = self.project.lock();
        let sequence = project.next_sequence;
        project.next_sequence += 1;
        // An external request can arrive in the middle of a line. Unlike a
        // Run boundary, it must neither flush that line nor reset its parser.
        project.push(
            self.process,
            RetainedChunk::Marker {
                kind: MarkerKind::Cli,
                run_id: run.unwrap_or(0),
                label,
                sequence,
                observed_at_ms: observation_millis(),
            },
        );
        project.processes[self.process].generation += 1;
    }
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    session: String,
    scope: Option<u64>,
    next: u64,
    // sequence -> (Process index, observed byte length)
    partial: BTreeMap<u64, (usize, usize)>,
}
impl Cursor {
    fn encode(&self) -> Result<String, &'static str> {
        let token = URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).map_err(|_| "invalid_cursor")?);
        if token.len() > 48000 {
            return Err("cursor_limit");
        }
        Ok(token)
    }
    fn decode(token: &str) -> Result<Self, &'static str> {
        let data = URL_SAFE_NO_PAD
            .decode(token)
            .map_err(|_| "invalid_cursor")?;
        serde_json::from_slice(&data).map_err(|_| "invalid_cursor")
    }
}

struct Source {
    index: usize,
    chunks: RetainedChunks,
    partial: Vec<(RetainedChunk, usize)>,
    evicted: Option<u64>,
    run: Option<u64>,
}

impl Source {
    fn size(&self, seq: u64) -> Option<usize> {
        self.partial
            .iter()
            .find(|(c, _)| sequence(c) == seq)
            .map(|(_, len)| *len)
    }
}

impl OutputViews {
    pub(crate) fn query(
        &self,
        session: &str,
        snapshot: &ProjectSnapshot,
        indices: &[usize],
        options: &Logs,
    ) -> Result<Value, &'static str> {
        let mut hash = std::hash::DefaultHasher::new();
        (indices, &options.filter, &options.run).hash(&mut hash);
        let scope = hash.finish();
        let mut prior = options.after.as_deref().map(Cursor::decode).transpose()?;
        if let Some(ref c) = prior {
            if c.session != session {
                return Err("wrong_session");
            }
            if c.scope.is_some_and(|s| s != scope) {
                return Err("query_changed");
            }
        }
        let since = options
            .since
            .map(|d| observation_millis().saturating_sub(d.as_millis() as u64))
            .unwrap_or(0);
        let mut unavailable = Vec::new();
        let mut expired = Vec::new();
        let mut gaps = Vec::new();
        let mut sources = Vec::new();
        let mut cursor;
        {
            let project = self.project.lock();
            cursor = Cursor {
                session: session.into(),
                scope: (!options.cursor).then_some(scope),
                next: project.next_sequence,
                partial: BTreeMap::new(),
            };
            if prior.as_ref().is_some_and(|c| c.next > cursor.next) {
                return Err("invalid_cursor");
            }
            for &index in indices {
                let h = &project.processes[index];
                let p = &snapshot.processes[index];
                let latest = p
                    .current_run
                    .or_else(|| p.recent_runs.first().map(|r| r.run_id))
                    .max(h.latest_run);
                let run = match options.run.as_deref() {
                    None => None,
                    Some("latest") => latest,
                    Some("previous") => latest.and_then(|n| n.checked_sub(1)).filter(|&n| n > 0),
                    Some(s) => s.parse::<u64>().ok().filter(|n| Some(*n) <= latest),
                };
                if options.run.is_some() && run.is_none() {
                    unavailable.push(&p.name);
                }
                if prior.is_none()
                    && h.evicted.sequence.is_some()
                    && h.evicted.observed_ms >= since
                    && (options.run.is_none() || run.is_some_and(|id| id <= h.evicted.run))
                {
                    expired.push(&p.name);
                }
                let mut partial = Vec::new();
                for line in h.pending.iter().flatten() {
                    if prior.is_none() {
                        cursor
                            .partial
                            .insert(line.sequence, (index, line.bytes.len()));
                    }
                    if !options.cursor {
                        partial.push((pending_chunk(line), line.bytes.len()));
                    }
                }
                if !options.cursor {
                    sources.push(Source {
                        index,
                        chunks: h.chunks.clone(),
                        partial,
                        evicted: h.evicted.sequence,
                        run,
                    });
                }
            }
        }
        if options.cursor {
            return Ok(json!({"cursor":cursor.encode()?}));
        }
        let end = cursor.next;
        let incremental = prior.is_some();
        if let Some(ref mut c) = prior {
            c.partial
                .retain(|_, (i, _)| indices.binary_search(i).is_ok());
            cursor.partial = c.partial.clone();
            cursor.next = c.next;
        }
        for s in &mut sources {
            s.partial.sort_by_key(|(chunk, _)| sequence(chunk));
            if let Some(ref c) = prior {
                let mut gap = s.evicted.is_some_and(|seq| seq >= c.next);
                for (&seq, &(i, _)) in &c.partial {
                    if i == s.index
                        && s.size(seq).is_none()
                        && s.chunks.position((seq, 0)).is_none()
                    {
                        gap = true;
                        cursor.partial.remove(&seq);
                    }
                }
                if gap {
                    gaps.push(&snapshot.processes[s.index].name);
                }
            }
        }
        let filter = options.filter.as_deref().and_then(LineFilter::parse);
        let mut records = Vec::new();
        let mut bytes = 0;
        let mut truncated = false;
        let limit = if incremental {
            PAGE_RECORDS
        } else {
            options.tail.unwrap_or(100)
        };
        // Seek directly to the new range. An old unfinished line must not
        // force every quiet follow request to walk the entire history.
        // Pending lines merge separately so readers never copy or charge
        // another segment to the shared retention budget.
        let mut streams = Vec::new();
        for (index, s) in sources.iter().enumerate() {
            let start = prior.as_ref().map_or(0, |c| c.next);
            let segments = &s.chunks.segments;
            let from =
                segments.partition_point(|seg| sequence(seg.records.last().unwrap()) < start);
            let committed = segments.range(from..).flat_map(|seg| seg.records.iter());
            let partial = s.partial.iter().map(|(chunk, _)| chunk);
            let pair: [Box<dyn Iterator<Item = &RetainedChunk>>; 2] = if let Some(c) = &prior {
                let revisions = c.partial.iter().filter_map(|(&seq, &(i, _))| {
                    if i != s.index {
                        return None;
                    }
                    let line = s.chunks.position((seq, 0))?;
                    s.chunks.at_line(line).map(|(chunk, _)| chunk)
                });
                [
                    Box::new(
                        revisions.chain(committed.skip_while(move |chunk| sequence(chunk) < start)),
                    ),
                    Box::new(partial),
                ]
            } else {
                [Box::new(committed.rev()), Box::new(partial.rev())]
            };
            streams.extend(pair.into_iter().map(|it| (index, it.peekable())));
        }
        let key = |chunk: &RetainedChunk| {
            if incremental {
                !sequence(chunk)
            } else {
                sequence(chunk)
            }
        };
        let mut heap = BinaryHeap::new();
        for (i, (_, stream)) in streams.iter_mut().enumerate() {
            if let Some(chunk) = stream.peek() {
                heap.push((key(chunk), i));
            }
        }
        while let Some((_, i)) = heap.pop() {
            let (source, stream) = &mut streams[i];
            let chunk = stream.next().unwrap();
            if let Some(next) = stream.peek() {
                heap.push((key(next), i));
            }
            let s = &sources[*source];
            let seq = sequence(chunk);
            let partial = s.size(seq);
            let update = prior.as_ref().is_some_and(|c| seq < c.next);
            if update {
                let Some(&(_, len)) = prior.as_ref().unwrap().partial.get(&seq) else {
                    continue;
                };
                if partial == Some(len) {
                    continue;
                }
            }
            let observed = observed_at(chunk);
            if observed >= since
                && (options.run.is_none() || s.run == Some(chunk.run()))
                && !matches!(chunk,RetainedChunk::Data{text,..} if filter.as_ref().is_some_and(|f|!f.matches(text)))
            {
                let p = &snapshot.processes[s.index];
                let mut record = json!({"process":p.name,"sequence":seq,"timestamp_ms":observed,
                    "run":(chunk.run()!=0).then_some(chunk.run()),"partial":partial.is_some(),"update":update});
                match chunk {
                    RetainedChunk::Marker { kind, label, .. } => {
                        record["marker"] = json!(match kind {
                            MarkerKind::Start => "start",
                            MarkerKind::End => "end",
                            MarkerKind::FailedEnd => "failed_end",
                            MarkerKind::Hook => "hook",
                            MarkerKind::Cli => "cli",
                        });
                        record["text"] = json!(label);
                    }
                    RetainedChunk::Data {
                        stream,
                        text,
                        continued,
                        ..
                    } => {
                        record["stream"] = json!(match stream {
                            OutputStream::Combined => "combined",
                            OutputStream::Stdout => "stdout",
                            OutputStream::Stderr => "stderr",
                        });
                        record["text"] = json!(text.strip_suffix('\n').unwrap_or(text));
                        record["continued"] = json!(continued);
                    }
                }
                bytes += record.to_string().len() + 1;
                if bytes > PAGE_BYTES || records.len() >= limit {
                    truncated = true;
                    break;
                }
                records.push(record);
            }
            if incremental {
                cursor.next = cursor.next.max(seq + 1);
                if let Some(len) = partial {
                    cursor.partial.insert(seq, (s.index, len));
                } else {
                    cursor.partial.remove(&seq);
                }
            }
        }
        if !truncated {
            cursor.next = end;
        }
        if !incremental {
            records.reverse();
        }
        Ok(json!({
            "incremental": incremental, "records": records, "cursor": cursor.encode()?,
            "more": incremental && truncated, "truncated": truncated,
            "expired": expired, "gap": gaps, "unavailable": unavailable
        }))
    }
}
