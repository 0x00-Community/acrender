//! acrender: what the columns, rows and their groups of a table paint. A table places its cells
//! itself, so these have boxes but hold nothing; as in Chrome they paint their backgrounds on
//! their cells only (CSS 2.1 §17.5.1), each image placed in the box of the column, row or group,
//! and their shadows and outlines round that box. Columns and those rows and groups that are no
//! layers are painted by the table, the others (`acdom::layout::part_layers`) as layers of their
//! own, with the rows in them that are none.

use acdom::acss::properties::keywords::OutlineStyle;
use acdom::{TableCell, TableContext};

use super::*;
use crate::kurbo_css::NonUniformRoundedRectRadii;

/// What of a row, a column or a group of them is painted
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// Its shadows and backgrounds
    Backgrounds,
    Outline,
}

/// A rectangle without borders, padding or round corners
fn plain(rect: Rect) -> CssBox {
    let none = Insets::ZERO;
    CssBox::new(rect, none, none, 0.0, NonUniformRoundedRectRadii::default())
}

fn location(node: &Node) -> Vec2 {
    let location = node.final_layout().location;
    Vec2::new(location.x.into(), location.y.into())
}

fn is_shown(style: &ComputedStyle) -> bool {
    *style.groups.visibility() == Visibility::Visible
}

fn has_images(style: &ComputedStyle) -> bool {
    let images = &style.groups.background_image().0;
    images.iter().any(|image| !matches!(image, ImageOf::None))
}

fn has(part: Part, style: &ComputedStyle) -> bool {
    let groups = &style.groups;
    is_shown(style)
        && match part {
            Part::Backgrounds => {
                values::color(style, groups.background_color()) != Color::TRANSPARENT
                    || has_images(style)
                    || !groups.box_shadow().0.is_empty()
            }
            Part::Outline => *groups.outline_style() != OutlineStyle::None,
        }
}

