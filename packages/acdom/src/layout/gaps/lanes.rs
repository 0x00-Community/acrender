//! acrender: the gaps of `display: grid-lanes`: those between its tracks, and in each track those
//! between the items stacked in it

use super::{
    Axes, Gap, GapEnd, Join, Junction, Passes, Segment, Span, Tracks, boxes_of, content_of, edge,
};
use crate::layout::resolve_calc_value;
use crate::node::Node;
use crate::{BaseDocument, NodeId};
use acss::properties::keywords::{RuleBreak, RuleVisibilityItems};
use taffy::{
    AlignContentKeyword, AlignmentSafety, DetailedLayoutInfo, GridContainerStyle as _,
    ResolveOrZero as _,
};

pub(super) struct Lanes {
    are_rows: bool,
    /// Where each track is across, and whether items are placed from the last one on
    tracks: Vec<Span>,
    is_track_reverse: bool,
    /// From where to where the gaps between the tracks go
    room: Span,
    /// How far apart the items are
    gap: f32,
    items: Vec<Item>,
    /// What is between the items of each track, in the order they are stacked in. It is where it was
    /// before the items were aligned
    gutters: Vec<Vec<Span>>,
}

struct Item {
    tracks: std::ops::Range<usize>,
    /// Its border box across the tracks
    across: Span,
    /// Its border box and its margin box along them
    border: Span,
    margin: Span,
}

fn overlap(a: Span, b: Span) -> bool {
    a.0.max(b.0) < a.1.min(b.1)
}

impl Lanes {
    pub(super) fn of(doc: &BaseDocument, node: &Node, axes: &Axes) -> Option<Self> {
        let DetailedLayoutInfo::GridLanes(info) = &node.element_data()?.detailed_layout_info else {
            return None;
        };
        let are_rows = info.columns().is_none();
        let tracks = Tracks::of(&info.tracks, |span| match are_rows {
            true => span,
            false => axes.across(span),
        });
        let along = |(x, y): (Span, Span)| if are_rows { x } else { y };
        let across = |(x, y): (Span, Span)| if are_rows { y } else { x };
        let children = node.layout_children.borrow();
        let ids: &[NodeId] = children.as_deref().unwrap_or_default();
        let nodes = ids.iter().filter_map(|id| doc.get_node(*id));
        let in_flow = nodes
            .filter(|item| !item.is_out_of_flow() && item.taffy_display() != taffy::Display::None);
        let items = in_flow.zip(&info.items).map(|(item, place)| {
            let (border, margin) = boxes_of(item, axes);
            Item {
                tracks: tracks.between(place.start, place.end),
                across: across(border),
                border: along(border),
                margin: along(margin),
            }
        });
        let items = items.collect();
        let mirror = node.mirror();
        let mut style = doc.layout_style_of(node);
        style.mirror = mirror.clone();
        let content = along(content_of(node, axes));
        let (gap, align) = match are_rows {
            true => (style.gap().width, style.justify_content()),
            false => (style.gap().height, style.align_content()),
        };
        let is_turned = |rows: bool| {
            let mirror = mirror.as_ref();
            mirror.is_some_and(|mirror| if rows { mirror.down } else { mirror.across })
        };
        let mut lanes = Self {
            are_rows,
            is_track_reverse: is_turned(are_rows),
            tracks: tracks.spans,
            room: content,
            gap: gap.resolve_or_zero(Some(content.1 - content.0), resolve_calc_value),
            items,
            gutters: Vec::new(),
        };
        lanes.stack(content, is_turned(!are_rows), align);
        Some(lanes)
    }

