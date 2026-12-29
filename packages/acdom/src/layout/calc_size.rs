//! acrender: `calc-size()` whose calculation depends on the size its basis comes to
//! (css-values-5 §10.4), which `interpolate-size: allow-keywords` makes of a transition to
//! `auto` too. Taffy knows no such size.
//!
//! In the box around it the box counts as its basis, so Taffy lays it out as `auto` or that keyword.
//! What it comes to is worked out in the box itself: from the size it was stretched to or is as wide as its
//! contents, or once its contents are laid out and it is known how high they are. Percentages of
//! its height stay those of an `auto` one.
//!
//! Three sizes Taffy asks for before that are measured by the box around it, as limits of
//! `min-content` are (`layout::limits`): `flex-basis`, `min-width` and the like, and both sizes of
//! a positioned box.
use crate::layout::display::LaysOut as _;
use acss::values::calc::{ComputedLp, Node};
use acss::values::calc_size::{Basis, CalcSize, SizeKeyword};
use acss::values::flex::FlexBasisOf;
use acss::values::length::{ComputedSize, SizeOf};
use acss_taffy::{ContentLimits, in_layout_units};
use taffy::{
    AvailableSpace, BlockContext, CoreStyle as _, FlexboxContainerStyle as _,
    FlexboxItemStyle as _, LayoutInput, LayoutOutput, LayoutPartialTree as _, MaybeResolve as _,
    NodeId, RequestedAxis, ResolveOrZero as _, RunMode, Size,
};

use super::limits::{Keyword, Room, contents_in, room_between_insets};
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};

/// By how much `f32` may get a calculation too small, which is then a unit of layout less
const ROUNDING_ERROR: f32 = 1.0 / 4096.0;

/// A `calc-size()`, and the zoom its lengths are in
#[derive(Clone)]
pub(super) struct Calc {
    size: Box<CalcSize>,
    zoom: f32,
}

/// What a `calc-size()` counts as
#[derive(Clone, PartialEq)]
enum Innermost {
    Keyword(SizeKeyword),
    /// `fit-content()`, in the terms of the box's `box-sizing`
    UpTo(ComputedLp),
    /// A length or percentage, or nothing
    Length,
}

impl Calc {
    /// The calculation `size` is, where it depends on what the contents or the room come to
    fn of(size: &ComputedSize, zoom: f32) -> Option<Self> {
        match size {
            SizeOf::CalcSize(size) if size.size_free().is_none() && !is_basis(size) => Some(Self {
                size: size.clone(),
                zoom,
            }),
            _ => None,
        }
    }

    /// The same of a height, whose percentages may be of nothing: they are zero then, unless they are
    /// the basis
    fn of_height(size: &ComputedSize, zoom: f32, is_definite: bool) -> Option<Self> {
        let SizeOf::CalcSize(calc) = size else {
            return None;
        };
        if is_basis(calc) {
            return None;
        }
        let is_length = |node| matches!(ComputedLp::from_node(node), ComputedLp::Px(_));
        match calc.size_free() {
            Some(node) if is_definite || is_length(node.clone()) => return None,
            Some(_) if of_length(&calc.basis) => return None,
            _ => {}
        }
        Some(Self {
            size: calc.clone(),
            zoom,
        })
    }

    fn innermost(&self) -> Innermost {
        fn of(basis: &Basis) -> Innermost {
            match basis {
                Basis::Keyword(keyword) => Innermost::Keyword(*keyword),
                Basis::FitContentFn(limit) => Innermost::UpTo(ComputedLp::from_node(limit.clone())),
                Basis::Nested(inner) => of(&inner.basis),
                Basis::Sum(_) | Basis::Any => Innermost::Length,
            }
        }
        of(&self.size.basis)
    }

    fn is_auto(&self) -> bool {
        self.innermost() == Innermost::Keyword(SizeKeyword::Auto)
    }

    /// Whether the box is as large as there is room for, where it would be with `auto`
    fn fills(&self) -> bool {
        matches!(
            self.innermost(),
            Innermost::Keyword(SizeKeyword::Auto | SizeKeyword::Stretch)
        )
    }

    /// Whether its basis depends on the room there is
    fn fits(&self) -> bool {
        self.fills() || self.innermost() == Innermost::Keyword(SizeKeyword::FitContent)
    }

    /// The size, where the basis is `size` and percentages are of `basis`
    fn resolve(&self, size: f32, basis: Option<f32>) -> f32 {
        let zoom = self.zoom;
        let of_keyword = |_: &Basis| Some(size / zoom);
        let resolved = self.size.resolve(&of_keyword, basis.map(|b| b / zoom));
        let resolved = resolved.map_or(size, |resolved| resolved * zoom);
        in_layout_units(resolved + ROUNDING_ERROR).max(0.0)
    }
}

/// Whether `calc` is the keyword it is of and nothing else
fn is_basis(calc: &CalcSize) -> bool {
    matches!(calc.basis, Basis::Keyword(_)) && calc.calculation == Node::Size
}

/// What the box in `room` is laid out in, in the content box `inner`
fn inputs_in(room: Room, inner: Size<AvailableSpace>) -> LayoutInput {
    LayoutInput {
        parent_size: Size {
            width: room.parent,
            height: inner.height.into_option(),
        },
        available_space: Size {
            width: room.available,
            height: inner.height,
        },
        ..LayoutInput::HIDDEN
    }
}

/// How high a box is where its height is of its contents or its container (its border box)
struct OfHeight {
    contents: f32,
    stretched: Option<f32>,
    /// What percentages are of
    basis: Option<f32>,
    adjustment: f32,
}

impl OfHeight {
    fn basis_of(&self, calc: &Calc) -> f32 {
        match (calc.innermost(), self.stretched) {
            (Innermost::Keyword(SizeKeyword::Stretch), Some(height)) => height,
            (Innermost::UpTo(limit), _) => {
                let limit = limit.resolve(self.basis.unwrap_or(0.0) / calc.zoom) * calc.zoom;
                self.contents.min(limit + self.adjustment)
            }
            _ => self.contents,
        }
    }
}

/// The size a box `width` wide is known to have, and the space for its contents
fn in_width(width: f32) -> (Size<Option<f32>>, Size<AvailableSpace>) {
    let known = Size {
        width: Some(width),
        height: None,
    };
    let available = Size {
        width: AvailableSpace::Definite(width),
        height: AvailableSpace::MaxContent,
    };
    (known, available)
}

fn of_length(basis: &Basis) -> bool {
    match basis {
        Basis::Sum(_) => true,
        Basis::Nested(inner) => of_length(&inner.basis),
        _ => false,
    }
}

/// The sizes of a box its container measures, in the axes of the algorithm laying it out
#[derive(Clone)]
pub(super) struct Measured {
    min: Size<Option<Calc>>,
    max: Size<Option<Calc>>,
    /// `flex-basis`, or the size it is of
    basis: Option<FlexBasis>,
}

