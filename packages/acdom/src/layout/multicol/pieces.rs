//! acrender: where the content of columns breaks (css-break-3): the boxes of the flow, laid out
//! in one long column first, are pushed down where one that cannot be broken would cross the end
//! of a column. Lengths are down that column, in CSS pixels. It has a stretch of [`ROW`] for each
//! row of columns, in which column `n` of height `h` holds what is from `n * h` to `(n + 1) * h`:
//! the rows of columns are the even ones, and in the odd ones between them are the boxes that
//! span all columns ([`Role::Spanner`]). See [`Shape`]. Where columns wrap (`column-height`,
//! css-multicol-2), those of a row are still one after the other here, and only seen in lines.

use crate::traits::node_id::NodeId;

/// How far apart rows are
const ROW: f64 = 17_179_869_184.0;

/// The height of a column that nothing ends: as much as a coordinate can tell apart
const ENDLESS: f64 = 16_777_216.0;

/// How many rows there are at most: what comes after them is not told from its neighbours
pub(super) const MOST_ROWS: usize = 1000;

/// About how many columns of a row are filled at most
const MOST_COLUMNS: usize = 10_000;

/// Lines of no more columns than these have as little room as is left for them
const FEW_COLUMNS: usize = 100;

/// The last column of a row that is told from the ones after it, whatever the content is
const LAST_COLUMN: usize = 1 << 20;

/// What rounding may put past the end of a column
const SLACK: f64 = 1.0 / 128.0;

/// `break-before` and `break-after`, of columns
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Break {
    #[default]
    Auto,
    Avoid,
    Forced,
}

/// How a box takes part in the flow around it
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Role {
    #[default]
    Flow,
    Float,
    /// Placed by its containing block: it moves nothing after it
    Positioned,
    /// It spans all columns: it is in a row of its own, and what is after it in the next
    Spanner,
}

#[derive(Debug, Default)]
pub(super) enum Inside {
    /// Not broken: an image, a scroller
    #[default]
    Whole,
    /// One under the other
    Stacked(Vec<Piece>),
    /// Side by side: the items of a line of a flex container
    Beside(Vec<Piece>),
    Lines(Lines),
}

#[derive(Debug, Default)]
pub(super) struct Lines {
    /// The top and the bottom of each, in the box
    pub at: Vec<(f64, f64)>,
    /// Where the baseline of each is, in the box
    pub baselines: Vec<f64>,
    pub orphans: usize,
    pub widows: usize,
    /// The floats among them
    pub floats: Vec<Piece>,
    /// How far each is pushed down
    pub pushed: Vec<f64>,
    /// How much is cut off each over it where it starts a column, and under it where it ends one
    /// (`text-box-trim`), if anything ever is
    pub trims: Vec<(f64, f64)>,
    /// How much is cut off each over it, where it is
    pub cut: Vec<f64>,
}

impl Lines {
    /// Where the line `index` is, with nothing that is cut off, in lines that are at `at`
    fn seen(&self, index: usize, at: f64) -> (f64, f64) {
        let (top, bottom) = self.at[index];
        let top = at + top + self.pushed[index] + self.cut[index];
        (top, (at + bottom + self.pushed[index]).max(top))
    }

    /// How much is cut off the line `index` at the end of a column
    fn end_trim(&self, index: usize) -> f64 {
        self.trims.get(index).map_or(0.0, |trim| trim.1)
    }

    /// Where the line `index` ends in the box when it ends a column
    fn end_of(&self, index: usize) -> f64 {
        self.at[index].1 - self.end_trim(index)
    }
}

/// What of a box is not broken, in columns high enough for all of it
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Chunks {
    /// Before the first place it can break at, and after the last
    first: f64,
    last: f64,
    /// The highest, but for those in the boxes in it and those after a box that spans all columns,
    /// which are in another row
    most: f64,
    whole: bool,
    /// Whether there is a box that spans all columns in it
    spanned: bool,
    /// The padding and border under the last, which columns can be too low for (see
    /// [`RowTrace::early`])
    edge: f64,
}

#[derive(Debug, Default)]
pub(super) struct Piece {
    pub node: Option<NodeId>,
    /// Its top in the box around it, and its height, as laid out in one column
    pub top: f64,
    pub height: f64,
    pub margin_top: f64,
    pub margin_bottom: f64,
    pub before: Break,
    pub after: Break,
    /// `break-inside: avoid`
    pub kept: bool,
    pub role: Role,
    /// Whether `clear` puts it below the floats before it
    pub clears: bool,
    /// How much its content can grow before it does: endless for a height of its own
    pub room: f64,
    /// How high it can be at most
    pub most: f64,
    /// Its padding and border above and below its content
    pub edges: (f64, f64),
    pub chunks: Chunks,
    pub inside: Inside,
    /// Its place is that of its content (an `auto` inset), not from the top of its containing block
    pub follows: bool,
    /// Boxes placed by it
    pub positioned: Vec<Piece>,
    /// Which of the boxes that span all columns it is
    pub spanner: Option<usize>,
    /// Where what is after it is laid out, which was put below the floats before it
    pub next: Option<f64>,
    /// Where it comes to be, and how much higher
    pub at: f64,
    pub grown: f64,
    /// How much of that is on the way past what spans all columns in it
    pub skipped: f64,
    /// Where it is, from top to bottom, in each of the rows it is in
    pub runs: Vec<(f64, f64)>,
    /// How far what cannot be broken in it reaches past the end of its column
    pub over: Vec<(Column, f64)>,
    /// How far down what is in it goes, as laid out in one column
    pub extent: f64,
    /// Whether it is of no height, with nothing of the flow before it
    pub starts_all: bool,
    /// Whether it is of no height where the column of the box before it ends, which it stays in
    pub at_end: bool,
    /// How high what is right under it is that is to be in its last column: the padding and border of
    /// the boxes it ends
    pub under: f64,
}

/// A column: the row it is in, and how many are before it there
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Column {
    pub row: usize,
    pub index: usize,
}

/// How high the columns of a row are, which may be seen in several lines
#[derive(Clone, Debug, PartialEq)]
struct RowShape {
    /// How many columns are in a line
    across: usize,
    /// The height of those of the first line, and of the others
    first: f64,
    then: f64,
    /// That of the line whose columns are to be as low as they can be, and which that is
    last: Option<(usize, f64)>,
}

impl RowShape {
    /// Columns that are all in one line
    fn of_height(height: f64) -> Self {
        Self {
            across: usize::MAX,
            first: height,
            then: height,
            last: None,
        }
    }

    /// Columns that are in lines of `across`
    fn lined(across: usize, first: f64, then: f64) -> Self {
        Self {
            across,
            first,
            then,
            last: None,
        }
    }

    fn height(&self, line: usize) -> f64 {
        match self.last {
            Some((last, height)) if last == line => height,
            _ if line == 0 => self.first,
            _ => self.then,
        }
    }

    /// How far down the row its line `line` starts
    fn start(&self, line: usize) -> f64 {
        let across = self.across as f64;
        let Some(others) = line.checked_sub(1) else {
            return 0.0;
        };
        let start = self.height(0) + others as f64 * self.then;
        across
            * match self.last {
                Some((last, height)) if (1..line).contains(&last) => start - self.then + height,
                _ => start,
            }
    }

