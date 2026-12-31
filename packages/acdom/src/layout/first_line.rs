//! acrender: `::first-line` (css-pseudo-4 §2.1).
//!
//! What the first line of a block container shows has the styles it would have in an element around
//! that line alone. The line is one of the lines of an inline root, the block itself or the first
//! box in it. What it holds follows from where it ends, which follows from its styles: the text of
//! such a root is built with the styles of the first line up to its first forced break, its first
//! line is broken, and when more follows on the next one the text is built again with the styles of
//! the first line up to there ([`FirstLineText`], `inline::layout`).
//!
//! The styles are worked out before the text is built ([`BaseDocument::resolve_first_lines`]), for
//! every inline element of the root: which of them the line has in it is not known then. Which block
//! styles the line and what the styles do not reach is as in Chrome 159.
use crate::maps::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::Float;

use super::damage::ALL_DAMAGE;
use super::display::{Display, DisplayInside, DisplayOutside};
use super::replaced::is_inline_box_element;
use super::text_transform::{CaseTransform, TextTransformer};
use crate::node::{NodeFlags, TextBrush, TextLayout};
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, Node, NodeData, NodeTree};

#[derive(Default)]
pub(crate) struct FirstLines {
    /// The elements acss has a `::first-line` style for. One that is no longer in the tree is
    /// dropped by the next resolve
    blocks: HashSet<NodeId>,
    /// The inline roots whose first line is that of a block, each with what has a style in it
    roots: HashMap<NodeId, Vec<NodeId>>,
    /// The styles those have in the first line
    styles: HashMap<NodeId, Arc<ComputedStyle>>,
    /// Whether styles or boxes changed since they were worked out
    stale: bool,
}

/// What the first line of an inline root's text has of it
#[derive(Clone, Debug, Default)]
pub(crate) struct FirstLineText {
    /// Where the first line ends: the node, and the byte of its text, what comes next starts at.
    /// `None` where a forced break ends it, or the text does
    pub end: Option<(NodeId, usize)>,
    /// The text nodes in it, with how many bytes of each are, after its first letter
    pub texts: Vec<(NodeId, usize)>,
    /// How much of the built text is in it
    pub len: usize,
    /// The nodes that were added to it, each with the element whose style its text has and where in
    /// the built text it is
    steps: Vec<(NodeId, NodeId, Range<usize>)>,
}

impl FirstLines {
    pub(crate) fn is_styled(&self, element: NodeId) -> bool {
        self.blocks.contains(&element)
    }
}

impl FirstLineText {
    pub(super) fn ending_at(end: Option<(NodeId, usize)>) -> Self {
        Self {
            end,
            ..Self::default()
        }
    }

    pub(super) fn add(&mut self, node: NodeId, styled: NodeId, range: Range<usize>) {
        self.steps.push((node, styled, range));
    }
}

/// The styles the text of an inline root is built with
#[derive(Clone, Copy)]
pub(super) struct Styles<'a> {
    pub nodes: &'a NodeTree,
    /// Those of the first line
    pub first_line: bool,
}

impl<'a> Styles<'a> {
    pub(super) fn of(self, node: &'a Node) -> Option<&'a Arc<ComputedStyle>> {
        let first = self
            .first_line
            .then(|| self.nodes.first_line_style(node.id));
        first.flatten().or_else(|| node.style())
    }

    pub(super) fn brush(self, id: NodeId) -> TextBrush {
        let first_line = self.first_line && self.nodes.first_line_style(id).is_some();
        TextBrush { id, first_line }
    }
}

impl NodeTree {
    /// The style of `node` in the first line it is in
    pub(crate) fn first_line_style(&self, node: NodeId) -> Option<&Arc<ComputedStyle>> {
        self.first_lines.styles.get(&node)
    }

    /// Whether the first line of the inline root `root` has styles of its own
    pub(crate) fn has_first_line(&self, root: NodeId) -> bool {
        self.first_lines.roots.contains_key(&root)
    }

    /// How much of the text node `text`, after its first letter, is in the first line of `root` with
    /// styles that has
    pub(crate) fn in_first_line(&self, root: NodeId, text: NodeId) -> Option<usize> {
        if !self.has_first_line(root) {
            return None;
        }
        let lines = self
            .get(root)?
            .element_data()?
            .inline_layout_data
            .as_deref()?;
        let texts = &lines.first_line.as_ref()?.texts;
        let (_, len) = texts.iter().find(|(node, _)| *node == text)?;
        Some(*len)
    }
}

impl BaseDocument {
    /// The style of the text drawn with `brush`: that of its element, or the one that has in the
    /// first line of its block
    pub fn text_style(&self, brush: TextBrush) -> Option<&Arc<ComputedStyle>> {
        let node = self.nodes.get(brush.id)?;
        let first_line = brush.first_line;
        let nodes = &self.nodes;
        Styles { nodes, first_line }.of(node)
    }