#[derive(Clone)]
struct FlexBasis {
    /// That of `flex-basis` itself
    outer: Option<Calc>,
    /// That of the size `flex-basis: auto` is
    inner: Option<Calc>,
    is_auto: bool,
    /// That of the size along the line, where it is not of `auto`: the item is no smaller than that by
    /// itself (css-flexbox-1 §4.5)
    said: Option<Calc>,
}

/// How much of its height depends on the contents of the box being laid out
#[derive(Clone)]
pub(super) struct HeightOfContents {
    node: crate::NodeId,
    calc: Calc,
    limits: Limits,
    basis: Option<f32>,
}

/// What is between the size a box says and its border box, and its limits, both in one axis
#[derive(Clone, Copy)]
struct Limits {
    /// Its padding and border, where `box-sizing` leaves them out
    adjustment: f32,
    around: f32,
    min: Option<f32>,
    max: Option<f32>,
}

impl Limits {
    fn alone(self) -> Self {
        Self {
            min: None,
            max: None,
            ..self
        }
    }

    /// Whether they keep the border box `size` from being any other
    fn limit(self, size: f32) -> bool {
        let is = |limit: Option<f32>| {
            limit.is_some_and(|limit| (limit + self.adjustment - size).abs() < 0.01)
        };
        is(self.min) || is(self.max) || size <= self.around
    }

    fn clamp(self, size: f32) -> f32 {
        let of_box = |limit: f32| limit + self.adjustment;
        let size = self.max.map_or(size, |max| size.min(of_box(max)));
        let size = self.min.map_or(size, |min| size.max(of_box(min)));
        size.max(self.around)
    }

    /// `border_box`, in the terms of the box's `box-sizing`
    fn inner(self, calc: &Calc, size: f32, basis: Option<f32>) -> f32 {
        (self.border_box(calc, size, basis) - self.adjustment).max(0.0)
    }

    /// The border box where the calculation is `calc` and its basis makes a border box of `size`
    fn border_box(self, calc: &Calc, size: f32, basis: Option<f32>) -> f32 {
        let inner = (size - self.adjustment).max(0.0);
        self.clamp(calc.resolve(inner, basis) + self.adjustment)
    }
}

