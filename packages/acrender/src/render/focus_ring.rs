//! acrender: the shape of a focus ring (`outline-style: auto`) round several boxes (the pieces of
//! a wrapped inline element), as Blink's `PaintSingleFocusRing` makes it: the boundary of the
//! union of the boxes (`SkRegion::getBoundaryPath`), its corners rounded by Skia's corner path
//! effect where the radius is the same at every corner, else by `AddCornerRadiiToPath`.

use kurbo::{BezPath, Point, Rect, Vec2};

use crate::kurbo_css::NonUniformRoundedRectRadii;

/// The boundary of the union of `rects` as closed contours of their corners, each clockwise on
/// the page (y down: along the top left to right), the area to the right of each edge; the
/// contours of holes run the other way. Empty rects take no part.
///
/// A sweep down the page over the rects' tops and bottoms, with a count of the rects over each
/// slab between two of their sides ([`Cover`]). Where a rect starts, the parts of it nothing
/// covered yet are tops; where one stops, the parts of it nothing covers any more are bottoms;
/// and at the ends of those the sides of the union start and stop, each side one edge however
/// many tops and bottoms pass it. It costs O((n + c) log n) for n rects and c corners of their
/// union: what is covered over and over, or goes on down the page unchanged, costs nothing.
pub(super) fn region_contours(rects: &[Rect]) -> Vec<Vec<Point>> {
    swept(rects).0
}

