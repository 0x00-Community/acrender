//! Rendering for the CSS `mask` properties (`mask-image`, `mask-position`,
//! `mask-size`, `mask-repeat`, `mask-clip`, `mask-origin`).
//!
//! Masks are applied by:
//!
//!  1. Pushing an isolation layer (clipped to the mask painting area) before the
//!     element is painted
//!  2. Painting the element (and its descendants) as normal
//!  3. Pushing a `Compose::DestIn` layer and drawing the mask image layers into it,
//!     which multiplies the alpha of the already-painted element by the alpha of
//!     the mask
//!  4. Popping both layers
//!
//! The mask image layers themselves are positioned/sized/repeated using the same
//! code as `background-image` layers (see `background.rs`).
//!
//! acrender: a layer may also be a `<mask>`, which acdom's `svg` has made ready, and an inline element
//! has its layers on each of its pieces, sliced where it wraps.
use super::ElementCx;
use super::background::{ImageLayerStyles, get_cyclic};
use crate::layers::{self, SvgEffects};
use crate::text::InlinePiece;
use acde_scene::corner::LayerShape;
use acde_scene::{PaintScene, Scene};
use acdom::acss::values::image::ImageOf;
use acdom::acss::values::mask::{Composite, MaskClip, MaskMode};
use kurbo::{Affine, BezPath, Rect, Shape as _};
use peniko::{BlendMode, Compose, Fill, Mix};

/// An opacity just below 1.0, used to force the renderer to allocate an isolated
/// buffer for the mask isolation layer. Renderers (e.g. vello_cpu) may optimize
/// layers with `Mix::Normal`/`Compose::SrcOver` and an opacity of exactly 1.0 into
/// plain non-isolated clip layers, in which case the `Compose::DestIn` mask
/// compositing would erase the backdrop behind the element rather than just the
/// element's own content.
pub(crate) const ALMOST_OPAQUE: f32 = 1.0 - f32::EPSILON;

/// acrender: what a mask is on
pub(super) struct Masked<'m> {
    /// the `<mask>`s among its layers
    pub(super) elements: Option<&'m SvgEffects>,
    /// nothing outside it shows; placed by the transform of the [`ElementCx`]
    pub(super) area: BezPath,
    /// the pieces of an inline element
    pub(super) pieces: Option<Vec<InlinePiece>>,
}

impl ElementCx<'_, '_> {
    /// Whether the element has any CSS `mask-image` layers
    pub(super) fn has_css_mask(&self) -> bool {
        (self.style.groups.mask_image().0.iter()).any(|image| !matches!(image, ImageOf::None))
    }

    /// acrender: whether its mask may let something show outside its mask painting area, at largest the
    /// border box: a `<mask>` has a region of its own, and `mask-clip` may be `no-clip`
    pub(super) fn masks_past_box(&self, elements: Option<&SvgEffects>) -> bool {
        let clips = &self.style.groups.mask_clip().0;
        elements.is_some() || clips.iter().any(|clip| matches!(clip, MaskClip::NoClip))
    }

    /// acrender: paints `paint` through the mask: `paint` into an isolation layer, then the mask
    /// into a `Compose::DestIn` layer there
    pub(super) fn with_css_mask(
        &mut self,
        scene: &mut Scene,
        masked: Option<&Masked<'_>>,
        paint: impl FnOnce(&mut Self, &mut Scene),
    ) {
        let Some(masked) = masked else {
            return paint(self, scene);
        };
        // (painting the content scrolls it)
        let transform = self.transform;
        let (rule, area) = (Fill::NonZero, &masked.area);
        let (plain, root) = (Mix::Normal, LayerShape::root());
        scene.push_shaped_layer(
            rule,
            plain,
            ALMOST_OPAQUE,
            transform,
            area,
            None,
            None,
            root,
        );
        paint(self, scene);
        self.transform = transform;
        let keep = BlendMode::new(Mix::Normal, Compose::DestIn);
        scene.push_layer(rule, keep, 1.0, transform, area, None, None);
        self.draw_css_mask(scene, masked);
        scene.pop_layer(); // Mask (DestIn) layer
        scene.pop_layer(); // Isolation layer
    }

