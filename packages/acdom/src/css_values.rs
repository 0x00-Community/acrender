//! acrender: numbers out of acss computed values, for what paints them and for the SVG tree: angles,
//! length-percentages and positions against a basis, lengths times the element's effective zoom.

use acss::ComputedStyle;
use acss::properties::{LogicalSide, PhysicalSide};
use acss::values::angle::ComputedAngle;
use acss::values::background::{Axis, ComputedPosition, Side};
use acss::values::calc::ComputedLp;
use acss::values::color::{ComputedColor, Space};
use color::{AlphaColor, ColorSpaceTag, DynamicColor, Flags, Missing};

/// An angle in degrees; a percentage (of a full turn, conic gradients) in degrees too
pub fn degrees(angle: &ComputedAngle) -> f64 {
    use acss::values::calc::{Leaf, Node, Unit, simplify};
    match angle {
        ComputedAngle::Deg(deg) => *deg,
        ComputedAngle::Percent(percent) => *percent as f64 * 3.6,
        ComputedAngle::Tree(node) => {
            let turn = |leaf: Leaf| match leaf.unit {
                Unit::Percent => Leaf {
                    value: leaf.value * 3.6,
                    unit: Unit::Deg,
                },
                _ => leaf,
            };
            match simplify((**node).clone(), &turn) {
                Node::Leaf(leaf) => leaf.degrees_f64(),
                _ => 0.0,
            }
        }
    }
}

/// The used px of a length-percentage: its lengths zoomed with `zoom`, its percentages of `basis`
/// (a used length already)
#[inline]
pub fn resolve(lp: &ComputedLp, basis: f32, zoom: f32) -> f32 {
    match lp {
        ComputedLp::Px(px) => px * zoom,
        ComputedLp::Percent(percent) => basis * percent / 100.0,
        _ if zoom == 1.0 => lp.resolve(basis),
        _ => lp.zoomed(zoom).resolve(basis),
    }
}

/// A position component (`background-position-x`, `object-position`, a gradient's centre...) as a
/// length-percentage: the logical keywords (`x-start`, `y-end`...) resolved against `style`'s
/// writing mode
pub fn position(style: &ComputedStyle, position: &ComputedPosition) -> ComputedLp {
    match position {
        ComputedPosition::Lp(lp) => lp.clone(),
        ComputedPosition::Logical(axis, side, offset) => {
            let flow_starts_at_origin = [LogicalSide::InlineStart, LogicalSide::BlockStart]
                .into_iter()
                .find_map(|logical| match (axis, style.axes.physical(logical)) {
                    (Axis::X, PhysicalSide::Left) | (Axis::Y, PhysicalSide::Top) => Some(true),
                    (Axis::X, PhysicalSide::Right) | (Axis::Y, PhysicalSide::Bottom) => Some(false),
                    _ => None,
                })
                .unwrap_or(true);
            let at_start =
                matches!(side, Side::Start | Side::LogicalStart) == flow_starts_at_origin;
            let offset = offset.clone().unwrap_or(ComputedLp::Px(0.0));
            match at_start {
                true => offset,
                false => from_end(&offset),
            }
        }
    }
}

/// `100% - offset`
fn from_end(offset: &ComputedLp) -> ComputedLp {
    use acss::values::calc::{Leaf, Node, Unit};
    match offset {
        ComputedLp::Px(px) => ComputedLp::Mixed {
            px: -px,
            percent: 100.0,
            range: offset.range(),
        },
        ComputedLp::Percent(percent) => ComputedLp::Percent(100.0 - percent),
        ComputedLp::Mixed { px, percent, range } => ComputedLp::Mixed {
            px: -px,
            percent: 100.0 - percent,
            range: *range,
        },
        ComputedLp::Tree(node, range) => ComputedLp::Tree(
            Box::new(Node::Sum(vec![
                Node::Leaf(Leaf {
                    value: 100.0,
                    unit: Unit::Percent,
                }),
                Node::Negate(node.clone()),
            ])),
            *range,
        ),
    }
}

/// The used px of a position component against `basis` (see [`position`])
#[inline]
pub fn resolve_position(style: &ComputedStyle, p: &ComputedPosition, basis: f32) -> f32 {
    position_px(
        style,
        p,
        f64::from(basis),
        f64::from(style.effective_zoom()),
    ) as f32
}

/// A position component against `basis`, its lengths times `zoom`
pub fn position_px(style: &ComputedStyle, p: &ComputedPosition, basis: f64, zoom: f64) -> f64 {
    let (basis, zoom) = (basis as f32, zoom as f32);
    f64::from(match p {
        ComputedPosition::Lp(lp) => resolve(lp, basis, zoom),
        _ => resolve(&position(style, p), basis, zoom),
    })
}

/// A computed color in its own color space, with what it says nothing of (`none`) as missing
pub fn dynamic_color(style: &ComputedStyle, color: &ComputedColor) -> DynamicColor {
    let resolved;
    let absolute = match color {
        ComputedColor::Absolute(c) => c,
        ComputedColor::CurrentColor => style.color(),
        _ => {
            resolved = color.resolve(style.color());
            &resolved
        }
    };
    let cs = match absolute.space {
        Space::Legacy | Space::Srgb => ColorSpaceTag::Srgb,
        Space::Hsl => ColorSpaceTag::Hsl,
        Space::Hwb => ColorSpaceTag::Hwb,
        Space::SrgbLinear => ColorSpaceTag::LinearSrgb,
        Space::XyzD50 => ColorSpaceTag::XyzD50,
        Space::XyzD65 => ColorSpaceTag::XyzD65,
        Space::DisplayP3 => ColorSpaceTag::DisplayP3,
        Space::A98Rgb => ColorSpaceTag::A98Rgb,
        Space::ProphotoRgb => ColorSpaceTag::ProphotoRgb,
        Space::Rec2020 => ColorSpaceTag::Rec2020,
        Space::Lab => ColorSpaceTag::Lab,
        Space::Lch => ColorSpaceTag::Lch,
        Space::Oklab => ColorSpaceTag::Oklab,
        Space::Oklch => ColorSpaceTag::Oklch,
        Space::DisplayP3Linear => {
            let color: AlphaColor<color::Srgb> = AlphaColor::new(absolute.to_srgb());
            return DynamicColor::from_alpha_color(color);
        }
    };
    let mut missing = Missing::default();
    for component in 0..4 {
        if absolute.missing & (1 << component) != 0 {
            missing.insert(component);
        }
    }
    DynamicColor {
        cs,
        flags: Flags::from_missing(missing),
        components: [absolute.c0, absolute.c1, absolute.c2, absolute.alpha],
    }
}
