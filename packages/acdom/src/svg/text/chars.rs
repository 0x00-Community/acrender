//! The characters of a `<text>`: white space collapsed, transformed, and which element each is of

use std::ops::Range;
use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::{Direction, UnicodeBidi, WhiteSpaceCollapse};
use icu_segmenter::GraphemeClusterSegmenter;
use markup5ever::LocalName;

use super::super::build::{Builder, Cx};
use super::super::units::Length;
use super::shape::Flow;
use crate::layout::text_transform::{CaseTransform, TextTransformer};
use crate::node::{ElementData, NodeData};
use crate::{NodeId, acss_to_parley};

/// A `<text>`, or a `<tspan>`, `<textPath>` or `<a>` in it
pub(super) struct Span<'d> {
    pub node: NodeId,
    pub element: &'d ElementData,
    pub style: Arc<ComputedStyle>,
    /// none for the `<text>`
    pub parent: Option<usize>,
    /// what is in it, in order
    pub parts: Vec<Part>,
    /// the characters in it
    pub chars: Range<usize>,
}

impl Span<'_> {
    pub fn is_path(&self) -> bool {
        &*self.element.name.local == "textPath"
    }
}

pub(super) enum Part {
    /// characters of its own
    Chars(Range<usize>),
    Span(usize),
}

#[derive(Clone, Copy)]
pub(super) struct Char {
    /// where it starts in the text
    pub at: usize,
    pub span: usize,
    /// the author wrote it, so positions are counted for it; a bidi control `unicode-bidi` stands
    /// for is not
    pub counts: bool,
}

/// The text of a `<text>`
pub(super) struct Content<'d> {
    pub text: String,
    pub chars: Vec<Char>,
    /// parents before their children
    pub spans: Vec<Span<'d>>,
}

impl Content<'_> {
    /// The characters of span `index` that positions are counted for
    pub fn counted(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        let range = self.spans[index].chars.clone();
        range.filter(|&i| self.chars[i].counts)
    }

    /// The span `index` and those it is in, inside out
    pub fn around(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(index), |&at| self.spans[at].parent)
    }

    fn push(&mut self, c: char, span: usize, counts: bool) {
        self.chars.push(Char {
            at: self.text.len(),
            span,
            counts,
        });
        self.text.push(c);
    }

    fn remove(&mut self, index: usize) {
        let at = self.chars.remove(index).at;
        let bytes = self.text.remove(at).len_utf8();
        for c in &mut self.chars[index..] {
            c.at -= bytes;
        }
        let shorten = |range: &mut Range<usize>| {
            range.start -= usize::from(range.start > index);
            range.end -= usize::from(range.end > index);
        };
        for span in &mut self.spans {
            shorten(&mut span.chars);
            for part in &mut span.parts {
                if let Part::Chars(range) = part {
                    shorten(range);
                }
            }
        }
    }
}

/// An element whose content is being collected
struct Open {
    /// how many of its characters `x` or `y` positions, and how many it has had
    positioned: usize,
    counted: usize,
    /// what opens and closes its embedding, override or isolate
    controls: (&'static str, &'static str),
}

/// How many bidi controls may be put around the chunks of one text: each closes and opens those of
/// all the elements around it
const MAX_CONTROLS: usize = 1 << 16;

/// Where text that is positioned apart from what is before it starts
struct Chunks {
    /// the elements around the next character, from the `<text>` in
    open: Vec<Open>,
    /// what opens the isolate around text that is positioned apart from what is before it, and
    /// whether one is open
    isolate: &'static str,
    isolated: bool,
    /// the next character starts such text
    apart: bool,
    /// how many bidi controls this took
    controls: usize,
}

/// What collecting goes on from one text node to the next with
struct Collector {
    chunks: Chunks,
    transformer: TextTransformer,
    /// the last character is white space that takes in what collapses after it; so does the start
    after_space: bool,
    /// the last character that is such white space, which goes when nothing comes after it
    space: Option<usize>,
}

