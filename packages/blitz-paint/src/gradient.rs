//! acrender: CSS gradients (acss's computed `ComputedGradient`) as peniko gradients. The geometry
//! is in the device pixels of the tile being filled; acss lengths are unzoomed, so the gradient's
//! lengths are times the box's effective zoom (as Stylo stored them).
use crate::color::Color;
use crate::values::{self, ComputedStyle};
use blitz_dom::acss::values::angle::ComputedAngle;
use blitz_dom::acss::values::background::ComputedPosition;
use blitz_dom::acss::values::calc::ComputedLp;
use blitz_dom::acss::values::color::ComputedColor;
use blitz_dom::acss::values::gradient::{
    ComputedGradient, ComputedStopPosition, Direction, Extent, Horizontal, Kind, RadialSize,
    Shape, Stop, Vertical,
};
use color::DynamicColor;
use kurbo::{self, Affine, Point, Rect, Vec2};
use peniko::{self, ColorStop, Gradient, LinearGradientPosition, SweepGradientPosition};

type Stops = [Stop<ComputedColor, ComputedStopPosition>];
type Center = Option<(ComputedPosition, ComputedPosition)>;

/// `gradient` of `style`'s box as a peniko gradient filling `origin_rect` (a tile, device px),
/// and the transform of the gradient's own space into it (radial and conic gradients)
pub(crate) fn to_peniko_gradient(
    style: &ComputedStyle,
    gradient: &ComputedGradient,
    origin_rect: Rect,
    bounding_box: Rect,
    scale: f64,
) -> (peniko::Gradient, Option<Affine>) {
    let repeating = gradient.repeating;
    let stops = gradient.stops.as_slice();
    match &gradient.kind {
        // https://developer.mozilla.org/en-US/docs/Web/CSS/gradient/linear-gradient
        Kind::Linear(direction) => linear_gradient(
            style,
            (direction.as_ref(), stops, repeating),
            origin_rect,
            bounding_box,
            scale,
        ),
        Kind::Radial {
            shape,
            size,
            position,
        } => radial_gradient(
            style,
            (*shape, size.as_ref(), position, stops, repeating),
            origin_rect,
        ),
        Kind::Conic { from, position } => conic_gradient(
            style,
            (from.as_ref(), position, stops, repeating),
            origin_rect,
        ),
    }
}

/// A linear gradient's direction: an angle, or towards a side or a corner
enum LineDirection {
    /// In degrees
    Angle(f64),
    Horizontal(Horizontal),
    Vertical(Vertical),
    Corner(Horizontal, Vertical),
}

fn line_direction(direction: Option<&Direction<ComputedAngle>>) -> LineDirection {
    match direction {
        Some(Direction::Angle(angle)) => LineDirection::Angle(values::degrees(angle)),
        Some(Direction::Corner(Some(h), Some(v))) => LineDirection::Corner(*h, *v),
        Some(Direction::Corner(Some(h), None)) => LineDirection::Horizontal(*h),
        Some(Direction::Corner(None, Some(v))) => LineDirection::Vertical(*v),
        // `to bottom`, the default
        Some(Direction::Corner(None, None)) | None => LineDirection::Vertical(Vertical::Bottom),
    }
}

