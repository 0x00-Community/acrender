//! acrender: the style spans of inline elements that are open while an inline root's text is built,
//! which are changed where its first line ends (`layout::first_line`).
use std::collections::HashMap;

use parley::{LineHeight, TextStyle, TreeBuilder, VerticalAlign, WhiteSpaceCollapse};

use super::build::len_with_space;
use crate::acss_to_parley;
use crate::layout::first_line::{FirstLineText, Styles};
use crate::node::TextBrush;
use crate::text_fonts::FontsOfText;
use crate::traits::node_id::NodeId;
use crate::{Node, NodeTree};

pub(super) enum Span {
    /// The text of an element with `display: contents` is its own, in the box around it
    Contents(NodeId),
    /// An inline element, and where it is in the line: the first line, then the others
    Inline(NodeId, [Option<VerticalAlign>; 2]),
}

/// The line heights that make no line higher than its baseline, by the elements whose fonts they are
/// for, in device pixels
pub(super) type NoHeights = HashMap<NodeId, f32>;

/// In documents in (limited-)quirks mode an inline element counts for the height of a line only where
/// it has text itself there (<https://quirks.spec.whatwg.org/#the-line-height-calculation-quirk>): its
/// span has no height, and its text one in it with that of the element
struct LineHeights<'a> {
    none: &'a NoHeights,
    root: NodeId,
    /// Of the root (in the first line and in the others) and of the spans that are open, with where in
    /// the text they start and how many boxes are before that
    root_lines: [LineHeight; 2],
    open: Vec<(LineHeight, usize, usize)>,
    boxes: usize,
}

impl LineHeights<'_> {
    fn none(&self, of: NodeId, scale: f32) -> LineHeight {
        LineHeight::Absolute(self.none.get(&of).map_or(0.0, |height| height / scale))
    }
}

pub(super) struct OpenSpans<'a> {
    nodes: &'a NodeTree,
    fonts: &'a FontsOfText,
    /// Whether some of the text wraps and some does not (see `breaks`)
    mixed: bool,
    root: &'a TextStyle<'static, 'static, TextBrush>,
    /// Where only what has text of its own makes a line higher: the line heights of what is open
    quirk: Option<LineHeights<'a>>,
    /// While the first line has styles of its own: what is open in it
    open: Option<Vec<Span>>,
    line: Option<FirstLineText>,
}

impl<'a> OpenSpans<'a> {
    /// The text of a root styled `root`, whose first line has the style `first_line` and ends at
    /// `end`, when it has another one
    pub(super) fn new(
        (nodes, fonts, mixed): (&'a NodeTree, &'a FontsOfText, bool),
        builder: &mut TreeBuilder<TextBrush>,
        root: &'a TextStyle<'static, 'static, TextBrush>,
        (first_line, end): (
            Option<TextStyle<'static, 'static, TextBrush>>,
            Option<(NodeId, usize)>,
        ),
        quirk: Option<(NodeId, &'a NoHeights)>,
    ) -> Self {
        let first_height = first_line.as_ref().map(|line| line.line_height);
        let quirk = quirk.map(|(id, none)| LineHeights {
            none,
            root: id,
            root_lines: [first_height.unwrap_or(root.line_height), root.line_height],
            open: Vec::new(),
            boxes: 0,
        });
        let line = first_line.map(|mut style| {
            if let Some(quirk) = &quirk {
                style.line_height = quirk.none(quirk.root, fonts.scale);
            }
            builder.push_style_span(style);
            FirstLineText::ending_at(end)
        });
        let open = line.is_some().then(Vec::new);
        Self {
            nodes,
            fonts,
            mixed,
            root,
            quirk,
            open,
            line,
        }
    }

    /// The styles of what is added now
    pub(super) fn styles(&self) -> Styles<'a> {
        Styles {
            nodes: self.nodes,
            first_line: self.open.is_some(),
        }
    }

    /// A box is next
    pub(super) fn meet_box(&mut self) {
        if let Some(quirk) = &mut self.quirk {
            quirk.boxes += 1;
        }
    }

