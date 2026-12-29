//! acrender: maps between planes seen in perspective

use kurbo::{Affine, Point, Rect};

/// How close to the viewer's eye something can be and still be seen: a point there is a thousand
/// times as large. What is behind the eye (`w` below 0) is not seen at all
const NEAREST: f64 = 1.0 / 1024.0;

/// A map from one plane to another, straight lines to straight lines: what a box turned in space
/// looks like. A box that is not seen in perspective is moved by an [`Affine`], which is the map
/// with 0, 0 and 1 for its last row
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Homography(pub(super) [[f64; 3]; 3]);

impl From<Affine> for Homography {
    fn from(affine: Affine) -> Self {
        let [a, b, c, d, e, f] = affine.as_coeffs();
        Self([[a, c, e], [b, d, f], [0.0, 0.0, 1.0]])
    }
}

impl std::ops::Mul for Homography {
    type Output = Self;

    /// The map that does `then` first
    fn mul(self, then: Self) -> Self {
        let mut out = [[0.0; 3]; 3];
        for (row, from) in out.iter_mut().zip(&self.0) {
            for (column, cell) in row.iter_mut().enumerate() {
                *cell = (0..3).map(|k| from[k] * then.0[k][column]).sum();
            }
        }
        Self(out)
    }
}

impl std::ops::Mul<Affine> for Homography {
    type Output = Self;

    fn mul(self, then: Affine) -> Self {
        self * Self::from(then)
    }
}

impl std::ops::Mul<Homography> for Affine {
    type Output = Homography;

    fn mul(self, then: Homography) -> Homography {
        Homography::from(self) * then
    }
}

