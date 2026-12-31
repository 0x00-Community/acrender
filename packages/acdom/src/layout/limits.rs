//! acrender: `min-width`, `max-width`, `min-height` and `max-height` of `min-content`, `max-content`
//! and `fit-content` (css-sizing-3 §3.2), and of `stretch` (css-sizing-4 §3). Taffy takes them for `width` and `height` only, so a box
//! measures the contents of its children that have such a limit before it lays them out, and
//! their styles give Taffy the lengths.
//!
//! A table is no smaller than its contents, whatever its limits (css-tables-3 §3.8.1), and its
//! `height` is that of its grid, which its captions add to. A block container leaves both to the
//! table, unless it is itself as wide as its contents; to flex and grid containers and a containing block they are limits of the kind above.
use crate::layout::display::LaysOut as _;
use acss::values::length::SizeOf;
use acss_taffy::ContentLimits;
use taffy::{
    AvailableSpace, CoreStyle as _, FlexboxContainerStyle as _, LayoutInput,
    LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _, NodeId, RequestedAxis,
    ResolveOrZero as _, RunMode, Size, SizingMode,
};

use super::ratio::{Place, Ratio};
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};
use crate::local_name;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Keyword {
    MinContent,
    MaxContent,
    FitContent,
    /// As large as the containing block, with its margins, where that is definite
    Stretch,
}

pub(super) fn keyword<L>(size: &SizeOf<L>) -> Option<Keyword> {
    match size {
        SizeOf::MinContent => Some(Keyword::MinContent),
        SizeOf::MaxContent => Some(Keyword::MaxContent),
        SizeOf::FitContent => Some(Keyword::FitContent),
        SizeOf::Stretch => Some(Keyword::Stretch),
        _ => None,
    }
}

/// The size, in terms of its `box-sizing`, a positioned box in `area` has that fills the room between its
/// insets with its margins
pub(super) fn room_between_insets(
    style: &super::taffy_style::LayoutStyle<'_>,
    candidate: &taffy::OofCandidate,
    area: taffy::OofPositioningArea,
) -> Size<f32> {
    let basis = Some(area.size.width);
    let inset = style.inset();
    let inset = taffy::Rect {
        left: inset.left.maybe_resolve(basis, resolve_calc_value),
        right: inset.right.maybe_resolve(basis, resolve_calc_value),
        top: inset
            .top
            .maybe_resolve(area.size.height, resolve_calc_value),
        bottom: inset
            .bottom
            .maybe_resolve(area.size.height, resolve_calc_value),
    };
    // Without an inset the room is from where the box would be in the flow
    let room = |size: f32, at: taffy::AxisStaticPosition, offset: f32, insets: [Option<f32>; 2]| {
        let [None, None] = insets else {
            return size - insets[0].unwrap_or(0.0) - insets[1].unwrap_or(0.0);
        };
        let (start, end) = (at.area.start - offset, at.area.end - offset);
        match at.align.keyword {
            taffy::AxisStaticEdge::Start => size - start,
            taffy::AxisStaticEdge::End => end,
            taffy::AxisStaticEdge::Center => {
                let center = (start + end) / 2.0;
                2.0 * center.min(size - center)
            }
        }
    };
    let at = candidate.static_position;
    let margin = style.margin().resolve_or_zero(basis, resolve_calc_value);
    let around = match style.box_sizing() {
        taffy::BoxSizing::ContentBox => {
            let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
            let border = style.border().resolve_or_zero(basis, resolve_calc_value);
            (padding + border + margin).sum_axes()
        }
        taffy::BoxSizing::BorderBox => margin.sum_axes(),
    };
    let width = room(
        area.size.width,
        at.x,
        area.offset.x,
        [inset.left, inset.right],
    );
    let height = room(
        area.size.height,
        at.y,
        area.offset.y,
        [inset.top, inset.bottom],
    );
    Size {
        width: (width - around.width).max(0.0),
        height: (height - around.height).max(0.0),
    }
}

fn is_block_container(node: &crate::Node) -> bool {
    matches!(
        node.taffy_display(),
        taffy::Display::Block | taffy::Display::FlowRoot
    ) && !node.flags.is_table_root()
}

/// The keywords of a box's limits, in the axes of the algorithm laying it out
#[derive(Clone, Copy)]
struct Keywords {
    min: Size<Option<Keyword>>,
    max: Size<Option<Keyword>>,
    ratio: Option<(Ratio, Place)>,
    /// That of the `width` of an item of a column, which Taffy takes for `auto` while it finds the height
    width: Option<Keyword>,
    /// Whether its `height` is `stretch` in a block container or a line. Taffy leaves that out for boxes in lines, for
    /// tables and replaced elements, and where it does not know what the height is of
    fills: bool,
    /// Whether it is a table that its container sizes
    table: bool,
    /// Whether it is a table with a width of its own that a block container is as wide as
    wide: bool,
}

impl Keywords {
    fn is_only_wide(&self) -> bool {
        let limits = [
            self.min.width,
            self.min.height,
            self.max.width,
            self.max.height,
            self.width,
        ];
        self.wide
            && limits.iter().all(Option::is_none)
            && self.ratio.is_none()
            && !self.fills
            && !self.table
    }
}

