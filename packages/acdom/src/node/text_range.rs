//! acrender: where a stretch of an inline root's text is. Parley's `Selection::geometry` takes the
//! lines of its ends by how far down they are, and so all lines are one under the other; those of
//! `layout::multicol` are in columns.

use super::TextBrush;
use parley::layout::ClusterSide;
use parley::{BoundingBox, BreakReason, Cluster, Layout, Line};
use std::ops::Range;

/// How wide a selected line break is drawn, of the height of its text
const LINE_BREAK_WIDTH: f64 = 0.25;

/// Calls `f` with where the text of `range` (in bytes) is, and the line that is on, line by line
pub fn text_range_geometry(
    layout: &Layout<TextBrush>,
    range: Range<usize>,
    mut f: impl FnMut(BoundingBox, usize),
) {
    if range.is_empty() {
        return;
    }
    let ends_before = |line: usize| {
        layout
            .get(line)
            .is_some_and(|line| line.text_range().end <= range.start)
    };
    let (mut first, mut after) = (0, layout.len());
    while first < after {
        let middle = usize::midpoint(first, after);
        match ends_before(middle) {
            true => first = middle + 1,
            false => after = middle,
        }
    }
    for index in first..layout.len() {
        let Some(line) = layout.get(index) else {
            break;
        };
        let text = line.text_range();
        if text.start >= range.end {
            break;
        }
        let metrics = line.metrics();
        let top = metrics.block_min_coord.min(metrics.content_block_min_coord);
        let bottom = metrics.block_max_coord.max(metrics.content_block_max_coord);
        let (top, bottom) = (f64::from(top), f64::from(bottom));
        let line_break = width_of_line_break(layout, &line, &range);
        let start = f64::from(metrics.offset + metrics.inline_min_coord);
        if range.start < text.start && range.end > text.end {
            let end = start + f64::from(metrics.advance) + line_break;
            f(BoundingBox::new(start, top, end, bottom), index);
            continue;
        }
        let (mut from, mut to) = (start, start);
        for cluster in line.runs().flat_map(|run| run.visual_clusters()) {
            let advance = f64::from(cluster.advance());
            if range.contains(&cluster.text_range().start) {
                to += advance;
                continue;
            }
            if (to - from).abs() > 0.0 {
                f(BoundingBox::new(from, top, to, bottom), index);
            }
            to += advance;
            from = to;
        }
        to += line_break;
        if (to - from).abs() > 0.0 {
            f(BoundingBox::new(from, top, to, bottom), index);
        }
    }
}

/// How wide the line break that `line` ends with is where it is in `range`
pub fn width_of_line_break(
    layout: &Layout<TextBrush>,
    line: &Line<'_, TextBrush>,
    range: &Range<usize>,
) -> f64 {
    let last = line.text_range().end.checked_sub(1);
    let last = last.filter(|_| line.break_reason() == BreakReason::Explicit);
    let last = last.and_then(|last| Cluster::from_byte_index(layout, last));
    let last = last.filter(|last| range.contains(&last.text_range().start));
    last.map_or(0.0, |last| {
        let run = last.run();
        let font = run.font_metrics();
        f64::from(font.ascent + font.descent) * LINE_BREAK_WIDTH
    })
}

/// The place in the text (in bytes) for a caret on the `side` of `cluster`
pub fn caret_beside(cluster: &Cluster<'_, TextBrush>, side: ClusterSide) -> usize {
    let text = cluster.text_range();
    let leading = side == ClusterSide::Left;
    // (after an explicit break it would be on the next line)
    let breaks = !cluster.is_rtl() && cluster.is_line_break() == Some(BreakReason::Explicit);
    match leading != cluster.is_rtl() || breaks {
        true => text.start,
        false => text.end,
    }
}