    /// The column that is `down` the row
    fn column(&self, down: f64) -> usize {
        let across = self.across as f64;
        let line_from = |line: usize| {
            let further = (down - self.start(line)) / (across * self.then);
            line + further.floor().clamp(0.0, LAST_COLUMN as f64) as usize
        };
        let line = match down < self.start(1) {
            true => 0,
            false => match (line_from(1), self.last) {
                (line, Some((last, _))) if last > 0 && line >= last => {
                    match down < self.start(last + 1) {
                        true => last,
                        false => line_from(last + 1),
                    }
                }
                (line, _) => line,
            },
        };
        let index = ((down - self.start(line)) / self.height(line)).floor();
        let index = index.clamp(0.0, LAST_COLUMN as f64) as usize;
        let index = index.min(self.across - 1);
        line.saturating_mul(self.across)
            .saturating_add(index)
            .min(LAST_COLUMN)
    }
}

/// How high the columns of each row are
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shape {
    rows: Vec<RowShape>,
}

impl Shape {
    const ENDLESS: RowShape = RowShape {
        across: usize::MAX,
        first: ENDLESS,
        then: ENDLESS,
        last: None,
    };

    fn row(&self, row: usize) -> &RowShape {
        self.rows.get(row).unwrap_or(&Self::ENDLESS)
    }

    fn height(&self, column: Column) -> f64 {
        self.row(column.row).height(self.line(column).0)
    }

    fn set(&mut self, row: usize, shape: RowShape) {
        if self.rows.len() <= row {
            self.rows.resize(row + 1, Self::ENDLESS);
        }
        self.rows[row] = shape;
    }

    /// The line of its row that `column` is in, and which of those there it is
    pub fn line(&self, column: Column) -> (usize, usize) {
        let across = self.row(column.row).across;
        (column.index / across, column.index % across)
    }

    /// Whether how high its columns are is still to be found out for the line `y` is in
    fn is_balanced(&self, y: f64) -> bool {
        let column = self.of(y);
        let last = self.row(column.row).last;
        last.is_none_or(|(last, _)| last == self.line(column).0)
    }

    /// The column that `y` is in
    pub fn of(&self, y: f64) -> Column {
        let row = ((y + SLACK) / ROW).floor().clamp(0.0, MOST_ROWS as f64);
        Column {
            row: row as usize,
            index: self.row(row as usize).column(y - row * ROW + SLACK),
        }
    }

    /// The column that a box from `top` to `end` ends in
    pub fn last(&self, top: f64, end: f64) -> Column {
        let row = (((end - SLACK) / ROW).ceil() - 1.0).clamp(0.0, MOST_ROWS as f64);
        let last = Column {
            row: row as usize,
            index: self.row(row as usize).column(end - row * ROW - SLACK),
        };
        last.max(self.of(top))
    }

    pub fn start(&self, column: Column) -> f64 {
        let (line, index) = self.line(column);
        let row = self.row(column.row);
        column.row as f64 * ROW + row.start(line) + index as f64 * row.height(line)
    }

    pub fn end(&self, column: Column) -> f64 {
        self.start(column) + self.height(column)
    }

    fn start_of(&self, y: f64) -> f64 {
        self.start(self.of(y))
    }

    fn end_of(&self, y: f64) -> f64 {
        self.end(self.of(y))
    }
}

/// The stretches of a box that are not broken, one after the other
struct Runs {
    first: Option<f64>,
    most: f64,
    run: f64,
    /// [`Chunks::edge`] of what the run ends with
    edge: f64,
    /// `most` before the first box that spans all columns
    before_spanner: Option<f64>,
}

impl Runs {
    fn after(edge: f64) -> Self {
        Self {
            first: None,
            most: 0.0,
            run: edge,
            edge: 0.0,
            before_spanner: None,
        }
    }

    fn end(&mut self) {
        self.first.get_or_insert(self.run);
        self.most = self.most.max(self.run);
        self.run = 0.0;
        self.edge = 0.0;
    }

    fn add(&mut self, chunks: &Chunks) {
        self.run += std::mem::take(&mut self.edge) + chunks.first;
        if !chunks.whole {
            self.end();
            if chunks.spanned {
                self.before_spanner.get_or_insert(self.most);
            }
            self.run = chunks.last;
        }
        self.edge = chunks.edge;
    }

    /// The chunks of all there is, over the padding and border `below` it
    fn all_over(mut self, below: f64) -> Chunks {
        let whole = self.first.is_none();
        let (last, edge) = (self.run, self.edge + below);
        self.end();
        Chunks {
            first: self.first.unwrap_or(last),
            last,
            most: self.before_spanner.unwrap_or(self.most),
            whole,
            spanned: self.before_spanner.is_some(),
            edge,
        }
    }
}

/// Where the row `row` starts
fn start_of_row(row: usize) -> f64 {
    row as f64 * ROW
}

/// What a walk down the columns met in a row of them
#[derive(Clone, Debug)]
pub(super) struct RowTrace {
    /// How far each column is filled
    pub ends: Vec<f64>,
    /// The least a column would have to be higher for one more thing to fit in one
    shortage: f64,
    /// The highest thing that is not broken
    tallest: f64,
    /// The columns that end with a forced break
    forced: Vec<usize>,
    /// Whether a column ends where there is no place to break at: before the first box, or over the
    /// padding and border at the end of a box
    early: bool,
}

impl Default for RowTrace {
    fn default() -> Self {
        Self {
            ends: Vec::new(),
            shortage: f64::INFINITY,
            tallest: 0.0,
            forced: Vec::new(),
            early: false,
        }
    }
}

impl RowTrace {
    /// How far down the row is filled
    pub fn filled(&self) -> f64 {
        self.ends.iter().copied().fold(0.0, f64::max)
    }

    /// How high the row is whose columns are `height`: as high as those are where they are filled
    /// alike, also where a margin at the end of one is cut off
    fn height(&self, height: f64) -> f64 {
        match self.filled() {
            filled if filled > 0.0 && height < ENDLESS => filled.max(height),
            filled => filled,
        }
    }
}

/// What a walk down columns met
#[derive(Debug, Default)]
pub(super) struct Trace {
    pub rows: Vec<RowTrace>,
}

/// The box around what does not fit is to be moved, not a part of it
struct MovesWhole;

impl Trace {
    fn row(&mut self, shape: &Shape, y: f64) -> &mut RowTrace {
        let row = shape.of(y).row;
        if self.rows.len() <= row {
            self.rows.resize(row + 1, RowTrace::default());
        }
        &mut self.rows[row]
    }

    fn short(&mut self, shape: &Shape, y: f64, by: f64) {
        if shape.is_balanced(y) {
            let row = self.row(shape, y);
            row.shortage = row.shortage.min(by);
        }
    }

    fn meets(&mut self, shape: &Shape, y: f64, height: f64) {
        if shape.is_balanced(y) {
            let row = self.row(shape, y);
            row.tallest = row.tallest.max(height);
        }
    }

    /// Meets `piece`, the first of a row, at `to`: columns that are to be as high as each other are
    /// high enough for it to start in the first
    fn opens(&mut self, shape: &Shape, piece: &Piece, to: f64) {
        let column = shape.of(to);
        let end = shape.end(Column { index: 0, ..column });
        let of_nothing = piece.height <= 0.0;
        let chunk = piece.first_chunk(shape, to);
        let short = match column.index {
            0 => to + chunk - end,
            _ if of_nothing => to - end,
            _ if chunk > SLACK => chunk,
            _ => piece.height,
        };
        if of_nothing && to <= end + SLACK {
            let ends = &mut self.row(shape, to - SLACK).ends;
            ends.resize(ends.len().max(1), 0.0);
            let start = shape.start(Column { index: 0, ..column });
            ends[0] = ends[0].max((to - start).min(ENDLESS));
        } else if short > SLACK && shape.is_balanced(to - SLACK) {
            self.short(shape, to - SLACK, short);
            self.row(shape, to).early = true;
        }
    }

