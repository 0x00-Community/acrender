//! acrender: CSS gradients (acss's computed `ComputedGradient`) as peniko gradients. The geometry
//! is in the device pixels of the tile being filled; acss lengths are unzoomed, so the gradient's
//! lengths are times the box's effective zoom and the device's scale
use crate::css_values as values;
use crate::ramp::Mixing;
use acde_scene::peniko::{ColorStop, Extend, Gradient, InterpolationAlphaSpace};
use acss::ComputedStyle;
use acss::values::angle::ComputedAngle;
use acss::values::background::ComputedPosition;
use acss::values::calc::ComputedLp;
use acss::values::color::{HueMethod, Space};
use acss::values::gradient::{
    ComputedGradient, ComputedStopPosition, Direction, Extent, Horizontal, Kind, RadialSize, Shape,
    Stop, Vertical,
};
use color::{AlphaColor, ColorSpaceTag, DynamicColor, HueDirection, Srgb};
use kurbo::{Affine, Line, Point, Rect, Vec2};
use std::f32::consts::TAU;

mod legacy;
#[cfg(feature = "floats")]
mod opacity;
#[cfg(feature = "floats")]
pub(crate) use opacity::opacity;

type Center = Option<(ComputedPosition, ComputedPosition)>;

/// `gradient` of `style`'s box as a peniko gradient filling `rect` (a tile, device px), and the
/// transform of the gradient's own space into it (radial and conic gradients)
pub fn to_peniko_gradient(
    style: &ComputedStyle,
    gradient: &ComputedGradient,
    rect: Rect,
    scale: f64,
) -> (Gradient, Option<Affine>) {
    match &gradient.kind {
        Kind::Linear(direction) => (linear(style, direction, gradient, rect, scale), None),
        Kind::Radial {
            shape,
            size,
            position,
        }
        | Kind::WebkitRadial {
            shape,
            size,
            position,
        } => {
            let center = center(style, position, rect, scale);
            let radii = radii(
                style,
                *shape,
                size.as_ref(),
                rect.size().to_rect(),
                center,
                scale,
            );
            let place = Affine::translate(rect.origin().to_vec2() + center.to_vec2());
            // a shape without an inside is all outside (css-images-3 §3.2.3)
            if !(radii.x > 0.0 && radii.y > 0.0) {
                let stops = stops(style, gradient, 1.0);
                return (solid(&stops), Some(place));
            }
            let own = Affine::scale_non_uniform(radii.x, radii.y);
            let stops = stops(style, gradient, radii.x / scale);
            (radial(stops, gradient.repeating), Some(place * own))
        }
        Kind::WebkitLinear(direction) => {
            let along = legacy::line(direction, rect);
            (on_line(style, gradient, along, true, scale), None)
        }
        Kind::Webkit { from, to, radii } => {
            let ends = [from, to].map(|end| legacy::point(end, style, rect, scale));
            legacy::between(style, gradient, ends, *radii, scale)
        }
        Kind::Conic { from, position } => {
            let center = center(style, position, rect, scale);
            let from = from.as_ref().map_or(0.0, values::degrees).to_radians();
            let place = Affine::translate(rect.origin().to_vec2() + center.to_vec2());
            let turned = place * Affine::rotate(from - std::f64::consts::FRAC_PI_2);
            let stops = stops(style, gradient, 1.0);
            (conic(stops, gradient.repeating), Some(turned))
        }
    }
}

fn linear(
    style: &ComputedStyle,
    direction: &Option<Direction<ComputedAngle>>,
    gradient: &ComputedGradient,
    rect: Rect,
    scale: f64,
) -> Gradient {
    let (w, h) = (rect.width(), rect.height());
    let along = match direction {
        Some(Direction::Angle(angle)) => {
            let (sin, cos) = values::degrees(angle).to_radians().sin_cos();
            Vec2::new(sin, -cos)
        }
        Some(Direction::Corner(x, y)) => {
            let x = x.map(|x| if x == Horizontal::Left { -1.0 } else { 1.0 });
            let y = y.map(|y| if y == Vertical::Top { -1.0 } else { 1.0 });
            match (x, y) {
                // the middle goes through the two other corners
                (Some(x), Some(y)) if w > 0.0 && h > 0.0 => Vec2::new(x * h, y * w).normalize(),
                (Some(x), _) => Vec2::new(x, 0.0),
                (None, y) => Vec2::new(0.0, y.unwrap_or(1.0)),
            }
        }
        None => Vec2::new(0.0, 1.0),
    };
    let length = (w * along.x).abs() + (h * along.y).abs();
    let half = along * (length / 2.0);
    let line = Line::new(rect.center() - half, rect.center() + half);
    on_line(style, gradient, line, true, scale)
}

