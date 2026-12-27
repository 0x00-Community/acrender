//! acrender: the rows and row groups of a table that are layers: positioned ones, and those with
//! an opacity, a transform, a filter, a clip-path, a mask, a blend mode or the like.
//!
//! A table lays out its cells itself and places them in its own border box, so the box of a row
//! (`TableContext::part_layouts`) holds nothing. Where it is a layer it is one of the table's
//! stacking context, with its cells and what is in them in its own (`paint_tree`), and its overflow
//! and ink are theirs; where they are in it follows from where both are in the table
//! (`paint_tree::chain_offset`).

use std::collections::HashMap;

use kurbo::{Rect, Vec2};

use super::display::{DisplayInside, DisplayOutside};
use super::table::TableContext;
use crate::traits::node_id::NodeId;
use crate::tree::NodeTree;
use crate::{BaseDocument, Node};

impl Node {
    /// Whether it is a row or a row group of a table
    pub fn is_row_or_group(&self) -> bool {
        self.display_style().is_some_and(|display| {
            matches!(
                display.inside(),
                DisplayInside::TableRow
                    | DisplayInside::TableRowGroup
                    | DisplayInside::TableHeaderGroup
                    | DisplayInside::TableFooterGroup
            )
        })
    }

    /// Whether it is a caption of the table `table`, which what the table clips is none of: its
    /// overflow is that of its cells
    pub fn is_caption_of(&self, table: &Node) -> bool {
        table.flags.is_table_root()
            && self.layout_parent.get() == Some(table.id)
            && self
                .display_style()
                .is_some_and(|display| display.outside() == DisplayOutside::TableCaption)
    }

    /// Whether it is a row or a row group that paints as a layer, its cells with it
    pub fn is_part_layer(&self) -> bool {
        self.is_row_or_group() && self.paints_as_layer(self.is_stacking_context_root(false))
    }
}

/// The layers among the rows and row groups of a table, each with the overflow and the ink of what
/// is in it (device px, in the border box of the table)
pub(crate) struct PartLayers {
    areas: HashMap<NodeId, Option<[Rect; 2]>>,
}

fn joined(area: &mut Option<[Rect; 2]>, with: [Rect; 2]) {
    *area = Some(match *area {
        Some([overflow, ink]) => [overflow.union(with[0]), ink.union(with[1])],
        None => with,
    });
}

impl PartLayers {
    /// None for a table that has none
    pub(super) fn of(tree: &NodeTree, table: &TableContext) -> Option<Self> {
        let is_layer = |id: &NodeId| tree.get(*id).is_some_and(Node::is_part_layer);
        let areas: HashMap<_, _> = (table.parts().filter(is_layer))
            .map(|part| (part, None))
            .collect();
        (!areas.is_empty()).then_some(Self { areas })
    }

    /// The layers that `id`, a box of the table or a part of it, is in, from the inside out
    fn around<'a>(&'a self, tree: &'a NodeTree, id: NodeId) -> impl Iterator<Item = NodeId> + 'a {
        let up = |id: &NodeId| tree.get(*id)?.parent;
        std::iter::successors(up(&id), up).filter(|id| self.areas.contains_key(id))
    }

    /// The same, from the outside in
    pub(super) fn path_to(&self, tree: &NodeTree, id: NodeId) -> Vec<NodeId> {
        let mut path: Vec<NodeId> = self.around(tree, id).collect();
        path.reverse();
        path
    }

    /// Adds the overflow and ink `areas` of `id` to those of the layer it is in, if it is in one
    pub(crate) fn hold(&mut self, tree: &NodeTree, id: NodeId, areas: [Rect; 2]) -> bool {
        let Some(part) = self.around(tree, id).next() else {
            return false;
        };
        joined(self.areas.entry(part).or_default(), areas);
        true
    }
}

impl BaseDocument {
    /// The layers among the parts of the table `table`
    pub(crate) fn part_layers_of(&self, table: NodeId) -> Option<PartLayers> {
        PartLayers::of(&self.nodes, self.nodes.get(table)?.table_context()?)
    }

    /// Works out the transforms, overflow and ink of the rows and row groups of the table `table`,
    /// whose cells' are known (`layers`), as `resolve_transforms` does those of other boxes; what
    /// they take of the table
    pub(crate) fn resolve_parts(
        &mut self,
        table: NodeId,
        mut layers: Option<PartLayers>,
        scale: f64,
    ) -> Option<[Rect; 2]> {
        let parts: Vec<NodeId> = self.nodes[table].table_context()?.parts().collect();
        let mut all = None;
        // (the rows come before the group they are in)
        for part in parts {
            let Some(node) = self.nodes.get(part) else {
                continue;
            };
            let layout = *node.final_layout();
            let at = Vec2::new(layout.location.x.into(), layout.location.y.into()) * scale;
            let border_box = Rect::new(
                0.0,
                0.0,
                f64::from(layout.size.width) * scale,
                f64::from(layout.size.height) * scale,
            );
            let grown = node.style().map_or(border_box, |style| {
                super::ink::box_outsets(style).grow(border_box, scale)
            });
            let held = layers.as_ref().and_then(|layers| layers.areas.get(&part));
            let areas = match held.copied() {
                Some(held) => {
                    let mut own = Some([border_box, grown]);
                    if let Some([overflow, ink]) = held {
                        joined(&mut own, [overflow - at, ink - at]);
                    }
                    let [overflow, ink] = own.unwrap_or_default();
                    let filtered = self.ink_through_filter(part, ink, scale);
                    let mut laid_out = layout;
                    laid_out.location = taffy::Point::ZERO;
                    *self.nodes[part].scrollable_overflow_mut() = overflow;
                    let data = self.nodes[part].layout_data_mut();
                    data.ink_overflow = ink;
                    data.overflow_of = (laid_out, scale);
                    data.laid_out = false;
                    data.filtered_ink = filtered.map(Box::new);
                    self.place_box(part, scale);
                    self.placed_areas(part, [overflow, filtered.unwrap_or(ink)], scale)
                }
                None => {
                    if node.transform().is_some() || node.space().is_some() {
                        self.place_box(part, scale);
                    }
                    if grown == border_box {
                        continue;
                    }
                    [border_box + at, grown + at]
                }
            };
            let held = (layers.as_mut()).is_some_and(|all| all.hold(&self.nodes, part, areas));
            if !held {
                joined(&mut all, areas);
            }
        }
        all
    }
}
