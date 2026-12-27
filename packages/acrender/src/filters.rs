use crate::values::{self, ComputedStyle};
use acdom::acss::values::effects::{AmountKind, ComputedFilter, ComputedFilterFunction};

use acde_scene::{ColorMatrix, DropShadow, Filter, FilterEffect, GaussianBlur};
use kurbo::{Affine, Rect, Vec2};

/// How far filters spread what is in them, in a fragment's space: what of the screen something is seen
/// on through them comes from as far away on the other side
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reach(Rect);

impl Reach {
    /// That of a filter with this `expansion` in the space that `at` maps to the fragment
    pub(crate) fn of(expansion: Rect, at: Affine) -> Self {
        Self(
            at.with_translation(Vec2::ZERO)
                .transform_rect_bbox(expansion),
        )
    }

    /// That of both, one in the other
    pub(crate) fn and(self, other: Self) -> Self {
        let (a, b) = (self.0, other.0);
        Self(Rect::new(
            a.x0 + b.x0,
            a.y0 + b.y0,
            a.x1 + b.x1,
            a.y1 + b.y1,
        ))
    }

    /// What shows in `area` of the screen, where `placement` puts the fragment
    pub(crate) fn seen_in(self, area: Rect, placement: Affine) -> Rect {
        let Self(on_screen) = Self::of(self.0, placement);
        Rect::new(
            area.x0 - on_screen.x1,
            area.y0 - on_screen.y1,
            area.x1 - on_screen.x0,
            area.y1 - on_screen.y0,
        )
    }
}

/// `filter` / `backdrop-filter` of `style` as acde-scene filter effects (`None` for `none`), of a layer
/// that has `scale` px to a CSS px
pub(crate) fn convert_filters(
    style: &ComputedStyle,
    filters: &ComputedFilter,
    scale: f64,
) -> Option<Filter> {
    // A chain that references an SVG filter (`url()`) is ignored as a whole: the painter has no SVG
    // filters, and a reference that does not resolve to one disables the chain (Filter Effects 1)
    if filters.0.is_empty()
        || filters
            .0
            .iter()
            .any(|f| matches!(f, ComputedFilterFunction::Url(_)))
    {
        return None;
    }

    Some(
        filters
            .0
            .iter()
            .filter_map(|f| convert_single_filter(style, f, scale))
            .collect(),
    )
}

pub(crate) fn convert_single_filter(
    style: &ComputedStyle,
    filter: &ComputedFilterFunction,
    scale: f64,
) -> Option<FilterEffect> {
    let px = |length: f32| (f64::from(values::zoomed(style, length)) * scale) as f32;
    Some(match filter {
        ComputedFilterFunction::Blur(radius) => GaussianBlur {
            std_deviation: px(*radius),
        }
        .into(),
        ComputedFilterFunction::Amount(kind, amount) => {
            let amount = *amount;
            match kind {
                AmountKind::Brightness => ColorMatrix::brightness(amount),
                AmountKind::Contrast => ColorMatrix::contrast(amount),
                AmountKind::Grayscale => ColorMatrix::grayscale(amount),
                AmountKind::Invert => ColorMatrix::invert(amount),
                AmountKind::Opacity => ColorMatrix::opacity(amount),
                AmountKind::Saturate => ColorMatrix::saturate(amount),
                AmountKind::Sepia => ColorMatrix::sepia(amount),
            }
            .into()
        }
        ComputedFilterFunction::HueRotate(angle) => {
            ColorMatrix::hue_rotate(values::degrees(angle).to_radians() as f32).into()
        }
        ComputedFilterFunction::DropShadow(shadow) => DropShadow {
            dx: px(shadow.x),
            dy: px(shadow.y),
            // acrender: drop-shadow()'s third length is the standard deviation, not box-shadow's blur radius (Filter Effects 1)
            std_deviation: px(shadow.blur),
            color: values::color(style, &shadow.color),
        }
        .into(),
        ComputedFilterFunction::Url(_) => return None,
    })
}
