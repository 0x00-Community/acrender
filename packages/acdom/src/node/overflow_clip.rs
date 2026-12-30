//! acrender: what the overflow of a box is cut to (css-overflow-4): its padding box in the axes that
//! its `overflow` cuts, or as `overflow-clip-margin` says where both are cut and none scrolls.

use acss::properties::keywords::Overflow;
use acss::values::background::VisualBox;
use kurbo::Rect;

use super::{ElementData, Node};
use crate::layout::display::{DisplayInside, DisplayOutside};

/// How far, in CSS px, what an axis does not cut is taken to reach past the box: farther than any page,
/// and no infinity, which a transform makes no number of
const FAR: f64 = 1e7;

/// What the overflow of a box is cut to
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverflowClip {
    /// The box that it is measured from
    pub from: VisualBox,
    /// How far outside of that it is cut, in CSS px (inside, when negative). Round corners go along
    pub margin: f32,
    /// The physical axes that it cuts
    pub cuts: taffy::Point<bool>,
}

impl OverflowClip {
    /// Whether it cuts in both axes, along the corners of the box too
    pub fn is_whole(&self) -> bool {
        self.cuts.x && self.cuts.y
    }
}

/// The radii of a corner of a box of `size` that is made larger by `by` (css-borders-4, "outset-adjusted border
/// radius"): they grow with it, by less where they are smaller than that, so a sharp corner stays sharp, but not
/// where the corner takes most of a side, so a circle stays one
pub fn grown_radii(radii: (f64, f64), by: (f64, f64), size: (f64, f64)) -> (f64, f64) {
    if radii.0 <= 0.0 || radii.1 <= 0.0 {
        return (0.0, 0.0);
    }
    let coverage = 2.0 * (radii.0 / size.0).min(radii.1 / size.1);
    let grown = |radius: f64, by: f64| {
        if by < 0.0 {
            (radius + by).max(0.0)
        } else if radius > by || coverage > 1.0 {
            radius + by
        } else {
            let less = (1.0 - radius / by).powi(3) * (1.0 - coverage.powi(3));
            radius + by * (1.0 - less)
        }
    };
    (grown(radii.0, by.0), grown(radii.1, by.1))
}

impl Node {
    /// Whether it contains its paint (`contain: paint` and what includes it): no inline element and no
    /// part of a table but a cell does
    pub fn contains_paint(&self) -> bool {
        self.style().is_some_and(|style| style.containment().paint)
            && !self.is_non_atomic_inline()
            && self.display_style().is_some_and(|display| {
                display.outside() != DisplayOutside::InternalTable
                    || display.inside() == DisplayInside::TableCell
            })
    }

    /// What its overflow is cut to, `None` for a box that lets it out
    pub fn overflow_clip(&self) -> Option<OverflowClip> {
        let overflow = self.used_overflow();
        let whole = taffy::Point { x: true, y: true };
        // (an image that is laid out as its text shows none of it outside its box)
        let is_text = (self.element_data()).is_some_and(ElementData::is_image_as_box);
        let cuts = match is_text || self.contains_paint() {
            true => whole,
            false => overflow.map(|axis| axis != Overflow::Visible),
        };
        if !cuts.x && !cuts.y {
            return None;
        }
        let plain = OverflowClip {
            from: VisualBox::PaddingBox,
            margin: 0.0,
            cuts,
        };
        // (Chrome 159 leaves the margin out where one axis alone is cut, and in a scroll container)
        let Some(style) = self.style().filter(|_| cuts == whole) else {
            return Some(plain);
        };
        if self.is_scroll_container() {
            return Some(plain);
        }
        let margin = style.groups.overflow_clip_margin();
        Some(OverflowClip {
            from: margin.visual,
            margin: margin.offset.0 * style.effective_zoom(),
            cuts,
        })
    }

    /// How far inside its border box the sides of `area` are
    fn inset_of(layout: &taffy::Layout, area: VisualBox) -> taffy::Rect<f32> {
        match area {
            VisualBox::BorderBox => taffy::Rect::zero(),
            VisualBox::PaddingBox => layout.border,
            VisualBox::ContentBox => layout.border + layout.padding,
        }
    }

    /// Whether `(x, y)`, in this box's border-box space, is where what it holds is painted: its top
    /// and left edges are, its bottom and right ones are not (Chrome 159: a 100px scroller's content
    /// is hit at 109.6px from its top when its top is at 10px, the box under it at 110px)
    pub(crate) fn shows_overflow_at(&self, x: f32, y: f32) -> bool {
        let Some(clip) = self.overflow_clip() else {
            return true;
        };
        let layout = self.final_layout();
        let (size, inset) = (layout.size, Self::inset_of(layout, clip.from));
        let bars = self.scrollbar_insets();
        let by = clip.margin;
        let across = inset.left + bars.left - by..size.width - inset.right - bars.right + by;
        let down = inset.top - by..size.height - inset.bottom - bars.bottom + by;
        (!clip.cuts.x || across.contains(&x))
            && (!clip.cuts.y || down.contains(&y))
            && (!clip.is_whole() || self.is_inside_corners(x, y, inset, by))
    }

