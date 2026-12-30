//! CSS vertical writing modes (`writing-mode` feature).
//!
//! Taffy is a horizontal-tb engine: `width`/x is the inline axis and `height`/+y the block axis.
//! Blitz runs each box's layout algorithm in the axes of the box's own writing mode and translates at
//! the boundary (see `acss_taffy::Frame` for the axis mapping):
//!
//! - Style getters: a box's own algorithm reads its style in its own writing mode
//!   (`get_core_container_style`); the algorithm laying it out reads it in *that* algorithm's writing mode
//!   (`get_*_child_style`, `get_oof_item_style`, [`BaseDocument::child_layout_style`]).
//!   [`LayoutPassState::layout_wm`] tracks the writing mode of the running algorithm.
//! - Orthogonal flows ([`compute_child_layout_in_own_wm`]): when a box's writing mode differs from its
//!   parent's, the `LayoutInput` is transposed into the box's axes, its auto inline size is
//!   resolved to fit-content (css-writing-modes-3 §7.3.1), and the `LayoutOutput` is transposed
//!   back. Percentage padding on such a box resolves against the containing block's inline size
//!   ([`LayoutPassState::orthogonal_percent_basis`]).
//! - Geometry: `unrounded_layout` is written by the placing algorithm in *its* writing mode.
//!   [`physical_layout`] converts it to physical coordinates (mirroring the block axis for `*-rl`
//!   modes), which `layout::round` does for every box before rounding it.
//!
//! [`compute_child_layout_in_own_wm`]: LayoutPassState::compute_child_layout_in_own_wm

use super::{BlockContext, LayoutPassState, resolve_calc_value};
use crate::document::BaseDocument;
use crate::dom_node_id;
use crate::node::Node;
use acss_taffy::Frame as WritingMode;
use taffy::{
    AvailableSpace, AxisStaticEdge, AxisStaticPosition, Layout, LayoutInput, LayoutOutput,
    MaybeResolve, NodeId, Point, ResolveOrZero, RoundTree, RunMode, ScrollableOverflow, Size,
};

impl BaseDocument {
    /// The writing mode in which the root element's layout algorithm runs: the HTML special case of
    /// css-writing-modes-3 §8 uses the `writing-mode` of its `<body>` child instead of its own.
    pub(crate) fn root_layout_wm(&self, root_id: crate::NodeId) -> WritingMode {
        let root = &self.nodes[root_id];
        let wm = root.writing_mode();
        if root.has_containment() {
            return wm;
        }
        root.children
            .iter()
            .map(|&child| &self.nodes[child])
            .find(|child| {
                child
                    .data
                    .downcast_element()
                    .is_some_and(|el| *el.name.local == *"body")
            })
            .filter(|body| !body.has_containment())
            .map(|body| body.writing_mode())
            .unwrap_or(wm)
    }
}

