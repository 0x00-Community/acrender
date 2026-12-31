//! acrender: `position: sticky` (CSS Positioned Layout 3, 3.4). Layout places a sticky box where it
//! would be in the flow; afterwards, and whenever a scroll offset changes, each sticky box is moved
//! by the least that keeps its inset edges inside its scroll container's scrollport (deflated by
//! the scroller's padding), without leaving its containing block's content box (deflated by the
//! box's margins). The offsets are computed as Chrome does (`StickyPositionScrollingConstraints::
//! ComputeStickyOffset`: right before left, bottom before top) and are kept apart from the layout
//! so that a relayout always starts from the box's place in the flow.

use crate::maps::HashMap;

use crate::BaseDocument;
use crate::layout::table::TableContext;
use crate::node::SpecialElementData;
use crate::resolved_style::{InsetSide, UsedPosition};
use crate::traits::node_id::NodeId;

const ZERO: taffy::Point<f32> = taffy::Point { x: 0.0, y: 0.0 };

/// Physical edges, in document coordinates at the current scroll offsets
#[derive(Clone, Copy, Debug)]
pub(crate) struct Edges {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

impl Edges {
    /// These at the left and the right, and `rows` at the top and the bottom
    fn with_rows_of(self, rows: Self) -> Self {
        Self {
            top: rows.top,
            bottom: rows.bottom,
            ..self
        }
    }
}

/// Whether `node` is an inline element without a box of its own
fn is_span(node: &crate::node::Node) -> bool {
    node.is_non_atomic_inline() && !node.is_in_parts()
}

/// Whether a box with the writing `axes` ends at its left, and at its top
fn ends_of(axes: acss::properties::WritingAxes) -> [bool; 2] {
    use acss::properties::{LogicalSide, PhysicalSide};
    if !cfg!(feature = "writing-mode") {
        return [axes.rtl, false];
    }
    let ends = [LogicalSide::InlineEnd, LogicalSide::BlockEnd].map(|side| axes.physical(side));
    [PhysicalSide::Left, PhysicalSide::Top].map(|side| ends.contains(&side))
}

/// Makes the inset at the end of an axis, the first of the two if `ends_first`, no larger than leaves `room` for the
/// other
fn give_way([first, second]: [&mut Option<f32>; 2], ends_first: bool, room: f32) {
    let (start, end) = match ends_first {
        true => (second, first),
        false => (first, second),
    };
    if let (Some(start), Some(end)) = (start, end) {
        *end = end.min(room - *start);
    }
}

/// How far a sticky box is from where its insets have it along an axis, and the most it may move
/// there: `back`, to the left or up, by the inset at the right or the bottom, and `on` by the other
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pull {
    pub(crate) back: Option<[f32; 2]>,
    pub(crate) on: Option<[f32; 2]>,
}

impl Pull {
    fn offset(self) -> f32 {
        let back = (self.back).map_or(0.0, |[by, most]| by.min(0.0).max(most.min(0.0)));
        let on = (self.on).map_or(0.0, |[by, most]| by.max(0.0).min(most.max(0.0)));
        back + on
    }
}

/// The scrollers a sticky box sticks in along each axis (`None`: the page), and what pulls it
type Pulls = ([Option<NodeId>; 2], [Pull; 2]);

/// What the last [`BaseDocument::update_sticky_offsets`] found of each sticky box
pub(crate) type StickyPulls = HashMap<NodeId, Pulls>;

/// A box that sticks along an axis, and how far it is moved now
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stick {
    pub(crate) pull: Pull,
    pub(crate) moved: f32,
}

impl BaseDocument {
    /// Take every box a sticky offset moved back to its place in the flow, before a layout that
    /// may or may not place it again (a cached subtree keeps its boxes where they were).
    pub(crate) fn lift_sticky_offsets(&mut self) {
        self.sticky_nodes.clear();
        self.sticky_pulls.clear();
        for id in std::mem::take(&mut self.sticky_shifted) {
            let Some(node) = self.nodes.get_mut(id) else {
                continue;
            };
            let offset = std::mem::replace(&mut node.layout_data_mut().sticky_offset, ZERO);
            if is_span(node) {
                continue;
            }
            let location = &mut node.final_layout_mut().location;
            location.x -= offset.x;
            location.y -= offset.y;
        }
        self.carried_by_spans.clear();
        for root in std::mem::take(&mut self.stuck_lines) {
            let generation = self.nodes.next_text_generation();
            if let Some(text) = self.text_of(root)
                && !text.stuck.is_empty()
            {
                text.stuck.clear();
                text.generation = generation;
            }
        }
    }

    fn text_of(&mut self, root: NodeId) -> Option<&mut crate::node::TextLayout> {
        let element = self.nodes.get_mut(root)?.element_data_mut()?;
        element.inline_layout_data.as_deref_mut()
    }

