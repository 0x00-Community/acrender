//! Grids that share their tracks with the grids in them (`subgrid`, css-grid-2 §9), which Taffy does not
//! know.
//!
//! Such a grid is laid out in steps, each a run of Taffy's algorithm:
//!
//! 1. where the items go, with nothing in them;
//! 2. its columns. The items of a subgrid of the columns are among its own here, each in the columns it
//!    is in, with what the subgrid has around it (its margins, borders and padding, and half of what its
//!    gaps are larger) as margins. The subgrid itself is as wide as that;
//! 3. its rows, in the same way, once the columns are known;
//! 4. all of it, in the tracks found. A subgrid is lent those it spans, as tracks of its own.
//!
//! Only the last lays anything out for good.

use crate::maps::{HashMap, HashSet};
use std::cell::{Ref, RefCell};
use std::sync::Arc;

use acss::values::flex::GapOf;
use acss_taffy::{BorrowedTracks, GridPart, convert};
use taffy::{
    AvailableSpace, BoxGenerationMode, CoreStyle as _, DetailedGridInfo, DetailedGridItemsInfo,
    DetailedLayoutInfo, Direction, GridContainerStyle as _, GridItemStyle as _, Layout,
    LayoutGridContainer as _, LayoutInput, LayoutOutput, LayoutPartialTree as _, Line, Overflow,
    Rect, RequestedAxis, ResolveOrZero as _, RunMode, Size, SizingMode, TraversePartialTree as _,
    compute_grid_layout,
};

use super::flex::{finds_width, with_width};
use super::level::{Wish, tracks_of};
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};
use crate::{BaseDocument, NodeId};

#[cfg(test)]
mod tests;

type Tracks = taffy::DetailedGridTracksInfo<String>;
type Known<'a> = [Option<&'a Tracks>; 2];
/// The columns and rows a grid has from the one around it
type Borrowed = [Option<Arc<BorrowedTracks>>; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Places,
    Columns,
    Rows,
    Whole,
}

/// A named area, along one axis
#[derive(Clone, Debug, PartialEq)]
struct Area {
    name: String,
    lines: Line<u16>,
}

/// What a subgrid is lent
#[derive(Clone, Debug, Default, PartialEq)]
struct Lent {
    /// Its columns and its rows, where it has none of its own
    tracks: Borrowed,
    /// The names of their lines
    names: [Vec<Vec<String>>; 2],
    areas: [Vec<Area>; 2],
    /// How large they are
    sizes: [Vec<f32>; 2],
    /// Where in their areas the items in it are that are aligned by their baselines, with others that may be in
    /// other grids
    tops: Vec<LevelItem>,
}

/// How far from a side of its area an item is that is aligned by its baseline, on the page
#[derive(Clone, Copy, Debug, PartialEq)]
struct LevelItem {
    item: NodeId,
    from: Rect<Option<f32>>,
}

/// The lines of a grid along one axis, from 1 for the first there is
struct Axis {
    /// How many tracks there are before the first explicit one
    before: u16,
    explicit: u16,
    names: Vec<Vec<String>>,
    areas: Vec<Area>,
    gap: f32,
}

impl Axis {
    /// The number a style has for `line`
    fn number(&self, line: u16, is_fixed: bool) -> i16 {
        let line = i32::from(line);
        let (before, explicit) = (i32::from(self.before), i32::from(self.explicit));
        let number = match (is_fixed, line > before) {
            (true, _) => line,
            (false, true) => line - before,
            (false, false) => line - before - explicit - 2,
        };
        number.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
    }

    fn numbers(&self, lines: Line<u16>, is_fixed: bool) -> Line<i16> {
        lines.map(|line| self.number(line, is_fixed))
    }
}

/// An item and where it goes
#[derive(Clone, Copy)]
struct Placed {
    id: NodeId,
    lines: [Line<u16>; 2],
    /// Whether it is a subgrid, along the columns and along the rows
    subs: [bool; 2],
    /// Whether its own columns are along the rows
    swaps: bool,
}

impl Placed {
    /// Which of its own axes is along `axis`
    fn own_axis(&self, axis: usize) -> usize {
        axis ^ usize::from(self.swaps)
    }
}

/// Where the items of a grid go
struct Plan {
    grid: NodeId,
    axes: [Axis; 2],
    items: Vec<Placed>,
}

impl Plan {
    fn has_subgrids(&self, axis: usize) -> bool {
        self.items.iter().any(|item| item.subs[axis])
    }
}

/// An item while a step runs
#[derive(Default)]
struct Item {
    part: GridPart,
    /// Whether only what is around its content counts, across and down
    empty: [bool; 2],
    /// Whether that is all in its margins
    is_edge: bool,
    lent: Option<Lent>,
    /// The first of its rows
    row: u16,
}

/// A run of Taffy's algorithm over a grid
struct Run {
    grid: NodeId,
    step: Step,
    /// The items, and those of the subgrids
    children: RefCell<Vec<NodeId>>,
    items: HashMap<NodeId, Item>,
    tracks: Borrowed,
    info: Option<DetailedGridInfo<String>>,
    /// Where each item starts across and how wide it is
    widths: HashMap<NodeId, (f32, f32)>,
    /// Those aligned by their baselines in its rows
    level: HashSet<NodeId>,
    /// Where they start
    tops: Vec<(NodeId, f32)>,
    /// Where they are, where that is looked at
    layouts: HashMap<NodeId, Layout>,
}

impl Run {
    fn new(step: Step, plan: &Plan, tracks: Borrowed) -> Self {
        let items = plan.items.iter().map(|placed| {
            let numbers =
                |axis: usize| plan.axes[axis].numbers(placed.lines[axis], tracks[axis].is_some());
            let part = GridPart {
                lines: [Some(numbers(0)), Some(numbers(1))],
                fills: placed.subs,
                ..GridPart::default()
            };
            let empty = match step {
                Step::Places => [true, true],
                Step::Columns => [placed.subs[0], true],
                Step::Rows => [false, placed.subs[1]],
                Step::Whole => [false, false],
            };
            let item = Item {
                part,
                empty,
                is_edge: false,
                lent: None,
                row: placed.lines[1].start,
            };
            (placed.id, item)
        });
        Self {
            grid: plan.grid,
            step,
            items: items.collect(),
            children: RefCell::new(plan.items.iter().map(|item| item.id).collect()),
            tracks,
            info: None,
            widths: HashMap::default(),
            level: HashSet::default(),
            tops: Vec::new(),
            layouts: HashMap::default(),
        }
    }

    fn set_lent(&mut self, item: NodeId, lent: Lent) {
        if let Some(item) = self.items.get_mut(&item) {
            item.lent = Some(lent);
        }
    }
}

