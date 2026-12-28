//! acrender: the order the children of a box with `reading-flow` are read and gone through in
//! (css-display-4 §5)

use std::collections::HashMap;

use acss::properties::keywords::{FlexDirection, Position, ReadingFlow};
use taffy::DetailedLayoutInfo;

use super::display::DisplayInside;
use crate::{BaseDocument, Node, NodeId};

/// How far along the lines a box starts, and how far across them
struct At {
    inline: f32,
    block: f32,
}

impl BaseDocument {
    /// The elements shown in `id` in the order they are read in, None where that is the order of
    /// the tree. An element with `display: contents` is where the first of what is in it is, and
    /// what a slot shows is among the others.
    pub fn read_children(&self, id: NodeId) -> Option<Vec<NodeId>> {
        let mut container = self.get_node(id)?;
        while is_contents(container) {
            container = self.get_node(container.parent?)?;
        }
        let order = self.reading_order(container)?;
        let place = (order.iter().enumerate())
            .map(|(place, &item)| (item, place))
            .collect::<HashMap<_, _>>();
        let mut shown = Vec::new();
        self.items_in(id, |node| !node.is_slot_in_shadow_tree(), &mut shown);
        shown.sort_by_cached_key(|&child| self.first_place(child, &place));
        Some(shown)
    }

    fn first_place(&self, id: NodeId, place: &HashMap<NodeId, usize>) -> usize {
        let mut items = Vec::new();
        if self.nodes.get(id).is_some_and(is_contents) {
            self.items_in(id, |_| false, &mut items);
        } else {
            items.push(id);
        }
        let places = items.iter().filter_map(|item| place.get(item));
        places.min().copied().unwrap_or(usize::MAX)
    }

    /// The elements shown in `id`: in place of one with `display: contents` that is not `kept`
    /// those in it
    fn items_in(&self, id: NodeId, kept: fn(&Node) -> bool, out: &mut Vec<NodeId>) {
        let mut open = vec![id];
        while let Some(at) = open.pop() {
            let Some(node) = self.get_node(at) else {
                continue;
            };
            if at != id {
                if !node.is_element() {
                    continue;
                }
                if !is_contents(node) || kept(node) {
                    out.push(at);
                    continue;
                }
            }
            open.extend(node.children.iter().rev());
        }
    }

    /// The boxes in `container` as its `reading-flow` and their `reading-order` sort them
    fn reading_order(&self, container: &Node) -> Option<Vec<NodeId>> {
        let style = container.style()?;
        let display = container.display_constructed_as();
        let is_flex = display.inside() == DisplayInside::Flex;
        let is_grid = display.inside() == DisplayInside::Grid;
        let is_block = matches!(
            display.inside(),
            DisplayInside::Flow | DisplayInside::FlowRoot
        ) && !display.is_inline_flow();
        let mut items: Vec<NodeId> = match (*style.groups.reading_flow(), is_flex, is_grid) {
            (ReadingFlow::Normal, ..) => return None,
            (ReadingFlow::SourceOrder, ..) if is_flex || is_grid || is_block => {
                let mut items = Vec::new();
                self.items_in(container.id, |_| false, &mut items);
                items
            }
            (ReadingFlow::FlexFlow, true, _) | (ReadingFlow::GridOrder, _, true) => {
                self.in_flow_first(container)
            }
            (ReadingFlow::FlexVisual, true, _) => self.lines_as_seen(container),
            (ReadingFlow::GridRows, _, true) => self.areas_by(container, true),
            (ReadingFlow::GridColumns, _, true) => self.areas_by(container, false),
            _ => return None,
        };
        items.sort_by_key(|&item| {
            let style = self.nodes[item].style();
            style.map_or(0, |style| style.groups.reading_order().0)
        });
        Some(items)
    }

    /// The items of a flex or grid container by their `order`, and what is out of flow after them
    fn in_flow_first(&self, container: &Node) -> Vec<NodeId> {
        let children = container.layout_children.borrow();
        let mut items: Vec<NodeId> = children.iter().flatten().copied().collect();
        items.sort_by_key(|&item| self.is_out_of_flow(item));
        items
    }

