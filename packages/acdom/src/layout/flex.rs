//! acrender: flex containers, whose items with `auto` margins Taffy centres (or puts at the end)
//! in a line they are too large for too, where they would start before the line does. css-flexbox-1
//! §9.6 has such margins zero and the item at the start of the line, so that all of it can be
//! scrolled to: a dialog with `margin: auto` in a window it does not fit starts at the window's top.
//!
//! A flex container as wide as its contents is found that width first, and its contents are laid out
//! in it then: a column is as wide as the widest of its items, a row as all of them, each no
//! further from its `flex-basis` than it may flex (§9.9). Taffy lays them out in the width there is
//! room for instead and takes what comes out: a picture in a column is then as high as that width
//! makes it, and as wide as that height does, which is all of the room, and the items of a row share what
//! their contents need by those and not by how they flex.
//!
//! The same for a block container (a float, an inline block, a box out of the flow): what is in it has
//! nothing to be a percentage of while that width is found, and then has the width. Taffy resolves
//! those of its children once, before.
//!
//! A column as high as its contents is as high as its items are before they flex: each has its
//! `flex-basis`, within its limits. Taffy takes what they contain or their `height` for those that
//! grow, where that is more.
use taffy::{
    AbsoluteAxis, AvailableSpace, BoxSizing, CompactLength, CoreStyle as _, FlexDirection,
    FlexWrap, FlexboxContainerStyle as _, FlexboxItemStyle as _, LayoutInput, LayoutOutput,
    LayoutPartialTree as _, Line, MaybeMath as _, MaybeResolve as _, NodeId, Overflow,
    RequestedAxis, ResolveOrZero as _, RunMode, Size, SizingMode, compute_block_layout,
    compute_flexbox_layout, compute_grid_layout,
};

use acss_taffy::StyleFlags;

use super::replaced::is_replaced_element;
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Row,
    Column,
    Grid,
}

/// A flex or grid container as wide as its contents
struct ByContents {
    kind: Kind,
    /// Its padding and borders beside them
    edges: f32,
    /// The same and its scrollbar
    around: f32,
    /// `min-width` and `max-width`, of the border box
    limits: (Option<f32>, Option<f32>),
    /// Its content box, where the height of that is definite, and no width
    parent: Size<Option<f32>>,
    /// Between the items of a row
    gap: f32,
    wraps: bool,
    /// Whether a column ends at a height, and goes on beside that, or the lines have a number: only
    /// the algorithm knows them
    has_lines: bool,
}

/// Whether `inputs` ask how wide a box is alone
pub(super) fn finds_width(inputs: LayoutInput) -> bool {
    inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal
}

/// `inputs` for a box that is `width` wide
pub(super) fn with_width(mut inputs: LayoutInput, width: f32) -> LayoutInput {
    inputs.known_dimensions.width = Some(width);
    inputs.known_dimensions_are_definite.width = true;
    inputs
}