/// A box with limits, and those of its sizes that are of a `calc-size()`
struct Limited {
    child: crate::NodeId,
    keywords: Keywords,
    calc: Option<Box<super::calc_size::Measured>>,
}

/// The heights a table's style gives its grid
#[derive(Clone, Copy)]
struct Heights {
    size: taffy::Dimension,
    min: taffy::LengthPercentageAuto,
    max: taffy::LengthPercentageAuto,
    /// `flex-basis`, in a column
    basis: taffy::Dimension,
}

impl Heights {
    fn of(style: &super::taffy_style::LayoutStyle<'_>) -> Self {
        Self {
            size: style.size().height,
            min: style.min_size().height,
            max: style.max_size().height,
            basis: taffy::Dimension::auto(),
        }
    }

    /// Gives a table the heights of its grid and its captions, which its limits may have in them
    fn with_captions(
        self,
        limits: &mut ContentLimits,
        basis: Option<f32>,
        captions: f32,
        in_limits: f32,
    ) {
        let size = self.size.maybe_resolve(basis, resolve_calc_value);
        let min = self.min.maybe_resolve(basis, resolve_calc_value);
        let max = self.max.maybe_resolve(basis, resolve_calc_value);
        let flex = self.basis.maybe_resolve(basis, resolve_calc_value);
        limits.size.height = size.map(|height| height + captions);
        limits.basis = flex.map(|height| height + captions);
        limits.min.height = limits.min.height.or(min).map(|height| height + in_limits);
        limits.max.height = limits.max.height.or(max).map(|height| height + in_limits);
    }
}

/// What the contents of a box are measured in
#[derive(Clone, Copy)]
pub(super) struct Room {
    pub(super) child: NodeId,
    /// The width of the containing block's content box, when it is known
    pub(super) parent: Option<f32>,
    /// The same without the box's margins, or what its container is measured in
    pub(super) available: AvailableSpace,
}

/// What asks for the size of the contents of the box in `room` in one axis
pub(super) fn contents_in(
    room: Room,
    known: Size<Option<f32>>,
    available: Size<AvailableSpace>,
) -> LayoutInput {
    LayoutInput {
        run_mode: RunMode::ComputeSize,
        sizing_mode: SizingMode::ContentSize,
        axis: match known.width {
            Some(_) => RequestedAxis::Vertical,
            None => RequestedAxis::Horizontal,
        },
        known_dimensions: known,
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size {
            width: room.parent,
            height: None,
        },
        available_space: available,
        vertical_margins_are_collapsible: taffy::Line::FALSE,
    }
}

