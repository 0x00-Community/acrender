use crate::traits::node_id::NodeId;
use std::{collections::HashMap, ops::Range, sync::Arc};

use acss::ComputedStyle;
use acss::properties::keywords::{BorderCollapse, Position, TableLayout};
use acss::values::calc::ComputedLp;
use acss::values::length::Range as LpRange;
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
use crate::node::{NodeFlags, NodeKind};
use thin_vec::ThinVec;

use super::collapsed_borders::CollapsedBorders;
use super::construct::create_anonymous_box_node;
use super::damage::{CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC};
use super::resolve_calc_value;

pub struct TableTreeWrapper<'a, 'doc> {
    pub(crate) doc: &'a mut LayoutPassState<'doc>,
    pub(crate) ctx: Arc<TableContext>,
    /// acrender: the table's style with the columns the automatic table layout gave it for this
    /// layout (`Self::size_columns`); the context's style otherwise
    pub(crate) style: Option<taffy::Style<String>>,
}

// Deliberately not `Clone`: `style` may hold raw pointers into `calcs`.
pub struct TableContext {
    pub style: taffy::Style<String>,
    pub cells: Vec<TableCell>,
    /// Absolutely positioned descendants of the table's row groups and rows (and of the
    /// table itself). They take no part in the table grid.
    pub oof_children: Vec<(NodeId, taffy::Position)>,
    /// acrender: the captions, and what they take above and below the grid as last laid out
    pub captions: Vec<NodeId>,
    pub(crate) caption_sizes: std::cell::Cell<super::caption::Captions>,
    pub rows: Vec<TableRow>,
    pub columns: Vec<TableColumn>,
    pub computed_grid_info: AtomicRefCell<Option<DetailedGridInfo<String>>>,
    pub border_collapse: BorderCollapse,
    /// acrender: with collapsed borders, the borders between and around the cells, resolved from
    /// those of the cells, rows, columns, their groups and the table; each cell has half of those
    /// around it as its border and the table half of the outer ones, as in Chrome
    pub collapsed: Option<CollapsedBorders>,
    /// acrender: the widths the automatic table layout sizes the columns with besides the cells'
    /// content (none with the fixed table layout, whose columns are in `style`)
    pub auto_layout: Option<AutoLayout>,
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
        let mut part_rows: HashMap<NodeId, Range<usize>> = HashMap::new();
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
    pub(crate) fn rows_of(&self, part: NodeId) -> Range<usize> {
        self.index.part_rows.get(&part).cloned().unwrap_or(0..0)
    }

