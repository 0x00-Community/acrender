//! acrender: the rendering of `<fieldset>` and its rendered `<legend>`
//! (<https://html.spec.whatwg.org/multipage/rendering.html#the-fieldset-and-legend-elements>).
//!
//! The rendered legend is the fieldset's first child that is a `legend` element, not floated and not
//! absolutely positioned. It is a block-level box whatever its `display`, takes no part in the
//! fieldset's own formatting context (block, flex or grid), shrinks to fit the fieldset's content box
//! in the inline axis and sits over the block-start border, centred on it. The space the border takes
//! at the block start is the larger of its width and the legend's margin box, so the content starts
//! below the legend; the border itself is painted through the legend's middle, with a gap behind it
//! (blitz-paint).
//!
//! Instead of an anonymous fieldset content box, the fieldset's own algorithm lays out its content
//! with the legend left out of its children and the block-start border widened to the legend band
//! ([`acss_taffy::LegendBand`]): the geometry is the same, as the spec moves the fieldset's padding
//! onto that box and gives it the fieldset's display.
//!
//! Not done: vertical writing modes (the legend is laid out as ordinary content there), the legend
//! staying out of the fieldset's overflow clip, and the legacy `align` attribute.

use acss::properties::keywords::{Direction, Float, Position};
use markup5ever::local_name;

use crate::layout::display::{DisplayInside, DisplayOutside};
use acss_taffy::LegendBand;
use taffy::{
    AvailableSpace, CoreStyle as _, Layout, LayoutInput, LayoutOutput, LayoutPartialTree as _,
    Line, MaybeMath as _, MaybeResolve as _, NodeId, Point, Rect, RequestedAxis,
    ResolveOrZero as _, RunMode, Size, SizingMode,
};

use super::{LayoutPassState, resolve_calc_value};
use crate::{BaseDocument, dom_node_id, node::Node, taffy_node_id};

/// A fieldset whose content is being laid out without its rendered legend.
#[derive(Copy, Clone)]
pub(crate) struct FieldsetFrame {
    pub(crate) fieldset: crate::NodeId,
    pub(crate) legend: crate::NodeId,
    pub(crate) band: LegendBand,
}

fn is_html(node: &Node, name: markup5ever::LocalName) -> bool {
    node.element_data()
        .is_some_and(|el| el.name.local == name && el.name.ns == markup5ever::ns!(html))
}

/// The child of `fieldset` that would be its rendered legend, from the DOM (before box construction:
/// box construction keeps it block-level and a direct layout child).
pub(crate) fn legend_candidate(
    doc: &BaseDocument,
    fieldset: crate::NodeId,
) -> Option<crate::NodeId> {
    let node = &doc.nodes[fieldset];
    if !is_html(node, local_name!("fieldset")) {
        return None;
    }
    node.children.iter().copied().find(|&id| {
        let child = &doc.nodes[id];
        if !is_html(child, local_name!("legend")) {
            return false;
        }
        let (Some(style), Some(display)) = (child.style(), child.display_style()) else {
            return false;
        };
        !matches!(
            display.inside(),
            DisplayInside::None | DisplayInside::Contents
        ) && *style.groups.float() == Float::None
            && !matches!(
                style.groups.position(),
                Position::Absolute | Position::Fixed
            )
    })
}

impl BaseDocument {
    /// The rendered legend of `fieldset`, when it is a fieldset box (block, flex or grid) that has one
    pub fn rendered_legend(&self, fieldset: crate::NodeId) -> Option<crate::NodeId> {
        let node = self.get_node(fieldset)?;
        let display = node.display_style()?;
        if !matches!(
            display.inside(),
            DisplayInside::Flow
                | DisplayInside::FlowRoot
                | DisplayInside::Flex
                | DisplayInside::Grid
        ) || (display.inside() == DisplayInside::Flow
            && display.outside() == DisplayOutside::Inline)
            || node.flags.is_inline_root()
            || node.flags.is_table_root()
        {
            return None;
        }
        #[cfg(feature = "writing-mode")]
        if node.writing_mode().is_vertical() {
            return None;
        }
        let legend = legend_candidate(self, fieldset)?;
        node.layout_children
            .borrow()
            .as_ref()?
            .contains(&legend)
            .then_some(legend)
    }
}

