//! acrender: the rows and columns of a table that `visibility: collapse` takes out (CSS 2 §17.5.5),
//! as Chrome does it: they are sized with the others, and then they and the spacing after them are
//! gone from the table, which is as much smaller. The cells that start in one are not seen.
use std::ops::Range;

use taffy::prelude::*;

use super::table::TableContext;

/// The columns or the rows of a table without the collapsed ones
#[derive(Debug, Default)]
pub(super) struct Shown {
    /// Where each starts and ends, from the start of the first one
    places: Vec<(f32, f32)>,
    /// Where each would start with the collapsed ones
    before: Vec<f32>,
    /// How long they would be in all with those
    whole: f32,
    /// How much shorter they are, or the box they are in
    pub gone: f32,
}

impl Shown {
    /// Of tracks as long as `sizes` with `gap` between them. Those of one of the `runs` that are
    /// all collapsed leave the spacing between it and the others
    fn new(
        sizes: &[f32],
        gap: f32,
        runs: impl IntoIterator<Item = Range<usize>>,
        collapsed: impl Fn(usize) -> bool,
    ) -> Self {
        let mut shown = Self::default();
        let mut start = 0.0;
        for run in runs {
            let first = start - shown.gone;
            let mut last = None;
            let mut spaces = run.len().saturating_sub(1);
            for index in run {
                let size = sizes.get(index).copied().unwrap_or(0.0);
                shown.before.push(start);
                let place = match (collapsed(index), last) {
                    (false, _) => (start - shown.gone, start - shown.gone + size),
                    (true, Some((_, end))) => (end, end),
                    (true, None) => (first, first),
                };
                if !collapsed(index) {
                    last = Some(place);
                } else if spaces > 0 {
                    spaces -= 1;
                    shown.gone += size + gap;
                } else {
                    shown.gone += size;
                }
                shown.places.push(place);
                shown.whole = start + size;
                start += size + gap;
            }
        }
        shown
    }

    /// From where to where the tracks `range` reach
    fn span(&self, range: Range<usize>) -> (f32, f32) {
        let last = range.end.min(self.places.len());
        let last = last.saturating_sub(1).max(range.start);
        let start = self.places.get(range.start).map_or(0.0, |place| place.0);
        let end = self.places.get(last).map_or(start, |place| place.1);
        (start, end.max(start))
    }

    /// How long the box they are in is
    pub(super) fn length(&self) -> f32 {
        self.whole - self.gone
    }

    /// Moves the `tracks` of a grid to where they are shown, those of a `reversed` one from the
    /// right to the left
    fn move_tracks(&self, tracks: &mut [Line<f32>], reversed: bool) {
        let tracks = tracks.iter_mut().zip(&self.places).zip(&self.before);
        for ((track, (start, end)), before) in tracks {
            *track = match reversed {
                false => Line {
                    start: track.start + start - before,
                    end: track.start + end - before,
                },
                true => {
                    let right = track.end + before - self.gone;
                    Line {
                        start: right - end,
                        end: right - start,
                    }
                }
            };
        }
    }
}

/// Where a cell is, against where the grid with all the tracks has it
#[derive(Clone, Copy, Debug)]
pub(super) struct CellBox {
    /// From the start of the columns
    pub start: f32,
    pub width: f32,
    pub down: f32,
    pub height: f32,
}

/// The places of the tracks and cells of a table that are not those of its grid
#[derive(Debug)]
pub(super) struct ShownTable {
    pub columns: Shown,
    pub rows: Shown,
    /// By cell
    pub cells: Vec<CellBox>,
}

impl TableContext {
    /// How much less wide the table is than its columns and the spacing between them
    pub(super) fn collapsed_width(&self, columns: &[f32], gap: f32) -> f32 {
        self.shown_columns(columns, gap).gone
    }

    fn shown_columns(&self, columns: &[f32], gap: f32) -> Shown {
        let collapsed = |index: usize| self.columns.get(index).is_some_and(|c| c.is_collapsed);
        Shown::new(columns, gap, std::iter::once(0..columns.len()), collapsed)
    }

    /// Where the tracks and cells of the table are where the grid does not have them there: it has
    /// collapsed tracks, or cells wider than their columns, which keep to them in a fixed layout.
    pub(super) fn shown(
        &self,
        columns: &[f32],
        rows: &[f32],
        gap: Size<f32>,
    ) -> Option<ShownTable> {
        let narrow = |cell: &super::table::TableCell| {
            let start = usize::from(cell.column).min(columns.len());
            let end = (start + usize::from(cell.column_span)).min(columns.len());
            let gaps = gap.width * (end - start).saturating_sub(1) as f32;
            columns[start..end].iter().sum::<f32>() + gaps < cell.horizontal_edges()
        };
        let collapses = self.columns.iter().any(|column| column.is_collapsed)
            || self.rows.iter().any(|row| row.is_collapsed);
        if !collapses && !(self.column_layout.is_fixed() && self.cells.iter().any(narrow)) {
            return None;
        }
        let runs = self.sections.iter().map(|section| section.rows.clone());
        let is_collapsed = |index: usize| self.rows.get(index).is_some_and(|row| row.is_collapsed);
        let shown_columns = self.shown_columns(columns, gap.width);
        let shown_rows = Shown::new(rows, gap.height, runs, is_collapsed);
        let cells = self.cells.iter().map(|cell| {
            let across = usize::from(cell.column);
            let across = across..across + usize::from(cell.column_span);
            let along = usize::from(cell.row);
            let along = along..(along + usize::from(cell.row_span)).min(rows.len());
            let (start, end) = shown_columns.span(across);
            let (top, bottom) = shown_rows.span(along.clone());
            let before = shown_rows.before.get(along.start).copied();
            CellBox {
                start,
                width: end - start,
                down: top - before.unwrap_or(top),
                height: match is_collapsed(along.start) {
                    true => 0.0,
                    false => bottom - top,
                },
            }
        });
        Some(ShownTable {
            cells: cells.collect(),
            columns: shown_columns,
            rows: shown_rows,
        })
    }

    /// Moves the tracks of the table's grid to where they are shown
    pub(super) fn move_tracks(&self, shown: &ShownTable) {
        let mut info = self.computed_grid_info.borrow_mut();
        let Some(info) = info.as_mut() else {
            return;
        };
        let reversed = self.style.direction == taffy::Direction::Rtl;
        let first = usize::from(info.columns.negative_implicit_tracks);
        let columns = info.columns.positions.get_mut(first..);
        shown
            .columns
            .move_tracks(columns.unwrap_or_default(), reversed);
        let first = usize::from(info.rows.negative_implicit_tracks);
        let rows = info.rows.positions.get_mut(first..);
        shown.rows.move_tracks(rows.unwrap_or_default(), false);
    }
}
