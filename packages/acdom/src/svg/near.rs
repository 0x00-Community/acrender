//! Whether a point is on a stroke, worked out from the parts of the path that come near it: the outline
//! of a whole stroke can be a thousand times what is written, with a short dash on a long path

use kurbo::{
    BezPath, ParamCurve as _, ParamCurveArclen as _, PathEl, PathSeg, Point, Rect, Stroke,
};

use super::shape::reach;

/// How far an outline may be off
const TOLERANCE: f64 = 0.05;

/// The same for lengths along the path, which move the dashes
const ACCURACY: f64 = 1e-6;

/// How many dashes are looked at for a point; when there are more so near to it, it is on one
const MOST_DASHES: f64 = 4096.0;

/// How often a segment is cut in two for the part of it near the point
const MOST_CUTS: u32 = 40;

pub(super) fn is_on_stroke(path: &BezPath, stroke: &Stroke, p: Point) -> bool {
    let period: f64 = stroke.dash_pattern.iter().sum();
    let mut near = Near {
        p,
        stroke,
        reach: reach(stroke),
        density: match period > 0.0 {
            true => stroke.dash_pattern.len() as f64 / period,
            false => 0.0,
        },
        left: MOST_DASHES,
    };
    let (mut start, mut last) = (Point::ORIGIN, Point::ORIGIN);
    let mut subpath: Vec<PathSeg> = Vec::new();
    for element in path.elements() {
        match *element {
            PathEl::MoveTo(to) => {
                if near.is_on(&subpath, false) {
                    return true;
                }
                subpath.clear();
                (start, last) = (to, to);
            }
            PathEl::LineTo(to) => {
                subpath.push(kurbo::Line::new(last, to).into());
                last = to;
            }
            PathEl::QuadTo(a, to) => {
                subpath.push(kurbo::QuadBez::new(last, a, to).into());
                last = to;
            }
            PathEl::CurveTo(a, b, to) => {
                subpath.push(kurbo::CubicBez::new(last, a, b, to).into());
                last = to;
            }
            PathEl::ClosePath => {
                if last != start {
                    subpath.push(kurbo::Line::new(last, start).into());
                }
                if near.is_on(&subpath, true) {
                    return true;
                }
                subpath.clear();
                last = start;
            }
        }
    }
    near.is_on(&subpath, false)
}

struct Near<'a> {
    p: Point,
    stroke: &'a Stroke,
    reach: f64,
    /// dashes and gaps in a unit of length, none for a solid stroke
    density: f64,
    /// how many more of them may be looked at
    left: f64,
}

/// A part of a subpath, all of it near the point
#[derive(Default)]
struct Run {
    path: BezPath,
    /// where along the subpath it starts and how long it is
    from: f64,
    length: f64,
}

impl Run {
    fn push(&mut self, segment: PathSeg, from: f64, length: f64) {
        if self.path.is_empty() {
            self.path.move_to(segment.start());
            self.from = from;
        }
        self.path.push(segment.as_path_el());
        self.length += length;
    }
}

impl Near<'_> {
    /// Whether the stroke of `segment`, its caps and joins included, may be at the point
    fn has(&self, segment: &PathSeg) -> bool {
        let area = match segment {
            PathSeg::Line(l) => Rect::from_points(l.p0, l.p1),
            PathSeg::Quad(q) => Rect::from_points(q.p0, q.p1).union_pt(q.p2),
            PathSeg::Cubic(c) => Rect::from_points(c.p0, c.p1).union_pt(c.p2).union_pt(c.p3),
        };
        let area = area.inflate(self.reach, self.reach);
        // (its edges are in it)
        (area.x0..=area.x1).contains(&self.p.x) && (area.y0..=area.y1).contains(&self.p.y)
    }

    fn is_on(&mut self, subpath: &[PathSeg], closed: bool) -> bool {
        if !subpath.iter().any(|segment| self.has(segment)) {
            return false;
        }
        if self.density > 0.0 {
            return self.is_on_dashes(subpath, closed);
        }
        let Some(far) = subpath.iter().position(|segment| !self.has(segment)) else {
            return self.covers(&whole(subpath, closed));
        };
        // Where a run of near segments ends, the next one is not near, and with it the point they
        // share: the cap the run gets there does not reach the point. From a segment that is not near
        // on, no run goes over where a closed subpath starts
        let first = if closed { far } else { 0 };
        let (before, after) = subpath.split_at(first);
        let mut run = Run::default();
        for segment in after.iter().chain(before) {
            if self.has(segment) {
                run.push(*segment, 0.0, 0.0);
            } else if self.covers(&std::mem::take(&mut run)) {
                return true;
            }
        }
        self.covers(&run)
    }

    fn is_on_dashes(&mut self, subpath: &[PathSeg], closed: bool) -> bool {
        let ends = [subpath.first(), subpath.last()];
        let over_start = closed && ends.iter().flatten().all(|segment| self.has(segment));
        if over_start {
            // a dash may go on where the subpath is closed, with a join
            let length: f64 = subpath.iter().map(|s| s.arclen(ACCURACY)).sum();
            if length * self.density <= self.left {
                return self.covers(&Run {
                    length,
                    ..whole(subpath, closed)
                });
            }
        }
        let mut at = 0.0;
        let mut run = Run::default();
        for segment in subpath {
            if self.walk(*segment, &mut at, &mut run, MOST_CUTS) {
                return true;
            }
        }
        self.covers(&run)
    }

    /// Adds the parts of `segment`, which starts `at` along its subpath, that are near to `run`;
    /// whether the point is on what that was before it ended
    fn walk(&mut self, segment: PathSeg, at: &mut f64, run: &mut Run, cuts: u32) -> bool {
        let length = segment.arclen(ACCURACY);
        if !self.has(&segment) {
            *at += length;
            return self.covers(&std::mem::take(run));
        }
        if cuts > 0 && length > 4.0 * self.reach && length * self.density > 16.0 {
            let (a, b) = segment.subdivide();
            return self.walk(a, at, run, cuts - 1) || self.walk(b, at, run, cuts - 1);
        }
        run.push(segment, *at, length);
        *at += length;
        false
    }

    /// Whether the stroke of `run` is at the point
    fn covers(&mut self, run: &Run) -> bool {
        use kurbo::Shape as _;
        if run.path.is_empty() {
            return false;
        }
        // (its pattern is gone through for where the first dash is)
        let pattern = self.stroke.dash_pattern.len() as f64;
        let dashes = run.length * self.density + pattern;
        let stroke = if pattern > 0.0 && dashes <= self.left {
            self.left -= dashes;
            let from = self.stroke.dash_offset + run.from;
            self.stroke
                .clone()
                .with_dashes(from, self.stroke.dash_pattern.clone())
        } else {
            Stroke {
                dash_pattern: kurbo::Dashes::default(),
                ..*self.stroke
            }
        };
        let options = kurbo::StrokeOpts::default();
        kurbo::stroke(&run.path, &stroke, &options, TOLERANCE).winding(self.p) != 0
    }
}

