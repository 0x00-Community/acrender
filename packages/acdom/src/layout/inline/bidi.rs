//! acrender: `unicode-bidi` in the lines of an inline root (`<bdi>`, `<bdo>`, `dir` on an inline
//! element).
//!
//! It is defined as control characters of the bidirectional algorithm around what is in the element
//! (CSS Writing Modes 4 §2.4.2), and that is what the text gets, as Parley resolves its levels from
//! it. They are no content: a line may not end because of them, white space goes on collapsing across
//! them (both as for the edges of an inline element, see `breaks` and `line_ends`), and those who map
//! the text back to that of the document skip them (`TextLayout::bidi_controls`). A forced break ends
//! the paragraph and with it what is open, so all of it is closed before one and opened again after.
use super::breaks::{Object, Sources};
use crate::NodeId;
use crate::node::{InlineEdge, TextBrush};
use parley::{BaseDirection, TreeBuilder, WhiteSpaceCollapse};
use parley_engine::{Analysis, AnalysisDataSources, AnalysisOptions, Analyzer};

/// The depth that embeddings and isolates have an effect to (UAX #9 BD2)
const MAX_DEPTH: usize = 125;

type Controls = (&'static str, &'static str);

/// What is open where a text that is built has come to
#[derive(Default)]
pub(super) struct Bidi {
    open: Vec<Controls>,
    /// Where in the text the controls are
    at: Vec<usize>,
}

fn is_paragraph_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2029}')
}

impl Bidi {
    fn push(
        &mut self,
        controls: &str,
        object: Object,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
        for (index, control) in controls.char_indices() {
            builder.push_text(&controls[index..index + control.len_utf8()]);
            breaks.object(builder.text(), object);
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

    /// Before a forced break
    pub(super) fn suspend(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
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
        mut add: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        // (white space around the break goes with it: Parley looks for the break next to it)
        let collapsible: &[char] = match collapse {
            WhiteSpaceCollapse::PreserveBreaks => &[' ', '\t'],
            _ => &[],
        };
        let mut rest = text;
        while collapse != WhiteSpaceCollapse::Collapse
            && !self.open.is_empty()
            && let Some(at) = rest.find(is_paragraph_break)
        {
            let (line, from) = rest.split_at(at);
            let end = match from.starts_with("\r\n") {
                true => 2,
                false => from.chars().next().map_or(0, char::len_utf8),
            };
            add(builder, line.trim_end_matches(collapsible));
            self.suspend(builder, breaks);
            add(builder, &from[..end]);
            self.resume(builder, breaks);
            rest = from[end..].trim_start_matches(collapsible);
        }
        add(builder, rest);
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

/// The edges of inline elements ([`InlineEdge`]) in `text` that stand in what is written from right
/// to left (see `TextLayout::rtl_edges`)
pub(super) fn rtl_edges(
    text: &str,
    base_direction: BaseDirection,
    boxes: impl Iterator<Item = (u64, usize)>,
) -> Option<Vec<u64>> {
    if base_direction != BaseDirection::Rtl && !text.contains(is_right_to_left) {
        return None;
    }
    let mut edges = boxes.filter(|(id, _)| InlineEdge::of(*id).is_some());
    let first = edges.next()?;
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
    let mut levels = text.char_indices().zip(analysis.bidi_levels());
    let mut is_rtl = |index: usize| match analysis.bidi_levels().is_empty() {
        true => analysis.paragraph_level().is_rtl(),
        false => (levels.by_ref())
            .find(|((at, _), _)| *at == index)
            .is_some_and(|(_, level)| level.is_rtl()),
    };
    let mut found: Vec<u64> = std::iter::once(first)
        .chain(edges)
        .filter(|(_, index)| is_rtl(*index))
        .map(|(id, _)| id)
        .collect();
    found.sort_unstable();
    Some(found)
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

    #[test]
    fn an_element_with_nothing_in_it_makes_no_line() {
        let doc = load("<div id=d><bdi> </bdi><bdo dir=rtl></bdo></div>");
        let id = doc.query_selector("#d").unwrap().unwrap();
        assert_eq!(doc.nodes[id].final_layout().size.height, 0.0);
    }

    #[test]
    fn lines_do_not_end_next_to_a_control() {
        let html = "<div id=d style='width: 1px'>ab<bdi>cd</bdi>eg <bdi>h</bdi> i</div>";
        assert_eq!(seen(&load(html), "#d"), ["abcdeg ", "h ", "i"]);
    }
}