/// [`region_contours`], with the steps it took: the nodes of the tree it visited and the edges it
/// followed round, so that its cost can be bounded by its work rather than by the clock.
fn swept(rects: &[Rect]) -> (Vec<Vec<Point>>, usize) {
    use acdom::maps::HashMap;
    let rects: Vec<Rect> = rects
        .iter()
        .copied()
        .filter(|r| r.width() > 0.0 && r.height() > 0.0)
        .collect();
    // the x of the rects' sides, a slab between each two
    let mut xs: Vec<f64> = rects.iter().flat_map(|r| [r.x0, r.x1]).collect();
    xs.sort_by(f64::total_cmp);
    xs.dedup();
    let side = |x: f64| xs.partition_point(|&at| at < x);
    let mut cover = Cover::new(xs.len().saturating_sub(1));
    // where rects start and stop, down the page (stops before starts at the same y)
    let mut events: Vec<(f64, bool, usize)> = rects
        .iter()
        .enumerate()
        .flat_map(|(k, r)| [(r.y0, true, k), (r.y1, false, k)])
        .collect();
    events.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    // the edges, by the corner each leaves from (`f64::to_bits` of x and y)
    let mut next: HashMap<(u64, u64), Vec<Point>> = HashMap::default();
    let bits = |p: Point| (p.x.to_bits(), p.y.to_bits());
    let mut edge = |from: Point, to: Point| next.entry(bits(from)).or_default().push(to);
    // the sides of the union going on down the page, by their x's index: since when, and whether
    // the union is to their right (a left side, run up the page) or left (a right side, down)
    let mut sides: HashMap<usize, (f64, bool)> = HashMap::default();
    let mut e = 0;
    while e < events.len() {
        let y = events[e].0;
        // the slabs bared and covered at `y`, as runs of their indices
        let (mut bared, mut covered) = (Vec::new(), Vec::new());
        while e < events.len() && events[e].0 == y {
            let (_, starts, k) = events[e];
            let (a, b) = (side(rects[k].x0), side(rects[k].x1));
            match starts {
                true => {
                    cover.bare(a, b, &mut covered);
                    cover.add(a, b, 1);
                }
                false => {
                    cover.add(a, b, -1);
                    cover.bare(a, b, &mut bared);
                }
            }
            e += 1;
        }
        bared.sort_unstable();
        covered.sort_unstable();
        // a slab bared by one rect and covered by another at the same y has no edge along it
        for (a, b) in less(&covered, &bared) {
            edge(Point::new(xs[a], y), Point::new(xs[b], y));
        }
        for (a, b) in less(&bared, &covered) {
            edge(Point::new(xs[b], y), Point::new(xs[a], y));
        }
        // the sides change only at the ends of what changed
        let mut ends: Vec<usize> = bared
            .iter()
            .chain(&covered)
            .flat_map(|&(a, b)| [a, b])
            .collect();
        ends.sort_unstable();
        ends.dedup();
        for at in ends {
            let left = at > 0 && cover.covers(at - 1);
            let right = at < cover.slabs && cover.covers(at);
            let now = (left != right).then_some(right);
            if sides.get(&at).map(|&(_, is_left)| is_left) == now {
                continue;
            }
            let x = xs[at];
            if let Some((since, is_left)) = sides.remove(&at) {
                match is_left {
                    true => edge(Point::new(x, y), Point::new(x, since)),
                    false => edge(Point::new(x, since), Point::new(x, y)),
                }
            }
            if let Some(is_left) = now {
                sides.insert(at, (y, is_left));
            }
        }
    }
    // follow the edges round; where two leave one corner (spans touching at a corner only), turn
    // right, keeping each span's own corner
    let mut starts: Vec<(u64, u64)> = next.keys().copied().collect();
    starts.sort_by(|a, b| {
        let (a, b) = (
            (f64::from_bits(a.1), f64::from_bits(a.0)),
            (f64::from_bits(b.1), f64::from_bits(b.0)),
        );
        a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1))
    });
    let mut contours = Vec::new();
    let mut walked = 0;
    for start in starts {
        while next.get(&start).is_some_and(|v| !v.is_empty()) {
            let first = Point::new(f64::from_bits(start.0), f64::from_bits(start.1));
            let mut contour = vec![first];
            let (mut from, mut here) = (None::<Point>, first);
            loop {
                let outs = next
                    .get_mut(&bits(here))
                    .expect("an edge leaves each corner an edge reaches");
                let pick = match (from, outs.len()) {
                    (Some(from), 2..) => {
                        let d = here - from;
                        // a right turn (y down): (dx, dy) -> (-dy, dx)
                        let right = Vec2::new(-d.y, d.x);
                        outs.iter()
                            .position(|to| {
                                let t = *to - here;
                                t.x.signum() == right.x.signum() && t.y.signum() == right.y.signum()
                            })
                            .unwrap_or(0)
                    }
                    _ => 0,
                };
                let to = outs.swap_remove(pick);
                walked += 1;
                (from, here) = (Some(here), to);
                if here == first {
                    break;
                }
                contour.push(here);
            }
            // corners only: drop the points in the middle of a straight run
            let n = contour.len();
            let mut corners: Vec<Point> = (0..n)
                .filter(|&k| {
                    let (a, b, c) = (contour[(k + n - 1) % n], contour[k], contour[(k + 1) % n]);
                    !((a.x == b.x && b.x == c.x) || (a.y == b.y && b.y == c.y))
                })
                .map(|k| contour[k])
                .collect();
            if corners.len() >= 4 {
                // from its top left corner (the topmost, then leftmost), as Skia's region
                // boundaries start
                let first = (0..corners.len())
                    .min_by(|&a, &b| {
                        let (p, q) = (corners[a], corners[b]);
                        p.y.total_cmp(&q.y).then(p.x.total_cmp(&q.x))
                    })
                    .unwrap_or(0);
                corners.rotate_left(first);
                contours.push(corners);
            }
        }
    }
    (contours, cover.steps.get() + walked)
}

/// The runs of `runs` outside every run of `minus` (both sorted and apart).
fn less(runs: &[(usize, usize)], minus: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut first = 0;
    for &(a, b) in runs {
        while minus.get(first).is_some_and(|m| m.1 <= a) {
            first += 1;
        }
        let mut from = a;
        for &(m0, m1) in minus[first..].iter().take_while(|m| m.0 < b) {
            if m0 > from {
                out.push((from, m0));
            }
            from = from.max(m1);
        }
        if from < b {
            out.push((from, b));
        }
    }
    out
}

