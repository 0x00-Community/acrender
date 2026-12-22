use markup5ever::{local_name, ns};

use crate::Node;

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
        self.svg_native && node.is_svg_foreign_object()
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
    use crate::node::{ImageData, NativeSvg, SpecialElementData, SvgImageData};
    use crate::{BaseDocument, Node, dom_node_id, layout::resolve_calc_value, taffy_node_id};

    pub(crate) fn construct_inline_svg(
        doc: &mut BaseDocument,
        svg: NodeId,
        out: &mut LayoutChildren,
    ) {
        if doc.svg_native {
            return construct_native(doc, svg, out);
        }
        let fonts = doc.has_descendant(svg, "text").then(|| doc.svg_fonts());
        let cache = doc.svg_cache.clone();
        let parse = |s: &[u8]| crate::util::parse_svg_with(s, fonts.clone(), &cache);
        let node = doc.get_node(svg).unwrap();
        let simple = doc
            .svg_from_dom
            .then(|| SvgImageData::simple_dom(node, node.svg_viewport(), parse))
            .flatten();
        let parsed = match simple {
            Some(simple) => {
                if std::env::var_os("ACRENDER_SVG_PATH").is_some() {
                    eprintln!("acrender svg path: dom");
                }
                Ok(simple)
            }
            None => {
                let source = node.svg_source();
                let source = doc.svg_with_sprites(svg, source);
                // acrender: made for the box it was last laid out in; layout fits it again when the box changes
                let content = crate::node::content_size(doc.get_node(svg).unwrap().final_layout());
                crate::util::parse_svg_image(source.as_bytes(), fonts.clone(), &cache)
                    .map(|data| data.for_inline(&source, fonts, &cache, Some(content)))
            }
        };
        settle_damage(doc, svg);
        match parsed {
            Ok(data) => {
                let foreign = data.foreign_objects.iter().map(|object| object.node);
                out.children.extend(
                    foreign
                        .filter(|id| doc.nodes.get(*id).is_some_and(Node::is_svg_foreign_object)),
                );
                let element = doc.get_node_mut(svg).unwrap().element_data_mut().unwrap();
                element.special_data = SpecialElementData::Image(Box::new(ImageData::Svg(data)));
                element.repaint();
            }
            Err(err) => {
                #[cfg(feature = "tracing")]
                tracing::warn!(
                    node_id = ?svg,
                    html = doc.get_node(svg).unwrap().svg_source(),
                    error = ?err,
                    "SVG parse failed",
                );
                #[cfg(not(feature = "tracing"))]
                let _ = err;
            }
        }
    }

    /// acrender: an inline `<svg>` drawn by [`crate::svg`], built for the box it was last laid out in; layout builds
    /// it again when the box changes
    fn construct_native(doc: &mut BaseDocument, svg: NodeId, out: &mut LayoutChildren) {
        // not those of the tree: there may be none for want of a content box yet
        out.children.extend(crate::svg::laid_out_by(doc, svg));
        let content = crate::node::content_size(doc.nodes[svg].final_layout());
        let native = NativeSvg::build(doc, svg, content);
        settle_damage(doc, svg);
        let element = doc.nodes[svg].element_data_mut().unwrap();
        let data = SvgImageData::native(element, native);
        element.special_data = SpecialElementData::Image(Box::new(ImageData::Svg(data)));
        element.repaint();
    }

    fn settle_damage(doc: &mut BaseDocument, id: NodeId) {
        doc.nodes[id].remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
        for i in 0..doc.nodes[id].children.len() {
            let child = doc.nodes[id].children[i];
            if !doc.nodes[child].is_svg_foreign_object() {
                settle_damage(doc, child);
            }
        }
    }

    fn affine(t: usvg::Transform) -> Affine {
        Affine::new([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f64::from))
    }

    impl LayoutPassState<'_> {
        /// acrender: an inline `<svg>` whose tree depends on its viewport is made again for the content box it was
        /// just given (see SvgFit), before its foreignObjects are placed from that tree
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
            if data.fit.is_none() && data.native.is_none() {
                return;
            }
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
            let fitted = match &data.native {
                Some(native) if native.is_for(content) => return,
                Some(_) => {
                    let mut fitted = data.clone();
                    let native = NativeSvg::build(self, dom_node_id(svg), content);
                    fitted.native = Some(std::sync::Arc::new(native));
                    fitted
                }
                None => match data.fitted(Some(content)) {
                    Some(fitted) => fitted,
                    None => return,
                },
            };
            let element = self.nodes[dom_node_id(svg)].element_data_mut().unwrap();
            element.special_data = SpecialElementData::Image(Box::new(ImageData::Svg(fitted)));
            element.repaint();
        }

        pub(crate) fn layout_foreign_objects(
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
            let none = match &data.native {
                Some(_) => (node.layout_children.borrow().as_ref()).is_none_or(|c| c.is_empty()),
                None => data.foreign_objects.is_empty(),
            };
            if none {
                return;
            }
            let style = self.layout_style_of(node);
            let edge = style
                .padding()
                .resolve_or_zero(parent_width, resolve_calc_value)
                + style
                    .border()
                    .resolve_or_zero(parent_width, resolve_calc_value);
            let (width, height) = (
                size.width - edge.horizontal_axis_sum(),
                size.height - edge.vertical_axis_sum(),
            );
            let content = Affine::translate((f64::from(edge.left), f64::from(edge.top)));
            // (the box, its size, from it to this one)
            let objects: Vec<(NodeId, (f32, f32), Affine)> = match &data.native {
                Some(native) => {
                    let placed = native.tree.foreign.iter();
                    let placed = placed.map(|p| (p.node, p.size, content * p.transform));
                    let mut objects: Vec<_> = placed.collect();
                    let known: std::collections::HashSet<_> = objects.iter().map(|o| o.0).collect();
                    let boxes = node.layout_children.borrow();
                    let others = boxes.iter().flatten().filter(|id| !known.contains(id));
                    // shown nowhere: nothing in it is there to be hit
                    objects.extend(others.map(|&id| (id, (0.0, 0.0), Affine::scale(0.0))));
                    objects
                }
                None => {
                    let content = content * affine(data.inline_viewport_transform(width, height));
                    let objects = data.foreign_objects.iter();
                    let objects = objects.map(|o| (o.node, o.size, content * affine(o.transform)));
                    objects.collect()
                }
            };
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
pub(crate) use inline::construct_inline_svg;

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

    fn drawn(doc: &BaseDocument, svg: NodeId) -> Option<(f64, f64)> {
        use crate::node::{ImageData, SimpleOp};
        use kurbo::Shape as _;
        let Some(ImageData::Svg(data)) = doc.nodes[svg].element_data().and_then(|e| e.image_data())
        else {
            return None;
        };
        let bounds = match &data.simple {
            Some(simple) => simple
                .ops
                .iter()
                .filter_map(|op| match op {
                    SimpleOp::Fill { path, .. } | SimpleOp::Stroke { path, .. } => {
                        Some(path.bounding_box())
                    }
                    _ => None,
                })
                .reduce(|a, b| a.union(b))?,
            None => {
                let r = data.tree.root().abs_bounding_box()?;
                kurbo::Rect::new(
                    r.left().into(),
                    r.top().into(),
                    r.right().into(),
                    r.bottom().into(),
                )
            }
        };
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

    fn snapshot(doc: &BaseDocument, svg: NodeId) -> Option<*const usvg::Tree> {
        use crate::node::ImageData;
        match doc.nodes[svg].element_data().and_then(|e| e.image_data()) {
            Some(ImageData::Svg(data)) => Some(std::sync::Arc::as_ptr(&data.tree)),
            _ => None,
        }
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
        assert!(built.is_some());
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
        assert!(built.is_some());
        assert_eq!(anonymous_damage(&doc), 0);
        doc.resolve(0.0);
        assert_eq!(
            snapshot(&doc, s),
            built,
            "an unchanged frame builds the <svg> again"
        );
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
