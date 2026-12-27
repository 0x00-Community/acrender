//! acrender: `text-box-trim` and `text-box-edge` (css-inline-3 §5).
//!
//! The lines of a block container start and end where a metric of its font is, not where the line
//! boxes do: the box is lower by what is cut off, and the text starts at its content edge. The
//! first and the last line of a block container are those of an inline root, itself or the first
//! or last box in it with no padding or border between them ([`BaseDocument::resolve_text_box_trims`]
//! finds it before layout). The root is laid out with its lines moved up (`TextLayout::block_offset`)
//! and its content less high, so that nothing around it has to know. The metric is that of the root's
//! own font and `text-box-edge`, about the baseline of the line. Where the line is less high
//! than that, the box grows.
//!
//! An inline box with the property only has another content area ([`Node::trimmed_content_area`]).
//!
//! What is not a block container, a table or a flex container say, keeps its lines, and so does a
//! box after an empty one, as in Chrome 159.
//!
//! [`Node::trimmed_content_area`]: crate::Node::trimmed_content_area
use std::collections::{HashMap, HashSet};
use std::sync::PoisonError;

use acss::ComputedStyle;
use acss::properties::keywords::{Float, TextBoxTrim, WritingMode};
use acss::values::inline::{TextBoxEdge, TextEdge};

use super::damage::ONLY_RELAYOUT;
use super::display::{Display, DisplayInside, DisplayOutside};
use super::replaced::is_inline_box_element;
use crate::font_metrics::TextEdges;
use crate::node::NodeFlags;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, Node, local_name};

/// Which ends of the lines are cut off
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Trim {
    pub start: bool,
    pub end: bool,
}

impl Trim {
    pub fn of(style: &ComputedStyle) -> Self {
        let trim = style.groups.text_box_trim();
        Self {
            start: matches!(trim, TextBoxTrim::TrimStart | TextBoxTrim::TrimBoth),
            end: matches!(trim, TextBoxTrim::TrimEnd | TextBoxTrim::TrimBoth),
        }
    }

    pub fn is_none(self) -> bool {
        self == Self::default()
    }
}

#[derive(Default)]
pub(crate) struct TextBoxTrims {
    /// The boxes with the property. One that is no longer in the tree is dropped by the next resolve
    boxes: HashSet<NodeId>,
    /// The inline roots whose lines are cut off
    roots: HashMap<NodeId, Trim>,
    /// How far over and under its baseline the content area of an inline box with the property goes
    /// (device px), where that is not up to its font
    inline: HashMap<NodeId, (Option<f32>, Option<f32>)>,
    /// Whether styles or boxes changed since they were found
    stale: bool,
    /// The device pixels of a px they were found with
    scale: f32,
}

impl TextBoxTrims {
    pub fn styled(&mut self, node: NodeId, style: Option<&ComputedStyle>) {
        match style.is_some_and(|style| !Trim::of(style).is_none()) {
            true => self.boxes.insert(node),
            false => self.boxes.remove(&node),
        };
    }

    pub fn has_any(&self) -> bool {
        !self.boxes.is_empty()
    }

    /// Whether the box `node` has the property
    pub fn has(&self, node: NodeId) -> bool {
        self.boxes.contains(&node)
    }

    pub fn changed(&mut self) {
        self.stale = true;
    }

    /// How far over and under its baseline the content area of the inline box `node` goes instead
    pub fn of_inline(&self, node: NodeId) -> (Option<f32>, Option<f32>) {
        self.inline.get(&node).copied().unwrap_or_default()
    }

    /// What is cut off the lines of the inline root `root`
    pub fn of(&self, root: NodeId) -> Trim {
        self.roots.get(&root).copied().unwrap_or_default()
    }
}

/// How far over and under the baseline the edges of the text of `style` are, in the pixels `edges`
/// are in
fn edges(style: &ComputedStyle, edges: &TextEdges) -> (f32, f32) {
    let (over, under) = match *style.groups.text_box_edge() {
        TextBoxEdge::Auto => (TextEdge::Text, TextEdge::Text),
        TextBoxEdge::Edges(over, under) => (over, under),
    };
    let over = match over {
        TextEdge::Text | TextEdge::Alphabetic => edges.ascent,
        TextEdge::Cap => edges.cap_height,
        TextEdge::Ex => edges.x_height,
        TextEdge::Ideographic => edges.ideographic.0,
        TextEdge::IdeographicInk => edges.ideographic_ink.0,
    };
    let under = match under {
        TextEdge::Text | TextEdge::Cap | TextEdge::Ex => edges.descent,
        TextEdge::Alphabetic => -edges.alphabetic,
        TextEdge::Ideographic => edges.ideographic.1,
        TextEdge::IdeographicInk => edges.ideographic_ink.1,
    };
    (over, under)
}