/// The grids that share their tracks in a layout pass
#[derive(Default)]
pub(super) struct SharedTracks {
    runs: Vec<Run>,
    lent: HashMap<NodeId, Lent>,
}

/// What a step found
struct Found {
    tracks: Tracks,
    widths: HashMap<NodeId, (f32, f32)>,
    tops: Vec<LevelItem>,
    size: Size<f32>,
}

/// A subgrid whose items are among those of a grid around it
struct Sub {
    placed: Placed,
    lent: Lent,
    /// Where it is in that grid, along the tracks
    lines: Line<u16>,
    /// What is around it there besides its own margins
    around: Line<f32>,
    /// Where its border box starts the other way, and how large it is
    from: f32,
    size: Option<f32>,
    /// How large the area is that it is in
    room: Option<f32>,
    /// Whether its own columns are along the rows of that grid
    swaps: bool,
}

/// The grid that finds its tracks, and where the subgrid is in it that is one of its items
struct Top<'a> {
    axis: usize,
    along: &'a Axis,
    is_descending: bool,
    /// Its lines the other way
    across: Line<i16>,
    /// Where those are, once that is known
    area: Option<Line<f32>>,
}

const NOWHERE: Line<f32> = Line {
    start: 0.0,
    end: 0.0,
};

fn light(mut inputs: LayoutInput) -> LayoutInput {
    inputs.run_mode = RunMode::PerformLayout;
    inputs.axis = RequestedAxis::Both;
    inputs
}

