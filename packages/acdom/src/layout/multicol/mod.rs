//! acrender: multi-column layout (css-multicol-1). The content of a multi-column container is
//! laid out in one long column first, as wide as a column is, and then broken into columns: a box
//! that cannot be broken and would cross the end of a column starts the next one ([`pieces`]),
//! and every box is moved to where its column is. Boxes that span all columns (`column-span: all`)
//! are laid out on their own, and split the content into rows of columns: the one column goes on
//! as if they were not there, broken where they are.
//!
//! A box that goes on in the next column keeps one [`Layout`], as high as its parts together (as
//! `offsetHeight` and `clientHeight` of the one long column have it), at the place of its first
//! part; [`Fragment`]s tell where the parts are, and what paints, hits or measures the box itself
//! goes by those. The lines of an inline root that goes on are placed in their columns when it is
//! broken into lines again ([`LinePlaces`]), and what is in a box is placed from its first part.
//!
//! Boxes laid out before are not laid out again when Taffy has them in its cache, and expects
//! their contents where they were in the one column: `LayoutData::strip` keeps that layout, and
//! [`LayoutPassState::join_columns`] puts it back before the content is laid out again.
//!
//! What is not broken, unlike in Chrome: a table with anything in it, a multi-column container in
//! a column, and what is in another writing mode; what is in one starts the next column whole.

mod pieces;
#[cfg(test)]
mod tests;

use crate::layout::display::LaysOut as _;
use crate::maps::HashMap;
use std::cell::{Ref, RefCell};

use acss::properties::keywords::{
    BoxDecorationBreak, BreakAfter, BreakBefore, BreakInside, Clear, ColumnFill, ColumnSpan,
    ColumnWrap, Float, Overflow,
};
use acss::values::calc::ComputedLp;
use acss::values::flex::GapOf;
use acss::values::scroll::AutoOrOf;
use taffy::{
    AvailableSpace, CoreStyle as _, LayoutInput, LayoutOutput, LayoutPartialTree as _, Line,
    MaybeMath as _, MaybeResolve as _, NodeId, Point, Rect, RequestedAxis, ResolveOrZero as _,
    RunMode, Size, SizingMode,
};

pub(super) use self::pieces::{Band, BandKind};
use self::pieces::{
    Break, Column, Grid, Inside, Lined, Lines, MOST_ROWS, Piece, Role, Shape, Wanted, fill_columns,
};
use super::display::{Display, DisplayInside, DisplayOutside};
use super::text_box::Trim;
use super::{LayoutPassState, resolve_calc_value};
use crate::node::{Node, TextBrush};
use crate::{dom_node_id, taffy_node_id};

/// The part of a box in one column, in the axes of the layout that placed the box
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fragment {
    /// Where it starts and ends down the box, as high as all its parts together
    pub start: f32,
    pub end: f32,
    /// How far from where that would be it is
    pub moved: Point<f32>,
}

/// The part of a box in one column as it is seen, in physical coordinates from the box's own place
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    /// Its area of the box, as large as all its parts together
    pub area: Rect<f32>,
    /// How far from there it is
    pub moved: Point<f32>,
}

impl Part {
    /// Where it is
    pub fn place(&self) -> Rect<f32> {
        Rect {
            left: self.area.left + self.moved.x,
            right: self.area.right + self.moved.x,
            top: self.area.top + self.moved.y,
            bottom: self.area.bottom + self.moved.y,
        }
    }

    /// The point of the box that is seen at `(x, y)`, if this part is
    pub fn seen_at(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let place = self.place();
        let inside =
            (place.left..place.right).contains(&x) && (place.top..place.bottom).contains(&y);
        inside.then_some((x - self.moved.x, y - self.moved.y))
    }
}

/// The parts of a box of (physical) `size`, `fragments` in the axes of `placer`
pub(crate) fn physical_parts(
    fragments: &[Fragment],
    placer: acss_taffy::Frame,
    size: Size<f32>,
) -> impl Iterator<Item = Part> + '_ {
    fragments.iter().map(move |fragment| {
        let Fragment { start, end, moved } = *fragment;
        if !placer.is_vertical() {
            return Part {
                area: Rect {
                    left: 0.0,
                    right: size.width,
                    top: start,
                    bottom: end,
                },
                moved,
            };
        }
        let (left, right, x) = match placer.is_vertical_lr() {
            true => (start, end, moved.y),
            false => (size.width - end, size.width - start, -moved.y),
        };
        Part {
            area: Rect {
                left,
                right,
                top: 0.0,
                bottom: size.height,
            },
            moved: Point { x, y: moved.x },
        }
    })
}

impl crate::BaseDocument {
    /// The parts of `node` in the columns it is in, before rounding; none for a box in one piece
    pub fn parts_of(&self, node: &Node) -> Vec<Part> {
        let fragments = node.fragments();
        if fragments.is_empty() {
            return Vec::new();
        }
        let (_, layout) = self.physical_unrounded_geometry(node.id);
        physical_parts(fragments, self.frame_around(node), layout.size).collect()
    }

    /// How much further than its padding box the content of `node` goes, were its parts in all
    /// columns one under the other; none for a box in one piece
    pub fn overflow_in_one_column(&self, node: &Node) -> Option<Size<f32>> {
        let data = node.try_layout_data()?;
        let strip = data.strip.as_ref().filter(|_| data.fragments.is_some())?;
        let beyond = Size {
            width: strip.scroll_width(),
            height: strip.scroll_height(),
        };
        Some(match self.frame_around(node).is_vertical() {
            true => beyond.transpose(),
            false => beyond,
        })
    }

    /// The axes of the box that places `node`
    #[cfg(feature = "writing-mode")]
    fn frame_around(&self, node: &Node) -> acss_taffy::Frame {
        (node.containing_block()).map_or(acss_taffy::Frame::default(), |block| {
            self.nodes[block].layout_data().writing_mode
        })
    }

    #[cfg(not(feature = "writing-mode"))]
    #[allow(clippy::unused_self, reason = "the same method with writing modes")]
    fn frame_around(&self, _: &Node) -> acss_taffy::Frame {
        acss_taffy::Frame::default()
    }
}

/// How many places for rules there are at most between the columns of a container, whatever lines they
/// are in
const MOST_RULES: usize = 200_000;

/// The columns of a multi-column container, for the rules between them, in the axes of its own writing
/// mode from its border box
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Columns {
    /// What there is down the container
    pub(super) bands: Vec<Band>,
    /// The boxes in the container that were laid out without what spans all columns in them
    around: Vec<crate::NodeId>,
    /// Where the first column is from where the lines start, how wide the columns are and their gaps
    pub(super) first: f32,
    pub(super) width: f32,
    pub(super) gap: f32,
    /// How many columns a line has room for
    pub(super) count: usize,
    /// How many there are rules between with `rule-visibility-items: all`
    pub(super) all: usize,
}

/// The content of a multi-column container while it is laid out in one column
pub(crate) struct ColumnFlow {
    container: crate::NodeId,
    /// The children that are laid out of the boxes that have others too: those that span all
    /// columns are not laid out with the others
    children: HashMap<crate::NodeId, RefCell<Vec<crate::NodeId>>>,
    /// The first of the children after some that span all columns
    after: Vec<crate::NodeId>,
}

/// Boxes next to each other that span all columns
struct Spanners {
    parent: crate::NodeId,
    nodes: Vec<crate::NodeId>,
}

/// What is in the content of a container that spans all columns
#[derive(Default)]
struct Spanning {
    groups: Vec<Spanners>,
    /// The boxes in the container they are in, and the boxes around those
    around: Vec<crate::NodeId>,
}

/// How far the lines of an inline root are from where they were broken, for the time it is broken
/// into lines again
pub(crate) struct LinePlaces {
    pub root: crate::NodeId,
    pub moved: Vec<Point<f32>>,
}

