//! acrender: the parts of a pixel of where lines are. Parley puts each line on a whole device pixel,
//! which in a box that starts at a part of one is not where it is painted in Chrome: there lines are
//! under each other as high as they are (three of `line-height: 19.2px` end at 57.6px), and are
//! rounded together with the box when they are painted.

use super::Lifted;
use crate::NodeId;
use crate::maps::HashMap;

use crate::node::{LineSpace, TextBrush, TextLayout};
use parley::layout::PositionedLayoutItem;
use parley::{BaselineShift, Layout, Line};

/// Lengths are in 64ths of a device pixel, as Blink's
const UNITS: f64 = 64.0;

/// How far (device px) under where Parley has them the parts of a line are
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct LinePart {
    top: f32,
    /// What stands on the baseline
    content: f32,
    bottom: f32,
}

/// The boxes of `layout` that are at an end of their line, not on its baseline: whether at the bottom, and
/// how high they are
fn at_ends(layout: &Layout<TextBrush>) -> HashMap<u64, (bool, f32)> {
    let end = |of: BaselineShift| match of {
        BaselineShift::Top => Some(false),
        BaselineShift::Bottom => Some(true),
        _ => None,
    };
    let boxes = layout.inline_boxes();
    let boxes = boxes.filter_map(|it| Some((it.id, (end(it.vertical_align.shift)?, it.height))));
    boxes.collect()
}

/// How much higher `line` is than Parley has it, which rounds the heights of the boxes `at_ends`: over its
/// baseline and under it
fn left_out(
    line: &Line<'_, TextBrush>,
    strut: f32,
    at_ends: &HashMap<u64, (bool, f32)>,
) -> (f32, f32) {
    let (mut tops, mut bottoms, mut others) = (0.0_f32, 0.0_f32, strut);
    for item in line.items() {
        if let PositionedLayoutItem::InlineBox(item) = item {
            match at_ends.get(&item.id) {
                Some((false, height)) => tops = tops.max(*height),
                Some((true, height)) => bottoms = bottoms.max(*height),
                None => others = others.max(item.height),
            }
        }
    }
    let known = line.metrics().line_height;
    let more = tops.max(bottoms).max(others) - known;
    // (what else is in the line may make it higher)
    match more.abs() <= 0.5 && tops.max(bottoms) > others {
        true if bottoms.round() > tops.max(others).round() => (more, 0.0),
        true => (0.0, more),
        false => (0.0, 0.0),
    }
}

/// How far (device px) under where `layout`, whose lines are as high as `strut` at least, has them its lines
/// are; nothing when none is. Some of them start where `moved` says, which parley rounded
fn parts_of(
    layout: &Layout<TextBrush>,
    strut: f32,
    (moved, lifted): (&[(usize, f64)], Option<&Lifted>),
) -> Vec<LinePart> {
    let at_ends = at_ends(layout);
    let mut end: Option<(f64, f64)> = None;
    let mut parts: Vec<LinePart> = Vec::new();
    for (index, line) in layout.lines().enumerate() {
        let metrics = line.metrics();
        let top = f64::from(metrics.block_min_coord);
        // (one that is not right under the one before it, as beside floats, is at a place of its own)
        let moved = (moved.iter()).find_map(|(of, top)| (*of == index).then_some((*top, *top)));
        let start = (moved.or(end)).filter(|(_, theirs)| theirs.round() == top);
        let start = start.unwrap_or((top, top));
        let (over, under) = match (at_ends.is_empty(), lifted) {
            (true, None) => (0.0, 0.0),
            (true, Some(lifted)) => lifted.left_out(&line),
            (false, _) => left_out(&line, strut, &at_ends),
        };
        let more = over + under;
        let part = (start.0 - top) as f32;
        let part = LinePart {
            top: part,
            content: part + over,
            bottom: part + more,
        };
        if part != LinePart::default() {
            parts.resize(index, LinePart::default());
            parts.push(part);
        }
        let height = f64::from(metrics.line_height);
        let units = |px: f64| (px * UNITS).round() / UNITS;
        end = Some((start.0 + units(height + f64::from(more)), start.1 + height));
    }
    parts
}

impl TextLayout {
    /// Whether any of its atomic boxes is at an end of its line
    pub(super) fn has_boxes_at_ends(&self) -> bool {
        (self.layout.inline_boxes()).any(|it| it.vertical_align.is_line_relative())
    }

    /// Notes the parts of a pixel of its lines, which are in `frame`
    pub(super) fn measure_line_parts(&mut self, frame: acss_taffy::Frame) {
        let is_across = !frame.is_vertical() && !LineSpace::is_upside_down(frame);
        self.line_parts = match is_across {
            true => {
                let lifted = self.lifted.as_deref();
                parts_of(&self.layout, self.strut, (&self.moved_lines, lifted))
            }
            false => Vec::new(),
        };
    }

    /// How far (device px) under where parley has it what an inline element moved by a part of a pixel has
    /// on its line is, besides what the line is (see [`line_part`](Self::line_part))
    pub fn rest_of(&self, id: NodeId) -> f32 {
        let is_across = !self.frame.is_vertical() && !LineSpace::is_upside_down(self.frame);
        let lifted = self.lifted.as_deref().filter(|_| is_across);
        lifted.map_or(0.0, |lifted| lifted.rest_of(id))
    }

    /// How far (device px) under where parley has it what stands on the baseline of the `index`th line is: up
    /// to half a pixel either way, or as much for each of the lines before it that boxes at their ends make
    /// higher than whole pixels
    pub fn line_part(&self, index: usize) -> f32 {
        self.line_parts.get(index).map_or(0.0, |part| part.content)
    }