impl LayoutPassState<'_> {
    /// Lays out `node_id` in `inputs`, given by the box around it, as large as its `calc-size()` says
    pub(super) fn compute_layout_of_calc_size(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        mut block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let mut inputs = inputs;
        let child = dom_node_id(node_id);
        let Some(sizes) = self.calc_sizes(node_id, inputs) else {
            let limits = self.content_limits.get(&child);
            let found = limits.map(|limits| self.layout_frame().logical_size(limits.found));
            if found.is_some_and(|found| found.height) {
                inputs.known_dimensions_are_definite.height = false;
            }
            return self.compute_child_layout_of(node_id, inputs, block_ctx);
        };
        let limits = self.limits_of_calc(child, inputs);
        let is_replaced = self.is_replaced(child);
        let parent = inputs.parent_size;
        let given = inputs.known_dimensions;
        let natural = (is_replaced && (given.width.is_none() || given.height.is_none()))
            .then(|| self.natural_size(node_id, inputs));

        if let Some(calc) = &sizes.width {
            let width = match given.width {
                Some(_) if !self.is_filled(child, calc, taffy::AbsoluteAxis::Horizontal) => None,
                Some(width) => Some(match inputs.available_space.width {
                    AvailableSpace::Definite(room) if limits.width.limit(width) => room,
                    _ => width,
                }),
                None => Some(match natural {
                    Some(natural) => natural.width,
                    // (the blocks around it are measured, which it fills)
                    None if self.is_block_in_blocks(child) => {
                        let room = Room {
                            child: node_id,
                            parent: parent.width,
                            available: inputs.available_space.width,
                        };
                        if let (AvailableSpace::Definite(most), None) =
                            (inputs.available_space.width, parent.width)
                            && calc.fits()
                        {
                            // What it adds to the width of its container is of its contents
                            let mut of = |keyword| {
                                let width = self.content_width(room, keyword);
                                limits.width.border_box(calc, width, None)
                            };
                            let least = of(Keyword::MinContent);
                            let width = of(Keyword::MaxContent).min(most.max(least));
                            inputs.known_dimensions.width = Some(width);
                            return self.compute_child_layout_of(node_id, inputs, block_ctx);
                        }
                        match calc.fills() {
                            true => self.content_width(room, Keyword::FitContent),
                            false => self.width_of_basis(room, calc, limits.width),
                        }
                    }
                    None => {
                        let room = Room {
                            child: node_id,
                            parent: parent.width,
                            available: inputs.available_space.width,
                        };
                        self.width_of_basis(room, calc, limits.width)
                    }
                }),
            };
            if let Some(width) = width {
                let width = limits.width.border_box(calc, width, parent.width);
                inputs.known_dimensions.width = Some(width);
            }
            if inputs.run_mode == RunMode::ComputeSize
                && inputs.axis == RequestedAxis::Horizontal
                && let Some(width) = inputs.known_dimensions.width
            {
                let mut output = LayoutOutput::HIDDEN;
                output.size.width = width;
                return output;
            }
        }
        let Some(calc) = &sizes.height else {
            return self.compute_child_layout_of(node_id, inputs, block_ctx);
        };
        match given.height {
            Some(height) => {
                if self.is_filled(child, calc, taffy::AbsoluteAxis::Vertical) {
                    let height = match inputs.available_space.height {
                        AvailableSpace::Definite(room) if limits.height.limit(height) => room,
                        _ => height,
                    };
                    let height = limits.height.border_box(calc, height, parent.height);
                    inputs.known_dimensions.height = Some(height);
                }
                return self.compute_child_layout_of(node_id, inputs, block_ctx);
            }
            None if inputs.run_mode == RunMode::ComputeSize
                && inputs.axis == RequestedAxis::Horizontal
                && !is_replaced =>
            {
                return self.compute_child_layout_of(node_id, inputs, block_ctx);
            }
            None => {}
        }
        if let Some(natural) = natural {
            let height = limits
                .height
                .border_box(calc, natural.height, parent.height);
            inputs.known_dimensions.height = Some(height);
            return self.compute_child_layout_of(node_id, inputs, block_ctx);
        }
        let of_contents = HeightOfContents {
            node: child,
            calc: calc.clone(),
            limits: limits.height,
            basis: parent.height,
        };
        if inputs.run_mode == RunMode::PerformLayout && self.is_laid_out_by_height(child) {
            // Its contents are laid out in the height it has, which they are known to have made
            let measured = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Both,
                ..inputs
            };
            let height = self.height_of_contents.replace(of_contents);
            let output = self.compute_child_layout_of(node_id, measured, None);
            self.height_of_contents = height;
            inputs.known_dimensions = output.size.map(Some);
            inputs.known_dimensions_are_definite.height = false;
            return self.compute_child_layout_of(node_id, inputs, block_ctx);
        }
        let height = self.height_of_contents.replace(of_contents);
        let output = self.compute_child_layout_of(node_id, inputs, block_ctx.take());
        self.height_of_contents = height;
        output
    }

    /// Makes `output`, of the box `node_id` as high as its contents, as high as its `calc-size()`
    pub(super) fn apply_height_of_calc(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
        output: &mut LayoutOutput,
    ) {
        let child = dom_node_id(node_id);
        let is_its = |height: &&HeightOfContents| height.node == child;
        let Some(height) = self.height_of_contents.as_ref().filter(is_its) else {
            return;
        };
        // (its own layout asks how wide its contents are, and how high without its ratio)
        let of_width =
            inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal;
        if of_width || self.measuring_contents == Some(child) {
            return;
        }
        let size = height
            .limits
            .border_box(&height.calc, output.size.height, height.basis);
        if let Some(area) = &mut output.oof_positioning_area {
            area.size.height = (area.size.height + size - output.size.height).max(0.0);
        }
        output.size.height = size;
        output.bottom_margin = taffy::CollapsibleMarginSet::ZERO;
        output.margins_can_collapse_through &= size == 0.0;
    }

    /// `height`, that of the box `node` by its ratio, or what its `calc-size()` makes of it
    pub(super) fn calc_of_ratio(&mut self, node: crate::NodeId, height: f32) -> f32 {
        let is_its = |height: &mut HeightOfContents| height.node == node;
        match self.height_of_contents.take_if(is_its) {
            Some(of) => of.limits.border_box(&of.calc, height, of.basis),
            None => height,
        }
    }

    /// The width that the item `child` of a row adds to that of its container, if a `calc-size()` says so,
    /// where `width_of` gives that of its contents (all of its border box)
    pub(super) fn calc_in_row(
        &mut self,
        child: crate::NodeId,
        room: AvailableSpace,
        mut width_of: impl FnMut(&mut Self, AvailableSpace) -> f32,
    ) -> Option<f32> {
        let node = &self.nodes[child];
        let style = self.doc.placed_style(node)?;
        let frame = self.layout_frame();
        let main = frame.logical_size(Size {
            width: style.groups.width(),
            height: style.groups.height(),
        });
        let calc = Calc::of(main.width, style.effective_zoom())?;
        let limits = self.limits_of_calc(child, LayoutInput::HIDDEN).width;
        let mut of = |room| {
            let width = width_of(self, room);
            limits.border_box(&calc, width, None)
        };
        Some(match (calc.innermost(), room) {
            (Innermost::Keyword(SizeKeyword::MinContent), _) => of(AvailableSpace::MinContent),
            (Innermost::Keyword(SizeKeyword::MaxContent), _) => of(AvailableSpace::MaxContent),
            (_, AvailableSpace::Definite(room)) => {
                let least = of(AvailableSpace::MinContent);
                of(AvailableSpace::MaxContent).min(room.max(least))
            }
            (_, room) => of(room),
        })
    }

    /// Keeps the `size` that `node_id`, an item of a grid, was laid out in, which takes it to be as large as
    /// its area
    pub(super) fn note_calc_size(&mut self, node_id: NodeId, inputs: LayoutInput, size: Size<f32>) {
        if inputs.run_mode != RunMode::PerformLayout {
            return;
        }
        let parent = self.nodes[dom_node_id(node_id)].layout_parent.get();
        let in_grid = parent.is_some_and(|parent| self.nodes[parent].taffy_display().is_grid());
        self.sized_by_calc =
            (in_grid && self.calc_sizes(node_id, inputs).is_some()).then_some((node_id, size));
    }

    /// Whether the limits of `node`'s height are left out while its contents are laid out
    pub(super) fn leaves_out_height_limits(&self, node: crate::NodeId) -> bool {
        let height = self.height_of_contents.as_ref();
        height.is_some_and(|height| height.node == node)
    }

    /// The sizes of `node_id` that are worked out in its own layout, in the axes of the box around it
    fn calc_sizes(&self, node_id: NodeId, inputs: LayoutInput) -> Option<Size<Option<Calc>>> {
        let child = dom_node_id(node_id);
        let node = &self.nodes[child];
        let style = self.doc.placed_style(node)?;
        let groups = &style.groups;
        if !matches!(groups.width(), SizeOf::CalcSize(_))
            && !matches!(groups.height(), SizeOf::CalcSize(_))
            || inputs.run_mode == RunMode::PerformHiddenLayout
            || self.measuring_contents == Some(child)
            || node.is_table_cell()
            || node.is_split_inline()
            || node.is_out_of_flow()
        {
            return None;
        }
        let zoom = style.effective_zoom();
        let frame = self.layout_frame();
        let given = frame.logical_size(Size {
            width: groups.width(),
            height: groups.height(),
        });
        let mut sizes = Size {
            width: Calc::of(given.width, zoom),
            height: Calc::of_height(given.height, zoom, inputs.parent_size.height.is_some()),
        };
        // (the size along the line of a flex container is its to find: `flex-basis`)
        if let Some(parent) = node.layout_parent.get()
            && self.nodes[parent].taffy_display() == taffy::Display::Flex
        {
            match self.is_column(taffy_node_id(parent)) {
                true => sizes.height = None,
                false => sizes.width = None,
            }
        }
        (sizes.width.is_some() || sizes.height.is_some()).then_some(sizes)
    }

    fn limits_of_calc(&self, child: crate::NodeId, inputs: LayoutInput) -> Size<Limits> {
        let style = self.child_layout_style(&self.nodes[child]);
        let parent = inputs.parent_size;
        let padding = style.padding();
        let padding = padding.resolve_or_zero(parent.width, resolve_calc_value);
        let border = style.border();
        let border = border.resolve_or_zero(parent.width, resolve_calc_value);
        let around = (padding + border).sum_axes();
        let adjustment = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => around,
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let min = style.min_size().maybe_resolve(parent, resolve_calc_value);
        let max = style.max_size().maybe_resolve(parent, resolve_calc_value);
        Size {
            width: Limits {
                adjustment: adjustment.width,
                around: around.width,
                min: min.width,
                max: max.width,
            },
            height: Limits {
                adjustment: adjustment.height,
                around: around.height,
                min: min.height,
                max: max.height,
            },
        }
    }

    fn is_replaced(&self, child: crate::NodeId) -> bool {
        let element = self.nodes[child].data.downcast_element();
        element.is_some_and(super::is_replaced_element)
    }

    /// The size of a replaced element with neither size said by its `calc-size()`
    fn natural_size(&mut self, node_id: NodeId, inputs: LayoutInput) -> Size<f32> {
        let inputs = LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Both,
            ..inputs
        };
        self.compute_child_layout_of(node_id, inputs, None).size
    }

    /// The width of the border box that `calc`'s basis makes of the contents of the box in `room`
    fn width_of_basis(&mut self, room: Room, calc: &Calc, limits: Limits) -> f32 {
        let keyword = match calc.innermost() {
            Innermost::Keyword(SizeKeyword::MinContent) => Keyword::MinContent,
            Innermost::Keyword(SizeKeyword::MaxContent | SizeKeyword::Content) => {
                Keyword::MaxContent
            }
            Innermost::UpTo(limit) => {
                let basis = room.parent.map(|parent| parent / calc.zoom);
                let limit = limit.resolve(basis.unwrap_or(0.0)) * calc.zoom + limits.adjustment;
                let least = self.content_width(room, Keyword::MinContent);
                return self
                    .content_width(room, Keyword::MaxContent)
                    .min(limit.max(least));
            }
            Innermost::Keyword(SizeKeyword::Stretch) => match room.available {
                AvailableSpace::Definite(width) => return width,
                _ => Keyword::FitContent,
            },
            Innermost::Keyword(SizeKeyword::Auto | SizeKeyword::FitContent) | Innermost::Length => {
                Keyword::FitContent
            }
        };
        self.content_width(room, keyword)
    }

    /// Whether the size that the box around `child` gives it in `axis` is of the room there is for it, and
    /// not what it was found to have
    fn is_filled(&self, child: crate::NodeId, calc: &Calc, axis: taffy::AbsoluteAxis) -> bool {
        if !calc.fills() {
            return false;
        }
        let node = &self.nodes[child];
        let Some(parent) = node.layout_parent.get() else {
            return true;
        };
        if self.nodes[parent].taffy_display() != taffy::Display::Flex
            || calc.innermost() == Innermost::Keyword(SizeKeyword::Stretch)
        {
            return true;
        }
        let style = self.child_layout_style(node);
        let margin = style.margin();
        let has_auto_margin = match axis {
            taffy::AbsoluteAxis::Horizontal => margin.left.is_auto() || margin.right.is_auto(),
            taffy::AbsoluteAxis::Vertical => margin.top.is_auto() || margin.bottom.is_auto(),
        };
        let align = style.align_self();
        drop(style);
        let align = align.unwrap_or_else(|| {
            let container = self.get_core_container_style(taffy_node_id(parent));
            container.align_items()
        });
        !has_auto_margin
            && matches!(
                align,
                taffy::AlignItems::NORMAL | taffy::AlignItems::STRETCH
            )
    }

    /// Whether `child` is a block in the flow of a block container
    fn is_block_in_blocks(&self, child: crate::NodeId) -> bool {
        let node = &self.nodes[child];
        let is_float = node
            .style()
            .is_some_and(|style| *style.groups.float() != acss::properties::keywords::Float::None);
        !is_float
            && !node.is_out_of_flow()
            && node.layout_parent.get().is_some_and(|parent| {
                let parent = &self.nodes[parent];
                !parent.flags.is_inline_root()
                    && matches!(
                        parent.taffy_display(),
                        taffy::Display::Block | taffy::Display::FlowRoot
                    )
            })
    }

    /// Whether what is in `node` is placed by how high it is
    fn is_laid_out_by_height(&self, node: crate::NodeId) -> bool {
        let node = &self.nodes[node];
        let is_block = matches!(
            node.taffy_display(),
            taffy::Display::Block | taffy::Display::FlowRoot
        );
        !is_block
            || node.flags.is_table_root()
            || self.is_replaced(node.id)
            || self.layout_style_of(node).align_content() != taffy::AlignContent::NORMAL
            || node.is_multicol()
    }

    /// The sizes of `child` that its container `parent` measures
    pub(super) fn measured_calc_sizes(
        &self,
        parent: NodeId,
        child: crate::NodeId,
    ) -> Option<Box<Measured>> {
        let node = &self.nodes[child];
        let style = self.doc.placed_style(node)?;
        let groups = &style.groups;
        let is_calc = |size: &ComputedSize| matches!(size, SizeOf::CalcSize(_));
        let basis = match groups.flex_basis() {
            FlexBasisOf::Size(size) => Some(size),
            _ => None,
        };
        let any = [
            groups.min_width(),
            groups.min_height(),
            groups.max_width(),
            groups.max_height(),
            groups.width(),
            groups.height(),
        ];
        if !any.into_iter().chain(basis).any(is_calc) || node.is_table_cell() {
            return None;
        }
        let zoom = style.effective_zoom();
        let frame = self.layout_frame();
        let of = |width, height| {
            frame
                .logical_size(Size { width, height })
                .map(|size| Calc::of(size, zoom))
        };
        let flexes = self.nodes[dom_node_id(parent)].taffy_display() == taffy::Display::Flex;
        let basis = (flexes && !node.is_out_of_flow()).then(|| {
            let main = frame.logical_size(Size {
                width: groups.width(),
                height: groups.height(),
            });
            let main = match self.is_column(parent) {
                true => main.height,
                false => main.width,
            };
            let outer = basis.and_then(|basis| Calc::of(basis, zoom));
            let is_auto = match &outer {
                Some(calc) => calc.innermost() == Innermost::Keyword(SizeKeyword::Auto),
                None => matches!(basis, Some(SizeOf::Auto)),
            };
            FlexBasis {
                said: Calc::of(main, zoom).filter(|calc| !calc.is_auto()),
                inner: Calc::of(main, zoom).filter(|_| is_auto),
                outer,
                is_auto,
            }
        });
        let measured = Measured {
            min: of(groups.min_width(), groups.min_height()),
            max: of(groups.max_width(), groups.max_height()),
            basis: basis.filter(|basis| {
                basis.inner.is_some() || basis.outer.is_some() || basis.said.is_some()
            }),
        };
        let any = measured.basis.is_some()
            || [&measured.min, &measured.max]
                .iter()
                .any(|size| size.width.is_some() || size.height.is_some());
        any.then(|| Box::new(measured))
    }

    /// Measures the `sizes` of a box in `room` in the content box `inner` of its container `parent`
    pub(super) fn measure_calc_sizes(
        &mut self,
        parent: NodeId,
        room: Room,
        inner: Size<AvailableSpace>,
        sizes: &Measured,
        limits: &mut ContentLimits,
    ) {
        let child = dom_node_id(room.child);
        let basis = Size {
            width: room.parent,
            height: inner.height.into_option(),
        };
        let inputs = inputs_in(room, inner);
        let own = self.limits_of_calc(child, inputs);
        let (width, height) = (own.width.alone(), own.height.alone());
        let flexes = self.nodes[dom_node_id(parent)].taffy_display() == taffy::Display::Flex
            && !self.nodes[child].is_out_of_flow();
        let column = flexes && self.is_column(parent);
        let style = self.child_layout_style(&self.nodes[child]);
        let margin = style
            .margin()
            .resolve_or_zero(room.parent, resolve_calc_value);
        let said = style.size().maybe_resolve(basis, resolve_calc_value);
        let has_ratio = self.styled_ratio(&style.style).is_some();
        let overflow = style.overflow();
        drop(style);
        let scrolls = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
        // What `auto` is of `min-width` and `min-height` (css-flexbox-1 §4.5, css-sizing-4 §7)
        let automatic = |along_line: bool, contents: f32, said: Option<f32>, own: Limits| {
            if !(along_line || has_ratio) || scrolls {
                return own.around;
            }
            let said = said
                .filter(|_| along_line)
                .map(|size| size + own.adjustment);
            let max = own.max.map(|size| size + own.adjustment);
            let least = said.map_or(contents, |said| contents.min(said));
            max.map_or(least, |max| least.min(max))
        };

        if let Some(calc) = &sizes.min.width {
            let size = match calc.is_auto() {
                true => {
                    let least = self.content_width(room, Keyword::MinContent);
                    automatic(flexes && !column, least, said.width, own.width)
                }
                false => self.width_of_basis(room, calc, width),
            };
            limits.min.width = Some(width.inner(calc, size, basis.width));
        }
        if let Some(calc) = sizes.max.width.as_ref().filter(|calc| !calc.is_auto()) {
            let size = self.width_of_basis(room, calc, width);
            limits.max.width = Some(width.inner(calc, size, basis.width));
        }

        let of_height = sizes.min.height.is_some() || sizes.max.height.is_some();
        let stretched = basis
            .height
            .map(|height| height - margin.vertical_axis_sum());
        let mut contents = 0.0;
        if of_height {
            let width = self.used_width(parent, room, inputs, limits);
            contents = match self.is_block_in_blocks(child) {
                true => self.height_between_margins(room, width),
                false => self.height_in_width(room, width),
            };
        }
        let of_height = OfHeight {
            contents,
            stretched,
            basis: basis.height,
            adjustment: own.height.adjustment,
        };
        let height_of = |calc: &Calc| of_height.basis_of(calc);
        if let Some(calc) = &sizes.min.height {
            let size = match calc.is_auto() {
                true => automatic(column, contents, said.height, own.height),
                false => height_of(calc),
            };
            limits.min.height = Some(height.inner(calc, size, basis.height));
        }
        if let Some(calc) = sizes.max.height.as_ref().filter(|calc| !calc.is_auto()) {
            limits.max.height = Some(height.inner(calc, height_of(calc), basis.height));
        }
    }

    /// Measures what the box in `room` is to begin with along the flex container `parent`, whose content
    /// box is `inner`
    pub(super) fn measure_basis_of_calc(
        &mut self,
        parent: NodeId,
        room: Room,
        inner: Size<AvailableSpace>,
        sizes: &Measured,
        limits: &mut ContentLimits,
    ) {
        let Some(flex) = &sizes.basis else {
            return;
        };
        let child = dom_node_id(room.child);
        let basis = Size {
            width: room.parent,
            height: inner.height.into_option(),
        };
        let inputs = inputs_in(room, inner);
        let own = self.limits_of_calc(child, inputs);
        let (width, height) = (own.width.alone(), own.height.alone());
        let column = self.is_column(parent);
        let style = self.child_layout_style(&self.nodes[child]);
        let margin = style
            .margin()
            .resolve_or_zero(room.parent, resolve_calc_value);
        let said = style.size().maybe_resolve(basis, resolve_calc_value);
        drop(style);
        let mut contents = 0.0;
        if column {
            let width = self.used_width(parent, room, inputs, limits);
            contents = self.height_in_width(room, width);
        }
        let stretched = basis
            .height
            .map(|height| height - margin.vertical_axis_sum());
        let of_height = OfHeight {
            contents,
            stretched,
            basis: basis.height,
            adjustment: own.height.adjustment,
        };
        let height_of = |calc: &Calc| of_height.basis_of(calc);
        let (line, said, basis) = match column {
            true => (height, said.height, basis.height),
            false => (width, said.width, basis.width),
        };
        let mut size_of = |calc: Option<&Calc>| match (column, calc) {
            (true, Some(calc)) => height_of(calc),
            (true, None) => contents,
            (false, Some(calc)) if !calc.is_auto() => self.width_of_basis(room, calc, line),
            (false, _) => {
                let keyword = match room.available {
                    AvailableSpace::MinContent => Keyword::MinContent,
                    _ => Keyword::MaxContent,
                };
                self.content_width(room, keyword)
            }
        };
        if let Some(calc) = &flex.said {
            let size = line.inner(calc, size_of(Some(calc)), basis);
            match column {
                true => {
                    limits.size.height = Some(size);
                    limits.found.height = basis.is_none();
                }
                false => limits.size.width = Some(size),
            }
        }
        let of_size = match (&flex.inner, said) {
            (Some(inner), _) => Some(line.border_box(inner, size_of(Some(inner)), basis)),
            (None, Some(said)) if flex.is_auto => Some(said + line.adjustment),
            _ => None,
        };
        let size = match (&flex.outer, of_size) {
            (Some(outer), Some(size)) => line.border_box(outer, size, basis),
            (Some(outer), None) => line.border_box(outer, size_of(Some(outer)), basis),
            (None, Some(size)) => size,
            (None, None) => return,
        };
        limits.basis = Some((size - line.adjustment).max(0.0));
    }

    fn height_in_width(&mut self, room: Room, width: f32) -> f32 {
        let (known, available) = in_width(width);
        self.content_size(room, known, available).height
    }

    /// The same without the margins of its first and last block that are margins of its own
    pub(super) fn height_between_margins(&mut self, room: Room, width: f32) -> f32 {
        let (known, available) = in_width(width);
        let inputs = LayoutInput {
            vertical_margins_are_collapsible: taffy::Line::TRUE,
            ..contents_in(room, known, available)
        };
        self.measure_contents(room.child, inputs).height
    }

    /// How wide the box in `room` in `parent` is going to be, limited by `limits` too
    fn used_width(
        &mut self,
        parent: NodeId,
        room: Room,
        inputs: LayoutInput,
        limits: &ContentLimits,
    ) -> f32 {
        let child = dom_node_id(room.child);
        let own = self.limits_of_calc(child, inputs).width;
        let own = Limits {
            min: limits.min.width.or(own.min),
            max: limits.max.width.or(own.max),
            ..own
        };
        let measured = LayoutInput {
            run_mode: RunMode::ComputeSize,
            ..inputs
        };
        let calc = self.calc_sizes(room.child, measured);
        let calc = calc.and_then(|sizes| sizes.width);
        let style = self.child_layout_style(&self.nodes[child]);
        let said = style.size().width;
        let given = said.maybe_resolve(room.parent, resolve_calc_value);
        let stretched = said.is_auto() && self.stretches(parent, &style);
        drop(style);
        let width = match (given, room.available) {
            (Some(width), _) => width + own.adjustment,
            (None, AvailableSpace::Definite(width)) if stretched => width,
            _ => match &calc {
                Some(calc) => self.width_of_basis(room, calc, own),
                None => self.content_width(room, Keyword::FitContent),
            },
        };
        match &calc {
            Some(calc) => own.border_box(calc, width, room.parent),
            None => own.clamp(width),
        }
    }

    /// The limits of the positioned boxes of `output` that the box contains (as `claims` say) in `area`,
    /// where they are of a `calc-size()`
    pub(super) fn limit_positioned_by_calc(
        &mut self,
        output: &LayoutOutput,
        area: taffy::OofPositioningArea,
        claims: taffy::ContainingBlockClaims,
    ) {
        for candidate in output.oof_candidates.as_slice() {
            let child = dom_node_id(candidate.node);
            let sizes = self.positioned_calc_sizes(child);
            let Some(measured) = sizes.and_then(|sizes| sizes.measured) else {
                continue;
            };
            let style = self.child_layout_style(&self.nodes[child]);
            if !is_claimed(&style, claims) {
                continue;
            }
            let of_box = room_between_insets(&style, candidate, area);
            drop(style);
            let Some(parent) = self.nodes[child].layout_parent.get() else {
                continue;
            };
            let inputs = LayoutInput {
                parent_size: area.size.map(Some),
                ..LayoutInput::HIDDEN
            };
            let own = self.limits_of_calc(child, inputs).width;
            let room = Room {
                child: candidate.node,
                parent: Some(area.size.width),
                available: AvailableSpace::Definite(of_box.width + own.adjustment),
            };
            let mut limits = ContentLimits::default();
            let area = area.size.map(AvailableSpace::Definite);
            self.measure_calc_sizes(taffy_node_id(parent), room, area, &measured, &mut limits);
            let frame = self.layout_frame();
            let before = self.doc.content_limits.entry(child).or_default();
            before.min = over(frame.logical_size(limits.min), before.min);
            before.max = over(frame.logical_size(limits.max), before.max);
        }
    }

    /// The sizes of the positioned boxes of `output` that the box contains (as `claims` say) in `area`,
    /// where they are of a `calc-size()`
    pub(super) fn size_positioned_by_calc(
        &mut self,
        output: &LayoutOutput,
        area: taffy::OofPositioningArea,
        claims: taffy::ContainingBlockClaims,
    ) {
        for candidate in output.oof_candidates.as_slice() {
            let child = dom_node_id(candidate.node);
            let Some(sizes) = self.positioned_calc_sizes(child) else {
                continue;
            };
            let style = self.child_layout_style(&self.nodes[child]);
            if !is_claimed(&style, claims) {
                continue;
            }
            let of_box = room_between_insets(&style, candidate, area);
            let inset = style.inset();
            let fills = |align: Option<taffy::AlignItems>| {
                align.is_none_or(|align| {
                    matches!(
                        align,
                        taffy::AlignItems::NORMAL | taffy::AlignItems::STRETCH
                    )
                })
            };
            let is_replaced = self.is_replaced(child);
            let is_table = self.nodes[child].flags.is_table_root();
            let fills = Size {
                width: fills(taffy::BlockItemStyle::justify_self(&style))
                    && !inset.left.is_auto()
                    && !inset.right.is_auto(),
                height: fills(taffy::FlexboxItemStyle::align_self(&style))
                    && !inset.top.is_auto()
                    && !inset.bottom.is_auto(),
            };
            let fills = fills.map(|fills| fills && !is_replaced && !is_table);
            drop(style);
            let frame = self.layout_frame();
            let before = self.doc.content_limits.entry(child).or_default();
            if !before.by_ratio && !is_table {
                // (that of its last place)
                before.size = Size::NONE;
            }
            // What it comes to by its ratio, or as a table
            let mut found = frame.logical_size(before.size);
            let inputs = LayoutInput {
                parent_size: area.size.map(Some),
                ..LayoutInput::HIDDEN
            };
            let own = self.limits_of_calc(child, inputs);
            let room = Room {
                child: candidate.node,
                parent: Some(area.size.width),
                available: AvailableSpace::Definite(of_box.width + own.width.adjustment),
            };
            let mut limits = ContentLimits::default();
            let style = self.child_layout_style(&self.nodes[child]);
            let said = style.size().width;
            let given = said.maybe_resolve(room.parent, resolve_calc_value);
            drop(style);
            let room_width = of_box.width + own.width.adjustment;
            let width = match (&sizes.own.width, given) {
                (Some(calc), _) => {
                    let width = match found.width {
                        Some(width) => width + own.width.adjustment,
                        None if calc.is_auto() && fills.width => room_width,
                        None => self.width_of_basis(room, calc, own.width),
                    };
                    let width = own.width.border_box(calc, width, room.parent);
                    limits.size.width = Some((width - own.width.adjustment).max(0.0));
                    if found.height.is_some() {
                        found.height = self.positioned_height_by_ratio(room, area, width);
                        limits.size.height = found.height;
                    }
                    width
                }
                (None, _) if found.width.is_some() => {
                    found.width.unwrap_or(0.0) + own.width.adjustment
                }
                (None, Some(width)) => own.width.clamp(width + own.width.adjustment),
                (None, None) if fills.width => own.width.clamp(room_width),
                (None, None) => {
                    let width = self.content_width(room, Keyword::FitContent);
                    own.width.clamp(width)
                }
            };
            if let Some(calc) = &sizes.own.height {
                let is_stretch = calc.innermost() == Innermost::Keyword(SizeKeyword::Stretch);
                let is_filled = is_stretch || (calc.is_auto() && fills.height);
                let height = match (found.height, is_filled) {
                    (Some(height), _) => height + own.height.adjustment,
                    (None, true) => of_box.height + own.height.adjustment,
                    (None, false) if is_replaced => self.natural_height(room),
                    (None, false) => self.height_in_width(room, width),
                };
                let is_definite = is_filled || found.height.is_some();
                let height = own.height.border_box(calc, height, Some(area.size.height));
                limits.size.height = Some((height - own.height.adjustment).max(0.0));
                limits.found.height = !is_definite;
            }
            let before = self.doc.content_limits.entry(child).or_default();
            before.size = over(frame.logical_size(limits.size), before.size);
            before.found = frame.logical_size(limits.found);
        }
    }

    fn positioned_calc_sizes(&self, child: crate::NodeId) -> Option<PositionedSizes> {
        let node = &self.nodes[child];
        let style = self.doc.placed_style(node)?;
        let zoom = style.effective_zoom();
        let frame = self.layout_frame();
        let own = frame.logical_size(Size {
            width: style.groups.width(),
            height: style.groups.height(),
        });
        let own = own.map(|size| Calc::of(size, zoom));
        let parent = taffy_node_id(node.layout_parent.get()?);
        let measured = self.measured_calc_sizes(parent, child);
        let any = own.width.is_some() || own.height.is_some() || measured.is_some();
        any.then_some(PositionedSizes { own, measured })
    }
}