    fn is_out_of_flow(&self, id: NodeId) -> bool {
        self.nodes[id].style().is_some_and(|style| {
            matches!(
                style.groups.position(),
                Position::Absolute | Position::Fixed
            )
        })
    }

    /// The items of a flex container line after line as one who reads its text goes over them
    fn lines_as_seen(&self, container: &Node) -> Vec<NodeId> {
        let mut items = self.in_flow_first(container);
        let Some(style) = container.style() else {
            return items;
        };
        let direction = acss_taffy::convert::used_flex_direction(style);
        let wrap = *style.groups.flex_wrap();
        let has_lines = wrap.wrap.is_some() || wrap.balance;
        let is_column = matches!(
            direction,
            FlexDirection::Column | FlexDirection::ColumnReverse
        );
        let is_reversed = matches!(
            direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let in_flow = items.partition_point(|&item| !self.is_out_of_flow(item));
        let out_of_flow = items.split_off(in_flow);

        let mut lines: Vec<Vec<NodeId>> = Vec::new();
        let mut last = f32::MAX;
        for item in items {
            let at = place_in(container, &self.nodes[item]);
            let along = if is_column { at.block } else { at.inline };
            let along = if is_reversed { -along } else { along };
            // an item goes on to the next line where it starts no further than the one before it
            if lines.is_empty() || (has_lines && along <= last) {
                lines.push(Vec::new());
            }
            last = along;
            if let Some(line) = lines.last_mut() {
                line.push(item);
            }
        }
        if is_reversed {
            lines.iter_mut().for_each(|line| line.reverse());
        }
        if wrap.wrap == Some(true) {
            lines.reverse();
        }
        lines.into_iter().flatten().chain(out_of_flow).collect()
    }

    /// The items of a grid row after row, or column after column, by where their areas start
    fn areas_by(&self, container: &Node, rows: bool) -> Vec<NodeId> {
        let items = self.in_flow_first(container);
        let info = container
            .element_data()
            .map(|data| &data.detailed_layout_info);
        let Some(DetailedLayoutInfo::Grid(grid)) = info else {
            return items;
        };
        let is_rtl = container.writing_mode().0.rtl;
        let mut placed: Vec<(Option<At>, NodeId)> = (items.iter().enumerate())
            .map(|(index, &item)| {
                let area = grid
                    .item_grid_area(index)
                    .filter(|_| !self.is_out_of_flow(item));
                // (Taffy's own axes: along the lines and across them)
                let at = area.map(|(from, size)| At {
                    inline: if is_rtl {
                        -(from.x + size.width)
                    } else {
                        from.x
                    },
                    block: from.y,
                });
                (at, item)
            })
            .collect();
        placed.sort_by(|(a, _), (b, _)| match (a, b) {
            (Some(a), Some(b)) => {
                let (block, inline) = (a.block.total_cmp(&b.block), a.inline.total_cmp(&b.inline));
                if rows {
                    block.then(inline)
                } else {
                    inline.then(block)
                }
            }
            (a, b) => a.is_none().cmp(&b.is_none()),
        });
        placed.into_iter().map(|(_, item)| item).collect()
    }
}

fn is_contents(node: &Node) -> bool {
    node.display_style()
        .is_some_and(|display| display.is_contents())
}

/// Where the box `item` starts in the writing mode of `container`
fn place_in(container: &Node, item: &Node) -> At {
    let axes = container.writing_mode().0;
    let layout = item.unrounded_layout();
    let (from, size) = (layout.location, layout.size);
    let (start, end) = if axes.vertical {
        (from.y, from.y + size.height)
    } else {
        (from.x, from.x + size.width)
    };
    At {
        inline: if axes.rtl != axes.sideways_lr {
            -end
        } else {
            start
        },
        block: if !axes.vertical {
            from.y
        } else if axes.vertical_lr {
            from.x
        } else {
            -(from.x + size.width)
        },
    }
}

#[cfg(test)]
mod tests {
    use crate::{BaseDocument, qual_name, test_html};

