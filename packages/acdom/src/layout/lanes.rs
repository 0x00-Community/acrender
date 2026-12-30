//! What Taffy leaves out of `display: grid-lanes` (css-grid-3): lanes that go the other way.
//!
//! `fill-reverse` stacks the items from the end of the lanes, and `track-reverse` has the tracks go from
//! there. Such lanes are laid out turned over ([`acss_taffy::Mirror`]), from the start and with the
//! tracks, and the margins, places and alignments of the items turned over too, and where the items and the
//! tracks are is turned back then.

use std::sync::Arc;

use acss::values::display::{Display, Inside};
use acss::values::grid::GridLanesDirection;
use acss::values::grid::GridTemplateAreas;
use acss_taffy::{Mirror, TurnedTracks, convert, turned_name};
use taffy::{
    CoreStyle as _, DetailedGridLanesInfo, GridContainerStyle as _, GridItemStyle as _,
    LayoutGridContainer as _, LayoutInput, LayoutOutput, LayoutPartialTree as _, NodeId, Point,
    Rect, ResolveOrZero as _, RunMode, Size, compute_grid_lanes_layout,
};

use super::{LayoutPassState, dom_node_id, resolve_calc_value};
use crate::{BaseDocument, Node};

#[cfg(test)]
mod tests;

/// Where the lanes laid out turned over are turned back: a point at `x` of them is at `pivot - x`
type Pivots = Point<Option<f32>>;

/// `rect` where it is once it is turned back
fn turn(rect: Rect<f32>, pivots: Pivots) -> Rect<f32> {
    let (left, right) = match pivots.x {
        Some(pivot) => (pivot - rect.right, pivot - rect.left),
        None => (rect.left, rect.right),
    };
    let (top, bottom) = match pivots.y {
        Some(pivot) => (pivot - rect.bottom, pivot - rect.top),
        None => (rect.top, rect.bottom),
    };
    Rect {
        left,
        right,
        top,
        bottom,
    }
}

/// What Taffy tells of lanes with just the explicit tracks of `turned`, from the last to the first
fn lanes_of(
    turned: &taffy::DetailedGridTracksInfo<String>,
    columns: bool,
    areas: &GridTemplateAreas,
) -> Option<DetailedGridLanesInfo<String>> {
    let before = usize::from(turned.negative_implicit_tracks);
    let count = usize::from(turned.explicit_tracks);
    let explicit = turned.positions.iter().skip(before).take(count).rev();
    let tracks = explicit
        .map(|track| {
            taffy::GridTemplateComponent::Single(taffy::prelude::length(track.end - track.start))
        })
        .collect::<Vec<_>>();
    let names = (0..=count).rev().map(|line| {
        let names = turned.line_names.line(line).iter();
        names.map(|name| turned_name(name)).collect::<Vec<_>>()
    });
    let names = names.collect();
    let (rows, area_columns) = convert::grid_template_area_counts(areas);
    let mut style = taffy::Style::<String> {
        display: taffy::Display::GridLanes,
        grid_template_areas: (rows > 0).then(|| taffy::GridTemplateAreas {
            areas: convert::grid_template_areas(areas),
            row_count: rows,
            column_count: area_columns,
        }),
        ..Default::default()
    };
    if columns {
        style.grid_lanes_direction = taffy::GridLanesDirection::Column;
        (
            style.grid_template_columns,
            style.grid_template_column_names,
        ) = (tracks, names);
    } else {
        style.grid_lanes_direction = taffy::GridLanesDirection::Row;
        (style.grid_template_rows, style.grid_template_row_names) = (tracks, names);
    }
    let mut tree = taffy::TaffyTree::<()>::new();
    // (Taffy takes what has no children for no lanes)
    let nothing = tree
        .new_leaf(taffy::Style {
            display: taffy::Display::None,
            ..Default::default()
        })
        .ok()?;
    let lanes = tree.new_with_children(style, &[nothing]).ok()?;
    tree.compute_layout(
        lanes,
        <Size<_> as taffy::prelude::TaffyMaxContent>::MAX_CONTENT,
    )
    .ok()?;
    match tree.detailed_layout_info(lanes) {
        taffy::DetailedLayoutInfo::GridLanes(info) => Some(info.as_ref().clone()),
        _ => None,
    }
}

