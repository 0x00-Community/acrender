//! acrender: items that are level with others by their baselines (css-align-3 §9). Taffy puts the first
//! baselines of the items of a row at one height; it knows no last ones, none of vertical text beside
//! horizontal or in the other direction, and none across a column or the columns of a grid.
//!
//! Where a container has such items its algorithm runs twice. The first time they are at the side of their
//! line or their area that they are level from, and what it finds is only looked at: how large they are and
//! where their baselines are then. The second time each has as much more margin at that side as puts its
//! baseline where that of the furthest one is, so that lines and tracks have room for them.

use crate::maps::HashMap;

use acss::values::align::AlignValue;
use acss_taffy::{Frame, LevelSide, StyleFlags, level_by_last};
use taffy::{
    AlignItems, CoreStyle as _, DetailedGridInfo, DetailedGridLanesInfo, DetailedGridLanesItemInfo,
    DetailedLayoutInfo, Direction, Display, FlexDirection, FlexWrap, FlexboxContainerStyle as _,
    Layout, LayoutInput, LayoutOutput, RunMode,
};

use super::flex::finds_width;
use super::inline::stands_on_middles;
use super::replaced::is_replaced_element;
use super::{LayoutPassState, dom_node_id};
use crate::node::SpecialElementData;
use crate::{BaseDocument, Node, NodeId};

/// An item that is level with others along an axis: 0 across, 1 down
#[derive(Clone, Copy, Debug)]
pub(super) struct Wish {
    pub item: NodeId,
    /// Which item in the flow of the container it is
    index: usize,
    pub axis: usize,
    /// Whether by its last baseline
    is_last: bool,
    /// Whether what its baselines are of starts at the right or the bottom
    starts_far: bool,
    /// Whether it has no baselines along the axis, but some made of its box
    is_made: bool,
    /// Whether the lines it is in go the other way
    is_flipped: bool,
    /// Whether the lanes it is in are laid out turned over (`layout::lanes`)
    is_turned: bool,
}

impl Wish {
    /// Whether it is level from the right or the bottom
    fn is_far(&self) -> bool {
        (self.starts_far != self.is_last) != self.is_flipped
    }

    /// The same as the algorithm sees it
    fn is_laid_out_far(&self) -> bool {
        self.is_far() != self.is_turned
    }
}

/// What a run of a container's algorithm found that is only looked at
struct Notes {
    container: NodeId,
    layouts: HashMap<NodeId, Layout>,
    /// The tracks each item is in: columns, and rows
    tracks: Option<[Vec<(usize, usize)>; 2]>,
}

#[derive(Default)]
pub(super) struct Levels {
    notes: Vec<Notes>,
    sides: HashMap<NodeId, [Option<LevelSide>; 2]>,
}

impl BaseDocument {
    /// The items in the flow of the flex or grid container `node`
    fn items_in_flow(&self, node: &Node) -> Vec<NodeId> {
        let children = node.layout_children.borrow();
        let items = children.iter().flatten().copied().filter(|&child| {
            let child = &self.nodes[child];
            !child.is_out_of_flow() && child.taffy_display() != Display::None
        });
        items.collect()
    }

    /// The items of `container` that are level with others by their baselines
    fn wishes(&self, container: NodeId) -> Vec<Wish> {
        let node = &self.nodes[container];
        let Some(around) = node.style() else {
            return Vec::new();
        };
        let is_grid = match node.taffy_display() {
            Display::Flex => false,
            Display::Grid | Display::GridLanes => true,
            _ => return Vec::new(),
        };
        let down = level_by_last(*around.groups.align_items());
        let across = level_by_last(*around.groups.justify_items());
        let has_any = || {
            let children = node.layout_children.borrow();
            children.iter().flatten().any(|&child| {
                self.nodes[child].style().is_some_and(|style| {
                    level_by_last(*style.groups.align_self()).is_some()
                        || is_grid && level_by_last(*style.groups.justify_self()).is_some()
                })
            })
        };
        if down.is_none() && (across.is_none() || !is_grid) && !has_any() {
            return Vec::new();
        }
        let items = self.items_in_flow(node).into_iter().enumerate();
        let frame = node.writing_mode();
        let wishes = items.flat_map(|(index, item)| self.wishes_of(item, index, node, frame));
        // (in lanes they are level across their tracks alone)
        let axis = match node.taffy_display() {
            Display::GridLanes => Some(usize::from(!self.are_lanes_columns(node))),
            _ => None,
        };
        let wishes = wishes.filter(|wish| axis.is_none_or(|axis| wish.axis == axis));
        wishes.collect()
    }

