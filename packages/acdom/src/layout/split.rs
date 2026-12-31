//! acrender: inline elements that blocks in them split (CSS 2.1 §9.2.1.1): what is before a block, and
//! what is after it, is in lines of the block container around the element, together with the inline
//! content next to the element, and the blocks are among the container's.
//!
//! Such an element has a part in each of the anonymous blocks that hold those lines, an [`Part`] of it
//! per inline root: everything that goes through the content of an inline root goes through
//! [`NodeTree::inline_content`], which gives what of an element is in that one. The first part has the
//! edge the element starts with, the last the one it ends with; either is there without content when it
//! has a margin, a border or padding.
//!
//! Elements that are layers ([`layers_inline`]) are laid out as a block around it all instead
//! (`NodeFlags::IS_SPLIT_INLINE`), as they paint in one piece, and so are those with nothing for a line
//! in them.
use crate::maps::HashMap;

use crate::layout::construct::{LayoutChildren, forget_boxes};
use crate::layout::damage::{CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC};
use crate::layout::display::{Display, DisplayInside, DisplayOutside};
use crate::node::{InlineEdge, NodeKind, layers_inline};
use crate::{BaseDocument, Node, NodeId, NodeTree};
use acss::properties::keywords::BoxDecorationBreak;

use super::construct;

/// What of an element that blocks split is in the lines of one inline root
#[derive(Debug, Default)]
pub(crate) struct Part {
    /// Its children, pseudo-elements and what is in its `display: contents` ones, in order
    pub(crate) children: Vec<NodeId>,
    /// Whether the edge it starts with is here
    pub(crate) starts: bool,
    /// Whether the edge it ends with is here
    pub(crate) ends: bool,
}

/// What an element that blocks split is made of, one after the other
#[derive(Debug)]
pub(crate) enum Stretch {
    /// Its part in the lines of this inline root
    Lines(NodeId),
    /// Boxes next to each other among those of the container
    Blocks(Vec<NodeId>),
}

/// The elements of a document that blocks split
#[derive(Debug, Default)]
pub(crate) struct Splits {
    stretches: HashMap<NodeId, Vec<Stretch>>,
    /// By inline root and element
    parts: HashMap<(NodeId, NodeId), Part>,
}

impl Splits {
    pub(crate) fn part(&self, root: NodeId, element: NodeId) -> Option<&Part> {
        match self.parts.is_empty() {
            true => None,
            false => self.parts.get(&(root, element)),
        }
    }

    /// What `element` is made of, if blocks split it
    pub(crate) fn stretches(&self, element: NodeId) -> Option<&[Stretch]> {
        match self.stretches.is_empty() {
            true => None,
            false => self.stretches.get(&element).map(Vec::as_slice),
        }
    }

    /// The inline roots `element` has parts in
    pub(crate) fn roots(&self, element: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let stretches = self.stretches(element).unwrap_or_default();
        stretches.iter().filter_map(|stretch| match stretch {
            Stretch::Lines(root) => Some(*root),
            Stretch::Blocks(_) => None,
        })
    }

    /// `element` is gone, or laid out in another way
    pub(crate) fn forget(&mut self, element: NodeId) {
        if self.stretches.is_empty() {
            return;
        }
        for stretch in self.stretches.remove(&element).unwrap_or_default() {
            if let Stretch::Lines(root) = stretch {
                self.parts.remove(&(root, element));
            }
        }
    }

    fn add(&mut self, root: NodeId, element: NodeId, starts: bool) {
        let part = Part {
            starts,
            ..Part::default()
        };
        self.parts.insert((root, element), part);
        let stretches = self.stretches.entry(element).or_default();
        stretches.push(Stretch::Lines(root));
    }

    fn add_block(&mut self, element: NodeId, block: NodeId) {
        let stretches = self.stretches.entry(element).or_default();
        match stretches.last_mut() {
            Some(Stretch::Blocks(blocks)) => blocks.push(block),
            _ => stretches.push(Stretch::Blocks(vec![block])),
        }
    }
}