impl BaseDocument {
    /// How far (device px) over and under its baseline the edges are that the lines of text styled
    /// `style` are cut off at
    pub(crate) fn text_box_edges(&self, style: &ComputedStyle) -> (f32, f32) {
        let mut fonts = self.font_ctx.lock().unwrap_or_else(PoisonError::into_inner);
        let found = crate::font_metrics::text_edges(&mut fonts, style, self.viewport.scale());
        edges(style, &found)
    }

    /// The inline root with the first line of the block container `block`, or the last with `end`
    fn line_root(&self, block: NodeId, end: bool) -> Option<NodeId> {
        let node = self.nodes.get(block)?;
        if !node.flags.is_in_document() || !is_block_container(node) {
            return None;
        }
        let legend = self.rendered_legend(block);
        let in_flow = |child: &NodeId| {
            if legend == Some(*child) {
                return false;
            }
            self.nodes.get(*child).is_some_and(|child| {
                let floats = |style: &ComputedStyle| *style.groups.float() != Float::None;
                !child.is_out_of_flow() && !child.style().is_some_and(|style| floats(style))
            })
        };
        let mut at = block;
        loop {
            let node = &self.nodes[at];
            if node.flags.is_inline_root() {
                return Some(at);
            }
            let children = node.layout_children.borrow();
            let mut children = children.as_ref()?.iter().copied();
            let next = match end {
                false => children.find(in_flow)?,
                true => children.rfind(in_flow)?,
            };
            let child = &self.nodes[next];
            let is_block = child.display_style()?.outside() == DisplayOutside::Block
                || child.flags.contains(NodeFlags::IS_SPLIT_INLINE);
            if !is_block || !is_block_container(child) || has_edge(child, end) {
                return None;
            }
            at = next;
        }
    }

    /// How much (CSS px) of the first line of the block container `block` is cut off, laid out
    pub(crate) fn cut_of_first_line(&self, block: NodeId) -> f32 {
        if self.nodes.text_box_trims.roots.is_empty() {
            return 0.0;
        }
        let root = self.line_root(block, false);
        let text = root.and_then(|root| {
            let element = self.nodes[root].element_data()?;
            element.inline_layout_data.as_deref()
        });
        text.map_or(0.0, |text| text.cut.0 / self.viewport.scale())
    }

    /// Finds the inline roots whose lines are cut off, once the boxes are built. Whether one is to be
    /// laid out again for that
    pub(crate) fn resolve_text_box_trims(&mut self) -> bool {
        let scale = self.viewport.scale();
        let trims = &mut self.nodes.text_box_trims;
        trims.stale |= std::mem::replace(&mut trims.scale, scale) != scale;
        if !std::mem::take(&mut trims.stale) || trims.boxes.is_empty() && trims.roots.is_empty() {
            return false;
        }
        let mut boxes = std::mem::take(&mut trims.boxes);
        boxes.retain(|&id| self.nodes.contains_key(id));
        let mut roots: HashMap<NodeId, Trim> = HashMap::new();
        let mut inline = HashMap::new();
        for &id in &boxes {
            let node = &self.nodes[id];
            let Some((style, display)) = node.style().zip(node.display_style()) else {
                continue;
            };
            let trim = Trim::of(style);
            if display.is_inline_flow() {
                let (over, under) = self.text_box_edges(style);
                let edges = (trim.start.then_some(over), trim.end.then_some(under));
                inline.insert(id, edges);
                continue;
            }
            if trim.start
                && let Some(root) = self.line_root(id, false)
            {
                roots.entry(root).or_default().start = true;
            }
            if trim.end
                && let Some(root) = self.line_root(id, true)
            {
                roots.entry(root).or_default().end = true;
            }
        }
        let old = std::mem::take(&mut self.nodes.text_box_trims.roots);
        let gone = old.keys().filter(|root| !roots.contains_key(root));
        let others = roots
            .iter()
            .filter(|(root, trim)| old.get(root) != Some(trim));
        let changed: Vec<NodeId> = gone.chain(others.map(|(root, _)| root)).copied().collect();
        self.nodes.text_box_trims.boxes = boxes;
        self.nodes.text_box_trims.roots = roots;
        self.nodes.text_box_trims.inline = inline;
        let mut again = false;
        for root in changed {
            if let Some(node) = self.nodes.get_mut(root) {
                node.insert_damage(ONLY_RELAYOUT);
                again = true;
            }
        }
        again
    }
}