    /// Those of the item `item` of `container`, whose places are found in `frame`
    pub(super) fn wishes_of(
        &self,
        item: NodeId,
        index: usize,
        container: &Node,
        frame: Frame,
    ) -> impl Iterator<Item = Wish> {
        let child = &self.nodes[item];
        let is_grid = matches!(
            container.taffy_display(),
            Display::Grid | Display::GridLanes
        );
        let turned = container.turns();
        let wishes = |around: &acss::ComputedStyle, style: &acss::ComputedStyle| {
            let of = |own: AlignValue, around: AlignValue| match own.value {
                "auto" => level_by_last(around),
                _ => level_by_last(own),
            };
            let down = of(*style.groups.align_self(), *around.groups.align_items());
            let across =
                is_grid.then(|| of(*style.groups.justify_self(), *around.groups.justify_items()));
            let is_row = is_grid || !container.is_column_flex_container();
            [(0, across.flatten()), (usize::from(is_row), down)]
        };
        let wishes = match (container.style(), child.style()) {
            (Some(around), Some(style)) => wishes(around, style),
            _ => [(0, None); 2],
        };
        let swaps = container.writing_mode().swaps_axes() != frame.swaps_axes();
        let is_flipped =
            !is_grid && self.layout_style_of(container).flex_wrap() == FlexWrap::WrapReverse;
        wishes.into_iter().filter_map(move |(axis, last)| {
            let is_last = last?;
            let axis = axis ^ usize::from(swaps);
            let layout = self.layout_style_in(child, frame);
            let margin = layout.margin();
            let is_loose = match axis {
                0 => margin.left.is_auto() || margin.right.is_auto(),
                _ => margin.top.is_auto() || margin.bottom.is_auto(),
            };
            if is_loose || layout.flags.contains(StyleFlags::IN_LEGACY_BOX) {
                return None;
            }
            let own = child.writing_mode();
            let is_made = (own.swaps_axes() == frame.swaps_axes()) == (axis == 0);
            let starts_far = match (is_made, axis) {
                // (those of a vertical box in the direction of the lines)
                (true, 0) => !frame.swaps_axes() && frame.direction() == Direction::Rtl,
                (true, _) => false,
                (false, 0) => frame.direction_of(own.0) == Direction::Rtl,
                (false, _) => frame.block_start_is_reversed(own.0),
            };
            Some(Wish {
                item,
                index,
                axis,
                is_last,
                starts_far,
                is_made,
                is_flipped,
                is_turned: turned[axis],
            })
        })
    }

    /// Whether Taffy does all that `wishes` are
    pub(super) fn are_known_to_taffy(frame: Frame, wishes: &[Wish]) -> bool {
        let is_known =
            |wish: &Wish| wish.axis == 1 && !wish.is_last && !wish.starts_far && !wish.is_made;
        // (it makes that of a box without one of its bottom)
        !is_over_its_start(frame) && wishes.iter().all(is_known)
    }

