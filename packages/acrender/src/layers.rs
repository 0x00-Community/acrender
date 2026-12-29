//! acrender: pushing and popping layers. Upstream's `LayerManager` stopped pushing layers past 1024
//! per painter (silently dropping those clips, and counted differently by a fragment's recording and
//! a whole-page one) and kept accounting nothing read.
use crate::filters::Reach;
use acde_scene::corner::LayerShape;
use acde_scene::{ColorMatrix, Filter, FilterEffect, PaintScene, RenderCommand, Scene};
use kurbo::{Affine, BezPath, Rect, Shape};
use peniko::{BlendMode, Fill, Mix};
use std::sync::Arc;

/// Pushes a clip layer, or a compositing layer when there is opacity or a filter.
pub(crate) fn push_layer(
    scene: &mut impl PaintScene,
    shape: &impl Shape,
    opacity: f32,
    transform: Affine,
    filter: Option<Arc<Filter>>,
    backdrop_filter: Option<Arc<Filter>>,
) {
    if opacity == 1.0 && filter.is_none() && backdrop_filter.is_none() {
        scene.push_clip_layer(Fill::NonZero, transform, shape);
    } else {
        scene.push_layer(
            Fill::NonZero,
            Mix::Normal,
            opacity,
            transform,
            shape,
            filter,
            backdrop_filter,
        );
    }
}

/// Paints `paint` inside a layer of `shape` (see `push_layer`), or without one when there is no
/// shape. Callers build the shape only when the layer is needed.
pub(crate) fn maybe_with_layer<S: PaintScene>(
    scene: &mut S,
    shape: Option<&impl Shape>,
    opacity: f32,
    transform: Affine,
    filter: Option<Arc<Filter>>,
    backdrop_filter: Option<Arc<Filter>>,
    paint: impl FnOnce(&mut S),
) {
    let Some(shape) = shape else {
        paint(scene);
        return;
    };
    push_layer(scene, shape, opacity, transform, filter, backdrop_filter);
    paint(scene);
    scene.pop_layer();
}

/// acrender: paints `paint` clipped to a path by a `clip-path`, filled by its rule, or as it is when
/// there is none
pub(crate) fn maybe_clipped<S: PaintScene>(
    scene: &mut S,
    clip: Option<&(Fill, BezPath)>,
    transform: Affine,
    paint: impl FnOnce(&mut S),
) {
    if let Some((rule, path)) = clip {
        push_backdrop_root(scene, *rule, transform, path);
    }
    paint(scene);
    if clip.is_some() {
        scene.pop_layer();
    }
}

/// acrender: opens the layer of [`maybe_clipped`], if there is one
pub(crate) fn push_clip(scene: &mut impl PaintScene, clip: Option<&(Fill, BezPath)>) {
    if let Some((rule, path)) = clip {
        push_backdrop_root(scene, *rule, Affine::IDENTITY, path);
    }
}

/// acrender: the luminance of a colour as its alpha, over an opaque black so that it is multiplied by
/// the colour's own (CSS Masking 1 §7.10.1)
const LUMINANCE: ColorMatrix = ColorMatrix([
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.2125, 0.7154, 0.0721, 0.0, 0.0,
]);

/// acrender: opens a layer of `area` (canvas) that turns what is painted in it into a mask of its
/// luminance; that is within `region`, which `at` maps to the canvas
pub(crate) fn push_luminance(
    scene: &mut impl PaintScene,
    area: &kurbo::Rect,
    (at, region): (Affine, &impl Shape),
) {
    let filter: Filter = [FilterEffect::from(LUMINANCE)].into_iter().collect();
    let (rule, plain, here) = (Fill::NonZero, BlendMode::default(), Affine::IDENTITY);
    scene.push_layer(rule, plain, 1.0, here, area, Some(Arc::new(filter)), None);
    scene.fill(rule, at, crate::color::Color::BLACK, None, region);
}