    /// Draw the mask image layers (analogous to `draw_background` for `background-image`)
    fn draw_css_mask(&mut self, scene: &mut Scene, masked: &Masked<'_>) {
        let layer_count = self.style.groups.mask_image().0.len();
        for idx in (0..layer_count).rev() {
            // Each mask layer is composited with the (already drawn) layers below it
            // using the Porter-Duff operator given by its `mask-composite` value. The
            // bottommost layer has no layers below it and is always drawn with SrcOver.
            let compose = if idx == layer_count - 1 {
                Compose::SrcOver
            } else {
                match get_cyclic(&self.style.groups.mask_composite().0, idx) {
                    Composite::Add => Compose::SrcOver,
                    Composite::Subtract => Compose::SrcOut,
                    Composite::Intersect => Compose::SrcIn,
                    Composite::Exclude => Compose::Xor,
                }
            };

            // The layer is pushed unconditionally (even for `mask-image: none` layers,
            // which draw nothing) as compositing a transparent black layer with e.g.
            // `intersect` clears the mask built up so far.
            // acrender: and over all there is, since that is what a layer is outside its clip
            let (rule, blend) = (Fill::NonZero, BlendMode::new(Mix::Normal, compose));
            scene.push_layer(rule, blend, 1.0, self.transform, &masked.area, None, None);
            if !layers::draw_mask(scene, masked.elements, idx) {
                match &masked.pieces {
                    None => self.draw_mask_of_box(scene, idx, &masked.area),
                    Some(pieces) => self.draw_mask_of_pieces(scene, idx, &masked.area, pieces),
                }
            }
            scene.pop_layer();
        }
    }

    fn draw_mask_of_box(&mut self, scene: &mut Scene, idx: usize, area: &BezPath) {
        self.canvas = self.mask_canvas(idx, || area.bounding_box());
        self.part_by_part(scene, |cx, scene| cx.draw_mask_picture(scene, idx));
        self.canvas = None;
    }

    fn draw_mask_of_pieces(
        &mut self,
        scene: &mut Scene,
        idx: usize,
        area: &BezPath,
        pieces: &[InlinePiece],
    ) {
        let (frame, transform) = (self.frame.clone(), self.transform);
        for piece in pieces {
            self.frame = piece.frame.clone();
            self.strip = piece.strip.clone();
            self.transform = piece.transform;
            let to_piece = piece.transform.inverse() * transform;
            self.canvas =
                self.mask_canvas(idx, || to_piece.transform_rect_bbox(area.bounding_box()));
            self.draw_mask_picture(scene, idx);
        }
        (self.frame, self.transform) = (frame, transform);
        (self.canvas, self.strip) = (None, None);
    }

    /// acrender: all there is to paint of the layer `idx`, with `mask-clip: no-clip`
    fn mask_canvas(&self, idx: usize, all: impl FnOnce() -> Rect) -> Option<Rect> {
        let clip = get_cyclic(&self.style.groups.mask_clip().0, idx);
        matches!(clip, MaskClip::NoClip).then(all)
    }

    /// acrender: the picture that is the layer `idx` of the mask, as a picture whose alpha is the mask
    pub(super) fn draw_mask_picture(&self, scene: &mut Scene, idx: usize) {
        let layer = ImageLayerStyles::from_mask(
            &self.style,
            &self.element.mask_images,
            idx,
            self.context.dom,
        );
        let clip = self.box_path(layer.clip);
        scene.push_clip_layer(Fill::NonZero, self.transform, &clip);
        // (`match-source` is the alpha of a picture)
        let mode = get_cyclic(&self.style.groups.mask_mode().0, idx);
        let is_luminance = matches!(mode, MaskMode::Luminance);
        if is_luminance {
            let area = self.transform.transform_rect_bbox(clip.bounding_box());
            layers::push_luminance(scene, &area, (self.transform, &clip));
        }
        self.draw_image_layer(scene, &layer);
        if is_luminance {
            scene.pop_layer();
        }
        scene.pop_layer();
    }

    /// acrender: the layer `idx` of the mask of an SVG element, whose mask is `mask` in a user space
    /// that `at` maps to the canvas, of which it covers `area` at most
    #[cfg(feature = "svg")]
    pub(super) fn draw_svg_mask_picture(
        &mut self,
        scene: &mut Scene,
        (mask, idx): (&acdom::svg::PictureMask, usize),
        at: Affine,
        area: Rect,
    ) {
        self.style = mask.style.clone();
        // (what draws pictures works in device px, of which lengths take zoom into account)
        let px = self.scale * f64::from(self.style.effective_zoom());
        self.transform = at * Affine::scale(px.recip());
        self.positioning_area = Some(mask.origin.scale_from_origin(px));
        self.canvas = Some(match mask.clip {
            Some(clip) => clip.scale_from_origin(px),
            None => self.transform.inverse().transform_rect_bbox(area),
        });
        self.draw_mask_picture(scene, idx);
    }
}