impl LayoutPassState<'_> {
    /// The writing mode in which `node_id`'s layout algorithm runs (the root's is resolved once per
    /// pass by [`BaseDocument::root_layout_wm`]).
    #[inline]
    pub(crate) fn layout_wm_of(&self, node_id: crate::NodeId) -> WritingMode {
        if Some(node_id) == self.root_id {
            self.root_wm
        } else {
            self.nodes[node_id].writing_mode()
        }
    }

    /// Lay out `node_id`, translating between the parent's writing mode and the node's own at an
    /// orthogonal-flow boundary.
    pub(crate) fn compute_child_layout_in_own_wm(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let node_wm = self.layout_wm_of(dom_node_id(node_id));
        let parent_wm = core::mem::replace(&mut self.layout_wm, node_wm);
        // Set by `dispatch_child_layout` when the node turns out to be a column flex container.
        let parent_align_axis_is_inline =
            core::mem::replace(&mut self.current_align_axis_is_inline, false);

        let output = if node_wm.is_vertical() == parent_wm.is_vertical() {
            let mut output = self.compute_child_layout_in_current_wm(node_id, inputs, block_ctx);
            if node_wm.is_vertical() && node_wm.is_vertical_lr() != parent_wm.is_vertical_lr() {
                // Parallel writing modes with opposite block directions (`vertical-lr` in `vertical-rl`
                // or vice versa) share Taffy's axes but run the block axis the other way.
                let extent = output.size.height;
                for candidate in output.oof_candidates.as_mut_slice() {
                    candidate.static_position.y =
                        mirror_static_position(candidate.static_position.y, extent);
                }
                self.mirror_overflow_of(node_id, &mut output, inputs.parent_size.width, false);
            }
            output
        } else {
            self.compute_orthogonal_child_layout(node_id, inputs, parent_wm)
        };

        self.layout_wm = parent_wm;
        self.current_align_axis_is_inline = parent_align_axis_is_inline;
        output
    }

    /// How high the table cell around the orthogonal box `node_id` says it is, whatever its rows make of it:
    /// the room for its lines
    fn room_in_cell(&self, node_id: crate::NodeId) -> Option<f32> {
        let parent = &self.nodes[self.nodes[node_id].layout_parent.get()?];
        if !parent.is_table_cell() || self.is_orthogonal_cell(parent.id) {
            return None;
        }
        let mut style = self.doc.layout_style_of(parent);
        style.flags -= acss_taffy::StyleFlags::IS_TABLE_CELL;
        let height = taffy::CoreStyle::size(&style).height;
        let height = height.maybe_resolve(None, resolve_calc_value)?;
        let around = match taffy::CoreStyle::box_sizing(&style) {
            taffy::BoxSizing::ContentBox => 0.0,
            taffy::BoxSizing::BorderBox => {
                let padding = taffy::CoreStyle::padding(&style);
                let border = taffy::CoreStyle::border(&style);
                let padding = padding.resolve_or_zero(None, resolve_calc_value);
                let border = border.resolve_or_zero(None, resolve_calc_value);
                (padding + border).vertical_axis_sum()
            }
        };
        Some((height - around).max(0.0))
    }

    /// The room for the lines of the orthogonal box `node_id` where its containing block has no size in that
    /// axis yet: as much as that may have, and no more than the page (nearest fixed-size scroll container
    /// not implemented)
    fn room_without_a_size(&mut self, node_id: crate::NodeId, parent_wm: WritingMode) -> f32 {
        let (width, height) = self.page_size();
        let of_page = if parent_wm.is_vertical() {
            width
        } else {
            height
        };
        self.doc.sized_by_page.insert(node_id);
        let parent = self.nodes[node_id].layout_parent.get();
        let limits = parent.map(|parent| self.limits_of_content(parent));
        match limits {
            Some((least, Some(most))) => of_page.min(most.max(least.unwrap_or(0.0))),
            _ => of_page,
        }
    }

    /// The least and the most height that the content of `node_id` has by its `min-height` and `max-height`, in
    /// its own frame
    fn limits_of_content(&self, node_id: crate::NodeId) -> (Option<f32>, Option<f32>) {
        let style = self.doc.layout_style_of(&self.nodes[node_id]);
        let limit = |limit: taffy::LengthPercentageAuto| {
            let limit = limit.maybe_resolve(None, resolve_calc_value)?;
            let edges = |rect: taffy::Rect<taffy::LengthPercentage>| {
                let rect = rect.resolve_or_zero(None, resolve_calc_value);
                rect.top + rect.bottom
            };
            Some(match taffy::CoreStyle::box_sizing(&style) {
                taffy::BoxSizing::ContentBox => limit,
                taffy::BoxSizing::BorderBox => {
                    let edges = edges(taffy::CoreStyle::padding(&style))
                        + edges(taffy::CoreStyle::border(&style));
                    (limit - edges).max(0.0)
                }
            })
        };
        let least = limit(taffy::CoreStyle::min_size(&style).height);
        (least, limit(taffy::CoreStyle::max_size(&style).height))
    }

    /// Whether the height of the box around `node_id` is none for that to go by, though it is known before what is
    /// in the box is: it has nothing by its `contain`, or its limits leave it one
    fn is_in_height_of_nothing(&self, node_id: crate::NodeId) -> bool {
        let Some(parent) = self.nodes[node_id].layout_parent.get() else {
            return false;
        };
        let style = self.doc.layout_style_of(&self.nodes[parent]);
        if !taffy::CoreStyle::size(&style).height.is_auto() {
            return false;
        }
        let is_empty =
            (self.nodes[parent].style()).is_some_and(|style| style.groups.contain().flags().size);
        is_empty
            || matches!(self.limits_of_content(parent), (Some(least), Some(most)) if least >= most)
    }

    /// The room for the lines of the orthogonal box `node_id` where the box around it, which has no height yet, asks
    /// how large it is without limits: a row of a flex container has that of the page, and a grid that of its
    /// `max-height`. Others want to know how long the lines would be
    fn room_across_items(&mut self, node_id: crate::NodeId, parent_wm: WritingMode) -> Option<f32> {
        let parent = self.nodes[node_id].layout_parent.get()?;
        match self.nodes[parent].taffy_display() {
            taffy::Display::Flex if !self.nodes[parent].is_column_flex_container() => {
                Some(self.room_without_a_size(node_id, parent_wm))
            }
            taffy::Display::Grid | taffy::Display::GridLanes => {
                let (least, most) = self.limits_of_content(parent);
                Some(most?.max(least.unwrap_or(0.0)))
            }
            _ => None,
        }
    }

    fn compute_orthogonal_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        parent_wm: WritingMode,
    ) -> LayoutOutput {
        let percent_basis = self.orthogonal_percent_basis.replace((
            dom_node_id(node_id),
            inputs.parent_size.width.unwrap_or(0.0),
        ));

        let own_inline_basis = inputs.parent_size.width;
        let mut inputs = inputs.transpose();
        let of_cell = self.room_in_cell(dom_node_id(node_id));
        if inputs.parent_size.width.is_some() && self.is_in_height_of_nothing(dom_node_id(node_id))
        {
            inputs.parent_size.width = None;
        }
        let room = match of_cell.or(inputs.parent_size.width) {
            Some(size) => size,
            None => self.room_without_a_size(dom_node_id(node_id), parent_wm),
        };
        // (its percentages are of the same)
        if inputs.run_mode != RunMode::PerformHiddenLayout {
            inputs.parent_size.width = Some(room);
        }

        // A table cell is as large as its rows and columns make it, whatever it says itself
        let is_cell = self.nodes[dom_node_id(node_id)].is_table_cell();
        let known = inputs.known_dimensions;
        if is_cell && known.width.is_some() && known.height.is_some() {
            inputs.sizing_mode = taffy::SizingMode::ContentSize;
        }

        // A block container stretches its in-flow children's inline size and passes it as a known
        // dimension. For an orthogonal child that is its block size, which is content-sized.
        // (An out-of-flow box's known dimensions come from its insets and are kept.)
        let node = &self.nodes[dom_node_id(node_id)];
        let placed_by_block_container = !self.is_out_of_flow(node_id)
            && node
                .layout_parent
                .get()
                .map(|parent| self.nodes[parent].taffy_display() == taffy::Display::Block)
                .unwrap_or(true);
        if placed_by_block_container
            && taffy::CoreStyle::size(&self.doc.layout_style_of(node))
                .height
                .is_auto()
        {
            inputs.known_dimensions.height = None;
            inputs.known_dimensions_are_definite.height = false;
        }

        let is_intrinsic_inline_measurement = inputs.axis == taffy::RequestedAxis::Horizontal
            && matches!(
                inputs.available_space.width,
                AvailableSpace::MinContent | AvailableSpace::MaxContent
            );
        let across = (inputs.available_space.width == AvailableSpace::MaxContent)
            .then(|| self.room_across_items(dom_node_id(node_id), parent_wm))
            .flatten();
        let room = across.unwrap_or(room);
        let is_intrinsic_inline_measurement = is_intrinsic_inline_measurement && across.is_none();

        if inputs.run_mode != RunMode::PerformHiddenLayout
            && inputs.known_dimensions.width.is_none()
            && !is_intrinsic_inline_measurement
        {
            let style = self.doc.layout_style_of(&self.nodes[dom_node_id(node_id)]);
            let inline_size_is_auto = taffy::CoreStyle::size(&style).width.is_auto();
            let margin = taffy::CoreStyle::margin(&style)
                .resolve_or_zero(own_inline_basis, resolve_calc_value);
            drop(style);
            if inline_size_is_auto {
                // css-writing-modes-3 §7.3.1: an auto inline size in an orthogonal flow is
                // fit-content against the available space in that axis
                let available = match inputs.available_space.width {
                    AvailableSpace::Definite(size) => size,
                    _ => (room - margin.left - margin.right).max(0.0),
                };
                let measure = |doc: &mut Self, available_space: AvailableSpace| {
                    let measure_inputs = LayoutInput {
                        run_mode: RunMode::ComputeSize,
                        axis: taffy::RequestedAxis::Horizontal,
                        known_dimensions: Size {
                            width: None,
                            height: inputs.known_dimensions.height,
                        },
                        available_space: Size {
                            width: available_space,
                            height: inputs.available_space.height,
                        },
                        ..inputs
                    };
                    doc.compute_child_layout_in_current_wm(node_id, measure_inputs, None)
                        .size
                        .width
                };
                let max_content = measure(self, AvailableSpace::MaxContent);
                let min_content = measure(self, AvailableSpace::MinContent);
                inputs.known_dimensions.width = Some(available.min(max_content).max(min_content));
                inputs.known_dimensions_are_definite.width = true;
            }
        }

        let mut output = self.compute_child_layout_in_current_wm(node_id, inputs, None);
        self.orthogonal_percent_basis = percent_basis;
        if inputs.run_mode == RunMode::PerformLayout {
            let data = self.nodes[dom_node_id(node_id)].layout_data_mut();
            data.baselines_across = output.baselines;
        }
        let (vertical, horizontal_axis) = match self.layout_wm.is_vertical() {
            true => (self.layout_wm, false),
            false => (parent_wm, true),
        };
        if !vertical.is_vertical_lr() {
            let basis = inputs.parent_size.width;
            self.mirror_overflow_of(node_id, &mut output, basis, horizontal_axis);
        }
        transpose_static_positions(&mut output, self.layout_wm, parent_wm);
        output.transpose()
    }
}

