//! acrender: inline elements that `vertical-align` moves by a part of a pixel, as a `<sup>` in 16px text
//! (6.33px). Parley moves them by whole pixels and makes their lines so high; in Chrome they are
//! where they are, and the line is as high as that makes it.

use crate::maps::HashMap;

use parley::layout::PositionedLayoutItem;
use parley::{AlignmentBaseline, BaselineShift, Line};

use super::raised::cut;
use crate::layout::display::Display;
use crate::node::{InlineEdge, TextBrush};
use crate::{FontContext, NodeId, NodeTree, acss_to_parley};

/// An inline element, or the root, in device pixels
#[derive(Clone, Copy, PartialEq, Debug)]
struct Lift {
    parent: Option<NodeId>,
    /// How far it is over the baseline of the root, and where Parley has it
    by: f32,
    placed: f32,
    /// How high a line of its own is over its baseline and under it
    over: f32,
    under: f32,
}

/// Those of an inline root, and which of them its atomic boxes are in
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Lifted {
    root: NodeId,
    elements: HashMap<NodeId, Lift>,
    boxes: HashMap<u64, NodeId>,
    /// Only what has text of its own makes a line higher
    quirk: bool,
}

/// How high a line is, over its baseline and under it: as Parley has it, and as it is
#[derive(Clone, Copy)]
struct Extents {
    placed: [f32; 2],
    exact: [f32; 2],
}

impl Extents {
    fn add(&mut self, [over, under]: [f32; 2], placed: f32, by: f32) {
        let add = |to: &mut [f32; 2], by: f32| {
            *to = [to[0].max(over + by), to[1].max(under - by)];
        };
        add(&mut self.placed, placed);
        add(&mut self.exact, by);
    }
}