impl Node {
    /// Whether the box is laid out turned over, across and down: whether it is lanes that go the other way
    pub(super) fn turns(&self) -> [bool; 2] {
        let Some(style) = self.style() else {
            return [false; 2];
        };
        let is_lanes = matches!(
            style.groups.display(),
            Display::Pair {
                inside: Inside::GridLanes,
                ..
            }
        );
        match *style.groups.grid_lanes_direction() {
            GridLanesDirection::Along {
                column,
                track_reverse,
                fill_reverse,
                ..
            } if is_lanes => match column {
                true => [track_reverse, fill_reverse],
                false => [fill_reverse, track_reverse],
            },
            _ => [false; 2],
        }
    }

    /// How the box is turned over, when it is lanes that go the other way
    pub(super) fn mirror(&self) -> Option<Mirror> {
        let [across, down] = self.turns();
        let style = self.style().filter(|_| across || down)?;
        let groups = &style.groups;
        let GridLanesDirection::Along {
            column: columns,
            track_reverse,
            ..
        } = *groups.grid_lanes_direction()
        else {
            return None;
        };
        Some(Mirror {
            across,
            down,
            columns,
            items: Size {
                width: *groups.justify_items(),
                height: *groups.align_items(),
            },
            tracks: track_reverse.then(|| Arc::new(TurnedTracks::new(style, columns))),
        })
    }
}

impl BaseDocument {
    /// Whether the tracks of `lanes` are columns
    pub(super) fn are_lanes_columns(&self, lanes: &Node) -> bool {
        let style = self.layout_style_of(lanes);
        match style.grid_lanes_direction() {
            taffy::GridLanesDirection::Column => true,
            taffy::GridLanesDirection::Row => false,
            taffy::GridLanesDirection::Normal => {
                let columns = style.grid_template_columns().into_iter().flatten().next();
                let rows = style.grid_template_rows().into_iter().flatten().next();
                columns.is_some() || rows.is_none()
            }
        }
    }
}