/// How many rects cover each of `slabs` slabs, as a segment tree: each node counts the rects
/// covering all of its slabs that no node above it counts, and how many of its slabs nothing in
/// it covers.
struct Cover {
    slabs: usize,
    count: Vec<i32>,
    bare: Vec<usize>,
    /// The nodes visited so far.
    steps: std::cell::Cell<usize>,
}

impl Cover {
    fn new(slabs: usize) -> Self {
        let mut cover = Cover {
            slabs,
            count: vec![0; 4 * slabs.max(1)],
            bare: vec![0; 4 * slabs.max(1)],
            steps: std::cell::Cell::new(0),
        };
        cover.build(1, 0, slabs);
        cover
    }

    fn build(&mut self, node: usize, lo: usize, hi: usize) {
        self.bare[node] = hi - lo;
        if hi - lo > 1 {
            let mid = (lo + hi) / 2;
            self.build(2 * node, lo, mid);
            self.build(2 * node + 1, mid, hi);
        }
    }

    /// Counts a rect more (`by` 1) or fewer (-1) over slabs `a..b`.
    fn add(&mut self, a: usize, b: usize, by: i32) {
        self.add_in(1, (0, self.slabs), (a, b), by);
    }

    fn add_in(&mut self, node: usize, (lo, hi): (usize, usize), (a, b): (usize, usize), by: i32) {
        self.step();
        if b <= lo || hi <= a {
            return;
        }
        if a <= lo && hi <= b {
            self.count[node] += by;
        } else {
            let mid = (lo + hi) / 2;
            self.add_in(2 * node, (lo, mid), (a, b), by);
            self.add_in(2 * node + 1, (mid, hi), (a, b), by);
        }
        self.bare[node] = match (self.count[node] > 0, hi - lo) {
            (true, _) => 0,
            (false, 1) => 1,
            (false, _) => self.bare[2 * node] + self.bare[2 * node + 1],
        };
    }

    /// Pushes the runs of slabs in `a..b` nothing covers onto `out`, in order, in time for each
    /// run and the depth of the tree.
    fn bare(&self, a: usize, b: usize, out: &mut Vec<(usize, usize)>) {
        self.bare_in(1, (0, self.slabs), (a, b), out);
    }

    fn bare_in(
        &self,
        node: usize,
        (lo, hi): (usize, usize),
        (a, b): (usize, usize),
        out: &mut Vec<(usize, usize)>,
    ) {
        self.step();
        if b <= lo || hi <= a || self.bare[node] == 0 {
            return;
        }
        if self.bare[node] == hi - lo {
            let (from, to) = (lo.max(a), hi.min(b));
            match out.last_mut() {
                Some(last) if last.1 == from => last.1 = to,
                _ => out.push((from, to)),
            }
            return;
        }
        let mid = (lo + hi) / 2;
        self.bare_in(2 * node, (lo, mid), (a, b), out);
        self.bare_in(2 * node + 1, (mid, hi), (a, b), out);
    }

    fn step(&self) {
        self.steps.set(self.steps.get() + 1);
    }

    /// Whether a rect covers slab `at`.
    fn covers(&self, at: usize) -> bool {
        let (mut node, mut lo, mut hi) = (1, 0, self.slabs);
        loop {
            self.step();
            if self.count[node] > 0 {
                return true;
            }
            if hi - lo == 1 {
                return false;
            }
            let mid = (lo + hi) / 2;
            (node, lo, hi) = match at < mid {
                true => (2 * node, lo, mid),
                false => (2 * node + 1, mid, hi),
            };
        }
    }
}

/// `contour` (corners, closed) with each corner rounded as Skia's `SkCornerPathEffect` rounds it:
/// from `radius` before it to `radius` after it along its sides (half a side where that is
/// shorter), a quadratic curve with the corner its control point
pub(super) fn corner_effect(contour: &[Point], radius: f64) -> BezPath {
    let n = contour.len();
    let step = |a: Point, b: Point| {
        let d = b - a;
        let len = d.hypot();
        match len <= radius * 2.0 {
            true => d * 0.5,
            false => d * (radius / len),
        }
    };
    let mut path = BezPath::new();
    for k in 0..n {
        let (prev, corner, next) = (contour[(k + n - 1) % n], contour[k], contour[(k + 1) % n]);
        let (from, to) = (corner - step(prev, corner), corner + step(corner, next));
        match k {
            0 => path.move_to(from),
            _ => path.line_to(from),
        }
        path.quad_to(corner, to);
    }
    path.close_path();
    path
}