    fn fill(&mut self, shape: &Shape, top: f64, end: f64) {
        let (first, last) = (shape.of(top), shape.last(top, end));
        let height = shape.height(last);
        let ends = &mut self.row(shape, shape.start(last)).ends;
        // (a box of no height at the start of a column does not make one)
        if end <= top && last.index >= ends.len() {
            return;
        }
        if ends.len() <= last.index {
            ends.resize(last.index + 1, 0.0);
        }
        if height < ENDLESS && first.row == last.row {
            let row = first.row;
            for (index, end) in ends[..last.index].iter_mut().enumerate().skip(first.index) {
                *end = shape.height(Column { row, index });
            }
        }
        let reach = end - shape.start(last);
        // (what goes on after a column without an end does not fill it)
        if reach >= ENDLESS - SLACK {
            return;
        }
        ends[last.index] = ends[last.index].max(reach.min(height));
    }

    fn fill_with(&mut self, piece: &Piece, shape: &Shape, root: bool) {
        if !root {
            for (top, end) in &piece.runs {
                self.fill(shape, *top, *end);
            }
        }
        match &piece.inside {
            Inside::Whole => {}
            Inside::Stacked(pieces) | Inside::Beside(pieces) => {
                for piece in pieces {
                    crate::with_stack(|| self.fill_with(piece, shape, false));
                }
            }
            Inside::Lines(lines) => {
                for index in 0..lines.at.len() {
                    let (top, bottom) = lines.seen(index, piece.at);
                    let ends = index + 1 < lines.at.len()
                        && shape.of(top) < shape.of(lines.seen(index + 1, piece.at).0);
                    let trim = if ends { lines.end_trim(index) } else { 0.0 };
                    self.fill(shape, top, (bottom - trim).max(top));
                }
                for float in &lines.floats {
                    crate::with_stack(|| self.fill_with(float, shape, false));
                }
            }
        }
        for piece in &piece.positioned {
            crate::with_stack(|| self.fill_with(piece, shape, false));
        }
    }
}

/// Goes down columns of `shape` with the content `pieces` are of
pub(super) fn flow(root: &mut Piece, shape: &Shape, before: &Before<'_>) -> Trace {
    let mut trace = Trace::default();
    let mut walk = Walk {
        shape,
        before,
        trace: &mut trace,
    };
    if walk.place(root, 0.0, false).is_err() {
        let _ = walk.place(root, 0.0, true);
    }
    trace.fill_with(root, shape, true);
    // The margin after all of a row ends with its last column
    for (_, end) in &root.runs {
        let Some(row) = trace.rows.get_mut(shape.of(*end - SLACK).row) else {
            continue;
        };
        if let Some(index) = row.ends.len().checked_sub(1) {
            let row_index = shape.of(*end - SLACK).row;
            let column = Column {
                row: row_index,
                index,
            };
            let reach = (end - shape.start(column)).min(shape.height(column));
            if reach < ENDLESS - SLACK {
                row.ends[index] = row.ends[index].max(reach);
            }
        }
    }
    trace
}

/// How a row of columns is filled
pub(super) struct Wanted {
    /// How many columns there are to be in a row
    pub count: usize,
    /// How high all rows can be together
    pub limit: Option<f64>,
    /// Whether the columns of the last row are filled one after the other
    pub in_order: bool,
    pub grid: Option<Grid>,
}

/// Lines of columns at places of their own, whatever is in them
#[derive(Clone, Copy, Debug)]
pub(super) struct Grid {
    pub height: f64,
    pub gap: f64,
    /// Whether there are more of them than one
    pub wraps: bool,
}

/// Where the lines of a row are
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Lined {
    /// The top of the first line
    pub top: f64,
    /// The top of the line of the grid that is in, and how far apart those are
    pub from: f64,
    pub apart: f64,
}

impl Lined {
    pub fn top_of(&self, line: usize) -> f64 {
        match line {
            0 => self.top,
            _ => self.from + line as f64 * self.apart,
        }
    }
}