/// Where a row of columns is, and how its columns follow each other
struct Row {
    lines: Lined,
    /// Where the first column starts, and how much further each next one does
    start: f64,
    step: f64,
}

/// Where the columns are
struct Places {
    shape: Shape,
    rows: Vec<Row>,
}

impl Places {
    /// Where what is at `y` down the one column is seen
    fn place(&self, y: f64) -> (f64, f64) {
        self.place_in(self.shape.of(y), y)
    }

    /// The same, but of what is after all there is, at the end of a column and not in the next
    fn place_after(&self, y: f64, is_after: bool) -> (f64, f64) {
        let column = self.shape.of(y);
        let at_start = y <= self.shape.start(column) + 1.0 / 64.0;
        match column.index.checked_sub(1).filter(|_| is_after && at_start) {
            Some(index) => self.place_in(Column { index, ..column }, y),
            None => self.place_in(column, y),
        }
    }

    fn place_in(&self, column: Column, y: f64) -> (f64, f64) {
        let Some(row) = self.rows.get(column.row).or(self.rows.last()) else {
            return (0.0, y);
        };
        let (line, index) = self.shape.line(column);
        (
            row.start + index as f64 * row.step,
            row.lines.top_of(line) + y - self.shape.start(column),
        )
    }
}

struct Style {
    count: Option<usize>,
    width: Option<f32>,
    gap: Option<ComputedLp>,
    zoom: f32,
    /// The width of the `normal` gap
    em: f32,
    in_order: bool,
    /// The height the columns are to have, and how far apart lines of them are
    height: Option<f64>,
    row_gap: Option<ComputedLp>,
    wrap: ColumnWrap,
}

impl Style {
    /// The lines the columns are in, when those are not as high as what is in them: `height` is that
    /// of the content of the container, and `limit` that it can have
    fn grid(&self, height: Option<f64>, limit: Option<f64>) -> Option<Grid> {
        let wraps = match self.wrap {
            ColumnWrap::Auto => self.height.is_some(),
            ColumnWrap::Wrap => true,
            ColumnWrap::Nowrap => false,
        };
        let gap = self.gap_of(self.row_gap.as_ref(), height.map(|height| height as f32));
        Some(Grid {
            height: self.height.or(limit.filter(|_| wraps))?,
            gap: f64::from(gap),
            wraps,
        })
    }

    /// How many columns there are in `room`, how wide they are and how far apart
    fn columns_in(&self, room: f32) -> (usize, f32, f32) {
        let gap = self.gap_in(Some(room));
        let fitting = |width: f32| {
            let fitting = ((room + gap) / (width.max(1.0) + gap)).floor();
            (fitting.max(1.0) as usize).min(self.count.unwrap_or(usize::MAX))
        };
        let count = match (self.width, self.count) {
            (Some(width), _) => fitting(width),
            (None, count) => count.unwrap_or(1),
        };
        let width = (room + gap) / count as f32 - gap;
        (count, width.max(0.0), gap)
    }

    fn gap_in(&self, room: Option<f32>) -> f32 {
        self.gap_of(self.gap.as_ref(), room)
    }

    fn gap_of(&self, gap: Option<&ComputedLp>, room: Option<f32>) -> f32 {
        let of = room.unwrap_or(0.0);
        gap.map_or(self.em, |gap| {
            crate::css_values::resolve(gap, of, self.zoom).max(0.0)
        })
    }
}

impl Node {
    /// How wide the columns of the box are in `room`, with their gaps, when nothing is in them
    pub(crate) fn width_of_empty_columns(&self, room: AvailableSpace) -> Option<f32> {
        let style = self.multicol_style().filter(|_| self.is_multicol())?;
        let count = style.count.unwrap_or(1) as f32;
        let most = style.width.unwrap_or(0.0) * count + style.gap_in(None) * (count - 1.0);
        let least = match style.width {
            Some(_) => 0.0,
            None => most,
        };
        Some(match room {
            AvailableSpace::MinContent => least,
            AvailableSpace::Definite(room) => room.min(most).max(least),
            AvailableSpace::MaxContent => most,
        })
    }

    /// Whether the content of the box is in columns
    pub(crate) fn is_multicol(&self) -> bool {
        let Some(style) = self.style() else {
            return false;
        };
        if matches!(style.groups.column_count(), AutoOrOf::Auto)
            && matches!(style.groups.column_width(), AutoOrOf::Auto)
            && matches!(style.groups.column_height(), AutoOrOf::Auto)
        {
            return false;
        }
        let display = Display::from_acss(*style.groups.display());
        let holds_blocks = match display.inside() {
            _ if self.is_table_cell() => true,
            DisplayInside::Flow => display.outside() == DisplayOutside::Block,
            DisplayInside::FlowRoot => true,
            _ => false,
        };
        holds_blocks
            && !self.flags.is_table_root()
            && self.element_data().is_some_and(|element| {
                !super::replaced::is_replaced_element(element)
                    && !matches!(
                        &*element.name.local,
                        "input" | "select" | "textarea" | "button"
                    )
            })
    }

    /// The parts of the box in the columns it is in, when it is in more than one
    pub fn fragments(&self) -> &[Fragment] {
        let data = self.try_layout_data();
        data.and_then(|data| data.fragments.as_deref())
            .unwrap_or_default()
    }

    fn multicol_style(&self) -> Option<Style> {
        let style = self.style()?;
        let zoom = style.effective_zoom();
        let gap = |gap: &GapOf<ComputedLp>| match gap {
            GapOf::Normal => None,
            GapOf::Lp(gap) => Some(gap.clone()),
        };
        Some(Style {
            count: match style.groups.column_count() {
                AutoOrOf::Auto => None,
                AutoOrOf::Value(count) => usize::try_from(count.0).ok().map(|count| count.max(1)),
            },
            width: match style.groups.column_width() {
                AutoOrOf::Auto => None,
                AutoOrOf::Value(width) => Some(width.0 * zoom),
            },
            gap: gap(style.groups.column_gap()),
            zoom,
            em: crate::acss_to_parley::font_size(style),
            in_order: *style.groups.column_fill() == ColumnFill::Auto,
            height: match style.groups.column_height() {
                AutoOrOf::Auto => None,
                AutoOrOf::Value(height) => Some(f64::from(height.0 * zoom)),
            },
            row_gap: gap(style.groups.row_gap()),
            wrap: *style.groups.column_wrap(),
        })
    }
}

/// The edges and the limits of a multi-column container, in its own axes
struct Frame {
    /// Padding and border, and a scrollbar's room
    inset: Rect<f32>,
    border: Rect<f32>,
    padding: Rect<f32>,
    size: Size<Option<f32>>,
    min: Size<Option<f32>>,
    max: Size<Option<f32>>,
    rtl: bool,
    scrolls: bool,
}