impl LayoutPassState<'_> {
    /// acrender: turn the overflow in `output`, `node_id`'s in the running algorithm's axes, around
    /// for an algorithm in which its x axis (`horizontal`) or its y axis runs the other way
    fn mirror_overflow_of(
        &self,
        node_id: NodeId,
        output: &mut LayoutOutput,
        basis: Option<f32>,
        horizontal: bool,
    ) {
        let style = self.doc.layout_style_of(&self.nodes[dom_node_id(node_id)]);
        let border = taffy::CoreStyle::border(&style)
            .resolve_or_zero(basis, crate::layout::resolve_calc_value);
        let overflow = output.scrollable_overflow_rect;
        output.scrollable_overflow_rect = match horizontal {
            true => {
                let extent = output.size.width - border.left - border.right;
                mirror_overflow(overflow.transpose(), extent).transpose()
            }
            false => mirror_overflow(overflow, output.size.height - border.top - border.bottom),
        };
    }
}

/// acrender: `overflow`, from the start of a padding box `extent` px high, from its other end up
fn mirror_overflow(overflow: ScrollableOverflow, extent: f32) -> ScrollableOverflow {
    let reversed = overflow.is_reversed();
    ScrollableOverflow::new(
        taffy::Rect {
            left: overflow.left(),
            right: overflow.right(),
            top: (extent - overflow.bottom()).min(0.0),
            bottom: (extent - overflow.top()).max(0.0),
        },
        Point {
            x: reversed.x,
            y: !reversed.y,
        },
    )
}

