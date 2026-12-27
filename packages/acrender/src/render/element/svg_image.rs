use crate::render::*;
#[cfg(feature = "svg")]
use crate::tiles::{Allowance, weight, weight_of};
#[cfg(feature = "svg")]
use acde_scene::{RenderCommand, peniko::BlendMode};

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
    let again = crate::tiles::Allowance::new();
    draw_svg_image(&mut scene, svg, shown, Affine::IDENTITY, &again);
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

/// acrender: whether something in `scene` blends with what `scene` is painted over: a layer with a blend mode that is in
/// no layer of its own (one that only clips is none, nor is one that changes nothing, which a renderer may leave out)
#[cfg(feature = "svg")]
fn blends_with_what_is_behind(scene: &Scene) -> bool {
    let mut open = Vec::new();
    let mut apart = 0;
    for command in &scene.commands {
        let own = match command {
            RenderCommand::PushLayer(layer) => {
                let blends = layer.blend != BlendMode::default();
                if blends && apart == 0 {
                    return true;
                }
                blends || layer.alpha < 1.0 || layer.filter.is_some()
            }
            RenderCommand::PushClipLayer(_) => false,
            RenderCommand::PopLayer => {
                apart -= usize::from(open.pop().unwrap_or(false));
                continue;
            }
            _ => continue,
        };
        apart += usize::from(own);
        open.push(own);
    }
    false
}

/// acrender: the document of an SVG image, whether it paints past its viewport, and what it takes to paint that again.
/// What it paints more than once is paid from `again`, as in what shows it
#[cfg(feature = "svg")]
fn paint_svg_document(doc: &BaseDocument, again: &Allowance) -> (Scene, bool, u64) {
    let mut scene = Scene::new();
    let (width, height) = doc.viewport().window_size;
    let mut painter = DocumentPainter::new(doc, 1.0, width, height, 0.0, 0.0);
    // (it was not laid out with more than there is)
    let laid_out = doc.svg_work();
    again.settle(laid_out as u64);
    painter.again = again.clone();
    painter.paint_scene(&mut scene);
    again.settle(doc.svg_work().saturating_sub(laid_out) as u64);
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
    // an image is a picture of its own: what is in it blends with the rest of it, not with the page (Compositing 1 §2.1)
    if blends_with_what_is_behind(&scene) {
        let picture = std::mem::take(&mut scene);
        // past its edges, which are to be smoothed once
        let area = Rect::new(0.0, 0.0, width.into(), height.into()).inflate(1.0, 1.0);
        layers::push_layer(
            &mut scene,
            &area,
            ALMOST_OPAQUE,
            Affine::IDENTITY,
            None,
            None,
        );
        scene.append_scene(picture, Affine::IDENTITY);
        scene.pop_layer();
    }
    let work = weight(&scene);
    (scene, !fits, work)
}

/// acrender: an SVG image from the origin of `transform`, paid from `again` but for the first time: each use of one is
/// all of its commands anew, and an image may be in another many times over
#[cfg(feature = "svg")]
pub(crate) fn draw_svg_image(
    scene: &mut impl PaintScene,
    svg: &acdom::node::SvgImageData,
    shown: ShownSvg,
    transform: Affine,
    again: &Allowance,
) {
    let look = acdom::svg::Look {
        size: shown.px,
        dark: shown.dark,
        fitted: shown.fitted,
    };
    let Some(document) = svg.as_document() else {
        return;
    };
    if again.is_over_for(document) {
        return;
    }
    let room = usize::try_from(again.left()).unwrap_or(usize::MAX);
    let painted = document.painted(look, room, |document| paint_svg_document(document, again));
    let Some(painted) = painted else {
        return;
    };
    if !again.show(document, painted.work) {
        return;
    }
    let (width, height) = shown.size;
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
}

/// acrender: what painting a node costs at least, as the work of an [`Allowance`]
#[cfg(feature = "svg")]
const WORK_OF_NODE: u64 = 4;

/// acrender: how many nodes there are in and below `node`, up to `most`
#[cfg(feature = "svg")]
fn count(dom: &BaseDocument, node: NodeId, most: u64) -> u64 {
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
        Affine::scale(1.0 / painter.scale).transform_rect_bbox(node.seen_ink())
    }

    fn mask(
        &self,
        scene: &mut Scene,
        mask: &acdom::svg::PictureMask,
        layer: usize,
        at: Affine,
        area: Rect,
    ) {
        let painter = self.cx.context;
        let cx = (painter.dom.get_node(mask.node))
            .and_then(|node| painter.element_cx(node, Layout::new(), at));
        if let Some(mut cx) = cx {
            cx.draw_svg_mask_picture(scene, (mask, layer), at, area);
        }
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
        // a copy may hold an `<svg>` with copies of its own
        let most = painter.again.left() / WORK_OF_NODE + 1;
        if !(painter.again).pay(count(painter.dom, id, most) * WORK_OF_NODE) {
            return;
        }
        let before = scene.commands.len();
        let to_canvas = at * foreign.transform * Affine::scale(1.0 / painter.scale);
        let recording = std::mem::take(&mut *painter.recording.borrow_mut());
        painter.paint_element(scene, id, to_canvas * own.inverse());
        *painter.recording.borrow_mut() = recording;
        painter.again.settle(weight_of(&scene.commands[before..]));
        if let Some(builder) = painter.recording.borrow_mut().last_mut() {
            builder.volatile = true;
        }
    }
}
