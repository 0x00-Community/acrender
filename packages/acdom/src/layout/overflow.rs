//! acrender: overflow propagation to the viewport (CSS Overflow 3 §3.3). The viewport takes the
//! `overflow` of the root element, or of the HTML body element when the root is an `html` element
//! whose overflow is `visible` in both axes; the element whose values it takes then has `visible`
//! overflow itself. The computed values stay as they are (`getComputedStyle` still answers
//! `hidden`): what changes is the overflow every reader of a box uses, [`Node::used_overflow`].
//!
//! The element is found as Chrome finds it (`Document::ViewportDefiningElement`): no element when
//! the root has no box; the body only when it is the first `body` or `frameset` child of an HTML
//! `html` root, has a box, and neither it nor the root applies any containment (Chrome 159:
//! `contain: paint`, `contain: style` or `container-type: inline-size` on the body, and
//! `contain: style` on the root, keep a `body { overflow-x: hidden }` its own scroll container).

use acss::properties::keywords::{Float, Overflow};
use markup5ever::{local_name, ns};

use taffy::{
    CoreStyle as _, LayoutBlockContainer as _, LayoutPartialTree as _, MaybeResolve as _,
    ResolveOrZero as _, RoundTree as _, TraversePartialTree as _,
};

use crate::layout::damage::ALL_DAMAGE;
use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::Node;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, ElementData, dom_node_id};

const VISIBLE: taffy::Point<Overflow> = taffy::Point {
    x: Overflow::Visible,
    y: Overflow::Visible,
};

impl LayoutPassState<'_> {
    /// acrender: the absolutely positioned boxes with no containing block but the initial one are in
    /// what the page scrolls over, as in Chrome: taffy lays them out with the root and leaves them
    /// out of its overflow. A `position: fixed` box is not, nor one all before the page's start.
    /// `root` was laid out and is not rounded yet.
    pub(crate) fn add_absolute_boxes_to_root_overflow(&mut self, root: taffy::NodeId) {
        let of_root = self.nodes[dom_node_id(root)].unrounded_layout();
        let (border, before) = (of_root.border, of_root.scrollable_overflow_rect);
        let mut overflow = before.rect();
        for index in 0..self.hoisted_child_count(root) {
            let child = self.get_hoisted_child_id(root, index);
            let style = self.get_core_container_style(child);
            if style.position() != taffy::Position::Absolute {
                continue;
            }
            let own = style.overflow();
            let contained = own.x.is_scroll_container()
                || own.y.is_scroll_container()
                || style.contain().contains_scrollable_overflow();
            drop(style);
            let layout = self.nodes[dom_node_id(child)].unrounded_layout();
            let content = layout.scrollable_overflow_rect;
            let end = |own, size: f32, content: f32| match own == taffy::Overflow::Visible {
                true if !contained => size.max(content),
                _ => size,
            };
            let width = end(
                own.x,
                layout.size.width,
                layout.border.left + content.right(),
            );
            let height = end(
                own.y,
                layout.size.height,
                layout.border.top + content.bottom(),
            );
            let right = layout.location.x - border.left + width;
            let bottom = layout.location.y - border.top + height;
            if width > 0.0 && height > 0.0 && right > 0.0 && bottom > 0.0 {
                overflow.right = overflow.right.max(right);
                overflow.bottom = overflow.bottom.max(bottom);
            }
        }
        self.nodes[dom_node_id(root)]
            .unrounded_layout_mut()
            .scrollable_overflow_rect =
            taffy::ScrollableOverflow::new(overflow, before.is_reversed());
    }
}

/// acrender: the margins that collapse with one another where blocks end
#[derive(Clone, Copy, Default)]
pub(super) struct Strut {
    positive: f32,
    negative: f32,
}

impl Strut {
    pub(super) fn add(&mut self, margin: f32) {
        self.positive = self.positive.max(margin);
        self.negative = self.negative.min(margin);
    }

    pub(super) fn sum(self) -> f32 {
        self.positive + self.negative
    }
}