/// acrender: like `maybe_with_layer`, for a layer that blends
pub(crate) fn maybe_with_blended_layer<S: PaintScene>(
    scene: &mut S,
    clip: Option<&impl Shape>,
    (blend, opacity): (BlendMode, f32),
    transform: Affine,
    filter: Option<Arc<Filter>>,
    paint: impl FnOnce(&mut S),
) {
    let Some(clip) = clip.filter(|_| blend != BlendMode::default()) else {
        return maybe_with_layer(scene, clip, opacity, transform, filter, None, paint);
    };
    let rule = Fill::NonZero;
    scene.push_layer(rule, blend, opacity, transform, clip, filter, None);
    paint(scene);
    scene.pop_layer();
}

/// acrender: a layer that does no more than keep the backdrop filters in it to what is in it (Filter
/// Effects 2, "Backdrop Root")
pub(crate) fn push_backdrop_root(
    scene: &mut impl PaintScene,
    rule: Fill,
    transform: Affine,
    clip: &impl Shape,
) {
    let plain = BlendMode::default();
    let shape = LayerShape::root();
    scene.push_shaped_layer(rule, plain, 1.0, transform, clip, None, None, shape);
}

/// acrender: a layer with nothing in it, over whose shape `path` what is behind is filtered
pub(crate) fn draw_backdrop(
    scene: &mut impl PaintScene,
    at: Affine,
    path: &kurbo::BezPath,
    filter: Arc<Filter>,
    shape: LayerShape,
) {
    let (rule, plain) = (Fill::NonZero, BlendMode::default());
    scene.push_shaped_layer(rule, plain, 1.0, at, path, None, Some(filter), shape);
    scene.pop_layer();
}

/// acrender: how many layers are open after `commands`
pub(crate) fn open_after(commands: &[RenderCommand]) -> u16 {
    let open = commands.iter().fold(0usize, |open, command| match command {
        RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) => open + 1,
        RenderCommand::PopLayer => open.saturating_sub(1),
        _ => open,
    });
    u16::try_from(open).unwrap_or(u16::MAX)
}

/// acrender: what the `<clipPath>`, `<mask>`s and `<filter>` a box refers to do with its picture, the
/// transform from their coordinates (unzoomed CSS px from its border box) to the canvas, what its
/// picture covers of the canvas at most, and what pays for it
#[cfg(feature = "svg")]
pub(crate) type SvgEffects = (
    Box<acdom::svg::Effects>,
    Affine,
    kurbo::Rect,
    crate::tiles::Allowance,
);
#[cfg(not(feature = "svg"))]
pub(crate) enum SvgEffects {}

/// acrender: what a `backdrop-filter` with a `<filter>` in it does with what is behind a box, the
/// transform from its coordinates (unzoomed CSS px from the border box) to the canvas, and what pays
/// for it
#[cfg(feature = "svg")]
pub(crate) type SvgBackdrop = (acdom::svg::Filter, Affine, crate::tiles::Allowance);
#[cfg(not(feature = "svg"))]
pub(crate) enum SvgBackdrop {}

/// acrender: [`SvgEffects`] in the order they come from the outside in, with what CSS does among them
#[derive(Default)]
pub(crate) struct Ordered {
    pub(crate) clips: Option<SvgEffects>,
    /// see [`draw_mask`]
    pub(crate) masks: Option<SvgEffects>,
    /// before the opacity
    pub(crate) filter: Option<SvgEffects>,
}

#[cfg_attr(not(feature = "svg"), allow(clippy::missing_const_for_fn))]
pub(crate) fn ordered(effects: Option<SvgEffects>) -> Ordered {
    #[cfg(feature = "svg")]
    {
        let Some((mut effects, at, area, again)) = effects else {
            return Ordered::default();
        };
        let plain = || acdom::svg::Effects {
            filter: None,
            backdrop: None,
            clips: Vec::new(),
            masks: Vec::new(),
            opacity: 1.0,
            blend: BlendMode::default(),
            isolate: false,
        };
        let of = |effects, area| (Box::new(effects), at, area, again.clone());
        let filter = effects.filter.take();
        let filtered = filter.as_ref().map_or(area, |filter| {
            area.union(at.transform_rect_bbox(filter.region))
        });
        let masks = std::mem::take(&mut effects.masks);
        Ordered {
            clips: (!effects.clips.is_empty()).then(|| of(*effects, filtered)),
            masks: (!masks.is_empty())
                .then(|| of(acdom::svg::Effects { masks, ..plain() }, filtered)),
            filter: filter.map(|filter| {
                let filter = Some(filter);
                of(acdom::svg::Effects { filter, ..plain() }, area)
            }),
        }
    }
    #[cfg(not(feature = "svg"))]
    Ordered {
        filter: effects,
        ..Ordered::default()
    }
}

