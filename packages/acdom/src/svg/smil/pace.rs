//! Which of an animation's values it is between, and how far, at a part of its simple duration
//! (SMIL 3.0 § 6.3)

use super::super::units::only_numbers;
use super::clock::is_space;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Calc {
    Discrete,
    Linear,
    Paced,
    Spline,
}

/// The control points of a curve from (0, 0) to (1, 1)
type Curve = [f64; 4];

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Pace {
    pub(super) calc: Calc,
    /// When each value is there; empty if all take as long
    times: Vec<f64>,
    curves: Vec<Curve>,
    /// Whether a value stays until after the moment the next one is due, not until it (Chrome 159: `from`
    /// and `to` of what has nothing between two values)
    pub(super) lingers: bool,
}

/// Between the values `from` and `to` of a list, `part` of the way
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub(super) from: usize,
    pub(super) to: usize,
    pub(super) part: f64,
}

impl Place {
    fn on(index: usize) -> Self {
        Self {
            from: index,
            to: index,
            part: 0.0,
        }
    }
}

/// The numbers of a list with semicolons, which are from 0 to 1; one may be after the last
pub(super) fn portions(list: &str) -> Option<Vec<f64>> {
    let list = list.trim_matches(is_space);
    let list = list.strip_suffix(';').unwrap_or(list);
    let items = list.split(';').map(|item| {
        let number = super::super::units::number(item.trim_matches(is_space));
        number.filter(|number| (0.0..=1.0).contains(number))
    });
    items.collect()
}

impl Pace {
    /// From the attributes of an animation of `count` values, or of keyed points; nothing if they do not
    /// go together, in which case the animation has no effect
    pub(super) fn read<'a>(
        attr: impl Fn(&str) -> Option<&'a str>,
        usual: Calc,
        count: usize,
        keyed: bool,
    ) -> Option<Self> {
        let calc = match attr("calcMode") {
            Some("discrete") => Calc::Discrete,
            Some("linear") => Calc::Linear,
            Some("paced") => Calc::Paced,
            Some("spline") => Calc::Spline,
            _ => usual,
        };
        let mut pace = Self {
            calc,
            times: Vec::new(),
            curves: Vec::new(),
            lingers: false,
        };
        let times = attr("keyTimes").filter(|_| calc != Calc::Paced || keyed);
        if let Some(times) = times {
            pace.times = portions(times)?;
            let first = *pace.times.first()? == 0.0;
            let last = calc == Calc::Discrete || *pace.times.last()? == 1.0;
            if !first || !last || !pace.times.is_sorted() || pace.times.len() != count {
                return None;
            }
        }
        if calc == Calc::Spline {
            let list = attr("keySplines")?.trim_matches(is_space);
            let list = list.strip_suffix(';').unwrap_or(list);
            pace.curves = list.split(';').map(curve).collect::<Option<_>>()?;
            if pace.curves.len() + 1 != count {
                return None;
            }
        }
        Some(pace)
    }

    /// Where it is at `part` of the simple duration in a list of `count` values, which are `steps` apart
    /// when the pace is even
    pub(super) fn at(&self, part: f64, count: usize, steps: Option<&[f64]>) -> Place {
        let last = count.saturating_sub(1);
        if part >= 1.0 || last == 0 {
            return Place::on(last);
        }
        let paced = steps.filter(|_| self.calc == Calc::Paced && self.times.is_empty());
        let times: Option<Vec<f64>> = match paced {
            Some(steps) => {
                let whole: f64 = steps.iter().sum();
                let mut at = 0.0;
                let times = steps.iter().map(|step| {
                    at += step;
                    at / whole
                });
                (whole > 0.0).then(|| std::iter::once(0.0).chain(times).collect())
            }
            None => (!self.times.is_empty()).then(|| self.times.clone()),
        };
        let index = match &times {
            Some(times) => times.partition_point(|&time| time <= part).max(1) - 1,
            None if self.calc == Calc::Discrete && self.lingers => {
                ((part * count as f64).ceil() as usize).saturating_sub(1)
            }
            None if self.calc == Calc::Discrete => (part * count as f64) as usize,
            None => (part * last as f64) as usize,
        };
        if self.calc == Calc::Discrete {
            return Place::on(index.min(last));
        }
        let from = index.min(last - 1);
        let (start, end) = match &times {
            Some(times) => (times[from], times[from + 1]),
            None => (from as f64 / last as f64, (from + 1) as f64 / last as f64),
        };
        let part = match end > start {
            true => ((part - start) / (end - start)).clamp(0.0, 1.0),
            false => 1.0,
        };
        let curve = self.curves.get(from);
        Place {
            from,
            to: from + 1,
            part: curve.map_or(part, |curve| eased(curve, part)),
        }
    }

    /// Where it is at another value than at `part`, in a list of `count` ones: at `part` when it is between two
    pub(super) fn next_step(&self, part: f64, count: usize) -> Option<f64> {
        if self.calc != Calc::Discrete {
            return (count > 1).then_some(part);
        }
        if !self.times.is_empty() {
            return self.times.iter().copied().find(|&time| time > part);
        }
        // (a value that lingers is there at the moment the next one is due)
        let steps = part * count as f64;
        let next = match self.lingers {
            true => steps.ceil().max(1.0),
            false => steps.floor() + 1.0,
        };
        (next < count as f64).then(|| next / count as f64)
    }
}

