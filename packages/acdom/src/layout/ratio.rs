//! acrender: `aspect-ratio` (css-sizing-4 §5.1) of boxes with contents. Taffy takes the ratio for that
//! of `width` and `height` whatever `box-sizing` and `auto` say, does not grow a box with contents
//! larger than the ratio makes it, and gives a limit on one side to the other even where that one
//! is given. These boxes are sized here: their parent (or their containing block, for positioned
//! ones) finds what the ratio makes of the sides it can know before it lays them out
//! (`size_by_ratio`, `size_positioned_by_ratio`), a box finds its height in the width it
//! gets (`inputs_by_ratio`), and Taffy sees lengths and no ratio. Replaced elements
//! find both sides themselves (`layout::replaced`), as tables in the flow do (`layout::columns`, `layout::table`), and grid items whose sides are of their grid area
//! are left to Taffy.
use crate::layout::display::LaysOut as _;
use acss_taffy::ContentLimits;
use taffy::{
    AvailableSpace, CoreStyle as _, FlexboxContainerStyle as _, FlexboxItemStyle, LayoutInput,
    LayoutOutput, LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _, NodeId, OofItemStyle,
    RequestedAxis, ResolveOrZero as _, RunMode, Size, SizingMode,
};

use super::display::DisplayInside;
use super::limits::{Keyword, Room, keyword};
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};
use crate::node::SpecialElementData;

/// What lays a box with a ratio out
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Place {
    /// A block container or a line
    Flow,
    /// A flex container whose main axis is the width
    Row,
    /// A flex container whose main axis is the height
    Column,
    Grid,
}

/// What the style of a box with a ratio says of its size, in terms of its border box
#[derive(Clone, Copy)]
struct Styled {
    ratio: Ratio,
    around: Size<f32>,
    adjustment: Size<f32>,
    size: Size<Option<f32>>,
    /// Whether `width` and `height` are `auto`
    auto: Size<bool>,
    /// Whether `width` and `height` are `auto` or of the contents: the contents of a box with
    /// a ratio are as wide as its height makes it
    of_contents: Size<bool>,
    /// Whether `width` and `height` are `stretch`
    fills: Size<bool>,
    min: Size<Option<f32>>,
    max: Size<Option<f32>>,
    /// Whether the box is at least as large as its contents where the ratio gives its size
    grows: Size<bool>,
    /// Whether `height` or a limit on it is a percentage of a height that is not known
    unknown: bool,
}

impl Styled {
    fn width_of(&self, height: f32) -> f32 {
        self.ratio.width_of(self.clamp_height(height), self.around)
    }

    fn height_of(&self, width: f32) -> f32 {
        self.ratio.height_of(width, self.around)
    }

    fn clamp_width(&self, width: f32) -> f32 {
        width
            .maybe_clamp(self.min.width, self.max.width)
            .max(self.around.width)
    }

    fn clamp_height(&self, height: f32) -> f32 {
        height
            .maybe_clamp(self.min.height, self.max.height)
            .max(self.around.height)
    }

    /// Takes the limits on the height for limits on the width (css-sizing-4 §5.1.2).
    /// `max_of_contents`: the maximum is a size of the contents, which these limits make larger
    fn transfer_limits(&mut self, max_of_contents: bool) {
        let of = |height: f32| self.ratio.width_of(height, self.around);
        let (min, mut max) = (self.min.width, self.max.width);
        if let (true, Some(least)) = (max_of_contents, self.min.height.map(of)) {
            max = max.map(|max| max.max(least));
        }
        let least = self.min.height.map(of);
        let least = least.map(|width| width.min(max.unwrap_or(f32::INFINITY)));
        let floor = min.unwrap_or(0.0).max(least.unwrap_or(0.0));
        let most = self.max.height.map(of).map(|width| width.max(floor));
        self.min.width = min.into_iter().chain(least).reduce(f32::max);
        self.max.width = match (max, most) {
            (Some(max), Some(most)) => Some(max.min(most)),
            (max, most) => max.or(most),
        };
    }

    /// A width of the border box in terms of the box's `box-sizing`
    fn width_in_style(&self, width: f32) -> f32 {
        (width - self.adjustment.width).max(0.0)
    }