    /// Whether the first line of the inline root `root` has styles of its own
    pub fn has_first_line(&self, root: NodeId) -> bool {
        self.nodes.has_first_line(root)
    }

    /// The ascent and descent (CSS px) of the font that the first line of `root` has a style for
    pub fn first_line_font(&self, root: NodeId) -> Option<(f32, f32)> {
        let style = self.nodes.first_line_style(root)?;
        let mut fonts = (self.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
        let line = crate::font_metrics::text_line(&mut fonts, style, self.viewport.scale());
        Some((line.ascent, line.descent))
    }

    /// acss's `::first-line` style of `element` is another
    pub(crate) fn note_first_line(&mut self, element: NodeId) {
        let pseudo = acss::Pseudo::FirstLine;
        let id = crate::acss_sync::id(element);
        let styled = (self.acss.engine.borrow().pseudo_style(id, pseudo)).is_some();
        let blocks = &mut self.nodes.first_lines.blocks;
        match styled {
            true => blocks.insert(element),
            false => blocks.remove(&element),
        };
        self.nodes.first_lines.stale = true;
    }

    /// Styles or boxes changed
    pub(crate) fn first_lines_changed(&mut self) {
        self.nodes.first_lines.stale = true;
        self.nodes.text_box_trims.changed();
    }

    /// The inline root whose first line is that of `block`
    fn first_line_root(&self, block: NodeId) -> Option<NodeId> {
        let node = self.nodes.get(block)?;
        if !node.flags.is_in_document() || node.style().is_none() {
            return None;
        }
        let mut at = block;
        let mut split = false;
        loop {
            let node = &self.nodes[at];
            // (a block in an inline element is not of the block's first line)
            if split && !node.is_anonymous() && !node.flags.contains(NodeFlags::IS_SPLIT_INLINE) {
                return None;
            }
            split = node.flags.contains(NodeFlags::IS_SPLIT_INLINE);
            if node.flags.is_inline_root() {
                return Some(at);
            }
            let children = node.layout_children.borrow();
            let in_flow = |child: &NodeId| {
                self.nodes.get(*child).is_some_and(|child| {
                    let floats = |style: &ComputedStyle| *style.groups.float() != Float::None;
                    !child.is_out_of_flow() && !child.style().is_some_and(|style| floats(style))
                })
            };
            let first = children.as_ref()?.iter().copied().find(in_flow)?;
            let child = &self.nodes[first];
            if child.is_in_split_inline() {
                return None;
            }
            let display = child.display_style()?;
            let is_block = matches!(
                (display.outside(), display.inside()),
                (
                    DisplayOutside::Block,
                    DisplayInside::Flow | DisplayInside::FlowRoot
                )
            ) || child.flags.contains(NodeFlags::IS_SPLIT_INLINE);
            let replaced = child.element_data().is_some_and(is_inline_box_element);
            if !is_block || replaced || self.nodes.first_lines.blocks.contains(&first) {
                return None;
            }
            at = first;
        }
    }

    /// The style of the first letter of `block`, in the first line of that, when it has one of its own;
    /// `inside`: the element the letter's text is in
    pub(crate) fn first_letter_in_line(
        &self,
        block: NodeId,
        inside: NodeId,
    ) -> Option<Arc<ComputedStyle>> {
        let id = crate::acss_sync::id;
        let mut engine = self.acss.engine.borrow_mut();
        let mut style = engine.pseudo_style(id(block), acss::Pseudo::FirstLine)?;
        let mut between = Vec::new();
        let mut at = inside;
        while at != block {
            between.push(at);
            at = self.nodes.get(at)?.parent?;
        }
        let facts = crate::acss_sync::Facts(self);
        for node in between.into_iter().rev() {
            style = engine.style_in(&facts, id(node), &style)?;
        }
        engine.pseudo_style_in(&facts, id(block), acss::Pseudo::FirstLetter, &style)
    }

    /// Adds to `styles` those that `root`, whose first line is that of `block`, and what is in its
    /// lines have there. Which these are
    fn first_line_styles(
        &self,
        (block, root): (NodeId, NodeId),
        styles: &mut HashMap<NodeId, Arc<ComputedStyle>>,
    ) -> Option<Vec<NodeId>> {
        let facts = crate::acss_sync::Facts(self);
        let id = crate::acss_sync::id;
        let mut engine = self.acss.engine.borrow_mut();
        let line = engine.pseudo_style(id(block), acss::Pseudo::FirstLine)?;
        styles.insert(root, line.clone());
        let mut styled = vec![root];
        let inside = |node: &Node, style: &Arc<ComputedStyle>, pending: &mut Vec<_>| {
            let children = self.nodes.inline_content(root, node).into_iter();
            let from = pending.len();
            pending.extend(children.map(|child| (child, style.clone())));
            pending[from..].reverse();
        };
        let mut pending = Vec::new();
        inside(&self.nodes[root], &line, &mut pending);
        while let Some((at, parent)) = pending.pop() {
            let node = &self.nodes[at];
            let (NodeData::Element(element) | NodeData::AnonymousBlock(element)) = &node.data
            else {
                continue;
            };
            let display = node.display_style().unwrap_or(Display::inline());
            let inline = (display.outside(), display.inside())
                == (DisplayOutside::Inline, DisplayInside::Flow)
                && !is_inline_box_element(element);
            if !inline && !display.is_contents() || node.is_out_of_flow() || node.is_in_top_layer()
            {
                continue;
            }
            let style = match &node.data {
                NodeData::Element(_) => engine.style_in(&facts, id(at), &parent),
                _ => {
                    let of = node.parent.and_then(|parent| self.nodes.get(parent));
                    let of = of.and_then(|of| Some((of.id, of.element_data()?)));
                    let pseudo = of.and_then(|(of, data)| match at {
                        at if data.before == Some(at) => Some((of, acss::Pseudo::Before)),
                        at if data.after == Some(at) => Some((of, acss::Pseudo::After)),
                        at if self.nodes.initial_letter(at).is_some() => None,
                        at => {
                            let block = self.nodes.first_letters.block_of(at)?;
                            Some((block, acss::Pseudo::FirstLetter))
                        }
                    });
                    pseudo.and_then(|(of, pseudo)| {
                        engine.pseudo_style_in(&facts, id(of), pseudo, &parent)
                    })
                }
            };
            let Some(style) = style else { continue };
            inside(node, &style, &mut pending);
            styles.insert(at, style);
            styled.push(at);
        }
        Some(styled)
    }

    /// Works out what the first lines of blocks look like, once the boxes are built. Whether text is
    /// to be built again that was not going to be
    pub(crate) fn resolve_first_lines(&mut self) -> bool {
        let lines = &mut self.nodes.first_lines;
        if lines.blocks.is_empty() && lines.roots.is_empty() {
            return false;
        }
        if !std::mem::take(&mut lines.stale) {
            return false;
        }
        let mut blocks = std::mem::take(&mut self.nodes.first_lines.blocks);
        blocks.retain(|&block| self.nodes.contains_key(block));
        self.nodes.first_lines.blocks = blocks;
        let mut roots = HashMap::default();
        let mut styles = HashMap::default();
        for &block in &self.nodes.first_lines.blocks {
            let Some(root) = self.first_line_root(block) else {
                continue;
            };
            if let Some(styled) = self.first_line_styles((block, root), &mut styles) {
                roots.insert(root, styled);
            }
        }
        let old = &self.nodes.first_lines;
        let same = |node: &NodeId| match (old.styles.get(node), styles.get(node)) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new) || old.same_with(new, &mut |_, _| true),
            (None, None) => true,
            _ => false,
        };
        let gone = old.roots.keys().filter(|root| !roots.contains_key(root));
        let changed = roots.iter().filter(|(root, styled)| {
            old.roots.get(root) != Some(styled) || !styled.iter().all(same)
        });
        let changed: Vec<NodeId> = gone.chain(changed.map(|(root, _)| root)).copied().collect();
        self.pending_style_image_nodes.extend(&changed);
        let lines = &mut self.nodes.first_lines;
        lines.roots = roots;
        lines.styles = styles;
        let tasks = self.deferred_construction_nodes.iter();
        let pending: HashSet<NodeId> = tasks.map(|task| task.node_id).collect();
        let mut again = false;
        for root in changed {
            let Some(node) = self.nodes.get(root) else {
                continue;
            };
            if pending.contains(&root) || !node.flags.is_inline_root() {
                continue;
            }
            let damaged = match node.is_anonymous() {
                true => node.parent,
                false => Some(root),
            };
            if let Some(node) = damaged.and_then(|id| self.nodes.get_mut(id)) {
                node.insert_damage(ALL_DAMAGE);
                again = true;
            }
        }
        again
    }
}