/// To find the tracks of a subgrid that is `width` wide in an area of `area`
fn inputs_of(width: Option<f32>, area: Option<f32>) -> LayoutInput {
    LayoutInput {
        run_mode: RunMode::PerformLayout,
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        known_dimensions: Size {
            width,
            height: None,
        },
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: Size {
            width: area,
            height: None,
        },
        available_space: Size {
            width: area.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: Line::FALSE,
    }
}

/// Where the tracks between `lines` are, from the first to the last of them on the page
fn tracks_between(tracks: &Tracks, lines: Line<u16>, is_descending: bool) -> Vec<Line<f32>> {
    let between = usize::from(lines.start) - 1..usize::from(lines.end) - 1;
    let mut found = tracks.positions.get(between).unwrap_or_default().to_vec();
    if is_descending {
        found.reverse();
    }
    found
}

/// Where the area between `lines` is
fn area_between(tracks: &Tracks, lines: Line<u16>, is_descending: bool) -> Line<f32> {
    let tracks = tracks_between(tracks, lines, is_descending);
    Line {
        start: tracks.first().map_or(0.0, |track| track.start),
        end: tracks.last().map_or(0.0, |track| track.end),
    }
}

/// The lines `item` is between along `axis`, of those a subgrid that is lent `lent` has
fn lines_within(
    info: Option<&DetailedGridInfo<String>>,
    lent: &Lent,
    axis: usize,
    item: &DetailedGridItemsInfo,
) -> Line<u16> {
    let (start, end) = match axis {
        0 => (item.column_start, item.column_end),
        _ => (item.row_start, item.row_end),
    };
    let Some(borrowed) = &lent.tracks[axis] else {
        return Line { start, end };
    };
    let before = info.map_or(0, |info| match axis {
        0 => info.columns.negative_implicit_tracks,
        _ => info.rows.negative_implicit_tracks,
    });
    let count = borrowed.count.max(1);
    let start = start.saturating_sub(before).clamp(1, count);
    let end = end.saturating_sub(before).clamp(start + 1, count + 1);
    Line { start, end }
}

impl Lent {
    /// Where the tracks lent along `axis` are, the first of them on the page at `from`
    fn laid_out(&self, axis: usize, from: f32, is_descending: bool) -> Tracks {
        let gap = self.tracks[axis].as_ref().map_or(0.0, |tracks| tracks.gap);
        let mut at = from;
        let mut place = |size: &f32| {
            let start = at;
            at += size + gap;
            Line {
                start,
                end: start + size,
            }
        };
        let sizes = self.sizes[axis].iter();
        let mut positions = match is_descending {
            true => sizes.rev().map(&mut place).collect::<Vec<_>>(),
            false => sizes.map(place).collect(),
        };
        if is_descending {
            positions.reverse();
        }
        Tracks {
            positions,
            ..no_tracks()
        }
    }
}

impl BaseDocument {
    /// Whether the item `child` of `grid` is a subgrid, along the columns and along the rows
    pub(super) fn subs_of(&self, grid: NodeId, child: NodeId) -> [bool; 2] {
        let (grid, child) = (&self.nodes[grid], &self.nodes[child]);
        let none = [false, false];
        let Some(style) = child.style() else {
            return none;
        };
        let g = &style.groups;
        let mut subs = [
            acss_taffy::is_subgrid(g.grid_template_columns()),
            acss_taffy::is_subgrid(g.grid_template_rows()),
        ];
        if subs == none
            || child.is_out_of_flow()
            || child.taffy_display() != taffy::Display::Grid
            || g.container_type().size.is_some()
        {
            return none;
        }
        let containment = style.containment();
        if containment.layout || containment.paint {
            return none;
        }
        if self.swaps(grid.id, child.id) {
            subs.reverse();
        }
        subs
    }

    /// Whether the columns of `child` are along the rows of `grid`
    fn swaps(&self, grid: NodeId, child: NodeId) -> bool {
        let swaps = |id: NodeId| self.nodes[id].writing_mode().swaps_axes();
        swaps(grid) != swaps(child)
    }

    /// What `grid-template-rows` (or `-columns`) of `node` says once it is laid out as a subgrid of those:
    /// `subgrid` and the names it gives each of its lines (css-grid-2 §9.1)
    pub(crate) fn names_of_subgrid(&self, node: NodeId, rows: bool) -> Option<String> {
        use acss::values::grid::{ComputedGridTemplate, GridTemplateOf, NameItem};
        let node = &self.nodes[node];
        let parent = node.layout_parent.get()?;
        let subs = self.subs_of(parent, node.id);
        let is_sub = subs[usize::from(rows != self.swaps(parent, node.id))];
        let tracks = match &node.element_data()?.detailed_layout_info {
            DetailedLayoutInfo::Grid(info) if rows => &info.rows,
            DetailedLayoutInfo::Grid(info) => &info.columns,
            _ => return None,
        };
        if !is_sub || self.nodes[parent].taffy_display() != taffy::Display::Grid {
            return None;
        }
        let g = &node.style()?.groups;
        let template = match rows {
            true => g.grid_template_rows(),
            false => g.grid_template_columns(),
        };
        let mut names = vec![Vec::new(); tracks.positions.len() + 1];
        acss_taffy::add_names(template, &mut names);
        let names = names.into_iter().map(NameItem::Names).collect();
        let template: ComputedGridTemplate = GridTemplateOf::Subgrid(names);
        Some(acss::values::ToCss::css(&template))
    }
}

impl LayoutPassState<'_> {
    /// Whether the grid `node_id` has its tracks of the one around it, or lends its own
    pub(super) fn shares_tracks(&self, node_id: taffy::NodeId) -> bool {
        let id = dom_node_id(node_id);
        if self.shared.lent.contains_key(&id) {
            return true;
        }
        let children = self.nodes[id].layout_children.borrow();
        (children.iter().flatten()).any(|&child| self.subs_of(id, child) != [false, false])
    }

    /// Does what `f` does in the axes of `id`
    fn in_axes_of<T>(&mut self, id: NodeId, f: impl FnOnce(&mut Self) -> T) -> T {
        #[cfg(feature = "writing-mode")]
        {
            let own = self.layout_wm_of(id);
            let before = std::mem::replace(&mut self.layout_wm, own);
            let is_inline = std::mem::replace(&mut self.current_align_axis_is_inline, false);
            let result = f(self);
            self.layout_wm = before;
            self.current_align_axis_is_inline = is_inline;
            result
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = id;
            f(self)
        }
    }

    /// Whether the lines of `id` go to the left or up, in the axes of the grid whose algorithm runs
    fn is_descending(&self, id: NodeId, axis: usize) -> bool {
        let own = self.nodes[id].writing_mode().0;
        match axis {
            0 => self.frame().direction_of(own) == Direction::Rtl,
            _ => self.frame().block_start_is_reversed(own),
        }
    }

    /// What the subgrid `id` has around its content, its margins too, in the axes of the grid whose
    /// algorithm runs and in an area `width` wide
    fn edges_of(&self, id: NodeId, subs: [bool; 2], width: Option<f32>) -> Rect<f32> {
        let mut style = self.child_layout_style(&self.nodes[id]);
        style.part.fills = subs;
        self.margins_of(id, subs, width) + self.box_edges(&style, width)
    }

    fn margins_of(&self, id: NodeId, subs: [bool; 2], width: Option<f32>) -> Rect<f32> {
        let mut style = self.child_layout_style(&self.nodes[id]);
        style.part.fills = subs;
        style.margin().resolve_or_zero(width, resolve_calc_value)
    }

    /// Its padding, borders and scrollbars
    fn box_edges(
        &self,
        style: &super::taffy_style::LayoutStyle<'_>,
        width: Option<f32>,
    ) -> Rect<f32> {
        let mut edges = style.padding().resolve_or_zero(width, resolve_calc_value)
            + style.border().resolve_or_zero(width, resolve_calc_value);
        let bar = style.scrollbar_width();
        if style.overflow().y == Overflow::Scroll {
            match style.direction() {
                Direction::Ltr => edges.right += bar,
                Direction::Rtl => edges.left += bar,
            }
        }
        if style.overflow().x == Overflow::Scroll {
            edges.bottom += bar;
        }
        edges
    }

    fn run_step(&mut self, inputs: LayoutInput, run: Run) -> (LayoutOutput, Run) {
        let grid = taffy_node_id(run.grid);
        self.shared.runs.push(run);
        let output = compute_grid_layout(self, grid, inputs);
        let run = self.shared.runs.pop();
        (output, run.expect("a run ends once"))
    }

    /// Finds rows with their items level by their baselines, also where Taffy does not know how
    fn run_rows(&mut self, inputs: LayoutInput, mut run: Run) -> (LayoutOutput, Run) {
        let grid = run.grid;
        let frame = self.nodes[grid].writing_mode();
        let items: Vec<NodeId> = run.children.borrow().clone();
        let wishes = items.iter().enumerate().flat_map(|(index, &item)| {
            let around = self.nodes[item].layout_parent.get();
            let is_empty = run.items.get(&item).is_none_or(|item| item.empty[1]);
            let around = around.filter(|_| !is_empty).map(|id| &self.nodes[id]);
            let wishes = around.map(|around| self.wishes_of(item, index, around, frame));
            wishes.into_iter().flatten().filter(|wish| wish.axis == 1)
        });
        let wishes: Vec<Wish> = wishes.collect();
        run.level = wishes.iter().map(|wish| wish.item).collect();
        // (Taffy takes the alignment of an item in a grid across this one for that along the other axis)
        let is_across = |wish: &Wish| {
            let around = self.nodes[wish.item].layout_parent.get();
            around
                .is_some_and(|id| self.nodes[id].writing_mode().swaps_axes() != frame.swaps_axes())
        };
        if BaseDocument::are_known_to_taffy(frame, &wishes) && !wishes.iter().any(is_across) {
            return self.run_step(inputs, run);
        }
        self.put_at_sides(frame, &wishes);
        let (_, mut run) = self.run_step(inputs, run);
        let layouts = items.iter().map(|item| run.layouts.get(item).copied());
        let layouts: Vec<Layout> = layouts.map(Option::unwrap_or_default).collect();
        let tracks = run.info.take().map(|info| tracks_of(&info, 1));
        self.set_margins(grid, wishes.iter(), &layouts, &tracks.unwrap_or_default());
        run.tops.clear();
        let found = self.run_step(inputs, run);
        self.forget_sides(&wishes);
        found
    }

    /// Which of the tracks of the grid `id` are found with the items of other grids level with its own: those
    /// that are rows of a grid around it, and its rows where they are those of a grid in it
    pub(super) fn levels_with_others(&self, id: NodeId) -> [bool; 2] {
        let node = &self.nodes[id];
        let around = node.layout_parent.get().map(|id| &self.nodes[id]);
        let swaps = around.is_some_and(|around| {
            around.writing_mode().swaps_axes() != node.writing_mode().swaps_axes()
        });
        let mut levels = [false; 2];
        let lent = self.shared.lent.get(&id);
        levels[usize::from(!swaps)] =
            lent.is_some_and(|lent| lent.tracks[usize::from(!swaps)].is_some());
        let children = node.layout_children.borrow();
        levels[1] |= (children.iter().flatten()).any(|&child| self.subs_of(id, child)[1]);
        levels
    }

    /// Lays out a grid that shares tracks
    pub(super) fn lay_out_shared_tracks(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let id = dom_node_id(node_id);
        let lent = self.shared.lent.get(&id).cloned().unwrap_or_default();
        let plan = self.plan(id, inputs, &lent);
        let mut tracks = lent.tracks.clone();
        let asked = inputs;
        let mut inputs = inputs;
        let (mut columns, mut rows) = (None, None);
        if plan.has_subgrids(0) || plan.has_subgrids(1) {
            let found = self.find_columns(inputs, &plan, &lent, None);
            if finds_width(inputs) {
                let width = found.size.width;
                return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
            }
            inputs = with_width(inputs, found.size.width);
            // (gaps beside a track that is gone are gone too, which tracks of a size do not say)
            if tracks[0].is_none() && found.tracks.collapsed_tracks.is_empty() {
                tracks[0] = Some(self.fixed(&plan, 0, &found.tracks, found.size));
            }
            columns = Some(found);
        }
        if plan.has_subgrids(1)
            && let Some(columns) = &mut columns
        {
            let mut found = self.find_rows(inputs, &plan, &lent, &tracks, columns);
            if inputs.run_mode == RunMode::PerformLayout
                && lent.tracks[0].is_none()
                && tracks[0].is_some()
                && found.tracks.collapsed_tracks.is_empty()
                && self.has_items_by_height(node_id)
            {
                // (items may be as wide as they are high)
                let rows = self.fixed(&plan, 1, &found.tracks, found.size);
                let rows = Some((&rows, &found.tracks));
                *columns = self.find_columns(asked, &plan, &lent, rows);
                inputs = with_width(inputs, columns.size.width);
                tracks[0] = Some(self.fixed(&plan, 0, &columns.tracks, columns.size));
                found = self.find_rows(inputs, &plan, &lent, &tracks, columns);
            }
            if inputs.run_mode == RunMode::ComputeSize {
                return LayoutOutput::from_outer_size(found.size);
            }
            if inputs.known_dimensions.height.is_none() {
                inputs.known_dimensions.height = Some(found.size.height);
                inputs.known_dimensions_are_definite.height = false;
            }
            if tracks[1].is_none() && found.tracks.collapsed_tracks.is_empty() {
                tracks[1] = Some(self.fixed(&plan, 1, &found.tracks, found.size));
            }
            rows = Some(found);
        }
        let mut tops = lent.tops.clone();
        for top in rows.iter().flat_map(|rows| &rows.tops) {
            if !tops.iter().any(|known| known.item == top.item) {
                tops.push(*top);
            }
        }
        let mut run = Run::new(Step::Whole, &plan, tracks);
        let frame = self.nodes[id].writing_mode();
        for item in &plan.items {
            if let Some(top) = tops.iter().find(|top| top.item == item.id)
                && let Some(item) = run.items.get_mut(&item.id)
            {
                let from = frame.logical_rect(top.from);
                let near = frame.direction() == Direction::Ltr;
                let side = |near: bool| match near {
                    true => taffy::AlignItems::START,
                    false => taffy::AlignItems::END,
                };
                item.part.at = [
                    from.left
                        .or(from.right)
                        .map(|_| side(from.left.is_some() == near)),
                    from.top.or(from.bottom).map(|_| side(from.top.is_some())),
                ];
                item.part.margin = Some(from.map(|from| from.unwrap_or(0.0)));
            }
            if item.subs != [false, false] {
                let known = [
                    columns.as_ref().map(|found| &found.tracks),
                    rows.as_ref().map(|found| &found.tracks),
                ];
                let mut lent = self.lent_to(&plan, item, known);
                lent.tops.clone_from(&tops);
                run.set_lent(item.id, lent);
            }
        }
        let (output, run) = self.run_step(inputs, run);
        if let Some(mut info) = run.info {
            if let Some(columns) = columns {
                info.columns = columns.tracks;
            }
            if let Some(rows) = rows {
                info.rows = rows.tracks;
            }
            if let Some(element) = self.nodes[id].element_data_mut() {
                element.detailed_layout_info = DetailedLayoutInfo::Grid(Box::new(info));
            }
        }
        output
    }

    /// Lends the item `child` of the grid `node_id`, where it is a subgrid, the tracks it spans before
    /// any is known, for it to be measured
    pub(super) fn lend_before_steps(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
        child: NodeId,
    ) {
        let id = dom_node_id(node_id);
        if self.subs_of(id, child) == [false, false] {
            return;
        }
        let lent = self.shared.lent.get(&id).cloned().unwrap_or_default();
        let plan = self.plan(id, inputs, &lent);
        if let Some(item) = plan.items.iter().find(|item| item.id == child) {
            let lent = self.lent_to(&plan, item, [None, None]);
            self.lend(child, lent);
        }
    }

    fn lend(&mut self, id: NodeId, lent: Lent) {
        if self.shared.lent.get(&id) != Some(&lent) {
            self.nodes[id].clear_layout_cache();
            self.shared.lent.insert(id, lent);
        }
    }

    /// The tracks found, to lay the grid out with
    fn fixed(
        &self,
        plan: &Plan,
        axis: usize,
        found: &Tracks,
        size: Size<f32>,
    ) -> Arc<BorrowedTracks> {
        let sizes = found.positions.iter();
        let sizes = sizes.map(|track| Some(track.end - track.start));
        let sizes = sizes.collect::<Vec<_>>();
        let gap = self.gap_of(plan.grid, axis, size.map(Some));
        Arc::new(BorrowedTracks::new(&sizes, &plan.axes[axis].names, gap))
    }

    /// The gaps of a grid of its own tracks, whose border box is as large as `size`
    fn gap_of(&self, grid: NodeId, axis: usize, size: Size<Option<f32>>) -> f32 {
        let style = self.get_core_container_style(taffy_node_id(grid));
        let edges = self.box_edges(&style, size.width).sum_axes();
        let content = Size {
            width: size.width.map(|width| (width - edges.width).max(0.0)),
            height: size.height.map(|height| (height - edges.height).max(0.0)),
        };
        let gap = style.gap().resolve_or_zero(content, resolve_calc_value);
        match axis {
            0 => gap.width,
            _ => gap.height,
        }
    }

    /// Finds where the items of `id` go, which is lent `lent`
    fn plan(&mut self, id: NodeId, inputs: LayoutInput, lent: &Lent) -> Plan {
        let children = self.child_ids(taffy_node_id(id)).map(dom_node_id);
        let children = children.collect::<Vec<_>>().into_iter().filter(|&child| {
            let style = self.child_layout_style(&self.nodes[child]);
            style.box_generation_mode() != BoxGenerationMode::None
                && !style.position().is_out_of_flow()
        });
        let children = children.collect::<Vec<_>>();
        let items = children.iter().filter_map(|&child| {
            let subs = self.subs_of(id, child);
            if subs == [false, false] {
                return None;
            }
            let g = &self.nodes[child].style()?.groups;
            let mut templates = [g.grid_template_columns(), g.grid_template_rows()];
            if self.swaps(id, child) {
                templates.reverse();
            }
            let span = |axis: usize| subs[axis].then(|| acss_taffy::span_of_names(templates[axis]));
            let part = GridPart {
                spans: [span(0), span(1)],
                ..GridPart::default()
            };
            Some((
                child,
                Item {
                    part,
                    ..Item::default()
                },
            ))
        });
        let run = Run {
            grid: id,
            step: Step::Places,
            items: items.collect(),
            children: RefCell::new(children.clone()),
            tracks: lent.tracks.clone(),
            info: None,
            widths: HashMap::default(),
            level: HashSet::default(),
            tops: Vec::new(),
            layouts: HashMap::default(),
        };
        let (_, mut run) = self.run_step(light(inputs), run);
        if self.keep_within(&children, lent, &mut run) {
            run.info = None;
            (_, run) = self.run_step(light(inputs), run);
        }
        let info = run.info.as_ref();
        let style = self.nodes[id].style();
        let areas =
            style.map(|style| convert::grid_template_areas(style.groups.grid_template_areas()));
        let areas = areas.unwrap_or_default();
        let axis = |axis: usize| {
            let tracks = info.map(|info| match axis {
                0 => &info.columns,
                _ => &info.rows,
            });
            let own = areas.iter().map(|area| {
                let (start, end) = match axis {
                    0 => (area.column_start, area.column_end),
                    _ => (area.row_start, area.row_end),
                };
                (area.name.clone(), Line { start, end })
            });
            if let Some(borrowed) = &lent.tracks[axis] {
                let last = borrowed.count + 1;
                let own = own.filter(|(_, lines)| lines.start < last);
                let own = own.map(|(name, lines)| Area {
                    name,
                    lines: Line {
                        start: lines.start,
                        end: lines.end.min(last),
                    },
                });
                return Axis {
                    before: 0,
                    explicit: borrowed.count,
                    names: lent.names[axis].clone(),
                    areas: lent.areas[axis].iter().cloned().chain(own).collect(),
                    gap: borrowed.gap,
                };
            }
            let before = tracks.map_or(0, |tracks| tracks.negative_implicit_tracks);
            let explicit = tracks.map_or(0, |tracks| tracks.explicit_tracks);
            let count = tracks.map_or(0, |tracks| tracks.positions.len());
            let names = (0..=count).map(|line| {
                let line = line.checked_sub(usize::from(before));
                let names = tracks.zip(line);
                names.map_or_else(Vec::new, |(tracks, line)| {
                    tracks.line_names.line(line).to_vec()
                })
            });
            let own = own.map(|(name, lines)| Area {
                name,
                lines: lines.map(|line| line + before),
            });
            Axis {
                before,
                explicit,
                names: names.collect(),
                areas: own.collect(),
                gap: self.gap_of(id, axis, inputs.known_dimensions),
            }
        };
        let axes = [axis(0), axis(1)];
        let placed = info.map(|info| info.items.as_slice()).unwrap_or_default();
        let items = children.iter().zip(placed).map(|(&child, item)| Placed {
            id: child,
            lines: [0, 1].map(|axis| lines_within(info, lent, axis, item)),
            subs: self.subs_of(id, child),
            swaps: self.swaps(id, child),
        });
        Plan {
            grid: id,
            items: items.collect(),
            axes,
        }
    }

    /// A subgrid has no tracks but those it is lent (§9): puts the `children` that name lines past
    /// them in the last. Whether there are any, which the others may be placed around then
    fn keep_within(&self, children: &[NodeId], lent: &Lent, run: &mut Run) -> bool {
        let Some(info) = &run.info else {
            return false;
        };
        let mut is_any = false;
        for (&child, item) in children.iter().zip(&info.items) {
            for axis in 0..2 {
                let lines = lines_within(Some(info), lent, axis, item);
                let (own, before) = match axis {
                    0 => (
                        (item.column_start, item.column_end),
                        info.columns.negative_implicit_tracks,
                    ),
                    _ => (
                        (item.row_start, item.row_end),
                        info.rows.negative_implicit_tracks,
                    ),
                };
                let is_within = (lines.start + before, lines.end + before) == own;
                if lent.tracks[axis].is_none() || is_within {
                    continue;
                }
                let style = self.child_layout_style(&self.nodes[child]);
                let place = match axis {
                    0 => style.grid_column(),
                    _ => style.grid_row(),
                };
                let names_line = |place: &taffy::GridPlacement<String>| {
                    use taffy::GridPlacement::{Line, NamedLine};
                    matches!(place, Line(_) | NamedLine(_, _))
                };
                let part = &mut run.items.entry(child).or_default().part;
                match names_line(&place.start) || names_line(&place.end) {
                    true => part.lines[axis] = Some(lines.map(|line| line as i16)),
                    false => part.spans[axis] = Some(lines.end - lines.start),
                }
                is_any = true;
            }
        }
        is_any
    }

    /// What the subgrid `item` is lent, of the tracks of `plan` that are known
    fn lent_to(&self, plan: &Plan, item: &Placed, known: Known<'_>) -> Lent {
        let mut lent = Lent::default();
        let Some(style) = self.nodes[item.id].style() else {
            return lent;
        };
        let g = &style.groups;
        let columns = |tracks: &Tracks| {
            let area = area_between(tracks, item.lines[0], self.is_descending(plan.grid, 0));
            area.end - area.start
        };
        let edges = self.edges_of(item.id, item.subs, known[0].map(columns));
        for axis in 0..2 {
            if !item.subs[axis] {
                continue;
            }
            let edges = match axis {
                0 => (edges.left, edges.right),
                _ => (edges.top, edges.bottom),
            };
            let own_axis = item.own_axis(axis);
            let (template, gap) = match own_axis {
                0 => (g.grid_template_columns(), g.column_gap()),
                _ => (g.grid_template_rows(), g.row_gap()),
            };
            let around = &plan.axes[axis];
            let lines = item.lines[axis];
            let count = lines.end - lines.start;
            let own_descends = self.is_descending(item.id, axis);
            let descends = self.is_descending(plan.grid, axis);
            let is_turned = own_descends != descends;
            let between = usize::from(lines.start) - 1..usize::from(lines.end);
            let mut names = around.names.get(between).unwrap_or_default().to_vec();
            names.resize(usize::from(count) + 1, Vec::new());
            if is_turned {
                names.reverse();
            }
            for area in &around.areas {
                let start = area.lines.start.max(lines.start);
                let end = area.lines.end.min(lines.end);
                if start >= end {
                    continue;
                }
                let (mut start, mut end) = (start - lines.start, end - lines.start);
                if is_turned {
                    (start, end) = (count - end, count - start);
                }
                for (line, word) in [(start, "start"), (end, "end")] {
                    let name = format!("{}-{word}", area.name);
                    let names = &mut names[usize::from(line)];
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
                lent.areas[own_axis].push(Area {
                    name: area.name.clone(),
                    lines: Line {
                        start: start + 1,
                        end: end + 1,
                    },
                });
            }
            acss_taffy::add_names(template, &mut names);
            let mut style = self.child_layout_style(&self.nodes[item.id]);
            style.part = GridPart::default();
            let own_gap = |content: Option<f32>| {
                let gap = convert::gap(gap, style.used());
                gap.resolve_or_zero(content, resolve_calc_value)
            };
            let is_normal = matches!(gap, GapOf::Normal);
            let (sizes, gap) = match known[axis] {
                Some(tracks) => {
                    let found = tracks_between(tracks, lines, descends);
                    let last = found.len().saturating_sub(1);
                    let from = found.first().map_or(0.0, |track| track.start) + edges.0;
                    let to = found.last().map_or(0.0, |track| track.end) - edges.1;
                    let gap = match (is_normal, found.as_slice()) {
                        (true, [first, second, ..]) if tracks.collapsed_tracks.is_empty() => {
                            second.start - first.end
                        }
                        (true, _) => around.gap,
                        (false, _) => own_gap(Some((to - from).max(0.0))),
                    };
                    // (smaller than nothing where the gaps or what is around it are larger)
                    let sizes = (0..found.len()).map(|track| {
                        let start = match track {
                            0 => from,
                            _ => (found[track - 1].end + found[track].start + gap) / 2.0,
                        };
                        let end = match track == last {
                            true => to,
                            false => (found[track].end + found[track + 1].start - gap) / 2.0,
                        };
                        Some(end - start)
                    });
                    let mut sizes = sizes.collect::<Vec<_>>();
                    if own_descends {
                        sizes.reverse();
                    }
                    (sizes, gap)
                }
                None => {
                    let gap = if is_normal { around.gap } else { own_gap(None) };
                    (vec![None; usize::from(count)], gap)
                }
            };
            lent.tracks[own_axis] = Some(Arc::new(BorrowedTracks::new(&sizes, &names, gap)));
            lent.names[own_axis] = names;
            lent.sizes[own_axis] = sizes.into_iter().map(Option::unwrap_or_default).collect();
        }
        lent
    }

    /// Finds the columns of `plan`, and where the items are across
    fn find_columns(
        &mut self,
        inputs: LayoutInput,
        plan: &Plan,
        lent: &Lent,
        rows: Option<(&Arc<BorrowedTracks>, &Tracks)>,
    ) -> Found {
        let mut tracks = lent.tracks.clone();
        if let Some((rows, _)) = rows {
            tracks[1] = Some(Arc::clone(rows));
        }
        let mut run = Run::new(Step::Columns, plan, tracks);
        let is_known = lent.tracks[0].is_some();
        for item in &plan.items {
            if item.subs == [false, false] {
                continue;
            }
            let rows = rows.map(|(_, rows)| rows);
            let given = self.lent_to(plan, item, [None, rows]);
            if item.subs[0] && !is_known {
                let area = rows.map(|rows| area_between(rows, item.lines[1], false));
                let margin = self.margins_of(item.id, [true, true], None);
                let top = Top {
                    axis: 0,
                    along: &plan.axes[0],
                    is_descending: self.is_descending(plan.grid, 0),
                    across: plan.axes[1].numbers(item.lines[1], run.tracks[1].is_some()),
                    area,
                };
                let sub = Sub {
                    placed: *item,
                    lent: given.clone(),
                    lines: item.lines[0],
                    around: Line {
                        start: 0.0,
                        end: 0.0,
                    },
                    from: area.map_or(0.0, |area| area.start) + margin.top,
                    size: area.map(|area| area.end - area.start - margin.top - margin.bottom),
                    room: None,
                    swaps: item.swaps,
                };
                self.borrow_items(&top, &sub, &mut run);
            }
            run.set_lent(item.id, given);
        }
        let (output, mut run) = self.run_step(light(inputs), run);
        let columns = columns_of(run.info);
        // (a subgrid may have been in just the track one of its edges is in)
        for item in plan.items.iter().filter(|item| item.subs[0]) {
            let area = area_between(&columns, item.lines[0], self.is_descending(plan.grid, 0));
            let room = area.end - area.start;
            let margin = self.margins_of(item.id, [true, true], Some(room));
            let width = room - margin.left - margin.right;
            run.widths
                .insert(item.id, (area.start + margin.left, width));
        }
        Found {
            tracks: columns,
            widths: run.widths,
            tops: Vec::new(),
            size: output.size,
        }
    }

    /// Finds the rows of `plan`, which has the columns `tracks`
    fn find_rows(
        &mut self,
        inputs: LayoutInput,
        plan: &Plan,
        lent: &Lent,
        tracks: &Borrowed,
        columns: &Found,
    ) -> Found {
        let mut run = Run::new(Step::Rows, plan, tracks.clone());
        let is_known = lent.tracks[1].is_some();
        for item in &plan.items {
            if is_known && let Some(item) = run.items.get_mut(&item.id) {
                item.empty[1] = true;
            }
            if item.subs == [false, false] {
                continue;
            }
            let given = self.lent_to(plan, item, [Some(&columns.tracks), None]);
            if item.subs[1] && !is_known {
                let descends = self.is_descending(plan.grid, 0);
                let area = area_between(&columns.tracks, item.lines[0], descends);
                let (left, width) = (columns.widths.get(&item.id).copied()).unwrap_or_default();
                let top = Top {
                    axis: 1,
                    along: &plan.axes[1],
                    is_descending: false,
                    across: plan.axes[0].numbers(item.lines[0], tracks[0].is_some()),
                    area: Some(area),
                };
                let sub = Sub {
                    placed: *item,
                    lent: given.clone(),
                    lines: item.lines[1],
                    around: Line {
                        start: 0.0,
                        end: 0.0,
                    },
                    from: left,
                    size: Some(width),
                    room: Some(area.end - area.start),
                    swaps: item.swaps,
                };
                self.borrow_items(&top, &sub, &mut run);
            }
            run.set_lent(item.id, given);
        }
        let (output, run) = self.run_rows(light(inputs), run);
        let rows = run.info.map(|info| info.rows).unwrap_or_else(no_tracks);
        let frame = self.nodes[plan.grid].writing_mode();
        let tops = run.tops.iter().filter_map(|&(id, y)| {
            let item = run.items.get(&id)?;
            let row = rows.positions.get(usize::from(item.row).checked_sub(1)?)?;
            let from = Rect {
                left: None,
                right: None,
                top: Some(y - row.start),
                bottom: None,
            };
            Some(LevelItem {
                item: id,
                from: frame.physical_rect(from),
            })
        });
        Found {
            tops: tops.collect(),
            tracks: rows,
            widths: run.widths,
            size: output.size,
        }
    }

    /// Puts the items of `sub` among those of the grid around it, whose tracks `run` finds, and what is
    /// around it in the track at one of its edges, where no item is there
    fn borrow_items(&mut self, top: &Top<'_>, sub: &Sub, run: &mut Run) {
        let id = sub.placed.id;
        let axis = top.axis;
        // Its own axis along the tracks, and the other
        let along = axis ^ usize::from(sub.swaps);
        let across = 1 - along;
        let is_known_across = sub.lent.tracks[across].is_some() && top.area.is_some();
        let inputs = match (axis, sub.swaps) {
            (1, false) => inputs_of(sub.size, sub.room),
            (1, true) => {
                let mut inputs = inputs_of(None, None);
                inputs.known_dimensions.height = sub.size;
                inputs
            }
            _ => inputs_of(None, None),
        };
        let edges = self.edges_of(id, [true, true], sub.room);
        let (plan, found, alignment, mut lents) = self.in_axes_of(id, |state| {
            let plan = state.plan(id, inputs, &sub.lent);
            let found = match (axis, sub.swaps) {
                (1, false) => Some(state.find_columns(inputs, &plan, &sub.lent, None)),
                _ => is_known_across.then(|| Found {
                    tracks: sub
                        .lent
                        .laid_out(across, 0.0, state.is_descending(id, across)),
                    widths: HashMap::default(),
                    tops: Vec::new(),
                    size: Size::ZERO,
                }),
            };
            let mut known = [None, None];
            known[across] = found.as_ref().map(|found| &found.tracks);
            let subgrids = (plan.items.iter()).filter(|item| item.subs != [false, false]);
            let lents = subgrids.map(|item| (item.id, state.lent_to(&plan, item, known)));
            let lents = lents.collect::<HashMap<_, _>>();
            let style = state.get_core_container_style(taffy_node_id(id));
            let alignment = (style.justify_items(), style.align_items());
            (plan, found, alignment, lents)
        });
        let widths = found.as_ref().map(|found| found.widths.clone());
        let widths = widths.unwrap_or_default();
        // Where its tracks are the other way, in the axes of the grid around it
        let descends_across = self.is_descending(id, 1 - axis);
        let columns = found.map(|found| match (axis, sub.swaps) {
            (1, false) => {
                let place = |track: &Line<f32>| track.map(|at| at + sub.from);
                found.tracks.positions.iter().map(place).collect::<Vec<_>>()
            }
            _ => {
                let mut style = self.child_layout_style(&self.nodes[id]);
                style.part.fills = [true, true];
                let edges = self.box_edges(&style, sub.room);
                let edge = match axis {
                    0 => edges.top,
                    _ => edges.left,
                };
                let from = sub.from + edge;
                sub.lent.laid_out(across, from, descends_across).positions
            }
        });
        let columns = columns.map(|positions| Tracks {
            positions,
            ..no_tracks()
        });
        let own_descends = self.is_descending(id, axis);
        let edges = match axis {
            0 => (edges.left, edges.right),
            _ => (edges.top, edges.bottom),
        };
        let count = sub.lines.end - sub.lines.start;
        let half = (plan.axes[along].gap - top.along.gap) / 2.0;
        let mut subs_in = Vec::new();
        let mut is_filled = [false, false];
        for item in &plan.items {
            let lines = item.lines[along];
            let mut before = (lines.start - 1).min(count);
            let mut after = (count + 1).saturating_sub(lines.end);
            if own_descends {
                (before, after) = (after, before);
            }
            is_filled = [is_filled[0] || before == 0, is_filled[1] || after == 0];
            let around = Line {
                start: match before {
                    0 => sub.around.start + edges.0,
                    _ => half,
                },
                end: match after {
                    0 => sub.around.end + edges.1,
                    _ => half,
                },
            };
            if top.is_descending {
                (before, after) = (after, before);
            }
            let lines = Line {
                start: sub.lines.start + before,
                end: sub.lines.end - after,
            };
            let numbers = top.along.numbers(lines, run.tracks[axis].is_some());
            // The tracks it is in the other way, or all of the subgrid's where those are not known
            let of_top = top.area.unwrap_or(NOWHERE);
            let area = columns.as_ref().map_or(of_top, |tracks| {
                area_between(tracks, item.lines[across], descends_across)
            });
            let (from_start, from_end) = (area.start - of_top.start, of_top.end - area.end);
            let (margin, all_lines) = match axis {
                0 => (
                    Rect {
                        left: around.start,
                        right: around.end,
                        top: from_start,
                        bottom: from_end,
                    },
                    [Some(numbers), Some(top.across)],
                ),
                _ => (
                    Rect {
                        left: from_start,
                        right: from_end,
                        top: around.start,
                        bottom: around.end,
                    },
                    [Some(top.across), Some(numbers)],
                ),
            };
            let mut subs = item.subs;
            if sub.swaps {
                subs.reverse();
            }
            let lent = lents.remove(&item.id);
            if subs[axis]
                && let Some(lent) = &lent
            {
                let room = (axis == 1).then_some(area.end - area.start);
                let margin = self.margins_of(item.id, [true, true], room);
                let margin = match axis {
                    0 => (margin.top, margin.bottom),
                    _ => (margin.left, margin.right),
                };
                let (from, size) = match widths.get(&item.id) {
                    Some((x, width)) => (sub.from + x, Some(*width)),
                    None => (
                        area.start + margin.0,
                        Some(area.end - area.start - margin.0 - margin.1),
                    ),
                };
                let size = size.filter(|_| top.area.is_some());
                let sub = Sub {
                    placed: *item,
                    lent: lent.clone(),
                    lines,
                    around,
                    from,
                    size,
                    room,
                    swaps: sub.swaps != item.swaps,
                };
                subs_in.push(sub);
            }
            run.children.borrow_mut().push(item.id);
            let part = GridPart {
                lines: all_lines,
                margin: Some(margin),
                fills: subs,
                alignment: (!sub.swaps).then_some(alignment),
                ..GridPart::default()
            };
            let empty = match axis {
                0 => [subs[0], true],
                _ => [false, subs[1]],
            };
            let row = lines.start;
            run.items.insert(
                item.id,
                Item {
                    part,
                    empty,
                    is_edge: false,
                    lent,
                    row,
                },
            );
        }
        for sub in &subs_in {
            self.borrow_items(top, sub, run);
        }
        // What is around it is the margins of the items at its edges. An edge without any has the box
        // itself in its track
        let is_bare = [
            !is_filled[0] && sub.around.start + edges.0 > 0.0,
            !is_filled[1] && sub.around.end + edges.1 > 0.0,
        ];
        if is_bare[0] == is_bare[1] || count < 2 {
            return;
        }
        let own = self.margins_of(id, [true, true], sub.room);
        let is_at_start = is_bare[0] != top.is_descending;
        let line = match is_at_start {
            true => sub.lines.start,
            false => sub.lines.end - 1,
        };
        let lines = Line {
            start: line,
            end: line + 1,
        };
        let numbers = top.along.numbers(lines, run.tracks[axis].is_some());
        let own = match axis {
            0 => (own.left, own.right),
            _ => (own.top, own.bottom),
        };
        let start = if is_bare[0] {
            sub.around.start + edges.0
        } else {
            0.0
        };
        let end = if is_bare[1] {
            sub.around.end + edges.1
        } else {
            0.0
        };
        if let Some(item) = run.items.get_mut(&id) {
            item.is_edge = true;
            item.part.lines[axis] = Some(numbers);
            let margin = item.part.margin.get_or_insert(Rect::ZERO);
            match axis {
                0 => (margin.left, margin.right) = (start - own.0, end - own.1),
                _ => (margin.top, margin.bottom) = (start - own.0, end - own.1),
            }
        }
    }

    /// The children of `node` in the step that runs
    pub(super) fn children_in_step(&self, node: NodeId) -> Option<Ref<'_, [NodeId]>> {
        let run = self.shared.runs.last()?;
        (run.grid == node && run.step != Step::Whole)
            .then(|| Ref::map(run.children.borrow(), Vec::as_slice))
    }

    /// The tracks the grid `node` is laid out with instead of its own, and whether it is as large as
    /// those of the grid around it
    pub(super) fn borrowed_by(&self, node: NodeId) -> Option<(Borrowed, [bool; 2])> {
        if self.shared.runs.is_empty() && self.shared.lent.is_empty() {
            return None;
        }
        let lent = self.shared.lent.get(&node);
        let fills = lent.map_or([false, false], |lent| {
            [lent.tracks[0].is_some(), lent.tracks[1].is_some()]
        });
        let run = self.shared.runs.last().filter(|run| run.grid == node);
        let tracks = run
            .map(|run| &run.tracks)
            .or(lent.map(|lent| &lent.tracks))?;
        Some((tracks.clone(), fills))
    }

    /// How the item `node` is laid out in the step that runs
    pub(super) fn part_of(&self, node: NodeId) -> Option<GridPart> {
        let item = self.shared.runs.last()?.items.get(&node)?;
        Some(item.part)
    }

    /// What the grid whose tracks are found is told about its item `node_id`, where that is not laid out
    pub(super) fn answer_in_step(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
    ) -> Option<LayoutOutput> {
        let id = dom_node_id(node_id);
        let run = self.shared.runs.last()?;
        let step = run.step;
        let known = inputs.known_dimensions;
        let sized = |width: f32, height: f32| {
            Some(LayoutOutput::from_outer_size(Size {
                width: known.width.unwrap_or(width),
                height: known.height.unwrap_or(height),
            }))
        };
        if step == Step::Places {
            return sized(0.0, 0.0);
        }
        let item = run.items.get(&id)?;
        let (empty, is_edge, lent) = (item.empty, item.is_edge, item.lent.clone());
        if let Some(lent) = lent {
            self.lend(id, lent);
        }
        if step == Step::Whole {
            return None;
        }
        let lays_out = inputs.run_mode == RunMode::PerformLayout;
        // (Taffy finds baselines in no room)
        let finds_baseline =
            step == Step::Rows && inputs.available_space.width == AvailableSpace::MinContent;
        let is_level = self.level_of(id)[1].is_some();
        if lays_out && (finds_baseline || is_level) && !empty[1] {
            return None;
        }
        let edges = || {
            let mut style = self.child_layout_style(&self.nodes[id]);
            style.part.fills = [true, true];
            self.box_edges(&style, inputs.parent_size.width).sum_axes()
        };
        let finds_width = lays_out || inputs.axis != RequestedAxis::Vertical;
        let finds_height = !lays_out && inputs.axis != RequestedAxis::Horizontal;
        if finds_height && !empty[1] && known.height.is_none() {
            return None;
        }
        let height = if is_edge {
            0.0
        } else if empty[1] && step == Step::Rows {
            edges().height
        } else {
            0.0
        };
        let width = match finds_width && known.width.is_none() {
            true if is_edge => 0.0,
            true if empty[0] => edges().width,
            true => {
                let mut inputs = inputs;
                inputs.run_mode = RunMode::ComputeSize;
                inputs.axis = RequestedAxis::Horizontal;
                if !lays_out && !finds_height {
                    return None;
                }
                self.compute_child_layout(node_id, inputs).size.width
            }
            false => 0.0,
        };
        sized(width, height)
    }

    /// Takes where the item `node_id` is in the step that runs, where that is not for good
    pub(super) fn note_in_step(&mut self, node_id: taffy::NodeId, layout: &Layout) -> bool {
        let id = dom_node_id(node_id);
        let Some(run) = self.shared.runs.last() else {
            return false;
        };
        let step = run.step;
        if step == Step::Whole {
            return false;
        }
        if step != Step::Places && !run.items.contains_key(&id) {
            return false;
        }
        // (what aligns it by its baseline counts as its margin)
        let is_level = step == Step::Rows && run.level.contains(&id);
        let top = is_level.then(|| {
            let mut style = self.get_grid_child_style(node_id);
            style.level = [None; 2];
            let margin = style.margin().top;
            margin.resolve_or_zero(None, resolve_calc_value)
        });
        if let Some(run) = self.shared.runs.last_mut() {
            run.layouts.insert(id, *layout);
            run.widths
                .insert(id, (layout.location.x, layout.size.width));
            run.tops
                .extend(top.map(|margin| (id, layout.location.y - margin)));
        }
        true
    }

    /// Keeps what Taffy tells of the tracks of `node_id`, where a step runs over it
    pub(super) fn keep_tracks(
        &mut self,
        node_id: taffy::NodeId,
        info: DetailedGridInfo<String>,
    ) -> Option<DetailedGridInfo<String>> {
        let run = self.shared.runs.last_mut();
        match run.filter(|run| run.grid == dom_node_id(node_id)) {
            Some(run) => {
                run.info = Some(info);
                None
            }
            None => Some(info),
        }
    }
}

fn no_tracks() -> Tracks {
    Tracks {
        negative_implicit_tracks: 0,
        explicit_tracks: 0,
        positive_implicit_tracks: 0,
        positions: Vec::new(),
        collapsed_tracks: Vec::new(),
        empty_axis_line: None,
        line_names: Default::default(),
    }
}

fn columns_of(info: Option<DetailedGridInfo<String>>) -> Tracks {
    info.map(|info| info.columns).unwrap_or_else(no_tracks)
}
