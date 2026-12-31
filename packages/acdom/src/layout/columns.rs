//! acrender: the widths of the columns of a table (CSS 2 §17.5.2, as Chrome does it), from the
//! widths of its `<col>`s and cells and, unless its layout is fixed, from the contents of the cells
use crate::layout::display::LaysOut as _;
use taffy::{
    LayoutInput, MaybeMath as _, MaybeResolve as _, ResolveOrZero as _, RunMode, SizingMode,
    prelude::*,
};

use super::table::{TableCell, TableContext, height_of_style};
use super::{LayoutPassState, resolve_calc_value};
use crate::NodeId;

/// What sizes the columns of a table besides the contents of its cells: the widths of the `<col>`s
/// and of the cells
pub(crate) struct ColumnLayout {
    /// By column: its `<col>`'s width
    columns: Vec<WidthSpec>,
    /// By cell (as `TableContext::cells`): its width
    cells: Vec<WidthSpec>,
    /// The border-spacing between two columns
    gap: f32,
    /// Whether the cells of the first row alone size them, with nothing of their contents
    /// (`table-layout: fixed`)
    is_fixed: bool,
}

/// A column's or cell's width: a length (as a border box), or a percentage (as Taffy's fraction) of
/// the table's columns with what is around it
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct WidthSpec {
    pub length: Option<f32>,
    pub percent: Option<f32>,
    pub around: f32,
    /// The `min-width` of a `<col>`
    pub least: f32,
}

impl WidthSpec {
    fn of(cell: &TableCell, is_fixed: bool) -> Self {
        let around = horizontal_extra(cell.style());
        let percent = acss_taffy::percent_of(cell.width.into_raw());
        let is_length = cell.width.tag() == taffy::CompactLength::LENGTH_TAG;
        Self {
            // (never less than its own padding and border)
            length: is_length.then(|| (cell.width.value() + around).max(cell.horizontal_edges())),
            around: if is_fixed && percent.is_some() {
                around
            } else {
                0.0
            },
            percent,
            ..Self::default()
        }
    }

    pub(super) fn is_auto(self) -> bool {
        self.length.is_none() && self.percent.is_none()
    }
}

/// A column's widths
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Column {
    /// The widest min-content width of its cells, or its length in a fixed layout
    min: f32,
    /// The widest of their lengths when it has one (it is constrained), of their max-content
    /// widths otherwise; never less than `min`
    max: f32,
    /// Its percentage, if a cell or its `<col>` has one, and what comes to it
    percent: Option<f32>,
    around: f32,
    /// A cell or its `<col>` has a length width
    constrained: bool,
}

/// The widths of a table's columns, and of its border box
pub(super) struct Widths {
    pub widths: Vec<f32>,
    pub table: f32,
}

impl ColumnLayout {
    pub(super) fn new(
        cells: &[TableCell],
        columns: &[WidthSpec],
        num_columns: u16,
        gap: f32,
        is_fixed: bool,
    ) -> Self {
        let of_column = |col| columns.get(col).copied().unwrap_or_default();
        let columns: Vec<_> = (0..usize::from(num_columns)).map(of_column).collect();
        let of_cell = |cell| WidthSpec::of(cell, is_fixed);
        let cells: Vec<_> = cells.iter().map(of_cell).collect();
        Self {
            columns,
            cells,
            gap,
            is_fixed,
        }
    }

    pub(super) fn is_fixed(&self) -> bool {
        self.is_fixed
    }

    /// The spacing between two columns
    pub(super) fn gap(&self) -> f32 {
        self.gap
    }

