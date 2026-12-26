//! acrender: which of the planes of a 3D rendering context is in front of which

use kurbo::Point;

use super::homography::{bounds, clip};

/// Planes closer than this (device px) are in the same place: they paint in the order of the page
const TOUCHING: f64 = 0.05;
/// Overlaps smaller than this (device px²) are those of planes that share an edge
const SLIVER: f64 = 0.5;
/// Up to so many planes are compared with each other; more go by how far their middles are
const COMPARED: usize = 64;
/// Planes are cut into up to so many pieces; those that would make more are not cut, and go by how
/// far their middles are
const MOST_PIECES: usize = 512;

/// A convex piece of a plane, where it is seen, with how near it is (`z`, larger is nearer)
#[derive(Clone, Debug)]
struct Piece {
    /// Its place among the planes
    plane: usize,
    points: Vec<[f64; 3]>,
    /// The way it faces, one long, and how far it is from the origin that way
    normal: [f64; 3],
    offset: f64,
    whole: bool,
}

/// One of the planes in the order they paint, from the back: which one it is, and the part of it
/// that paints there when another one goes through it
pub(super) type Placed = (usize, Option<Vec<Point>>);

/// The order in which `planes` (convex polygons, in the order of the page) paint; none when it is
/// the order of the page. A plane seen from its edge is not in it
pub(super) fn order(planes: Vec<Vec<[f64; 3]>>) -> Option<Vec<Placed>> {
    let count = planes.len();
    let pieces: Vec<Piece> = (planes.into_iter().enumerate())
        .filter_map(|(plane, points)| Piece::new(plane, points))
        .collect();
    let order = match pieces.len() > COMPARED {
        true => Some(by_middle(&pieces)),
        false => by_overlap(&pieces),
    };
    let whole = |order: Vec<usize>| order.into_iter().map(|i| (pieces[i].plane, None)).collect();
    let placed: Vec<Placed> = match order {
        Some(order) => whole(order),
        None => {
            let mut out = Vec::new();
            let mut more = MOST_PIECES.saturating_sub(pieces.len());
            match split(pieces.clone(), &mut more, &mut out) {
                Some(()) => (out.into_iter())
                    .map(|piece| {
                        let part = || piece.points.iter().map(|p| Point::new(p[0], p[1]));
                        (piece.plane, (!piece.whole).then(|| part().collect()))
                    })
                    .collect(),
                None => whole(by_middle(&pieces)),
            }
        }
    };
    let as_in_page = placed.len() == count
        && (placed.iter().enumerate()).all(|(i, (plane, part))| *plane == i && part.is_none());
    (!as_in_page).then_some(placed)
}

impl Piece {
    fn new(plane: usize, points: Vec<[f64; 3]>) -> Option<Self> {
        let mut normal = [0.0; 3];
        for (i, a) in points.iter().enumerate() {
            let b = &points[(i + 1) % points.len()];
            normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
            normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
            normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
        }
        let length = normal.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !length.is_finite() || length == 0.0 || normal[2].abs() < 1e-6 {
            return None;
        }
        let normal = normal.map(|v| v / length);
        let offset = dot(&normal, points.first()?);
        Some(Self {
            plane,
            points,
            normal,
            offset,
            whole: true,
        })
    }

    /// How far `at` is from the plane, on the side it faces
    fn above(&self, at: &[f64; 3]) -> f64 {
        dot(&self.normal, at) - self.offset
    }

    /// How near the plane is where `at` is seen
    fn nearness(&self, at: Point) -> f64 {
        let [x, y, z] = self.normal;
        (self.offset - x * at.x - y * at.y) / z
    }

    fn seen(&self) -> Vec<Point> {
        self.points.iter().map(|p| Point::new(p[0], p[1])).collect()
    }

    /// Whether it is in front of `other` (1) or behind it (-1) where both are seen; `None` when
    /// they go through each other
    fn against(&self, other: &Self) -> Option<i8> {
        let shared = overlap(&self.seen(), &other.seen());
        if area(&shared) < SLIVER {
            return Some(0);
        }
        let steep = self.normal[2].abs().min(other.normal[2].abs());
        let (mut least, mut most) = (0f64, 0f64);
        for at in shared {
            let ahead = (self.nearness(at) - other.nearness(at)) * steep;
            (least, most) = (least.min(ahead), most.max(ahead));
        }
        match (least < -TOUCHING, most > TOUCHING) {
            (true, true) => None,
            (true, false) => Some(-1),
            (false, true) => Some(1),
            // in the same place: as in the page
            (false, false) => Some(if self.plane < other.plane { -1 } else { 1 }),
        }
    }
}

