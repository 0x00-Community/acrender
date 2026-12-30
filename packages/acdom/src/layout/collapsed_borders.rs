//! acrender: the collapsed borders model of a table (CSS 2 17.6.2). The borders of the cells, rows,
//! row groups, columns, column groups and the table that meet on an edge between (or around) the
//! cells are resolved into one border (17.6.2.1). Each cell's border is half of the resolved borders
//! around it, the table's is half of the widest outer ones on each side, and the table paints them
//! all, centred on the edges. This is what Chrome does.

use crate::maps::HashMap;
use std::collections::BTreeMap;

use acss::ComputedStyle;
use acss::properties::PhysicalSide;
use acss::properties::keywords::BorderStyle;
use acss_taffy::Frame;

use crate::BaseDocument;
use crate::layout::table::{TableCell, TableColumn, TableRow};
use crate::traits::node_id::NodeId;

/// One resolved border on an edge between or around the cells
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollapsedEdge {
    /// The used width (zoomed px): zero for no border, a hidden one included
    pub width: f32,
    pub style: BorderStyle,
    /// The box whose border won and its physical side, which give the border its colour
    pub source: Option<(NodeId, PhysicalSide)>,
    /// Which of the boxes of the table that one is: the kind of box, then which of those
    order: (Origin, u32),
}

impl CollapsedEdge {
    const NONE: Self = Self {
        width: 0.0,
        style: BorderStyle::None,
        source: None,
        order: (Origin::Cell, 0),
    };

    /// Whether the border is drawn
    pub fn is_visible(&self) -> bool {
        self.width > 0.0 && !matches!(self.style, BorderStyle::None | BorderStyle::Hidden)
    }

    /// How strongly the border wins where it meets others: its width, then its style (17.6.2.1),
    /// so the stronger one is drawn over a corner they share
    pub fn strength(&self) -> (f32, u8) {
        (self.width, style_rank(self.style))
    }

    /// Whether the border covers a corner that `other` meets it in: of equally strong ones that of the
    /// earlier box does, and all of the same box do (as in Chrome)
    pub fn covers(&self, other: &Self) -> bool {
        let (own, others) = (self.strength(), other.strength());
        own > others || (own == others && self.order <= other.order)
    }
}

/// The kinds of box a border comes from, in the order they win a tie (17.6.2.1, rule 4)
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    Cell,
    Row,
    RowGroup,
    Column,
    ColumnGroup,
    Table,
}

#[derive(Clone, Copy, Debug)]
struct Candidate {
    edge: CollapsedEdge,
    origin: Origin,
}

/// How strongly a style wins over another of the same width (17.6.2.1, rule 3)
fn style_rank(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::Double => 8,
        BorderStyle::Solid => 7,
        BorderStyle::Dashed => 6,
        BorderStyle::Dotted => 5,
        BorderStyle::Ridge => 4,
        BorderStyle::Outset => 3,
        BorderStyle::Groove => 2,
        BorderStyle::Inset => 1,
        BorderStyle::None | BorderStyle::Hidden => 0,
    }
}

/// The border that wins among `candidates`, listed so that of two equal ones the first wins (the
/// one further to the start and to the top): a hidden border suppresses all the others, a border
/// with style `none` never wins, then the wider wins, then the stronger style, then the origin
fn resolve(candidates: &[Candidate]) -> CollapsedEdge {
    if candidates
        .iter()
        .any(|c| c.edge.style == BorderStyle::Hidden)
    {
        return CollapsedEdge {
            style: BorderStyle::Hidden,
            ..CollapsedEdge::NONE
        };
    }
    let mut best: Option<&Candidate> = None;
    for candidate in candidates.iter().filter(|c| c.edge.is_visible()) {
        let wins = best.is_none_or(|best| {
            let (a, b) = (&candidate.edge, &best.edge);
            a.width > b.width
                || (a.width == b.width
                    && (style_rank(a.style) > style_rank(b.style)
                        || (style_rank(a.style) == style_rank(b.style)
                            && candidate.origin < best.origin)))
        });
        if wins {
            best = Some(candidate);
        }
    }
    best.map_or(CollapsedEdge::NONE, |best| best.edge)
}

