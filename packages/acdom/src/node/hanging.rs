//! acrender: the white space a line ends with, which hangs past the line's end edge

use parley::{Brush, Cluster, Line, PositionedLayoutItem};

/// acrender: where on `line` (along it, in layout units) the white space it ends with hangs: on
/// its right, on its left in an RTL layout (`rtl`), as Parley places it; `None` when nothing
/// hangs. Chrome takes collapsible white space there out of the line, so no fragment, background
/// or decoration covers it, and keeps preserved white space (`pre-wrap`) there as a fragment of
/// its own (see [`Node::preserves_white_space`](crate::node::Node::preserves_white_space))
pub fn hanging_white_space<B: Brush>(line: &Line<'_, B>, rtl: bool) -> Option<(f32, f32)> {
    let hanging = line.metrics().hanging_advance;
    if hanging <= 0.0 {
        return None;
    }
    let mut edges: Option<(f32, f32)> = None;
    for item in line.items() {
        let (x0, x1) = match item {
            PositionedLayoutItem::GlyphRun(run) => (run.offset(), run.offset() + run.advance()),
            PositionedLayoutItem::InlineBox(b) => (b.x, b.x + b.width),
        };
        edges = Some(edges.map_or((x0, x1), |(l, r)| (l.min(x0), r.max(x1))));
    }
    let (left, right) = edges?;
    Some(match rtl {
        true => (left, left + hanging),
        false => (right - hanging, right),
    })
}

/// acrender: what of `x0..x1` on a line is outside `strip`, the white space the line ends with
/// ([`hanging_white_space`]): as the strip is at an end of the line, one stretch, or `None` when
/// all of it hangs
pub fn outside_hanging(x0: f32, x1: f32, strip: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let (left, right) = match strip {
        Some((s0, s1)) if x1 > s0 && x0 < s1 => match x1 > s1 {
            true => (x0.max(s1), x1),
            false => (x0, x1.min(s0)),
        },
        _ => (x0, x1),
    };
    (right > left).then_some((left, right))
}

/// acrender: whether `cluster` is collapsible white space its line ends with (see
/// [`hanging_white_space`]; `rtl` is its layout's direction, `preserves` whether a run's white
/// space is preserved, which keeps it there). Chrome takes such white space out of the line, so a
/// point over it hits no text, and a caret put there goes before it
pub fn is_taken_out<B: Brush>(
    cluster: &Cluster<'_, B>,
    rtl: bool,
    preserves: impl FnOnce(&B) -> bool,
) -> bool {
    let Some(strip) = hanging_white_space(&cluster.line(), rtl) else {
        return false;
    };
    let Some(x0) = cluster.visual_offset() else {
        return false;
    };
    outside_hanging(x0, x0 + cluster.advance(), Some(strip)).is_none()
        && !preserves(&cluster.style().brush)
}