    /// Where the first or the last baseline of the box `id`, `height` high, is down from where its block axis
    /// starts
    pub(super) fn baseline_in(&self, id: NodeId, height: f32, is_last: bool) -> Option<f32> {
        let node = &self.nodes[id];
        let style = self.layout_style_of(node);
        if node.suppresses_baseline() {
            return None;
        }
        let known = {
            let data = node.layout_data();
            let (own, across) = (data.baselines, data.baselines_across);
            taffy::Baselines {
                first: own.first.or(across.first),
                last: own.last.or(across.last),
            }
        };
        let element = node.element_data();
        let is_whole = node.flags.is_inline_root()
            || node.is_multicol()
            || element.is_some_and(|element| {
                is_replaced_element(element)
                    || element.name.local == markup5ever::local_name!("textarea")
            });
        let of_children = || {
            let legend = node.rendered_legend();
            let children = node.layout_children.borrow();
            let mut children: Vec<_> = children.iter().flatten().copied().collect();
            if is_last {
                children.reverse();
            }
            let mut children = children.into_iter().filter(|child| Some(*child) != legend);
            children.find_map(|child| {
                let block = &self.nodes[child];
                if block.is_out_of_flow()
                    || block.taffy_display() == Display::None
                    || is_floated(block)
                    || block.writing_mode() != node.writing_mode()
                {
                    return None;
                }
                let layout = block.unrounded_layout();
                let own = self.baseline_in(child, layout.size.height, is_last)?;
                Some(layout.location.y + own)
            })
        };
        let found = match node.taffy_display() {
            _ if node.flags.is_table_root() => match is_last {
                true => self.last_baseline_of_table(node).or(known.first),
                false => known.first,
            },
            _ if is_whole => match is_last {
                true => known.last.or(known.first),
                false => known.first,
            },
            Display::Flex | Display::Grid | Display::GridLanes => {
                let items = self.baseline_of_items(node, is_last);
                items.or(known.first)
            }
            _ if is_last || node.rendered_legend().is_some() => of_children().or_else(|| {
                known
                    .last
                    .or(known.first)
                    .filter(|_| node.layout_children.borrow().iter().flatten().count() == 0)
            }),
            _ => known.first,
        };
        // (what scrolls shows no more than its box)
        match style.overflow().y.is_scroll_container() && !is_whole_control(node) {
            true => found.map(|found| found.clamp(0.0, height.max(0.0))),
            false => found,
        }
    }

    /// The same for a box in `container`, where its lines run as those of that do
    pub(super) fn baseline_along(
        &self,
        container: &Node,
        id: NodeId,
        height: f32,
        is_last: bool,
    ) -> Option<f32> {
        let own = self.nodes[id].writing_mode();
        let is_along = own.swaps_axes() == container.writing_mode().swaps_axes();
        is_along.then(|| self.baseline_in(id, height, is_last))?
    }

    /// That of the last row of a table
    fn last_baseline_of_table(&self, table: &Node) -> Option<f32> {
        let element = table.element_data()?;
        let SpecialElementData::TableRoot(context) = &element.special_data else {
            return None;
        };
        let last = context.rows.len().checked_sub(1)?;
        let mut lowest: Option<f32> = None;
        for cell in context.cells_in(last..last + 1) {
            let node = &self.nodes[cell.node_id];
            let layout = node.unrounded_layout();
            let is_level = acss_taffy::convert::table_cell_vertical_align(node.style()?).is_none();
            if is_level && let Some(own) = node.layout_data().baselines.first {
                return Some(layout.location.y + own);
            }
            let around = layout.padding.bottom + layout.border.bottom;
            let bottom = layout.location.y + layout.size.height - around;
            lowest = Some(lowest.map_or(bottom, |lowest| lowest.max(bottom)));
        }
        lowest
    }