impl LayoutPassState<'_> {
    fn frame_of(&self, node_id: NodeId, inputs: LayoutInput) -> Frame {
        let style = self.get_core_container_style(node_id);
        let parent = inputs.parent_size;
        let padding = style
            .padding()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let inset = padding + border;
        let edges = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => inset.sum_axes(),
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let ratio = style.aspect_ratio();
        let min = style.min_size().maybe_resolve(parent, resolve_calc_value);
        let min = min.maybe_add(edges);
        let max = style.max_size().maybe_resolve(parent, resolve_calc_value);
        let max = max.maybe_add(edges);
        let size = style.size().maybe_resolve(parent, resolve_calc_value);
        let size = size.maybe_apply_aspect_ratio(ratio).maybe_add(edges);
        let overflow = style.overflow();
        let sized = inputs.sizing_mode == SizingMode::InherentSize;
        Frame {
            inset,
            border,
            padding,
            size: if sized {
                size.maybe_clamp(min, max)
            } else {
                Size::NONE
            },
            min: if sized { min } else { Size::NONE },
            max: if sized { max } else { Size::NONE },
            rtl: style.direction().is_rtl(),
            scrolls: overflow.x.is_scroll_container() || overflow.y.is_scroll_container(),
        }
    }

    pub(crate) fn compute_multicol_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let id = dom_node_id(node_id);
        let Some(style) = self.nodes[id].multicol_style() else {
            return LayoutOutput::HIDDEN;
        };
        let before = self.join_columns(id);
        // (what is in it is in one column again: see `LayoutData::disturbed`)
        self.disturbances += u64::from(before.is_some());
        let spanning = self.spanning_in(id);
        // (Taffy knows some of them as they were with what now spans all columns in them)
        if before.is_none_or(|before| before.around != spanning.around) {
            for &node in &spanning.around {
                self.nodes[node].clear_layout_cache();
            }
        }
        let frame = self.frame_of(node_id, inputs);
        let edges = frame.inset.sum_axes();
        let known = inputs.known_dimensions.or(frame.size);
        let width = known.width.unwrap_or_else(|| {
            self.width_of_columns(node_id, inputs, &style, &spanning, edges.width)
                .maybe_clamp(frame.min.width, frame.max.width)
        });
        let width = width.max(edges.width);
        if inputs.run_mode == RunMode::ComputeSize {
            if inputs.axis == RequestedAxis::Horizontal {
                return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
            }
            if let Some(height) = known.height {
                let height = height.max(edges.height);
                return LayoutOutput::from_outer_size(Size { width, height });
            }
        }
        // Measuring moves what is in it too (see `LayoutData::disturbed`)
        self.disturbances += 1;

        let room = width - edges.width;
        let (count, column, gap) = style.columns_in(room);
        let inner = |height: f32| f64::from((height - edges.height).max(0.0));
        let height = known.height.map(inner);
        let limit = height.or(frame.max.height.map(inner));
        let grid = style.grid(height, limit);

        let mut output = LayoutOutput::from_outer_size(Size { width, height: 0.0 });
        let mut columns = Columns {
            bands: Vec::new(),
            around: spanning.around.clone(),
            first: match frame.rtl {
                true => frame.inset.right,
                false => frame.inset.left,
            },
            width: column,
            gap,
            count,
            all: 1,
        };
        let basis = self.basis_of_height;
        if let Some(height) = height {
            self.basis_of_height = Some((id, height as f32));
        }
        let mut strips = Vec::new();
        for spanners in &spanning.groups {
            self.column_flows.push(spanners.flow(id));
            let strip = self.lay_out_strip(node_id, inputs, Some(room + edges.width));
            strips.push(strip);
            self.column_flows.pop();
        }
        self.column_flows.push(self.flow_without(id, &spanning));
        let mut strip = self.lay_out_strip(node_id, inputs, Some(column + edges.width));
        let mut root = self.pieces_of_strip(id, frame.inset, &strip, &spanning, &strips);
        self.column_flows.pop();
        self.basis_of_height = basis;

        let wanted = Wanted {
            count,
            limit,
            in_order: style.in_order,
            grid,
        };
        let filled = fill_columns(&mut root, &wanted, &|node, placed| {
            self.comes_before(node, placed)
        });
        let (used, high) = (filled.used, filled.height);
        let outer = known.height.unwrap_or(high as f32 + edges.height);
        let outer = outer.maybe_clamp(frame.min.height, frame.max.height);
        let free = outer.max(edges.height) - edges.height - high as f32;
        let pushed = self.push_of_columns(id, free);
        let mut places = Places {
            shape: filled.shape,
            rows: Vec::new(),
        };
        let step = f64::from(column + gap);
        for index in 0..filled.trace.rows.len() {
            let spans = index % 2 == 1;
            let lines = filled.rows.get(index).copied().unwrap_or_default();
            let from = f64::from(frame.inset.top) + pushed;
            let top = from + lines.top;
            places.rows.push(Row {
                lines: Lined {
                    top,
                    from: from + lines.from,
                    ..lines
                },
                start: match frame.rtl && !spans {
                    true => f64::from(room - column),
                    false => 0.0,
                },
                step: if frame.rtl { -step } else { step },
            });
        }
        let from = frame.inset.top + pushed as f32;
        columns.bands = filled.bands;
        let most = (MOST_RULES / columns.bands.len().max(1)).max(1);
        columns.count = count.min(most);
        // (columns that are only as many as have room are not missed)
        let asked = style.count.map_or(1, |_| columns.count);
        columns.all = asked;
        for band in &mut columns.bands {
            if let BandKind::Columns(count) = &mut band.kind {
                *count = (*count).min(most);
                columns.all = columns.all.max(*count);
            }
        }
        for band in &mut columns.bands {
            (band.top, band.end) = (band.top + from, band.end + from);
        }
        // (the rules of the last row go down to the end of a box with a height of its own)
        if let (Some(height), None, Some(last)) = (height, wanted.grid, columns.bands.last_mut())
            && matches!(last.kind, BandKind::Columns(_))
        {
            last.end = last.end.max(height as f32 + frame.inset.top);
        }
        let from_top = f64::from(frame.inset.top);
        let mut place_candidates = |strip: &mut LayoutOutput, root: &Piece| {
            for candidate in strip.oof_candidates.as_mut_slice() {
                let area = &mut candidate.static_position.y.area;
                let at = f64::from(area.start) - from_top;
                let before = |node| self.comes_before(node, dom_node_id(candidate.node));
                let is_after = root.is_after(at, &before);
                let (x, y) = places.place_after(root.moved(at, &before), is_after);
                let high = area.end - area.start;
                (area.start, area.end) = (y as f32, y as f32 + high);
                let across = &mut candidate.static_position.x.area;
                across.start += x as f32;
                across.end += x as f32;
            }
            output.oof_candidates.append(&mut strip.oof_candidates);
        };
        place_candidates(&mut strip, &root);
        for (index, strip) in strips.iter_mut().enumerate() {
            if let Some(group) = root.spanner(index) {
                place_candidates(strip, group);
            }
        }
        let reach = match inputs.run_mode {
            RunMode::PerformLayout => {
                self.settle_strip(id, &root, &places, frame.inset, frame.border)
            }
            _ => None,
        };
        let baseline = strip.baselines.first.map(|baseline| {
            let (_, y) = places.place(root.moved(f64::from(baseline) - from_top, &|_| true));
            y as f32
        });
        let of_columns =
            |is_last| self.baseline_of_columns(&self.nodes[id], &root, &places, is_last);
        output.baselines = taffy::Baselines {
            first: of_columns(false).or(baseline),
            last: of_columns(true).or(baseline),
        };
        output.oof_positioning_area = strip.oof_positioning_area;

        let content = high as f32 + edges.height;
        let height = known
            .height
            .unwrap_or(content)
            .maybe_clamp(frame.min.height, frame.max.height)
            .max(edges.height);
        output.size.height = match inputs.known_dimensions.height {
            Some(height) => height.max(edges.height),
            None => height,
        };
        if let Some(area) = &mut output.oof_positioning_area {
            area.size = output.size - frame.border.sum_axes();
        }
        if inputs.run_mode == RunMode::PerformLayout {
            // where the lines are in the box, which is as high as its columns
            let element = self.nodes[id].element_data_mut();
            if let Some(text) = element.and_then(|element| element.inline_layout_data.as_mut()) {
                text.content_size.height = output.size.height - edges.height;
            }
            let padding = frame.padding;
            let mut rect = Rect {
                left: 0.0,
                right: room + padding.left,
                top: 0.0,
                bottom: (used + pushed) as f32 + padding.top,
            };
            if let Some(reach) = reach {
                rect = rect.union(reach);
            }
            if frame.scrolls {
                rect.right += padding.right;
                rect.bottom += padding.bottom;
                rect.left = if frame.rtl { rect.left } else { 0.0 };
                rect.top = 0.0;
            }
            output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
                rect,
                Point {
                    x: frame.scrolls && frame.rtl,
                    y: false,
                },
            );
        }
        self.nodes[id].layout_data_mut().columns = Some(Box::new(columns));
        output
    }

    /// How far down `align-content` puts the columns of `id` in what they leave `free`
    fn push_of_columns(&self, id: crate::NodeId, free: f32) -> f64 {
        let style = self.layout_style_of(&self.nodes[id]);
        let align = taffy::BlockContainerStyle::align_content(&style);
        match align.keyword() {
            taffy::AlignContentKeyword::Normal => 0.0,
            _ => f64::from(taffy::compute_block_align_content_offset(align, free)),
        }
    }

    /// The highest first baseline of the columns of the first row that has one, or the lowest last one of
    /// those of the last
    fn baseline_of_columns(
        &self,
        columns: &Node,
        root: &Piece,
        places: &Places,
        is_last: bool,
    ) -> Option<f32> {
        let mut baselines = Vec::new();
        self.collect_baselines(columns, root, is_last, &mut baselines);
        if is_last {
            baselines.reverse();
        }
        // The first that each column has, from the start or the end of it
        let mut of_columns: Vec<(Column, f64)> = Vec::new();
        for (inside, below) in baselines {
            let column = places.shape.of(inside);
            if of_columns.iter().all(|(known, _)| *known != column) {
                of_columns.push((column, places.place(inside).1 + below));
            }
        }
        let rows = of_columns.iter().map(|(column, _)| column.row);
        let row = if is_last { rows.max() } else { rows.min() };
        let in_row = of_columns.iter().filter(|own| Some(own.0.row) == row);
        let found = in_row.map(|own| own.1).reduce(match is_last {
            true => f64::max,
            false => f64::min,
        });
        found.map(|found| found as f32)
    }

    /// Those of what is in `piece`, the first or the last of each box: a place in its column that is above the
    /// baseline, which may be on the edge that the next column starts at, and how far under that place it is
    fn collect_baselines(
        &self,
        columns: &Node,
        piece: &Piece,
        is_last: bool,
        baselines: &mut Vec<(f64, f64)>,
    ) {
        match &piece.inside {
            Inside::Lines(lines) => {
                let own = lines.baselines.iter().zip(&lines.pushed);
                baselines.extend(own.map(|(baseline, pushed)| {
                    let baseline = piece.at + baseline + pushed;
                    let inside = (baseline - 1.0 / 64.0).max(piece.at.min(baseline));
                    (inside, baseline - inside)
                }));
            }
            Inside::Stacked(pieces) | Inside::Beside(pieces) => {
                for piece in pieces {
                    if matches!(piece.role, Role::Flow | Role::Spanner) {
                        crate::with_stack(|| {
                            self.collect_baselines(columns, piece, is_last, baselines)
                        });
                    }
                }
            }
            Inside::Whole => {
                let own = piece
                    .node
                    .and_then(|id| self.baseline_along(columns, id, piece.height as f32, is_last));
                baselines.extend(own.map(|own| (piece.at, f64::from(own))));
            }
        }
    }

    /// The width of a container that is as wide as its content (css-multicol-1 §3.4, as Chrome)
    fn width_of_columns(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        style: &Style,
        spanning: &Spanning,
        edges: f32,
    ) -> f32 {
        let id = dom_node_id(node_id);
        let mut content = |available: AvailableSpace, spanners: Option<&Spanners>| {
            self.column_flows.push(match spanners {
                Some(spanners) => spanners.flow(id),
                None => self.flow_without(id, spanning),
            });
            let measure = LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                available_space: Size {
                    width: available,
                    ..inputs.available_space
                },
                ..inputs
            };
            let width = self.lay_out_strip(node_id, measure, None).size.width;
            self.column_flows.pop();
            (width - edges).max(0.0)
        };
        let count = style.count.unwrap_or(1) as f32;
        let gaps = style.gap_in(None) * (count - 1.0);
        let mut width_for = |available: AvailableSpace| {
            let content_width = content(available, None);
            let width = match (style.width, available) {
                (Some(width), AvailableSpace::MinContent) => content_width.min(width),
                (width, _) => content_width.max(width.unwrap_or(0.0)) * count + gaps,
            };
            let spanners = spanning.groups.iter();
            spanners.fold(width, |width, spanners| {
                width.max(content(available, Some(spanners)))
            })
        };
        let width = match inputs.available_space.width {
            AvailableSpace::MinContent => width_for(AvailableSpace::MinContent),
            available => {
                let least = width_for(AvailableSpace::MinContent);
                let most = width_for(AvailableSpace::MaxContent);
                match available {
                    AvailableSpace::Definite(room) => (room - edges).min(most).max(least),
                    _ => most.max(least),
                }
            }
        };
        width + edges
    }

    /// What spans all columns in the content of the container `id`: boxes in its flow, or in that
    /// of a block in it that is only a part of the flow (css-multicol-1 §6.1)
    fn spanning_in(&self, id: crate::NodeId) -> Spanning {
        let mut spanning = Spanning::default();
        self.find_spanners(id, &mut spanning);
        spanning.around.retain(|&node| node != id);
        spanning
    }

    /// Whether there are any in `parent`
    fn find_spanners(&self, parent: crate::NodeId, spanning: &mut Spanning) -> bool {
        let node = &self.nodes[parent];
        if node.flags.is_inline_root() {
            return false;
        }
        let mut found = false;
        let mut follows = false;
        let children = node.layout_children.borrow();
        for &id in children.as_deref().unwrap_or_default() {
            let child = &self.nodes[id];
            // (what is out of the flow is between nothing)
            let Some(style) = child.style().filter(|_| !child.is_out_of_flow()) else {
                continue;
            };
            let floats = *style.groups.float() != Float::None;
            if *style.groups.column_span() == ColumnSpan::All && !floats {
                let groups = spanning.groups.len();
                match spanning.groups.last_mut().filter(|_| follows) {
                    Some(group) => group.nodes.push(id),
                    None if groups < MOST_ROWS / 2 => {
                        spanning.groups.push(Spanners {
                            parent,
                            nodes: vec![id],
                        });
                    }
                    None => continue,
                }
                (found, follows) = (true, true);
                continue;
            }
            follows = false;
            let goes_on = !floats
                && child.taffy_display() == taffy::Display::Block
                && !acss_taffy::convert::containing_block_claims(style).fixed
                && !self.is_whole(child)
                && self.layout_axes(id) == self.layout_axes(parent);
            if goes_on {
                found |= crate::with_stack(|| self.find_spanners(id, spanning));
            }
        }
        if found {
            spanning.around.push(parent);
        }
        found
    }

    /// The content of the container `id` but what spans all columns
    fn flow_without(&self, id: crate::NodeId, spanning: &Spanning) -> ColumnFlow {
        let mut children = HashMap::default();
        let mut after = Vec::new();
        for group in &spanning.groups {
            let siblings = self.nodes[group.parent].layout_children.borrow();
            let siblings = siblings.as_deref().unwrap_or_default().iter();
            let mut following = siblings.skip_while(|child| Some(*child) != group.nodes.last());
            after.extend(following.nth(1).copied());
            let of_parent = children.entry(group.parent).or_insert_with(|| {
                let children = self.nodes[group.parent].layout_children.borrow();
                RefCell::new(children.as_deref().unwrap_or_default().to_vec())
            });
            of_parent
                .get_mut()
                .retain(|child| !group.nodes.contains(child));
        }
        ColumnFlow {
            container: id,
            children,
            after,
        }
    }

    /// Lays the content out in one column, the container `width` wide
    fn lay_out_strip(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        width: Option<f32>,
    ) -> LayoutOutput {
        let inputs = LayoutInput {
            sizing_mode: SizingMode::ContentSize,
            known_dimensions: Size {
                width,
                height: None,
            },
            available_space: Size {
                width: width.map_or(inputs.available_space.width, AvailableSpace::Definite),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
            run_mode: match width {
                Some(_) => RunMode::PerformLayout,
                None => inputs.run_mode,
            },
            axis: match width {
                Some(_) => RequestedAxis::Both,
                None => inputs.axis,
            },
            ..inputs
        };
        match self.nodes[dom_node_id(node_id)].flags.is_inline_root() {
            true => self.compute_inline_layout(dom_node_id(node_id), inputs, None),
            false => self.compute_blocks(node_id, inputs, None),
        }
    }

    /// Whether `node`'s content is laid out in one column at the moment
    pub(crate) fn is_in_one_column(&self, node: crate::NodeId) -> bool {
        (self.column_flows.last()).is_some_and(|flow| flow.container == node)
    }

    /// Whether `node` is the first box after one that spans all columns
    pub(crate) fn follows_spanner(&self, node: crate::NodeId) -> bool {
        (self.column_flows.last()).is_some_and(|flow| flow.after.contains(&node))
    }

    /// The children of `node` that are laid out at the moment, when not all of them are
    pub(crate) fn children_in_flow(&self, node: crate::NodeId) -> Option<Ref<'_, [crate::NodeId]>> {
        let children = self.column_flows.last()?.children.get(&node)?;
        Some(Ref::map(children.borrow(), Vec::as_slice))
    }

    /// Puts what is in the columns of `container` back where it was in one column; what its
    /// columns were
    pub(crate) fn join_columns(&mut self, container: crate::NodeId) -> Option<Box<Columns>> {
        let data = self.nodes[container].try_layout_data_mut();
        let columns = data.and_then(|data| data.columns.take())?;
        for child in self.placed_by(container) {
            self.join_part(child);
        }
        Some(columns)
    }

    /// Lays a box out that was a multi-column container and is not any more
    pub(crate) fn leave_columns(&mut self, container: crate::NodeId) {
        let Some(columns) = self.join_columns(container) else {
            return;
        };
        for node in columns.around {
            if self.nodes.contains_key(node) {
                self.nodes[node].clear_layout_cache();
            }
        }
    }

    fn placed_by(&self, node: crate::NodeId) -> Vec<crate::NodeId> {
        let node = &self.nodes[node];
        let children = node.layout_children.borrow();
        let mut children = children.as_deref().unwrap_or_default().to_vec();
        let legend = self.fieldset_frame(node.id).map(|frame| frame.legend);
        children.retain(|&child| Some(child) != legend);
        children.extend(node.hoisted_children.borrow().iter().copied());
        children.retain(|&child| self.nodes.contains_key(child));
        children
    }

    /// Whether lines in it or in what is in it have to be broken again
    fn join_part(&mut self, id: crate::NodeId) -> bool {
        let Some(data) = self.nodes[id].try_layout_data_mut() else {
            return false;
        };
        let Some(strip) = data.strip.take() else {
            return false;
        };
        data.unrounded_layout = *strip;
        data.fragments = None;
        // (what is in its own columns stays there)
        if data.columns.is_some() {
            return false;
        }
        let mut broken = std::mem::take(&mut data.lines_moved);
        for child in self.placed_by(id) {
            broken |= crate::with_stack(|| self.join_part(child));
        }
        if broken {
            self.nodes[id].clear_layout_cache();
        }
        broken
    }
}

