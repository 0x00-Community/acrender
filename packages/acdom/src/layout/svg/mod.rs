use markup5ever::{local_name, ns};

use crate::Node;
#[cfg(feature = "svg")]
use crate::NodeId;

impl Node {
    pub(crate) fn is_svg_foreign_object(&self) -> bool {
        self.element_data()
            .is_some_and(|e| e.name.ns == ns!(svg) && e.name.local == local_name!("foreignObject"))
    }
}

impl Node {
    /// acrender: whether it is an SVG element that is painted by the `<svg>` around it, not a CSS box
    #[cfg(feature = "svg")]
    pub(crate) fn is_svg_content(&self) -> bool {
        self.element_data()
            .is_some_and(|e| e.name.ns == ns!(svg) && e.name.local != local_name!("svg"))
    }
}

impl crate::BaseDocument {
    /// acrender: whether `node` is a `<foreignObject>` of a [`crate::svg::SvgTree`]: its place among
    /// the shapes, its opacity, clips, masks and filters are the tree's
    pub fn is_in_svg_tree(&self, node: &Node) -> bool {
        node.is_svg_foreign_object()
    }

    /// acrender: whether `node` is an `<svg>` that is a CSS box and draws all that is in it, not one
    /// among the shapes of another
    #[cfg(feature = "svg")]
    pub(crate) fn is_outer_svg(&self, node: NodeId) -> bool {
        let node = &self.nodes[node];
        (node.element_data()).is_some_and(|e| e.name.local == local_name!("svg"))
            && !(node.parent.and_then(|parent| self.nodes.get(parent))).is_some_and(|parent| {
                (parent.element_data()).is_some_and(|e| e.name.ns == ns!(svg))
                    && !parent.is_svg_foreign_object()
            })
    }
}

#[cfg(feature = "svg")]
mod inline {
    use crate::traits::node_id::NodeId;
    use kurbo::Affine;
    use taffy::{
        AvailableSpace, CoreStyle as _, Layout, LayoutInput, LayoutPartialTree as _, Line, Point,
        Rect, RequestedAxis, ResolveOrZero as _, RunMode, Size, SizingMode,
    };

    use super::super::LayoutPassState;
    use super::super::construct::LayoutChildren;
    use super::super::damage::{CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC};
    use crate::node::{ImageData, InlineSvg, SpecialElementData, SvgImageData};
    use crate::{BaseDocument, dom_node_id, layout::resolve_calc_value, taffy_node_id};

    /// acrender: an inline `<svg>`, built for the box it was last laid out in; layout builds it again
    /// when the box changes
    pub(crate) fn construct_inline_svg(
        doc: &mut BaseDocument,
        svg: NodeId,
        out: &mut LayoutChildren,
    ) {
        // not those of the tree: there may be none for want of a content box yet
        out.children.extend(crate::svg::laid_out_by(doc, svg));
        build_again(doc, svg);
        settle_damage(doc, svg);
    }

    /// acrender: builds the tree of `svg` for the box it has
    pub(crate) fn build_again(doc: &mut BaseDocument, svg: NodeId) {
        let Some(node) = doc.nodes.get(svg) else {
            return;
        };
        let content = crate::node::content_size(node.final_layout());
        let built = InlineSvg::build(doc, svg, content);
        let element = doc.nodes[svg].element_data_mut().unwrap();
        let data = SvgImageData::inline(element, built);
        element.special_data = SpecialElementData::Image(Box::new(ImageData::Svg(data)));
        element.repaint();
    }

    fn settle_damage(doc: &mut BaseDocument, id: NodeId) {
        doc.nodes[id].remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
        for i in 0..doc.nodes[id].children.len() {
            let child = doc.nodes[id].children[i];
            if !doc.nodes[child].is_svg_foreign_object() {
                crate::with_stack(|| settle_damage(doc, child));
            }
        }
    }