/// acrender: the overflow of `logical`, as [`physical_layout`] has it
pub fn physical_overflow(logical: &Layout, placer_wm: WritingMode) -> ScrollableOverflow {
    let overflow = logical.scrollable_overflow_rect;
    if !placer_wm.is_vertical() {
        return overflow;
    }
    let edges = logical.border.top + logical.border.bottom;
    match placer_wm.is_vertical_lr() {
        true => overflow.transpose(),
        false => mirror_overflow(overflow, logical.size.height - edges).transpose(),
    }
}

/// Map the static positions of `output`'s out-of-flow candidates (relative to the border box of a
/// node laid out in `child_wm`) into `parent_wm`, ahead of [`LayoutOutput::transpose`],
/// which leaves them untouched. The block axis of `vertical-rl` runs against Taffy's
/// coordinate, so that coordinate is mirrored within the node's size.
fn transpose_static_positions(
    output: &mut LayoutOutput,
    child_wm: WritingMode,
    parent_wm: WritingMode,
) {
    if output.oof_candidates.is_empty() {
        return;
    }
    let vertical_wm = if child_wm.is_vertical() {
        child_wm
    } else {
        parent_wm
    };
    let mirror_block = !vertical_wm.is_vertical_lr();
    let size = output.size;
    for candidate in output.oof_candidates.as_mut_slice() {
        let Point { mut x, mut y } = candidate.static_position;
        if mirror_block {
            if child_wm.is_vertical() {
                y = mirror_static_position(y, size.height);
            } else {
                x = mirror_static_position(x, size.width);
            }
        }
        candidate.static_position = Point { x: y, y: x };
    }
}

