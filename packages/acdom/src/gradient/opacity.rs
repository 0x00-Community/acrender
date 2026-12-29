//! How opaque a gradient is somewhere, without painting it

use acde_scene::peniko::{Extend, Gradient, GradientKind};
use kurbo::Point;

/// How opaque `gradient` is at `at`, a point of its own space
pub(crate) fn opacity(gradient: &Gradient, at: Point) -> f32 {
    offset(&gradient.kind, at).map_or(0.0, |t| along(gradient, t))
}

/// How far along the gradient `at` is, if that is anywhere
fn offset(kind: &GradientKind, at: Point) -> Option<f32> {
    let offset = match kind {
        GradientKind::Linear(line) => {
            let along = line.end - line.start;
            (at - line.start).dot(along) / along.hypot2()
        }
        GradientKind::Radial(circles) => {
            // the last of the circles on the way from one to the other that go through the point
            let (from, to) = (
                f64::from(circles.start_radius),
                f64::from(circles.end_radius),
            );
            let along = circles.end_center - circles.start_center;
            let away = at - circles.start_center;
            let grows = to - from;
            let a = along.hypot2() - grows * grows;
            let b = away.dot(along) + from * grows;
            let c = away.hypot2() - from * from;
            let found = match a == 0.0 {
                true => [c / (2.0 * b); 2],
                false => {
                    let root = (b * b - a * c).sqrt();
                    [(b + root) / a, (b - root) / a]
                }
            };
            (found.into_iter())
                .filter(|t| t.is_finite() && from + t * grows >= 0.0)
                .reduce(f64::max)?
        }
        GradientKind::Sweep(sweep) => {
            let turn = (at - sweep.center)
                .atan2()
                .rem_euclid(std::f64::consts::TAU);
            let (from, to) = (f64::from(sweep.start_angle), f64::from(sweep.end_angle));
            (turn - from) / (to - from)
        }
    };
    offset.is_finite().then_some(offset as f32)
}

/// How opaque `gradient` is at `offset`
fn along(gradient: &Gradient, offset: f32) -> f32 {
    let offset = match gradient.extend {
        Extend::Pad => offset.clamp(0.0, 1.0),
        Extend::Repeat => offset.rem_euclid(1.0),
        Extend::Reflect => 1.0 - (offset.rem_euclid(2.0) - 1.0).abs(),
    };
    let stops = &gradient.stops;
    let after = stops.partition_point(|stop| stop.offset <= offset);
    let alpha = |at: usize| stops.get(at).map(|stop| stop.color.components[3]);
    match (after.checked_sub(1).and_then(alpha), alpha(after)) {
        (Some(before), Some(next)) => {
            let (from, to) = (stops[after - 1].offset, stops[after].offset);
            before + (next - before) * (offset - from) / (to - from)
        }
        (Some(only), None) | (None, Some(only)) => only,
        (None, None) => 0.0,
    }
}