/// What there is from one place down a container with columns to another
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Band {
    pub top: f32,
    pub end: f32,
    pub kind: BandKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BandKind {
    /// So many columns beside each other
    Columns(usize),
    /// What spans all of them
    Spanner,
    /// A gap between two lines of columns
    Gap,
}

/// The columns, how they are filled and where the rows of them are
pub(super) struct Filled {
    pub shape: Shape,
    pub trace: Trace,
    pub rows: Vec<Lined>,
    /// Those rows and what is between their lines, down from the first
    pub bands: Vec<Band>,
    /// How far down what is in them goes, and how high they are together
    pub used: f64,
    pub height: f64,
}

/// Puts the content in columns: how high they are, and how they are filled
pub(super) fn fill_columns(root: &mut Piece, wanted: &Wanted, before: &Before<'_>) -> Filled {
    if let Some(grid) = &wanted.grid {
        return fill_lines(root, wanted, grid, before);
    }
    let (shape, trace) = fill_rows(root, wanted, before);
    let mut height = 0.0;
    let mut bands = Vec::new();
    let count = trace.rows.len();
    let rows = trace.rows.iter().enumerate().map(|(row, met)| {
        let top = height;
        let is_alike = row % 2 == 0 && !(wanted.in_order && row + 1 == count);
        height += match is_alike {
            true => met.height(shape.row(row).first),
            false => met.filled(),
        };
        if met.filled() > 0.0 {
            bands.push(Band {
                top: top as f32,
                end: height as f32,
                kind: match row % 2 == 1 {
                    true => BandKind::Spanner,
                    false => BandKind::Columns(met.ends.len()),
                },
            });
        }
        Lined {
            top,
            ..Lined::default()
        }
    });
    let rows = rows.collect();
    Filled {
        shape,
        trace,
        rows,
        bands,
        used: height,
        height,
    }
}

fn fill_rows(root: &mut Piece, wanted: &Wanted, before: &Before<'_>) -> (Shape, Trace) {
    /// How often the columns are tried again, each time high enough for one thing more
    const MOST: usize = 500;
    let endless = flow(root, &Shape::default(), before);
    let rows = endless.rows.len();
    // (columns as low as nothing would never end)
    let least = (root.extent / MOST_COLUMNS as f64).clamp(1.0, ENDLESS);
    let limit = wanted.limit.unwrap_or(ENDLESS).clamp(least, ENDLESS);
    let mut shape = Shape::default();
    let in_order = |row: usize| wanted.in_order && row + 1 == rows;
    let columns_in = |row: usize| wanted.count.max(endless.rows[row].ends.len());
    for row in (0..rows).step_by(2) {
        let height = match in_order(row) {
            true => limit,
            false => least_height(&endless.rows[row], columns_in(row)).max(least),
        };
        shape.set(row, RowShape::of_height(height.min(limit)));
    }
    let mut trace = flow(root, &shape, before);
    for _ in 0..MOST {
        let mut changed = false;
        let mut used = 0.0;
        for (row, met) in trace.rows.iter().enumerate().take(rows) {
            if row % 2 == 0 {
                let height = shape.row(row).first;
                let room = (limit - used).max(least);
                let short = met.early || met.ends.len() > columns_in(row);
                let short = short && met.shortage.is_finite();
                let better = match in_order(row) {
                    true => room,
                    false if short => (height + met.shortage.max(1.0 / 64.0)).min(room),
                    false => height.min(room),
                };
                if (better - height).abs() > 0.0 {
                    shape.set(row, RowShape::of_height(better));
                    changed = true;
                }
            }
            used += match row % 2 == 0 && !in_order(row) {
                true => met.height(shape.row(row).first),
                false => met.filled(),
            };
        }
        if !changed {
            break;
        }
        trace = flow(root, &shape, before);
    }
    (shape, trace)
}

/// Puts the content in the columns of a `grid`, whose lines are as high as they are asked to be and only
/// use less of that, as low as they can be, before a box that spans all columns and at the end. That box
/// is in the room left in a line, or crosses from the start of one what it needs of the next
fn fill_lines(root: &mut Piece, wanted: &Wanted, grid: &Grid, before: &Before<'_>) -> Filled {
    /// How often the columns are tried again, each time high enough for one thing more
    const MOST: usize = 500;
    let endless = flow(root, &Shape::default(), before);
    let count = endless.rows.len();
    // (columns as low as nothing would never end)
    let least = (root.extent / MOST_COLUMNS as f64).clamp(1.0, ENDLESS);
    // (columns that are filled one after the other do not mind the end of the container)
    let limit = wanted.limit.filter(|_| !wanted.in_order);
    let whole = (limit.unwrap_or(ENDLESS))
        .min(grid.height)
        .clamp(least, ENDLESS);
    // (the room left in a line can be next to nothing, which many columns would take a lot of)
    let lowest = match grid.wraps && wanted.count <= FEW_COLUMNS {
        true => SLACK,
        false => least,
    };
    let apart = (grid.height + grid.gap).max(1.0);
    let from_of = |at: f64| ((at + SLACK) / apart).floor() * apart;
    // Where the columns are that go on `at`, and how high
    let room_at = |at: f64| {
        let from = from_of(at);
        let below = at - from;
        let (top, from, height) = match below + SLACK < grid.height {
            _ if below <= SLACK => (at, from, whole),
            true => (at, from, (grid.height - below).min(whole).max(lowest)),
            false if grid.wraps => (from + apart, from + apart, whole),
            false => (at, from, least),
        };
        (Lined { top, from, apart }, height)
    };
    let mut shape = Shape::default();
    let mut trace = endless;
    let mut rows = Vec::with_capacity(count);
    let mut bands = Bands::default();
    let mut at = 0.0;
    for row in 0..count {
        if trace.rows.get(row).is_none_or(|met| met.filled() <= 0.0) {
            rows.push(Lined {
                top: at,
                from: from_of(at),
                apart,
            });
            continue;
        }
        let (mut place, mut height) = room_at(at);
        let spans = row % 2 == 1;
        let mut over = 0.0;
        if spans {
            let first = root
                .spanner(row / 2)
                .map_or(0.0, |group| match &group.inside {
                    Inside::Stacked(pieces) => pieces.first().map_or(0.0, |p| p.top + p.height),
                    _ => group.height,
                });
            if grid.wraps && at > place.from + SLACK && first > height + SLACK {
                (place, height) = room_at(place.from + apart);
            }
            if grid.wraps {
                let across = 1;
                shape.set(row, RowShape::lined(across, height, whole));
                trace = flow(root, &shape, before);
            }
            let past = root.spanner(row / 2).and_then(|group| group.over.last());
            let last = trace.rows.get(row).map_or(0, |met| met.ends.len());
            over = past.map_or(0.0, |(column, over)| match column.index + 1 == last {
                true => *over,
                false => 0.0,
            });
        } else {
            let across = if grid.wraps { wanted.count } else { usize::MAX };
            shape.set(row, RowShape::lined(across, height, whole));
            trace = flow(root, &shape, before);
            let columns = trace.rows.get(row).map_or(0, |met| met.ends.len());
            let line = columns.saturating_sub(1) / across;
            let in_order = wanted.in_order && row + 1 == count;
            let most = if line == 0 { height } else { whole };
            if !in_order && columns <= (line + 1).saturating_mul(wanted.count) {
                let in_line = line * wanted.count;
                let least_there = trace.rows.get(row).map_or(least, |met| {
                    let mut runs = vec![0.0];
                    for (index, end) in met.ends.iter().enumerate().skip(in_line) {
                        if let Some(run) = runs.last_mut() {
                            *run += end;
                        }
                        if met.forced.contains(&index) {
                            runs.push(0.0);
                        }
                    }
                    let runs = RowTrace {
                        ends: runs,
                        ..RowTrace::default()
                    };
                    least_height(&runs, wanted.count).max(least)
                });
                let mut low = least_there.min(most);
                for _ in 0..MOST {
                    let last = Some((line, low));
                    let lined = RowShape::lined(across, height, whole);
                    shape.set(row, RowShape { last, ..lined });
                    trace = flow(root, &shape, before);
                    let Some(met) = trace.rows.get(row) else {
                        break;
                    };
                    let is_short = met.early || met.ends.len() > (line + 1) * wanted.count;
                    let more = match is_short && met.shortage.is_finite() {
                        true => met.shortage.max(1.0 / 64.0),
                        false => 0.0,
                    };
                    let better = (low + more).max(met.tallest).min(most);
                    if better <= low {
                        break;
                    }
                    low = better;
                }
            }
        }
        if let Some(met) = trace.rows.get(row) {
            let across = shape.row(row).across;
            let line = met.ends.len().saturating_sub(1) / across;
            let ends = met.ends.iter().skip(line * across);
            at = place.top_of(line) + ends.copied().fold(0.0, f64::max) + over;
            match spans {
                true => bands.push(place.top, at, BandKind::Spanner),
                false => {
                    for line in 0..=line {
                        let (top, before) = (place.top_of(line), line * across);
                        let columns = (met.ends.len() - before).min(across);
                        let end = from_of(top) + grid.height;
                        bands.push(top, end.max(top), BandKind::Columns(columns));
                    }
                }
            }
        }
        rows.push(place);
    }
    // (a line is as high as it is, however little is in it)
    let height = match at > 0.0 {
        true => from_of(at - 2.0 * SLACK) + grid.height,
        false => 0.0,
    };
    Filled {
        shape,
        trace,
        rows,
        bands: bands.0,
        used: at,
        height,
    }
}

/// The bands of columns in lines, down from the first
#[derive(Default)]
struct Bands(Vec<Band>);

impl Bands {
    /// Adds what is from `top` to `end`, after the gap to it there may be
    fn push(&mut self, top: f64, end: f64, kind: BandKind) {
        let (mut top, end) = (top as f32, end as f32);
        let slack = SLACK as f32;
        if let Some(last) = self.0.last_mut() {
            // (columns go on down to what spans them, in the line both are in)
            last.end = last.end.min(top);
            let is_apart = last.end + slack < top;
            match (last.kind, kind) {
                // Lines with nothing between them are as one
                (BandKind::Columns(before), BandKind::Columns(count)) if !is_apart => {
                    last.end = end;
                    last.kind = BandKind::Columns(before.max(count));
                    return;
                }
                // (a gap that what spans the columns takes some of is none)
                (BandKind::Spanner, _) => top = last.end,
                (BandKind::Columns(_), _) if is_apart => {
                    let gap = (last.end, top);
                    self.0.push(Band {
                        top: gap.0,
                        end: gap.1,
                        kind: BandKind::Gap,
                    });
                }
                _ => {}
            }
        }
        self.0.push(Band { top, end, kind });
    }
}

/// Whether the content of the first box comes before the second, which is placed among it
pub(super) type Before<'a> = dyn Fn(NodeId, NodeId) -> bool + 'a;

struct Walk<'a> {
    shape: &'a Shape,
    before: &'a Before<'a>,
    trace: &'a mut Trace,
}

