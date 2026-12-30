//! acrender: the heights of the rows of a table (css-tables-3 §3.9 and §3.10.5, as Chrome does it):
//! those of their contents first, and what the table, or a row group, is higher than that shared out
use std::ops::Range;

use taffy::{LayoutInput, ResolveOrZero as _, RunMode, SizingMode, prelude::*};

use super::table::{TableCell, TableContext};
use super::{LayoutPassState, resolve_calc_value};
use crate::NodeId;

/// A row group, or the rows between two of them
#[derive(Debug, Clone)]
pub(crate) struct TableSection {
    pub node: Option<NodeId>,
    pub rows: Range<usize>,
    pub height: SpecifiedHeight,
    pub is_body: bool,
}

/// The `height` of a row, or of a row group
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct SpecifiedHeight {
    pub length: Option<f32>,
    /// As Taffy's fraction
    pub percent: Option<f32>,
}

impl SpecifiedHeight {
    pub(super) fn of(height: taffy::Dimension) -> Self {
        let is_length = height.tag() == taffy::CompactLength::LENGTH_TAG;
        Self {
            length: is_length.then(|| height.value()),
            percent: acss_taffy::percent_of(height.into_raw()),
        }
    }

    pub(super) fn widen(&mut self, other: Self) {
        let most = |a: Option<f32>, b: Option<f32>| match (a, b) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        self.length = most(self.length, other.length);
        self.percent = most(self.percent, other.percent);
    }
}

/// The heights of the rows and sections of a table, both without the spacing between them
#[derive(Debug, Default)]
pub(super) struct Heights {
    pub rows: Vec<f32>,
    pub sections: Vec<f32>,
}

/// A row, or a section, that is to grow
#[derive(Debug, Clone, Copy, Default)]
struct Part {
    size: f32,
    specified: SpecifiedHeight,
    /// Whether a cell over several rows starts in the row, and not in the first of those looked at
    starts_spanning: bool,
}

/// A cell in the width of its columns
#[derive(Debug, Clone, Copy)]
struct MeasuredCell {
    /// The height of its border box around its contents alone
    contents: f32,
    /// The one its `height` asks for
    given: f32,
    /// Where the baseline of its contents is, if it is aligned by that
    baseline: Option<f32>,
}

/// Grows `parts` by `more` in proportion to `weight`, or alike where it is nowhere
fn grow(
    parts: &mut [Part],
    more: f32,
    takes: impl Fn(&Part) -> bool,
    weight: impl Fn(&Part) -> f32,
) {
    let taking = parts.iter().filter(|part| takes(part));
    let sum: f32 = taking.clone().map(&weight).sum();
    let count = taking.count() as f32;
    for part in parts.iter_mut().filter(|part| takes(part)) {
        part.size += match sum > 0.0 {
            true => more * weight(part) / sum,
            false => more / count,
        };
    }
}

/// Grows the parts with a percentage of `basis` to it, or as far as `more` goes, and gives what is
/// left of that. `most` is the percentage they are cut back to in all
fn grow_to_percentages(parts: &mut [Part], more: f32, basis: f32, most: f32) -> f32 {
    let mut percent_left = most;
    let mut missing = Vec::with_capacity(parts.len());
    for part in parts.iter() {
        let percent = part.specified.percent.unwrap_or(0.0);
        let percent = percent.clamp(0.0, percent_left);
        percent_left -= percent;
        missing.push((percent * basis - part.size).max(0.0));
    }
    let all: f32 = missing.iter().sum();
    if all <= 0.0 {
        return more;
    }
    let grown = all.min(more);
    for (part, missing) in parts.iter_mut().zip(missing) {
        part.size += grown * missing / all;
    }
    more - grown
}