impl LayoutPassState<'_> {
    /// The frame of `node` while its content is laid out around its rendered legend
    pub(crate) fn fieldset_frame(&self, node: crate::NodeId) -> Option<FieldsetFrame> {
        self.fieldsets
            .iter()
            .rev()
            .find(|f| f.fieldset == node)
            .copied()
    }

    fn is_rtl(&self, node: crate::NodeId) -> bool {
        self.nodes[node]
            .style()
            .is_some_and(|s| *s.groups.direction() == Direction::Rtl)
    }

    /// The part of the free room that is on the left of a legend without `auto` margins: what its
    /// `justify-self` says, else the room is at the end of the line
    fn legend_shift(&self, fieldset: crate::NodeId, legend: crate::NodeId) -> f32 {
        let align = self.nodes[legend]
            .style()
            .map_or("auto", |s| s.groups.justify_self().value);
        let on_the_right = match align {
            "center" | "anchor-center" | "legacy center" => return 0.5,
            "left" | "legacy left" => false,
            "right" | "legacy right" => true,
            "end" | "flex-end" | "last baseline" => !self.is_rtl(fieldset),
            "self-start" => self.is_rtl(legend),
            "self-end" => !self.is_rtl(legend),
            _ => self.is_rtl(fieldset),
        };
        match on_the_right {
            true => 1.0,
            false => 0.0,
        }
    }

    /// Lays out a fieldset that has a rendered legend: the legend first (its size decides the
    /// band), then the content with the fieldset's algorithm, then the legend's place.
    pub(crate) fn compute_fieldset_layout(
        &mut self,
        node_id: NodeId,
        legend: crate::NodeId,
        inputs: LayoutInput,
        algorithm: fn(&mut Self, NodeId, LayoutInput) -> LayoutOutput,
    ) -> LayoutOutput {
        let fieldset = dom_node_id(node_id);
        let parent_width = inputs.parent_size.width;
        let (border, padding) = {
            let style = self.layout_style_of(&self.nodes[fieldset]);
            (
                style
                    .border()
                    .resolve_or_zero(parent_width, resolve_calc_value),
                style
                    .padding()
                    .resolve_or_zero(parent_width, resolve_calc_value),
            )
        };
        let inline_inset = border.left + border.right + padding.left + padding.right;

        let content_width = inputs
            .known_dimensions
            .width
            .map(|w| (w - inline_inset).max(0.0));
        let available = match (content_width, inputs.available_space.width) {
            (Some(width), _) => AvailableSpace::Definite(width),
            (None, AvailableSpace::Definite(width)) => {
                AvailableSpace::Definite((width - inline_inset).max(0.0))
            }
            (None, other) => other,
        };
        let (margin, inset) = {
            let style = self.child_layout_style(&self.nodes[legend]);
            let basis = content_width.or(available.into_option());
            (
                style
                    .margin()
                    .map(|m| m.maybe_resolve(basis, resolve_calc_value)),
                style
                    .inset()
                    .map(|i| i.maybe_resolve(basis, resolve_calc_value)),
            )
        };
        let margin_sum = |a: Option<f32>, b: Option<f32>| a.unwrap_or(0.0) + b.unwrap_or(0.0);
        let measure = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size {
                width: content_width.or(available.into_option()),
                height: None,
            },
            available_space: Size {
                width: available.maybe_sub(margin_sum(margin.left, margin.right)),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let size = self
            .compute_child_layout(taffy_node_id(legend), measure)
            .size;
        let (margin_top, margin_bottom) = (margin.top.unwrap_or(0.0), margin.bottom.unwrap_or(0.0));
        let margin_box = margin_top + size.height + margin_bottom;
        let band = LegendBand {
            border: border.top.max(margin_box),
            spill: (margin_box - border.top).max(0.0),
        };

        self.fieldsets.push(FieldsetFrame {
            fieldset,
            legend,
            band,
        });
        let mut output = algorithm(self, node_id, inputs);
        self.fieldsets.pop();

        if inputs.known_dimensions.width.is_none() {
            let legend_width = size.width + margin_sum(margin.left, margin.right) + inline_inset;
            output.size.width = output.size.width.max(legend_width);
        }
        if inputs.run_mode != RunMode::PerformLayout {
            return output;
        }

        let content_width = (output.size.width - inline_inset).max(0.0);
        let free = content_width - size.width - margin_sum(margin.left, margin.right);
        let free = free.max(0.0);
        let x = border.left
            + padding.left
            + match (margin.left, margin.right) {
                (None, None) => free / 2.0,
                (None, Some(_)) => free,
                (Some(left), None) => left,
                (Some(left), Some(_)) => left + free * self.legend_shift(fieldset, legend),
            };
        let centre = match margin_box >= border.top {
            true => margin_top + size.height / 2.0,
            false => border.top / 2.0,
        };
        let relative = self.nodes[legend]
            .style()
            .is_some_and(|s| *s.groups.position() == Position::Relative);
        let shift = match relative {
            true => Point {
                x: match self.is_rtl(fieldset) {
                    true => inset.right.map(|r| -r).or(inset.left),
                    false => inset.left.or(inset.right.map(|r| -r)),
                }
                .unwrap_or(0.0),
                y: inset.top.or(inset.bottom.map(|b| -b)).unwrap_or(0.0),
            },
            false => Point::ZERO,
        };
        let location = Point {
            x: x + shift.x,
            y: centre - size.height / 2.0 + shift.y,
        };

        let perform = LayoutInput {
            run_mode: RunMode::PerformLayout,
            known_dimensions: size.map(Some),
            parent_size: Size {
                width: Some(content_width),
                height: None,
            },
            available_space: Size {
                width: AvailableSpace::Definite(size.width),
                height: AvailableSpace::Definite(size.height),
            },
            ..measure
        };
        let mut placed = self.compute_child_layout(taffy_node_id(legend), perform);
        let (legend_padding, legend_border) = {
            let style = self.child_layout_style(&self.nodes[legend]);
            (
                style
                    .padding()
                    .resolve_or_zero(Some(content_width), resolve_calc_value),
                style
                    .border()
                    .resolve_or_zero(Some(content_width), resolve_calc_value),
            )
        };
        let layout = Layout {
            order: 0,
            location,
            size: placed.size,
            scrollable_overflow_rect: placed.scrollable_overflow_rect,
            scrollbar_size: Size::ZERO,
            border: legend_border,
            padding: legend_padding,
            margin: Rect {
                left: margin
                    .left
                    .unwrap_or(location.x - shift.x - border.left - padding.left),
                right: margin.right.unwrap_or(0.0),
                top: margin_top,
                bottom: margin_bottom,
            },
        };
        self.set_unrounded_layout(taffy_node_id(legend), &layout);
        if !placed.oof_candidates.is_empty() {
            placed.oof_candidates.translate(location);
            output.oof_candidates.append(&mut placed.oof_candidates);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, test_html};

    /// Where a legend 100px wide starts in a fieldset 200px wide, with what is given of both
    fn legend_x(fieldset: &str, legend: &str) -> f32 {
        let html = format!(
            "<style>body {{ margin: 0 }} fieldset {{ margin: 0; width: 200px; padding: 0 10px; border: 2px solid }}\
             legend {{ width: 100px; height: 10px; padding: 0 }}</style>\
             <fieldset {fieldset}><legend id=legend {legend}></legend></fieldset>"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let legend = doc.get_element_by_id("legend").unwrap();
        doc.get_client_bounding_rect(legend).unwrap().x as f32
    }

    /// As Chrome 159 places it, and by `justify-self` as Chrome 162 does
    #[test]
    fn a_legend_goes_where_its_margins_align_and_direction_say() {
        let (left, middle, right) = (12.0, 62.0, 112.0);
        for (fieldset, legend, x) in [
            ("", "", left),
            ("dir=rtl", "", right),
            ("dir=rtl", "dir=ltr", right),
            ("", "align=RIGHT", right),
            ("dir=rtl", "align=left", left),
            ("", "align=center", middle),
            ("", "align=justify", left),
            ("", "style='justify-self: end'", right),
            ("dir=rtl", "style='justify-self: end'", left),
            ("", "dir=rtl style='justify-self: self-start'", right),
            ("", "style='margin: 0 auto; justify-self: end'", middle),
            ("", "style='margin-left: auto'", right),
            ("", "style='margin: 0 20px 0 auto'", right - 20.0),
            ("dir=rtl", "style='margin: 0 auto 0 20px'", left + 20.0),
            ("dir=rtl", "style='margin: 0 10px 0 20px'", right - 10.0),
            ("", "align=right style='width: 300px'", left),
            ("dir=rtl", "style='width: 300px'", left),
            (
                "",
                "style='position: relative; left: 5px; right: 9px'",
                left + 5.0,
            ),
            (
                "dir=rtl",
                "style='position: relative; left: 5px; right: 9px'",
                right - 9.0,
            ),
        ] {
            assert_eq!(
                legend_x(fieldset, legend),
                x,
                "<fieldset {fieldset}><legend {legend}>"
            );
        }
    }
}