fn dot(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn area(points: &[Point]) -> f64 {
    let next = points.iter().cycle().skip(1);
    let twice: f64 = (points.iter().zip(next))
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum();
    twice.abs() / 2.0
}

/// What the convex polygons `a` and `b` share
fn overlap(a: &[Point], b: &[Point]) -> Vec<Point> {
    let apart = |a: &[Point], b: &[Point]| match (bounds(a), bounds(b)) {
        (Some(a), Some(b)) => !a.overlaps(b),
        _ => true,
    };
    if apart(a, b) {
        return Vec::new();
    }
    let next = b.iter().cycle().skip(1);
    let turn: f64 = (b.iter().zip(next.clone()))
        .map(|(p, q)| p.x * q.y - q.x * p.y)
        .sum();
    let mut left = a.to_vec();
    for (p, q) in b.iter().zip(next) {
        let inside = |at: &Point| (*q - *p).cross(*at - *p) * turn.signum();
        left = clip(&left, inside, |a, b, t| a.lerp(*b, t));
    }
    left
}

/// The pieces from the back: each after those it is in front of, else in the order of the page.
/// `None` when there is no such order
fn by_overlap(pieces: &[Piece]) -> Option<Vec<usize>> {
    let mut behind = vec![Vec::new(); pieces.len()];
    for (i, a) in pieces.iter().enumerate() {
        for (j, b) in pieces.iter().enumerate().skip(i + 1) {
            match a.against(b)? {
                1 => behind[i].push(j),
                -1 => behind[j].push(i),
                _ => {}
            }
        }
    }
    let mut left: Vec<usize> = (0..pieces.len()).collect();
    let mut out = Vec::with_capacity(pieces.len());
    while !left.is_empty() {
        let free = |i: &usize| behind[*i].iter().all(|j| out.contains(j));
        let at = left.iter().position(free)?;
        out.push(left.remove(at));
    }
    Some(out)
}

fn by_middle(pieces: &[Piece]) -> Vec<usize> {
    let middle =
        |piece: &Piece| piece.points.iter().map(|p| p[2]).sum::<f64>() / piece.points.len() as f64;
    let mut out: Vec<usize> = (0..pieces.len()).collect();
    out.sort_by(|a, b| middle(&pieces[*a]).total_cmp(&middle(&pieces[*b])));
    out
}

/// The pieces from the back, cut where one goes through another: the first cuts the rest into what
/// is behind it and what is in front of it. `None` when that makes `more` pieces than there are
fn split(mut pieces: Vec<Piece>, more: &mut usize, out: &mut Vec<Piece>) -> Option<()> {
    if pieces.is_empty() {
        return Some(());
    }
    let first = pieces.remove(0);
    let (mut above, mut below) = (Vec::new(), Vec::new());
    let mut level = vec![first.clone()];
    let nearer_above = first.normal[2] > 0.0;
    for piece in pieces {
        let heights: Vec<f64> = piece.points.iter().map(|p| first.above(p)).collect();
        let most = heights.iter().copied().fold(f64::MIN, f64::max);
        let least = heights.iter().copied().fold(f64::MAX, f64::min);
        if most <= TOUCHING && least >= -TOUCHING {
            level.push(piece);
        } else if least >= -TOUCHING {
            above.push(piece);
        } else if most <= TOUCHING {
            below.push(piece);
        } else {
            *more = more.checked_sub(1)?;
            // the further part goes on a little under the nearer one, so that nothing shows
            // through between them
            let slant = 1.0 - dot(&first.normal, &piece.normal).powi(2);
            let further = slant.max(0.0).sqrt();
            let part = |side: f64, further: f64| {
                let between = |a: &[f64; 3], b: &[f64; 3], t: f64| {
                    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
                };
                Piece {
                    points: clip(&piece.points, |p| first.above(p) * side + further, between),
                    whole: false,
                    ..piece.clone()
                }
            };
            let (over, under) = match nearer_above {
                true => (0.0, further),
                false => (further, 0.0),
            };
            above.push(part(1.0, over));
            below.push(part(-1.0, under));
        }
    }
    let (back, front) = match nearer_above {
        true => (below, above),
        false => (above, below),
    };
    split(back, more, out)?;
    out.append(&mut level);
    split(front, more, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, z: f64) -> Vec<[f64; 3]> {
        vec![
            [x, 0.0, z],
            [x + 10.0, 0.0, z],
            [x + 10.0, 10.0, z],
            [x, 10.0, z],
        ]
    }

    /// From `z` on the left to `to` on the right
    fn slope(z: f64, to: f64) -> Vec<[f64; 3]> {
        vec![
            [0.0, 0.0, z],
            [10.0, 0.0, to],
            [10.0, 10.0, to],
            [0.0, 10.0, z],
        ]
    }

    fn planes(placed: Option<Vec<Placed>>) -> Vec<usize> {
        placed
            .unwrap()
            .into_iter()
            .map(|(plane, _)| plane)
            .collect()
    }

    #[test]
    fn nearer_planes_paint_later() {
        assert_eq!(order(vec![square(0.0, 0.0), square(0.0, 5.0)]), None);
        assert_eq!(order(vec![square(0.0, 0.0), square(3.0, 0.0)]), None);
        // apart from each other, the order of the page is as good
        assert_eq!(order(vec![square(0.0, 5.0), square(10.0, 0.0)]), None);
        assert_eq!(
            planes(order(vec![square(0.0, 5.0), square(3.0, 0.0)])),
            [1, 0]
        );
        let three = vec![square(0.0, 9.0), square(0.0, 1.0), square(0.0, 4.0)];
        assert_eq!(planes(order(three)), [1, 2, 0]);
    }

    #[test]
    fn a_plane_seen_from_its_edge_is_left_out() {
        let edge = vec![
            [5.0, 0.0, 0.0],
            [5.0, 0.0, 9.0],
            [5.0, 10.0, 9.0],
            [5.0, 10.0, 0.0],
        ];
        assert_eq!(planes(order(vec![square(0.0, 0.0), edge])), [0]);
    }

    #[test]
    fn planes_that_go_through_each_other_are_cut() {
        let placed = order(vec![slope(-5.0, 5.0), slope(5.0, -5.0)]).unwrap();
        let parts: Vec<_> = placed
            .iter()
            .map(|(plane, part)| (*plane, part.is_some()))
            .collect();
        assert_eq!(parts, [(1, true), (0, false), (1, true)]);
        let (back, front) = (placed[0].1.as_ref().unwrap(), placed[2].1.as_ref().unwrap());
        // the right half of the second one is further, and goes on a little to the left
        let back = bounds(back).unwrap();
        assert!(
            back.x0 > 3.0 && back.x0 < 5.0 && back.x1 == 10.0,
            "{back:?}"
        );
        let front = bounds(front).unwrap();
        assert!(
            front.x0 == 0.0 && (front.x1 - 5.0).abs() < 1e-9,
            "{front:?}"
        );
    }

    #[test]
    fn planes_that_would_be_cut_too_often_are_not_cut() {
        // walls across and along, turned a little so that they are seen: each cuts all others
        let wall = |i: u32, along: bool| {
            let at = f64::from(i) * 10.0;
            let turn = |[x, y, z]: [f64; 3]| match along {
                true => [x + z * 0.1, y, z],
                false => [y, x + z * 0.1, z],
            };
            [
                [at, 0.0, 0.0],
                [at, 400.0, 0.0],
                [at, 400.0, 400.0],
                [at, 0.0, 400.0],
            ]
            .map(turn)
            .to_vec()
        };
        let few: Vec<_> = (0..4)
            .flat_map(|i| [wall(i, true), wall(i, false)])
            .collect();
        let few = order(few).unwrap();
        assert!(few.iter().any(|(_, part)| part.is_some()));
        let many: Vec<_> = (0..32)
            .flat_map(|i| [wall(i, true), wall(i, false)])
            .collect();
        assert_eq!(order(many), None, "all their middles are as far");
    }

    #[test]
    fn many_planes_go_by_their_middles() {
        let stack: Vec<_> = (0..100).map(|i| square(0.0, f64::from(100 - i))).collect();
        let expected: Vec<usize> = (0..100).rev().collect();
        assert_eq!(planes(order(stack)), expected);
    }
}
