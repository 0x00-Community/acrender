//! acrender: the outline of a box whose corners are not all `round`, `by` inside or outside of its border box: the
//! "border contour path" of CSS Borders 4 §3.9.4, where a border, an outline, a shadow and a clip follow the corner's
//! curve at the same distance all along it

use kurbo::{Insets, Point, Rect, Vec2};

use super::NonUniformRoundedRectRadii;

/// The border box a contour is measured from, with the used radii of its corners and their `superellipse(k)`, from the
/// top left one clockwise
#[derive(Debug, Clone, Copy)]
pub(super) struct Contour {
    pub(super) border_box: Rect,
    pub(super) radii: [Vec2; 4],
    pub(super) shapes: [f64; 4],
}

/// One corner, whichever it is, as the specification turns them: `v3` runs from the outer corner to where the
/// curve starts (clockwise) and `v2` from there to where it ends
struct Corner {
    /// Of the corner of the area that is drawn
    outer: Point,
    v3: Vec2,
    v2: Vec2,
    start_radius: f64,
    end_radius: f64,
    start_inset: f64,
    end_inset: f64,
    k: f64,
}

/// Where the lines through `a` and `b` along `along_a` and `along_b` meet, as how far along each
fn meeting(a: Point, along_a: Vec2, b: Point, along_b: Vec2) -> Option<(f64, f64)> {
    let across = along_a.cross(along_b);
    if across.abs() < 1e-9 {
        return None;
    }
    let between = b - a;
    Some((
        between.cross(along_b) / across,
        between.cross(along_a) / across,
    ))
}

/// How far along each axis the middle of the curve is, from 0 (`notch`) to 1 (`square`)
fn half_corner(k: f64) -> f64 {
    let convex = 0.5_f64.powf(1.0 / k.abs().exp2());
    if k < 0.0 { 1.0 - convex } else { convex }
}

/// The steps a curve this large is drawn in
fn steps(size: Vec2) -> u32 {
    let steps = 4.0 * size.x.abs().max(size.y.abs()).max(1.0).sqrt();
    steps.ceil().clamp(8.0, 96.0) as u32
}

impl Corner {
    /// The directions at the two ends of the curve that lead away from the outside, and are square to it
    fn normals(&self) -> Option<(Vec2, Vec2)> {
        let (start, end) = (self.start_radius, self.end_radius);
        let control = half_corner(self.k) / (std::f64::consts::SQRT_2 - 1.0)
            - std::f64::consts::FRAC_1_SQRT_2;
        let control = control.clamp(0.0, 1.0);
        let apart = (self.end_inset - self.start_inset).clamp(-start, end);
        if self.k <= 0.0 && (apart <= -start || apart >= end) {
            return None;
        }
        let (mut at_start, mut at_end) = (control, control);
        if apart != 0.0 {
            let along = (start * start + end * end - apart * apart).max(0.0).sqrt();
            let x = end * apart + start * along;
            let y = -start * apart + end * along;
            let bevel = start * y / (start * y + end * x);
            at_start = match self.k < 0.0 {
                true => bevel * 2.0 * control,
                false => 1.0 - (1.0 - bevel) * 2.0 * (1.0 - control),
            };
            at_end = 2.0 * control - at_start;
        }
        let normal = |x: f64, y: f64| {
            let v = self.v3 * x + self.v2 * y;
            v / v.hypot().max(f64::MIN_POSITIVE)
        };
        Some((
            normal((1.0 - at_start) * start, at_start * end),
            normal(at_end * start, (1.0 - at_end) * end),
        ))
    }