impl NodeTree {
    /// What of `node` is in the lines of the inline root `root`: its children, `::before` and `::after`,
    /// or those of them in this part of it when blocks split it. (What a script put in a `<br>` or a
    /// `<wbr>` is in none)
    pub fn inline_content(&self, root: NodeId, node: &Node) -> Vec<NodeId> {
        match self.splits.part(root, node.id) {
            Some(part) => part.children.clone(),
            None if node.is_line_break() => Vec::new(),
            None => node.boxes_and_pseudos(),
        }
    }

    /// Whether blocks split the inline element `node`, and a part of it is in the lines of `root`
    pub fn is_part_in(&self, root: NodeId, node: NodeId) -> bool {
        self.splits.part(root, node).is_some()
    }

    /// Whether the lines of the inline root `root` have the edge that the inline element `node` starts
    /// with, and the one it ends with: not each part of one that blocks split
    pub fn inline_ends(&self, root: NodeId, node: NodeId) -> (bool, bool) {
        let part = self.splits.part(root, node);
        part.map_or((true, true), |part| (part.starts, part.ends))
    }
}

impl NodeTree {
    /// The inline elements in the lines of the inline root `root` that a block split before those: the
    /// edge they start with is elsewhere. From the outermost
    pub fn goes_on_in(&self, root: NodeId) -> Vec<NodeId> {
        let mut going_on = Vec::new();
        if self.splits.parts.is_empty() {
            return going_on;
        }
        let Some(node) = self.get(root) else {
            return going_on;
        };
        let mut inside = node.children.as_slice();
        // (an element goes on here only as the first thing of the one around it)
        while let Some((&element, part)) = inside
            .first()
            .and_then(|element| Some((element, self.splits.part(root, *element)?)))
        {
            if !part.starts {
                going_on.push(element);
            }
            inside = &part.children;
        }
        going_on
    }
}

impl Node {
    /// Whether blocks split this inline element, so that it has a part in more than one inline root
    pub fn is_in_parts(&self) -> bool {
        self.tree().splits.stretches(self.id).is_some()
    }

    /// Whether this block is one of those that split an inline element
    pub(crate) fn is_in_split_inline(&self) -> bool {
        let tree = self.tree();
        if self.is_anonymous() || tree.splits.stretches.is_empty() {
            return false;
        }
        let contents = |node: &&Node| node.display_style().is_some_and(|d| d.is_contents());
        let mut around = self.parent.and_then(|id| tree.get(id));
        while let Some(node) = around.filter(contents) {
            around = node.parent.and_then(|id| tree.get(id));
        }
        around.is_some_and(Node::is_in_parts)
    }

    /// The first inline root this element, which blocks split, has a part in
    pub(crate) fn first_split_root(&self) -> Option<&Node> {
        let tree = self.tree();
        tree.splits.roots(self.id).find_map(|root| tree.get(root))
    }

