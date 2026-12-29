//! Initial letters among the lines of their roots: where the lines beside them start, and where
//! they are placed as the floats they are for the block formatting context.

use acss::properties::keywords::Float;
use parley::Alignment;
use parley::layout::BreakLines;
use taffy::{
    BlockContext, BlockFormattingContext, Direction, FloatDirection, LayoutInput, LayoutOutput,
    OofCandidates, Rect,
};

use super::super::floats::{AboveFloats, BesideLines, LineLetter, LinesBesideFloats};
use super::InitialLetter;
use crate::layout::LayoutPassState;
use crate::node::TextBrush;
use crate::traits::node_id::NodeId;

/// Where an initial letter is among the lines of its root
#[derive(Clone)]
pub(crate) struct Place {
    side: FloatDirection,
    /// Where the text beside it starts, but for how far both are moved from the side by `aligned`
    edge: f32,
    aligned: f32,
    y: f32,
    /// How far down it is not among the floats of the block formatting context, being above one
    unknown_to: Option<f32>,
}

impl Place {
    fn above_floats(&self) -> Option<AboveFloats> {
        let bottom = self.unknown_to?;
        let edge = match self.side {
            FloatDirection::Left => self.edge + self.aligned,
            FloatDirection::Right => self.edge - self.aligned,
        };
        Some(AboveFloats {
            side: self.side,
            edge,
            bottom,
        })
    }
}

/// How far text aligned by `alignment` is from the side it starts at, with `left` of its line's room
/// left
pub(in crate::layout::inline) fn aligned(alignment: Alignment, rtl: bool, left: f32) -> f32 {
    match alignment {
        Alignment::Center => left / 2.0,
        Alignment::End => left,
        Alignment::Right if !rtl => left,
        Alignment::Left if rtl => left,
        _ => 0.0,
    }
}