    /// The columns of a fixed layout: from the `<col>`s, and for the others from the cells of the
    /// first row, a width of one over several columns shared alike. The other columns are as wide
    /// as the `contents` of that row, by cell, which only a table as wide as those takes them for
    fn fixed_columns(&self, cells: &[TableCell], contents: &[f32]) -> Vec<Column> {
        let mut specs = self.columns.clone();
        let mut columns = vec![Column::default(); specs.len()];
        for (index, cell) in cells
            .iter()
            .enumerate()
            .take_while(|(_, cell)| cell.row == 0)
        {
            let start = usize::from(cell.column).min(specs.len());
            let end = (start + usize::from(cell.column_span)).min(specs.len());
            let count = (end - start).max(1) as f32;
            let gaps = self.gap * (count - 1.0);
            let spec = self.cells[index];
            let share = |width: f32| (width - gaps).max(0.0) / count;
            let content = contents.get(index).copied().unwrap_or(0.0);
            for (column, own) in columns[start..end].iter_mut().zip(&mut specs[start..end]) {
                column.max = share(content);
                if own.is_auto() {
                    *own = WidthSpec {
                        length: spec.length.map(share),
                        percent: spec.percent.map(|percent| percent / count),
                        around: spec.around / count,
                        least: own.least,
                    };
                }
            }
        }
        for (column, spec) in columns.iter_mut().zip(specs) {
            let length = spec.length;
            *column = Column {
                min: length.unwrap_or(spec.least),
                max: length.unwrap_or(column.max),
                percent: spec.percent.filter(|_| length.is_none()),
                around: spec.around,
                constrained: length.is_some(),
            };
        }
        // Percentages beyond 100% in all are cut back alike
        let percent: f32 = columns.iter().filter_map(|column| column.percent).sum();
        if percent > 1.0 {
            for percent_of_column in columns.iter_mut().filter_map(|c| c.percent.as_mut()) {
                *percent_of_column /= percent;
            }
        }
        columns
    }