impl<'dom> ElementCx<'dom, '_> {
    /// The table whose box, row or group this is, and the place of the table's box
    fn table_around(&self) -> Option<(&'dom TableContext, Affine)> {
        if let Some(table) = self.node.table_context() {
            return Some((table, self.transform));
        }
        let id = self.node.layout_parent.get()?;
        let table = self.context.dom.get_node(id)?.table_context()?;
        let back = -location(self.node) * self.scale;
        Some((table, self.transform.pre_translate(back)))
    }

    /// The columns, rows and groups that this table paints, or the rows that this group does
    pub(super) fn draw_table_parts(&self, scene: &mut Scene) {
        let is_table = self.node.table_context().is_some();
        let Some((table, at)) = self.table_around() else {
            return;
        };
        if is_table {
            self.draw_columns(scene, table, at);
        }
        self.each_part(table, |id| {
            self.draw_part(scene, (table, id), at, Part::Backgrounds);
        });
    }

    /// The outlines of the same rows and groups
    pub(super) fn draw_part_outlines(&self, scene: &mut Scene) {
        if !self.node.flags.is_table_root() && !self.node.is_row_or_group() {
            return;
        }
        if let Some((table, at)) = self.table_around() {
            self.each_part(table, |id| {
                self.draw_part(scene, (table, id), at, Part::Outline);
            });
        }
    }

    /// The backgrounds of this row or group, which is a layer
    pub(super) fn draw_own_cells(&self, scene: &mut Scene) {
        let node = self.node;
        let own = (self.context).element_cx(node, *node.final_layout(), self.transform);
        if let Some(mut own) = own
            && let Some((table, _)) = self.table_around()
        {
            own.draw_on_cells(scene, table.cells_in(table.rows_of(node.id)));
        }
    }

    /// The rows and groups of this table, or the rows of this group, that are no layers and in none,
    /// each group before its rows
    fn each_part(&self, table: &TableContext, mut paint: impl FnMut(NodeId)) {
        let dom = self.context.dom;
        let is_layer = |id: NodeId| dom.get_node(id).is_some_and(Node::is_part_layer);
        let is_table = self.node.table_context().is_some();
        let rows = match is_table {
            true => 0..table.rows.len(),
            false => table.rows_of(self.node.id),
        };
        // (the last group, and whether it is a layer)
        let mut group = (None, false);
        for row in table.rows.get(rows).unwrap_or_default() {
            if is_table && row.group != group.0 {
                group = (row.group, row.group.is_some_and(is_layer));
                if let Some(id) = row.group.filter(|_| !group.1) {
                    paint(id);
                }
            }
            if row.node_id != self.node.id && !group.1 && !is_layer(row.node_id) {
                paint(row.node_id);
            }
        }
    }

    /// `at` is the place of the box of the table
    fn part_cx(&self, id: NodeId, at: Affine, part: Part) -> Option<ElementCx<'dom, '_>> {
        let node = self.context.dom.get_node(id)?;
        if !has(part, node.style()?) {
            return None;
        }
        let at = at.pre_translate(location(node) * self.scale);
        self.context.element_cx(node, *node.final_layout(), at)
    }

    fn draw_part(
        &self,
        scene: &mut Scene,
        (table, id): (&TableContext, NodeId),
        at: Affine,
        part: Part,
    ) {
        let Some(mut cx) = self.part_cx(id, at, part) else {
            return;
        };
        if part == Part::Outline {
            return cx.draw_outline(scene, 1.0);
        }
        cx.draw_outset_box_shadow(scene);
        cx.draw_on_cells(scene, table.cells_in(table.rows_of(id)));
        cx.draw_inset_box_shadow(scene);
    }

    /// The backgrounds of the column groups, then of the columns
    fn draw_columns(&self, scene: &mut Scene, table: &TableContext, at: Affine) {
        let mut groups: Vec<(NodeId, Vec<usize>)> = Vec::new();
        for (index, column) in table.columns.iter().enumerate() {
            let Some(id) = column.group else {
                continue;
            };
            match groups.last_mut().filter(|(group, _)| *group == id) {
                Some((_, columns)) => columns.push(index),
                None => groups.push((id, vec![index])),
            }
        }
        let columns = table.columns.iter().enumerate();
        // (a `<col>` may be of more than one column)
        let mut own: Vec<(NodeId, Vec<usize>)> = Vec::new();
        for (index, column) in columns {
            match own.last_mut().filter(|(id, _)| *id == column.node_id) {
                Some((_, columns)) => columns.push(index),
                None => own.push((column.node_id, vec![index])),
            }
        }
        let mut cells: Option<Vec<Vec<&TableCell>>> = None;
        for (id, columns) in groups.into_iter().chain(own) {
            let Some(mut cx) = self.part_cx(id, at, Part::Backgrounds) else {
                continue;
            };
            let cells = cells.get_or_insert_with(|| {
                let mut cells = vec![Vec::new(); table.columns.len()];
                for cell in &table.cells {
                    if let Some(column) = cells.get_mut(usize::from(cell.column)) {
                        column.push(cell);
                    }
                }
                cells
            });
            let cells = columns.iter().filter_map(|column| cells.get(*column));
            cx.draw_on_cells(scene, cells.flatten().copied());
        }
    }

    /// The backgrounds of this row, column or group on `cells`, which are its own
    fn draw_on_cells<'t>(&mut self, scene: &mut Scene, cells: impl Iterator<Item = &'t TableCell>) {
        let style = self.style.clone();
        let mut color = values::color(&style, style.groups.background_color());
        let has_images = has_images(&style);
        if !is_shown(&style) || (color == Color::TRANSPARENT && !has_images) {
            return;
        }
        // printing economically, a track's background prints white
        if values::prints_economy(self.context.dom, &style) {
            color = Color::WHITE;
        }
        let area = self.frame.border_box;
        let own = self.positioning_area.replace(area);
        let frame = self.frame.clone();
        let at = location(self.node);
        // (a layer is over the collapsed borders, which its background leaves to be seen)
        let is_layer = self.node.is_part_layer();
        for cell in cells {
            // a hidden cell shows none of them, as in Chrome
            let cell = self.context.dom.get_node(cell.node_id);
            let shown = |cell: &&Node| {
                cell.style().is_some_and(|style| is_shown(style)) && !cell.is_in_collapsed_track()
            };
            let Some(cell) = cell.filter(shown) else {
                continue;
            };
            // with collapsed borders a cell's box already reaches the middle of the borders
            // around it, so the backgrounds of adjacent cells meet under them
            let layout = cell.final_layout();
            let size = Size::new(layout.size.width.into(), layout.size.height.into());
            let origin = (location(cell) - at).to_point();
            let mut rect = Rect::from_origin_size(origin, size);
            if is_layer && cell.is_collapsed_table_cell() {
                rect = rect - insets_from_taffy_rect(layout.border.map(f64::from));
            }
            let rect = rect.scale_from_origin(self.scale);
            if has_images {
                self.frame = plain(rect);
                self.draw_background(scene);
            } else {
                scene.fill(Fill::NonZero, self.transform, color, None, &rect);
            }
        }
        self.frame = frame;
        self.positioning_area = own;
    }
}
