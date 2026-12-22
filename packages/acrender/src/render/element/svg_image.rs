use crate::render::*;

#[cfg(feature = "svg")]
/// acrender: draws a usvg tree with `inner` (relative to the element) and the element's `transform`
/// applied on top. svg.rs (like anyrender_svg before it) outsets group-opacity clips by 2px after transforming to the
/// canvas,
/// so rendering with the full transform made that margin depend on where the element was drawn
/// (a cached paint fragment is recorded in local space and placed later): render relative to the
/// element and append, so it is the same either way.
pub(in crate::render) fn draw_svg_tree(
    scene: &mut impl PaintScene,
    tree: &usvg::Tree,
    transform: Affine,
    inner: Affine,
) {
    let mut local = acde_scene::Scene::new();
    crate::svg::SvgPainter::draw(&mut local, tree, inner);
    scene.append_scene(local, transform);
}

/// acrender: an SVG image drawn into its own scene at `width` x `height`, its viewport fitted as for an `<img>` of that
/// size (a canvas's drawImage of an SVG `<img>`)
#[cfg(feature = "svg")]
pub fn svg_picture(svg: &acdom::node::SvgImageData, width: f32, height: f32) -> acde_scene::Scene {
    let mut scene = acde_scene::Scene::new();
    let shown = ShownSvg {
        size: (width, height),
        px: (width, height),
        dark: false,
        fitted: false,
    };
    draw_svg_image(&mut scene, svg, shown, Affine::IDENTITY);
    scene
}

/// acrender: how an SVG image is shown
#[cfg(feature = "svg")]
#[derive(Clone, Copy)]
pub(crate) struct ShownSvg {
    /// how large
    pub(crate) size: (f32, f32),
    /// how large that is in CSS px, before any rounding
    pub(crate) px: (f32, f32),
    /// what shows it has a dark color scheme
    pub(crate) dark: bool,
    /// see [`acdom::svg::Look::fitted`]
    pub(crate) fitted: bool,
}

/// acrender: the document of an SVG image, and whether it paints past its viewport
#[cfg(feature = "svg")]
fn paint_svg_document(doc: &BaseDocument) -> (Scene, bool) {
    let mut scene = Scene::new();
    let (width, height) = doc.viewport().window_size;
    DocumentPainter::new(doc, 1.0, width, height, 0.0, 0.0).paint_scene(&mut scene);
    // its root clips what is in it
    let fits = doc.try_root_element().is_none_or(|root| {
        let size = root.final_layout().size;
        // a hair past it is rounding
        let room = Rect::new(0.0, 0.0, size.width.into(), size.height.into()).inflate(1e-3, 1e-3);
        root.final_layout().location == taffy::Point::ZERO
            && root.transform().is_none()
            && (root.style()).is_none_or(|style| style.groups.filter().0.is_empty())
            && room.contains_rect(*root.ink_overflow())
    });
    (scene, !fits)
}

/// acrender: an SVG image from the origin of `transform`: from its document when it has one, its simple drawing
/// commands when it has them (images load simple SVGs without a usvg tree, see blitz-dom's parse_svg_image), else its
/// usvg tree
#[cfg(feature = "svg")]
pub(crate) fn draw_svg_image(
    scene: &mut impl PaintScene,
    svg: &acdom::node::SvgImageData,
    shown: ShownSvg,
    transform: Affine,
) {
    let (width, height) = shown.size;
    if let Some(document) = &svg.document {
        let look = acdom::svg::Look {
            size: shown.px,
            dark: shown.dark,
            fitted: shown.fitted,
        };
        let Some(painted) = document.painted(look, paint_svg_document) else {
            return;
        };
        let own = painted.size;
        let (x, y) = (f64::from(width) / own.width, f64::from(height) / own.height);
        let at = transform * Affine::scale_non_uniform(x, y);
        if painted.spills {
            scene.push_clip_layer(Fill::NonZero, at, &own.to_rect());
        }
        scene.append_scene(painted.scene.clone(), at);
        if painted.spills {
            scene.pop_layer();
        }
        return;
    }
    let transform = transform * svg_viewport_affine(svg, width, height);
    match svg.simple.as_deref() {
        Some(simple) => draw_simple_svg(scene, simple, transform),
        None => crate::svg::SvgPainter::draw(scene, &svg.tree, transform),
    }
}

