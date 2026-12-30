//! acrender: `unicode-bidi` in the lines of an inline root (`<bdi>`, `<bdo>`, `dir` on an inline
//! element).
//!
//! It is defined as control characters of the bidirectional algorithm around what is in the element
//! (CSS Writing Modes 4 §2.4.2), and that is what the text gets, as Parley resolves its levels from
//! it. They are no content: a line may not end because of them, white space goes on collapsing across
//! them (both as for the edges of an inline element, see `breaks` and `line_ends`), and those who map
//! the text back to that of the document skip them (`TextLayout::bidi_controls`). A forced break ends
//! the paragraph and with it what is open, so all of it is closed before one and opened again after.
//! Tabs that are kept part the text of a line in the same way: each goes in the direction of the
//! paragraph (UAX #9 L1). They are shaped as spaces, so the text says it in this way, with a mark of
//! that direction before one where what is on its two sides may go in the other.
use super::breaks::{Object, Sources};
use crate::NodeId;
use crate::node::{InlineEdge, TextBrush};
use acss::properties::keywords::Direction;
use parley::{BaseDirection, TreeBuilder, WhiteSpaceCollapse};
use parley_engine::{Analysis, AnalysisDataSources, AnalysisOptions, Analyzer};
use std::collections::HashMap;

/// How many controls may be put around the breaks of one text: each closes and opens all that is open
const MAX_CONTROLS: usize = 1 << 16;

/// The strong characters that hold edges to what is in their elements, by the inline box ids of the
/// edges
pub(super) type Marks = HashMap<u64, char>;

/// The depth that embeddings and isolates have an effect to (UAX #9 BD2)
const MAX_DEPTH: usize = 125;

/// The bytes of a control, as of the character of an inline box
const OBJECT_LEN: usize = '\u{FFFC}'.len_utf8();

type Controls = (&'static str, &'static str);

/// What is open where a text that is built has come to
#[derive(Default)]
pub(super) struct Bidi {
    marks: Marks,
    base: BaseDirection,
    /// Where what comes after the last tab starts
    part: usize,
    open: Vec<Controls>,
    /// Whether what is open is closed for a forced break
    suspended: bool,
    /// Where in the text the controls are
    at: Vec<usize>,
}

fn is_paragraph_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2029}')
}

