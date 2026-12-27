//! Where the characters of a `<text>` go (SVG 2 §11.5)

use acss::ComputedStyle;
use acss::properties::keywords::{Direction, TextAnchor};
use kurbo::{Affine, Point, Vec2};
use markup5ever::LocalName;

use super::super::build::{Builder, Cx};
use super::super::units::{self, Length, Scanner};
use super::chars::Content;
use super::shape::{ByChar, Cell, Flow};
use crate::along::Along;

/// What the attributes say of a character, in the coordinates of its line: how far along it, and how
/// far down from it
#[derive(Clone, Copy, Default)]
struct Given {
    along: Option<f64>,
    down: Option<f64>,
    d_along: f64,
    d_down: f64,
    /// radians
    rotate: Option<f64>,
}

/// Where a cell is
#[derive(Clone, Copy)]
pub(super) struct Place {
    /// from the coordinates of the cell's line to the user space
    pub line: Affine,
    /// its start on that line
    pub x: f64,
    /// how much it is stretched, and turned about its start (radians)
    pub stretch: f64,
    pub rotate: f64,
    /// its line is its own
    pub alone: bool,
}

/// The attributes of `content`'s characters
fn given(content: &Content<'_>, cx: &Cx<'_>, flow: Flow) -> Vec<Given> {
    use units::Along::{X, Y};
    let mut out = vec![Given::default(); content.chars.len()];
    for (index, span) in content.spans.iter().enumerate() {
        if !matches!(&*span.element.name.local, "text" | "tspan") {
            continue;
        }
        let on_path = content.around(index).any(|i| content.spans[i].is_path());
        let list = |name: &str, along| -> Vec<f64> {
            let text = span.element.shown(LocalName::from(name)).unwrap_or("");
            let lengths = Length::list(text).into_iter();
            let basis = cx.metrics.basis(along);
            lengths
                .map(|l| l.resolve(basis, &cx.metrics, &span.style))
                .collect()
        };
        let (x, y) = (list("x", X), list("y", Y));
        let (dx, dy) = (list("dx", X), list("dy", Y));
        let turns = span.element.shown(LocalName::from("rotate"));
        let turns = turns.map(angles).unwrap_or_default();
        for (n, at) in content.counted(index).enumerate() {
            let get = |list: &[f64]| list.get(n).copied();
            let turn = |x: Option<f64>, y: Option<f64>| match flow {
                Flow::Horizontal => (x, y),
                Flow::Down => (y, x.map(|x| -x)),
                Flow::Up => (y.map(|y| -y), x),
            };
            let given = &mut out[at];
            let (along, down) = turn(get(&x), get(&y));
            given.along = along.or(given.along);
            // on a path, how far from it is only for `dx` and `dy` to say
            if !on_path {
                given.down = down.or(given.down);
            }
            let (along, down) = turn(get(&dx), get(&dy));
            given.d_along = along.unwrap_or(given.d_along);
            given.d_down = down.unwrap_or(given.d_down);
            let angle = get(&turns).or(turns.last().copied());
            given.rotate = angle.map(f64::to_radians).or(given.rotate);
        }
    }
    out
}

/// A `rotate` list; none when some of it is not a number
fn angles(text: &str) -> Vec<f64> {
    let mut scanner = Scanner::new(text);
    let mut out = Vec::new();
    while !scanner.is_empty() {
        let Some(angle) = scanner.number() else {
            return Vec::new();
        };
        out.push(angle);
        scanner.separator();
    }
    out
}

/// A cell while it is being positioned
#[derive(Clone, Copy)]
struct Spot {
    along: f64,
    down: f64,
    advance: f64,
    stretch: f64,
}

/// A character positions are counted for, in order
#[derive(Clone, Copy)]
struct Slot {
    char: usize,
    /// the cell that starts with it; none for the rest of a cell
    cell: Option<usize>,
    /// the `<textPath>` it is in
    path: Option<usize>,
    /// a chunk of text that is anchored starts with it
    anchored: bool,
}