/// acrender: paints the `<mask>` that is the `layer` of a mask of a box, if `masks` have one there, as a
/// picture whose alpha is the mask; whether there is one
pub(crate) fn draw_mask(scene: &mut Scene, masks: Option<&SvgEffects>, layer: usize) -> bool {
    let Some(masks) = masks else { return false };
    #[cfg(feature = "svg")]
    {
        let (effects, at, area, again) = masks;
        let mask = effects.masks.iter().find(|mask| mask.layer == layer);
        if let Some(mask) = mask {
            crate::svg_tree::draw_mask(scene, mask, *at, *area, again);
        }
        mask.is_some()
    }
    #[cfg(not(feature = "svg"))]
    {
        let _ = (scene, layer);
        match *masks {}
    }
}

/// acrender: whether what is painted under `effects` is a picture of its own, for their filter
#[cfg_attr(not(feature = "svg"), allow(clippy::missing_const_for_fn))]
pub(crate) fn are_recorded(effects: &SvgEffects) -> bool {
    #[cfg(feature = "svg")]
    return effects.0.filter.is_some();
    #[cfg(not(feature = "svg"))]
    match *effects {}
}

/// acrender: how far their filter can take what is painted under `effects`
#[cfg_attr(not(feature = "svg"), allow(clippy::missing_const_for_fn))]
pub(crate) fn reach_of(effects: &SvgEffects) -> Reach {
    #[cfg(feature = "svg")]
    return effects
        .0
        .filter
        .as_ref()
        .map_or(Reach::default(), |filter| {
            // no farther than from one side of its region to the other
            let (w, h) = (filter.region.width(), filter.region.height());
            Reach::of(kurbo::Rect::new(-w, -h, w, h), effects.1)
        });
    #[cfg(not(feature = "svg"))]
    match *effects {}
}

/// acrender: `ink`, in the space that `at` maps to the canvas, with where the filter of `effects` can
/// put it
#[cfg_attr(not(feature = "svg"), allow(clippy::missing_const_for_fn))]
pub(crate) fn area_with(effects: &SvgEffects, at: Affine, ink: kurbo::Rect) -> kurbo::Rect {
    #[cfg(feature = "svg")]
    return effects.0.filter.as_ref().map_or(ink, |filter| {
        let shown = (at.inverse() * effects.1).transform_rect_bbox(filter.region);
        if shown.is_finite() {
            ink.union(shown)
        } else {
            ink
        }
    });
    #[cfg(not(feature = "svg"))]
    match *effects {}
}

/// acrender: paints `paint` under `effects`, if any
pub(crate) fn maybe_with_svg_effects(
    scene: &mut acde_scene::Scene,
    effects: Option<&SvgEffects>,
    paint: impl FnOnce(&mut acde_scene::Scene),
) {
    match effects {
        None => paint(scene),
        #[cfg(feature = "svg")]
        Some((effects, at, area, again)) => {
            crate::svg_tree::with_effects(scene, effects, *at, *area, again, paint);
        }
        #[cfg(not(feature = "svg"))]
        Some(none) => match *none {},
    }
}

/// acrender: `ink`, all that a layer has in it, with room for the pixels its edges are in: the
/// layer's own edges are smoothed as well, and would thin what is smoothed there once more, where
/// the box is turned or is not on whole pixels. (A fragment does not know where it will be.)
pub(crate) fn past_edges(ink: Rect) -> Rect {
    ink.inflate(2.0, 2.0)
}
