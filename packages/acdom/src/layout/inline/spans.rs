//! acrender: the style spans of inline elements that are open while an inline root's text is built,
//! which are changed where its first line ends (`layout::first_line`).
use parley::{TextStyle, TreeBuilder, VerticalAlign, WhiteSpaceCollapse};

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

pub(super) struct OpenSpans<'a> {
    nodes: &'a NodeTree,
    fonts: &'a FontsOfText,
    /// Whether some of the text wraps and some does not (see `breaks`)
    mixed: bool,
    root: &'a TextStyle<'static, 'static, TextBrush>,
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
    ) -> Self {
        let line = first_line.map(|style| {
            builder.push_style_span(style);
            FirstLineText::ending_at(end)
        });
        let open = line.is_some().then(Vec::new);
        Self {
            nodes,
            fonts,
            mixed,
            root,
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

    fn add(&self, builder: &mut TreeBuilder<TextBrush>, span: &Span) {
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
                acss_to_parley::style(*id, style, node.language()),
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
        builder.push_style_span(TextStyle {
            vertical_align: Default::default(),
            ..self.root.clone()
        });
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