    /// The boxes of this element, which blocks split, as Chrome has them: those of its lines and one
    /// around each run of blocks, as wide as the container. Without content before the first block, or
    /// after the last, there is an empty one. In CSS pixels from the border box of the first inline root
    /// it has a part in
    pub(crate) fn split_fragment_boxes(&self) -> Vec<taffy::Rect<f32>> {
        let tree = self.tree();
        let stretches = tree.splits.stretches(self.id).unwrap_or_default();
        let Some(first) = self.first_split_root() else {
            return Vec::new();
        };
        let container = first.layout_parent.get().and_then(|id| tree.get(id));
        let Some(container) = container else {
            return Vec::new();
        };
        let from = first.unrounded_layout().location;
        let around = container.unrounded_layout();
        let left = around.border.left + around.padding.left - from.x;
        let right = around.size.width - around.border.right - around.padding.right;
        let right = right - around.scrollbar_size.width - from.x;
        let mut boxes = Vec::new();
        let last = stretches.len().saturating_sub(1);
        for (index, stretch) in stretches.iter().enumerate() {
            match stretch {
                Stretch::Lines(root) => {
                    let Some(root) = tree.get(*root) else {
                        continue;
                    };
                    let at = root.unrounded_layout().location;
                    let (x, y) = (at.x - from.x, at.y - from.y);
                    let of_root = self.inline_fragment_boxes_of(root).into_iter().flatten();
                    boxes.extend(of_root.map(|rect| taffy::Rect {
                        left: rect.left + x,
                        right: rect.right + x,
                        top: rect.top + y,
                        bottom: rect.bottom + y,
                    }));
                }
                Stretch::Blocks(blocks) => {
                    let sides = blocks.iter().filter_map(|&block| {
                        let layout = tree.get(block)?.unrounded_layout();
                        let top = layout.location.y - from.y;
                        let bottom = top + layout.size.height;
                        Some((top, bottom, bottom + layout.margin.bottom))
                    });
                    let sides = sides.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1), b.2));
                    let Some((top, bottom, after)) = sides else {
                        continue;
                    };
                    let rect = |left, right, top, bottom| taffy::Rect {
                        left,
                        right,
                        top,
                        bottom,
                    };
                    if index == 0 {
                        boxes.push(rect(left, left, top, top));
                    }
                    boxes.push(rect(left, right, top, bottom));
                    if index == last {
                        boxes.push(rect(left, left, after, after));
                    }
                }
            }
        }
        boxes
    }
}

/// An element that is being split
struct Open {
    element: NodeId,
    /// Nothing of it is anywhere yet
    starts: bool,
    /// Whether each of its parts has both edges (`box-decoration-break: clone`)
    clones: bool,
}

/// Puts the inline element `element` into `out`, the layout children of the block container
/// `container` that are being collected, in parts, if it is one that blocks split. Otherwise gives
/// `false`
pub(super) fn split_inline(
    doc: &mut BaseDocument,
    container: NodeId,
    element: NodeId,
    out: &mut LayoutChildren,
) -> bool {
    let node = &doc.nodes[element];
    if !node.is_inline_by_style() || node.style().is_none_or(|s| layers_inline(&s.groups)) {
        return false;
    }
    construct::flush_inline_pseudos(doc, element);
    if !splits(doc, element) {
        return false;
    }
    split(doc, container, element, out, &mut Vec::new());
    true
}

fn splits(doc: &BaseDocument, element: NodeId) -> bool {
    let node = &doc.nodes[element];
    let Some(style) = node.style().filter(|_| node.is_inline_by_style()) else {
        return false;
    };
    !layers_inline(&style.groups)
        && !super::inline::is_ruby(node)
        && node.is_or_contains_block()
        && (InlineEdge::beside(style) || !construct::holds_only_blocks(&doc.nodes, element))
}

fn split(
    doc: &mut BaseDocument,
    container: NodeId,
    element: NodeId,
    out: &mut LayoutChildren,
    path: &mut Vec<Open>,
) {
    let node = &mut doc.nodes[element];
    node.flags.reset_construction_flags();
    if let Some(element) = node.element_data_mut() {
        element.take_inline_layout();
    }
    no_box(doc, container, element);
    doc.nodes.splits.forget(element);
    doc.nodes.splits.stretches.insert(element, Vec::new());

    let node = &doc.nodes[element];
    let (mut before, mut after, mut clones) = (false, false, false);
    if let Some(style) = node.style() {
        (before, after) = InlineEdge::sides(style);
        clones = *style.groups.box_decoration_break() == BoxDecorationBreak::Clone;
    }
    before |= construct::has_inside_marker(node);
    let inside = node.boxes_and_pseudos();
    path.push(Open {
        element,
        starts: true,
        clones,
    });
    if before {
        open_part(doc, container, out, path);
    }
    for child in inside {
        crate::with_stack(|| place(doc, container, child, out, path));
    }
    if after {
        open_part(doc, container, out, path);
    }
    if let Some(root) = out.anonymous_block_id
        && let Some(part) = doc.nodes.splits.parts.get_mut(&(root, element))
    {
        part.ends = true;
    }
    path.pop();
}

