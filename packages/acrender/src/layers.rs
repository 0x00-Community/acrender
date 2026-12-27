//! acrender: pushing and popping layers. Upstream's `LayerManager` stopped pushing layers past 1024
//! per painter (silently dropping those clips, and counted differently by a fragment's recording and
//! a whole-page one) and kept accounting nothing read.
use acde_scene::corner::LayerShape;
use acde_scene::{Filter, PaintScene};
use kurbo::{Affine, BezPath, Shape};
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

/// acrender: paints `paint` clipped to a path, filled by its rule, or as it is when there is none
pub(crate) fn maybe_clipped<S: PaintScene>(
    scene: &mut S,
    clip: Option<&(Fill, BezPath)>,
    transform: Affine,
    paint: impl FnOnce(&mut S),
) {
    if let Some((rule, path)) = clip {
        scene.push_clip_layer(*rule, transform, path);
    }
    paint(scene);
    if clip.is_some() {
        scene.pop_layer();
    }
}

/// acrender: like `maybe_with_layer`, but a layer with a backdrop filter also carries the element's
/// shape (corners, system glass), so the area handed to the compositor has the element's corners and glass
#[allow(
    clippy::too_many_arguments,
    reason = "maybe_with_layer's arguments and the corner shape"
)]
pub(crate) fn maybe_with_shaped_layer<S: PaintScene>(
    scene: &mut S,
    clip: Option<&impl Shape>,
    (blend, opacity): (BlendMode, f32),
    transform: Affine,
    filter: Option<Arc<Filter>>,
    backdrop_filter: Option<Arc<Filter>>,
    layer_shape: Option<LayerShape>,
    paint: impl FnOnce(&mut S),
) {
    let (Some(clip), Some(layer_shape)) = (clip, layer_shape) else {
        if let Some(clip) = clip.filter(|_| blend != BlendMode::default()) {
            let (rule, none) = (Fill::NonZero, backdrop_filter);
            scene.push_layer(rule, blend, opacity, transform, clip, filter, none);
            paint(scene);
            return scene.pop_layer();
        }
        return maybe_with_layer(
            scene,
            clip,
            opacity,
            transform,
            filter,
            backdrop_filter,
            paint,
        );
    };
    scene.push_shaped_layer(
        Fill::NonZero,
        blend,
        opacity,
        transform,
        clip,
        filter,
        backdrop_filter,
        layer_shape,
    );
    paint(scene);
    scene.pop_layer();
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