    /// The inline root whose lines the sticky box `node` is an inline element in, unless it has a box of its own
    fn root_of_span<'a>(&self, node: &'a crate::node::Node) -> Option<&'a crate::node::Node> {
        is_span(node).then(|| node.inline_root_ancestor()).flatten()
    }

    /// Moves the inline element `span`, in the lines of `root`, and what is in it by `delta`
    fn shift_span(&mut self, root: NodeId, span: NodeId, delta: taffy::Point<f32>) {
        let mut spans = vec![span];
        let mut boxes = Vec::new();
        let mut pending = vec![span];
        while let Some(id) = pending.pop() {
            for child in self.nodes.inline_content(root, &self.nodes[id]) {
                let node = &self.nodes[child];
                let contents = (node.display_style()).is_some_and(|display| {
                    display.inside() == crate::layout::display::DisplayInside::Contents
                });
                if node.is_non_atomic_inline() || contents || !node.is_element() {
                    spans.push(child);
                    pending.push(child);
                } else if !node.is_out_of_flow() && !node.is_float() {
                    boxes.push(child);
                }
            }
        }
        // The positioned boxes that one of the spans contains are placed with the lines too
        for &placed in self.nodes[root].hoisted_children.borrow().iter() {
            let above = |id: &NodeId| self.nodes.get(*id).and_then(|node| node.parent);
            let contains = |id: &NodeId| {
                self.nodes.get(*id).is_some_and(|node| {
                    *id == root || node.taffy_position() != taffy::Position::Static
                })
            };
            let container = std::iter::successors(above(&placed), above).find(contains);
            if container.is_some_and(|container| spans.contains(&container)) {
                boxes.push(placed);
            }
        }
        let generation = self.nodes.next_text_generation();
        if let Some(text) = self.text_of(root) {
            let moved = text.line_space().shift(delta);
            for &id in spans.iter().chain(&boxes) {
                let stuck = text.stuck.entry(id).or_insert(ZERO);
                stuck.x += moved.x;
                stuck.y += moved.y;
            }
            text.generation = generation;
        }
        self.stuck_lines.insert(root);
        let sticks = |id: &NodeId| self.nodes[*id].taffy_position() == taffy::Position::Sticky;
        spans.retain(sticks);
        for id in spans.into_iter().chain(boxes) {
            if id != span {
                let carried = self.carried_by_spans.entry(id).or_insert(ZERO);
                carried.x += delta.x;
                carried.y += delta.y;
            }
            self.shift_sticky(id, delta);
        }
    }

    /// Order the sticky boxes the layout listed so that each comes after every box whose offset
    /// moves it: its ancestors (a sticky row or row group moves the cells in it, which the table
    /// places, and the layout lists those parts after them).
    pub(crate) fn order_sticky_nodes(&mut self) {
        let depth = |id: NodeId| {
            let mut depth = 0usize;
            let mut current = self.nodes.get(id).and_then(|node| node.parent);
            while let Some(parent) = current.and_then(|id| self.nodes.get(id)) {
                depth += 1;
                current = parent.parent;
            }
            depth
        };
        let mut nodes = std::mem::take(&mut self.sticky_nodes);
        nodes.sort_by_cached_key(|id| (depth(*id), *id));
        nodes.dedup();
        let mut tables: Vec<NodeId> = nodes
            .iter()
            .filter(|&&id| self.placing_table(id).is_some())
            .filter_map(|&id| self.nodes[id].layout_parent.get())
            .collect();
        tables.sort_unstable();
        tables.dedup();
        self.sticky_nodes = nodes;
        self.sticky_part_boxes.clear();
        for table_id in tables {
            if let Some(table) = self.placing_table_of(table_id) {
                let boxes = self.boxes_by_part(table_id, &table);
                self.sticky_part_boxes.extend(boxes);
            }
        }
    }

    /// Move every sticky box to where the current scroll offsets put it, ancestors first (a
    /// sticky box inside another one, or inside a box which that one contains, moves with it).
    pub(crate) fn update_sticky_offsets(&mut self) {
        let mut moved = false;
        for index in 0..self.sticky_nodes.len() {
            let id = self.sticky_nodes[index];
            let Some(pulls) = self.pulls_of(id) else {
                continue;
            };
            let own = pulls.map_or(ZERO, |(_, [x, y])| taffy::Point {
                x: x.offset(),
                y: y.offset(),
            });
            match pulls {
                Some(pulls) => self.sticky_pulls.insert(id, pulls),
                None => self.sticky_pulls.remove(&id),
            };
            let carried = self.carried_sticky_offset(id);
            let previous = self.nodes[id].sticky_offset();
            let delta = taffy::Point {
                x: carried.x + own.x - previous.x,
                y: carried.y + own.y - previous.y,
            };
            if delta == ZERO {
                continue;
            }
            moved = true;
            if let Some(root) = self.root_of_span(&self.nodes[id]).map(|root| root.id) {
                self.shift_span(root, id, delta);
                continue;
            }
            for moved_id in self.moved_with(id) {
                self.shift_sticky(moved_id, delta);
            }
        }
        if moved {
            self.nodes.bump_geometry_generation();
        }
    }

    /// Move `id` by `delta` more than its sticky offset moves it now
    fn shift_sticky(&mut self, id: NodeId, delta: taffy::Point<f32>) {
        let Some(node) = self.nodes.get_mut(id) else {
            return;
        };
        let offset = &mut node.layout_data_mut().sticky_offset;
        offset.x += delta.x;
        offset.y += delta.y;
        self.sticky_shifted.insert(id);
        if is_span(node) {
            return;
        }
        // acrender: not rounded, so a stuck box keeps its place on screen however the scroll
        // offset's fraction rounds
        let location = &mut node.final_layout_mut().location;
        location.x += delta.x;
        location.y += delta.y;
    }

    /// The table that places `id` and its context, when `id` is a cell, row or row group
    fn placing_table(&self, id: NodeId) -> Option<std::sync::Arc<TableContext>> {
        self.placing_table_of(self.nodes.get(id)?.layout_parent.get()?)
    }

    /// The context of the table `table`
    fn placing_table_of(&self, table: NodeId) -> Option<std::sync::Arc<TableContext>> {
        match &self.nodes.get(table)?.element_data()?.special_data {
            SpecialElementData::TableRoot(context) => Some(std::sync::Arc::clone(context)),
            _ => None,
        }
    }

    /// `id` and the boxes its sticky offset moves with it: the table places a row group's rows
    /// and the cells of a row itself, and hoists the out-of-flow boxes laid out against the part
    /// (`sticky_part_boxes`), so they are not inside the part as other boxes are
    fn moved_with(&self, id: NodeId) -> Vec<NodeId> {
        let mut moved = vec![id];
        let Some(table) = self.placing_table(id) else {
            return moved;
        };
        moved.extend(table.held_by(id));
        let rows = table.rows_of(id);
        for part in std::iter::once(id).chain(table.rows[rows].iter().map(|row| row.node_id)) {
            moved.extend(
                self.sticky_part_boxes
                    .get(&part)
                    .into_iter()
                    .flatten()
                    .copied(),
            );
        }
        moved
    }

    /// The out-of-flow boxes the table `table_id` owns the geometry of, by the nearest row or row
    /// group they are in (a positioned part lays them out, but the table hoists them)
    fn boxes_by_part(
        &self,
        table_id: NodeId,
        table: &TableContext,
    ) -> HashMap<NodeId, Vec<NodeId>> {
        let mut boxes: HashMap<NodeId, Vec<NodeId>> = HashMap::default();
        for &boxed in self.nodes[table_id].hoisted_children.borrow().iter() {
            let part =
                std::iter::successors(self.nodes.get(boxed).and_then(|node| node.parent), |&up| {
                    self.nodes.get(up).and_then(|node| node.parent)
                })
                .take_while(|&up| up != table_id)
                .find(|&up| !table.rows_of(up).is_empty());
            if let Some(part) = part {
                boxes.entry(part).or_default().push(boxed);
            }
        }
        boxes
    }

    /// How far the sticky row or row group that `id` (a cell or row) belongs to moves it, or the sticky
    /// inline elements it is in
    fn carried_sticky_offset(&self, id: NodeId) -> taffy::Point<f32> {
        if let Some(&carried) = self.carried_by_spans.get(&id) {
            return carried;
        }
        let Some(table) = self.placing_table(id) else {
            return ZERO;
        };
        (table.part_around(id))
            .and_then(|part| self.nodes.get(part))
            .map_or(ZERO, |part| part.sticky_offset())
    }

    /// How far the box `id` is moved because it sticks itself
    pub(crate) fn own_sticky_offset(&self, id: NodeId) -> taffy::Point<f32> {
        let Some(node) = self.nodes.get(id) else {
            return ZERO;
        };
        let (moved, carried) = (node.sticky_offset(), self.carried_sticky_offset(id));
        taffy::Point {
            x: moved.x - carried.x,
            y: moved.y - carried.y,
        }
    }

    /// The scroller the sticky box `node` sticks in along `axis` (`None`: the page) and the box its insets are
    /// measured from; `None` without a containing block
    pub(crate) fn sticky_view(
        &self,
        node: &crate::node::Node,
        axis: taffy::AbsoluteAxis,
    ) -> Option<(Option<NodeId>, Edges)> {
        let mut scroller = None;
        let mut current = match self.root_of_span(node) {
            Some(root) => Some(root.id),
            None => Some(node.containing_block()?),
        };
        while let Some(ancestor) = current.and_then(|id| self.nodes.get(id)) {
            if ancestor.scrolls_along(axis) {
                scroller = Some(ancestor.id);
                break;
            }
            current = ancestor.containing_block();
        }
        let view = match scroller {
            Some(scroller) => {
                let (at, layout) = self.physical_unrounded_geometry(scroller);
                let bars = self.nodes[scroller].insets_of_bars(&layout);
                Edges {
                    left: at.x + layout.border.left + bars.left + layout.padding.left,
                    top: at.y + layout.border.top + layout.padding.top,
                    right: at.x + layout.size.width
                        - layout.border.right
                        - bars.right
                        - layout.padding.right,
                    bottom: at.y + layout.size.height
                        - layout.border.bottom
                        - bars.bottom
                        - layout.padding.bottom,
                }
            }
            None => {
                let (width, height) = self.page_size();
                let scroll = self.viewport_scroll();
                Edges {
                    left: scroll.x as f32,
                    top: scroll.y as f32,
                    right: scroll.x as f32 + width,
                    bottom: scroll.y as f32 + height,
                }
            }
        };
        Some((scroller, view))
    }

    /// The border box of `id` as it is painted now, in document coordinates (the bounds of the
    /// fragments of an inline element, without the edges in the layout), and the containing block
    /// or for an inline element its inline root
    pub(crate) fn placed_box(
        &self,
        id: NodeId,
    ) -> Option<(Option<NodeId>, crate::util::Point<f32>, taffy::Layout)> {
        let node = self.nodes.get(id)?;
        let Some(root) = self.root_of_span(node) else {
            let (at, layout) = self.physical_unrounded_geometry(id);
            return Some((node.containing_block(), at, layout));
        };
        let bounds = node.inline_bounds()?;
        let (at, _) = self.physical_unrounded_geometry(root.id);
        let mut layout = taffy::Layout::new();
        layout.size.width = bounds.width() as f32;
        layout.size.height = bounds.height() as f32;
        let scroll = root.scroll_offset();
        let at = crate::util::Point {
            x: at.x + (bounds.x0 - scroll.x) as f32,
            y: at.y + (bounds.y0 - scroll.y) as f32,
        };
        Some((Some(root.id), at, layout))
    }

    /// The boxes whose sticking moves `subject` as `scroller` (`None`: the page) scrolls along
    /// `axis`, the outermost first
    pub(crate) fn sticky_boxes_around(
        &self,
        subject: NodeId,
        scroller: Option<NodeId>,
        axis: taffy::AbsoluteAxis,
    ) -> Vec<Stick> {
        if self.sticky_pulls.is_empty() {
            return Vec::new();
        }
        let mut found = Vec::new();
        let mut current = Some(subject);
        while let Some(node) = current.and_then(|id| self.nodes.get(id)) {
            if scroller == Some(node.id) {
                break;
            }
            let around = match self.root_of_span(node) {
                Some(root) => Some(root.id),
                None => node.containing_block(),
            };
            let mut movers = vec![node.id];
            if let Some(table) = self.placing_table(node.id) {
                let mut part = node.id;
                while let Some(up) = table.part_around(part) {
                    movers.push(up);
                    part = up;
                }
            } else if !node.is_float() {
                let up = |id: &NodeId| self.nodes.get(*id).and_then(|node| node.parent);
                let spans = std::iter::successors(up(&node.id), up);
                let inside = spans.take_while(|id| Some(*id) != around);
                movers.extend(inside.filter(|id| self.nodes.get(*id).is_some_and(is_span)));
            }
            found.extend(
                movers
                    .into_iter()
                    .filter_map(|id| self.stick_of(id, axis, scroller)),
            );
            current = around;
        }
        found.reverse();
        found
    }

    fn stick_of(
        &self,
        id: NodeId,
        axis: taffy::AbsoluteAxis,
        scroller: Option<NodeId>,
    ) -> Option<Stick> {
        let (scrollers, [x, y]) = *self.sticky_pulls.get(&id)?;
        let own = self.own_sticky_offset(id);
        let (of, pull, moved) = match axis {
            taffy::AbsoluteAxis::Horizontal => (scrollers[0], x, own.x),
            taffy::AbsoluteAxis::Vertical => (scrollers[1], y, own.y),
        };
        (of == scroller).then_some(Stick { pull, moved })
    }

    /// What pulls the sticky box `id` at the current scroll offsets; nothing for a box that is no
    /// longer sticky, and `None` for a node dropped since the layout.
    fn pulls_of(&self, id: NodeId) -> Option<Option<Pulls>> {
        let node = self.nodes.get(id)?;
        let Some((inputs, _)) = self.acss_answer_inputs(node) else {
            return Some(None);
        };
        if inputs.position() != UsedPosition::Sticky {
            return Some(None);
        }
        let Some((Some(containing_block), at, layout)) = self.placed_box(id) else {
            return Some(None);
        };
        let mut containing_block = containing_block;
        while let Some(block) = self.nodes.get(containing_block)
            && super::is_no_containing_block(block)
            && !block.is_table_cell()
            && let Some(around) = block.containing_block()
        {
            containing_block = around;
        }
        let own = self.own_sticky_offset(id);
        let sticky = Edges {
            left: at.x - own.x,
            top: at.y - own.y,
            right: at.x - own.x + layout.size.width,
            bottom: at.y - own.y + layout.size.height,
        };

        let (across, view) = self.sticky_view(node, taffy::AbsoluteAxis::Horizontal)?;
        let (down, view_down) = self.sticky_view(node, taffy::AbsoluteAxis::Vertical)?;
        let view = view.with_rows_of(view_down);

        // acrender: a scroller's content box is its scrolled content, all of it
        let block = &self.nodes[containing_block];
        let (at, outer) = self.physical_unrounded_geometry(containing_block);
        let plain = Edges {
            left: at.x + outer.border.left + outer.padding.left,
            top: at.y + outer.border.top + outer.padding.top,
            right: at.x + outer.size.width - outer.border.right - outer.padding.right,
            bottom: at.y + outer.size.height - outer.border.bottom - outer.padding.bottom,
        };
        let scrolled = || {
            let scroll = block.scroll_offset();
            let left = at.x + outer.border.left - scroll.x as f32;
            let top = at.y + outer.border.top - scroll.y as f32;
            let area = block.scrolled_area();
            Edges {
                left: left + area.left + outer.padding.left,
                top: top + area.top + outer.padding.top,
                right: left + area.right - outer.padding.right,
                bottom: top + area.bottom - outer.padding.bottom,
            }
        };
        let content_along = |scroller| match scroller == Some(containing_block) {
            true => scrolled(),
            false => plain,
        };
        let content = content_along(across).with_rows_of(content_along(down));
        // (`auto` takes the room there is, which the box may stick in)
        let margin = match node.style() {
            Some(style) => {
                let g = &style.groups;
                let given = |side: &acss::values::length::ComputedMargin, used| match side {
                    acss::values::length::ComputedMargin::Auto => 0.0,
                    _ => used,
                };
                taffy::Rect {
                    left: given(g.margin_left(), layout.margin.left),
                    right: given(g.margin_right(), layout.margin.right),
                    top: given(g.margin_top(), layout.margin.top),
                    bottom: given(g.margin_bottom(), layout.margin.bottom),
                }
            }
            None => layout.margin,
        };
        let limit = Edges {
            left: content.left + margin.left,
            top: content.top + margin.top,
            right: content.right - margin.right,
            bottom: content.bottom - margin.bottom,
        };

        let (view_width, view_height) = (view.right - view.left, view.bottom - view.top);
        let mut insets = taffy::Rect {
            left: inputs.inset(InsetSide::Left, view_width),
            right: inputs.inset(InsetSide::Right, view_width),
            top: inputs.inset(InsetSide::Top, view_height),
            bottom: inputs.inset(InsetSide::Bottom, view_height),
        };
        // Where the box is larger than the room between them, the inset at the end gives way
        let ends = block.style().map(|style| ends_of(style.axes));
        let [ends_left, ends_up] = ends.unwrap_or_default();
        give_way(
            [&mut insets.left, &mut insets.right],
            ends_left,
            view_width - layout.size.width,
        );
        give_way(
            [&mut insets.top, &mut insets.bottom],
            ends_up,
            view_height - layout.size.height,
        );
        let x = Pull {
            back: (insets.right)
                .map(|right| [view.right - right - sticky.right, limit.left - sticky.left]),
            on: (insets.left)
                .map(|left| [view.left + left - sticky.left, limit.right - sticky.right]),
        };
        let y = Pull {
            back: (insets.bottom)
                .map(|bottom| [view.bottom - bottom - sticky.bottom, limit.top - sticky.top]),
            on: (insets.top).map(|top| [view.top + top - sticky.top, limit.bottom - sticky.bottom]),
        };
        Some(Some(([across, down], [x, y])))
    }
}