    /// The columns' widths from the min-content and max-content widths of the cells (`content`,
    /// by cell). A column is as wide as its widest cell's min-content width at least, and at most
    /// (while the table is not wider) as the widest length its cells and `<col>` give it, or with
    /// no length, its cells' widest max-content width. Then the cells spanning columns widen them
    /// if they need to, narrowest spans first, as the table shares its width out over its columns
    /// ([`distribute`]).
    fn automatic_columns(&self, cells: &[TableCell], content: &[(f32, f32)]) -> Vec<Column> {
        let count = self.columns.len();
        let mut columns: Vec<Column> = self
            .columns
            .iter()
            .map(|spec| Column {
                min: spec.least,
                percent: spec.percent,
                constrained: spec.length.is_some(),
                ..Column::default()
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
            if cell.has_column_span {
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
        for (col, column) in columns.iter_mut().enumerate() {
            column.max = column.min.max(match column.constrained {
                true => lengths[col],
                false => content_max[col],
            });
        }
        cut_percentages(&mut columns);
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

/// Percentages beyond 100% in all are cut back, the last columns' first
fn cut_percentages(columns: &mut [Column]) {
    let mut percent_left = 1.0f32;
    for column in columns {
        if let Some(percent) = column.percent {
            let percent = percent.clamp(0.0, percent_left);
            percent_left -= percent;
            column.percent = Some(percent);
        }
    }
}

/// Chrome's widest table
const WIDEST: f32 = 1_000_000.0;

/// the width of the columns of a table as wide as its content (without the spacing
/// between them): their widest widths, more if a percentage width needs it (`with_percentages`), as
/// in Chrome (a column of 50% makes the columns twice as wide as it, or as the other columns
/// together, which no width is enough for where the percentages are 100%)
fn max_columns_width(columns: &[Column], with_percentages: bool) -> f32 {
    let mut width: f32 = columns.iter().map(|column| column.max).sum();
    if !with_percentages {
        return width;
    }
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
    if other_max > 0.0 {
        width = width.max(match percent_sum < 0.9999 {
            true => other_max / (1.0 - percent_sum),
            false => WIDEST,
        });
    }
    width.min(WIDEST.max(columns.iter().map(|column| column.max).sum()))
}

/// share `target` out over `columns` as the automatic table layout shares a table's
/// width out (css-tables-3 "distributing width to columns", as Chrome does it). Each column is
/// at least its minimum. Up to their guesses, columns with a percentage grow first (towards the
/// percentage of `target`), then constrained columns (towards their widest length), then the
/// others (towards their max-content width), each in proportion to how far it has to grow. Width
/// beyond that goes to the unconstrained columns in proportion to their widest widths, or failing
/// those the constrained ones, or failing those the ones with a percentage, in proportion to it.
fn distribute(target: f32, columns: &[Column]) -> Vec<f32> {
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
    let kind = |column: &Column| match (column.percent, column.constrained) {
        (Some(_), _) => Kind::Percent,
        (None, true) => Kind::Constrained,
        (None, false) => Kind::Auto,
    };
    let percent_width = |column: &Column| {
        column
            .min
            .max(column.percent.unwrap_or(0.0) * target + column.around)
    };
    // each column's width in a guess: `Kind`s up to `grown` at their target, the
    // others at their minimum
    let guess = |column: &Column, grown: Kind| -> f32 {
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
            // between the guess before and this one: the columns of this kind grow in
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
    let weight = |column: &Column| match grown {
        // (in a fixed layout with the edges of the cell)
        Kind::Percent => column.percent.unwrap_or(0.0) * target + column.around,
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

impl LayoutPassState<'_> {
    /// The widths of the columns of `table` for a layout with `inputs`. The table is as wide as its
    /// `width` says, or as its contents within the space it has, but never narrower than its
    /// columns' minimums, nor than `least`, which its captions need.
    pub(super) fn widths_of_columns(
        &mut self,
        table: NodeId,
        context: &TableContext,
        inputs: LayoutInput,
        least: f32,
    ) -> Widths {
        let layout = &context.column_layout;
        let style = &context.style;
        let parent_width = inputs.parent_size.width;
        let resolve = |size: taffy::Dimension| size.maybe_resolve(parent_width, resolve_calc_value);
        let padding = style
            .padding
            .resolve_or_zero(parent_width, resolve_calc_value);
        let border = style
            .border
            .resolve_or_zero(parent_width, resolve_calc_value);
        let frame = (padding + border).horizontal_axis_sum();
        // Its own sizes are not of a size asked of its contents alone
        let limits = self.content_limits.get(&table).copied();
        let limits = limits.unwrap_or_default();
        let own = inputs.sizing_mode == SizingMode::InherentSize;
        // The spacing around the columns is in the content box
        let spacing = if layout.columns.is_empty() {
            0.0
        } else {
            2.0 * layout.gap
        };
        let border_box_of = |width: Option<f32>| {
            width.filter(|_| own).map(|width| match style.box_sizing {
                taffy::BoxSizing::BorderBox => width,
                taffy::BoxSizing::ContentBox => width + frame - spacing,
            })
        };
        let known = inputs.known_dimensions.width;
        let given = known.or_else(|| border_box_of(resolve(style.size.width)));
        // The height gives the width by the ratio, and its limits those on the width
        let fills = style.size.width.tag() == taffy::CompactLength::STRETCH_TAG;
        let ratio = self.ratio_of_table(table);
        let ratio = ratio.filter(|_| own && given.is_none() && !fills);
        let edges = (padding + border).vertical_axis_sum() - 2.0 * context.spacing;
        let filled =
            self.filled_height_of_table(table, style, (padding + border).vertical_axis_sum());
        let height = height_of_style(style, edges, filled, &inputs);
        let by_ratio = |height: Option<f32>| {
            let around = Size {
                width: frame - spacing,
                height: edges,
            };
            Some(ratio?.width_of(height?, around))
        };
        let of_height = by_ratio(height.size.maybe_clamp(height.min, height.max));
        let given = given.or(of_height);

        let columns = match layout.is_fixed {
            true => {
                let measured = given.is_none();
                let first_row = context.cells.iter().take_while(|cell| cell.row == 0);
                let first_row = first_row.filter(|_| measured);
                let of_contents =
                    |cell: &TableCell| self.width_of_cell(cell, AvailableSpace::MaxContent);
                let contents: Vec<f32> = first_row.map(of_contents).collect();
                layout.fixed_columns(&context.cells, &contents)
            }
            false => {
                let mut contents = Vec::with_capacity(context.cells.len());
                for cell in &context.cells {
                    contents.push((
                        self.width_of_cell(cell, AvailableSpace::MinContent),
                        self.width_of_cell(cell, AvailableSpace::MaxContent),
                    ));
                }
                layout.automatic_columns(&context.cells, &contents)
            }
        };
        let gaps = layout.gap * columns.len().saturating_sub(1) as f32;
        let min: f32 = columns.iter().map(|column| column.min).sum();
        let border_box = |columns_width: f32| columns_width + gaps + frame;
        // (its margins are already taken from it)
        let room = inputs.available_space.width.into_option();
        let width = known.unwrap_or_else(|| {
            let by_percent = columns.iter().any(|column| column.percent.is_some())
                && self.counts_percentages(table, inputs);
            // A fixed layout in a part of what is around it takes all the room
            let of_around = style.size.width.into_raw().uses_percentage();
            let widest = match layout.is_fixed && of_around {
                true => WIDEST,
                false => border_box(max_columns_width(&columns, by_percent)),
            };
            let of_contents = |available| match available {
                AvailableSpace::MinContent => border_box(min),
                AvailableSpace::MaxContent => widest,
                AvailableSpace::Definite(_) => widest.maybe_min(room),
            };
            let width = given.unwrap_or_else(|| match style.size.width.tag() {
                taffy::CompactLength::STRETCH_TAG if own && room.is_some() => {
                    room.unwrap_or_default()
                }
                taffy::CompactLength::MIN_CONTENT_TAG if own => border_box(min),
                // Chrome takes no percentages for a width of the contents
                taffy::CompactLength::MAX_CONTENT_TAG if own => {
                    border_box(columns.iter().map(|column| column.max).sum())
                }
                _ => of_contents(inputs.available_space.width),
            });
            let max = limits.max.width.or(resolve(style.max_size.width.into()));
            let min = limits.min.width.or(resolve(style.min_size.width.into()));
            let (mut min, mut max) = (border_box_of(min), border_box_of(max));
            if of_height.is_none() {
                let least = by_ratio(height.min).maybe_min(max);
                let floor = min.unwrap_or(0.0).max(least.unwrap_or(0.0));
                let most = by_ratio(height.max).map(|width| width.max(floor));
                min = min.into_iter().chain(least).reduce(f32::max);
                max = max.into_iter().chain(most).reduce(f32::min);
            }
            width.maybe_min(max).maybe_max(min)
        });
        let columns_width = (width.max(least) - frame - gaps).max(min);
        let mut columns = columns;
        if layout.is_fixed {
            // The others share alike what is left, whatever the `min-width` that the table makes
            // room for
            for column in columns.iter_mut().filter(|column| !column.constrained) {
                column.max = 0.0;
                if column.percent.is_none() {
                    column.min = 0.0;
                }
            }
        }
        Widths {
            widths: distribute(columns_width, &columns),
            table: border_box(columns_width),
        }
    }

    /// Whether the columns of `table` with a percentage have a say in how wide it is by its contents.
    /// While the width of a box around it is worked out they have none in a flex or grid container
    /// or another table, as in Chrome
    fn counts_percentages(&self, table: NodeId, inputs: LayoutInput) -> bool {
        let is_laid_out =
            inputs.available_space.width.is_definite() && inputs.parent_size.width.is_some();
        let above = |id: NodeId| self.nodes[id].containing_block();
        is_laid_out
            || !std::iter::successors(above(table), |&id| above(id)).any(|id| {
                let node = &self.nodes[id];
                node.table_context().is_some()
                    || node.is_table_cell()
                    || node.taffy_display().holds_items()
            })
    }

    fn width_of_cell(&mut self, cell: &TableCell, width: AvailableSpace) -> f32 {
        self.width_in(crate::taffy_node_id(cell.node_id), width)
    }

    /// How wide `node` is in the room `width`
    pub(super) fn width_in(&mut self, node: taffy::NodeId, width: AvailableSpace) -> f32 {
        let inputs = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::InherentSize,
            axis: taffy::RequestedAxis::Horizontal,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        self.compute_child_layout(node, inputs).size.width
    }
}