    /// acrender: the cells starting in the rows `rows` (a range of [`Self::rows`])
    pub(crate) fn cells_in(&self, rows: Range<usize>) -> impl Iterator<Item = &TableCell> + '_ {
        let index = &self.index;
        let start = index.row_cell_start.get(rows.start).copied().unwrap_or(0);
        let end = index.row_cell_start.get(rows.end).copied().unwrap_or(start);
        index.row_cells[start..end.max(start)]
            .iter()
            .map(|&cell| &self.cells[cell])
    }

    /// acrender: the rows and cells that a row group or row holds but that the table places itself
    /// (a row group's rows, and the cells starting in the part's rows), so they move with it
    pub(crate) fn held_by(&self, part: NodeId) -> Vec<NodeId> {
        let rows = self.rows_of(part);
        let mut held: Vec<NodeId> = self.rows[rows.clone()]
            .iter()
            .map(|row| row.node_id)
            .filter(|row| *row != part)
            .collect();
        held.extend(self.cells_in(rows).map(|cell| cell.node_id));
        held
    }

    /// acrender: the cell `id` of the table, if it is one
    pub(crate) fn cell(&self, id: NodeId) -> Option<&TableCell> {
        self.index.cells.get(&id).map(|&index| &self.cells[index])
    }

    /// acrender: the rows and row groups (each group once, after its rows), which get a box of
    /// their own from [`Self::part_layouts`] though Taffy lays out only the cells
    pub(crate) fn parts(&self) -> impl Iterator<Item = NodeId> + '_ {
        // acrender: a group's rows are consecutive, so a group is new where the previous row's
        // group was another one
        let mut last = None;
        self.rows.iter().map(|row| row.node_id).chain(
            self.rows
                .iter()
                .filter_map(|row| row.group)
                .filter(move |group| last.replace(*group) != Some(*group)),
        )
    }

    /// acrender: the border boxes of the table's rows and row groups (0x00-Community/libacde#65),
    /// relative to the table's border box like its cells, from the last grid the table was laid out
    /// with. The table's grid places only the cells, so without these the rows had no box: no
    /// `getBoundingClientRect`, `offsetHeight` or click point.
    ///
    /// As in Chromium, a row spans the columns (from the start of the first to the end of the last)
    /// over its own row track, and a row group spans its rows. With collapsed borders the tracks
    /// hold the cells' halves of the borders, so a row reaches the middle of the borders around it.
    pub(crate) fn part_layouts(&self) -> Vec<(NodeId, taffy::Layout)> {
        let info = self.computed_grid_info.borrow();
        let Some(info) = info.as_ref() else {
            return Vec::new();
        };
        // the columns' extent: tracks may be listed right to left (`direction: rtl`)
        let (left, right) = match info.columns.empty_axis_line {
            Some(line) => (line, line),
            None => info.columns.positions.iter().fold(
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
        let mut cell_offsets: HashMap<NodeId, taffy::Point<f32>> = HashMap::new();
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
        for candidate in candidates.as_mut_slice() {
            let offset = std::iter::successors(
                self.nodes[crate::dom_node_id(candidate.node)].parent,
                |&up| self.nodes[up].parent,
            )
            .take_while(|&up| up != table)
            .find_map(|up| cell_offsets.get(&up).copied());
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
        let mut part_slot: HashMap<NodeId, usize> = HashMap::new();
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
    style: taffy::Style<String>,
    /// acrender: the cell's `width`, which sizes its column when it is in the first row
    width: taffy::Dimension,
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
            *occupied = until;
        }
        self.col = end;
        self.num_columns = self.num_columns.max(end);
    }
}

#[derive(Debug, Clone)]
pub struct TableColumn {
    pub node_id: NodeId,
    /// The column group (if any) that contains the column
    pub group: Option<NodeId>,
}

#[derive(Debug, Clone)]
pub struct TableRow {
    // kind: TableItemKind,
    pub node_id: NodeId,
    /// The row group (if any) that contains the row
    pub group: Option<NodeId>,
    /// The row's specified `height`, if it is a length
    pub height: Option<f32>,
    /// Whether the row or any cell originating in it (and spanning only this row) has a
    /// specified length `height`. Such rows do not receive excess table height when there
    /// are unconstrained rows to receive it instead.
    pub is_constrained: bool,
}

/// The used width of one border side: border widths are not adjusted for
/// border-style in computed styles, so a border with `none`/`hidden` style
/// must be treated as zero-width.
/// The writing mode the table's grid runs in (the table's own)
#[cfg_attr(not(feature = "writing-mode"), allow(unused_variables))]
fn table_wm(doc: &BaseDocument, table_root_node_id: NodeId) -> WritingMode {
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

/// Build a `calc(<percent> + <length>)` track sizing function (`percent` as Taffy's fraction).
/// The value is kept by `calcs`, so the raw pointer Taffy holds stays valid.
fn percent_plus_length(
    calcs: &acss_taffy::CalcHandles,
    percent: f32,
    length: f32,
) -> TrackSizingFunction {
    let value = ComputedLp::Mixed {
        px: length,
        percent: percent * 100.0,
        range: LpRange::NonNegative,
    };
    let ptr = calcs.keep(value);
    // SAFETY: the pointer targets the heap allocation owned by `calcs`, which lives as long as
    // the TableContext holding the style with this track
    let dim = unsafe { taffy::Dimension::from_raw(taffy::CompactLength::calc(ptr)) };
    dim.into()
}

/// Build the table context of `table_root_node_id`. The anonymous rows and cells its table fixup
/// makes directly under it are pushed to `anonymous` (acrender: the table's own anonymous blocks).
pub(crate) fn build_table_context(
    doc: &mut BaseDocument,
    table_root_node_id: NodeId,
    anonymous: &mut ThinVec<NodeId>,
) -> (TableContext, Vec<NodeId>) {
    let mut cells: Vec<TableCell> = Vec::new();
    let mut oof_children: Vec<(NodeId, taffy::Position)> = Vec::new();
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
    // Use `dense` row-flow so that each cell scans the row from its
    // leftmost column for the first free track. Without `dense`,
    // `place_definite_secondary_axis_item` keeps a per-item secondary
    // cursor across rows, which means cells in later rows do not
    // backfill columns freed up by rowspan cells from earlier rows.
    style.grid_auto_flow = taffy::GridAutoFlow::RowDense;
    style.grid_auto_columns = Vec::new();
    style.grid_auto_rows = Vec::new();

    // The fixed table layout algorithm only applies when the table has a non-auto width
    let is_fixed = match table_style.groups.table_layout() {
        TableLayout::Fixed => !style.size.width.is_auto(),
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

    let mut columns: Vec<TableColumn> = Vec::new();
    let mut column_sizes: Vec<taffy::TrackSizingFunction> = Vec::new();
    for child_id in children.iter().copied() {
        collect_columns(doc, child_id, wm, &calcs, &mut columns, &mut column_sizes);
    }
    // acrender: the automatic table layout takes percentage column widths into its own sizing
    let col_percents: Vec<Option<f32>> = column_sizes
        .iter()
        .map(|column| {
            let max = column.max.into_raw();
            (max.tag() == taffy::CompactLength::PERCENT_TAG).then(|| max.value())
        })
        .collect();
    if !is_fixed {
        for column in column_sizes.iter_mut() {
            if column.max.into_raw().tag() == taffy::CompactLength::PERCENT_TAG {
                *column = style_helpers::auto();
            }
        }
    }
    // Percentage widths set on first-row cells: (column index, percentage, padding + border)
    let mut percent_columns: Vec<(u16, f32, f32)> = Vec::new();
    // Header row groups are laid out before other rows, and footer row groups after
    let row_group_order = |doc: &BaseDocument, child_id: NodeId| -> u8 {
        let display = doc.nodes[child_id].display_style();
        match display.map(|d| d.inside()) {
            Some(DisplayInside::TableHeaderGroup) => 0,
            Some(DisplayInside::TableFooterGroup) => 2,
            _ => 1,
        }
    };
    for order in 0..3 {
        for child_id in children.iter().copied() {
            if row_group_order(doc, child_id) != order {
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
                &mut oof_children,
                &mut rows,
                anonymous,
            );
        }
    }
    let remaining_column = if is_fixed {
        style_helpers::minmax(style_helpers::length(0.0), style_helpers::fr(1.0))
    } else {
        style_helpers::auto()
    };
    // Trailing `<col>` columns which contain no cells and have no definite width
    // (i.e. would be zero-width) are dropped, so they don't add border-spacing.
    while column_sizes.len() > cursor.num_columns as usize
        && column_sizes
            .last()
            .is_some_and(|c| c.min.into_raw().tag() == taffy::CompactLength::AUTO_TAG)
    {
        column_sizes.pop();
        columns.pop();
    }
    let num_columns = cursor.num_columns.max(column_sizes.len() as u16);

    // acrender: with collapsed borders the cells hold half of the borders around them, and the
    // table half of the outer ones (the other half is its outer cells')
    let collapsed = (border_collapse == BorderCollapse::Collapse).then(|| {
        CollapsedBorders::new(
            doc,
            table_root_node_id,
            wm,
            &rows,
            &columns,
            &cells,
            usize::from(num_columns),
        )
    });
    if let Some(collapsed) = &collapsed {
        style.border = collapsed.table.map(style_helpers::length);
        for cell in &mut cells {
            if let Some(border) = collapsed.cell(cell.node_id) {
                cell.style.border = border.map(style_helpers::length);
            }
        }
    }
    let auto_layout = match is_fixed {
        true => {
            size_columns_from_first_row(&cells, &mut column_sizes, &mut percent_columns);
            None
        }
        false => {
            let gap = match border_collapse {
                BorderCollapse::Separate => spacing_x,
                BorderCollapse::Collapse => 0.0,
            };
            let auto_layout =
                AutoLayout::new(&cells, &column_sizes, &col_percents, num_columns, gap);
            column_sizes.clear();
            Some(auto_layout)
        }
    };
    column_sizes.resize(num_columns as usize, remaining_column);
    if is_fixed {
        // In the fixed table layout algorithm, percentage column widths resolve against
        // the table's content width minus the horizontal border-spacing between columns,
        // whereas Taffy resolves percentage tracks against the container's inner width
        // (from which only the outer border-spacing has been removed via padding). Fold
        // the inner border-spacing into the percentage using `calc(N% - N * spacing)`.
        let spacing_x = match border_collapse {
            BorderCollapse::Separate => spacing_x,
            BorderCollapse::Collapse => 0.0,
        };
        let inner_spacing = spacing_x * num_columns.saturating_sub(1) as f32;
        let percent_track = |percent: f32, extra: f32| -> TrackSizingFunction {
            let extra = extra - percent * inner_spacing;
            if extra == 0.0 {
                style_helpers::percent(percent)
            } else {
                percent_plus_length(&calcs, percent, extra)
            }
        };

        for column in column_sizes.iter_mut() {
            if column.max.is_auto() {
                *column = remaining_column;
            } else if column.max.into_raw().tag() == taffy::CompactLength::PERCENT_TAG {
                *column = percent_track(column.max.into_raw().value(), 0.0);
            }
        }

        // Percentage widths on cells apply to the cell's content box, so the
        // cell's horizontal padding and border must be added to the column width.
        for (col_idx, percent, extra) in percent_columns {
            if let Some(column) = column_sizes.get_mut(col_idx as usize) {
                *column = percent_track(percent, extra);
            }
        }
    }

    style.grid_template_columns = column_sizes.into_iter().map(|dim| dim.into()).collect();
    // A row's `height` is a minimum: the row grows to fit the content of its cells.
    // Excess table height is distributed to unconstrained rows (via the stretching of
    // `auto` tracks) if there are any, and to all rows otherwise. So constrained rows
    // use a `max-content` (rather than `auto`) maximum when there are unconstrained rows.
    let has_unconstrained_rows = rows.iter().any(|row| !row.is_constrained);
    style.grid_template_rows = rows
        .iter()
        .map(|row| {
            let min = match row.height {
                Some(height) => style_helpers::length(height),
                None => style_helpers::auto(),
            };
            let max = if row.is_constrained && has_unconstrained_rows {
                style_helpers::max_content()
            } else {
                style_helpers::auto()
            };
            style_helpers::minmax(min, max)
        })
        .collect();

    style.gap = match border_collapse {
        BorderCollapse::Separate => {
            // In the separated borders model, `border-spacing` also applies between
            // the table border and the outermost cells, in addition to between cells.
            // acrender: where there are none of those there is no spacing either
            let spacing_x = if num_columns == 0 { 0.0 } else { spacing_x };
            let spacing_y = if cells.is_empty() { 0.0 } else { spacing_y };
            let padding = style.padding.resolve_or_zero(None, resolve_calc_value);
            style.padding = taffy::Rect {
                left: style_helpers::length(padding.left + spacing_x),
                right: style_helpers::length(padding.right + spacing_x),
                top: style_helpers::length(padding.top + spacing_y),
                bottom: style_helpers::length(padding.bottom + spacing_y),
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

    let index = TableIndex::new(&rows, &cells);
    let layout_children = cells
        .iter()
        .map(|cell| cell.node_id)
        .chain(oof_children.iter().map(|(node_id, _)| *node_id))
        .chain(captions.iter().copied())
        .collect();

    (
        TableContext {
            style,
            cells,
            oof_children,
            captions,
            caption_sizes: std::cell::Cell::default(),
            rows,
            columns,
            computed_grid_info: AtomicRefCell::new(None),
            border_collapse,
            collapsed,
            auto_layout,
            index,
            calcs,
        },
        layout_children,
    )
}

/// Column widths in the fixed table layout algorithm: from the cells of the first row, once their
/// borders are known (`<col>` widths take precedence); percentage widths are recorded in
/// `percent_columns` as (column, percentage, padding + border)
fn size_columns_from_first_row(
    cells: &[TableCell],
    columns: &mut Vec<TrackSizingFunction>,
    percent_columns: &mut Vec<(u16, f32, f32)>,
) {
    for cell in cells.iter().filter(|cell| cell.row == 0) {
        let (col, width) = (cell.column, cell.width);
        let col_needs_width =
            (col as usize) >= columns.len() || columns[col as usize].max.is_auto();
        if !col_needs_width {
            continue;
        }
        let extra = horizontal_extra(&cell.style);
        let column: TrackSizingFunction = match width.tag() {
            taffy::CompactLength::LENGTH_TAG => style_helpers::length(width.value() + extra),
            taffy::CompactLength::PERCENT_TAG => {
                // Resolved in `build_table_context` once the column count is known
                percent_columns.push((col, width.value(), extra));
                style_helpers::percent(width.value())
            }
            taffy::CompactLength::AUTO_TAG => style_helpers::auto(),
            // Dimension values are always length, percentage, auto or calc(),
            // so any other tag is a calc() value. Pass it through so that
            // Taffy resolves it against the table's inner width.
            _ => width.into(),
        };
        set_column(columns, col as usize, column);
    }
}

/// acrender: what the automatic table layout (CSS 2 17.5.2.2, as Chrome does it) sizes the
/// columns with besides the content of the cells: the widths of the `<col>`s and of the cells
pub struct AutoLayout {
    /// By column: its `<col>`'s width
    columns: Vec<WidthSpec>,
    /// By cell (as `TableContext::cells`): its width
    cells: Vec<WidthSpec>,
    /// The border-spacing between two columns
    gap: f32,
}

/// A column's or cell's width in the automatic table layout: a length (as a border box) or a
/// percentage (as Taffy's fraction) of the table's columns
#[derive(Clone, Copy, Default)]
struct WidthSpec {
    length: Option<f32>,
    percent: Option<f32>,
}

/// A column's widths in the automatic table layout
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct AutoColumn {
    /// The widest min-content width of its cells
    min: f32,
    /// The widest of their lengths when it has one (it is constrained), of their max-content
    /// widths otherwise; never less than `min`
    max: f32,
    /// Its percentage, if a cell or its `<col>` has one
    percent: Option<f32>,
    /// A cell or its `<col>` has a length width
    constrained: bool,
}

impl AutoLayout {
    fn new(
        cells: &[TableCell],
        column_sizes: &[TrackSizingFunction],
        col_percents: &[Option<f32>],
        num_columns: u16,
        gap: f32,
    ) -> Self {
        let columns = (0..usize::from(num_columns))
            .map(|col| WidthSpec {
                length: column_sizes.get(col).and_then(|track| {
                    let min = track.min.into_raw();
                    (min.tag() == taffy::CompactLength::LENGTH_TAG).then(|| min.value())
                }),
                percent: col_percents.get(col).copied().flatten(),
            })
            .collect();
        let cells = cells
            .iter()
            .map(|cell| match cell.width.tag() {
                taffy::CompactLength::LENGTH_TAG => WidthSpec {
                    length: Some(cell.width.value() + horizontal_extra(&cell.style)),
                    percent: None,
                },
                taffy::CompactLength::PERCENT_TAG => WidthSpec {
                    length: None,
                    percent: Some(cell.width.value()),
                },
                _ => WidthSpec::default(),
            })
            .collect();
        AutoLayout {
            columns,
            cells,
            gap,
        }
    }

    /// The columns' widths from the min-content and max-content widths of the cells (`content`,
    /// by cell). A column is as wide as its widest cell's min-content width at least, and at most
    /// (while the table is not wider) as the widest length its cells and `<col>` give it, or with
    /// no length, its cells' widest max-content width. Then the cells spanning columns widen them
    /// if they need to, narrowest spans first, as the table shares its width out over its columns
    /// ([`distribute`]).
    fn columns(&self, cells: &[TableCell], content: &[(f32, f32)]) -> Vec<AutoColumn> {
        let count = self.columns.len();
        let mut columns: Vec<AutoColumn> = self
            .columns
            .iter()
            .map(|spec| AutoColumn {
                percent: spec.percent,
                constrained: spec.length.is_some(),
                ..AutoColumn::default()
            })
            .collect();
        let mut lengths: Vec<f32> = self
            .columns
            .iter()
            .map(|spec| spec.length.unwrap_or(0.0))
            .collect();
        let mut content_max: Vec<f32> = vec![0.0; count];
        let mut spanning: Vec<usize> = Vec::new();
        for (index, (cell, spec)) in cells.iter().zip(&self.cells).enumerate() {
            if cell.column_span != 1 {
                spanning.push(index);
                continue;
            }
            let col = usize::from(cell.column);
            let Some(column) = columns.get_mut(col) else {
                continue;
            };
            let (min, max) = content[index];
            column.min = column.min.max(min);
            content_max[col] = content_max[col].max(max);
            if let Some(length) = spec.length {
                column.constrained = true;
                lengths[col] = lengths[col].max(length);
            }
            if let Some(percent) = spec.percent {
                column.percent = Some(column.percent.map_or(percent, |p| p.max(percent)));
            }
        }
        let mut percent_left = 1.0f32;
        for (col, column) in columns.iter_mut().enumerate() {
            column.max = column.min.max(match column.constrained {
                true => lengths[col],
                false => content_max[col],
            });
            // acrender: percentages beyond 100% in all are cut back, the last columns' first
            if let Some(percent) = column.percent {
                let percent = percent.clamp(0.0, percent_left);
                percent_left -= percent;
                column.percent = Some(percent);
            }
        }
        spanning.sort_by_key(|&index| (cells[index].column_span, cells[index].column));
        for index in spanning {
            let cell = &cells[index];
            let (min, max_content) = content[index];
            let max = min.max(self.cells[index].length.unwrap_or(max_content));
            let start = usize::from(cell.column).min(count);
            let end = (start + usize::from(cell.column_span)).min(count);
            if start == end {
                continue;
            }
            let gaps = self.gap * (end - start - 1) as f32;
            let spanned = &mut columns[start..end];
            if min - gaps > spanned.iter().map(|column| column.min).sum::<f32>() {
                let widths = distribute(min - gaps, spanned);
                for (column, width) in spanned.iter_mut().zip(widths) {
                    column.min = column.min.max(width);
                    column.max = column.max.max(column.min);
                }
            }
            if max - gaps > spanned.iter().map(|column| column.max).sum::<f32>() {
                let widths = distribute(max - gaps, spanned);
                for (column, width) in spanned.iter_mut().zip(widths) {
                    column.max = column.max.max(width);
                }
            }
        }
        columns
    }
}

/// acrender: the width of the columns of a table as wide as its content (without the spacing
/// between them): their widest widths, more if a percentage width needs it, as in Chrome (a column
/// of 50% makes the columns twice as wide as it, or as the other columns together)
fn max_columns_width(columns: &[AutoColumn]) -> f32 {
    let mut width: f32 = columns.iter().map(|column| column.max).sum();
    let mut percent_sum = 0.0;
    let mut other_max = 0.0;
    for column in columns {
        match column.percent {
            Some(percent) if percent > 0.0 => {
                percent_sum += percent;
                width = width.max(column.max / percent);
            }
            Some(_) => {}
            None => other_max += column.max,
        }
    }
    if percent_sum < 1.0 && other_max > 0.0 {
        width = width.max(other_max / (1.0 - percent_sum));
    }
    width
}

/// acrender: share `target` out over `columns` as the automatic table layout shares a table's
/// width out (css-tables-3 "distributing width to columns", as Chrome does it). Each column is
/// at least its minimum. Up to their guesses, columns with a percentage grow first (towards the
/// percentage of `target`), then constrained columns (towards their widest length), then the
/// others (towards their max-content width), each in proportion to how far it has to grow. Width
/// beyond that goes to the unconstrained columns in proportion to their widest widths, or failing
/// those the constrained ones, or failing those the ones with a percentage, in proportion to it.
fn distribute(target: f32, columns: &[AutoColumn]) -> Vec<f32> {
    let mins: Vec<f32> = columns.iter().map(|column| column.min).collect();
    let min_sum: f32 = mins.iter().sum();
    if target <= min_sum || columns.is_empty() {
        return mins;
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Percent,
        Constrained,
        Auto,
    }
    let kind = |column: &AutoColumn| match (column.percent, column.constrained) {
        (Some(_), _) => Kind::Percent,
        (None, true) => Kind::Constrained,
        (None, false) => Kind::Auto,
    };
    let percent_width =
        |column: &AutoColumn| column.min.max(column.percent.unwrap_or(0.0) * target);
    // acrender: each column's width in a guess: `Kind`s up to `grown` at their target, the
    // others at their minimum
    let guess = |column: &AutoColumn, grown: Kind| -> f32 {
        let order = |kind: Kind| match kind {
            Kind::Percent => 0,
            Kind::Constrained => 1,
            Kind::Auto => 2,
        };
        match (kind(column), order(kind(column)) <= order(grown)) {
            (_, false) => column.min,
            (Kind::Percent, true) => percent_width(column),
            (_, true) => column.max,
        }
    };
    let total = |grown: Kind| -> f32 { columns.iter().map(|column| guess(column, grown)).sum() };
    let mut previous = min_sum;
    for grown in [Kind::Percent, Kind::Constrained, Kind::Auto] {
        let next = total(grown);
        if target <= next {
            // acrender: between the guess before and this one: the columns of this kind grow in
            // proportion to how far they grow between the two
            let growth: Vec<f32> = columns
                .iter()
                .map(|column| match kind(column) == grown {
                    true => guess(column, grown) - column.min,
                    false => 0.0,
                })
                .collect();
            let growth_sum: f32 = growth.iter().sum();
            return columns
                .iter()
                .zip(growth)
                .map(|(column, growth)| {
                    let before = match kind(column) == grown {
                        true => column.min,
                        false => guess(column, grown),
                    };
                    match growth_sum > 0.0 {
                        true => before + (target - previous) * growth / growth_sum,
                        false => before,
                    }
                })
                .collect();
        }
        previous = next;
    }
    let mut widths: Vec<f32> = columns
        .iter()
        .map(|column| guess(column, Kind::Auto))
        .collect();
    let excess = target - previous;
    let Some(grown) = [Kind::Auto, Kind::Constrained, Kind::Percent]
        .into_iter()
        .find(|&grown| columns.iter().any(|column| kind(column) == grown))
    else {
        return widths;
    };
    let weight = |column: &AutoColumn| match grown {
        Kind::Percent => column.percent.unwrap_or(0.0),
        _ => column.max,
    };
    let members = columns.iter().filter(|column| kind(column) == grown);
    let weight_sum: f32 = members.clone().map(weight).sum();
    let count = members.count() as f32;
    for (width, column) in widths.iter_mut().zip(columns) {
        if kind(column) != grown {
            continue;
        }
        *width += match weight_sum > 0.0 {
            true => excess * weight(column) / weight_sum,
            false => excess / count,
        };
    }
    widths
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
            inputs.available_space = inputs.available_space.maybe_min(max_available_space);
        }

        let data = self.nodes[table].element_data().map(|e| &e.special_data);
        let Some(crate::node::SpecialElementData::TableRoot(context)) = data else {
            panic!("Node marked as table root but doesn't have TableContext");
        };
        let context = Arc::clone(context);

        let least = self.least_width_of_captions(&context);
        let mut grid = TableTreeWrapper {
            doc: self,
            ctx: Arc::clone(&context),
            style: None,
        };
        let width = grid.size_columns(table, inputs, least);
        let width = width.or_else(|| {
            // The columns of a fixed table are of its width, which its captions may add to
            if context.captions.is_empty() {
                return None;
            }
            let given = inputs.known_dimensions.width.unwrap_or_else(|| {
                let measured = taffy::LayoutInput {
                    run_mode: taffy::RunMode::ComputeSize,
                    axis: taffy::RequestedAxis::Horizontal,
                    ..inputs
                };
                let output = taffy::compute_grid_layout(&mut grid, node_id, measured);
                output.size.width
            });
            if given < least {
                inputs.known_dimensions.width = Some(least);
                inputs.known_dimensions_are_definite.width = true;
            }
            Some(given.max(least))
        });
        // acrender: a box around it that gives it less than its columns need does not get its way
        let known = &mut inputs.known_dimensions.width;
        *known = known.map(|known| width.map_or(known, |width| known.max(width)));

        let mut style = grid.style.take();
        if inputs.known_dimensions.height.is_some() && !context.captions.is_empty() {
            // It is in the height that is known, with what is of the captions
            let style = style.get_or_insert_with(|| context.style.clone());
            style.min_size.height = taffy::LengthPercentageAuto::auto();
            style.max_size.height = taffy::LengthPercentageAuto::auto();
        }
        let one_axis = inputs.run_mode == taffy::RunMode::ComputeSize
            && inputs.axis == taffy::RequestedAxis::Horizontal;
        match width.filter(|_| !context.captions.is_empty() && !one_axis) {
            Some(width) => {
                let run_mode = inputs.run_mode;
                self.lay_out_around_grid(&context, width, run_mode, |state, captions| {
                    let height = &mut inputs.known_dimensions.height;
                    *height = height.map(|height| (height - captions.sum()).max(0.0));
                    state.compute_table_grid(node_id, &context, style, inputs, captions.top)
                })
            }
            None => self.compute_table_grid(node_id, &context, style, inputs, 0.0),
        }
    }

    /// The baseline of a table whose first row has no cell aligned by its own: the lowest bottom of
    /// the contents of those cells (css-tables-3 §3.10.1)
    fn baseline_of_first_row(&self, context: &TableContext) -> Option<f32> {
        let mut lowest: Option<f32> = None;
        for cell in context.cells_in(0..1) {
            let node = &self.nodes[cell.node_id];
            acss_taffy::convert::table_cell_vertical_align(node.style()?)?;
            let layout = node.unrounded_layout();
            let around = layout.padding.bottom + layout.border.bottom;
            let bottom = layout.location.y + layout.size.height - around;
            lowest = Some(lowest.map_or(bottom, |lowest| lowest.max(bottom)));
        }
        lowest
    }

    /// The grid of a table, whose cells and other parts are `below` the top of its box
    fn compute_table_grid(
        &mut self,
        node_id: taffy::NodeId,
        context: &Arc<TableContext>,
        style: Option<taffy::Style<String>>,
        inputs: taffy::LayoutInput,
        below: f32,
    ) -> taffy::LayoutOutput {
        let mut grid = TableTreeWrapper {
            doc: self,
            ctx: Arc::clone(context),
            style,
        };
        let mut output = taffy::compute_grid_layout(&mut grid, node_id, inputs);
        if inputs.run_mode == taffy::RunMode::PerformLayout {
            if let Some(baseline) = self.baseline_of_first_row(context) {
                output.baselines.first = Some(baseline);
            }
            // acrender: the rows and row groups, which the grid does not place (see
            // `TableContext::part_layouts`); `layout::round` rounds them in page coordinates with
            // the cells
            let mut parts = context.part_layouts();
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
            for (part, layout) in parts {
                *self.nodes[part].unrounded_layout_mut() = layout;
            }

            // Absolutely positioned children take no part in the table grid. Their static position
            // is the top-left of the table's content box.
            let style = &context.style;
            let parent_width = inputs.parent_size.width;
            let padding = style
                .padding
                .resolve_or_zero(parent_width, resolve_calc_value);
            let border = style
                .border
                .resolve_or_zero(parent_width, resolve_calc_value);
            let static_position = taffy::Point {
                x: padding.left + border.left,
                y: padding.top + border.top + below,
            }
            .map(|pos| taffy::AxisStaticPosition::from_edge(pos, taffy::AxisStaticEdge::Start));
            let in_flow_count = context.cells.len();
            for (index, (child, position)) in context.oof_children.iter().enumerate() {
                output.oof_candidates.push(taffy::OofCandidate {
                    node: crate::taffy_node_id(*child),
                    order: (in_flow_count + index) as u32,
                    position: *position,
                    static_position,
                });
            }
        }

        // HACK: Cap scrollable overflow at node size to prevent scrolling
        let overflow = output.scrollable_overflow_rect;
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
            taffy::Rect {
                left: 0.0,
                right: overflow.right().min(output.size.width),
                top: 0.0,
                bottom: overflow.bottom().min(output.size.height),
            },
            overflow.is_reversed(),
        );
        output
    }
}

impl TableTreeWrapper<'_, '_> {
    /// acrender: size the columns of a table in the automatic table layout for a layout with
    /// `inputs`, from the min-content and max-content widths of its cells (the grid then lays the
    /// cells out in the columns as they are). The table is as wide as its `width` says, or as its
    /// content within the space it has, but never narrower than its columns' minimums, nor than
    /// `least`, which its captions need. Gives the width of its border box.
    pub(crate) fn size_columns(
        &mut self,
        table: crate::NodeId,
        inputs: taffy::LayoutInput,
        least: f32,
    ) -> Option<f32> {
        let ctx = Arc::clone(&self.ctx);
        let auto_layout = ctx.auto_layout.as_ref()?;
        let content: Vec<(f32, f32)> = (0..ctx.cells.len())
            .map(|index| {
                let mut measure = |width: taffy::AvailableSpace| {
                    let inputs = taffy::LayoutInput {
                        run_mode: taffy::RunMode::ComputeSize,
                        sizing_mode: taffy::SizingMode::InherentSize,
                        axis: taffy::RequestedAxis::Horizontal,
                        known_dimensions: taffy::Size::NONE,
                        known_dimensions_are_definite: taffy::Size {
                            width: true,
                            height: true,
                        },
                        parent_size: taffy::Size::NONE,
                        available_space: taffy::Size {
                            width,
                            height: taffy::AvailableSpace::MaxContent,
                        },
                        vertical_margins_are_collapsible: taffy::Line::FALSE,
                    };
                    self.compute_child_layout(taffy::NodeId::from(index), inputs)
                        .size
                        .width
                };
                (
                    measure(taffy::AvailableSpace::MinContent),
                    measure(taffy::AvailableSpace::MaxContent),
                )
            })
            .collect();
        let columns = auto_layout.columns(&ctx.cells, &content);

        let style = &ctx.style;
        let parent_width = inputs.parent_size.width;
        let padding = style
            .padding
            .resolve_or_zero(parent_width, resolve_calc_value);
        let border = style
            .border
            .resolve_or_zero(parent_width, resolve_calc_value);
        let frame = padding.left + padding.right + border.left + border.right;
        let gaps = auto_layout.gap * columns.len().saturating_sub(1) as f32;
        let min: f32 = columns.iter().map(|column| column.min).sum();
        let border_box = |columns_width: f32| columns_width + gaps + frame;
        // Its own sizes are not of a size asked of its contents alone
        let limits = self.doc.content_limits.get(&table).copied();
        let limits = limits.unwrap_or_default();
        let own = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let border_box_of = |width: Option<f32>| {
            width.filter(|_| own).map(|width| match style.box_sizing {
                taffy::BoxSizing::BorderBox => width,
                taffy::BoxSizing::ContentBox => width + frame,
            })
        };
        let width = inputs.known_dimensions.width.unwrap_or_else(|| {
            let width = border_box_of(
                style
                    .size
                    .width
                    .maybe_resolve(parent_width, resolve_calc_value),
            )
            .unwrap_or_else(|| match inputs.available_space.width {
                taffy::AvailableSpace::MinContent => border_box(min),
                taffy::AvailableSpace::MaxContent => border_box(max_columns_width(&columns)),
                taffy::AvailableSpace::Definite(space) => {
                    let margin = style
                        .margin
                        .resolve_or_zero(parent_width, resolve_calc_value);
                    border_box(max_columns_width(&columns)).min(space - margin.left - margin.right)
                }
            });
            width
                .maybe_min(border_box_of(
                    limits.max.width.or(style
                        .max_size
                        .width
                        .maybe_resolve(parent_width, resolve_calc_value)),
                ))
                .maybe_max(border_box_of(
                    limits.min.width.or(style
                        .min_size
                        .width
                        .maybe_resolve(parent_width, resolve_calc_value)),
                ))
        });
        let columns_width = (width.max(least) - frame - gaps).max(min);
        let widths = distribute(columns_width, &columns);

        let mut style = style.clone();
        style.grid_template_columns = widths
            .into_iter()
            .map(|width| style_helpers::length::<f32, TrackSizingFunction>(width).into())
            .collect();
        let width = border_box(columns_width);
        style.size.width = taffy::Dimension::length(match style.box_sizing {
            taffy::BoxSizing::BorderBox => width,
            taffy::BoxSizing::ContentBox => width - frame,
        });
        style.min_size.width = taffy::LengthPercentageAuto::auto();
        style.max_size.width = taffy::LengthPercentageAuto::auto();
        self.style = Some(style);
        Some(width)
    }
}

/// A cell's horizontal padding and border when its `box-sizing` is `content-box` (what its width
/// leaves out), else zero
fn horizontal_extra(style: &taffy::Style<String>) -> f32 {
    match style.box_sizing {
        taffy::BoxSizing::ContentBox => {
            let padding = style.padding.resolve_or_zero(None, resolve_calc_value);
            let border = style.border.resolve_or_zero(None, resolve_calc_value);
            padding.left + padding.right + border.left + border.right
        }
        taffy::BoxSizing::BorderBox => 0.0,
    }
}

/// Set column `col`'s track to `column` unless it already has a width (a `<col>`'s)
fn set_column(columns: &mut Vec<TrackSizingFunction>, col: usize, column: TrackSizingFunction) {
    if col < columns.len() {
        if !column.max.is_auto() {
            columns[col] = column;
        }
    } else {
        columns.resize(col, style_helpers::auto());
        columns.push(column);
    }
}

/// Collect `<col>` elements (and `display: table-column` elements) along with their
/// widths, which take precedence over cell widths in the fixed table layout algorithm.
/// Columns without a specified width are recorded as `auto`.
fn collect_columns(
    doc: &mut BaseDocument,
    node_id: NodeId,
    wm: WritingMode,
    calcs: &acss_taffy::CalcHandles,
    columns: &mut Vec<TableColumn>,
    column_sizes: &mut Vec<TrackSizingFunction>,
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
            let first_column = columns.len();
            let children = std::mem::take(&mut doc.nodes[node_id].children);
            for child_id in children.iter().copied() {
                collect_columns(doc, child_id, wm, calcs, columns, column_sizes);
            }
            doc.nodes[node_id].children = children;
            for column in &mut columns[first_column..] {
                column.group.get_or_insert(node_id);
            }
        }
        DisplayInside::TableColumn => {
            let Some(col_style) = node.style() else {
                return;
            };
            let style = table_taffy_style(col_style, node.layout_flags(), calcs, wm);
            let span: u16 = node
                .attr(local_name!("span"))
                .and_then(|val| val.parse::<u16>().ok())
                .map(|v| v.max(1))
                .unwrap_or(1);
            let column: TrackSizingFunction = match style.size.width.tag() {
                taffy::CompactLength::LENGTH_TAG => {
                    // A definite `max-width` clamps the column width; a zero width is treated as auto
                    let mut width = style.size.width.value();
                    if style.max_size.width.into_raw().tag() == taffy::CompactLength::LENGTH_TAG {
                        width = width.min(style.max_size.width.into_raw().value());
                    }
                    if width > 0.0 {
                        style_helpers::length(width)
                    } else {
                        style_helpers::auto()
                    }
                }
                taffy::CompactLength::PERCENT_TAG => {
                    style_helpers::percent(style.size.width.value())
                }
                // Browsers treat calc() widths on columns as auto
                _ => style_helpers::auto(),
            };
            // A definite `min-width` on a column acts as a floor on its width
            let column = match style.min_size.width.into_raw().tag() {
                taffy::CompactLength::LENGTH_TAG if column.max.is_auto() => style_helpers::minmax(
                    style_helpers::length(style.min_size.width.into_raw().value()),
                    style_helpers::auto(),
                ),
                _ => column,
            };
            for _ in 0..span {
                columns.push(TableColumn {
                    node_id,
                    group: None,
                });
                column_sizes.push(column);
            }
        }
        _ => {}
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
    oof_children: &mut Vec<(NodeId, taffy::Position)>,
    rows: &mut Vec<TableRow>,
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

    // Absolutely positioned boxes are out-of-flow: they are laid out by their containing
    // block rather than as part of the table grid.
    let Some(node_style) = node.style().cloned() else {
        return;
    };
    let position = *node_style.groups.position();
    if matches!(position, Position::Absolute | Position::Fixed) {
        oof_children.push((node_id, acss_taffy::convert::position(position)));
        return;
    }

    match display.inside() {
        DisplayInside::TableRowGroup
        | DisplayInside::TableHeaderGroup
        | DisplayInside::TableFooterGroup => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            let first_row = rows.len();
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
                            oof_children,
                            rows,
                            anonymous,
                        );
                    }
                },
            );
            for row in &mut rows[first_row..] {
                row.group.get_or_insert(node_id);
            }
        }
        DisplayInside::TableRow => {
            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
            *row += 1;
            cursor.start_row();

            let height = {
                let used = acss_taffy::Used::new(&node_style, calcs);
                let height = acss_taffy::convert::dimension(node_style.groups.height(), used);
                (height.tag() == taffy::CompactLength::LENGTH_TAG).then(|| height.value())
            };
            rows.push(TableRow {
                node_id,
                group: None,
                height,
                is_constrained: height.is_some(),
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
                            oof_children,
                            rows,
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
            let colspan = span(local_name!("colspan"), 1000);
            let rowspan = span(local_name!("rowspan"), 65534);
            let mut style = table_taffy_style(&node_style, node.layout_flags(), calcs, wm);
            let col = cursor.next_free();

            // acrender: in the collapsed borders model a cell's border is half of the borders
            // around it, set once they are all known (`CollapsedBorders`)
            if border_collapse == BorderCollapse::Collapse {
                style.border = taffy::Rect::zero();
            }

            // In the fixed table layout algorithm the widths of columns are not
            // affected by cell contents, so cells must not impose a min-content
            // floor on their tracks.
            if is_fixed {
                style.min_size.width = style_helpers::length(0.0);
            }

            // The margin properties do not apply to table-internal elements
            style.margin = taffy::Rect::ZERO.map(style_helpers::length);

            // Let Taffy auto-place the column. Combined with
            // `grid_auto_flow: RowDense` set on the table root, each cell
            // scans from the first track in its row for a free position,
            // which makes cells automatically skip columns occupied by
            // rowspan cells from earlier rows.
            style.grid_column = taffy::Line {
                start: style_helpers::auto(),
                end: style_helpers::span(colspan),
            };
            style.grid_row = taffy::Line {
                start: style_helpers::line(*row as i16),
                end: style_helpers::span(rowspan),
            };
            if rowspan == 1 && style.size.height.tag() == taffy::CompactLength::LENGTH_TAG {
                if let Some(row) = rows.last_mut() {
                    row.is_constrained = true;
                }
            }
            // acrender: a cell fills the rows it spans and its `height` is only a minimum (CSS 2
            // 17.5.3), as a definite height would keep the grid from stretching it; `min-height`
            // and `max-height` do not apply to cells, as in Chrome
            style.max_size.height = style_helpers::auto();
            style.min_size.height = style_helpers::auto();
            if style.size.height.tag() == taffy::CompactLength::LENGTH_TAG {
                style.min_size.height = style_helpers::length(style.size.height.value());
                style.size.height = style_helpers::auto();
            }

            let width = std::mem::replace(&mut style.size.width, style_helpers::auto());
            cells.push(TableCell {
                node_id,
                row: row.saturating_sub(1),
                column: col,
                row_span: rowspan,
                column_span: colspan,
                style,
                width,
            });

            cursor.place(colspan, rowspan);
        }
        // acrender: after the fixup only a table caption is none of the above, which is laid out
        // around the grid (`layout::caption`)
        DisplayInside::Flow
        | DisplayInside::FlowRoot
        | DisplayInside::Flex
        | DisplayInside::Grid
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
    let child_ids: Vec<NodeId> = node
        .before()
        .into_iter()
        .chain(node.children.iter().copied())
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
/// (CSS Tables 3 §3.3, CSS 2.1 §17.2.1). Proper children and out-of-flow children stay; each run of
/// other children (with the white space between them) is wrapped in an anonymous row (in a table or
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
        if child.is_out_of_flow() {
            boxes.push(child_id);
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
        let node_id = crate::taffy_node_id(self.ctx.cells[usize::from(node_id)].node_id);
        self.doc.set_unrounded_layout(node_id, layout)
    }

    fn compute_child_layout(
        &mut self,
        node_id: taffy::NodeId,
        inputs: taffy::tree::LayoutInput,
    ) -> taffy::LayoutOutput {
        let cell = &self.ctx.cells[usize::from(node_id)];
        let node_id = crate::taffy_node_id(cell.node_id);
        self.doc.compute_child_layout(node_id, inputs)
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

    use crate::layout::display::{DisplayInside, DisplayOutside};
    use crate::node::{NodeFlags, SpecialElementData};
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
            height: None,
            is_constrained: false,
        };
        let cell = |row: u16, column: u16, row_span: u16, column_span: u16| super::TableCell {
            node_id: c,
            row,
            column,
            row_span,
            column_span,
            style: taffy::Style::default(),
            width: taffy::Dimension::auto(),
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
            "<table id=t><tr><td colspan=\"5000\"></td><td rowspan=\" 2px\"></td>\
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

    fn client_rect(doc: &BaseDocument, name: &str) -> (f64, f64, f64, f64) {
        let r = doc.get_client_bounding_rect(by_id(doc, name)).unwrap();
        (r.x, r.y, r.width, r.height)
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
}