/// `measured` where it is known, or else `before`
fn over(measured: Size<Option<f32>>, before: Size<Option<f32>>) -> Size<Option<f32>> {
    measured.zip_map(before, |measured, before| measured.or(before))
}

/// Whether the box with `claims` is the one around a positioned box with `style`
fn is_claimed(
    style: &super::taffy_style::LayoutStyle<'_>,
    claims: taffy::ContainingBlockClaims,
) -> bool {
    match style.position() {
        taffy::Position::Fixed => claims.fixed,
        _ => claims.absolute,
    }
}

struct PositionedSizes {
    own: Size<Option<Calc>>,
    measured: Option<Box<Measured>>,
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    const MAR: &str = "<p id=f style='margin: 11px 0'><i></i></p>";
    const PCT: &str = "<p id=f style='margin: 0; height: 100%; width: 50%'><i></i><i></i></p>";

    fn load(around: &str, style: &str, content: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let html = format!(
            "<!doctype html><style>body {{ margin: 0; font: 10px/20px 'Go Mono' }} #o {{ position: relative }}
             i {{ display: inline-block; vertical-align: top; width: 50px; height: 20px }}</style>
             <div id=o style='{around}'><div id=t style='{style}'>{content}</div></div>"
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// Where the box, the one around it and what is in it are, from the box around
    fn places(doc: &BaseDocument) -> String {
        let place = |id: &str| {
            let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
            let at = node.absolute_position(0.0, 0.0);
            let outer = &doc.nodes[doc.get_element_by_id("o").unwrap()];
            let outer = outer.absolute_position(0.0, 0.0);
            let size = node.final_layout().size;
            let round = |v: f32| (f64::from(v) * 100.0).round() / 100.0;
            let all = [at.x - outer.x, at.y - outer.y, size.width, size.height];
            all.map(|v| round(v).to_string()).join(" ")
        };
        ["t", "o", "f"].map(place).join(" | ")
    }

    /// The values are Chrome 159's, in whole pixels
    #[test]
    fn calculations_apply_to_what_the_basis_comes_to() {
        let cases = [
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 300 10 | 0 0 300 10 | 0 0 300 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5)",
                PCT,
                "0 0 300 10 | 0 0 300 10 | 0 0 150 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size + 30px)",
                MAR,
                "0 0 300 50 | 0 0 300 50 | 0 0 300 20",
            ),
            (
                "width: 300px",
                "height: calc-size(max-content, size * 0.5)",
                PCT,
                "0 0 300 10 | 0 0 300 10 | 0 0 150 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5 + 10%)",
                MAR,
                "0 0 300 10 | 0 0 300 10 | 0 0 300 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5); padding: 5px; border: 2px solid",
                MAR,
                "0 0 300 35 | 0 0 300 35 | 7 18 286 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5); padding: 5px; border: 2px solid; box-sizing: border-box",
                MAR,
                "0 0 300 28 | 0 0 300 28 | 7 18 286 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5); max-height: 12px",
                PCT,
                "0 0 300 10 | 0 0 300 10 | 0 0 150 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5); min-height: 35px",
                PCT,
                "0 0 300 35 | 0 0 300 35 | 0 0 150 20",
            ),
            (
                "width: 300px",
                "width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 150 20 | 0 0 300 20 | 0 0 150 20",
            ),
            (
                "width: 300px",
                "width: calc-size(max-content, size * 0.5)",
                MAR,
                "0 0 25 20 | 0 0 300 20 | 0 0 25 20",
            ),
            (
                "width: 300px",
                "width: calc-size(stretch, size * 0.5)",
                MAR,
                "0 0 150 20 | 0 0 300 20 | 0 0 150 20",
            ),
            (
                "width: 300px",
                "width: calc-size(auto, size * 0.5 + 10%)",
                MAR,
                "0 0 180 20 | 0 0 300 20 | 0 0 180 20",
            ),
            (
                "width: 300px",
                "min-height: calc-size(min-content, size + 30px)",
                MAR,
                "0 0 300 50 | 0 0 300 50 | 0 0 300 20",
            ),
            (
                "width: 300px",
                "max-height: calc-size(max-content, size * 0.5)",
                MAR,
                "0 0 300 10 | 0 0 300 10 | 0 0 300 20",
            ),
            (
                "width: 300px",
                "max-width: calc-size(min-content, size + 5px)",
                MAR,
                "0 0 55 20 | 0 0 300 20 | 0 0 55 20",
            ),
            (
                "width: 300px",
                "min-width: calc-size(auto, size + 320px)",
                MAR,
                "0 0 320 20 | 0 0 300 20 | 0 0 320 20",
            ),
            (
                "width: 300px",
                "height: calc-size(auto, size * 0.5); zoom: 2",
                MAR,
                "0 0 300 20 | 0 0 300 20 | 0 0 300 40",
            ),
            (
                "width: 300px",
                "display: inline-block; height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 50 21 | 0 0 300 31 | 0 11 50 20",
            ),
            (
                "width: 300px",
                "display: inline-block; width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 25 42 | 0 0 300 42 | 0 11 25 20",
            ),
            (
                "width: 300px",
                "display: flex; height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 300 21 | 0 0 300 21 | 0 11 50 0",
            ),
            (
                "width: 300px",
                "display: grid; height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 300 21 | 0 0 300 21 | 0 11 300 20",
            ),
            (
                "width: 300px",
                "aspect-ratio: 2; width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 150 75 | 0 0 300 75 | 0 0 150 20",
            ),
            (
                "width: 300px",
                "aspect-ratio: 2; height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 300 75 | 0 0 300 75 | 0 0 300 20",
            ),
            (
                "display: inline-block",
                "width: calc-size(auto, size * 0.5)",
                MAR,
                "0 11 13 20 | 0 0 25 42 | 0 11 13 20",
            ),
            (
                "display: inline-block",
                "width: calc-size(stretch, size * 0.5)",
                MAR,
                "0 11 13 20 | 0 0 25 42 | 0 11 13 20",
            ),
            (
                "display: inline-block",
                "display: flex; height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 50 21 | 0 0 50 21 | 0 11 50 0",
            ),
            (
                "width: 300px; height: 200px",
                "height: calc-size(stretch, size * 0.5)",
                PCT,
                "0 0 300 100 | 0 0 300 200 | 0 0 150 100",
            ),
            (
                "display: flex; width: 300px",
                "height: calc-size(auto, size * 0.5)",
                PCT,
                "0 0 100 10 | 0 0 300 20 | 0 0 50 10",
            ),
            (
                "display: flex; width: 300px; height: 120px",
                "height: calc-size(auto, size * 0.5)",
                PCT,
                "0 0 100 60 | 0 0 300 120 | 0 0 50 60",
            ),
            (
                "display: flex; width: 300px; align-items: start",
                "height: calc-size(auto, size * 0.5)",
                PCT,
                "0 0 100 20 | 0 0 300 20 | 0 0 50 40",
            ),
            (
                "display: flex; width: 300px",
                "width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 50 42 | 0 0 300 42 | 0 11 50 20",
            ),
            (
                "display: flex; width: 300px",
                "width: calc-size(max-content, size * 0.5)",
                MAR,
                "0 0 25 42 | 0 0 300 42 | 0 11 25 20",
            ),
            (
                "display: flex; width: 300px",
                "width: calc-size(auto, size * 0.5); flex: 1",
                MAR,
                "0 0 300 42 | 0 0 300 42 | 0 11 300 20",
            ),
            (
                "display: flex; width: 300px",
                "flex-basis: calc-size(content, size * 0.5)",
                MAR,
                "0 0 50 42 | 0 0 300 42 | 0 11 50 20",
            ),
            (
                "display: flex; width: 300px",
                "flex-basis: calc-size(auto, size + 30px)",
                MAR,
                "0 0 80 42 | 0 0 300 42 | 0 11 80 20",
            ),
            (
                "display: flex; width: 300px",
                "min-width: calc-size(auto, size + 30px)",
                MAR,
                "0 0 80 42 | 0 0 300 42 | 0 11 80 20",
            ),
            (
                "display: flex; flex-direction: column; width: 300px",
                "height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 300 42 | 0 0 300 42 | 0 11 300 20",
            ),
            (
                "display: flex; flex-direction: column; width: 300px",
                "height: calc-size(max-content, size * 0.5)",
                MAR,
                "0 0 300 21 | 0 0 300 21 | 0 11 300 20",
            ),
            (
                "display: flex; flex-direction: column; width: 300px",
                "height: calc-size(max-content, size * 0.5)",
                PCT,
                "0 0 300 10 | 0 0 300 10 | 0 0 150 20",
            ),
            (
                "display: flex; flex-direction: column; width: 300px; height: 120px",
                "height: calc-size(max-content, size * 0.5)",
                PCT,
                "0 0 300 10 | 0 0 300 120 | 0 0 150 10",
            ),
            (
                "display: flex; flex-direction: column; width: 300px",
                "width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 150 42 | 0 0 300 42 | 0 11 150 20",
            ),
            (
                "display: flex; flex-direction: column; width: 300px",
                "min-height: calc-size(auto, size + 30px)",
                MAR,
                "0 0 300 72 | 0 0 300 72 | 0 11 300 20",
            ),
            (
                "display: grid; width: 300px",
                "height: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 300 11 | 0 0 300 21 | 0 11 300 20",
            ),
            (
                "display: grid; width: 300px",
                "width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 150 42 | 0 0 300 42 | 0 11 150 20",
            ),
            (
                "display: grid; width: 300px; grid-template-rows: 90px",
                "height: calc-size(auto, size * 0.5)",
                PCT,
                "0 0 300 45 | 0 0 300 90 | 0 0 150 45",
            ),
            (
                "display: grid; width: 300px; place-items: start",
                "width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 25 42 | 0 0 300 42 | 0 11 25 20",
            ),
            (
                "width: 300px; height: 200px",
                "position: absolute; height: calc-size(auto, size * 0.5)",
                PCT,
                "0 0 100 20 | 0 0 300 200 | 0 0 50 40",
            ),
            (
                "width: 300px; height: 200px",
                "position: absolute; inset: 10px; height: calc-size(auto, size * 0.5)",
                PCT,
                "10 10 280 90 | 0 0 300 200 | 10 10 140 90",
            ),
            (
                "width: 300px; height: 200px",
                "position: absolute; inset: 10px; width: calc-size(auto, size * 0.5)",
                MAR,
                "10 10 140 180 | 0 0 300 200 | 10 21 140 20",
            ),
            (
                "width: 300px; height: 200px",
                "position: absolute; inset: 10px; height: calc-size(max-content, size * 0.5)",
                PCT,
                "10 10 280 10 | 0 0 300 200 | 10 10 140 20",
            ),
            (
                "width: 300px; height: 200px",
                "position: absolute; width: calc-size(auto, size * 0.5)",
                MAR,
                "0 0 25 42 | 0 0 300 200 | 0 11 25 20",
            ),
            (
                "width: 300px; height: 200px",
                "position: absolute; aspect-ratio: 2; inset: 10px; width: calc-size(auto, size * 0.5)",
                MAR,
                "10 10 140 70 | 0 0 300 200 | 10 21 140 20",
            ),
            (
                "width: 300px; height: 200px",
                "position: absolute; min-width: calc-size(max-content, size + 30px)",
                MAR,
                "0 0 80 42 | 0 0 300 200 | 0 11 80 20",
            ),
        ];
        for (around, style, content, expected) in cases {
            let found = places(&load(around, style, content));
            assert_eq!(found, expected, "{around} | {style} | {content}");
        }
    }