impl LayoutPassState<'_> {
    pub(super) fn mirror_of(&self, lanes: crate::NodeId) -> Option<Mirror> {
        let (of, mirror) = self.mirrored.as_ref()?;
        (*of == lanes).then(|| mirror.clone())
    }

    pub(super) fn compute_lanes(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.lay_out_level(node_id, inputs, Self::compute_lanes_of)
    }

    fn compute_lanes_of(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let lanes = dom_node_id(node_id);
        let mirror = self.nodes[lanes].mirror();
        let around = std::mem::replace(
            &mut self.mirrored,
            mirror.clone().map(|mirror| (lanes, mirror)),
        );
        let mut output = compute_grid_lanes_layout(self, node_id, inputs);
        self.mirrored = around;
        if inputs.run_mode == RunMode::PerformLayout && !self.is_looked_at(lanes) {
            if let Some(mirror) = mirror {
                self.turn_back(node_id, inputs, mirror, &mut output);
            }
            if output.baselines.first.is_some() {
                let first = self.baseline_of_items(&self.nodes[lanes], false);
                output.baselines.first = first.or(output.baselines.first);
            }
        }
        output
    }

    fn turn_back(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        mirror: Mirror,
        output: &mut LayoutOutput,
    ) {
        let lanes = dom_node_id(node_id);
        let style = self.get_core_container_style(node_id);
        let basis = inputs.parent_size.width;
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        let rtl = style.direction().is_rtl();
        let scrolls = {
            let overflow = style.overflow();
            overflow.x.is_scroll_container() || overflow.y.is_scroll_container()
        };
        let bars = style.scrollbar_width();
        let gutter = Size {
            width: if style.overflow().y == taffy::Overflow::Scroll {
                bars
            } else {
                0.0
            },
            height: if style.overflow().x == taffy::Overflow::Scroll {
                bars
            } else {
                0.0
            },
        };
        drop(style);
        let size = output.size;
        // The content box, whose middle everything is turned about
        let inner = Rect {
            left: border.left + padding.left + if rtl { gutter.width } else { 0.0 },
            right: size.width - border.right - padding.right - if rtl { 0.0 } else { gutter.width },
            top: border.top + padding.top,
            bottom: size.height - border.bottom - padding.bottom - gutter.height,
        };
        let node = &self.nodes[lanes];
        let groups = node.style().map(|style| &style.groups);
        let is_normal = groups.is_some_and(|groups| {
            let along_tracks = match mirror.columns {
                true => groups.justify_content(),
                false => groups.align_content(),
            };
            matches!(along_tracks.value, "normal" | "stretch")
        });
        let tracks = node.grid_tracks().filter(|_| is_normal);
        // Tracks that have room to spare are where they would be if they went the other way, and so are
        // those too wide for lanes that do not scroll
        let pivot = |start: f32, end: f32, tracks: Option<(f32, f32)>| match tracks {
            Some((from, to)) if !scrolls || to - from < end - start => from + to,
            _ => start + end,
        };
        let pivots = Point {
            x: mirror.across.then(|| {
                let tracks = tracks.filter(|_| mirror.columns);
                pivot(inner.left, inner.right, tracks.map(|t| (t.left, t.right)))
            }),
            y: mirror.down.then(|| {
                let tracks = tracks.filter(|_| !mirror.columns);
                pivot(inner.top, inner.bottom, tracks.map(|t| (t.top, t.bottom)))
            }),
        };
        self.turn_tracks_back(lanes, &mirror, pivots);

        let children = self.nodes[lanes].layout_children.borrow().clone();
        let mut moved = std::collections::HashMap::new();
        for child in children.into_iter().flatten() {
            let node = &mut self.nodes[child];
            if node.is_out_of_flow() || node.taffy_display() == taffy::Display::None {
                continue;
            }
            let layout = node.unrounded_layout_mut();
            let (at, size) = (layout.location, layout.size);
            layout.location = Point {
                x: pivots.x.map_or(at.x, |pivot| pivot - at.x - size.width),
                y: pivots.y.map_or(at.y, |pivot| pivot - at.y - size.height),
            };
            layout.margin = mirror.turned(layout.margin);
            let by = Point {
                x: layout.location.x - at.x,
                y: layout.location.y - at.y,
            };
            moved.insert(child, by);
        }
        for candidate in output.oof_candidates.as_mut_slice() {
            let above = |&id: &crate::NodeId| self.nodes[id].layout_parent.get();
            if above(&dom_node_id(candidate.node)) == Some(lanes) {
                let area = self.static_area_in_lanes(node_id, candidate, inner, padding);
                let place = &mut candidate.static_position;
                place.x.area = taffy::Line {
                    start: area.left,
                    end: area.right,
                };
                place.y.area = taffy::Line {
                    start: area.top,
                    end: area.bottom,
                };
                continue;
            }
            let mut path = std::iter::successors(Some(dom_node_id(candidate.node)), above);
            let Some(by) = path.find_map(|id| moved.get(&id)) else {
                continue;
            };
            let place = &mut candidate.static_position;
            place.x.area = place.x.area.map(|at| at + by.x);
            place.y.area = place.y.area.map(|at| at + by.y);
        }

        // From the padding box; at the sides turned over is the padding of the other side
        let origin = Point {
            x: border.left + if rtl { gutter.width } else { 0.0 },
            y: border.top,
        };
        let padding = if scrolls { padding } else { Rect::ZERO };
        let room = Size {
            width: (size.width - border.left - border.right - gutter.width).max(0.0),
            height: (size.height - border.top - border.bottom - gutter.height).max(0.0),
        };
        let was = output.scrollable_overflow_rect;
        let from_padding_box = Pivots {
            x: pivots
                .x
                .map(|x| x - 2.0 * origin.x + padding.right - padding.left),
            y: pivots
                .y
                .map(|y| y - 2.0 * origin.y + padding.bottom - padding.top),
        };
        let rect = turn(was.rect(), from_padding_box);
        let mut rect = Rect {
            left: rect.left.min(0.0),
            top: rect.top.min(0.0),
            right: rect.right.max(if mirror.across { room.width } else { 0.0 }),
            bottom: rect.bottom.max(if mirror.down { room.height } else { 0.0 }),
        };
        let mut reversed = was.is_reversed();
        if scrolls {
            reversed.x ^= mirror.across;
            reversed.y ^= mirror.down;
            match reversed.x {
                true => rect.right = rect.right.min(room.width),
                false => rect.left = 0.0,
            }
            match reversed.y {
                true => rect.bottom = rect.bottom.min(room.height),
                false => rect.top = 0.0,
            }
        }
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(rect, reversed);
    }

    /// Tells of the tracks laid out turned over where they are, as Taffy tells of tracks: it reads the
    /// names and the areas of the lines from lanes of just these tracks
    fn turn_tracks_back(&mut self, lanes: crate::NodeId, mirror: &Mirror, pivots: Pivots) {
        let node = &self.nodes[lanes];
        let pivot = if mirror.columns { pivots.x } else { pivots.y };
        let info = node
            .element_data()
            .map(|element| &element.detailed_layout_info);
        let (Some(pivot), Some(style), Some(taffy::DetailedLayoutInfo::GridLanes(turned))) = (
            pivot.filter(|_| mirror.tracks.is_some()),
            node.style(),
            info,
        ) else {
            return;
        };
        let areas = style.groups.grid_template_areas();
        let Some(mut info) = lanes_of(&turned.tracks, mirror.columns, areas) else {
            return;
        };
        let count = turned.tracks.positions.len();
        let line = |line: u16| (count as u16 + 2).saturating_sub(line);
        let own = &mut info.tracks;
        own.negative_implicit_tracks = turned.tracks.positive_implicit_tracks;
        own.explicit_tracks = turned.tracks.explicit_tracks;
        own.positive_implicit_tracks = turned.tracks.negative_implicit_tracks;
        let positions = turned.tracks.positions.iter().rev();
        own.positions = positions
            .map(|track| taffy::Line {
                start: pivot - track.end,
                end: pivot - track.start,
            })
            .collect();
        let collapsed = turned.tracks.collapsed_tracks.iter().rev();
        own.collapsed_tracks = collapsed
            .map(|run| count - run.end..count - run.start)
            .collect();
        own.empty_axis_line = turned.tracks.empty_axis_line.map(|line| pivot - line);
        let items = turned.items.iter();
        info.items = items
            .map(|item| taffy::DetailedGridLanesItemInfo {
                start: line(item.end),
                end: line(item.start),
            })
            .collect();
        if let Some(element) = self.nodes[lanes].element_data_mut() {
            element.detailed_layout_info = taffy::DetailedLayoutInfo::GridLanes(Box::new(info));
        }
    }

    /// Where a child of lanes that is out of the flow is aligned to if nothing else places it: its area of
    /// the lanes if they are its containing block, or else what is in their padding, `inner`
    fn static_area_in_lanes(
        &self,
        node_id: NodeId,
        candidate: &taffy::OofCandidate,
        inner: Rect<f32>,
        padding: Rect<f32>,
    ) -> Rect<f32> {
        let style = self.get_core_container_style(node_id);
        let claims = style.is_containing_block();
        let is_owner = match candidate.position {
            taffy::Position::Fixed => claims.fixed,
            _ => claims.absolute,
        };
        let info = self.nodes[dom_node_id(node_id)].element_data();
        let info = info.map(|element| &element.detailed_layout_info);
        let (true, Some(taffy::DetailedLayoutInfo::GridLanes(info))) = (is_owner, info) else {
            return inner;
        };
        let child = self.get_grid_child_style(candidate.node);
        let (rows, columns) = (child.grid_row(), child.grid_column());
        let padding_box = Rect {
            left: inner.left - padding.left,
            right: inner.right + padding.right,
            top: inner.top - padding.top,
            bottom: inner.bottom + padding.bottom,
        };
        info.resolve_absolute_grid_area(rows, columns, style.direction(), padding_box)
    }
}