    /// The corner, clockwise
    fn points(&self) -> Vec<Point> {
        let sharp = || vec![self.outer];
        if self.start_radius <= 0.0 || self.end_radius <= 0.0 || self.k == f64::INFINITY {
            return sharp();
        }
        let Some((from_start, from_end)) = self.normals() else {
            return sharp();
        };
        let border = self.outer - self.v3 * self.end_inset - self.v2 * self.start_inset;
        let mut start = border + self.v3 * self.end_radius + from_start * self.start_inset;
        let mut end = border + self.v2 * self.start_radius + from_end * self.end_inset;
        let along_start = Vec2::new(from_start.y, -from_start.x);
        let along_end = Vec2::new(-from_end.y, from_end.x);

        // outside of the border box the ends go on straight to the sides of the area
        let (mut first, mut last) = (start, end);
        if self.start_inset < 0.0 {
            if let Some((to, _)) = meeting(start, along_start, self.outer, self.v3) {
                first = start + along_start * to;
            }
            if self.k >= 0.0 {
                start = first;
            }
        }
        if self.end_inset < 0.0 {
            if let Some((to, _)) = meeting(end, along_end, self.outer, self.v2) {
                last = end + along_end * to;
            }
            if self.k >= 0.0 {
                end = last;
            }
        }

        let mut points = vec![first];
        match self.crossing((first, start), (last, end)) {
            Some(crossing) => points.push(crossing),
            None => self.curve((start, along_start), (end, along_end), &mut points),
        }
        points.push(last);
        points
    }

    /// Where the two ends of a hollow corner meet that lies so far outside that nothing of its curve is left
    fn crossing(&self, start: (Point, Point), end: (Point, Point)) -> Option<Point> {
        if self.k >= 0.0 || self.start_inset >= 0.0 || self.end_inset >= 0.0 {
            return None;
        }
        let of_segment = |a: (Point, Point), b: (Point, Point)| {
            let (on, _) = meeting(a.0, a.1 - a.0, b.0, b.1 - b.0)?;
            (0.0..=1.0).contains(&on).then(|| a.0.lerp(a.1, on))
        };
        let of_start = (-self.end_inset >= self.start_radius).then(|| of_segment(start, end));
        let of_end = || (-self.start_inset >= self.end_radius).then(|| of_segment(end, start));
        of_start.flatten().or_else(|| of_end().flatten())
    }

    fn curve(
        &self,
        (start, along_start): (Point, Vec2),
        (end, along_end): (Point, Vec2),
        points: &mut Vec<Point>,
    ) {
        let down = self.v2 * (end - start).dot(self.v2);
        let (outer, center) = (end - down, start + down);
        if self.k == f64::NEG_INFINITY {
            return points.extend([start, center, end]);
        }
        points.push(start);
        if self.k != 0.0 {
            let steps = steps(end - start);
            // (between `bevel` and `scoop` the curve is a part of an ellipse between the tangents at its ends)
            let tangents = (self.k > -1.0 && self.k < 0.0).then(|| {
                let to = meeting(start, along_start, end, along_end);
                to.map_or(start, |(to, _)| start + along_start * to)
            });
            let from = tangents.unwrap_or(if self.k < 0.0 { outer } else { center });
            let power = 2.0 / self.k.abs().exp2();
            points.extend((1..steps).map(|step| {
                let angle = f64::from(step) / f64::from(steps) * std::f64::consts::FRAC_PI_2;
                let (sin, cos) = angle.sin_cos();
                let (x, y) = match tangents {
                    Some(_) => (1.0 - cos, 1.0 - sin),
                    None => (sin.powf(power), cos.powf(power)),
                };
                from + (end - from) * x + (start - from) * y
            }));
        }
        points.push(end);
    }
}