fn whole(subpath: &[PathSeg], closed: bool) -> Run {
    let mut run = Run::default();
    for segment in subpath {
        run.push(*segment, 0.0, 0.0);
    }
    if closed && !run.path.is_empty() {
        run.path.close_path();
    }
    run
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{Cap, Join, Shape as _};

    /// What the outline of the whole stroke says
    fn by_outline(path: &BezPath, stroke: &Stroke, p: Point) -> bool {
        let options = kurbo::StrokeOpts::default();
        kurbo::stroke(path, stroke, &options, TOLERANCE).winding(p) != 0
    }

    fn strokes() -> Vec<Stroke> {
        let solid = || Stroke::new(6.0).with_caps(Cap::Butt);
        vec![
            solid(),
            solid().with_caps(Cap::Square).with_join(Join::Miter),
            solid().with_caps(Cap::Round).with_join(Join::Round),
            solid().with_dashes(0.0, [9.0, 5.0]),
            solid().with_caps(Cap::Square).with_dashes(4.0, [9.0, 11.0]),
            solid()
                .with_join(Join::Bevel)
                .with_dashes(30.0, [40.0, 7.0, 3.0, 7.0]),
        ]
    }

    #[test]
    fn a_point_is_on_a_stroke_when_it_is_in_its_outline() {
        let paths = [
            "M10 10 H90 V90 H10 Z",
            "M10 10 H90 V90 H10 Z L50 50",
            "M10 10 L90 20 L15 30 L80 90 M20 80 L40 60 L60 95",
            "M10 50 C10 -20 90 120 90 50 S50 20 50 60 Z",
            "M10 50 Q50 0 90 50 T20 90",
            "M20 20 L80 20 L80 20 L80 80 L20 20",
        ];
        for text in paths {
            let path = BezPath::from_svg(text).unwrap();
            for stroke in strokes() {
                let mut off = 0;
                for i in 0..33 {
                    for j in 0..33 {
                        let p = Point::new(3.0 * f64::from(i) + 0.37, 3.0 * f64::from(j) + 0.41);
                        off += u32::from(
                            is_on_stroke(&path, &stroke, p) != by_outline(&path, &stroke, p),
                        );
                    }
                }
                // (curves are cut elsewhere, and their outlines are off by the tolerance)
                assert!(off <= 1, "{off} points differ: {text} {stroke:?}");
            }
        }
    }

    #[test]
    fn a_short_dash_on_a_long_path_is_looked_at_only_near_the_point() {
        let path = BezPath::from_svg("M0 0 H1000000 V10 H0").unwrap();
        let stroke = Stroke::new(2.0)
            .with_caps(Cap::Butt)
            .with_dashes(0.0, [1.0, 1.0]);
        let on = |x: f64, y: f64| is_on_stroke(&path, &stroke, Point::new(x, y));
        assert!(on(500_000.5, 0.5));
        assert!(!on(500_001.5, 0.5));
        // the way back starts 1000010 along
        assert!(on(499_999.5, 10.5));
        assert!(!on(499_998.5, 10.5));
        assert!(!on(500_000.5, 5.0));
        // a long pattern is work for each part of the path that is near
        let long = stroke.clone().with_dashes(0.0, vec![1.0; 200_000]);
        let comb = BezPath::from_svg(&format!("M0 0{}", "h2v900h2v-900".repeat(2_000))).unwrap();
        let start = std::time::Instant::now();
        is_on_stroke(&comb, &long, Point::new(4_001.0, 450.0));
        is_on_stroke(
            &comb,
            &long.clone().with_dashes(0.0, vec![1e-3; 200_000]),
            Point::new(1.0, 0.5),
        );
        assert!(start.elapsed().as_secs() < 10);
        // so many that the gaps are not seen
        let dense = stroke.clone().with_dashes(0.0, [1e-5, 1e-5]);
        assert!(is_on_stroke(&path, &dense, Point::new(500_000.0, 0.5)));
    }
}
