//! Cursor lookups without reordering the analysis records.

use lsp_types::{Position, Range};
use php_ast::Span;
use std::sync::Arc;

use super::FileAnalysis;

#[derive(Clone, Default)]
pub(crate) struct SourcePositions {
    pub(crate) decls: SpanIndex,
    pub(crate) names: SpanIndex,
    pub(crate) members: SpanIndex,
    pub(crate) calls: SpanIndex,
    pub(crate) vars: SpanIndex,
}

impl SourcePositions {
    pub(super) fn new(analysis: &FileAnalysis) -> Self {
        Self {
            decls: SpanIndex::new(&analysis.decls, |decl| decl.name_span),
            names: SpanIndex::new(&analysis.name_refs, |reference| reference.name.span),
            members: SpanIndex::new(&analysis.member_refs, |reference| reference.span),
            calls: SpanIndex::new(&analysis.calls, |call| call.span),
            vars: SpanIndex::new(&analysis.vars, |var| var.span),
        }
    }
}

#[derive(Clone, Copy)]
struct Entry<P> {
    ordinal: u32,
    max_end: P,
}

#[derive(Clone)]
struct OverlapIndex<P>(Arc<Vec<Entry<P>>>);

impl<P: Copy + Ord + Default> OverlapIndex<P> {
    fn new(len: usize, bounds: impl Fn(usize) -> (P, P)) -> Self {
        let mut entries: Vec<_> = (0..len)
            .map(|ordinal| Entry {
                ordinal: ordinal as u32,
                max_end: P::default(),
            })
            .collect();
        entries.sort_unstable_by_key(|entry| (bounds(entry.ordinal as usize).0, entry.ordinal));
        let mut max_end = P::default();
        for entry in &mut entries {
            max_end = max_end.max(bounds(entry.ordinal as usize).1);
            entry.max_end = max_end;
        }
        Self(Arc::new(entries))
    }

    fn containing(
        &self,
        point: P,
        bounds: impl Fn(usize) -> (P, P),
        matches: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let end = self
            .0
            .partition_point(|entry| bounds(entry.ordinal as usize).0 <= point);
        self.0[..end]
            .iter()
            .rev()
            .take_while(|entry| entry.max_end > point)
            .map(|entry| entry.ordinal as usize)
            .filter(|&index| bounds(index).1 > point && matches(index))
            .min()
    }
}

#[derive(Clone, Default)]
pub(crate) struct SpanIndex(Option<OverlapIndex<u32>>);

impl SpanIndex {
    fn new<T>(records: &[T], span: impl Fn(&T) -> Span) -> Self {
        Self((records.len() >= 64).then(|| {
            OverlapIndex::new(records.len(), |index| {
                let span = span(&records[index]);
                (span.start, span.end)
            })
        }))
    }

    pub(crate) fn containing<T>(
        &self,
        records: &[T],
        offset: usize,
        span: impl Fn(&T) -> Span,
        matches: impl Fn(&T) -> bool,
    ) -> Option<usize> {
        let offset = u32::try_from(offset).ok()?;
        let Some(index) = &self.0 else {
            return records.iter().position(|record| {
                let span = span(record);
                span.start <= offset && offset < span.end && matches(record)
            });
        };
        index.containing(
            offset,
            |index| {
                let span = span(&records[index]);
                (span.start, span.end)
            },
            |index| matches(&records[index]),
        )
    }

    pub(crate) fn exact<T>(
        &self,
        records: &[T],
        target: Span,
        span: impl Fn(&T) -> Span,
        matches: impl Fn(&T) -> bool,
    ) -> Option<usize> {
        let exact = |record: &T| span(record) == target && matches(record);
        let Some(OverlapIndex(entries)) = &self.0 else {
            return records.iter().position(exact);
        };
        let start = entries
            .partition_point(|entry| span(&records[entry.ordinal as usize]).start < target.start);
        entries[start..]
            .iter()
            .map(|entry| entry.ordinal as usize)
            .take_while(|&index| span(&records[index]).start == target.start)
            .find(|&index| exact(&records[index]))
    }
}

#[derive(Default)]
pub(super) struct RangeIndex {
    ordered: bool,
    overlaps: Option<OverlapIndex<Position>>,
}

impl RangeIndex {
    pub(super) const MIN_SIZE: usize = 256;

    pub(super) fn new(len: usize, range: impl Fn(usize) -> Range) -> Self {
        if len < Self::MIN_SIZE {
            return Self::default();
        }
        let mut last = Position::default();
        let ordered = (0..len).all(|index| {
            let next = range(index);
            let nonoverlapping = last <= next.start && next.start <= next.end;
            last = next.end;
            nonoverlapping
        });
        Self {
            ordered,
            overlaps: (!ordered).then(|| {
                OverlapIndex::new(len, |index| {
                    let range = range(index);
                    (range.start, range.end)
                })
            }),
        }
    }

    pub(super) fn containing(
        &self,
        len: usize,
        position: Position,
        range: impl Fn(usize) -> Range,
    ) -> Option<usize> {
        let covers = |range: Range| range.start <= position && position < range.end;
        if self.ordered {
            let mut start = 0;
            let mut end = len;
            while start < end {
                let mid = start + (end - start) / 2;
                if range(mid).end <= position {
                    start = mid + 1;
                } else {
                    end = mid;
                }
            }
            return (start < len && covers(range(start))).then_some(start);
        }
        if let Some(index) = &self.overlaps {
            return index.containing(
                position,
                |index| {
                    let range = range(index);
                    (range.start, range.end)
                },
                |_| true,
            );
        }
        (0..len).find(|&index| covers(range(index)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_index_matches_original_order_for_overlaps_and_equal_starts() {
        let mut spans = vec![
            Span { start: 80, end: 90 },
            Span {
                start: 20,
                end: 110,
            },
        ];
        spans.extend((0..128).rev().map(|start| Span {
            start,
            end: start + start % 3,
        }));
        spans.push(Span { start: 80, end: 90 });
        let index = SpanIndex::new(&spans, |span| *span);
        for offset in 0..140 {
            let match_span = |span: &Span| span.end != 110;
            assert_eq!(
                index.containing(&spans, offset, |span| *span, match_span),
                spans.iter().position(|span| {
                    span.start as usize <= offset && offset < span.end as usize && match_span(span)
                }),
            );
        }
        for span in &spans {
            assert_eq!(
                index.exact(&spans, *span, |span| *span, |_| true),
                spans.iter().position(|candidate| candidate == span),
            );
        }
    }

    #[test]
    fn disk_range_lookup_matches_linear_scan_for_ordered_and_overlapping_ranges() {
        let mut ranges: Vec<_> = (0..300)
            .map(|index| {
                let line = 70_000 + index / 12;
                let character = index % 12 * 3;
                Range::new(
                    Position::new(line, character),
                    Position::new(line, character + 2),
                )
            })
            .collect();
        for overlap in [false, true] {
            if overlap {
                ranges.reverse();
                ranges.insert(
                    1,
                    Range::new(Position::new(70_001, 5), Position::new(70_007, 12)),
                );
            }
            let index = RangeIndex::new(ranges.len(), |index| ranges[index]);
            assert_eq!(index.ordered, !overlap);
            for line in 69_999..70_026 {
                for character in 0..39 {
                    let point = Position::new(line, character);
                    assert_eq!(
                        index.containing(ranges.len(), point, |index| ranges[index]),
                        ranges
                            .iter()
                            .position(|range| range.start <= point && point < range.end),
                    );
                }
            }
        }
    }
}