impl LayoutPassState<'_> {
    /// Measures the limits of `node_id`'s children, which it is about to lay out in `inputs`
    pub(crate) fn measure_content_limits(&mut self, node_id: NodeId, inputs: LayoutInput) {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return;
        }
        let measured = !self.content_limits.is_empty();
        let mut limited: Vec<Limited> = Vec::new();
        let mut unlimited: Vec<crate::NodeId> = Vec::new();
        let children = self.nodes[dom_node_id(node_id)].layout_children.borrow();
        for &child in children.as_deref().unwrap_or_default() {
            match self.limit_keywords(node_id, child) {
                Some(limits) => limited.push(limits),
                None if measured && self.content_limits.contains_key(&child) => {
                    unlimited.push(child);
                }
                None => {}
            }
        }
        drop(children);
        if inputs.known_dimensions.width.is_some() {
            let in_vain =
                |limits: &Limited| limits.keywords.is_only_wide() && limits.calc.is_none();
            unlimited.extend(
                limited
                    .extract_if(.., |limits| in_vain(limits))
                    .map(|l| l.child),
            );
        }
        for child in unlimited {
            self.doc.content_limits.remove(&child);
        }
        if limited.is_empty() {
            return;
        }
        let mut inner = self.inner_size(node_id, inputs);
        let node = &self.nodes[dom_node_id(node_id)];
        if let (true, Some(height)) = (
            super::is_no_containing_block(node),
            inputs.parent_size.height,
        ) && node
            .layout_parent
            .get()
            .is_some_and(|parent| is_block_container(&self.nodes[parent]))
        {
            inner.height = AvailableSpace::Definite(height);
        }
        // (its items are as wide as their contents then, not as the room there is)
        let of_items = self.finds_width_of_contents(node_id, inputs);
        let grid = self.nodes[dom_node_id(node_id)].taffy_display().is_grid();
        for limits in limited {
            let (child, mut keywords) = (limits.child, limits.keywords);
            let calc = limits.calc;
            let in_area = grid && !self.nodes[child].is_out_of_flow();
            let (min_of_area, max_of_area) = match in_area {
                true => self.limits_of_area(child, &mut keywords, inner),
                false => (Size::NONE, Size::NONE),
            };
            let filled = match keywords.fills {
                true => self.filled_height(node_id, child, inner, inputs),
                false => None,
            };
            // Its contents are measured without its ratio and limits
            let mut measured = ContentLimits {
                by_ratio: keywords.ratio.is_some(),
                ..ContentLimits::default()
            };
            if self.child_layout_style(&self.nodes[child]).is_replaced() {
                measured.size.height = filled;
                measured.size = self.layout_frame().logical_size(measured.size);
            }
            self.doc.content_limits.insert(child, measured);
            if grid {
                self.lend_before_steps(node_id, inputs, child);
            }
            let axis = inputs.axis;
            let limits = self.measure_limits_of(
                node_id,
                (child, calc),
                (keywords, filled),
                inner,
                axis,
                of_items,
            );
            let limits = ContentLimits {
                min_of_area,
                max_of_area,
                ..limits
            };
            self.doc.content_limits.insert(child, limits);
        }
    }

    /// Takes the limits of `stretch` of an item of a grid from its `keywords`: how much less than its
    /// area they are, which Taffy knows once the tracks are sized
    fn limits_of_area(
        &self,
        child: crate::NodeId,
        keywords: &mut Keywords,
        inner: Size<AvailableSpace>,
    ) -> (Size<Option<f32>>, Size<Option<f32>>) {
        let stretched = |keyword: &Option<Keyword>| *keyword == Some(Keyword::Stretch);
        let (min, max) = (
            keywords.min.map(|k| stretched(&k)),
            keywords.max.map(|k| stretched(&k)),
        );
        if ![min.width, min.height, max.width, max.height].contains(&true) {
            return (Size::NONE, Size::NONE);
        }
        let of_contents = |keyword: Option<Keyword>| keyword.filter(|k| *k != Keyword::Stretch);
        keywords.min = keywords.min.map(of_contents);
        keywords.max = keywords.max.map(of_contents);
        let basis = inner.width.into_option();
        let style = self.child_layout_style(&self.nodes[child]);
        let mut around = style
            .margin()
            .resolve_or_zero(basis, resolve_calc_value)
            .sum_axes();
        if style.box_sizing() == taffy::BoxSizing::ContentBox {
            let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
            let border = style.border().resolve_or_zero(basis, resolve_calc_value);
            around = around + (padding + border).sum_axes();
        }
        let less = |limit: Size<bool>| {
            let less = limit.zip_map(around, |limit, around| limit.then_some(around));
            self.layout_frame().logical_size(less)
        };
        (less(min), less(max))
    }

    /// The `height: stretch`, in terms of its `box-sizing`, of `child` in the block container `parent`, whose content
    /// box is `inner`. A margin that would collapse with that of `parent` takes no room (csswg-drafts#13260)
    fn filled_height(
        &self,
        parent: NodeId,
        child: crate::NodeId,
        inner: Size<AvailableSpace>,
        inputs: LayoutInput,
    ) -> Option<f32> {
        let height = inner.height.into_option()?;
        let basis = inner.width.into_option();
        let container = &self.nodes[dom_node_id(parent)];
        let style = self.child_layout_style(&self.nodes[child]);
        let margin = style.margin().resolve_or_zero(basis, resolve_calc_value);
        let around = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => {
                let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
                let border = style.border().resolve_or_zero(basis, resolve_calc_value);
                (padding + border).vertical_axis_sum()
            }
            taffy::BoxSizing::BorderBox => 0.0,
        };
        let floats = *style.style.groups.float() != acss::properties::keywords::Float::None;
        drop(style);
        let collapses = match floats
            || container.flags.is_inline_root()
            || super::is_no_containing_block(container)
        {
            true => taffy::Line::FALSE,
            false => {
                let style = self.get_core_container_style(parent);
                let overflow = style.overflow();
                let own = !style.is_block()
                    || overflow.x.is_scroll_container()
                    || overflow.y.is_scroll_container()
                    || taffy::BlockContainerStyle::align_content(&style).keyword
                        != taffy::AlignContentKeyword::Normal
                    || style.contain().establishes_independent_formatting_context()
                    || style.position().is_out_of_flow();
                let basis = inputs.parent_size.width;
                let edges = style.padding().resolve_or_zero(basis, resolve_calc_value)
                    + style.border().resolve_or_zero(basis, resolve_calc_value);
                let collapsible = inputs.vertical_margins_are_collapsible;
                taffy::Line {
                    start: collapsible.start && !own && edges.top == 0.0,
                    end: collapsible.end && !own && edges.bottom == 0.0,
                }
            }
        };
        let top = if collapses.start { 0.0 } else { margin.top };
        let bottom = if collapses.end { 0.0 } else { margin.bottom };
        Some((height - top - bottom - around).max(0.0))
    }

    /// The height of the border box of `table` where it is `stretch`, with the padding and border `edges`
    pub(super) fn filled_height_of_table(
        &self,
        table: crate::NodeId,
        style: &taffy::Style<String>,
        edges: f32,
    ) -> Option<f32> {
        if !style.size.height.is_stretch() {
            return None;
        }
        let size = self.content_limits.get(&table)?.size;
        let height = self.layout_frame().logical_size(size).height?;
        Some(match style.box_sizing {
            taffy::BoxSizing::ContentBox => height + edges,
            taffy::BoxSizing::BorderBox => height,
        })
    }

    fn limit_keywords(&self, parent: NodeId, child: crate::NodeId) -> Option<Limited> {
        let node = &self.nodes[child];
        if node.is_split_inline() {
            return None;
        }
        let ratio = self.ratio_of(parent, child);
        let groups = &self.doc.placed_style(node)?.groups;
        let min = Size {
            width: keyword(groups.min_width()),
            height: keyword(groups.min_height()),
        };
        let max = Size {
            width: keyword(groups.max_width()),
            height: keyword(groups.max_height()),
        };
        let any = [min.width, min.height, max.width, max.height];
        // Chrome's table cells take the keywords for none
        let any = any.iter().any(Option::is_some) && !node.is_table_cell();
        let table = node.flags.is_table_root()
            && !node.is_out_of_flow()
            && self.nodes[dom_node_id(parent)]
                .taffy_display()
                .holds_items()
            && !self.nodes[dom_node_id(parent)].flags.is_table_root()
            && self.is_parallel(child);
        let replaced = || {
            let element = node.data.downcast_element();
            element.is_some_and(super::replaced::is_replaced_element)
        };
        let width = keyword(groups.width())
            .filter(|keyword| *keyword != Keyword::Stretch)
            .filter(|_| ratio.is_none() && !table && self.is_parallel(child))
            .filter(|_| self.is_column(parent) && !node.is_out_of_flow() && !replaced());
        let calc = (!node.is_out_of_flow())
            .then(|| self.measured_calc_sizes(parent, child))
            .flatten();
        let sizes = self.layout_frame().logical_size(Size {
            width: keyword(groups.width()),
            height: keyword(groups.height()),
        });
        let fills = sizes.height == Some(Keyword::Stretch)
            && !node.is_out_of_flow()
            && !node.is_table_cell()
            && is_block_container(&self.nodes[dom_node_id(parent)]);
        let wide = node.flags.is_table_root()
            && !node.is_out_of_flow()
            && !matches!(groups.width(), SizeOf::Auto)
            && is_block_container(&self.nodes[dom_node_id(parent)])
            && self.is_parallel(child);
        let is_sized = ratio.is_some() || width.is_some() || calc.is_some() || fills || wide;
        (any || table || is_sized).then(|| Limited {
            child,
            keywords: Keywords {
                min: self.layout_frame().logical_size(min),
                max: self.layout_frame().logical_size(max),
                ratio,
                width,
                fills,
                table,
                wide,
            },
            calc,
        })
    }

    pub(super) fn layout_frame(&self) -> acss_taffy::Frame {
        #[cfg(feature = "writing-mode")]
        {
            self.layout_wm
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            acss_taffy::Frame::default()
        }
    }

    /// The flex container `node_id` and the width of its content box, unless its width is of its contents
    pub(super) fn room_of_flex(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> Option<(crate::NodeId, f32)> {
        if self.finds_width_of_contents(node_id, inputs) {
            return None;
        }
        let width = self.inner_size(node_id, inputs).width.into_option()?;
        let measured = inputs.run_mode == RunMode::ComputeSize
            && inputs.axis == RequestedAxis::Horizontal
            && inputs.known_dimensions.width.is_none();
        (!measured).then_some((dom_node_id(node_id), width))
    }

    /// The width of the flex container around `node_id` that percentages in its padding are of while its
    /// contents are measured, which Taffy leaves out for the main axis
    pub(super) fn with_width_of_flex(&self, node_id: NodeId, inputs: LayoutInput) -> LayoutInput {
        let measured = inputs.run_mode == RunMode::ComputeSize
            && inputs.sizing_mode == SizingMode::ContentSize
            && inputs.parent_size.width.is_none();
        let Some((parent, width)) = self.flex_room.filter(|_| measured) else {
            return inputs;
        };
        let mut inputs = inputs;
        if self.nodes[dom_node_id(node_id)].layout_parent.get() == Some(parent) {
            inputs.parent_size.width = Some(width);
        }
        inputs
    }

    /// The content box of `node_id`, laid out in `inputs`; its height only where it is definite
    pub(super) fn inner_size(&self, node_id: NodeId, inputs: LayoutInput) -> Size<AvailableSpace> {
        let style = self.get_core_container_style(node_id);
        let parent = inputs.parent_size;
        let padding = style
            .padding()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let around = (padding + border).sum_axes();
        let adjustment = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => around,
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let styled = match inputs.sizing_mode {
            SizingMode::InherentSize => style
                .size()
                .maybe_resolve(parent, resolve_calc_value)
                .maybe_add(adjustment),
            SizingMode::ContentSize => Size::NONE,
        };
        let known = inputs.known_dimensions;
        let height = known
            .height
            .filter(|_| inputs.known_dimensions_are_definite.height);
        let of_content =
            |size: f32, around: f32| AvailableSpace::Definite((size - around).max(0.0));
        Size {
            width: match (known.width.or(styled.width), inputs.available_space.width) {
                (Some(width), _) | (None, AvailableSpace::Definite(width)) => {
                    of_content(width, around.width)
                }
                (None, measured) => measured,
            },
            height: match height.or(styled.height) {
                Some(height) => of_content(height, around.height),
                None => AvailableSpace::MaxContent,
            },
        }
    }

    fn measure_limits_of(
        &mut self,
        parent: NodeId,
        (child, calc): (crate::NodeId, Option<Box<super::calc_size::Measured>>),
        (keywords, filled): (Keywords, Option<f32>),
        inner: Size<AvailableSpace>,
        axis: RequestedAxis,
        of_items: bool,
    ) -> ContentLimits {
        let basis = inner.width.into_option().filter(|_| !of_items);
        let style = self.child_layout_style(&self.nodes[child]);
        let margin = style.margin().resolve_or_zero(basis, resolve_calc_value);
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        let around = (padding + border).sum_axes();
        let adjustment = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => around,
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let styled = style.size().width;
        let given = styled.maybe_resolve(basis, resolve_calc_value);
        let min = style.min_size().width;
        let min = min.maybe_resolve(basis, resolve_calc_value);
        let max = style.max_size().width;
        let max = max.maybe_resolve(basis, resolve_calc_value);
        let stretched = styled.is_auto() && !of_items && self.stretches(parent, &style);
        let replaced = style.is_replaced();
        let mut heights = Heights::of(&style);
        let column = self.is_column(parent);
        if column {
            heights.basis = taffy::FlexboxItemStyle::flex_basis(&style);
        }
        drop(style);
        let room = Room {
            child: taffy_node_id(child),
            parent: basis,
            available: match inner.width {
                AvailableSpace::Definite(width) => {
                    let width = width - margin.horizontal_axis_sum();
                    AvailableSpace::Definite(width.max(0.0))
                }
                of_contents => of_contents,
            },
        };

        let mut width_of = |keyword: Option<Keyword>| {
            let width = match (keyword?, room.available) {
                (Keyword::Stretch, AvailableSpace::Definite(width)) => width,
                (Keyword::Stretch, _) => return None,
                (keyword, _) => self.content_width(room, keyword),
            };
            Some((width - adjustment.width).max(0.0))
        };
        let width_of_box = width_of(keywords.width);
        let mut min_width = width_of(keywords.min.width);
        let max_width = match keywords.max.width == keywords.min.width {
            true => min_width,
            false => width_of(keywords.max.width),
        };
        // The content of a replaced element with no more than a ratio has no width to keep to
        let max_width = max_width.filter(|width| !replaced || *width > 0.0);
        if keywords.table || keywords.wide {
            let least = self.content_width(room, Keyword::MinContent) - adjustment.width;
            min_width = Some(least.max(min_width.or(min).unwrap_or(0.0)));
        }

        let stretched_height = inner
            .height
            .into_option()
            .map(|height| (height - margin.vertical_axis_sum() - adjustment.height).max(0.0));
        let of_contents = |keyword: Option<Keyword>| keyword.is_some_and(|k| k != Keyword::Stretch);
        let of_height = of_contents(keywords.min.height) || of_contents(keywords.max.height);
        // The width the box is going to have
        let used_width = |state: &mut Self| {
            let width = match (given, room.available) {
                (Some(width), _) => width + adjustment.width,
                (None, AvailableSpace::Definite(width)) if stretched => width,
                _ => state.content_width(room, Keyword::FitContent),
            };
            let limit = |limit: Option<f32>| limit.map(|width| width + adjustment.width);
            width
                .maybe_clamp(limit(min_width.or(min)), limit(max_width.or(max)))
                .max(around.width)
        };
        let of_table = (keywords.table && axis != RequestedAxis::Horizontal).then(|| {
            let width = used_width(self);
            self.heights_of_table(child, room, width)
        });
        // The height of the contents in that width
        let height = (of_height && (axis != RequestedAxis::Horizontal || replaced)).then(|| {
            if replaced && !stretched {
                let height = self.natural_height(room);
                return (height - adjustment.height).max(0.0);
            }
            let width = used_width(self);
            let known = Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::MaxContent,
            };
            let given = Size {
                width: Some(width),
                height: None,
            };
            let height = self.content_size(room, given, known).height;
            (height - adjustment.height).max(0.0)
        });

        let height_of = |keyword: Option<Keyword>| match keyword? {
            Keyword::Stretch => stretched_height,
            _ => height,
        };

        // (a minimum of an unknown size is none, also of a flex item)
        let nothing = |keyword| (keyword == Some(Keyword::Stretch)).then_some(0.0);
        let mut limits = ContentLimits {
            min: Size {
                width: min_width.or(nothing(keywords.min.width)),
                height: height_of(keywords.min.height).or(nothing(keywords.min.height)),
            },
            max: Size {
                width: max_width,
                height: height_of(keywords.max.height),
            },
            size: Size {
                width: width_of_box,
                height: filled,
            },
            ..ContentLimits::default()
        };
        if let Some((height, captions)) = of_table {
            // Chrome's column takes the limits for those of the whole table
            let in_limits = if column { 0.0 } else { captions };
            let basis = inner.height.into_option();
            heights.with_captions(&mut limits, basis, captions, in_limits);
            let least = height - adjustment.height;
            limits.min.height = Some(least.max(limits.min.height.unwrap_or(0.0)));
        }
        if let Some(calc) = &calc {
            self.measure_calc_sizes(parent, room, inner, calc, &mut limits);
        }
        if let Some((ratio, place)) = keywords.ratio {
            self.size_by_ratio(parent, room, inner, ratio, place, &mut limits);
        }
        if let Some(calc) = &calc {
            self.measure_basis_of_calc(parent, room, inner, calc, &mut limits);
        }
        let frame = self.layout_frame();
        ContentLimits {
            min: frame.logical_size(limits.min),
            max: frame.logical_size(limits.max),
            size: frame.logical_size(limits.size),
            found: frame.logical_size(limits.found),
            ..limits
        }
    }

    /// The heights of the table `child`, `width` wide: of its contents, and of the captions in it
    fn heights_of_table(&mut self, child: crate::NodeId, room: Room, width: f32) -> (f32, f32) {
        let data = self.nodes[child].element_data().map(|e| &e.special_data);
        let Some(crate::node::SpecialElementData::TableRoot(table)) = data else {
            return (0.0, 0.0);
        };
        let table = std::sync::Arc::clone(table);
        let captions = self.heights_of_captions(&table, width).sum();
        let known = Size {
            width: Some(width),
            height: None,
        };
        let available = Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::MaxContent,
        };
        (self.content_size(room, known, available).height, captions)
    }

    /// Sizes, before Taffy places them, the positioned boxes of `output` that the box `node_id`
    /// contains (as `claims` say) in `area`, where Taffy leaves that to its host.
    pub(super) fn size_positioned_boxes(
        &mut self,
        node_id: NodeId,
        output: &taffy::LayoutOutput,
        area: taffy::OofPositioningArea,
        claims: taffy::ContainingBlockClaims,
    ) {
        if output.oof_candidates.is_empty() {
            return;
        }
        self.stretch_positioned_limits(output, area, claims);
        self.limit_positioned_by_calc(output, area, claims);
        self.size_positioned_by_ratio(node_id, output, area, claims);
        self.measure_positioned_tables(output, area, claims);
        self.size_positioned_by_calc(output, area, claims);
    }

    /// The sizes and the limits of `stretch` of positioned boxes, which are as large as the room between their insets
    /// (css-position-3 §4.1)
    fn stretch_positioned_limits(
        &mut self,
        output: &taffy::LayoutOutput,
        area: taffy::OofPositioningArea,
        claims: taffy::ContainingBlockClaims,
    ) {
        for candidate in output.oof_candidates.as_slice() {
            let child = dom_node_id(candidate.node);
            let node = &self.nodes[child];
            let Some(placed) = self.doc.placed_style(node) else {
                continue;
            };
            let stretched = |size: Size<Option<Keyword>>| {
                size.map(|keyword| (keyword == Some(Keyword::Stretch)).then_some(()))
            };
            let frame = self.layout_frame();
            let min = frame.logical_size(stretched(Size {
                width: keyword(placed.groups.min_width()),
                height: keyword(placed.groups.min_height()),
            }));
            let max = frame.logical_size(stretched(Size {
                width: keyword(placed.groups.max_width()),
                height: keyword(placed.groups.max_height()),
            }));
            let size = frame.logical_size(stretched(Size {
                width: keyword(placed.groups.width()),
                height: keyword(placed.groups.height()),
            }));
            let any = [min, max, size].map(|of| of.width.or(of.height));
            if any == [None; 3] {
                continue;
            }
            let style = self.child_layout_style(node);
            let claimed = match style.position() {
                taffy::Position::Fixed => claims.fixed,
                _ => claims.absolute,
            };
            if !claimed {
                continue;
            }
            let room = room_between_insets(&style, candidate, area);
            drop(style);
            let given = |to: Option<()>, room: f32| to.map(|()| room);
            let limits = self.doc.content_limits.entry(child).or_default();
            let of = |limit: Size<Option<()>>, before: Size<Option<f32>>| {
                let before = frame.logical_size(before);
                frame.logical_size(Size {
                    width: given(limit.width, room.width).or(before.width),
                    height: given(limit.height, room.height).or(before.height),
                })
            };
            (limits.min, limits.max) = (of(min, limits.min), of(max, limits.max));
            limits.size = of(size, Size::NONE);
        }
    }

    /// The viewport, in the border box of the page's root `node_id`, which is `size` large
    fn viewport_area(&self, node_id: NodeId, size: Size<f32>) -> taffy::OofPositioningArea {
        let (width, height) = self.page_size();
        let page = self.layout_frame().logical_size(Size { width, height });
        let style = self.get_core_container_style(node_id);
        let margin = style.margin();
        let margin = margin.resolve_or_zero(Some(page.width), resolve_calc_value);
        let left = match style.direction().is_rtl() {
            true => page.width - size.width - margin.right,
            false => margin.left,
        };
        taffy::OofPositioningArea {
            size: page,
            offset: taffy::Point {
                x: -left,
                y: -margin.top,
            },
        }
    }

    /// The boxes of the top layer, which are among the children of the page's root `node_id`, would
    /// be at the start of the viewport were they not positioned (css-position-4 §3.1)
    pub(super) fn place_top_layer(&self, node_id: NodeId, output: &mut taffy::LayoutOutput) {
        if !self.holds_top_layer(dom_node_id(node_id)) {
            return;
        }
        let area = self.viewport_area(node_id, output.size);
        let is_rtl = self.get_core_container_style(node_id).direction().is_rtl();
        let at = |start: f32, size: f32, is_rtl: bool| {
            let line = taffy::Line {
                start,
                end: start + size,
            };
            taffy::AxisStaticPosition::from_alignment(taffy::AlignItems::START, line, is_rtl)
        };
        for candidate in output.oof_candidates.as_mut_slice() {
            if self.nodes[dom_node_id(candidate.node)].is_in_top_layer() {
                candidate.static_position = taffy::Point {
                    x: at(area.offset.x, area.size.width, is_rtl),
                    y: at(area.offset.y, area.size.height, false),
                };
            }
        }
    }

    /// The same of the boxes that nothing in the page contains, left at its root `node_id`: Taffy
    /// places them in the viewport (`compute_root_layout`).
    pub(super) fn size_boxes_of_the_viewport(
        &mut self,
        node_id: NodeId,
        output: &taffy::LayoutOutput,
    ) {
        let area = self.viewport_area(node_id, output.size);
        let claims = taffy::ContainingBlockClaims::ALL;
        let candidates = output.oof_candidates.as_slice();
        self.note_anchored_boxes([dom_node_id(node_id); 2], candidates, area, claims);
        self.size_positioned_boxes(node_id, output, area, claims);
    }

    /// The limits of the positioned tables that `node_id`, laid out as `output`, is the containing
    /// block of
    fn measure_positioned_tables(
        &mut self,
        output: &taffy::LayoutOutput,
        area: taffy::OofPositioningArea,
        claims: taffy::ContainingBlockClaims,
    ) {
        let candidates = output.oof_candidates.as_slice();
        if candidates.is_empty() {
            return;
        }
        for candidate in candidates {
            let child = dom_node_id(candidate.node);
            let node = &self.nodes[child];
            if !node.flags.is_table_root() {
                continue;
            }
            let style = self.child_layout_style(node);
            let claimed = match style.position() {
                taffy::Position::Fixed => claims.fixed,
                _ => claims.absolute,
            };
            if !claimed || !self.is_parallel(child) {
                continue;
            }
            let basis = Some(area.size.width);
            let heights = Heights::of(&style);
            let margin = style.margin().resolve_or_zero(basis, resolve_calc_value);
            let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
            let border = style.border().resolve_or_zero(basis, resolve_calc_value);
            let adjustment = match style.box_sizing() {
                taffy::BoxSizing::ContentBox => (padding + border).sum_axes(),
                taffy::BoxSizing::BorderBox => Size::ZERO,
            };
            let min = style.min_size().width;
            let min = min.maybe_resolve(basis, resolve_calc_value);
            drop(style);
            let width = (area.size.width - margin.horizontal_axis_sum()).max(0.0);
            let room = Room {
                child: candidate.node,
                parent: basis,
                available: AvailableSpace::Definite(width),
            };
            // Not those of its last place
            let limits = self.doc.content_limits.entry(child).or_default();
            (limits.size, limits.min, limits.max) = (Size::NONE, Size::NONE, Size::NONE);
            let least = self.content_width(room, Keyword::MinContent) - adjustment.width;
            let inputs = LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Horizontal,
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: Size {
                    width: room.parent,
                    height: None,
                },
                available_space: Size {
                    width: room.available,
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: taffy::Line::FALSE,
            };
            let width = self.compute_child_layout(room.child, inputs).size.width;
            let (height, captions) = self.heights_of_table(child, room, width);
            let mut of_table = ContentLimits::default();
            of_table.min.width = Some(least.max(min.unwrap_or(0.0)));
            let area_height = Some(area.size.height);
            heights.with_captions(&mut of_table, area_height, captions, captions);
            let least = height - adjustment.height;
            of_table.min.height = Some(least.max(of_table.min.height.unwrap_or(0.0)));

            let frame = self.layout_frame();
            let limits = self.doc.content_limits.entry(child).or_default();
            limits.size = frame.logical_size(of_table.size);
            limits.min = frame.logical_size(of_table.min);
            limits.max = frame.logical_size(of_table.max);
        }
    }

    pub(super) fn is_column(&self, node_id: NodeId) -> bool {
        let node = &self.nodes[dom_node_id(node_id)];
        node.taffy_display() == taffy::Display::Flex
            && matches!(
                self.get_core_container_style(node_id).flex_direction(),
                taffy::FlexDirection::Column | taffy::FlexDirection::ColumnReverse
            )
    }

    /// Whether a child of `parent` with an `auto` width is as wide as there is room for
    pub(super) fn stretches(
        &self,
        parent: NodeId,
        child: &super::taffy_style::LayoutStyle<'_>,
    ) -> bool {
        let node = &self.nodes[dom_node_id(parent)];
        if node.flags.is_inline_root()
            || child.position() == taffy::Position::Absolute
            || *child.style.groups.float() != acss::properties::keywords::Float::None
        {
            return false;
        }
        match node.taffy_display() {
            taffy::Display::Flex => {
                let style = self.get_core_container_style(parent);
                let align = taffy::FlexboxItemStyle::align_self(child);
                let align = align.unwrap_or(style.align_items());
                let column = matches!(
                    style.flex_direction(),
                    taffy::FlexDirection::Column | taffy::FlexDirection::ColumnReverse
                );
                let margin = child.margin();
                column
                    && !margin.left.is_auto()
                    && !margin.right.is_auto()
                    && matches!(
                        align,
                        taffy::AlignItems::NORMAL | taffy::AlignItems::STRETCH
                    )
            }
            _ => !child.is_replaced(),
        }
    }

    /// The least width of the contents of a control whose `width` has a percentage in it, if `inputs` ask
    /// for that: the percentage is of nothing, as for a picture (css-sizing-3 §5.2.2). In Chrome
    /// these are the text fields, the lists, the sliders and the file fields
    pub(super) fn least_width_of_control(
        &self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> Option<f32> {
        if inputs.run_mode != RunMode::ComputeSize
            || inputs.axis != RequestedAxis::Horizontal
            || inputs.known_dimensions.width.is_some()
            || inputs.available_space.width != AvailableSpace::MinContent
        {
            return None;
        }
        let node = &self.nodes[dom_node_id(node_id)];
        let element = node.data.downcast_element()?;
        let shrinks = match element.name.local {
            local_name!("select") | local_name!("textarea") => true,
            local_name!("input") => {
                let of_type = element.attr(local_name!("type"));
                let also = |of_type: &str| {
                    of_type.eq_ignore_ascii_case("range") || of_type.eq_ignore_ascii_case("file")
                };
                super::construct::is_text_field_type(of_type) || of_type.is_some_and(also)
            }
            _ => false,
        };
        if !shrinks {
            return None;
        }
        let style = self.get_core_container_style(node_id);
        let width = style.size().width;
        let has_percentage = !width.is_auto()
            && !width.is_sizing_keyword()
            && width.maybe_resolve(None, resolve_calc_value).is_none();
        if !has_percentage {
            return None;
        }
        let padding = (style.padding()).resolve_or_zero(None, resolve_calc_value);
        let border = (style.border()).resolve_or_zero(None, resolve_calc_value);
        let around = (padding + border).horizontal_axis_sum();
        let adjustment = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => around,
            taffy::BoxSizing::BorderBox => 0.0,
        };
        let resolved = |size: Option<f32>| size.map(|size| size + adjustment);
        let width = resolved(width.maybe_resolve(Some(0.0), resolve_calc_value))?;
        let limits = match inputs.sizing_mode {
            SizingMode::InherentSize => (
                resolved((style.min_size().width).maybe_resolve(None, resolve_calc_value)),
                resolved((style.max_size().width).maybe_resolve(None, resolve_calc_value)),
            ),
            SizingMode::ContentSize => (None, None),
        };
        Some(width.maybe_clamp(limits.0, limits.1).max(around))
    }

    /// The margin of the last block in the block `node_id` is no margin of its own where `max-height` makes
    /// it less high than what is in it, as in Chrome
    pub(super) fn keep_margin_of_cut_off(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        let child = dom_node_id(node_id);
        if output.bottom_margin == taffy::CollapsibleMarginSet::ZERO
            || inputs.known_dimensions.height.is_some()
            || inputs.run_mode == RunMode::PerformHiddenLayout
            || self.measuring_contents == Some(child)
            || self.nodes[child].flags.is_inline_root()
            || self.nodes[child].taffy_display() != taffy::Display::Block
        {
            return;
        }
        let style = self.child_layout_style(&self.nodes[child]);
        let max = style.max_size().height;
        let max = max.maybe_resolve(inputs.parent_size.height, resolve_calc_value);
        drop(style);
        if max.is_none_or(|max| max > output.size.height) {
            return;
        }
        let room = Room {
            child: node_id,
            parent: inputs.parent_size.width,
            available: inputs.available_space.width,
        };
        if self.height_between_margins(room, output.size.width) > output.size.height {
            output.bottom_margin = taffy::CollapsibleMarginSet::ZERO;
        }
    }

    /// The height of the border box of a replaced element in the width of its style, or else its own
    pub(super) fn natural_height(&mut self, room: Room) -> f32 {
        let inputs = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            axis: RequestedAxis::Vertical,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size {
                width: room.parent,
                height: None,
            },
            available_space: Size {
                width: room.available,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        self.measure_contents(room.child, inputs).height
    }

    /// The width of the border box around the contents alone
    pub(super) fn content_width(&mut self, room: Room, keyword: Keyword) -> f32 {
        let mut content = |available| {
            let available = Size {
                width: available,
                height: AvailableSpace::MaxContent,
            };
            self.content_size(room, Size::NONE, available).width
        };
        match (keyword, room.available) {
            (Keyword::MinContent, _) => content(AvailableSpace::MinContent),
            (Keyword::MaxContent, _) => content(AvailableSpace::MaxContent),
            (Keyword::FitContent, AvailableSpace::Definite(available)) => {
                let most = content(AvailableSpace::MaxContent);
                match most <= available {
                    true => most,
                    false => available.max(content(AvailableSpace::MinContent)),
                }
            }
            (Keyword::FitContent | Keyword::Stretch, available) => content(available),
        }
    }

    /// The border box around the contents alone, in one axis: the height for a `known` width, or the
    /// width, for a `known` height if any
    pub(super) fn content_size(
        &mut self,
        room: Room,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
    ) -> Size<f32> {
        self.measure_contents(room.child, contents_in(room, known, available))
    }

    pub(super) fn measure_contents(&mut self, node_id: NodeId, inputs: LayoutInput) -> Size<f32> {
        let child = dom_node_id(node_id);
        let cache = self.nodes[child].layout_data_mut().content_cache.as_ref();
        if let Some(output) = cache.and_then(|cache| cache.get(&inputs)) {
            return output.size;
        }
        let outer = self.measuring_contents.replace(child);
        let output = self.compute_child_layout_internal(node_id, inputs, None);
        self.measuring_contents = outer;
        let size = output.size;
        let data = self.nodes[child].layout_data_mut();
        let cache = data.content_cache.get_or_insert_default();
        cache.store(&inputs, output);
        size
    }
}

#[cfg(test)]
mod tests;
