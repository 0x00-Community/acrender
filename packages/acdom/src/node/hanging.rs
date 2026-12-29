//! acrender: the white space a line ends with, which hangs past the line's end edge

use parley::{Brush, Cluster, Line, PositionedLayoutItem};

/// How much apart (layout units) two places on a line are the same: what a line has is added up in more
/// than one order
const SAME: f32 = 0.01;

/// acrender: where on `line` (along it, in layout units) the white space it ends with hangs: on
/// its right, on its left in an RTL layout (`rtl`), as Parley places it; `None` when nothing
/// hangs. Chrome takes collapsible white space there out of the line, so no fragment, background
/// or decoration covers it, and keeps preserved white space (`pre-wrap`) there as a fragment of
/// its own (see [`Node::preserves_white_space`](crate::node::Node::preserves_white_space)). An
/// ideographic space (U+3000) hangs as well, yet stays part of the text it is in: only what comes
/// behind the last one is meant here
pub fn hanging_white_space<B: Brush>(line: &Line<'_, B>, rtl: bool) -> Option<(f32, f32)> {
    let hanging = line.metrics().hanging_advance;
    if hanging <= 0.0 {
        return None;
    }
    let tail = behind_wide_characters(line, rtl);
    let hanging = if tail < hanging - 0.01 { tail } else { hanging };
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

/// How long the text is that `line` has behind its last character of three bytes, as an ideographic
/// space is one. (Parley does not tell which white space a cluster is; every other character of
/// that length is no white space, and what hangs is behind it anyway)
fn behind_wide_characters<B: Brush>(line: &Line<'_, B>, rtl: bool) -> f32 {
    let mut tail = 0.0;
    for run in line.runs() {
        let (mut behind, mut found) = (0.0, false);
        for cluster in run.clusters() {
            match cluster.text_range().len() {
                3 => (behind, found) = (0.0, true),
                _ => behind += cluster.advance(),
            }
        }
        match (rtl, found) {
            // (the line ends on the left, where the first run is)
            (true, _) => tail += behind,
            (false, true) => tail = behind,
            (false, false) => tail += behind,
        }
        if rtl && found {
            break;
        }
    }
    tail
}

/// acrender: what of `x0..x1` on a line is outside `strip`, the white space the line ends with
/// ([`hanging_white_space`]): as the strip is at an end of the line, one stretch, or `None` when
/// all of it hangs
pub fn outside_hanging(x0: f32, x1: f32, strip: Option<(f32, f32)>) -> Option<(f32, f32)> {
    let (left, right) = match strip {
        Some((s0, s1)) if x1 > s0 && x0 < s1 => match x1 > s1 + SAME {
            true => (x0.max(s1), x1),
            false => (x0, x1.min(s0)),
        },
        _ => (x0, x1),
    };
    (right > left + SAME).then_some((left, right))
}

/// acrender: the character that a caret before `byte` stands on (`caret-shape: block`): none behind the last one of
/// a line. `preserves` is as for [`is_taken_out`]
pub fn character_at<B: Brush>(
    layout: &parley::Layout<B>,
    byte: usize,
    preserves: impl FnOnce(&B) -> bool,
) -> Option<Cluster<'_, B>> {
    let cluster = Cluster::from_byte_index(layout, byte)?;
    let is_there = cluster.text_range().start == byte && !cluster.is_hard_line_break();
    (is_there && !is_taken_out(&cluster, layout.is_rtl(), preserves)).then_some(cluster)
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

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, test_html};

    /// Where `b` is in `body` in lines 60px wide, `国` being 20px wide: from where to where, in each line
    fn rects(css: &str, body: &str) -> Vec<(f32, f32)> {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/20px sans-serif }} p {{ margin: 0; width: 60px; {css} }}\
             </style><p>{body}</p>"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::punctuation_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let found = doc.query_selector("b").unwrap().unwrap();
        let rects = doc.node_client_rects(found);
        let edges = rects.iter().map(|r| (r.x, r.x + r.width));
        // (lines are placed at sixty-fourths of a px)
        edges
            .map(|(x0, x1)| (x0.round() as f32, x1.round() as f32))
            .collect()
    }

    #[test]
    fn what_a_rounding_error_past_the_white_space_ends_with_it() {
        let strip = Some((100.0, 104.5));
        assert_eq!(
            super::outside_hanging(0.0, 104.5 + 1e-5, strip),
            Some((0.0, 100.0))
        );
        assert_eq!(
            super::outside_hanging(100.0 - 1e-5, 104.5 + 1e-5, strip),
            None
        );
        assert_eq!(
            super::outside_hanging(100.0, 110.0, strip),
            Some((104.5, 110.0))
        );
    }

    #[test]
    fn an_ideographic_space_stays_at_the_end_of_a_line() {
        // it goes on past the end of the line
        let wide = "国国国<b>\u{3000}\u{3000}</b>国";
        assert_eq!(rects("", wide), [(60.0, 100.0)]);
        assert_eq!(
            rects("", "<b>国国\u{3000}\u{3000}国</b>"),
            [(0.0, 80.0), (0.0, 20.0)]
        );
        // without the spaces behind it
        assert_eq!(rects("", "<b>国国国\u{3000} </b>国"), [(0.0, 80.0)]);
        // from right to left it does so on the left
        assert_eq!(rects("direction: rtl", wide), [(-40.0, 0.0)]);
        // a space alone is taken out
        assert_eq!(rects("", "<b>国国国 </b>国"), [(0.0, 60.0)]);
    }
}