    impl LayoutPassState<'_> {
        /// acrender: an inline `<svg>` is made again for the content box it was just given, before its
        /// foreignObjects are placed from its tree
        pub(crate) fn fit_inline_svg(
            &mut self,
            svg: taffy::NodeId,
            size: Size<f32>,
            parent_width: Option<f32>,
        ) {
            let node = &self.nodes[dom_node_id(svg)];
            let Some(ImageData::Svg(data)) = node.element_data().and_then(|e| e.image_data())
            else {
                return;
            };
            let Some(built) = data.as_inline() else {
                return;
            };
            let style = self.layout_style_of(node);
            let edge = style
                .padding()
                .resolve_or_zero(parent_width, resolve_calc_value)
                + style
                    .border()
                    .resolve_or_zero(parent_width, resolve_calc_value);
            drop(style);
            let content = (
                size.width - edge.horizontal_axis_sum(),
                size.height - edge.vertical_axis_sum(),
            );
            if built.is_for(content) {
                return;
            }
            let fitted = InlineSvg::build(self, dom_node_id(svg), content);
            let element = self.nodes[dom_node_id(svg)].element_data_mut().unwrap();
            let data = SvgImageData::inline(element, fitted);
            element.special_data = SpecialElementData::Image(Box::new(ImageData::Svg(data)));
            element.repaint();
        }

        pub(crate) fn layout_foreign_objects(
            &mut self,
            svg: taffy::NodeId,
            parent_width: Option<f32>,
        ) {
            let node = &self.nodes[dom_node_id(svg)];
            let Some(ImageData::Svg(data)) = node.element_data().and_then(|e| e.image_data())
            else {
                return;
            };
            let Some(built) = data.as_inline() else {
                return;
            };
            if (node.layout_children.borrow().as_ref()).is_none_or(|boxes| boxes.is_empty()) {
                return;
            }
            let style = self.layout_style_of(node);
            let edge = style
                .padding()
                .resolve_or_zero(parent_width, resolve_calc_value)
                + style
                    .border()
                    .resolve_or_zero(parent_width, resolve_calc_value);
            let content = Affine::translate((f64::from(edge.left), f64::from(edge.top)));
            // (the box, its size, from it to this one)
            let placed = built.tree.foreign.iter();
            let placed = placed.map(|p| (p.node, p.size, content * p.transform));
            let mut objects: Vec<(NodeId, (f32, f32), Affine)> = placed.collect();
            let known: std::collections::HashSet<_> = objects.iter().map(|o| o.0).collect();
            let boxes = node.layout_children.borrow();
            let others = boxes.iter().flatten().filter(|id| !known.contains(id));
            // shown nowhere: nothing in it is there to be hit
            objects.extend(others.map(|&id| (id, (0.0, 0.0), Affine::scale(0.0))));
            drop(boxes);
            drop(style);
            let scale = self.viewport.scale_f64();
            for (object, (width, height), transform) in objects {
                let Some(node) = self.nodes.get(object) else {
                    continue;
                };
                let size = Size { width, height };
                let style = self.layout_style_of(node);
                let padding = style
                    .padding()
                    .resolve_or_zero(Some(size.width), resolve_calc_value);
                let border = style
                    .border()
                    .resolve_or_zero(Some(size.width), resolve_calc_value);
                drop(style);
                let inputs = LayoutInput {
                    run_mode: RunMode::PerformLayout,
                    sizing_mode: SizingMode::InherentSize,
                    axis: RequestedAxis::Both,
                    known_dimensions: size.map(Some),
                    known_dimensions_are_definite: Size {
                        width: true,
                        height: true,
                    },
                    parent_size: size.map(Some),
                    available_space: size.map(AvailableSpace::Definite),
                    vertical_margins_are_collapsible: Line::FALSE,
                };
                let output = self.compute_child_layout(taffy_node_id(object), inputs);
                let layout = Layout {
                    order: 0,
                    location: Point::ZERO,
                    size: output.size,
                    scrollable_overflow_rect: output.scrollable_overflow_rect,
                    scrollbar_size: Size::ZERO,
                    border,
                    padding,
                    margin: Rect::ZERO,
                };
                self.set_unrounded_layout(taffy_node_id(object), &layout);
                let [a, b, c, d, e, f] = transform.as_coeffs();
                *self.nodes[object].transform_mut() =
                    Some(Box::new(Affine::new([a, b, c, d, e * scale, f * scale])));
            }
        }
    }
}

