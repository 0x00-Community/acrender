//! acrender: the style the layout pass hands Taffy for a node: acss's computed style through
//! `acss_taffy`, in the axes of the algorithm laying the box out (`writing-mode` feature). Grid
//! line and area names are `String`s (acss keeps names as shared strings), so they are lent to
//! Taffy without conversion.
use std::sync::Arc;

use acss::ComputedStyle;
use markup5ever::local_name;

use crate::layout::display::{DisplayInside, DisplayOutside};
use crate::layout::table::{TableContext, table_wm};
use crate::node::{MissingImage, Node, NodeData};
use crate::traits::node_id::NodeId;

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
        let style = match self.placed_style(node) {
            Some(style) => style.clone(),
            None => {
                // layout only asks for styled boxes (text, comments and `display: none` subtrees
                // are never Taffy nodes); a box without one lays out from the initial style
                log::warn!("acss: box {:?} has no style at layout", node.id);
                self.acss_initial_style()
            }
        };
        let mut flags = self.known_layout_flags(node);
        if self.is_image_as_text(node, &style) {
            flags |= acss_taffy::StyleFlags::HAS_NO_SIZE;
        }
        #[cfg(feature = "writing-mode")]
        let mut layout_style =
            acss_taffy::TaffyAcssStyle::new_in(style, flags, &self.acss.calcs, frame);
        #[cfg(not(feature = "writing-mode"))]
        let mut layout_style = {
            let _ = frame;
            acss_taffy::TaffyAcssStyle::new(style, flags, &self.acss.calcs)
        };
        layout_style.collapsed_border = self.collapsed_border(node, flags);
        if flags.contains(acss_taffy::StyleFlags::IS_TABLE_CELL) || node.is_math_text() {
            layout_style.baseline_shift = node.baseline_shift();
            let basis = node.try_layout_data().and_then(|data| data.cell_basis);
            layout_style.cell_basis = basis.and_then(|(basis, off)| (!off).then_some(basis));
        }
        if !self.content_limits.is_empty() {
            let limits = self.content_limits.get(&node.id).copied();
            layout_style.content_limits = limits.unwrap_or_default();
        }
        if !self.quirk_boxes.is_empty()
            && let Some(quirks) = self.quirk_boxes.get(&node.id)
        {
            layout_style.without_margin = taffy::Line {
                start: quirks.without_margin.start,
                end: quirks.without_margin.end,
            };
            layout_style.least_height = quirks.least_height;
        }
        if flags.contains(acss_taffy::StyleFlags::IS_ROOT) {
            layout_style.root_box = self.root_box;
        }
        if let Some((bars, other_edge)) = node.room_of_bars() {
            (layout_style.bars, layout_style.other_edge) = (Some(bars), other_edge);
        }
        layout_style
    }

    /// acrender: [`Node::layout_flags`] and whether it is in a vertical table, worked out once per layout
    /// pass, which changes nothing they depend on and asks for them each time it reads a style
    fn known_layout_flags(&self, node: &Node) -> acss_taffy::StyleFlags {
        let pass = self.layout_pass;
        if let Some(running) = pass
            && let (of, flags) = node.known_layout_flags.get()
            && of == running.get()
        {
            return flags;
        }
        let flags = node.layout_flags();
        #[cfg(feature = "writing-mode")]
        let flags = if self.is_in_vertical_table(node, flags) {
            flags | acss_taffy::StyleFlags::IN_VERTICAL_TABLE
        } else {
            flags
        };
        if let Some(running) = pass {
            node.known_layout_flags.set((running.get(), flags));
        }
        flags
    }

    /// acrender: whether `node` is an `<img>` in a line that has no picture and is a phrasing element like
    /// any other, which `width` and `height` do not apply to (https://html.spec.whatwg.org/#images-3).
    /// One of a known size keeps its place when it says nothing, or in quirks mode, and one that asks for
    /// no picture and says nothing is as large as it is said to be, as in Chrome
    pub(super) fn is_image_as_text(&self, node: &Node, style: &ComputedStyle) -> bool {
        let element = node.element_data();
        element.is_some_and(|element| {
            let Some(missing) = element.missing_image() else {
                return false;
            };
            let asks = || (element.attr(local_name!("src"))).is_some_and(|src| !src.is_empty());
            if matches!(missing, MissingImage::Nothing) && !asks() {
                return false;
            }
            let given = has_both_sides(style);
            let says = element
                .attr(local_name!("alt"))
                .is_some_and(|alt| !alt.is_empty());
            node.display_style().is_some_and(|d| {
                d.outside() == DisplayOutside::Inline && d.inside() == DisplayInside::Flow
            }) && !(given && (!says || self.quirks_mode()))
        })
    }

    /// acrender: the border of a table with collapsed borders, or of one of its cells: half of
    /// the collapsed borders around it (`TableContext::collapsed`, which has them in the axes of
    /// the table)
    fn collapsed_border(
        &self,
        node: &Node,
        flags: acss_taffy::StyleFlags,
    ) -> Option<taffy::Rect<f32>> {
        if !flags.contains(acss_taffy::StyleFlags::COLLAPSED_BORDERS) {
            let border = node.table_context()?.collapsed.as_ref()?.table;
            return Some(table_wm(self, node.id).physical_rect(border));
        }
        let (table, context) = self.table_around(node)?;
        let border = context.collapsed.as_ref()?.cell(node.id)?;
        Some(table_wm(self, table).physical_rect(border))
    }

    /// acrender: the table that `node` is a part of, which may be an anonymous one
    fn table_around(&self, node: &Node) -> Option<(NodeId, &TableContext)> {
        let above = |node: &Node| node.layout_parent.get().or(node.parent);
        std::iter::successors(above(node), |&id| above(&self.nodes[id]))
            .find_map(|id| Some((id, self.nodes[id].table_context()?)))
    }

    /// acrender: whether `node` is a cell of a table whose rows are beside each other
    #[cfg(feature = "writing-mode")]
    fn is_in_vertical_table(&self, node: &Node, flags: acss_taffy::StyleFlags) -> bool {
        flags.contains(acss_taffy::StyleFlags::IS_TABLE_CELL)
            && self
                .table_around(node)
                .is_some_and(|(table, _)| table_wm(self, table).swaps_axes())
    }

    /// acrender: whether `cell` has a writing mode orthogonal to that of its table
    #[cfg(feature = "writing-mode")]
    pub(super) fn is_orthogonal_cell(&self, cell: NodeId) -> bool {
        let cell = &self.nodes[cell];
        self.table_around(cell).is_some_and(|(table, _)| {
            table_wm(self, table).swaps_axes() != cell.writing_mode().swaps_axes()
        })
    }
}

