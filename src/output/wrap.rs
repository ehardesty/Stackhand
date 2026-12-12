//! Soft wrapping is a display projection. Only cache row counts per immutable
//! segment. Format text and compute byte ranges only for the requested window.
use super::{
    FilteredOutput, LogLines, LogMatch, retained_size,
    segments::{Segment, line_count},
};
use crate::tui::PipeLine;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use unicode_width::UnicodeWidthChar;

type Source = (u64, usize);
// Production records are split at 16 KiB. Reserve space for the timestamp,
// stream and Process name even in a one-column viewport.
const STRIDE: usize = 1 << 24;

#[derive(Clone, Debug, Default)]
pub(crate) struct Wrap {
    width: usize,
    hidden: bool,
    entries: HashMap<usize, (Weak<Segment>, Arc<[usize]>)>,
    groups: Vec<Group>,
    total: usize,
    pending: bool,
}

#[derive(Clone, Debug)]
struct Group {
    logical: usize,
    row: usize,
    ends: Arc<[usize]>,
}

fn breaks(text: &str, width: usize) -> impl Iterator<Item = usize> + '_ {
    let mut cells = 0;
    text.char_indices().filter_map(move |(byte, c)| {
        let n = c.width().unwrap_or(0);
        let split = cells > 0 && n > 0 && cells + n > width;
        cells = if split { n } else { cells + n };
        split.then_some(byte)
    })
}
impl Wrap {
    pub fn needs_update(&self, base: FilteredOutput<'_>) -> bool {
        self.pending || (self.width > 0 && self.hidden != base.output.chunks.hide_time)
    }
    pub fn width(&self) -> usize {
        self.width
    }
    pub fn resize(&mut self, width: usize) {
        *self = Self {
            width,
            ..Self::default()
        };
    }
    pub fn raw(&self, (seq, line): Source) -> Source {
        (seq, if self.width == 0 { line } else { line / STRIDE })
    }
    pub fn first(&self, (seq, line): Source) -> Source {
        (seq, if self.width == 0 { line } else { line * STRIDE })
    }
    pub fn update(&mut self, base: FilteredOutput<'_>) -> bool {
        if self.width == 0 {
            return false;
        }
        let output = base.output;
        if self.hidden != output.chunks.hide_time {
            self.resize(self.width);
            self.hidden = output.chunks.hide_time;
        }
        let mut work = 0;
        let previous = self.pending;
        self.pending = false;
        self.groups.clear();
        let mut logical = base.total_lines();
        let mut rows = 0;
        let starts: Vec<_> = output.chunks.segment_line_starts().collect();
        for (start, segment) in starts.into_iter().rev() {
            let shown = if let Some(filter) = base.filtered {
                let Some(lines) = filter.offsets(start) else {
                    continue;
                };
                if lines.is_empty() {
                    continue;
                }
                Some(lines)
            } else {
                None
            };
            let id = Arc::as_ptr(segment) as usize;
            let counts = if let Some((_, counts)) = self.entries.get(&id) {
                counts.clone()
            } else if work >= 512 * 1024 {
                self.pending = true;
                (1..=segment.records.iter().map(line_count).sum()).collect()
            } else {
                let mut counts = Vec::new();
                for record in &segment.records {
                    work += retained_size(record);
                    for i in 0..line_count(record) {
                        let n = output
                            .format_record(record, i)
                            .map_or(1, |l| 1 + breaks(&l.text, self.width).count());
                        counts.push(n + counts.last().copied().unwrap_or_default());
                    }
                }
                let counts: Arc<[usize]> = counts.into();
                self.entries
                    .insert(id, (Arc::downgrade(segment), counts.clone()));
                counts
            };
            let ends: Arc<[usize]> = if let Some(lines) = shown {
                let mut sum = 0;
                lines
                    .iter()
                    .map(|&line| {
                        let i = line as usize;
                        sum += counts[i] - i.checked_sub(1).map_or(0, |prev| counts[prev]);
                        sum
                    })
                    .collect()
            } else {
                counts
            };
            let sum = ends.last().copied().unwrap_or_default();
            logical -= ends.len();
            rows += sum;
            self.groups.push(Group {
                logical,
                row: rows,
                ends,
            });
        }
        self.entries.retain(|_, (weak, _)| weak.strong_count() > 0);
        self.total = rows + usize::from(output.truncated);
        self.groups.reverse();
        for group in &mut self.groups {
            group.row = self.total - group.row;
        }
        self.pending || previous
    }
    fn locate(&self, row: usize) -> (usize, usize) {
        let Some(i) = self.groups.partition_point(|g| g.row <= row).checked_sub(1) else {
            return (row, 0);
        };
        let g = &self.groups[i];
        let offset = row - g.row;
        let index = g.ends.partition_point(|&n| n <= offset);
        (
            g.logical + index,
            offset - index.checked_sub(1).map_or(0, |i| g.ends[i]),
        )
    }
    fn start(&self, line: usize) -> Option<(usize, usize)> {
        let i = self
            .groups
            .partition_point(|g| g.logical <= line)
            .checked_sub(1)?;
        let g = &self.groups[i];
        let index = line - g.logical;
        let before = index.checked_sub(1).map_or(0, |i| g.ends[i]);
        Some((g.row + before, g.ends.get(index)? - before))
    }
    pub fn shown<'a>(&'a self, base: FilteredOutput<'a>) -> Rows<'a> {
        Rows { wrap: self, base }
    }
    pub fn target(&self, base: FilteredOutput<'_>, m: LogMatch) -> Source {
        let raw = (m.sequence, m.line);
        let mut source = self.first(raw);
        if self.width != 0
            && let Some((i, _)) = base.display_position(Some(raw))
            && let Some((_, count)) = self.start(i)
            && count > 1
            && let Some(l) = base.display_range(i, i + 1).first()
        {
            source.1 += breaks(&l.text, self.width)
                .take_while(|&b| b <= l.content_offset + m.start)
                .count();
        }
        source
    }
    pub fn decorate(
        &self,
        base: FilteredOutput<'_>,
        lines: &mut [PipeLine],
        found: Option<LogMatch>,
    ) {
        let match_line = found.and_then(|m| {
            let i = base.display_position(Some((m.sequence, m.line)))?.0;
            let l = base.display_range(i, i + 1).pop()?;
            let mut starts = vec![0];
            if self.width > 0 {
                starts.extend(breaks(&l.text, self.width));
            }
            Some((m, starts, l.content_offset))
        });
        for line in lines {
            let Some(s) = line.source else { continue };
            let raw = self.raw(s);
            line.source = Some(raw);
            if let Some((m, starts, prefix)) = &match_line
                && raw == (m.sequence, m.line)
                && let Some(&offset) = starts.get(s.1 - self.first(raw).1)
            {
                let start = (prefix + m.start).saturating_sub(offset);
                let end = (prefix + m.end).saturating_sub(offset).min(line.text.len());
                if start < end {
                    line.highlight = Some((start, end));
                }
            }
        }
    }
}