impl Walk<'_> {
    fn start_of(&self, y: f64) -> f64 {
        self.shape.start_of(y)
    }

    fn end_of(&self, y: f64) -> f64 {
        self.shape.end_of(y)
    }

    fn start_of_row(&self, y: f64) -> f64 {
        start_of_row(self.shape.of(y).row)
    }

    /// Where the column after `column` starts, or `column` itself if it is the last there can be
    fn next(&self, column: Column) -> f64 {
        let next = self.shape.end(column);
        match self.shape.of(next).row == column.row {
            true => next,
            false => self.shape.start(column),
        }
    }

    /// Places `piece` at `at`, and what is in it; how much higher that makes it
    fn place(&mut self, piece: &mut Piece, at: f64, desperate: bool) -> Result<f64, MovesWhole> {
        piece.at = at;
        piece.grown = 0.0;
        self.trace.meets(self.shape, at, piece.chunks.most);
        if piece.role == Role::Float && matches!(piece.inside, Inside::Whole) {
            let margins = piece.margin_top.max(0.0) + piece.margin_bottom.max(0.0);
            self.trace.meets(self.shape, at, piece.height + margins);
        }
        let (_, below) = piece.edges;
        // (what a height of its own leaves under the content can be broken in)
        let under = match piece.room > 0.0 {
            true => 0.0,
            false => piece.under + below,
        };
        let grown = match &mut piece.inside {
            Inside::Whole => {
                let end = self.end_of(at);
                (end - at - piece.height).min(0.0)
            }
            Inside::Stacked(pieces) => crate::with_stack(|| {
                self.stack(pieces, at, piece.height - below, under, desperate)
            })?,
            Inside::Beside(pieces) => self.beside(pieces, at, piece.height, desperate)?,
            Inside::Lines(lines) => self.lines(lines, at, under, desperate)?,
        };
        piece.skipped = match &piece.inside {
            Inside::Stacked(pieces) => pieces.iter().map(|piece| piece.skipped).sum(),
            _ => 0.0,
        };
        let mut grown = grown - piece.skipped;
        if piece.room <= 0.0 && !matches!(piece.inside, Inside::Whole) {
            let to = at + piece.height + piece.skipped + grown - below;
            let content = (to - piece.margin_inside() - 2.0 * SLACK).max(at);
            grown += self.edge_below(content, to, below);
        }
        piece.over = self.reaches_over(piece);
        piece.grown = piece.skipped
            + match piece.inside {
                Inside::Whole => grown,
                _ if grown > 0.0 => {
                    let more = piece.most_growth();
                    (grown - piece.room).min(more).max(0.0)
                }
                // (as much of its own height as is beside what reaches past the end of a column)
                _ if piece.room > 0.0 => self.end_in_own_height(piece),
                _ => grown.max(-piece.height),
            };
        piece.runs = piece.runs_in_rows();
        let mut positioned = std::mem::take(&mut piece.positioned);
        for child in &mut positioned {
            let to = match child.follows {
                true => {
                    let child_node = child.node;
                    let before = |node| child_node.is_none_or(|child| (self.before)(node, child));
                    piece.moved(child.top, &before)
                }
                false => at + child.top,
            };
            let over = to + child.first_chunk(self.shape, to) - self.end_of(to);
            let to = match over > SLACK && to > self.start_of(to) + SLACK {
                true => {
                    self.trace.short(self.shape, to, over);
                    self.end_of(to)
                }
                false => to,
            };
            let _ = self.place(child, to, true);
        }
        piece.positioned = positioned;
        Ok(piece.grown)
    }

    /// How far down the padding and border `below` a box go, which are at `to` and in one column:
    /// that of the content they are under, which ends at `content`, or the next
    fn edge_below(&mut self, content: f64, to: f64, below: f64) -> f64 {
        let end = self.end_of(content);
        let over = to + below - end;
        if below <= SLACK || over <= SLACK {
            return 0.0;
        }
        self.trace.short(self.shape, to, over);
        self.trace.row(self.shape, to).early = true;
        match below > self.shape.height(self.shape.of(to)) {
            true => 0.0,
            false => end - to,
        }
    }

    /// How far what cannot be broken in `piece` reaches past the ends of columns
    fn reaches_over(&self, piece: &Piece) -> Vec<(Column, f64)> {
        let mut all: Vec<(Column, f64)> = Vec::new();
        let mut add = |column: Column, over: f64| match all.binary_search_by_key(&column, |o| o.0) {
            Ok(index) => all[index].1 = all[index].1.max(over),
            Err(index) => all.insert(index, (column, over)),
        };
        match &piece.inside {
            Inside::Whole => {
                let over = piece.at + piece.height - self.end_of(piece.at);
                if over > SLACK {
                    add(self.shape.of(piece.at), over);
                }
            }
            Inside::Stacked(pieces) | Inside::Beside(pieces) => {
                for (column, over) in pieces.iter().flat_map(|piece| &piece.over) {
                    add(*column, *over);
                }
            }
            Inside::Lines(lines) => {
                for index in 0..lines.at.len() {
                    let (to, bottom) = lines.seen(index, piece.at);
                    let over = bottom - lines.end_trim(index) - self.end_of(to);
                    if over > SLACK {
                        add(self.shape.of(to), over);
                    }
                }
                for (column, over) in lines.floats.iter().flat_map(|float| &float.over) {
                    add(*column, *over);
                }
            }
        }
        all
    }

    /// How much less of the columns `piece`, of a height of its own, takes up for what reaches
    /// past the ends of columns in it, negative; leaves in `Piece::over` how far it does itself
    fn end_in_own_height(&self, piece: &mut Piece) -> f64 {
        let end = piece.at + piece.height + piece.skipped;
        let mut less = 0.0;
        for (column, over) in &mut piece.over {
            *over = over.min(end - less - self.shape.end(*column)).max(0.0);
            less += *over;
        }
        piece.over.retain(|(_, over)| *over > 0.0);
        -less
    }

    /// Places `pieces` one under the other in a box at `at`, whose content ends at `bottom` in it, and
    /// has `under` right under that
    fn stack(
        &mut self,
        pieces: &mut [Piece],
        at: f64,
        bottom: f64,
        under: f64,
        desperate: bool,
    ) -> Result<f64, MovesWhole> {
        let last = pieces.iter().rposition(Piece::in_flow);
        for (index, piece) in pieces.iter_mut().enumerate() {
            piece.under = match under > 0.0 && last == Some(index) {
                true => under + (bottom - piece.top - piece.height).max(0.0),
                false => 0.0,
            };
        }
        let mut pushed = vec![0.0; pieces.len() + 1];
        // Where the flow before each piece ends, and the floats before it
        let mut ends = vec![(at, at); pieces.len() + 1];
        let mut moved_before = None;
        // The last piece gone back to, to break before it: what does not fit after it in the next
        // column either is not worth that again, or the walk would go back for ever
        let mut gone_back = None;
        let mut index = 0;
        while index < pieces.len() {
            let (end, floats) = ends[index];
            let previous = pieces[..index].iter().rfind(|p| p.in_flow());
            let after = previous.map_or(Break::Auto, |previous| previous.after);
            let spanned = previous.is_some_and(|previous| previous.role == Role::Spanner);
            let previous_at = previous.map(Piece::last_run_at);
            let margin = previous.map_or(0.0, |previous| previous.margin_bottom);
            let piece = &mut pieces[index];
            if piece.role == Role::Spanner {
                let from = (at + piece.top + pushed[index]).max(end) + margin;
                let row = self.shape.of(from).row + 1;
                let to = start_of_row(row);
                let _ = self.place(piece, to, true);
                let on = start_of_row(row + 1);
                piece.skipped = on - from;
                pushed[index + 1] = match piece.next {
                    Some(next) => on - at - next,
                    None => pushed[index] + (on - from),
                };
                ends[index + 1] = (on, floats);
                moved_before = None;
                index += 1;
                continue;
            }
            let in_flow = piece.role == Role::Flow;
            let mut to = at + piece.top + pushed[index];
            let below_floats = piece.clears && floats > at.max(to - SLACK);
            if below_floats {
                to = to.max(floats);
            }
            piece.at_end = in_flow
                && piece.height <= 0.0
                && previous_at.is_some_and(|previous| {
                    let column_end = self.shape.end(self.shape.last(previous, end));
                    (to - column_end).abs() <= SLACK
                });
            let forced =
                in_flow && previous_at.is_some() && after.max(piece.before) == Break::Forced;
            if spanned && in_flow {
                to = end + piece.margin_top;
            } else if forced || moved_before == Some(index) {
                let from = self.shape.last(previous_at.unwrap_or(at), end);
                to = self.next(from);
                if forced {
                    self.trace.row(self.shape, end).forced.push(from.index);
                    to += piece.margin_top;
                }
            } else {
                // (what floats keep it from, which is more than its margins)
                let clearance = piece.clears && to - end > margin + piece.margin_top + SLACK;
                if let Some(previous) = previous_at.filter(|_| in_flow && !clearance) {
                    // A margin that a column ends in ends with it
                    let next = self.shape.end(self.shape.last(previous, end));
                    if to > next && end <= next + SLACK {
                        to = next;
                    }
                }
                let mut chunk = piece.first_chunk(self.shape, to);
                if chunk >= piece.height - SLACK {
                    chunk += piece.under;
                }
                let starts = to <= self.start_of(to) + SLACK;
                // It starts a column where the one before it ends the last, or does not fit there
                let first = starts
                    && previous_at
                        .is_some_and(|previous| self.shape.last(previous, end) < self.shape.of(to));
                let over = match first {
                    true => chunk,
                    false => to + chunk - self.end_of(to),
                };
                if first && in_flow || over > SLACK && !starts {
                    if over > SLACK {
                        self.trace.short(self.shape, to - SLACK, over);
                    }
                    let next = if first { to } else { self.end_of(to) };
                    match self.break_before(pieces, index, at, desperate) {
                        Some(earlier) if earlier < index && Some(earlier) > gone_back => {
                            (moved_before, gone_back) = (Some(earlier), Some(earlier));
                            index = earlier;
                            continue;
                        }
                        Some(_) => to = next,
                        None => return Err(MovesWhole),
                    }
                }
            }
            let piece = &mut pieces[index];
            let opens = spanned || previous_at.is_none() && at <= self.start_of_row(at) + SLACK;
            if in_flow && opens && !below_floats {
                self.trace.opens(self.shape, piece, to);
            }
            let grown = match self.place(piece, to, false) {
                Ok(grown) => grown,
                Err(MovesWhole) => {
                    let first = to <= self.start_of(to) + SLACK;
                    let next = self.end_of(to);
                    match (!first)
                        .then(|| self.break_before(pieces, index, at, desperate))
                        .flatten()
                    {
                        Some(earlier) if earlier < index && Some(earlier) > gone_back => {
                            (moved_before, gone_back) = (Some(earlier), Some(earlier));
                            index = earlier;
                            continue;
                        }
                        Some(_) => to = next,
                        None if !first && !desperate => return Err(MovesWhole),
                        None => {}
                    }
                    let piece = &mut pieces[index];
                    self.place(piece, to, true).unwrap_or(0.0)
                }
            };
            let piece = &pieces[index];
            let before = to - at - piece.top;
            let bottom = to + piece.height + grown;
            (pushed[index + 1], ends[index + 1]) = match in_flow {
                true => (before + grown, (bottom, floats)),
                false => (before, (end, floats.max(bottom))),
            };
            if moved_before == Some(index) {
                moved_before = None;
            }
            index += 1;
        }
        Ok(pushed[pieces.len()])
    }

    /// The piece to break before instead of before `pieces[index]`, where a break is not to be
    /// avoided; none when it is best before the box they are in
    fn break_before(
        &self,
        pieces: &[Piece],
        index: usize,
        at: f64,
        desperate: bool,
    ) -> Option<usize> {
        let mut candidate = index;
        while let Some(previous) = pieces[..candidate].iter().rposition(Piece::in_flow) {
            if pieces[previous].role == Role::Spanner {
                return Some(index);
            }
            let avoided = pieces[candidate].role == Role::Flow
                && Break::Avoid == pieces[previous].after.max(pieces[candidate].before);
            if !avoided {
                return Some(candidate);
            }
            candidate = previous;
            let to = pieces[candidate].at;
            if to <= self.start_of(to) + SLACK {
                return Some(index);
            }
        }
        let starts_column = at <= self.start_of(at) + SLACK;
        (candidate == index || desperate || starts_column).then_some(index)
    }

    fn beside(
        &mut self,
        pieces: &mut [Piece],
        at: f64,
        height: f64,
        desperate: bool,
    ) -> Result<f64, MovesWhole> {
        let mut grown = f64::NEG_INFINITY;
        for piece in &mut *pieces {
            let mut to = at + piece.top;
            let over = to + piece.first_chunk(self.shape, to) - self.end_of(to);
            if over > SLACK && to > self.start_of(to) + SLACK {
                self.trace.short(self.shape, to, over);
                to = self.end_of(to);
            }
            let more = match self.place(piece, to, desperate) {
                Ok(more) => more,
                Err(MovesWhole) => self.place(piece, to, true).unwrap_or(0.0),
            };
            grown = grown.max(to + piece.height + more - (at + height));
        }
        for piece in pieces {
            let to_end = piece.top + piece.height >= height - SLACK;
            if to_end && !matches!(piece.inside, Inside::Whole) {
                let stretched = at + height + grown - piece.at - piece.height;
                let stretched = stretched.min(piece.most_growth());
                piece.grown = piece.grown.max(stretched);
                piece.runs = piece.runs_in_rows();
            }
        }
        Ok(grown)
    }

    /// Places `lines` in a box at `at`, which has `under` right under them
    fn lines(
        &mut self,
        lines: &mut Lines,
        at: f64,
        under: f64,
        desperate: bool,
    ) -> Result<f64, MovesWhole> {
        let count = lines.at.len();
        lines.pushed.clear();
        lines.pushed.resize(count, 0.0);
        lines.cut.clear();
        lines.cut.resize(count, 0.0);
        // Before each line, how far it is pushed down and how many floats are placed
        let mut before = vec![(0.0, 0); count + 1];
        // The first line since the last break, and the line there is one before
        let mut first = 0;
        let mut broken = None;
        let mut index = 0;
        while index < count {
            let (top, bottom) = lines.at[index];
            let (mut pushed, mut floats) = before[index];
            let is_broken = broken.take() == Some(index);
            if is_broken {
                let to = at + top + pushed;
                let next = match index.checked_sub(1) {
                    Some(previous) => {
                        let (top, bottom) = lines.seen(previous, at);
                        // (one that is higher than its column does not go on in the next)
                        let bottom = (bottom - lines.end_trim(previous)).min(self.end_of(top));
                        self.next(self.shape.last(top, bottom.max(top)))
                    }
                    None => self.end_of(to),
                };
                pushed += next - to;
                first = index;
            }
            while let Some(float) = lines.floats.get_mut(floats) {
                if float.top >= bottom - SLACK {
                    break;
                }
                // The lines beside a float go to the next column with it
                let moved = self.float(float, at + pushed);
                if moved > 0.0 {
                    pushed += moved;
                    first = index;
                }
                floats += 1;
            }
            let to = at + top + pushed;
            let start = self.start_of(to);
            let starts = to <= start + SLACK && (index > 0 || start > 0.0);
            let (over_it, under_it) = lines.trims.get(index).copied().unwrap_or_default();
            let cut = if starts { over_it } else { 0.0 };
            let height = (bottom - top - cut).max(0.0);
            self.trace.meets(self.shape, to, bottom - top);
            let over = to + height - self.end_of(to);
            // Where the line before it ends the last column, or does not fit there
            let next = to <= start + SLACK
                && index > first
                && self.shape.of(lines.seen(index - 1, at).0) < self.shape.of(to);
            let (over, short) = match next {
                true => (height, bottom - top - under_it),
                false => (over, over - under_it),
            };
            // (the edge under the last line does not go to the next column without it)
            let edge = index + 1 == count && !next && short <= SLACK && short + under > SLACK;
            let edge = edge && (index > first || first == 0 && at > start + SLACK && !desperate);
            if (next || (edge || short > SLACK) && to > start + SLACK) && !is_broken {
                if !edge {
                    self.trace.short(self.shape, to - SLACK, short.max(0.0));
                }
                let mut line = index.min(count.saturating_sub(lines.widows));
                if line < first + lines.orphans {
                    if first == 0 && at > start + SLACK && !desperate {
                        if edge {
                            self.trace.short(self.shape, to - SLACK, short + under);
                        }
                        return Err(MovesWhole);
                    }
                    line = index.min(first + lines.orphans);
                }
                broken = Some(line);
                index = line;
                continue;
            }
            // (the line starts higher by what is cut off, and so does all after it)
            pushed -= cut;
            lines.pushed[index] = pushed;
            lines.cut[index] = cut;
            // What follows a line higher than its column is in the next one
            if over > SLACK {
                pushed -= over;
            }
            index += 1;
            before[index] = (pushed, floats);
        }
        let (mut pushed, floats) = before[count];
        for float in &mut lines.floats[floats..] {
            pushed += self.float(float, at + pushed);
        }
        Ok(pushed)
    }

    /// Places a float of lines that are at `at`; how far it is pushed down
    fn float(&mut self, float: &mut Piece, at: f64) -> f64 {
        let to = at + float.top;
        let over = to + float.first_chunk(self.shape, to) - self.end_of(to);
        let next = match over > SLACK && to > self.start_of(to) + SLACK {
            true => self.end_of(to),
            false => to,
        };
        if next > to {
            self.trace.short(self.shape, to, over);
        }
        let _ = self.place(float, next, true);
        next - to
    }
}

