//! `<image>`: a picture loaded as an `<img>`'s is

use acss::properties::keywords::{ImageRendering, PointerEvents, Visibility};
use acss::values::length::SizeOf;
use acss::values::ui::ColorScheme;
use kurbo::{Affine, Rect, Size};
use markup5ever::LocalName;

use super::Kind;
use super::build::{Builder, Cx, Drawn, clips_overflow};
use super::units::{Along, AspectRatio};
use crate::node::{ElementData, ImageData};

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
    /// an SVG is shown for a dark color scheme
    pub dark: bool,
    pub visible: bool,
    pub pointer_events: PointerEvents,
}

/// The picture that `element` loaded, turned as its style says
fn shown_image(element: &ElementData, style: &acss::ComputedStyle) -> Option<ImageData> {
    element.image_source()?;
    Some(match element.image_data()? {
        ImageData::Raster(raster) => ImageData::Raster(raster.oriented(style).clone()),
        image => image.clone(),
    })
}

/// How large `image` is by itself when there is `area` for it
fn natural_size(image: &ImageData, area: Size) -> Option<Size> {
    Some(match image {
        ImageData::Raster(raster) => Size::new(raster.width.into(), raster.height.into()),
        ImageData::Svg(svg) => {
            let (w, h) = svg.natural_size_in((area.width as f32, area.height as f32));
            Size::new(w.into(), h.into())
        }
        ImageData::None => return None,
    })
}

/// The sides of an SVG may have no ratio
fn has_ratio(image: &ImageData) -> bool {
    match image {
        ImageData::Svg(svg) => {
            svg.viewbox_aspect_ratio().is_some()
                || (svg.intrinsic_width().is_some() && svg.intrinsic_height().is_some())
        }
        _ => true,
    }
}

impl Builder<'_> {
    /// The `<image>` element `element`; none until its picture is there
    #[inline(never)]
    pub(super) fn image(
        &self,
        element: &ElementData,
        style: &acss::ComputedStyle,
        cx: &Cx<'_>,
    ) -> Option<Drawn> {
        let image = shown_image(element, style)?;
        let groups = &style.groups;
        let (vw, vh) = cx.metrics.viewport;
        // the size a replaced element without one has (CSS 2 §10.3.2)
        let alone = Size::new(300.0, 150.0);
        let own = natural_size(&image, alone)?;
        let ratio = has_ratio(&image);
        let other = |known: f64, own: f64, other: f64| match ratio {
            true => known * other / own,
            false => other,
        };
        let side = |size: &acss::values::length::ComputedSize, basis: f64| match size {
            SizeOf::Lp(value) => Some(f64::from(value.resolve(basis as f32))),
            _ => None,
        };
        let size = match (side(groups.width(), vw), side(groups.height(), vh)) {
            (Some(w), Some(h)) => Size::new(w, h),
            (Some(w), None) => Size::new(w, other(w, own.width, own.height)),
            (None, Some(h)) => Size::new(other(h, own.height, own.width), h),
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
        let clip = clips_overflow(element, style).then_some(viewport);
        self.picture(element, style, viewport, clip)
    }

    /// The picture that `element` loaded, fitted in `viewport`, which `clip` shows a part of
    pub(super) fn picture(
        &self,
        element: &ElementData,
        style: &acss::ComputedStyle,
        viewport: Rect,
        clip: Option<Rect>,
    ) -> Option<Drawn> {
        let image = shown_image(element, style)?;
        let groups = &style.groups;
        let size = viewport.size();
        let aspect = AspectRatio::parse(element.shown(LocalName::from("preserveAspectRatio")));
        let own = natural_size(&image, size)?;
        let ratio = has_ratio(&image);
        if !(own.width > 0.0 && own.height > 0.0) {
            return None;
        }
        // an SVG is made for the size it gets, stretched to it: what is fitted is its ratio (SVG 2
        // §9.6), when it has one
        let made_for_size = matches!(image, ImageData::Svg(_));
        let (own, transform) = match made_for_size {
            false => (own, aspect.fit(own.to_rect(), viewport)),
            true => {
                let placed = match ratio {
                    true => aspect
                        .fit(own.to_rect(), viewport)
                        .transform_rect_bbox(own.to_rect()),
                    false => viewport,
                };
                let to = Affine::translate(placed.origin().to_vec2());
                (placed.size(), to)
            }
        };
        let shown = transform.transform_rect_bbox(own.to_rect());
        // a hair past it is rounding, not something to clip
        let hair = 1e-6 * (size.width + size.height);
        let overflows = !viewport.inflate(hair, hair).contains_rect(shown);
        let clip = clip.filter(|_| overflows);
        Some(Drawn {
            bounds: Some(viewport),
            ink: Some(clip.map_or(shown, |clip| shown.intersect(clip))),
            kind: Kind::Image(Box::new(Picture {
                image,
                size: own,
                transform,
                clip,
                rendering: *groups.image_rendering(),
                dark: match groups.color_scheme() {
                    ColorScheme::Normal => self.doc.prefers_dark(),
                    scheme => scheme.is_dark(self.doc.prefers_dark()),
                },
                visible: *groups.visibility() == Visibility::Visible,
                pointer_events: crate::node::pointer_events(style),
            })),
        })
    }
}
