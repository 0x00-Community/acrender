//! `<animateMotion>`: the transform that moves an element along points or a path (SVG animations § 5.13)

use kurbo::{Affine, BezPath, PathEl, Point, Vec2};

use super::super::text::Along;
use super::pace::Place;
use crate::NodeId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Turn {
    /// Degrees
    By(f64),
    Auto,
    AutoReverse,
}

impl Turn {
    pub(super) fn parse(text: Option<&str>) -> Self {
        match text {
            Some("auto") => Self::Auto,
            Some("auto-reverse") => Self::AutoReverse,
            text => Self::By(text.and_then(super::super::units::number).unwrap_or(0.0)),
        }
    }

    fn radians(self, way: f64) -> f64 {
        match self {
            Self::By(degrees) => degrees.to_radians(),
            Self::Auto => way,
            Self::AutoReverse => way + std::f64::consts::PI,
        }
    }
}

/// Where on a path
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Spot {
    /// At this part of its length
    Along(f64),
    /// At the end of the command that has this part of the time, each having as much
    Share(f64),
    /// At the end of this command
    Command(usize),
}

/// A path that something moves along
pub(crate) struct Track {
    along: Along,
    /// where each command ends
    points: Vec<Point>,
}

impl Track {
    pub(super) fn new(path: &BezPath) -> Option<Self> {
        let mut start = Point::ZERO;
        let mut points = Vec::new();
        for element in path.elements() {
            points.push(match *element {
                PathEl::MoveTo(p) => {
                    start = p;
                    p
                }
                PathEl::LineTo(p) | PathEl::QuadTo(_, p) | PathEl::CurveTo(_, _, p) => p,
                PathEl::ClosePath => start,
            });
        }
        let is_one = !points.is_empty() && path.is_finite();
        is_one.then(|| Self {
            along: Along::new(path, false, |_| 0.0),
            points,
        })
    }

    /// The place, and the direction there
    fn at(&self, spot: Spot) -> (Vec2, f64) {
        let on = |index: usize| {
            let last = self.points.len() - 1;
            let index = index.min(last);
            let (from, to) = (self.points[index.saturating_sub(1)], self.points[index]);
            (
                to.to_vec2(),
                if index == 0 { 0.0 } else { (to - from).atan2() },
            )
        };
        match spot {
            Spot::Along(part) => {
                let place = self.along.at(part.clamp(0.0, 1.0) * self.along.length);
                match place {
                    Some(place) => {
                        let [a, b, ..] = place.as_coeffs();
                        (place.translation(), b.atan2(a))
                    }
                    None => (self.points[0].to_vec2(), 0.0),
                }
            }
            Spot::Command(index) => on(index),
            Spot::Share(part) => {
                let count = self.points.len();
                on(((part * count as f64) as usize).min(count - 1))
            }
        }
    }

    fn end(&self) -> Vec2 {
        self.points.last().map_or(Vec2::ZERO, |p| p.to_vec2())
    }
}

/// One animation of the motion of an element
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Motion {
    pub(super) way: Way,
    pub(super) turn: Turn,
    /// Whether it goes on from the ones under it
    pub(super) adds: bool,
    /// How many times the end is added
    pub(super) repeats: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Way {
    /// At `at`, on the way from the one place to the other
    Points {
        at: Vec2,
        from: Vec2,
        to: Vec2,
        end: Vec2,
    },
    /// On the outline of the element an `<mpath>` names
    Element(NodeId, Spot),
    /// On a path of its own
    Path(std::sync::Arc<Track>, Spot),
}

impl std::fmt::Debug for Track {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Track({} points)", self.points.len())
    }
}

impl PartialEq for Track {
    fn eq(&self, other: &Self) -> bool {
        self.points == other.points && self.along.length == other.along.length
    }
}

/// The spot on a path at `place` of `count`, between keyed points if there are some
pub(super) fn spot(place: Place, points: Option<&[f64]>, count: usize, discrete: bool) -> Spot {
    if let Some(points) = points {
        let (from, to) = (points[place.from], points[place.to]);
        return Spot::Along(from + (to - from) * place.part);
    }
    if discrete {
        return Spot::Command(place.from);
    }
    let last = count.saturating_sub(1).max(1);
    Spot::Along((place.from as f64 + place.part) / last as f64)
}

/// The transform of an element that `motions` move, the lowest first; `outline` is the outline of an
/// element in the user space it is moved in
pub(crate) fn transform(
    motions: &[Motion],
    mut outline: impl FnMut(NodeId) -> Option<BezPath>,
) -> Affine {
    let mut out = Affine::IDENTITY;
    let first = motions.iter().rposition(|motion| !motion.adds).unwrap_or(0);
    for motion in &motions[first..] {
        let track = |track: &Track, spot| {
            let (at, way) = track.at(spot);
            (at, way, track.end())
        };
        let (at, way, end) = match &motion.way {
            Way::Points { at, from, to, end } => (*at, (*to - *from).atan2(), *end),
            Way::Path(path, spot) => track(path, *spot),
            Way::Element(element, spot) => {
                let Some(path) = outline(*element).as_ref().and_then(Track::new) else {
                    continue;
                };
                track(&path, *spot)
            }
        };
        let at = at + end * f64::from(motion.repeats);
        let own = Affine::translate(at) * Affine::rotate(motion.turn.radians(way));
        out = if motion.adds { out * own } else { own };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(path: &str) -> Track {
        Track::new(&BezPath::from_svg(path).unwrap()).unwrap()
    }

    #[test]
    fn a_track_has_places_along_it_and_the_ends_of_its_commands() {
        let square = track("M0 0H100V100Z");
        assert_eq!(square.at(Spot::Along(0.0)), (Vec2::ZERO, 0.0));
        assert_eq!(square.at(Spot::Command(1)).0, Vec2::new(100.0, 0.0));
        assert_eq!(square.at(Spot::Command(3)).0, Vec2::ZERO);
        let (at, way) = track("M10 0V100").at(Spot::Along(0.5));
        assert!((at - Vec2::new(10.0, 50.0)).hypot() < 1e-6);
        assert!((way - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
        assert_eq!(
            track("M7 8").at(Spot::Along(0.5)),
            (Vec2::new(7.0, 8.0), 0.0)
        );
        assert!(Track::new(&BezPath::new()).is_none());
    }

    #[test]
    fn motions_replace_or_go_on_from_one_another() {
        let points = |to: f64, adds, repeats| Motion {
            way: Way::Points {
                at: Vec2::new(to, 0.0),
                from: Vec2::ZERO,
                to: Vec2::new(0.0, 9.0),
                end: Vec2::new(1.0, 0.0),
            },
            turn: if adds { Turn::Auto } else { Turn::By(0.0) },
            adds,
            repeats,
        };
        let of = |motions: &[Motion]| transform(motions, |_| None).translation();
        assert_eq!(
            of(&[points(5.0, false, 0), points(7.0, false, 2)]),
            Vec2::new(9.0, 0.0)
        );
        assert_eq!(
            of(&[points(5.0, false, 0), points(7.0, true, 0)]),
            Vec2::new(12.0, 0.0)
        );
    }
}