fn linear_gradient(
    style: &ComputedStyle,
    (direction, items, repeating): (Option<&Direction<ComputedAngle>>, &Stops, bool),
    rect: Rect,
    bounding_box: Rect,
    scale: f64,
) -> (peniko::Gradient, Option<Affine>) {
    let center = bounding_box.center();
    let (start, end) = match line_direction(direction) {
        LineDirection::Angle(degrees) => {
            let angle = -degrees.to_radians() + std::f64::consts::PI;
            let offset_length =
                rect.width() / 2.0 * angle.sin().abs() + rect.height() / 2.0 * angle.cos().abs();
            let offset_vec = Vec2::new(angle.sin(), angle.cos()) * offset_length;
            (center - offset_vec, center + offset_vec)
        }
        LineDirection::Horizontal(horizontal) => {
            let start = Point::new(rect.x0, rect.y0 + rect.height() / 2.0);
            let end = Point::new(rect.x1, rect.y0 + rect.height() / 2.0);
            match horizontal {
                Horizontal::Right => (start, end),
                Horizontal::Left => (end, start),
            }
        }
        LineDirection::Vertical(vertical) => {
            let start = Point::new(rect.x0 + rect.width() / 2.0, rect.y0);
            let end = Point::new(rect.x0 + rect.width() / 2.0, rect.y1);
            match vertical {
                Vertical::Top => (end, start),
                Vertical::Bottom => (start, end),
            }
        }
        LineDirection::Corner(horizontal, vertical) => {
            let (start_x, end_x) = match horizontal {
                Horizontal::Right => (rect.x0, rect.x1),
                Horizontal::Left => (rect.x1, rect.x0),
            };
            let (start_y, end_y) = match vertical {
                Vertical::Top => (rect.y1, rect.y0),
                Vertical::Bottom => (rect.y0, rect.y1),
            };
            (Point::new(start_x, start_y), Point::new(end_x, end_y))
        }
    };

    // the gradient line's length in CSS px, the basis of the stops' percentages
    let gradient_length = (start.distance(end) / scale) as f32;

    let mut gradient = peniko::Gradient::new_linear(start, end).with_extend(if repeating {
        peniko::Extend::Repeat
    } else {
        peniko::Extend::Pad
    });

    let (first_offset, last_offset) = resolve_length_color_stops(
        style,
        items,
        gradient_length,
        &mut gradient,
        repeating,
        true,
    );
    // acrender: also when stops reach outside the line (non-repeating, see resolve_color_stops)
    if gradient.stops.len() > 1 && (first_offset, last_offset) != (0.0, 1.0) {
        gradient.kind = peniko::GradientKind::Linear(LinearGradientPosition {
            start: start + (end - start) * first_offset as f64,
            end: end + (start - end) * (1.0 - last_offset) as f64,
        });
    }

    (gradient, None)
}

fn radial_gradient(
    style: &ComputedStyle,
    (shape, size, position, items, repeating): (
        Option<Shape>,
        Option<&RadialSize<ComputedLp>>,
        &Center,
        &Stops,
        bool,
    ),
    rect: Rect,
) -> (peniko::Gradient, Option<Affine>) {
    let zoom = style.effective_zoom();
    let mut gradient = peniko::Gradient::new_radial((0.0, 0.0), 1.0).with_extend(if repeating {
        peniko::Extend::Repeat
    } else {
        peniko::Extend::Pad
    });

    let (width_px, height_px) = center(style, position, rect);

    // the ending shape: a circle when asked for, or when the size is one length; else an ellipse
    let circle = match (shape, size) {
        (Some(shape), _) => shape == Shape::Circle,
        (None, size) => matches!(size, Some(RadialSize::Circle(_))),
    };
    let extent = |size: Option<&RadialSize<ComputedLp>>| match size {
        Some(RadialSize::Extent(extent)) => Some(*extent),
        None => Some(Extent::FarthestCorner),
        _ => None,
    };

    let gradient_scale: Option<Vec2> = if circle {
        let scale = match (extent(size), size) {
            (Some(extent), _) => match extent {
                Extent::FarthestSide => width_px
                    .max(rect.width() - width_px)
                    .max(height_px.max(rect.height() - height_px)),
                Extent::ClosestSide => width_px
                    .min(rect.width() - width_px)
                    .min(height_px.min(rect.height() - height_px)),
                Extent::FarthestCorner => {
                    (width_px.max(rect.width() - width_px)
                        + height_px.max(rect.height() - height_px))
                        * 0.5_f64.sqrt()
                }
                Extent::ClosestCorner => {
                    (width_px.min(rect.width() - width_px)
                        + height_px.min(rect.height() - height_px))
                        * 0.5_f64.sqrt()
                }
            },
            (None, Some(RadialSize::Circle(radius))) => values::resolve(radius, 0.0, zoom) as f64,
            (None, _) => 0.0,
        };
        Some(Vec2::new(scale, scale))
    } else {
        match (extent(size), size) {
            (Some(extent @ (Extent::FarthestCorner | Extent::FarthestSide)), _) => {
                let mut scale = Vec2::new(
                    width_px.max(rect.width() - width_px),
                    height_px.max(rect.height() - height_px),
                );
                if extent == Extent::FarthestCorner {
                    scale *= 2.0_f64.sqrt();
                }
                Some(scale)
            }
            (Some(extent @ (Extent::ClosestCorner | Extent::ClosestSide)), _) => {
                let mut scale = Vec2::new(
                    width_px.min(rect.width() - width_px),
                    height_px.min(rect.height() - height_px),
                );
                if extent == Extent::ClosestCorner {
                    scale *= 2.0_f64.sqrt();
                }
                Some(scale)
            }
            (None, Some(RadialSize::Ellipse(x, y))) => Some(Vec2::new(
                resolve_gradient_length(x, rect.width(), zoom),
                resolve_gradient_length(y, rect.height(), zoom),
            )),
            (None, _) => None,
        }
    };

    let gradient_transform = {
        // If the gradient has no valid scale, we don't need to calculate the color stops
        if let Some(gradient_scale) = gradient_scale {
            let (first_offset, last_offset) = resolve_length_color_stops(
                style,
                items,
                gradient_scale.x as f32,
                &mut gradient,
                repeating,
                false,
            );
            let scale = if repeating && gradient.stops.len() >= 2 {
                (last_offset - first_offset) as f64
            } else {
                1.0
            };
            Some(
                Affine::scale_non_uniform(gradient_scale.x * scale, gradient_scale.y * scale)
                    .then_translate(Vec2::new(rect.x0 + width_px, rect.y0 + height_px)),
            )
        } else {
            None
        }
    };

    (gradient, gradient_transform)
}

