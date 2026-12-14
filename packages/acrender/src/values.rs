//! acrender: reading acss computed values for painting (acss `docs/host-interface.md`, stage 6,
//! consumer E). Lengths in acss computed values are unzoomed (what `getComputedStyle` shows); the
//! painter uses them multiplied by the element's effective zoom, like the layout boxes it gets
//! from Taffy. Colors resolve `currentcolor` against the element's `color` and come out in sRGB.

use std::sync::Arc;

use acdom::acss;
pub(crate) use acss::ComputedStyle;
use acss::properties::{LogicalSide, PhysicalSide};
use acss::values::angle::ComputedAngle;
use acss::values::background::{Axis, ComputedPosition, Side};
use acss::values::calc::ComputedLp;
use acss::values::color::{AbsoluteColor, ComputedColor};

use crate::color::Color;

/// A box's acss style, shared with the node (`Arc` identity is what the paint cache compares)
pub(crate) type Style = Arc<ComputedStyle>;

/// An absolute color in sRGB
#[inline]
pub(crate) fn srgb(color: &AbsoluteColor) -> Color {
    Color::new(color.to_srgb())
}

/// A computed color in sRGB, `currentcolor` being `style`'s `color`
#[inline]
pub(crate) fn color(style: &ComputedStyle, color: &ComputedColor) -> Color {
    match color {
        ComputedColor::Absolute(c) => srgb(c),
        ComputedColor::CurrentColor => srgb(style.color()),
        _ => srgb(&color.resolve(style.color())),
    }
}

/// A computed color in sRGB, `currentcolor` being `current`
#[inline]
pub(crate) fn color_against(color: &ComputedColor, current: &AbsoluteColor) -> Color {
    srgb(&color.resolve(current))
}

/// An angle in degrees; a percentage (of a full turn, conic gradients) in degrees too
pub(crate) fn degrees(angle: &ComputedAngle) -> f64 {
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

/// acrender: whether `style`'s box prints economically: the document is being printed without
/// background graphics and the box is `print-color-adjust: economy` (Chrome's
/// `ShouldForceWhiteBackgroundForPrintEconomy`): its backgrounds print white, its light text darker
pub(crate) fn prints_economy(doc: &acdom::BaseDocument, style: &ComputedStyle) -> bool {
    use acss::properties::keywords::PrintColorAdjust;
    doc.printing().is_some_and(|printing| !printing.backgrounds)
        && *style.groups.print_color_adjust() == PrintColorAdjust::Economy
}

/// `style`'s `color` in sRGB
#[inline]
pub(crate) fn current_color(style: &ComputedStyle) -> Color {
    srgb(style.color())
}

/// The used px of a computed length of `style`: times its effective zoom
#[inline]
pub(crate) fn zoomed(style: &ComputedStyle, px: f32) -> f32 {
    px * style.effective_zoom()
}

/// The used px of a length-percentage: its lengths zoomed with `zoom`, its percentages of `basis`
/// (a used length already)
#[inline]
pub(crate) fn resolve(lp: &ComputedLp, basis: f32, zoom: f32) -> f32 {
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
pub(crate) fn position(style: &ComputedStyle, position: &ComputedPosition) -> ComputedLp {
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
pub(crate) fn resolve_position(style: &ComputedStyle, p: &ComputedPosition, basis: f32) -> f32 {
    match p {
        ComputedPosition::Lp(lp) => resolve(lp, basis, style.effective_zoom()),
        _ => resolve(&position(style, p), basis, style.effective_zoom()),
    }
}
