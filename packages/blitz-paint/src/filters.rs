use crate::values::{self, ComputedStyle};
use blitz_dom::acss::values::effects::{AmountKind, ComputedFilter, ComputedFilterFunction};

use acde_scene::{ColorMatrix, DropShadow, Filter, FilterEffect, GaussianBlur};

/// `filter` / `backdrop-filter` of `style` as acde-scene filter effects (`None` for `none`)
pub(crate) fn convert_filters(style: &ComputedStyle, filters: &ComputedFilter) -> Option<Filter> {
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
            .filter_map(|f| convert_single_filter(style, f))
            .collect(),
    )
}

pub(crate) fn convert_single_filter(
    style: &ComputedStyle,
    filter: &ComputedFilterFunction,
) -> Option<FilterEffect> {
    Some(match filter {
        ComputedFilterFunction::Blur(radius) => GaussianBlur {
            std_deviation: values::zoomed(style, *radius),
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
            dx: values::zoomed(style, shadow.x),
            dy: values::zoomed(style, shadow.y),
            // acrender: drop-shadow() is feDropShadow with stdDeviation = radius / 2 (Filter Effects 1), as for box-shadow
            std_deviation: values::zoomed(style, shadow.blur) / 2.0,
            // TODO: pass in correct currentColor
            color: values::color_against(
                &shadow.color,
                &blitz_dom::acss::values::color::AbsoluteColor::BLACK,
            ),
        }
        .into(),
        ComputedFilterFunction::Url(_) => return None,
    })
}