#[cfg(test)]
mod tests {
    use markup5ever::{QualName, local_name, ns};

    use crate::scrolling::ScrollBehavior;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    /// Scrollers with a sticky box at each inset, one inside a block that limits it, one inside a
    /// nested scroller, a sticky header cell and a sticky box in the viewport
    const PAGE: &str = r#"<!doctype html><html><head><style>
html,body{margin:0} .sc{position:absolute;overflow:auto;width:200px;height:100px;border:3px solid #000;padding:5px}
.sp{height:50px} .st{position:sticky;height:20px;background:#c00} .long{height:400px}
th,td{width:10px;height:20px;padding:0}
</style></head><body>
<div class=sc id=s1 style="left:10px;top:10px"><div class=sp></div><div class=st id=a style="top:4px"><div id=ab style="position:absolute;left:3px;top:2px;width:5px;height:5px;background:#00c"></div></div><div class=long></div></div>
<div class=sc id=s2 style="left:250px;top:10px"><div class=sp></div><div id=cb style="height:60px;border:2px solid blue;padding:3px"><div class=st id=b style="top:0;margin-bottom:4px"></div></div><div class=long></div></div>
<div class=sc id=s3 style="left:10px;top:150px"><div class=long style="height:150px"></div><div class=st id=c style="bottom:6px"></div><div class=long></div></div>
<div class=sc id=s4 style="left:250px;top:150px;white-space:nowrap"><div style="width:600px"><div style="display:inline-block;width:80px;height:20px;vertical-align:top"></div><div class=st id=d style="display:inline-block;width:30px;left:7px;vertical-align:top"></div><div style="display:inline-block;width:300px;height:20px;vertical-align:top"></div><div class=st id=e style="display:inline-block;width:30px;right:9px;vertical-align:top"></div></div></div>
<div class=sc id=s5 style="left:10px;top:290px"><div class=sp></div><div id=in style="overflow:auto;height:60px;border:1px solid"><div class=sp style="height:10px"></div><div class=st id=f style="top:2px"></div><div class=long></div></div><div class=long></div></div>
<div class=sc id=s6 style="left:250px;top:290px"><table style="border-collapse:collapse;border-spacing:0"><thead><tr><th class=st id=g style="top:0"></th><th></th></tr></thead><tbody>
<tr><td></td><td></td></tr><tr><td></td><td></td></tr><tr><td></td><td></td></tr><tr><td></td><td></td></tr><tr><td></td><td></td></tr><tr><td></td><td></td></tr><tr><td></td><td></td></tr><tr><td></td><td></td></tr></tbody></table></div>
<div class=st id=v style="top:10px;margin-top:440px;width:50px"></div><div id=tail style="height:2000px"></div>
</body></html>"#;

    const IDS: [&str; 9] = ["a", "ab", "b", "c", "d", "e", "f", "g", "v"];

    /// Chrome 159 at 800x600: offsetLeft, offsetTop and the getBoundingClientRect of each box of
    /// `IDS` after `probe(sy)`
    const CHROME: [(f64, [[f64; 6]; 9]); 4] = [
        (
            0.0,
            [
                [5.0, 55.0, 18.0, 68.0, 200.0, 20.0],
                [3.0, 2.0, 21.0, 70.0, 5.0, 5.0],
                [10.0, 60.0, 263.0, 73.0, 190.0, 20.0],
                [5.0, 79.0, 18.0, 232.0, 200.0, 20.0],
                [85.0, 5.0, 338.0, 158.0, 30.0, 20.0],
                [166.0, 5.0, 419.0, 158.0, 30.0, 20.0],
                [6.0, 66.0, 19.0, 319.0, 198.0, 20.0],
                [5.0, 5.0, 258.0, 298.0, 10.0, 20.0],
                [0.0, 440.0, 0.0, 440.0, 50.0, 20.0],
            ],
        ),
        (
            30.0,
            [
                [5.0, 55.0, 18.0, -52.0, 200.0, 20.0],
                [3.0, 2.0, 21.0, -50.0, 5.0, 5.0],
                [10.0, 60.0, 263.0, -47.0, 190.0, 20.0],
                [5.0, 109.0, 18.0, 142.0, 200.0, 20.0],
                [85.0, 5.0, 308.0, 68.0, 30.0, 20.0],
                [196.0, 5.0, 419.0, 68.0, 30.0, 20.0],
                [6.0, 88.0, 19.0, 221.0, 198.0, 20.0],
                [5.0, 35.0, 258.0, 208.0, 10.0, 20.0],
                [0.0, 440.0, 0.0, 350.0, 50.0, 20.0],
            ],
        ),
        (
            80.0,
            [
                [5.0, 89.0, 18.0, -218.0, 200.0, 20.0],
                [3.0, 2.0, 21.0, -216.0, 5.0, 5.0],
                [10.0, 85.0, 263.0, -222.0, 190.0, 20.0],
                [5.0, 155.0, 18.0, -12.0, 200.0, 20.0],
                [92.0, 5.0, 265.0, -82.0, 30.0, 20.0],
                [246.0, 5.0, 419.0, -82.0, 30.0, 20.0],
                [6.0, 138.0, 19.0, 71.0, 198.0, 20.0],
                [5.0, 85.0, 258.0, 58.0, 10.0, 20.0],
                [0.0, 440.0, 0.0, 200.0, 50.0, 20.0],
            ],
        ),
        (
            200.0,
            [
                [5.0, 209.0, 18.0, -578.0, 200.0, 20.0],
                [3.0, 2.0, 21.0, -576.0, 5.0, 5.0],
                [10.0, 96.0, 263.0, -691.0, 190.0, 20.0],
                [5.0, 155.0, 18.0, -492.0, 200.0, 20.0],
                [212.0, 5.0, 265.0, -442.0, 30.0, 20.0],
                [366.0, 5.0, 419.0, -442.0, 30.0, 20.0],
                [6.0, 258.0, 19.0, -289.0, 198.0, 20.0],
                [5.0, 85.0, 258.0, -302.0, 10.0, 20.0],
                [0.0, 610.0, 0.0, 10.0, 50.0, 20.0],
            ],
        ),
    ];

    fn viewport(width: u32) -> Viewport {
        Viewport::new(width, 600, 1.0, ColorScheme::Light)
    }

    fn load() -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(viewport(800)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(PAGE, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.get_element_by_id(name).unwrap()
    }

    fn scroll(doc: &mut BaseDocument, name: &str, x: f64, y: f64) {
        let id = by_id(doc, name);
        doc.scroll_to(id, x, y, ScrollBehavior::Instant);
    }

    /// The scroll offsets of Chrome's `probe(sy)`
    fn probe(doc: &mut BaseDocument, sy: f64, window: bool) {
        for name in ["s1", "s2", "s3", "s6", "in"] {
            scroll(doc, name, 0.0, sy);
        }
        scroll(doc, "s4", sy, 0.0);
        scroll(doc, "s5", 0.0, 40.0);
        let window_y = if window { sy * 3.0 } else { 0.0 };
        doc.set_viewport_scroll(crate::Point {
            x: 0.0,
            y: window_y,
        });
    }

    fn measure(doc: &BaseDocument) -> Vec<[f64; 6]> {
        IDS.iter()
            .map(|name| {
                let id = by_id(doc, name);
                let offset = doc.offset_rect(id).unwrap();
                let rect = doc.get_client_bounding_rect(id).unwrap();
                [
                    offset.x.round(),
                    offset.y.round(),
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                ]
            })
            .collect()
    }

    fn assert_chrome(doc: &BaseDocument, sy: f64, expected: &[[f64; 6]; 9], when: &str) {
        let actual = measure(doc);
        for ((name, actual), expected) in IDS.iter().zip(&actual).zip(expected) {
            let close = actual
                .iter()
                .zip(expected)
                .all(|(a, e)| (a - e).abs() < 0.02);
            assert!(
                close,
                "{when}: #{name} at scroll {sy}: [offsetLeft, offsetTop, x, y, width, height] \
                 {actual:?}, Chrome {expected:?}"
            );
        }
    }

    #[test]
    fn sticky_boxes_stay_in_their_scrollport_as_in_chrome() {
        let mut doc = load();
        for (sy, expected) in &CHROME {
            probe(&mut doc, *sy, true);
            assert_chrome(&doc, *sy, expected, "scrolled");
        }
        let (sy, expected) = &CHROME[0];
        probe(&mut doc, *sy, true);
        assert_chrome(&doc, *sy, expected, "scrolled back");
    }

    #[test]
    fn a_relayout_keeps_sticky_boxes_where_the_scroll_puts_them() {
        let mut doc = load();
        let (sy, expected) = &CHROME[2];
        probe(&mut doc, *sy, true);

        let tail = by_id(&doc, "tail");
        let mut mutator = doc.mutate();
        mutator.set_attribute(
            tail,
            QualName::new(None, ns!(), local_name!("style")),
            "height:2100px",
        );
        drop(mutator);
        doc.resolve(0.0);
        assert_chrome(&doc, *sy, expected, "after laying out an unrelated box");

        doc.set_viewport(viewport(820));
        doc.resolve(0.0);
        assert_chrome(&doc, *sy, expected, "after laying out the whole page");
    }

    #[test]
    fn a_stuck_box_is_hit_where_it_sticks_and_not_where_it_was() {
        let mut doc = load();
        probe(&mut doc, 80.0, false);
        doc.resolve(0.0);
        let hit = |doc: &BaseDocument, x: f32, y: f32| {
            let hit = doc.hit(x, y).unwrap().node_id;
            let mut node = doc.get_node(hit);
            while let Some(current) = node {
                if let Some(id) = current
                    .element_data()
                    .and_then(|el| el.attr(local_name!("id")))
                {
                    return id.to_string();
                }
                node = current.parent.and_then(|parent| doc.get_node(parent));
            }
            String::new()
        };
        assert_ne!(hit(&doc, 260.0, 165.0), "d", "where d was before it stuck");
        assert_eq!(hit(&doc, 292.0, 165.0), "d", "where d sticks");
        assert_eq!(hit(&doc, 30.0, 25.0), "a", "where a sticks");
        assert_eq!(hit(&doc, 30.0, 40.0), "a", "where a sticks");
        assert_ne!(hit(&doc, 30.0, 45.0), "a", "below where a sticks");
    }

    #[test]
    fn a_stuck_box_paints_in_one_place_whatever_the_scroll_fraction() {
        let mut doc = load();
        let a = by_id(&doc, "a");
        let painted = |doc: &BaseDocument| doc.nodes[a].absolute_position(0.0, 0.0);
        scroll(&mut doc, "s1", 0.0, 80.0);
        let whole = painted(&doc);
        scroll(&mut doc, "s1", 0.0, 80.4);
        let fraction = painted(&doc);
        assert!(
            (whole.y - fraction.y).abs() < 1e-3 && whole.x == fraction.x,
            "a painted at {whole:?} at scroll 80 and at {fraction:?} at scroll 80.4"
        );
        assert!((whole.y - 22.0).abs() < 1e-3, "a painted at {whole:?}");
    }

    /// Sticky boxes in scrollers that are not positioned and so leave their sticky boxes (stacking
    /// contexts) to the page's stacking context (libacde#153): a bar stuck to the bottom of a
    /// scroller with a box under it; one stuck 8px past the bottom of a scroller inside wrappers
    /// that do not scroll; in an `overflow: hidden` scroller; past an `overflow: clip` box (not a
    /// scroller); in a flex and a grid scroller; in an absolute box; with both insets and margins
    /// in a block with padding; with a z-index, or opacity
    const FLOW_PAGE: &str = r#"<!doctype html><html><head><style>
html,body{margin:0} .row{display:flex;align-items:flex-start;gap:10px;margin:10px}
.col{width:140px;flex:none} .sp{height:50px} .long{height:300px}
.st{position:sticky;height:20px;background:#c00}
#a{height:200px;overflow-y:auto} #ablue{height:100px;background:#00c}
#dock{height:230px;overflow:hidden} #pb{overflow-y:auto;height:150px} .item{height:40px} #layers{height:60px;background:#00c}
#p{height:100px;overflow:hidden}
#q{height:100px;overflow:auto} #qc{overflow:clip;height:400px}
#r{height:120px;overflow:auto;display:flex;flex-direction:column} #r .it{flex:none;height:40px}
#s{height:100px;overflow:auto;display:grid;grid-template-columns:1fr 1fr;grid-auto-rows:30px}
#t{height:100px;overflow:auto;position:relative} #tabs{position:absolute;top:43px;left:0;width:100px;height:300px}
#u{height:100px;overflow:auto;padding:7px;border:3px solid} #uin{height:200px;border:2px solid;padding:4px;margin:6px}
.z{height:100px;overflow:auto}
</style></head><body>
<div class=row>
<div class=col><div id=a><div style="height:500px"></div><div id=a1 class=st style="bottom:0;height:30px"></div></div><div id=ablue></div></div>
<div class=col><div id=dock><div id=panel><div id=pb><div id=props><div class=item></div><div class=item></div><div class=item></div><div class=item></div><div class=item></div><div class=item></div><div class=item></div><div id=b1 class=st style="bottom:-8px;height:30px"></div></div></div></div><div id=layers></div></div></div>
<div class=col><div id=p><div class=sp></div><div id=p1 class=st style="top:2px"></div><div class=long></div></div></div>
<div class=col><div id=q><div class=sp></div><div id=qc><div class=sp></div><div id=q1 class=st style="top:4px"></div></div></div></div>
<div class=col><div id=r><div class=it></div><div class=it></div><div class=it></div><div class=it></div><div class=it></div><div class=it></div><div id=r1 class=st style="bottom:0;flex:none;height:30px"></div></div></div>
</div>
<div class=row>
<div class=col><div id=s><div></div><div></div><div id=s1 class=st style="top:0;height:30px"></div><div></div><div></div><div></div><div></div><div></div><div></div><div></div><div></div><div></div><div></div><div></div></div></div>
<div class=col><div id=t><div id=tabs><div class=sp></div><div id=t1 class=st style="top:0"></div></div></div></div>
<div class=col><div id=u><div class=sp></div><div id=uin><div class=sp style="height:30px"></div><div id=u1 class=st style="top:1px;bottom:1px;margin:3px 0"></div></div><div class=long></div></div></div>
<div class=col><div id=z1s class=z><div class=sp></div><div id=z1 class=st style="top:0;z-index:5"></div><div class=long></div><div id=y1 class=st style="bottom:0;z-index:5"></div></div></div>
<div class=col><div id=z2s class=z><div class=sp></div><div id=z2 class=st style="top:0;z-index:0"></div><div class=long></div><div id=y2 class=st style="bottom:0;opacity:.5"></div></div></div>
</div>
</body></html>"#;

    const FLOW_SCROLLERS: [&str; 10] = ["a", "pb", "p", "q", "r", "s", "t", "u", "z1s", "z2s"];

    const FLOW_IDS: [&str; 12] = [
        "a1", "b1", "p1", "q1", "r1", "s1", "t1", "u1", "z1", "y1", "z2", "y2",
    ];

    /// Points just under the bars of `a` and `pb` (on `ablue` and `layers`, the 8px of `b1` past
    /// `pb` cut off), and just under the scrollers `p`, `q`, `s`, `t`, `u`, `z1s` and `z2s`
    const FLOW_POINTS: [(f32, f32); 11] = [
        (80.0, 195.0),
        (80.0, 215.0),
        (230.0, 150.0),
        (230.0, 164.0),
        (380.0, 115.0),
        (530.0, 115.0),
        (80.0, 425.0),
        (230.0, 425.0),
        (380.0, 425.0),
        (530.0, 425.0),
        (680.0, 425.0),
    ];

    type FlowStep = (f64, [[f64; 6]; 12], [bool; 12], [Option<&'static str>; 11]);

    /// Chrome 159 at 800x600, every scroller scrolled down by the same amount: offsetLeft,
    /// offsetTop and the getBoundingClientRect of each box of `FLOW_IDS`, whether
    /// elementFromPoint at its centre finds it, and the id elementFromPoint finds at each of
    /// `FLOW_POINTS` (`None`: an element with no id)
    const FLOW_CHROME: [FlowStep; 4] = [
        (
            0.0,
            [
                [10.0, 180.0, 10.0, 180.0, 140.0, 30.0],
                [160.0, 138.0, 160.0, 138.0, 140.0, 30.0],
                [310.0, 60.0, 310.0, 60.0, 140.0, 20.0],
                [460.0, 110.0, 460.0, 110.0, 140.0, 20.0],
                [610.0, 100.0, 610.0, 100.0, 140.0, 30.0],
                [10.0, 350.0, 10.0, 350.0, 70.0, 30.0],
                [0.0, 50.0, 160.0, 413.0, 100.0, 20.0],
                [332.0, 409.0, 332.0, 409.0, 96.0, 20.0],
                [460.0, 370.0, 460.0, 370.0, 140.0, 20.0],
                [460.0, 400.0, 460.0, 400.0, 140.0, 20.0],
                [610.0, 370.0, 610.0, 370.0, 140.0, 20.0],
                [610.0, 400.0, 610.0, 400.0, 140.0, 20.0],
            ],
            [
                true, true, true, false, true, true, false, true, true, true, true, true,
            ],
            [
                Some("a1"),
                Some("ablue"),
                Some("b1"),
                Some("layers"),
                None,
                None,
                None,
                None,
                Some("u1"),
                None,
                None,
            ],
        ),
        (
            40.0,
            [
                [10.0, 220.0, 10.0, 180.0, 140.0, 30.0],
                [160.0, 178.0, 160.0, 138.0, 140.0, 30.0],
                [310.0, 60.0, 310.0, 20.0, 140.0, 20.0],
                [460.0, 110.0, 460.0, 70.0, 140.0, 20.0],
                [610.0, 140.0, 610.0, 100.0, 140.0, 30.0],
                [10.0, 360.0, 10.0, 320.0, 70.0, 30.0],
                [0.0, 50.0, 160.0, 373.0, 100.0, 20.0],
                [332.0, 425.0, 332.0, 385.0, 96.0, 20.0],
                [460.0, 370.0, 460.0, 330.0, 140.0, 20.0],
                [460.0, 440.0, 460.0, 400.0, 140.0, 20.0],
                [610.0, 370.0, 610.0, 330.0, 140.0, 20.0],
                [610.0, 440.0, 610.0, 400.0, 140.0, 20.0],
            ],
            [true; 12],
            [
                Some("a1"),
                Some("ablue"),
                Some("b1"),
                Some("layers"),
                None,
                None,
                None,
                None,
                Some("uin"),
                None,
                None,
            ],
        ),
        (
            100.0,
            [
                [10.0, 280.0, 10.0, 180.0, 140.0, 30.0],
                [160.0, 238.0, 160.0, 138.0, 140.0, 30.0],
                [310.0, 112.0, 310.0, 12.0, 140.0, 20.0],
                [460.0, 114.0, 460.0, 14.0, 140.0, 20.0],
                [610.0, 200.0, 610.0, 100.0, 140.0, 30.0],
                [10.0, 420.0, 10.0, 320.0, 70.0, 30.0],
                [0.0, 57.0, 160.0, 320.0, 100.0, 20.0],
                [332.0, 431.0, 332.0, 331.0, 96.0, 20.0],
                [460.0, 420.0, 460.0, 320.0, 140.0, 20.0],
                [460.0, 500.0, 460.0, 400.0, 140.0, 20.0],
                [610.0, 420.0, 610.0, 320.0, 140.0, 20.0],
                [610.0, 500.0, 610.0, 400.0, 140.0, 20.0],
            ],
            [true; 12],
            [
                Some("a1"),
                Some("ablue"),
                Some("b1"),
                Some("layers"),
                None,
                None,
                None,
                None,
                Some("uin"),
                None,
                None,
            ],
        ),
        (
            300.0,
            [
                [10.0, 480.0, 10.0, 180.0, 140.0, 30.0],
                [160.0, 290.0, 160.0, 130.0, 140.0, 30.0],
                [310.0, 282.0, 310.0, 12.0, 140.0, 20.0],
                [460.0, 314.0, 460.0, 14.0, 140.0, 20.0],
                [610.0, 250.0, 610.0, 100.0, 140.0, 30.0],
                [10.0, 430.0, 10.0, 320.0, 70.0, 30.0],
                [0.0, 200.0, 160.0, 320.0, 100.0, 20.0],
                [332.0, 569.0, 332.0, 269.0, 96.0, 20.0],
                [460.0, 610.0, 460.0, 320.0, 140.0, 20.0],
                [460.0, 690.0, 460.0, 400.0, 140.0, 20.0],
                [610.0, 610.0, 610.0, 320.0, 140.0, 20.0],
                [610.0, 690.0, 610.0, 400.0, 140.0, 20.0],
            ],
            [
                true, true, true, true, true, true, true, false, true, true, true, true,
            ],
            [
                Some("a1"),
                Some("ablue"),
                Some("b1"),
                Some("layers"),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ],
        ),
    ];

    #[test]
    fn sticky_boxes_in_flow_scrollers_stick_and_are_cut_off_as_in_chrome() {
        let config = DocumentConfig {
            viewport: Some(viewport(800)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(FLOW_PAGE, config);
        doc.resolve(0.0);
        let id_at = |doc: &BaseDocument, x: f32, y: f32| {
            let hit = doc.element_from_point(x, y)?;
            doc.get_node(hit)?
                .element_data()?
                .attr(local_name!("id"))
                .map(str::to_owned)
        };
        for (sy, rects, hits, points) in FLOW_CHROME.iter().chain(&FLOW_CHROME[..1]) {
            for name in FLOW_SCROLLERS {
                scroll(&mut doc, name, 0.0, *sy);
            }
            doc.resolve(0.0);
            for ((name, expected), hit) in FLOW_IDS.iter().zip(rects).zip(hits) {
                let id = by_id(&doc, name);
                let offset = doc.offset_rect(id).unwrap();
                let rect = doc.get_client_bounding_rect(id).unwrap();
                let actual = [
                    offset.x.round(),
                    offset.y.round(),
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                ];
                assert_eq!(
                    &actual, expected,
                    "#{name} at scroll {sy}: [offsetLeft, offsetTop, x, y, width, height]"
                );
                let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
                let found = id_at(&doc, x as f32, y as f32);
                assert_eq!(
                    found.as_deref() == Some(*name),
                    *hit,
                    "#{name} at scroll {sy}: hit at its centre ({x}, {y}): {found:?}"
                );
            }
            for ((x, y), expected) in FLOW_POINTS.iter().zip(points) {
                assert_eq!(
                    id_at(&doc, *x, *y).as_deref(),
                    *expected,
                    "at scroll {sy}: hit at ({x}, {y})"
                );
            }
        }
    }

    #[test]
    fn a_sticky_row_group_or_row_moves_its_cells_as_in_chrome() {
        let page = r#"<!doctype html><html><head><style>
html,body{margin:0} .sc{position:absolute;overflow:auto;width:200px;height:100px;border:3px solid #000;padding:5px;top:10px}
table{border-collapse:collapse;border-spacing:0} th,td{width:10px;height:20px;padding:0}
</style></head><body>
<div class=sc id=s1 style="left:10px"><table><thead id=hd style="position:sticky;top:0"><tr><th id=g1><div id=ab style="position:absolute;top:2px;left:2px;width:4px;height:4px"></div></th><th></th></tr></thead><tbody>
<tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr></tbody></table></div>
<div class=sc id=s2 style="left:250px"><table><tbody><tr id=tr style="position:sticky;top:3px"><td id=g2></td><td></td></tr>
<tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr><tr><td></td></tr></tbody></table></div>
</body></html>"#;
        let config = DocumentConfig {
            viewport: Some(viewport(800)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(page, config);
        doc.resolve(0.0);
        let measure = |doc: &BaseDocument| -> Vec<(f64, f64)> {
            ["hd", "g1", "tr", "g2"]
                .iter()
                .map(|name| {
                    let id = by_id(doc, name);
                    let offset = doc.offset_rect(id).unwrap().y.round();
                    (offset, doc.get_client_bounding_rect(id).unwrap().y)
                })
                .collect()
        };
        // acrender: Chrome 159's offsetTop and getBoundingClientRect().y of the thead, its cell,
        // the row and its cell at three scroll offsets
        let chrome = [
            (0.0, [(5.0, 18.0), (0.0, 18.0), (8.0, 21.0), (0.0, 21.0)]),
            (30.0, [(35.0, 18.0), (0.0, 18.0), (38.0, 21.0), (0.0, 21.0)]),
            (60.0, [(65.0, 18.0), (0.0, 18.0), (68.0, 21.0), (0.0, 21.0)]),
        ];
        for (sy, expected) in chrome {
            scroll(&mut doc, "s1", 0.0, sy);
            scroll(&mut doc, "s2", 0.0, sy);
            assert_eq!(measure(&doc), expected, "at scroll {sy}");
        }
        doc.set_viewport(viewport(820));
        doc.resolve(0.0);
        assert_eq!(
            measure(&doc),
            chrome[2].1,
            "after laying out the whole page"
        );
        let g1 = by_id(&doc, "g1");
        assert_eq!(doc.hit(20.0, 25.0).map(|hit| hit.node_id), Some(g1));

        let ab = by_id(&doc, "ab");
        for sy in [0.0, 30.0] {
            scroll(&mut doc, "s1", 0.0, sy);
            let rect = doc.get_client_bounding_rect(ab).unwrap();
            let offset = doc.offset_rect(ab).unwrap();
            assert_eq!(
                (rect.x, rect.y, offset.x, offset.y),
                (20.0, 20.0, 2.0, 2.0),
                "an absolute box in the sticky header, its containing block, at scroll {sy} \
                 (Chrome 159)"
            );
            let parent = doc.nodes[ab].offset_parent().map(|node| node.id);
            assert_eq!(parent, Some(by_id(&doc, "hd")));
        }
    }

    /// acrender: laying out and scrolling a table of sticky rows, each with an absolute box laid
    /// out against it, takes time linear in the number of rows (the rows, cells and boxes a part
    /// moves are looked up, not searched for); a bench, run with `--release -- --ignored
    /// --nocapture` for the times
    #[test]
    #[ignore]
    fn sticky_rows_scale_linearly() {
        let time = |rows: usize| {
            let row = "<tr style='position:sticky;top:0'><td></td>\
                       <td><div style='position:absolute;top:1px;width:2px;height:2px'></div></td></tr>";
            let page = format!(
                "<!doctype html><style>body{{margin:0}} #s{{overflow:auto;height:100px}} \
                 td{{width:10px;height:20px;padding:0}}</style>\
                 <div id=s><table><tbody>{}</tbody></table></div>",
                row.repeat(rows)
            );
            let config = DocumentConfig {
                viewport: Some(viewport(800)),
                ..DocumentConfig::default()
            };
            let start = std::time::Instant::now();
            let mut doc = test_html::load(&page, config);
            doc.resolve(0.0);
            let layout = start.elapsed();
            let start = std::time::Instant::now();
            for step in 1..=20 {
                scroll(&mut doc, "s", 0.0, f64::from(step) * 40.0);
            }
            let scrolls = start.elapsed();
            println!("{rows} sticky rows: layout {layout:?}, 20 scrolls {scrolls:?}");
            (layout, scrolls)
        };
        time(500);
        let (small, large) = (time(1000), time(8000));
        assert!(
            large.0 < small.0 * 32 && large.1 < small.1 * 32,
            "8x the rows: layout and scrolls {large:?}, {small:?} for 1000: quadratic"
        );
    }

    fn open(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(viewport(800)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(&format!("<!doctype html>{body}"), config);
        doc.resolve(0.0);
        doc
    }

    #[test]
    fn inline_elements_stick_with_what_is_in_them() {
        let mut doc = open(
            "<style>body{margin:0} #s{width:200px;height:100px;overflow:auto;line-height:20px} \
             .k{position:sticky;top:5px} b{display:inline-block;width:10px;height:10px}</style>\
             <div id=s><div style='height:30px'></div>\
             <a class=k id=a>x<b id=b></b><i id=i>y</i><b class=k id=c style='top:40px'></b>\
             <u id=u style='position:absolute;left:0;top:0'>z</u></a> w<div id=w style='height:400px'></div></div>",
        );
        let top = |doc: &BaseDocument, name: &str| {
            doc.get_client_bounding_rect(by_id(doc, name)).unwrap().y
        };
        let names = ["a", "b", "i", "c", "u"];
        let of = |doc: &BaseDocument| names.map(|name| top(doc, name));
        let laid = of(&doc);
        assert!(laid[0] >= 30.0);
        scroll(&mut doc, "s", 0.0, 100.0);
        // The line is 5px from the top of the scroller, and `c` 40px
        let moved = of(&doc);
        assert_eq!(moved[0], 5.0);
        for index in [1, 2, 4] {
            let by = moved[index] - moved[0] - (laid[index] - laid[0]);
            assert!(by.abs() < 0.01, "{}: {by}", names[index]);
        }
        assert_eq!(moved[3], 40.0);
        let offset = doc.offset_rect(by_id(&doc, "a")).unwrap();
        assert_eq!(offset.y, 105.0);
        // Again after a layout, and back
        doc.set_viewport(viewport(700));
        doc.resolve(0.0);
        assert_eq!(of(&doc), moved);
        scroll(&mut doc, "s", 0.0, 0.0);
        assert_eq!(of(&doc)[0], laid[0]);
        assert_eq!(top(&doc, "b"), laid[1]);
    }

    /// Chrome 159: where a box larger than its scroller is, by the scroll offset
    #[test]
    fn the_inset_at_the_end_gives_way() {
        let cases = [
            (
                "ltr",
                "horizontal-tb",
                [10.0, 110.0, 250.0],
                [200.0, 200.0, 250.0],
            ),
            (
                "rtl",
                "horizontal-tb",
                [0.0, 0.0, 120.0],
                [200.0, 200.0, 250.0],
            ),
            #[cfg(feature = "writing-mode")]
            (
                "ltr",
                "vertical-rl",
                [0.0, 0.0, 120.0],
                [10.0, 110.0, 250.0],
            ),
        ];
        for (direction, mode, across, down) in cases {
            let mut doc = open(&format!(
                "<style>body{{margin:0}} #s{{width:100px;height:100px;overflow:hidden;position:relative}} \
                 #c{{position:relative;width:600px;height:600px;direction:{direction};writing-mode:{mode}}} \
                 #t{{position:sticky;inset:10px 20px 20px 10px;width:200px;height:200px;margin-block:200px}}</style>\
                 <div id=s><div id=c><div style='width:200px;height:200px'></div>\
                 <div id=t></div></div></div>"
            ));
            for (index, at) in [0.0, 100.0, 240.0].into_iter().enumerate() {
                scroll(&mut doc, "s", at, at);
                let offset = doc.offset_rect(by_id(&doc, "t")).unwrap();
                let expected = (across[index], down[index]);
                assert_eq!((offset.x, offset.y), expected, "{direction} {mode} at {at}");
            }
        }
    }

    #[test]
    fn an_auto_margin_is_room_to_stick_in() {
        let doc = open(
            "<style>body{margin:0} #s{width:100px;height:100px;overflow:hidden} \
             #f{display:flex;flex-direction:column;height:500px} \
             #t{height:40px;position:sticky;bottom:0;margin-top:auto}</style>\
             <div id=s><div id=f><div id=t></div></div></div>",
        );
        let rect = doc.get_client_bounding_rect(by_id(&doc, "t")).unwrap();
        assert_eq!(rect.y, 60.0);
    }

    #[test]
    fn a_box_sticks_in_the_scroller_of_each_axis() {
        let mut doc = open(
            "<style>body{margin:0} div{width:100px} #t{position:sticky;top:10px;left:20px;width:10px;height:10px}</style>\
             <div id=o style='overflow:clip scroll;height:100px'>\
             <div id=i style='overflow:scroll clip;height:200px'><div id=t></div>\
             <div style='width:400px;height:400px'></div></div></div>",
        );
        scroll(&mut doc, "i", 50.0, 0.0);
        scroll(&mut doc, "o", 0.0, 60.0);
        let rect = doc.get_client_bounding_rect(by_id(&doc, "t")).unwrap();
        assert_eq!((rect.x, rect.y), (20.0, 10.0));
    }
}
