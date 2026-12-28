//! acrender: where a stretch of an inline root's text is. Parley's `Selection::geometry` takes the
//! lines of its ends by how far down they are, and so all lines are one under the other; those of
//! `layout::multicol` are in columns.

use super::TextBrush;
use parley::layout::ClusterSide;
use parley::{BoundingBox, BreakReason, Cluster, Layout, Line, Run};
use std::ops::Range;

/// How wide a selected line break is in a font without a space, of the height of its text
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
        let line_break = line_break_place(layout, &line, &range).map_or(0.0, |place| place.1);
        let (before, after) = (line_break.min(0.0), line_break.max(0.0));
        let start = f64::from(metrics.offset + metrics.inline_min_coord);
        if range.start < text.start && range.end > text.end {
            let end = start + f64::from(metrics.advance) + after;
            f(BoundingBox::new(start + before, top, end, bottom), index);
            continue;
        }
        let (mut from, mut to) = (start + before, start);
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
        to += after;
        if (to - from).abs() > 0.0 {
            f(BoundingBox::new(from, top, to, bottom), index);
        }
    }
}

/// Where the line break that `line` ends with is where it is in `range`: the end of the text that it is at, and how
/// far from there it goes, to the left in a right-to-left text. As in Chrome it is as wide as a space of the font.
pub fn line_break_place(
    layout: &Layout<TextBrush>,
    line: &Line<'_, TextBrush>,
    range: &Range<usize>,
) -> Option<(f64, f64)> {
    let last = line.text_range().end.checked_sub(1)?;
    if line.break_reason() != BreakReason::Explicit {
        return None;
    }
    let last = Cluster::from_byte_index(layout, last)?;
    if !range.contains(&last.text_range().start) {
        return None;
    }
    let run = last.run();
    let font = run.font_metrics();
    let height = f64::from(font.ascent + font.descent);
    let width = space_advance(&run).unwrap_or(height * LINE_BREAK_WIDTH);
    let metrics = line.metrics();
    let start = f64::from(metrics.offset + metrics.inline_min_coord);
    Some(match layout.is_rtl() {
        true => (start, -width),
        false => (start + f64::from(metrics.advance), width),
    })
}

/// How wide a space is in the font of `run`
pub fn space_advance(run: &Run<'_, TextBrush>) -> Option<f64> {
    use skrifa::MetadataProvider as _;
    let font = run.font();
    let face = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    let coords = run.normalized_coords().iter();
    let coords: Vec<_> = coords
        .map(|c| skrifa::raw::types::F2Dot14::from_bits(c.to_bits()))
        .collect();
    let metrics = face.glyph_metrics(
        skrifa::instance::Size::new(run.font_size()),
        skrifa::instance::LocationRef::new(&coords),
    );
    let space = metrics.advance_width(face.charmap().map(' ')?)?;
    Some(f64::from(space))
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