pub(crate) struct Rows<'a> {
    wrap: &'a Wrap,
    base: FilteredOutput<'a>,
}
impl LogLines for Rows<'_> {
    fn total_lines(&self) -> usize {
        if self.wrap.width == 0 {
            self.base.total_lines()
        } else {
            self.wrap.total
        }
    }
    fn truncated(&self) -> bool {
        self.base.truncated()
    }
    fn same_line(&self, a: Source, b: Source) -> bool {
        self.wrap.raw(a) == self.wrap.raw(b)
    }
    fn display_position(&self, s: Option<Source>) -> Option<(usize, usize)> {
        if self.wrap.width == 0 {
            return self.base.display_position(s);
        }
        let Some(s) = s else {
            return Some((0, self.wrap.total));
        };
        let raw = self.wrap.raw(s);
        let (line, _) = self.base.display_position(Some(raw))?;
        let (first, count) = self.wrap.start(line)?;
        let fragment = s.1 - self.wrap.first(raw).1;
        (fragment < count).then_some((first + fragment, self.wrap.total))
    }
    fn display_source_at(&self, row: usize) -> Option<Source> {
        if self.wrap.width == 0 {
            return self.base.display_source_at(row);
        }
        if row >= self.wrap.total {
            return None;
        }
        let (line, part) = self.wrap.locate(row);
        let mut s = self.wrap.first(self.base.display_source_at(line)?);
        s.1 += part;
        Some(s)
    }
    fn display_range(&self, start: usize, end: usize) -> Vec<PipeLine> {
        if self.wrap.width == 0 {
            return self.base.display_range(start, end);
        }
        let mut rows = Vec::new();
        let mut pos = start;
        while pos < end.min(self.wrap.total) {
            let (line, part) = self.wrap.locate(pos);
            let Some(mut l) = self.base.display_range(line, line + 1).pop() else {
                break;
            };
            let Some(raw) = l.source else {
                rows.push(l);
                pos += 1;
                continue;
            };
            let first = self.wrap.first(raw);
            let count = self.wrap.start(line).unwrap().1;
            if count == 1 {
                l.source = Some(first);
                rows.push(l);
                pos += 1;
                continue;
            }
            let before = pos;
            let mut from = 0;
            for (i, to) in breaks(&l.text, self.wrap.width)
                .chain([l.text.len()])
                .enumerate()
            {
                if i >= part {
                    rows.push(PipeLine {
                        source: Some((first.0, first.1 + i)),
                        text: l.text[from..to].to_owned(),
                        content_offset: l.content_offset.saturating_sub(from).min(to - from),
                        marker: l.marker,
                        error: l.error.as_ref().and_then(|range| {
                            let start = range.start.max(from);
                            let end = range.end.min(to);
                            (start < end).then(|| start - from..end - from)
                        }),
                        selection: None,
                        highlight: None,
                        bookmarked: false,
                        label: l
                            .label
                            .and_then(|(end, i)| (end > from).then(|| (end.min(to) - from, i))),
                    });
                    pos += 1;
                    if pos == end {
                        break;
                    }
                }
                from = to;
            }
            if pos == before {
                break;
            }
        }
        rows
    }
}