/// Puts `child`, which is in the innermost element of `path`, where it goes
fn place(
    doc: &mut BaseDocument,
    container: NodeId,
    child: NodeId,
    out: &mut LayoutChildren,
    path: &mut Vec<Open>,
) {
    let node = &doc.nodes[child];
    if node.data.kind() == NodeKind::Comment || node.is_in_top_layer() {
        return;
    }
    let run_open = out.inline_run_open(doc);
    if node.is_collapsible_whitespace_node() && !run_open {
        return;
    }
    let display = node.display_style().unwrap_or(Display::inline());
    match (display.outside(), display.inside()) {
        (_, DisplayInside::Contents) => {
            no_box(doc, container, child);
            for inside in doc.nodes[child].boxes_and_pseudos() {
                crate::with_stack(|| place(doc, container, inside, out, path));
            }
            return;
        }
        (DisplayOutside::None, _) | (_, DisplayInside::None) => {
            no_box(doc, container, child);
            return;
        }
        (DisplayOutside::InternalTable | DisplayOutside::TableCaption, _) => {
            out.push_table_part(container, child, doc);
            return;
        }
        _ => {}
    }
    if construct::joins_inline_run(node) {
        match run_open {
            true => add_inline(doc, container, child, out, path),
            false => out.push(child, doc),
        }
        return;
    }
    if !node.is_or_contains_block() {
        return add_inline(doc, container, child, out, path);
    }
    if splits(doc, child) {
        return split(doc, container, child, out, path);
    }
    out.push(child, doc);
    for open in path {
        doc.nodes.splits.add_block(open.element, child);
        open.starts = false;
    }
}

/// `node`, which is among what is in the block container `container`, has no box of its own
fn no_box(doc: &mut BaseDocument, container: NodeId, node: NodeId) {
    if let Some(display) = doc.nodes[node].display_style() {
        *doc.nodes[node].display_constructed_as_mut() = display;
    }
    doc.nodes[node].layout_parent.set(Some(container));
    doc.nodes[node].remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
    forget_boxes(doc, node);
}

fn add_inline(
    doc: &mut BaseDocument,
    container: NodeId,
    child: NodeId,
    out: &mut LayoutChildren,
    path: &mut [Open],
) {
    let root = open_part(doc, container, out, path);
    let innermost = path.last().map(|open| (root, open.element));
    if let Some(part) = innermost.and_then(|at| doc.nodes.splits.parts.get_mut(&at)) {
        part.children.push(child);
    }
}