/// The width (zoomed px, zero when its style is `none` or `hidden`) and style of a border side
fn side(style: &ComputedStyle, side: PhysicalSide) -> (f32, BorderStyle) {
    let g = &style.groups;
    let (width, border_style) = match side {
        PhysicalSide::Top => (g.border_top_width().0, *g.border_top_style()),
        PhysicalSide::Right => (g.border_right_width().0, *g.border_right_style()),
        PhysicalSide::Bottom => (g.border_bottom_width().0, *g.border_bottom_style()),
        _ => (g.border_left_width().0, *g.border_left_style()),
    };
    let width = match border_style {
        BorderStyle::None | BorderStyle::Hidden => 0.0,
        _ => width * style.effective_zoom(),
    };
    (width, border_style)
}

/// The physical sides of the grid's inline-start, inline-end, block-start and block-end edges
#[derive(Clone, Copy, Debug)]
struct GridSides {
    start: PhysicalSide,
    end: PhysicalSide,
    top: PhysicalSide,
    bottom: PhysicalSide,
}

/// One resolved border along consecutive grid units of a grid line
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollapsedRun {
    /// The grid line: a column line (0 to the column count, from the inline start) for a run
    /// across rows, a row line (0 to the row count, from the top) for a run along columns
    pub line: u32,
    /// The first row (across) or column (along) the run covers
    pub start: u32,
    /// The row or column after the last one it covers
    pub end: u32,
    pub edge: CollapsedEdge,
}

/// The collapsed borders of a table, resolved once per table layout. They are kept as runs along
/// the sides of the cells present (and around the grid), so they take memory and time in
/// proportion to the cells, rows and columns of the table, never to rows × columns: a table with
/// many rows and one cell spanning many columns stays cheap, as it is in Taffy's grid placement.
#[derive(Debug, Default)]
pub struct CollapsedBorders {
    rows: usize,
    columns: usize,
    /// The runs across rows, sorted by line and then by first row
    vertical: Vec<CollapsedRun>,
    /// The runs along columns, sorted by line and then by first column
    horizontal: Vec<CollapsedRun>,
    /// Each cell's border (half of the borders around it), in Taffy's axes
    cells: HashMap<NodeId, taffy::Rect<f32>>,
    /// The table's border (half of the widest outer borders on each side), in Taffy's axes
    pub table: taffy::Rect<f32>,
    /// Whether the columns run from right to left in Taffy's axes (`direction: rtl`)
    pub rtl: bool,
}

/// The visible edge of the run of `runs` (sorted by line, then by start) on `line` covering track
/// `track`
fn run_edge(runs: &[CollapsedRun], line: usize, track: usize) -> Option<CollapsedEdge> {
    let index = runs.partition_point(|run| (run.line as usize, run.end as usize) <= (line, track));
    runs.get(index)
        .filter(|run| run.line as usize == line && run.start as usize <= track)
        .map(|run| run.edge)
        .filter(CollapsedEdge::is_visible)
}

/// A cell's area in the grid, clamped to it: rows `r0..r1`, columns `c0..c1`
#[derive(Clone, Copy, Debug)]
struct Placed {
    node: NodeId,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
}

/// A run across rows being extended row by row while its neighbours stay the same
#[derive(Clone, Copy, Debug)]
struct OpenRun {
    start: usize,
    edge: CollapsedEdge,
    left: Option<usize>,
    right: Option<usize>,
}

impl CollapsedBorders {
    /// The number of rows and columns
    pub fn size(&self) -> (usize, usize) {
        (self.rows, self.columns)
    }