/// The gradient whose line goes from one end of `line` to the other (device px); whether nothing of
/// the box is past these
fn on_line(
    style: &ComputedStyle,
    gradient: &ComputedGradient,
    line: Line,
    ends_with_box: bool,
    scale: f64,
) -> Gradient {
    let along = line.p1 - line.p0;
    if along == Vec2::ZERO {
        return solid(&stops(style, gradient, 1.0));
    }
    let at = |offset: f32| line.p0 + along * f64::from(offset);
    let mut stops = stops(style, gradient, along.hypot() / scale);
    let Some((first, last)) = ends(&stops) else {
        return solid(&stops);
    };
    if gradient.repeating {
        if first == last {
            return solid(&stops);
        }
        let stops = within(stops, first, last);
        return made(Gradient::new_linear(at(first), at(last)), &stops, true);
    }
    let (first, last) = match ends_with_box {
        true => {
            if first < 0.0 || last > 1.0 {
                stops = cut(stops, 0.0, 1.0);
            }
            (0.0, 1.0)
        }
        false => with_room(&stops, first.min(0.0), last.max(1.0)),
    };
    let stops = within(stops, first, last);
    made(Gradient::new_linear(at(first), at(last)), &stops, false)
}

/// A radial gradient whose ending shape is the unit circle
fn radial(stops: Vec<ColorStop>, repeating: bool) -> Gradient {
    let Some((first, last)) = ends(&stops) else {
        return solid(&stops);
    };
    let origin = Point::ORIGIN;
    if repeating {
        let period = last - first;
        if period <= 0.0 {
            return solid(&stops);
        }
        let inner = first.rem_euclid(period);
        let circles = Gradient::new_two_point_radial(origin, inner, origin, inner + period);
        return made(circles, &within(stops, first, last), true);
    }
    let last = with_room(&stops, 0.0, last.max(1.0)).1;
    let stops = within(cut(stops, 0.0, last), 0.0, last);
    made(Gradient::new_radial(origin, last), &stops, false)
}

/// A conic gradient that starts at three o'clock
fn conic(stops: Vec<ColorStop>, repeating: bool) -> Gradient {
    let Some((first, last)) = ends(&stops) else {
        return solid(&stops);
    };
    if repeating {
        let period = last - first;
        if period <= 0.0 {
            return solid(&stops);
        }
        let first_turn = first.rem_euclid(period);
        let (start, end) = (first_turn * TAU, (first_turn + period) * TAU);
        let sweep = Gradient::new_sweep(Point::ORIGIN, start, end);
        return made(sweep, &within(stops, first, last), true);
    }
    let sweep = Gradient::new_sweep(Point::ORIGIN, 0.0, TAU);
    made(sweep, &cut(stops, 0.0, 1.0), false)
}

/// From `first` to `last`, and some more where two of the `stops` make a step at an end: what is past
/// it has the color of the outer one, but a gradient drawn from a table of colors has one color there
fn with_room(stops: &[ColorStop], first: f32, last: f32) -> (f32, f32) {
    let room = (last - first) / 64.0;
    let are_at = |a: Option<&ColorStop>, b: Option<&ColorStop>, end: f32| {
        let is_there = |stop: Option<&ColorStop>| stop.is_some_and(|stop| stop.offset == end);
        is_there(a) && is_there(b)
    };
    let mut from_end = stops.iter().rev();
    let before = are_at(stops.first(), stops.get(1), first);
    let after = are_at(from_end.next(), from_end.next(), last);
    (
        if before { first - room } else { first },
        if after { last + room } else { last },
    )
}