/// acrender: paint a simple inline SVG (see blitz-dom's simple_svg.rs)
#[cfg(feature = "svg")]
pub(in crate::render) fn draw_simple_svg(
    scene: &mut impl PaintScene,
    svg: &acdom::node::SimpleSvg,
    transform: Affine,
) {
    use acdom::node::SimpleOp;
    let color = |c: &[f32; 4]| peniko::Color::new(*c);
    for op in &svg.ops {
        match op {
            SimpleOp::Fill {
                path,
                transform: t,
                color: c,
                even_odd,
            } => {
                let rule = if *even_odd {
                    Fill::EvenOdd
                } else {
                    Fill::NonZero
                };
                scene.fill(rule, transform * *t, color(c), None, path);
            }
            SimpleOp::Stroke {
                path,
                transform: t,
                stroke,
                color: c,
            } => {
                scene.stroke(stroke, transform * *t, color(c), None, path);
            }
            SimpleOp::Tree { tree, transform: t } => draw_svg_tree(scene, tree, transform, *t),
            // acrender: clipped to what the group draws (a ±1e6 clip left whole icons unpainted)
            SimpleOp::PushOpacity { alpha, bounds } => {
                scene.push_layer(
                    Fill::NonZero,
                    peniko::Mix::Normal,
                    *alpha,
                    transform,
                    bounds,
                    None,
                    None,
                );
            }
            SimpleOp::Pop => scene.pop_layer(),
        }
    }
}

/// acrender: how many elements and commands one paint may take for copies of `<foreignObject>`s: a copy
/// may hold an `<svg>` with copies of its own, so a few lines can ask for billions
#[cfg(feature = "svg")]
const MOST_COPIED: usize = 1 << 20;

/// acrender: how many nodes there are in and below `node`, up to `most`
#[cfg(feature = "svg")]
fn count(dom: &BaseDocument, node: NodeId, most: usize) -> usize {
    let mut open = vec![node];
    let mut count = 0;
    while let Some(node) = open.pop().and_then(|id| dom.get_node(id)) {
        count += 1;
        if count >= most {
            break;
        }
        open.extend(&node.children);
    }
    count
}

/// acrender: the `<foreignObject>`s of the `<svg>` that `cx` paints
#[cfg(feature = "svg")]
pub(in crate::render) struct SvgBoxes<'c, 'dom, 'a> {
    pub(in crate::render) cx: &'c ElementCx<'dom, 'a>,
    pub(in crate::render) clip_rect: Rect,
}

#[cfg(feature = "svg")]
impl crate::svg_tree::Boxes for SvgBoxes<'_, '_, '_> {
    fn ink(&self, node: NodeId) -> Rect {
        let painter = self.cx.context;
        let Some(node) = painter.dom.get_node(node) else {
            return Rect::ZERO;
        };
        // a fragment being recorded depends on what it bounds its layers by
        if let Some(builder) = painter.recording.borrow_mut().last_mut() {
            builder.inks.push(crate::cache::InkDep::of_box(node));
        }
        Affine::scale(1.0 / painter.scale).transform_rect_bbox(*node.ink_overflow())
    }

    /// Where the document laid it out, the box is a boundary as any other: a fragment being recorded
    /// refers to its fragment. A copy is painted whole, since a fragment is only right where it was
    /// recorded, and what it depends on is not noted: what holds it is recorded every time
    fn paint(&self, scene: &mut Scene, id: NodeId, foreign: &acdom::svg::Foreign, at: Affine) {
        let painter = self.cx.context;
        if foreign.placed {
            painter.render_node(scene, id, self.cx.transform, self.clip_rect, Phase::All);
            return;
        }
        let Some(node) = painter.dom.get_node(id) else {
            return;
        };
        let own = node.transform().as_deref().copied().unwrap_or_default();
        if own.determinant() == 0.0 {
            return;
        }
        let spent = painter.copied.get();
        let left = MOST_COPIED.saturating_sub(spent);
        let cost = count(painter.dom, id, left.max(1));
        if cost >= left {
            if left > 0 {
                log::warn!(
                    "an SVG shows too many copies of a <foreignObject>: the rest is left out"
                );
                painter.copied.set(MOST_COPIED);
            }
            return;
        }
        painter.copied.set(spent + cost);
        let before = scene.commands.len();
        let to_canvas = at * foreign.transform * Affine::scale(1.0 / painter.scale);
        let recording = std::mem::take(&mut *painter.recording.borrow_mut());
        painter.paint_element(scene, id, to_canvas * own.inverse());
        *painter.recording.borrow_mut() = recording;
        let painted = scene.commands.len() - before;
        painter
            .copied
            .set(painter.copied.get().saturating_add(painted));
        if let Some(builder) = painter.recording.borrow_mut().last_mut() {
            builder.volatile = true;
        }
    }
}
