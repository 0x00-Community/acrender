//! acrender: acss's computed values for `getComputedStyle`: [`crate::resolved_style`]'s
//! used-value overlay reads them through [`AcssInputs`].

use std::sync::Arc;

use crate::traits::node_id::NodeId;
use acss::ComputedStyle;
use acss::properties::{PropertyId, keywords};
use acss::values::background::ComputedPosition;
use acss::values::calc::ComputedLp;
use acss::values::display::{Display, Inside, Outside};
use acss::values::grid::{GridTemplateAreas, GridTemplateOf};
use acss::values::length::{ComputedMargin, SizeOf};

use crate::BaseDocument;
use crate::node::{Node, NodeData};
use crate::resolved_style::{DisplayFacts, InsetSide, UsedPosition};

use super::id;

/// acrender: an acss style as the input of the used-value overlay
pub(crate) struct AcssInputs<'a> {
    doc: &'a BaseDocument,
    style: Arc<ComputedStyle>,
}

impl BaseDocument {
    /// acrender: acss's style for `node`: an element, or the box of its `::before` / `::after`;
    /// `None` for other anonymous boxes and for elements acss has no style for (inside a
    /// `display: none` subtree acss does not keep one)
    pub(crate) fn acss_style_of(&self, node: &Node) -> Option<Arc<ComputedStyle>> {
        match &node.data {
            NodeData::Element(_) => self.acss.engine.borrow().style(id(node.id)),
            NodeData::AnonymousBlock(_) => {
                if let Some((element, pseudo)) = self.nodes.scroll_part(node.id) {
                    return self.acss.engine.borrow().pseudo_style(id(element), pseudo);
                }
                let parent = node.parent?;
                let element = self.nodes.get(parent)?.element_data()?;
                if element.backdrop == Some(node.id) || self.nodes.styled_bars.is_part(node.id) {
                    return node.style().cloned();
                }
                // what an input draws in itself is no pseudo-element of the page's
                if element
                    .input_part(element.before == Some(node.id))
                    .is_some()
                {
                    return node.style().cloned();
                }
                let pseudo = if element.before == Some(node.id) {
                    acss::Pseudo::Before
                } else if element.after == Some(node.id) {
                    acss::Pseudo::After
                } else if element.marker == Some(node.id) {
                    acss::Pseudo::Marker
                } else {
                    self.nodes.first_letters.block_of(node.id)?;
                    let initial = self.nodes.initial_letter(node.id);
                    return initial
                        .map(|letter| letter.asked.clone())
                        .or(node.style().cloned());
                };
                self.acss.engine.borrow().pseudo_style(id(parent), pseudo)
            }
            _ => None,
        }
    }

    /// acrender: the style of `node_id`'s `::placeholder` (an `<input>` / `<textarea>` showing its
    /// placeholder), computed on demand; `None` when no rule targets `::placeholder`
    pub fn placeholder_style(&self, node_id: NodeId) -> Option<Arc<ComputedStyle>> {
        self.acss.engine.borrow_mut().pseudo_style_of(
            &super::Facts(self),
            id(node_id),
            acss::Pseudo::Placeholder,
        )
    }

    /// acrender: the style that a highlight has in `node_id`, with what it inherits of those above
    pub(crate) fn whole_highlight_style(
        &self,
        node_id: NodeId,
        of: acss::HighlightOf<'_>,
    ) -> Option<Arc<ComputedStyle>> {
        let mut engine = self.acss.engine.borrow_mut();
        engine.whole_highlight_style(&super::Facts(self), id(node_id), of)
    }

    /// acrender: whether the page has any rule for highlights of a kind
    pub fn styles_highlights(&self, of: acss::HighlightOf<'_>) -> bool {
        (self.acss.engine.borrow_mut()).has_rules_for(of.pseudo())
    }