fn mirror_static_position(position: AxisStaticPosition, extent: f32) -> AxisStaticPosition {
    let flip = |edge: AxisStaticEdge| match edge {
        AxisStaticEdge::Start => AxisStaticEdge::End,
        AxisStaticEdge::End => AxisStaticEdge::Start,
        AxisStaticEdge::Center => AxisStaticEdge::Center,
    };
    AxisStaticPosition {
        area: taffy::Line {
            start: extent - position.area.end,
            end: extent - position.area.start,
        },
        align: taffy::AxisStaticAlign {
            keyword: flip(position.align.keyword),
            fallback: flip(position.align.fallback),
            ..position.align
        },
    }
}

/// `logical`, written by a placing algorithm running in `placer_wm` within a box of physical size
/// `placer_size`, in physical coordinates.
pub(super) fn physical_layout(
    logical: Layout,
    placer_wm: WritingMode,
    placer_size: Size<f32>,
) -> Layout {
    if !placer_wm.is_vertical() {
        return logical;
    }
    Layout {
        location: Point {
            x: if placer_wm.is_vertical_lr() {
                logical.location.y
            } else {
                placer_size.width - logical.location.y - logical.size.height
            },
            y: logical.location.x,
        },
        size: logical.size.transpose(),
        scrollbar_size: logical.scrollbar_size.transpose(),
        scrollable_overflow_rect: physical_overflow(&logical, placer_wm),
        border: placer_wm.physical_rect(logical.border),
        padding: placer_wm.physical_rect(logical.padding),
        margin: placer_wm.physical_rect(logical.margin),
        ..logical
    }
}