    /// The runs across rows, sorted by line and then by first row
    pub fn vertical_runs(&self) -> &[CollapsedRun] {
        &self.vertical
    }

    /// The runs along columns, sorted by line and then by first column
    pub fn horizontal_runs(&self) -> &[CollapsedRun] {
        &self.horizontal
    }

    /// The width of the drawn border across `row` on column line `line` (zero for none)
    pub fn vertical_width(&self, line: usize, row: usize) -> f32 {
        self.vertical_edge(line, row).map_or(0.0, |edge| edge.width)
    }

    /// The drawn border across `row` on column line `line`, if there is one
    pub fn vertical_edge(&self, line: usize, row: usize) -> Option<CollapsedEdge> {
        run_edge(&self.vertical, line, row)
    }

    /// The drawn border along `column` on row line `line`, if there is one
    pub fn horizontal_edge(&self, line: usize, column: usize) -> Option<CollapsedEdge> {
        run_edge(&self.horizontal, line, column)
    }

    /// A cell's border, in Taffy's axes
    pub fn cell(&self, node: NodeId) -> Option<taffy::Rect<f32>> {
        self.cells.get(&node).copied()
    }

    /// Resolve the borders of the table `table` (laid out in `wm`) over its rows, columns and
    /// cells, `columns` being the number of grid columns
    pub(crate) fn new(
        doc: &BaseDocument,
        table: NodeId,
        wm: Frame,
        rows: &[TableRow],
        column_boxes: &[TableColumn],
        cells: &[TableCell],
        columns: usize,
    ) -> Self {
        let taffy_sides = wm.logical_rect(taffy::Rect {
            left: PhysicalSide::Left,
            right: PhysicalSide::Right,
            top: PhysicalSide::Top,
            bottom: PhysicalSide::Bottom,
        });
        let rtl = doc.nodes[table]
            .style()
            .is_some_and(|style| wm.direction_of(style.axes) == taffy::Direction::Rtl);
        let sides = GridSides {
            start: if rtl {
                taffy_sides.right
            } else {
                taffy_sides.left
            },
            end: if rtl {
                taffy_sides.left
            } else {
                taffy_sides.right
            },
            top: taffy_sides.top,
            bottom: taffy_sides.bottom,
        };
        let row_count = rows.len();

        let placed: Vec<Placed> = cells
            .iter()
            .filter(|cell| usize::from(cell.row) < row_count && usize::from(cell.column) < columns)
            .map(|cell| {
                let (r0, c0) = (usize::from(cell.row), usize::from(cell.column));
                Placed {
                    node: cell.node_id,
                    r0,
                    r1: (r0 + usize::from(cell.row_span.max(1))).min(row_count),
                    c0,
                    c1: (c0 + usize::from(cell.column_span.max(1))).min(columns),
                }
            })
            .collect();
        let mut by_start: Vec<usize> = (0..placed.len()).collect();
        by_start.sort_by_key(|&p| (placed[p].r0, placed[p].c0));
        let mut by_end = by_start.clone();
        by_end.sort_by_key(|&p| (placed[p].r1, placed[p].c0));

        let first_of = |boxes: &mut dyn Iterator<Item = Option<NodeId>>| {
            let (mut first, mut last) = (0, None);
            let firsts = boxes.enumerate().map(|(index, node)| {
                if node != last {
                    (first, last) = (index, node);
                }
                first
            });
            firsts.collect::<Vec<usize>>()
        };
        let row_groups = first_of(&mut rows.iter().map(|row| row.group));
        let column_nodes = first_of(&mut column_boxes.iter().map(|column| Some(column.node_id)));
        let column_groups = first_of(&mut column_boxes.iter().map(|column| column.group));
        let candidate =
            |node: NodeId, side: PhysicalSide, origin: Origin, at: usize| -> Option<Candidate> {
                let style = doc.nodes[node].style()?;
                let (width, style) = self::side(style, side);
                Some(Candidate {
                    edge: CollapsedEdge {
                        width,
                        style,
                        source: Some((node, side)),
                        order: (origin, at as u32),
                    },
                    origin,
                })
            };
        let column_box = |column: usize| column_boxes.get(column).filter(|_| column < columns);
        let mut list: Vec<Candidate> = Vec::new();

        let mut vertical_edge =
            |row: usize, line: usize, left: Option<usize>, right: Option<usize>| {
                list.clear();
                let mut add = |c: Option<Candidate>| list.extend(c);
                if let Some(cell) = left {
                    add(candidate(placed[cell].node, sides.end, Origin::Cell, cell));
                }
                if let Some(cell) = right {
                    add(candidate(
                        placed[cell].node,
                        sides.start,
                        Origin::Cell,
                        cell,
                    ));
                }
                let outer = match line {
                    0 => Some(sides.start),
                    l if l == columns => Some(sides.end),
                    _ => None,
                };
                if let Some(side) = outer {
                    add(candidate(rows[row].node_id, side, Origin::Row, row));
                    if let Some(group) = rows[row].group {
                        add(candidate(group, side, Origin::RowGroup, row_groups[row]));
                    }
                }
                let (before, after) = (line.checked_sub(1).and_then(column_box), column_box(line));
                if let Some(before) = before {
                    if after.is_none_or(|after| after.node_id != before.node_id) {
                        add(candidate(
                            before.node_id,
                            sides.end,
                            Origin::Column,
                            column_nodes[line - 1],
                        ));
                    }
                    if let Some(group) = before
                        .group
                        .filter(|g| after.is_none_or(|a| a.group != Some(*g)))
                    {
                        add(candidate(
                            group,
                            sides.end,
                            Origin::ColumnGroup,
                            column_groups[line - 1],
                        ));
                    }
                }
                if let Some(after) = after {
                    if before.is_none_or(|before| before.node_id != after.node_id) {
                        add(candidate(
                            after.node_id,
                            sides.start,
                            Origin::Column,
                            column_nodes[line],
                        ));
                    }
                    if let Some(group) = after
                        .group
                        .filter(|g| before.is_none_or(|b| b.group != Some(*g)))
                    {
                        add(candidate(
                            group,
                            sides.start,
                            Origin::ColumnGroup,
                            column_groups[line],
                        ));
                    }
                }
                if let Some(side) = outer {
                    add(candidate(table, side, Origin::Table, 0));
                }
                resolve(&list)
            };

        let mut halves: Vec<[f32; 4]> = vec![[0.0; 4]; placed.len()];
        let mut outer = [0.0f32; 4];
        let mut skipped = vec![false; placed.len()];

        let mut vertical: Vec<CollapsedRun> = Vec::new();
        let mut close = |line: usize, run: OpenRun, end: usize, halves: &mut Vec<[f32; 4]>| {
            let half = run.edge.width / 2.0;
            if let Some(left) = run.left {
                halves[left][1] = halves[left][1].max(half);
            }
            if let Some(right) = run.right {
                halves[right][0] = halves[right][0].max(half);
            }
            if line == 0 {
                outer[0] = outer[0].max(half);
            }
            if line == columns {
                outer[1] = outer[1].max(half);
            }
            vertical.push(CollapsedRun {
                line: line as u32,
                start: run.start as u32,
                end: end as u32,
                edge: run.edge,
            });
        };
        let mut active: BTreeMap<usize, usize> = BTreeMap::new();
        let mut open: HashMap<usize, OpenRun> = HashMap::default();
        let mut touched: Vec<usize> = Vec::new();
        let (mut next_start, mut next_end) = (0, 0);
        for row in 0..row_count {
            touched.clear();
            touched.extend([0, columns]);
            while let Some(&p) = by_end.get(next_end).filter(|&&p| placed[p].r1 == row) {
                if active.get(&placed[p].c0) == Some(&p) {
                    active.remove(&placed[p].c0);
                    touched.extend([placed[p].c0, placed[p].c1]);
                }
                next_end += 1;
            }
            while let Some(&p) = by_start.get(next_start).filter(|&&p| placed[p].r0 == row) {
                let Placed { c0, c1, .. } = placed[p];
                let overlaps = active
                    .range(..c1)
                    .next_back()
                    .is_some_and(|(_, &q)| placed[q].c1 > c0);
                if overlaps {
                    skipped[p] = true;
                } else {
                    active.insert(c0, p);
                    touched.extend([c0, c1]);
                }
                next_start += 1;
            }
            touched.sort_unstable();
            touched.dedup();
            for &line in &touched {
                let left = active
                    .range(..line)
                    .next_back()
                    .map(|(_, &p)| p)
                    .filter(|&p| placed[p].c1 == line);
                let right = active.get(&line).copied().filter(|_| line < columns);
                let is_outer = line == 0 || line == columns;
                let edge = (left.is_some() || right.is_some() || is_outer)
                    .then(|| vertical_edge(row, line, left, right));
                if let (Some(run), Some(edge)) = (open.get(&line), edge)
                    && run.edge == edge
                    && run.left == left
                    && run.right == right
                {
                    continue;
                }
                if let Some(run) = open.remove(&line) {
                    close(line, run, row, &mut halves);
                }
                if let Some(edge) = edge {
                    open.insert(
                        line,
                        OpenRun {
                            start: row,
                            edge,
                            left,
                            right,
                        },
                    );
                }
            }
        }
        for (line, run) in open.drain() {
            close(line, run, row_count, &mut halves);
        }
        vertical.sort_unstable_by_key(|run| (run.line, run.start));

        let mut horizontal: Vec<CollapsedRun> = Vec::new();
        let mut breaks: Vec<usize> = Vec::new();
        let (mut next_start, mut next_end) = (0, 0);
        for line in 0..=row_count {
            let first_above = next_end;
            while by_end.get(next_end).is_some_and(|&p| placed[p].r1 == line) {
                next_end += 1;
            }
            let first_below = next_start;
            while by_start
                .get(next_start)
                .is_some_and(|&p| placed[p].r0 == line)
            {
                next_start += 1;
            }
            let above: Vec<usize> = by_end[first_above..next_end]
                .iter()
                .copied()
                .filter(|&p| !skipped[p])
                .collect();
            let below: Vec<usize> = by_start[first_below..next_start]
                .iter()
                .copied()
                .filter(|&p| !skipped[p])
                .collect();
            let is_outer = line == 0 || line == row_count;
            breaks.clear();
            for &p in above.iter().chain(&below) {
                breaks.extend([placed[p].c0, placed[p].c1]);
            }
            if is_outer {
                breaks.extend([0, columns]);
                let boxes = column_boxes.len().min(columns);
                breaks.extend((1..boxes).filter(|&c| {
                    let (a, b) = (&column_boxes[c - 1], &column_boxes[c]);
                    a.node_id != b.node_id || a.group != b.group
                }));
                breaks.push(boxes);
            }
            breaks.sort_unstable();
            breaks.dedup();

            let (up, down) = (
                line.checked_sub(1).and_then(|r| rows.get(r)),
                rows.get(line),
            );
            let mut pending: Option<(CollapsedRun, Option<usize>, Option<usize>)> = None;
            let mut flush = |pending: &mut Option<(CollapsedRun, Option<usize>, Option<usize>)>,
                             halves: &mut Vec<[f32; 4]>| {
                let Some((run, over, under)) = pending.take() else {
                    return;
                };
                let half = run.edge.width / 2.0;
                if let Some(over) = over {
                    halves[over][3] = halves[over][3].max(half);
                }
                if let Some(under) = under {
                    halves[under][2] = halves[under][2].max(half);
                }
                if line == 0 {
                    outer[2] = outer[2].max(half);
                }
                if line == row_count {
                    outer[3] = outer[3].max(half);
                }
                horizontal.push(run);
            };
            let (mut a, mut b) = (0, 0);
            for window in breaks.windows(2) {
                let (from, to) = (window[0], window[1]);
                while above.get(a).is_some_and(|&p| placed[p].c1 <= from) {
                    a += 1;
                }
                while below.get(b).is_some_and(|&p| placed[p].c1 <= from) {
                    b += 1;
                }
                let over = above.get(a).copied().filter(|&p| placed[p].c0 <= from);
                let under = below.get(b).copied().filter(|&p| placed[p].c0 <= from);
                if over.is_none() && under.is_none() && !is_outer {
                    flush(&mut pending, &mut halves);
                    continue;
                }
                list.clear();
                let mut add = |c: Option<Candidate>| list.extend(c);
                if let Some(cell) = over {
                    add(candidate(
                        placed[cell].node,
                        sides.bottom,
                        Origin::Cell,
                        cell,
                    ));
                }
                if let Some(cell) = under {
                    add(candidate(placed[cell].node, sides.top, Origin::Cell, cell));
                }
                if let Some(up) = up {
                    add(candidate(up.node_id, sides.bottom, Origin::Row, line - 1));
                }
                if let Some(down) = down {
                    add(candidate(down.node_id, sides.top, Origin::Row, line));
                }
                if let Some(group) = up
                    .and_then(|up| up.group)
                    .filter(|g| down.is_none_or(|d| d.group != Some(*g)))
                {
                    add(candidate(
                        group,
                        sides.bottom,
                        Origin::RowGroup,
                        row_groups[line - 1],
                    ));
                }
                if let Some(group) = down
                    .and_then(|down| down.group)
                    .filter(|g| up.is_none_or(|u| u.group != Some(*g)))
                {
                    add(candidate(
                        group,
                        sides.top,
                        Origin::RowGroup,
                        row_groups[line],
                    ));
                }
                if is_outer {
                    let side = if line == 0 { sides.top } else { sides.bottom };
                    if let Some(column) = column_box(from) {
                        add(candidate(
                            column.node_id,
                            side,
                            Origin::Column,
                            column_nodes[from],
                        ));
                        if let Some(group) = column.group {
                            add(candidate(
                                group,
                                side,
                                Origin::ColumnGroup,
                                column_groups[from],
                            ));
                        }
                    }
                    add(candidate(table, side, Origin::Table, 0));
                }
                let edge = resolve(&list);
                if let Some((run, o, u)) = &mut pending
                    && run.end as usize == from
                    && run.edge == edge
                    && *o == over
                    && *u == under
                {
                    run.end = to as u32;
                    continue;
                }
                flush(&mut pending, &mut halves);
                pending = Some((
                    CollapsedRun {
                        line: line as u32,
                        start: from as u32,
                        end: to as u32,
                        edge,
                    },
                    over,
                    under,
                ));
            }
            flush(&mut pending, &mut halves);
        }

        let mut borders = Self {
            rows: row_count,
            columns,
            vertical,
            horizontal,
            cells: HashMap::with_capacity_and_hasher(placed.len(), Default::default()),
            table: taffy::Rect::zero(),
            rtl,
        };
        for (p, cell) in placed.iter().enumerate().filter(|(p, _)| !skipped[*p]) {
            let [start, end, top, bottom] = halves[p];
            let border = borders.logical(start, end, top, bottom);
            borders.cells.entry(cell.node).or_insert(border);
        }
        let [start, end, top, bottom] = outer;
        borders.table = borders.logical(start, end, top, bottom);
        borders
    }

    /// A border given by its grid sides, in Taffy's axes
    fn logical(&self, start: f32, end: f32, top: f32, bottom: f32) -> taffy::Rect<f32> {
        let (left, right) = if self.rtl { (end, start) } else { (start, end) };
        taffy::Rect {
            left,
            right,
            top,
            bottom,
        }
    }
}