/// Where in its nodes the `at`th byte of `text`, the end of its first line, is; `None` when nothing
/// that has another style comes after it
pub(super) fn end_of(nodes: &NodeTree, text: &TextLayout, at: usize) -> Option<(NodeId, usize)> {
    let line = text.first_line.as_ref()?;
    if at >= line.len {
        return None;
    }
    for (node, styled, range) in &line.steps {
        if range.start >= at {
            return Some((*node, 0));
        }
        if range.end > at {
            let node = &nodes[*node];
            let data = node.text_data()?;
            let source = nodes.text_in_lines(node.id, data);
            let styled = &nodes[*styled];
            let first_line = true;
            let transform = (Styles { nodes, first_line }.of(styled))
                .map_or(CaseTransform::NONE, |style| {
                    CaseTransform::from_style(style, styled.language())
                });
            let before = &text.text[..range.start];
            let is_added = |at: usize| text.bidi_controls.binary_search(&at).is_ok();
            let built = &text.text[range.start..at];
            let built = built
                .char_indices()
                .filter(|(index, c)| *c != '\u{fffc}' && !is_added(range.start + index))
                .map(|(_, c)| c);
            return Some((node.id, source_len(source, &transform, before, built)));
        }
    }
    None
}

/// How much of `source` is `built`, shown after `before` as `transform` says and without the white
/// space that collapsed
fn source_len(
    source: &str,
    transform: &CaseTransform,
    before: &str,
    built: impl Iterator<Item = char>,
) -> usize {
    let mut transformer = TextTransformer::default();
    let shown = transformer.transform_after(source, transform, before);
    let mut rest = shown.chars();
    for c in built {
        loop {
            let at = rest.clone();
            let Some(next) = rest.next() else { break };
            let is_capital = || next.to_uppercase().next() == Some(c);
            if next == c || c == ' ' && next.is_ascii_whitespace() || is_capital() {
                break;
            }
            if !next.is_ascii_whitespace() {
                // (what the text has beside that of the node)
                rest = at;
                break;
            }
        }
    }
    let len = shown.len() - rest.as_str().len();
    if shown == source {
        return len;
    }
    let ends: Vec<usize> = (source.char_indices().map(|(at, _)| at))
        .chain([source.len()])
        .collect();
    let nth = ends.partition_point(|&end| {
        let mut transformer = TextTransformer::default();
        let shown = transformer.transform_after(&source[..end], transform, before);
        shown.len() < len
    });
    ends.get(nth).copied().unwrap_or(source.len())
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn load(css: &str, html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let style =
            "body { margin: 0; font: 20px/20px monospace } #a { width: 240px } p { margin: 0 }";
        let html = format!("<style>{style} {css}</style>{html}");
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.query_selector(&format!("#{id}")).unwrap().unwrap()
    }

    /// What is on the lines of the inline root that has `text` in it, with `^` before what has the
    /// styles of the first line, and how high each is
    fn lines(doc: &BaseDocument, text: &str) -> Vec<(String, f32)> {
        let found = doc.nodes.iter().find(|(_, node)| {
            node.text_data()
                .is_some_and(|data| data.content.contains(text))
                && node.inline_root_ancestor().is_some()
        });
        let root = found.unwrap().1.inline_root_ancestor().unwrap();
        let lines = root
            .element_data()
            .unwrap()
            .inline_layout_data
            .as_ref()
            .unwrap();
        let of_line = |line: parley::Line<'_, crate::node::TextBrush>| {
            let mut shown = String::new();
            let mut first = false;
            for run in line.items().filter_map(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(run) => Some(run),
                parley::PositionedLayoutItem::InlineBox(_) => None,
            }) {
                if run.style().brush.first_line && !std::mem::replace(&mut first, true) {
                    shown.push('^');
                }
            }
            shown.push_str(lines.text[line.text_range()].trim());
            (shown, line.metrics().line_height)
        };
        lines.layout.lines().map(of_line).collect()
    }

    fn shown(css: &str, html: &str) -> Vec<(String, f32)> {
        lines(&load(css, html), "aaa")
    }

    fn of(lines: &[(&str, f32)]) -> Vec<(String, f32)> {
        lines
            .iter()
            .map(|(text, height)| (text.to_string(), *height))
            .collect()
    }

    const TEXT: &str = "aaa bbb ccc ddd eee fff ggg hhh";
    const LARGE: &str = "#a::first-line { font-size: 30px }";

    /// As in Chrome 159: Go Mono is 12px a character at 20px, 18px at 30px
    #[test]
    fn the_first_line_ends_where_its_own_style_has_it() {
        let html = format!("<div id=a>{TEXT}</div>");
        assert_eq!(
            shown(LARGE, &html),
            of(&[("^aaa bbb ccc", 20.0), ("ddd eee fff ggg hhh", 20.0)])
        );
        let css = "#a::first-line { font-size: 10px; line-height: 14px }";
        assert_eq!(
            shown(css, &html),
            of(&[("^aaa bbb ccc ddd eee fff ggg hhh", 14.0)])
        );
        let css = "#a::first-line { line-height: 40px; color: red }";
        assert_eq!(
            shown(css, &html),
            of(&[("^aaa bbb ccc ddd eee", 40.0), ("fff ggg hhh", 20.0)])
        );
        let css = "#a::first-line { text-transform: uppercase; letter-spacing: 12px }";
        assert_eq!(
            shown(css, "<div id=a>aaa ßb ccc ddd</div>"),
            of(&[("^AAA SSB", 20.0), ("ccc ddd", 20.0)])
        );
        let html = "<div id=a>aaa bbb<br>ccc</div>";
        assert_eq!(shown(LARGE, html), of(&[("^aaa bbb", 20.0), ("ccc", 20.0)]));
        let html = "<div id=a style='white-space: pre'>aaa bbb\nccc</div>";
        assert_eq!(shown(LARGE, html), of(&[("^aaa bbb", 20.0), ("ccc", 20.0)]));
    }

    #[test]
    fn what_is_in_the_line_inherits_from_it() {
        let html = "<div id=a>aaa <b style='font-size: .5em'>bbb ccc ddd eee fff</b> ggg</div>";
        let doc = load(LARGE, html);
        // 4 characters of 18px and 19 of 9px; the smaller text is in the middle of its 20px, too
        let expected = of(&[("^aaa bbb ccc ddd eee", 26.0), ("fff ggg", 24.0)]);
        assert_eq!(lines(&doc, "aaa"), expected);
        let b = doc.query_selector("b").unwrap().unwrap();
        let size = |first_line| {
            let brush = crate::node::TextBrush { id: b, first_line };
            crate::acss_to_parley::font_size(doc.text_style(brush).unwrap())
        };
        assert_eq!((size(true), size(false)), (15.0, 10.0));
        let html =
            "<div id=a>aaa <b style='font-size: 10px; line-height: 0'>bbb</b> ccc dddd</div>";
        assert_eq!(
            shown(LARGE, html),
            of(&[("^aaa bbb ccc", 20.0), ("dddd", 20.0)])
        );
    }

    /// As in Chrome 159
    #[test]
    fn which_line_it_is() {
        let first = |html: &str| shown(LARGE, html)[0].0.starts_with('^');
        assert!(first("<div id=a><p>aaa</p></div>"));
        assert!(first(
            "<div id=a><p style='float: left'>x</p><p>aaa</p></div>"
        ));
        assert!(first(
            "<div id=a><p style='position: absolute'>x</p><p>aaa</p></div>"
        ));
        assert!(first("<ul id=a><li>aaa</ul>"));
        assert!(first("<table><td id=a>aaa</table>"));
        assert!(first("<div id=a>aaa<p>x</p></div>"));
        assert!(first("<span id=a style='display: inline-block'>aaa</span>"));
        assert!(!first("<div id=a><p></p><p>aaa</p></div>"));
        assert!(!first("<div id=a><p>x</p>aaa</div>"));
        assert!(!first("<div id=a><table><td>aaa</table></div>"));
        assert!(!first("<div id=a><p style='display: flex'>aaa</p></div>"));
        assert!(!first("<div id=a><span><p>aaa</p></span></div>"));
        assert!(!first("<div id=a style='display: flex'>aaa</div>"));
        assert!(!first("<span id=a>aaa</span>"));
    }

    #[test]
    fn it_follows_changes() {
        let mut doc = load(LARGE, &format!("<div id=a><p id=b>{TEXT}</p></div>"));
        let large = of(&[("^aaa bbb ccc", 20.0), ("ddd eee fff ggg hhh", 20.0)]);
        let plain = of(&[("aaa bbb ccc ddd eee", 20.0), ("fff ggg hhh", 20.0)]);
        assert_eq!(lines(&doc, "aaa"), large);
        let (a, b) = (by_id(&doc, "a"), by_id(&doc, "b"));
        doc.set_style_property(a, "width", "400px");
        doc.resolve(0.0);
        let wide = of(&[("^aaa bbb ccc ddd eee", 20.0), ("fff ggg hhh", 20.0)]);
        assert_eq!(lines(&doc, "aaa"), wide);
        doc.set_style_property(a, "width", "240px");
        doc.resolve(0.0);
        assert_eq!(lines(&doc, "aaa"), large);
        // another block comes first
        let other = doc.mutate().deep_clone_node(b);
        doc.mutate().insert_nodes_before(b, &[other]);
        let text = doc.nodes[other].children[0];
        doc.mutate().set_node_text(text, "xx");
        doc.resolve(0.0);
        assert_eq!(lines(&doc, "aaa"), plain);
        assert_eq!(lines(&doc, "xx"), of(&[("^xx", 20.0)]));
        doc.mutate().remove_and_drop_node(other);
        doc.resolve(0.0);
        assert_eq!(lines(&doc, "aaa"), large);
        let style = doc.query_selector("style").unwrap().unwrap();
        let rules = doc.nodes[style].children[0];
        let css = doc.nodes[rules]
            .text_data()
            .unwrap()
            .content
            .replace("30px", "20px");
        doc.mutate().set_node_text(rules, &css);
        doc.resolve(0.0);
        assert_eq!(lines(&doc, "aaa")[0].0, "^aaa bbb ccc ddd eee");
        doc.mutate()
            .set_node_text(rules, &css.replace("::first-line", "::selection"));
        doc.resolve(0.0);
        assert_eq!(lines(&doc, "aaa"), plain);
    }

    #[test]
    fn a_text_is_shown_as_its_lines_have_it() {
        let css = "#a::first-line { text-transform: uppercase }";
        let doc = load(css, "<div id=a>aaa ßbb ccc ddd eee fff</div>");
        let text = doc.nodes[by_id(&doc, "a")].children[0];
        let node = &doc.nodes[text];
        let content = node.text_data().unwrap().content.to_string();
        assert_eq!(node.text_as_shown(&content, ""), "AAA SSBB CCC DDD eee fff");
        let from = content.find("ddd").unwrap();
        assert_eq!(node.text_as_shown_from(from, "ddd eee", ""), "ddd eee");
    }

    #[test]
    #[cfg(feature = "floats")]
    fn the_first_line_is_beside_its_floats_once() {
        let float = "<u style='float: left; width: 60px; height: 30px'></u>";
        let html = format!("<div id=a>aaa {float}bbb ccc ddd eee fff ggg</div>");
        let doc = load(LARGE, &html);
        assert_eq!(
            lines(&doc, "aaa"),
            of(&[("^aaa bbb", 20.0), ("ccc ddd eee", 20.0), ("fff ggg", 20.0)])
        );
        let float = doc.query_selector("u").unwrap().unwrap();
        let place = doc.nodes[float].final_layout().location;
        assert_eq!((place.x, place.y), (0.0, 0.0));
        // a first line that goes below a float stays there
        let float = "<u style='float: left; width: 200px; height: 30px'></u>";
        let doc = load(LARGE, &format!("<div id=a>{float}aaaaaa bbb ccc ddd</div>"));
        let a = by_id(&doc, "a");
        assert_eq!(doc.nodes[a].final_layout().size.height, 70.0);
        assert_eq!(lines(&doc, "aaa").len(), 2);
    }

    #[test]
    fn its_background_has_images_of_its_own() {
        let css = "#a { background-image: url('https://a.test/a.png') } \
                   #a::first-line { background-image: none, url('https://a.test/b.png') }";
        let doc = load(css, "<div id=a>aaa</div><div id=b>x</div>");
        let images = |id| {
            let data = doc.nodes[by_id(&doc, id)].element_data().unwrap();
            let url = |image: &Option<crate::node::ImageResourceData>| {
                image.as_ref().map(|image| image.url.path().to_string())
            };
            let of = |images: &[_]| images.iter().map(url).collect::<Vec<_>>();
            (of(&data.background_images), of(&data.first_line_images))
        };
        let path = |path: &str| Some(path.to_string());
        assert_eq!(
            images("a"),
            (vec![path("/a.png")], vec![None, path("/b.png")])
        );
        assert_eq!(images("b").1, vec![]);
    }
}