impl Lifted {
    /// Those in the lines of `root`; `None` when none is moved by a part of a pixel, or one otherwise
    /// than by a length
    pub(super) fn find(
        nodes: &NodeTree,
        root: NodeId,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Option<Self> {
        let mut line = |id: NodeId| {
            let line = crate::font_metrics::text_line(font_ctx, nodes[id].style()?, scale);
            let over = line.baseline * scale;
            Some((over, line.height * scale - over))
        };
        let (over, under) = line(root)?;
        let of_root = Lift {
            parent: None,
            by: 0.0,
            placed: 0.0,
            over,
            under,
        };
        let mut found = Self {
            root,
            elements: [(root, of_root)].into_iter().collect(),
            boxes: HashMap::default(),
            quirk: nodes.line_height_quirk,
        };
        let mut pending = vec![(root, root)];
        while let Some((id, around)) = pending.pop() {
            let node = &nodes[id];
            if id != root {
                if node.is_non_atomic_inline() && !node.is_line_break() {
                    let (style, outer) = (node.style()?, found.elements[&around]);
                    let size = acss_to_parley::font_size(nodes[around].style()?);
                    let align = acss_to_parley::vertical_align_in(style, size, scale);
                    let BaselineShift::Length(by) = align.shift else {
                        return None;
                    };
                    if align.alignment != AlignmentBaseline::Baseline {
                        return None;
                    }
                    let by = outer.by + cut(by * scale);
                    let (over, under) = line(id)?;
                    let lift = Lift {
                        parent: Some(around),
                        by,
                        placed: by.round(),
                        over,
                        under,
                    };
                    found.elements.insert(id, lift);
                    pending.extend(
                        nodes
                            .inline_content(root, node)
                            .into_iter()
                            .map(|of| (of, id)),
                    );
                    continue;
                }
                if !(node.display_style()).is_some_and(Display::is_contents) {
                    if node.is_element() {
                        found.boxes.insert(id.as_u64(), around);
                    }
                    continue;
                }
                let none = Lift {
                    parent: Some(around),
                    over: f32::MIN,
                    under: f32::MIN,
                    ..found.elements[&around]
                };
                found.elements.insert(id, none);
            }
            pending.extend(
                nodes
                    .inline_content(root, node)
                    .into_iter()
                    .map(|of| (of, around)),
            );
        }
        let mut lifts = found.elements.values();
        lifts.any(|lift| lift.by != lift.placed).then_some(found)
    }

    /// How far (device px) under where Parley has it the inline element `id` is on its line
    pub(crate) fn rest_of(&self, id: NodeId) -> f32 {
        let lift = self.elements.get(&id);
        lift.map_or(0.0, |lift| lift.placed - lift.by)
    }

    /// How much higher `line` is than Parley has it, over its baseline and under it; nothing where
    /// something else makes it as high as it is
    pub(super) fn left_out(&self, line: &Line<'_, TextBrush>) -> (f32, f32) {
        let metrics = line.metrics();
        let mut extents = Extents {
            placed: [f32::MIN; 2],
            exact: [f32::MIN; 2],
        };
        let mut add = |id: Option<NodeId>| {
            let mut next = id;
            while let Some(lift) = next.and_then(|id| self.elements.get(&id)) {
                extents.add([lift.over, lift.under], lift.placed, lift.by);
                next = lift.parent.filter(|_| !self.quirk);
            }
        };
        if !self.quirk {
            add(Some(self.root));
        }
        let mut boxes = Vec::new();
        for item in line.items() {
            match item {
                PositionedLayoutItem::GlyphRun(run) => add(Some(run.style().brush.id)),
                PositionedLayoutItem::InlineBox(ibox) => match InlineEdge::of(ibox.id) {
                    Some(edge) => add((!self.quirk).then_some(edge.node)),
                    None => {
                        let around = self.boxes.get(&ibox.id).copied();
                        add(around.filter(|_| !self.quirk));
                        let over = metrics.baseline - ibox.y;
                        let rest = around.map_or(0.0, |id| self.rest_of(id));
                        boxes.push(([over, ibox.height - over], rest));
                    }
                },
            }
        }
        for (sides, rest) in boxes {
            extents.add(sides, 0.0, -rest);
        }
        let [over, under] = extents.placed;
        let is_it = (metrics.baseline - metrics.block_min_coord - over).abs() < 0.02
            && (metrics.line_height - over - under).abs() < 0.02;
        match is_it {
            true => (extents.exact[0] - over, extents.exact[1] - under),
            false => (0.0, 0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::test_html;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    fn doc(body: &str) -> BaseDocument {
        let html = format!(
            "<!doctype html><style>body {{ margin: 0; font: 15px/20px sans-serif }}\
             sup {{ font-size: 10px; line-height: 20px }}\
             img {{ width: 9px; height: 9px }}</style>{body}"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn rect(doc: &BaseDocument, of: &str) -> (f64, f64) {
        let found = doc.query_selector(of).unwrap().unwrap();
        let rect = doc.node_client_rects(found)[0];
        (rect.y, rect.height)
    }

    /// What is under a line moved by a third of a pixel is so much further down, line after line
    #[test]
    fn lines_keep_the_part_of_a_pixel_they_are_higher_by() {
        let line = "<div>a<b style='vertical-align: 5.25px'>b</b></div>";
        let doc = doc(&format!("{line}{line}{line}<p></p>"));
        let p = doc.query_selector("p").unwrap().unwrap();
        let top = doc.nodes[p].unrounded_layout().location.y;
        assert_eq!(top - 15.0, 3.0 * 25.25);
    }

    /// What is moved is at the top of its line, whatever is in it, and the text beside it is lower
    #[test]
    fn what_is_moved_is_where_it_is() {
        let plain = doc("<div><i>a</i></div>");
        let plain = rect(&plain, "i").0;
        for inside in [
            "b",
            "<u>b</u>",
            "b<img>",
            "<u style='display: contents'>b</u>",
        ] {
            let doc = doc(&format!(
                "<div><i>a</i><b style='vertical-align: 5.25px'>{inside}</b></div>"
            ));
            assert_eq!(rect(&doc, "b").0, plain, "{inside}");
            assert_eq!(rect(&doc, "i").0, plain + 5.25, "{inside}");
            assert_eq!(rect(&doc, "div").1, 25.25, "{inside}");
        }
    }

    /// A higher line has room for it
    #[test]
    fn a_line_that_is_high_enough_stays_as_it_is() {
        let doc = doc(
            "<div style='line-height: 50px'><i>a</i><b style='line-height: 20px; vertical-align: 5.25px'>\
             b</b></div>",
        );
        assert_eq!(rect(&doc, "div").1, 50.0);
        assert_eq!(rect(&doc, "i").0 - rect(&doc, "b").0, 5.25);
    }
}