impl LayoutPassState<'_> {
    pub(crate) fn compute_flex_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        self.lay_out_level(node_id, inputs, Self::compute_flex)
    }

    fn compute_flex(&mut self, node_id: NodeId, mut inputs: LayoutInput) -> LayoutOutput {
        let around = std::mem::replace(&mut self.finds_height, false);
        if self.is_as_high_as_its_items(node_id, inputs) {
            let mut measured = inputs;
            measured.run_mode = RunMode::ComputeSize;
            measured.axis = RequestedAxis::Vertical;
            self.finds_height = true;
            let output = self.compute_flex_in(node_id, measured);
            self.finds_height = false;
            if inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Vertical {
                self.finds_height = around;
                return output;
            }
            inputs.known_dimensions.height = Some(output.size.height);
            inputs.known_dimensions_are_definite.height = false;
        }
        let output = self.compute_flex_in(node_id, inputs);
        self.finds_height = around;
        output
    }

    /// Whether `node_id` is a column of no height of its own with an item that grows from a length
    fn is_as_high_as_its_items(&self, node_id: NodeId, inputs: LayoutInput) -> bool {
        if inputs.known_dimensions.height.is_some() || finds_width(inputs) {
            return false;
        }
        if !self.is_column(node_id) {
            return false;
        }
        let style = self.get_core_container_style(node_id);
        let height = style.size().height;
        let has_height = inputs.sizing_mode == SizingMode::InherentSize
            && (height.maybe_resolve(inputs.parent_size.height, resolve_calc_value)).is_some();
        if has_height || style.aspect_ratio().is_some() {
            return false;
        }
        let children = self.nodes[dom_node_id(node_id)].layout_children.borrow();
        let mut children = children.as_deref().unwrap_or_default().iter();
        children.any(|&child| {
            let node = &self.nodes[child];
            let style = self.child_layout_style(node);
            !node.is_out_of_flow()
                && style.flex_grow() > 0.0
                && (style.flex_basis().maybe_resolve(None, resolve_calc_value)).is_some()
        })
    }

    fn compute_flex_in(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let inputs = self.around_edges(node_id, inputs);
        if self.finds_width_of_contents(node_id, inputs)
            && let Some(width) = self.width_of_contents(node_id, inputs)
        {
            return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
        }
        if inputs.run_mode != RunMode::PerformLayout {
            return compute_flexbox_layout(self, node_id, inputs);
        }
        if !self.doc.too_large_across.is_empty() {
            let doc = &mut *self.doc;
            let children = doc.nodes[dom_node_id(node_id)].layout_children.borrow();
            for child in children.as_deref().unwrap_or_default() {
                doc.too_large_across.remove(child);
            }
        }
        let output = compute_flexbox_layout(self, node_id, inputs);
        let across = match self.get_core_container_style(node_id).flex_direction() {
            FlexDirection::Row | FlexDirection::RowReverse => AbsoluteAxis::Vertical,
            FlexDirection::Column | FlexDirection::ColumnReverse => AbsoluteAxis::Horizontal,
        };
        let children = self.nodes[dom_node_id(node_id)].layout_children.borrow();
        let too_large = children.as_deref().unwrap_or_default().iter().copied();
        let too_large = too_large.filter(|&child| {
            let node = &self.nodes[child];
            if node.is_out_of_flow() {
                return false;
            }
            let used = node.unrounded_layout().margin;
            let margin = self.child_layout_style(node).margin();
            // Only a margin worked out in too small a line is negative and `auto`
            match across {
                AbsoluteAxis::Vertical => {
                    (margin.top.is_auto() && used.top < 0.0)
                        || (margin.bottom.is_auto() && used.bottom < 0.0)
                }
                AbsoluteAxis::Horizontal => {
                    (margin.left.is_auto() && used.left < 0.0)
                        || (margin.right.is_auto() && used.right < 0.0)
                }
            }
        });
        let too_large: Vec<_> = too_large.map(|child| (child, across)).collect();
        drop(children);
        if too_large.is_empty() {
            return output;
        }
        self.doc.too_large_across.extend(too_large);
        compute_flexbox_layout(self, node_id, inputs)
    }

    /// What the flex or grid container `node_id` adds to the width of its contents, if it is as wide as those
    fn by_contents(&self, node_id: NodeId, inputs: LayoutInput) -> Option<ByContents> {
        let (known, parent) = (inputs.known_dimensions, inputs.parent_size);
        let node = &self.nodes[dom_node_id(node_id)];
        if known.width.is_some() {
            return None;
        }
        let kind = match node.taffy_display() {
            taffy::Display::Flex if self.is_column(node_id) => Kind::Column,
            taffy::Display::Flex => Kind::Row,
            taffy::Display::Grid | taffy::Display::GridLanes => Kind::Grid,
            _ => return None,
        };
        let style = self.get_core_container_style(node_id);
        let size = style.size();
        let is_sized = inputs.sizing_mode == SizingMode::InherentSize
            && (size.width.maybe_resolve(parent.width, resolve_calc_value)).is_some();
        let has_height = known.height.is_some() || !size.height.is_auto();
        if is_sized || has_height && style.aspect_ratio().is_some() {
            return None;
        }
        let (min, max) = (style.min_size(), style.max_size());
        let padding = (style.padding()).resolve_or_zero(parent.width, resolve_calc_value);
        let border = (style.border()).resolve_or_zero(parent.width, resolve_calc_value);
        let edges = (padding + border).sum_axes();
        let bars = |overflow: Overflow| match overflow {
            Overflow::Scroll => style.scrollbar_width(),
            _ => 0.0,
        };
        let adjustment = match style.box_sizing() {
            BoxSizing::ContentBox => edges,
            BoxSizing::BorderBox => Size::ZERO,
        };
        let limit = |limit: taffy::LengthPercentageAuto| {
            let limit = limit.maybe_resolve(parent.width, resolve_calc_value);
            limit.map(|limit| limit + adjustment.width)
        };
        let height = known.height.or_else(|| {
            let height = size
                .height
                .maybe_resolve(parent.height, resolve_calc_value)?;
            Some(height + adjustment.height)
        });
        let height = height.map(|height| {
            let around = edges.height + bars(style.overflow().x);
            (height - around).max(0.0)
        });
        let wraps = style.flex_wrap() != FlexWrap::NoWrap;
        Some(ByContents {
            kind,
            edges: edges.width,
            around: edges.width + bars(style.overflow().y),
            limits: (limit(min.width), limit(max.width)),
            parent: Size {
                width: None,
                height,
            },
            gap: style.gap().width.resolve_or_zero(None, resolve_calc_value),
            wraps,
            has_lines: wraps
                && (kind == Kind::Column && (has_height || !max.height.is_auto())
                    || style.flex_line_count() > 1),
        })
    }

    /// Whether the size of the flex item `child` across its container is a keyword other than `stretch`,
    /// and it would be stretched if it were `auto`
    pub(super) fn is_sized_across(
        &self,
        child: &crate::Node,
        style: &super::taffy_style::LayoutStyle<'_>,
    ) -> bool {
        let size = style.size();
        let is_keyword = |size: taffy::Dimension| size.is_sizing_keyword() && !size.is_stretch();
        if !is_keyword(size.width) && !is_keyword(size.height) {
            return false;
        }
        let Some(parent) = child.layout_parent.get() else {
            return false;
        };
        let across = match self.is_column(taffy_node_id(parent)) {
            true => size.width,
            false => size.height,
        };
        let align = taffy::FlexboxItemStyle::align_self(style).unwrap_or_else(|| {
            self.get_core_container_style(taffy_node_id(parent))
                .align_items()
        });
        use taffy::AlignItemsKeyword::{Normal, Stretch};
        is_keyword(across) && matches!(align.keyword, Normal | Stretch)
    }

    /// The `inputs` a picture is measured with to find its size along the wrapping flex container it
    /// is in. Taffy already gives it the room across the container, but how high or wide its line
    /// is, which a stretched item fills, is only known later and does not go through its ratio.
    pub(super) fn before_lines_are_known(
        &self,
        node: &crate::Node,
        style: &super::taffy_style::LayoutStyle<'_>,
        mut inputs: LayoutInput,
    ) -> LayoutInput {
        let Some(parent) = node.layout_parent.get().map(taffy_node_id) else {
            return inputs;
        };
        if inputs.run_mode != taffy::RunMode::ComputeSize
            || inputs.sizing_mode != taffy::SizingMode::ContentSize
            || self.nodes[dom_node_id(parent)].taffy_display() != taffy::Display::Flex
            || self.get_core_container_style(parent).flex_wrap() == FlexWrap::NoWrap
        {
            return inputs;
        }
        let (size, known) = (style.size(), &mut inputs.known_dimensions);
        match self.is_column(parent) {
            true if known.height.is_none() && size.width.is_auto() => known.width = None,
            false if known.width.is_none() && size.height.is_auto() => known.height = None,
            _ => {}
        }
        inputs
    }

    /// Whether the height of the flex container `node_id` depends on its contents
    pub(super) fn is_flex_of_unknown_height(&self, node_id: NodeId, inputs: LayoutInput) -> bool {
        self.nodes[dom_node_id(node_id)].taffy_display() == taffy::Display::Flex
            && !self.inner_size(node_id, inputs).height.is_definite()
    }

    /// `inputs` for the flex container `node_id`: where it is as high as its items, the room there is
    /// for it is not what these are stretched to in a row, and a column is not broken into several,
    /// however little of that is under it (nor for the least height it can have)
    pub(super) fn as_high_as_items(&self, node_id: NodeId, inputs: LayoutInput) -> LayoutInput {
        let breaks = inputs.known_dimensions.height.is_none()
            && inputs.available_space.height != AvailableSpace::MaxContent
            && (!self.is_column(node_id)
                || self.get_core_container_style(node_id).flex_wrap() != FlexWrap::NoWrap);
        // (a ratio makes it as high as that, or as the highest item, and breaks it there)
        let by_ratio = self.basis_of_height.map(|(of, _)| of) == Some(dom_node_id(node_id));
        if !breaks || by_ratio || self.inner_size(node_id, inputs).height.is_definite() {
            return inputs;
        }
        let available_space = Size {
            height: AvailableSpace::MaxContent,
            ..inputs.available_space
        };
        LayoutInput {
            available_space,
            ..inputs
        }
    }

    /// `inputs` with the width of the container `node_id` where that depends on its contents, which
    /// is found first: they are laid out in that
    pub(super) fn with_width_of_contents(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutInput {
        if finds_width(inputs)
            || inputs.run_mode == RunMode::PerformHiddenLayout
            || self.by_contents(node_id, inputs).is_none()
        {
            return inputs;
        }
        let measured = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Horizontal,
            ..inputs
        };
        let output = self.compute_child_layout_in_current_wm(node_id, measured, None);
        with_width(inputs, output.size.width)
    }

    /// How wide the block container `node_id` is, where `inputs` do not say
    pub(super) fn width_of_blocks(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> Option<LayoutOutput> {
        if inputs.known_dimensions.width.is_some()
            || inputs.run_mode == RunMode::PerformHiddenLayout
        {
            return None;
        }
        let measured = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Horizontal,
            ..inputs
        };
        let of_contents = self.sized_contents;
        let flags = of_contents.map_or(StyleFlags::empty(), |(_, flags)| flags);
        self.sized_contents = Some((dom_node_id(node_id), flags | StyleFlags::FINDS_WIDTH));
        // Its height is known all the same, for percentages of it
        let basis_of_height = self.basis_of_height;
        let inherent = LayoutInput {
            sizing_mode: SizingMode::InherentSize,
            ..inputs
        };
        if let AvailableSpace::Definite(height) = self.inner_size(node_id, inherent).height {
            self.basis_of_height = Some((dom_node_id(node_id), height));
        }
        #[cfg(feature = "floats")]
        let around = self.beside.take();
        #[cfg(feature = "floats")]
        {
            self.beside = self.find_beside_floats(node_id, inputs.available_space.width);
        }
        let output = compute_block_layout(self, node_id, measured, None);
        #[cfg(feature = "floats")]
        {
            self.beside = around;
        }
        self.basis_of_height = basis_of_height;
        self.sized_contents = of_contents;
        Some(output)
    }

    /// Whether how wide the contents of the flex container `node_id` are is being worked out
    pub(super) fn finds_width_of_contents(&self, node_id: NodeId, inputs: LayoutInput) -> bool {
        finds_width(inputs)
            && self
                .by_contents(node_id, inputs)
                .is_some_and(|container| container.kind != Kind::Grid)
    }

    /// `inputs` for a box that is never smaller than its padding and border, also when it is
    /// stretched to less: Taffy sees to that for the boxes of blocks and leaves alone
    fn around_edges(&self, node_id: NodeId, mut inputs: LayoutInput) -> LayoutInput {
        let known = inputs.known_dimensions;
        if known.width.is_none() && known.height.is_none() {
            return inputs;
        }
        let style = self.get_core_container_style(node_id);
        let basis = inputs.parent_size.width;
        let edges = style.padding().resolve_or_zero(basis, resolve_calc_value)
            + style.border().resolve_or_zero(basis, resolve_calc_value);
        inputs.known_dimensions = known.maybe_max(edges.sum_axes().map(Some));
        inputs
    }

    /// Lays out a grid. As wide as its contents it is no wider than there is room for, where its tracks
    /// of `fr` would have it so
    pub(super) fn compute_grid(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.lay_out_level(node_id, inputs, Self::compute_grid_of)
    }

    fn compute_grid_of(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let inputs = self.around_edges(node_id, inputs);
        if finds_width(inputs)
            && let Some(width) = self.width_of_contents(node_id, inputs)
        {
            return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
        }
        let is_measured = self.measured.take() == Some(dom_node_id(node_id));
        let mut output = self.lay_out_tracks(node_id, inputs);
        if is_measured && let Some(width) = self.width_with_rows(node_id, inputs) {
            output = self.lay_out_tracks(node_id, with_width(inputs, width));
        }
        if inputs.run_mode == RunMode::PerformLayout {
            self.add_tracks_to_overflow(node_id, inputs, &mut output);
        }
        output
    }

    /// The width of the contents of the grid `node_id`, just laid out in the one they were measured to
    /// have, where that is another: items as wide as their height makes them (pictures with a height
    /// in percent, vertical text) are only so once the rows are known
    fn width_with_rows(&mut self, node_id: NodeId, inputs: LayoutInput) -> Option<f32> {
        if inputs.run_mode != RunMode::PerformLayout || !self.has_items_by_height(node_id) {
            return None;
        }
        let width = inputs.known_dimensions.width?;
        let mut unknown = inputs;
        unknown.known_dimensions.width = None;
        let container = self.by_contents(node_id, unknown)?;
        let room = inputs.available_space.width;
        if room.is_definite() {
            unknown.available_space.width = AvailableSpace::MaxContent;
        }
        let needed = self.lay_out_tracks(node_id, unknown).size.width;
        let needed = match room {
            AvailableSpace::Definite(room) => needed.min(room.max(width)),
            _ => needed,
        };
        let (min, max) = container.limits;
        Some(needed.maybe_clamp(min, max))
    }

    /// Whether an item of the grid `node_id` may be as wide as its height makes it
    pub(super) fn has_items_by_height(&self, node_id: NodeId) -> bool {
        let grid = &self.nodes[dom_node_id(node_id)];
        let children = grid.layout_children.borrow();
        children.iter().flatten().any(|&child| {
            let child = &self.nodes[child];
            if child.is_out_of_flow() {
                return false;
            }
            if self.subs_of(grid.id, child.id) != [false, false]
                && self.has_items_by_height(taffy_node_id(child.id))
            {
                return true;
            }
            let style = self.child_layout_style(child);
            if !style.size().width.is_auto() {
                return false;
            }
            #[cfg(feature = "writing-mode")]
            if child.writing_mode().swaps_axes() != self.layout_wm.swaps_axes() {
                return true;
            }
            let element = child.data.downcast_element();
            let has_ratio =
                style.aspect_ratio().is_some() || element.is_some_and(is_replaced_element);
            has_ratio
                && style
                    .size()
                    .height
                    .maybe_resolve(None, resolve_calc_value)
                    .is_none()
                && !style.size().height.is_auto()
        })
    }

    pub(super) fn lay_out_tracks(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        match self.nodes[dom_node_id(node_id)].taffy_display() {
            taffy::Display::GridLanes => self.compute_lanes(node_id, inputs),
            _ if self.shares_tracks(node_id) => self.lay_out_shared_tracks(node_id, inputs),
            _ => compute_grid_layout(self, node_id, inputs),
        }
    }

    /// How wide the container `node_id` is (its border box), if that depends on its contents
    fn width_of_contents(&mut self, node_id: NodeId, inputs: LayoutInput) -> Option<f32> {
        let flex = self.by_contents(node_id, inputs)?;
        let room = match inputs.available_space.width {
            AvailableSpace::Definite(width) => {
                AvailableSpace::Definite((width - flex.around).max(0.0))
            }
            of_contents => of_contents,
        };
        if flex.kind == Kind::Grid {
            let mut of_room = |room: AvailableSpace| {
                let mut inputs = inputs;
                inputs.available_space.width = room;
                self.lay_out_tracks(node_id, inputs).size.width
            };
            let AvailableSpace::Definite(room) = inputs.available_space.width else {
                return None;
            };
            let most = of_room(AvailableSpace::MaxContent);
            let width = match most <= room {
                true => most,
                false => most.min(of_room(AvailableSpace::MinContent).max(room)),
            };
            let (min, max) = flex.limits;
            return Some(width.maybe_clamp(min, max).max(flex.edges));
        }
        if flex.has_lines {
            let mut inputs = inputs;
            if room.is_definite() {
                inputs.available_space.width = AvailableSpace::MaxContent;
            }
            let width = compute_flexbox_layout(self, node_id, inputs).size.width;
            let fits = match room {
                AvailableSpace::Definite(room) => width - flex.around <= room,
                _ => true,
            };
            return fits.then_some(width);
        }
        let children = {
            let children = self.nodes[dom_node_id(node_id)].layout_children.borrow();
            let shown = |child: &crate::NodeId| {
                let node = &self.nodes[*child];
                !node.is_out_of_flow() && node.taffy_display() != taffy::Display::None
            };
            let children = children.as_deref().unwrap_or_default().iter().copied();
            children.filter(shown).collect::<Vec<_>>()
        };
        let width = match (flex.kind == Kind::Row, room) {
            (false, _) => {
                let widths = children.iter();
                let widths = widths.map(|&child| self.width_in_flex(child, room, &flex, None));
                widths.fold(0.0, f32::max)
            }
            (true, AvailableSpace::Definite(room)) => {
                let most = self.width_of_row(node_id, &children, &flex, AvailableSpace::MaxContent);
                match most <= room {
                    true => most,
                    false => {
                        let least = AvailableSpace::MinContent;
                        let least = self.width_of_row(node_id, &children, &flex, least);
                        most.min(least.max(room))
                    }
                }
            }
            (true, of_contents) => self.width_of_row(node_id, &children, &flex, of_contents),
        };
        let (min, max) = flex.limits;
        Some((width + flex.around).maybe_clamp(min, max).max(flex.edges))
    }

    /// How wide the contents of a row are, at least or at most: its items beside each other, or the
    /// widest of them where they may be below each other
    fn width_of_row(
        &mut self,
        node_id: NodeId,
        children: &[crate::NodeId],
        flex: &ByContents,
        room: AvailableSpace,
    ) -> f32 {
        let inner = Size {
            width: room,
            height: match flex.parent.height {
                Some(height) => AvailableSpace::Definite(height),
                None => AvailableSpace::MaxContent,
            },
        };
        let (mut width, mut widest) = (0.0f32, 0.0f32);
        for &child in children {
            // What is stretched over a line of a definite height is as wide as that makes it
            let height = self.height_of_line(node_id, child, inner);
            let item = self.width_in_flex(child, room, flex, height);
            width += item;
            widest = widest.max(item);
        }
        width += flex.gap * children.len().saturating_sub(1) as f32;
        match (flex.wraps, room) {
            (true, AvailableSpace::MinContent) => widest,
            (true, _) => width.max(widest),
            (false, _) => width.max(0.0),
        }
    }

    /// What the item `child` of `flex` asks for of the `room` there is, with its margins; `height` is that
    /// of its border box where it has none of its own and the line gives it one
    fn width_in_flex(
        &mut self,
        child: crate::NodeId,
        room: AvailableSpace,
        flex: &ByContents,
        height: Option<f32>,
    ) -> f32 {
        // (percentages are of a width that is not known yet)
        let parent = flex.parent;
        let node = &self.nodes[child];
        let replaced = node
            .data
            .downcast_element()
            .is_some_and(is_replaced_element);
        let mut style = self.child_layout_style(node);
        style.level = self.level_of(child);
        let margin = style.margin().resolve_or_zero(None, resolve_calc_value);
        let margins = margin.horizontal_axis_sum();
        let padding = style.padding().resolve_or_zero(None, resolve_calc_value);
        let border = style.border().resolve_or_zero(None, resolve_calc_value);
        let edges = (padding + border).sum_axes();
        let adjustment = match style.box_sizing() {
            BoxSizing::ContentBox => edges,
            BoxSizing::BorderBox => Size::ZERO,
        };
        let ratio = style.aspect_ratio();
        let resolved =
            |size: Size<Option<f32>>| size.maybe_apply_aspect_ratio(ratio).maybe_add(adjustment);
        let min = resolved(style.min_size().maybe_resolve(parent, resolve_calc_value));
        let max = resolved(style.max_size().maybe_resolve(parent, resolve_calc_value));
        let size = resolved(style.size().maybe_resolve(parent, resolve_calc_value));
        let known = size.maybe_clamp(min, max);
        let keyword = style.size().width.tag();
        let basis = (style.flex_basis())
            .maybe_resolve(None, resolve_calc_value)
            // (the widest of what may be below each other is so by its contents)
            .filter(|_| {
                flex.kind == Kind::Row && !(flex.wraps && room == AvailableSpace::MinContent)
            })
            .map(|basis| (basis + adjustment.width).max(edges.width));
        let flexes = (style.flex_grow() > 0.0, style.flex_shrink() > 0.0);
        let keeps_contents =
            style.min_size().width.is_auto() && !style.overflow().x.is_scroll_container();
        drop(style);

        // What limits the height of a picture limits its width, which its own layout knows how
        let (given, sizing_mode) = match replaced {
            true => (Size::NONE, SizingMode::InherentSize),
            false => (known, SizingMode::ContentSize),
        };
        let given = Size {
            width: None,
            height: given.height.or(height),
        };
        let width_of_contents = |doc: &mut Self, width: AvailableSpace| {
            let inputs = LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode,
                axis: RequestedAxis::Horizontal,
                known_dimensions: given,
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: parent,
                available_space: Size {
                    width,
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: Line::FALSE,
            };
            let child = taffy_node_id(child);
            let output = match replaced {
                // (which is not cached: the container asks for its size without its styles as well)
                true => doc.compute_child_layout_internal(child, inputs, None),
                false => doc.compute_child_layout(child, inputs),
            };
            output.size.width
        };
        let available = match (keyword, room) {
            (CompactLength::MIN_CONTENT_TAG, _) => AvailableSpace::MinContent,
            (CompactLength::MAX_CONTENT_TAG, _) => AvailableSpace::MaxContent,
            (_, AvailableSpace::Definite(room)) => {
                AvailableSpace::Definite((room - margins).max(0.0))
            }
            (_, of_contents) => of_contents,
        };
        let calc = match flex.kind {
            Kind::Row => self.calc_in_row(child, available, width_of_contents),
            _ => None,
        };
        let mut width = match (calc, known.width.filter(|_| !replaced)) {
            (Some(width), _) | (None, Some(width)) => width,
            (None, None) => width_of_contents(self, available).maybe_clamp(min.width, max.width),
        };
        if let Some(basis) = basis {
            let (grows, shrinks) = flexes;
            if !grows && basis < width {
                let least = match keeps_contents {
                    true => width_of_contents(self, AvailableSpace::MinContent).min(width),
                    false => 0.0,
                };
                width = basis.max(least);
            }
            if !shrinks {
                width = width.max(basis);
            }
            width = width.maybe_clamp(min.width, max.width);
        }
        width.max(edges.width) + margins
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, test_html};

    #[test]
    fn images_shrink_from_their_natural_size_whatever_their_limits() {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let html = "<!doctype html><style>div { display: flex; align-items: start; width: 300px; height: 300px }</style>
            <div><canvas id=a width=200 height=10 style='max-width: 100px'></canvas><canvas id=b width=200 height=10></canvas></div>
            <div style='flex-direction: column'><canvas id=c width=10 height=200 style='max-height: 100px'></canvas><canvas id=d width=10 height=200></canvas></div>
            <div style='width: 0'><canvas id=e width=200 height=10 style='max-width: 100px'></canvas></div>";
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        let sizes = ["a", "b", "c", "d", "e"].map(|id| {
            let size = doc.nodes[doc.get_element_by_id(id).unwrap()]
                .final_layout()
                .size;
            (size.width, size.height)
        });
        // Chrome 159
        assert_eq!(
            sizes,
            [
                (100.0, 5.0),
                (200.0, 10.0),
                (5.0, 100.0),
                (10.0, 200.0),
                (100.0, 5.0)
            ]
        );
    }

    #[test]
    fn a_column_is_as_high_as_its_items_are_before_they_grow() {
        let columns = [
            (
                "",
                "<div style='flex: 1 0 0px; height: 500px'><p></p></div>",
            ),
            (
                "",
                "<div style='flex: 1 1 0px; min-height: 0'><p></p></div>",
            ),
            (
                "",
                "<div style='flex: 1 1 0px'><p></p></div><div style='flex: 2 1 10px; height: 300px'><p></p></div>",
            ),
            (
                "min-height: 300px",
                "<div style='flex: 1 1 0px'><p></p></div><div style='flex: 2 1 10px; height: 300px'><p></p></div>",
            ),
            (
                "max-height: 60px",
                "<div style='flex: 1 1 0px'><p></p></div><div style='flex: 2 1 10px; height: 300px'><p></p></div>",
            ),
            (
                "",
                "<div style='flex: 1 1 200px; max-height: 80px'><p></p></div><div style='flex: 1 1 20px; min-height: 0; margin: 5px'><p></p></div>",
            ),
            (
                "height: 90px",
                "<div style='flex: 1 1 0px; min-height: 0'><p></p></div>",
            ),
        ];
        let heights = columns.map(|(style, items)| {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            };
            let html = format!(
                "<!doctype html><style>#c {{ display: flex; flex-direction: column }} p {{ height: 50px; margin: 0 }}</style><div id=c style='{style}'>{items}</div>"
            );
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            let column = &doc.nodes[doc.get_element_by_id("c").unwrap()];
            let ids = [column.id].into_iter().chain(column.children.iter().copied());
            ids.map(|id| doc.nodes[id].final_layout().size.height.round()).collect::<Vec<_>>()
        });
        // Chrome 159
        let expected: [&[f32]; 7] = [
            &[50.0, 50.0],
            &[0.0, 0.0],
            &[100.0, 50.0, 50.0],
            &[300.0, 97.0, 203.0],
            &[60.0, 50.0, 50.0],
            &[110.0, 80.0, 20.0],
            &[90.0, 90.0],
        ];
        assert_eq!(heights, expected.map(<[f32]>::to_vec));
    }

    #[test]
    fn padding_in_percent_counts_in_the_least_width_of_an_item() {
        let widths = |basis: &str, padding: &str| {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            };
            let html = format!(
                "<!doctype html><style>.f {{ display: flex }} .f > * {{ flex-basis: {basis}; padding-right: {padding} }}
                 i {{ display: inline-block; width: 30px; height: 1px }}</style>
                 <div class=f style='width: 100px'><div id=a><i></i><i></i></div></div>
                 <div class=f style='width: 200px'><div id=b><i></i><i></i></div></div>"
            );
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            ["a", "b"].map(|id| {
                let id = doc.get_element_by_id(id).unwrap();
                doc.nodes[id].final_layout().size.width
            })
        };
        // Chrome 159
        assert_eq!(widths("50%", "calc(100px - 50%)"), [100.0, 100.0]);
        assert_eq!(widths("auto", "calc(100px - 50%)"), [100.0, 60.0]);
        assert_eq!(widths("0", "50%"), [80.0, 130.0]);
        assert_eq!(widths("auto", "20%"), [80.0, 100.0]);
        assert_eq!(widths("min-content", "20%"), [50.0, 70.0]);
    }

    #[test]
    fn a_grid_is_as_wide_as_items_that_follow_their_height() {
        let grid = |style: &str, items: &str| {
            let html = format!(
                "<body style='margin: 0; width: 400px'><div id=a style='display: inline-grid; {style}'>{items}</div>"
            );
            let mut doc = test_html::load(&html, DocumentConfig::default());
            doc.resolve(0.0);
            let id = doc.get_element_by_id("a").unwrap();
            doc.nodes[id].final_layout().size.width
        };
        let picture = "<canvas width=60 height=60 style='height: 100%'></canvas>";
        assert_eq!(grid("height: 100px", picture), 100.0);
        assert_eq!(
            grid("height: 100px; width: min-content; gap: 5px", picture),
            100.0
        );
        assert_eq!(grid("height: 100px; max-width: 80px", picture), 80.0);
        assert_eq!(grid("height: 100px; width: 70px", picture), 70.0);
        assert_eq!(grid("height: 1000px", picture), 400.0);
        #[cfg(feature = "writing-mode")]
        {
            let words =
                "<i style='display: inline-block; height: 20px; width: 10px'></i>".repeat(3);
            let vertical =
                format!("<div style='writing-mode: vertical-rl; line-height: 0'>{words}</div>");
            assert_eq!(grid("grid-template-rows: 100px", &vertical), 10.0);
            assert_eq!(grid("grid-template-rows: 40px", &vertical), 20.0);
        }
    }

    /// As high as the same line in a block, which is laid out without being measured before
    #[test]
    fn a_line_in_an_item_is_as_high_as_the_baselines_of_its_boxes_make_it() {
        let boxes = [
            "<button>x</button>",
            "<button></button>",
            "<b style='display: inline-block'>x</b>",
            "<b style='display: inline-flex; height: 90px'>x</b>",
            "<b style='display: inline-grid; height: auto'>x</b>",
            "<b style='display: inline-block'></b>",
            "<b style='display: inline-flex; contain: layout'>x</b>",
        ];
        for one in boxes {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                font_ctx: Some(test_html::go_mono_font_ctx()),
                ..Default::default()
            };
            let html = format!(
                "<!doctype html><style>body {{ font: 20px/30px 'Go Mono' }}
                 button, b {{ font: inherit; box-sizing: border-box; width: 60px; height: 20px; padding: 4px 8px 9px }}</style>
                 <div id=a>{one}</div><div style='display: grid'><div id=b>{one}</div></div>
                 <div style='display: flex'><div id=c>{one}</div></div>"
            );
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            let height = |id| {
                let id = doc.get_element_by_id(id).unwrap();
                doc.nodes[id].final_layout().size.height
            };
            let alone = height("a");
            assert!(alone > 20.0, "{one}: {alone}");
            assert_eq!([height("b"), height("c")], [alone; 2], "{one}");
        }
    }
    /// The border boxes of the elements with an `id` in `body`, in the order of the document
    fn sizes(body: &str) -> Vec<(f32, f32)> {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let html = format!(
            "<!doctype html><style>body {{ margin: 0 }} .c {{ display: inline-flex; flex-direction: column }}
             .p {{ width: 100px; height: 40px }}</style>{body}"
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let mut found = Vec::new();
        doc.visit(|_, node| {
            if node.attr(crate::local_name!("id")).is_some() {
                let size = node.final_layout().size;
                found.push((size.width, size.height));
            }
        });
        found
    }

    // Chrome 159, all of them

    #[test]
    fn a_container_stretched_to_less_is_around_its_edges() {
        for display in ["block", "flex", "grid"] {
            let item = format!(
                "<b id=i style='display:{display};box-sizing:border-box;border-left:1px solid;padding:3px'></b>"
            );
            let column = format!("<div style='display:flex;flex-direction:column;width:0'>{item}");
            assert_eq!(sizes(&column), [(7.0, 6.0)], "{display}");
            let row = format!("<div style='display:flex;height:2px;width:50px'>{item}");
            assert_eq!(sizes(&row), [(7.0, 6.0)], "{display}");
        }
    }

    #[test]
    fn a_column_as_wide_as_its_contents_is_as_wide_as_the_widest_item() {
        let column = |style: &str, items: &str| {
            sizes(&format!("<div class=c id=c style='{style}'>{items}</div>"))
        };
        let boxes = "<div class=p></div><div class=p style='width: 60px'></div>";
        assert_eq!(column("", boxes), [(100.0, 80.0)]);
        assert_eq!(column("padding: 5px", boxes), [(110.0, 90.0)]);
        assert_eq!(column("max-width: 80px", boxes), [(80.0, 80.0)]);
        assert_eq!(column("min-width: 180px", boxes), [(180.0, 80.0)]);
        let margins = "<div class=p style='margin: 0 7px'></div>";
        assert_eq!(column("", margins), [(114.0, 40.0)]);
        // A percentage is of a width that is not known yet
        let padded = "<div id=i style='padding-left: 10%'><div class=p></div></div>";
        assert_eq!(column("", padded), [(100.0, 40.0), (100.0, 40.0)]);
    }

    #[test]
    fn what_a_column_stretches_does_not_make_it_as_wide_as_the_room() {
        let svg = "<svg id=i width=100 height=50></svg>";
        assert_eq!(
            sizes(&format!("<div class=c id=c>{svg}</div>")),
            [(100.0, 50.0), (100.0, 50.0)]
        );
        let ratio = "<div id=i style='aspect-ratio: 1/1; min-height: 100px'></div>";
        assert_eq!(
            sizes(&format!("<div class=c id=c>{ratio}</div>")),
            [(100.0, 100.0), (100.0, 100.0)]
        );
        let ratio = "<div class=p></div><div id=i style='aspect-ratio: 2/1'></div>";
        assert_eq!(
            sizes(&format!("<div class=c id=c>{ratio}</div>")),
            [(100.0, 90.0), (100.0, 50.0)]
        );
    }

    #[test]
    fn an_item_as_wide_as_its_contents_is_as_high_as_that_makes_it() {
        let words = "<i class=w></i> <i class=w></i>";
        let style = "<style>.w { display: inline-block; width: 30px; height: 10px; vertical-align: top }</style>";
        let item = |width: &str| {
            let html = format!(
                "{style}<div class=c id=c style='width: 200px; font-size: 0'><div id=i style='width: {width}'>{words}</div></div>"
            );
            sizes(&html)
        };
        assert_eq!(item("max-content"), [(200.0, 10.0), (60.0, 10.0)]);
        assert_eq!(item("min-content"), [(200.0, 20.0), (30.0, 20.0)]);
        assert_eq!(item("fit-content"), [(200.0, 10.0), (60.0, 10.0)]);
    }

    #[test]
    fn limits_do_not_count_in_the_size_an_item_flexes_from() {
        let row = |items: &str| {
            sizes(&format!(
                "<div style='display: flex; width: 300px'>{items}</div>"
            ))
        };
        // 300 of 200 + 200 with nothing to grow: the first keeps to its limit
        let items = "<div id=a style='max-width: 50px'><div style='width: 200px'></div></div>
                     <div id=b style='flex: 1'></div>";
        let widths = |sizes: Vec<(f32, f32)>| sizes.iter().map(|size| size.0).collect::<Vec<_>>();
        assert_eq!(widths(row(items)), [50.0, 250.0]);
        // (100 are shared out by 1 : 1 of bases 100 and 100, not 60 and 100)
        let items = "<div id=a style='flex: 1 1 auto; max-width: 60px'><div style='width: 100px'></div></div>
                     <div id=b style='flex: 1 1 auto'><div style='width: 100px'></div></div>";
        assert_eq!(widths(row(items)), [60.0, 240.0]);
    }

    #[test]
    fn a_column_counts_the_edges_of_an_item_that_may_not_be_so_high() {
        let column = |line: &str| {
            let html = format!(
                "<div id=c style='display: flex; flex-direction: column'>
                 <div id=a style='overflow: auto; flex: 1 1 auto'><div style='height: 50px'></div></div>
                 <div id=b style='box-sizing: border-box; {line}'></div></div>"
            );
            let sizes = sizes(&html);
            sizes.iter().map(|size| size.1).collect::<Vec<_>>()
        };
        let line = "flex: 1 1 100%; height: 0; max-height: 0; border-top: 1px solid";
        assert_eq!(column(line), [51.0, 50.0, 1.0]);
        let padded = "flex: 1 1 100%; height: 4px; max-height: 5px; padding-top: 10px";
        assert_eq!(column(padded), [60.0, 50.0, 10.0]);
    }

    #[test]
    fn a_picture_in_a_row_as_high_as_it_is_not_as_high_as_the_room() {
        let picture = "<canvas id=b width=30 height=20></canvas>";
        for (around, row) in [
            ("height: 200px", "display: inline-flex"),
            ("height: 200px", "display: inline-flex; min-height: 10px"),
            ("", "display: flex; position: absolute"),
            (
                "",
                "display: flex; position: absolute; flex-wrap: wrap; max-height: 150px",
            ),
        ] {
            let html =
                format!("<div style='{around}'><div id=a style='{row}'>{picture}</div></div>");
            assert_eq!(sizes(&html), [(30.0, 20.0); 2], "{around} {row}");
        }
        // (one that has a height is that high)
        let html = format!("<div id=a style='display: inline-flex; height: 40px'>{picture}</div>");
        assert_eq!(sizes(&html), [(60.0, 40.0); 2]);
    }

    #[test]
    fn columns_in_columns_are_not_measured_over_and_over() {
        let depth = 60;
        for class in ["class=c", "style='display: flex; flex-direction: column'"] {
            let html = format!(
                "{}<div class=p></div>{}",
                format!("<div {class}>").repeat(depth),
                "</div>".repeat(depth)
            );
            let started = std::time::Instant::now();
            sizes(&format!("<div class=c id=c>{html}</div>"));
            assert!(started.elapsed().as_secs() < 5, "{class}");
        }
    }
    #[test]
    fn fields_as_wide_as_their_container_shrink_with_it() {
        let least = |control: &str| {
            let sizes = sizes(&format!(
                "<div id=a style='width: min-content'>{control}</div>"
            ));
            sizes[0].0
        };
        for (control, width) in [
            (
                "<input style='width: 100%; padding: 1px 2px; border: 2px solid'>",
                8.0,
            ),
            (
                "<input type=password style='width: calc(20px + 100%); padding: 0; border: 0'>",
                20.0,
            ),
            (
                "<select style='width: 100%; border: 1px solid; padding: 0'><option>a</select>",
                2.0,
            ),
            (
                "<textarea style='width: 100%; padding: 2px; border: 1px solid'></textarea>",
                6.0,
            ),
        ] {
            assert_eq!(least(control), width, "{control}");
        }
        // Buttons are as wide as their labels
        let button = "<input type=button value=hello style='width: 100%; padding: 0; border: 0'>";
        assert!(least(button) > 10.0);
        // Two of them share a row that has less room than both like to have
        let field = "<input id=i style='width: 100%; box-sizing: border-box'>";
        let row = sizes(&format!(
            "<div style='display: flex; width: 100px'>{field}{field}</div>"
        ));
        assert_eq!([row[0].0, row[1].0], [50.0, 50.0]);
    }

    #[test]
    fn a_limit_of_all_the_room_does_not_let_a_picture_shrink_in_a_row() {
        let picture = "<canvas id=i width=100 height=50 style='max-width: 100%'></canvas>";
        let row = format!("<div style='display: flex; width: 150px'>{picture}{picture}</div>");
        assert_eq!(sizes(&row), [(100.0, 50.0), (100.0, 50.0)]);
    }

    #[test]
    fn the_label_of_a_button_stays_on_one_line() {
        let button = |of: &str| {
            sizes(&format!(
                "<div style='width: 1px'><input id=i type={of} value='a b a b'></div>"
            ))[0]
        };
        let line = sizes("<input id=i type=button value=a>")[0].1;
        for of in ["button", "submit", "reset"] {
            assert_eq!(button(of).1, line, "{of}");
        }
    }
    #[test]
    fn a_row_as_wide_as_its_contents_shares_that_out_by_how_they_flex() {
        let row = |style: &str, items: &str| {
            let html = format!(
                "<style>.r {{ display: inline-flex }} .r > * {{ height: 10px }}</style><div class=r id=r style='{style}'>{items}</div>"
            );
            let widths = sizes(&html).into_iter().map(|size| size.0);
            widths.collect::<Vec<_>>()
        };
        let wide = |style: &str, width: u32| {
            format!("<div id=i{width} style='{style}'><div style='width: {width}px'></div></div>")
        };
        let two = |a: &str, b: &str| wide(a, 60) + &wide(b, 40);
        assert_eq!(row("", &two("", "")), [100.0, 60.0, 40.0]);
        assert_eq!(
            row("", &two("flex: 1; min-width: 0", "flex: 1")),
            [100.0, 50.0, 50.0]
        );
        assert_eq!(
            row("", &two("flex: 3; min-width: 0", "flex: 2")),
            [100.0, 60.0, 40.0]
        );
        assert_eq!(row("", &two("width: 50%", "")), [100.0, 50.0, 40.0]);
        assert_eq!(row("", &two("max-width: 30px", "")), [70.0, 30.0, 40.0]);
        // No wider than an item may grow, nor narrower than it may shrink
        assert_eq!(row("", &two("flex-basis: 20px", "")), [100.0, 60.0, 40.0]);
        assert_eq!(
            row("", &two("flex-basis: 20px; min-width: 0", "")),
            [60.0, 20.0, 40.0]
        );
        assert_eq!(row("", &two("flex: 0 0 80px", "")), [120.0, 80.0, 40.0]);
        assert_eq!(row("", &two("flex: 1 0 80px", "")), [120.0, 80.0, 40.0]);
        assert_eq!(row("", &two("flex-basis: 80px", ""))[0], 100.0);
        // Boxes that overlap
        assert_eq!(row("", &two("", "margin-left: -15px")), [85.0, 60.0, 40.0]);
        assert_eq!(row("", &two("margin-right: -80px", "")), [20.0, 60.0, 40.0]);
        // A part of the width is nothing until that is known
        assert_eq!(
            row("gap: 10%", &two("min-width: 0", "min-width: 0")),
            [100.0, 54.0, 36.0]
        );
        assert_eq!(row("gap: 10px", &two("", "")), [110.0, 60.0, 40.0]);
        assert_eq!(
            row("gap: 10%; flex-wrap: wrap", &two("", "")),
            [100.0, 60.0, 40.0]
        );
        assert_eq!(
            row("max-width: 80px", &two("width: 60px", "width: 40px")),
            [80.0, 60.0, 40.0]
        );
    }

    #[test]
    fn gaps_between_rows_are_no_part_of_a_height_that_is_of_the_contents() {
        let height = |style: &str| {
            let boxes = "<div class=p></div><div class=p></div>";
            sizes(&format!(
                "<div class=c id=c style='{style}'>{boxes}</div><div id=d></div>"
            ))[0]
                .1
        };
        assert_eq!(height("row-gap: 10%"), 80.0);
        assert_eq!(height("row-gap: calc(5px + 10%)"), 85.0);
        let top = |style: &str| {
            let html = format!(
                "<div class=c style='{style}'><div class=p></div><div class=p id=b></div></div>"
            );
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            };
            let html = format!(
                "<!doctype html><style>.c {{ display: flex; flex-direction: column }} .p {{ height: 40px; flex: none }}</style>{html}"
            );
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            let id = doc.get_element_by_id("b").unwrap();
            doc.nodes[id].final_layout().location.y
        };
        assert_eq!(top("row-gap: 10%"), 40.0);
        assert_eq!(top("row-gap: 10%; min-height: 200px"), 40.0);
        assert_eq!(top("row-gap: 10%; height: 200px"), 60.0);
    }

    #[test]
    fn a_long_option_makes_nothing_around_the_drop_down_box_scroll() {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let html = "<!doctype html><div id=a style='width: 80px; overflow: auto'>
            <select style='width: 50px'><option>one two three four five six</select></div>";
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        let id = doc.get_element_by_id("a").unwrap();
        assert_eq!(doc.nodes[id].final_layout().scroll_width(), 0.0);
    }

    #[test]
    fn a_grid_as_wide_as_its_contents_is_no_wider_than_the_room() {
        let grid = |columns: &str| {
            let html = format!(
                "<style>i {{ display: inline-block; width: 50px; height: 10px; vertical-align: top }}</style>
                 <div style='width: 200px; font-size: 0'><div id=g style='display: inline-grid; grid-template-columns: {columns}'>
                 <div id=a><i></i> <i></i></div><div id=b><i></i></div></div></div>"
            );
            sizes(&html)
        };
        // (100 and 200 for the contents of both, in the ratio of the tracks)
        assert_eq!(grid("1fr 2fr")[0].0, 200.0);
        assert_eq!(
            grid("1fr 1fr"),
            [(200.0, 10.0), (100.0, 10.0), (100.0, 10.0)]
        );
        assert_eq!(
            grid("auto auto"),
            [(150.0, 10.0), (100.0, 10.0), (50.0, 10.0)]
        );
        assert_eq!(grid("50% 1fr"), [(150.0, 20.0), (75.0, 20.0), (75.0, 20.0)]);
        assert_eq!(grid("300px 1fr")[0].0, 350.0);
    }

    /// The sizes in `inner`, whose `<>` is three boxes of 40 by 20, in a float in a block `width` wide
    #[cfg(feature = "floats")]
    fn in_float(width: u32, inner: &str) -> Vec<(f32, f32)> {
        let html = format!(
            "<style>body {{ font-size: 0 }}
             b {{ display: inline-block; width: 40px; height: 20px; vertical-align: top }}</style>
             <div style='width: {width}px'><div id=a style='float: left'>{}</div></div>",
            inner.replace("<>", "<b></b><b></b><b></b>")
        );
        sizes(&html)
    }

    /// `{first} {last}` of a template is three text nodes, in one item as in Chrome
    #[test]
    fn white_space_between_texts_is_kept_in_their_item() {
        let of = |style: &str, content: &str| {
            sizes(&format!(
                "<div id=a style='display: inline-flex; {style}'>{content}</div>"
            ))[0]
        };
        let is_grid = "display: inline-grid; grid-auto-flow: column";
        for style in ["", is_grid, "white-space: pre"] {
            let whole = of(style, "ab cd<b>e</b>");
            assert_eq!(of(style, "ab<!-- --> <!-- -->cd<b>e</b>"), whole, "{style}");
            let in_contents = "ab<i style='display: contents'> </i>cd<b>e</b>";
            assert_eq!(of(style, in_contents), whole, "{style}");
            let leading = " <!-- -->ab<!-- --> <!-- -->cd<b>e</b> <b></b>";
            assert_eq!(of(style, leading), whole, "{style}");
            assert_eq!(
                of(style, "<b>ab</b> <b>e</b>"),
                of(style, "<b>ab</b><b>e</b>")
            );
        }
    }

    #[cfg(feature = "floats")]
    #[test]
    fn a_percentage_in_a_float_is_of_nothing_until_that_has_a_width() {
        let of_block = |width: u32, style: &str| {
            in_float(width, &format!("<div id=b style='{style}'><></div>"))
        };
        let boxes = [
            (
                "width: 50%",
                [(120.0, 60.0), (60.0, 60.0)],
                [(100.0, 60.0), (50.0, 60.0)],
            ),
            (
                "max-width: 50%",
                [(120.0, 60.0), (60.0, 60.0)],
                [(100.0, 60.0), (50.0, 60.0)],
            ),
            (
                "margin: 0 10%",
                [(120.0, 40.0), (96.0, 40.0)],
                [(100.0, 40.0), (80.0, 40.0)],
            ),
            (
                "margin-left: -10%",
                [(120.0, 20.0), (132.0, 20.0)],
                [(100.0, 40.0), (110.0, 40.0)],
            ),
            (
                "margin-left: calc(10px + 10%)",
                [(130.0, 40.0), (107.0, 40.0)],
                [(100.0, 40.0), (80.0, 40.0)],
            ),
            (
                "padding: 0 10%",
                [(120.0, 40.0), (120.0, 40.0)],
                [(100.0, 40.0), (100.0, 40.0)],
            ),
            (
                "padding-left: calc(10px + 10%)",
                [(130.0, 40.0), (130.0, 40.0)],
                [(100.0, 40.0), (100.0, 40.0)],
            ),
            (
                "padding-top: 10%",
                [(120.0, 32.0), (120.0, 32.0)],
                [(100.0, 50.0), (100.0, 50.0)],
            ),
            (
                "display: inline-block; padding: 0 10%",
                [(120.0, 40.0), (120.0, 40.0)],
                [(100.0, 40.0), (100.0, 40.0)],
            ),
            (
                "display: inline-block; margin: 0 10%",
                [(120.0, 40.0), (96.0, 40.0)],
                [(100.0, 40.0), (80.0, 40.0)],
            ),
            (
                "display: table; padding: 0 10%; border-spacing: 0",
                [(120.0, 40.0), (120.0, 40.0)],
                [(100.0, 40.0), (100.0, 40.0)],
            ),
        ];
        for (style, wide, narrow) in boxes {
            assert_eq!(of_block(800, style), wide, "{style} in 800px");
            assert_eq!(of_block(100, style), narrow, "{style} in 100px");
        }
        // The edges of an inline element
        for style in ["padding: 0 10%", "margin-left: 20%"] {
            let html = format!("<span style='{style}'><></span>");
            assert_eq!(in_float(800, &html), [(120.0, 40.0)], "{style}");
        }
    }

    #[test]
    fn the_margins_of_a_table_leave_it_the_rest_of_the_room() {
        let table = |width: u32| {
            let html = format!(
                "<style>b {{ display: inline-block; width: 40px; height: 20px; vertical-align: top }}
                 td {{ padding: 0; font-size: 0 }}</style><div style='width: {width}px'>
                 <table id=t cellspacing=0 style='margin: 0 40px'><td><b></b><b></b><b></b></table></div>"
            );
            sizes(&html)
        };
        assert_eq!(table(200), [(120.0, 20.0)]);
        assert_eq!(table(199), [(119.0, 40.0)]);
    }

    #[test]
    #[cfg(feature = "writing-mode")]
    fn an_item_written_across_its_flex_container_has_percentages_of_that() {
        let flex = "<div style='writing-mode: vertical-rl; width: 101px'><div id=f style='display: flex; padding-right: 5%'>
             <div id=i style='writing-mode: horizontal-tb; padding-right: 10%'>
             <div style='width: 100px; height: 100px'></div></div></div></div>";
        assert_eq!(sizes(flex), [(115.0, 100.0), (110.0, 100.0)]);
    }

    /// Chrome 159; the picture was as wide as its line
    #[test]
    fn an_item_with_a_keyword_for_its_size_across_is_not_stretched() {
        for keyword in ["min-content", "max-content", "fit-content"] {
            let picture = |container: &str, side: &str| {
                sizes(&format!(
                    "<div style='display: flex; {container}'><canvas id=c width=60 height=30 style='{side}: {keyword}'></canvas></div>"
                ))
            };
            assert_eq!(picture("flex-direction: column", "width"), [(60.0, 30.0)]);
            assert_eq!(picture("height: 80px", "height"), [(60.0, 30.0)]);
            let stretched = picture("flex-direction: column; width: 120px", "min-width");
            assert_eq!(stretched, [(120.0, 60.0)]);
        }
    }

    /// Chrome 159; it was as high as its ratio makes a picture as wide as the container
    #[test]
    fn a_picture_stretched_in_a_line_that_may_wrap_keeps_its_own_size_along_it() {
        let picture = |container: &str| {
            sizes(&format!(
                "<div style='display: flex; {container}'><canvas id=c width=60 height=30></canvas></div>"
            ))
        };
        let column = "flex-direction: column; width: 120px";
        assert_eq!(picture(column), [(120.0, 60.0)]);
        assert_eq!(
            picture(&format!("{column}; flex-wrap: wrap")),
            [(120.0, 30.0)]
        );
        assert_eq!(picture("height: 80px; flex-wrap: wrap"), [(60.0, 80.0)]);
    }

    /// Chrome 159: how high the page is says nothing about how high such a column may be
    #[test]
    fn a_column_that_may_wrap_does_not_for_the_room_of_the_one_around_it() {
        let items = "<i class=p style='display: block'></i>".repeat(20);
        let wrapping = "display: flex; flex-flow: column wrap";
        for around in [
            "display: flex; flex-direction: column",
            "display: flex; flex-direction: column; min-height: 500px",
            "display: block",
        ] {
            let body =
                format!("<div style='{around}'><div id=w style='{wrapping}'>{items}</div></div>");
            assert_eq!(sizes(&body), [(800.0, 800.0)], "{around}");
        }
        let body = format!("<div id=w style='{wrapping}; height: 400px'>{items}</div>");
        assert_eq!(sizes(&body), [(800.0, 400.0)]);
        let least = "<div id=n class=c style='position: absolute; display: flex'>\
                     <b style='flex: 1 1 0px; min-height: 0'>a</b></div>";
        assert_eq!(sizes(least)[0].1, 0.0);
    }

    /// The sizes are cut to 1/64 px (Chrome 159); the last item was in a line of its own
    #[test]
    fn thirds_of_a_container_fit_in_one_line() {
        let fits = |container: &str, item: &str, n: usize| {
            for width in (301..1500).step_by(37) {
                let items = format!("<i style='height: 10px; {item}'></i>").repeat(n);
                let html = format!("<div id=c style='width: {width}px; {container}'>{items}</div>");
                assert_eq!(sizes(&html), [(width as f32, 10.0)], "{item}");
            }
        };
        let flex = "display: flex; flex-wrap: wrap";
        fits(flex, "flex: 0 0 auto; width: 33.33333333%", 3);
        fits(flex, "flex: 0 0 calc(100% / 7)", 7);
        let gap = format!("{flex}; gap: 20px");
        fits(&gap, "width: calc((100% - 40px) / 3)", 3);
        #[cfg(feature = "floats")]
        fits("display: flow-root", "float: left; width: 16.66666667%", 6);
        fits(
            "font-size: 0; line-height: 0",
            "display: inline-block; vertical-align: top; width: 33.33333333%",
            3,
        );
    }

    /// Chrome 159: its ratio or its `max-height` breaks a column into several, which its items fill
    #[test]
    fn a_column_breaks_at_the_height_it_can_have() {
        let items = "<div id=a style='flex:1 0 60px;width:20px'></div><div id=b style='flex:1 0 60px;width:20px'></div>";
        let column = "display:flex;flex-flow:column wrap";
        for of_height in [
            "width:100px;aspect-ratio:1/1",
            "width:100px;max-height:100px",
            "width:100px;max-height:80px;padding:10px 0",
        ] {
            let body = format!("<div style='{column};{of_height}'>{items}</div>");
            let height = if of_height.contains("max") {
                60.0
            } else {
                100.0
            };
            assert_eq!(
                sizes(&body),
                [(20.0, height), (20.0, height)],
                "{of_height}"
            );
        }
    }

    #[test]
    fn a_column_breaks_anew_where_its_highest_changes() {
        let item = "<div style='min-width:50px;min-height:100px'></div>";
        let mut doc = test_html::load(
            &format!(
                "<div id=t style='width:max-content;height:200px'><div id=f style='display:flex;flex-flow:column wrap;max-height:100%'>{item}{item}</div></div>"
            ),
            DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            },
        );
        for (height, size) in [("200px", (50.0, 200.0)), ("100px", (100.0, 100.0))] {
            let id = doc.get_element_by_id("t").unwrap();
            let style = format!("width:max-content;height:{height}");
            (doc.mutate()).set_attribute(id, crate::qual_name!("style"), &style);
            doc.resolve(0.0);
            let layout = doc.nodes[doc.get_element_by_id("f").unwrap()].final_layout();
            assert_eq!((layout.size.width, layout.size.height), size, "in {height}");
        }
    }
}