impl Spanners {
    /// They alone, as the content of `container`
    fn flow(&self, container: crate::NodeId) -> ColumnFlow {
        ColumnFlow {
            container,
            children: HashMap::from_iter([(container, RefCell::new(self.nodes.clone()))]),
            after: Vec::new(),
        }
    }
}

/// Finding the pieces
impl LayoutPassState<'_> {
    fn pieces_of_strip(
        &self,
        id: crate::NodeId,
        inset: Rect<f32>,
        strip: &LayoutOutput,
        spanning: &Spanning,
        strips: &[LayoutOutput],
    ) -> Piece {
        let height_in =
            |strip: &LayoutOutput| f64::from(strip.size.height - inset.top - inset.bottom);
        let height = height_in(strip);
        let mut root = Piece {
            height,
            ..Piece::default()
        };
        let top = f64::from(inset.top);
        if self.nodes[id].flags.is_inline_root() {
            let mut lines = self.lines_of(id, &RefCell::default());
            for line in &mut lines.at {
                *line = (line.0 - top, line.1 - top);
            }
            for float in &mut lines.floats {
                float.top -= top;
            }
            root.inside = Inside::Lines(lines);
            root.measure();
            return root;
        }
        let groups = (spanning.groups.iter().zip(strips).enumerate())
            .map(|(index, (group, strip))| {
                let pieces = (group.nodes.iter())
                    .map(|&node| {
                        let layout = self.nodes[node].unrounded_layout();
                        Piece {
                            node: Some(node),
                            top: f64::from(layout.location.y - inset.top),
                            height: f64::from(layout.size.height),
                            ..Piece::default()
                        }
                    })
                    .collect();
                let first = group.nodes.first().copied();
                (first, (index, height_in(strip), pieces))
            })
            .filter_map(|(first, group)| Some((first?, group)))
            .collect();
        let spanners = RefCell::new(Spanned { groups, met: false });
        let mut pieces = self.pieces_in(id, top, &spanners);
        for piece in &mut pieces {
            piece.top -= top;
            piece.next = piece.next.map(|next| next - top);
        }
        root.inside = Inside::Stacked(pieces);
        root.keep_start();
        root.measure();
        root
    }

    /// The boxes in the flow of `parent`, whose content starts at `top`
    fn pieces_in(
        &self,
        parent: crate::NodeId,
        top: f64,
        spanners: &RefCell<Spanned>,
    ) -> Vec<Piece> {
        let mut pieces: Vec<Piece> = Vec::new();
        let children = self.nodes[parent].layout_children.borrow();
        let in_flow = self.children_in_flow(parent);
        let laid_out = |child: &crate::NodeId| {
            in_flow
                .as_ref()
                .is_none_or(|in_flow| in_flow.contains(child))
        };
        let legend = self.fieldset_frame(parent).map(|frame| frame.legend);
        for child in children.as_deref().unwrap_or_default() {
            if Some(*child) == legend {
                continue;
            }
            if laid_out(child) {
                pieces.extend(crate::with_stack(|| {
                    self.piece_of(*child, parent, spanners)
                }));
            } else if let Some((index, height, inside)) = spanners.borrow_mut().take(child) {
                let before = pieces.iter().rfind(|piece| piece.role == Role::Flow);
                pieces.push(Piece {
                    top: before.map_or(top, |piece| piece.top + piece.height),
                    height,
                    role: Role::Spanner,
                    spanner: Some(index),
                    inside: Inside::Stacked(inside),
                    ..Piece::default()
                });
            }
        }
        for index in 1..pieces.len() {
            if pieces[index - 1].role == Role::Spanner {
                pieces[index - 1].next = Some(pieces[index].top - pieces[index].margin_top);
            }
        }
        pieces
    }

    /// The box `id` in the flow of `parent`; none for one that something else places
    fn piece_of(
        &self,
        id: crate::NodeId,
        parent: crate::NodeId,
        spanners: &RefCell<Spanned>,
    ) -> Option<Piece> {
        let node = &self.nodes[id];
        if node.is_out_of_flow() {
            return None;
        }
        self.placed_piece(id, parent, Role::Flow, spanners)
    }

    fn placed_piece(
        &self,
        id: crate::NodeId,
        parent: crate::NodeId,
        mut role: Role,
        spanners: &RefCell<Spanned>,
    ) -> Option<Piece> {
        let node = &self.nodes[id];
        let style = node.style()?;
        let own = self.get_core_container_style(taffy_node_id(id));
        let layout = node.unrounded_layout();
        let moved = super::overflow::relative_offset(&own);
        let height = f64::from(layout.size.height);
        let floats = *style.groups.float() != Float::None && role == Role::Flow;
        if floats && self.holds_blocks(parent) {
            role = Role::Float;
        }
        let vertical = |node: crate::NodeId| self.layout_axes(node);
        let whole = self.is_whole(node) || vertical(id) != vertical(parent);
        let mut piece = Piece {
            node: Some(id),
            top: f64::from(layout.location.y - moved.y),
            height,
            margin_top: f64::from(layout.margin.top),
            margin_bottom: f64::from(layout.margin.bottom),
            before: match style.groups.break_before() {
                BreakBefore::Avoid | BreakBefore::AvoidColumn => Break::Avoid,
                BreakBefore::Always | BreakBefore::All | BreakBefore::Column => Break::Forced,
                _ => Break::Auto,
            },
            after: match style.groups.break_after() {
                BreakAfter::Avoid | BreakAfter::AvoidColumn => Break::Avoid,
                BreakAfter::Always | BreakAfter::All | BreakAfter::Column => Break::Forced,
                _ => Break::Auto,
            },
            kept: matches!(
                style.groups.break_inside(),
                BreakInside::Avoid | BreakInside::AvoidColumn
            ),
            role,
            clears: role != Role::Positioned && *style.groups.clear() != Clear::None,
            ..Piece::default()
        };
        if whole {
            piece.measure();
            return Some(piece);
        }
        let padding = layout.padding + layout.border;
        piece.edges = (f64::from(padding.top), f64::from(padding.bottom));
        let size = own.size();
        let (least, most) = (own.min_size().height, own.max_size().height);
        let content_box = own.box_sizing() == taffy::BoxSizing::ContentBox;
        drop(own);
        piece.inside = match node.flags.is_inline_root() {
            true => Inside::Lines(self.lines_of(id, spanners)),
            false => {
                let top = f64::from(layout.padding.top + layout.border.top);
                let children = self.pieces_in(id, top, spanners);
                let children = match self.holds_blocks(id) {
                    true => children,
                    false => in_bands(children),
                };
                // A break at an edge of its content is one at its own
                let mut flow = children.iter().filter(|child| child.role == Role::Flow);
                if let Some(first) = flow.next() {
                    piece.before = piece.before.max(first.before);
                    let last = flow.next_back().unwrap_or(first);
                    piece.after = piece.after.max(last.after);
                }
                Inside::Stacked(children)
            }
        };
        piece.room = match (size.height.is_auto(), least.is_auto()) {
            (true, true) => 0.0,
            (false, _) => f64::INFINITY,
            (true, false) => {
                let bottom = f64::from(layout.padding.bottom + layout.border.bottom);
                (height - bottom - piece.inside.end()).max(0.0)
            }
        };
        // (what `max-height` ends does not grow either)
        if !most.is_auto() && piece.inside.end() > height + 1.0 / 64.0 {
            piece.room = f64::INFINITY;
        }
        if let Some(most) = most.maybe_resolve(None, resolve_calc_value) {
            let edges = match content_box {
                true => piece.edges.0 + piece.edges.1,
                false => 0.0,
            };
            piece.most = f64::from(most) + edges;
        }
        // (what another box stretches or a percentage of nothing sizes grows with its content)
        if self.is_table_like(node) {
            piece.room = 0.0;
        }
        piece.positioned = (node.hoisted_children.borrow().iter())
            .filter(|&&child| self.nodes.contains_key(child))
            .filter_map(|&child| self.placed_piece(child, id, Role::Positioned, spanners))
            .map(|mut piece| {
                piece.follows = piece.node.is_some_and(|child| {
                    let inset = self.child_layout_style(&self.nodes[child]).inset();
                    inset.top.is_auto() && inset.bottom.is_auto()
                });
                piece
            })
            .collect();
        piece.measure();
        Some(piece)
    }

    /// Whether `node` comes before `placed` where that is placed as if it were in the flow: a flex
    /// or grid container aligns it with all of its content
    fn comes_before(&self, node: crate::NodeId, placed: crate::NodeId) -> bool {
        let parent = self.nodes[placed].parent;
        parent.is_none_or(|parent| self.nodes[parent].taffy_display().holds_items())
            || self.tree_order(node, placed).is_lt()
    }

    fn is_table_like(&self, node: &Node) -> bool {
        node.is_table_cell()
    }

    fn holds_blocks(&self, id: crate::NodeId) -> bool {
        matches!(
            self.nodes[id].taffy_display(),
            taffy::Display::Block | taffy::Display::FlowRoot
        )
    }

    /// Whether the lines of the box run down, and which way they follow each other
    #[cfg(feature = "writing-mode")]
    fn layout_axes(&self, id: crate::NodeId) -> (bool, bool) {
        let frame = self.layout_wm_of(id);
        (
            frame.is_vertical(),
            frame.is_vertical() && frame.is_vertical_lr(),
        )
    }

    #[cfg(not(feature = "writing-mode"))]
    #[allow(clippy::unused_self, reason = "the same method with writing modes")]
    fn layout_axes(&self, _: crate::NodeId) -> (bool, bool) {
        (false, false)
    }

    /// Whether the box is never broken (css-break-3 §4.1, and what Chrome does not break either)
    fn is_whole(&self, node: &Node) -> bool {
        let (Some(element), Some(style)) = (node.element_data(), node.style()) else {
            return true;
        };
        let scrolls = |overflow: Overflow| !matches!(overflow, Overflow::Visible | Overflow::Clip);
        let used = node.used_overflow();
        super::replaced::is_replaced_element(element)
            || matches!(
                &*element.name.local,
                "input" | "select" | "textarea" | "button" | "fieldset" | "br"
            )
            || scrolls(used.x)
            || scrolls(used.y)
            || node.size_containment().is_some()
            || node.table_context().is_some_and(|table| !table.is_empty())
            || node.is_multicol()
            || node.layout_children.borrow().is_none()
                && !node.flags.is_inline_root()
                && element.inline_layout_data.is_some()
            || node.is_clamp_container()
            || style.is_display_none()
    }

    fn lines_of(&self, id: crate::NodeId, spanners: &RefCell<Spanned>) -> Lines {
        let node = &self.nodes[id];
        let (Some(style), Some(text)) = (
            node.style(),
            node.element_data()
                .and_then(|element| element.inline_layout_data.as_deref()),
        ) else {
            return Lines::default();
        };
        let scale = f64::from(self.viewport.scale());
        let from = f64::from(text.padding_border.top + text.block_offset);
        let height = crate::node::LineSpace::is_upside_down(text.frame)
            .then(|| f64::from(text.lines_height) * scale);
        let down = |y: f64| from + height.map_or(y, |height| height - y) / scale;
        let mut at: Vec<(f64, f64)> = text
            .layout
            .lines()
            .map(|line| {
                let line = line.metrics();
                let ends = (line.block_min_coord, line.block_max_coord);
                let ends = (down(ends.0.into()), down(ends.1.into()));
                (ends.0.min(ends.1), ends.0.max(ends.1))
            })
            .collect();
        if text.ends_with_no_line() {
            at.pop();
        }
        let central = self.central_baseline_of(id);
        let baselines = (text.layout.lines().take(at.len()))
            .map(|line| down((line.metrics().baseline - central).into()))
            .collect();
        // (not again what is cut off at the start and the end of them all)
        let cut = (f64::from(text.cut.0) / scale, f64::from(text.cut.1) / scale);
        if let Some(first) = at.first_mut() {
            first.0 += cut.0;
        }
        if let Some(last) = at.last_mut() {
            last.1 -= cut.1;
        }
        let own = self.nodes.text_box_trims.of(id);
        let mut trims = self.trims_at_breaks(id, &text.layout, &spanners.borrow());
        trims.truncate(at.len());
        if let Some(first) = trims.first_mut().filter(|_| own.start) {
            first.0 = 0.0;
        }
        if let Some(last) = trims.last_mut().filter(|_| own.end) {
            last.1 = 0.0;
        }
        let count = |count: &acss::values::flex::ComputedInteger| {
            usize::try_from(count.0).unwrap_or(1).max(1)
        };
        Lines {
            at,
            baselines,
            orphans: count(style.groups.orphans()),
            widows: count(style.groups.widows()),
            floats: text
                .layout
                .floated_boxes()
                .map(|float| crate::NodeId::from_u64(float.id))
                .filter(|&float| {
                    let node = self.nodes.get(float);
                    node.is_some_and(|node| !node.is_out_of_flow())
                })
                .filter_map(|float| {
                    let mut piece =
                        self.placed_piece(float, id, Role::Flow, &RefCell::default())?;
                    piece.role = Role::Float;
                    Some(piece)
                })
                .collect(),
            pushed: Vec::new(),
            trims,
            cut: Vec::new(),
        }
    }

    /// How much (CSS px) is cut off each line of the inline root `root` over it where it starts a
    /// column, and under it where it ends one: with `text-box-trim` on the container of the columns
    /// (in the row that it starts or ends with), or on a box around the lines that has its edges in
    /// each column. Empty when that is nothing
    fn trims_at_breaks(
        &self,
        root: crate::NodeId,
        layout: &parley::Layout<TextBrush>,
        spanners: &Spanned,
    ) -> Vec<(f64, f64)> {
        let trims = &self.nodes.text_box_trims;
        if !trims.has_any() {
            return Vec::new();
        }
        // (the innermost box with the property at an end has the say about it)
        let mut trim = (None, None);
        let mut at = Some(root);
        while let Some(node) = at.and_then(|id| self.nodes.get(id)) {
            let is_container = node.is_multicol();
            if let Some(style) = node.style().filter(|_| trims.has(node.id)) {
                let own = Trim::of(style);
                let clone = *style.groups.box_decoration_break() == BoxDecorationBreak::Clone;
                let starts = clone || is_container && !spanners.met;
                let ends = clone || is_container && spanners.groups.is_empty();
                trim.0 = trim.0.or(own.start.then_some(starts));
                trim.1 = trim.1.or(own.end.then_some(ends));
            }
            let floats = |style: &acss::ComputedStyle| *style.groups.float() != Float::None;
            let floats = node.style().is_some_and(|style| floats(style));
            if is_container || node.is_out_of_flow() || floats {
                break;
            }
            at = node.layout_parent.get();
        }
        let trim = Trim {
            start: trim.0.unwrap_or(false),
            end: trim.1.unwrap_or(false),
        };
        let Some(style) = self.nodes[root].style().filter(|_| !trim.is_none()) else {
            return Vec::new();
        };
        let (over, under) = self.text_box_edges(style);
        let scale = f64::from(self.viewport.scale());
        let of = |has: bool, cut: f32| if has { f64::from(cut) / scale } else { 0.0 };
        let cuts = layout.lines().map(|line| {
            let line = line.metrics();
            (
                of(trim.start, line.baseline - line.block_min_coord - over),
                of(trim.end, line.block_max_coord - line.baseline - under),
            )
        });
        cuts.collect()
    }
}