fn curve(text: &str) -> Option<Curve> {
    let curve: Curve = only_numbers(text)?.try_into().ok()?;
    let inside = curve.iter().all(|n| (0.0..=1.0).contains(n));
    inside.then_some(curve)
}

fn eased(&[x1, y1, x2, y2]: &Curve, x: f64) -> f64 {
    let at = |a: f64, b: f64, t: f64| {
        let left = 1.0 - t;
        3.0 * left * left * t * a + 3.0 * left * t * t * b + t * t * t
    };
    // x grows with t
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..40 {
        let middle = (low + high) / 2.0;
        match at(x1, x2, middle) < x {
            true => low = middle,
            false => high = middle,
        }
    }
    at(y1, y2, (low + high) / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_discrete_changes_at_its_steps() {
        let discrete = |lingers| Pace {
            calc: Calc::Discrete,
            times: Vec::new(),
            curves: Vec::new(),
            lingers,
        };
        let next = |part| discrete(false).next_step(part, 4);
        let found = [0.0, 0.3, 0.5, 0.75].map(next);
        assert_eq!(found, [Some(0.25), Some(0.5), Some(0.75), None]);
        assert_eq!(discrete(true).next_step(0.5, 2), Some(0.5));
        assert_eq!(discrete(true).next_step(0.6, 2), None);
        assert_eq!(discrete(false).next_step(0.0, 1), None);
        let times = Pace {
            times: vec![0.0, 0.1, 0.9],
            ..discrete(false)
        };
        assert_eq!(times.next_step(0.1, 3), Some(0.9));
        let even = Pace {
            calc: Calc::Linear,
            ..discrete(false)
        };
        assert_eq!(even.next_step(0.3, 2), Some(0.3));
    }

    fn pace(of: &[(&str, &'static str)], count: usize) -> Option<Pace> {
        let attr = |name: &str| of.iter().find(|(n, _)| *n == name).map(|(_, value)| *value);
        Pace::read(attr, Calc::Linear, count, false)
    }

    fn at(of: &[(&str, &'static str)], part: f64, count: usize) -> (usize, f64) {
        let place = pace(of, count).unwrap().at(part, count, None);
        (place.from, (place.part * 1000.0).round() / 1000.0)
    }

    #[test]
    fn values_take_as_long_as_one_another_or_as_the_key_times_say() {
        assert_eq!(at(&[], 0.25, 3), (0, 0.5));
        assert_eq!(at(&[], 0.75, 3), (1, 0.5));
        assert_eq!(at(&[], 1.0, 3), (2, 0.0));
        assert_eq!(at(&[("keyTimes", "0; .2 ; 1;")], 0.6, 3), (1, 0.5));
        let discrete = ("calcMode", "discrete");
        assert_eq!(at(&[discrete], 0.5, 3), (1, 0.0));
        assert_eq!(at(&[discrete, ("keyTimes", "0;0.6;0.8")], 0.7, 3), (1, 0.0));
        assert_eq!(at(&[], 0.3, 1), (0, 0.0));
        assert_eq!(at(&[("keyTimes", "0;0.5;0.5;1")], 0.5, 4), (2, 0.0));
    }

    #[test]
    fn an_even_pace_gives_a_longer_way_more_time() {
        let paced = pace(&[("calcMode", "paced"), ("keyTimes", "x")], 3).unwrap();
        let place = paced.at(0.5, 3, Some(&[1.0, 3.0]));
        assert_eq!((place.from, (place.part * 9.0).round()), (1, 3.0));
        assert_eq!(paced.at(0.5, 3, Some(&[0.0, 0.0])).from, 1);
    }

    #[test]
    fn a_curve_eases() {
        let spline = |curve| [("calcMode", "spline"), ("keySplines", curve)];
        assert_eq!(at(&spline("0 0 1 1"), 0.25, 2), (0, 0.25));
        assert_eq!(at(&spline("0.5 0 0.5 1;"), 0.5, 2), (0, 0.5));
        assert!(at(&spline("0.5,0 0.5,1"), 0.25, 2).1 < 0.15);
        for bad in ["-1 0 1 1", "0 2 1 1", "0 0 1", "0 0 1 1; 0 0 1 1", ""] {
            assert!(pace(&spline(bad), 2).is_none(), "{bad}");
        }
        assert!(pace(&[("calcMode", "spline")], 2).is_none());
    }

    #[test]
    fn key_times_that_do_not_fit_make_it_have_no_effect() {
        for bad in ["0", "0;0.5", "0.1;1", "0;0.7;0.3;1", "0;2", "a;b", "0;1;1"] {
            assert!(pace(&[("keyTimes", bad)], 2).is_none(), "{bad}");
        }
    }
}