impl LayoutPassState<'_> {
    /// acrender: a box that scrolls scrolls past the margins of the blocks and floats in it, as in
    /// Chrome (css-overflow-3 §2.2): taffy counts their border boxes. `output` is that of
    /// `scroller`, whose children were just placed.
    pub(crate) fn add_margins_to_overflow(
        &mut self,
        scroller: taffy::NodeId,
        inputs: taffy::LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        let style = self.get_core_container_style(scroller);
        let overflow = style.overflow();
        if !overflow.x.is_scroll_container() && !overflow.y.is_scroll_container() {
            return;
        }
        let basis = inputs.parent_size.width;
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        drop(style);
        let before = output.scrollable_overflow_rect;
        let mut rect = before.rect();
        let reversed = before.is_reversed();
        for child in self.child_ids(scroller).collect::<Vec<_>>() {
            let style = self.get_block_child_style(child);
            if style.position().is_out_of_flow() {
                continue;
            }
            let float = *style.style.groups.float() != Float::None;
            let moved = relative_offset(&style);
            drop(style);
            let layout = self.nodes[dom_node_id(child)].unrounded_layout();
            let x = layout.location.x - moved.x - border.left;
            match reversed.x {
                true => rect.left = rect.left.min(x - layout.margin.left - padding.left),
                false => {
                    let end = x + layout.size.width + layout.margin.right + padding.right;
                    rect.right = rect.right.max(end);
                }
            }
            if float {
                let end = layout.location.y - moved.y - border.top + layout.size.height;
                rect.bottom = rect.bottom.max(end + layout.margin.bottom + padding.bottom);
            }
        }
        let mut strut = Strut::default();
        let end = self
            .end_of_blocks(scroller, &mut strut)
            .map_or(padding.top, |end| end - border.top);
        rect.bottom = rect.bottom.max(end + strut.sum() + padding.bottom);
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(rect, reversed);
    }

    /// A flex container that scrolls scrolls past the margins of an item without an area too, such as
    /// one that shrank to nothing next to them: taffy leaves it out. `output` is that of `scroller`,
    /// just laid out
    pub(super) fn add_empty_items_to_overflow(
        &self,
        scroller: taffy::NodeId,
        inputs: taffy::LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        let style = self.get_core_container_style(scroller);
        let overflow = style.overflow();
        if !overflow.x.is_scroll_container() && !overflow.y.is_scroll_container() {
            return;
        }
        let basis = inputs.parent_size.width;
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        drop(style);
        let reversed = output.scrollable_overflow_rect.is_reversed();
        let mut rect = output.scrollable_overflow_rect.rect();
        for child in self.child_ids(scroller) {
            let node = &self.nodes[dom_node_id(child)];
            let layout = node.unrounded_layout();
            let has_area = layout.size.width > 0.0 && layout.size.height > 0.0;
            if has_area || node.is_out_of_flow() {
                continue;
            }
            let moved = relative_offset(&self.get_block_child_style(child));
            let x = layout.location.x - moved.x - border.left;
            let y = layout.location.y - moved.y - border.top;
            let margin = layout.margin + padding;
            match reversed.x {
                true => rect.left = rect.left.min(x - margin.left),
                false => rect.right = rect.right.max(x + layout.size.width + margin.right),
            }
            match reversed.y {
                true => rect.top = rect.top.min(y - margin.top),
                false => rect.bottom = rect.bottom.max(y + layout.size.height + margin.bottom),
            }
        }
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(rect, reversed);
    }

    /// Where the last block in the flow of `parent` that is not all margin ends, with the margins
    /// from there on in `strut`; none when they are all there is
    fn end_of_blocks(&self, parent: taffy::NodeId, strut: &mut Strut) -> Option<f32> {
        let children: Vec<_> = self.child_ids(parent).collect();
        for &child in children.iter().rev() {
            let style = self.get_block_child_style(child);
            if style.position().is_out_of_flow() || *style.style.groups.float() != Float::None {
                continue;
            }
            let moved = relative_offset(&style);
            let auto_height = style.size().height.is_auto();
            drop(style);
            let node = &self.nodes[dom_node_id(child)];
            let layout = node.unrounded_layout();
            strut.add(layout.margin.bottom);
            let at = layout.location.y - moved.y;
            if layout.size.height == 0.0 && !node.flags.is_inline_root() {
                strut.add(layout.margin.top);
                // (one that is all margin has those of its blocks in it)
                let mut inner = *strut;
                if node.taffy_display() == taffy::Display::Block
                    && crate::with_stack(|| self.end_of_blocks(child, &mut inner)).is_none()
                {
                    *strut = inner;
                }
                continue;
            }
            // what the margin of its own last block went through, it ends with
            if auto_height
                && layout.padding.bottom == 0.0
                && layout.border.bottom == 0.0
                && node.taffy_display() == taffy::Display::Block
                && !node.flags.is_inline_root()
            {
                let mut inner = *strut;
                let end = crate::with_stack(|| self.end_of_blocks(child, &mut inner));
                if end.is_some_and(|end| (end - layout.size.height).abs() < 1.0 / 64.0) {
                    *strut = inner;
                }
            }
            return Some(at + layout.size.height);
        }
        None
    }
}