fn made(gradient: Gradient, stops: &[ColorStop], repeating: bool) -> Gradient {
    let extend = if repeating {
        Extend::Repeat
    } else {
        Extend::Pad
    };
    gradient.with_stops(stops).with_extend(extend)
}

/// `color` everywhere
pub fn uniform(color: AlphaColor<Srgb>) -> Gradient {
    solid(&[ColorStop::from((0.0, color))])
}

/// The color of the last stop everywhere
fn solid(stops: &[ColorStop]) -> Gradient {
    let gradient = Gradient::new_linear((0.0, 0.0), (1.0, 0.0));
    match stops.last() {
        Some(last) => {
            let at = |offset| ColorStop { offset, ..*last };
            gradient.with_stops([at(0.0), at(1.0)].as_slice())
        }
        None => gradient,
    }
}

fn ends(stops: &[ColorStop]) -> Option<(f32, f32)> {
    Some((stops.first()?.offset, stops.last()?.offset))
}

/// `stops` with offsets counted from `first` to `last`, and one at each of these
fn within(mut stops: Vec<ColorStop>, first: f32, last: f32) -> Vec<ColorStop> {
    for stop in &mut stops {
        stop.offset = ((stop.offset - first) / (last - first)).clamp(0.0, 1.0);
    }
    if let Some(stop) = stops.first().copied().filter(|stop| stop.offset > 0.0) {
        stops.insert(
            0,
            ColorStop {
                offset: 0.0,
                ..stop
            },
        );
    }
    if let Some(stop) = stops.last().copied().filter(|stop| stop.offset < 1.0) {
        stops.push(ColorStop {
            offset: 1.0,
            ..stop
        });
    }
    stops
}

/// `stops` between two offsets, with the colors there are at these
fn cut(stops: Vec<ColorStop>, from: f32, to: f32) -> Vec<ColorStop> {
    let at = |offset: f32, stops: &[ColorStop]| {
        let after = stops.iter().position(|stop| stop.offset > offset);
        let color = match after {
            Some(0) => stops[0].color,
            Some(after) => {
                let (a, b) = (stops[after - 1], stops[after]);
                let t = (offset - a.offset) / (b.offset - a.offset);
                let srgb = ColorSpaceTag::Srgb;
                a.color
                    .interpolate(b.color, srgb, HueDirection::Shorter)
                    .eval(t)
            }
            None => stops[stops.len() - 1].color,
        };
        ColorStop { offset, color }
    };
    let (start, end) = (at(from, &stops), at(to, &stops));
    // (of the colors at the end all: the last one is beyond it)
    let inside = stops
        .into_iter()
        .filter(|stop| stop.offset > from && stop.offset <= to);
    std::iter::once(start).chain(inside).chain([end]).collect()
}

/// The stops of `gradient`, in order, for mixing in sRGB (css-images-4 §3.5.1). Their offsets are
/// fractions of `length`, the gradient line's in zoomed CSS px, or of a turn
fn stops(style: &ComputedStyle, gradient: &ComputedGradient, length: f64) -> Vec<ColorStop> {
    let zoom = style.effective_zoom();
    let length = (length as f32).max(f32::MIN_POSITIVE);
    let offset = |position: &ComputedStopPosition| {
        let offset = match position {
            ComputedStopPosition::Length(ComputedLp::Percent(percent))
            | ComputedStopPosition::Angle(ComputedAngle::Percent(percent)) => percent / 100.0,
            ComputedStopPosition::Length(lp) => values::resolve(lp, length, zoom) / length,
            ComputedStopPosition::Angle(angle) => (values::degrees(angle) / 360.0) as f32,
        };
        // on a line without a length it is as far as can be
        offset.clamp(-1e6, 1e6)
    };
    let items = &gradient.stops;
    let mut offsets: Vec<Option<f32>> = items
        .iter()
        .map(|item| match item {
            Stop::Color(_, positions) => positions.first().map(offset),
            Stop::Hint(position) => Some(offset(position)),
        })
        .collect();
    settle(&mut offsets);

    let (space, hue) = gradient.interpolation();
    let mixing = Mixing {
        space: tag(space),
        hue: match hue {
            HueMethod::Shorter => HueDirection::Shorter,
            HueMethod::Longer => HueDirection::Longer,
            HueMethod::Increasing => HueDirection::Increasing,
            HueMethod::Decreasing => HueDirection::Decreasing,
        },
        alpha: InterpolationAlphaSpace::Premultiplied,
    };
    let mut out: Vec<ColorStop> = Vec::new();
    let (mut last, mut hint) = (None, None);
    for (item, offset) in items.iter().zip(offsets) {
        let offset = offset.unwrap_or_default();
        let Stop::Color(color, _) = item else {
            hint = Some(offset);
            continue;
        };
        let color = values::dynamic_color(style, color);
        let stop = ColorStop { offset, color };
        match (last.replace(stop), hint.take()) {
            (Some(last), Some(hint)) => hinted(last, hint, stop, mixing, &mut out),
            (Some(last), None) => add(&mut out, mixing.in_srgb([last, stop])),
            (None, _) => {}
        }
    }
    // a color alone
    if let (true, Some(only)) = (out.is_empty(), last) {
        out.push(only);
    }
    for stop in &mut out {
        stop.color = DynamicColor::from_alpha_color(stop.color.to_alpha_color::<Srgb>());
    }
    out
}