impl LayoutPassState<'_> {
    /// Makes room for the initial letter `node` in the line being broken, which has nothing in it yet
    /// and moves down for it: below the initial letter of a text before, and beside the lower part
    /// of a letter that stands higher than it sinks
    pub(in crate::layout::inline) fn meet_initial_letter(
        &mut self,
        (node, letter): (NodeId, InitialLetter),
        (lines, breaker): (&mut LinesBesideFloats, &mut BreakLines<'_, TextBrush>),
        (inputs, container): (LayoutInput, Direction),
        block: &BlockContext<'_>,
    ) {
        let raised = (letter.size - letter.sink).max(0.0) * letter.line.height;
        if let Some(place) = &letter.place {
            lines.initial = Some(LineLetter {
                side: place.side,
                edge: place.edge,
                aligned: place.aligned,
                waiting: None,
            });
            lines.above_floats = place.above_floats();
            return lines.move_down(breaker, block, place.y + raised);
        }
        let Some(mut float) = self.measure_float(node, inputs, container) else {
            return;
        };
        let before = self.initial_letters_bottom(block, None);
        if let Some(before) = before.filter(|&before| before > lines.slot.y) {
            lines.move_down(breaker, block, before);
        }
        let LayoutOutput {
            size, baselines, ..
        } = &float.output;
        // (from the top of the line; the margin moves the box from where its content belongs)
        let baseline = letter.line.baseline + (letter.size - 1.0) * letter.line.height;
        let turns_over = crate::node::LineSpace::is_upside_down(self.frame());
        let margin = float.margin;
        let (over, under) = match turns_over {
            true => (margin.bottom, margin.top),
            false => (margin.top, margin.bottom),
        };
        let own = baselines.first.map_or(size.height, |first| {
            let first = if turns_over {
                size.height - first
            } else {
                first
            };
            first + letter.middle
        });
        let top = baseline - own + over;
        let bottom = top + size.height + under;
        let extent = bottom.max(letter.sink * letter.line.height).max(0.0);
        // (in lines that are turned over later it is as well, with those it is as high as)
        let top = match turns_over {
            true => letter.size * letter.line.height - bottom,
            false => top,
        };
        let out = self.nodes.initial_letter(node).map_or(0.0, |l| l.out);
        float.beside_lines = Some(BesideLines {
            top,
            extent,
            out,
            edge: 0.0,
            aligned: 0.0,
        });
        let y = lines.slot.y;
        lines.initial = Some(LineLetter {
            side: float.direction,
            edge: 0.0,
            aligned: 0.0,
            waiting: Some((float, y)),
        });
        lines.look_for_letter(block);
        match raised > 0.0 {
            true => lines.move_down(breaker, block, y + raised),
            false => lines.look_again(breaker, block, 0.0),
        }
    }

    /// Places the initial letter of the line that was broken, whose text is `aligned` from the side it
    /// starts at
    pub(in crate::layout::inline) fn place_initial_letter(
        &mut self,
        lines: &mut LinesBesideFloats,
        aligned: f32,
        (inset, block, candidates): (Rect<f32>, &mut BlockContext<'_>, &mut OofCandidates),
    ) {
        let Some(letter) = lines.initial.take() else {
            return;
        };
        let Some((mut float, y)) = letter.waiting else {
            return;
        };
        let mut extent = 0.0;
        if let Some(beside) = &mut float.beside_lines {
            (beside.edge, beside.aligned) = (letter.edge, aligned);
            extent = beside.extent;
        }
        let none = BlockFormattingContext::new()
            .root_block_context()
            .float_mark();
        let floats = block.floats_placed_since(none).map(|(_, place)| place.y);
        let place = Place {
            side: letter.side,
            edge: letter.edge,
            aligned,
            y,
            unknown_to: floats.reduce(f32::max).filter(|&float| float > y),
        };
        lines.above_floats = place.above_floats();
        if let Some(own) = self.nodes.initial_letter_mut(float.node) {
            own.extent = extent;
            own.place = Some(place);
        }
        self.place_float(float, y, inset, block, candidates);
    }

    /// Where the initial letters placed in the block formatting context of `block` end, those on the
    /// `side` if one is given
    pub(in crate::layout::inline) fn initial_letters_bottom(
        &self,
        block: &BlockContext<'_>,
        side: Option<FloatDirection>,
    ) -> Option<f32> {
        if !self.nodes.has_initial_letters() {
            return None;
        }
        let none = BlockFormattingContext::new()
            .root_block_context()
            .float_mark();
        let ends = block.floats_placed_since(none).filter_map(|(id, place)| {
            let node = NodeId::from_u64(id);
            let letter = self.nodes.initial_letter(node).filter(|l| l.in_line)?;
            let own = match self.nodes.get(node)?.style()?.groups.float() {
                Float::Right => FloatDirection::Right,
                _ => FloatDirection::Left,
            };
            (side.is_none_or(|side| side == own)).then_some(place.y + letter.extent)
        });
        ends.reduce(f32::max)
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId};

    const STYLE: &str = "body { margin: 0; width: 240px; font: 20px/24px monospace } p { margin: 0 } \
                         p::first-letter { initial-letter: 3 } \
                         i { display: inline-block; width: 60px; height: 10px; vertical-align: top } \
                         b { float: left; width: 50px; height: 50px }";

    fn load(css: &str, body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let html = format!("<!DOCTYPE html><style>{STYLE}{css}</style>{body}");
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The place of a box in the page: x, y, width and height
    fn at(doc: &BaseDocument, node: NodeId) -> [f32; 4] {
        let node = &doc.nodes[node];
        let place = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        [place.x, place.y, size.width, size.height]
    }

    /// Those of the initial letters of the paragraphs, and where the words (`i`) are
    fn places(doc: &BaseDocument) -> (Vec<[f32; 4]>, Vec<[f32; 2]>) {
        let paragraphs = doc.query_selector_all("p").unwrap();
        let letters = (paragraphs.iter()).filter_map(|id| doc.first_letter_of(*id));
        let words = doc.query_selector_all("i").unwrap();
        let words = words.iter().map(|id| {
            let [x, y, ..] = at(doc, *id);
            [x, y]
        });
        (letters.map(|id| at(doc, id)).collect(), words.collect())
    }

    fn words(count: usize) -> String {
        "<i></i>".repeat(count)
    }

    /// (`w` is the letter's width, which depends on the font)
    #[test]
    fn the_lines_it_sinks_into_are_beside_it() {
        let doc = load("", &format!("<p>h{}</p>", words(10)));
        let (letters, words) = places(&doc);
        let [x, y, w, h] = letters[0];
        assert!(w > 20.0 && w < 60.0, "{w}");
        let rows = [(0.0, w), (24.0, w), (48.0, w)];
        let mut expected: Vec<_> = (rows.iter())
            .flat_map(|&(y, x)| [[x, y], [x + 60.0, y], [x + 120.0, y]])
            .collect();
        expected.push([0.0, 72.0]);
        assert_eq!(words, expected);

        let paragraph = &doc.nodes[doc.query_selector("p").unwrap().unwrap()];
        assert_eq!(paragraph.final_layout().size.height, 96.0);
        let lines = &paragraph.element_data().unwrap().inline_layout_data;
        let lines = &lines.as_ref().unwrap().layout;
        let baseline = lines.get(2).unwrap().metrics().baseline;
        assert_eq!(x, 0.0);
        assert!((y + h - baseline).abs() <= 1.0, "{y} {h} {baseline}");
    }

    /// What Chrome 159 gives for a letter as wide
    #[test]
    fn it_goes_with_the_first_line() {
        type Case = (
            &'static str,
            &'static str,
            String,
            fn(f32) -> (f32, Vec<[f32; 2]>),
        );
        let cases: [Case; 8] = [
            (
                "raised",
                "p::first-letter { initial-letter: 3 raise }",
                format!("<p>h{}</p>", words(4)),
                |w| {
                    let first = [[w, 48.0], [w + 60.0, 48.0], [w + 120.0, 48.0]];
                    (0.0, [&first[..], &[[0.0, 72.0]]].concat())
                },
            ),
            (
                "centred",
                "p { text-align: center }",
                format!("<p>h{}</p>", words(2)),
                |w| {
                    let left = ((120.0 - w) / 2.0).round();
                    (left, vec![[left + w, 0.0], [left + w + 60.0, 0.0]])
                },
            ),
            (
                "from the right",
                "p { direction: rtl }",
                format!("<p>h{}</p>", words(2)),
                |w| (240.0 - w, vec![[180.0 - w, 0.0], [120.0 - w, 0.0]]),
            ),
            (
                "indented",
                "p { text-indent: 10px } p::first-letter { text-indent: 0 }",
                format!("<p>h{}</p>", words(1)),
                |w| (10.0, vec![[w + 10.0, 0.0]]),
            ),
            (
                "beside a float",
                "",
                format!("<p><b></b>h{}</p>", words(1)),
                |w| (50.0, vec![[w + 50.0, 0.0]]),
            ),
            (
                "beside two, one below the other",
                "",
                format!(
                    "<p><b></b><b style='clear: left; width: 80px'></b>h{}</p>",
                    words(5)
                ),
                |w| {
                    let rows = [0.0, 24.0, 48.0].map(|y| [[w + 80.0, y], [w + 140.0, y]]);
                    (80.0, rows.concat()[..5].to_vec())
                },
            ),
            (
                "with no room for the line",
                "p { width: 70px }",
                format!("<p>h{}</p>", words(1)),
                |_| (0.0, vec![[0.0, 72.0]]),
            ),
            (
                "over the blocks after",
                "",
                format!("<p>h{}</p><div>{}</div>", words(1), words(1)),
                |w| (0.0, vec![[w, 0.0], [w, 24.0]]),
            ),
        ];
        for (name, css, body, expected) in cases {
            let (letters, words) = places(&load(css, &body));
            let [x, _, w, _] = letters[0];
            let (start, expected) = expected(w);
            assert!((x - start).abs() <= 1.0, "{name}: {x} for {start}");
            assert_eq!(words.len(), expected.len(), "{name}");
            for (word, expected) in words.iter().zip(&expected) {
                let off = (0..2).any(|i| (word[i] - expected[i]).abs() > 1.0);
                assert!(!off, "{name}: {words:?} for {expected:?}, {w}");
            }
        }
    }

    #[test]
    fn it_goes_below_the_one_before() {
        let one = format!("<p>h{}</p>", words(1));
        let (letters, words) = places(&load("", &format!("{one}{one}")));
        assert_eq!(letters[1][1] - letters[0][1], 72.0);
        assert_eq!(words[1], [letters[1][2], 72.0]);
    }

    #[test]
    fn one_alone_is_in_a_line() {
        let doc = load("", "<p>h</p><i></i>");
        assert_eq!(places(&doc).1, [[places(&doc).0[0][2], 24.0]]);
    }

    /// A block taken from the layout cache leaves the floats in it beside what is after it
    #[test]
    fn it_stays_beside_what_comes_later() {
        let mut doc = load("", &format!("<p>h{}</p><div>{}</div>", words(1), words(1)));
        let before = places(&doc);
        let block = doc.query_selector("div").unwrap().unwrap();
        let class =
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("style"));
        doc.mutate().set_attribute(block, class, "height: 90px");
        doc.resolve(0.0);
        assert_eq!(places(&doc), before);
    }
}