impl Piece {
    /// The boxes in it that span all columns, by their number
    pub fn spanner(&self, index: usize) -> Option<&Piece> {
        if self.spanner == Some(index) {
            return Some(self);
        }
        let Inside::Stacked(pieces) = &self.inside else {
            return None;
        };
        (pieces.iter()).find_map(|piece| crate::with_stack(|| piece.spanner(index)))
    }

    /// The margin of the last box in it that is over its own padding and border
    fn margin_inside(&self) -> f64 {
        let Inside::Stacked(pieces) = &self.inside else {
            return 0.0;
        };
        let last = pieces.iter().rfind(|piece| piece.in_flow());
        last.map_or(0.0, |last| {
            let gap = self.height - self.edges.1 - last.top - last.height;
            match gap <= last.margin_bottom + SLACK {
                true => gap.max(0.0),
                false => 0.0,
            }
        })
    }

    /// How much higher it can become at most
    fn most_growth(&self) -> f64 {
        match self.most > 0.0 {
            true => (self.most - self.height).max(0.0),
            false => f64::INFINITY,
        }
    }

    /// Keeps the boxes of no height that its content starts with at the end of the column they are
    /// in: the next does not start with them
    pub fn keep_start(&mut self) {
        let mut piece = self;
        while let Inside::Stacked(pieces) = &mut piece.inside {
            let Some(first) = pieces.iter_mut().find(|piece| piece.in_flow()) else {
                break;
            };
            if first.role != Role::Flow || first.height > 0.0 {
                break;
            }
            first.starts_all = true;
            piece = first;
        }
    }

