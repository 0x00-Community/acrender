//! acrender: `position: sticky` (CSS Positioned Layout 3, 3.4). Layout places a sticky box where it
//! would be in the flow; afterwards, and whenever a scroll offset changes, each sticky box is moved
//! by the least that keeps its inset edges inside its scroll container's scrollport (deflated by
//! the scroller's padding), without leaving its containing block's content box (deflated by the
//! box's margins). The offsets are computed as Chrome does (`StickyPositionScrollingConstraints::
//! ComputeStickyOffset`: right before left, bottom before top) and are kept apart from the layout
//! so that a relayout always starts from the box's place in the flow.

use std::collections::HashMap;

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

impl BaseDocument {
    /// Take every box a sticky offset moved back to its place in the flow, before a layout that
    /// may or may not place it again (a cached subtree keeps its boxes where they were).
    pub(crate) fn lift_sticky_offsets(&mut self) {
        self.sticky_nodes.clear();
        for id in std::mem::take(&mut self.sticky_shifted) {
            let Some(node) = self.nodes.get_mut(id) else {
                continue;
            };
            let offset = std::mem::replace(&mut node.layout_data_mut().sticky_offset, ZERO);
            let location = &mut node.final_layout_mut().location;
            location.x -= offset.x;
            location.y -= offset.y;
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
            let Some(own) = self.sticky_offset_of(id) else {
                continue;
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
            for moved_id in self.moved_with(id) {
                self.shift_sticky(moved_id, delta);
            }
            moved = true;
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
        // acrender: not rounded, so a stuck box keeps its place on screen however the scroll
        // offset's fraction rounds
        let location = &mut node.final_layout_mut().location;
        location.x += delta.x;
        location.y += delta.y;
        self.sticky_shifted.insert(id);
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
        let mut boxes: HashMap<NodeId, Vec<NodeId>> = HashMap::new();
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

    /// How far the sticky row or row group that `id` (a cell or row) belongs to moves it
    fn carried_sticky_offset(&self, id: NodeId) -> taffy::Point<f32> {
        let Some(table) = self.placing_table(id) else {
            return ZERO;
        };
        let part = match table.cell(id) {
            Some(cell) => table.rows.get(usize::from(cell.row)).map(|row| row.node_id),
            None => table
                .rows
                .get(table.rows_of(id).start)
                .filter(|row| row.node_id == id)
                .and_then(|row| row.group),
        };
        part.and_then(|part| self.nodes.get(part))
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

    /// The scroller the sticky box `node` sticks in (`None`: the page) and the box its insets are
    /// measured from; `None` without a containing block
    pub(crate) fn sticky_view(&self, node: &crate::node::Node) -> Option<(Option<NodeId>, Edges)> {
        let mut scroller = None;
        let mut current = Some(node.containing_block()?);
        while let Some(ancestor) = current.and_then(|id| self.nodes.get(id)) {
            if ancestor.is_scroll_container() {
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

    /// The sticky offset `id` takes at the current scroll offsets (zero for a box that is no
    /// longer sticky); `None` for a node dropped since the layout.
    fn sticky_offset_of(&self, id: NodeId) -> Option<taffy::Point<f32>> {
        const NONE: taffy::Point<f32> = ZERO;
        let node = self.nodes.get(id)?;
        let Some((inputs, _)) = self.acss_answer_inputs(node) else {
            return Some(NONE);
        };
        if inputs.position() != UsedPosition::Sticky {
            return Some(NONE);
        }
        let Some(containing_block) = node.containing_block() else {
            return Some(NONE);
        };

        let (at, layout) = self.physical_unrounded_geometry(id);
        let own = self.own_sticky_offset(id);
        let sticky = Edges {
            left: at.x - own.x,
            top: at.y - own.y,
            right: at.x - own.x + layout.size.width,
            bottom: at.y - own.y + layout.size.height,
        };

        let (scroller, view) = self.sticky_view(node)?;

        // acrender: a scroller's content box is its scrolled content, all of it
        let block = &self.nodes[containing_block];
        let (at, outer) = self.physical_unrounded_geometry(containing_block);
        let content = if scroller == Some(containing_block) {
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
        } else {
            Edges {
                left: at.x + outer.border.left + outer.padding.left,
                top: at.y + outer.border.top + outer.padding.top,
                right: at.x + outer.size.width - outer.border.right - outer.padding.right,
                bottom: at.y + outer.size.height - outer.border.bottom - outer.padding.bottom,
            }
        };
        let margin = layout.margin;
        let limit = Edges {
            left: content.left + margin.left,
            top: content.top + margin.top,
            right: content.right - margin.right,
            bottom: content.bottom - margin.bottom,
        };

        let (view_width, view_height) = (view.right - view.left, view.bottom - view.top);
        let mut offset = NONE;
        if let Some(right) = inputs.inset(InsetSide::Right, view_width) {
            let delta = (view.right - right - sticky.right).min(0.0);
            offset.x += delta.max((limit.left - sticky.left).min(0.0));
        }
        if let Some(left) = inputs.inset(InsetSide::Left, view_width) {
            let delta = (view.left + left - sticky.left).max(0.0);
            offset.x += delta.min((limit.right - sticky.right).max(0.0));
        }
        if let Some(bottom) = inputs.inset(InsetSide::Bottom, view_height) {
            let delta = (view.bottom - bottom - sticky.bottom).min(0.0);
            offset.y += delta.max((limit.top - sticky.top).min(0.0));
        }
        if let Some(top) = inputs.inset(InsetSide::Top, view_height) {
            let delta = (view.top + top - sticky.top).max(0.0);
            offset.y += delta.min((limit.bottom - sticky.bottom).max(0.0));
        }
        Some(offset)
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
}
