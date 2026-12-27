//! acrender: how far along a path what is on it is: the text of a `<textPath>`, a box with an `offset-path`

use kurbo::{
    Affine, BezPath, ParamCurve as _, ParamCurveArclen as _, ParamCurveDeriv as _, PathSeg, Point,
    Vec2,
};

/// How exactly lengths are measured, as a fraction of the path's size
const ACCURACY: f64 = 1e-5;

pub(crate) struct Along {
    /// the segments that have a length, each with how far along it starts and its length
    segments: Vec<(PathSeg, f64, f64)>,
    pub length: f64,
    accuracy: f64,
    /// `side="right"`: the text runs backwards
    backwards: bool,
    /// where the text starts
    pub offset: f64,
}

impl Along {
    pub fn new(path: &BezPath, backwards: bool, offset: impl FnOnce(f64) -> f64) -> Self {
        use kurbo::Shape as _;
        let size = path.bounding_box().size();
        let accuracy = (size.width.max(size.height) * ACCURACY).max(f64::MIN_POSITIVE);
        let mut length = 0.0;
        let mut segments = Vec::new();
        for segment in path.segments() {
            let own = segment.arclen(accuracy);
            if own > 0.0 && own.is_finite() {
                segments.push((segment, length, own));
                length += own;
            }
        }
        Self {
            segments,
            length,
            accuracy,
            backwards,
            offset: offset(length),
        }
    }

    /// Where the path is `distance` along it, its x axis in the text's direction; `None` past its ends
    pub fn at(&self, distance: f64) -> Option<Affine> {
        if !(0.0..=self.length).contains(&distance) {
            return None;
        }
        let distance = match self.backwards {
            true => self.length - distance,
            false => distance,
        };
        let index = self
            .segments
            .partition_point(|(_, start, length)| start + length < distance);
        let (segment, start, length) = self.segments.get(index).or(self.segments.last())?;
        let along = (distance - start).clamp(0.0, *length);
        let t = segment.inv_arclen(along, self.accuracy).clamp(0.0, 1.0);
        let mut turn = direction(segment, t).atan2();
        if self.backwards {
            turn += std::f64::consts::PI;
        }
        let at: Point = segment.eval(t);
        Some(Affine::translate(at.to_vec2()) * Affine::rotate(turn))
    }

    /// Where text after it goes on
    #[cfg(feature = "svg")]
    pub fn end(&self) -> Point {
        let last = match self.backwards {
            true => self.segments.first().map(|(s, ..)| s.eval(0.0)),
            false => self.segments.last().map(|(s, ..)| s.eval(1.0)),
        };
        last.unwrap_or_default()
    }
}

/// The direction of `segment` at `t`; where control points coincide with an end, of what is next to it
fn direction(segment: &PathSeg, t: f64) -> Vec2 {
    let at = |t: f64| match segment {
        PathSeg::Line(line) => line.p1 - line.p0,
        PathSeg::Quad(quad) => quad.deriv().eval(t).to_vec2(),
        PathSeg::Cubic(cubic) => cubic.deriv().eval(t).to_vec2(),
    };
    let own = at(t);
    if own.hypot2() > 0.0 {
        return own;
    }
    const NEXT: f64 = 1e-4;
    at(if t < 0.5 { t + NEXT } else { t - NEXT })
}