    /// Finds out what of it is not broken, once what is in it is there
    pub fn measure(&mut self) {
        self.bound();
        let whole = Chunks {
            first: self.height,
            last: self.height,
            most: self.height,
            whole: true,
            spanned: false,
            edge: 0.0,
        };
        let (above, below) = self.edges;
        self.chunks = match &self.inside {
            Inside::Whole => whole,
            _ if self.kept => whole,
            Inside::Stacked(pieces) => {
                let mut runs = Runs::after(above);
                let mut end = above;
                let mut after = Break::Avoid;
                for piece in pieces.iter().filter(|piece| piece.in_flow()) {
                    if piece.role == Role::Spanner {
                        runs.end();
                        runs.before_spanner.get_or_insert(runs.most);
                        after = Break::Auto;
                        continue;
                    }
                    let apart = piece.top > end + SLACK;
                    // (only a gap is between a box and the first and last in it)
                    let first = runs.first.is_none() && after == Break::Avoid;
                    let kept = first && !apart || after.max(piece.before) == Break::Avoid;
                    if !kept {
                        runs.end();
                    }
                    runs.add(&piece.chunks);
                    end = piece.top + piece.height;
                    after = piece.after;
                }
                if self.height - below > end + SLACK {
                    runs.end();
                }
                runs.all_over(below)
            }
            Inside::Beside(pieces) => {
                let most = |chunk: fn(&Piece) -> f64| pieces.iter().map(chunk).fold(0.0, f64::max);
                Chunks {
                    first: most(|piece| piece.top + piece.chunks.first),
                    last: most(|piece| piece.chunks.last),
                    most: 0.0,
                    whole: pieces.iter().all(|piece| piece.chunks.whole),
                    spanned: false,
                    edge: most(|piece| piece.chunks.edge),
                }
            }
            Inside::Lines(lines) => {
                let mut runs = Runs::after(above);
                let mut end = above;
                if let (Some(first), Some(last)) = (lines.at.first(), lines.at.last()) {
                    if first.0 > above + SLACK {
                        runs.end();
                    }
                    let count = lines.at.len();
                    let widows = count.saturating_sub(lines.widows).max(lines.orphans);
                    let widows = lines.at.get(widows).unwrap_or(first);
                    // (with all of the lines, whatever is cut off where they are broken: columns are
                    // no lower than that, as in Chrome)
                    runs.add(&Chunks {
                        first: lines.at[lines.orphans.min(count) - 1].1 - first.0,
                        last: last.1 - widows.0,
                        most: 0.0,
                        whole: lines.orphans >= count,
                        spanned: false,
                        edge: 0.0,
                    });
                    end = last.1;
                }
                if self.height - below > end + SLACK {
                    runs.end();
                }
                runs.all_over(below)
            }
        };
    }

