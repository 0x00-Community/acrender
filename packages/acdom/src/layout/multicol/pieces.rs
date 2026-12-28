//! acrender: where the content of columns breaks (css-break-3): the boxes of the flow, laid out
//! in one long column first, are pushed down where one that cannot be broken would cross the end
//! of a column. Lengths are down that column, in CSS pixels. It has a stretch of [`ROW`] for each
//! row of columns, in which column `n` of height `h` holds what is from `n * h` to `(n + 1) * h`:
//! the rows of columns are the even ones, and in the odd ones between them are the boxes that
//! span all columns ([`Role::Spanner`]). See [`Shape`].

use crate::traits::node_id::NodeId;

/// How far apart rows are
const ROW: f64 = 17_179_869_184.0;

/// The height of a column that nothing ends: as much as a coordinate can tell apart
const ENDLESS: f64 = 16_777_216.0;

/// How many rows there are at most: what comes after them is not told from its neighbours
pub(super) const MOST_ROWS: usize = 1000;

/// About how many columns of a row are filled at most
const MOST_COLUMNS: usize = 10_000;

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
}

/// A column: the row it is in, and how many are before it there
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Column {
    pub row: usize,
    pub index: usize,
}

/// How high the columns of each row are
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shape {
    heights: Vec<f64>,
}

impl Shape {
    fn height(&self, row: usize) -> f64 {
        self.heights.get(row).copied().unwrap_or(ENDLESS)
    }

    fn set(&mut self, row: usize, height: f64) {
        if self.heights.len() <= row {
            self.heights.resize(row + 1, ENDLESS);
        }
        self.heights[row] = height;
    }

    /// The column that `y` is in
    pub fn of(&self, y: f64) -> Column {
        let row = ((y + SLACK) / ROW).floor().clamp(0.0, MOST_ROWS as f64);
        let index = (y - row * ROW + SLACK) / self.height(row as usize);
        Column {
            row: row as usize,
            index: (index.floor().max(0.0) as usize).min(LAST_COLUMN),
        }
    }

    /// The column that a box from `top` to `end` ends in
    pub fn last(&self, top: f64, end: f64) -> Column {
        let row = (((end - SLACK) / ROW).ceil() - 1.0).clamp(0.0, MOST_ROWS as f64);
        let index = (end - row * ROW - SLACK) / self.height(row as usize);
        let last = Column {
            row: row as usize,
            index: ((index.ceil() - 1.0).max(0.0) as usize).min(LAST_COLUMN),
        };
        last.max(self.of(top))
    }

    pub fn start(&self, column: Column) -> f64 {
        column.row as f64 * ROW + column.index as f64 * self.height(column.row)
    }

    pub fn end(&self, column: Column) -> f64 {
        self.start(column) + self.height(column.row)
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
    /// `most` before the first box that spans all columns
    before_spanner: Option<f64>,
}

impl Runs {
    fn after(edge: f64) -> Self {
        Self {
            first: None,
            most: 0.0,
            run: edge,
            before_spanner: None,
        }
    }

    fn end(&mut self) {
        self.first.get_or_insert(self.run);
        self.most = self.most.max(self.run);
        self.run = 0.0;
    }

    fn add(&mut self, chunks: &Chunks) {
        self.run += chunks.first;
        if !chunks.whole {
            self.end();
            if chunks.spanned {
                self.before_spanner.get_or_insert(self.most);
            }
            self.run = chunks.last;
        }
    }

