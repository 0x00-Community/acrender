use crate::traits::node_id::NodeId;
use std::{collections::HashMap, ops::Range, sync::Arc};

use acss::ComputedStyle;
use acss::properties::keywords::{BorderCollapse, TableLayout, Visibility};
use acss_taffy::Frame as WritingMode;
use atomic_refcell::AtomicRefCell;
use markup5ever::local_name;
use taffy::{
    DetailedGridInfo, LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _, ResolveOrZero,
    TrackSizingFunction, style_helpers,
};

use crate::BaseDocument;
use crate::layout::LayoutPassState;
use crate::layout::display::{Display, DisplayInside, DisplayOutside};
use crate::node::{Node, NodeFlags, NodeKind};
use thin_vec::ThinVec;

use super::collapsed_borders::CollapsedBorders;
use super::collapsed_tracks::ShownTable;
use super::columns::{ColumnLayout, WidthSpec, Widths};
use super::construct::{create_anonymous_box_node, forget_boxes};
use super::damage::{CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC, RestyleDamage};
use super::resolve_calc_value;
use super::rows::{SpecifiedHeight, TableSection};

pub struct TableTreeWrapper<'a, 'doc> {
    pub(crate) doc: &'a mut LayoutPassState<'doc>,
    pub(crate) ctx: Arc<TableContext>,
    /// acrender: the table's style with the columns and rows it has in this layout
    /// (`LayoutPassState::compute_table_grid`); the context's style otherwise
    pub(crate) style: Option<taffy::Style<String>>,
    /// acrender: where its cells are, if that is not where the grid has them
    shown: Option<PlacedCells>,
}

/// The cells of a table that its grid does not place
struct PlacedCells {
    table: ShownTable,
    /// The left edge of the columns
    left: f32,
    /// How far each cell was moved
    moved: HashMap<NodeId, taffy::Point<f32>>,
    /// The area they and what flows out of them take, in the border box of the table
    reach: taffy::Rect<f32>,
}

// Deliberately not `Clone`: `style` may hold raw pointers into `calcs`.
pub struct TableContext {
    pub style: taffy::Style<String>,
    pub cells: Vec<TableCell>,
    /// acrender: the captions, and what they take above and below the grid as last laid out
    pub captions: Vec<NodeId>,
    pub(crate) caption_sizes: std::cell::Cell<super::caption::Captions>,
    pub rows: Vec<TableRow>,
    /// acrender: its row groups, and the runs of rows between them
    pub(crate) sections: Vec<TableSection>,
    /// acrender: where the row groups without rows were laid out: the top and height of each
    empty_sections: AtomicRefCell<Vec<(NodeId, f32, f32)>>,
    /// acrender: the vertical `border-spacing`
    pub(super) spacing: f32,
    pub columns: Vec<TableColumn>,
    /// acrender: its `<col>`s and column groups, whose boxes it places ([`Self::column_layouts`])
    column_boxes: Vec<ColumnBox>,
    pub computed_grid_info: AtomicRefCell<Option<DetailedGridInfo<String>>>,
    pub border_collapse: BorderCollapse,
    /// acrender: with collapsed borders, the borders between and around the cells, resolved from
    /// those of the cells, rows, columns, their groups and the table; each cell has half of those
    /// around it as its border and the table half of the outer ones, as in Chrome
    pub collapsed: Option<CollapsedBorders>,
    /// acrender: what sizes its columns
    pub(super) column_layout: ColumnLayout,
    /// acrender: the index of the parts and cells ([`TableIndex`])
    index: TableIndex,
    /// The `calc()` values the cell and table styles hand Taffy (acss's, and those the table
    /// layout code synthesises); Taffy holds raw pointers to them, so they live as long as the
    /// context (only held, never read)
    #[allow(dead_code)]
    calcs: acss_taffy::CalcHandles,
}

/// acrender: where each row group's and row's rows and cells are in a [`TableContext`], so that the
/// boxes a part holds are found in time linear in their number: a sticky or relative part moves
/// them, and a table may have thousands of such parts
struct TableIndex {
    /// Each row's and row group's rows, as a range of `rows` (a group's rows are consecutive)
    part_rows: HashMap<NodeId, Range<usize>>,
    /// Each cell's index in `cells`
    cells: HashMap<NodeId, usize>,
    /// The indices in `cells` of the cells starting in each row: those of row `r` are
    /// `row_cells[row_cell_start[r]..row_cell_start[r + 1]]`
    row_cells: Vec<usize>,
    row_cell_start: Vec<usize>,
}

impl TableIndex {
    fn new(rows: &[TableRow], cells: &[TableCell]) -> Self {
        let mut part_rows: HashMap<NodeId, Range<usize>> = HashMap::default();
        for (index, row) in rows.iter().enumerate() {
            part_rows.insert(row.node_id, index..index + 1);
            if let Some(group) = row.group {
                part_rows
                    .entry(group)
                    .and_modify(|range| range.end = index + 1)
                    .or_insert(index..index + 1);
            }
        }
        let mut row_cell_start = vec![0; rows.len() + 1];
        for cell in cells
            .iter()
            .filter(|cell| usize::from(cell.row) < rows.len())
        {
            row_cell_start[usize::from(cell.row) + 1] += 1;
        }
        for index in 1..row_cell_start.len() {
            row_cell_start[index] += row_cell_start[index - 1];
        }
        let mut next = row_cell_start.clone();
        let mut row_cells = vec![0; row_cell_start[rows.len()]];
        for (index, cell) in cells.iter().enumerate() {
            let row = usize::from(cell.row);
            if row < rows.len() {
                row_cells[next[row]] = index;
                next[row] += 1;
            }
        }
        let cells = cells
            .iter()
            .enumerate()
            .map(|(index, cell)| (cell.node_id, index))
            .collect();
        Self {
            part_rows,
            cells,
            row_cells,
            row_cell_start,
        }
    }
}

impl TableContext {
    /// acrender: the rows of the row group or row `part`, as a range of [`Self::rows`] (empty for a
    /// box that is not one of the table's parts)
    pub fn rows_of(&self, part: NodeId) -> Range<usize> {
        self.index.part_rows.get(&part).cloned().unwrap_or(0..0)
    }

    /// acrender: the row that holds the cell `part`, or the row group that holds the row `part`
    pub(crate) fn part_around(&self, part: NodeId) -> Option<NodeId> {
        match self.cell(part) {
            Some(cell) => Some(self.rows.get(usize::from(cell.row))?.node_id),
            None => {
                (self.rows.get(self.rows_of(part).start))
                    .filter(|row| row.node_id == part)?
                    .group
            }
        }
    }

    /// acrender: the cells starting in the rows `rows` (a range of [`Self::rows`])
    pub fn cells_in(&self, rows: Range<usize>) -> impl Iterator<Item = &TableCell> + '_ {
        let index = &self.index;
        let start = index.row_cell_start.get(rows.start).copied().unwrap_or(0);
        let end = index.row_cell_start.get(rows.end).copied().unwrap_or(start);
        index.row_cells[start..end.max(start)]
            .iter()
            .map(|&cell| &self.cells[cell])
    }

    /// acrender: the rows and cells that a row group or row holds but that the table places itself
    /// (a row group's rows, and the cells starting in the part's rows), so they move with it
    pub fn held_by(&self, part: NodeId) -> Vec<NodeId> {
        let rows = self.rows_of(part);
        let mut held: Vec<NodeId> = self.rows[rows.clone()]
            .iter()
            .map(|row| row.node_id)
            .filter(|row| *row != part)
            .collect();
        held.extend(self.cells_in(rows).map(|cell| cell.node_id));
        held
    }

    /// acrender: whether nothing is laid out in the table
    pub(super) fn is_empty(&self) -> bool {
        self.cells.is_empty() && self.captions.is_empty()
    }

    /// acrender: the cell `id` of the table, if it is one
    pub(crate) fn cell(&self, id: NodeId) -> Option<&TableCell> {
        self.index.cells.get(&id).map(|&index| &self.cells[index])
    }

    /// acrender: the rows and row groups (each group once, after its rows), which get a box of
    /// their own from [`Self::part_layouts`] though Taffy lays out only the cells
    pub fn parts(&self) -> impl Iterator<Item = NodeId> + '_ {
        // acrender: a group's rows are consecutive, so a group is new where the previous row's
        // group was another one
        let mut last = None;
        self.rows
            .iter()
            .map(|row| row.node_id)
            .chain(
                self.rows
                    .iter()
                    .filter_map(|row| row.group)
                    .filter(move |group| last.replace(*group) != Some(*group)),
            )
            .chain(self.groups_without_rows())
    }

    /// acrender: the `<col>`s and column groups, which have a box that nothing paints
    pub(crate) fn column_boxes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.column_boxes.iter().map(|column| column.node_id)
    }

    /// acrender: the boxes of the `<col>`s and column groups in the border box of the table, over
    /// its rows from `top` to `bottom`, as in Chrome: one of collapsed columns has no height, and
    /// one of columns left out ([`merge_columns`]) is as big as nothing
    fn column_layouts(&self, top: f32, bottom: f32) -> Vec<(NodeId, taffy::Layout)> {
        let info = self.computed_grid_info.borrow();
        let info = info.as_ref().filter(|info| !info.rows.positions.is_empty());
        let tracks = info.map_or(&[][..], |info| {
            let first = usize::from(info.columns.negative_implicit_tracks);
            info.columns.positions.get(first..).unwrap_or_default()
        });
        let is_shown = |column: &ColumnBox| {
            let columns = self.columns.get(column.columns.clone());
            columns.unwrap_or_default().iter().any(|c| !c.is_collapsed)
        };
        let across = |column: &ColumnBox| {
            let tracks = tracks.get(column.columns.clone()).unwrap_or_default();
            let starts = tracks.iter().map(|track| track.start.min(track.end));
            let ends = tracks.iter().map(|track| track.start.max(track.end));
            Some((starts.reduce(f32::min)?, ends.reduce(f32::max)?))
        };
        let mut group: Option<(&ColumnBox, taffy::Layout)> = None;
        let boxes = self.column_boxes.iter().map(|column| {
            let around = group.filter(|(around, _)| column.group == Some(around.node_id));
            let around = around.map(|(_, layout)| layout);
            let mut layout = taffy::Layout::new();
            match across(column) {
                Some((left, right)) if !tracks.is_empty() => {
                    let shown = is_shown(column);
                    let top = match (around, shown) {
                        (Some(around), _) => around.location.y,
                        (None, true) => top,
                        (None, false) => 0.0,
                    };
                    layout.location = taffy::Point { x: left, y: top };
                    layout.size = taffy::Size {
                        width: right - left,
                        height: if shown { bottom - top } else { 0.0 },
                    };
                }
                _ => layout.location = around.map_or(taffy::Point::ZERO, |group| group.location),
            }
            if column.group.is_none() {
                group = Some((column, layout));
            }
            (column.node_id, layout)
        });
        boxes.collect()
    }

    fn groups_without_rows(&self) -> impl Iterator<Item = NodeId> + '_ {
        let empty = self.sections.iter().filter(|s| s.rows.is_empty());
        empty.filter_map(|section| section.node)
    }

    /// acrender: the border boxes of the table's rows and row groups (0x00-Community/libacde#65),
    /// relative to the table's border box like its cells, from the last grid the table was laid out
    /// with. The table's grid places only the cells, so without these the rows had no box: no
    /// `getBoundingClientRect`, `offsetHeight` or click point.
    ///
    /// As in Chromium, a row spans the columns (from the start of the first to the end of the last)
    /// over its own row track, and a row group spans its rows. With collapsed borders the tracks
    /// hold the cells' halves of the borders, so a row reaches the middle of the borders around it.
    /// `inline` is the content box of the table, which a table without columns has them span.
    pub(crate) fn part_layouts(&self, inline: (f32, f32)) -> Vec<(NodeId, taffy::Layout)> {
        let info = self.computed_grid_info.borrow();
        let Some(info) = info.as_ref() else {
            return Vec::new();
        };
        // the columns' extent: tracks may be listed right to left (`direction: rtl`)
        // (what is left of collapsed ones may be less than the captions make of the table)
        let is_whole = info.columns.empty_axis_line.is_some()
            || self.columns.iter().any(|column| column.is_collapsed);
        let (left, right) = match is_whole {
            true => inline,
            false => info.columns.positions.iter().fold(
                (f32::INFINITY, f32::NEG_INFINITY),
                |(left, right), track| {
                    (
                        left.min(track.start.min(track.end)),
                        right.max(track.start.max(track.end)),
                    )
                },
            ),
        };
        let first = info.rows.negative_implicit_tracks as usize;
        let layout = |top: f32, bottom: f32| taffy::Layout {
            location: taffy::Point { x: left, y: top },
            size: taffy::Size {
                width: right - left,
                height: bottom - top,
            },
            ..taffy::Layout::new()
        };

        let mut out: Vec<(NodeId, taffy::Layout)> = Vec::with_capacity(self.rows.len());
        let mut groups: Vec<(NodeId, f32, f32)> = Vec::new();
        for (index, row) in self.rows.iter().enumerate() {
            let Some(track) = info.rows.positions.get(first + index) else {
                continue;
            };
            let (top, bottom) = (track.start, track.end);
            out.push((row.node_id, layout(top, bottom)));
            let Some(group) = row.group else {
                continue;
            };
            match groups.last_mut().filter(|(id, ..)| *id == group) {
                Some((_, _, end)) => *end = bottom,
                None => groups.push((group, top, bottom)),
            }
        }
        out.extend(
            groups
                .into_iter()
                .map(|(group, top, bottom)| (group, layout(top, bottom))),
        );
        let empty = self.empty_sections.borrow();
        out.extend(
            empty
                .iter()
                .map(|&(group, top, height)| (group, layout(top, top + height))),
        );
        out
    }
}

impl LayoutPassState<'_> {
    /// acrender: move each `position: relative` row and row group of the table `table`, and the
    /// rows and cells it holds, by its relative offset (CSS Positioned Layout 3, 3.3), as Chrome
    /// does. `parts` are the parts' layouts ([`TableContext::part_layouts`]) and `size` the
    /// table's border box, in the table's axes; the cells' layouts are moved in place, and so are
    /// the static positions of the out-of-flow boxes inside them (`candidates`).
    ///
    /// The table is the parts' containing block: a percentage of the inline axis is of its content
    /// box, one of the block axis only when its block size is definite (an `auto` inset
    /// otherwise). With both insets of an axis set, the start one wins (by the table's
    /// `direction` in the inline axis). Collapsed borders stay where the grid put them.
    pub(crate) fn offset_relative_table_parts(
        &mut self,
        table: NodeId,
        context: &TableContext,
        parts: &mut [(NodeId, taffy::Layout)],
        size: taffy::Size<f32>,
        inputs: &taffy::LayoutInput,
        candidates: &mut taffy::OofCandidates,
    ) {
        use taffy::CoreStyle as _;
        let table_style = self.child_layout_style(&self.nodes[table]);
        let parent_width = inputs.parent_size.width;
        let padding = table_style
            .padding()
            .resolve_or_zero(parent_width, super::resolve_calc_value);
        let border = table_style
            .border()
            .resolve_or_zero(parent_width, super::resolve_calc_value);
        let block_is_definite = table_style
            .size()
            .height
            .maybe_resolve(inputs.parent_size.height, super::resolve_calc_value)
            .is_some();
        let rtl = table_style.direction() == taffy::Direction::Rtl;
        drop(table_style);
        let basis = taffy::Size {
            width: Some(size.width - padding.left - padding.right - border.left - border.right),
            height: block_is_definite
                .then_some(size.height - padding.top - padding.bottom - border.top - border.bottom),
        };

        let mut offsets: Vec<(NodeId, taffy::Point<f32>)> = Vec::new();
        for (part, _) in parts.iter() {
            let style = self.child_layout_style(&self.nodes[*part]);
            if style.position() != taffy::Position::Relative {
                continue;
            }
            let inset = style.inset();
            let resolve = |side: taffy::LengthPercentageAuto, basis: Option<f32>| {
                side.maybe_resolve(basis, super::resolve_calc_value)
            };
            let (left, right) = (
                resolve(inset.left, basis.width),
                resolve(inset.right, basis.width),
            );
            let (top, bottom) = (
                resolve(inset.top, basis.height),
                resolve(inset.bottom, basis.height),
            );
            let x = match rtl {
                true => right.map(|right| -right).or(left),
                false => left.or(right.map(|right| -right)),
            };
            let y = top.or(bottom.map(|bottom| -bottom));
            let offset = taffy::Point {
                x: x.unwrap_or(0.0),
                y: y.unwrap_or(0.0),
            };
            if offset != taffy::Point::ZERO {
                offsets.push((*part, offset));
            }
        }

        if offsets.is_empty() {
            return;
        }
        let part_index: HashMap<NodeId, usize> = parts
            .iter()
            .enumerate()
            .map(|(index, (id, _))| (*id, index))
            .collect();
        let mut cell_offsets: HashMap<NodeId, taffy::Point<f32>> = HashMap::default();
        for (part, offset) in offsets {
            let rows = context.rows_of(part);
            let rows_moved = context.rows[rows.clone()].iter().map(|row| row.node_id);
            let group = rows_moved.clone().all(|row| row != part).then_some(part);
            for id in rows_moved.chain(group) {
                if let Some(&index) = part_index.get(&id) {
                    let location = &mut parts[index].1.location;
                    location.x += offset.x;
                    location.y += offset.y;
                }
            }
            for cell in context.cells_in(rows) {
                let location = &mut self.nodes[cell.node_id].unrounded_layout_mut().location;
                location.x += offset.x;
                location.y += offset.y;
                let total = cell_offsets
                    .entry(cell.node_id)
                    .or_insert(taffy::Point::ZERO);
                total.x += offset.x;
                total.y += offset.y;
            }
        }
        self.move_with_cells(table, &cell_offsets, candidates);
    }

    /// acrender: moves the static positions of the out-of-flow boxes in the cells of `table` with
    /// those that were moved
    fn move_with_cells(
        &self,
        table: NodeId,
        cells: &HashMap<NodeId, taffy::Point<f32>>,
        candidates: &mut taffy::OofCandidates,
    ) {
        if cells.is_empty() {
            return;
        }
        for candidate in candidates.as_mut_slice() {
            let offset = std::iter::successors(
                self.nodes[crate::dom_node_id(candidate.node)].parent,
                |&up| self.nodes[up].parent,
            )
            .take_while(|&up| up != table)
            .find_map(|up| cells.get(&up).copied());
            if let Some(offset) = offset {
                for (area, by) in [
                    (&mut candidate.static_position.x.area, offset.x),
                    (&mut candidate.static_position.y.area, offset.y),
                ] {
                    area.start += by;
                    area.end += by;
                }
            }
        }
    }

    /// acrender: lay out the out-of-flow boxes inside the table `table` whose containing block is
    /// one of its positioned rows or row groups (a `position: absolute` box in a cell of a
    /// relative row is placed against that row's box, as in Chrome). The parts are not Taffy
    /// nodes, so the table owns the boxes' geometry: they are returned for it to list as its
    /// hoisted children, and the rest of `output`'s candidates are left to bubble on.
    pub(crate) fn lay_out_boxes_in_positioned_parts(
        &mut self,
        table: taffy::NodeId,
        output: &mut taffy::LayoutOutput,
    ) -> Vec<taffy::NodeId> {
        use taffy::CoreStyle as _;
        let table_id = crate::dom_node_id(table);
        if output.oof_candidates.is_empty() {
            return Vec::new();
        }
        let context = match self.nodes[table_id].element_data().map(|e| &e.special_data) {
            Some(crate::node::SpecialElementData::TableRoot(context)) => Arc::clone(context),
            _ => return Vec::new(),
        };
        let claimed_by = |state: &Self, candidate: &taffy::OofCandidate| {
            let mut current = state.nodes[crate::dom_node_id(candidate.node)].parent;
            while let Some(id) = current.filter(|&id| id != table_id) {
                if !context.rows_of(id).is_empty() {
                    let claims = state
                        .child_layout_style(&state.nodes[id])
                        .is_containing_block();
                    let claimed = match candidate.position {
                        taffy::Position::Fixed => claims.fixed,
                        _ => claims.absolute,
                    };
                    if claimed {
                        return Some(id);
                    }
                }
                current = state.nodes[id].parent;
            }
            None
        };
        let mut by_part: Vec<(NodeId, Vec<taffy::OofCandidate>)> = Vec::new();
        let mut part_slot: HashMap<NodeId, usize> = HashMap::default();
        let mut rest = taffy::OofCandidates::new();
        for candidate in output.oof_candidates.take().as_slice() {
            let Some(part) = claimed_by(self, candidate) else {
                rest.push(*candidate);
                continue;
            };
            let slot = *part_slot.entry(part).or_insert_with(|| {
                by_part.push((part, Vec::new()));
                by_part.len() - 1
            });
            by_part[slot].1.push(*candidate);
        }

        let mut hoisted = Vec::new();
        for (part, candidates) in by_part {
            let layout = *self.nodes[part].unrounded_layout();
            let style = self.child_layout_style(&self.nodes[part]);
            let (direction, claims) = (style.direction(), style.is_containing_block());
            drop(style);
            let area = taffy::OofPositioningArea {
                size: layout.size,
                offset: layout.location,
            };
            self.note_anchored_boxes([table_id, part], &candidates, area, claims);
            let mut result = taffy::compute_oof_layout_for_area(
                self,
                table,
                &candidates,
                area,
                direction,
                claims,
            );
            hoisted.append(&mut result.hoisted);
            rest.append(&mut result.unclaimed);
        }
        output.oof_candidates = rest;
        hoisted
    }
}

