//! acrender: the quirks of block layout, in documents without a doctype (or with an old one):
//! - the root element fills the viewport, and the body the root element
//!   (<https://quirks.spec.whatwg.org/#the-body-element-fills-the-html-element-quirk>);
//! - percentages of the height are of the next height there is around `auto` blocks
//!   (<https://quirks.spec.whatwg.org/#the-percentage-height-calculation-quirk>);
//! - the margins of the user-agent sheet collapse to nothing at the start of the body and of cells, and
//!   some at the end of cells (<https://html.spec.whatwg.org/#margin-collapsing-quirks>).
//!
//! They are found before each layout of such a page, and what changed is laid out again.
use crate::maps::HashMap;

use acss::properties::keywords::Float;
use acss::values::length::SizeOf;
use markup5ever::{local_name, ns};
use taffy::{
    CoreStyle as _, Display, MaybeResolve as _, ResolveOrZero as _, TraversePartialTree as _,
};

use super::overflow::Strut;
use super::{LayoutPassState, dom_node_id, resolve_calc_value};
use crate::layout::display::{DisplayInside, DisplayOutside};
use crate::{BaseDocument, Node, NodeId, taffy_node_id};

/// The start and the end of a box
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Sides {
    pub(super) start: bool,
    pub(super) end: bool,
}

/// What quirks mode makes of a box
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct QuirkBox {
    /// Whether its margins before and after it are ignored
    pub(super) without_margin: Sides,
    /// The height that its percentages are of
    pub(super) basis: Option<f32>,
    /// How high it is at least, as `min-height` has it
    pub(super) least_height: Option<f32>,
}

pub(crate) type QuirkBoxes = HashMap<NodeId, QuirkBox>;

/// The height of the containing block of a box, and whether Taffy knows it too
#[derive(Clone, Copy, Default)]
struct Around {
    height: Option<f32>,
    is_known: bool,
    /// Whether the box is in one that fills what is around it
    is_filled: bool,
}

/// The root element and the body, where these fill what is around them, and how high the root is then:
/// nothing where it has a height of its own, which the body fills
struct Page {
    root: NodeId,
    body: Option<NodeId>,
    height: Option<f32>,
}

impl BaseDocument {
    /// The height that percentages of `node` are of in quirks mode, when it is not of its parent
    pub(super) fn quirk_basis(&self, node: NodeId) -> Option<f32> {
        match self.quirk_boxes.is_empty() {
            true => None,
            false => self.quirk_boxes.get(&node)?.basis,
        }
    }

    /// `node` and what it is in are laid out again
    fn lay_out_again(&mut self, node: NodeId) {
        let mut next = Some(node);
        while let Some(node) = next.and_then(|id| self.nodes.get_mut(id)) {
            node.clear_layout_cache();
            next = node.layout_parent.get();
        }
    }

    fn body_of(&self, root: NodeId) -> Option<NodeId> {
        let is_body = |id: &NodeId| {
            let element = self.nodes[*id].element_data();
            element
                .is_some_and(|el| el.name.ns == ns!(html) && el.name.local == local_name!("body"))
        };
        self.nodes[root].children.iter().copied().find(is_body)
    }
}

/// Whether the user-agent sheet gives `node` margins before and after it that quirks mode ignores where
/// they collapse with a cell or the body: Chrome's `__qem`
fn quirky_margins(node: &Node) -> Sides {
    let nothing = Sides::default();
    let Some((element, style)) = node.element_data().zip(node.style()) else {
        return nothing;
    };
    if element.name.ns != ns!(html) {
        return nothing;
    }
    let (start, end) = match element.name.local {
        local_name!("p")
        | local_name!("pre")
        | local_name!("listing")
        | local_name!("xmp")
        | local_name!("plaintext") => (true, true),
        local_name!("blockquote")
        | local_name!("dl")
        | local_name!("ul")
        | local_name!("ol")
        | local_name!("menu")
        | local_name!("dir")
        | local_name!("h1")
        | local_name!("h2")
        | local_name!("h3")
        | local_name!("h4")
        | local_name!("h5")
        | local_name!("h6") => (true, false),
        _ => return nothing,
    };
    let [top, _, bottom, _] = style.author_margins();
    Sides {
        start: start && !top,
        end: end && !bottom,
    }
}