    /// acrender: what the rules for a highlight of text give in the element `node_id`, whose parent has
    /// `above` of it; `None` when none selects it or an element above it
    pub fn highlight_style(
        &self,
        node_id: NodeId,
        of: acss::HighlightOf<'_>,
        above: Option<&acss::Highlight>,
    ) -> Option<acss::Highlight> {
        let mut engine = self.acss.engine.borrow_mut();
        engine.highlight_style(&super::Facts(self), id(node_id), of, above)
    }

    /// acrender: the style the `pseudo` of `node_id` has or would have if it had a box
    pub(crate) fn acss_ungenerated_style(
        &self,
        node_id: NodeId,
        pseudo: acss::Pseudo,
    ) -> Option<Arc<ComputedStyle>> {
        let mut engine = self.acss.engine.borrow_mut();
        engine.style_of_ungenerated(&super::Facts(self), id(node_id), pseudo)
    }

    /// acrender: the inputs `getComputedStyle` reads for `node`, and whether acss stores the style
    /// (the box is rendered): an element inside a `display: none` subtree has none stored, so acss
    /// computes it on demand from its nearest styled ancestor
    pub(crate) fn acss_answer_inputs(&self, node: &Node) -> Option<(AcssInputs<'_>, bool)> {
        if let Some(style) = self.acss_style_of(node) {
            let style = self.shown_style(node).unwrap_or(style);
            return Some((AcssInputs { doc: self, style }, true));
        }
        if !matches!(node.data, NodeData::Element(_)) {
            return None;
        }
        let style = self
            .acss
            .engine
            .borrow_mut()
            .style_of_undisplayed(&super::Facts(self), id(node.id))?;
        Some((AcssInputs { doc: self, style }, false))
    }
}

impl BaseDocument {
    /// acrender: the style of the element `node`, computed on demand when it is not displayed (what an
    /// SVG refers to often is not: `<defs>`, a hidden sprite sheet)
    #[cfg(feature = "svg")]
    pub(crate) fn svg_style(&self, node: NodeId) -> Option<Arc<ComputedStyle>> {
        let element = self.nodes.get(node)?;
        element.style().cloned().or_else(|| {
            self.acss
                .engine
                .borrow_mut()
                .style_of_undisplayed(&super::Facts(self), id(node))
        })
    }

    /// acrender: the style the element `node` has as a child of an element styled `parent` (a copy of it
    /// in a `<use>`, whose root is a copy of `top`: no selector sees past it)
    #[cfg(feature = "svg")]
    pub(crate) fn svg_style_under(
        &self,
        node: NodeId,
        parent: &Arc<ComputedStyle>,
        top: NodeId,
    ) -> Option<Arc<ComputedStyle>> {
        self.acss
            .engine
            .borrow_mut()
            .style_under(&super::Facts(self), id(node), parent, id(top))
    }

    /// acrender: the same when the copy is shown in another document, `page`, whose style `parent` is
    #[cfg(feature = "svg")]
    pub(crate) fn svg_style_elsewhere(
        &self,
        node: NodeId,
        parent: &Arc<ComputedStyle>,
        top: NodeId,
        page: &BaseDocument,
    ) -> Option<Arc<ComputedStyle>> {
        let device = *page.acss.engine.borrow().device();
        let there = acss::Surroundings {
            root: page.try_root_element().and_then(|root| root.style()),
            device: &device,
        };
        self.acss.engine.borrow_mut().style_elsewhere(
            &super::Facts(self),
            id(node),
            parent,
            id(top),
            there,
        )
    }
}

impl<'a> AcssInputs<'a> {
    /// The inputs of `style`, an element's
    pub(crate) fn of(doc: &'a BaseDocument, style: Arc<ComputedStyle>) -> Self {
        AcssInputs { doc, style }
    }

    /// The style these inputs read
    pub(crate) fn into_style(self) -> Arc<ComputedStyle> {
        self.style
    }
}