    fn all(mut self) -> Chunks {
        let whole = self.first.is_none();
        let last = self.run;
        self.end();
        Chunks {
            first: self.first.unwrap_or(last),
            last,
            most: self.before_spanner.unwrap_or(self.most),
            whole,
            spanned: self.before_spanner.is_some(),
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
}

impl Default for RowTrace {
    fn default() -> Self {
        Self {
            ends: Vec::new(),
            shortage: f64::INFINITY,
            tallest: 0.0,
        }
    }
}

impl RowTrace {
    /// How high the row is
    pub fn filled(&self) -> f64 {
        self.ends.iter().copied().fold(0.0, f64::max)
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
        let row = self.row(shape, y);
        row.shortage = row.shortage.min(by);
    }

    fn meets(&mut self, shape: &Shape, y: f64, height: f64) {
        let row = self.row(shape, y);
        row.tallest = row.tallest.max(height);
    }

    fn fill(&mut self, shape: &Shape, top: f64, end: f64) {
        let (first, last) = (shape.of(top), shape.last(top, end));
        let height = shape.height(last.row);
        let ends = &mut self.row(shape, shape.start(last)).ends;
        // (a box of no height at the start of a column does not make one)
        if end <= top && last.index >= ends.len() {
            return;
        }
        if ends.len() <= last.index {
            ends.resize(last.index + 1, 0.0);
        }
        if height < ENDLESS && first.row == last.row {
            for end in &mut ends[first.index..last.index] {
                *end = height;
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
            let reach = (end - shape.start(column)).min(shape.height(row_index));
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
}

/// Puts the content in columns: how high they are, and how they are filled
pub(super) fn fill_columns(
    root: &mut Piece,
    wanted: &Wanted,
    before: &Before<'_>,
) -> (Shape, Trace) {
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
        shape.set(row, height.min(limit));
    }
    let mut trace = flow(root, &shape, before);
    for _ in 0..MOST {
        let mut changed = false;
        let mut used = 0.0;
        for (row, met) in trace.rows.iter().enumerate().take(rows) {
            if row % 2 == 0 {
                let (height, room) = (shape.height(row), (limit - used).max(least));
                let short = met.ends.len() > columns_in(row) && met.shortage.is_finite();
                let better = match in_order(row) {
                    true => room,
                    false if short => (height + met.shortage.max(1.0 / 64.0)).min(room),
                    false => height.min(room),
                };
                if (better - height).abs() > 0.0 {
                    shape.set(row, better);
                    changed = true;
                }
            }
            used += met.filled();
        }
        if !changed {
            break;
        }
        trace = flow(root, &shape, before);
    }
    (shape, trace)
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
        let grown = match &mut piece.inside {
            Inside::Whole => {
                let end = self.end_of(at);
                (end - at - piece.height).min(0.0)
            }
            Inside::Stacked(pieces) => crate::with_stack(|| self.stack(pieces, at, desperate))?,
            Inside::Beside(pieces) => self.beside(pieces, at, piece.height, desperate)?,
            Inside::Lines(lines) => self.lines(lines, at, desperate)?,
        };
        piece.skipped = match &piece.inside {
            Inside::Stacked(pieces) => pieces.iter().map(|piece| piece.skipped).sum(),
            _ => 0.0,
        };
        let grown = grown - piece.skipped;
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

    fn stack(&mut self, pieces: &mut [Piece], at: f64, desperate: bool) -> Result<f64, MovesWhole> {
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
            if piece.clears {
                to = to.max(floats);
            }
            let forced =
                in_flow && previous_at.is_some() && after.max(piece.before) == Break::Forced;
            if spanned && in_flow {
                to = end + piece.margin_top;
            } else if forced || moved_before == Some(index) {
                let from = self.shape.last(previous_at.unwrap_or(at), end);
                to = self.next(from);
                if forced {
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
                let chunk = piece.first_chunk(self.shape, to);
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

    fn lines(&mut self, lines: &mut Lines, at: f64, desperate: bool) -> Result<f64, MovesWhole> {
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
                        let bottom = bottom - lines.end_trim(previous);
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
            if (next || short > SLACK && to > start + SLACK) && !is_broken {
                self.trace.short(self.shape, to - SLACK, short.max(0.0));
                let mut line = index.min(count.saturating_sub(lines.widows));
                if line < first + lines.orphans {
                    if first == 0 && at > start + SLACK && !desperate {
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

    /// How much higher it can become at most
    fn most_growth(&self) -> f64 {
        match self.most > 0.0 {
            true => (self.most - self.height).max(0.0),
            false => f64::INFINITY,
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
                runs.run += below;
                runs.all()
            }
            Inside::Beside(pieces) => {
                let most = |chunk: fn(&Piece) -> f64| pieces.iter().map(chunk).fold(0.0, f64::max);
                Chunks {
                    first: most(|piece| piece.top + piece.chunks.first),
                    last: most(|piece| piece.chunks.last),
                    most: 0.0,
                    whole: pieces.iter().all(|piece| piece.chunks.whole),
                    spanned: false,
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
                    });
                    end = last.1;
                }
                if self.height - below > end + SLACK {
                    runs.end();
                }
                runs.run += below;
                runs.all()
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
        let height = shape.height(shape.of(at).row);
        if self.kept && self.height <= height + SLACK {
            return self.height;
        }
        match &self.inside {
            Inside::Whole => self.height,
            Inside::Stacked(pieces) => {
                let first = pieces.iter().find(|piece| piece.in_flow());
                first.map_or(0.0, |first| match first.role {
                    Role::Spanner => first.top,
                    _ => crate::with_stack(|| first.top + first.first_chunk(shape, at)),
                })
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
                chunk
            }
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