impl Node {
    /// What the tracks of a grid container take, those without an item too, from its border box
    pub(super) fn grid_tracks(&self) -> Option<taffy::Rect<f32>> {
        let across = |tracks: &taffy::DetailedGridTracksInfo| {
            let ends = tracks.positions.iter();
            let ends = ends.map(|track| (track.start.min(track.end), track.start.max(track.end)));
            ends.reduce(|all, track| (all.0.min(track.0), all.1.max(track.1)))
        };
        // (lanes have no tracks along them: only what is in them counts there)
        let nothing = (f32::INFINITY, f32::NEG_INFINITY);
        let ((left, right), (top, bottom)) = match &self.element_data()?.detailed_layout_info {
            taffy::DetailedLayoutInfo::Grid(grid) => (across(&grid.columns)?, across(&grid.rows)?),
            taffy::DetailedLayoutInfo::GridLanes(lanes) => match lanes.columns() {
                Some(columns) => (across(columns)?, nothing),
                None => (nothing, across(&lanes.tracks)?),
            },
            _ => return None,
        };
        Some(taffy::Rect {
            left,
            top,
            right,
            bottom,
        })
    }
}

impl LayoutPassState<'_> {
    /// A grid that scrolls scrolls over all of its tracks and the padding around them, as in Chrome
    /// (css-grid-2 §5.3): taffy counts the items in them. `output` is that of `scroller`, just laid
    /// out
    pub(super) fn add_tracks_to_overflow(
        &self,
        scroller: taffy::NodeId,
        inputs: taffy::LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        let style = self.get_core_container_style(scroller);
        let overflow = style.overflow();
        if !overflow.x.is_scroll_container() && !overflow.y.is_scroll_container() {
            return;
        }
        let Some(tracks) = self.nodes[dom_node_id(scroller)].grid_tracks() else {
            return;
        };
        let basis = inputs.parent_size.width;
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        let reversed = output.scrollable_overflow_rect.is_reversed();
        let mut rect = output.scrollable_overflow_rect.rect();
        match reversed.x {
            true => rect.left = rect.left.min(tracks.left - border.left - padding.left),
            false => rect.right = (rect.right).max(tracks.right - border.left + padding.right),
        }
        match reversed.y {
            true => rect.top = rect.top.min(tracks.top - border.top - padding.top),
            false => rect.bottom = (rect.bottom).max(tracks.bottom - border.top + padding.bottom),
        }
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(rect, reversed);
    }

    /// What the flow of the scroll container `scroller` takes with its padding, its padding box at
    /// least: the containing block of the boxes that are placed all over what it scrolls
    /// (css-position-4 "scrollable containing block"). From its border box, in the axes of its
    /// layout
    pub(super) fn area_of_flow(&self, scroller: NodeId) -> taffy::Rect<f32> {
        let node = &self.nodes[scroller];
        let layout = *node.unrounded_layout();
        let padding = layout.padding;
        let bars = node.insets_of_bars(&layout);
        let mut border = layout.border;
        border.left += bars.left;
        let reversed = layout.scrollable_overflow_rect.is_reversed();
        let mut flow = taffy::Rect {
            left: border.left,
            top: border.top,
            right: layout.size.width - border.right - bars.right,
            bottom: layout.size.height - border.bottom - bars.bottom,
        };
        let mut take = |left: f32, top: f32, right: f32, bottom: f32| {
            match reversed.x {
                true => flow.left = flow.left.min(left - padding.left),
                false => flow.right = flow.right.max(right + padding.right),
            }
            match reversed.y {
                true => flow.top = flow.top.min(top - padding.top),
                false => flow.bottom = flow.bottom.max(bottom + padding.bottom),
            }
        };
        let content = (border.left + padding.left, border.top + padding.top);
        if let Some(text) = node
            .element_data()
            .and_then(|element| element.inline_layout_data.as_deref())
        {
            let scale = text.layout.scale().max(f32::MIN_POSITIVE);
            let (width, height) = (text.layout.width() / scale, text.layout.height() / scale);
            let lines = text.line_space().rect_to_box(taffy::Rect {
                left: 0.0,
                right: width,
                top: 0.0,
                bottom: height.max(text.lines_height),
            });
            let (x, y) = content;
            take(
                x + lines.left,
                y + lines.top,
                x + lines.right,
                y + lines.bottom,
            );
            return flow;
        }
        let id = crate::taffy_node_id(scroller);
        for child in self.child_ids(id) {
            let style = self.get_block_child_style(child);
            if style.position().is_out_of_flow() {
                continue;
            }
            let moved = relative_offset(&style);
            drop(style);
            let layout = self.nodes[dom_node_id(child)].unrounded_layout();
            let (margin, size) = (layout.margin, layout.size);
            let (x, y) = (layout.location.x - moved.x, layout.location.y - moved.y);
            let (right, bottom) = (x + size.width, y + size.height);
            take(
                x - margin.left,
                y - margin.top,
                right + margin.right,
                bottom + margin.bottom,
            );
        }
        if let Some(tracks) = node.grid_tracks() {
            take(tracks.left, tracks.top, tracks.right, tracks.bottom);
        }
        flow
    }
}