    /// Where the baseline of `wish` is along its axis, from the side it is level from, in a box `layout`
    fn baseline_of(&self, container: &Node, wish: &Wish, layout: &Layout) -> f32 {
        let extent = match wish.axis {
            0 => layout.size.width,
            _ => layout.size.height,
        };
        let own = match wish.is_made {
            true => None,
            false => self.baseline_in(wish.item, extent, wish.is_last),
        };
        let baseline = own.unwrap_or_else(|| {
            let is_central = is_central(container);
            let frame = match (wish.is_made, wish.axis) {
                (false, _) => self.nodes[wish.item].writing_mode(),
                (true, 0) => return self.made_across(container, extent, is_central),
                (true, _) => container.writing_mode(),
            };
            match is_central {
                true => extent / 2.0,
                false if is_over_its_start(frame) => 0.0,
                false => extent,
            }
        });
        match wish.is_far() == wish.starts_far {
            true => baseline,
            false => extent - baseline,
        }
    }

    /// The baseline that a box `width` wide without one has across a container
    fn made_across(&self, container: &Node, width: f32, is_central: bool) -> f32 {
        let frame = container.writing_mode();
        match (is_central, frame.swaps_axes()) {
            (true, _) => width / 2.0,
            // (its lines would go down the page, beside each other from the left, their under side there)
            (false, false) if frame.direction() == Direction::Ltr => 0.0,
            (false, _) => width,
        }
    }

