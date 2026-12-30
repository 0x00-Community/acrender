//! acrender: the parts of a pixel of where lines are. Parley puts each line on a whole device pixel,
//! which in a box that starts at a part of one is not where it is painted in Chrome: there lines are
//! under each other as high as they are (three of `line-height: 19.2px` end at 57.6px), and are
//! rounded together with the box when they are painted.

use crate::node::{LineSpace, TextBrush, TextLayout};
use parley::{Layout, Line};

/// Lengths are in 64ths of a device pixel, as Blink's
const UNITS: f64 = 64.0;

/// How far (device px) under where `layout` has them its lines are; nothing when none is
fn parts_of(layout: &Layout<TextBrush>) -> Vec<f32> {
    let mut end: Option<f64> = None;
    let mut parts: Vec<f32> = Vec::new();
    for (index, line) in layout.lines().enumerate() {
        let metrics = line.metrics();
        let top = f64::from(metrics.block_min_coord);
        // (one that is not right under the one before it, as beside floats, is at a place of its own)
        let start = end.filter(|end| end.round() == top).unwrap_or(top);
        if start != top {
            parts.resize(index, 0.0);
            parts.push((start - top) as f32);
        }
        end = Some(start + (f64::from(metrics.line_height) * UNITS).round() / UNITS);
    }
    parts
}

impl TextLayout {
    /// Notes the parts of a pixel of its lines, which are in `frame`
    pub(super) fn measure_line_parts(&mut self, frame: acss_taffy::Frame) {
        let is_across = !frame.is_vertical() && !LineSpace::is_upside_down(frame);
        self.line_parts = match is_across {
            true => parts_of(&self.layout),
            false => Vec::new(),
        };
    }

    /// How far (device px) under where parley has it the `index`th line is: up to half a pixel either way
    pub fn line_part(&self, index: usize) -> f32 {
        self.line_parts.get(index).copied().unwrap_or_default()
    }

    /// How far under where it comes to by itself text on `baseline` in the `index`th line is painted, in a box
    /// whose text is `drop` under a whole pixel (all device px): on a whole pixel. Blink rounds the place of the
    /// box the text is in and puts the text as far under it as it is: that of the inline element that is `over`
    /// its text, or the line
    pub fn moved_with_box(&self, index: usize, baseline: f32, over: Option<f32>, drop: f32) -> f32 {
        if self.frame.is_vertical() || LineSpace::is_upside_down(self.frame) {
            return 0.0;
        }
        let Some(line) = self.layout.get(index) else {
            return 0.0;
        };
        let units = |px: f32| (f64::from(px) * UNITS).round() / UNITS;
        let round = |px: f64| (px + 0.5).floor();
        let base = units(drop + self.line_part(index));
        let baseline = units(baseline);
        let top = match over {
            Some(over) => baseline - units(over),
            None => units(line.metrics().block_min_coord),
        };
        (round(round(base + top) + baseline - top) - (base + baseline)) as f32
    }

    /// Where (layout units) the `index`th line ends
    pub(super) fn end_of_line(&self, index: usize) -> Option<f32> {
        let line = self.layout.get(index)?;
        let metrics = line.metrics();
        Some(match self.line_parts.is_empty() {
            true => metrics.block_max_coord,
            false => metrics.block_min_coord + self.line_part(index) + metrics.line_height,
        })
    }