    /// The same of its atomic boxes, which some are at the ends of the lines and not on their baselines
    pub(super) fn parts_of_boxes(&self) -> impl Fn(usize, u64) -> f32 + use<> {
        let at_ends = match self.line_parts.is_empty() {
            true => HashMap::default(),
            false => at_ends(&self.layout),
        };
        let parts = self.line_parts.clone();
        move |line, id| {
            let part = parts.get(line).copied().unwrap_or_default();
            match at_ends.get(&id) {
                Some((false, _)) => part.top,
                Some((true, _)) => part.bottom,
                None => part.content,
            }
        }
    }

    /// How much higher (device px) its lines are together than Parley has them
    pub(super) fn left_out_of_height(&self) -> f32 {
        let of = |part: &LinePart| part.bottom - part.top;
        self.line_parts.iter().map(of).sum()
    }

    /// How far under where it comes to by itself the text of `of` on `baseline` in the `index`th line is
    /// painted, in a box whose text is `drop` under a whole pixel (all device px): on a whole pixel. Blink
    /// rounds the place of the box the text is in and puts the text as far under it as it is: that of the
    /// inline element `around`, with how far it is over its text, or the line
    pub fn moved_with_box(
        &self,
        (index, of): (usize, NodeId),
        baseline: f32,
        around: Option<(NodeId, f32)>,
        drop: f32,
    ) -> f32 {
        if self.frame.is_vertical() || LineSpace::is_upside_down(self.frame) {
            return 0.0;
        }
        let Some(line) = self.layout.get(index) else {
            return 0.0;
        };
        let units = |px: f32| (f64::from(px) * UNITS).round() / UNITS;
        let round = |px: f64| (px + 0.5).floor();
        let base = units(drop + self.line_part(index) + self.rest_of(of));
        let baseline = units(baseline);
        let top = match around {
            Some((around, over)) => {
                base + units(self.rest_of(around) - self.rest_of(of)) + baseline - units(over)
            }
            None => {
                let part = self.line_parts.get(index).map_or(0.0, |part| part.top);
                units(drop + part) + units(line.metrics().block_min_coord)
            }
        };
        let text = base + baseline;
        (round(round(top) + text - top) - text) as f32
    }

    /// Where (layout units) the `index`th line ends
    pub(super) fn end_of_line(&self, index: usize) -> Option<f32> {
        let line = self.layout.get(index)?;
        let metrics = line.metrics();
        Some(match self.line_parts.is_empty() {
            true => metrics.block_max_coord,
            false => {
                let part = self.line_parts.get(index).copied().unwrap_or_default();
                metrics.block_min_coord + part.bottom + metrics.line_height
            }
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
    /// Chrome 159
    #[test]
    fn lines_are_as_high_as_the_boxes_at_their_ends() {
        let box_ = |align: &str, height: f32| {
            format!("<i style='vertical-align: {align}; height: {height}px'></i>")
        };
        let (top, bottom) = (box_("top", 94.75), box_("bottom", 94.75));
        let body = [
            format!("{top} {top} {top} {top} {top}"),
            format!("{bottom}<b>x</b><br>{bottom}<b>x</b>"),
            format!("{}{}", box_("bottom", 30.3), box_("top", 40.7)),
            format!("{}<b>x</b>{}", box_("bottom", 40.7), box_("top", 30.3)),
            format!("{}<b>x</b>", box_("top", 23.75)),
            format!("{}{}", box_("baseline", 50.0), box_("top", 50.4)),
            "x".to_owned(),
        ];
        let html = format!(
            "<!doctype html><style>body {{ margin: 0; font: 16px/24px sans-serif }}\
             div {{ width: 100px }} i {{ display: inline-block; width: 40px }}</style><div>{}</div>",
            body.join("</div><div>")
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 800, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let tops = |of: &str| -> Vec<f64> {
            let found = doc.query_selector_all(of).unwrap();
            let tops = found.iter().map(|id| doc.node_client_rects(*id)[0].y);
            tops.collect()
        };
        let lines = [0.0, 284.25, 473.75, 514.4375, 555.125, 579.125, 636.125];
        assert_eq!(tops("div"), lines);
        let boxes = [
            0.0,
            0.0,
            94.75,
            94.75,
            189.5,
            284.25,
            379.0,
            484.140_625,
            473.75,
            514.4375,
            514.4375,
            555.125,
            579.125,
            579.125,
        ];
        assert_eq!(tops("i"), boxes);
        let parts: Vec<f64> = tops("b").iter().map(|top| top.fract()).collect();
        assert_eq!(parts, [0.0, 0.75, 0.125, 0.125]);
    }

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

    /// Chrome 159
    #[test]
    #[cfg(feature = "floats")]
    fn a_line_under_a_float_starts_where_that_ends() {
        let lines = "<i style='display: inline-block; height: 30px; width: 200px'></i><br>\
             <b style='display: inline-block; height: 30px; width: 200px'></b>";
        let float = "<u style='float: left; height: 20.3px; width: 300px'></u>";
        let (alone, moved) = (doc(lines), doc(&format!("{float}{lines}")));
        let under = edges(&moved, "u").1;
        assert_eq!(under, 20.59375);
        assert_eq!(edges(&moved, "i"), (under, under + 30.0));
        let apart = |doc| edges(doc, "b").0 - edges(doc, "i").0;
        assert_eq!(apart(&moved), apart(&alone));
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