pub(super) fn is_control(c: char) -> bool {
    matches!(c, '\u{200e}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

impl Bidi {
    pub(super) fn with(marks: Marks, base: BaseDirection) -> Self {
        Self {
            marks,
            base,
            ..Self::default()
        }
    }

    fn push(
        &mut self,
        controls: &str,
        object: Object,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
        for (index, control) in controls.char_indices() {
            builder.push_text(&controls[index..index + control.len_utf8()]);
            breaks.edge(builder.text(), object);
            self.at.push(builder.text().len() - control.len_utf8());
        }
    }

    /// The content of an element with `controls` around it starts; `false` if they have no effect
    pub(super) fn open(
        &mut self,
        controls: Controls,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) -> bool {
        if controls.0.is_empty() || self.open.len() >= MAX_DEPTH {
            return false;
        }
        self.open.push(controls);
        self.push(controls.0, Object::StartEdge, builder, breaks);
        true
    }

    /// Keeps `text`, the marker of a list item, apart from what comes after it, where that matters to the order
    /// of either; whether it is to be closed after it
    pub(super) fn isolate(
        &mut self,
        text: &str,
        direction: Direction,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) -> bool {
        if self.base != BaseDirection::Rtl && !text.chars().any(is_right_to_left) {
            return false;
        }
        let start = match direction {
            Direction::Ltr => "\u{2066}",
            Direction::Rtl => "\u{2067}",
        };
        self.open((start, "\u{2069}"), builder, breaks)
    }

    /// The content of the element that was opened last ends
    pub(super) fn close(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
        if let Some((_, end)) = self.open.pop() {
            self.push(end, Object::EndEdge, builder, breaks);
        }
    }

    /// Adds what holds `edge` to what is in its element, on the other side of it than that
    pub(super) fn hold(
        &mut self,
        edge: InlineEdge,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
        if let Some(mark) = self.marks.get(&edge.id()) {
            let object = match edge.end {
                true => Object::EndEdge,
                false => Object::StartEdge,
            };
            self.push(mark.encode_utf8(&mut [0; 4]), object, builder, breaks);
        }
    }

    /// Before a forced break
    pub(super) fn suspend(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
        let controls: usize = (self.open.iter())
            .map(|(start, end)| (start.len() + end.len()) / OBJECT_LEN)
            .sum();
        self.suspended = self.at.len() + controls <= MAX_CONTROLS;
        if !self.suspended {
            return;
        }
        for index in (0..self.open.len()).rev() {
            self.push(self.open[index].1, Object::EndEdge, builder, breaks);
        }
    }

    /// After a forced break
    pub(super) fn resume(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
        if !std::mem::take(&mut self.suspended) {
            return;
        }
        for index in 0..self.open.len() {
            self.push(self.open[index].0, Object::StartEdge, builder, breaks);
        }
    }

    /// Adds `text` with `add`
    pub(super) fn text(
        &mut self,
        text: &str,
        collapse: WhiteSpaceCollapse,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
        mut add: impl FnMut(&mut TreeBuilder<TextBrush>, &mut Sources<NodeId>, &str),
    ) {
        // (white space around the break goes with it: Parley looks for the break next to it)
        let collapsible: &[char] = match collapse {
            WhiteSpaceCollapse::PreserveBreaks => &[' ', '\t'],
            _ => &[],
        };
        let breaks_end = collapse != WhiteSpaceCollapse::Collapse && !self.open.is_empty();
        let tabs_part = matches!(
            collapse,
            WhiteSpaceCollapse::Preserve | WhiteSpaceCollapse::BreakSpaces
        );
        let mut rest = text;
        while let Some(at) =
            rest.find(|c| breaks_end && is_paragraph_break(c) || tabs_part && c == '\t')
        {
            let (line, from) = rest.split_at(at);
            if from.starts_with('\t') {
                // (the spaces before it go with it)
                let line = line.trim_end_matches(' ');
                let after = from.trim_start_matches([' ', '\t']);
                let blank = &rest[line.len()..rest.len() - after.len()];
                let blank = blank.trim_end_matches(' ');
                if !line.is_empty() {
                    add(builder, breaks, line);
                }
                self.suspend(builder, breaks);
                self.part(builder, breaks);
                add(builder, breaks, blank);
                self.part = builder.text().len();
                self.resume(builder, breaks);
                rest = &rest[line.len() + blank.len()..];
                continue;
            }
            let end = match from.starts_with("\r\n") {
                true => 2,
                false => from.chars().next().map_or(0, char::len_utf8),
            };
            add(builder, breaks, line.trim_end_matches(collapsible));
            self.suspend(builder, breaks);
            add(builder, breaks, &from[..end]);
            self.resume(builder, breaks);
            rest = from[end..].trim_start_matches(collapsible);
        }
        add(builder, breaks, rest);
    }

    /// Before a tab: if what is there since the last one may not go in the direction of the
    /// paragraph, a mark that does comes before the tab
    fn part(&mut self, builder: &mut TreeBuilder<TextBrush>, breaks: &mut Sources<NodeId>) {
        let text = builder.text();
        let part = text.get(self.part..).unwrap_or(text);
        let mark = match self.base {
            BaseDirection::Ltr if part.contains(|c| is_right_to_left(c) || is_control(c)) => {
                "\u{200e}"
            }
            BaseDirection::Rtl
                if part.contains(|c: char| {
                    c.is_alphanumeric() && !is_right_to_left(c) || is_control(c)
                }) =>
            {
                "\u{200f}"
            }
            _ => return,
        };
        if self.at.len() < MAX_CONTROLS {
            self.push(mark, Object::EndEdge, builder, breaks);
        }
    }

    /// `text` up to the controls it ends with
    pub(super) fn trim_end(text: &str) -> &str {
        text.trim_end_matches(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    }

    /// The text is built
    pub(super) fn done(self) -> Vec<usize> {
        self.at
    }
}

fn is_right_to_left(c: char) -> bool {
    matches!(c, '\u{590}'..='\u{8ff}' | '\u{200f}' | '\u{202b}' | '\u{202e}' | '\u{2067}' | '\u{fb1d}'..='\u{fdff}'
        | '\u{fe70}'..='\u{feff}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}')
}

/// The directions of a text's characters, when some of it goes from right to left
pub(super) struct Levels {
    /// Where each character starts, and its embedding level: one that is odd goes from right to left
    chars: Vec<(usize, u8)>,
    /// That of the paragraph
    whole: u8,
}

impl Levels {
    pub(super) fn of(text: &str, base_direction: BaseDirection) -> Option<Self> {
        if base_direction != BaseDirection::Rtl && !text.contains(is_right_to_left) {
            return None;
        }
        let mut analysis = Analysis::new();
        Analyzer::new().analyze(
            text,
            &AnalysisOptions {
                base_direction,
                ..Default::default()
            },
            &mut analysis,
            &AnalysisDataSources::new(None),
        );
        // (there are none when all of it has that of the paragraph)
        let whole = analysis.paragraph_level().to_u8();
        let mut levels = analysis.bidi_levels().iter();
        let chars = text.char_indices();
        Some(Self {
            chars: chars
                .map(|(at, _)| (at, levels.next().map_or(whole, |level| level.to_u8())))
                .collect(),
            whole,
        })
    }

    /// Those of `floats` (which are no characters of the text; the ids, and where each is) that stand in what
    /// is written from right to left. Such a box is neutral: it goes with what is on both sides of it, or
    /// with the paragraph
    pub(super) fn rtl_floats(&self, floats: impl Iterator<Item = (u64, usize)>) -> Vec<u64> {
        let level = |place: Option<usize>| {
            let own = place.and_then(|place| self.chars.get(place));
            own.map_or(self.whole, |(_, level)| *level)
        };
        let is_rtl = |at: usize| {
            let next = self.chars.partition_point(|(start, _)| *start < at);
            level(next.checked_sub(1)).min(level(Some(next))) % 2 == 1
        };
        let mut found: Vec<u64> = floats
            .filter(|(_, at)| is_rtl(*at))
            .map(|(id, _)| id)
            .collect();
        found.sort_unstable();
        found
    }

    fn index(&self, at: usize) -> Option<usize> {
        self.chars.binary_search_by_key(&at, |(at, _)| *at).ok()
    }

    /// The edges of inline elements ([`InlineEdge`]) in `boxes` (the inline boxes with where each is)
    /// that stand in what is written from right to left (see `TextLayout::rtl_edges`)
    pub(super) fn rtl_edges(&self, boxes: impl Iterator<Item = (u64, usize)>) -> Option<Vec<u64>> {
        let mut edges = boxes
            .filter(|(id, _)| InlineEdge::of(*id).is_some() && InlineEdge::hyphen_of(*id).is_none())
            .peekable();
        edges.peek()?;
        let mut found: Vec<u64> = edges
            .filter(|(_, at)| {
                self.index(*at)
                    .is_some_and(|index| self.chars[index].1 % 2 == 1)
            })
            .map(|(id, _)| id)
            .collect();
        found.sort_unstable();
        Some(found)
    }

    /// What the edges in `boxes` need to stand on the outside of what is in their elements. An edge is
    /// a neutral character to the algorithm: it goes with what is around it, or with the paragraph
    /// where that differs on its two sides, and its element would be drawn around other text then.
    /// It is on the outside at the lowest level there is in the element, and where both edges are at one
    /// under that: a mark there would only give the numbers after it a direction. `controls` is where the
    /// text has controls
    pub(super) fn marks(
        &self,
        boxes: impl Iterator<Item = (u64, usize)>,
        controls: &[usize],
    ) -> Marks {
        let mut marks = Marks::new();
        let mut controls = controls.iter().peekable();
        let mut edges = boxes
            .filter(|(id, _)| {
                InlineEdge::marker_of(*id).is_none() && InlineEdge::hyphen_of(*id).is_none()
            })
            .filter_map(|(id, at)| Some((InlineEdge::of(id)?, at)))
            .peekable();
        // the elements around the character: the level of the start edge, and the lowest in it so far
        let mut around: Vec<(u8, Option<u8>)> = Vec::new();
        let lower = |a: Option<u8>, b: Option<u8>| match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        for &(at, level) in &self.chars {
            if controls.next_if(|control| **control == at).is_some() {
                continue;
            }
            let Some((edge, _)) = edges.next_if(|(_, edge)| *edge == at) else {
                if let Some((_, lowest)) = around.last_mut() {
                    *lowest = lower(*lowest, Some(level));
                }
                continue;
            };
            if !edge.end {
                around.push((level, None));
                continue;
            }
            let Some((start, lowest)) = around.pop() else {
                continue;
            };
            if let Some((_, outer)) = around.last_mut() {
                *outer = lower(*outer, lowest);
            }
            let Some(lowest) = lowest.filter(|lowest| start != level || start >= *lowest) else {
                continue;
            };
            let rtl = lowest % 2 == 1;
            let mark = if rtl { '\u{200f}' } else { '\u{200e}' };
            for (end, level) in [(false, start), (true, level)] {
                if (level % 2 == 1) != rtl {
                    marks.insert(InlineEdge { end, ..edge }.id(), mark);
                }
            }
        }
        marks
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};
    use parley::Cluster;

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    /// Of each line of `selector`, its text from left to right, without the controls
    fn seen(doc: &BaseDocument, selector: &str) -> Vec<String> {
        let id = doc.query_selector(selector).unwrap().unwrap();
        let text = doc.nodes[id].element_data().unwrap();
        let text = text.inline_layout_data.as_ref().unwrap();
        let of_line = |line: parley::Line<'_, _>| {
            let mut placed: Vec<(f32, char)> = (text.text.char_indices())
                .filter(|(at, _)| line.text_range().contains(at))
                .filter(|(at, c)| *c != '\n' && !text.bidi_controls.contains(at))
                .map(|(at, c)| {
                    let cluster = Cluster::from_byte_index(&text.layout, at).unwrap();
                    (cluster.visual_offset().unwrap(), c)
                })
                .collect();
            placed.sort_by(|a, b| a.0.total_cmp(&b.0));
            placed.into_iter().map(|(_, c)| c).collect()
        };
        text.layout.lines().map(of_line).collect()
    }

    #[test]
    fn inline_elements_have_a_direction_of_their_own() {
        for (html, lines) in [
            ("ab <bdo dir=rtl>cd e</bdo> gh", &["ab e dc gh"][..]),
            // white space goes on collapsing across the controls
            ("ab <bdo dir=rtl> cd </bdo> <bdi> </bdi> gh ", &["ab  dcgh"]),
            ("ab<bdi></bdi>cd", &["abcd"]),
            // a forced break ends what is open, which goes on after it
            ("a<bdo dir=rtl>bc<br>de</bdo>g", &["acb", "edg"]),
            (
                "<span style='white-space:pre'>a<bdo dir=rtl>bc\nde</bdo>g</span>",
                &["acb", "edg"],
            ),
            (
                "<span style='white-space:pre-line'>a<bdo dir=rtl>bc  \n  de</bdo>g</span>",
                &["acb", "edg"],
            ),
            (
                "<bdo dir=rtl>ab <bdo dir=ltr>cd</bdo> eg</bdo>",
                &["ge cd ba"],
            ),
        ] {
            let doc = load(&format!("<div id=d>{html}</div>"));
            assert_eq!(seen(&doc, "#d"), lines, "{html}");
        }
        // a marker is apart from the text that it marks
        for (dir, line) in [
            ("rtl", "ge 3\u{5d1}2\u{5d0}"),
            ("ltr", "\u{5d1}2\u{5d0}ge 3"),
        ] {
            let list = "display: list-item; list-style: '\u{5d0}2\u{5d1}' inside";
            let doc = load(&format!("<div id=d dir={dir} style=\"{list}\">ge 3</div>"));
            assert_eq!(seen(&doc, "#d"), [line], "{dir}");
        }
        // that of a block is that of the lines right in it
        let doc =
            load("<div style='unicode-bidi: bidi-override; direction: rtl' id=d>abc<br>de</div>");
        assert_eq!(seen(&doc, "#d"), ["cba", "ed"]);
    }

    #[test]
    fn the_sides_of_an_element_stay_where_they_are() {
        for (html, left, right) in [
            ("a <bdo dir=rtl class=e><i>bcd</i></bdo> e", 3.0, 7.0),
            ("a <span dir=rtl class=e><i>b</i></span> e", 3.0, 7.0),
            ("a <span class=e><i>b</i></span> e", 3.0, 7.0),
            (
                "<div dir=rtl>a <span class=e><i>b</i></span> e</div>",
                3.0,
                7.0,
            ),
        ] {
            let css = ".e { padding: 0 7px 0 3px; background: red }";
            let doc = load(&format!("<style>{css}</style><div>{html}</div>"));
            let element = doc.query_selector(".e").unwrap().unwrap();
            let inside = doc.nodes[element].children[0];
            let boxes = |id: crate::NodeId| -> Vec<_> {
                doc.nodes[id].inline_fragment_boxes().unwrap().collect()
            };
            let (boxed, inside) = (boxes(element), boxes(inside));
            assert_eq!((boxed.len(), inside.len()), (1, 1), "{html}");
            let near = |a: f32, b: f32| (a - b).abs() < 0.01;
            assert!(near(inside[0].left - boxed[0].left, left), "{html}");
            assert!(near(boxed[0].right - inside[0].right, right), "{html}");
        }
    }

    /// Numbers after an element that has edges go on from right to left, as those after others do (Chrome 159)
    #[test]
    fn edges_give_the_numbers_after_them_no_direction() {
        let css = ".e { padding: 0 7px; background: red }";
        for (html, lines) in [
            ("<b class=e>123</b>-456", &["456-123"][..]),
            ("<b class=e>123</b>-456 \u{5d0}", &["\u{5d0} 456-123"]),
            ("123-<b class=e>456</b>", &["456-123"]),
            (
                "<i class=e><b class=e>123</b>-<b class=e>456</b></i>-<b class=e>7<br>ab</b>",
                &["7-456-123", "ab"],
            ),
            ("<b class=e>ab</b> cd", &["ab cd"]),
        ] {
            let doc = load(&format!(
                "<style>{css}</style><div id=d dir=rtl>{html}</div>"
            ));
            let seen = seen(&doc, "#d");
            let seen: Vec<_> = (seen.iter())
                .map(|line| line.replace('\u{fffc}', "").trim().to_owned())
                .collect();
            assert_eq!(seen, lines, "{html}");
        }
    }

    #[test]
    fn an_element_with_nothing_in_it_makes_no_line() {
        let doc = load("<div id=d><bdi> </bdi><bdo dir=rtl></bdo></div>");
        let id = doc.query_selector("#d").unwrap().unwrap();
        assert_eq!(doc.nodes[id].final_layout().size.height, 0.0);
    }

    #[test]
    fn tabs_go_in_the_direction_of_the_paragraph() {
        let doc = load(
            "<style>div { font: 20px monospace; white-space: pre; tab-size: 4; width: 480px;\
             text-align: left }</style>\
             <div id=a>a\tb\tc</div>\
             <div id=b><bdo dir=rtl>a\tb\tc</bdo></div>\
             <div id=c>\u{5d0}\t\u{5d1} \t<i dir=rtl>\u{5d2}</i></div>\
             <div id=d dir=rtl>\u{5d0}\t\u{5d1}\t\u{5d2}</div>\
             <div id=e dir=rtl><bdi>a\tb</bdi>\tc</div>",
        );
        // the letters that are not in the tests' font are not as wide as those that are
        let sides = |selector: &str| -> Vec<(f32, f32)> {
            let id = doc.query_selector(selector).unwrap().unwrap();
            let text = doc.nodes[id].element_data().unwrap();
            let text = text.inline_layout_data.as_ref().unwrap();
            let letters = text.text.char_indices().filter(|(_, c)| c.is_alphabetic());
            letters
                .map(|(at, _)| {
                    let cluster = Cluster::from_byte_index(&text.layout, at).unwrap();
                    let left = cluster.visual_offset().unwrap();
                    (left.round(), left + cluster.advance())
                })
                .collect()
        };
        for selector in ["#a", "#b", "#c"] {
            let lefts: Vec<f32> = sides(selector).iter().map(|side| side.0).collect();
            assert_eq!(lefts, [0.0, 48.0, 96.0], "{selector}");
        }
        for selector in ["#d", "#e"] {
            let sides = sides(selector);
            let from_first = sides.iter().map(|side| (sides[0].1 - side.1).round());
            assert!(from_first.eq([0.0, 48.0, 96.0]), "{selector} {sides:?}");
        }
    }

    #[test]
    fn lines_do_not_end_next_to_a_control() {
        let html = "<div id=d style='width: 1px'>ab<bdi>cd</bdi>eg <bdi>h</bdi> i</div>";
        assert_eq!(seen(&load(html), "#d"), ["abcdeg ", "h ", "i"]);
    }

    /// The left padding of a span is on the left of its text in a paragraph from right to left too,
    /// where the span's end is at the end of the line, and nothing stands on its right (Chrome 159)
    #[test]
    fn edges_stay_next_to_what_is_in_their_element() {
        let html = "<style>body { margin: 0 } div { font: 20px monospace; text-align: left } \
                    i { font-style: normal; padding-left: 40px }</style>\
                    <div dir=rtl id=r>First <i>Second</i></div><div id=l>First <i>Second</i></div>";
        let doc = load(html);
        let lefts = |selector: &str| {
            let id = doc.query_selector(selector).unwrap().unwrap();
            let text = doc.nodes[id].element_data().unwrap();
            let text = text.inline_layout_data.as_ref().unwrap();
            let x = |c: char| {
                let at = text.text.find(c).unwrap();
                let cluster = Cluster::from_byte_index(&text.layout, at).unwrap();
                cluster.visual_offset().unwrap()
            };
            [x('F'), x('S')]
        };
        assert_eq!(lefts("#r"), lefts("#l"));
        assert_eq!(lefts("#r")[0], 0.0, "nothing is on the left of the line");
        let of = |selector: &str| {
            let id = doc.query_selector(selector).unwrap().unwrap();
            let layout = doc.nodes[id].element_data().unwrap();
            layout
                .inline_layout_data
                .as_ref()
                .unwrap()
                .bidi_controls
                .len()
        };
        assert_eq!([of("#r"), of("#l")], [1, 0], "one edge needs to be held");
    }

    #[test]
    fn forced_breaks_in_many_elements_add_a_limited_number_of_controls() {
        let (open, close) = ("<bdo dir=rtl>".repeat(120), "</bdo>".repeat(120));
        let lines = "a<br>".repeat(3000);
        let doc = load(&format!("<div>{open}{lines}{close}</div>"));
        let id = doc.query_selector("div").unwrap().unwrap();
        let text = doc.nodes[id].element_data().unwrap();
        let text = text.inline_layout_data.as_ref().unwrap();
        assert!(text.bidi_controls.len() <= super::MAX_CONTROLS + 4 * super::MAX_DEPTH);
        assert!(text.layout.len() >= 3000);
    }
}
