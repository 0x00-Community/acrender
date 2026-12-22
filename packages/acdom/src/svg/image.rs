//! `<image>`: a picture loaded as an `<img>`'s is

use acss::properties::keywords::{ImageRendering, PointerEvents, Visibility};
use acss::values::length::SizeOf;
use kurbo::{Affine, Rect, Size};
use markup5ever::LocalName;

use super::Kind;
use super::build::{Builder, Cx, Drawn, clips_overflow};
use super::units::{Along, AspectRatio};
use crate::node::{ElementData, ImageData, SvgImageData};

/// A loaded picture where an `<image>` shows it
#[derive(Debug)]
pub struct Picture {
    pub image: ImageData,
    /// how large it is by itself, which is what `transform` places; an SVG is drawn at this size
    pub size: Size,
    /// from its px to the user space
    pub transform: Affine,
    /// what of it shows, when that is not all
    pub clip: Option<Rect>,
    pub rendering: ImageRendering,
    pub visible: bool,
    pub pointer_events: PointerEvents,
}

/// The size an SVG has by itself in a viewport of `area` (css-images-3 §4.3): what it does not say
/// comes from its ratio, then from the viewport
fn natural_size(svg: &SvgImageData, area: Size) -> Size {
    let (w, h) = (svg.intrinsic_width(), svg.intrinsic_height());
    let (w, h) = (w.map(f64::from), h.map(f64::from));
    let ratio = svg.viewbox_aspect_ratio().map(f64::from);
    match (w, h, ratio) {
        (Some(w), Some(h), _) => Size::new(w, h),
        (Some(w), None, Some(ratio)) => Size::new(w, w / ratio),
        (None, Some(h), Some(ratio)) => Size::new(h * ratio, h),
        (None, None, Some(ratio)) => {
            let w = area.width.min(area.height * ratio);
            Size::new(w, w / ratio)
        }
        (w, h, None) => Size::new(w.unwrap_or(area.width), h.unwrap_or(area.height)),
    }
}

impl Builder<'_> {
    /// The `<image>` element `element`; none until its picture is there
    pub(super) fn image(
        &mut self,
        element: &ElementData,
        style: &acss::ComputedStyle,
        cx: &Cx<'_>,
    ) -> Option<Drawn> {
        element.image_source()?;
        let image = element.image_data()?;
        let groups = &style.groups;
        let (vw, vh) = cx.metrics.viewport;
        // the size a replaced element without one has (CSS 2 §10.3.2)
        let alone = Size::new(300.0, 150.0);
        let natural = |area: Size| match image {
            ImageData::Raster(raster) => Some(Size::new(raster.width.into(), raster.height.into())),
            ImageData::Svg(svg) => Some(natural_size(svg, area)),
            ImageData::None => None,
        };
        let own = natural(alone)?;
        let side = |size: &acss::values::length::ComputedSize, basis: f64| match size {
            SizeOf::Lp(value) => Some(f64::from(value.resolve(basis as f32))),
            _ => None,
        };
        let size = match (side(groups.width(), vw), side(groups.height(), vh)) {
            (Some(w), Some(h)) => Size::new(w, h),
            (Some(w), None) => Size::new(w, w * own.height / own.width),
            (None, Some(h)) => Size::new(h * own.width / own.height, h),
            (None, None) => own,
        };
        if !(size.width > 0.0 && size.height > 0.0 && size.is_finite()) {
            return None;
        }
        let origin = (
            f64::from(groups.x().resolve(cx.metrics.basis(Along::X) as f32)),
            f64::from(groups.y().resolve(cx.metrics.basis(Along::Y) as f32)),
        );
        let viewport = Rect::from_origin_size(origin, size);
        let own = natural(size)?;
        if !(own.width > 0.0 && own.height > 0.0) {
            return None;
        }
        let aspect = AspectRatio::parse(element.attr(LocalName::from("preserveAspectRatio")));
        let transform = aspect.fit(own.to_rect(), viewport);
        let shown = transform.transform_rect_bbox(own.to_rect());
        // a hair past it is rounding, not something to clip
        let hair = 1e-6 * (size.width + size.height);
        let overflows = !viewport.inflate(hair, hair).contains_rect(shown);
        let clip = (overflows && clips_overflow(element, style)).then_some(viewport);
        Some(Drawn {
            bounds: Some(viewport),
            ink: Some(clip.map_or(shown, |clip| shown.intersect(clip))),
            kind: Kind::Image(Box::new(Picture {
                image: image.clone(),
                size: own,
                transform,
                clip,
                rendering: *groups.image_rendering(),
                visible: *groups.visibility() == Visibility::Visible,
                pointer_events: *groups.pointer_events(),
            })),
        })
    }
}