    /// Finds the gutters, by placing the items once more as they were before they were aligned
    fn stack(&mut self, content: Span, is_fill_reverse: bool, align: taffy::AlignContent) {
        // (from where the lanes fill from)
        let onward = |span: Span| match is_fill_reverse {
            true => (
                content.0 + content.1 - span.1,
                content.0 + content.1 - span.0,
            ),
            false => span,
        };
        let mut order: Vec<&Item> = self.items.iter().collect();
        order.sort_by(|a, b| onward(a.margin).0.total_cmp(&onward(b.margin).0));
        let mut ends: Vec<Option<f32>> = vec![None; self.tracks.len()];
        let mut gutters: Vec<Vec<Span>> = vec![Vec::new(); self.tracks.len()];
        let mut end = 0.0f32;
        for item in order {
            let ends = ends.get_mut(item.tracks.clone()).unwrap_or_default();
            let at = ends.iter().flatten().copied().fold(0.0, f32::max);
            let size = item.margin.1 - item.margin.0;
            let beside = gutters.iter_mut().skip(item.tracks.start);
            for (before, gutters) in ends.iter_mut().zip(beside) {
                if before.is_some() {
                    gutters.push((at - self.gap, at));
                }
                *before = Some(at + (size + self.gap).max(0.0));
            }
            end = end.max(at + size);
        }
        let free = match content.1 - content.0 - end {
            free if align.safety == AlignmentSafety::Safe => free.max(0.0),
            free => free,
        };
        use AlignContentKeyword as To;
        let offset = match align.keyword {
            To::Center | To::SpaceAround | To::SpaceEvenly => free / 2.0,
            To::End | To::FlexEnd => free,
            _ => 0.0,
        };
        let start = content.0 + offset;
        let placed = |span: Span| onward((start + span.0, start + span.1));
        for gutter in gutters.iter_mut().flatten() {
            *gutter = placed(*gutter);
        }
        self.gutters = gutters;
        self.room = match align.keyword {
            To::Normal | To::Stretch => placed((0.0, end.max(content.1 - content.0))),
            _ => placed((0.0, end)),
        };
    }

    /// The gaps between the rows or between the columns, those between the items of each track by
    /// themselves. `crossing` is how the rules that cross them are drawn
    pub(super) fn gaps(
        &self,
        rows: bool,
        visible: RuleVisibilityItems,
        crossing: (RuleBreak, RuleVisibilityItems),
    ) -> Vec<Vec<Gap>> {
        if rows != self.are_rows {
            return self.between_items(crossing);
        }
        let mut gaps = self.between_tracks(visible);
        if self.is_track_reverse {
            gaps.reverse();
        }
        vec![gaps]
    }

    fn between_tracks(&self, visible: RuleVisibilityItems) -> Vec<Gap> {
        let pairs = self.tracks.windows(2).enumerate();
        pairs
            .map(|(index, pair)| {
                let (junctions, segments) = self.parts_between(index, visible);
                Gap {
                    at: (pair[0].1 + pair[1].0) / 2.0,
                    ends: (edge(self.room.0), edge(self.room.1)),
                    junctions,
                    segments,
                }
            })
            .collect()
    }

