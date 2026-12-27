//! acrender: flex containers, whose items with `auto` margins Taffy centres (or puts at the end)
//! in a line they are too large for too, where they would start before the line does. css-flexbox-1
//! §9.6 has such margins zero and the item at the start of the line, so that all of it can be
//! scrolled to: a dialog with `margin: auto` in a window it does not fit starts at the window's top.
use taffy::{
    AbsoluteAxis, CoreStyle as _, FlexDirection, FlexboxContainerStyle as _, LayoutInput,
    LayoutOutput, LayoutPartialTree as _, NodeId, RunMode, compute_flexbox_layout,
};

use super::{LayoutPassState, dom_node_id};

impl LayoutPassState<'_> {
    pub(crate) fn compute_flex_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        if inputs.run_mode != RunMode::PerformLayout {
            return compute_flexbox_layout(self, node_id, inputs);
        }
        if !self.doc.too_large_across.is_empty() {
            let doc = &mut *self.doc;
            let children = doc.nodes[dom_node_id(node_id)].layout_children.borrow();
            for child in children.as_deref().unwrap_or_default() {
                doc.too_large_across.remove(child);
            }
        }
        let output = compute_flexbox_layout(self, node_id, inputs);
        let across = match self.get_core_container_style(node_id).flex_direction() {
            FlexDirection::Row | FlexDirection::RowReverse => AbsoluteAxis::Vertical,
            FlexDirection::Column | FlexDirection::ColumnReverse => AbsoluteAxis::Horizontal,
        };
        let children = self.nodes[dom_node_id(node_id)].layout_children.borrow();
        let too_large = children.as_deref().unwrap_or_default().iter().copied();
        let too_large = too_large.filter(|&child| {
            let node = &self.nodes[child];
            if node.is_out_of_flow() {
                return false;
            }
            let used = node.unrounded_layout().margin;
            let margin = self.child_layout_style(node).margin();
            // Only a margin worked out in too small a line is negative and `auto`
            match across {
                AbsoluteAxis::Vertical => {
                    (margin.top.is_auto() && used.top < 0.0)
                        || (margin.bottom.is_auto() && used.bottom < 0.0)
                }
                AbsoluteAxis::Horizontal => {
                    (margin.left.is_auto() && used.left < 0.0)
                        || (margin.right.is_auto() && used.right < 0.0)
                }
            }
        });
        let too_large: Vec<_> = too_large.map(|child| (child, across)).collect();
        drop(children);
        if too_large.is_empty() {
            return output;
        }
        self.doc.too_large_across.extend(too_large);
        compute_flexbox_layout(self, node_id, inputs)
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, test_html};

    #[test]
    fn padding_in_percent_counts_in_the_least_width_of_an_item() {
        let widths = |basis: &str, padding: &str| {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..Default::default()
            };
            let html = format!(
                "<!doctype html><style>.f {{ display: flex }} .f > * {{ flex-basis: {basis}; padding-right: {padding} }}
                 i {{ display: inline-block; width: 30px; height: 1px }}</style>
                 <div class=f style='width: 100px'><div id=a><i></i><i></i></div></div>
                 <div class=f style='width: 200px'><div id=b><i></i><i></i></div></div>"
            );
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            ["a", "b"].map(|id| {
                let id = doc.get_element_by_id(id).unwrap();
                doc.nodes[id].final_layout().size.width
            })
        };
        // Chrome 159
        assert_eq!(widths("50%", "calc(100px - 50%)"), [100.0, 100.0]);
        assert_eq!(widths("auto", "calc(100px - 50%)"), [100.0, 60.0]);
        assert_eq!(widths("0", "50%"), [80.0, 130.0]);
        assert_eq!(widths("auto", "20%"), [80.0, 100.0]);
        assert_eq!(widths("min-content", "20%"), [50.0, 70.0]);
    }

    /// As high as the same line in a block, which is laid out without being measured before
    #[test]
    fn a_line_in_an_item_is_as_high_as_the_baselines_of_its_boxes_make_it() {
        let boxes = [
            "<button>x</button>",
            "<button></button>",
            "<b style='display: inline-block'>x</b>",
            "<b style='display: inline-flex; height: 90px'>x</b>",
            "<b style='display: inline-grid; height: auto'>x</b>",
            "<b style='display: inline-block'></b>",
            "<b style='display: inline-flex; contain: layout'>x</b>",
        ];
        for one in boxes {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                font_ctx: Some(test_html::go_mono_font_ctx()),
                ..Default::default()
            };
            let html = format!(
                "<!doctype html><style>body {{ font: 20px/30px 'Go Mono' }}
                 button, b {{ font: inherit; box-sizing: border-box; width: 60px; height: 20px; padding: 4px 8px 9px }}</style>
                 <div id=a>{one}</div><div style='display: grid'><div id=b>{one}</div></div>
                 <div style='display: flex'><div id=c>{one}</div></div>"
            );
            let mut doc = test_html::load(&html, config);
            doc.resolve(0.0);
            let height = |id| {
                let id = doc.get_element_by_id(id).unwrap();
                doc.nodes[id].final_layout().size.height
            };
            let alone = height("a");
            assert!(alone > 20.0, "{one}: {alone}");
            assert_eq!([height("b"), height("c")], [alone; 2], "{one}");
        }
    }
}