impl Builder<'_> {
    /// The place of each of `cells`, none for what is not shown; `paths` has the path of each
    /// `<textPath>` among the spans
    pub(super) fn place_text(
        &self,
        content: &Content<'_>,
        cells: &[Cell],
        index: &ByChar,
        paths: &[Option<Along>],
        cx: &Cx<'_>,
        flow: Flow,
    ) -> Vec<Option<Place>> {
        let given = given(content, cx, flow);
        let mut spots: Vec<Spot> = cells
            .iter()
            .map(|cell| Spot {
                along: cell.x,
                down: 0.0,
                advance: cell.advance,
                stretch: 1.0,
            })
            .collect();
        let slots = slots(content, cells, &given);
        // `dx` and `dy` move all that follows
        let mut shift = Vec2::ZERO;
        for slot in &slots {
            let own = &given[slot.char];
            shift += Vec2::new(own.d_along, own.d_down);
            if let Some(cell) = slot.cell {
                spots[cell].along += shift.x;
                spots[cell].down += shift.y;
            }
        }
        self.fit_lengths(content, cells, index, &slots, cx, flow, &mut spots);
        set_out(&slots, &given, paths, flow, &mut spots);
        let root = &*content.spans[0].style;
        for chunk in slots.chunk_by(|_, next| !next.anchored) {
            anchor(content, chunk, &given, root, &mut spots);
        }

        let mut out: Vec<Option<Place>> = vec![None; cells.len()];
        for slot in &slots {
            let Some(cell) = slot.cell else { continue };
            let spot = spots[cell];
            let rotate = given[slot.char].rotate.unwrap_or(0.0);
            out[cell] = match slot.path {
                None => Some(Place {
                    line: flow.turn() * Affine::translate((0.0, spot.down)),
                    x: spot.along,
                    stretch: spot.stretch,
                    rotate,
                    alone: false,
                }),
                Some(path) => paths[path].as_ref().and_then(|path| {
                    let half = spot.advance / 2.0;
                    let at = path.at(spot.along + half + path.offset)?;
                    Some(Place {
                        // turned about the point of the path it is centred on, as browsers do
                        line: at * Affine::rotate(rotate) * Affine::translate((-half, spot.down)),
                        x: 0.0,
                        stretch: spot.stretch,
                        rotate: 0.0,
                        alone: true,
                    })
                }),
            };
        }
        out
    }

    /// `textLength` and `lengthAdjust` (SVG 2 §11.5, "resolve text length")
    #[allow(clippy::too_many_arguments)]
    fn fit_lengths(
        &self,
        content: &Content<'_>,
        cells: &[Cell],
        by_char: &ByChar,
        slots: &[Slot],
        cx: &Cx<'_>,
        flow: Flow,
        spots: &mut [Spot],
    ) {
        let local = LocalName::from("textLength");
        if content
            .spans
            .iter()
            .all(|s| s.element.shown(local.clone()).is_none())
        {
            return;
        }
        let mut slot_of: Vec<Option<usize>> = vec![None; cells.len()];
        for (at, slot) in slots.iter().enumerate() {
            if let Some(cell) = slot.cell {
                slot_of[cell] = Some(at);
            }
        }
        // of each slot: where the next chunk starts
        let mut chunk_ends = vec![slots.len(); slots.len()];
        for at in (1..slots.len()).rev() {
            chunk_ends[at - 1] = match slots[at].anchored {
                true => at,
                false => chunk_ends[at],
            };
        }
        // how far what is after the spans done so far moves
        let mut moves = Moves::new(slots.len());
        // the inner span with a length each cell is in, which outer ones move as a whole
        let mut held: Vec<Option<usize>> = vec![None; cells.len()];
        // those inside before those around them
        for (index, span) in content.spans.iter().enumerate().rev() {
            if &*span.element.name.local == "a" {
                continue;
            }
            let along = match flow {
                Flow::Horizontal => units::Along::X,
                Flow::Down | Flow::Up => units::Along::Y,
            };
            let length = span.element.shown(local.clone());
            let Some(length) = length
                .and_then(Length::parse)
                .map(|length| length.resolve(cx.metrics.basis(along), &cx.metrics, &span.style))
            else {
                continue;
            };
            if length <= 0.0 {
                continue;
            }
            let own = by_char.cells(cells, &span.chars);
            let moved_by = |moves: &Moves, cell: usize| slot_of[cell].map_or(0.0, |s| moves.at(s));
            let (mut start, mut end) = (f64::INFINITY, f64::NEG_INFINITY);
            for &cell in &own {
                let Spot { along, advance, .. } = spots[cell];
                let along = along + moved_by(&moves, cell);
                start = start.min(along).min(along + advance);
                end = end.max(along).max(along + advance);
            }
            if own.is_empty() || !(end - start).is_finite() {
                continue;
            }
            let delta = length - (end - start);
            let glyphs = span.element.shown(LocalName::from("lengthAdjust"));
            let moved = if glyphs == Some("spacingAndGlyphs") {
                if end <= start {
                    continue;
                }
                let stretch = length / (end - start);
                for &cell in &own {
                    let spot = &mut spots[cell];
                    let before = moved_by(&moves, cell);
                    spot.along = start + (spot.along + before - start) * stretch - before;
                    spot.advance *= stretch;
                    spot.stretch *= stretch;
                }
                delta
            } else {
                let starts = |n: usize| {
                    let (this, before) = (held[own[n]], n.checked_sub(1).map(|n| held[own[n]]));
                    this.is_none() || before != Some(this)
                };
                let starts: Vec<bool> = (0..own.len()).map(starts).collect();
                let gaps = starts.iter().filter(|s| **s).count() - 1;
                let each = if gaps > 0 { delta / gaps as f64 } else { 0.0 };
                let mut shift = -each;
                for (&cell, start) in own.iter().zip(starts) {
                    if start {
                        shift += each;
                    }
                    spots[cell].along += shift;
                }
                // the last one's step moves what follows too, in browsers
                shift + each
            };
            for &cell in &own {
                held[cell] = Some(index);
            }
            // what follows in the chunk moves along, as it does in browsers
            let after = slots.partition_point(|s| s.char < span.chars.end);
            if slots.get(after).is_some_and(|slot| !slot.anchored) {
                moves.add(after, moved);
                moves.add(chunk_ends[after], -moved);
            }
        }
        for (at, slot) in slots.iter().enumerate() {
            if let Some(cell) = slot.cell {
                spots[cell].along += moves.at(at);
            }
        }
    }
}