    /// A box as wide as its contents counts what the calculation makes of the least and the most they
    /// need. The values are Chrome 159's
    #[test]
    fn a_container_is_as_wide_as_calculations_of_its_contents() {
        let width = |room: u32, of: &str, style: &str| {
            let content = format!(
                "<div style='{of}'><div id=f style='{style}'>{}</div></div>",
                "<i style='width: 20px'></i>".repeat(2)
            );
            let doc = load("", &format!("width: {room}px"), &content);
            let f = &doc.nodes[doc.get_element_by_id("f").unwrap()];
            let around = &doc.nodes[f.layout_parent.get().unwrap()];
            (
                around.final_layout().size.width,
                f.final_layout().size.width,
            )
        };
        for of in ["width: fit-content", "display: inline-block"] {
            let of = |room, style: &str| width(room, of, style);
            assert_eq!(of(60, "width: calc-size(auto, size + 70px)"), (90.0, 160.0));
            assert_eq!(of(95, "width: calc-size(auto, size + 70px)"), (95.0, 165.0));
            assert_eq!(
                of(300, "width: calc-size(auto, size + 70px)"),
                (110.0, 180.0)
            );
            assert_eq!(
                of(95, "width: calc-size(fit-content, size + 70px)"),
                (95.0, 110.0)
            );
        }
        let of = |room, style: &str| width(room, "display: flex; width: fit-content", style);
        assert_eq!(of(60, "width: calc-size(auto, size + 70px)"), (90.0, 90.0));
        assert_eq!(of(95, "width: calc-size(auto, size + 70px)"), (95.0, 95.0));
        assert_eq!(
            of(300, "width: calc-size(auto, size + 70px)"),
            (110.0, 110.0)
        );
        assert_eq!(
            of(300, "width: calc-size(stretch, size + 70px)"),
            (110.0, 110.0)
        );
    }

