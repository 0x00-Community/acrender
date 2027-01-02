//! acrender: the atomic boxes that `vertical-align` moves off the baseline of what they are in. Parley moves them
//! by whole pixels, and by lengths it does not scale; what they have on the baseline is theirs to say.

use crate::maps::HashMap;

use parley::{AlignmentBaseline, BaselineShift, InlineBox, Layout, VerticalAlign};

use super::build::parent_box_style;
use crate::layout::first_line::Styles;
use crate::node::TextBrush;
use crate::{FontContext, NodeId, NodeTree};

/// What a box is moved from
#[derive(Clone, Copy, PartialEq, Debug)]
enum From {
    Baseline,
    /// The top of the text around it, so far over the baseline
    TextTop(f32),
    /// The bottom of the text around it, so far under the baseline
    TextBottom(f32),
}

/// The boxes by their ids, with how far (device px) each is over what it is moved from
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct RaisedBoxes(HashMap<u64, (From, f32)>);

/// `px` in Blink's `LayoutUnit`s, cut (all but what a float is out by)
pub(super) fn cut(px: f32) -> f32 {
    ((px * 64.0) + 0.01_f32.copysign(px)).trunc() / 64.0
}

impl RaisedBoxes {
    /// Those in `layout`, the text of `root`, which has them on the baseline after. In vertical text
    /// (`is_vertical`) the tops and bottoms of the text stay to Parley
    pub(super) fn take_from(
        layout: &mut Layout<TextBrush>,
        nodes: &NodeTree,
        (root, is_vertical): (NodeId, impl Fn(NodeId) -> bool),
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Self {
        let mut found = HashMap::default();
        let boxes = layout.inline_boxes().map(|it| (it.id, it.vertical_align));
        let boxes: Vec<(u64, VerticalAlign)> = boxes.collect();
        for (index, (id, align)) in boxes.into_iter().enumerate() {
            let BaselineShift::Length(by) = align.shift else {
                continue;
            };
            let from = match align.alignment {
                AlignmentBaseline::Baseline if by != 0.0 => From::Baseline,
                at @ (AlignmentBaseline::TextTop | AlignmentBaseline::TextBottom) => {
                    let node = NodeId::from_u64(id);
                    if is_vertical(node) {
                        continue;
                    }
                    let styles = Styles {
                        nodes,
                        first_line: false,
                    };
                    let around = (nodes.get(node))
                        .and_then(|node| parent_box_style(styles, node, root))
                        .or_else(|| Some(&**nodes[root].style()?));
                    let Some(around) = around else {
                        continue;
                    };
                    let line = crate::font_metrics::text_line(font_ctx, around, scale);
                    match at {
                        AlignmentBaseline::TextTop => From::TextTop(line.ascent * scale),
                        _ => From::TextBottom(line.descent * scale),
                    }
                }
                _ => continue,
            };
            found.insert(id, (from, cut(by * scale)));
            layout.edit_inline_box(index, |ibox| ibox.vertical_align = VerticalAlign::BASELINE);
        }
        Self(found)
    }

    /// Gives `ibox`, as large as it is, what it has on the baseline
    pub(super) fn raise(&self, ibox: &mut InlineBox) {
        let Some((from, by)) = self.0.get(&ibox.id) else {
            return;
        };
        let over = match from {
            From::Baseline => ibox.baseline.unwrap_or(ibox.height),
            From::TextTop(ascent) => *ascent,
            From::TextBottom(descent) => ibox.height - descent,
        };
        ibox.baseline = Some(over + by);
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, test_html};

    /// Chrome 159: a line is as much higher or lower than with the box on the baseline
    #[test]
    fn boxes_are_moved_by_parts_of_a_pixel() {
        let lines = |scale: f32| -> Vec<f64> {
            let line = |align: &str| {
                format!("<div>x<i style='vertical-align: {align}; height: 94.75px'></i></div>")
            };
            let html = format!(
                "<!doctype html><style>body {{ margin: 0; font: 16px/24px sans-serif }}\
                 i {{ display: inline-block; width: 40px }}</style>{}",
                [
                    "baseline",
                    "3.31px",
                    "-3.31px",
                    "-0.125em",
                    "10%",
                    "super",
                    "sub",
                    "text-top",
                    "text-bottom"
                ]
                .map(line)
                .concat()
            );
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 800, scale, ColorScheme::Light)),
                ..Default::default()
            };
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            let lines = doc.query_selector_all("div").unwrap();
            let high = |id: &crate::NodeId| doc.node_client_rects(*id)[0].height;
            lines.iter().map(high).collect()
        };
        let of = |scale: f32| -> Vec<f64> {
            let lines = lines(scale);
            (lines[1..7].iter()).map(|line| line - lines[0]).collect()
        };
        assert_eq!(
            of(1.0),
            [3.296_875, -3.296_875, -2.0, 2.390_625, 6.328_125, -4.1875]
        );
        let twice = of(2.0);
        assert_eq!(twice[2], -2.0, "not half of it");
        assert_eq!(twice[4], 5.828_125);
        for line in &lines(1.0)[7..] {
            assert_eq!(line.fract(), 0.75, "beside whole ascents and descents");
        }
    }
}