/// How far `position: relative` moves a box of `style`
pub(super) fn relative_offset(style: &impl taffy::CoreStyle) -> taffy::Point<f32> {
    if style.position() != taffy::Position::Relative {
        return taffy::Point::ZERO;
    }
    let inset = style.inset();
    let px = |value: taffy::LengthPercentageAuto| value.maybe_resolve(None, resolve_calc_value);
    let axis = |start, end| px(start).unwrap_or_else(|| px(end).map_or(0.0, |end: f32| -end));
    taffy::Point {
        x: axis(inset.left, inset.right),
        y: axis(inset.top, inset.bottom),
    }
}

impl BaseDocument {
    /// acrender: find the element whose `overflow` the viewport takes after a restyle, and damage
    /// the element that gave it up and the one that takes it on: their boxes lay out with
    /// different overflow although their own styles may be unchanged (the root's `overflow`
    /// changed, or a body was inserted or removed).
    pub(crate) fn update_viewport_overflow_element(&mut self) {
        let element = self.find_viewport_overflow_element();
        let previous = self.nodes.viewport_overflow_element();
        if element == previous {
            return;
        }
        self.nodes.set_viewport_overflow_element(element);
        for id in [previous, element].into_iter().flatten() {
            if let Some(node) = self.nodes.get_mut(id) {
                node.insert_damage(ALL_DAMAGE);
            }
        }
    }

    /// The element whose `overflow` applies to the viewport (see the module documentation)
    fn find_viewport_overflow_element(&self) -> Option<NodeId> {
        // the root of an SVG image clips what is in it itself (Chrome 159: to its rounded corners, and
        // before its transform)
        if self.is_svg_image() {
            return None;
        }
        let root = self.try_root_element()?;
        let root_style = root.style()?;
        if root_style.is_display_none() {
            return None;
        }
        let root_is_html = root
            .element_data()
            .is_some_and(|el| el.name.ns == ns!(html) && el.name.local == local_name!("html"));
        let root_is_visible = *root_style.groups.overflow_x() == Overflow::Visible
            && *root_style.groups.overflow_y() == Overflow::Visible;
        if root_is_html && root_is_visible && !root.applies_any_containment() {
            // HTML's "the body element": the first child of the html element that is a body or a
            // frameset
            let body = root
                .children
                .iter()
                .map(|&id| &self.nodes[id])
                .find(|child| {
                    child.element_data().is_some_and(|el| {
                        el.name.ns == ns!(html)
                            && matches!(
                                el.name.local,
                                local_name!("body") | local_name!("frameset")
                            )
                    })
                });
            if let Some(body) = body
                && body.style().is_some_and(|style| !style.is_display_none())
                && !body.applies_any_containment()
            {
                return Some(body.id);
            }
        }
        Some(root.id)
    }

    /// acrender: the viewport's overflow in each axis (CSS Overflow 3 §3.3): that of the element
    /// whose overflow it takes, with `visible` as `auto` and `clip` as `hidden`; `auto` when it
    /// takes none. An axis that is `hidden` scrolls only programmatically.
    pub fn viewport_overflow(&self) -> taffy::Point<Overflow> {
        let as_viewport = |overflow: Overflow| match overflow {
            Overflow::Visible => Overflow::Auto,
            Overflow::Clip => Overflow::Hidden,
            overflow => overflow,
        };
        if self.is_svg_image() || self.frame_owner.is_fixed {
            return taffy::Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            };
        }
        self.nodes
            .viewport_overflow_element()
            .and_then(|id| self.nodes.get(id)?.style())
            .map_or(
                taffy::Point {
                    x: Overflow::Auto,
                    y: Overflow::Auto,
                },
                |style| taffy::Point {
                    x: as_viewport(*style.groups.overflow_x()),
                    y: as_viewport(*style.groups.overflow_y()),
                },
            )
    }
}

impl Node {
    /// acrender: whether this is the element whose `overflow` the viewport takes
    /// ([`BaseDocument::viewport_overflow`]); its box has `visible` overflow
    pub fn gives_overflow_to_viewport(&self) -> bool {
        self.tree().viewport_overflow_element() == Some(self.id)
    }

    /// acrender: the overflow of this box in each physical axis, as everything that clips,
    /// scrolls, sticks, paints, hits or lays out by it reads it: the computed `overflow-x` and
    /// `overflow-y`, or `visible` for the element whose values the viewport takes
    pub fn used_overflow(&self) -> taffy::Point<Overflow> {
        if self.gives_overflow_to_viewport() || self.is_split_inline() || self.is_row_or_group() {
            return VISIBLE;
        }
        let overflow = self.style().map_or(VISIBLE, |style| taffy::Point {
            x: *style.groups.overflow_x(),
            y: *style.groups.overflow_y(),
        });
        // (replaced content is cut or not, and never scrolls, css-overflow-3 §3.1)
        let scrolls = |axis| !matches!(axis, Overflow::Visible | Overflow::Clip);
        if (scrolls(overflow.x) || scrolls(overflow.y))
            && (self.element_data()).is_some_and(crate::layout::replaced::is_replaced_element)
        {
            return overflow.map(|axis| match axis {
                Overflow::Visible => axis,
                _ => Overflow::Clip,
            });
        }
        overflow
    }

