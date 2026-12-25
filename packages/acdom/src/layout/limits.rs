//! acrender: `min-width`, `max-width`, `min-height` and `max-height` of `min-content`, `max-content`
//! and `fit-content` (css-sizing-3 §3.2), and of `stretch` (css-sizing-4 §3). Taffy takes them for `width` and `height` only, so a box
//! measures the contents of its children that have such a limit before it lays them out, and
//! their styles give Taffy the lengths.
use acss::values::length::SizeOf;
use acss_taffy::ContentLimits;
use taffy::{
    AvailableSpace, CoreStyle as _, FlexboxContainerStyle as _, LayoutInput,
    LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _, NodeId, RequestedAxis,
    ResolveOrZero as _, RunMode, Size, SizingMode,
};

use super::ratio::{Place, Ratio};
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};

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

/// The keywords of a box's limits, in the axes of the algorithm laying it out
#[derive(Clone, Copy)]
struct Keywords {
    min: Size<Option<Keyword>>,
    max: Size<Option<Keyword>>,
    ratio: Option<(Ratio, Place)>,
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

impl LayoutPassState<'_> {
    /// Measures the limits of `node_id`'s children, which it is about to lay out in `inputs`
    pub(crate) fn measure_content_limits(&mut self, node_id: NodeId, inputs: LayoutInput) {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return;
        }
        let measured = !self.content_limits.is_empty();
        let mut limited: Vec<(crate::NodeId, Keywords)> = Vec::new();
        let mut unlimited: Vec<crate::NodeId> = Vec::new();
        let children = self.nodes[dom_node_id(node_id)].layout_children.borrow();
        for &child in children.as_deref().unwrap_or_default() {
            match self.limit_keywords(node_id, child) {
                Some(keywords) => limited.push((child, keywords)),
                None if measured && self.content_limits.contains_key(&child) => {
                    unlimited.push(child);
                }
                None => {}
            }
        }
        drop(children);
        for child in unlimited {
            self.doc.content_limits.remove(&child);
        }
        if limited.is_empty() {
            return;
        }
        let inner = self.inner_size(node_id, inputs);
        let grid = self.nodes[dom_node_id(node_id)].taffy_display() == taffy::Display::Grid;
        for (child, mut keywords) in limited {
            if grid {
                // The tracks are as large as their items, which are not limited by them
                let limits = |keyword: &Keyword| *keyword != Keyword::Stretch;
                keywords.max = keywords.max.map(|keyword| keyword.filter(limits));
            }
            // Its contents are measured without its ratio and limits
            let measured = ContentLimits {
                by_ratio: keywords.ratio.is_some(),
                ..ContentLimits::default()
            };
            self.doc.content_limits.insert(child, measured);
            let limits = self.measure_limits_of(node_id, child, keywords, inner, inputs.axis);
            self.doc.content_limits.insert(child, limits);
        }
    }

    fn limit_keywords(&self, parent: NodeId, child: crate::NodeId) -> Option<Keywords> {
        let node = &self.nodes[child];
        let ratio = self.ratio_of(parent, child);
        let groups = &node.style()?.groups;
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
        (any || ratio.is_some()).then(|| Keywords {
            min: self.layout_frame().logical_size(min),
            max: self.layout_frame().logical_size(max),
            ratio,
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
        let width = self.inner_size(node_id, inputs).width.into_option()?;
        let measured = inputs.run_mode == RunMode::ComputeSize
            && inputs.axis == RequestedAxis::Horizontal
            && inputs.known_dimensions.width.is_none();
        (!measured).then_some((dom_node_id(node_id), width))
    }

    /// The content box of `node_id`, laid out in `inputs`; its height only where it is definite
    fn inner_size(&self, node_id: NodeId, inputs: LayoutInput) -> Size<AvailableSpace> {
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
        child: crate::NodeId,
        keywords: Keywords,
        inner: Size<AvailableSpace>,
        axis: RequestedAxis,
    ) -> ContentLimits {
        let basis = inner.width.into_option();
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
        let stretched = styled.is_auto() && self.stretches(parent, &style);
        let replaced = style.is_replaced();
        drop(style);
        let room = Room {
            child: taffy_node_id(child),
            parent: basis,
            available: match basis {
                Some(width) => {
                    let width = width - margin.horizontal_axis_sum();
                    AvailableSpace::Definite(width.max(0.0))
                }
                None => inner.width,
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
        let min_width = width_of(keywords.min.width);
        let max_width = match keywords.max.width == keywords.min.width {
            true => min_width,
            false => width_of(keywords.max.width),
        };
        // The content of a replaced element with no more than a ratio has no width to keep to
        let max_width = max_width.filter(|width| !replaced || *width > 0.0);

        let stretched_height = inner
            .height
            .into_option()
            .map(|height| (height - margin.vertical_axis_sum() - adjustment.height).max(0.0));
        let of_contents = |keyword: Option<Keyword>| keyword.is_some_and(|k| k != Keyword::Stretch);
        let of_height = of_contents(keywords.min.height) || of_contents(keywords.max.height);
        // The height of the contents in the width the box is going to have
        let height = (of_height && (axis != RequestedAxis::Horizontal || replaced)).then(|| {
            if replaced && !stretched {
                let height = self.natural_height(room);
                return (height - adjustment.height).max(0.0);
            }
            let width = match (given, room.available) {
                (Some(width), _) => width + adjustment.width,
                (None, AvailableSpace::Definite(width)) if stretched => width,
                _ => self.content_width(room, Keyword::FitContent),
            };
            let limit = |limit: Option<f32>| limit.map(|width| width + adjustment.width);
            let width = width
                .maybe_clamp(limit(min_width.or(min)), limit(max_width.or(max)))
                .max(around.width);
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

        let mut limits = ContentLimits {
            min: Size {
                width: min_width,
                height: height_of(keywords.min.height),
            },
            max: Size {
                width: max_width,
                height: height_of(keywords.max.height),
            },
            ..ContentLimits::default()
        };
        if let Some((ratio, place)) = keywords.ratio {
            self.size_by_ratio(parent, room, inner, ratio, place, &mut limits);
        }
        let frame = self.layout_frame();
        ContentLimits {
            min: frame.logical_size(limits.min),
            max: frame.logical_size(limits.max),
            size: frame.logical_size(limits.size),
            ..limits
        }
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

    /// The height of the border box of a replaced element in the width of its style, or else its own
    fn natural_height(&mut self, room: Room) -> f32 {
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
        let inputs = LayoutInput {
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
        };
        self.measure_contents(room.child, inputs)
    }

    fn measure_contents(&mut self, node_id: NodeId, inputs: LayoutInput) -> Size<f32> {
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