impl std::fmt::Debug for TableContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableContext")
            .field("cells", &self.cells.len())
            .field("rows", &self.rows.len())
            .field("columns", &self.columns.len())
            .field("border_collapse", &self.border_collapse)
            .finish_non_exhaustive()
    }
}

// #[derive(Debug, Clone, Eq, PartialEq)]
// pub enum TableItemKind {
//     Row,
//     Cell,
// }

#[derive(Debug, Clone)]
pub struct TableCell {
    // kind: TableItemKind,
    pub node_id: NodeId,
    /// Index (into `TableContext::rows`) of the row the cell originates in
    pub row: u16,
    /// Index of the column the cell originates in
    pub column: u16,
    /// acrender: how many rows and columns the cell spans (`rowspan`, `colspan`)
    pub row_span: u16,
    pub column_span: u16,
    /// acrender: whether it has a `colspan`, of columns that may be left out ([`merge_columns`])
    pub(super) has_column_span: bool,
    style: taffy::Style<String>,
    /// acrender: the cell's `width`, which sizes its column when it is in the first row
    pub(super) width: taffy::Dimension,
    /// acrender: whether percentages of its height are of one, rather than `auto` (as Chrome has
    /// it: with a `height` of the cell or the table)
    pub(super) height_is_definite: bool,
    /// Whether its padding has percentages, which are of the table once that is as wide as it gets
    has_percent_padding: bool,
}

impl TableCell {
    pub(crate) fn style(&self) -> &taffy::Style<String> {
        &self.style
    }

    /// acrender: the height of its contents that its `height` asks for, if it is a length
    pub(crate) fn styled_height(&self) -> Option<f32> {
        let height = SpecifiedHeight::of(self.style.min_size.height.into()).length?;
        match self.style.box_sizing {
            taffy::BoxSizing::ContentBox => Some(height),
            taffy::BoxSizing::BorderBox => Some((height - self.vertical_edges(0.0)).max(0.0)),
        }
    }

    /// acrender: its padding and border on the left and the right
    pub(super) fn horizontal_edges(&self) -> f32 {
        let edges = self.style.padding.resolve_or_zero(None, resolve_calc_value)
            + self.style.border.resolve_or_zero(None, resolve_calc_value);
        edges.horizontal_axis_sum()
    }

    /// Its padding and border above and below, `width` wide
    pub(super) fn vertical_edges(&self, width: f32) -> f32 {
        let padding = self.style.padding;
        let border = self.style.border;
        let edges = padding.resolve_or_zero(Some(width), resolve_calc_value)
            + border.resolve_or_zero(Some(width), resolve_calc_value);
        edges.vertical_axis_sum()
    }
}

/// Tracks the current column position while walking the table's cells, so that
/// cells are assigned the same columns Taffy's dense auto-placement will give them
/// (skipping columns still occupied by rowspan cells from earlier rows).
#[derive(Debug, Default)]
struct ColumnCursor {
    /// The column the next cell in the current row will be placed in
    col: u16,
    /// The total number of columns seen so far
    num_columns: u16,
    /// acrender: how many rows have started (the current row's index plus one)
    rows: u32,
    /// acrender: for each column, the row count up to which a rowspan cell occupies it (it is
    /// occupied while `rows` is below it): starting a row costs nothing however many columns
    /// there are
    occupied_until: Vec<u32>,
}

impl ColumnCursor {
    fn start_row(&mut self) {
        self.col = 0;
        self.rows += 1;
    }

    /// Advance past occupied columns, returning the column of the next cell
    fn next_free(&mut self) -> u16 {
        while self
            .occupied_until
            .get(self.col as usize)
            .is_some_and(|until| self.rows < *until)
        {
            self.col += 1;
        }
        self.col
    }

    fn place(&mut self, colspan: u16, rowspan: u16) {
        let end = self.col.saturating_add(colspan);
        if self.occupied_until.len() < end as usize {
            self.occupied_until.resize(end as usize, 0);
        }
        let until = self.rows + u32::from(rowspan);
        for occupied in &mut self.occupied_until[self.col as usize..end as usize] {
            *occupied = until.max(*occupied);
        }
        self.col = end;
        self.num_columns = self.num_columns.max(end);
    }

    /// acrender: no cell reaches out of its row group
    fn end_section(&mut self) {
        let next = self.rows + 1;
        for until in &mut self.occupied_until {
            *until = (*until).min(next);
        }
    }
}

#[derive(Debug, Clone)]
pub struct TableColumn {
    pub node_id: NodeId,
    /// The column group (if any) that contains the column
    pub group: Option<NodeId>,
    /// acrender: `visibility: collapse` on it or its group takes it out
    pub is_collapsed: bool,
}

/// acrender: a `<col>` or column group
#[derive(Debug, Clone)]
struct ColumnBox {
    node_id: NodeId,
    group: Option<NodeId>,
    /// The columns it is of, in [`TableContext::columns`]
    columns: Range<usize>,
}

#[derive(Debug, Clone)]
pub struct TableRow {
    // kind: TableItemKind,
    pub node_id: NodeId,
    /// The row group (if any) that contains the row
    pub group: Option<NodeId>,
    /// acrender: `visibility: collapse` on it or its group takes it out
    pub is_collapsed: bool,
    /// acrender: the row's own `height`, if it is a length
    pub own_height: Option<f32>,
    /// acrender: the largest `height` of the row and of the cells in this row alone
    pub(crate) height: SpecifiedHeight,
}

/// The used width of one border side: border widths are not adjusted for
/// border-style in computed styles, so a border with `none`/`hidden` style
/// must be treated as zero-width.
/// The writing mode the table's grid runs in (the table's own)
#[cfg_attr(not(feature = "writing-mode"), allow(unused_variables))]
pub(super) fn table_wm(doc: &BaseDocument, table_root_node_id: NodeId) -> WritingMode {
    #[cfg(feature = "writing-mode")]
    {
        if doc.try_root_element().map(|root| root.id) == Some(table_root_node_id) {
            doc.root_layout_wm(table_root_node_id)
        } else {
            doc.nodes[table_root_node_id].writing_mode()
        }
    }
    #[cfg(not(feature = "writing-mode"))]
    {
        WritingMode::default()
    }
}

/// Convert a table part's style into the table's writing mode (`flags`: the part's
/// [`Node::layout_flags`](crate::Node::layout_flags))
fn table_taffy_style(
    style: &ComputedStyle,
    flags: acss_taffy::StyleFlags,
    calcs: &acss_taffy::CalcHandles,
    table_wm: WritingMode,
) -> taffy::Style<String> {
    acss_taffy::to_taffy_style_in(style, acss_taffy::Used::new(style, calcs), flags, table_wm)
}

/// acrender: the width of the box of a table without its collapsed columns, and what is above its
/// grid in it
#[derive(Clone, Copy)]
struct GridPlace {
    width: f32,
    below: f32,
}

/// What the style of a table says of the height of its border box
#[derive(Clone, Copy, Default)]
pub(super) struct StyledHeight {
    pub(super) size: Option<f32>,
    pub(super) min: Option<f32>,
    pub(super) max: Option<f32>,
}

impl StyledHeight {
    /// The height the table has at least, where its `aspect-ratio` makes it `by_ratio` high
    fn given(self, by_ratio: Option<f32>) -> Option<f32> {
        match self.size.or(by_ratio) {
            Some(height) => Some(height.maybe_clamp(self.min, self.max)),
            None => self.min,
        }
    }
}

/// The height that the style of a table asks for, with the padding and border `edges`. `filled` is
/// that of `height: stretch`
pub(super) fn height_of_style(
    style: &taffy::Style<String>,
    edges: f32,
    filled: Option<f32>,
    inputs: &taffy::LayoutInput,
) -> StyledHeight {
    if inputs.sizing_mode != taffy::SizingMode::InherentSize {
        return StyledHeight::default();
    }
    let parent = inputs.parent_size.height;
    let around = match style.box_sizing {
        taffy::BoxSizing::ContentBox => edges,
        taffy::BoxSizing::BorderBox => 0.0,
    };
    let height = style.size.height.maybe_resolve(parent, resolve_calc_value);
    let min = style.min_size.height;
    let min = min.maybe_resolve(parent, resolve_calc_value);
    let max = style.max_size.height;
    let max = max.maybe_resolve(parent, resolve_calc_value);
    StyledHeight {
        size: height.maybe_add(around).or(filled),
        min: min.maybe_add(around),
        max: max.maybe_add(around),
    }
}

/// Build the table context of `table_root_node_id`. The anonymous rows and cells its table fixup
/// makes directly under it are pushed to `anonymous` (acrender: the table's own anonymous blocks).
pub(crate) fn build_table_context(
    doc: &mut BaseDocument,
    table_root_node_id: NodeId,
    anonymous: &mut ThinVec<NodeId>,
) -> (TableContext, Vec<NodeId>) {
    let mut cells: Vec<TableCell> = Vec::new();
    let mut rows: Vec<TableRow> = Vec::new();
    let mut row = 0u16;
    let mut cursor = ColumnCursor::default();

    let wm = table_wm(doc, table_root_node_id);
    let Some(table_style) = doc.nodes[table_root_node_id].style().cloned() else {
        panic!("Ignoring table because it has no styles");
    };
    let children = fixed_up_children(doc, table_root_node_id, Tabular::Table, anonymous);
    let calcs = acss_taffy::CalcHandles::new();

    let flags = doc.nodes[table_root_node_id].layout_flags();
    let mut style = table_taffy_style(&table_style, flags, &calcs, wm);
    style.item_is_table = true;
    style.grid_auto_flow = taffy::GridAutoFlow::Row;
    style.grid_auto_columns = Vec::new();
    style.grid_auto_rows = Vec::new();

    // The fixed table layout algorithm only applies when the table has a non-auto width
    let is_fixed = match table_style.groups.table_layout() {
        TableLayout::Fixed => {
            let width = style.size.width;
            !width.is_auto() && width.tag() != taffy::CompactLength::MAX_CONTENT_TAG
        }
        TableLayout::Auto => false,
    };

    let border_collapse = *table_style.groups.border_collapse();
    let zoom = table_style.effective_zoom();
    let spacing = table_style.groups.border_spacing();
    let (spacing_x, spacing_y) = (
        spacing.horizontal.resolve(0.0) * zoom,
        spacing.vertical.resolve(0.0) * zoom,
    );

    let is_caption = |doc: &BaseDocument, child: NodeId| {
        let node = &doc.nodes[child];
        let display = node.display_style();
        display.is_some_and(|d| d.outside() == DisplayOutside::TableCaption)
            && !node.is_out_of_flow()
    };
    let (captions, children): (Vec<_>, Vec<_>) = children
        .into_iter()
        .partition(|child| is_caption(doc, *child));

    let mut collected = Columns::default();
    for child_id in children.iter().copied() {
        collect_columns(doc, child_id, wm, &calcs, is_fixed, &mut collected);
    }
    let Columns {
        mut columns,
        sizes: mut column_sizes,
        boxes: mut column_boxes,
    } = collected;
    // The first header row group is laid out before other rows, and the first footer row group
    // after them (CSS 2.1 17.2)
    let first_of = |group: DisplayInside| {
        let is_one = |id: &&NodeId| {
            let display = doc.nodes[**id].display_style();
            display.is_some_and(|display| display.inside() == group)
        };
        children.iter().find(is_one).copied()
    };
    let header = first_of(DisplayInside::TableHeaderGroup);
    let footer = first_of(DisplayInside::TableFooterGroup);
    let row_group_order = |child_id: NodeId| -> u8 {
        match Some(child_id) {
            child if child == header => 0,
            child if child == footer => 2,
            _ => 1,
        }
    };
    let mut sections: Vec<TableSection> = Vec::new();
    for order in 0..3 {
        for child_id in children.iter().copied() {
            if row_group_order(child_id) != order {
                continue;
            }
            collect_table_cells(
                doc,
                child_id,
                wm,
                &calcs,
                is_fixed,
                border_collapse,
                &mut row,
                &mut cursor,
                &mut cells,
                &mut rows,
                &mut sections,
                anonymous,
            );
        }
    }
    end_rows_between_groups(&mut sections, rows.len(), &mut cursor);
    // acrender: a cell reaches to the end of its row group at most
    let table_height_is_given = !style.size.height.is_auto();
    let mut in_section = sections.iter().peekable();
    for cell in &mut cells {
        let row = usize::from(cell.row);
        while in_section.next_if(|s| s.rows.end <= row).is_some() {}
        let Some(section) = in_section.peek() else {
            break;
        };
        let most = section.rows.end.saturating_sub(row).max(1);
        let most = u16::try_from(most).unwrap_or(u16::MAX);
        if cell.row_span > most {
            cell.row_span = most;
            cell.style.grid_row.end = style_helpers::span(most);
        }
        cell.height_is_definite |= table_height_is_given;
    }
    let mut num_columns = cursor.num_columns.max(column_sizes.len() as u16);
    // acrender: with collapsed borders there is no spacing, and a border knows its column
    if !is_fixed && border_collapse == BorderCollapse::Separate {
        let before = merge_columns(&mut cells, &mut columns, &mut column_sizes, num_columns);
        if let Some(before) = before {
            num_columns = before.last().copied().unwrap_or(0);
            let place = |column: usize| before.get(column).map_or(num_columns, |place| *place);
            for column in &mut column_boxes {
                let Range { start, end } = column.columns;
                column.columns = usize::from(place(start))..usize::from(place(end));
            }
        }
    } else if !is_fixed {
        let is_auto = |spec: &WidthSpec| {
            spec.length.is_none_or(|length| length <= 0.0) && spec.percent.is_none()
        };
        while num_columns > cursor.num_columns && column_sizes.last().is_some_and(is_auto) {
            column_sizes.pop();
            columns.pop();
            num_columns -= 1;
        }
        // The others in which no cell starts take nothing of what the table is wider
        let kept = kept_columns(&cells, &column_sizes, num_columns);
        for (size, kept) in column_sizes.iter_mut().zip(kept) {
            if !kept {
                size.length = Some(0.0);
            }
        }
    }

    // acrender: with collapsed borders the cells hold half of the borders around them, and the
    // table half of the outer ones (the other half is its outer cells')
    let collapsed = (border_collapse == BorderCollapse::Collapse).then(|| {
        let mut collapsed = CollapsedBorders::new(
            doc,
            table_root_node_id,
            wm,
            &rows,
            &columns,
            &cells,
            usize::from(num_columns),
        );
        if num_columns == 0 || rows.is_empty() {
            collapsed.table = taffy::Rect::ZERO;
        }
        collapsed
    });
    if let Some(collapsed) = &collapsed {
        style.border = collapsed.table.map(style_helpers::length);
        style.padding = taffy::Rect::zero();
        let data = doc.nodes[table_root_node_id].element_data();
        let before = data.and_then(|element| match &element.special_data {
            crate::node::SpecialElementData::TableRoot(before) => Some(Arc::clone(before)),
            _ => None,
        });
        let before = before.as_ref().and_then(|table| table.collapsed.as_ref());
        for cell in &mut cells {
            let Some(border) = collapsed.cell(cell.node_id) else {
                continue;
            };
            cell.style.border = border.map(style_helpers::length);
            // It is laid out with borders that others have a say in
            if before.is_none_or(|before| before.cell(cell.node_id) != Some(border)) {
                doc.nodes[cell.node_id].invalidate_layout_cache();
            }
        }
    }
    for cell in &cells {
        let row = rows.get(usize::from(cell.row));
        let column = columns.get(usize::from(cell.column));
        let hidden = row.is_some_and(|row| row.is_collapsed)
            || column.is_some_and(|column| column.is_collapsed);
        let node = &mut doc.nodes[cell.node_id];
        if node.flags.contains(NodeFlags::IS_IN_COLLAPSED_TRACK) != hidden {
            node.flags.set(NodeFlags::IS_IN_COLLAPSED_TRACK, hidden);
            // What is in it comes to the layers around the table, or goes from them
            node.insert_damage(RestyleDamage::REBUILD_STACKING_CONTEXT);
        }
    }
    // acrender: in quirks mode the `height` of a cell is that of its border box
    // (https://quirks.spec.whatwg.org/#the-table-cell-height-box-sizing-quirk)
    if doc.quirks_mode() {
        for cell in &mut cells {
            let height = SpecifiedHeight::of(cell.style.min_size.height.into()).length;
            if let (Some(height), taffy::BoxSizing::ContentBox) = (height, cell.style.box_sizing) {
                let around = cell.vertical_edges(0.0);
                cell.style.min_size.height = style_helpers::length((height - around).max(0.0));
            }
        }
    }
    let gap = match border_collapse {
        BorderCollapse::Separate => spacing_x,
        BorderCollapse::Collapse => 0.0,
    };
    let column_layout = ColumnLayout::new(&cells, &column_sizes, num_columns, gap, is_fixed);
    // The columns and rows are sized for each layout (`LayoutPassState::compute_table_grid`)
    style.gap = match border_collapse {
        BorderCollapse::Separate => {
            // In the separated borders model, `border-spacing` also applies between
            // the table border and the outermost cells, in addition to between cells.
            // acrender: where there are none of those there is no spacing either
            let spacing_x = if num_columns == 0 { 0.0 } else { spacing_x };
            let shown = !rows.is_empty() && num_columns != 0;
            let spacing_y = if shown { spacing_y } else { 0.0 };
            let with = |side, spacing| acss_taffy::convert::with_length(side, spacing, &calcs);
            let padding = style.padding;
            style.padding = taffy::Rect {
                left: with(padding.left, spacing_x),
                right: with(padding.right, spacing_x),
                top: with(padding.top, spacing_y),
                bottom: with(padding.bottom, spacing_y),
            };
            taffy::Size {
                width: style_helpers::length(spacing_x),
                height: style_helpers::length(spacing_y),
            }
        }
        BorderCollapse::Collapse => taffy::Size::ZERO.map(style_helpers::length),
    };

    // acrender: a row's or row group's box is placed in the table's border box, as the cells are
    // (`TableContext::part_layouts`): the table is the box its location is relative to
    // (an anonymous row was made with its row group there)
    for row in &rows {
        for part in std::iter::once(row.node_id).chain(row.group) {
            doc.nodes[part].layout_parent.set(Some(table_root_node_id));
        }
    }
    let empty = sections.iter().filter(|s| s.rows.is_empty());
    let empty = empty.filter_map(|section| section.node);
    for part in empty.chain(column_boxes.iter().map(|column| column.node_id)) {
        doc.nodes[part].layout_parent.set(Some(table_root_node_id));
    }

    let index = TableIndex::new(&rows, &cells);
    // acrender: in the order of the document, in which the layers among them paint
    let mut layout_children: Vec<NodeId> = captions.clone();
    layout_children.extend(cells.iter().map(|cell| cell.node_id));

    (
        TableContext {
            style,
            cells,
            captions,
            caption_sizes: std::cell::Cell::default(),
            rows,
            sections,
            empty_sections: AtomicRefCell::default(),
            spacing: match border_collapse {
                BorderCollapse::Separate => spacing_y,
                BorderCollapse::Collapse => 0.0,
            },
            columns,
            column_boxes,
            computed_grid_info: AtomicRefCell::new(None),
            border_collapse,
            collapsed,
            column_layout,
            index,
            calcs,
        },
        layout_children,
    )
}

/// acrender: by column of the `count` a table has, whether it has a width or a cell starts in it
fn kept_columns(cells: &[TableCell], sizes: &[WidthSpec], count: u16) -> Vec<bool> {
    let has_width =
        |size: &WidthSpec| size.length.is_some_and(|length| length > 0.0) || size.percent.is_some();
    let mut kept: Vec<bool> = sizes.iter().map(has_width).collect();
    kept.resize(usize::from(count), false);
    for cell in cells {
        if let Some(kept) = kept.get_mut(usize::from(cell.column)) {
            *kept = true;
        }
    }
    kept
}

/// acrender: where a cell of `span` columns from `column` on is in the grid
fn grid_columns(column: u16, span: u16) -> taffy::Line<taffy::GridPlacement<String>> {
    taffy::Line {
        start: i16::try_from(u32::from(column) + 1)
            .map_or_else(|_| style_helpers::auto(), style_helpers::line),
        end: style_helpers::span(span),
    }
}

/// acrender: leaves out the columns without a width in which no cell starts. They take no width
/// and no spacing
/// (css-tables-3 "track merging", as Chrome does it). Gives how many are left before each, and in
/// all, when it left out any.
fn merge_columns(
    cells: &mut [TableCell],
    columns: &mut Vec<TableColumn>,
    sizes: &mut Vec<WidthSpec>,
    count: u16,
) -> Option<Vec<u16>> {
    let kept = kept_columns(cells, sizes, count);
    let span = |cell: &TableCell| {
        let start = usize::from(cell.column).min(usize::from(count));
        start..(start + usize::from(cell.column_span)).min(usize::from(count))
    };
    if !kept.contains(&false) {
        return None;
    }
    let mut before = Vec::with_capacity(kept.len() + 1);
    let mut left = 0u16;
    for kept in &kept {
        before.push(left);
        left += u16::from(*kept);
    }
    before.push(left);
    for cell in cells {
        let columns = span(cell);
        (cell.column, cell.column_span) = (
            before[columns.start],
            before[columns.end] - before[columns.start],
        );
        cell.style.grid_column = grid_columns(cell.column, cell.column_span);
    }
    let mut of_column = kept.iter();
    columns.retain(|_| of_column.next().copied().unwrap_or(false));
    let mut of_size = kept.iter();
    sizes.retain(|_| of_size.next().copied().unwrap_or(false));
    Some(before)
}