/// How far each slot moves, when moving all from one on and asking for one take logarithmic time (a
/// Fenwick tree)
struct Moves(Vec<f64>);

impl Moves {
    fn new(slots: usize) -> Self {
        Self(vec![0.0; slots + 1])
    }

    /// Moves slot `from` and those after it
    fn add(&mut self, from: usize, by: f64) {
        let mut at = from + 1;
        while let Some(sum) = self.0.get_mut(at) {
            *sum += by;
            at += at & at.wrapping_neg();
        }
    }

    fn at(&self, slot: usize) -> f64 {
        let mut at = slot + 1;
        let mut sum = 0.0;
        while at > 0 {
            sum += self.0[at];
            at &= at - 1;
        }
        sum
    }
}

fn slots(content: &Content<'_>, cells: &[Cell], given: &[Given]) -> Vec<Slot> {
    let mut starts = vec![None; content.chars.len()];
    for (index, cell) in cells.iter().enumerate() {
        if let Some(start) = starts.get_mut(cell.first) {
            *start = Some(index);
        }
    }
    let path = |span| content.around(span).find(|&i| content.spans[i].is_path());
    let mut slots: Vec<Slot> = Vec::new();
    for (index, char) in content.chars.iter().enumerate() {
        if !char.counts {
            continue;
        }
        let path = path(char.span);
        let moved = given[index].along.is_some() || given[index].down.is_some();
        let turned = slots.last().is_none_or(|last| last.path != path);
        slots.push(Slot {
            char: index,
            cell: starts[index],
            path,
            anchored: turned || (moved && starts[index].is_some()),
        });
    }
    slots
}

/// Moves the cells to where `x` and `y` say, onto the starts of the paths and past their ends
fn set_out(
    slots: &[Slot],
    given: &[Given],
    paths: &[Option<Along>],
    flow: Flow,
    spots: &mut [Spot],
) {
    let mut shift = Vec2::ZERO;
    let mut path = None;
    // where what is not positioned starts, after the start of the text or a path
    let mut start = Some(Point::ORIGIN);
    for slot in slots {
        if slot.path != path {
            let end = path
                .and_then(|path: usize| paths[path].as_ref())
                .map_or(Point::ORIGIN, |path| flow.turn().inverse() * path.end());
            start = Some(if slot.path.is_some() {
                Point::ORIGIN
            } else {
                end
            });
            path = slot.path;
        }
        let Some(cell) = slot.cell else { continue };
        let own = &given[slot.char];
        let from = start.take();
        let spot = &mut spots[cell];
        if let Some(along) = own.along.or(from.map(|p| p.x)) {
            shift.x = along + own.d_along - spot.along;
        }
        let down = own.down.filter(|_| path.is_none());
        if let Some(down) = down.or(from.map(|p| p.y)) {
            shift.y = down + own.d_down - spot.down;
        }
        spot.along += shift.x;
        spot.down += shift.y;
    }
}

/// `text-anchor` of the chunk `slots`
fn anchor(
    content: &Content<'_>,
    slots: &[Slot],
    given: &[Given],
    root: &ComputedStyle,
    spots: &mut [Spot],
) {
    let cells = || slots.iter().filter_map(|slot| slot.cell);
    let Some(first) = cells().next() else { return };
    let (mut start, mut end) = (f64::INFINITY, f64::NEG_INFINITY);
    for cell in cells() {
        let Spot { along, advance, .. } = spots[cell];
        start = start.min(along).min(along + advance);
        end = end.max(along).max(along + advance);
    }
    let style = &content.spans[content.chars[slots[0].char].span].style;
    let rtl = *root.groups.direction() == Direction::Rtl;
    // where the text so far ends when it is only moved off its line
    let own = &given[slots[0].char];
    let at = match own.along.is_none() && own.down.is_some() && slots[0].char > 0 {
        true if rtl => end,
        true => start,
        false => spots[first].along,
    };
    let shift = match (style.groups.text_anchor(), rtl) {
        (TextAnchor::Start, false) | (TextAnchor::End, true) => at - start,
        (TextAnchor::Start, true) | (TextAnchor::End, false) => at - end,
        (TextAnchor::Middle, _) => at - (start + end) / 2.0,
    };
    for cell in cells() {
        spots[cell].along += shift;
    }
}