fn conic_gradient(
    style: &ComputedStyle,
    (from, position, items, repeating): (Option<&ComputedAngle>, &Center, &Stops, bool),
    rect: Rect,
) -> (peniko::Gradient, Option<Affine>) {
    let mut gradient = peniko::Gradient::new_sweep((0.0, 0.0), 0.0, std::f32::consts::PI * 2.0)
        .with_extend(if repeating {
            peniko::Extend::Repeat
        } else {
            peniko::Extend::Pad
        });

    let (first_offset, last_offset) =
        resolve_angle_color_stops(style, items, &mut gradient, repeating);
    if repeating && gradient.stops.len() >= 2 {
        gradient.kind = peniko::GradientKind::Sweep(SweepGradientPosition {
            center: Point::new(0.0, 0.0),
            start_angle: std::f32::consts::PI * 2.0 * first_offset,
            end_angle: std::f32::consts::PI * 2.0 * last_offset,
        });
    }

    let from = from.map_or(0.0, values::degrees).to_radians();
    let (x, y) = center(style, position, rect);
    let gradient_transform = Some(
        Affine::rotate(from - std::f64::consts::PI / 2.0)
            .then_translate(Vec2::new(rect.x0 + x, rect.y0 + y)),
    );

    (gradient, gradient_transform)
}

/// The stops of a linear or radial gradient: their positions as fractions of the gradient line's
/// length `gradient_length` (lengths zoomed; no position when the length is 0)
#[inline]
fn resolve_length_color_stops(
    style: &ComputedStyle,
    items: &Stops,
    gradient_length: f32,
    gradient: &mut Gradient,
    repeating: bool,
    fit_line: bool,
) -> (f32, f32) {
    let zoom = style.effective_zoom();
    resolve_color_stops(
        style,
        items,
        gradient_length,
        gradient,
        repeating,
        fit_line,
        |gradient_length: f32, position: &ComputedStopPosition| -> Option<f32> {
            if gradient_length == 0.0 {
                return None;
            }
            match position {
                ComputedStopPosition::Length(ComputedLp::Percent(percent)) => Some(percent / 100.0),
                ComputedStopPosition::Length(ComputedLp::Px(px)) => {
                    Some(px * zoom / gradient_length)
                }
                ComputedStopPosition::Length(lp) => {
                    Some(values::resolve(lp, gradient_length, zoom) / gradient_length)
                }
                ComputedStopPosition::Angle(_) => None,
            }
        },
    )
}

