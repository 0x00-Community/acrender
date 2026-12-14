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
        {
            acss_taffy::TaffyAcssStyle::new_in(style, flags, &self.acss.calcs, frame)
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = frame;
            acss_taffy::TaffyAcssStyle::new(style, flags, &self.acss.calcs)
        }
    }
}

impl Node {
    /// acrender: the node-derived flags its Taffy style carries (replaced element, button, button
    /// input, fieldset, SVG foreignObject, and the containing-block claims of its inline layout's spans)
    pub fn layout_flags(&self) -> acss_taffy::StyleFlags {
        let mut flags = acss_taffy::StyleFlags::empty();
        if let Some(el) = self.data.downcast_element() {
            if crate::layout::replaced::is_replaced_element(&el.name.local) {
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
            // acrender: a cell of a collapsed-borders table leaves its borders to the table, which
            // lays them out as the gutters between the tracks: with them in the cell too, every row
            // was a border width taller than in Chrome (border-collapse is inherited from the table)
            if let Some(style) = self.style()
                && *style.groups.border_collapse()
                    == acss::properties::keywords::BorderCollapse::Collapse
                && matches!(
                    *style.groups.display(),
                    acss::values::display::Display::Internal(
                        acss::values::display::Internal::TableCell
                    )
                )
            {
                flags |= acss_taffy::StyleFlags::COLLAPSED_BORDERS;
            }
        }
        flags
    }
}