    /// acrender: whether this box clips its overflow (its used `overflow` is other than `visible`
    /// in either axis)
    pub fn clips_overflow(&self) -> bool {
        // an image that is laid out as its text shows none of it outside its box, as in Chrome
        if self
            .element_data()
            .is_some_and(ElementData::is_image_as_box)
        {
            return true;
        }
        let overflow = self.used_overflow();
        overflow.x != Overflow::Visible || overflow.y != Overflow::Visible
    }

    /// acrender: whether this box is a scroll container (its used `overflow` is other than
    /// `visible` or `clip` in either axis), the box a sticky descendant sticks to
    pub fn is_scroll_container(&self) -> bool {
        self.scrolls_along(taffy::AbsoluteAxis::Horizontal)
            || self.scrolls_along(taffy::AbsoluteAxis::Vertical)
    }

    /// acrender: whether this box is a scroll container in the physical `axis`: one with `overflow-x: auto`
    /// and `overflow-y: clip` is in one alone
    pub(crate) fn scrolls_along(&self, axis: taffy::AbsoluteAxis) -> bool {
        let overflow = self.used_overflow();
        let overflow = match axis {
            taffy::AbsoluteAxis::Horizontal => overflow.x,
            taffy::AbsoluteAxis::Vertical => overflow.y,
        };
        !matches!(overflow, Overflow::Visible | Overflow::Clip)
    }

    /// acrender: whether any containment applies to this element (Chrome's
    /// `ShouldApplyAnyContainment`), which keeps the body's overflow from the viewport: style
    /// containment (`contain: style`, `content`, `strict`, a size `container-type`, a
    /// `content-visibility` other than `visible`) applies to every element; layout, paint and
    /// size containment only to a box that is not a non-atomic inline or an internal table box
    pub fn applies_any_containment(&self) -> bool {
        let Some(style) = self.style() else {
            return false;
        };
        let g = &style.groups;
        let flags = style.containment();
        if flags.style || g.container_type().size.is_some() {
            return true;
        }
        (flags.layout || flags.paint || flags.size || flags.inline_size)
            && !self.is_non_atomic_inline()
            && self.display_style().is_some_and(|display| {
                display.outside() != crate::layout::display::DisplayOutside::InternalTable
                    || display.inside() == crate::layout::display::DisplayInside::TableCell
            })
    }
}

#[cfg(test)]
mod tests {
    use acss::properties::keywords::Overflow;
    use markup5ever::{QualName, local_name, ns};

    use crate::scrolling::{ScrollBehavior, ScrollTarget};
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    fn load(page: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(page, config);
        doc.resolve(0.0);
        doc
    }

    fn body(doc: &BaseDocument) -> NodeId {
        doc.find_body_node().unwrap().id
    }