/// Grows `rows` to `target` in all, with the spacing between them
fn grow_rows(rows: &mut [Part], target: f32, gap: f32, spanned: bool) {
    let gaps = gap * rows.len().saturating_sub(1) as f32;
    let sum: f32 = rows.iter().map(|row| row.size).sum();
    let mut more = target - gaps - sum;
    if more <= 0.0 || rows.is_empty() {
        return;
    }
    if !spanned {
        more = grow_to_percentages(rows, more, target, 1.0);
        if more <= 0.0 {
            return;
        }
    }
    let is_empty = |row: &Part| row.size <= 0.0;
    let size = |row: &Part| row.size;
    // A row of a percentage is as one without a height until there is one it is of
    let is_free = |row: &Part| match spanned {
        true => row.specified.length.is_none(),
        false => row.specified == SpecifiedHeight::default(),
    };
    let any = |takes: &dyn Fn(&Part) -> bool| rows.iter().any(takes);
    let starts = any(&|row| row.starts_spanning);
    let free_and_full = any(&|row| is_free(row) && !is_empty(row));
    let free_and_empty = any(&|row| is_free(row) && is_empty(row));
    let all_empty = rows.iter().all(is_empty);
    if spanned && starts {
        grow(rows, more, |row| row.starts_spanning, size);
    } else if free_and_full {
        grow(rows, more, |row| is_free(row) && !is_empty(row), size);
    } else if spanned && all_empty {
        if let Some(last) = rows.last_mut() {
            last.size += more;
        }
    } else if free_and_empty && !spanned {
        grow(rows, more, |row| is_free(row) && is_empty(row), size);
    } else {
        grow(rows, more, |_| true, size);
    }
}

/// Grows the sections of a table to `target` in all, with the spacing between them: the bodies, or
/// the head and foot of a table without one, first to their percentages, and then those with no
/// height, or else those with a length, or else all of them
fn grow_sections(sections: &mut [Part], bodies: &[bool], target: f32, gap: f32) {
    let gaps = gap * sections.len().saturating_sub(1) as f32;
    let sum: f32 = sections.iter().map(|section| section.size).sum();
    let more = target - gaps - sum;
    if more <= 0.0 {
        return;
    }
    let more = grow_to_percentages(sections, more, target - gaps, f32::INFINITY);
    if more <= 0.0 {
        return;
    }
    let order = |section: &Part| match section.specified {
        SpecifiedHeight {
            percent: Some(_), ..
        } => 2,
        SpecifiedHeight {
            length: Some(_), ..
        } => 1,
        _ => 0,
    };
    let any_body = bodies.contains(&true);
    let mut candidates: Vec<(usize, Part)> = Vec::with_capacity(sections.len());
    for (index, (section, body)) in sections.iter().zip(bodies).enumerate() {
        if *body || !any_body {
            candidates.push((index, *section));
        }
    }
    let first = candidates.iter().map(|(_, section)| order(section)).min();
    candidates.retain(|(_, section)| Some(order(section)) == first);
    let (places, mut grown): (Vec<usize>, Vec<Part>) = candidates.into_iter().unzip();
    grow(&mut grown, more, |_| true, |section| section.size);
    for (index, section) in places.into_iter().zip(grown) {
        sections[index] = section;
    }
}

/// The heights of a table's rows around their contents `sizes`, in a grid `given` high if it is
fn share_out(
    context: &TableContext,
    mut rows: Vec<Part>,
    mut spanning: Vec<(&TableCell, f32)>,
    given: Option<f32>,
    gap: f32,
) -> Heights {
    spanning.sort_by_key(|(cell, _)| (cell.row_span, cell.row));
    for (cell, height) in spanning {
        let start = usize::from(cell.row).min(rows.len());
        let end = (start + usize::from(cell.row_span)).min(rows.len());
        let rows = &mut rows[start..end];
        let first = rows.first_mut().map(|row| &mut row.starts_spanning);
        let starts = first.map(|starts| std::mem::replace(starts, false));
        grow_rows(rows, height, gap, true);
        if let Some(row) = rows.first_mut() {
            row.starts_spanning = starts.unwrap_or(false);
        }
    }
    let mut sections: Vec<Part> = Vec::with_capacity(context.sections.len());
    for section in &context.sections {
        let rows = &mut rows[section.rows.clone()];
        if let Some(height) = section.height.length {
            grow_rows(rows, height, gap, false);
        }
        let gaps = gap * rows.len().saturating_sub(1) as f32;
        let size = gaps + rows.iter().map(|row| row.size).sum::<f32>();
        sections.push(Part {
            size: size.max(section.height.length.unwrap_or(0.0)),
            specified: section.height,
            starts_spanning: false,
        });
    }
    if let Some(given) = given {
        let bodies: Vec<bool> = context.sections.iter().map(|s| s.is_body).collect();
        let before: Vec<f32> = sections.iter().map(|section| section.size).collect();
        grow_sections(&mut sections, &bodies, given, context.spacing);
        for ((section, before), size) in context.sections.iter().zip(before).zip(&sections) {
            if size.size > before {
                grow_rows(&mut rows[section.rows.clone()], size.size, gap, false);
            }
        }
    }
    Heights {
        rows: rows.into_iter().map(|row| row.size).collect(),
        sections: sections.into_iter().map(|section| section.size).collect(),
    }
}