#[inline]
fn resolve_color_stops(
    style: &ComputedStyle,
    items: &Stops,
    gradient_length: f32,
    gradient: &mut Gradient,
    repeating: bool,
    fit_line: bool,
    item_resolver: impl Fn(f32, &ComputedStopPosition) -> Option<f32>,
) -> (f32, f32) {
    let mut hint: Option<f32> = None;

    let color_of = |color: &ComputedColor| {
        DynamicColor::from_alpha_color(values::color(style, color))
    };
    for (idx, item) in items.iter().enumerate() {
        let (color, offset) = match item {
            Stop::Color(color, positions) => match positions.first() {
                // without a position: spread evenly (by index among all the items, hints too)
                None => {
                    let step = 1.0 / (items.len() as f32 - 1.0);
                    (color_of(color), step * idx as f32)
                }
                Some(position) => match item_resolver(gradient_length, position) {
                    Some(offset) => (color_of(color), offset),
                    None => continue,
                },
            },
            Stop::Hint(position) => {
                hint = item_resolver(gradient_length, position);
                continue;
            }
        };

        // acrender: only before a first stop past the start (one before it, e.g. at -32px, would come
        // out of order)
        if idx == 0 && !repeating && offset > 0.0 {
            gradient
                .stops
                .push(peniko::ColorStop { color, offset: 0.0 });
        }

        match hint {
            None => gradient.stops.push(peniko::ColorStop { color, offset }),
            Some(hint) => {
                let &last_stop = gradient.stops.last().unwrap();

                if hint <= last_stop.offset {
                    // Upstream code has a bug here, so we're going to do something different
                    match gradient.stops.len() {
                        0 => (),
                        1 => {
                            gradient.stops.pop();
                        }
                        _ => {
                            let prev_stop = gradient.stops[gradient.stops.len() - 2];
                            if prev_stop.offset == hint {
                                gradient.stops.pop();
                            }
                        }
                    }
                    gradient.stops.push(peniko::ColorStop {
                        color,
                        offset: hint,
                    });
                } else if hint >= offset {
                    gradient.stops.push(peniko::ColorStop {
                        color: last_stop.color,
                        offset: hint,
                    });
                    gradient.stops.push(peniko::ColorStop {
                        color,
                        offset: last_stop.offset,
                    });
                } else if hint == (last_stop.offset + offset) / 2.0 {
                    gradient.stops.push(peniko::ColorStop { color, offset });
                } else {
                    let mid_point = (hint - last_stop.offset) / (offset - last_stop.offset);
                    let mut interpolate_stop = |cur_offset: f32| {
                        let relative_offset =
                            (cur_offset - last_stop.offset) / (offset - last_stop.offset);
                        let multiplier = relative_offset.powf(0.5f32.log(mid_point));
                        let [last_r, last_g, last_b, last_a] = last_stop.color.components;
                        let [r, g, b, a] = color.components;

                        let color = Color::new([
                            (last_r + multiplier * (r - last_r)),
                            (last_g + multiplier * (g - last_g)),
                            (last_b + multiplier * (b - last_b)),
                            (last_a + multiplier * (a - last_a)),
                        ]);
                        gradient.stops.push(peniko::ColorStop {
                            color: DynamicColor::from_alpha_color(color),
                            offset: cur_offset,
                        });
                    };
                    if mid_point > 0.5 {
                        for i in 0..7 {
                            interpolate_stop(
                                last_stop.offset
                                    + (hint - last_stop.offset) * (7.0 + i as f32) / 13.0,
                            );
                        }
                        interpolate_stop(hint + (offset - hint) / 3.0);
                        interpolate_stop(hint + (offset - hint) * 2.0 / 3.0);
                    } else {
                        interpolate_stop(last_stop.offset + (hint - last_stop.offset) / 3.0);
                        interpolate_stop(last_stop.offset + (hint - last_stop.offset) * 2.0 / 3.0);
                        for i in 0..7 {
                            interpolate_stop(hint + (offset - hint) * (i as f32) / 13.0);
                        }
                    }
                    gradient.stops.push(peniko::ColorStop { color, offset });
                }
            }
        }
    }

    // acrender: a stop before an earlier one moves up to it (spec: "fix up" color stop positions)
    let mut max = f32::NEG_INFINITY;
    for stop in &mut *gradient.stops {
        stop.offset = stop.offset.max(max);
        max = stop.offset;
    }

    // acrender: non-repeating stops outside the gradient line (`#000 calc(var(--edge) - 32px)` with --edge 0):
    // a linear gradient (fit_line) is stretched to cover them and the caller moves the line ends (as for
    // repeating ones); radial / conic ones are clamped into it
    if !repeating && gradient.stops.len() > 1 {
        let (first, last) = (
            gradient.stops[0].offset,
            gradient.stops[gradient.stops.len() - 1].offset,
        );
        if first < 0.0 || last > 1.0 {
            if fit_line && last > first {
                let (first, last) = (first.min(0.0), last.max(1.0));
                for stop in &mut *gradient.stops {
                    stop.offset = (stop.offset - first) / (last - first);
                }
                return (first, last);
            }
            for stop in &mut *gradient.stops {
                stop.offset = stop.offset.clamp(0.0, 1.0);
            }
        }
    }

    // Post-process the stops for repeating gradients
    if repeating && gradient.stops.len() > 1 {
        let first_offset = gradient.stops.first().unwrap().offset;
        let last_offset = gradient.stops.last().unwrap().offset;
        if first_offset != 0.0 || last_offset != 1.0 {
            let scale_inv = 1e-7_f32.max(1.0 / (last_offset - first_offset));
            for stop in &mut *gradient.stops {
                stop.offset = (stop.offset - first_offset) * scale_inv;
            }
        }
        (first_offset, last_offset)
    } else {
        // Ensure that the gradient ends at offset 1.0
        if gradient.stops.len() > 1 {
            let last_stop = &gradient.stops.last().unwrap();
            if last_stop.offset < 1.0 {
                let last_stop = ColorStop {
                    offset: 1.0,
                    ..(**last_stop)
                };
                gradient.stops.push(last_stop);
            }
        }
        (0.0, 1.0)
    }
}