    /// A height of the border box in terms of the box's `box-sizing`
    fn height_in_style(&self, height: f32) -> f32 {
        (height - self.adjustment.height).max(0.0)
    }
}

/// The preferred aspect ratio of a box, in the axes of the algorithm laying it out
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ratio {
    ratio: f32,
    /// Whether it is that of the content box
    of_content: bool,
}

impl Ratio {
    pub(super) fn of_content(ratio: f32) -> Self {
        Self {
            ratio,
            of_content: true,
        }
    }

    /// The width of the border box that is `height` high
    pub(super) fn width_of(self, height: f32, around: Size<f32>) -> f32 {
        acss_taffy::in_layout_units(match self.of_content {
            true => (height - around.height).max(0.0) * self.ratio + around.width,
            false => (height * self.ratio).max(around.width),
        })
    }

    /// The height of the border box that is `width` wide
    pub(super) fn height_of(self, width: f32, around: Size<f32>) -> f32 {
        acss_taffy::in_layout_units(match self.of_content {
            true => (width - around.width).max(0.0) / self.ratio + around.height,
            false => (width / self.ratio).max(around.height),
        })
    }
}

impl LayoutPassState<'_> {
    /// The ratio of the replaced element `node`, whose content has the `natural` one, both in the axes
    /// of the running algorithm
    pub(super) fn ratio_of_replaced(
        &self,
        node: &crate::Node,
        natural: Option<f32>,
    ) -> Option<Ratio> {
        let groups = &self.placed_style(node)?.groups;
        let styled = groups.aspect_ratio();
        let border_box = *groups.box_sizing() == acss::properties::keywords::BoxSizing::BorderBox;
        let given = acss_taffy::convert::aspect_ratio(styled);
        let given = self.layout_frame().logical_aspect_ratio(given);
        let natural = natural.filter(|ratio| ratio.is_finite() && *ratio > 0.0);
        let of_content = styled.auto || given.is_none();
        let ratio = match of_content {
            true => natural.or(given),
            false => given,
        };
        Some(Ratio {
            ratio: ratio?,
            of_content: of_content || !border_box,
        })
    }

    /// Whether the lines of `child` run along those of the box being laid out
    pub(super) fn is_parallel(&self, child: crate::NodeId) -> bool {
        #[cfg(feature = "writing-mode")]
        {
            self.layout_wm_of(child).is_vertical() == self.layout_wm.is_vertical()
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = child;
            true
        }
    }

    /// The ratio of `node`, in the axes of the running algorithm, if it is a box with contents
    fn ratio_of_box(&self, node: &crate::Node) -> Option<Ratio> {
        let style = node.style()?;
        let ratio = self.styled_ratio(style)?;
        let element = node.data.downcast_element()?;
        let table = node
            .display_style()
            .is_some_and(|display| display.inside() == DisplayInside::Table);
        if !matches!(element.special_data, SpecialElementData::None)
            || table
            || node.is_table_cell()
            || node.is_split_inline()
            || super::replaced::is_replaced_element(element)
            || self.is_image_as_text(node, style)
        {
            return None;
        }
        Some(ratio)
    }

    /// The `aspect-ratio` of `style`, in the axes of the running algorithm
    pub(super) fn styled_ratio(&self, style: &acss::ComputedStyle) -> Option<Ratio> {
        let styled = style.groups.aspect_ratio();
        let ratio = acss_taffy::convert::aspect_ratio(styled)?;
        let border_box =
            *style.groups.box_sizing() == acss::properties::keywords::BoxSizing::BorderBox;
        Some(Ratio {
            ratio: self.layout_frame().logical_aspect_ratio(Some(ratio))?,
            of_content: styled.auto || !border_box,
        })
    }

    /// The ratio of `table`, whose algorithm is running
    pub(super) fn ratio_of_table(&self, table: crate::NodeId) -> Option<Ratio> {
        self.styled_ratio(self.nodes[table].style()?)
    }

    /// The ratio `child` of `parent` is sized by, and what lays it out
    pub(super) fn ratio_of(&self, parent: NodeId, child: crate::NodeId) -> Option<(Ratio, Place)> {
        let node = &self.nodes[child];
        let ratio = self.ratio_of_box(node)?;
        let parent_node = &self.nodes[dom_node_id(parent)];
        if parent_node.flags.is_table_root() || node.is_out_of_flow() {
            return None;
        }
        let place = match parent_node.taffy_display() {
            taffy::Display::Block | taffy::Display::FlowRoot => Place::Flow,
            taffy::Display::Grid | taffy::Display::GridLanes => Place::Grid,
            taffy::Display::Flex => match self.layout_style_of(parent_node).flex_direction() {
                taffy::FlexDirection::Row | taffy::FlexDirection::RowReverse => Place::Row,
                _ => Place::Column,
            },
            _ => return None,
        };
        Some((ratio, place))
    }

    fn styled_with_ratio(
        &self,
        child: crate::NodeId,
        ratio: Ratio,
        parent: Size<Option<f32>>,
    ) -> Styled {
        let node = &self.nodes[child];
        let style = self.child_layout_style(node);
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
        let (size, min, max) = (style.size(), style.min_size(), style.max_size());
        let overflow = style.overflow();
        let groups = &style.style.groups;
        let fills = self.layout_frame().logical_size(Size {
            width: keyword(groups.width()) == Some(Keyword::Stretch),
            height: keyword(groups.height()) == Some(Keyword::Stretch),
        });
        let of_contents = self.layout_frame().logical_size(Size {
            width: keyword(groups.width()).is_some(),
            height: keyword(groups.height()).is_some(),
        });
        let auto = size.map(|size| size.is_auto());
        let resolved = size.maybe_resolve(parent, resolve_calc_value);
        let unknown = |limit: taffy::LengthPercentageAuto| {
            let limit = (
                limit.is_auto(),
                limit.maybe_resolve(parent.height, resolve_calc_value),
            );
            limit == (false, None)
        };
        let height = size.height;
        let unknown = unknown(min.height)
            || unknown(max.height)
            || !height.is_auto() && !height.is_sizing_keyword() && resolved.height.is_none();
        Styled {
            ratio,
            around,
            adjustment,
            unknown,
            size: resolved.maybe_add(adjustment),
            auto,
            of_contents: Size {
                width: auto.width || of_contents.width && !fills.width,
                height: auto.height || of_contents.height && !fills.height,
            },
            fills,
            min: min
                .maybe_resolve(parent, resolve_calc_value)
                .maybe_add(adjustment),
            max: max
                .maybe_resolve(parent, resolve_calc_value)
                .maybe_add(adjustment),
            grows: Size {
                width: min.width.is_auto() && !overflow.x.is_scroll_container(),
                height: min.height.is_auto() && !overflow.y.is_scroll_container(),
            },
        }
    }

    /// Finds what the ratio of a child of `parent` makes of its sides, and of the limits on them,
    /// ahead of its layout. `inner` is the content box of `parent`, `limits` are those of the
    /// child that are of its contents, both in the axes of the running algorithm
    pub(super) fn size_by_ratio(
        &mut self,
        parent: NodeId,
        room: Room,
        inner: Size<AvailableSpace>,
        ratio: Ratio,
        place: Place,
        limits: &mut ContentLimits,
    ) {
        let child = dom_node_id(room.child);
        let parallel = self.is_parallel(child);
        limits.by_ratio = place != Place::Grid || parallel;
        if !parallel {
            return;
        }
        // A percentage of a grid area is not known here
        let basis = match place {
            Place::Grid => Size::NONE,
            _ => Size {
                width: room.parent,
                height: inner.height.into_option(),
            },
        };
        let mut styled = self.styled_with_ratio(child, ratio, basis);
        if styled.fills.height && place == Place::Flow {
            styled.size.height = limits.size.height.maybe_add(styled.adjustment.height);
        }
        let measured = |limits: Size<Option<f32>>| limits.maybe_add(styled.adjustment);
        let (min, max) = (measured(limits.min), measured(limits.max));
        styled.grows.width &= min.width.is_none();
        styled.grows.height &= min.height.is_none();
        styled.min = min.or(styled.min);
        styled.max = max.or(styled.max);

        let max_of_contents = max.width.is_some();
        match place {
            Place::Flow => self.flow_by_ratio(room, styled, max_of_contents, limits),
            Place::Row => {
                let height = styled.size.height;
                let height = height.or_else(|| self.height_of_line(parent, child, inner));
                self.row_item_by_ratio(room, styled, height, limits);
            }
            Place::Column => {
                let style = self.child_layout_style(&self.nodes[child]);
                let fills =
                    styled.fills.width || styled.auto.width && self.stretches(parent, &style);
                drop(style);
                let width = match room.available {
                    AvailableSpace::Definite(width) if fills && room.parent.is_some() => {
                        Some(width)
                    }
                    _ => styled.size.width,
                };
                self.column_item_by_ratio(room, styled, width, limits);
            }
            Place::Grid => {
                let percentage =
                    styled.size.width.is_none() && !styled.of_contents.width && !styled.fills.width;
                if styled.unknown || percentage {
                    limits.by_ratio = false;
                    return;
                }
                if styled.auto.height {
                    let container = self.get_core_container_style(parent);
                    let style = self.child_layout_style(&self.nodes[child]);
                    let align = FlexboxItemStyle::align_self(&style);
                    match align.unwrap_or(container.align_items()) {
                        taffy::AlignItems::NORMAL => limits.at_start = true,
                        // Stretched down first, with the width from the ratio
                        taffy::AlignItems::STRETCH => {
                            limits.by_ratio = false;
                            return;
                        }
                        _ => {}
                    }
                }
                self.flow_by_ratio(room, styled, max_of_contents, limits);
            }
        }
    }

    /// The width of a box in a block container, a line or a grid area. Its height is found in the
    /// width it gets (`inputs_by_ratio`)
    fn flow_by_ratio(
        &mut self,
        room: Room,
        mut styled: Styled,
        max_of_contents: bool,
        limits: &mut ContentLimits,
    ) {
        if let Some(height) = styled.size.height {
            if styled.of_contents.width {
                let width = self.grown_width(room, &styled, height);
                limits.size.width = Some(styled.width_in_style(width));
            }
        } else if styled.of_contents.width {
            styled.transfer_limits(max_of_contents);
            limits.min.width = styled.min.width.map(|width| styled.width_in_style(width));
            limits.max.width = styled.max.width.map(|width| styled.width_in_style(width));
        }
    }

    /// The main size of an item of a row, `height` high where that is definite
    fn row_item_by_ratio(
        &mut self,
        room: Room,
        styled: Styled,
        height: Option<f32>,
        limits: &mut ContentLimits,
    ) {
        let basis = self.basis_of_contents(room);
        let least = if let Some(height) = height {
            let width = styled.width_of(height);
            if basis == Some(true) {
                limits.basis = Some(styled.width_in_style(width));
            }
            if !styled.of_contents.width && !styled.grows.width {
                return;
            }
            let least = self.grown_width(room, &styled, height);
            if styled.of_contents.width {
                limits.size.width = Some(styled.width_in_style(least));
            }
            least.min(styled.size.width.unwrap_or(f32::INFINITY))
        } else {
            // The limits on the height are for what the contents make of the width, not for
            // what the item flexes to (https://github.com/w3c/csswg-drafts/issues/10997)
            let limited = styled.min.height.is_some() || styled.max.height.is_some();
            if !limited || !styled.of_contents.width {
                return;
            }
            let mut transferred = styled;
            transferred.transfer_limits(false);
            if basis.is_some() {
                let keyword = match room.available {
                    AvailableSpace::Definite(_) => Keyword::MaxContent,
                    _ => Keyword::FitContent,
                };
                let width = transferred.clamp_width(self.content_width(room, keyword));
                limits.basis = Some(styled.width_in_style(width));
            }
            if !styled.grows.width {
                return;
            }
            transferred.clamp_width(self.content_width(room, Keyword::MinContent))
        };
        if styled.grows.width {
            limits.min.width = Some(styled.width_in_style(styled.clamp_width(least)));
        }
    }

    /// The main size of an item of a column, `width` wide where that is definite
    fn column_item_by_ratio(
        &mut self,
        room: Room,
        mut styled: Styled,
        width: Option<f32>,
        limits: &mut ContentLimits,
    ) {
        let definite = width.is_some();
        let width = match (width, styled.size.height) {
            (Some(width), _) => width,
            (None, Some(height)) => {
                let width = self.grown_width(room, &styled, height);
                limits.size.width = Some(styled.width_in_style(width));
                return;
            }
            (None, None) => {
                styled.transfer_limits(false);
                limits.min.width = styled.min.width.map(|width| styled.width_in_style(width));
                limits.max.width = styled.max.width.map(|width| styled.width_in_style(width));
                self.content_width(room, Keyword::FitContent)
            }
        };
        let width = styled.clamp_width(width);
        if self.basis_of_contents(room) == Some(true) {
            limits.basis = Some(styled.height_in_style(styled.height_of(width)));
        }
        if styled.size.height.is_some() && !styled.grows.height {
            return;
        }
        let height = self.item_height(room, &styled, width);
        if styled.size.height.is_none() {
            limits.size.height = Some(styled.height_in_style(height));
        }
        if definite && styled.grows.height {
            let least = height.min(styled.size.height.unwrap_or(f32::INFINITY));
            limits.min.height = Some(styled.height_in_style(least));
        }
    }

    /// Whether the `flex-basis` of an item is `content`, and not an `auto` main size, or `None`
    /// for one that is neither
    fn basis_of_contents(&self, room: Room) -> Option<bool> {
        let style = self.child_layout_style(&self.nodes[dom_node_id(room.child)]);
        let basis = style.flex_basis();
        match (basis.is_content(), basis.is_auto()) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        }
    }

    /// The height a child has that is stretched over the only line, of a definite height, of a
    /// flex container
    pub(super) fn height_of_line(
        &self,
        parent: NodeId,
        child: crate::NodeId,
        inner: Size<AvailableSpace>,
    ) -> Option<f32> {
        let height = inner.height.into_option()?;
        let container = self.get_core_container_style(parent);
        let style = self.child_layout_style(&self.nodes[child]);
        let margin = style.margin();
        let align = FlexboxItemStyle::align_self(&style).unwrap_or(container.align_items());
        let stretched = matches!(
            align,
            taffy::AlignItems::NORMAL | taffy::AlignItems::STRETCH
        );
        let fills = container.flex_wrap() == taffy::FlexWrap::NoWrap
            && stretched
            && style.size().height.is_auto()
            && !margin.top.is_auto()
            && !margin.bottom.is_auto();
        let margin = margin.resolve_or_zero(inner.width.into_option(), resolve_calc_value);
        fills.then(|| (height - margin.vertical_axis_sum()).max(0.0))
    }

    /// The width for `height`, or what the contents need
    fn grown_width(&mut self, room: Room, styled: &Styled, height: f32) -> f32 {
        let width = styled.width_of(height);
        let width = match styled.grows.width {
            true => {
                let known = Size {
                    width: None,
                    height: Some(styled.clamp_height(height)),
                };
                let available = Size {
                    width: AvailableSpace::MinContent,
                    height: AvailableSpace::MaxContent,
                };
                width.max(self.content_size(room, known, available).width)
            }
            false => width,
        };
        styled.clamp_width(width)
    }

    /// The height in `width`, or what the contents need
    fn grown_height(&mut self, room: Room, styled: &Styled, width: f32) -> f32 {
        let height = styled.height_of(width);
        let height = match styled.grows.height {
            true => {
                let available = Size {
                    width: AvailableSpace::Definite(width),
                    height: AvailableSpace::MinContent,
                };
                let inner = styled.clamp_height(height) - styled.around.height;
                let outer = self
                    .basis_of_height
                    .replace((dom_node_id(room.child), inner));
                let known = Size {
                    width: Some(width),
                    height: None,
                };
                let contents = self.content_size(room, known, available);
                self.basis_of_height = outer;
                height.max(contents.height)
            }
            false => height,
        };
        styled.clamp_height(height)
    }

    /// The height of an item of a column in `width`: its automatic minimum is that of its contents, but no more
    /// than its limits on the width come to (css-flexbox-1 §4.5)
    fn item_height(&mut self, room: Room, styled: &Styled, width: f32) -> f32 {
        let most = styled.max.width.map(|width| styled.height_of(width));
        self.grown_height(room, styled, width).maybe_min(most)
    }

    /// Sizes the positioned boxes with a ratio that `node_id`, laid out as `output`, is the
    /// containing block of (css-position-3 §4.2, css-sizing-4 §5.1)
    pub(super) fn size_positioned_by_ratio(
        &mut self,
        node_id: NodeId,
        output: &LayoutOutput,
        area: taffy::OofPositioningArea,
        claims: taffy::ContainingBlockClaims,
    ) {
        let candidates = output.oof_candidates.as_slice();
        if candidates.is_empty() {
            return;
        }
        let style = self.get_core_container_style(node_id);
        let rtl = style.direction().is_rtl();
        drop(style);
        // A grid gives its positioned boxes areas of their own
        let grid = self.node_from_id(node_id).taffy_display().is_grid();
        for candidate in candidates {
            let child = dom_node_id(candidate.node);
            let node = &self.nodes[child];
            let Some(ratio) = self.ratio_of_box(node) else {
                continue;
            };
            let claimed = match self.child_layout_style(node).position() {
                taffy::Position::Fixed => claims.fixed,
                _ => claims.absolute,
            };
            let mut limits = self.content_limits.get(&child).copied().unwrap_or_default();
            limits.by_ratio = false;
            limits.size = Size::NONE;
            limits.found = Size::default();
            self.doc.content_limits.insert(child, limits);
            if grid || !claimed || !self.is_parallel(child) {
                continue;
            }
            limits.by_ratio = true;
            self.doc.content_limits.insert(child, limits);
            let size = self.positioned_size(candidate, ratio, area, rtl);
            limits.size = self.layout_frame().logical_size(size);
            self.doc.content_limits.insert(child, limits);
        }
    }

    /// The height by its ratio, in terms of its `box-sizing`, of the positioned box in `room` that
    /// comes to be `width` wide in `area`
    pub(super) fn positioned_height_by_ratio(
        &mut self,
        room: Room,
        area: taffy::OofPositioningArea,
        width: f32,
    ) -> Option<f32> {
        let child = dom_node_id(room.child);
        let ratio = self.ratio_of_box(&self.nodes[child])?;
        // (it was given one in another width)
        self.doc.content_limits.entry(child).or_default().size = Size::NONE;
        let styled = self.styled_with_ratio(child, ratio, area.size.map(Some));
        let height = match styled.size.height {
            Some(height) => styled.clamp_height(height),
            None => self.grown_height(room, &styled, width),
        };
        Some(styled.height_in_style(height))
    }

    /// The size of a positioned box in `area`, in terms of its `box-sizing`
    fn positioned_size(
        &mut self,
        candidate: &taffy::OofCandidate,
        ratio: Ratio,
        area: taffy::OofPositioningArea,
        rtl: bool,
    ) -> Size<Option<f32>> {
        let child = dom_node_id(candidate.node);
        let mut styled = self.styled_with_ratio(child, ratio, area.size.map(Some));
        let style = self.child_layout_style(&self.nodes[child]);
        let inset = style.inset();
        let left = inset
            .left
            .maybe_resolve(area.size.width, resolve_calc_value);
        let right = inset
            .right
            .maybe_resolve(area.size.width, resolve_calc_value);
        let top = inset
            .top
            .maybe_resolve(area.size.height, resolve_calc_value);
        let bottom = inset
            .bottom
            .maybe_resolve(area.size.height, resolve_calc_value);
        let margin = style
            .margin()
            .resolve_or_zero(Some(area.size.width), resolve_calc_value);
        let stretches = |align: Option<taffy::AlignSelf>| {
            matches!(
                align,
                None | Some(taffy::AlignSelf::NORMAL | taffy::AlignSelf::STRETCH)
            )
        };
        let across =
            left.is_some() && right.is_some() && stretches(OofItemStyle::justify_self(&style));
        let down = top.is_some() && bottom.is_some() && stretches(OofItemStyle::align_self(&style));
        let both = [
            OofItemStyle::justify_self(&style),
            OofItemStyle::align_self(&style),
        ];
        let both = both.iter().all(|a| *a == Some(taffy::AlignSelf::STRETCH));
        let filled = super::limits::room_between_insets(&style, candidate, area);
        let filled = filled + styled.adjustment;
        drop(style);

        // The room between the insets, or from where the box would be in the flow
        let at = candidate.static_position.x.area;
        let (start, end) = (at.start - area.offset.x, at.end - area.offset.x);
        let width = match (left, right) {
            (None, None) if rtl => end,
            (None, None) => area.size.width - start,
            (left, right) => area.size.width - left.unwrap_or(0.0) - right.unwrap_or(0.0),
        };
        let width = (width - margin.horizontal_axis_sum()).max(0.0);
        let height = area.size.height - top.unwrap_or(0.0) - bottom.unwrap_or(0.0);
        let height = (height - margin.vertical_axis_sum()).max(0.0);
        let room = Room {
            child: candidate.node,
            parent: Some(area.size.width),
            available: AvailableSpace::Definite(width),
        };

        let styled_width = match styled.fills.width {
            true => Some(filled.width),
            false => styled.size.width,
        };
        let styled_height = match styled.fills.height {
            true => Some(filled.height),
            false => styled.size.height,
        };
        let size = match (styled_width, styled_height) {
            (Some(width), Some(height)) => Size {
                width: styled.clamp_width(width),
                height: styled.clamp_height(height),
            },
            (Some(width), None) => {
                let width = styled.clamp_width(width);
                Size {
                    width,
                    height: self.grown_height(room, &styled, width),
                }
            }
            (None, Some(height)) => Size {
                width: self.grown_width(room, &styled, height),
                height: styled.clamp_height(height),
            },
            (None, None) if styled.auto.width && styled.auto.height && across && down && both => {
                Size {
                    width: styled.clamp_width(width),
                    height: styled.clamp_height(height),
                }
            }
            (None, None) if down && styled.auto.height && !(across && styled.auto.width) => Size {
                width: styled.clamp_width(styled.width_of(height)),
                height: styled.clamp_height(height),
            },
            (None, None) => {
                styled.transfer_limits(false);
                let width = match across && styled.auto.width {
                    true => width,
                    false => self.content_width(room, self.width_keyword(child)),
                };
                let width = styled.clamp_width(width);
                Size {
                    width,
                    height: self.grown_height(room, &styled, width),
                }
            }
        };
        Size {
            width: Some(styled.width_in_style(size.width)),
            height: Some(styled.height_in_style(size.height)),
        }
    }

    /// What `width: auto` and the keywords are of the contents, for a box as wide as they need
    fn width_keyword(&self, child: crate::NodeId) -> Keyword {
        let Some(style) = self.nodes[child].style() else {
            return Keyword::FitContent;
        };
        let keywords = self.layout_frame().logical_size(Size {
            width: keyword(style.groups.width()),
            height: keyword(style.groups.height()),
        });
        keywords.width.unwrap_or(Keyword::FitContent)
    }

    /// Gives `node_id` the height, or in an orthogonal flow the width, it has by its ratio
    pub(super) fn inputs_by_ratio(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutInput {
        let child = dom_node_id(node_id);
        let known = inputs.known_dimensions;
        let limits = self.content_limits.get(&child);
        if !limits.is_some_and(|limits| limits.by_ratio)
            || inputs.run_mode == RunMode::PerformHiddenLayout
            || self.measuring_contents == Some(child)
            || known.height.is_some() && known.width.is_some()
        {
            return inputs;
        }
        let Some(parent) = self.nodes[child].layout_parent.get() else {
            return inputs;
        };
        let Some((ratio, place)) = self.ratio_of(taffy_node_id(parent), child) else {
            return inputs;
        };
        // A flex line asks for the height of its items in the width they get as that of
        // their contents
        let of_item = match place {
            Place::Row => known.width.is_some(),
            Place::Column => known.height.is_some(),
            _ => false,
        };
        if inputs.sizing_mode == SizingMode::ContentSize && !of_item {
            return inputs;
        }
        let styled = self.styled_with_ratio(child, ratio, inputs.parent_size);
        let sized =
            |size: Option<f32>| size.filter(|_| inputs.sizing_mode == SizingMode::InherentSize);
        let height = sized(styled.size.height).map(|height| styled.clamp_height(height));
        let width = sized(styled.size.width).map(|width| styled.clamp_width(width));
        let (width, height) = (known.width.or(width), known.height.or(height));
        let mut inputs = inputs;
        if let (None, Some(height), true) = (width, height, styled.of_contents.width) {
            let mut width = styled.ratio.width_of(height, styled.around);
            if styled.grows.width {
                let known = Size {
                    width: None,
                    height: Some(height),
                };
                width = width.max(self.size_of_contents(node_id, inputs, known).width);
            }
            inputs.known_dimensions.width = Some(styled.clamp_width(width));
            inputs.known_dimensions_are_definite.width = true;
            return inputs;
        }
        if height.is_some() || inputs.axis == RequestedAxis::Horizontal {
            return inputs;
        }
        let width = width.unwrap_or_else(|| {
            let measured = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                ..inputs
            };
            let output = self.compute_child_layout_in_current_wm(node_id, measured, None);
            output.size.width
        });
        let width = width.max(styled.around.width);
        let mut height = self.calc_of_ratio(child, styled.height_of(width));
        inputs.known_dimensions_are_definite.height = true;
        if styled.grows.height {
            let inner = styled.clamp_height(height) - styled.around.height;
            let outer = self.basis_of_height.replace((child, inner));
            let known = Size {
                width: Some(width),
                height: None,
            };
            let contents = self.size_of_contents(node_id, inputs, known);
            self.basis_of_height = outer;
            // Percentages in the contents are of the height by the ratio, whatever they grow it to
            if contents.height > height {
                self.basis_of_height = Some((child, inner));
                inputs.known_dimensions_are_definite.height = false;
                height = contents.height;
            }
        }
        inputs.known_dimensions = Size {
            width: Some(width),
            height: Some(styled.clamp_height(height)),
        };
        inputs.known_dimensions_are_definite.width = true;
        inputs
    }

    /// Gives the box's own style the height its ratio makes it while it lays its contents out: their margins
    /// do not reach through its end, as they do for `height: auto`
    pub(super) fn height_of_ratio(
        &mut self,
        node_id: NodeId,
        given: LayoutInput,
        inputs: LayoutInput,
    ) -> Option<Size<Option<f32>>> {
        let height = match (
            given.known_dimensions.height,
            inputs.known_dimensions.height,
        ) {
            (None, Some(height)) => height,
            _ => return None,
        };
        let style = self.child_layout_style(self.node_from_id(node_id));
        let basis = inputs.parent_size.width;
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        let height = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => height - (padding + border).vertical_axis_sum(),
            taffy::BoxSizing::BorderBox => height,
        };
        drop(style);
        let size = self.layout_frame().logical_size(Size {
            width: None,
            height: Some(height.max(0.0)),
        });
        let limits = self.doc.content_limits.entry(dom_node_id(node_id));
        Some(std::mem::replace(&mut limits.or_default().size, size))
    }

    pub(super) fn forget_height_of_ratio(
        &mut self,
        node_id: NodeId,
        before: Option<Size<Option<f32>>>,
    ) {
        let limits = self.doc.content_limits.get_mut(&dom_node_id(node_id));
        if let (Some(size), Some(limits)) = (before, limits) {
            limits.size = size;
        }
    }

    /// The height of the box that percentages of a child of it resolve against while its contents are
    /// measured for its ratio: that of the ratio, as when they are laid out
    pub(super) fn with_basis_of_height(&self, node_id: NodeId, inputs: LayoutInput) -> LayoutInput {
        let child = &self.nodes[dom_node_id(node_id)];
        let height = self.styled_height_of_cell_around(child);
        if let Some(height) = height.or_else(|| self.doc.quirk_basis(child.id)) {
            let mut inputs = inputs;
            inputs.parent_size.height = Some(height);
            return inputs;
        }
        let Some((parent, height)) = self.basis_of_height else {
            return inputs;
        };
        // The parent size of an item of a grid is its area
        let given = inputs.parent_size.height.is_some()
            && !matches!(
                self.nodes[parent].taffy_display(),
                taffy::Display::Block | taffy::Display::FlowRoot
            );
        let mut inputs = inputs;
        if !given && child.layout_parent.get() == Some(parent) {
            inputs.parent_size.height = Some(height);
        }
        inputs
    }

    /// The border box around the contents alone: the height for a known width,
    /// or the least width
    fn size_of_contents(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        known: Size<Option<f32>>,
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
            available_space: Size {
                width: match known.width {
                    Some(width) => AvailableSpace::Definite(width),
                    None => AvailableSpace::MinContent,
                },
                height: AvailableSpace::MinContent,
            },
            ..inputs
        };
        let outer = self.measuring_contents.replace(dom_node_id(node_id));
        let output = self.compute_child_layout_in_current_wm(node_id, inputs, None);
        self.measuring_contents = outer;
        output.size
    }
}