    /// The line that each of the items of a flex container laid out as `layouts` is in, from where they
    /// start, and how many there are
    fn flex_lines_of(&self, node: &Node, layouts: &[Layout]) -> (Vec<usize>, usize) {
        let style = self.layout_style_of(node);
        let wraps = style.flex_wrap() != FlexWrap::NoWrap;
        let direction = style.flex_direction();
        let is_column = matches!(
            direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
        let is_reversed = match direction {
            FlexDirection::Row => taffy::CoreStyle::direction(&style) == Direction::Rtl,
            FlexDirection::RowReverse => taffy::CoreStyle::direction(&style) == Direction::Ltr,
            FlexDirection::Column => false,
            FlexDirection::ColumnReverse => true,
        };
        let along = |layout: &Layout| {
            let (from, to) = match is_column {
                true => (
                    layout.location.y - layout.margin.top,
                    layout.location.y + layout.size.height + layout.margin.bottom,
                ),
                false => (
                    layout.location.x - layout.margin.left,
                    layout.location.x + layout.size.width + layout.margin.right,
                ),
            };
            match is_reversed {
                true => (-to, -from),
                false => (from, to),
            }
        };
        let mut line = 0;
        let mut before: Option<f32> = None;
        let mut lines = Vec::with_capacity(layouts.len());
        for layout in layouts {
            let (from, to) = along(layout);
            if wraps && before.is_some_and(|before| from + 0.01 < before) {
                line += 1;
            }
            before = Some(to);
            lines.push(line);
        }
        (lines, line + 1)
    }

    /// The first or the last baseline of a flex or grid container that is laid out
    pub(super) fn baseline_of_items(&self, node: &Node, is_last: bool) -> Option<f32> {
        let items = self.items_in_flow(node);
        let layouts: Vec<Layout> = (items.iter())
            .map(|item| *self.nodes[*item].unrounded_layout())
            .collect();
        let frame = node.writing_mode();
        let wishes = self.wishes(node.id);
        let is_column = node.is_column_flex_container();
        // (which row an item starts and ends in, and which is taken where none is level with another)
        let rows: Vec<(usize, usize, usize)> = match &node.element_data()?.detailed_layout_info {
            DetailedLayoutInfo::Grid(info) if node.taffy_display() == Display::Grid => {
                let rows = info.items.iter().map(|item| {
                    let column = match is_last {
                        true => item.column_end,
                        false => item.column_start,
                    };
                    let (start, end) = (item.row_start, item.row_end);
                    (
                        usize::from(start),
                        usize::from(end).saturating_sub(1),
                        usize::from(column),
                    )
                });
                rows.collect()
            }
            DetailedLayoutInfo::GridLanes(info) if node.taffy_display() == Display::GridLanes => {
                if info.columns().is_some() {
                    return self.baseline_of_columns(node, &info.items, &layouts, is_last);
                }
                let [is_turned, _] = node.turns();
                let count = info.items.len();
                let rows = info.items.iter().enumerate().map(|(index, item)| {
                    let place = match is_turned {
                        true => count - index,
                        false => index,
                    };
                    let (start, end) = (item.start, item.end);
                    (
                        usize::from(start),
                        usize::from(end).saturating_sub(1),
                        place,
                    )
                });
                rows.collect()
            }
            _ => {
                let (lines, count) = self.flex_lines_of(node, &layouts);
                let is_wrapped_up = self.layout_style_of(node).flex_wrap() == FlexWrap::WrapReverse;
                let line = |index: usize| match is_wrapped_up {
                    true => count - 1 - lines[index],
                    false => lines[index],
                };
                let is_reversed = matches!(
                    self.layout_style_of(node).flex_direction(),
                    FlexDirection::RowReverse | FlexDirection::ColumnReverse
                );
                let place = |index: usize| match is_reversed {
                    true => items.len() - index,
                    false => index,
                };
                (0..items.len())
                    .map(|index| (line(index), line(index), place(index)))
                    .collect()
            }
        };
        let rows = rows.get(..items.len())?;
        let edge = match is_last {
            true => rows.iter().map(|row| row.1).max()?,
            false => rows.iter().map(|row| row.0).min()?,
        };
        let level = |is_far: bool| {
            wishes.iter().find(|wish| {
                let row = match wish.is_far() {
                    true => rows[wish.index].1,
                    false => rows[wish.index].0,
                };
                wish.axis == 1 && wish.is_far() == is_far && row == edge && !is_column
            })
        };
        if let Some(wish) = level(is_last).or_else(|| level(!is_last)) {
            let layout = &layouts[wish.index];
            let own = self.baseline_of(node, wish, layout);
            return Some(match wish.is_far() {
                true => layout.location.y + layout.size.height - own,
                false => layout.location.y + own,
            });
        }
        let at_edge = (0..items.len()).filter(|&index| match is_last {
            true => rows[index].1 == edge,
            false => rows[index].0 == edge,
        });
        let index = match is_last {
            true => at_edge.max_by_key(|index| rows[*index].2)?,
            false => at_edge.min_by_key(|index| rows[*index].2)?,
        };
        let own = self.nodes[items[index]].writing_mode();
        let wish = Wish {
            item: items[index],
            index,
            axis: 1,
            is_last,
            starts_far: frame.block_start_is_reversed(own.0)
                && own.swaps_axes() == frame.swaps_axes(),
            is_made: own.swaps_axes() != frame.swaps_axes(),
            is_flipped: false,
            is_turned: false,
        };
        let layout = &layouts[index];
        let from_side = self.baseline_of(node, &wish, layout);
        Some(match wish.is_far() {
            true => layout.location.y + layout.size.height - from_side,
            false => layout.location.y + from_side,
        })
    }

    /// The first or the last baseline of lanes that are columns: the highest of those that are first in each,
    /// or the lowest of those that are last
    fn baseline_of_columns(
        &self,
        lanes: &Node,
        places: &[DetailedGridLanesItemInfo],
        layouts: &[Layout],
        is_last: bool,
    ) -> Option<f32> {
        let turn = if is_last { -1.0 } else { 1.0 };
        let items = self.items_in_flow(lanes);
        // What is at the edge of each column: one with a baseline before others
        let mut at_edge: HashMap<u16, (bool, f32, f32)> = HashMap::default();
        for ((item, layout), place) in items.iter().zip(layouts).zip(places) {
            let (top, height) = (layout.location.y, layout.size.height);
            let own = self.baseline_along(lanes, *item, height, is_last);
            let edge = match is_last {
                true => top + height + layout.margin.bottom,
                false => top - layout.margin.top,
            };
            let baseline = top + own.unwrap_or(height);
            let found = (own.is_none(), turn * edge, turn * baseline);
            for column in place.start..place.end {
                let known = at_edge.entry(column).or_insert(found);
                if (found.0, found.1) < (known.0, known.1) {
                    *known = found;
                }
            }
        }
        let has_any = at_edge.values().any(|found| !found.0);
        let found = at_edge.values().filter(|found| found.0 != has_any);
        let baselines = found.map(|found| found.2);
        baselines.reduce(f32::min).map(|found| turn * found)
    }
}

/// The first and the last of the columns or the rows each of the items of a grid is in, by their numbers
pub(super) fn tracks_of(info: &DetailedGridInfo<String>, axis: usize) -> Vec<(usize, usize)> {
    let tracks = info.items.iter().map(|item| match axis {
        0 => (item.column_start, item.column_end),
        _ => (item.row_start, item.row_end),
    });
    tracks
        .map(|(start, end)| (usize::from(start), usize::from(end).saturating_sub(1)))
        .collect()
}

/// Whether the baselines made of the items of `container` are their middles
fn is_central(container: &Node) -> bool {
    container
        .style()
        .is_some_and(|style| stands_on_middles(style))
}

/// Whether the lines of a box in `frame` have their under side where its block axis starts
fn is_over_its_start(frame: Frame) -> bool {
    crate::node::LineSpace::is_upside_down(frame)
}

fn is_floated(node: &Node) -> bool {
    use acss::properties::keywords::Float;
    node.style()
        .is_some_and(|style| *style.groups.float() != Float::None)
}

/// Whether `node` is a control whose text stays where it is
fn is_whole_control(node: &Node) -> bool {
    node.layout_flags()
        .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT)
}