/// What spans all columns by the first of the boxes next to each other: which group they are, how
/// high together, and they
#[derive(Default)]
struct Spanned {
    groups: HashMap<crate::NodeId, (usize, f64, Vec<Piece>)>,
    /// Whether one was met: the others are taken out as they are
    met: bool,
}

impl Spanned {
    fn take(&mut self, first: &crate::NodeId) -> Option<(usize, f64, Vec<Piece>)> {
        let group = self.groups.remove(first)?;
        self.met = true;
        Some(group)
    }
}

/// `pieces` of a flex or grid container, those side by side as one
fn in_bands(mut pieces: Vec<Piece>) -> Vec<Piece> {
    const SLACK: f64 = 1.0 / 64.0;
    pieces.sort_by(|a, b| a.top.total_cmp(&b.top));
    let mut bands: Vec<Piece> = Vec::new();
    for piece in pieces {
        let (top, bottom) = (piece.top, piece.top + piece.height);
        match bands.last_mut() {
            Some(band) if top < band.top + band.height - SLACK || top <= band.top + SLACK => {
                band.height = band.height.max(bottom - band.top);
                band.before = band.before.max(piece.before);
                band.after = band.after.max(piece.after);
                if let Inside::Beside(pieces) = &mut band.inside {
                    pieces.push(Piece {
                        top: top - band.top,
                        ..piece
                    });
                }
            }
            _ => bands.push(Piece {
                top,
                height: piece.height,
                before: piece.before,
                after: piece.after,
                inside: Inside::Beside(vec![Piece { top: 0.0, ..piece }]),
                ..Piece::default()
            }),
        }
    }
    for band in &mut bands {
        band.measure();
    }
    bands
}