impl BaseDocument {
    /// `node_id`'s document-relative position and unrounded layout in physical coordinates, for
    /// CSSOM geometry. `unrounded_layout` itself is left in the placing algorithm's writing mode (see
    /// `layout::round`), so the containing-block chain is physicalised root-down in a single
    /// descent, each box in its placer's writing mode and size.
    pub(crate) fn physical_unrounded_geometry(
        &self,
        node_id: crate::NodeId,
    ) -> (crate::util::Point<f32>, Layout) {
        // Without a vertical box on the containing-block chain there is nothing to physicalise: the
        // chain sums as in the build without this feature.
        // acrender: a cached containing block can be a node dropped since (stale query watches hit it)
        // acrender: a sticky box (or one inside it) is where its physical sticky offset puts it, and a
        // box positioned against the viewport cancels the viewport's scroll, as painting does
        let start = &self.nodes[node_id];
        let mut has_vertical = start.layout_data().writing_mode.is_vertical();
        let mut current = start.containing_block();
        while let Some(node) = current.and_then(|id| self.nodes.get(id)) {
            has_vertical |= node.layout_data().writing_mode.is_vertical();
            current = node.containing_block();
        }
        if !has_vertical {
            return (
                self.unrounded_chain_position(node_id),
                *start.unrounded_layout(),
            );
        }

        let root_id = self.try_root_element().map(|root| root.id);
        let (mut pos, placer_wm, placer_size) = self.placer_geometry(start, node_id, root_id);
        let layout = physical_layout(*start.unrounded_layout(), placer_wm, placer_size);
        let sticky = start.sticky_offset();
        let cancel = crate::layout::paint_tree::fixed_scroll_cancel(&self.nodes, node_id);
        pos.x += layout.location.x + sticky.x + cancel.x;
        pos.y += layout.location.y + sticky.y + cancel.y;
        (pos, layout)
    }

    /// Document-relative position, writing mode and physical size of the box that places `node`.
    fn placer_geometry(
        &self,
        node: &Node,
        node_id: crate::NodeId,
        root_id: Option<crate::NodeId>,
    ) -> (crate::util::Point<f32>, WritingMode, Size<f32>) {
        let Some(placer_id) = node
            .containing_block()
            .filter(|id| Some(node_id) != root_id && self.nodes.get(*id).is_some())
        else {
            let (width, height) = self.page_size();
            let viewport = Size { width, height };
            let wm = root_id.map_or(WritingMode::default(), |root| {
                self.nodes[root].layout_data().writing_mode
            });
            return (crate::util::Point { x: 0.0, y: 0.0 }, wm, viewport);
        };

        let placer = &self.nodes[placer_id];
        let (mut pos, grand_wm, grand_size) =
            crate::with_stack(|| self.placer_geometry(placer, placer_id, root_id));
        let logical = placer.unrounded_layout();
        let (location, size) = if grand_wm.is_vertical() {
            let physical = physical_layout(*logical, grand_wm, grand_size);
            (physical.location, physical.size)
        } else {
            (logical.location, logical.size)
        };
        let sticky = placer.sticky_offset();
        let cancel = crate::layout::paint_tree::fixed_scroll_cancel(&self.nodes, placer_id);
        pos.x += location.x + sticky.x - placer.scroll_offset().x as f32 + cancel.x;
        pos.y += location.y + sticky.y - placer.scroll_offset().y as f32 + cancel.y;
        (pos, placer.layout_data().writing_mode, size)
    }
}

#[cfg(all(test, feature = "writing-mode"))]
mod tests {
    use crate::DocumentConfig;
    use crate::traits::shell::{ColorScheme, Viewport};

    #[test]
    fn boxes_that_are_as_long_as_the_page_change_with_it() {
        let viewport = |height| Viewport::new(400, height, 1.0, ColorScheme::Light);
        let html = "<!DOCTYPE html><style>body { margin: 0 } #a { writing-mode: vertical-rl; height: 50% } \
                    i { display: inline-block; width: 10px; height: 40px }</style>\
                    <div><div id=a><i></i><i></i><i></i></div></div>";
        let config = DocumentConfig {
            viewport: Some(viewport(200)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        let mut size_at = |height| {
            doc.set_viewport(viewport(height));
            doc.resolve(0.0);
            let id = doc.query_selector("#a").unwrap().unwrap();
            doc.nodes[id].final_layout().size.height
        };
        assert_eq!([200, 300, 200].map(&mut size_at), [100.0, 150.0, 100.0]);
    }
}