impl Contour {
    pub(super) fn new(
        border_box: Rect,
        radii: &NonUniformRoundedRectRadii,
        shapes: [f64; 4],
    ) -> Self {
        let radii = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ];
        let mut contour = Self {
            border_box,
            radii,
            shapes,
        };
        let scale = contour.opposite_scale();
        contour.radii = radii.map(|radius| radius * scale);
        contour
    }

    /// The corners of the contour that bounds `area`, from the top left one clockwise
    fn corners(&self, area: Rect) -> [Corner; 4] {
        let of = self.border_box;
        let size = (of.width(), of.height());
        let by = Insets::new(
            area.x0 - of.x0,
            area.y0 - of.y0,
            of.x1 - area.x1,
            of.y1 - area.y1,
        );
        let (right, down) = (Vec2::new(1.0, 0.0), Vec2::new(0.0, 1.0));
        [
            (0, Point::new(area.x0, area.y0), (by.x0, by.y0), down, right),
            (
                1,
                Point::new(area.x1, area.y0),
                (by.x1, by.y0),
                -right,
                down,
            ),
            (
                2,
                Point::new(area.x1, area.y1),
                (by.x1, by.y1),
                -down,
                -right,
            ),
            (
                3,
                Point::new(area.x0, area.y1),
                (by.x0, by.y1),
                right,
                -down,
            ),
        ]
        .map(|(at, outer, (x, y), v3, v2)| {
            let (radius, k) = (self.radii[at], self.shapes[at]);
            let grown = acdom::node::grown_radii(radius.into(), (-x, -y), size);
            // (inside, the whole inset counts however small the radius is)
            let inset = |by: f64, radius: f64, grown: f64| match by < 0.0 {
                true => radius - grown,
                false => by,
            };
            let x = (radius.x, inset(x, radius.x, grown.0));
            let y = (radius.y, inset(y, radius.y, grown.1));
            // what is along `v2` belongs to the start: the curve leaves the side there by that much
            let (start, end) = if v2.x == 0.0 { (y, x) } else { (x, y) };
            Corner {
                outer,
                v3,
                v2,
                start_radius: start.0,
                end_radius: end.0,
                start_inset: start.1,
                end_inset: end.1,
                k,
            }
        })
    }

    /// The closed lines, clockwise, round what of `area` the corners leave
    pub(super) fn loops(&self, area: Rect) -> Vec<Vec<Point>> {
        if area.width() <= 0.0 || area.height() <= 0.0 {
            return Vec::new();
        }
        let [top_left, others @ ..] = self.corners(area);
        let corners = others.into_iter().chain([top_left]).map(|c| c.points());
        let mut corners: Vec<Vec<Point>> = corners.collect();
        let meet = corners_meet(&corners);
        if meet {
            // (each a little off, so that two that share a part of a side cross there)
            for (at, points) in (1_u8..).zip(&mut corners) {
                let off = Vec2::new(1e-6, 7e-7) * f64::from(at);
                points.iter_mut().for_each(|point| *point += off);
            }
        }
        let mut line = corners.concat();
        // (it starts at the end of the top left corner, as the lines of round boxes do)
        line.rotate_right(1);
        let line = cut_to(line, area);
        match meet {
            true => untangled(line),
            // (the corners may leave nothing of it)
            false if line.len() < 3 => Vec::new(),
            false => vec![line],
        }
    }

    /// By how much all radii shrink so that the hollow corners on a diagonal do not overlap (§3.9.5)
    fn opposite_scale(&self) -> f64 {
        if !self.shapes.iter().any(|k| *k < 0.0) {
            return 1.0;
        }
        let size = self.border_box.size().to_vec2();
        let inwards = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
        let hull = |at: usize| {
            let (radius, (x, y)) = (self.radii[at], inwards[at]);
            hull(self.shapes[at]).map(|p| Vec2::new(p.x * radius.x * x, p.y * radius.y * y))
        };
        let scale = |a: usize, b: usize| {
            let (x, y) = inwards[a];
            apart(&hull(a), &hull(b), Vec2::new(size.x * x, size.y * y))
        };
        scale(0, 2).min(scale(1, 3)).min(1.0)
    }
}

/// A convex shape round what a corner of radius 1 takes away, from the outer corner inwards
fn hull(k: f64) -> [Vec2; 5] {
    // the line square to the diagonal at the middle of the curve meets the far sides of the corner
    let reach = if k < 0.0 {
        (2.0 * half_corner(k)).min(1.0)
    } else {
        1.0
    };
    [
        Vec2::new(0.0, 0.0),
        Vec2::new(0.0, 1.0),
        Vec2::new(1.0 - reach, 1.0),
        Vec2::new(1.0, 1.0 - reach),
        Vec2::new(1.0, 0.0),
    ]
}