impl LayoutPassState<'_> {
    /// Finds what quirks mode makes of the boxes in a page of the height `page`
    pub(crate) fn find_quirks(&mut self, root: taffy::NodeId, page: f32) {
        if !self.doc.quirks_mode() || self.frame().is_vertical() {
            if !self.doc.quirk_boxes.is_empty() {
                let before = std::mem::take(&mut self.doc.quirk_boxes);
                self.change_quirks(before, QuirkBoxes::default());
            }
            return;
        }
        // (the styles are looked at as they are without them)
        let before = std::mem::take(&mut self.doc.quirk_boxes);
        let viewport = Around {
            height: Some(page),
            is_known: true,
            is_filled: false,
        };
        let page = self.filled_page(dom_node_id(root), page);
        let mut found = QuirkBoxes::default();
        let of_root = self.fill((&before, &mut found), page.as_ref(), viewport);
        self.walk(&mut found, dom_node_id(root), page.as_ref(), of_root);
        self.change_quirks(before, found);
    }

    fn change_quirks(&mut self, before: QuirkBoxes, now: QuirkBoxes) {
        let gone = before.keys().filter(|id| !now.contains_key(*id));
        let other = now.iter().filter(|(id, now)| before.get(*id) != Some(*now));
        let changed: Vec<NodeId> = other.map(|(id, _)| id).chain(gone).copied().collect();
        self.doc.quirk_boxes = now;
        for node in changed {
            self.doc.lay_out_again(node);
        }
    }

    /// The root element and the body, when one of them fills what is around it
    fn filled_page(&self, root: NodeId, page: f32) -> Option<Page> {
        let node = &self.nodes[root];
        let style = self.child_layout_style(node);
        let is_auto = is_auto_height(&style);
        let fills = !style.position().is_out_of_flow()
            && *style.style.groups.float() == Float::None
            && matches!(node.taffy_display(), Display::Block | Display::FlowRoot);
        let margin = style.margin().resolve_or_zero(None, resolve_calc_value);
        let height = (page - margin.vertical_axis_sum()).max(0.0);
        let edges = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => vertical_edges(&style),
            taffy::BoxSizing::BorderBox => 0.0,
        };
        let limit = |limit: taffy::LengthPercentageAuto| {
            let limit = limit.maybe_resolve(Some(page), resolve_calc_value);
            limit.map(|limit| limit + edges)
        };
        let height = limit(style.max_size().height).map_or(height, |max| height.min(max));
        let height = limit(style.min_size().height).map_or(height, |min| height.max(min));
        let body = self.doc.body_of(root).filter(|body| {
            let node = &self.nodes[*body];
            let style = self.child_layout_style(node);
            // (a height from the width is only filled up as far as the content is the least)
            let groups = &style.style.groups;
            let has_height = acss_taffy::convert::aspect_ratio(groups.aspect_ratio()).is_some()
                && !matches!(groups.min_height(), SizeOf::Auto);
            is_auto_height(&style)
                && !has_height
                && !node.is_out_of_flow()
                && (node.display_style()).is_some_and(|it| it.outside() != DisplayOutside::Inline)
                && *style.style.groups.float() == Float::None
                && matches!(
                    node.taffy_display(),
                    Display::Block | Display::FlowRoot | Display::Flex | Display::Grid
                )
        });
        (fills && (is_auto || body.is_some())).then_some(Page {
            root,
            body,
            height: is_auto.then_some(height),
        })
    }

    /// Makes the root as high as the page, and leaves the body as high as it was; what percentages of
    /// the children of the root are of then
    fn fill(
        &self,
        (before, found): (&QuirkBoxes, &mut QuirkBoxes),
        page: Option<&Page>,
        viewport: Around,
    ) -> Around {
        let Some(page) = page else {
            return Around::default();
        };
        if let Some(body) = page.body
            && let Some(before) = before.get(&body)
            && before.least_height.is_some()
        {
            found.entry(body).or_default().least_height = before.least_height;
        }
        let Some(height) = page.height else {
            return self.height_inside(page.root, viewport);
        };
        let style = self.child_layout_style(&self.nodes[page.root]);
        let inner = (height - vertical_edges(&style)).max(0.0);
        let least = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => inner,
            taffy::BoxSizing::BorderBox => height,
        };
        found.entry(page.root).or_default().least_height = Some(least);
        Around {
            height: Some(inner),
            is_known: false,
            is_filled: true,
        }
    }

    /// Finds the heights that percentages in `root` are of, and the margins that are ignored there
    fn walk(&self, found: &mut QuirkBoxes, root: NodeId, page: Option<&Page>, of_root: Around) {
        let inside = |id: NodeId| self.nodes[id].boxes_and_pseudos();
        let of_root = match page {
            Some(_) => of_root,
            None => self.height_inside(root, Around::default()),
        };
        let mut pending: Vec<(NodeId, Around)> = Vec::new();
        pending.extend(inside(root).into_iter().map(|child| (child, of_root)));
        let body = self.doc.body_of(root);
        while let Some((id, around)) = pending.pop() {
            let node = &self.nodes[id];
            let Some(display) = node.display_style() else {
                continue;
            };
            let is_replaced =
                (node.data.downcast_element()).is_some_and(super::replaced::is_replaced_element);
            let around = match (display.outside(), display.inside()) {
                (_, DisplayInside::None) => continue,
                (_, DisplayInside::Contents) => around,
                (DisplayOutside::Inline, DisplayInside::Flow)
                    if !is_replaced && !node.leaves_the_flow() =>
                {
                    around
                }
                _ => {
                    let is_cell = node.is_table_cell();
                    if (is_cell || body == Some(id))
                        && matches!(node.taffy_display(), Display::Block | Display::FlowRoot)
                    {
                        self.ignore_margins(id, false, found);
                        if is_cell || !self.is_in_flow_of_parent(id) || node.leaves_the_flow() {
                            self.ignore_margins(id, true, found);
                        }
                    }
                    if !around.is_known
                        && around.height.is_some()
                        && !node.is_out_of_flow()
                        && self.has_heights_in_percent(node, !is_replaced || around.is_filled)
                    {
                        found.entry(id).or_default().basis = around.height;
                    }
                    match page.filter(|page| page.body == Some(id)) {
                        Some(_) => {
                            let style = self.child_layout_style(node);
                            let margin = style.margin().resolve_or_zero(None, resolve_calc_value);
                            let edges = margin.vertical_axis_sum() + vertical_edges(&style);
                            let is_block =
                                matches!(node.taffy_display(), Display::Block | Display::FlowRoot);
                            Around {
                                height: around
                                    .height
                                    .filter(|_| is_block)
                                    .map(|height| (height - edges).max(0.0)),
                                is_known: false,
                                is_filled: true,
                            }
                        }
                        None => self.height_inside(id, around),
                    }
                }
            };
            pending.extend(inside(id).into_iter().map(|child| (child, around)));
        }
    }

    /// Whether the height of `node` is a percentage, or one of its limits where it has `limits_too`
    fn has_heights_in_percent(&self, node: &Node, limits_too: bool) -> bool {
        let style = self.child_layout_style(node);
        style.size().height.into_raw().uses_percentage()
            || limits_too
                && [style.min_size().height, style.max_size().height]
                    .iter()
                    .any(|limit| limit.into_raw().uses_percentage())
    }

    /// What percentages of the children of `id`, which is in a box of the height `around`, are of
    fn height_inside(&self, id: NodeId, around: Around) -> Around {
        let node = &self.nodes[id];
        let is_block = matches!(node.taffy_display(), Display::Block | Display::FlowRoot);
        if !is_block || node.is_table_cell() {
            return Around::default();
        }
        let style = self.child_layout_style(node);
        let height = style.size().height;
        let is_auto = is_auto_height(&style);
        if height.is_sizing_keyword() || height.is_auto() && !is_auto {
            return Around::default();
        }
        if is_auto {
            return match node.is_out_of_flow() {
                true => Around::default(),
                false => Around {
                    is_known: false,
                    is_filled: false,
                    ..around
                },
            };
        }
        let basis = around.height.filter(|_| !node.is_out_of_flow());
        let Some(height) = height.maybe_resolve(basis, resolve_calc_value) else {
            return match node.is_out_of_flow() {
                true => Around::default(),
                false => around,
            };
        };
        let limit =
            |limit: taffy::LengthPercentageAuto| limit.maybe_resolve(basis, resolve_calc_value);
        let height = limit(style.max_size().height).map_or(height, |max| height.min(max));
        let height = limit(style.min_size().height).map_or(height, |min| height.max(min));
        let edges = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => 0.0,
            taffy::BoxSizing::BorderBox => vertical_edges(&style),
        };
        Around {
            height: Some((height - edges).max(0.0)),
            is_known: true,
            is_filled: false,
        }
    }

    /// Ignores the margins of the user-agent sheet that collapse with the start (or `at_end`, the end) of
    /// `parent`: whether everything in the flow of it is only margins
    fn ignore_margins(&self, parent: NodeId, at_end: bool, found: &mut QuirkBoxes) -> bool {
        if self.nodes[parent].flags.is_inline_root() {
            let element = self.nodes[parent].element_data();
            let text = element.and_then(|el| el.inline_layout_data.as_deref());
            return text.is_none_or(|text| !text.has_lines());
        }
        let mut children: Vec<NodeId> =
            (self.child_ids(taffy_node_id(parent)).map(dom_node_id)).collect();
        if at_end {
            children.reverse();
        }
        for child in children {
            if !self.is_in_flow(child) {
                continue;
            }
            let node = &self.nodes[child];
            let quirky = quirky_margins(node);
            if quirky.start && !at_end {
                found.entry(child).or_default().without_margin.start = true;
            }
            if quirky.end && at_end {
                found.entry(child).or_default().without_margin.end = true;
            }
            let style = self.child_layout_style(node);
            let padding = style.padding().resolve_or_zero(None, resolve_calc_value);
            let border = style.border().resolve_or_zero(None, resolve_calc_value);
            let edges = padding + border;
            let has_height = !style.size().height.is_auto();
            let (edge, is_open) = match at_end {
                true => (edges.bottom, !has_height),
                false => (edges.top, true),
            };
            let has_least = (style.min_size().height)
                .maybe_resolve(None, resolve_calc_value)
                .is_some_and(|height| height > 0.0);
            drop(style);
            if edge > 0.0 || !is_open || !self.is_in_flow_of_parent(child) {
                return false;
            }
            let is_empty = crate::with_stack(|| self.ignore_margins(child, at_end, found));
            if !is_empty || has_height || has_least || edges.vertical_axis_sum() > 0.0 {
                return false;
            }
            if quirky.start || quirky.end {
                let without = &mut found.entry(child).or_default().without_margin;
                without.start |= quirky.start;
                without.end |= quirky.end;
            }
        }
        true
    }

    /// Makes the body as high as the root around it, which was just laid out: whether it is laid out again
    pub(crate) fn fill_body(&mut self, root: taffy::NodeId, page: f32) -> bool {
        if !self.doc.quirks_mode() || self.frame().is_vertical() {
            return false;
        }
        let Some(page) = self.filled_page(dom_node_id(root), page) else {
            return false;
        };
        let Some(body) = page.body else {
            return false;
        };
        let around = *self.nodes[page.root].unrounded_layout();
        let own = *self.nodes[body].unrounded_layout();
        let mut strut = Strut::default();
        strut.add(own.margin.bottom);
        if own.padding.bottom == 0.0 && own.border.bottom == 0.0 {
            self.add_margins_at_end(body, &mut strut);
        }
        let end = page.height.unwrap_or(around.size.height)
            - around.padding.bottom
            - around.border.bottom
            - strut.sum();
        let mut height = end - own.location.y;
        let style = self.child_layout_style(&self.nodes[body]);
        if style.box_sizing() == taffy::BoxSizing::ContentBox {
            height -= vertical_edges(&style);
        }
        drop(style);
        let least = (height > 0.0).then_some(height);
        let before = self.doc.quirk_boxes.entry(body).or_default();
        if before.least_height == least {
            return false;
        }
        before.least_height = least;
        self.doc.lay_out_again(body);
        true
    }

    /// Adds the margins at the end of the blocks in `parent` to `strut`, which it was laid out with
    fn add_margins_at_end(&self, parent: NodeId, strut: &mut Strut) {
        let node = &self.nodes[parent];
        if node.flags.is_inline_root() || node.taffy_display() != Display::Block {
            return;
        }
        let children: Vec<NodeId> =
            (self.child_ids(taffy_node_id(parent)).map(dom_node_id)).collect();
        for child in children.into_iter().rev().filter(|id| self.is_in_flow(*id)) {
            let layout = *self.nodes[child].unrounded_layout();
            strut.add(layout.margin.bottom);
            let is_open = layout.padding.bottom == 0.0
                && layout.border.bottom == 0.0
                && (self.child_layout_style(&self.nodes[child]).size().height).is_auto();
            if is_open && self.is_in_flow_of_parent(child) {
                crate::with_stack(|| self.add_margins_at_end(child, strut));
            }
            if layout.size.height > 0.0 || self.nodes[child].flags.is_inline_root() {
                return;
            }
            strut.add(layout.margin.top);
        }
    }
}