    /// That `max-height` makes a block less high than its contents keeps their last margin in it
    #[test]
    fn a_block_cut_off_by_its_max_height_keeps_the_last_margin() {
        let height = |style: &str| {
            let content =
                format!("<div style='{style}'><p style='margin: 11px 0; height: 25px'></p></div>");
            let doc = load(
                "display: flex",
                "",
                &format!("{content}<p id=f style='margin: 0; height: 20px'></p>"),
            );
            doc.nodes[doc.get_element_by_id("o").unwrap()]
                .final_layout()
                .size
                .height
        };
        assert_eq!(height("max-height: 12px"), 43.0);
        assert_eq!(height("max-height: 40px"), 67.0);
        assert_eq!(height("max-height: 25px"), 67.0);
    }

    /// What was found for a positioned box goes with the `calc-size()`
    #[test]
    fn a_calculation_leaves_with_its_style() {
        let mut doc = load(
            "width: 300px; height: 200px",
            "position: absolute; height: calc-size(auto, size * 0.5)",
            MAR,
        );
        assert_eq!(places(&doc), "0 0 50 21 | 0 0 300 200 | 0 11 50 20");
        let t = doc.get_element_by_id("t").unwrap();
        doc.mutate()
            .set_attribute(t, crate::qual_name!("style"), "position: absolute");
        doc.resolve(0.0);
        assert_eq!(places(&doc), "0 0 50 42 | 0 0 300 200 | 0 11 50 20");
    }
}
