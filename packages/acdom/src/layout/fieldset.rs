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
//! What the fieldset clips is that box's content: the legend shows whole
//! ([`Node::is_unclipped_by`]).
//!
//! Not done: vertical writing modes (the legend is laid out as ordinary content there), and the legend
//! staying where it is when the fieldset is scrolled.

use acss::properties::keywords::{Direction, Float, Position, TextAlign};
use markup5ever::local_name;

use crate::layout::display::{DisplayInside, DisplayOutside};
use acss_taffy::LegendBand;
use taffy::{
    AvailableSpace, CoreStyle as _, Layout, LayoutInput, LayoutOutput, LayoutPartialTree as _,
    Line, MaybeMath as _, MaybeResolve as _, NodeId, Point, Rect, RequestedAxis,
    ResolveOrZero as _, RunMode, Size, SizingMode,
};

use super::{LayoutPassState, resolve_calc_value};
use crate::{BaseDocument, NodeTree, dom_node_id, node::Node, taffy_node_id};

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
pub(crate) fn legend_candidate(nodes: &NodeTree, fieldset: crate::NodeId) -> Option<crate::NodeId> {
    let node = &nodes[fieldset];
    if !is_html(node, local_name!("fieldset")) {
        return None;
    }
    node.children.iter().copied().find(|&id| {
        let child = &nodes[id];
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

impl Node {
    /// The rendered legend of this `<fieldset>`, when it is a box (block, flex or grid) that has one
    pub fn rendered_legend(&self) -> Option<crate::NodeId> {
        if !is_html(self, local_name!("fieldset")) {
            return None;
        }
        let display = self.display_style()?;
        if !matches!(
            display.inside(),
            DisplayInside::Flow
                | DisplayInside::FlowRoot
                | DisplayInside::Flex
                | DisplayInside::Grid
                | DisplayInside::GridLanes
        ) || (display.inside() == DisplayInside::Flow
            && display.outside() == DisplayOutside::Inline)
            || self.flags.is_inline_root()
            || self.flags.is_table_root()
            || self.skips_contents()
        {
            return None;
        }
        #[cfg(feature = "writing-mode")]
        if self.writing_mode().is_vertical() {
            return None;
        }
        let legend = legend_candidate(self.tree(), self.id)?;
        self.layout_children
            .borrow()
            .as_ref()?
            .contains(&legend)
            .then_some(legend)
    }

    /// Whether it is the rendered legend of the fieldset around it
    pub(crate) fn is_rendered_legend(&self) -> bool {
        let around = || self.tree().get(self.parent?)?.rendered_legend();
        is_html(self, local_name!("legend")) && around() == Some(self.id)
    }

    pub(crate) fn is_fieldset_or_legend(&self) -> bool {
        is_html(self, local_name!("fieldset")) || self.is_rendered_legend()
    }

    /// Whether what the box `around` clips leaves it out: a caption of a table, whose overflow is that
    /// of its cells, and the rendered legend of a fieldset, whose overflow is that of its content
    pub fn is_unclipped_by(&self, around: &Node) -> bool {
        self.is_caption_of(around)
            || is_html(self, local_name!("legend")) && around.rendered_legend() == Some(self.id)
    }

    /// Whether it holds something that what it clips leaves out ([`is_unclipped_by`](Self::is_unclipped_by))
    pub fn may_leave_out_of_clip(&self) -> bool {
        self.flags.is_table_root() || self.rendered_legend().is_some()
    }
}

impl BaseDocument {
    /// The rendered legend of `fieldset`, and where it would be were it not moved from there
    /// (`position: relative`), which is where the fieldset's border leaves room for it
    pub fn legend_place(&self, fieldset: crate::NodeId) -> Option<(crate::NodeId, Point<f32>)> {
        let node = self.get_node(fieldset)?;
        let legend = node.rendered_legend()?;
        let width = node.final_layout().content_box_width();
        let offset = self.legend_offset(fieldset, legend, width);
        let at = self.get_node(legend)?.final_layout().location;
        Some((
            legend,
            Point {
                x: at.x - offset.x,
                y: at.y - offset.y,
            },
        ))
    }

    /// How far below the border of `fieldset` its content starts, which is what scrolls: its rendered
    /// legend may be higher than the border is wide
    pub(crate) fn legend_room(&self, fieldset: crate::NodeId) -> f32 {
        let Some((legend, at)) = self.legend_place(fieldset) else {
            return 0.0;
        };
        let legend = self.nodes[legend].final_layout();
        let bottom = at.y + legend.size.height + legend.margin.bottom;
        (bottom - self.nodes[fieldset].final_layout().border.top).max(0.0)
    }

    /// How far a `position: relative` legend is moved, of a fieldset whose content is `width` wide
    fn legend_offset(
        &self,
        fieldset: crate::NodeId,
        legend: crate::NodeId,
        width: f32,
    ) -> Point<f32> {
        let is = |node: crate::NodeId, of: &dyn Fn(&acss::ComputedStyle) -> bool| {
            self.nodes[node].style().is_some_and(|style| of(style))
        };
        if !is(legend, &|s| *s.groups.position() == Position::Relative) {
            return Point::ZERO;
        }
        let inset = (self.layout_style_of(&self.nodes[legend]).inset())
            .map(|side| side.maybe_resolve(Some(width), resolve_calc_value));
        let (left, right) = (inset.left, inset.right.map(|right| -right));
        let x = match is(fieldset, &|s| *s.groups.direction() == Direction::Rtl) {
            true => right.or(left),
            false => left.or(right),
        };
        Point {
            x: x.unwrap_or(0.0),
            y: (inset.top.or(inset.bottom.map(|bottom| -bottom))).unwrap_or(0.0),
        }
    }

    /// The rendered legend of `fieldset` ([`Node::rendered_legend`])
    pub fn rendered_legend(&self, fieldset: crate::NodeId) -> Option<crate::NodeId> {
        self.get_node(fieldset)?.rendered_legend()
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
    /// `justify-self` says, else its own `text-align` when that names a side or the middle (as in
    /// Chrome), else the room is at the end of the line
    fn legend_shift(&self, fieldset: crate::NodeId, legend: crate::NodeId) -> f32 {
        let align = self.nodes[legend].style().map_or("auto", |s| {
            match (s.groups.justify_self().value, *s.groups.text_align()) {
                ("auto" | "normal" | "stretch", TextAlign::Left) => "left",
                ("auto" | "normal" | "stretch", TextAlign::Center) => "center",
                ("auto" | "normal" | "stretch", TextAlign::Right) => "right",
                (own, _) => own,
            }
        });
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
        let own = {
            let style = self.layout_style_of(&self.nodes[fieldset]);
            let edges = match style.box_sizing() {
                taffy::BoxSizing::ContentBox => Size {
                    width: inline_inset,
                    height: border.top + border.bottom + padding.top + padding.bottom,
                },
                taffy::BoxSizing::BorderBox => Size::ZERO,
            };
            let within = inputs.parent_size;
            let own = style.size().maybe_resolve(within, resolve_calc_value);
            let min = style.min_size().maybe_resolve(within, resolve_calc_value);
            let max = style.max_size().maybe_resolve(within, resolve_calc_value);
            (own.maybe_add(edges)).maybe_clamp(min.maybe_add(edges), max.maybe_add(edges))
        };
        // (as its contents alone make it, its size is not asked for)
        let own_width = own
            .width
            .filter(|_| inputs.sizing_mode == SizingMode::InherentSize);
        // (what a percentage of the legend's height is of)
        let block_inset = border.top + border.bottom + padding.top + padding.bottom;
        let content_height = (inputs.known_dimensions.height)
            .or(own.height)
            .map(|height| (height - block_inset).max(0.0));

        let content_width = (inputs.known_dimensions.width)
            .or(own_width)
            .map(|w| (w - inline_inset).max(0.0));
        let available = match (content_width, inputs.available_space.width) {
            (Some(width), _) => AvailableSpace::Definite(width),
            (None, AvailableSpace::Definite(width)) => {
                AvailableSpace::Definite((width - inline_inset).max(0.0))
            }
            (None, other) => other,
        };
        let margin = {
            let style = self.child_layout_style(&self.nodes[legend]);
            let basis = content_width.or(available.into_option());
            style
                .margin()
                .map(|m| m.maybe_resolve(basis, resolve_calc_value))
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
                height: content_height,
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

        if inputs.known_dimensions.width.is_none() && own_width.is_none() {
            let legend_width = size.width + margin_sum(margin.left, margin.right) + inline_inset;
            output.size.width = output.size.width.max(legend_width);
        }
        // (the legend does not make one with size containment higher)
        let contained = self.nodes[fieldset].size_containment() == Some(false);
        if let Some(height) = inputs.known_dimensions.height.filter(|_| contained) {
            output.size.height = height;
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
        let shift = self.legend_offset(fieldset, legend, content_width);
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
            ("style='text-align: center'", "", middle),
            ("dir=rtl", "style='text-align: left'", left),
            ("", "style='text-align: right'", right),
            ("", "style='text-align: end'", left),
            ("style='text-align: -webkit-center'", "", left),
            ("", "align=left style='text-align: center'", left),
            ("", "style='margin: 0 20px; text-align: center'", middle),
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

    /// The sizes (width, height) of the elements with an id in `html`, in the text of Go Mono at 20px
    /// (12.002px a character, 23px a line)
    fn sizes<const N: usize>(html: &str, ids: [&str; N]) -> [(f32, f32); N] {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px Go Mono }} fieldset {{ margin: 0; padding: 0; border: 0 }}\
             legend {{ padding: 0 }}</style>{html}"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        ids.map(|id| {
            let id = doc.get_element_by_id(id).unwrap();
            let rect = doc.get_client_bounding_rect(id).unwrap();
            (rect.width.round() as f32, rect.height.round() as f32)
        })
    }

    #[test]
    #[cfg(feature = "floats")]
    fn a_legend_is_no_part_of_what_the_fieldset_holds() {
        // the lines go on past it, with what `::before` and `::after` generate
        let html = "<style>#c::before, #c::after { content: 'x' }</style>\
            <fieldset id=a>X <legend>l</legend> Y</fieldset>\
            <fieldset id=b style='float: left'>X<legend>l</legend>Y</fieldset>\
            <fieldset id=c style='float: left; clear: left'><legend>l</legend>Y</fieldset>";
        assert_eq!(
            sizes(html, ["a", "b", "c"]),
            [(800.0, 46.0), (24.0, 46.0), (36.0, 46.0)]
        );
        // it is as narrow as its words let it be when the fieldset is
        let html = "<fieldset id=a style='width: 0'><legend>foo fooo</legend>x x</fieldset>\
            <fieldset id=b style='width: 0'><legend>x x</legend>foo fooo</fieldset>\
            <fieldset id=c style='float: left'><legend>foo fooo</legend>x x</fieldset>";
        assert_eq!(
            sizes(html, ["a", "b", "c"]),
            [(48.0, 69.0), (48.0, 69.0), (96.0, 46.0)]
        );
        // and no wider than it, were it in one line
        let html = "<fieldset id=a style='width: 0; float: left'><legend>foo fooo</legend>x x</fieldset>\
            <fieldset id=b style='width: 60px; min-width: 0'><legend id=c>foo fooo</legend></fieldset>";
        assert_eq!(
            sizes(html, ["a", "b", "c"]),
            [(48.0, 69.0), (60.0, 46.0), (60.0, 46.0)]
        );
        // a percentage of its height is of the fieldset's
        let html = "<fieldset style='height: 100px; border: 10px solid'>\
            <legend id=a style='height: 80%'></legend></fieldset>";
        assert_eq!(sizes(html, ["a"]), [(0.0, 80.0)]);
        // a legend holds its floats
        let html = "<fieldset id=a><legend id=l><div style='float: left; width: 50px; height: 30px'>\
            </div></legend></fieldset>";
        assert_eq!(sizes(html, ["a", "l"]), [(800.0, 30.0), (50.0, 30.0)]);
    }

    #[test]
    fn a_fieldset_is_a_flow_whatever_its_display() {
        for (display, width) in [
            ("table", 800.0),
            ("table-row", 800.0),
            ("table-cell", 800.0),
            ("list-item", 800.0),
            ("inline-table", 12.0),
            ("inline", 12.0),
            ("inline; box-sizing: content-box; width: 100px", 100.0),
        ] {
            let html = format!("<fieldset id=a style='display: {display}'>x</fieldset>");
            assert_eq!(sizes(&html, ["a"]), [(width, 23.0)], "{display}");
        }
    }

    #[test]
    fn a_fieldset_has_columns() {
        let items = "<div>1</div><div>2</div><div>3</div>";
        let html = format!(
            "<style>fieldset {{ columns: 3 }}</style><fieldset id=a>{items}</fieldset>\
             <fieldset id=b><legend id=l>l</legend>{items}</fieldset>"
        );
        assert_eq!(
            sizes(&html, ["a", "b", "l"]),
            [(800.0, 23.0), (800.0, 46.0), (12.0, 23.0)]
        );
    }

    /// The part of the legend above the fieldset's padding box is there to be hit
    #[test]
    fn a_fieldset_does_not_clip_its_legend() {
        let html = "<style>body { margin: 0 } fieldset { margin: 0; padding: 0; overflow: hidden;\
            border: 2px solid; width: 200px } legend { height: 40px; width: 50px; padding: 0 }\
            legend.up { position: relative }</style>\
            <fieldset id=f><legend id=l></legend><div id=d style='height: 20px'></div></fieldset>\
            <fieldset><legend id=r class=up></legend></fieldset>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        let at = |x: f32, y: f32| {
            let hit = doc.hit(x, y).map(|hit| hit.node_id);
            ["f", "l", "d", "r"]
                .into_iter()
                .find(|id| doc.get_element_by_id(id) == hit)
        };
        assert_eq!(
            [at(10.0, 1.0), at(10.0, 39.0), at(10.0, 50.0)],
            [Some("l"), Some("l"), Some("d")]
        );
        assert_eq!(at(10.0, 65.0), Some("r"));
    }
}