/// Puts the stops between two colors after those before, once the one they share
fn add(out: &mut Vec<ColorStop>, more: Vec<ColorStop>) {
    let near = |(a, b): (f32, f32)| (a - b).abs() < 1e-3;
    let same = |a: &ColorStop, b: &ColorStop| {
        let (a, b) = (a.color.components, b.color.components);
        a.into_iter().zip(b).all(near)
    };
    let shared = match (out.last(), more.first()) {
        (Some(last), Some(first)) => same(last, first),
        _ => false,
    };
    out.extend(more.into_iter().skip(usize::from(shared)));
}

/// Places the stops that say not where they are: the first at the start, the last at the end, those
/// between evenly between their neighbours. None is before an earlier one
fn settle(offsets: &mut [Option<f32>]) {
    let count = offsets.len();
    if let Some(first) = offsets.first_mut() {
        first.get_or_insert(0.0);
    }
    if let Some(last) = offsets.last_mut() {
        last.get_or_insert(if count > 1 { 1.0 } else { 0.0 });
    }
    let mut known: Option<(usize, f32)> = None;
    for at in 0..count {
        let Some(own) = offsets[at] else { continue };
        let own = known.map_or(own, |(_, before)| own.max(before));
        offsets[at] = Some(own);
        if let Some((from, before)) = known {
            let step = (own - before) / (at - from) as f32;
            for (steps, between) in offsets[from..at].iter_mut().enumerate().skip(1) {
                *between = Some(before + step * steps as f32);
            }
        }
        known = Some((at, own));
    }
}

/// The stops from `last` to `stop` when half of the change is at `hint`: they stand in for the
/// curve through it as Blink's do
fn hinted(last: ColorStop, hint: f32, stop: ColorStop, mixing: Mixing, out: &mut Vec<ColorStop>) {
    let (left, right) = (hint - last.offset, stop.offset - hint);
    if left <= 0.0 {
        let start = ColorStop {
            offset: last.offset,
            ..stop
        };
        add(out, vec![last, start, stop]);
    } else if right <= 0.0 {
        let end = ColorStop {
            offset: stop.offset,
            ..last
        };
        add(out, vec![last, end, stop]);
    } else if left == right {
        add(out, mixing.in_srgb([last, stop]));
    } else {
        let mix = last.color.interpolate(stop.color, mixing.space, mixing.hue);
        let middle = left / (left + right);
        let offsets: [f32; 9] = std::array::from_fn(|i| {
            let i = i as f32;
            if left > right {
                match i {
                    0.0..7.0 => last.offset + left * (7.0 + i) / 13.0,
                    _ => hint + right * (i - 6.0) / 3.0,
                }
            } else {
                match i {
                    0.0..2.0 => last.offset + left * (i + 1.0) / 3.0,
                    _ => hint + right * (i - 2.0) / 13.0,
                }
            }
        });
        let curve = offsets.map(|offset| {
            let part = (offset - last.offset) / (left + right);
            let color = mix.eval(part.powf(0.5f32.log(middle)));
            let color = DynamicColor::from_alpha_color(color.to_alpha_color::<Srgb>());
            ColorStop { offset, color }
        });
        let points = std::iter::once(last).chain(curve).chain([stop]);
        // the way round from each to the next would be a whole turn more
        let step = match mixing.hue {
            HueDirection::Longer => HueDirection::Shorter,
            hue => hue,
        };
        let mixing = Mixing {
            hue: step,
            ..mixing
        };
        add(out, mixing.in_srgb(points));
    }
}

