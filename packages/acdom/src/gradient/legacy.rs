//! The gradients of old pages, as Chrome 159 paints them: `-webkit-linear-gradient()`, whose direction is
//! the side it starts at or an angle counted from three o'clock to the left, and `-webkit-gradient()`,
//! which is between two points or two circles
use super::{ends, made, solid, stops, within};
use crate::css_values as values;
use acde_scene::peniko::Gradient;
use acss::ComputedStyle;
use acss::values::angle::ComputedAngle;
use acss::values::gradient::{
    ComputedGradient, ComputedStopPosition, Coordinate, Direction, Horizontal, Point as Place,
    Stop, Vertical,
};
use kurbo::{Affine, Line, Point, Rect, Vec2};

/// The line of a `-webkit-linear-gradient()` in `rect`: from a corner it is to the opposite one
pub(super) fn line(direction: &Direction<ComputedAngle>, rect: Rect) -> Line {
    let half = match direction {
        Direction::Angle(angle) => {
            let (sin, cos) = values::degrees(angle).to_radians().sin_cos();
            let along = Vec2::new(cos, -sin);
            along * ((rect.width() * along.x).abs() + (rect.height() * along.y).abs()) / 2.0
        }
        Direction::Corner(x, y) => Vec2::new(
            match x {
                Some(Horizontal::Left) => rect.width() / 2.0,
                Some(Horizontal::Right) => -rect.width() / 2.0,
                None => 0.0,
            },
            match y {
                Some(Vertical::Top) => rect.height() / 2.0,
                Some(Vertical::Bottom) => -rect.height() / 2.0,
                None => 0.0,
            },
        ),
    };
    Line::new(rect.center() - half, rect.center() + half)
}

/// An end of a `-webkit-gradient()` in `rect`
pub(super) fn point(place: &Place, style: &ComputedStyle, rect: Rect, scale: f64) -> Point {
    let px = f64::from(style.effective_zoom()) * scale;
    let at = |place: Coordinate, size: f64| match place {
        Coordinate::Px(length) => f64::from(length) * px,
        Coordinate::Percent(percent) => size * f64::from(percent) / 100.0,
    };
    rect.origin() + Vec2::new(at(place.0, rect.width()), at(place.1, rect.height()))
}

/// The gradient of a `-webkit-gradient()` from one of `ends` to the other, which have circles around
/// them of these `radii`
pub(super) fn between(
    style: &ComputedStyle,
    gradient: &ComputedGradient,
    [from, to]: [Point; 2],
    radii: Option<(f32, f32)>,
    scale: f64,
) -> (Gradient, Option<Affine>) {
    let mut gradient = gradient.clone();
    gradient.stops.sort_by(|a, b| share(a).total_cmp(&share(b)));
    let Some((inner, outer)) = radii else {
        return (
            super::on_line(style, &gradient, Line::new(from, to), false, scale),
            None,
        );
    };
    let stops = stops(style, &gradient, 1.0);
    let Some((first, last)) = ends(&stops) else {
        return (solid(&stops), None);
    };
    let stops = within(stops, first.min(0.0), last.max(1.0));
    let px = style.effective_zoom() * scale as f32;
    // a step where the circles are the same
    let outer = match from == to && inner == outer {
        true => outer + 1.0 / 64.0,
        false => outer,
    };
    let circles = Gradient::new_two_point_radial(from, inner * px, to, outer * px);
    (made(circles, &stops, false), None)
}

fn share<C>(stop: &Stop<C, ComputedStopPosition>) -> f32 {
    let position = match stop {
        Stop::Color(_, positions) => positions.first(),
        Stop::Hint(position) => Some(position),
    };
    match position {
        Some(ComputedStopPosition::Length(length)) => values::resolve(length, 1.0, 1.0),
        _ => 0.0,
    }
}