fn is_block_container(node: &Node) -> bool {
    let replaced = node.element_data().is_some_and(|element| {
        is_inline_box_element(element) && element.name.local != local_name!("button")
    });
    let split = node.flags.contains(NodeFlags::IS_SPLIT_INLINE);
    let flows = |display: Display| {
        matches!(
            display.inside(),
            DisplayInside::Flow | DisplayInside::FlowRoot
        ) && !display.is_inline_flow()
            || display.inside() == DisplayInside::TableCell
    };
    !replaced && (split || node.display_style().is_some_and(flows))
}

/// Whether `node` has padding or a border at the start of its lines, or at their end
fn has_edge(node: &Node, end: bool) -> bool {
    let mode = (node.style()).map_or(WritingMode::HorizontalTb, |style| {
        *style.groups.writing_mode()
    });
    // (a percentage of anything but nothing is an edge)
    let edges = node.inline_padding_border(100.0);
    let edge = match (mode, end) {
        (WritingMode::HorizontalTb, false) => edges.top,
        (WritingMode::HorizontalTb, true) => edges.bottom,
        (WritingMode::VerticalRl | WritingMode::SidewaysRl, false) => edges.right,
        (WritingMode::VerticalRl | WritingMode::SidewaysRl, true) => edges.left,
        (WritingMode::VerticalLr | WritingMode::SidewaysLr, false) => edges.left,
        (WritingMode::VerticalLr | WritingMode::SidewaysLr, true) => edges.right,
    };
    edge > 0.0
}

#[cfg(test)]
mod tests {
    use crate::BaseDocument;
    use crate::DocumentConfig;
    use crate::traits::shell::{ColorScheme, Viewport};