impl LayoutPassState<'_> {
    /// The heights of the rows of a table whose columns are `columns` wide, with its spacings `gap`
    /// between them, in a grid (without the spacing around it) `given` high if it is
    pub(super) fn heights_of_rows(
        &mut self,
        context: &TableContext,
        columns: &[f32],
        gap: Size<f32>,
        given: Option<f32>,
    ) -> Heights {
        let mut rows: Vec<Part> = context
            .rows
            .iter()
            .map(|row| Part {
                size: row.own_height.unwrap_or(0.0),
                specified: row.height,
                starts_spanning: false,
            })
            .collect();
        let widths: Vec<f32> = context
            .cells
            .iter()
            .map(|cell| {
                let start = usize::from(cell.column).min(columns.len());
                let end = (start + usize::from(cell.column_span)).min(columns.len());
                let gaps = gap.width * (end - start).saturating_sub(1) as f32;
                columns[start..end].iter().sum::<f32>() + gaps
            })
            .collect();
        // One cell alone in its row that is aligned by its baseline has that where it is
        let by_baseline: Vec<bool> = context
            .cells
            .iter()
            .map(|cell| self.is_aligned_by_baseline(cell))
            .collect();
        let mut aligned = vec![0u16; rows.len()];
        for (cell, _) in context
            .cells
            .iter()
            .zip(&by_baseline)
            .filter(|(_, by)| **by)
        {
            if let Some(count) = aligned.get_mut(usize::from(cell.row)) {
                *count = count.saturating_add(1);
            }
        }
        let mut baselines = vec![0.0f32; rows.len()];
        let mut cells = Vec::with_capacity(context.cells.len());
        for ((cell, width), by_baseline) in context.cells.iter().zip(widths).zip(by_baseline) {
            let row = usize::from(cell.row);
            let align = by_baseline && aligned.get(row).is_some_and(|count| *count > 1);
            let measured = self.measure_cell(cell, width, align);
            if let (Some(baseline), Some(lowest)) = (measured.baseline, baselines.get_mut(row)) {
                *lowest = lowest.max(baseline);
            }
            cells.push(measured);
        }
        let mut spanning = Vec::new();
        for (cell, measured) in context.cells.iter().zip(cells) {
            let index = usize::from(cell.row);
            let Some(row) = rows.get_mut(index) else {
                continue;
            };
            let shift = measured.baseline.map_or(0.0, |own| baselines[index] - own);
            self.shift_cell(cell.node_id, shift);
            let height = (measured.contents + shift).max(measured.given);
            if cell.row_span > 1 {
                row.starts_spanning = true;
                spanning.push((cell, height));
            } else {
                row.size = row.size.max(height);
            }
        }
        share_out(context, rows, spanning, given, gap.height)
    }

    /// The padding and border of a cell `width` wide
    fn edges_of_cell(&self, cell: NodeId, width: f32) -> Rect<f32> {
        use taffy::CoreStyle as _;
        let style = self.child_layout_style(&self.nodes[cell]);
        let padding = style.padding();
        let padding = padding.resolve_or_zero(Some(width), resolve_calc_value);
        let border = style.border();
        padding + border.resolve_or_zero(Some(width), resolve_calc_value)
    }

    /// The padding of a cell whose table is as wide as it gets, with what aligns it by its baseline
    pub(super) fn padding_of_cell(&self, cell: NodeId) -> Rect<f32> {
        use taffy::CoreStyle as _;
        let style = self.child_layout_style(&self.nodes[cell]);
        style.padding().resolve_or_zero(None, resolve_calc_value)
    }

    fn is_aligned_by_baseline(&self, cell: &TableCell) -> bool {
        let style = self.nodes[cell.node_id].style();
        style.is_some_and(|style| acss_taffy::convert::table_cell_vertical_align(style).is_none())
    }

    /// Moves the contents of a cell `shift` down from where they are without
    fn shift_cell(&mut self, cell: NodeId, shift: f32) {
        let shift = self.layout_frame().physical_rect(Rect {
            top: shift,
            ..Rect::ZERO
        });
        let node = &mut self.nodes[cell];
        if node.baseline_shift() != shift {
            let data = node.layout_data_mut();
            data.baseline_shift = shift;
            data.clear_caches();
        }
    }

    /// A cell `width` wide, with its baseline if it is to be aligned by that
    fn measure_cell(&mut self, cell: &TableCell, width: f32, align: bool) -> MeasuredCell {
        let inputs = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::ContentSize,
            axis: taffy::RequestedAxis::Vertical,
            known_dimensions: Size {
                width: Some(width),
                height: None,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: false,
            },
            parent_size: Size {
                width: Some(width),
                height: None,
            },
            available_space: Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        let node = crate::taffy_node_id(cell.node_id);
        let outer = self.cell_of_height;
        self.cell_of_height = cell.height_is_definite.then_some(cell.node_id);
        #[cfg(feature = "writing-mode")]
        let is_orthogonal = self.is_orthogonal_cell(cell.node_id);
        #[cfg(not(feature = "writing-mode"))]
        let is_orthogonal = false;
        let contents = match is_orthogonal {
            // Its lines are as long as its size says
            true => {
                let sizing_mode = SizingMode::InherentSize;
                let inputs = LayoutInput {
                    sizing_mode,
                    ..inputs
                };
                self.compute_child_layout(node, inputs).size.height
            }
            false => self.measure_contents(node, inputs).height,
        };
        self.cell_of_height = outer;
        let frame = self.layout_frame();
        let shift = frame.logical_rect(self.nodes[cell.node_id].baseline_shift());
        let contents = contents - shift.top;
        let edges = self.edges_of_cell(cell.node_id, width);
        let edges = edges.top + edges.bottom - shift.top;
        // One without contents is aligned by nothing
        let baseline = (align && contents > edges).then(|| {
            let known = self.nodes[cell.node_id].layout_data_mut().cell_baseline;
            if let Some((_, baseline)) = known.filter(|(of, _)| *of == width) {
                return baseline;
            }
            let inputs = LayoutInput {
                run_mode: RunMode::PerformLayout,
                sizing_mode: SizingMode::InherentSize,
                axis: taffy::RequestedAxis::Both,
                ..inputs
            };
            let output = self.compute_child_layout(node, inputs);
            let own = output.baselines.first.map(|baseline| baseline - shift.top);
            // One with no line has it at the bottom of its content box
            let bottom = self.edges_of_cell(cell.node_id, width).bottom;
            let baseline = own.unwrap_or(contents - bottom);
            let data = self.nodes[cell.node_id].layout_data_mut();
            data.cell_baseline = Some((width, baseline));
            baseline
        });
        let style = cell.style();
        let length = SpecifiedHeight::of(style.min_size.height.into()).length;
        let around = match style.box_sizing {
            taffy::BoxSizing::ContentBox => edges,
            taffy::BoxSizing::BorderBox => 0.0,
        };
        MeasuredCell {
            contents,
            given: length.map_or(0.0, |length| length + around),
            baseline,
        }
    }
}
