//! acrender: where the rules in the gaps of a container are (css-gaps-1): between the tracks of a grid,
//! between the items and the lines of a flex container, and between the columns of `layout::multicol`

use super::multicol::{Band, BandKind, Columns};
use crate::node::Node;
use crate::{BaseDocument, NodeId};
use acss::ComputedStyle;
use acss::properties::keywords::{BorderStyle, FlexDirection, RuleBreak, RuleVisibilityItems};
use acss::values::gaps::{ComputedInsetValue, Count, GapItem, GapList, RepeatCount};
use acss_taffy::{Frame, convert};
use lanes::Lanes;
use taffy::{
    AlignContentKeyword, AlignmentSafety, CoreStyle as _, DetailedLayoutInfo, Direction, FlexWrap,
    FlexboxContainerStyle as _,
};

mod lanes;

/// Where a piece of a rule is, in physical coordinates from the container's border box
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GapRule {
    /// Whether it runs along the x axis
    pub horizontal: bool,
    /// Its middle across
    pub at: f32,
    /// Its ends, its insets taken off
    pub start: f32,
    pub end: f32,
    /// Which gap it is in, of how many
    pub index: usize,
    pub count: usize,
}

/// Where a piece of a rule ends, before its insets
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct GapEnd {
    pub at: f32,
    /// How wide the gap is that crosses there; none at the edge of the container
    pub crossing: Option<f32>,
    pub join: Join,
}

/// How far a rule goes on into the gap that crosses at its end, to join the one in there
/// (`overlap-join`)
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Join {
    /// Not at all: there is none
    None,
    /// To its middle, where the next piece starts: between the lines of a flex container, whose rules
    /// only end there, and for the rules between lines of columns
    Middle,
    /// To its far side
    Across,
}