    /// [`line_part`](Self::line_part) of the line that is at `x` and `y` of its layout
    pub fn line_part_at(&self, x: f32, y: f32) -> f32 {
        if self.line_parts.is_empty() {
            return 0.0;
        }
        let away = |v: f32, from: f32, to: f32| (from - v).max(v - to).max(0.0);
        let lines = self.layout.lines().map(|line| {
            let line = line.metrics();
            let down = away(y, line.block_min_coord, line.block_max_coord);
            (down, away(x, line.inline_min_coord, line.inline_max_coord))
        });
        let nearest = (lines.enumerate())
            .min_by(|(_, a), (_, b)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        nearest.map_or(0.0, |(index, _)| self.line_part(index))
    }

    /// [`line_part`](Self::line_part) of a line of its layout
    pub(crate) fn part_of_line(&self, line: &Line<'_, TextBrush>) -> f32 {
        if self.line_parts.is_empty() {
            return 0.0;
        }
        let (range, top) = (line.text_range(), line.metrics().block_min_coord);
        let mut lines = self.layout.lines();
        let is_it = |of: Line<'_, TextBrush>| {
            of.text_range() == range && of.metrics().block_min_coord == top
        };
        lines.position(is_it).map_or(0.0, |at| self.line_part(at))
    }
}

#[cfg(test)]
mod tests {
    use crate::test_html;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    /// `body` in lines of 19.2px (19.203125, in 64ths), a part of a pixel under the top
    fn doc(body: &str) -> BaseDocument {
        let html = format!(
            "<style>body {{ margin: 0; font: 16px/19.2px sans-serif }} div {{ margin-top: 0.3px }}\
             </style><div>{body}</div>"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn edges(doc: &BaseDocument, of: &str) -> (f64, f64) {
        let found = doc.query_selector(of).unwrap().unwrap();
        let rects = doc.node_client_rects(found);
        (rects[0].y, rects[0].y + rects[0].height)
    }

    #[test]
    fn lines_are_under_each_other_as_high_as_they_are() {
        let doc = doc("a<br><u>b</u><br><u id='c'>c</u><br><u id='d'>d</u>");
        let tops = ["u", "#c", "#d"].map(|of| edges(&doc, of).0);
        assert_eq!(
            [tops[1] - tops[0], tops[2] - tops[1]],
            [19.203125, 19.203125]
        );
        assert_eq!((tops[0] * 64.0) % 64.0, 32.0, "19.5px, as in Chrome 159");
    }

    /// In 64ths of a device pixel (Chrome 159 at a scale of 1 and in a window at 2)
    #[test]
    fn a_line_is_a_number_of_times_the_rounded_font_size() {
        for (scale, font, want) in [
            (1.0, "18.4px/1.45", 1708.0),
            (1.0, "13.3px/1.45", 1233.0),
            (1.0, "17.6px/1.6", 1801.0),
            (1.0, "18.4px/26.68px", 1708.0),
            (2.0, "18.4px/1.45", 3414.0),
            (2.0, "13.3px/1.45", 2467.0),
            (2.0, "17.6px/1.6", 3604.0),
        ] {
            let html = format!("<div style='font: {font} sans-serif'>a<br>b</div>");
            let config = DocumentConfig {
                viewport: Some(Viewport::new(400, 400, scale, ColorScheme::Light)),
                ..Default::default()
            };
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            let div = doc.query_selector("div").unwrap().unwrap();
            let height = doc.nodes[div].unrounded_layout().size.height;
            assert_eq!(height * scale * 32.0, want, "{font} at {scale}x");
        }
    }

    #[test]
    fn what_is_in_a_line_is_where_that_is() {
        let doc = doc("a<br>b<br>c<br>d<b style='position: absolute'>x</b><br>\
             <i style='display: inline-block; height: 5px; width: 5px; vertical-align: top'></i>");
        let top = 0.296875 + 19.203125 * 3.0;
        assert_eq!(edges(&doc, "b").0, top);
        assert_eq!(edges(&doc, "i"), (top + 19.203125, top + 24.203125));
    }

    #[test]
    fn a_box_cut_off_after_some_lines_is_as_high_as_those() {
        let doc = doc(
            "<p style='margin: 0; line-height: 18.5px; -webkit-line-clamp: 3; overflow: hidden;\
             display: -webkit-box; -webkit-box-orient: vertical'>a<br>b<br>c<br>d</p>",
        );
        let (top, bottom) = edges(&doc, "p");
        assert_eq!(bottom - top, 55.5);
    }
}
