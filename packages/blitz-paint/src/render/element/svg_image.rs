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
pub fn svg_picture(svg: &blitz_dom::node::SvgImageData, width: f32, height: f32) -> acde_scene::Scene {
    let mut scene = acde_scene::Scene::new();
    let viewport = svg_viewport_affine(svg, width, height);
    match svg.simple.as_deref() {
        Some(simple) => draw_simple_svg(&mut scene, simple, viewport),
        None => draw_svg_tree(&mut scene, &svg.tree, Affine::IDENTITY, viewport),
    }
    scene
}

/// acrender: an SVG image (a background or mask layer) under `transform`: its simple drawing commands when it has them
/// (images load simple SVGs without a usvg tree, see blitz-dom's parse_svg_image), else its usvg tree
#[cfg(feature = "svg")]
pub(crate) fn draw_svg_image(scene: &mut impl PaintScene, svg: &blitz_dom::node::SvgImageData, transform: Affine) {
    match svg.simple.as_deref() {
        Some(simple) => draw_simple_svg(scene, simple, transform),
        None => crate::svg::SvgPainter::draw(scene, &svg.tree, transform),
    }
}

/// acrender: paint a simple inline SVG (see blitz-dom's simple_svg.rs)
#[cfg(feature = "svg")]
pub(in crate::render) fn draw_simple_svg(
    scene: &mut impl PaintScene,
    svg: &blitz_dom::node::SimpleSvg,
    transform: Affine,
) {
    use blitz_dom::node::SimpleOp;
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