impl LayoutPassState<'_> {
    pub(super) fn compute_table_layout(
        &mut self,
        node_id: taffy::NodeId,
        mut inputs: taffy::LayoutInput,
    ) -> taffy::LayoutOutput {
        use taffy::CoreStyle as _;
        let table = crate::dom_node_id(node_id);
        // The space available to an absolutely positioned table never exceeds the size of its
        // containing block (less the table's margins), even when negative insets would otherwise
        // add to it (https://drafts.csswg.org/css-tables-3/#abspos).
        if self.nodes[table].is_out_of_flow() {
            let margin = self
                .layout_style_of(&self.nodes[table])
                .margin()
                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
            let max_available_space = inputs
                .parent_size
                .maybe_sub(margin.sum_axes())
                .maybe_max(taffy::Size::ZERO);
            // What it is measured for stays that
            let within = |available: taffy::AvailableSpace, most: Option<f32>| match available {
                taffy::AvailableSpace::Definite(_) => available.maybe_min(most),
                measured => measured,
            };
            inputs.available_space = taffy::Size {
                width: within(inputs.available_space.width, max_available_space.width),
                height: within(inputs.available_space.height, max_available_space.height),
            };
        }

        let data = self.nodes[table].element_data().map(|e| &e.special_data);
        let Some(crate::node::SpecialElementData::TableRoot(context)) = data else {
            panic!("Node marked as table root but doesn't have TableContext");
        };
        let context = Arc::clone(context);

        // The columns, and the width of the table
        let least = self.least_width_of_captions(&context);
        // (without the collapsed columns, but no less than the captions need)
        let shown_width = |columns: &Widths| {
            let gone = context.collapsed_width(&columns.widths, context.column_layout.gap());
            match gone > 0.0 {
                true => (columns.table - gone).max(least),
                false => columns.table,
            }
        };
        self.measure_padding_as_nothing(&context, true);
        let mut columns = self.widths_of_columns(table, &context, inputs, least);
        // acrender: it was measured without its collapsed columns, and has the same ones laid out
        // that wide
        if let Some(width) = inputs
            .known_dimensions
            .width
            .filter(|_| shown_width(&columns) < columns.table)
        {
            let known_dimensions = taffy::Size {
                width: None,
                ..inputs.known_dimensions
            };
            let measured = taffy::LayoutInput {
                known_dimensions,
                ..inputs
            };
            let own = self.widths_of_columns(table, &context, measured, least);
            if (shown_width(&own) - width).abs() < 0.1 {
                inputs.known_dimensions.width = None;
                columns = own;
            }
        }
        self.measure_padding_as_nothing(&context, false);
        let mut place = GridPlace {
            width: shown_width(&columns),
            below: 0.0,
        };
        // acrender: a box around it that gives it less than its columns need does not get its way
        let width = &mut inputs.known_dimensions.width;
        *width = Some(width.map_or(columns.table, |width| width.max(columns.table)));
        inputs.known_dimensions_are_definite.width = true;
        let one_axis = inputs.run_mode == taffy::RunMode::ComputeSize
            && inputs.axis == taffy::RequestedAxis::Horizontal;
        if one_axis {
            let size = taffy::Size {
                width: place.width,
                height: 0.0,
            };
            return taffy::LayoutOutput::from_outer_size(size);
        }
        self.size_padding_by_table(&context, columns.table, inputs.parent_size.width);
        let of_inline_block = self.is_in_inline_block(table);
        let without_baselines = |mut output: taffy::LayoutOutput| {
            if of_inline_block {
                output.baselines = taffy::Baselines::NONE;
            }
            output
        };
        if context.captions.is_empty() {
            let widths = &columns.widths;
            return without_baselines(
                self.compute_table_grid(node_id, &context, widths, inputs, place),
            );
        }
        let (width, run_mode) = (place.width, inputs.run_mode);
        let output = self.lay_out_around_grid(&context, width, run_mode, |state, captions| {
            // It is in the height that is known, with what is of the captions
            let height = &mut inputs.known_dimensions.height;
            *height = height.map(|height| (height - captions.sum()).max(0.0));
            place.below = captions.top;
            state.compute_table_grid(node_id, &context, &columns.widths, inputs, place)
        });
        without_baselines(output)
    }

    /// While `measures`, percentages of the padding of the cells are of nothing: columns are as wide
    /// as the cells are without them
    fn measure_padding_as_nothing(&mut self, context: &TableContext, measures: bool) {
        for cell in context.cells.iter().filter(|cell| cell.has_percent_padding) {
            if let Some((_, off)) = &mut self.nodes[cell.node_id].layout_data_mut().cell_basis {
                *off = measures;
            }
        }
    }

    /// Percentages of the padding of the cells are of the table's content box, `width` wide with its
    /// padding and border: across without the spacing around the columns, down with it, as in Chrome
    fn size_padding_by_table(&mut self, context: &TableContext, width: f32, around: Option<f32>) {
        if !context.cells.iter().any(|cell| cell.has_percent_padding) {
            return;
        }
        let (padding, border) = (context.style.padding, context.style.border);
        let frame = padding.resolve_or_zero(around, resolve_calc_value)
            + border.resolve_or_zero(around, resolve_calc_value);
        let inner = (width - frame.horizontal_axis_sum()).max(0.0);
        let basis = taffy::Size {
            width: inner,
            height: inner + 2.0 * context.spacing,
        };
        for cell in context.cells.iter().filter(|cell| cell.has_percent_padding) {
            let node = &mut self.nodes[cell.node_id];
            if node.layout_data_mut().cell_basis != Some((basis, false)) {
                node.layout_data_mut().cell_basis = Some((basis, false));
                node.clear_layout_cache();
            }
        }
    }

    /// Whether the table `id` is in the block flow of an inline block, whose baseline is that of
    /// its last line: a table in it has none to give (CSS 2.1 10.8.1), as in Chrome
    fn is_in_inline_block(&self, id: NodeId) -> bool {
        use crate::layout::display::DisplayOutside;
        let flow = |id: NodeId| {
            let node = &self.nodes[id];
            let floats = *node.style()?.groups.float() != acss::properties::keywords::Float::None;
            let out = floats || node.is_out_of_flow() || node.flags.is_inline_root();
            (!out).then(|| node.display_style()).flatten()
        };
        let mut at = id;
        while flow(at).is_some_and(|display| display.outside() == DisplayOutside::Block) {
            let Some(parent) = self.nodes[at].layout_parent.get() else {
                return false;
            };
            let Some(display) = flow(parent) else {
                return false;
            };
            if !matches!(
                display.inside(),
                DisplayInside::Flow | DisplayInside::FlowRoot
            ) {
                return false;
            }
            if display.outside() == DisplayOutside::Inline {
                let style = self.nodes[parent].style();
                let first = style.is_some_and(|style| {
                    *style.groups.baseline_source()
                        == acss::properties::keywords::BaselineSource::First
                });
                return display.inside() == DisplayInside::FlowRoot && !first;
            }
            at = parent;
        }
        false
    }

    /// The baseline of a table whose first row has no cell aligned by its own: the lowest bottom of
    /// the contents of those cells (css-tables-3 §3.10.1)
    fn baseline_of_first_row(&self, context: &TableContext) -> Option<f32> {
        let info = context.computed_grid_info.borrow();
        let rows = info.as_ref().map(|info| &info.rows);
        let first = rows.and_then(|rows| rows.positions.first());
        let mut lowest: Option<f32> = None;
        let alone = |cell: &&TableCell| cell.row_span == 1;
        for cell in context.cells_in(0..1).filter(alone) {
            let node = &self.nodes[cell.node_id];
            acss_taffy::convert::table_cell_vertical_align(node.style()?)?;
            let layout = node.unrounded_layout();
            let around = layout.padding.bottom + layout.border.bottom;
            // (where the row ends, not where `position: relative` moves the cell)
            let bottom = first?.end - around;
            lowest = Some(lowest.map_or(bottom, |lowest| lowest.max(bottom)));
        }
        lowest.or(first.map(|row| row.start))
    }

    /// Finds the places of the row groups without rows, `heights` high like the others, in a table
    /// whose first row could start at `top`, and moves the rows after them below them
    fn place_empty_sections(&mut self, context: &TableContext, heights: &[f32], top: f32) {
        let mut empty = context.empty_sections.borrow_mut();
        empty.clear();
        let sections = context.sections.iter().zip(heights);
        if !sections.clone().any(|(s, _)| s.rows.is_empty()) {
            return;
        }
        let mut info = context.computed_grid_info.borrow_mut();
        let Some(info) = info.as_mut() else {
            return;
        };
        let first = usize::from(info.rows.negative_implicit_tracks);
        let mut below = 0.0;
        let mut end = top;
        for (section, height) in sections {
            if section.rows.is_empty() {
                empty.extend(section.node.map(|node| (node, end, *height)));
                below += height;
                end += height;
                continue;
            }
            for row in section.rows.clone() {
                if let Some(track) = info.rows.positions.get_mut(first + row) {
                    track.start += below;
                    track.end += below;
                    end = track.end;
                }
            }
            if below > 0.0 {
                for cell in context.cells_in(section.rows.clone()) {
                    let layout = self.nodes[cell.node_id].unrounded_layout_mut();
                    layout.location.y += below;
                }
            }
        }
    }

    /// The grid of a table, its columns `columns` wide, at `place` in its box
    fn compute_table_grid(
        &mut self,
        node_id: taffy::NodeId,
        context: &Arc<TableContext>,
        columns: &[f32],
        mut inputs: taffy::LayoutInput,
        place: GridPlace,
    ) -> taffy::LayoutOutput {
        let below = place.below;
        let parent = inputs.parent_size;
        let style = &context.style;
        let padding = style
            .padding
            .resolve_or_zero(parent.width, resolve_calc_value);
        let border = style
            .border
            .resolve_or_zero(parent.width, resolve_calc_value);
        let frame = padding + border;
        let gap = style.gap.resolve_or_zero(parent, resolve_calc_value);
        let spacing = 2.0 * context.spacing;
        let (shown, hidden) = match context.rows.is_empty() || columns.is_empty() {
            true => (0.0, spacing),
            false => (spacing, 0.0),
        };
        let known = inputs.known_dimensions.height;
        let edges = frame.vertical_axis_sum() - shown;
        let own = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let ratio = self
            .ratio_of_table(crate::dom_node_id(node_id))
            .filter(|_| own);
        let by_ratio = ratio
            .zip(inputs.known_dimensions.width)
            .map(|(ratio, width)| {
                let around = taffy::Size {
                    width: frame.horizontal_axis_sum() - shown,
                    height: edges,
                };
                ratio.height_of(width, around)
            });
        let table = crate::dom_node_id(node_id);
        let filled = self.filled_height_of_table(table, style, frame.vertical_axis_sum());
        let own_height = || height_of_style(style, edges, filled, &inputs).given(by_ratio);
        let mut size_rows = |given: Option<f32>| {
            // The spacing around the rows takes room of theirs even where it is not shown
            let inner = given.map(|given| (given - frame.vertical_axis_sum() - hidden).max(0.0));
            let heights = self.heights_of_rows(context, columns, gap, inner);
            let rows = context.sections.iter().zip(&heights.sections);
            let empty = rows.filter(|(section, _)| section.rows.is_empty());
            let empty: f32 = empty.map(|(_, height)| height).sum();
            let gaps = gap.height * heights.rows.len().saturating_sub(1) as f32;
            let rows: f32 = heights.rows.iter().sum();
            let height = frame.vertical_axis_sum() + gaps + rows + empty;
            let height = given.map_or(height, |given| given.max(height));
            let shown = context.shown(columns, &heights.rows, gap);
            (heights, empty, height, shown)
        };
        let gone = |shown: &Option<ShownTable>| shown.as_ref().map_or(0.0, |s| s.rows.gone);
        let mut sized = size_rows(known.or_else(own_height));
        // acrender: as with the columns, it was measured without its collapsed rows
        if let Some(known) = known.filter(|_| gone(&sized.3) > 0.0) {
            let own = size_rows(own_height());
            if (own.2 - gone(&own.3) - known).abs() < 0.1 {
                sized = own;
            }
        }
        let (heights, empty, height, mut placed) = sized;
        let shown_height = height - gone(&placed);
        if let (Some(shown), Some(width)) = (&mut placed, inputs.known_dimensions.width) {
            shown.columns.gone = width - place.width;
        }
        inputs.known_dimensions.height = Some(height - empty);
        inputs.known_dimensions_are_definite.height = true;
        if inputs.run_mode == taffy::RunMode::ComputeSize {
            let size = taffy::Size {
                width: place.width,
                height: shown_height,
            };
            return taffy::LayoutOutput::from_outer_size(size);
        }

        let mut style = style.clone();
        let track = |size: &f32| style_helpers::length::<f32, TrackSizingFunction>(*size);
        style.grid_template_columns = columns.iter().map(|size| track(size).into()).collect();
        style.grid_template_rows = heights.rows.iter().map(|size| track(size).into()).collect();
        style.size = taffy::Size::auto();
        style.min_size = taffy::Size::auto();
        style.max_size = taffy::Size::auto();
        let mut grid = TableTreeWrapper {
            doc: self,
            ctx: Arc::clone(context),
            style: Some(style),
            shown: placed.map(|table| PlacedCells {
                table,
                left: frame.left,
                moved: HashMap::default(),
                reach: taffy::Rect::ZERO,
            }),
        };
        let mut output = taffy::compute_grid_layout(&mut grid, node_id, inputs);
        if let Some(shown) = grid.shown {
            context.move_tracks(&shown.table);
            output.size = taffy::Size {
                width: place.width,
                height: shown_height - empty,
            };
            let reach = shown.reach;
            let reach = taffy::Rect {
                left: (reach.left - border.left).min(0.0),
                right: (reach.right - border.left).max(0.0),
                top: (reach.top - border.top).min(0.0),
                bottom: (reach.bottom - border.top).max(0.0),
            };
            let reversed = output.scrollable_overflow_rect.is_reversed();
            output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(reach, reversed);
            let table = crate::dom_node_id(node_id);
            self.move_with_cells(table, &shown.moved, &mut output.oof_candidates);
        }
        if inputs.run_mode == taffy::RunMode::PerformLayout {
            let top = padding.top + border.top - shown / 2.0;
            self.place_empty_sections(context, &heights.sections, top);
            output.size.height += empty;
            if let Some(baseline) = self.baseline_of_first_row(context) {
                output.baselines.first = Some(baseline);
            }
            // acrender: the rows and row groups, which the grid does not place (see
            // `TableContext::part_layouts`); `layout::round` rounds them in page coordinates with
            // the cells
            let inline = (
                padding.left + border.left,
                output.size.width - padding.right - border.right,
            );
            let mut parts = context.part_layouts(inline);
            let bottom = output.size.height - padding.bottom - border.bottom;
            let columns = context.column_layouts(padding.top + border.top, bottom);
            if below != 0.0 {
                for (_, layout) in &mut parts {
                    layout.location.y += below;
                }
                for cell in &context.cells {
                    let layout = self.nodes[cell.node_id].unrounded_layout_mut();
                    layout.location.y += below;
                }
                let offset = taffy::Point { x: 0.0, y: below };
                output.oof_candidates.translate(offset);
            }
            self.offset_relative_table_parts(
                crate::dom_node_id(node_id),
                context,
                &mut parts,
                output.size,
                &inputs,
                &mut output.oof_candidates,
            );
            let columns = columns.into_iter().map(|(column, mut layout)| {
                layout.location.y += below;
                (column, layout)
            });
            for (part, layout) in parts.into_iter().chain(columns) {
                *self.nodes[part].unrounded_layout_mut() = layout;
            }
        }

        // acrender: the outer halves of collapsed borders are part of what the table scrolls over
        if context.collapsed.is_some() {
            let overflow = output.scrollable_overflow_rect;
            let reach = taffy::Rect {
                right: overflow.right().max(output.size.width - border.left),
                bottom: overflow.bottom().max(output.size.height - border.top),
                ..overflow.rect()
            };
            output.scrollable_overflow_rect =
                taffy::ScrollableOverflow::new(reach, overflow.is_reversed());
        }
        output
    }
}

/// acrender: ends the run of rows in no row group, before the row group that starts at `next_row`
fn end_rows_between_groups(
    sections: &mut Vec<TableSection>,
    next_row: usize,
    cursor: &mut ColumnCursor,
) {
    let first = sections.last().map_or(0, |section| section.rows.end);
    if first < next_row {
        sections.push(TableSection {
            node: None,
            rows: first..next_row,
            height: SpecifiedHeight::default(),
            is_body: true,
        });
        cursor.end_section();
    }
}

/// Collect `<col>` elements (and `display: table-column` elements) along with their
/// widths, which take precedence over cell widths in the fixed table layout algorithm.
/// Columns without a specified width are recorded as `auto`.
///
/// A column group without any stands for `span` columns itself, and in the automatic layout its
/// width is that of the `<col>`s in it without one.
fn collect_columns(
    doc: &mut BaseDocument,
    node_id: NodeId,
    wm: WritingMode,
    calcs: &acss_taffy::CalcHandles,
    is_fixed: bool,
    collected: &mut Columns,
) {
    let node = &doc.nodes[node_id];
    if node.element_data().is_none() {
        return;
    }
    let Some(display) = node.display_style() else {
        return;
    };

    match display.inside() {
        DisplayInside::TableColumnGroup => {
            let Some(own) = SpannedColumns::of(node, wm, calcs) else {
                return;
            };
            let first = collected.columns.len();
            let at = collected.boxes.len();
            collected.boxes.push(ColumnBox {
                node_id,
                group: None,
                columns: first..first,
            });
            let children = std::mem::take(&mut doc.nodes[node_id].children);
            for child_id in children.iter().copied() {
                let boxes = collected.boxes.len();
                collect_columns(doc, child_id, wm, calcs, is_fixed, collected);
                // What is not a column has no box in a column group
                let element = doc.nodes[child_id].element_data_mut();
                if let Some(element) = element.filter(|_| collected.boxes.len() == boxes) {
                    element.layout_data = None;
                }
            }
            doc.nodes[node_id].children = children;
            if collected.boxes.len() == at + 1 {
                collected.push(node_id, own);
            }
            for column in collected.columns.iter_mut().skip(first) {
                if column.node_id != node_id {
                    column.group.get_or_insert(node_id);
                }
                column.is_collapsed |= own.is_collapsed;
            }
            for size in collected.sizes.iter_mut().skip(first) {
                if !is_fixed && size.is_auto() {
                    size.length = own.size.length;
                }
            }
            for column in collected.boxes.iter_mut().skip(at + 1) {
                column.group.get_or_insert(node_id);
            }
            collected.boxes[at].columns.end = collected.columns.len();
        }
        DisplayInside::TableColumn => {
            let Some(own) = SpannedColumns::of(node, wm, calcs) else {
                return;
            };
            let first = collected.columns.len();
            collected.push(node_id, own);
            collected.boxes.push(ColumnBox {
                node_id,
                group: None,
                columns: first..collected.columns.len(),
            });
        }
        _ => {}
    }
}

/// acrender: what a table's `<col>`s and column groups say of its columns
#[derive(Default)]
struct Columns {
    columns: Vec<TableColumn>,
    sizes: Vec<WidthSpec>,
    boxes: Vec<ColumnBox>,
}

impl Columns {
    fn push(&mut self, node_id: NodeId, columns: SpannedColumns) {
        for _ in 0..columns.span {
            self.columns.push(TableColumn {
                node_id,
                group: None,
                is_collapsed: columns.is_collapsed,
            });
            self.sizes.push(columns.size);
        }
    }
}

/// acrender: the columns a `<col>` or column group is of
#[derive(Clone, Copy)]
struct SpannedColumns {
    span: u32,
    size: WidthSpec,
    is_collapsed: bool,
}