impl AcssInputs<'_> {
    fn zoomed(&self, value: &acss::values::calc::ComputedLp, basis: f32) -> f32 {
        value.zoomed(self.style.effective_zoom()).resolve(basis)
    }

    fn position_px(&self, value: &ComputedPosition, basis: f32) -> Option<f32> {
        match value {
            ComputedPosition::Lp(lp) => Some(self.zoomed(lp, basis)),
            ComputedPosition::Logical(..) => None,
        }
    }
}

/// What `getComputedStyle`'s used-value overlay (`resolved_style`) reads. Lengths are in layout
/// pixels (zoomed), like the layout the overlay combines them with; the overlay divides by
/// [`zoom`](Self::zoom) when serializing.
impl AcssInputs<'_> {
    /// The property this name resolves as (logical longhands as their physical longhand), or
    /// `None` when the engine does not know it
    pub(crate) fn physical_name(&self, name: &str) -> Option<String> {
        Some(match PropertyId::parse(name)? {
            PropertyId::Longhand(longhand) => {
                self.style.axes.to_physical(longhand).name().to_owned()
            }
            PropertyId::Shorthand(_) | PropertyId::Custom(_) => name.to_owned(),
        })
    }

    /// The longhands of a shorthand, in order
    pub(crate) fn longhands(&self, shorthand: &str) -> Option<Vec<String>> {
        match PropertyId::parse(shorthand)? {
            PropertyId::Shorthand(shorthand) => Some(
                shorthand
                    .longhands()
                    .iter()
                    .map(|l| l.name().to_owned())
                    .collect(),
            ),
            _ => None,
        }
    }

    pub(crate) fn display(&self) -> DisplayFacts {
        let display = *self.style.groups.display();
        DisplayFacts {
            none: display == Display::None,
            contents: display == Display::Contents,
            inline_flow: matches!(
                display,
                Display::Pair {
                    outside: Outside::Inline,
                    inside: Inside::Flow,
                    ..
                }
            ),
            grid: matches!(
                display,
                Display::Pair {
                    inside: Inside::Grid | Inside::GridLanes,
                    ..
                }
            ),
        }
    }

    /// The effective zoom
    pub(crate) fn zoom(&self) -> f32 {
        self.style.effective_zoom()
    }

    /// `box-sizing: border-box`
    pub(crate) fn border_box(&self) -> bool {
        *self.style.groups.box_sizing() == keywords::BoxSizing::BorderBox
    }

    pub(crate) fn position(&self) -> UsedPosition {
        match *self.style.groups.position() {
            keywords::Position::Static => UsedPosition::Static,
            keywords::Position::Relative => UsedPosition::Relative,
            keywords::Position::Absolute => UsedPosition::Absolute,
            keywords::Position::Fixed => UsedPosition::Fixed,
            keywords::Position::Sticky => UsedPosition::Sticky,
        }
    }

    /// The inset on `side` resolved against `basis`; `None` for `auto`
    pub(crate) fn inset(&self, side: InsetSide, basis: f32) -> Option<f32> {
        let g = &self.style.groups;
        let inset = match side {
            InsetSide::Top => g.top(),
            InsetSide::Right => g.right(),
            InsetSide::Bottom => g.bottom(),
            InsetSide::Left => g.left(),
        };
        match inset {
            ComputedMargin::Auto => None,
            ComputedMargin::Lp(lp) => Some(self.zoomed(lp, basis)),
        }
    }

    /// The margin (`margin`) or the padding on `side` is a length alone, which layout has nothing to add to
    pub(crate) fn is_fixed_side(&self, margin: bool, side: InsetSide) -> bool {
        let g = &self.style.groups;
        if margin {
            let margin = match side {
                InsetSide::Top => g.margin_top(),
                InsetSide::Right => g.margin_right(),
                InsetSide::Bottom => g.margin_bottom(),
                InsetSide::Left => g.margin_left(),
            };
            return matches!(margin, ComputedMargin::Lp(ComputedLp::Px(_)));
        }
        let padding = match side {
            InsetSide::Top => g.padding_top(),
            InsetSide::Right => g.padding_right(),
            InsetSide::Bottom => g.padding_bottom(),
            InsetSide::Left => g.padding_left(),
        };
        matches!(padding, ComputedLp::Px(_))
    }

    /// `min-width` (`width`) or `min-height` is `auto`
    pub(crate) fn min_is_auto(&self, width: bool) -> bool {
        let g = &self.style.groups;
        let min = if width { g.min_width() } else { g.min_height() };
        matches!(min, SizeOf::Auto)
    }

    /// `aspect-ratio` has a preferred ratio
    pub(crate) fn has_aspect_ratio(&self) -> bool {
        self.style.groups.aspect_ratio().ratio.is_some()
    }

    /// The node's box is a flex or grid item
    pub(crate) fn is_flex_or_grid_item(&self, node_id: NodeId) -> bool {
        let doc = self.doc;
        let mut parent_id = doc.get_node(node_id).and_then(|node| node.parent);
        while let Some(parent) = parent_id.and_then(|id| doc.get_node(id)) {
            let Some(style) = doc.acss_style_of(parent) else {
                return false;
            };
            match *style.groups.display() {
                Display::Contents => parent_id = parent.parent,
                display => {
                    return matches!(
                        display,
                        Display::Pair {
                            inside: Inside::Flex | Inside::Grid | Inside::GridLanes,
                            ..
                        }
                    );
                }
            }
        }
        false
    }

    /// `transform-origin` (x, y, depth) or `perspective-origin` (x, y, 0) against a box of this
    /// size; `None` when it cannot be resolved here (the computed value is used)
    pub(crate) fn origin(
        &self,
        perspective: bool,
        width: f32,
        height: f32,
    ) -> Option<(f32, f32, f32)> {
        let g = &self.style.groups;
        if perspective {
            let origin = g.perspective_origin();
            Some((
                self.position_px(&origin.x, width)?,
                self.position_px(&origin.y, height)?,
                0.0,
            ))
        } else {
            let origin = g.transform_origin();
            Some((
                self.zoomed(&origin.x, width),
                self.zoomed(&origin.y, height),
                origin.z * self.style.effective_zoom(),
            ))
        }
    }

    #[cfg(feature = "svg")]
    pub(crate) fn transform_box(&self) -> &acss::properties::keywords::TransformBox {
        self.style.groups.transform_box()
    }

    /// The used `transform` against a box of this size, serialized; `None` for `none`
    pub(crate) fn transform(&self, width: f32, height: f32) -> Option<String> {
        let zoom = self.style.effective_zoom();
        self.style
            .groups
            .transform()
            .used_css(width / zoom, height / zoom)
    }

    pub(crate) fn grid_template_is_none(&self, rows: bool) -> bool {
        let g = &self.style.groups;
        let template = if rows {
            g.grid_template_rows()
        } else {
            g.grid_template_columns()
        };
        matches!(template, GridTemplateOf::None)
    }

    pub(crate) fn grid_areas_are_none(&self) -> bool {
        matches!(
            self.style.groups.grid_template_areas(),
            GridTemplateAreas::None
        )
    }

    /// The computed `grid-template-rows` (`rows`) or `-columns`, serialized
    pub(crate) fn grid_template_css(&self, rows: bool) -> String {
        let name = if rows {
            "grid-template-rows"
        } else {
            "grid-template-columns"
        };
        self.style.value(name).unwrap_or_default()
    }

    /// As [`computed`](Self::computed) without what `getComputedStyle` tells otherwise: the width of
    /// a border without a style, the number of a `line-height`
    pub(crate) fn computed_text(&self, name: &str) -> String {
        self.style.computed_text(name).unwrap_or_default()
    }

    /// The resolved value of a property that needs no layout (or of one whose used value does
    /// not apply), serialized
    pub(crate) fn computed(&self, name: &str) -> String {
        self.style.value(name).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::{BaseDocument, DocumentConfig};

    /// Values Chrome 158 gives: the reference box is the one `transform-box` names, an inline element
    /// has none, and what has no box is not transformed
    #[test]
    fn used_transforms_match_chrome() {
        let html = r#"<style>body { margin: 0 }
            .t { transform: translate(50%, 25%); transform-origin: 50% 25% 3px }</style>
            <span id=inline class=t>xx</span>
            <div id=contents class=t style="display: contents">y</div>
            <div id=none class=t style="display: none"><p id=in-none class=t>y</p></div>
            <div id=border class=t style="width: 100px; height: 40px; padding: 10px 30px; border: 5px solid"></div>
            <div id=plain></div>
            <svg id=svg class=t width=200 height=100 viewBox="0 0 400 100">
              <g id=g class=t><rect id=view class=t width=40 height=20 x=20 /></g>
              <rect id=fill class=t style="transform-box: fill-box" width=40 height=20 x=20 stroke=red stroke-width=4 />
              <rect id=stroke class=t style="transform-box: stroke-box" width=40 height=20 x=20 stroke=red stroke-width=4 />
              <svg width=50 height=50><rect id=nested class=t width=40 height=20 /></svg>
              <defs><rect id=defs class=t width=40 height=20 /><linearGradient id=gradient class=t /></defs>
              <g style="zoom: 2"><rect id=zoomed class=t style="transform-box: fill-box" width=40 height=20 /></g>
            </svg>"#;
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let matrix = |x: &str, y: &str| format!("matrix(1, 0, 0, 1, {x}, {y})");
        let expected = [
            ("inline", matrix("0", "0"), "0px 0px 3px"),
            ("contents", "none".into(), "50% 25% 3px"),
            ("none", "none".into(), "50% 25% 3px"),
            ("in-none", "none".into(), "50% 25% 3px"),
            ("border", matrix("85", "17.5"), "85px 17.5px 3px"),
            ("plain", "none".into(), "400px 0px"),
            #[cfg(feature = "svg")]
            ("svg", matrix("100", "25"), "100px 25px 3px"),
            #[cfg(feature = "svg")]
            ("g", matrix("200", "25"), "200px 25px 3px"),
            #[cfg(feature = "svg")]
            ("view", matrix("200", "25"), "200px 25px 3px"),
            #[cfg(feature = "svg")]
            ("fill", matrix("20", "5"), "20px 5px 3px"),
            #[cfg(feature = "svg")]
            ("stroke", matrix("22", "6"), "22px 6px 3px"),
            #[cfg(feature = "svg")]
            ("nested", matrix("25", "12.5"), "25px 12.5px 3px"),
            #[cfg(feature = "svg")]
            ("defs", matrix("200", "25"), "200px 25px 3px"),
            #[cfg(feature = "svg")]
            ("gradient", matrix("200", "25"), "200px 25px 3px"),
            #[cfg(feature = "svg")]
            ("zoomed", matrix("20", "5"), "20px 5px 3px"),
        ];
        for (id, transform, origin) in expected {
            let node = (doc.nodes.iter())
                .find(|(_, n)| {
                    let element = n.element_data();
                    element.and_then(|e| e.attr(markup5ever::local_name!("id"))) == Some(id)
                })
                .map(|(key, _)| key)
                .unwrap();
            let got = ["transform", "transform-origin"].map(|p| doc.resolved_style_value(node, p));
            assert_eq!(got, [transform, origin.into()], "{id}");
        }
    }

    /// Values Chrome 158 gives for an element under `zoom: 2` (lengths and percentages are
    /// unzoomed CSS pixels)
    #[test]
    fn used_values_under_zoom_match_chrome() {
        let html = r#"<style>body { margin: 0 } #z { zoom: 2 }
            #t { width: 100px; height: 50px; transform: translateX(50%); transform-origin: 10px 20%;
                 perspective-origin: 30% 4px; position: relative; top: 5px }
            #u { width: 100px; height: 50px; transform: translateX(10px) }</style>
            <div id=z><div id=t></div><div id=u></div></div>"#;
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let by_id = |name: &str| {
            doc.nodes
                .iter()
                .find(|(_, n)| {
                    n.element_data()
                        .and_then(|e| e.attr(markup5ever::local_name!("id")))
                        == Some(name)
                })
                .map(|(k, _)| k)
                .unwrap()
        };
        let (t, u) = (by_id("t"), by_id("u"));
        assert_eq!(
            doc.resolved_style_value(t, "transform"),
            "matrix(1, 0, 0, 1, 50, 0)"
        );
        assert_eq!(
            doc.resolved_style_value(u, "transform"),
            "matrix(1, 0, 0, 1, 10, 0)"
        );
        assert_eq!(doc.resolved_style_value(t, "transform-origin"), "10px 10px");
        assert_eq!(
            doc.resolved_style_value(t, "perspective-origin"),
            "30px 4px"
        );
        assert_eq!(doc.resolved_style_value(t, "width"), "100px");
        assert_eq!(doc.resolved_style_value(t, "top"), "5px");
    }

    /// Used sizes keep the fractions boxes are laid out with, in steps of 1/64 px; painting rounds
    /// them to pixels (Chrome 159: `333.297px`)
    #[test]
    fn used_sizes_keep_their_fractions() {
        let html = r#"<style>body { margin: 0 } #r { position: relative; width: 333.3px; height: 50.7px }
            #a { width: 33.33%; height: 10.3px } #b { position: absolute; right: 7.7px; width: 12.12px; height: 3px }</style>
            <div id=r><div id=a></div><div id=b></div></div>"#;
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let value = |id: &str, name: &str| {
            doc.resolved_style_value(doc.get_element_by_id(id).unwrap(), name)
        };
        assert_eq!(value("r", "width"), "333.297px");
        assert_eq!(value("r", "height"), "50.6875px");
        assert_eq!(value("a", "width"), "111.078px");
        assert_eq!(value("a", "height"), "10.2969px");
        assert_eq!(value("b", "left"), "313.5px");
        assert_eq!(value("b", "bottom"), "37.3906px");
    }

    /// HTML's rendering rules for list counters and img[sizes=auto] reach acss (WPT html/rendering lists
    /// and img-sizes-auto expectations)
    #[test]
    fn html_list_hints_and_auto_sizes_reach_acss() {
        let html = r#"<ol id=o start="10"><li id=a value="10xyz">x</li><li id=b value="x">y</li></ol>
            <ol id=r reversed><li>z</li></ol><ol id=rs reversed start="20e10"><li>w</li></ol>
            <img id=i sizes="AuTo"><img id=j sizes="100px">"#;
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let value = |name: &str, property: &str| {
            let node = doc
                .nodes
                .iter()
                .find(|(_, n)| {
                    n.element_data()
                        .and_then(|e| e.attr(markup5ever::local_name!("id")))
                        == Some(name)
                })
                .map(|(k, _)| k)
                .unwrap();
            doc.resolved_style_value(node, property)
        };
        assert_eq!(value("a", "counter-set"), "list-item 10");
        assert_eq!(value("b", "counter-set"), "none");
        assert_eq!(value("o", "counter-reset"), "list-item 9");
        assert_eq!(value("r", "counter-reset"), "reversed(list-item)");
        assert_eq!(value("rs", "counter-reset"), "reversed(list-item) 21");
        assert_eq!(value("i", "contain-intrinsic-size"), "300px 150px");
        assert_eq!(value("i", "contain"), "size");
        assert_eq!(value("j", "contain-intrinsic-size"), "none");
    }
}