/// Whether the height is `auto`: what is made from it with `calc-size()` is a height of its own here
fn is_auto_height(style: &super::taffy_style::LayoutStyle<'_>) -> bool {
    let is_calc = matches!(style.style.groups.height(), SizeOf::CalcSize(_));
    style.size().height.is_auto() && !is_calc
}

fn vertical_edges(style: &super::taffy_style::LayoutStyle<'_>) -> f32 {
    let padding = style.padding().resolve_or_zero(None, resolve_calc_value);
    let border = style.border().resolve_or_zero(None, resolve_calc_value);
    (padding + border).vertical_axis_sum()
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    /// `html` at 400x400: at once, and after another height
    fn load(html: &str) -> [BaseDocument; 2] {
        [400, 600].map(|first| load_at(html, first))
    }

    fn load_at(html: &str, first: u32) -> BaseDocument {
        let viewport = |height| Viewport::new(400, height, 1.0, ColorScheme::Light);
        let config = DocumentConfig {
            viewport: Some(viewport(first)),
            ..Default::default()
        };
        let mut doc = crate::test_html::load_in_mode(html, config);
        doc.resolve(0.0);
        doc.set_viewport(viewport(400));
        doc.resolve(0.0);
        doc
    }

    /// The tops and heights of `body` and of what is in it, in document order
    fn boxes(doc: &BaseDocument) -> Vec<[f32; 2]> {
        let all = doc.query_selector_all("body, body *").unwrap();
        let place = |id: &crate::NodeId| {
            let node = &doc.nodes[*id];
            let top = node.absolute_position(0.0, 0.0).y;
            [top, node.unrounded_layout().size.height].map(|px| (px * 10.0).round() / 10.0)
        };
        all.iter().map(place).collect()
    }

    /// Chrome 159 at 400x400
    #[test]
    fn the_page_fills_the_viewport_and_starts_without_margins() {
        let line = "style='height:20px'";
        let cases: &[(String, &[[f32; 2]])] = &[
            (
                format!("<h1 {line}></h1><p {line}></p>"),
                &[[8.0, 376.0], [8.0, 20.0], [49.0, 20.0]],
            ),
            (
                format!("<div><h1 {line}></h1></div>"),
                &[[8.0, 370.6], [8.0, 20.0], [8.0, 20.0]],
            ),
            (
                "<h1 style='height:20px;margin-top:21px'></h1>".into(),
                &[[21.0, 357.6], [21.0, 20.0]],
            ),
            (
                format!("<body style='padding-top:5px'><p {line}></p>"),
                &[[8.0, 376.0], [13.0, 20.0]],
            ),
            (
                format!("<body style='height:100px'><p {line}></p>"),
                &[[8.0, 100.0], [8.0, 20.0]],
            ),
            (
                format!("<body style='float:left'><p {line}></p>"),
                &[[8.0, 20.0], [8.0, 20.0]],
            ),
            (
                format!("<style>html {{ margin: 10px }}</style><p {line}></p>"),
                &[[18.0, 356.0], [18.0, 20.0]],
            ),
            (
                format!("<!doctype html><p {line}></p>"),
                &[[16.0, 20.0], [16.0, 20.0]],
            ),
        ];
        for (html, want) in cases {
            for doc in load(html) {
                assert_eq!(boxes(&doc), *want, "{html}");
            }
        }
    }

    /// Chrome 159: the height of the cell, and where the last element in it is from its top
    #[test]
    fn cells_ignore_margins_of_the_user_agent() {
        let cases = [
            ("<p></p>", [20.0, 0.0]),
            ("<ul></ul>", [36.0, 0.0]),
            ("<pre></pre>", [20.0, 0.0]),
            ("<blockquote></blockquote>", [36.0, 0.0]),
            ("<div><h1></h1></div>", [41.4, 0.0]),
            ("<h1></h1><p></p>", [61.4, 41.0]),
            ("<b></b><p></p>", [20.0, 0.0]),
            ("<p style='height:auto'><b></b></p><h1></h1>", [41.4, 0.0]),
            ("<img width=0 height=0><p></p>", [36.0, 16.0]),
            ("<div style='margin-top:5px'><p></p></div>", [25.0, 5.0]),
            ("<figure></figure>", [52.0, 16.0]),
            ("<p style='margin-top:1em'></p>", [36.0, 16.0]),
        ];
        for (html, want) in cases {
            let docs = load(&format!(
                "<style>td {{ padding: 0 }} td > *, td * {{ font-family: serif }} \
                 td p, td ul, td pre, td blockquote, td h1, td figure {{ height: 20px }}</style>\
                 <table cellspacing=0><tr><td>{html}</table>"
            ));
            for doc in docs {
                let cell = doc.query_selector("td").unwrap().unwrap();
                let last = doc.query_selector_all("td *").unwrap();
                let node = |id: crate::NodeId| &doc.nodes[id];
                let top = |id| node(id).absolute_position(0.0, 0.0).y;
                let of_last = top(*last.last().unwrap()) - top(cell);
                let height = node(cell).unrounded_layout().size.height;
                let found = [height, of_last].map(|px| (px * 10.0).round() / 10.0);
                assert_eq!(found, want, "{html}");
            }
        }
    }

    /// The body fills a root of any height, and what is in it has percentages of that (Chrome 159 at
    /// 400x400)
    #[test]
    fn the_body_fills_a_root_with_a_height() {
        let filled = |top: f32, inner: f32| [[15.0, top], [18.0, inner], [18.0 + inner, inner]];
        for (style, want) in [
            ("height: 200px", filled(178.0, 86.0)),
            ("height: 50%; box-sizing: border-box", filled(168.0, 81.0)),
            ("min-height: 200px; max-height: 220px", filled(198.0, 96.0)),
            ("height: 20px", [[15.0, 11.0], [18.0, 0.0], [18.0, 5.0]]),
        ] {
            let html = format!(
                "<style>html {{ {style}; border: 2px solid; padding: 3px }} \
                 body {{ border: 3px solid; margin: 10px 11px 12px 14px }} \
                 i {{ display: block; width: 10px; height: 50% }} \
                 canvas {{ display: block; min-height: 50%; height: 5px }}</style><i></i><canvas></canvas>"
            );
            for doc in load(&html) {
                assert_eq!(boxes(&doc), want, "{style}");
            }
        }
        for style in [
            "display: inline-block",
            "height: calc-size(auto, size)",
            "width: 20px; aspect-ratio: 1; min-height: 0",
        ] {
            let [doc, _] = load(&format!("<style>body {{ {style} }}</style><i>x"));
            let body = doc.query_selector("body").unwrap().unwrap();
            let height = doc.nodes[body].unrounded_layout().size.height;
            assert!(height < 30.0, "{style}: {height}");
        }
        let [doc, _] = load(
            "<style>div { height: 200px }</style><div><p><canvas style='height: 5px; min-height: 50%'>",
        );
        let canvas = doc.query_selector("canvas").unwrap().unwrap();
        assert_eq!(doc.nodes[canvas].unrounded_layout().size.height, 5.0);
    }

    /// Chrome 159 at 400x400
    #[test]
    fn heights_in_percent_go_through_automatic_ones() {
        let cases: &[(&str, &[[f32; 2]])] = &[
            (
                "<div style='height:50%'>a</div>",
                &[[8.0, 384.0], [8.0, 192.0]],
            ),
            (
                "<div style='padding:5px'><div style='height:100%;width:10px'></div></div>",
                &[[8.0, 394.0], [8.0, 394.0], [13.0, 384.0]],
            ),
            (
                "<div><table style='height:50%'><tr><td>a</table></div>",
                &[
                    [8.0, 384.0],
                    [8.0, 192.0],
                    [8.0, 192.0],
                    [10.0, 188.0],
                    [10.0, 188.0],
                    [10.0, 188.0],
                ],
            ),
            (
                "<div style='max-height:50%;height:5000px'>a</div>",
                &[[8.0, 384.0], [8.0, 192.0]],
            ),
            (
                "<div style='min-height:50%'>a</div>",
                &[[8.0, 384.0], [8.0, 192.0]],
            ),
            // (what is around is not `auto`, or no block)
            (
                "<div style='height:100px'><p style='height:50%;margin:0'></div>",
                &[[8.0, 384.0], [8.0, 100.0], [8.0, 50.0]],
            ),
            (
                "<div style='display:flex'><i style='height:50%;width:9px'></i></div>",
                &[[8.0, 384.0], [8.0, 0.0], [8.0, 0.0]],
            ),
            (
                "<div style='position:absolute'><p style='height:50%;margin:0'></div>",
                &[[8.0, 384.0], [8.0, 0.0], [8.0, 0.0]],
            ),
        ];
        for (html, want) in cases {
            for doc in load(html) {
                assert_eq!(boxes(&doc), *want, "{html}");
            }
        }
    }

    /// How high a line of 30px in 20px text is with `content`, the picture 5x5 and the small text 16px,
    /// in quirks, limited-quirks and no-quirks mode, as Chrome 159 has it
    #[test]
    fn only_elements_with_text_make_a_line_higher() {
        const LIMITED: &str = "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' \
                               'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'>";
        let picture = "<b style='display:inline-block;width:5px;height:5px'></b>";
        let high = "<b style='line-height:40px'>";
        let cases = [
            (picture.to_owned(), 5.0, 30.0),
            (format!("{high}{picture}</b>"), 5.0, 40.0),
            (
                format!("{high}<b style='line-height:10px'>a</b></b>"),
                10.0,
                40.0,
            ),
            (
                format!("{high}b<b style='line-height:10px'>a</b></b>"),
                40.0,
                40.0,
            ),
            (format!("a{high}</b>"), 30.0, 40.0),
            (format!("{high}a</b>"), 40.0, 40.0),
            (
                format!("<b style='line-height:20px;padding:1px'>{picture}</b>"),
                20.0,
                30.0,
            ),
            (
                format!("<b style='line-height:10px;margin:1px'>{picture}</b>"),
                5.0,
                30.0,
            ),
            (format!("{picture}<br>{picture}"), 10.0, 60.0),
            (format!("{high}{picture}<br></b>{picture}"), 10.0, 70.0),
            (format!("{high}<br></b>{picture}"), 45.0, 70.0),
            (format!("{high}<b></b><br></b>{picture}"), 45.0, 70.0),
            (format!("{picture}{high}<br></b>{picture}"), 45.0, 70.0),
            (
                format!("{high}<b style='line-height:10px'>a</b><br></b>{picture}"),
                15.0,
                70.0,
            ),
            ("<br>".to_owned(), 30.0, 30.0),
            ("a<br><br>b".to_owned(), 90.0, 90.0),
            ("<br style='line-height:5px'>".to_owned(), 5.0, 30.0),
            ("<b><br style='line-height:2'></b>".to_owned(), 40.0, 30.0),
            ("a<br style='line-height:5px'>b".to_owned(), 60.0, 60.0),
            (format!("<pre>{picture}\n{picture}</pre>"), 10.0, 60.0),
            (
                format!("<p style='display:list-item'>{picture}"),
                30.0,
                30.0,
            ),
        ];
        for (content, quirks, standards) in cases {
            for (doctype, want) in [
                ("", quirks),
                (LIMITED, quirks),
                ("<!doctype html>", standards),
            ] {
                let html = format!(
                    "{doctype}<style>div {{ font: 20px/30px Go Mono; width: 300px }} \
                     p, pre {{ margin: 0; font: inherit }}</style><div>{content}</div>"
                );
                let [doc, _] = load(&html);
                let div = doc.query_selector("div").unwrap().unwrap();
                let height = doc.nodes[div].unrounded_layout().size.height;
                assert_eq!(height, want, "{doctype} {content}");
            }
        }
    }
}