impl SpannedColumns {
    fn of(node: &Node, wm: WritingMode, calcs: &acss_taffy::CalcHandles) -> Option<Self> {
        let own_style = node.style()?;
        let style = table_taffy_style(own_style, node.layout_flags(), calcs, wm);
        let span = node.attr(local_name!("span"));
        let span = span.and_then(super::select::parse_non_negative_integer);
        // `max-width` does nothing on a column
        let least = style.min_size.width.into_raw();
        let least = match least.tag() == taffy::CompactLength::LENGTH_TAG {
            true => least.value(),
            false => 0.0,
        };
        let width = style.size.width;
        // Browsers treat calc() widths on columns as auto
        let percent = acss_taffy::percent_of(width.into_raw()).filter(|percent| *percent > 0.0);
        let is_length = width.tag() == taffy::CompactLength::LENGTH_TAG;
        let length = is_length.then(|| width.value().max(least));
        let size = WidthSpec {
            length,
            percent,
            least,
            ..WidthSpec::default()
        };
        Some(Self {
            span: span.map_or(1, |span| span.clamp(1, 1000)),
            size,
            is_collapsed: *own_style.groups.visibility() == Visibility::Collapse,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_table_cells(
    doc: &mut BaseDocument,
    node_id: NodeId,
    wm: WritingMode,
    calcs: &acss_taffy::CalcHandles,
    is_fixed: bool,
    border_collapse: BorderCollapse,
    row: &mut u16,
    cursor: &mut ColumnCursor,
    cells: &mut Vec<TableCell>,
    rows: &mut Vec<TableRow>,
    sections: &mut Vec<TableSection>,
    anonymous: &mut ThinVec<NodeId>,
) {
    let node = &mut doc.nodes[node_id];

    if node.element_data().is_none() {
        return;
    }

    let Some(display) = node.display_style() else {
        #[cfg(feature = "tracing")]
        tracing::info!("Ignoring table descendent because it has no styles");
        return;
    };

    if display.outside() == DisplayOutside::None {
        node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
        return;
    }

    let Some(node_style) = node.style().cloned() else {
        return;
    };

    match display.inside() {
        DisplayInside::TableRowGroup
        | DisplayInside::TableHeaderGroup
        | DisplayInside::TableFooterGroup => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            forget_boxes(doc, node_id);
            let first_row = rows.len();
            end_rows_between_groups(sections, first_row, cursor);
            with_fixed_up_children(
                doc,
                node_id,
                Tabular::RowGroup,
                anonymous,
                |doc, children, anonymous| {
                    for child_id in children {
                        collect_table_cells(
                            doc,
                            child_id,
                            wm,
                            calcs,
                            is_fixed,
                            border_collapse,
                            row,
                            cursor,
                            cells,
                            rows,
                            sections,
                            anonymous,
                        );
                    }
                },
            );
            let is_collapsed = *node_style.groups.visibility() == Visibility::Collapse;
            for row in &mut rows[first_row..] {
                row.group.get_or_insert(node_id);
                row.is_collapsed |= is_collapsed;
            }
            let used = acss_taffy::Used::new(&node_style, calcs);
            let height = acss_taffy::convert::dimension(node_style.groups.height(), used);
            sections.push(TableSection {
                node: Some(node_id),
                rows: first_row..rows.len(),
                height: SpecifiedHeight::of(height),
                is_body: display.inside() == DisplayInside::TableRowGroup,
            });
            cursor.end_section();
        }
        DisplayInside::TableRow => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            forget_boxes(doc, node_id);
            *row += 1;
            cursor.start_row();

            let height = {
                let used = acss_taffy::Used::new(&node_style, calcs);
                let height = acss_taffy::convert::dimension(node_style.groups.height(), used);
                SpecifiedHeight::of(height)
            };
            rows.push(TableRow {
                node_id,
                group: None,
                is_collapsed: *node_style.groups.visibility() == Visibility::Collapse,
                own_height: height.length,
                height,
            });

            with_fixed_up_children(
                doc,
                node_id,
                Tabular::Row,
                anonymous,
                |doc, children, anonymous| {
                    for child_id in children {
                        collect_table_cells(
                            doc,
                            child_id,
                            wm,
                            calcs,
                            is_fixed,
                            border_collapse,
                            row,
                            cursor,
                            cells,
                            rows,
                            sections,
                            anonymous,
                        );
                    }
                },
            );
        }
        DisplayInside::TableCell => {
            // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            // acrender: parsed and clamped as HTML says (1 to 1000 columns, up to 65534 rows), so
            // a table's grid stays as large as Chrome's at most
            let span = |name, max: u32| {
                node.attr(name)
                    .and_then(super::select::parse_non_negative_integer)
                    .map_or(1, |v| v.clamp(1, max) as u16)
            };
            let is_math = (node.element_data()).is_some_and(|el| el.name.ns == crate::ns!(mathml));
            let colspan = match is_math {
                true => span(crate::LocalName::from("columnspan"), 1000),
                false => span(local_name!("colspan"), 1000),
            };
            // A `rowspan` of 0 is all the rows left in the row group
            let to_the_end = node
                .attr(local_name!("rowspan"))
                .and_then(super::select::parse_non_negative_integer)
                == Some(0);
            let rowspan = match to_the_end {
                true => 65534,
                false => span(local_name!("rowspan"), 65534),
            };
            let mut style = table_taffy_style(&node_style, node.layout_flags(), calcs, wm);
            // (a cell is as large as its row and column)
            style.align_self = Some(taffy::AlignSelf::STRETCH);
            style.justify_self = Some(taffy::AlignSelf::STRETCH);
            style.aspect_ratio = None;
            let col = cursor.next_free();

            // acrender: in the collapsed borders model a cell's border is half of the borders
            // around it, set once they are all known (`CollapsedBorders`)
            if border_collapse == BorderCollapse::Collapse {
                style.border = taffy::Rect::zero();
            }

            // The margin properties do not apply to table-internal elements
            style.margin = taffy::Rect::ZERO.map(style_helpers::length);

            // In the first free column, also where it reaches over one that a cell of an earlier row
            // takes (<https://html.spec.whatwg.org/#algorithm-for-processing-rows>)
            style.grid_column = grid_columns(col, colspan);
            style.grid_row = taffy::Line {
                start: style_helpers::line(*row as i16),
                end: style_helpers::span(rowspan),
            };
            let height = SpecifiedHeight::of(style.size.height);
            if rowspan == 1 {
                if let Some(row) = rows.last_mut() {
                    row.height.widen(height);
                }
            }
            // acrender: a cell fills the rows it spans and its `height` is only a minimum (CSS 2
            // 17.5.3), as a definite height would keep the grid from stretching it; `min-height`
            // and `max-height` do not apply to cells, as in Chrome. Its columns are what its
            // `max-width` has a say in, which it is as wide as
            let limits = taffy::Line {
                start: std::mem::replace(&mut style.min_size, taffy::Size::auto()).width,
                end: std::mem::replace(&mut style.max_size, taffy::Size::auto()).width,
            };
            style.size.height = style_helpers::auto();
            if let Some(height) = height.length {
                style.min_size.height = style_helpers::length(height);
            }

            let width = std::mem::replace(&mut style.size.width, style_helpers::auto());
            let width = width_within(width, limits.map(Into::into), is_fixed);
            let padding = style.padding;
            let sides = [padding.left, padding.right, padding.top, padding.bottom];
            let has_percent_padding = sides.iter().any(|side| side.into_raw().uses_percentage());
            cells.push(TableCell {
                node_id,
                row: row.saturating_sub(1),
                column: col,
                row_span: rowspan,
                column_span: colspan,
                has_column_span: colspan != 1,
                style,
                width,
                height_is_definite: height.length.is_some(),
                has_percent_padding,
            });

            cursor.place(colspan, rowspan);
        }
        // acrender: after the fixup only a table caption is none of the above, which is laid out
        // around the grid (`layout::caption`)
        DisplayInside::Flow
        | DisplayInside::FlowRoot
        | DisplayInside::Flex
        | DisplayInside::Math
        | DisplayInside::Grid
        | DisplayInside::GridLanes
        | DisplayInside::Table => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
        }
        // Columns were collected by `collect_columns`
        DisplayInside::TableColumnGroup | DisplayInside::TableColumn => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
        }
        DisplayInside::None | DisplayInside::Contents => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
        }
    }
}

/// acrender: the `width` of a cell within its `min-width` and `max-width`, those that are lengths.
/// In the fixed layout a `min-width` is only the least that a `max-width` can be, as in Chrome
fn width_within(
    width: taffy::Dimension,
    limits: taffy::Line<taffy::Dimension>,
    is_fixed: bool,
) -> taffy::Dimension {
    let length = |of: taffy::Dimension| {
        let is_length = of.tag() == taffy::CompactLength::LENGTH_TAG;
        is_length.then(|| of.value())
    };
    let Some(own) = length(width) else {
        return width;
    };
    let (min, max) = (length(limits.start), length(limits.end));
    let least = min.unwrap_or(0.0);
    let within = max.map_or(own, |max| own.min(max.max(least)));
    style_helpers::length(match is_fixed {
        true => within,
        false => within.max(least),
    })
}

/// acrender: the kinds of box whose children the table fixup corrects
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tabular {
    Table,
    RowGroup,
    Row,
}

/// acrender: whether a box with `display` is a proper child of a `level` box, which the table fixup
/// leaves where it is (CSS Tables 3 §3.3): a table's row groups, rows, captions, column groups and
/// columns, a row group's rows, a row's cells. Any other child is wrapped.
fn is_proper_child(level: Tabular, display: Display) -> bool {
    match level {
        Tabular::Table => {
            display.outside() == DisplayOutside::TableCaption
                || matches!(
                    display.inside(),
                    DisplayInside::TableRowGroup
                        | DisplayInside::TableHeaderGroup
                        | DisplayInside::TableFooterGroup
                        | DisplayInside::TableRow
                        | DisplayInside::TableColumnGroup
                        | DisplayInside::TableColumn
                )
        }
        Tabular::RowGroup => display.inside() == DisplayInside::TableRow,
        Tabular::Row => display.inside() == DisplayInside::TableCell,
    }
}

/// acrender: the boxes `container_id`'s children generate, in order: its `::before`, its children
/// and its `::after`, with `display: contents` children replaced by their own (recursively) and
/// comments, `display: none` children and unstyled elements left out
fn tabular_children(doc: &mut BaseDocument, container_id: NodeId, out: &mut Vec<NodeId>) {
    let node = &doc.nodes[container_id];
    // (those of the table itself are up to date, `collect_layout_children`)
    let is_part = |display: Display| display.is_contents() || display.inside().is_table_part();
    if node.is_element() && node.display_style().is_some_and(is_part) {
        super::construct::flush_pseudo_elements(doc, container_id);
        doc.nodes[container_id].remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
    }
    let node = &doc.nodes[container_id];
    let child_ids: Vec<NodeId> = node
        .before()
        .into_iter()
        .chain(node.box_children())
        .chain(node.after())
        .collect();
    for child_id in child_ids {
        let child = &mut doc.nodes[child_id];
        if child.is_in_top_layer() {
            continue;
        }
        match child.data.kind() {
            NodeKind::Comment | NodeKind::Document => continue,
            NodeKind::Text => {
                out.push(child_id);
                continue;
            }
            NodeKind::Element | NodeKind::AnonymousBlock => {}
        }
        let Some(display) = child.display_style() else {
            continue;
        };
        if display.is_none() || display.is_contents() {
            child.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
        }
        if display.is_none() {
            // acrender: no box (Chromium's rect for it is all zeros): a row or cell hidden since its
            // table was last laid out kept its box
            *child.unrounded_layout_mut() = taffy::Layout::new();
            *child.final_layout_mut() = taffy::Layout::new();
            child.layout_parent.set(None);
        }
        if display.is_contents() {
            crate::with_stack(|| tabular_children(doc, child_id, out));
        } else if !display.is_none() {
            out.push(child_id);
        }
    }
}

/// acrender: `container_id`'s children as a `level` box of a table holds them after the table fixup
/// (CSS Tables 3 §3.3, CSS 2.1 §17.2.1). Proper children stay; each run of other children, floating and
/// positioned ones too (with the white space between them), is wrapped in an anonymous row (in a table or
/// row group) or cell (in a row), which is pushed to `anonymous`. White space outside a run
/// generates no box. An anonymous box inherits from the box whose children it wraps, the nearest
/// box that is not an anonymous table box.
fn fixed_up_children(
    doc: &mut BaseDocument,
    container_id: NodeId,
    level: Tabular,
    anonymous: &mut ThinVec<NodeId>,
) -> Vec<NodeId> {
    let mut children = Vec::new();
    tabular_children(doc, container_id, &mut children);

    let container = &doc.nodes[container_id];
    let style_parent = match container.parent {
        Some(parent) if container.flags.is_anonymous_table_box() => parent,
        _ => container_id,
    };
    let wrapper = match level {
        Tabular::Table | Tabular::RowGroup => NodeFlags::IS_ANONYMOUS_TABLE_ROW,
        Tabular::Row => NodeFlags::IS_ANONYMOUS_TABLE_CELL,
    };

    let mut boxes = Vec::with_capacity(children.len());
    let mut run: Option<NodeId> = None;
    let mut white_space: Vec<NodeId> = Vec::new();
    for child_id in children {
        let child = &doc.nodes[child_id];
        if child.is_whitespace_node() {
            if run.is_some() {
                white_space.push(child_id);
            }
            continue;
        }
        if child
            .display_style()
            .is_some_and(|display| is_proper_child(level, display))
        {
            run = None;
            white_space.clear();
            boxes.push(child_id);
            continue;
        }
        let wrapper_id = match run {
            Some(wrapper_id) => wrapper_id,
            None => {
                let wrapper_id = create_anonymous_box_node(doc, style_parent, wrapper);
                anonymous.push(wrapper_id);
                boxes.push(wrapper_id);
                run = Some(wrapper_id);
                wrapper_id
            }
        };
        let wrapped = &mut doc.nodes[wrapper_id].children;
        wrapped.extend(white_space.drain(..));
        wrapped.push(child_id);
    }
    boxes
}

/// acrender: run `f` on `node_id`'s fixed-up children (as a `level` box) and the list that owns the
/// anonymous boxes made for them. An anonymous row's cells belong to the owner of the row
/// (`anonymous`); the anonymous rows and cells inside a row group or row belong to it, so they
/// restyle with it, and those of its previous construction are freed first.
fn with_fixed_up_children(
    doc: &mut BaseDocument,
    node_id: NodeId,
    level: Tabular,
    anonymous: &mut ThinVec<NodeId>,
    f: impl FnOnce(&mut BaseDocument, Vec<NodeId>, &mut ThinVec<NodeId>),
) {
    if doc.nodes[node_id].flags.is_anonymous_table_box() {
        let children = fixed_up_children(doc, node_id, level, anonymous);
        f(doc, children, anonymous);
        return;
    }
    for old in std::mem::take(&mut doc.nodes[node_id].anonymous_blocks) {
        doc.deallocate_anonymous_block(old);
    }
    let mut owned = ThinVec::new();
    let children = fixed_up_children(doc, node_id, level, &mut owned);
    f(doc, children, &mut owned);
    doc.nodes[node_id].anonymous_blocks = owned;
}

pub struct RangeIter(Range<usize>);

impl Iterator for RangeIter {
    type Item = taffy::NodeId;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(taffy::NodeId::from)
    }
}

impl taffy::TraversePartialTree for TableTreeWrapper<'_, '_> {
    type ChildIter<'a>
        = RangeIter
    where
        Self: 'a;

    #[inline(always)]
    fn child_ids(&self, _node_id: taffy::NodeId) -> Self::ChildIter<'_> {
        RangeIter(0..self.ctx.cells.len())
    }

    #[inline(always)]
    fn child_count(&self, _node_id: taffy::NodeId) -> usize {
        self.ctx.cells.len()
    }

    #[inline(always)]
    fn get_child_id(&self, _node_id: taffy::NodeId, index: usize) -> taffy::NodeId {
        index.into()
    }
}
impl taffy::TraverseTree for TableTreeWrapper<'_, '_> {}

impl taffy::LayoutPartialTree for TableTreeWrapper<'_, '_> {
    type CoreContainerStyle<'a>
        = &'a taffy::Style<String>
    where
        Self: 'a;

    type CustomIdent = String;

    fn get_core_container_style(&self, _node_id: taffy::NodeId) -> &taffy::Style<String> {
        self.style.as_ref().unwrap_or(&self.ctx.style)
    }

    fn resolve_calc_value(&self, calc_ptr: taffy::style::CalcHandle, parent_size: f32) -> f32 {
        resolve_calc_value(calc_ptr, parent_size)
    }

    fn set_unrounded_layout(&mut self, node_id: taffy::NodeId, layout: &taffy::Layout) {
        let index = usize::from(node_id);
        let cell = self.ctx.cells[index].node_id;
        let shift = self.doc.nodes[cell].baseline_shift();
        let shift = self.doc.layout_frame().logical_rect(shift);
        let own = match self.ctx.cells[index].has_percent_padding {
            true => self.doc.padding_of_cell(cell),
            false => layout.padding + shift,
        };
        let mut layout = taffy::Layout {
            padding: own,
            ..*layout
        };
        if let Some(shown) = &mut self.shown {
            let place = shown.table.cells[index];
            let across = match self.ctx.style.direction {
                taffy::Direction::Rtl => shown.table.columns.length() - place.start - place.width,
                taffy::Direction::Ltr => place.start,
            };
            let by = taffy::Point {
                x: shown.left + across - layout.location.x,
                y: place.down,
            };
            layout.location.x += by.x;
            layout.location.y += by.y;
            layout.size = taffy::Size {
                width: place.width,
                height: place.height,
            };
            if by != taffy::Point::ZERO {
                shown.moved.insert(cell, by);
            }
            let overflow = self.ctx.cells[index].style.overflow;
            let own = layout.scrollable_overflow_rect;
            let (at, size, edges) = (layout.location, layout.size, layout.border);
            let flows_out = |overflow| overflow == taffy::Overflow::Visible;
            let right = match flows_out(overflow.x) {
                true => size.width.max(own.right() + edges.left),
                false => size.width,
            };
            let bottom = match flows_out(overflow.y) {
                true => size.height.max(own.bottom() + edges.top),
                false => size.height,
            };
            if size.width > 0.0 && size.height > 0.0 {
                let reach = &mut shown.reach;
                reach.left = reach.left.min(at.x);
                reach.right = reach.right.max(at.x + right);
                reach.top = reach.top.min(at.y);
                reach.bottom = reach.bottom.max(at.y + bottom);
            }
        }
        self.doc
            .set_unrounded_layout(crate::taffy_node_id(cell), &layout)
    }

    fn compute_child_layout(
        &mut self,
        node_id: taffy::NodeId,
        inputs: taffy::tree::LayoutInput,
    ) -> taffy::LayoutOutput {
        let index = usize::from(node_id);
        let cell = &self.ctx.cells[index];
        let node_id = crate::taffy_node_id(cell.node_id);
        let mut inputs = inputs;
        if inputs.known_dimensions.height.is_some() {
            inputs.known_dimensions_are_definite.height = cell.height_is_definite;
        }
        let place = self.shown.as_ref().map(|shown| shown.table.cells[index]);
        let asked = inputs.known_dimensions;
        let (Some(place), Some(width), Some(height)) = (place, asked.width, asked.height) else {
            return self.doc.compute_child_layout(node_id, inputs);
        };
        inputs.known_dimensions = taffy::Size {
            width: Some(place.width),
            height: Some(place.height),
        };
        let mut output = self.doc.compute_child_layout(node_id, inputs);
        output.size = taffy::Size { width, height };
        output
    }
}