/// The control characters `unicode-bidi` stands for around the content of an inline element (CSS
/// Writing Modes 4 §2.4.2)
fn bidi_controls(style: &ComputedStyle) -> (&'static str, &'static str) {
    let rtl = *style.groups.direction() == Direction::Rtl;
    let pick = |ltr, rtl_one| if rtl { rtl_one } else { ltr };
    match style.groups.unicode_bidi() {
        UnicodeBidi::Normal => ("", ""),
        UnicodeBidi::Embed => (pick("\u{202a}", "\u{202b}"), "\u{202c}"),
        UnicodeBidi::Isolate => (pick("\u{2066}", "\u{2067}"), "\u{2069}"),
        UnicodeBidi::BidiOverride => (pick("\u{202d}", "\u{202e}"), "\u{202c}"),
        UnicodeBidi::IsolateOverride => (
            pick("\u{2068}\u{202d}", "\u{2068}\u{202e}"),
            "\u{202c}\u{2069}",
        ),
        UnicodeBidi::Plaintext => ("\u{2068}", "\u{2069}"),
    }
}

/// The same for the `<text>` itself, whose direction is the paragraph's
fn own_bidi_controls(style: &ComputedStyle) -> (&'static str, &'static str) {
    match style.groups.unicode_bidi() {
        UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride => {
            match style.groups.direction() {
                Direction::Ltr => ("\u{202d}", "\u{202c}"),
                Direction::Rtl => ("\u{202e}", "\u{202c}"),
            }
        }
        _ => ("", ""),
    }
}

impl<'d> Builder<'d> {
    /// The characters of the `<text>` element `node`; `None` when there are none
    pub(super) fn characters(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Content<'d>> {
        let mut content = Content {
            text: String::new(),
            chars: Vec::new(),
            spans: Vec::new(),
        };
        let mut collector = Collector {
            chunks: Chunks {
                open: Vec::new(),
                isolate: match style.groups.direction() {
                    Direction::Ltr => "\u{2066}",
                    Direction::Rtl => "\u{2067}",
                },
                isolated: false,
                apart: false,
                controls: 0,
            },
            transformer: TextTransformer::default(),
            after_space: true,
            space: None,
        };
        self.span(
            (node, element, style.clone()),
            None,
            cx,
            &mut content,
            &mut collector,
        );
        if let Some(space) = collector.space {
            content.remove(space);
        }
        (!content.chars.is_empty()).then_some(content)
    }