impl LayoutPassState<'_> {
    /// Lays out the flex or grid container `node_id` with `algorithm`, its items level by their baselines
    /// where Taffy does not know how
    pub(super) fn lay_out_level(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
        algorithm: fn(&mut Self, taffy::NodeId, LayoutInput) -> LayoutOutput,
    ) -> LayoutOutput {
        let container = dom_node_id(node_id);
        let mut wishes = match inputs.run_mode {
            RunMode::PerformHiddenLayout => Vec::new(),
            _ => self.wishes(container),
        };
        // (rows that are those of several grids are found with the items of all of them)
        if !wishes.is_empty() {
            let others = self.levels_with_others(container);
            wishes.retain(|wish| !others[wish.axis]);
        }
        let frame = self.nodes[container].writing_mode();
        let is_plain = wishes.is_empty()
            || BaseDocument::are_known_to_taffy(frame, &wishes)
            || finds_width(inputs) && wishes.iter().all(|wish| wish.axis == 1);
        if is_plain {
            let mut output = algorithm(self, node_id, inputs);
            self.correct_baseline(container, inputs, &mut output);
            return output;
        }
        self.put_at_sides(frame, &wishes);
        for axis in 0..2 {
            if wishes.iter().any(|wish| wish.axis == axis) {
                self.find_sides(node_id, inputs, algorithm, &wishes, axis);
            }
        }
        let mut output = algorithm(self, node_id, inputs);
        self.forget_sides(&wishes);
        if inputs.run_mode == RunMode::PerformLayout && output.baselines.first.is_some() {
            let first = self.baseline_of_items(&self.nodes[container], false);
            output.baselines.first = first.or(output.baselines.first);
        }
        output
    }

    pub(super) fn forget_sides(&mut self, wishes: &[Wish]) {
        for wish in wishes {
            self.levels.sides.remove(&wish.item);
        }
    }

    /// Puts the items of `wishes` in a container in `frame` at the sides they are level from
    pub(super) fn put_at_sides(&mut self, frame: Frame, wishes: &[Wish]) {
        let is_rtl = frame.direction() == Direction::Rtl;
        for wish in wishes {
            let is_end = wish.is_laid_out_far() != (wish.axis == 0 && is_rtl);
            let side = LevelSide {
                is_far: wish.is_laid_out_far(),
                alignment: match is_end {
                    true => AlignItems::END,
                    false => AlignItems::START,
                },
                margin: None,
            };
            let sides = self.levels.sides.entry(wish.item).or_default();
            sides[wish.axis] = Some(side);
        }
    }

    /// Gives a block container whose first box is a scroll container without a line the baseline of
    /// what is after it, where Taffy takes the bottom of that box
    pub(super) fn leave_out_empty_scrollers(&self, id: taffy::NodeId, output: &mut LayoutOutput) {
        if output.baselines.first.is_none() {
            return;
        }
        let node = &self.nodes[dom_node_id(id)];
        let mut left_out = false;
        let mut first = None;
        for &child in node.layout_children.borrow().iter().flatten() {
            let child = &self.nodes[child];
            if child.is_out_of_flow() || child.taffy_display() == Display::None || is_floated(child)
            {
                continue;
            }
            let own = child.layout_data().baselines.first;
            if own.is_some() && !left_out {
                return;
            }
            let scrolls = self
                .layout_style_of(child)
                .overflow()
                .y
                .is_scroll_container();
            if let Some(own) = own {
                let layout = child.unrounded_layout();
                let own = match scrolls {
                    true => own.clamp(0.0, layout.size.height.max(0.0)),
                    false => own,
                };
                first = Some(layout.location.y + own);
                break;
            }
            left_out |= scrolls;
        }
        if left_out {
            output.baselines.first = first;
        }
    }

    /// Gives a flex container whose items or lines are laid out from the end, or one that is vertical, the
    /// baseline of what is first in it, where Taffy takes that of its first item, or its bottom
    fn correct_baseline(&self, container: NodeId, inputs: LayoutInput, output: &mut LayoutOutput) {
        let node = &self.nodes[container];
        if inputs.run_mode != RunMode::PerformLayout
            || output.baselines.first.is_none()
            || !matches!(node.taffy_display(), Display::Flex | Display::Grid)
        {
            return;
        }
        let style = self.layout_style_of(node);
        let is_reversed = node.taffy_display() == Display::Flex
            && (style.flex_wrap() == FlexWrap::WrapReverse
                || matches!(
                    style.flex_direction(),
                    FlexDirection::RowReverse | FlexDirection::ColumnReverse
                ));
        if is_reversed || node.writing_mode().swaps_axes() {
            let first = self.baseline_of_items(node, false);
            output.baselines.first = first.or(output.baselines.first);
        }
    }

    /// Finds how much margin those of `wishes` along `axis` have to be level
    fn find_sides(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
        algorithm: fn(&mut Self, taffy::NodeId, LayoutInput) -> LayoutOutput,
        wishes: &[Wish],
        axis: usize,
    ) {
        let container = dom_node_id(node_id);
        self.levels.notes.push(Notes {
            container,
            layouts: HashMap::default(),
            tracks: None,
        });
        let looked_at = LayoutInput {
            run_mode: RunMode::PerformLayout,
            axis: taffy::RequestedAxis::Both,
            ..inputs
        };
        algorithm(self, node_id, looked_at);
        let Some(notes) = self.levels.notes.pop() else {
            return;
        };
        let node = &self.nodes[container];
        let items = self.items_in_flow(node);
        let layouts: Vec<Layout> = (items.iter())
            .map(|item| notes.layouts.get(item).copied().unwrap_or_default())
            .collect();
        let tracks: Vec<(usize, usize)> = match notes.tracks {
            Some([columns, _]) if axis == 0 => columns,
            Some([_, rows]) => rows,
            None => {
                let (lines, _) = self.flex_lines_of(node, &layouts);
                lines.into_iter().map(|line| (line, line)).collect()
            }
        };
        let wishes = wishes.iter().filter(|wish| wish.axis == axis);
        self.set_margins(container, wishes, &layouts, &tracks);
    }

    /// Gives each of `wishes`, along one axis, as much margin as puts it level with the others in its line or its
    /// track: where the items are and which they are in, is in `layouts` and `tracks`
    pub(super) fn set_margins<'a>(
        &mut self,
        container: NodeId,
        wishes: impl Iterator<Item = &'a Wish>,
        layouts: &[Layout],
        tracks: &[(usize, usize)],
    ) {
        let node = &self.nodes[container];
        let mut furthest: HashMap<(usize, bool), f32> = HashMap::default();
        let mut found = Vec::new();
        for wish in wishes {
            let (Some(layout), Some(tracks)) = (layouts.get(wish.index), tracks.get(wish.index))
            else {
                continue;
            };
            let margin = layout.margin;
            let is_far = wish.is_laid_out_far();
            let (margin, track) = match (wish.axis, is_far) {
                (0, false) => (margin.left, tracks.0),
                (0, true) => (margin.right, tracks.1),
                (_, false) => (margin.top, tracks.0),
                (_, true) => (margin.bottom, tracks.1),
            };
            let distance = margin + self.baseline_of(node, wish, layout);
            let group = (track, is_far);
            let most = furthest.entry(group).or_insert(distance);
            *most = most.max(distance);
            found.push((wish.item, wish.axis, group, margin, distance));
        }
        for (item, axis, group, margin, distance) in found {
            let sides = self.levels.sides.entry(item).or_default();
            if let (Some(side), Some(most)) = (&mut sides[axis], furthest.get(&group)) {
                side.margin = Some(margin + most - distance);
            }
        }
    }

    /// Which side of its line or area the item `node` is at to be level with others
    pub(super) fn level_of(&self, node: NodeId) -> [Option<LevelSide>; 2] {
        match self.levels.sides.is_empty() {
            true => [None; 2],
            false => self.levels.sides.get(&node).copied().unwrap_or_default(),
        }
    }

    /// Takes where the item `node_id` is, where that is only looked at
    pub(super) fn note_level(&mut self, node_id: taffy::NodeId, layout: &Layout) -> bool {
        let id = dom_node_id(node_id);
        let Some(notes) = self.levels.notes.last() else {
            return false;
        };
        if self.nodes[id].layout_parent.get() != Some(notes.container) {
            return false;
        }
        if let Some(notes) = self.levels.notes.last_mut() {
            notes.layouts.insert(id, *layout);
        }
        true
    }

    /// Keeps what Taffy tells of the tracks of `node_id`, where they are only looked at
    pub(super) fn note_tracks(
        &mut self,
        node_id: taffy::NodeId,
        info: DetailedGridInfo<String>,
    ) -> Option<DetailedGridInfo<String>> {
        let notes = self.levels.notes.last_mut();
        match notes.filter(|notes| notes.container == dom_node_id(node_id)) {
            Some(notes) => {
                notes.tracks = Some([tracks_of(&info, 0), tracks_of(&info, 1)]);
                None
            }
            None => Some(info),
        }
    }

    /// The same for lanes
    pub(super) fn note_lanes(
        &mut self,
        node_id: taffy::NodeId,
        info: DetailedGridLanesInfo<String>,
    ) -> Option<DetailedGridLanesInfo<String>> {
        let Some(notes) = self.levels.notes.last_mut() else {
            return Some(info);
        };
        if notes.container != dom_node_id(node_id) {
            return Some(info);
        }
        let tracks = info.items.iter().map(|item| {
            let last = usize::from(item.end).saturating_sub(1);
            (usize::from(item.start), last)
        });
        let tracks: Vec<_> = tracks.collect();
        notes.tracks = Some([tracks.clone(), tracks]);
        None
    }

    /// Whether what is found of the container `node` is only looked at
    pub(super) fn is_looked_at(&self, node: NodeId) -> bool {
        let notes = self.levels.notes.last();
        notes.is_some_and(|notes| notes.container == node)
    }
}

#[cfg(test)]
mod tests;