    /// What its overflow clip lets show of what it holds, from the corner of its border box:
    /// far past the box along an axis that it does not cut
    pub fn overflow_clip_rect(&self) -> Option<Rect> {
        self.overflow_clip_rect_in(self.final_layout())
    }

    /// The same as `layout` (physical) has it
    pub(crate) fn overflow_clip_rect_in(&self, layout: &taffy::Layout) -> Option<Rect> {
        let clip = self.overflow_clip()?;
        let (size, inset) = (layout.size, Self::inset_of(layout, clip.from));
        let (bars, by) = (self.insets_of_bars(layout), clip.margin);
        let span = |cuts: bool, start: f32, end: f32| match cuts {
            true => (f64::from(start), f64::from(end.max(start))),
            false => (f64::from(start) - FAR, f64::from(end) + FAR),
        };
        let (left, right) = (inset.left + bars.left, inset.right + bars.right);
        let (x0, x1) = span(clip.cuts.x, left - by, size.width - right + by);
        let bottom = size.height - inset.bottom - bars.bottom;
        let (y0, y1) = span(clip.cuts.y, inset.top - by, bottom + by);
        Some(Rect::new(x0, y0, x1, y1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether what a 40px box with 5px borders in `css` holds is shown at each of `points`, from the
    /// corner of its border box
    fn shows(css: &str, points: &[(f32, f32)]) -> Vec<bool> {
        let html = format!(
            "<!doctype html><div id=a style='width: 40px; height: 40px; border: 5px solid; {css}'></div>"
        );
        let mut doc = crate::test_html::load(&html, Default::default());
        doc.resolve(0.0);
        let node = &doc.nodes[doc.query_selector("#a").unwrap().unwrap()];
        let shown = points.iter().map(|&(x, y)| node.shows_overflow_at(x, y));
        shown.collect()
    }

    #[test]
    fn an_axis_that_is_not_cut_shows_all() {
        let points = [(20.0, -30.0), (-1.0, 20.0), (5.0, 5.0)];
        assert_eq!(shows("", &points), [true, true, true]);
        assert_eq!(shows("overflow-x: clip", &points), [true, false, true]);
        assert_eq!(shows("overflow-y: clip", &points), [false, true, true]);
        let paint = "overflow-x: clip; contain: paint";
        assert_eq!(shows(paint, &points), [false, false, true]);
        // (the corners are cut along both axes alone)
        let round = "overflow-x: clip; border-radius: 25px";
        assert_eq!(shows(round, &points), [true, false, true]);
        assert_eq!(
            shows("overflow: clip; border-radius: 25px", &points),
            [false, false, false]
        );
    }

    #[test]
    fn a_margin_is_around_what_clips_in_both_axes() {
        // 3px outside the border box, on its border, and 4px inside its padding box
        let points = [(25.0, -3.0), (25.0, 2.0), (25.0, 9.0)];
        let margin = |css: &str| shows(&format!("{css}; overflow-clip-margin: 8px"), &points);
        assert_eq!(margin("overflow: clip"), [true, true, true]);
        assert_eq!(margin("contain: paint"), [true, true, true]);
        assert_eq!(margin("overflow: hidden"), [false, false, true]);
        assert_eq!(margin("overflow-y: clip"), [false, false, true]);
        let from = |area: &str| {
            let css = format!("overflow: clip; padding: 5px; overflow-clip-margin: {area}");
            shows(&css, &points)
        };
        assert_eq!(from("border-box"), [false, true, true]);
        assert_eq!(from("padding-box"), [false, false, true]);
        assert_eq!(from("content-box"), [false, false, false]);
        assert_eq!(from("content-box 5px"), [false, false, true]);
    }

    #[test]
    fn round_corners_grow_with_the_margin() {
        let css = "overflow: clip; border: none; border-radius: 20px; overflow-clip-margin: 20px";
        // (a radius of 40px from the corner at -20px)
        assert_eq!(shows(css, &[(-7.0, -7.0), (-9.0, -9.0)]), [true, false]);
        let sharp = "overflow: clip; border: none; overflow-clip-margin: 20px";
        assert_eq!(shows(sharp, &[(-19.0, -19.0)]), [true]);
    }

    #[test]
    fn replaced_content_never_scrolls() {
        let html = "<!doctype html><canvas style='overflow: scroll'></canvas>\
            <canvas style='overflow: visible'></canvas><canvas></canvas>";
        let mut doc = crate::test_html::load(html, Default::default());
        doc.resolve(0.0);
        let of = |id: crate::NodeId| {
            let node = &doc.nodes[id];
            (node.is_scroll_container(), node.overflow_clip().is_some())
        };
        let boxes = doc.query_selector_all("canvas").unwrap();
        let found: Vec<_> = boxes.iter().map(|&id| of(id)).collect();
        assert_eq!(found, [(false, true), (false, false), (false, true)]);
    }
}