    /// The parts of the gap between the track at `index` and the next one
    fn parts_between(
        &self,
        index: usize,
        visible: RuleVisibilityItems,
    ) -> (Vec<Junction>, Vec<Segment>) {
        let sides = [index, index + 1].map(|track| {
            let beside = self.items.iter().filter(move |item| {
                item.tracks.contains(&track) && overlap(item.across, self.tracks[track])
            });
            beside.map(|item| item.border).collect::<Vec<_>>()
        });
        let gap = (self.tracks[index].1, self.tracks[index + 1].0);
        let over = self.items.iter().filter(|item| {
            let is_over = item.tracks.contains(&index) && item.tracks.contains(&(index + 1));
            is_over && item.across.0 <= gap.0 && item.across.1 >= gap.1
        });
        let is_under = |span: Span| {
            let mut over = over.clone();
            over.any(|item| overlap(item.border, span))
        };
        // (such an item keeps what is beside its gutters too)
        let over_with_gutters: Vec<Span> = (over.clone())
            .map(|item| {
                let (from, to) = (item.margin.0 - self.gap, item.margin.1 + self.gap);
                (from.min(item.border.0), to.max(item.border.1))
            })
            .collect();

        let mut junctions: Vec<Junction> = Vec::new();
        let gutters = self.gutters.iter().skip(index).take(2).flatten();
        let mut gutters: Vec<Span> = gutters.copied().collect();
        gutters.sort_by(|a, b| a.0.total_cmp(&b.0));
        for gutter in gutters {
            match junctions.last_mut() {
                Some(before) if gutter.0 <= before.span.1 + 0.01 => {
                    before.span.1 = before.span.1.max(gutter.1);
                }
                _ => junctions.push(Junction {
                    span: gutter,
                    passes: Passes::AtOthers,
                    join: Join::Across,
                }),
            }
        }
        for junction in &mut junctions {
            if is_under(junction.span) {
                junction.passes = Passes::UnderItems;
            }
        }
        // Where a rule ends without one that crosses it
        let mut cuts: Vec<f32> = (over_with_gutters.iter())
            .flat_map(|&(from, to)| [from, to])
            .collect();
        if visible == RuleVisibilityItems::Between {
            let edges = sides.iter().flatten().flat_map(|&(from, to)| [from, to]);
            cuts.extend(edges);
        }
        cuts.sort_by(f32::total_cmp);
        cuts.dedup();
        let met = junctions.clone();
        cuts.retain(|&at| {
            let is_met = |junction: &Junction| junction.span.0 <= at && at <= junction.span.1;
            self.room.0 < at && at < self.room.1 && !met.iter().any(is_met)
        });
        junctions.extend(cuts.into_iter().map(|at| Junction {
            span: (at, at),
            passes: Passes::Hidden,
            join: Join::None,
        }));
        junctions.sort_by(|a, b| a.span.0.total_cmp(&b.span.0));

        let starts = junctions.iter().map(|junction| junction.span.1);
        let starts = std::iter::once(self.room.0).chain(starts);
        let ends = junctions.iter().map(|junction| junction.span.0);
        let ends = ends.chain(std::iter::once(self.room.1));
        let segments = starts.zip(ends).map(|part| {
            let is_by = |items: &Vec<Span>| items.iter().any(|&item| overlap(item, part));
            Segment {
                blocked: over_with_gutters.iter().any(|&over| overlap(over, part)),
                shows: match visible {
                    RuleVisibilityItems::Around => sides.iter().any(is_by),
                    RuleVisibilityItems::Between => sides.iter().all(is_by),
                    RuleVisibilityItems::All | RuleVisibilityItems::Normal => true,
                },
            }
        });
        let segments = segments.collect();
        (junctions, segments)
    }

    fn between_items(&self, (breaks, visible): (RuleBreak, RuleVisibilityItems)) -> Vec<Vec<Gap>> {
        let crossing = self.between_tracks(visible);
        let tracks = self.tracks.iter().zip(&self.gutters).enumerate();
        let gaps_in = |(index, (&(from, to), gutters)): (usize, (&Span, &Vec<Span>))| {
            // The side of the track next to the one `beside` it, with the gap at `between` in the middle
            let side = |at: f32, between: Option<usize>, beside: usize, gutter: Span| {
                let near = self.tracks.get(beside).filter(|_| between.is_some());
                let (Some(near), Some(gap)) = (near, between.and_then(|at| crossing.get(at)))
                else {
                    return edge(at);
                };
                let is_joined = meets_another(gap, gutter, breaks, &self.gutters[beside]);
                GapEnd {
                    at,
                    crossing: Some((near.0 - at).max(at - near.1)),
                    join: match is_joined {
                        true => Join::Across,
                        false => Join::None,
                    },
                }
            };
            let gaps = gutters.iter().map(|&gutter| Gap {
                at: (gutter.0 + gutter.1) / 2.0,
                ends: (
                    side(from, index.checked_sub(1), index.wrapping_sub(1), gutter),
                    side(to, Some(index), index + 1, gutter),
                ),
                junctions: Vec::new(),
                segments: vec![super::SHOWN],
            });
            gaps.collect()
        };
        tracks.map(gaps_in).collect()
    }
}

/// Whether a rule in `gap`, between two tracks, or one in a gutter `across` it is drawn up to where the
/// one in `gutter` meets it
fn meets_another(gap: &Gap, gutter: Span, breaks: RuleBreak, across: &[Span]) -> bool {
    let middle = (gutter.0 + gutter.1) / 2.0;
    let mut met = gap.junctions.iter().enumerate();
    let Some((at, junction)) = met.find(|(_, j)| j.span.0 <= middle && middle <= j.span.1) else {
        return false;
    };
    let mut beside = gap.segments.iter().skip(at).take(2);
    beside.any(|segment| segment.is_drawn(breaks))
        || across.iter().any(|&other| overlap(other, junction.span))
}