fn tag(space: Space) -> ColorSpaceTag {
    match space {
        Space::Legacy | Space::Srgb => ColorSpaceTag::Srgb,
        Space::Hsl => ColorSpaceTag::Hsl,
        Space::Hwb => ColorSpaceTag::Hwb,
        // the mix of two lights is the same light in all of them
        Space::SrgbLinear | Space::DisplayP3Linear | Space::XyzD50 | Space::XyzD65 => {
            ColorSpaceTag::LinearSrgb
        }
        Space::DisplayP3 => ColorSpaceTag::DisplayP3,
        Space::A98Rgb => ColorSpaceTag::A98Rgb,
        Space::ProphotoRgb => ColorSpaceTag::ProphotoRgb,
        Space::Rec2020 => ColorSpaceTag::Rec2020,
        Space::Lab => ColorSpaceTag::Lab,
        Space::Lch => ColorSpaceTag::Lch,
        Space::Oklab => ColorSpaceTag::Oklab,
        Space::Oklch => ColorSpaceTag::Oklch,
    }
}

/// The radii of a radial gradient's ending shape around `center`, in `rect` from the origin
fn radii(
    style: &ComputedStyle,
    shape: Option<Shape>,
    size: Option<&RadialSize<ComputedLp>>,
    rect: Rect,
    center: Point,
    scale: f64,
) -> Vec2 {
    let length = |value: &ComputedLp, basis| length(style, value, basis, scale);
    let extent = match size {
        Some(RadialSize::Circle(radius)) => {
            let radius = length(radius, 0.0);
            return Vec2::new(radius, radius);
        }
        Some(RadialSize::Ellipse(x, y)) => {
            return Vec2::new(length(x, rect.width()), length(y, rect.height()));
        }
        Some(RadialSize::Extent(extent)) => *extent,
        None => Extent::FarthestCorner,
    };
    let (x0, x1) = (center.x.abs(), (rect.width() - center.x).abs());
    let (y0, y1) = (center.y.abs(), (rect.height() - center.y).abs());
    let (closest, corner) = match extent {
        Extent::ClosestSide => (true, false),
        Extent::ClosestCorner => (true, true),
        Extent::FarthestSide => (false, false),
        Extent::FarthestCorner => (false, true),
    };
    let side = |a: f64, b: f64| if closest { a.min(b) } else { a.max(b) };
    let sides = Vec2::new(side(x0, x1), side(y0, y1));
    match (shape, corner) {
        (Some(Shape::Circle), true) => Vec2::new(sides.hypot(), sides.hypot()),
        (Some(Shape::Circle), false) => {
            let radius = side(sides.x, sides.y);
            Vec2::new(radius, radius)
        }
        (_, true) => sides * std::f64::consts::SQRT_2,
        (_, false) => sides,
    }
}

/// The centre of a radial or conic gradient from the origin of `rect`, its middle by default
fn center(style: &ComputedStyle, position: &Center, rect: Rect, scale: f64) -> Point {
    match position {
        Some((x, y)) => Point::new(
            length(style, &values::position(style, x), rect.width(), scale),
            length(style, &values::position(style, y), rect.height(), scale),
        ),
        None => rect.size().to_vec2().to_point().midpoint(Point::ORIGIN),
    }
}

/// A length-percentage of a gradient in device px, percentages of `basis`
fn length(style: &ComputedStyle, value: &ComputedLp, basis: f64, scale: f64) -> f64 {
    let length = values::resolve(value, (basis / scale) as f32, style.effective_zoom());
    // Percentage resolution can overflow even though computed lengths are finite.
    f64::from(length.clamp(f32::MIN, f32::MAX)) * scale
}