#[cfg(feature = "svg")]
pub(crate) use inline::{build_again, construct_inline_svg};

#[cfg(all(test, feature = "svg"))]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .is_some_and(|el| el.attr(markup5ever::local_name!("id")) == Some(name))
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    fn load(html: &str) -> BaseDocument {
        let viewport = Some(Viewport::new(300, 300, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    const PAGE: &str = "<style>body { margin: 0 }</style>\
        <svg id=s width=200 height=200 viewBox=\"0 0 100 100\">\
        <rect width=100 height=100 fill=white />\
        <g transform=\"translate(10 20)\">\
        <foreignObject id=f x=5 y=5 width=40 height=30>\
        <div id=d style=\"width: 20px; height: 10px\">hi</div>\
        <div id=a style=\"position: absolute; left: 30px; top: 20px; width: 4px; height: 4px\"></div>\
        </foreignObject></g></svg>";

    #[test]
    fn a_foreign_object_lays_out_its_html_at_its_size() {
        let doc = load(PAGE);
        let (f, d) = (by_id(&doc, "f"), by_id(&doc, "d"));
        let size = doc.nodes[f].final_layout().size;
        assert_eq!((size.width, size.height), (40.0, 30.0));
        let size = doc.nodes[d].final_layout().size;
        assert_eq!((size.width, size.height), (20.0, 10.0));
        assert_eq!(doc.nodes[f].layout_parent.get(), Some(by_id(&doc, "s")));
    }

    #[test]
    fn a_foreign_object_is_placed_by_the_svg_transforms() {
        let doc = load(PAGE);
        let f = by_id(&doc, "f");
        let transform = doc.nodes[f]
            .transform()
            .as_deref()
            .copied()
            .expect("a transform");
        assert_eq!(transform.as_coeffs(), [2.0, 0.0, 0.0, 2.0, 30.0, 50.0]);
    }

    #[test]
    fn hits_reach_the_html_inside_a_foreign_object() {
        let doc = load(PAGE);
        let hit = |x, y| doc.hit(x, y).map(|h| h.node_id);
        assert_eq!(hit(40.0, 55.0), Some(by_id(&doc, "d")));
        assert_eq!(
            hit(91.0, 91.0),
            Some(by_id(&doc, "a")),
            "positioned against the foreignObject"
        );
        assert_eq!(hit(5.0, 5.0), Some(by_id(&doc, "s")));
    }

    #[test]
    fn blocks_in_an_inline_replaced_element_leave_it_on_a_line() {
        for (tag, inside) in [
            (
                "svg",
                "<foreignObject width=9 height=9><p>x</p></foreignObject>",
            ),
            ("canvas", "<p>x</p>"),
            ("video", "<p>x</p>"),
        ] {
            let top = |inside: &str| {
                let html = format!(
                    "<!DOCTYPE html><style>body {{ margin: 0 }}</style>\
                    <{tag} width=90 height=50>{inside}</{tag}><div id=d>y</div>"
                );
                let doc = load(&html);
                doc.nodes[by_id(&doc, "d")].final_layout().location.y
            };
            // the line has room for descenders under it
            assert!(top("") > 50.0, "{tag}");
            assert_eq!(top(inside), top(""), "{tag}");
        }
    }

    fn tree(doc: &BaseDocument, svg: NodeId) -> &std::sync::Arc<crate::node::InlineSvg> {
        match doc.nodes[svg].element_data().and_then(|e| e.image_data()) {
            Some(crate::node::ImageData::Svg(data)) => data.as_inline().unwrap(),
            _ => panic!("the <svg> is not built"),
        }
    }

    fn drawn(doc: &BaseDocument, svg: NodeId) -> Option<(f64, f64)> {
        let inks = tree(doc, svg).tree.items.iter().filter_map(|item| item.ink);
        let bounds = inks.reduce(|a, b| a.union(b))?;
        Some((bounds.width(), bounds.height()))
    }

    fn svg_name(local: &str) -> crate::QualName {
        crate::QualName::new(None, markup5ever::ns!(svg), local.into())
    }

    fn attr(local: &str) -> crate::QualName {
        crate::QualName::new(None, markup5ever::ns!(), local.into())
    }

    fn anonymous_damage(doc: &BaseDocument) -> usize {
        doc.nodes
            .iter()
            .filter(|(_, n)| n.is_anonymous() && n.damage().is_some_and(|d| !d.is_empty()))
            .count()
    }

    fn snapshot(doc: &BaseDocument, svg: NodeId) -> *const crate::node::InlineSvg {
        std::sync::Arc::as_ptr(tree(doc, svg))
    }

    #[test]
    fn a_shape_added_to_an_svg_in_an_anonymous_block_is_built() {
        let mut doc = load("<p>x</p><svg id=s width=100 height=100><g id=g></g></svg>");
        let (s, g) = (by_id(&doc, "s"), by_id(&doc, "g"));
        assert!(doc.nodes[doc.nodes[s].layout_parent.get().unwrap()].is_anonymous());
        assert_eq!(drawn(&doc, s), None);
        {
            let mut m = doc.mutate();
            let rect = m.create_element(svg_name("rect"), Vec::new());
            m.set_attribute(rect, attr("width"), "50");
            m.set_attribute(rect, attr("height"), "40");
            m.append_children(g, &[rect]);
        }
        doc.resolve(0.0);
        assert_eq!(drawn(&doc, s), Some((50.0, 40.0)));
        let built = snapshot(&doc, s);
        assert_eq!(anonymous_damage(&doc), 0);
        doc.resolve(0.0);
        assert_eq!(
            snapshot(&doc, s),
            built,
            "an unchanged frame builds the <svg> again"
        );
    }

    #[test]
    fn a_path_changed_below_an_anonymous_block_further_up_is_built() {
        let mut doc = load(
            "<div><span><div style=\"position: absolute\"><svg id=s width=100 height=100>\
            <path id=p d=\"M0 0H10V10H0Z\" /></svg></div></span><div>block</div></div>",
        );
        let (s, p) = (by_id(&doc, "s"), by_id(&doc, "p"));
        assert!(!doc.nodes[doc.nodes[s].layout_parent.get().unwrap()].is_anonymous());
        assert_eq!(drawn(&doc, s), Some((10.0, 10.0)));
        doc.mutate().set_attribute(p, attr("d"), "M0 0H50V40H0Z");
        doc.resolve(0.0);
        assert_eq!(drawn(&doc, s), Some((50.0, 40.0)));
        let built = snapshot(&doc, s);
        assert_eq!(anonymous_damage(&doc), 0);
        doc.resolve(0.0);
        assert_eq!(
            snapshot(&doc, s),
            built,
            "an unchanged frame builds the <svg> again"
        );
    }

    #[test]
    fn a_change_in_a_foreign_object_of_an_inner_svg_leaves_its_lines() {
        let mut doc = load(
            "<svg width=100 height=100><svg><foreignObject id=f width=90 height=90>\
             <b id=b></b>one<div>two</div>three</foreignObject></svg></svg>",
        );
        let (f, b) = (by_id(&doc, "f"), by_id(&doc, "b"));
        let lines = |doc: &BaseDocument| -> Vec<usize> {
            (doc.nodes[f].layout_children.borrow().iter().flatten())
                .map(|&id| {
                    let element = doc.nodes[id].element_data().unwrap();
                    let text = element.inline_layout_data.as_ref().unwrap();
                    text.layout.lines().count()
                })
                .collect()
        };
        assert_eq!(lines(&doc), [1, 1, 1]);
        doc.mutate().set_attribute(b, attr("title"), "x");
        doc.resolve(0.0);
        assert_eq!(lines(&doc), [1, 1, 1]);
    }

    #[test]
    fn a_foreign_object_without_a_size_lays_out_nothing_visible() {
        let doc = load(
            "<svg width=100 height=100><foreignObject id=f><p id=p>x</p></foreignObject></svg>",
        );
        let size = doc.nodes[by_id(&doc, "f")].final_layout().size;
        assert_eq!((size.width, size.height), (0.0, 0.0));
        assert!(doc.nodes[by_id(&doc, "p")].final_layout().size.height > 0.0);
    }
}