/// How far the ends of rules are from where the gap or a junction in it does: at the edges of the
/// container and at the junctions
struct Insets<'a> {
    start: [&'a ComputedInsetValue; 2],
    end: [&'a ComputedInsetValue; 2],
    /// How wide the rules that cross are
    crossing: f32,
    zoom: f32,
}

impl<'a> Insets<'a> {
    fn of(style: &'a ComputedStyle, rows: bool) -> Self {
        let g = &style.groups;
        let (start, end, crossing) = match rows {
            true => (
                [
                    g.row_rule_inset_cap_start(),
                    g.row_rule_inset_junction_start(),
                ],
                [g.row_rule_inset_cap_end(), g.row_rule_inset_junction_end()],
                g.column_rule_width(),
            ),
            false => (
                [
                    g.column_rule_inset_cap_start(),
                    g.column_rule_inset_junction_start(),
                ],
                [
                    g.column_rule_inset_cap_end(),
                    g.column_rule_inset_junction_end(),
                ],
                g.row_rule_width(),
            ),
        };
        let zoom = style.effective_zoom();
        let crossing = value_of_gap(crossing, 0, 1).map_or(0.0, |width| width.0 * zoom);
        Self {
            start,
            end,
            crossing,
            zoom,
        }
    }

    fn by(&self, [at_edge, at_junction]: [&ComputedInsetValue; 2], end: GapEnd) -> f32 {
        // (a rule that nothing meets ends there as it does at the edge)
        let inset = match end.join {
            Join::None => at_edge,
            Join::Middle | Join::Across => at_junction,
        };
        let crossing = end.crossing.unwrap_or(0.0);
        match inset {
            ComputedInsetValue::Length(length) => {
                crate::css_values::resolve(length, crossing, self.zoom)
            }
            ComputedInsetValue::OverlapJoin => match end.join {
                Join::None => 0.0,
                Join::Middle => -crossing / 2.0,
                Join::Across => -(crossing + self.crossing) / 2.0,
            },
        }
    }

    /// The ends of a piece from `start` to `end`, the first of them the smaller
    fn applied(&self, start: GapEnd, end: GapEnd) -> Span {
        let (first, last) = (self.by(self.start, start), self.by(self.end, end));
        match start.at <= end.at {
            true => (start.at + first, end.at - last),
            false => (end.at + last, start.at - first),
        }
    }
}

/// The value for the gap `index` of `count`: the list over and over, or once with its `auto`
/// repetition filling the gaps the rest leaves
pub fn value_of_gap<T>(list: &GapList<T, Count>, index: usize, count: usize) -> Option<&T> {
    let length = |item: &GapItem<T, Count>| match item {
        GapItem::Value(_) => 1,
        GapItem::Repeat(RepeatCount::Times(times), values) => {
            usize::try_from(times.0).unwrap_or(0) * values.len()
        }
        GapItem::Repeat(RepeatCount::Auto, _) => 0,
    };
    let fixed: usize = list.0.iter().map(length).sum();
    let has_auto =
        (list.0.iter()).any(|item| matches!(item, GapItem::Repeat(RepeatCount::Auto, _)));
    let mut index = match has_auto {
        true => index,
        false => index.checked_rem(fixed)?,
    };
    let auto = count.saturating_sub(fixed);
    for item in &list.0 {
        let (length, values) = match item {
            GapItem::Value(value) => (1, std::slice::from_ref(value)),
            GapItem::Repeat(RepeatCount::Auto, values) => (auto, values.as_slice()),
            GapItem::Repeat(_, values) => (length(item), values.as_slice()),
        };
        if index < length {
            return values.get(index.checked_rem(values.len())?);
        }
        index -= length;
    }
    None
}

/// Whether the rules between the columns and those between the rows are drawn at all
pub fn draws_gap_rules(style: &ComputedStyle) -> [bool; 2] {
    let has = |styles: &GapList<BorderStyle, Count>| {
        let is_drawn = |s: &BorderStyle| !matches!(s, BorderStyle::None | BorderStyle::Hidden);
        styles.0.iter().any(|item| match item {
            GapItem::Value(style) => is_drawn(style),
            GapItem::Repeat(_, styles) => styles.iter().any(is_drawn),
        })
    };
    let g = &style.groups;
    [has(g.column_rule_style()), has(g.row_rule_style())]
}

/// From where to where something is along an axis
type Span = (f32, f32);

/// A gap in the axes of the layout, which `along` it starts where the container does
struct Gap {
    at: f32,
    ends: (GapEnd, GapEnd),
    /// Where others meet it, in order
    junctions: Vec<Junction>,
    /// What is between those, one more
    segments: Vec<Segment>,
}

#[derive(Clone, Copy)]
struct Junction {
    span: Span,
    passes: Passes,
    join: Join,
}

/// Which rules go on over a junction
#[derive(Clone, Copy, PartialEq)]
enum Passes {
    /// Those that do not end where others meet them
    AtOthers,
    /// Those that do too: an item on each side goes on over it, so that nothing shows it
    Hidden,
    /// Only those that go on over items: one is in it
    UnderItems,
}

#[derive(Clone, Copy)]
struct Segment {
    /// Whether an item is in the way
    blocked: bool,
    /// Whether the rule shows by the items beside it
    shows: bool,
}

impl Segment {
    fn is_drawn(self, breaks: RuleBreak) -> bool {
        self.shows && (breaks == RuleBreak::None || !self.blocked)
    }
}

impl Gap {
    /// The ends of the pieces of the rule in this gap
    fn pieces(&self, breaks: RuleBreak) -> Vec<(GapEnd, GapEnd)> {
        let last = self.segments.len().saturating_sub(1);
        let start_of = |segment: usize| match segment.checked_sub(1) {
            Some(before) => {
                let (from, to) = self.junctions[before].span;
                GapEnd {
                    at: to,
                    crossing: Some(to - from),
                    join: self.junctions[before].join,
                }
            }
            None => self.ends.0,
        };
        let end_of = |segment: usize| match self.junctions.get(segment) {
            Some(junction) => {
                let (from, to) = junction.span;
                GapEnd {
                    at: from,
                    crossing: Some(to - from),
                    join: junction.join,
                }
            }
            None => self.ends.1,
        };
        let is_blocked = |segment: usize| {
            breaks != RuleBreak::None && self.segments.get(segment).is_none_or(|s| s.blocked)
        };
        let goes_on = |segment: usize| {
            segment < last
                && !is_blocked(segment + 1)
                && match self.junctions[segment].passes {
                    Passes::AtOthers => breaks != RuleBreak::Intersection,
                    Passes::Hidden => true,
                    Passes::UnderItems => breaks == RuleBreak::None,
                }
        };
        let mut pieces = Vec::new();
        let mut from = None;
        for (index, segment) in self.segments.iter().enumerate() {
            if is_blocked(index) || !segment.shows {
                continue;
            }
            let first = *from.get_or_insert(index);
            let next_shows = (self.segments.get(index + 1)).is_some_and(|next| next.shows);
            if !goes_on(index) || !next_shows {
                pieces.push((start_of(first), end_of(index)));
                from = None;
            }
        }
        pieces
    }
}

/// The axes of the layout of a container: x along its lines from where they start, y down them
struct Axes {
    frame: Frame,
    /// The border box
    size: taffy::Size<f32>,
    starts_right: bool,
}

impl Axes {
    fn turned(&self, x: f32) -> f32 {
        match self.starts_right {
            true => self.size.width - x,
            false => x,
        }
    }

    fn across(&self, span: Span) -> Span {
        match self.starts_right {
            true => (self.turned(span.1), self.turned(span.0)),
            false => span,
        }
    }

    /// A rectangle in the axes the container was laid out in, in these: along the lines, and down them
    fn of(&self, rect: taffy::Rect<f32>) -> (Span, Span) {
        (
            self.across((rect.left, rect.right)),
            (rect.top, rect.bottom),
        )
    }

    /// The physical place of `piece`, in a gap at `at` that runs along the lines or down them
    fn placed(&self, along: bool, at: f32, piece: (GapEnd, GapEnd)) -> (f32, GapEnd, GapEnd) {
        let is_flipped = self.frame.is_vertical() && !self.frame.is_vertical_lr();
        let down = |y: f32| match is_flipped {
            true => self.size.height - y,
            false => y,
        };
        let moved = |end: GapEnd| GapEnd {
            at: match along {
                true => self.turned(end.at),
                false => down(end.at),
            },
            ..end
        };
        let at = match along {
            true => down(at),
            false => self.turned(at),
        };
        (at, moved(piece.0), moved(piece.1))
    }
}

fn edge(at: f32) -> GapEnd {
    GapEnd {
        at,
        crossing: None,
        join: Join::None,
    }
}

/// The content box of a container
fn content_of(node: &Node, axes: &Axes) -> (Span, Span) {
    let layout = node.final_layout();
    let (border, padding) = (layout.border, layout.padding);
    let bars = node.insets_of_bars(layout);
    let insets = axes.frame.logical_rect(taffy::Rect {
        left: border.left + padding.left + bars.left,
        top: border.top + padding.top,
        right: border.right + padding.right + bars.right,
        bottom: border.bottom + padding.bottom + bars.bottom,
    });
    axes.of(taffy::Rect {
        left: insets.left,
        top: insets.top,
        right: axes.size.width - insets.right,
        bottom: axes.size.height - insets.bottom,
    })
}

/// The border box and the margin box of an item
fn boxes_of(item: &Node, axes: &Axes) -> ((Span, Span), (Span, Span)) {
    let layout = item.unrounded_layout();
    let (at, size, margin) = (layout.location, layout.size, layout.margin);
    let border_box = taffy::Rect {
        left: at.x,
        top: at.y,
        right: at.x + size.width,
        bottom: at.y + size.height,
    };
    let around = taffy::Rect {
        left: border_box.left - margin.left,
        top: border_box.top - margin.top,
        right: border_box.right + margin.right,
        bottom: border_box.bottom + margin.bottom,
    };
    (axes.of(border_box), axes.of(around))
}

const SHOWN: Segment = Segment {
    blocked: false,
    shows: true,
};

impl BaseDocument {
    /// Where the rules of `node` are, in the gaps between its rows or in those between its columns
    pub fn gap_rules(&self, node: &Node, rows: bool) -> Vec<GapRule> {
        let Some(style) = node.style() else {
            return Vec::new();
        };
        let insets = Insets::of(style, rows);
        let columns = node.layout_data().columns.as_deref();
        let of_rows = (
            *style.groups.row_rule_break(),
            *style.groups.row_rule_visibility_items(),
        );
        let of_columns = (
            *style.groups.column_rule_break(),
            *style.groups.column_rule_visibility_items(),
        );
        let ((mut breaks, visible), crossing) = match rows {
            true => (of_rows, of_columns),
            false => (of_columns, of_rows),
        };
        let frame = node.writing_mode();
        // (its size is in the axes of the box around it)
        let around = node.layout_parent.get().and_then(|id| self.get_node(id));
        let is_across =
            around.is_some_and(|around| around.writing_mode().swaps_axes() != frame.swaps_axes());
        let axes = Axes {
            frame,
            size: match is_across {
                true => node.unrounded_layout().size.transpose(),
                false => node.unrounded_layout().size,
            },
            starts_right: self.layout_style_of(node).direction() == Direction::Rtl,
        };
        let mut groups = Vec::new();
        let gaps = match node.taffy_display() {
            _ if columns.is_some() => {
                // (without a word the rules between columns only end at the gaps between lines of them)
                if breaks == RuleBreak::Normal && !rows {
                    breaks = RuleBreak::Intersection;
                }
                columns.map(|columns| {
                    gaps_of_columns(columns, rows, breaks, (visible, crossing.0, crossing.1))
                })
            }
            taffy::Display::Grid => {
                let mut gaps = gaps_of_grid(node, &axes, rows, visible);
                if visible != RuleVisibilityItems::Normal
                    || crossing.1 != RuleVisibilityItems::Normal
                {
                    let crossing = (gaps_of_grid(node, &axes, !rows, crossing.1), crossing.0);
                    find_joins(gaps.as_deref_mut(), crossing.0.as_deref(), crossing.1);
                }
                gaps
            }
            taffy::Display::Flex => self.gaps_of_flex(node, &axes, rows),
            taffy::Display::GridLanes => {
                let lanes = Lanes::of(self, node, &axes);
                let lanes = lanes.map(|lanes| lanes.gaps(rows, visible, crossing));
                groups = lanes.unwrap_or_default();
                None
            }
            _ => None,
        };
        groups.extend(gaps);
        // (the gaps between the items of each lane have the values of a list from the first one on)
        let numbered = groups.iter().flat_map(|gaps| {
            let numbered = gaps.iter().enumerate();
            numbered.map(|(index, gap)| (index, gaps.len(), gap))
        });
        let placed = |(index, count, gap): (usize, usize, &Gap)| {
            let pieces = gap.pieces(breaks).into_iter();
            let rules = pieces.map(|piece| {
                let (at, start, end) = axes.placed(rows, gap.at, piece);
                let (start, end) = insets.applied(start, end);
                GapRule {
                    horizontal: rows != frame.is_vertical(),
                    at,
                    start,
                    end,
                    index,
                    count,
                }
            });
            rules.collect::<Vec<_>>()
        };
        numbered.flat_map(placed).collect()
    }

    /// What the rules in the gaps of `node` take, in CSS px from its border box
    pub(crate) fn ink_of_gap_rules(&self, node: &Node) -> Option<taffy::Rect<f32>> {
        let style = node.style()?;
        let g = &style.groups;
        let drawn = draws_gap_rules(style);
        let kinds = [g.column_rule_width(), g.row_rule_width()]
            .into_iter()
            .enumerate();
        let rules = kinds
            .filter(|(rows, _)| drawn[*rows])
            .flat_map(|(rows, widths)| {
                let widths = widths.0.iter().flat_map(|item| match item {
                    GapItem::Value(width) => std::slice::from_ref(width),
                    GapItem::Repeat(_, widths) => widths.as_slice(),
                });
                let widest = widths.map(|width| width.0).fold(0.0, f32::max);
                // (they are on whole pixels)
                let reach = widest * style.effective_zoom() / 2.0 + 1.0;
                let rules = self.gap_rules(node, rows == 1).into_iter();
                rules.map(move |rule| {
                    let (along, across) = (
                        (rule.start - 1.0, rule.end + 1.0),
                        (rule.at - reach, rule.at + reach),
                    );
                    let (x, y) = match rule.horizontal {
                        true => (along, across),
                        false => (across, along),
                    };
                    taffy::Rect {
                        left: x.0,
                        right: x.1,
                        top: y.0,
                        bottom: y.1,
                    }
                })
            });
        rules.reduce(|all, rule| taffy::Rect {
            left: all.left.min(rule.left),
            right: all.right.max(rule.right),
            top: all.top.min(rule.top),
            bottom: all.bottom.max(rule.bottom),
        })
    }

    /// The gaps between the rows or the columns of a flex container: those between its lines, and those
    /// between the items of each
    fn gaps_of_flex(&self, node: &Node, axes: &Axes, rows: bool) -> Option<Vec<Gap>> {
        let style = node.style()?;
        let direction = convert::used_flex_direction(style);
        let is_column = matches!(
            direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
        let is_reversed = matches!(
            direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let flex = FlexLines::of(self, node, axes, (is_column, is_reversed))?;
        Some(match rows != is_column {
            true => flex.between_lines(),
            false => flex.between_items(),
        })
    }
}

/// The items of a flex container by its lines, along them (`main`) and across (`cross`)
struct FlexLines {
    lines: Vec<FlexLine>,
    main: Span,
}

struct FlexLine {
    cross: Span,
    /// The gaps between its items, in the order of those
    gaps: Vec<Span>,
}

struct FlexItem {
    /// Its margin box
    main: Span,
    cross: Span,
    /// Where its border box starts, from where its margin box does
    margin: f32,
    is_on_baseline: bool,
}

impl FlexLines {
    fn of(
        doc: &BaseDocument,
        node: &Node,
        axes: &Axes,
        (is_column, is_reversed): (bool, bool),
    ) -> Option<Self> {
        let style = doc.layout_style_of(node);
        let sides = |(x, y): (Span, Span)| match is_column {
            true => (y, x),
            false => (x, y),
        };
        let (main, cross) = sides(content_of(node, axes));
        let (gap_along, gap_across) = {
            let gap = style.gap();
            let px = |gap: taffy::LengthPercentage, of: Span| {
                gap.resolve_or_zero(Some(of.1 - of.0), super::resolve_calc_value)
            };
            use taffy::ResolveOrZero as _;
            match is_column {
                true => (px(gap.height, main), px(gap.width, cross)),
                false => (px(gap.width, main), px(gap.height, cross)),
            }
        };
        let items = doc.flex_items(node, axes, sides);
        // (in the order of the items: from where the lines start)
        let onward = |span: Span| match is_reversed {
            true => (main.0 + main.1 - span.1, main.0 + main.1 - span.0),
            false => span,
        };
        let mut lines: Vec<Vec<FlexItem>> = Vec::new();
        let wraps = style.flex_wrap() != FlexWrap::NoWrap;
        for item in items {
            let starts = onward(item.main).0;
            let before = (lines.last()).and_then(|line| line.last());
            let is_new = match before {
                Some(before) => wraps && starts + 0.01 < onward(before.main).1 + gap_along,
                None => true,
            };
            match lines.last_mut() {
                Some(line) if !is_new => line.push(item),
                _ => lines.push(vec![item]),
            }
        }
        let across = match wraps {
            true => {
                let sizes = lines.iter().map(|line| size_across(line)).collect();
                places_of_lines(&style, cross, sizes, gap_across)
            }
            false => vec![cross],
        };
        let lines = lines.iter().zip(across).map(|(items, cross)| FlexLine {
            cross,
            gaps: (items.windows(2))
                .map(|pair| {
                    let (before, after) = (&pair[0], &pair[1]);
                    let room = onward(after.main).0 - onward(before.main).1;
                    let gap = match is_reversed {
                        true => (after.main.1, after.main.1 + room),
                        false => (after.main.0 - room, after.main.0),
                    };
                    (gap.0 + after.margin, gap.1 + after.margin)
                })
                .collect(),
        });
        Some(Self {
            lines: lines.collect(),
            main,
        })
    }

    fn between_lines(&self) -> Vec<Gap> {
        let pairs = self.lines.windows(2);
        let gaps = pairs.map(|pair| {
            let (before, after) = (&pair[0], &pair[1]);
            let (first, second) = match before.cross.0 <= after.cross.0 {
                true => (before, after),
                false => (after, before),
            };
            let mut crossing: Vec<Span> = first.gaps.iter().chain(&second.gaps).copied().collect();
            crossing.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut junctions: Vec<Junction> = Vec::with_capacity(crossing.len());
            for span in crossing {
                match junctions.last_mut() {
                    Some(last) if span.0 < last.span.1 => last.span.1 = last.span.1.max(span.1),
                    _ => junctions.push(Junction {
                        span,
                        passes: Passes::AtOthers,
                        join: Join::Middle,
                    }),
                }
            }
            Gap {
                at: (first.cross.1 + second.cross.0) / 2.0,
                ends: (edge(self.main.0), edge(self.main.1)),
                segments: vec![SHOWN; junctions.len() + 1],
                junctions,
            }
        });
        gaps.collect()
    }

    fn between_items(&self) -> Vec<Gap> {
        let mut order: Vec<usize> = (0..self.lines.len()).collect();
        order.sort_by(|&a, &b| (self.lines[a].cross.0).total_cmp(&self.lines[b].cross.0));
        let mut ends = vec![(edge(0.0), edge(0.0)); self.lines.len()];
        let join = |crosses| match crosses {
            true => Join::Across,
            false => Join::None,
        };
        for (at, &line) in order.iter().enumerate() {
            let (from, to) = self.lines[line].cross;
            let start = GapEnd {
                at: from,
                crossing: (at.checked_sub(1)).map(|above| from - self.lines[order[above]].cross.1),
                join: join(at > 0),
            };
            let end = GapEnd {
                at: to,
                crossing: (order.get(at + 1)).map(|&below| self.lines[below].cross.0 - to),
                join: join(at + 1 < order.len()),
            };
            ends[line] = (start, end);
        }
        let of_line = |(line, ends): (&FlexLine, (GapEnd, GapEnd))| {
            let gaps = line.gaps.iter().map(|gap| Gap {
                at: (gap.0 + gap.1) / 2.0,
                ends,
                junctions: Vec::new(),
                segments: vec![SHOWN],
            });
            gaps.collect::<Vec<_>>()
        };
        self.lines.iter().zip(ends).flat_map(of_line).collect()
    }
}

/// How much the items of a line take across it
fn size_across(items: &[FlexItem]) -> f32 {
    let sizes = items.iter().map(|item| item.cross.1 - item.cross.0);
    let on_baseline = items.iter().filter(|item| item.is_on_baseline);
    let together = on_baseline
        .map(|item| item.cross)
        .reduce(|all, item| (all.0.min(item.0), all.1.max(item.1)));
    let together = together.map_or(0.0, |(from, to)| to - from);
    sizes.fold(together, f32::max)
}

/// Where the lines of a flex container that wraps are across it, by its `align-content`
fn places_of_lines(
    style: &impl taffy::FlexboxContainerStyle,
    room: Span,
    mut sizes: Vec<f32>,
    gap: f32,
) -> Vec<Span> {
    let count = sizes.len();
    let taken = sizes.iter().sum::<f32>() + gap * count.saturating_sub(1) as f32;
    let free = room.1 - room.0 - taken;
    let align = style.align_content();
    let is_reversed = style.flex_wrap() == FlexWrap::WrapReverse;
    use AlignContentKeyword as To;
    let keyword = match align.keyword {
        To::SpaceBetween if free <= 0.0 || count < 2 => To::FlexStart,
        To::SpaceAround | To::SpaceEvenly if free <= 0.0 => To::Start,
        To::SpaceAround | To::SpaceEvenly if count < 2 => To::Center,
        _ if free <= 0.0 && matches!(align.safety, AlignmentSafety::Safe) => To::Start,
        keyword => keyword,
    };
    let parts = count as f32;
    let (first, between) = match keyword {
        To::Normal | To::Stretch => {
            let more = free.max(0.0) / parts;
            sizes.iter_mut().for_each(|size| *size += more);
            (0.0, 0.0)
        }
        To::FlexStart => (0.0, 0.0),
        To::FlexEnd => (free, 0.0),
        To::Start => (if is_reversed { free } else { 0.0 }, 0.0),
        To::End => (if is_reversed { 0.0 } else { free }, 0.0),
        To::Center => (free / 2.0, 0.0),
        To::SpaceBetween => (0.0, free / (parts - 1.0)),
        To::SpaceAround => (free / parts / 2.0, free / parts),
        To::SpaceEvenly => (free / (parts + 1.0), free / (parts + 1.0)),
    };
    let mut at = first;
    let places = sizes.iter().map(|size| {
        let from = at;
        at += size + gap + between;
        match is_reversed {
            true => (room.1 - from - size, room.1 - from),
            false => (room.0 + from, room.0 + from + size),
        }
    });
    places.collect()
}

impl BaseDocument {
    fn flex_items(
        &self,
        node: &Node,
        axes: &Axes,
        sides: impl Fn((Span, Span)) -> (Span, Span),
    ) -> Vec<FlexItem> {
        let children = node.layout_children.borrow();
        let ids: &[NodeId] = children.as_deref().unwrap_or_default();
        let nodes = ids.iter().filter_map(|id| self.get_node(*id));
        let in_flow = nodes
            .filter(|item| !item.is_out_of_flow() && item.taffy_display() != taffy::Display::None);
        let measured = in_flow.map(|item| {
            let (border_box, around) = boxes_of(item, axes);
            let (main, cross) = sides(around);
            FlexItem {
                main,
                cross,
                margin: sides(border_box).0.0 - main.0,
                is_on_baseline: self.is_flex_item_on_baseline(node, item),
            }
        });
        measured.collect()
    }

    fn is_flex_item_on_baseline(&self, container: &Node, item: &Node) -> bool {
        use taffy::{AlignItemsKeyword, FlexboxItemStyle as _};
        let around = self.layout_style_of(container);
        let own = self.layout_style_in(item, container.writing_mode());
        let align = own.align_self().unwrap_or(around.align_items());
        matches!(align.keyword, AlignItemsKeyword::Baseline)
    }
}

/// The tracks of a grid along an axis without those that are collapsed, and how many of them are before
/// each line
struct Tracks {
    spans: Vec<Span>,
    before: Vec<usize>,
}

impl Tracks {
    fn of(tracks: &taffy::DetailedGridTracksInfo<String>, turned: impl Fn(Span) -> Span) -> Self {
        let mut spans = Vec::with_capacity(tracks.positions.len());
        let mut before = vec![0];
        for (index, track) in tracks.positions.iter().enumerate() {
            let is_collapsed = tracks
                .collapsed_tracks
                .iter()
                .any(|range| range.contains(&index));
            if !is_collapsed {
                spans.push(turned((
                    track.start.min(track.end),
                    track.start.max(track.end),
                )));
            }
            before.push(spans.len());
        }
        Self { spans, before }
    }

    /// Which of the tracks are between two lines of the grid
    fn between(&self, from: u16, to: u16) -> std::ops::Range<usize> {
        let of = |line: u16| {
            let line = usize::from(line).saturating_sub(1);
            self.before.get(line).copied().unwrap_or(self.spans.len())
        };
        of(from)..of(to)
    }
}

/// Leaves nothing to join at the junctions in the `gaps` between the rows or the columns of a grid that
/// no rule in the `crossing` ones touches
fn find_joins(gaps: Option<&mut [Gap]>, crossing: Option<&[Gap]>, breaks: RuleBreak) {
    let crossing = crossing.unwrap_or_default();
    for (index, gap) in gaps.unwrap_or_default().iter_mut().enumerate() {
        for (junction, across) in gap.junctions.iter_mut().zip(crossing) {
            let beside = across.segments.iter().skip(index).take(2);
            if !beside.copied().any(|segment| segment.is_drawn(breaks)) {
                junction.join = Join::None;
            }
        }
    }
}

fn gaps_of_grid(
    node: &Node,
    axes: &Axes,
    rows: bool,
    visible: RuleVisibilityItems,
) -> Option<Vec<Gap>> {
    let DetailedLayoutInfo::Grid(grid) = &node.element_data()?.detailed_layout_info else {
        return None;
    };
    let columns_of = Tracks::of(&grid.columns, |span| axes.across(span));
    let rows_of = Tracks::of(&grid.rows, |span| span);
    // (`tracks` are those the gaps are between, and `crossing` those along them)
    let (tracks, crossing) = match rows {
        true => (&rows_of, &columns_of),
        false => (&columns_of, &rows_of),
    };
    let (first, last) = (crossing.spans.first()?, crossing.spans.last()?);
    let ends = (edge(first.0), edge(last.1));
    let areas = grid.items.iter().map(|item| {
        let across = columns_of.between(item.column_start, item.column_end);
        let down = rows_of.between(item.row_start, item.row_end);
        match rows {
            true => (down, across),
            false => (across, down),
        }
    });
    let areas: Vec<_> = areas.collect();
    let mut items_in: Vec<Vec<usize>> = vec![Vec::new(); tracks.spans.len()];
    for (index, (own, _)) in areas.iter().enumerate() {
        for items in items_in.get_mut(own.clone()).into_iter().flatten() {
            items.push(index);
        }
    }
    let junction = |pair: &[Span]| Junction {
        span: (pair[0].1, pair[1].0),
        passes: Passes::AtOthers,
        join: Join::Across,
    };
    let junctions: Vec<Junction> = crossing.spans.windows(2).map(junction).collect();
    let count = crossing.spans.len();
    let gaps = tracks.spans.windows(2).enumerate().map(|(index, pair)| {
        let mut junctions = junctions.clone();
        let mut blocked = vec![false; count];
        // (which of the segments an item is beside, and which junctions it goes on over, on each side)
        let mut beside = [vec![false; count], vec![false; count]];
        let mut over = [vec![false; count], vec![false; count]];
        for (side, track) in [index, index + 1].into_iter().enumerate() {
            for &item in &items_in[track] {
                let (own, along) = &areas[item];
                let spans = own.start <= index && own.end > index + 1;
                for at in along.clone() {
                    blocked[at] |= spans;
                    beside[side][at] = true;
                    over[side][at] |= at + 1 < along.end;
                }
            }
        }
        for (at, junction) in junctions.iter_mut().enumerate() {
            if over[0][at] && over[1][at] {
                junction.passes = Passes::Hidden;
            }
        }
        let shows = |at: usize| match visible {
            RuleVisibilityItems::Around => beside[0][at] || beside[1][at],
            RuleVisibilityItems::Between => beside[0][at] && beside[1][at],
            RuleVisibilityItems::All | RuleVisibilityItems::Normal => true,
        };
        let segments = (0..count).map(|at| Segment {
            blocked: blocked[at],
            shows: shows(at),
        });
        Gap {
            at: (pair[0].1 + pair[1].0) / 2.0,
            ends,
            segments: segments.collect(),
            junctions,
        }
    });
    Some(gaps.collect())
}

/// How many columns of the line between `above` and `below` a rule between their rows is by, and how many
/// rules there are between the columns of one
fn ruled_columns(
    columns: &Columns,
    visible: RuleVisibilityItems,
    sides: &[Option<Band>; 2],
) -> usize {
    let count_in = |band: Option<Band>| match band?.kind {
        BandKind::Columns(count) => Some(count),
        BandKind::Spanner | BandKind::Gap => None,
    };
    let [above, below] = sides.map(count_in);
    match (visible, below) {
        (RuleVisibilityItems::All, _) | (_, None) => columns.count,
        (RuleVisibilityItems::Around, Some(below)) => below.max(above.unwrap_or(0)),
        (RuleVisibilityItems::Between, Some(below)) => below.min(above.unwrap_or(below)),
        (RuleVisibilityItems::Normal, Some(below)) => below,
    }
}

/// How many of the gaps between columns have a rule in the band `index`: in what spans the columns
/// those that go on over it from beside it
fn rules_in_band(
    columns: &Columns,
    index: usize,
    breaks: RuleBreak,
    visible: RuleVisibilityItems,
) -> usize {
    let bands = &columns.bands;
    let rules_in = |band: &Band| match band.kind {
        BandKind::Columns(count) => match visible {
            RuleVisibilityItems::All => columns.all - 1,
            RuleVisibilityItems::Around => count.min(columns.all.max(columns.count) - 1),
            RuleVisibilityItems::Between | RuleVisibilityItems::Normal => count.saturating_sub(1),
        },
        BandKind::Spanner | BandKind::Gap => 0,
    };
    let is_gap = |band: &&Band| band.kind == BandKind::Gap;
    match bands.get(index) {
        Some(band) if band.kind == BandKind::Spanner && breaks == RuleBreak::None => {
            let before = bands[..index].iter().rev().find(|band| !is_gap(band));
            let after = bands[index + 1..].iter().find(|band| !is_gap(band));
            before.into_iter().chain(after).map(rules_in).max()
        }
        band => band.map(rules_in),
    }
    .unwrap_or(0)
}

/// The gaps between the lines of the columns of a container, or those between its columns, which what
/// spans all of them ends
fn gaps_of_columns(
    columns: &Columns,
    rows: bool,
    breaks: RuleBreak,
    (visible, crossing_breaks, crossing): (RuleVisibilityItems, RuleBreak, RuleVisibilityItems),
) -> Vec<Gap> {
    let bands = &columns.bands;
    let place = |column: usize| columns.first + column as f32 * (columns.width + columns.gap);
    let beside =
        |index: usize| [index.checked_sub(1), Some(index + 1)].map(|at| bands.get(at?).copied());
    let segment = |shows: bool| Segment {
        blocked: false,
        shows,
    };
    if rows {
        let gaps = (bands.iter().enumerate()).filter(|(_, band)| band.kind == BandKind::Gap);
        let gaps = gaps.map(|(index, band)| {
            let sides = beside(index);
            let count = columns.count;
            let shown = ruled_columns(columns, visible, &sides).min(count);
            let crossed = [index - 1, index + 1]
                .map(|at| rules_in_band(columns, at, crossing_breaks, crossing));
            let crossed = crossed[0].max(crossed[1]);
            let junctions = (1..count).map(|column| Junction {
                span: (place(column) - columns.gap, place(column)),
                passes: Passes::AtOthers,
                join: match column <= crossed {
                    true => Join::Middle,
                    false => Join::None,
                },
            });
            Gap {
                at: (band.top + band.end) / 2.0,
                ends: (edge(place(0)), edge(place(count) - columns.gap)),
                junctions: junctions.collect(),
                segments: (0..count).map(|column| segment(column < shown)).collect(),
            }
        });
        return gaps.collect();
    }
    let ends = match (bands.first(), bands.last()) {
        (Some(first), Some(last)) => (edge(first.top), edge(last.end)),
        _ => return Vec::new(),
    };
    let ruled = (0..bands.len()).map(|index| rules_in_band(columns, index, breaks, visible));
    let ruled: Vec<usize> = ruled.collect();
    let most = ruled.iter().copied().max().unwrap_or(0);
    let gaps = (0..most).map(|gap| {
        let mut junctions = Vec::new();
        let mut segments = Vec::new();
        for (index, band) in bands.iter().enumerate() {
            if band.kind == BandKind::Gap {
                continue;
            }
            let before = index.checked_sub(1).map(|index| bands[index]);
            let junction = match before {
                Some(across) if across.kind == BandKind::Gap => {
                    let rows = ruled_columns(columns, crossing, &beside(index - 1));
                    Some(Junction {
                        span: (across.top, across.end),
                        passes: Passes::AtOthers,
                        join: match gap < rows {
                            true => Join::Across,
                            false => Join::None,
                        },
                    })
                }
                Some(_) => Some(Junction {
                    span: (band.top, band.top),
                    passes: Passes::AtOthers,
                    join: Join::None,
                }),
                None => None,
            };
            junctions.extend(junction);
            segments.push(segment(gap < ruled[index]));
        }
        Gap {
            at: place(gap + 1) - columns.gap / 2.0,
            ends,
            junctions,
            segments,
        }
    });
    gaps.collect()
}

#[cfg(test)]
mod tests;