/// acrender: whether `style` says how wide and how high a box is, by a ratio if need be
pub fn has_both_sides(style: &ComputedStyle) -> bool {
    use acss::values::length::{ComputedSize, SizeOf};
    let is_said = |size: &ComputedSize| !matches!(size, SizeOf::Auto);
    let width = is_said(style.groups.width());
    let height = is_said(style.groups.height());
    let ratio = || acss_taffy::convert::aspect_ratio(style.groups.aspect_ratio());
    (width && height) || ((width || height) && ratio().is_some())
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

    /// acrender: whether the node is a table cell (`display: table-cell`, which form controls,
    /// images and fieldsets do not become)
    pub fn is_table_cell(&self) -> bool {
        let never = self.element_data().is_some_and(|element| {
            element.is_never_of_table() || element.name.local == local_name!("fieldset")
        });
        !never
            && self.style().is_some_and(|style| {
                matches!(
                    *style.groups.display(),
                    acss::values::display::Display::Internal(
                        acss::values::display::Internal::TableCell
                    )
                )
            })
    }

    /// acrender: whether this is a table cell that `empty-cells: hide` leaves unpainted: one of the
    /// separated borders model without in-flow or floating contents, collapsed white space aside
    /// (CSS 2.1 §17.6.1.1). As in Chrome the backgrounds of its row and columns still show
    pub fn is_hidden_empty_cell(&self) -> bool {
        use acss::properties::keywords::{BorderCollapse, EmptyCells};
        let hides = self.style().is_some_and(|style| {
            *style.groups.empty_cells() == EmptyCells::Hide
                && *style.groups.border_collapse() == BorderCollapse::Separate
        });
        hides && self.is_table_cell() && !self.has_flow_contents()
    }

    /// Whether a child, a pseudo-element or one of those of a `display: contents` child has a box in
    /// the flow or floats
    fn has_flow_contents(&self) -> bool {
        let mut pending = vec![self];
        while let Some(node) = pending.pop() {
            let pseudos = node.before().into_iter().chain(node.after());
            for child in node.children.iter().copied().chain(pseudos) {
                let child = self.with(child);
                if child.is_text_node() {
                    if !child.is_collapsible_whitespace_node() {
                        return true;
                    }
                    continue;
                }
                let Some(display) = child.display_style() else {
                    continue;
                };
                match display.inside() {
                    DisplayInside::Contents => pending.push(child),
                    DisplayInside::None => {}
                    _ if child.is_out_of_flow() => {}
                    _ => return true,
                }
            }
        }
        false
    }

    /// acrender: the layout context of a table root (`display: table`)
    pub fn table_context(&self) -> Option<&crate::layout::table::TableContext> {
        match &self.element_data()?.special_data {
            crate::node::SpecialElementData::TableRoot(context) => Some(context),
            _ => None,
        }
    }

    /// Whether the box is an item of a legacy flex container (`display: -webkit-box`), and whether of
    /// a horizontal one
    pub(crate) fn is_in_legacy_box(&self) -> Option<bool> {
        use acss_taffy::convert::{is_legacy_box, used_flex_direction};
        let around = self.tree().get(self.layout_parent.get()?)?.style()?;
        is_legacy_box(around).then(|| {
            matches!(
                used_flex_direction(around),
                acss::properties::keywords::FlexDirection::Row
                    | acss::properties::keywords::FlexDirection::RowReverse
            )
        })
    }

    /// acrender: the node-derived flags its Taffy style carries (replaced element, button, button
    /// input, fieldset, SVG foreignObject, the element whose overflow the viewport takes)
    pub fn layout_flags(&self) -> acss_taffy::StyleFlags {
        let mut flags = acss_taffy::StyleFlags::empty();
        if self.gives_overflow_to_viewport() {
            flags |= acss_taffy::StyleFlags::VIEWPORT_OVERFLOW;
        }
        let around = self.parent.and_then(|parent| self.tree().get(parent));
        if around.is_some_and(|around| matches!(around.data, NodeData::Document(_))) {
            flags |= acss_taffy::StyleFlags::IS_ROOT;
        }
        if self.is_split_inline() {
            flags |= acss_taffy::StyleFlags::IS_SPLIT_INLINE;
            if self.is_split_and_empty() {
                flags |= acss_taffy::StyleFlags::NO_PADDING_OR_BORDER;
            }
        }
        // (a block with other lines than its parent's has its own formatting context, css-writing-modes-4 §3.1; a
        // table has one anyway)
        #[cfg(feature = "writing-mode")]
        let has_other_lines = around
            .and_then(|around| around.style())
            .is_some_and(|around| {
                self.style().is_some_and(|own| {
                    own.groups.writing_mode() != around.groups.writing_mode()
                        && !acss_taffy::convert::is_table(*own.groups.display())
                })
            });
        #[cfg(not(feature = "writing-mode"))]
        let has_other_lines = false;
        // (a size container has one too, css-conditional-5 §4)
        let is_size_container = self.takes_size_containment()
            && self
                .style()
                .is_some_and(|style| style.groups.container_type().size.is_some());
        if self.is_multicol() || self.is_clamp_container() || has_other_lines || is_size_container {
            flags |= acss_taffy::StyleFlags::IS_FLOW_ROOT;
        }
        if let Some(is_row) = self.is_in_legacy_box() {
            flags |= acss_taffy::StyleFlags::IN_LEGACY_BOX;
            flags.set(acss_taffy::StyleFlags::IN_LEGACY_ROW, is_row);
        }
        if let Some(el) = self.data.downcast_element() {
            if crate::layout::replaced::is_replaced_element(el) {
                flags |= acss_taffy::StyleFlags::IS_REPLACED;
            }
            let controls = [
                local_name!("button"),
                local_name!("input"),
                local_name!("select"),
                local_name!("textarea"),
            ];
            // (a select of base appearance is as wide as any other box)
            if controls.contains(&el.name.local) && !self.has_base_select_appearance() {
                flags |= acss_taffy::StyleFlags::IS_CONTROL;
            }
            if el.name.local == local_name!("button") {
                flags |= acss_taffy::StyleFlags::IS_BUTTON;
            }
            if el.is_button_input() {
                flags |= acss_taffy::StyleFlags::IS_BUTTON_INPUT;
            }
            if el.is_date_or_time_input() {
                flags |= acss_taffy::StyleFlags::CENTERS_CONTENTS;
            }
            // acrender: a fieldset and its rendered legend establish new block formatting contexts, and
            // so does an image without a picture, whose icon is a float in it
            if self.is_fieldset_or_legend() || el.is_image_as_box() || self.math_box().is_some() {
                flags |= acss_taffy::StyleFlags::IS_FLOW_ROOT;
            }
            if self.is_svg_foreign_object() {
                flags |= acss_taffy::StyleFlags::SPAN_ABSOLUTE_CB
                    | acss_taffy::StyleFlags::SPAN_FIXED_CB;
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
            if self.is_native_checkbox_or_radio() {
                flags |= acss_taffy::StyleFlags::NO_PADDING_OR_BORDER;
            }
        }
        flags
    }
}