impl Homography {
    pub const IDENTITY: Self = Self([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);

    /// The map by its rows, for columns: `x`, `y` and 1
    pub const fn of_rows(rows: [[f64; 3]; 3]) -> Self {
        Self(rows)
    }

    pub const fn rows(&self) -> [[f64; 3]; 3] {
        self.0
    }

    /// The same map where nothing is seen in perspective
    pub fn as_affine(&self) -> Option<Affine> {
        let [[a, c, e], [b, d, f], [g, h, w]] = self.0;
        (g == 0.0 && h == 0.0 && w > 0.0)
            .then(|| Affine::new([a / w, b / w, c / w, d / w, e / w, f / w]))
    }

    /// The affine map it would be without perspective
    pub fn without_perspective(&self) -> Affine {
        let [[a, c, e], [b, d, f], _] = self.0;
        Affine::new([a, b, c, d, e, f])
    }

    pub fn is_finite(&self) -> bool {
        self.0.iter().flatten().all(|v| v.is_finite())
    }

    /// Where `at` goes, with how far from the eye it is (1 without perspective)
    fn send(&self, at: Point) -> [f64; 3] {
        self.0.map(|[x, y, w]| x * at.x + y * at.y + w)
    }

    /// Where `at` is seen, when it is in front of the eye
    pub fn apply(&self, at: Point) -> Option<Point> {
        let [x, y, w] = self.send(at);
        (w >= NEAREST).then(|| Point::new(x / w, y / w))
    }

    pub fn determinant(&self) -> f64 {
        let [[a, b, c], [d, e, f], [g, h, i]] = self.0;
        a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
    }

    /// The way back; none when the plane is seen from its edge, or is shrunk to nothing
    pub fn inverse(&self) -> Option<Self> {
        let det = self.determinant();
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let [[a, b, c], [d, e, f], [g, h, i]] = self.0;
        Some(Self([
            [
                (e * i - f * h) / det,
                (c * h - b * i) / det,
                (b * f - c * e) / det,
            ],
            [
                (f * g - d * i) / det,
                (a * i - c * g) / det,
                (c * d - a * f) / det,
            ],
            [
                (d * h - e * g) / det,
                (b * g - a * h) / det,
                (a * e - b * d) / det,
            ],
        ]))
    }

    /// What of the plane is seen at `at`
    pub fn seen_at(&self, at: Point) -> Option<Point> {
        let [x, y, w] = self.inverse()?.send(at);
        let point = Point::new(x / w, y / w);
        let [.., depth] = self.send(point);
        (point.is_finite() && depth >= NEAREST).then_some(point)
    }

    /// The corners of `rect` as they are seen, without what is behind the eye: a convex polygon,
    /// empty when all of it is
    pub fn quad(&self, rect: Rect) -> Vec<Point> {
        self.polygon(&corners(rect))
    }

    /// The same for the polygon `points`
    pub fn polygon(&self, points: &[Point]) -> Vec<Point> {
        (self.seen_part(points).into_iter())
            .filter_map(|p| {
                let [x, y, w] = self.send(p);
                (w > 0.0).then(|| Point::new(x / w, y / w))
            })
            .collect()
    }

    /// What of the polygon `points` is in front of the eye
    pub(super) fn seen_part(&self, points: &[Point]) -> Vec<Point> {
        clip(points, |p| self.send(*p)[2] - NEAREST, lerp)
    }

    /// The smallest rectangle around `rect` as it is seen; one without an area when it is not
    pub fn rect_bbox(&self, rect: Rect) -> Rect {
        if let Some(affine) = self.as_affine() {
            return affine.transform_rect_bbox(rect);
        }
        bounds(&self.quad(rect)).unwrap_or(Rect::ZERO)
    }

    /// The affine map that is the same at `at` and closest to this one around it
    pub fn around(&self, at: Point) -> Option<Affine> {
        let [x, y, w] = self.send(at);
        if w < NEAREST {
            return None;
        }
        let [across, down, away] = self.0;
        let (x, y) = (x / w, y / w);
        let (a, c) = ((across[0] - x * away[0]) / w, (across[1] - x * away[1]) / w);
        let (b, d) = ((down[0] - y * away[0]) / w, (down[1] - y * away[1]) / w);
        Some(Affine::new([
            a,
            b,
            c,
            d,
            x - a * at.x - c * at.y,
            y - b * at.x - d * at.y,
        ]))
    }
}

pub(super) fn corners(rect: Rect) -> [Point; 4] {
    [
        Point::new(rect.x0, rect.y0),
        Point::new(rect.x1, rect.y0),
        Point::new(rect.x1, rect.y1),
        Point::new(rect.x0, rect.y1),
    ]
}

pub(super) fn bounds(points: &[Point]) -> Option<Rect> {
    let first = points.first()?;
    let start = Rect::from_points(*first, *first);
    Some(points.iter().fold(start, |all, p| all.union_pt(*p)))
}

fn lerp(a: &Point, b: &Point, t: f64) -> Point {
    a.lerp(*b, t)
}

/// What of the polygon `points` is where `inside`, which grows evenly along its sides, is at
/// least 0; `between` gives the point so far from one to another
pub fn clip<P: Copy>(
    points: &[P],
    inside: impl Fn(&P) -> f64,
    between: impl Fn(&P, &P, f64) -> P,
) -> Vec<P> {
    let mut out = Vec::with_capacity(points.len() + 1);
    for (i, a) in points.iter().enumerate() {
        let b = &points[(i + 1) % points.len()];
        let (at_a, at_b) = (inside(a), inside(b));
        if at_a >= 0.0 {
            out.push(*a);
        }
        if (at_a >= 0.0) != (at_b >= 0.0) {
            out.push(between(a, b, at_a / (at_a - at_b)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plane 100 from the eye turned about its left edge
    fn turned() -> Homography {
        let (sin, cos) = 30f64.to_radians().sin_cos();
        Homography([[cos, 0.0, 0.0], [0.0, 1.0, 0.0], [sin / 100.0, 0.0, 1.0]])
    }

    #[test]
    fn a_point_goes_there_and_back() {
        let map = turned();
        let at = Point::new(40.0, 25.0);
        let seen = map.apply(at).unwrap();
        assert!((seen.x - 34.641 / 1.2).abs() < 1e-3 && (seen.y - 25.0 / 1.2).abs() < 1e-9);
        assert!((map.seen_at(seen).unwrap() - at).hypot() < 1e-9);
        assert!((map.inverse().unwrap().apply(seen).unwrap() - at).hypot() < 1e-9);
    }

    #[test]
    fn what_is_behind_the_eye_is_not_seen() {
        let map = turned();
        // the eye is at x = -200
        assert_eq!(map.apply(Point::new(-201.0, 0.0)), None);
        let seen = map.quad(Rect::new(-400.0, 0.0, 100.0, 10.0));
        assert_eq!(seen.len(), 4);
        assert!(seen.iter().all(|p| p.x < 60.0), "{seen:?}");
        assert!(map.quad(Rect::new(-400.0, 0.0, -300.0, 10.0)).is_empty());
        // a point of the screen past the horizon shows nothing of the plane
        assert_eq!(map.seen_at(Point::new(200.0, 0.0)), None);
    }

    #[test]
    fn the_affine_map_around_a_point_is_close() {
        let map = turned();
        let at = Point::new(30.0, 20.0);
        let affine = map.around(at).unwrap();
        let near = Point::new(30.5, 19.5);
        assert!((affine * at - map.apply(at).unwrap()).hypot() < 1e-9);
        assert!((affine * near - map.apply(near).unwrap()).hypot() < 1e-2);
        let flat = Affine::rotate(0.3) * Affine::translate((4.0, 5.0));
        let around = Homography::from(flat).around(at).unwrap();
        for (a, b) in around.as_coeffs().iter().zip(flat.as_coeffs()) {
            assert!((a - b).abs() < 1e-9);
        }
    }
}