/// The largest scale of both `a`, from the origin, and `b`, from `between`, at which they do not overlap
fn apart(a: &[Vec2; 5], b: &[Vec2; 5], between: Vec2) -> f64 {
    let sides = |of: &[Vec2; 5], sign: f64| -> Vec<Vec2> {
        let next = of.iter().cycle().skip(1);
        of.iter()
            .zip(next)
            .map(|(from, to)| (*to - *from) * sign)
            .filter(|side| side.hypot2() > 1e-12)
            .flat_map(|side| [side.turn_90(), -side.turn_90()])
            .collect()
    };
    let farthest = |of: &[Vec2; 5], along: Vec2| {
        of.iter()
            .map(|p| p.dot(along))
            .fold(f64::NEG_INFINITY, f64::max)
    };
    let mut scale = 0.0_f64;
    for normal in sides(a, 1.0).into_iter().chain(sides(b, -1.0)) {
        let between = between.dot(normal);
        if between > 0.0 {
            let taken = farthest(a, normal) + farthest(b, -normal);
            scale = scale.max(between / taken.max(f64::MIN_POSITIVE));
        }
    }
    // (boxes with no size have no corners)
    if scale > 0.0 { scale } else { 1.0 }
}

/// Whether the areas that the corners take away overlap
fn corners_meet(corners: &[Vec<Point>]) -> bool {
    let bounds = |points: &Vec<Point>| {
        let mut all = points.iter();
        let first = all.next().copied().unwrap_or_default();
        all.fold(Rect::from_points(first, first), |all, p| all.union_pt(*p))
    };
    let bounds: Vec<Rect> = corners.iter().map(bounds).collect();
    let meet = |a: &Rect, b: &Rect| a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1;
    (1..bounds.len()).any(|at| bounds[..at].iter().any(|before| meet(before, &bounds[at])))
}

/// What of the area in the closed `line` is in `area`
fn cut_to(mut line: Vec<Point>, area: Rect) -> Vec<Point> {
    let sides: [fn(Point, Rect) -> f64; 4] = [
        |p, area| p.x - area.x0,
        |p, area| p.y - area.y0,
        |p, area| area.x1 - p.x,
        |p, area| area.y1 - p.y,
    ];
    for inside in sides {
        if line.iter().all(|p| inside(*p, area) >= 0.0) {
            continue;
        }
        let befores = line.iter().cycle().skip(line.len() - 1);
        let mut left = Vec::with_capacity(line.len() + 2);
        for (&before, &at) in befores.zip(&line) {
            let (a, b) = (inside(before, area), inside(at, area));
            if (a < 0.0) != (b < 0.0) {
                left.push(before.lerp(at, a / (a - b)));
            }
            if b >= 0.0 {
                left.push(at);
            }
        }
        line = left;
    }
    line
}

/// The closed `line` in pieces that do not cross themselves, without those that run the other way round: what two
/// corners both take away
fn untangled(line: Vec<Point>) -> Vec<Vec<Point>> {
    /// (a corner crosses another at a few places)
    const MOST: usize = 32;
    let (mut left, mut loops) = (vec![line], Vec::new());
    let mut cuts = 0;
    while let Some(line) = left.pop() {
        let crossing = if cuts < MOST {
            first_crossing(&line)
        } else {
            None
        };
        let Some((i, j, at)) = crossing else {
            if area_of(&line) > 1e-6 {
                loops.push(line);
            }
            continue;
        };
        cuts += 1;
        let inner = [at].into_iter().chain(line[i + 1..=j].iter().copied());
        left.push(inner.collect());
        let mut outer = line[..=i].to_vec();
        outer.push(at);
        outer.extend_from_slice(&line[j + 1..]);
        left.push(outer);
    }
    loops
}

/// The first two sides `i` and `j` (from the points so numbered) of the closed `line` that cross, and where
fn first_crossing(line: &[Point]) -> Option<(usize, usize, Point)> {
    let side = |at: usize| (line[at], line[(at + 1) % line.len()]);
    for i in 0..line.len() {
        let (a, b) = side(i);
        for j in i + 2..line.len() {
            let (c, d) = side(j);
            let Some((on_a, on_c)) = meeting(a, b - a, c, d - c) else {
                continue;
            };
            let inside = 1e-9..=1.0 - 1e-9;
            if inside.contains(&on_a) && inside.contains(&on_c) {
                return Some((i, j, a.lerp(b, on_a)));
            }
        }
    }
    None
}

/// Positive where `line` runs clockwise
fn area_of(line: &[Point]) -> f64 {
    let nexts = line.iter().cycle().skip(1);
    let twice: f64 = (line.iter().zip(nexts))
        .map(|(a, b)| a.to_vec2().cross(b.to_vec2()))
        .sum();
    twice / 2.0
}