    /// Text of 19 px over its baseline and 4 under it, 11 to the top of an `x`, in lines of 40 px
    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let style = "body { margin: 0; font: 20px/40px monospace } p { margin: 0 } \
                     .both { text-box: trim-both text } .start { text-box: trim-start text } \
                     .end { text-box: trim-end text } .c { columns: 2; column-gap: 0; width: 200px }\
                     .c { column-fill: auto; orphans: 1; widows: 1 } i { display: inline-block }";
        let mut doc = crate::test_html::load(&format!("<style>{style}</style>{html}"), config);
        doc.resolve(0.0);
        doc
    }

    /// Where the elements with an `id` are, and how high: `y height`
    fn places(doc: &BaseDocument) -> Vec<String> {
        let mut all = Vec::new();
        for (id, node) in doc.nodes.iter() {
            let Some(name) = node.attr(crate::local_name!("id")) else {
                continue;
            };
            let (y, height) = match doc.node_client_rects(id).first() {
                Some(rect) => (rect.y, rect.height),
                None => (f64::NAN, f64::NAN),
            };
            all.push(format!("{name} {} {}", y.round(), height.round()));
        }
        all.sort();
        all
    }

    #[test]
    fn lines_are_cut_off_at_the_metrics_of_the_font() {
        let of = |html: &str| places(&load(html));
        assert_eq!(of("<p id=a>x</p>"), ["a 0 40"]);
        assert_eq!(
            of("<p id=a class=both>x</p><p id=b>x</p>"),
            ["a 0 23", "b 23 40"]
        );
        assert_eq!(of("<p id=a class=start>x<br>x</p>"), ["a 0 72"]);
        assert_eq!(of("<p id=a class=end>x<br>x</p>"), ["a 0 71"]);
        assert_eq!(
            of("<p id=a style='text-box: trim-both ex alphabetic'>x</p>"),
            ["a 0 11"]
        );
        assert_eq!(
            of("<p id=a style='text-box: trim-both cap alphabetic'>x</p>"),
            ["a 0 14"]
        );
        // (a line that is less high than its text)
        assert_eq!(
            of("<p id=a class=both style='line-height: 5px'>x</p>"),
            ["a 0 23"]
        );
        assert_eq!(
            of("<p id=a class=both style='height: 100px'>x <i id=b>x</i></p>"),
            ["a 0 100", "b -8 40"]
        );
    }

    #[test]
    fn the_first_and_the_last_line_may_be_in_boxes_in_it() {
        let of = |html: &str| places(&load(&format!("<div class=both id=a>{html}</div>")));
        assert_eq!(
            of("<p id=b>x</p><p id=c>x</p>"),
            ["a 0 63", "b 0 32", "c 32 31"]
        );
        assert_eq!(
            of("<div id=b><p id=c>x</p></div>x"),
            ["a 0 63", "b 0 32", "c 0 32"]
        );
        assert_eq!(
            of("<ul id=b><li id=c>x</li></ul>"),
            ["a 20 23", "b 20 23", "c 20 23"]
        );
        // (not past a padding, or in a box that is no block container; one with no line has none)
        assert_eq!(
            of("<p id=b style='padding: 1px 0'>x</p>"),
            ["a 0 42", "b 0 42"]
        );
        assert_eq!(
            of("<div style='display: flex'><p id=b>x</p></div>"),
            ["a 0 40", "b 0 40"]
        );
        assert_eq!(of("<p></p><p id=b>x</p>"), ["a 0 31", "b 0 31"]);
        // (what is out of the flow is not the first)
        assert_eq!(
            of("<p style='position: absolute'>x</p><p id=b>x</p>"),
            ["a 0 23", "b 0 23"]
        );
    }

    #[test]
    fn a_change_of_it_lays_the_lines_out_again() {
        let mut doc = load("<div id=a><p id=b>x</p><p id=c>x</p></div>");
        let untrimmed = places(&doc);
        let id = doc.get_element_by_id("a").unwrap();
        let class = || crate::QualName::new(None, crate::ns!(), "class".into());
        doc.mutate().set_attribute(id, class(), "both");
        doc.resolve(0.0);
        assert_eq!(places(&doc), ["a 0 63", "b 0 32", "c 32 31"]);
        doc.mutate().set_attribute(id, class(), "");
        doc.resolve(0.0);
        assert_eq!(places(&doc), untrimmed);
    }

    /// The column and the `y` of each `*` in `html`, which are 1 px high on the baseline of their lines
    fn lines(css: &str, html: &str) -> Vec<String> {
        let mark = "<i style='width: 1px; height: 1px'></i>";
        let html = html.replace('*', mark);
        let doc = load(&format!("<div class='c' style='{css}'>{html}</div>"));
        let marks = doc.nodes.iter().filter(|(_, node)| {
            (node.element_data()).is_some_and(|element| *element.name.local == *"i")
        });
        let mut places: Vec<(f64, f64)> = marks
            .map(|(id, _)| doc.node_client_rects(id)[0])
            .map(|rect| (rect.x, rect.y))
            .collect();
        places.sort_by(|a, b| a.partial_cmp(b).unwrap());
        places
            .into_iter()
            .map(|(x, y)| format!("{} {}", (x / 100.0).floor(), y.round()))
            .collect()
    }

    #[test]
    fn the_lines_of_each_column_are_cut_off() {
        const TRIM: &str = "text-box: trim-both text";
        // (the third line fits in a column once it is cut off)
        assert_eq!(
            lines("height: 104px", "*<br>*<br>*<br>*"),
            ["0 26", "0 66", "1 26", "1 66"]
        );
        assert_eq!(
            lines(&format!("height: 104px; {TRIM}"), "*<br>*<br>*<br>*"),
            ["0 18", "0 58", "0 98", "1 18"]
        );
        // (a box in it is cut off where it starts and ends, but not where it is broken)
        let inside = |css: &str| format!("<p class=both style='{css}'>*<br>*<br>*<br>*</p>");
        assert_eq!(
            lines("height: 104px", &inside("")),
            ["0 18", "0 58", "1 26", "1 66"]
        );
        assert_eq!(
            lines("height: 104px", &inside("box-decoration-break: clone")),
            ["0 18", "0 58", "0 98", "1 18"]
        );
        assert_eq!(
            lines(&format!("height: 104px; {TRIM}"), &inside("")),
            ["0 18", "0 58", "1 26", "1 66"]
        );
        // (not after a box that spans all columns, or before one)
        let spanned = "*<br>*<p style='column-span: all'>*</p>*<br>*";
        assert_eq!(
            lines(&format!("column-fill: balance; {TRIM}"), spanned),
            ["0 18", "0 66", "0 106", "1 18", "1 106"]
        );
    }
}