    /// The ids of what `#box` with `style` and `content` shows in the order it is read in
    fn read(style: &str, content: &str) -> String {
        let html = format!(
            "<style>body {{ margin: 0 }} i {{ display: block; width: 40px; height: 20px }}</style><div id=box style='{style}'>{content}</div>"
        );
        let mut doc = test_html::load(&html, crate::DocumentConfig::default());
        doc.resolve(0.0);
        let id = |doc: &BaseDocument, node| {
            let node = doc.get_node(node).unwrap();
            node.attr(qual_name!("id").local).unwrap_or("-").to_owned()
        };
        let container = doc.get_element_by_id("box").unwrap();
        let Some(order) = doc.read_children(container) else {
            return "tree".into();
        };
        let names: Vec<String> = order.into_iter().map(|node| id(&doc, node)).collect();
        names.join(" ")
    }

    const ITEMS: &str =
        "<i id=a style='order: 1'></i><i id=b></i><i id=c></i><i id=d style='order: -1'></i>";

    #[test]
    fn flex_items_are_read_as_they_are_seen_or_flow() {
        let flex = |style: &str| read(&format!("display: flex; width: 90px; {style}"), ITEMS);
        assert_eq!(flex(""), "tree");
        assert_eq!(flex("reading-flow: grid-order"), "tree");
        assert_eq!(flex("reading-flow: source-order"), "a b c d");
        assert_eq!(flex("reading-flow: flex-flow"), "d b c a");
        assert_eq!(flex("reading-flow: flex-visual"), "d b c a");
        let reversed = "flex-direction: row-reverse; reading-flow: flex-";
        assert_eq!(flex(&format!("{reversed}flow")), "d b c a");
        assert_eq!(flex(&format!("{reversed}visual")), "a c b d");
        // two lines of two
        assert_eq!(
            flex(&format!("flex-wrap: wrap; {reversed}visual")),
            "b d a c"
        );
        assert_eq!(
            flex(&format!("flex-wrap: wrap-reverse; {reversed}visual")),
            "a c b d"
        );
        assert_eq!(
            flex(&format!(
                "flex-wrap: wrap; direction: rtl; {reversed}visual"
            )),
            "b d a c"
        );
        let column = "height: 50px; flex-flow: column-reverse wrap; reading-flow: flex-visual";
        assert_eq!(flex(column), "b d a c");
    }

    #[test]
    fn grid_items_are_read_by_rows_or_columns() {
        let items = "<i id=a style='grid-area: 2 / 2'></i><i id=b style='grid-area: 1 / 2'></i><i id=c style='grid-area: 2 / 1; align-self: end'></i><i id=d style='grid-area: 1 / 1'></i>";
        let grid = |style: &str| read(&format!("display: grid; {style}"), items);
        assert_eq!(grid("reading-flow: grid-order"), "a b c d");
        assert_eq!(grid("reading-flow: grid-rows"), "d b c a");
        assert_eq!(grid("reading-flow: grid-columns"), "d c b a");
        assert_eq!(grid("reading-flow: grid-rows; direction: rtl"), "d b c a");
        assert_eq!(
            grid("reading-flow: grid-columns; direction: rtl"),
            "d c b a"
        );
        let out = format!("<i id=x style='position: absolute'></i>{items}");
        assert_eq!(
            read("display: grid; reading-flow: grid-rows", &out),
            "d b c a x"
        );
    }

    #[test]
    fn reading_order_goes_before_the_flow() {
        let items = "<i id=a style='reading-order: 1'></i><i id=b></i><i id=c style='reading-order: -1'></i>";
        assert_eq!(read("reading-flow: source-order", items), "c b a");
        assert_eq!(
            read("display: inline; reading-flow: source-order", items),
            "tree"
        );
        assert_eq!(
            read("display: flex; reading-flow: flex-flow", items),
            "c b a"
        );
    }

    #[test]
    fn what_is_in_an_element_without_a_box_stays_together() {
        let items = "<i id=a style='order: 2'></i><div id=in style='display: contents'><i id=b style='order: 3'></i><i id=c style='order: 1'></i></div>";
        assert_eq!(
            read("display: grid; reading-flow: grid-order", items),
            "in a"
        );
    }
}