    fn span(
        &mut self,
        (node, element, style): (NodeId, &'d ElementData, Arc<ComputedStyle>),
        parent: Option<usize>,
        cx: &Cx<'_>,
        out: &mut Content<'d>,
        collector: &mut Collector,
    ) {
        let index = out.spans.len();
        let start = out.chars.len();
        let (open, close) = match parent {
            Some(_) => bidi_controls(&style),
            None => own_bidi_controls(&style),
        };
        out.spans.push(Span {
            node,
            element,
            style: style.clone(),
            parent,
            parts: Vec::new(),
            chars: start..start,
        });
        if let Some(parent) = parent {
            out.spans[parent].parts.push(Part::Span(index));
        }
        open.chars().for_each(|c| out.push(c, index, false));
        let is_path = out.spans[index].is_path();
        collector.chunks.apart |= is_path;
        collector.chunks.open.push(Open {
            positioned: positioned(out, index),
            counted: 0,
            controls: (open, close),
        });
        let doc = self.doc;
        for &child in &doc.nodes[node].children {
            match &doc.nodes[child].data {
                NodeData::Text(text) => {
                    let from = out.chars.len();
                    let lang = doc.nodes[node].language();
                    collector.add(&text.content, &style, lang, index, out);
                    if out.chars.len() > from {
                        let range = from..out.chars.len();
                        out.spans[index].parts.push(Part::Chars(range));
                    }
                }
                NodeData::Element(_) => {
                    let Some(shown) = self.shown_in_text(child, element, &style, cx) else {
                        continue;
                    };
                    self.deeper(|this| this.span(shown, Some(index), cx, out, collector));
                }
                _ => {}
            }
        }
        close.chars().for_each(|c| out.push(c, index, false));
        collector.chunks.open.pop();
        collector.chunks.apart |= is_path;
        out.spans[index].chars.end = out.chars.len();
    }

    /// The element `node`, a child of `parent` in a `<text>`, when it is rendered there
    #[allow(clippy::type_complexity)]
    fn shown_in_text(
        &mut self,
        node: NodeId,
        parent: &ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<(NodeId, &'d ElementData, Arc<ComputedStyle>)> {
        let element = self.svg_element(node)?;
        let shown = match &*element.name.local {
            "tspan" | "a" => true,
            "textPath" => matches!(&*parent.name.local, "text" | "a"),
            _ => false,
        };
        if !shown || !self.may_go_deeper() || !self.passes_conditions(element) {
            return None;
        }
        let style = self.style(node, style, cx.copy)?;
        (!style.is_display_none()).then_some((node, element, style))
    }
}

impl Collector {
    fn add(
        &mut self,
        text: &str,
        style: &ComputedStyle,
        lang: Option<&str>,
        span: usize,
        out: &mut Content<'_>,
    ) {
        let transform = CaseTransform::from_style(style, lang);
        let preceding = if self.after_space { "" } else { &*out.text };
        let text = self
            .transformer
            .transform_after(text, &transform, preceding);
        let collapses = matches!(
            style.groups.white_space_collapse(),
            WhiteSpaceCollapse::Collapse
                | WhiteSpaceCollapse::Discard
                | WhiteSpaceCollapse::PreserveBreaks
        );
        for c in text.chars() {
            // there is one line: a break that is kept is a space (SVG 2 §11.7.2)
            let blank = matches!(
                c,
                ' ' | '\t' | '\n' | '\r' | '\x0c' | '\x0b' | '\u{2028}' | '\u{2029}'
            );
            if blank && collapses {
                if !self.after_space {
                    self.chunks.start(' ', span, out);
                    self.space = Some(out.chars.len());
                    out.push(' ', span, true);
                    self.after_space = true;
                }
                continue;
            }
            self.after_space = false;
            self.space = None;
            self.chunks.start(c, span, out);
            out.push(if blank { ' ' } else { c }, span, true);
        }
    }
}

impl Chunks {
    /// Before a character of `span`: one that is positioned apart starts text whose order is its own
    /// (SVG 2 §11.5: a text chunk), so that is isolated from the rest and shaped apart from it
    fn start(&mut self, c: char, span: usize, out: &mut Content<'_>) {
        let mut apart = self.apart;
        for open in &mut self.open {
            apart |= open.counted < open.positioned;
            open.counted += 1;
        }
        if !out.chars.is_empty() && (!apart || goes_with(c, out)) {
            return;
        }
        self.apart = false;
        if out.chars.is_empty() || self.controls >= MAX_CONTROLS {
            return;
        }
        let close = self.open.iter().rev().map(|open| open.controls.1);
        let end = if self.isolated { "\u{2069}" } else { "" };
        let open = self.open.iter().map(|open| open.controls.0);
        let from = out.chars.len();
        for controls in close.chain([end, self.isolate]).chain(open) {
            controls.chars().for_each(|c| out.push(c, span, false));
        }
        self.controls += out.chars.len() - from;
        self.isolated = true;
    }
}

/// Whether `c` is part of the grapheme `content` ends in, which is not taken apart
fn goes_with(c: char, content: &Content<'_>) -> bool {
    /// how much of the text decides it: more than any sequence that is one symbol has
    const CONTEXT: usize = 16;
    let from = content.chars[content.chars.len().saturating_sub(CONTEXT)].at;
    let mut text = content.text[from..].to_string();
    let end = text.len();
    text.push(c);
    let mut boundaries = GraphemeClusterSegmenter::new().segment_str(&text);
    boundaries.all(|boundary| boundary != end)
}

/// How many characters of span `index` its `x` or `y` positions: on a path, only what is along it
fn positioned(content: &Content<'_>, index: usize) -> usize {
    let element = content.spans[index].element;
    if !matches!(&*element.name.local, "text" | "tspan") {
        return 0;
    }
    let count = |name: &str| {
        let list = element.attr(LocalName::from(name)).map(Length::list);
        list.map_or(0, |list| list.len())
    };
    let on_path = content.around(index).any(|i| content.spans[i].is_path());
    let flow = Flow::of(&content.spans[0].style);
    match (on_path, flow) {
        (false, _) => count("x").max(count("y")),
        (true, Flow::Horizontal) => count("x"),
        (true, _) => count("y"),
    }
}

/// The direction of the paragraph a `<text>` styled `style` is
pub(super) fn base_direction(style: &ComputedStyle) -> acss_to_parley::parley::BaseDirection {
    acss_to_parley::base_direction(style)
}