/// The stops of a conic gradient: their angles as fractions of a turn
#[inline]
fn resolve_angle_color_stops(
    style: &ComputedStyle,
    items: &Stops,
    gradient: &mut Gradient,
    repeating: bool,
) -> (f32, f32) {
    resolve_color_stops(
        style,
        items,
        1.0,
        gradient,
        repeating,
        false,
        |_gradient_length: f32, position: &ComputedStopPosition| -> Option<f32> {
            match position {
                ComputedStopPosition::Angle(ComputedAngle::Percent(percent)) => {
                    Some(percent / 100.0)
                }
                ComputedStopPosition::Angle(angle) => Some((values::degrees(angle) / 360.0) as f32),
                ComputedStopPosition::Length(ComputedLp::Percent(percent)) => {
                    Some(percent / 100.0)
                }
                ComputedStopPosition::Length(_) => None,
            }
        },
    )
}

/// A length-percentage of a gradient (device px, lengths zoomed, percentages of `basis`)
#[inline]
fn resolve_gradient_length(value: &ComputedLp, basis: f64, zoom: f32) -> f64 {
    // Percentage resolution can overflow even though computed lengths are finite.
    (values::resolve(value, basis as f32, zoom).clamp(f32::MIN, f32::MAX)) as f64
}

/// The centre of a radial or conic gradient in `rect` (relative to its origin), `center` by default
#[inline]
fn center(style: &ComputedStyle, position: &Center, rect: Rect) -> (f64, f64) {
    let zoom = style.effective_zoom();
    match position {
        Some((x, y)) => (
            resolve_gradient_length(&values::position(style, x), rect.width(), zoom),
            resolve_gradient_length(&values::position(style, y), rect.height(), zoom),
        ),
        None => (rect.width() / 2.0, rect.height() / 2.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradient_percentage_overflow_is_clamped() {
        for percentage in [f32::MAX, f32::MIN] {
            let value = ComputedLp::Percent(percentage);
            assert_eq!(resolve_gradient_length(&value, 300.0, 1.0), percentage as f64);
        }
    }

    #[test]
    fn finite_gradient_lengths_are_preserved() {
        let length = ComputedLp::Px(-12.0);
        let percentage = ComputedLp::Percent(-50.0);
        assert_eq!(resolve_gradient_length(&length, 300.0, 1.0), -12.0);
        assert_eq!(resolve_gradient_length(&percentage, 300.0, 1.0), -150.0);
        // lengths are zoomed, percentages are not
        assert_eq!(resolve_gradient_length(&length, 300.0, 2.0), -24.0);
        assert_eq!(resolve_gradient_length(&percentage, 300.0, 2.0), -150.0);
    }
}