/// Gives each element of `path` a part in the anonymous block that holds the inline content here
fn open_part(
    doc: &mut BaseDocument,
    container: NodeId,
    out: &mut LayoutChildren,
    path: &mut [Open],
) -> NodeId {
    let root = out.open_run(container, doc);
    let innermost = path.last().map(|open| open.element);
    if innermost.is_some_and(|element| doc.nodes.splits.part(root, element).is_some()) {
        return root;
    }
    let mut around: Option<NodeId> = None;
    for open in path {
        let element = open.element;
        if doc.nodes.splits.part(root, element).is_none() {
            let siblings = match around {
                Some(around) => {
                    (doc.nodes.splits.parts.get_mut(&(root, around))).map(|part| &mut part.children)
                }
                None => None,
            };
            match siblings {
                Some(siblings) => siblings.push(element),
                None => doc.nodes[root].children.push(element),
            }
            doc.nodes
                .splits
                .add(root, element, open.starts || open.clones);
            if open.clones
                && let Some(part) = doc.nodes.splits.parts.get_mut(&(root, element))
            {
                part.ends = true;
            }
            open.starts = false;
        }
        around = Some(element);
    }
    root
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, QualName, ns};

    fn load(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let html = format!(
            "<!doctype html><style>body {{ margin: 0; font: 20px/30px \"Go Mono\" }} \
             .b {{ height: 10px }} .p {{ border: 3px solid; padding: 0 5px }} \
             i {{ font: inherit }} p {{ margin: 16px 0 }}</style><body>{body}"
        );
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.get_element_by_id(name)
            .unwrap_or_else(|| panic!("#{name}"))
    }

    fn rounded(rect: crate::BoundingRect) -> String {
        let [x, y, w, h] = [rect.x, rect.y, rect.width, rect.height].map(f64::round);
        format!("{x} {y} {w} {h}")
    }

    /// The rects of the element `name`
    fn rects(doc: &BaseDocument, name: &str) -> String {
        let rects = doc.node_client_rects(by_id(doc, name));
        rects
            .into_iter()
            .map(rounded)
            .collect::<Vec<_>>()
            .join(" | ")
    }

    /// Chrome 159: what is beside a block in an inline element is on lines with what is beside the element;
    /// the block is as wide as the container, and a run of them counts as one piece of the element
    #[test]
    fn what_is_beside_a_block_is_on_the_lines_around() {
        for (html, height, of_span) in [
            (
                "<div id=d>a <i id=s>one<div class=b></div>two</i> b</div>",
                70,
                "24 3 36 23 | 0 30 400 10 | 0 43 36 23",
            ),
            (
                "<div id=d>a<i id=s class=p>one<div class=b></div>two</i>b</div>",
                70,
                "12 0 44 29 | 0 30 400 10 | 0 40 44 29",
            ),
            (
                "<div id=d><i id=s class=p><div class=b></div></i></div>",
                70,
                "0 0 8 29 | 0 30 400 10 | 0 40 8 29",
            ),
            (
                "<div id=d><i id=s style=padding-right:9px><div class=b></div></i></div>",
                40,
                "0 0 0 0 | 0 0 400 10 | 0 13 9 23",
            ),
            (
                "<div id=d><i id=s>x<p>one</p><p>two</p>y</i></div>",
                168,
                "0 3 12 23 | 0 46 400 76 | 0 141 12 23",
            ),
            (
                "<div id=d><i>a<i id=s>b<div class=b></div></i>c</i><i>d<div class=b></div></i>e</div>",
                110,
                "12 3 12 23 | 0 30 400 10 | 0 40 0 0",
            ),
            (
                "<div id=d><i id=s>a<b style=display:contents>b<div class=b></div>c</b>d</i></div>",
                70,
                "0 3 24 23 | 0 30 400 10 | 0 43 24 23",
            ),
            (
                "<div id=d style=text-indent:20px><i id=s>a<div class=b></div>b</i></div>",
                70,
                "20 3 12 23 | 0 30 400 10 | 0 43 12 23",
            ),
            (
                "<div id=d><i id=s>a <div class=b></div> </i> </div>",
                40,
                "0 3 12 23 | 0 30 400 10 | 0 40 0 0",
            ),
        ] {
            let doc = load(html);
            let around = doc.get_client_bounding_rect(by_id(&doc, "d")).unwrap();
            let found = (around.height.round() as i32, rects(&doc, "s"));
            assert_eq!((found.0, found.1.as_str()), (height, of_span), "{html}");
        }
    }

    /// So does a block that `::before` or `::after` makes, from the start or later
    #[test]
    fn a_pseudo_element_that_is_a_block_splits_its_element() {
        let css = "<style>.e::before, .f::after { content: ''; display: block; height: 10px }";
        for (class, height, block) in [
            ("e", 70, "0 30 400 10 | 0 43 12 23"),
            ("f", 70, "12 3 12 23 | 0 30 400 10"),
        ] {
            for later in [false, true] {
                let own = if later { "" } else { class };
                let html = format!("<div id=d>a<i><i id=s class='{own}'>x</i></i>b</div>");
                let mut doc = load(&format!("{css}</style>{html}"));
                let node = by_id(&doc, "s");
                let set = |doc: &mut BaseDocument, class| {
                    let attribute = QualName::new(None, ns!(), "class".into());
                    doc.mutate().set_attribute(node, attribute, class);
                    doc.resolve(0.0);
                };
                if later {
                    set(&mut doc, class);
                }
                let of_d = |doc: &BaseDocument| {
                    let rect = doc.get_client_bounding_rect(by_id(doc, "d"));
                    rect.unwrap().height.round() as i32
                };
                assert_eq!(of_d(&doc), height, "{class} {later}");
                let found = rects(&doc, "s");
                assert!(found.contains(block), "{class} {later}: {found}");
                set(&mut doc, "");
                assert_eq!((of_d(&doc), rects(&doc, "s").as_str()), (30, "12 3 12 23"));
            }
        }
    }

    /// The rects of every element that is displayed, and how many anonymous boxes they have
    fn all_rects(doc: &BaseDocument) -> (String, usize) {
        let mut all = String::new();
        let mut boxes = 0;
        let mut pending = vec![doc.root_element().id];
        while let Some(id) = pending.pop() {
            let node = &doc.nodes[id];
            // (what is in one that is not displayed has the box it had)
            if node.display_style().is_some_and(|d| d.is_none()) {
                continue;
            }
            boxes += node.anonymous_blocks.len();
            if node.is_element() {
                for rect in doc.node_client_rects(id) {
                    all.push_str(&rounded(rect));
                    all.push('|');
                }
                all.push('\n');
            }
            pending.extend(node.children.iter().rev());
        }
        (all, boxes)
    }

    /// A page that is changed is laid out as one that was so from the start
    #[test]
    fn a_changed_split_is_laid_out_as_a_new_one() {
        let page = |s: &str, d: &str, u: &str| {
            format!(
                "<div>a <i id=s style=\"{s}\">b<div id=d style=\"{d}\">c</div>d<u id=u \
                 style=\"{u}\">e</u></i> f</div>"
            )
        };
        let styles = [
            ["", "", ""],
            ["padding:0 5px", "", ""],
            ["position:relative", "", ""],
            ["", "display:none", ""],
            ["", "display:inline", ""],
            ["", "float:left", ""],
            ["", "", "display:block"],
            ["", "", "padding-left:9px"],
            ["font-size:30px", "", ""],
            ["display:block", "", ""],
            ["display:none", "", ""],
            ["display:contents", "", ""],
            ["display:inline-block", "margin:5px", "display:none"],
        ];
        let expected = styles.map(|[s, d, u]| all_rects(&load(&page(s, d, u))));
        for (from, before) in styles.iter().enumerate() {
            for (to, after) in styles.iter().enumerate() {
                let mut doc = load(&page(before[0], before[1], before[2]));
                for (name, style) in ["s", "d", "u"].into_iter().zip(after) {
                    let node = by_id(&doc, name);
                    let attribute = QualName::new(None, ns!(), "style".into());
                    doc.mutate().set_attribute(node, attribute, style);
                }
                doc.resolve(0.0);
                assert_eq!(all_rects(&doc), expected[to], "{before:?} {after:?} {from}");
            }
        }
    }

    /// Nothing is kept of what is gone
    #[test]
    fn a_split_ends_with_its_block_or_itself() {
        for gone in ["d", "s"] {
            let mut doc = load("<div>a<i id=s>b<div id=d class=b></div>c</i>d</div>");
            assert_eq!(doc.nodes.splits.stretches.len(), 1);
            assert_eq!(doc.nodes.splits.parts.len(), 2);
            let gone = by_id(&doc, gone);
            doc.mutate().remove_and_drop_node(gone);
            doc.resolve(0.0);
            assert!(doc.nodes.splits.stretches.is_empty());
            assert!(doc.nodes.splits.parts.is_empty());
        }
    }

    /// An element that ends no line because it is not displayed
    #[test]
    fn what_is_not_displayed_divides_nothing() {
        for (html, height) in [
            ("a <script></script> b<div class=b></div>", 40),
            ("<script></script> <div class=b></div>", 10),
            (
                "<i>a <b style=display:none>c</b> b<div class=b></div></i>",
                40,
            ),
        ] {
            let doc = load(&format!("<div id=d>{html}</div>"));
            let around = doc.get_client_bounding_rect(by_id(&doc, "d")).unwrap();
            assert_eq!(around.height.round() as i32, height, "{html}");
        }
    }
}