impl Inside {
    /// Where the content ends
    fn end(&self) -> f64 {
        match self {
            Self::Whole => 0.0,
            Self::Stacked(pieces) | Self::Beside(pieces) => pieces
                .iter()
                .map(|piece| piece.top + piece.height)
                .fold(0.0, f64::max),
            Self::Lines(lines) => lines.at.last().map_or(0.0, |(_, bottom)| *bottom),
        }
    }
}

/// Where the first part of a box is seen, from the container
#[derive(Clone, Copy, Default)]
struct Seen {
    /// Where its column starts, and it in that
    x: f64,
    left: f64,
    y: f64,
}

/// Putting the pieces in their columns
impl LayoutPassState<'_> {
    /// Moves the content of the container `id` to its columns; what it reaches, from the padding box
    fn settle_strip(
        &mut self,
        id: crate::NodeId,
        root: &Piece,
        row: &Places,
        inset: Rect<f32>,
        border: Rect<f32>,
    ) -> Option<Rect<f32>> {
        let frame = Point {
            x: border.left,
            y: border.top,
        };
        match &root.inside {
            Inside::Lines(lines) => {
                let origin = Seen::default();
                let from = f64::from(inset.top);
                let (lines_reach, _) =
                    self.settle_lines(id, lines, (0.0, from), (origin, frame), row);
                let floats = self.settle_all(&lines.floats, origin, row, frame);
                union(lines_reach, floats)
            }
            Inside::Stacked(pieces) => self.settle_all(pieces, Seen::default(), row, frame),
            _ => None,
        }
    }

    fn settle_all(
        &mut self,
        pieces: &[Piece],
        parent: Seen,
        row: &Places,
        frame: Point<f32>,
    ) -> Option<Rect<f32>> {
        let mut reach = None;
        for piece in pieces {
            let own = crate::with_stack(|| self.settle(piece, parent, row, frame));
            reach = union(reach, own);
        }
        reach
    }

    /// Moves `piece`, in a box that is seen at `parent`, to its column; what it reaches, from the
    /// padding box of that box, whose borders are `frame`
    fn settle(
        &mut self,
        piece: &Piece,
        parent: Seen,
        row: &Places,
        frame: Point<f32>,
    ) -> Option<Rect<f32>> {
        let (x, y) = row.place_after(piece.at, piece.starts_all || piece.at_end);
        let Some(id) = piece.node else {
            return match &piece.inside {
                Inside::Stacked(pieces) if piece.role == Role::Spanner => {
                    // (laid out from the container's edge, whatever box they are in)
                    let parent = Seen {
                        x: parent.x + parent.left,
                        left: 0.0,
                        ..parent
                    };
                    self.settle_all(pieces, parent, row, frame)
                }
                Inside::Beside(pieces) | Inside::Stacked(pieces) => {
                    self.settle_all(pieces, parent, row, frame)
                }
                _ => None,
            };
        };
        let whole = matches!(piece.inside, Inside::Whole);
        let node = &self.nodes[id];
        let own = self.get_core_container_style(taffy_node_id(id));
        let moved = super::overflow::relative_offset(&own);
        let clip = (own.overflow(), own.contain());
        drop(own);
        let strip = *node.unrounded_layout();
        let seen = Seen {
            x,
            left: parent.left + f64::from(strip.location.x),
            y,
        };
        let (fragments, height) = match whole {
            true => (Vec::new(), piece.height),
            false => fragments_of(piece, row, (x, y)),
        };
        let fragments: Option<Box<[Fragment]>> = (fragments.len() > 1).then(|| fragments.into());
        let mut layout = strip;
        layout.location = Point {
            x: strip.location.x + (seen.x - parent.x) as f32,
            y: (seen.y - parent.y) as f32 + moved.y,
        };
        layout.size.height = height as f32;

        let mut lines_moved = false;
        if !whole {
            let border = Point {
                x: strip.border.left,
                y: strip.border.top,
            };
            let mut reach = match &piece.inside {
                Inside::Stacked(pieces) | Inside::Beside(pieces) => {
                    self.settle_all(pieces, seen, row, border)
                }
                Inside::Lines(lines) => {
                    let (own, moved) =
                        self.settle_lines(id, lines, (piece.at, 0.0), (seen, border), row);
                    lines_moved = moved;
                    union(own, self.settle_all(&lines.floats, seen, row, border))
                }
                Inside::Whole => None,
            };
            reach = union(reach, self.settle_all(&piece.positioned, seen, row, border));
            if let Some(reach) = reach {
                let start = Rect {
                    left: 0.0,
                    right: 0.0,
                    top: 0.0,
                    bottom: 0.0,
                };
                layout.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
                    start.union(reach),
                    strip.scrollable_overflow_rect.is_reversed(),
                );
            }
        }

        let data = self.nodes[id].layout_data_mut();
        data.strip = Some(Box::new(strip));
        data.unrounded_layout = layout;
        data.laid_out = true;
        data.lines_moved = lines_moved;
        let reach = match &fragments {
            None => super::inline::overflow_reach(&layout, frame, clip, super::inline::Scrolls::No),
            Some(fragments) => fragments
                .iter()
                .map(|fragment| {
                    let mut part = layout;
                    part.location.x += fragment.moved.x;
                    part.location.y += fragment.moved.y + fragment.start;
                    part.size.height = fragment.end - fragment.start;
                    if fragment.start > 0.0 {
                        part.scrollable_overflow_rect = taffy::ScrollableOverflow::ZERO;
                    }
                    super::inline::overflow_reach(&part, frame, clip, super::inline::Scrolls::No)
                })
                .fold(None, union),
        };
        data.fragments = fragments;
        reach
    }

    /// Breaks the lines of `id` again, a box at `at` seen at `seen`, each in its column, when they
    /// are not where they were; `from` is where the lines are measured from in the box, whose border is
    /// as wide as `border`. What they reach, from the padding box
    fn settle_lines(
        &mut self,
        id: crate::NodeId,
        lines: &Lines,
        (at, from): (f64, f64),
        (seen, border): (Seen, Point<f32>),
        row: &Places,
    ) -> (Option<Rect<f32>>, bool) {
        let place = |((top, pushed), cut): ((f64, f64), f64)| {
            let (x, y) = row.place(at + top + pushed + cut);
            Point {
                x: (x - seen.x) as f32,
                y: (y - cut - seen.y - top - from) as f32,
            }
        };
        let tops = lines.at.iter().map(|(top, _)| *top);
        let pushed = tops.zip(lines.pushed.iter().copied());
        let mut moved: Vec<Point<f32>> = pushed.zip(lines.cut.iter().copied()).map(place).collect();
        let still = moved.iter().all(|moved| *moved == Point::ZERO);
        let text = |state: &Self| {
            let element = state.nodes[id].element_data()?;
            let text = element.inline_layout_data.as_deref()?;
            Some((text.laid_out_with?, text.layout.len()))
        };
        let Some((inputs, count)) = text(self) else {
            return (None, false);
        };
        if !still {
            // the lines go from the bottom, and are laid out as if from the left
            if self.nodes[id].element_data().is_some_and(|element| {
                (element.inline_layout_data.as_deref())
                    .is_some_and(|text| text.frame.line_left_is_bottom())
            }) {
                moved.iter_mut().for_each(|moved| moved.x = -moved.x);
            }
            moved.resize(count, moved.last().copied().unwrap_or(Point::ZERO));
            self.line_places = Some(LinePlaces { root: id, moved });
            self.compute_inline_layout(id, inputs, None);
            self.line_places = None;
        }
        let text = self.nodes[id].element_data();
        let Some(text) = text.and_then(|element| element.inline_layout_data.as_deref()) else {
            return (None, !still);
        };
        let scale = self.viewport.scale();
        let left = text.padding_border.left - border.x;
        let space = text.line_space();
        let top = text.padding_border.top - border.y;
        let mut reach = None;
        for line in text.layout.lines().take(lines.at.len()) {
            let line = line.metrics();
            let start = line.inline_min_coord / scale;
            // (the white space at the end of a line is nothing to scroll to)
            // (nor is a line without any width)
            let advance = line.advance - line.hanging_advance;
            if advance <= 0.0 {
                continue;
            }
            let end = line.offset + advance;
            let own = space.rect_to_flow(Rect {
                left: start,
                right: start + end / scale,
                top: line.block_min_coord / scale,
                bottom: line.block_max_coord / scale,
            });
            let own = Rect {
                left: left + own.left,
                right: left + own.right,
                top: top + own.top,
                bottom: top + own.bottom,
            };
            reach = union(reach, Some(own));
        }
        (reach, !still)
    }
}

/// The parts of `piece`, the first of which is seen at `seen`, and how high they are together
fn fragments_of(piece: &Piece, places: &Places, seen: (f64, f64)) -> (Vec<Fragment>, f64) {
    let shape = &places.shape;
    let mut fragments = Vec::new();
    let mut height = 0.0;
    for (run, &(from, to)) in piece.runs.iter().enumerate() {
        if run > 0 && to <= from {
            continue;
        }
        let (first, last) = (shape.of(from), shape.last(from, to));
        for index in first.index..=last.index {
            let column = Column { index, ..first };
            let top = match index == first.index {
                true => from,
                false => shape.start(column),
            };
            let over = piece.over.iter().find(|(at, _)| *at == column);
            let own = (shape.end(column).min(to) - top).max(0.0) + over.map_or(0.0, |over| over.1);
            let (x, y) = places.place_in(column, top);
            fragments.push(Fragment {
                start: height as f32,
                end: (height + own) as f32,
                moved: Point {
                    x: (x - seen.0) as f32,
                    y: (y - seen.1 - height) as f32,
                },
            });
            height += own;
        }
    }
    (fragments, height)
}

fn union(a: Option<Rect<f32>>, b: Option<Rect<f32>>) -> Option<Rect<f32>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}
