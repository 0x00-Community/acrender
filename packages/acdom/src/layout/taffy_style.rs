//! acrender: the style the layout pass hands Taffy for a node: acss's computed style through
//! `acss_taffy`, in the axes of the algorithm laying the box out (`writing-mode` feature). Grid
//! line and area names are `String`s (acss keeps names as shared strings), so they are lent to
//! Taffy without conversion.
use std::sync::Arc;

use acss::ComputedStyle;
use markup5ever::local_name;

use crate::node::Node;

/// A node's layout style
pub(crate) type LayoutStyle<'a> = acss_taffy::TaffyAcssStyle<'a, Arc<ComputedStyle>>;

impl crate::BaseDocument {
    /// The style the layout pass hands Taffy for `node`, in the node's own writing mode
    pub(crate) fn layout_style_of<'a>(&'a self, node: &'a Node) -> LayoutStyle<'a> {
        self.layout_style_in(node, node.writing_mode())
    }

    /// The style the layout pass hands Taffy for `node`, expressed in the axes of `frame` (the
    /// writing mode of the algorithm laying it out)
    pub(crate) fn layout_style_in<'a>(
        &'a self,
        node: &'a Node,
        frame: acss_taffy::Frame,
    ) -> LayoutStyle<'a> {
        let style = match node.style() {
            Some(style) => style.clone(),
            None => {
                // layout only asks for styled boxes (text, comments and `display: none` subtrees
                // are never Taffy nodes); a box without one lays out from the initial style
                log::warn!("acss: box {:?} has no style at layout", node.id);
                self.acss_initial_style()
            }
        };
        let flags = node.layout_flags();
        #[cfg(feature = "writing-mode")]
        let mut layout_style =
            acss_taffy::TaffyAcssStyle::new_in(style, flags, &self.acss.calcs, frame);
        #[cfg(not(feature = "writing-mode"))]
        let mut layout_style = {
            let _ = frame;
            acss_taffy::TaffyAcssStyle::new(style, flags, &self.acss.calcs)
        };
        layout_style.collapsed_border = self.collapsed_border(node, flags);
        layout_style
    }

    /// acrender: the border of a table with collapsed borders, or of one of its cells: half of
    /// the collapsed borders around it (`TableContext::collapsed_gutter`)
    fn collapsed_border(
        &self,
        node: &Node,
        flags: acss_taffy::StyleFlags,
    ) -> Option<taffy::Rect<f32>> {
        let table = match flags.contains(acss_taffy::StyleFlags::COLLAPSED_BORDERS) {
            true => std::iter::successors(node.parent, |&id| self.nodes[id].parent)
                .map(|id| &self.nodes[id])
                .find(|node| node.table_context().is_some())?,
            false => node,
        };
        let gutter = table.table_context()?.collapsed_gutter?;
        let (x, y) = (gutter.width / 2.0, gutter.height / 2.0);
        Some(taffy::Rect {
            left: x,
            right: x,
            top: y,
            bottom: y,
        })
    }
}

impl Node {
    /// acrender: whether this is a table cell in the collapsed borders model (`border-collapse` is
    /// inherited from its table): its table paints the borders, and its border box reaches the
    /// middle of those around it
    pub fn is_collapsed_table_cell(&self) -> bool {
        self.is_table_cell()
            && self.style().is_some_and(|style| {
                *style.groups.border_collapse()
                    == acss::properties::keywords::BorderCollapse::Collapse
            })
    }

    /// acrender: whether the node is a table cell (`display: table-cell`)
    pub fn is_table_cell(&self) -> bool {
        self.style().is_some_and(|style| {
            matches!(
                *style.groups.display(),
                acss::values::display::Display::Internal(
                    acss::values::display::Internal::TableCell
                )
            )
        })
    }

    /// acrender: the layout context of a table root (`display: table`)
    pub fn table_context(&self) -> Option<&crate::layout::table::TableContext> {
        match &self.element_data()?.special_data {
            crate::node::SpecialElementData::TableRoot(context) => Some(context),
            _ => None,
        }
    }

    /// acrender: the node-derived flags its Taffy style carries (replaced element, button, button
    /// input, fieldset, SVG foreignObject, and the containing-block claims of its inline layout's spans)
    pub fn layout_flags(&self) -> acss_taffy::StyleFlags {
        let mut flags = acss_taffy::StyleFlags::empty();
        if let Some(el) = self.data.downcast_element() {
            if crate::layout::replaced::is_replaced_element(el) {
                flags |= acss_taffy::StyleFlags::IS_REPLACED;
            }
            if el.name.local == local_name!("button") {
                flags |= acss_taffy::StyleFlags::IS_BUTTON;
            }
            if el.is_button_input() {
                flags |= acss_taffy::StyleFlags::IS_BUTTON_INPUT;
            }
            // acrender: a fieldset establishes a new block formatting context
            if el.name.local == local_name!("fieldset") {
                flags |= acss_taffy::StyleFlags::IS_FIELDSET;
            }
            if self.is_svg_foreign_object() {
                flags |= acss_taffy::StyleFlags::SPAN_ABSOLUTE_CB
                    | acss_taffy::StyleFlags::SPAN_FIXED_CB;
            }
            if let Some(inline_layout) = el.inline_layout_data.as_deref() {
                flags |= inline_layout.span_cb_flags;
            }
            // acrender: a cell of a collapsed-borders table has half of the borders around it as
            // its border, not its own (`BaseDocument::collapsed_border`): with its own too, every
            // row was a border width taller than in Chrome
            if self.is_collapsed_table_cell() {
                flags |= acss_taffy::StyleFlags::COLLAPSED_BORDERS;
            }
            if self.is_table_cell() {
                flags |= acss_taffy::StyleFlags::IS_TABLE_CELL;
            }
        }
        flags
    }
}