    fn element(doc: &BaseDocument) -> Option<&'static str> {
        let id = doc.nodes.viewport_overflow_element()?;
        let el = doc.nodes[id].element_data()?;
        Some(match &*el.name.local {
            "html" => "html",
            "body" => "body",
            _ => "other",
        })
    }

    #[test]
    fn margins_of_what_has_no_area_are_scrolled_to() {
        // (Chrome 159)
        let cases = [
            (
                "flex",
                "<p style='width: 50px; height: 20px; margin-right: 950px'>",
                [950.0, 60.0],
            ),
            (
                "flex",
                "<p style='width: 50px; flex: none; margin-right: 950px'>",
                [1000.0, 60.0],
            ),
            (
                "flex; padding: 10px",
                "<p style='width: 0; height: 20px; margin: 0 200px 100px 0'>",
                [220.0, 140.0],
            ),
            (
                "block",
                "<p style='height: 60px; margin-bottom: 30px'></p>\
                 <div style='margin-bottom: 100px'><p style='margin-top: -20px'></div>",
                [100.0, 140.0],
            ),
        ];
        for (display, inner, size) in cases {
            let doc = load(&format!(
                "<!doctype html><style>p {{ margin: 0 }}</style><div id=a style='width: 100px; \
                 height: 60px; overflow: hidden; display: {display}'>{inner}</div>"
            ));
            let node = &doc.nodes[doc.get_element_by_id("a").unwrap()];
            assert_eq!([node.scroll_width(), node.scroll_height()], size, "{inner}");
        }
    }

    #[test]
    fn the_viewport_takes_the_body_overflow_as_chrome_finds_it() {
        let page = |html: &str, body: &str| {
            format!(
                "<!doctype html><html style=\"{html}\"><head></head><body style=\"{body}\">\
                 <div style=\"height:2000px\"></div></body></html>"
            )
        };
        // Chrome 159 for the first eight: which element's overflow the page scrolls by, seen from
        // whether a `position: sticky; top: 0` child of the body sticks to the viewport; the last
        // two as Blink's `ViewportDefiningElement` has them (a body or a root with no box)
        let cases = [
            ("", "", Some("body")),
            ("", "overflow-x:hidden", Some("body")),
            (
                "overflow:hidden",
                "overflow:auto;height:300px",
                Some("html"),
            ),
            ("overflow:auto", "overflow-x:hidden", Some("html")),
            ("", "overflow-x:hidden;contain:paint", Some("html")),
            ("", "overflow-x:hidden;contain:style", Some("html")),
            (
                "",
                "overflow-x:hidden;container-type:inline-size",
                Some("html"),
            ),
            ("contain:style", "overflow-x:hidden", Some("html")),
            ("", "display:none", Some("html")),
            ("display:none", "", None),
        ];
        for (html, body, expected) in cases {
            let doc = load(&page(html, body));
            assert_eq!(element(&doc), expected, "html {{{html}}} body {{{body}}}");
        }
    }

    #[test]
    fn the_element_that_gives_its_overflow_away_is_damaged_when_it_changes() {
        let mut doc = load(
            "<!doctype html><html><head></head><body style=\"overflow:auto;height:300px\">\
             <div style=\"height:2000px\"></div></body></html>",
        );
        let body = body(&doc);
        assert!(!doc.nodes[body].is_scroll_container());
        let root = doc.root_element().id;
        doc.mutate().set_attribute(
            root,
            QualName::new(None, ns!(), local_name!("style")),
            "overflow:hidden",
        );
        doc.resolve(0.0);
        assert_eq!(element(&doc), Some("html"));
        assert!(doc.nodes[body].is_scroll_container());
        // its own scroller now: 300px tall, its 2000px of content scrolled inside it
        assert_eq!(doc.nodes[body].final_layout().size.height, 300.0);
        assert_eq!(doc.nodes[body].scroll_height(), 2000.0);

        doc.mutate()
            .clear_attribute(root, QualName::new(None, ns!(), local_name!("style")));
        doc.resolve(0.0);
        assert_eq!(element(&doc), Some("body"));
        assert!(!doc.nodes[body].is_scroll_container());
    }

    #[test]
    fn the_page_scrolls_to_what_is_placed_absolutely_in_it_as_in_chrome() {
        // (Chrome 159, an 800x600 viewport): scrollWidth and scrollHeight of the root
        let cases = [
            (
                "position:absolute;top:900px;width:10px;height:10px",
                [800.0, 910.0],
            ),
            (
                "position:absolute;left:900px;width:10px;height:10px",
                [910.0, 600.0],
            ),
            (
                "position:absolute;top:900px;width:10px;height:10px;transform:none;overflow:hidden",
                [800.0, 910.0],
            ),
            (
                "position:fixed;top:900px;width:10px;height:10px",
                [800.0, 600.0],
            ),
            (
                "position:absolute;top:900px;left:-50px;width:10px;height:10px",
                [800.0, 600.0],
            ),
            (
                "position:absolute;top:900px;width:10px;height:0",
                [800.0, 600.0],
            ),
            (
                "position:absolute;top:10px;width:10px;height:10px;border:5px solid",
                [800.0, 2015.0],
            ),
            (
                "position:absolute;top:10px;width:10px;height:10px;overflow:hidden",
                [800.0, 600.0],
            ),
        ];
        for (style, expected) in cases {
            let inner = match expected[1] == 2015.0 || style.ends_with("overflow:hidden") {
                true => "<p style=\"margin:0;height:2000px\"></p>",
                false => "",
            };
            let doc = load(&format!(
                "<!doctype html><html><head></head><body><div style=\"{style}\">{inner}</div></body></html>"
            ));
            let max = doc.scroll_state(ScrollTarget::Viewport, true).1.max;
            assert_eq!([max.x + 800.0, max.y + 600.0], expected, "{style}");
        }
    }

    #[test]
    fn a_removed_body_gives_the_viewport_back_to_the_root_and_a_new_one_takes_it() {
        let mut doc = load(
            "<!doctype html><html><head></head><body style=\"overflow:hidden\">\
             <div style=\"height:2000px\"></div></body></html>",
        );
        let root = doc.root_element().id;
        let viewport = |doc: &BaseDocument| {
            let o = doc.viewport_overflow();
            (o.x, o.y)
        };
        assert_eq!(viewport(&doc), (Overflow::Hidden, Overflow::Hidden));

        // until the next restyle the viewport reads the dropped body as no element
        let old_body = body(&doc);
        doc.mutate().remove_and_drop_node(old_body);
        assert_eq!(viewport(&doc), (Overflow::Auto, Overflow::Auto));
        let _ = doc.element_from_point(50.0, 50.0);
        doc.scroll_viewport_by(0.0, -100.0);
        doc.resolve(0.0);
        assert_eq!(element(&doc), Some("html"));
        assert_eq!(viewport(&doc), (Overflow::Auto, Overflow::Auto));

        let style = QualName::new(None, ns!(), local_name!("style"));
        let mut m = doc.mutate();
        let new_body =
            m.create_element(QualName::new(None, ns!(html), local_name!("body")), vec![]);
        m.set_attribute(new_body, style.clone(), "overflow:hidden;height:100px");
        let tall = m.create_element(QualName::new(None, ns!(html), local_name!("div")), vec![]);
        m.set_attribute(tall, style, "height:2000px");
        m.append_children(new_body, &[tall]);
        m.append_children(root, &[new_body]);
        drop(m);
        doc.resolve(0.0);
        assert_eq!(element(&doc), Some("body"));
        assert_eq!(viewport(&doc), (Overflow::Hidden, Overflow::Hidden));
        // Chrome 159, the same steps by script: the new 100px body is no scroller (its scrollTop
        // stays 0), its 2000px are the page's, which scrolls 1408px by script and none by the user
        assert!(!doc.nodes[new_body].is_scroll_container());
        doc.scroll_to(new_body, 0.0, 50.0, ScrollBehavior::Instant);
        assert_eq!(doc.nodes[new_body].scroll_offset().y, 0.0);
        assert_eq!(doc.scroll_state(ScrollTarget::Viewport, false).1.max.y, 0.0);
        assert_eq!(
            doc.scroll_state(ScrollTarget::Viewport, true).1.max.y,
            1408.0
        );
    }

    /// A page of the kind that sticks a header to the viewport: a 10px block with a 30px top
    /// margin, a `position: sticky; top: 0` header, 2000px of content and a box placed at
    /// (100, 450), with `css` setting the overflow of the root and the body
    fn sticky_header_page(css: &str) -> String {
        format!(
            "<!doctype html><html><head><style>html,body{{margin:0}}\
             #h{{position:sticky;top:0;height:50px}} #m{{margin-top:30px;height:10px}}\
             #c{{height:2000px}} #far{{position:absolute;left:100px;top:450px;width:100px;height:100px}}\
             {css}</style></head><body><div id=m></div><div id=h></div><div id=c></div>\
             <div id=far></div></body></html>"
        )
    }

    fn id_at(doc: &BaseDocument, x: f32, y: f32) -> String {
        let Some(hit) = doc.element_from_point(x, y) else {
            return String::new();
        };
        let el = doc.nodes[hit].element_data().unwrap();
        match el.attr(local_name!("id")) {
            Some(id) => id.to_owned(),
            None => el.name.local.to_string(),
        }
    }

    /// What Chrome reports for a page: the body's top and height (`getBoundingClientRect`) and
    /// `scrollHeight`, how far the page scrolls by script and by the user, then, scrolled by
    /// script to each of 0, 200 and 500, the header's top and what `elementFromPoint` finds at
    /// (50, 20), (50, 299), (50, 400) and (150, 500), and last the body's `scrollTop` after
    /// setting it to 100 at the top of the page
    struct Chrome {
        css: &'static str,
        body: [f32; 3],
        scroll: [f64; 2],
        steps: [(f32, [&'static str; 4]); 3],
        body_scroll_top: f64,
    }

    /// Chrome 159 at 800x600 (overlay scrollbars) on `sticky_header_page`
    const CHROME: [Chrome; 8] = [
        // the body's `overflow-x: hidden` is the viewport's: the body clips nothing, collapses its
        // child's margin and is no scroll container, so the header sticks to the viewport
        Chrome {
            css: "body{overflow-x:hidden}",
            body: [30.0, 2060.0, 2060.0],
            scroll: [1490.0, 1490.0],
            steps: [
                (40.0, ["html", "c", "c", "far"]),
                (0.0, ["h", "c", "c", "c"]),
                (0.0, ["h", "c", "c", "c"]),
            ],
            body_scroll_top: 0.0,
        },
        // a body 300px tall: its content overflows it unclipped, into the page's scroll, and the
        // header sticks to the viewport until the body's end pushes it off
        Chrome {
            css: "body{overflow:auto;height:300px}",
            body: [30.0, 300.0, 2060.0],
            scroll: [1490.0, 1490.0],
            steps: [
                (40.0, ["html", "c", "c", "far"]),
                (0.0, ["h", "c", "c", "c"]),
                (-220.0, ["c", "c", "c", "c"]),
            ],
            body_scroll_top: 0.0,
        },
        // `overflow: hidden` on the viewport: the page scrolls by script only
        Chrome {
            css: "body{overflow:hidden}",
            body: [30.0, 2060.0, 2060.0],
            scroll: [1490.0, 0.0],
            steps: [
                (40.0, ["html", "c", "c", "far"]),
                (0.0, ["h", "c", "c", "c"]),
                (0.0, ["h", "c", "c", "c"]),
            ],
            body_scroll_top: 0.0,
        },
        // `clip` is `hidden` on the viewport
        Chrome {
            css: "body{overflow:clip;height:300px}",
            body: [30.0, 300.0, 2060.0],
            scroll: [1490.0, 0.0],
            steps: [
                (40.0, ["html", "c", "c", "far"]),
                (0.0, ["h", "c", "c", "c"]),
                (-220.0, ["c", "c", "c", "c"]),
            ],
            body_scroll_top: 0.0,
        },
        // the root's overflow is the viewport's, so the body's is its own: a 300px scroller,
        // which the header sticks to
        Chrome {
            css: "html{overflow:hidden} body{overflow:auto;height:300px}",
            body: [0.0, 300.0, 2090.0],
            scroll: [0.0, 0.0],
            steps: [
                (40.0, ["body", "c", "html", "far"]),
                (40.0, ["body", "c", "html", "far"]),
                (40.0, ["body", "c", "html", "far"]),
            ],
            body_scroll_top: 100.0,
        },
        // likewise a body that scrolls in neither direction: the header sticks to it, and goes
        Chrome {
            css: "html{overflow:auto} body{overflow-x:hidden}",
            body: [0.0, 2090.0, 2090.0],
            scroll: [1490.0, 1490.0],
            steps: [
                (40.0, ["body", "c", "c", "far"]),
                (-160.0, ["c", "c", "c", "c"]),
                (-460.0, ["c", "c", "c", "c"]),
            ],
            body_scroll_top: 0.0,
        },
        // paint containment keeps the body's overflow its own: it clips its content and the
        // box placed in it
        Chrome {
            css: "body{overflow:hidden;height:300px;contain:paint}",
            body: [0.0, 300.0, 2090.0],
            scroll: [0.0, 0.0],
            steps: [
                (40.0, ["body", "c", "html", "html"]),
                (40.0, ["body", "c", "html", "html"]),
                (40.0, ["body", "c", "html", "html"]),
            ],
            body_scroll_top: 100.0,
        },
        // a flex item whose overflow the viewport takes keeps the automatic minimum size of a
        // scroll container, as Chrome's flex layout reads its computed overflow: the body fills
        // the 600px viewport and its content overflows it into the page's scroll
        Chrome {
            css: "html{display:flex;flex-direction:column;width:800px;height:100%} \
                  body{flex:1 1 0;overflow-x:hidden}",
            body: [0.0, 600.0, 2090.0],
            scroll: [1490.0, 1490.0],
            steps: [
                (40.0, ["body", "c", "c", "far"]),
                (0.0, ["h", "c", "c", "c"]),
                (0.0, ["h", "c", "c", "c"]),
            ],
            body_scroll_top: 0.0,
        },
    ];

    #[test]
    fn the_viewport_scrolls_sticks_and_clips_by_the_overflow_it_takes_as_in_chrome() {
        const POINTS: [(f32, f32); 4] =
            [(50.0, 20.0), (50.0, 299.0), (50.0, 400.0), (150.0, 500.0)];
        for case in &CHROME {
            let css = case.css;
            let mut doc = load(&sticky_header_page(css));
            let body = body(&doc);
            let root = doc.root_element().id;
            let rect = doc.get_client_bounding_rect(body).unwrap();
            let actual = [
                rect.y as f32,
                rect.height as f32,
                doc.nodes[body].scroll_height(),
            ];
            assert_eq!(
                actual, case.body,
                "{css}: the body's top, height and scrollHeight"
            );
            let scroll = [
                doc.scroll_state(ScrollTarget::Viewport, true).1.max.y,
                doc.scroll_state(ScrollTarget::Viewport, false).1.max.y,
            ];
            assert_eq!(
                scroll, case.scroll,
                "{css}: how far the page scrolls by script and by the user"
            );
            for ((top, hits), sy) in case.steps.iter().zip([0.0, 200.0, 500.0]) {
                doc.scroll_to(root, 0.0, sy, ScrollBehavior::Instant);
                doc.resolve(0.0);
                let h = doc.get_element_by_id("h").unwrap();
                let y = doc.get_client_bounding_rect(h).unwrap().y as f32;
                assert_eq!(y, *top, "{css}: the header's top at page scroll {sy}");
                let found: Vec<String> = POINTS.iter().map(|(x, y)| id_at(&doc, *x, *y)).collect();
                assert_eq!(
                    found, hits,
                    "{css}: elementFromPoint at {POINTS:?}, page scroll {sy}"
                );
            }
            doc.scroll_to(root, 0.0, 0.0, ScrollBehavior::Instant);
            doc.scroll_to(body, 0.0, 100.0, ScrollBehavior::Instant);
            assert_eq!(
                doc.nodes[body].scroll_offset().y,
                case.body_scroll_top,
                "{css}: the body's scrollTop after setting it to 100"
            );
        }
    }
}