/// `contour` (corners, closed, clockwise) with each corner rounded by its radii as Blink's
/// `AddCornerRadiiToPath` rounds it (by the corner of `radii` the turn makes, of `concave` where the
/// contour turns the other way): each side shortened by the corners at its ends (scaled down to fit, in whole
/// pixels), and a quarter ellipse between
pub(super) fn baked_radii(
    contour: &[Point],
    radii: &NonUniformRoundedRectRadii,
    concave: &NonUniformRoundedRectRadii,
) -> BezPath {
    let n = contour.len();
    // the radii (along x, along y) of the corner `b` coming from `a` and going to `c`
    let corner = |a: Point, b: Point, c: Point| -> Vec2 {
        let radii = match (b - a).cross(c - b) < 0.0 {
            true => concave,
            false => radii,
        };
        if a.x == b.x {
            if a.y == b.y || b.x == c.x {
                return Vec2::ZERO;
            }
            return match (a.y < b.y, b.x < c.x) {
                (true, true) => radii.bottom_left,
                (true, false) => radii.bottom_right,
                (false, true) => radii.top_left,
                (false, false) => radii.top_right,
            };
        }
        if b.x != c.x || b.y == c.y {
            return Vec2::ZERO;
        }
        match (a.x < b.x, b.y < c.y) {
            (true, true) => radii.top_right,
            (true, false) => radii.bottom_right,
            (false, true) => radii.top_left,
            (false, false) => radii.bottom_left,
        }
    };
    // each side `k` (from corner k to corner k + 1), shortened at both ends
    let sides: Vec<(Point, Point)> = (0..n)
        .map(|k| {
            let (prev, start, end, next) = (
                contour[(k + n - 1) % n],
                contour[k],
                contour[(k + 1) % n],
                contour[(k + 2) % n],
            );
            let (c1, c2) = (corner(prev, start, end), corner(start, end, next));
            let vertical = start.x == end.x;
            let (mut a, mut b) = match vertical {
                true => (c1.y, c2.y),
                false => (c1.x, c2.x),
            };
            let length = match vertical {
                true => (end.y - start.y).abs(),
                false => (end.x - start.x).abs(),
            };
            if a + b > length {
                let scale = length / (a + b);
                (a, b) = ((a * scale).floor(), (b * scale).floor());
            }
            // (a line as wide as what it is round leaves sides of no length inside it)
            let toward = match length > 0.0 {
                true => (end - start).normalize(),
                false => Vec2::ZERO,
            };
            (start + toward * a, end - toward * b)
        })
        .collect();
    let mut path = BezPath::new();
    path.move_to(sides[n - 1].1);
    for k in 0..n {
        // a quarter ellipse from the end of the side before to the start of this one, about the
        // corner between (a conic of weight 1/sqrt(2) in Skia; a cubic here)
        let (from, to, at) = (sides[(k + n - 1) % n].1, sides[k].0, contour[k]);
        const K: f64 = 0.552_284_749_830_793_6;
        path.curve_to(from + (at - from) * K, to + (at - to) * K, to);
        path.line_to(sides[k].1);
    }
    path.close_path();
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_box_is_its_four_corners_clockwise() {
        let contours = region_contours(&[Rect::new(1.0, 2.0, 5.0, 4.0)]);
        assert_eq!(
            contours,
            vec![vec![
                Point::new(1.0, 2.0),
                Point::new(5.0, 2.0),
                Point::new(5.0, 4.0),
                Point::new(1.0, 4.0),
            ]]
        );
    }

    #[test]
    fn boxes_apart_are_rings_apart_and_boxes_touching_one_ring() {
        let apart = [
            Rect::new(30.0, 0.0, 100.0, 18.0),
            Rect::new(0.0, 30.0, 40.0, 48.0),
        ];
        assert_eq!(region_contours(&apart).len(), 2);
        // the pieces of a span wrapped in 16px lines of 18px text overlap: one contour of 8
        // corners, a step down the left
        let touching = [
            Rect::new(30.0, 0.0, 100.0, 18.0),
            Rect::new(0.0, 16.0, 40.0, 34.0),
        ];
        let contours = region_contours(&touching);
        assert_eq!(contours.len(), 1, "{contours:?}");
        assert_eq!(
            contours[0],
            vec![
                Point::new(30.0, 0.0),
                Point::new(100.0, 0.0),
                Point::new(100.0, 18.0),
                Point::new(40.0, 18.0),
                Point::new(40.0, 34.0),
                Point::new(0.0, 34.0),
                Point::new(0.0, 16.0),
                Point::new(30.0, 16.0),
            ]
        );
    }

    #[test]
    fn a_ring_round_a_hole_has_a_contour_for_it() {
        let frame = [
            Rect::new(0.0, 0.0, 30.0, 10.0),
            Rect::new(0.0, 20.0, 30.0, 30.0),
            Rect::new(0.0, 0.0, 10.0, 30.0),
            Rect::new(20.0, 0.0, 30.0, 30.0),
        ];
        assert_eq!(region_contours(&frame).len(), 2);
    }

    /// The corners Skia's corner effect rounds: a quadratic each, from `radius` before the corner
    /// to `radius` after it (half a side where that is shorter)
    #[test]
    fn the_corner_effect_curves_each_corner_within_its_sides() {
        use kurbo::{PathEl, Shape as _};
        let contour = [
            Point::new(0.0, 0.0),
            Point::new(20.0, 0.0),
            Point::new(20.0, 4.0),
            Point::new(0.0, 4.0),
        ];
        let path = corner_effect(&contour, 3.0);
        let quads: Vec<(Point, Point)> = path
            .elements()
            .iter()
            .filter_map(|e| match e {
                PathEl::QuadTo(c, p) => Some((*c, *p)),
                _ => None,
            })
            .collect();
        assert_eq!(quads.len(), 4);
        // the first corner, top right: from 3px before it along the top to 2px (half the 4px side)
        // down the right
        assert_eq!(quads[1], (Point::new(20.0, 0.0), Point::new(20.0, 2.0)));
        assert_eq!(path.bounding_box(), Rect::new(0.0, 0.0, 20.0, 4.0));
    }

    /// Blink bakes non-uniform radii in: each corner a quarter ellipse of its own radii, convex or
    /// concave, the sides shortened by them
    #[test]
    fn baked_radii_round_each_corner_by_its_own() {
        use kurbo::Shape as _;
        let contour = region_contours(&[
            Rect::new(30.0, 0.0, 100.0, 18.0),
            Rect::new(0.0, 16.0, 40.0, 34.0),
        ])
        .remove(0);
        let radii = NonUniformRoundedRectRadii {
            top_left: Vec2::new(3.0, 3.0),
            top_right: Vec2::new(6.0, 4.0),
            bottom_right: Vec2::new(3.0, 3.0),
            bottom_left: Vec2::new(3.0, 3.0),
        };
        let path = baked_radii(&contour, &radii, &radii);
        assert_eq!(path.bounding_box(), Rect::new(0.0, 0.0, 100.0, 34.0));
        // the top side runs from the top left corner's radius to the top right's
        let lines: Vec<Point> = path
            .elements()
            .iter()
            .filter_map(|e| match e {
                kurbo::PathEl::LineTo(p) => Some(*p),
                _ => None,
            })
            .collect();
        assert_eq!(lines[0], Point::new(94.0, 0.0), "{lines:?}");
    }

    /// Ten thousand pieces (a span wrapped over ten thousand lines) take a sweep, not a grid of
    /// their every x by every y: apart, a ring each; overlapping a pixel down a staircase, one ring
    /// of four corners a step; each in steps of the tree within a few times its pieces and corners
    /// times its depth (a grid takes thousands of times that)
    #[test]
    fn ten_thousand_pieces_are_ringed_in_a_sweep() {
        const N: usize = 10_000;
        // the steps a sweep takes, bounded by its pieces and corners times the depth of its tree
        let ringed = |rects: &[Rect]| {
            let (contours, steps) = swept(rects);
            let corners: usize = contours.iter().map(Vec::len).sum();
            let depth = (2 * rects.len()).ilog2() as usize + 1;
            let bound = 8 * (rects.len() + corners) * depth;
            assert!(steps <= bound, "{steps} steps, over {bound}");
            contours
        };
        let apart: Vec<Rect> = (0..N)
            .map(|k| {
                let (x, y) = ((k % 7) as f64 * 10.0, k as f64 * 30.0);
                Rect::new(x, y, x + 100.0, y + 18.0)
            })
            .collect();
        let contours = ringed(&apart);
        assert_eq!(contours.len(), N);
        assert!(contours.iter().all(|c| c.len() == 4));
        assert_eq!(contours[1][0], Point::new(10.0, 30.0));
        let stairs: Vec<Rect> = (0..N)
            .map(|k| {
                let (x, y) = (k as f64 * 5.0, k as f64 * 16.0);
                Rect::new(x, y, x + 100.0, y + 18.0)
            })
            .collect();
        let contours = ringed(&stairs);
        assert_eq!(contours.len(), 1);
        // down the right a step a piece, and up the left: four corners each but the ends' two
        assert_eq!(contours[0].len(), 4 * N, "{:?}", &contours[0][..8]);
        assert_eq!(contours[0][0], Point::new(0.0, 0.0));
        assert_eq!(contours[0][1], Point::new(100.0, 0.0));
        // a row of pieces each overlapped by one of a row a little lower: one band of n spans
        // over another, each pair a ring of its own with a step on the right and the left
        let rows: Vec<Rect> = (0..N)
            .flat_map(|k| {
                let x = k as f64 * 20.0;
                [
                    Rect::new(x, 0.0, x + 10.0, 18.0),
                    Rect::new(x + 5.0, 16.0, x + 15.0, 34.0),
                ]
            })
            .collect();
        let contours = ringed(&rows);
        assert_eq!(contours.len(), N);
        assert!(contours.iter().all(|c| c.len() == 8));
        assert_eq!(
            contours[1],
            [
                (20.0, 0.0),
                (30.0, 0.0),
                (30.0, 16.0),
                (35.0, 16.0),
                (35.0, 34.0),
                (25.0, 34.0),
                (25.0, 18.0),
                (20.0, 18.0)
            ]
            .map(Point::from)
        );
        // side by side down the page, each ending lower than the one before: as many bands as
        // pieces, each across all those not ended yet, apart and then overlapping
        let tall = |step: f64| -> Vec<Rect> {
            (0..N)
                .map(|k| {
                    let x = k as f64 * step;
                    Rect::new(x, 0.0, x + 10.0, 1000.0 + k as f64)
                })
                .collect()
        };
        let contours = ringed(&tall(20.0));
        assert_eq!(contours.len(), N);
        assert!(contours.iter().all(|c| c.len() == 4));
        assert_eq!(
            contours[N - 1][2],
            Point::new((N - 1) as f64 * 20.0 + 10.0, 1000.0 + (N - 1) as f64)
        );
        let contours = ringed(&tall(5.0));
        assert_eq!(contours.len(), 1);
        // along the top, down the right, and up the left a step a piece
        assert_eq!(contours[0].len(), 2 * N + 2);
        let right = (N - 1) as f64 * 5.0 + 10.0;
        assert_eq!(
            contours[0][..4],
            [
                (0.0, 0.0),
                (right, 0.0),
                (right, 1000.0 + (N - 1) as f64),
                ((N - 1) as f64 * 5.0, 1000.0 + (N - 1) as f64)
            ]
            .map(Point::from)
        );
        assert_eq!(contours[0][2 * N + 1], Point::new(0.0, 1000.0));
    }
}