impl taffy::LayoutGridContainer for TableTreeWrapper<'_, '_> {
    type GridContainerStyle<'a>
        = &'a taffy::Style<String>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = &'a taffy::Style<String>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: taffy::NodeId) -> Self::GridContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_grid_child_style(&self, child_node_id: taffy::NodeId) -> Self::GridItemStyle<'_> {
        &self.ctx.cells[usize::from(child_node_id)].style
    }

    fn set_detailed_grid_info(
        &mut self,
        _node_id: taffy::NodeId,
        detailed_grid_info: DetailedGridInfo<String>,
    ) {
        *self.ctx.computed_grid_info.borrow_mut() = Some(detailed_grid_info);
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use markup5ever::{QualName, local_name, ns};

    use crate::layout::display::{Display, DisplayInside, DisplayOutside};
    use crate::node::{NodeFlags, SpecialElementData};
    use crate::scrolling::ScrollTarget;
    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    fn load(html: &str) -> BaseDocument {
        let viewport = Some(Viewport::new(800, 600, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .is_some_and(|el| el.attr(local_name!("id")) == Some(name))
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    fn rect(doc: &BaseDocument, name: &str) -> (f32, f32, f32, f32) {
        let node = &doc.nodes[by_id(doc, name)];
        let point = node.absolute_position(0.0, 0.0);
        let (x, y) = (point.x, point.y);
        let size = node.final_layout().size;
        (x, y, size.width, size.height)
    }

    fn table(doc: &BaseDocument, id: NodeId) -> &super::TableContext {
        match &doc.nodes[id].element_data().unwrap().special_data {
            SpecialElementData::TableRoot(context) => context,
            _ => panic!("not a table root"),
        }
    }

    /// acrender: the collapsed borders of a huge grid take memory and time in proportion to its
    /// rows and cells, never to rows × columns: 100,000 rows under one cell spanning 1000 columns,
    /// and 1000 cells spanning 65,534 rows each
    #[test]
    fn collapsed_borders_of_a_huge_grid_stay_linear() {
        let doc = load(
            "<table id=t style=\"border-collapse: collapse; border: 2px solid\">\
             <tr id=r><td id=c style=\"border: 1px solid\"></td></tr></table>",
        );
        let (t, r, c) = (by_id(&doc, "t"), by_id(&doc, "r"), by_id(&doc, "c"));
        let row = |_| super::TableRow {
            node_id: r,
            group: None,
            is_collapsed: false,
            own_height: None,
            height: super::SpecifiedHeight::default(),
        };
        let cell = |row: u16, column: u16, row_span: u16, column_span: u16| super::TableCell {
            node_id: c,
            row,
            column,
            row_span,
            column_span,
            has_column_span: column_span != 1,
            style: taffy::Style::default(),
            width: taffy::Dimension::auto(),
            height_is_definite: false,
            has_percent_padding: false,
        };
        let resolve = |rows: &[super::TableRow], cells: &[super::TableCell], columns: usize| {
            super::CollapsedBorders::new(&doc, t, Default::default(), rows, &[], cells, columns)
        };

        let rows: Vec<_> = (0..100_000).map(row).collect();
        let cells: Vec<_> = std::iter::once(cell(0, 0, 1, 1000))
            .chain((1..u16::MAX).map(|r| cell(r, 0, 1, 1)))
            .collect();
        let borders = resolve(&rows, &cells, 1000);
        let runs = borders.vertical_runs().len() + borders.horizontal_runs().len();
        assert!(runs <= 4 * (rows.len() + cells.len()), "{runs} runs");
        assert_eq!(borders.size(), (100_000, 1000));
        assert_eq!(borders.table.left, 1.0, "the table's border wins outside");

        let rows: Vec<_> = (0..65_534).map(row).collect();
        let cells: Vec<_> = (0..1000)
            .map(|column| cell(0, column, 65_534, 1))
            .chain((0..65_534).map(|r| cell(r, 1000, 1, 1)))
            .collect();
        let borders = resolve(&rows, &cells, 1001);
        let runs = borders.vertical_runs().len() + borders.horizontal_runs().len();
        assert!(runs <= 4 * (rows.len() + cells.len()), "{runs} runs");
        assert_eq!(
            borders
                .vertical_runs()
                .iter()
                .filter(|run| run.line == 500)
                .count(),
            1,
            "one run between two spanning cells"
        );
    }

    /// acrender: in the automatic table layout every row's cells size the columns from their
    /// content and widths, which the `<col>`s' widths join (content wider than a width widens its
    /// column, but a narrow table shrinks columns to their content's minimum); spare width goes to
    /// the columns without a width in proportion to their content, a spanning cell's width is
    /// shared out the same way, and percentages take their share first; the fixed layout takes the
    /// widths of the `<col>`s, then of the first row's cells (all measured in Chrome, to its 1/64px)
    #[test]
    fn every_row_sizes_the_columns_of_an_automatic_table() {
        let cases: [(&str, &str, &[f32]); 34] = [
            (
                "n10",
                "<tr><td style=\"width:30px\"></td><td style=\"width:20px\"></td></tr>",
                &[14.0, 4.0, 4.0],
            ),
            (
                "n40",
                "<tr><td style=\"width:30px\"></td><td style=\"width:20px\"></td></tr>",
                &[40.0, 19.59375, 14.40625],
            ),
            (
                "n40",
                "<tr><td style=\"width:30px\"></td><td></td></tr>",
                &[40.0, 30.0, 4.0],
            ),
            (
                "n10",
                "<col style=\"width:30px\"><col style=\"width:20px\"><tr><td></td><td></td></tr>",
                &[14.0, 4.0, 4.0],
            ),
            (
                "",
                "<col style=\"width:30px\"><tr><td></td><td></td></tr>",
                &[40.0, 30.0, 4.0],
            ),
            (
                "n80",
                "<tr><td><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i></td><td><i style=\"width:40px\"></i><wbr><i style=\"width:30px\"></i></td></tr>",
                &[80.0, 18.0, 56.0],
            ),
            (
                "n100",
                "<tr><td><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i></td><td><i style=\"width:40px\"></i><wbr><i style=\"width:30px\"></i></td><td style=\"width:30px\"><i style=\"width:5px\"></i><wbr><i style=\"width:5px\"></i></td></tr>",
                &[100.0, 14.0, 44.0, 34.0],
            ),
            (
                "",
                "<col style=\"width:20px\"><tr><td><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i></td></tr>",
                &[24.0, 20.0],
            ),
            (
                "",
                "<tr><td style=\"width:20px\"></td></tr><tr><td><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i></td></tr>",
                &[28.0, 24.0, 24.0],
            ),
            (
                "n60",
                "<tr><td colspan=2><i style=\"width:50px\"></i><wbr><i style=\"width:50px\"></i></td></tr><tr><td><i style=\"width:10px\"></i><wbr><i style=\"width:10px\"></i></td><td><i style=\"width:5px\"></i><wbr><i style=\"width:5px\"></i></td></tr>",
                &[60.0, 56.0, 34.09375, 19.90625],
            ),
            (
                "",
                "<tr><td style=\"width:50%\"><i style=\"width:10px\"></i></td><td><i style=\"width:10px\"></i></td></tr>",
                &[34.0, 14.0, 14.0],
            ),
            (
                "n200",
                "<tr><td style=\"width:50%\"><i style=\"width:10px\"></i></td><td><i style=\"width:10px\"></i></td><td><i style=\"width:30px\"></i></td></tr>",
                &[200.0, 96.0, 28.0, 68.0],
            ),
            (
                "n200",
                "<tr><td style=\"width:20%\"><i style=\"width:10px\"></i></td><td style=\"width:20px\"><i style=\"width:10px\"></i></td><td><i style=\"width:30px\"></i></td></tr>",
                &[200.0, 38.398_44, 24.0, 129.601_56],
            ),
            (
                "mn",
                "<tr><td style=\"width:30px\"></td><td></td></tr>",
                &[200.0, 34.0, 160.0],
            ),
            (
                "mx",
                "<tr><td style=\"width:30px\"></td><td></td></tr>",
                &[20.0, 10.0, 4.0],
            ),
            (
                "",
                "<tr><td style=\"min-width:50px\"></td><td style=\"max-width:5px\"><i style=\"width:20px\"></i></td></tr>",
                &[69.0, 54.0, 9.0],
            ),
            (
                "w",
                "<tr><td style=\"width:30px\"></td><td style=\"width:20px\"></td></tr>",
                &[300.0, 172.34375, 121.65625],
            ),
            (
                "w",
                "<tr><td><div style=\"width:10px;height:1px\"></div></td><td><div style=\"width:40px;height:1px\"></div></td></tr>",
                &[300.0, 70.960_94, 223.039_06],
            ),
            (
                "w",
                "<tr><td><div style=\"width:10px;height:1px\"></div></td><td><div style=\"width:40px;height:1px\"></div></td><td style=\"width:20px\"></td></tr>",
                &[300.0, 64.6875, 203.3125, 24.0],
            ),
            (
                "c",
                "<tr><td colspan=2></td></tr><tr><td style=\"width:10px\"></td><td style=\"width:auto\"></td></tr>",
                &[34.0, 33.0, 13.0, 20.0],
            ),
            (
                "",
                "<tr><td colspan=2 style=\"width:100px\"></td></tr><tr><td style=\"width:10px\"></td><td></td></tr>",
                &[108.0, 104.0, 14.0, 88.0],
            ),
            (
                "",
                "<tr><td colspan=2 style=\"width:100px\"></td></tr><tr><td></td><td></td></tr>",
                &[108.0, 104.0, 51.0, 51.0],
            ),
            (
                "",
                "<tr><td colspan=2 style=\"width:100px\"></td></tr><tr><td style=\"width:10px\"></td><td style=\"width:30px\"></td></tr>",
                &[108.0, 104.0, 29.75, 72.25],
            ),
            (
                "",
                "<tr><td colspan=2 style=\"width:100px\"></td></tr><tr><td><div style=\"width:30px;height:1px\"></div></td>\
              <td><div style=\"width:10px;height:1px\"></div></td></tr>",
                &[108.0, 104.0, 72.25, 29.75],
            ),
            (
                "c",
                "<tr><td style=\"width:30px\"></td><td style=\"width:20px\"></td></tr>\
              <tr><td style=\"width:50px\"></td><td></td></tr>",
                &[87.0, 53.0, 33.0, 53.0, 33.0],
            ),
            (
                "c",
                "<tr><td style=\"width:auto\"></td></tr><tr><td style=\"width:40px\"></td></tr>",
                &[44.0, 43.0, 43.0],
            ),
            (
                "c",
                "<tr><td style=\"box-sizing:border-box\"></td></tr><tr><td style=\"padding:5px\"></td></tr>",
                &[42.0, 41.0, 41.0],
            ),
            (
                "c",
                "<colgroup><col style=\"width:20px\"></colgroup><tr><td style=\"width:10px\"></td></tr>\
              <tr><td style=\"width:50px\"></td></tr>",
                &[54.0, 53.0, 53.0],
            ),
            (
                "c",
                "<tr><td colspan=2></td></tr><tr><td style=\"width:10px\"></td><td style=\"width:10px\"></td></tr>",
                &[34.0, 33.0, 16.5, 16.5],
            ),
            (
                "",
                "<colgroup><col style=\"width:100px\"><col></colgroup><tr><td></td><td style=\"width:20px\"></td></tr>",
                &[130.0, 100.0, 24.0],
            ),
            (
                "",
                "<tr><td style=\"width:30px\"><div style=\"width:80px;height:1px\"></div></td>\
              <td style=\"width:20px\"></td></tr>",
                &[114.0, 84.0, 24.0],
            ),
            (
                "f",
                "<tr><td style=\"width:30px\"></td><td></td></tr><tr><td style=\"width:80px\"></td>\
              <td style=\"width:90px\"></td></tr>",
                &[300.0, 34.0, 260.0, 34.0, 260.0],
            ),
            (
                "w",
                "<tr><td style=\"width:30px\"></td><td>x</td></tr>",
                &[300.0, 34.0, 260.0],
            ),
            (
                "g",
                "<colgroup><col style=\"width:40px\"></colgroup><tr><td style=\"width:60px\"></td><td></td></tr>",
                &[200.0, 40.0, 154.0],
            ),
        ];
        let mut failures = Vec::new();
        for (class, rows, widths) in cases {
            let doc = load(&format!(
                "<style>body {{ margin: 0 }} td {{ padding: 1px; font-size: 1px; height: 10px; \
                 border: 1px solid }} .c {{ border-collapse: collapse }} .c td {{ width: 30px }} \
                 .f {{ table-layout: fixed; width: 300px }} .w {{ width: 300px }} \
                 .g {{ table-layout: fixed; width: 200px }} .n10 {{ width: 10px }} \
                 .n40 {{ width: 40px }} .n60 {{ width: 60px }} .n80 {{ width: 80px }} \
                 .n100 {{ width: 100px }} .n200 {{ width: 200px }} .mn {{ min-width: 200px }} \
                 .mx {{ max-width: 20px }} i {{ display: inline-block; height: 1px }}</style><table id=t class={class}>{rows}</table>"
            ));
            let t = by_id(&doc, "t");
            let cells = table(&doc, t).cells.iter().map(|cell| cell.node_id);
            let measured: Vec<f32> = std::iter::once(t)
                .chain(cells)
                .map(|node| doc.nodes[node].unrounded_layout().size.width)
                .collect();
            let near = |(a, b): (&f32, &f32)| (a - b).abs() <= 1.0 / 64.0;
            if measured.len() != widths.len() || !measured.iter().zip(widths).all(near) {
                failures.push(format!("{rows}: {measured:?} != {widths:?}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// acrender: `colspan` and `rowspan` are parsed as HTML integers and clamped as in Chrome
    /// (`colspan` 1 to 1000, `rowspan` up to 65534; 0 or junk is 1)
    #[test]
    fn spans_are_parsed_and_clamped_as_in_chrome() {
        let doc = load(
            "<table id=t style=\"table-layout: fixed; width: 9px\"><tr><td colspan=\"5000\"></td><td rowspan=\" 2px\"></td>\
             <td colspan=\"0\"></td><td colspan=\"70000\"></td><td colspan=x></td></tr><tr></tr></table>",
        );
        let spans: Vec<_> = table(&doc, by_id(&doc, "t"))
            .cells
            .iter()
            .map(|cell| (cell.column_span, cell.row_span))
            .collect();
        assert_eq!(spans, [(1000, 1), (1, 2), (1, 1), (1000, 1), (1, 1)]);
    }

    /// acrender: a cell's column skips the columns rowspan cells above it still occupy, as Taffy's
    /// placement does (the column backgrounds and collapsed borders are drawn by it)
    /// Chrome 159, on the same tables
    #[test]
    fn percentages_of_the_padding_of_cells_are_of_the_table() {
        let of = |table: &str, cell: &str, width: f32| {
            let mut doc = load(&format!(
                "<!doctype html><style>body {{ margin: 0 }} td {{ padding: 1px }} i {{ display: block; height: 20px }}</style>\
                 <table style='{table}'><tr><td id=c style='{cell}'><i id=d style='width: 50px'></i><td><i style='width: {width}px'></i></table>"
            ));
            let known = (rect(&doc, "c"), rect(&doc, "d"));
            doc.resolve(0.0);
            assert_eq!(known, (rect(&doc, "c"), rect(&doc, "d")));
            let (cell, own) = known;
            ([cell.2, cell.3], [own.0 - cell.0, own.1 - cell.1])
        };
        let near = |of: ([f32; 2], [f32; 2]), other: ([f32; 2], [f32; 2])| {
            let pairs =
                of.0.into_iter()
                    .chain(of.1)
                    .zip(other.0.into_iter().chain(other.1));
            pairs.into_iter().all(|(a, b)| (a - b).abs() < 0.51)
        };
        for (table, cell, width, chrome) in [
            (
                "width: 300px",
                "padding: 10%",
                90.0,
                ([103.5, 80.0], [29.6, 30.0]),
            ),
            (
                "width: 300px; table-layout: fixed",
                "padding: 10%",
                90.0,
                ([147.0, 80.0], [29.6, 30.0]),
            ),
            (
                "width: 300px; border-spacing: 0",
                "padding: 0 0 0 20%",
                90.0,
                ([105.6, 22.0], [60.0, 1.0]),
            ),
            (
                "width: 300px; border: 5px solid; border-spacing: 10px",
                "padding: 10%",
                9.0,
                ([213.1, 78.0], [27.0, 29.0]),
            ),
            (
                "width: 300px; table-layout: fixed",
                "box-sizing: border-box; padding: 0 50px; width: 30px",
                9.0,
                ([100.0, 22.0], [50.0, 1.0]),
            ),
        ] {
            let ours = of(table, cell, width);
            assert!(near(ours, chrome), "{table}; {cell}: {ours:?} {chrome:?}");
        }
    }

    #[test]
    fn a_cell_after_a_rowspan_cell_is_in_the_next_free_column() {
        let doc = load(
            "<table id=t><tr><td rowspan=2>a</td><td colspan=2>b</td></tr>\
             <tr><td>c</td><td>d</td></tr><tr><td>e</td><td>f</td><td>g</td></tr></table>",
        );
        let places: Vec<(u16, u16)> = table(&doc, by_id(&doc, "t"))
            .cells
            .iter()
            .map(|cell| (cell.row, cell.column))
            .collect();
        assert_eq!(
            places,
            [(0, 0), (0, 1), (1, 1), (1, 2), (2, 0), (2, 1), (2, 2)]
        );
    }

    #[test]
    fn block_children_of_a_table_share_an_anonymous_row_and_cell() {
        let doc = load(
            "<style>body { margin: 0 }</style>\
             <div id=t style=\"display: table\"><div id=a style=\"height: 20px\">a</div><div id=b style=\"height: 20px\">b</div></div>",
        );
        assert_eq!(rect(&doc, "t").3, 40.0);
        assert_eq!(rect(&doc, "b").1, 20.0);
        let (a, b) = (by_id(&doc, "a"), by_id(&doc, "b"));
        let cell = doc.nodes[a].layout_parent.get().unwrap();
        assert_eq!(doc.nodes[b].layout_parent.get(), Some(cell));
        assert!(
            doc.nodes[cell]
                .flags
                .contains(NodeFlags::IS_ANONYMOUS_TABLE_CELL)
        );
        let display = doc.nodes[cell].display_style().unwrap();
        assert_eq!(
            (display.outside(), display.inside()),
            (DisplayOutside::InternalTable, DisplayInside::TableCell)
        );
        let context = table(&doc, by_id(&doc, "t"));
        assert_eq!((context.rows.len(), context.cells.len()), (1, 1));
        let row = context.rows[0].node_id;
        assert!(
            doc.nodes[row]
                .flags
                .contains(NodeFlags::IS_ANONYMOUS_TABLE_ROW)
        );
        assert_eq!(
            doc.nodes[row].display_style().unwrap().inside(),
            DisplayInside::TableRow
        );
    }

    #[test]
    fn a_min_width_table_around_a_block_fills_its_container() {
        let doc = load(
            "<style>body { margin: 0 }</style>\
             <div style=\"width: 300px\"><div id=t style=\"display: table; min-width: 100%\"><div style=\"height: 40px\">x</div></div></div>",
        );
        assert_eq!(rect(&doc, "t"), (0.0, 0.0, 300.0, 40.0));
    }

    #[test]
    fn a_block_beside_a_cell_gets_its_own_anonymous_cell() {
        let doc = load(
            "<style>body { margin: 0; font: 16px/20px sans-serif }</style>\
             <div style=\"display: table; width: 400px; border-spacing: 0\">\
               <div id=cell style=\"display: table-cell; width: 100px; height: 50px\"></div>\
               <div id=blk style=\"width: 200px\">Beside the cell</div>\
             </div>\
             <table style=\"border-spacing: 0\"><tr><td id=td style=\"padding: 0; display: block\">A block td</td></tr></table>",
        );
        assert_eq!(rect(&doc, "cell"), (0.0, 0.0, 100.0, 50.0));
        let blk = rect(&doc, "blk");
        assert_eq!((blk.0, blk.2), (100.0, 200.0));
        let td = rect(&doc, "td");
        assert_eq!(td.1, 50.0);
        assert!(td.2 > 0.0 && td.3 == 20.0);
    }

    #[test]
    fn cells_outside_rows_get_an_anonymous_row_per_run() {
        let doc = load(
            "<style>body { margin: 0 } .c { display: table-cell; height: 10px }</style>\
             <div id=t style=\"display: table; border-spacing: 0\">\
               <div id=a class=c style=\"width: 50px\"></div><div id=b class=c style=\"width: 50px\"></div>\
               <div style=\"display: table-row\"><div id=c class=c style=\"width: 20px\"></div></div>\
               <div id=d class=c style=\"width: 30px\"></div>\
             </div>",
        );
        assert_eq!(rect(&doc, "t"), (0.0, 0.0, 100.0, 30.0));
        assert_eq!(rect(&doc, "a"), (0.0, 0.0, 50.0, 10.0));
        assert_eq!(rect(&doc, "b"), (50.0, 0.0, 50.0, 10.0));
        assert_eq!(rect(&doc, "c"), (0.0, 10.0, 50.0, 10.0));
        assert_eq!(rect(&doc, "d"), (0.0, 20.0, 50.0, 10.0));
        assert_eq!(table(&doc, by_id(&doc, "t")).rows.len(), 3);
    }

    #[test]
    fn children_of_row_groups_and_rows_are_wrapped_too() {
        let doc = load(
            "<style>body { margin: 0; font: 16px/20px sans-serif }</style>\
             <div id=t style=\"display: table; border-spacing: 0\">\
               <div id=g style=\"display: table-row-group\"><div id=gb style=\"height: 30px; width: 40px\">g</div></div>\
               <div style=\"display: table-row\"><div id=c style=\"display: table-cell; width: 50px\"></div><span id=s>s</span> <div id=rb>b</div></div>\
             </div>",
        );
        assert_eq!(rect(&doc, "gb").3, 30.0);
        assert_eq!(rect(&doc, "t").3, 70.0);
        let (s, rb) = (rect(&doc, "s"), rect(&doc, "rb"));
        assert_eq!((s.0, s.1), (50.0, 30.0));
        assert_eq!((rb.0, rb.1), (50.0, 50.0));
        let context = table(&doc, by_id(&doc, "t"));
        assert_eq!(context.rows[0].group, Some(by_id(&doc, "g")));
    }

    #[test]
    fn white_space_between_table_parts_makes_no_boxes() {
        let doc = load(
            "<table id=t>\n  <tr>\n    <td>x</td>\n  </tr>\n</table>\n<div id=d style=\"display: table; white-space: pre\"> <div style=\"display: table-row\"> <div style=\"display: table-cell\">x</div> </div> </div>",
        );
        for name in ["t", "d"] {
            let context = table(&doc, by_id(&doc, name));
            assert_eq!((context.rows.len(), context.cells.len()), (1, 1), "{name}");
            assert!(
                !doc.nodes[context.cells[0].node_id].is_anonymous(),
                "{name}"
            );
        }
    }

    #[test]
    fn white_space_inside_a_wrapped_run_is_kept() {
        let doc = load(
            "<style>body { margin: 0; font: 16px monospace } div { display: table }</style>\
             <div id=spaced><span>a</span> <span>b</span></div><div id=tight><span>a</span><span>b</span></div>",
        );
        assert!(rect(&doc, "spaced").2 > rect(&doc, "tight").2);
    }

    #[test]
    fn generated_content_and_text_of_a_table_are_wrapped() {
        let doc = load(
            "<style>body { margin: 0; font: 16px/20px sans-serif } #t::before { content: \"before\" }</style>\
             <div id=t style=\"display: table\">text</div>",
        );
        let t = by_id(&doc, "t");
        assert_eq!(rect(&doc, "t").3, 20.0);
        let context = table(&doc, t);
        assert_eq!(context.cells.len(), 1);
        let cell = context.cells[0].node_id;
        assert_eq!(doc.nodes[cell].children.len(), 2);
        assert_eq!(doc.nodes[cell].children[0], doc.nodes[t].before().unwrap());
    }

    #[test]
    fn rows_and_row_groups_have_generated_content() {
        let mut doc = load(
            "<style>body { margin: 0; font: 16px/20px sans-serif } table { border-spacing: 0 } td { padding: 0 } \
             .cell::before { content: ''; display: table-cell; width: 30px; height: 30px } \
             .text::after { content: 'text' }</style>\
             <table id=empty><tr class=cell></tr></table>\
             <table id=row><tr id=r><td>x</td></tr></table>\
             <table id=group><tbody class=text><tr><td>x</td></tr></tbody></table>\
             <div id=within style='display: table'><div style='display: table-row'>\
             <b style='display: contents' class=text></b></div></div>",
        );
        assert_eq!((rect(&doc, "empty").2, rect(&doc, "empty").3), (30.0, 30.0));
        assert_eq!(
            (rect(&doc, "group").3, rect(&doc, "within").3),
            (40.0, 20.0)
        );
        let cells = |doc: &BaseDocument| table(doc, by_id(doc, "row")).cells.len();
        assert_eq!((rect(&doc, "row").3, cells(&doc)), (20.0, 1));
        let r = by_id(&doc, "r");
        let class = crate::QualName::new(None, crate::ns!(), crate::local_name!("class"));
        doc.mutate().set_attribute(r, class.clone(), "cell");
        doc.resolve(0.0);
        assert_eq!((rect(&doc, "row").3, cells(&doc)), (30.0, 2));
        doc.mutate().clear_attribute(r, class);
        doc.resolve(0.0);
        assert_eq!((rect(&doc, "row").3, cells(&doc)), (20.0, 1));
    }

    fn style_value(doc: &BaseDocument, node: NodeId, name: &str) -> Option<String> {
        doc.nodes[node].style().and_then(|s| s.value(name))
    }

    #[test]
    fn anonymous_rows_and_cells_restyle_with_the_box_they_wrap() {
        let mut doc = load(
            "<div id=t style=\"display: table\">t<div id=g style=\"display: table-row-group\">g</div></div>\
             <div id=o><span style=\"display: table-cell\">o</span></div>",
        );
        let style = QualName::new(None, ns!(), "style".into());
        for (name, css) in [
            ("t", "display: table; color: rgb(0, 128, 0)"),
            ("g", "display: table-row-group; color: rgb(0, 0, 255)"),
            ("o", "color: rgb(255, 0, 0)"),
        ] {
            let id = by_id(&doc, name);
            doc.mutate().set_attribute(id, style.clone(), css);
            doc.resolve(0.0);
            let expected = css.rsplit(": ").next().unwrap();
            let mut anonymous: Vec<NodeId> = doc.nodes[id].anonymous_blocks.to_vec();
            let mut seen = 0;
            while let Some(anon) = anonymous.pop() {
                anonymous.extend(doc.nodes[anon].anonymous_blocks.iter().copied());
                if doc.nodes[anon].flags.is_anonymous_table_box() {
                    seen += 1;
                    assert_eq!(
                        style_value(&doc, anon, "color").as_deref(),
                        Some(expected),
                        "{name}"
                    );
                }
            }
            assert!(seen >= 2, "{name}: {seen} anonymous table boxes");
        }
    }

    #[test]
    fn reconstruction_frees_the_anonymous_boxes_it_replaces() {
        let mut doc = load(
            "<div id=t style=\"display: table\"><div>t</div>\
               <div id=g style=\"display: table-row-group\"><div>g</div>\
                 <div id=r style=\"display: table-row\"><div>r</div></div></div></div>",
        );
        for name in ["t", "g", "r"] {
            let parent = by_id(&doc, name);
            let before = doc.nodes.len();
            for _ in 0..20 {
                let mut mutator = doc.mutate();
                let div = QualName::new(None, ns!(html), local_name!("div"));
                let child = mutator.create_element(div, Vec::new());
                let text = mutator.create_text_node("x");
                mutator.append_children(child, &[text]);
                mutator.append_children(parent, &[child]);
                drop(mutator);
                doc.resolve(0.0);
                doc.mutate().remove_and_drop_node(child);
                doc.resolve(0.0);
                assert_eq!(doc.nodes.len(), before, "{name}");
            }
        }
    }

    #[test]
    fn a_block_added_to_a_table_later_is_laid_out() {
        let mut doc =
            load("<style>body { margin: 0 }</style><div id=t style=\"display: table\"></div>");
        let t = by_id(&doc, "t");
        let mut mutator = doc.mutate();
        let child = mutator.create_element(
            QualName::new(None, ns!(html), local_name!("div")),
            Vec::new(),
        );
        mutator.append_children(t, &[child]);
        mutator.set_attribute(
            child,
            QualName::new(None, ns!(), "style".into()),
            "height: 40px",
        );
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(rect(&doc, "t").3, 40.0);
    }

    // acrender: the rows and row groups of 0x00-Community/libacde#65, with the boxes Chrome 158 gives them
    // (getBoundingClientRect, the same page); empty cells of fixed sizes, so fonts play no part
    const ROWS: &str = "<!doctype html><style>body { margin: 0 } td { padding: 0; width: 40px; height: 20px } table { margin: 5px; padding: 3px; border: 2px solid }</style><table id=sep style=\"border-spacing: 6px 4px\"><tbody id=sepb><tr id=sr1><td></td><td></td><td rowspan=2 style=\"height: 50px\"></td></tr><tr id=sr2><td></td></tr><tr id=sr3></tr><tr id=sr4><td></td><td></td><td></td></tr></tbody></table><table id=col style=\"border-collapse: collapse; padding: 0\"><tfoot id=cf><tr id=cfr><td></td><td></td></tr></tfoot><thead id=ch><tr id=chr><td></td><td></td></tr></thead><tbody id=cb><tr id=cbr1><td></td><td></td></tr><tr id=cbr2><td></td><td></td></tr></tbody></table><table id=rtl dir=rtl style=\"border-spacing: 4px\"><tr id=rr><td></td><td style=\"width: 60px\"></td></tr></table><div style=\"display: table\" id=anon><div id=ab style=\"height: 10px; width: 30px\"></div></div><style>#col td { border: 2px solid }</style>";

    fn client_rect_of(doc: &BaseDocument, name: &str) -> Option<(f64, f64, f64, f64)> {
        let r = doc.get_client_bounding_rect(by_id(doc, name))?;
        Some((r.x, r.y, r.width, r.height))
    }

    fn client_rect(doc: &BaseDocument, name: &str) -> (f64, f64, f64, f64) {
        client_rect_of(doc, name).unwrap()
    }

    /// acrender: a row and a row group with a transform take their cells with them, in what the page
    /// sees of them and for hits, and are no target of their own; as in Chrome
    #[test]
    fn a_transformed_row_takes_its_cells_with_it() {
        let doc = load(
            "<style>body { margin: 0 } table { border-spacing: 10px } td { padding: 0 } \
             i { display: block; width: 20px; height: 20px } #a { position: relative } \
             u { position: absolute; left: 5px; top: 5px; width: 5px; height: 5px }</style>\
             <table id=t><tbody id=b style='transform: translateX(100px)'>\
             <tr id=r style='transform: translateY(100px)'><td id=c><i></i></td>\
             <td id=a><i></i><u id=u></u></td></tr><tr id=s><td id=d><i></i></td></tr></tbody></table>",
        );
        for (name, rect) in [
            ("b", (110.0, 10.0, 50.0, 50.0)),
            ("r", (110.0, 110.0, 50.0, 20.0)),
            ("c", (110.0, 110.0, 20.0, 20.0)),
            ("u", (145.0, 115.0, 5.0, 5.0)),
            ("d", (110.0, 40.0, 20.0, 20.0)),
        ] {
            let seen = doc.box_in_scroller(by_id(&doc, name), ScrollTarget::Viewport);
            let seen = seen.map(|r| (r.x0, r.y0, r.width(), r.height()));
            assert_eq!(seen, Some(rect), "{name}");
        }
        let hit = |x: f32, y: f32| {
            let hit = doc.hit(x, y).and_then(|hit| doc.get_node(hit.node_id));
            hit.and_then(|node| node.attr(crate::local_name!("id")).map(String::from))
        };
        let table = (doc.get_node(by_id(&doc, "t")).unwrap().final_layout()).size;
        assert_eq!((table.width, table.height), (70.0, 70.0));
        assert_eq!(hit(147.0, 117.0).as_deref(), Some("u"));
        assert_eq!(hit(20.0, 20.0).as_deref(), Some("t"));
        // between the cells: neither the row nor the group is there
        assert_ne!(hit(135.0, 120.0).as_deref(), Some("r"));
        assert_ne!(hit(135.0, 50.0).as_deref(), Some("b"));
    }

    #[test]
    fn rows_and_row_groups_have_the_boxes_chrome_gives_them() {
        let doc = load(ROWS);
        for (name, chrome) in [
            // separated borders: a row spans the columns over its track (a rowspan cell makes the first
            // two rows 23px); a row without cells is a track of no height; a row group spans its rows
            ("sepb", (16.0, 14.0, 132.0, 78.0)),
            ("sr1", (16.0, 14.0, 132.0, 23.0)),
            ("sr2", (16.0, 41.0, 132.0, 23.0)),
            ("sr3", (16.0, 68.0, 132.0, 0.0)),
            ("sr4", (16.0, 72.0, 132.0, 20.0)),
            // collapsed borders: from the middle of the borders around it, with the header group
            // first and the footer group last whatever their order in the source
            ("ch", (6.0, 107.0, 84.0, 22.0)),
            ("chr", (6.0, 107.0, 84.0, 22.0)),
            ("cb", (6.0, 129.0, 84.0, 44.0)),
            ("cbr1", (6.0, 129.0, 84.0, 22.0)),
            ("cbr2", (6.0, 151.0, 84.0, 22.0)),
            ("cf", (6.0, 173.0, 84.0, 22.0)),
            ("cfr", (6.0, 173.0, 84.0, 22.0)),
            // right to left
            ("rr", (14.0, 210.0, 104.0, 20.0)),
        ] {
            assert_eq!(
                client_rect(&doc, name),
                chrome,
                "{name}: getBoundingClientRect"
            );
            let (x, y, width, height) = rect(&doc, name);
            assert_eq!(
                (x as f64, y as f64, width as f64, height as f64),
                chrome,
                "{name}: the rounded layout"
            );
        }
    }

    #[test]
    fn a_row_box_follows_its_table_when_it_moves() {
        let mut doc = load(ROWS);
        let sep = by_id(&doc, "sep");
        let mut mutator = doc.mutate();
        mutator.set_attribute(
            sep,
            QualName::new(None, ns!(), "style".into()),
            "border-spacing: 6px 4px; margin-left: 25px",
        );
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(client_rect(&doc, "sr2"), (36.0, 41.0, 132.0, 23.0));
        assert_eq!(
            client_rect(&doc, "rr"),
            (14.0, 210.0, 104.0, 20.0),
            "a table after it stays where it was"
        );
    }

    #[test]
    fn a_row_hidden_later_has_no_box() {
        let mut doc = load(ROWS);
        let row = by_id(&doc, "sr4");
        assert_eq!(client_rect(&doc, "sr4"), (16.0, 72.0, 132.0, 20.0));
        let mut mutator = doc.mutate();
        mutator.set_attribute(
            row,
            QualName::new(None, ns!(), "style".into()),
            "display: none",
        );
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(client_rect(&doc, "sr4"), (0.0, 0.0, 0.0, 0.0));
        assert_eq!(rect(&doc, "sr4").2, 0.0);
        assert_eq!(
            client_rect(&doc, "sepb"),
            (16.0, 14.0, 132.0, 54.0),
            "the group spans the rows left"
        );
        let group = by_id(&doc, "cb");
        let mut mutator = doc.mutate();
        mutator.set_attribute(
            group,
            QualName::new(None, ns!(), "style".into()),
            "display: none",
        );
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(
            client_rect(&doc, "cb"),
            (0.0, 0.0, 0.0, 0.0),
            "a hidden row group"
        );
        assert_eq!(
            client_rect(&doc, "cf"),
            (6.0, 105.0, 84.0, 22.0),
            "the footer group follows the header"
        );
    }

    /// The `offsetLeft` / `offsetTop` / `offsetWidth` / `offsetHeight` and `offsetParent` Chrome
    /// gives the parts of a table and what is inside its cells (kit page i65o.html): a static
    /// element is measured from the padding edge of its table or cell, a positioned one skips both.
    #[test]
    fn table_parts_are_offset_from_their_table_as_in_chrome() {
        let doc = load(
            "<!doctype html><style>html, body { margin: 0; font: 14px sans-serif } table { border-spacing: 4px; margin: 10px; border: 3px solid } td { padding: 4px; width: 60px; height: 20px }</style>\
             <table id=t><tbody id=tb><tr id=r1><td id=c11><span id=rs style=\"position: relative\">a</span></td><td id=c12>bb</td></tr><tr id=r2><td id=c21><span id=is>c</span></td><td id=c22><div id=d style=\"height: 4px\"></div><div id=rd style=\"position: relative; height: 4px\"></div></td></tr></tbody></table>\
             <div id=w style=\"position: relative; margin: 7px; border: 1px solid\"><table id=t2 style=\"position: relative; border-spacing: 0\"><tr id=r3><td id=c31 style=\"padding: 0\"><div id=d3 style=\"height: 4px; width: 4px\"></div></td></tr></table></div>",
        );
        let offset_parent = |name: &str| {
            let node = &doc.nodes[by_id(&doc, name)];
            let parent = match node.inline_root_ancestor() {
                Some(root) if node.inline_fragment_boxes().is_some() => {
                    if root.is_offset_parent(node.is_static_position()) {
                        Some(root)
                    } else {
                        root.offset_parent_above(node.is_static_position(), node.effective_zoom())
                    }
                }
                _ => node.offset_parent(),
            };
            parent.and_then(|parent| {
                parent
                    .element_data()?
                    .attr(local_name!("id"))
                    .map(str::to_owned)
            })
        };
        let offset = |name: &str| {
            let rect = doc.offset_rect(by_id(&doc, name)).unwrap();
            (rect.x, rect.y, rect.width, rect.height)
        };
        for (name, rect, parent) in [
            ("t", (10.0, 10.0, 154.0, 74.0), None),
            ("tb", (4.0, 4.0, 140.0, 60.0), Some("t")),
            ("r1", (4.0, 4.0, 140.0, 28.0), Some("t")),
            ("r2", (4.0, 36.0, 140.0, 28.0), Some("t")),
            ("c11", (4.0, 4.0, 68.0, 28.0), Some("t")),
            ("c12", (76.0, 4.0, 68.0, 28.0), Some("t")),
            ("c22", (76.0, 36.0, 68.0, 28.0), Some("t")),
            ("d", (4.0, 10.0, 60.0, 4.0), Some("c22")),
            ("rd", (93.0, 63.0, 60.0, 4.0), None),
            ("t2", (10.0, 10.0, 66.0, 26.0), Some("w")),
            ("r3", (0.0, 0.0, 60.0, 20.0), Some("t2")),
            ("c31", (0.0, 0.0, 60.0, 20.0), Some("t2")),
            ("d3", (0.0, 8.0, 4.0, 4.0), Some("c31")),
        ] {
            assert_eq!(
                offset(name),
                rect,
                "{name}: offsetLeft / Top / Width / Height"
            );
            assert_eq!(
                offset_parent(name).as_deref(),
                parent,
                "{name}: offsetParent (None: body)"
            );
        }
        // Inline text: only the x offsets, the heights depend on the font
        assert_eq!(
            offset("rs").0,
            21.0,
            "a positioned span skips its cell and table"
        );
        assert_eq!(offset_parent("rs"), None);
        assert_eq!(offset("is").0, 4.0, "a static span is offset from its cell");
        assert_eq!(offset_parent("is").as_deref(), Some("c21"));
    }

    // acrender: rows of text in a collapsed-borders table, with the boxes Chrome 158 gives them
    // (getBoundingClientRect, the same page): a cell's borders are its table's gutters, not part of
    // the cell too, so a row is its content, padding and half the borders on each side
    #[test]
    fn collapsed_border_rows_are_as_tall_as_in_chrome() {
        let doc = load(
            "<!doctype html><style>body { margin: 0; font: 13px/1.4 Helvetica, Arial, sans-serif } \
             table { border-collapse: collapse } td { border: 1px solid; padding: 4px 8px } \
             #s { border-collapse: separate; border-spacing: 0 }</style>\
             <table id=t><tr id=r1><td>1</td><td>Item</td></tr><tr id=r2><td>2</td><td>Item</td></tr></table>\
             <table id=s><tr id=s1><td>1</td></tr></table>\
             <table id=w><tr id=w1><td style=\"border: 3px solid; padding: 0\">1</td></tr></table>",
        );
        let near = |a: f64, b: f64| (a - b).abs() < 0.05;
        for (name, (y, height)) in [
            ("t", (0.0, 55.390625)),
            ("r1", (0.5, 27.1953125)),
            ("r2", (27.6953125, 27.1953125)),
            ("s1", (55.390625, 28.1953125)),
            ("w1", (85.0859375, 21.1953125)),
        ] {
            let (_, got_y, _, got_height) = client_rect(&doc, name);
            assert!(
                near(got_y, y) && near(got_height, height),
                "{name}: y {got_y} height {got_height}, Chrome {y} {height}"
            );
        }
    }

    #[test]
    fn a_positioned_row_or_row_group_is_the_offset_parent_of_its_cells() {
        let doc = load(
            "<!doctype html><style>body{margin:0} table{margin:7px;border-spacing:2px} \
             td{width:10px;height:20px;padding:0}</style>\
             <table id=t><tbody id=tb style='position:relative'><tr><td id=c1></td></tr>\
             <tr id=tr style='position:relative'><td id=c2></td><td id=c3></td></tr>\
             </tbody></table>",
        );
        let offset = |name: &str| {
            let rect = doc.offset_rect(by_id(&doc, name)).unwrap();
            (rect.x, rect.y)
        };
        // acrender: Chrome 159's offsetLeft / offsetTop: a cell's offset parent is its positioned
        // row, or else its positioned row group, before the table
        assert_eq!(offset("tb"), (9.0, 9.0));
        assert_eq!(offset("tr"), (0.0, 22.0));
        assert_eq!(offset("c1"), (0.0, 0.0));
        assert_eq!(offset("c2"), (0.0, 0.0));
        assert_eq!(offset("c3"), (12.0, 0.0));
    }

    /// acrender: a relative row group or row moves with the rows and cells it holds, and is the
    /// containing block and offset parent of the absolutely positioned boxes in them; a relative
    /// column or column group does not move (Chrome 159)
    #[test]
    fn relative_rows_and_row_groups_move_their_cells_as_in_chrome() {
        let doc = load(
            r#"<!doctype html><style>html,body{margin:0} table{border-collapse:separate;border-spacing:0;position:absolute}
td,th{width:20px;height:20px;padding:0} .a{position:absolute}</style>
<table style="left:10px;top:10px"><tbody id=b1 style="position:relative;top:10px;left:5px"><tr><td id=c1></td><td></td></tr><tr><td></td><td></td></tr></tbody></table>
<table style="left:100px;top:10px"><tbody><tr id=r2 style="position:relative;top:7px;left:3px"><td id=c2></td><td></td></tr><tr><td id=c2b></td><td></td></tr></tbody></table>
<table style="left:200px;top:10px"><thead id=h3 style="position:relative;top:-4px"><tr><th id=c3></th></tr></thead><tbody><tr><td></td></tr></tbody><tfoot id=f3 style="position:relative;top:6px;left:2px"><tr><td id=c3f></td></tr></tfoot></table>
<table style="left:300px;top:10px"><colgroup style="position:relative;top:5px;left:5px"><col style="position:relative;left:9px"><col></colgroup><tr><td id=c4></td><td id=c4b></td></tr></table>
<table style="left:400px;top:10px"><tbody id=b5 style="position:relative;top:10%;left:10%"><tr id=r5 style="position:relative;top:4px"><td id=c5></td><td></td></tr></tbody></table>
<table style="left:500px;top:10px;border-collapse:collapse"><tbody><tr id=r6 style="position:relative;top:8px"><td id=c6 style="border:2px solid red"></td><td style="border:2px solid red"></td></tr><tr><td style="border:2px solid green"></td><td></td></tr></tbody></table>
<table style="left:600px;top:10px"><tbody><tr id=r7 style="position:relative;top:5px"><td id=c7><div id=a7 class=a style="top:2px;left:2px;width:4px;height:4px"></div></td></tr></tbody></table>
<table style="left:10px;top:100px;height:100px;width:100px;border:5px solid;padding:3px"><tbody id=b8 style="position:relative;top:10%;left:10%"><tr><td id=c8></td></tr></tbody></table>
<table style="left:200px;top:100px;direction:rtl"><tbody id=b9 style="position:relative;left:5px;right:7px"><tr><td id=c9></td><td></td></tr></tbody></table>
<table style="left:300px;top:100px;border-spacing:4px"><tbody id=b10 style="position:relative;top:3px"><tr id=r10 style="position:relative;left:2px"><td id=c10 style="position:relative;top:1px"></td></tr></tbody></table>
<table style="left:400px;top:100px;border-spacing:3px"><tbody id=b11 style="position:relative;top:4px"><tr><td></td><td><div id=a11 class=a style="left:0;top:0;width:50%;height:3px"></div></td></tr><tr><td></td><td></td></tr></tbody></table>
<table style="left:500px;top:100px;border-spacing:3px"><tr id=r12 style="position:relative;top:6px"><td></td><td><div id=a12 class=a style="right:1px;bottom:2px;width:4px;height:4px"></div></td></tr><tr><td></td><td></td></tr></table>
<div style="position:absolute;left:600px;top:100px"><table style="position:static;border-spacing:3px"><tr id=r13 style="position:relative;top:6px"><td><div id=a13 class=a style="left:1px;top:1px;width:4px;height:4px"></div></td></tr></table></div>"#,
        );
        // acrender: Chrome 159's getBoundingClientRect, offsetLeft / offsetTop and offsetParent
        let chrome: [(&str, [f64; 4], [f64; 2], &str); 32] = [
            ("b1", [15.0, 20.0, 40.0, 40.0], [5.0, 10.0], "TABLE"),
            ("c1", [15.0, 20.0, 20.0, 20.0], [0.0, 0.0], "b1"),
            ("r2", [103.0, 17.0, 40.0, 20.0], [3.0, 7.0], "TABLE"),
            ("c2", [103.0, 17.0, 20.0, 20.0], [0.0, 0.0], "r2"),
            ("c2b", [100.0, 30.0, 20.0, 20.0], [0.0, 20.0], "TABLE"),
            ("h3", [200.0, 6.0, 20.0, 20.0], [0.0, -4.0], "TABLE"),
            ("c3", [200.0, 6.0, 20.0, 20.0], [0.0, 0.0], "h3"),
            ("f3", [202.0, 56.0, 20.0, 20.0], [2.0, 46.0], "TABLE"),
            ("c3f", [202.0, 56.0, 20.0, 20.0], [0.0, 0.0], "f3"),
            ("c4", [300.0, 10.0, 20.0, 20.0], [0.0, 0.0], "TABLE"),
            ("c4b", [320.0, 10.0, 20.0, 20.0], [20.0, 0.0], "TABLE"),
            ("b5", [404.0, 10.0, 40.0, 20.0], [4.0, 0.0], "TABLE"),
            ("r5", [404.0, 14.0, 40.0, 20.0], [0.0, 4.0], "b5"),
            ("c5", [404.0, 14.0, 20.0, 20.0], [0.0, 0.0], "r5"),
            ("r6", [501.0, 19.0, 44.0, 22.0], [0.0, 8.0], "TABLE"),
            ("c6", [501.0, 19.0, 22.0, 22.0], [0.0, 0.0], "r6"),
            ("r7", [600.0, 15.0, 20.0, 20.0], [0.0, 5.0], "TABLE"),
            ("c7", [600.0, 15.0, 20.0, 20.0], [0.0, 0.0], "r7"),
            ("a7", [602.0, 17.0, 4.0, 4.0], [2.0, 2.0], "r7"),
            ("b8", [26.39, 116.39, 84.0, 84.0], [11.0, 11.0], "TABLE"),
            ("c8", [26.39, 116.39, 84.0, 84.0], [0.0, 0.0], "b8"),
            ("b9", [193.0, 100.0, 40.0, 20.0], [-7.0, 0.0], "TABLE"),
            ("c9", [213.0, 100.0, 20.0, 20.0], [20.0, 0.0], "b9"),
            ("b10", [304.0, 107.0, 20.0, 20.0], [4.0, 7.0], "TABLE"),
            ("r10", [306.0, 107.0, 20.0, 20.0], [2.0, 0.0], "b10"),
            ("c10", [306.0, 108.0, 20.0, 20.0], [0.0, 1.0], "r10"),
            ("b11", [403.0, 107.0, 43.0, 43.0], [3.0, 7.0], "TABLE"),
            ("a11", [403.0, 107.0, 21.5, 3.0], [0.0, 0.0], "b11"),
            ("r12", [503.0, 109.0, 43.0, 20.0], [3.0, 9.0], "TABLE"),
            ("a12", [541.0, 123.0, 4.0, 4.0], [38.0, 14.0], "r12"),
            ("r13", [603.0, 109.0, 20.0, 20.0], [3.0, 9.0], "DIV"),
            ("a13", [604.0, 110.0, 4.0, 4.0], [1.0, 1.0], "r13"),
        ];
        for (name, rect, offset, parent) in chrome {
            let id = by_id(&doc, name);
            let r = doc.get_client_bounding_rect(id).unwrap();
            let o = doc.offset_rect(id).unwrap();
            let actual = [r.x, r.y, r.width, r.height, o.x.round(), o.y.round()];
            let expected = [rect[0], rect[1], rect[2], rect[3], offset[0], offset[1]];
            let close = actual
                .iter()
                .zip(expected)
                .all(|(a, e)| (a - e).abs() < 0.05);
            assert!(
                close,
                "#{name}: [x, y, width, height, offsetLeft, offsetTop] {actual:?}, Chrome {expected:?}"
            );
            let offset_parent = doc.nodes[id]
                .offset_parent()
                .and_then(|node| node.element_data());
            let offset_parent = offset_parent.map(|el| {
                el.attr(local_name!("id")).map_or_else(
                    || el.name.local.to_string().to_ascii_uppercase(),
                    str::to_owned,
                )
            });
            assert_eq!(
                offset_parent.as_deref(),
                Some(parent),
                "#{name}'s offsetParent"
            );
        }
        let hit = |x: f32, y: f32| doc.hit(x, y).map(|hit| hit.node_id);
        assert_eq!(
            hit(17.0, 38.0),
            Some(by_id(&doc, "c1")),
            "where the cell moved to"
        );
        assert_ne!(hit(12.0, 12.0), Some(by_id(&doc, "c1")), "where it was");

        let mut doc = doc;
        let r2 = by_id(&doc, "r2");
        let mut mutator = doc.mutate();
        let style = QualName::new(None, ns!(), local_name!("style"));
        mutator.set_attribute(r2, style, "position:relative;top:2px");
        drop(mutator);
        doc.resolve(0.0);
        let y = |name: &str| doc.get_client_bounding_rect(by_id(&doc, name)).unwrap().y;
        assert_eq!(
            (y("r2"), y("c2"), y("c2b")),
            (12.0, 12.0, 30.0),
            "a new offset, once"
        );
        assert_eq!(y("c1"), 20.0, "the other tables keep theirs");
    }

    /// acrender: laying out a table of relative rows, each with an absolute box laid out against
    /// it, takes time linear in the number of rows; a bench, run with
    /// `--release -- --ignored --nocapture` for the times
    #[test]
    #[ignore]
    fn relative_rows_scale_linearly() {
        let time = |rows: usize| {
            let row = "<tr style='position:relative;top:1px'><td></td>\
                       <td><div style='position:absolute;top:1px;width:2px;height:2px'></div></td></tr>";
            let page = format!(
                "<!doctype html><style>body{{margin:0}} td{{width:10px;height:20px;padding:0}}</style>\
                 <table><tbody>{}</tbody></table>",
                row.repeat(rows)
            );
            let start = std::time::Instant::now();
            load(&page);
            let elapsed = start.elapsed();
            println!("{rows} relative rows: layout {elapsed:?}");
            elapsed
        };
        time(500);
        let (small, large) = (time(1000), time(8000));
        assert!(
            large < small * 32,
            "8x the rows: {large:?}, {small:?} for 1000: quadratic"
        );
    }

    /// acrender: the boxes of collapsed rows and columns, of `<col>`s and column groups, of tables
    /// with collapsed borders and in the fixed layout, and of pictures as high as a part of their
    /// cell, all measured in Chrome
    #[test]
    fn the_parts_of_a_table_are_where_chrome_has_them() {
        type Case<'a> = (&'a str, &'a str, &'a [(&'a str, [f32; 4])]);
        let cases: [Case<'_>; 15] = [
            (
                "",
                "<tbody><tr><td><div style='width:20px;height:10px'></div></td><td rowspan='3'><div style='width:10px;height:40px'></div></td></tr><tr style='visibility:collapse'><td><div style='width:30px;height:20px'></div></td></tr><tr><td><div style='width:5px;height:10px'></div></td></tr></tbody><tbody style='visibility:collapse'><tr><td><div style='width:5px;height:10px'></div></td></tr><tr><td><div style='width:5px;height:10px'></div></td></tr></tbody><tbody><tr><td><div style='width:5px;height:10px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 50.0, 46.0]),
                    ("tbody", [2.0, 2.0, 46.0, 26.0]),
                    ("tr", [2.0, 2.0, 46.0, 12.0]),
                    ("td", [2.0, 2.0, 32.0, 12.0]),
                    ("td", [36.0, 2.0, 12.0, 26.0]),
                    ("tr", [2.0, 14.0, 46.0, 0.0]),
                    ("td", [2.0, 14.0, 32.0, 0.0]),
                    ("tr", [2.0, 16.0, 46.0, 12.0]),
                    ("td", [2.0, 16.0, 32.0, 12.0]),
                    ("tbody", [2.0, 30.0, 46.0, 0.0]),
                    ("tr", [2.0, 30.0, 46.0, 0.0]),
                    ("td", [2.0, 30.0, 32.0, 0.0]),
                    ("tr", [2.0, 30.0, 46.0, 0.0]),
                    ("td", [2.0, 30.0, 32.0, 0.0]),
                    ("tbody", [2.0, 32.0, 46.0, 12.0]),
                    ("tr", [2.0, 32.0, 46.0, 12.0]),
                    ("td", [2.0, 32.0, 32.0, 12.0]),
                ],
            ),
            (
                "height:200px",
                "<tbody><tr><td><div style='width:20px;height:10px'></div></td></tr><tr style='visibility:collapse'><td><div style='width:30px;height:20px'></div></td></tr><tr><td><div style='width:5px;height:10px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 36.0, 106.2]),
                    ("tbody", [2.0, 2.0, 32.0, 102.2]),
                    ("tr", [2.0, 2.0, 32.0, 50.1]),
                    ("td", [2.0, 2.0, 32.0, 50.1]),
                    ("tr", [2.0, 52.1, 32.0, 0.0]),
                    ("td", [2.0, 52.1, 32.0, 0.0]),
                    ("tr", [2.0, 54.1, 32.0, 50.1]),
                    ("td", [2.0, 54.1, 32.0, 50.1]),
                ],
            ),
            (
                "width:200px",
                "<colgroup><col style='width:50px'><col style='visibility:collapse'><col></colgroup><tbody><tr><td><div style='width:20px;height:10px'></div></td><td><div style='width:20px;height:30px'></div></td><td><div style='width:20px;height:10px'></div></td></tr><tr><td colspan='2'><div style='width:20px;height:10px'></div></td><td></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 127.0, 50.0]),
                    ("colgroup", [2.0, 2.0, 123.0, 46.0]),
                    ("col", [2.0, 2.0, 50.0, 46.0]),
                    ("col", [52.0, 2.0, 0.0, 0.0]),
                    ("col", [54.0, 2.0, 71.0, 46.0]),
                    ("tbody", [2.0, 2.0, 123.0, 46.0]),
                    ("tr", [2.0, 2.0, 123.0, 32.0]),
                    ("td", [2.0, 2.0, 50.0, 32.0]),
                    ("td", [52.0, 2.0, 0.0, 32.0]),
                    ("td", [54.0, 2.0, 71.0, 32.0]),
                    ("tr", [2.0, 36.0, 123.0, 12.0]),
                    ("td", [2.0, 36.0, 50.0, 12.0]),
                    ("td", [54.0, 36.0, 71.0, 12.0]),
                ],
            ),
            (
                "width:200px;direction:rtl",
                "<colgroup><col style='width:50px'><col style='visibility:collapse'><col></colgroup><tbody><tr><td><div style='width:20px;height:10px'></div></td><td><div style='width:20px;height:30px'></div></td><td><div style='width:20px;height:10px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 127.0, 36.0]),
                    ("colgroup", [2.0, 2.0, 123.0, 32.0]),
                    ("col", [75.0, 2.0, 50.0, 32.0]),
                    ("col", [75.0, 2.0, 0.0, 0.0]),
                    ("col", [2.0, 2.0, 71.0, 32.0]),
                    ("tbody", [2.0, 2.0, 123.0, 32.0]),
                    ("tr", [2.0, 2.0, 123.0, 32.0]),
                    ("td", [75.0, 2.0, 50.0, 32.0]),
                    ("td", [75.0, 2.0, 0.0, 32.0]),
                    ("td", [2.0, 2.0, 71.0, 32.0]),
                ],
            ),
            (
                "",
                "<colgroup span='2' style='width:30px'></colgroup><colgroup style='visibility:collapse'><col></colgroup><colgroup style='width:40px'><col><col style='width:20px'></colgroup><tbody><tr><td></td><td></td><td></td><td></td><td><div style='width:5px;height:10px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 130.0, 16.0]),
                    ("colgroup", [2.0, 2.0, 62.0, 12.0]),
                    ("colgroup", [64.0, 0.0, 0.0, 0.0]),
                    ("col", [64.0, 0.0, 0.0, 0.0]),
                    ("colgroup", [66.0, 2.0, 62.0, 12.0]),
                    ("col", [66.0, 2.0, 40.0, 12.0]),
                    ("col", [108.0, 2.0, 20.0, 12.0]),
                    ("tbody", [2.0, 2.0, 126.0, 12.0]),
                    ("tr", [2.0, 2.0, 126.0, 12.0]),
                    ("td", [2.0, 2.0, 30.0, 12.0]),
                    ("td", [34.0, 2.0, 30.0, 12.0]),
                    ("td", [64.0, 2.0, 0.0, 12.0]),
                    ("td", [66.0, 2.0, 40.0, 12.0]),
                    ("td", [108.0, 2.0, 20.0, 12.0]),
                ],
            ),
            (
                "",
                "<colgroup><col><col><col></colgroup><tbody><tr><td><div style='width:5px;height:10px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 11.0, 16.0]),
                    ("colgroup", [2.0, 2.0, 7.0, 12.0]),
                    ("col", [2.0, 2.0, 7.0, 12.0]),
                    ("col", [2.0, 2.0, 0.0, 0.0]),
                    ("col", [2.0, 2.0, 0.0, 0.0]),
                    ("tbody", [2.0, 2.0, 7.0, 12.0]),
                    ("tr", [2.0, 2.0, 7.0, 12.0]),
                    ("td", [2.0, 2.0, 7.0, 12.0]),
                ],
            ),
            (
                "width:100px",
                "<caption><div style='width:150px;height:5px'></div></caption><colgroup><col><col style='visibility:collapse'></colgroup><tbody><tr><td></td><td><div style='width:5px;height:10px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 150.0, 21.0]),
                    ("caption", [0.0, 0.0, 150.0, 5.0]),
                    ("colgroup", [2.0, 7.0, 32.0, 12.0]),
                    ("col", [2.0, 7.0, 32.0, 12.0]),
                    ("col", [34.0, 7.0, 0.0, 0.0]),
                    ("tbody", [2.0, 7.0, 146.0, 12.0]),
                    ("tr", [2.0, 7.0, 146.0, 12.0]),
                    ("td", [2.0, 7.0, 32.0, 12.0]),
                    ("td", [34.0, 7.0, 0.0, 12.0]),
                ],
            ),
            (
                "border-collapse:collapse;border:6px solid;padding:9px",
                "",
                &[("table", [0.0, 0.0, 0.0, 0.0])],
            ),
            (
                "border-collapse:collapse;border:6px solid;padding:9px;width:100px;height:50px",
                "",
                &[("table", [0.0, 0.0, 100.0, 50.0])],
            ),
            (
                "border-collapse:collapse;border:6px solid;padding:9px;width:100px",
                "<tbody><tr><td style='border:2px solid'><div style='width:5px;height:10px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 100.0, 24.0]),
                    ("tbody", [3.0, 3.0, 94.0, 18.0]),
                    ("tr", [3.0, 3.0, 94.0, 18.0]),
                    ("td", [3.0, 3.0, 94.0, 18.0]),
                ],
            ),
            (
                "table-layout:fixed;width:200px;border-spacing:0",
                "<tbody><tr><td style='width:75%;padding:20px'></td><td style='width:75%;padding:1px'></td><td style='padding:1px'></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 200.0, 40.0]),
                    ("tbody", [0.0, 0.0, 200.0, 40.0]),
                    ("tr", [0.0, 0.0, 200.0, 40.0]),
                    ("td", [0.0, 0.0, 115.7, 40.0]),
                    ("td", [115.7, 0.0, 84.3, 40.0]),
                    ("td", [200.0, 0.0, 0.0, 40.0]),
                ],
            ),
            (
                "table-layout:fixed;width:200px;border-spacing:0",
                "<tbody><tr><td style='padding:0 60px'><div style='width:5px;height:10px'></div></td><td style='width:150px'></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 200.0, 10.0]),
                    ("tbody", [0.0, 0.0, 200.0, 10.0]),
                    ("tr", [0.0, 0.0, 200.0, 10.0]),
                    ("td", [0.0, 0.0, 48.0, 10.0]),
                    ("td", [48.0, 0.0, 152.0, 10.0]),
                ],
            ),
            (
                "table-layout:fixed;width:200px;border-spacing:0",
                "<tbody><tr><td style='width:25%;padding:20px'></td><td style='width:25%'></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 200.0, 40.0]),
                    ("tbody", [0.0, 0.0, 200.0, 40.0]),
                    ("tr", [0.0, 0.0, 200.0, 40.0]),
                    ("td", [0.0, 0.0, 126.8, 40.0]),
                    ("td", [126.8, 0.0, 73.2, 40.0]),
                ],
            ),
            (
                "border-spacing:0",
                "<tbody><tr><td style='padding:0;vertical-align:top;height:60px'><canvas width='20' height='20' style='display:block;height:50%'></canvas></td><td><div style='width:5px;height:90px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 37.0, 92.0]),
                    ("tbody", [0.0, 0.0, 37.0, 92.0]),
                    ("tr", [0.0, 0.0, 37.0, 92.0]),
                    ("td", [0.0, 0.0, 30.0, 92.0]),
                    ("canvas", [0.0, 0.0, 30.0, 30.0]),
                    ("td", [30.0, 0.0, 7.0, 92.0]),
                ],
            ),
            (
                "border-spacing:0",
                "<tbody><tr><td style='padding:0;vertical-align:top'><canvas width='20' height='20' style='display:inline-block;vertical-align:top;height:50%'></canvas></td><td><div style='width:5px;height:90px'></div></td></tr></tbody>",
                &[
                    ("table", [0.0, 0.0, 27.0, 92.0]),
                    ("tbody", [0.0, 0.0, 27.0, 92.0]),
                    ("tr", [0.0, 0.0, 27.0, 92.0]),
                    ("td", [0.0, 0.0, 20.0, 92.0]),
                    ("canvas", [0.0, 0.0, 20.0, 20.0]),
                    ("td", [20.0, 0.0, 7.0, 92.0]),
                ],
            ),
        ];
        for (style, html, expected) in cases {
            let doc = load(&format!(
                "<!doctype html><style>body{{margin:0;font-size:0;line-height:0}} td{{padding:1px}}</style>\
                 <table id=t style='{style}'>{html}</table>"
            ));
            let mut found = Vec::new();
            let mut pending = vec![by_id(&doc, "t")];
            while let Some(id) = pending.pop() {
                let node = &doc.nodes[id];
                pending.extend(node.children.iter().rev().copied());
                let Some(element) = node.element_data() else {
                    continue;
                };
                let name = element.name.local.to_string();
                if name != "div" {
                    let rect = doc.get_client_bounding_rect(id).unwrap();
                    found.push((name, [rect.x, rect.y, rect.width, rect.height]));
                }
            }
            let near = found.iter().zip(expected).all(|(found, expected)| {
                let mut edges = found.1.iter().zip(expected.1);
                found.0 == expected.0 && edges.all(|(a, b)| (a - f64::from(b)).abs() < 0.1)
            });
            assert!(
                found.len() == expected.len() && near,
                "{style} {html}\n{found:?}\n{expected:?}"
            );
        }
    }

    /// acrender: nothing of a cell that starts in a collapsed row or column is hit, and the rows
    /// and columns come back when they are no longer collapsed
    #[test]
    fn collapsed_rows_and_columns_come_and_go() {
        let mut doc = load(
            "<!doctype html><style>body{margin:0} table{border-spacing:0}\
             td{padding:0;width:10px;height:10px} div{position:relative;width:30px;height:30px}</style>\
             <table id=t><colgroup><col id=k><col></colgroup><tbody><tr id=r><td><div></div></td>\
             <td id=b></td></tr><tr><td></td><td id=c></td></tr></tbody></table>",
        );
        let (t, k, r) = (by_id(&doc, "t"), by_id(&doc, "k"), by_id(&doc, "r"));
        let mut set = |id: NodeId, value: &str| {
            let mut mutator = doc.mutate();
            let style = QualName::new(None, ns!(), local_name!("style"));
            mutator.set_attribute(id, style, value);
            drop(mutator);
            doc.resolve(0.0);
            let size = doc.get_client_bounding_rect(t).unwrap();
            let hit = doc.hit(5.0, 5.0).unwrap().node_id;
            ((size.width, size.height), hit)
        };
        let whole = set(k, "");
        assert_eq!(whole.0, (40.0, 40.0));
        let (size, hit) = set(k, "visibility:collapse");
        assert_eq!(size, (10.0, 40.0));
        let (size, second) = set(r, "visibility:collapse");
        assert_eq!(size, (10.0, 10.0));
        assert_eq!(set(k, "").0, (40.0, 10.0));
        assert_eq!(set(r, ""), whole);
        assert_eq!((hit, second), (by_id(&doc, "b"), by_id(&doc, "c")));
    }

    /// Chrome 159: limits have a part in how wide the columns are, not the cells in them
    #[test]
    fn a_cell_is_as_wide_as_its_column_whatever_its_limits() {
        let table = |css: &str| {
            format!(
                "<table style='width: 500px; border-spacing: 0'><tr><td id=c style='padding: 0; {css}'>a</table>"
            )
        };
        for css in ["", "max-width: 50px", "min-width: 900px; max-width: 50px"] {
            let mut doc = load(&table(css));
            doc.resolve(0.0);
            let cell = &doc.nodes[doc.get_element_by_id("c").unwrap()];
            let width = if css.starts_with("min") { 900.0 } else { 500.0 };
            assert_eq!(cell.final_layout().size.width, width, "{css}");
        }
    }

    /// Chrome 159: each cell is as wide as its box needs or the percentage it has, in a window of 1200px
    #[test]
    fn columns_with_a_percentage_widen_a_table_by_its_contents() {
        let table = |cells: &[(f32, &str)]| {
            let cell = |(width, own): &(f32, &str)| {
                format!(
                    "<td style='padding:0;width:{own}'><i style='display:inline-block;height:9px;width:{width}px'></i>"
                )
            };
            let cells: String = cells.iter().map(cell).collect();
            format!("<table id=t style='border-spacing:0'><tr>{cells}</table>")
        };
        let line: &[(f32, &str)] = &[(0.0, "50%"), (20.0, "auto"), (0.0, "50%")];
        let half: &[(f32, &str)] = &[(10.0, "50%"), (20.0, "auto")];
        let cases = [
            ("<div style='width:500px'>", line, 500.0),
            (
                "<div style='width:500px'>",
                &[(10.0, "99%"), (20.0, "auto")],
                500.0,
            ),
            (
                "<div style='width:500px'>",
                &[(10.0, "100%"), (0.0, "auto")],
                10.0,
            ),
            ("<div style='width:max-content'>", line, 1_000_000.0),
            ("<div style='float:left'>", half, 40.0),
            ("<div style='display:flex'>", half, 30.0),
            ("<div style='display:flex'><div>", half, 30.0),
            (
                "<div style='display:flex'><div style='width:300px'>",
                half,
                40.0,
            ),
            (
                "<div style='display:grid;grid-template-columns:auto 1fr'><div>",
                half,
                30.0,
            ),
            (
                "<div style='display:flex;flex-direction:column;align-items:start'>",
                half,
                40.0,
            ),
            ("<table><td>", half, 30.0),
            ("<table style='width:400px'><td>", half, 40.0),
        ];
        for (around, cells, width) in cases {
            let mut doc = load(&format!("{around}{}", table(cells)));
            doc.resolve(0.0);
            let table = &doc.nodes[doc.get_element_by_id("t").unwrap()];
            assert_eq!(table.final_layout().size.width, width, "{around} {cells:?}");
        }
    }

    /// Chrome 159
    #[test]
    fn a_fixed_table_of_a_part_of_its_container_takes_all_the_room() {
        let cases = [
            ("width: 100%", 300.0, 300.0),
            ("width: 50%", 300.0, 150.0),
            ("width: calc(50% + 10px)", 300.0, 160.0),
            ("width: 100%; max-width: 200px", 200.0, 200.0),
            ("width: 120px", 120.0, 120.0),
            ("min-width: 100%", 60.0, 60.0),
        ];
        let around = [
            "<div style='width:300px;display:flex'><div id=c>",
            "<div style='width:300px'><div id=c style='display:inline-block'>",
            "<div style='width:300px;position:relative'><div id=c style='position:absolute'>",
            "<div style='width:300px'><div id=c style='display:table-cell'>",
        ];
        for around in around {
            for (style, container, table) in cases {
                let cells = "<tr><td><div style='width:60px'></div>";
                let html = format!(
                    "{around}<table cellspacing=0 cellpadding=0 id=t style='table-layout:fixed;{style}'>{cells}"
                );
                let mut doc = load(&html);
                doc.resolve(0.0);
                let widths = ["c", "t"].map(|id| {
                    let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
                    node.final_layout().size.width
                });
                assert_eq!(widths, [container, table], "{around} {style}");
            }
        }
    }

    /// Chrome 159
    #[test]
    fn the_width_of_a_cell_is_within_its_limits() {
        let cases = [
            ("auto", "width: 50px; max-width: 1px", 1.0),
            ("auto", "width: 50px; min-width: 150px", 150.0),
            (
                "auto",
                "width: 200px; min-width: 150px; max-width: 100px",
                150.0,
            ),
            ("auto", "width: 50px; max-width: 30px; padding: 0 5px", 40.0),
            (
                "auto",
                "width: 50px; max-width: 30px; padding: 0 5px; box-sizing: border-box",
                30.0,
            ),
            ("fixed", "width: 50px; max-width: 30px", 30.0),
            ("fixed", "width: 50px; min-width: 150px", 50.0),
            (
                "fixed",
                "width: 200px; min-width: 150px; max-width: 100px",
                150.0,
            ),
        ];
        for (layout, css, width) in cases {
            let mut doc = load(&format!(
                "<table style='width: 500px; border-collapse: collapse; table-layout: {layout}'><tr><td><td id=c style='padding: 0; {css}'></table>"
            ));
            doc.resolve(0.0);
            let cell = &doc.nodes[doc.get_element_by_id("c").unwrap()];
            assert_eq!(cell.final_layout().size.width, width, "{layout} {css}");
        }
    }

    /// acrender: a `<br>` in a cell is on the baseline of its line, whatever the cell's own
    /// `vertical-align`, which the lines of the cell had grown by
    #[test]
    fn a_break_in_a_middle_cell_takes_no_more_than_its_line() {
        let html = "<!doctype html><style>body{margin:0} table{border-spacing:0}\
             td{padding:0;font:20px/20px monospace;vertical-align:middle}</style>\
             <table id=t><tbody><tr><td>a<br>b<br><br>c<br></td></tr></tbody></table>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        assert_eq!(rect(&doc, "t").3, 80.0);
    }

    /// acrender: a table has no baseline for the inline block it is in, which sits on the line with
    /// its bottom, and one moved by `position: relative` has it where it was; what is out of the
    /// flow of a table paints in the order of the document with the positioned cells
    #[test]
    fn tables_are_on_the_line_and_painted_as_in_chrome() {
        let doc = load(
            "<!doctype html><style>body{margin:0;font-size:0;line-height:0} table{border-spacing:0}\
             td{padding:0;width:20px;height:10px} .i{display:inline-block}</style>\
             <div><div class=i style='width:5px;height:50px'></div>\
             <div class=i id=i><table><tbody><tr><td></td></tr><tr><td></td></tr></tbody></table></div>\
             <table id=n style='display:inline-table'><tbody><tr><td style='position:relative;top:7px'>\
             </td></tr><tr><td></td></tr></tbody></table></div>\
             <div style='position:relative'><table><tbody><tr>\
             <td id=out style='position:absolute;left:0;top:0;width:30px;height:20px'></td>\
             <td id=in style='position:relative'></td></tr></tbody></table></div>",
        );
        assert_eq!(rect(&doc, "i").1, 30.0);
        assert_eq!(rect(&doc, "n").1, 40.0);
        let (_, top, ..) = rect(&doc, "out");
        let hit = |x: f32| doc.hit(x, top + 5.0).unwrap().node_id;
        assert_eq!(
            (hit(5.0), hit(25.0)),
            (by_id(&doc, "in"), by_id(&doc, "out"))
        );
    }

    /// acrender: a cell, row or group out of the flow leaves the empty cell Chrome puts it in, one
    /// for all that are next to each other
    #[test]
    fn what_is_out_of_the_flow_of_a_table_leaves_an_empty_cell() {
        let width = |content: &str| {
            let doc = load(&format!(
                "<!doctype html><style>body{{margin:0}} table{{border-spacing:2px}} td{{padding:1px}}\
                 i{{display:block;width:10px;height:10px}} .o{{position:absolute}}</style>\
                 <table id=t>{content}</table>"
            ));
            let (.., width, height) = rect(&doc, "t");
            (width, height)
        };
        let (cell, out) = ("<td><i></i></td>", "<td class=o><i></i></td>");
        assert_eq!(width(&format!("<tr>{cell}</tr>")), (16.0, 16.0));
        for row in [
            format!("{out}{cell}"),
            format!("{cell}{out}"),
            format!("{out}{out}{cell}"),
        ] {
            assert_eq!(width(&format!("<tr>{row}</tr>")), (18.0, 16.0), "{row}");
        }
        assert_eq!(width(&format!("<tr>{cell}{out}{cell}</tr>")), (32.0, 16.0));
        assert_eq!(width(&format!("<tr>{out}</tr>")), (4.0, 4.0));
        assert_eq!(width(&format!("<tr class=o>{cell}</tr>")), (4.0, 4.0));
    }

    /// acrender: a cell of several columns goes over a column that a cell of an earlier row holds,
    /// as HTML has it
    #[test]
    fn a_cell_of_several_columns_meets_one_of_several_rows() {
        let doc = load(
            "<!doctype html><style>body{margin:0} table{border-spacing:0} td{padding:0}\
             i{display:block;width:10px;height:10px}</style>\
             <table id=t><tr><td><i></i></td><td id=b rowspan=2><i></i></td><td><i></i></td></tr>\
             <tr><td id=c colspan=3><i></i></td><td id=e><i></i></td></tr></table>",
        );
        assert_eq!(rect(&doc, "t"), (0.0, 0.0, 40.0, 20.0));
        assert_eq!(rect(&doc, "b"), (10.0, 0.0, 10.0, 20.0));
        assert_eq!(rect(&doc, "c"), (0.0, 10.0, 30.0, 10.0));
        assert_eq!(rect(&doc, "e"), (30.0, 10.0, 10.0, 10.0));
        // (also where a column no cell starts in is left out)
        for (rows, x, width) in [
            (
                "<tr><td colspan=3>{}</td></tr><tr><td colspan=3></td><td id=e>{}</td></tr>",
                10.0,
                20.0,
            ),
            (
                "<tr><td colspan=2 rowspan=2>{}</td></tr><tr><td id=e>{}</td><td>{}</td></tr>",
                10.0,
                30.0,
            ),
            (
                "<tr><td colspan=3>{}</td></tr><tr><td colspan=2></td><td id=e>{}</td></tr>",
                0.0,
                10.0,
            ),
        ] {
            let doc = load(&format!(
                "<!doctype html><style>body{{margin:0}} table{{border-spacing:0}} td{{padding:0}}\
                 i{{display:block;width:10px;height:10px}}</style><table id=t>{}</table>",
                rows.replace("{}", "<i></i>")
            ));
            assert_eq!((rect(&doc, "e").0, rect(&doc, "t").2), (x, width), "{rows}");
        }
    }

    /// acrender: a table whose parts are given a style later is laid out as one that had it all
    /// along, and as it was once the style is gone
    #[test]
    fn a_table_changed_later_is_as_one_made_so() {
        let ids = ["t", "cap", "cg", "c", "h", "g", "r", "d", "s", "e", "x"];
        let page = |collapse: &str, fixed: &str, id: &str, style: &str| {
            let of = |own: &str| match own == id {
                true => format!("id={own} style=\"{style}\""),
                false => format!("id={own}"),
            };
            let [t, cap, cg, c, h, g, r, d, s, e, x] = ids.map(of);
            format!(
                "<style>body {{ margin: 0 }} table {{ border-collapse: {collapse}; {fixed} }}\
                 td {{ border: 2px solid; }} i {{ display: block; width: 20px; height: 10px }}</style>\
                 <table {t}><caption {cap}><i></i></caption>\
                 <colgroup {cg}><col {c}><col></colgroup><thead {h}><tr><td><i></i></td></tr></thead>\
                 <tbody {g}><tr {r}><td {d}><i {x}></i></td><td {s}><i></i></td></tr>\
                 <tr><td {e} colspan=2><i></i></td></tr></tbody></table>"
            )
        };
        let rects = |doc: &BaseDocument| {
            let mut all: Vec<_> = (ids.iter())
                .filter(|id| {
                    let node = &doc.nodes[by_id(doc, id)];
                    let mut around = std::iter::successors(Some(node), |node| node.parent_node());
                    !around.any(|node| node.display_style() == Some(Display::NONE))
                })
                .map(|id| client_rect_of(doc, id).unwrap_or_default())
                .collect();
            let data = &doc.nodes[by_id(doc, "t")]
                .element_data()
                .unwrap()
                .special_data;
            let collapsed = match data {
                SpecialElementData::TableRoot(context) => context.collapsed.as_ref(),
                _ => None,
            };
            let collapsed = collapsed.map(|borders| borders.table);
            let sides = collapsed.unwrap_or(taffy::Rect::ZERO).map(f64::from);
            let sides = (sides.left, sides.right, sides.top, sides.bottom);
            all.push(sides);
            all
        };
        let styles = [
            "padding: 7px",
            "border: 10px solid red",
            "border: hidden",
            "border-right: 20px solid",
            "width: 90px",
            "width: 50%",
            "min-width: 80px",
            "height: 60px",
            "vertical-align: bottom",
            "visibility: collapse",
            "display: none",
            "position: relative; top: 5px",
            "position: absolute",
            "float: left",
            "border-spacing: 9px",
            "border-collapse: separate",
            "border-collapse: collapse",
            "table-layout: fixed; width: 200px",
            "caption-side: bottom",
            "direction: rtl",
            "margin: 6px",
            "box-sizing: border-box; padding: 4px; height: 40px",
            "font-size: 30px",
            "display: block",
            "writing-mode: vertical-lr",
            "zoom: 1.5",
            "padding-left: 10%",
            "line-height: 40px",
        ];
        let mut wrong = Vec::new();
        for (collapse, fixed) in [
            ("separate", ""),
            ("collapse", ""),
            ("separate", "table-layout: fixed; width: 150px"),
        ] {
            for id in ids {
                for style in styles {
                    let fresh = rects(&load(&page(collapse, fixed, id, style)));
                    let mut doc = load(&page(collapse, fixed, "", ""));
                    let before = rects(&doc);
                    let node = by_id(&doc, id);
                    let name = || QualName::new(None, ns!(), local_name!("style"));
                    doc.mutate().set_attribute(node, name(), style);
                    doc.resolve(0.0);
                    if rects(&doc) != fresh {
                        wrong.push(format!("{collapse} {fixed} {id} {style}"));
                    }
                    doc.mutate().set_attribute(node, name(), "");
                    doc.resolve(0.0);
                    if rects(&doc) != before {
                        wrong.push(format!("{collapse} {fixed} {id} {style}, taken away"));
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }

    /// acrender: a table that loses a part, and has it back, is laid out as one that was made so,
    /// the anonymous tables of parts outside one too
    #[test]
    fn a_table_that_loses_a_part_is_as_one_made_so() {
        let parts = [
            ("cap", "<caption id=cap><i></i></caption>"),
            (
                "cg",
                "<colgroup id=cg ><col style='width: 50px'><col id=c style='width: 60px'></colgroup>",
            ),
            ("c", "<col id=c style='width: 60px'>"),
            ("h", "<thead id=h><tr><td><i></i></td></tr></thead>"),
            (
                "g",
                "<tbody id=g><tr id=r><td id=d colspan=2><i></i></td><td id=s ><i></i></td></tr></tbody>",
            ),
            (
                "r",
                "<tr id=r><td id=d colspan=2><i></i></td><td id=s ><i></i></td></tr>",
            ),
            ("d", "<td id=d colspan=2><i></i></td>"),
            ("s", "<td id=s ><i></i></td>"),
            (
                "e",
                "<td id=e rowspan=2 style='border: 9px solid'><i></i></td>",
            ),
            (
                "f",
                "<tfoot id=f><tr><td style='border: 6px solid'><i></i></td></tr></tfoot>",
            ),
            ("m", "<b id=m>Remove me</b>"),
            ("n", "<p id=n>Remove me</p>"),
        ];
        let ids = parts.map(|(id, _)| id);
        let table = "<table id=t ><caption id=cap><i></i></caption>\
             <colgroup id=cg ><col style='width: 50px'><col id=c style='width: 60px'></colgroup>\
             <thead id=h><tr><td><i></i></td></tr></thead>\
             <tbody id=g><tr id=r><td id=d colspan=2><i></i></td><td id=s ><i></i></td></tr></tbody>\
             <tbody><tr><td id=e rowspan=2 style='border: 9px solid'><i></i></td><td><i></i></td></tr>\
             <tr><td><i></i></td></tr></tbody>\
             <tfoot id=f><tr><td style='border: 6px solid'><i></i></td></tr></tfoot></table>";
        let loose = "<div id=t><u><tr id=r><td id=d colspan=2><i></i></td><td id=s ><i></i></td></tr>\
             <b id=m>Remove me</b><tr><td><i></i></td></tr></u></div>\
             <div><tr><td><i></i></td></tr><p id=n>Remove me</p><tr><td><i></i></td></tr></div>\
             <u><b id=m>Remove me</b><td id=e rowspan=2 style='border: 9px solid'><i></i></td></u>";
        let rects = |doc: &BaseDocument| {
            let all = doc.nodes.iter().filter_map(|(id, node)| {
                let name = node.element_data()?.name.local.to_string();
                let shown = node.flags.is_in_document()
                    && !node.is_anonymous()
                    && !["style", "head"].contains(&&*name);
                let r = shown.then(|| doc.get_client_bounding_rect(id))??;
                Some((name, format!("{} {} {} {}", r.x, r.y, r.width, r.height)))
            });
            let mut all: Vec<_> = all.collect();
            all.sort();
            all
        };
        // (the parser leaves the parts out where there is no table)
        let as_boxes = |html: &str| {
            let html = html
                .replace("<tr", "<s class=tr")
                .replace("<td", "<s class=td");
            html.replace("</tr>", "</s>").replace("</td>", "</s>")
        };
        let loose = as_boxes(loose);
        let mut wrong = Vec::new();
        for body in [table, &loose] {
            for collapse in ["separate", "collapse"] {
                let page = |body: &str| {
                    let style = format!(
                        "body {{ margin: 0; border-collapse: {collapse}; border-spacing: 3px }}\
                         table {{ border-collapse: {collapse} }} .tr {{ display: table-row }}\
                         .td {{ display: table-cell }} td, .td {{ border: 2px solid }} i {{ display: block; width: 20px; height: 10px }}"
                    );
                    format!("<style>{style}</style>{body}")
                };
                for (id, part) in ids.into_iter().zip(parts.map(|(_, part)| part)) {
                    let part = match body == table {
                        true => part.to_string(),
                        false => as_boxes(part),
                    };
                    if !body.contains(&part) {
                        continue;
                    }
                    let without = rects(&load(&page(&body.replacen(&part, "", 1))));
                    let mut doc = load(&page(body));
                    let before = rects(&doc);
                    let node = by_id(&doc, id);
                    let parent = doc.nodes[node].parent.unwrap();
                    let children = &doc.nodes[parent].children;
                    let at = children.iter().position(|child| *child == node).unwrap();
                    let next = children.get(at + 1).copied();
                    doc.mutate().remove_node(node);
                    doc.resolve(0.0);
                    if rects(&doc) != without {
                        wrong.push(format!("{collapse} without {part}"));
                    }
                    match next {
                        Some(next) => doc.mutate().insert_nodes_before(next, &[node]),
                        None => doc.mutate().append_children(parent, &[node]),
                    }
                    doc.resolve(0.0);
                    if rects(&doc) != before {
                        wrong.push(format!("{collapse} with {part} back"));
                    }
                }
                for (id, name, value) in [
                    ("c", "span", "3"),
                    ("cg", "span", "3"),
                    ("d", "colspan", "3"),
                    ("s", "rowspan", "2"),
                    ("s", "colspan", "2"),
                    ("e", "rowspan", "1"),
                    ("t", "cellspacing", "7"),
                    ("t", "cellpadding", "7"),
                    ("t", "border", "3"),
                    ("t", "width", "300"),
                    ("s", "width", "90"),
                    ("s", "height", "90"),
                    ("s", "valign", "bottom"),
                ] {
                    let of = |id: &str| format!("id={id} ");
                    if !body.contains(&of(id)) {
                        continue;
                    }
                    let made = body.replacen(&of(id), &format!("id={id} {name}={value} "), 1);
                    let fresh = rects(&load(&page(&made)));
                    let mut doc = load(&page(body));
                    let node = by_id(&doc, id);
                    let name = QualName::new(None, ns!(), name.into());
                    doc.mutate().set_attribute(node, name.clone(), value);
                    doc.resolve(0.0);
                    if rects(&doc) != fresh {
                        wrong.push(format!("{collapse} {id} {} {value}", name.local));
                    }
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "{} wrong:\n{}",
            wrong.len(),
            wrong.join("\n")
        );
    }
}