    /// The line height of a forced break that is added now, which counts for the line where nothing is before
    /// it there (`has_line`) in the element it is in: `text` is that before it, with the last box at `last_box`
    pub(super) fn line_height_of_break(
        &self,
        has_line: bool,
        (text, last_box): (&str, Option<usize>),
    ) -> Option<LineHeight> {
        let quirk = self.quirk.as_ref()?;
        let is_after = quirk.open.last().map_or(has_line, |&(_, start, boxes)| {
            let line = text.rsplit(super::ends_line).next().map_or(0, str::len);
            let start = start.max(text.len() - line);
            // (an element with nothing in it may have a mark of no width)
            let is_mark = |c| matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}');
            let is_text =
                |c: char| !c.is_whitespace() && !is_mark(c) && !super::bidi::is_control(c);
            (quirk.boxes > boxes && last_box.is_some_and(|at| at >= start))
                || (text.get(start..)).is_some_and(|text| text.contains(is_text))
        });
        self.line_height_of_text().filter(|_| !is_after)
    }

    /// That of an element that is open at an edge of it, which counts for the line it is on where it
    /// has padding or a border
    pub(super) fn line_height_of_edge(&self, node: NodeId, end: bool) -> Option<LineHeight> {
        self.quirk.as_ref()?;
        let (start, last) = crate::node::InlineEdge::drawn_sides(self.nodes[node].style()?);
        let counts = if end { last } else { start };
        self.line_height_of_text().filter(|_| counts)
    }

    /// The line height of the text that is added now, where its spans have none of their own
    pub(super) fn line_height_of_text(&self) -> Option<LineHeight> {
        let quirk = self.quirk.as_ref()?;
        let of_root = quirk.root_lines[usize::from(self.open.is_none())];
        Some(quirk.open.last().map_or(of_root, |(height, ..)| *height))
    }

    fn add(&mut self, builder: &mut TreeBuilder<TextBrush>, span: &Span) {
        let styles = self.styles();
        let (Span::Contents(id) | Span::Inline(id, _)) = span;
        let node = &self.nodes[*id];
        let brush = styles.brush(*id);
        let shown = self.fonts.of(brush).first();
        let style = styles.of(node).map(|style| TextStyle {
            brush,
            vertical_align: match (span, styles.first_line) {
                (Span::Contents(_), _) => None,
                (Span::Inline(_, [first, _]), true) => *first,
                (Span::Inline(_, [_, others]), false) => *others,
            }
            .unwrap_or_default(),
            ..shown.styled_at(
                self.fonts.scale,
                acss_to_parley::style(*id, style, node.language(), self.fonts.scale),
                style,
            )
        });
        let mut style = style.unwrap_or_else(|| TextStyle {
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            ..Default::default()
        });
        if self.mixed {
            super::build::unwrapped(&mut style);
        }
        if let Some(quirk) = &mut self.quirk {
            quirk
                .open
                .push((style.line_height, builder.text().len(), quirk.boxes));
            style.line_height = quirk.none(*id, self.fonts.scale);
        }
        builder.push_style_span(style);
    }

    pub(super) fn push(&mut self, builder: &mut TreeBuilder<TextBrush>, span: Span) {
        self.add(builder, &span);
        if let Some(open) = &mut self.open {
            open.push(span);
        }
    }

    pub(super) fn pop(&mut self, builder: &mut TreeBuilder<TextBrush>) {
        builder.pop_style_span();
        if let Some(quirk) = &mut self.quirk {
            quirk.open.pop();
        }
        if let Some(open) = &mut self.open {
            open.pop();
        }
    }

    /// How much of the text of `node` is in the first line, when that ends in it: nothing where it
    /// ends before the node, whatever that is
    pub(super) fn end_in(&self, node: &Node) -> Option<usize> {
        self.open.as_ref()?;
        if let Some((end, at)) = self.line.as_ref()?.end {
            return (end == node.id).then_some(at);
        }
        let text = self.nodes.text_in_lines(node.id, node.text_data()?);
        let style = node.parent.and_then(|parent| self.nodes[parent].style());
        let collapses = style.is_none_or(|style| {
            acss_to_parley::white_space_collapse(style) == WhiteSpaceCollapse::Collapse
        });
        let ends = |c| match c {
            '\n' | '\r' => !collapses,
            c => matches!(c, '\u{2028}' | '\u{2029}'),
        };
        let (at, found) = text.char_indices().find(|(_, c)| ends(*c))?;
        let pair = text[at..].starts_with("\r\n");
        Some(at + found.len_utf8() + usize::from(pair))
    }

    /// `node` is next, which is no text
    pub(super) fn meet(&mut self, node: NodeId, styled: NodeId, at: usize) {
        if self.open.is_some()
            && let Some(line) = &mut self.line
        {
            line.add(node, styled, at..at);
        }
    }

    /// The first `len` bytes of the text of `node`, with the style of `styled`, were added at `start`
    pub(super) fn added(
        &mut self,
        (node, styled): (NodeId, NodeId),
        len: usize,
        start: usize,
        builder: &TreeBuilder<TextBrush>,
    ) {
        if self.open.is_some()
            && let Some(line) = &mut self.line
        {
            line.add(node, styled, start..len_with_space(builder).max(start));
            line.texts.push((node, len));
        }
    }

    /// Whether the first line has a style of its own
    pub(super) fn has_first_line(&self) -> bool {
        self.line.is_some()
    }

    /// What comes next is not in the first line
    pub(super) fn end_first_line(&mut self, builder: &mut TreeBuilder<TextBrush>) {
        let Some(open) = self.open.take() else {
            return;
        };
        for _ in 0..=open.len() {
            builder.pop_style_span();
        }
        let mut root = TextStyle {
            vertical_align: Default::default(),
            ..self.root.clone()
        };
        if let Some(quirk) = &mut self.quirk {
            root.line_height = quirk.none(quirk.root, self.fonts.scale);
            quirk.open.clear();
        }
        builder.push_style_span(root);
        for span in &open {
            self.add(builder, span);
        }
        if let Some(line) = &mut self.line {
            line.len = builder.text().len();
        }
    }

    pub(super) fn done(self, builder: &mut TreeBuilder<TextBrush>) -> Option<FirstLineText> {
        let mut line = self.line?;
        builder.pop_style_span();
        if self.open.is_some() {
            line.len = usize::MAX;
        }
        Some(line)
    }
}