    /// Keeps its lengths to what a coordinate can tell apart, and finds how far down it goes
    fn bound(&mut self) {
        let bound = |length: &mut f64| {
            *length = match length.is_nan() {
                true => 0.0,
                false => length.clamp(-ENDLESS, ENDLESS),
            }
        };
        let lengths = [
            &mut self.top,
            &mut self.height,
            &mut self.margin_top,
            &mut self.margin_bottom,
            &mut self.edges.0,
            &mut self.edges.1,
        ];
        lengths.into_iter().for_each(bound);
        let below = |pieces: &[Piece]| {
            let ends = pieces.iter().map(|piece| piece.top + piece.extent);
            ends.fold(0.0, f64::max)
        };
        let inside = match &mut self.inside {
            Inside::Whole => 0.0,
            Inside::Stacked(pieces) | Inside::Beside(pieces) => below(pieces),
            Inside::Lines(lines) => {
                for (top, bottom) in &mut lines.at {
                    bound(top);
                    bound(bottom);
                }
                let last = lines.at.last().map_or(0.0, |line| line.1);
                last.max(below(&lines.floats))
            }
        };
        self.extent = self.height.max(inside).max(below(&self.positioned));
    }

    fn in_flow(&self) -> bool {
        matches!(self.role, Role::Flow | Role::Spanner)
    }

    /// Where the last of its runs starts
    fn last_run_at(&self) -> f64 {
        self.runs.last().map_or(self.at, |(top, _)| *top)
    }

    /// Where it is once it is placed: a run ends where something in it spans all columns, and the
    /// next starts after that
    fn runs_in_rows(&self) -> Vec<(f64, f64)> {
        let mut runs = Vec::new();
        let mut from = self.at;
        if let Inside::Stacked(pieces) = &self.inside {
            for piece in pieces.iter().filter(|piece| piece.skipped > 0.0) {
                match (piece.role, piece.runs.as_slice()) {
                    (Role::Spanner, _) => {
                        let next = piece.at + ROW - (piece.at % ROW);
                        runs.push((from, (next - piece.skipped).max(from)));
                        from = next;
                    }
                    (_, [first, between @ .., last]) => {
                        runs.push((from, first.1.max(from)));
                        runs.extend(between);
                        from = last.0;
                    }
                    _ => {}
                }
            }
        }
        runs.push((from, (self.at + self.height + self.grown).max(from)));
        runs
    }

    /// How high the part of it is that comes before the first place it can break at, in the
    /// column that `at` is in
    fn first_chunk(&self, shape: &Shape, at: f64) -> f64 {
        // (one that is higher than a column starts one all the same)
        if self.kept {
            return self.height;
        }
        let height = shape.height(shape.of(at));
        match &self.inside {
            Inside::Whole => self.height,
            Inside::Stacked(pieces) => {
                match pieces.iter().find(|piece| piece.in_flow()) {
                    Some(first) if first.role == Role::Spanner => first.top,
                    Some(first) => {
                        let chunk = crate::with_stack(|| first.first_chunk(shape, at));
                        let is_all = chunk >= first.height - SLACK
                            && pieces.iter().filter(|piece| piece.in_flow()).count() == 1;
                        first.top + chunk + if is_all { self.edge_under() } else { 0.0 }
                    }
                    // (the padding and border around nothing)
                    None if self.room <= 0.0 && pieces.is_empty() => self.edges.0 + self.edges.1,
                    None => 0.0,
                }
            }
            Inside::Beside(pieces) => {
                let chunks = pieces.iter();
                let chunks = chunks.map(|piece| piece.top + piece.first_chunk(shape, at));
                chunks.fold(0.0, f64::max)
            }
            Inside::Lines(lines) => {
                let count = lines.at.len();
                if lines
                    .at
                    .first()
                    .is_none_or(|line| line.0 > self.edges.0 + SLACK)
                {
                    return 0.0;
                }
                let first = (lines.orphans.max(1)..count)
                    .find(|before| count - before >= lines.widows)
                    .unwrap_or(count);
                let mut chunk = first.checked_sub(1).map_or(0.0, |last| lines.end_of(last));
                if chunk > height {
                    chunk = lines.end_of(0);
                }
                // (else it is better to break before the last line)
                chunk + if count == 1 { self.edge_under() } else { 0.0 }
            }
        }
    }

    /// The padding and border that are not to be in another column than the content they are under
    fn edge_under(&self) -> f64 {
        match self.room > 0.0 {
            true => 0.0,
            false => self.edges.1,
        }
    }

    /// Its box, or the first one in a line of items
    fn first_node(&self) -> Option<NodeId> {
        self.node.or_else(|| match &self.inside {
            Inside::Stacked(pieces) | Inside::Beside(pieces) => {
                pieces.iter().find_map(Piece::first_node)
            }
            _ => None,
        })
    }

    /// Where what was at `y` in it comes to be. Of two boxes that meet there it goes with the
    /// second only if that comes before it, which `before` tells
    pub fn moved(&self, y: f64, before: &dyn Fn(NodeId) -> bool) -> f64 {
        match &self.inside {
            Inside::Whole => self.at + y,
            Inside::Lines(lines) => {
                let line = lines.at.iter().rposition(|(top, _)| *top <= y + SLACK);
                self.at + y + line.map_or(0.0, |line| lines.pushed[line])
            }
            Inside::Stacked(pieces) | Inside::Beside(pieces) => {
                let above = pieces.iter().rfind(|piece| {
                    piece.top < y - SLACK
                        || piece.top <= y + SLACK && piece.first_node().is_none_or(before)
                });
                let Some(above) = above.filter(|piece| piece.role != Role::Positioned) else {
                    return self.at + y;
                };
                let inside = y - above.top;
                if above.role == Role::Spanner {
                    return above.at + ROW - (above.at % ROW) + inside;
                }
                match inside < above.height {
                    true => crate::with_stack(|| above.moved(inside, before)),
                    false => above.at + inside + above.grown,
                }
            }
        }
    }
}

impl Piece {
    /// Whether what was at `y` in it is after all that is there, and not in what comes next
    /// (see [`Self::moved`])
    pub fn is_after(&self, y: f64, before: &dyn Fn(NodeId) -> bool) -> bool {
        match &self.inside {
            Inside::Whole => y > 0.0 && y >= self.height - SLACK,
            Inside::Lines(lines) => {
                let end = lines.at.last().map(|(_, bottom)| *bottom);
                end.is_some_and(|end| y >= end - SLACK)
            }
            Inside::Stacked(pieces) | Inside::Beside(pieces) => {
                let above = pieces.iter().rfind(|piece| {
                    piece.top < y - SLACK
                        || piece.top <= y + SLACK && piece.first_node().is_none_or(before)
                });
                let above = above.filter(|piece| matches!(piece.role, Role::Flow | Role::Float));
                above.is_some_and(|above| match y - above.top {
                    inside if inside < above.height => {
                        crate::with_stack(|| above.is_after(inside, before))
                    }
                    _ => above.height > 0.0,
                })
            }
        }
    }
}

/// How high `columns` columns are at least for the content that `endless`, a walk down columns
/// without an end, met: each run of it between forced breaks takes the columns it is given
fn least_height(endless: &RowTrace, columns: usize) -> f64 {
    let mut runs: Vec<(f64, usize)> = endless.ends.iter().map(|end| (*end, 1)).collect();
    for _ in runs.len()..columns.min(MOST_COLUMNS) {
        let share = |run: &(f64, usize)| run.0 / run.1 as f64;
        let Some(longest) = runs.iter_mut().max_by(|a, b| share(a).total_cmp(&share(b))) else {
            break;
        };
        longest.1 += 1;
    }
    let highest = runs.iter().map(|(end, columns)| end / *columns as f64);
    highest.fold(endless.tallest, f64::max)
}
