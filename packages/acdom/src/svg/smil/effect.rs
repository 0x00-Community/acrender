//! What an animation element does to its target, from its attributes

use std::sync::Arc;

use acss::{Keyframe, SvgEffect};
use kurbo::Vec2;

use super::clock::is_space;
use super::motion::{self, Motion, Spot, Track, Turn, Way};
use super::pace::{Calc, Pace, Place, portions};
use super::timing::Progress;
use super::value::{self, Kind, Sizes, Value};
use crate::NodeId;
use crate::node::ElementData;

/// The values that every property has
const CSS_WIDE: &[&str] = &["inherit", "initial", "unset", "revert", "revert-layer"];

/// The properties that have nothing between two values
const DISCRETE: &[&str] = &[
    "alignment-baseline",
    "clip-rule",
    "color-interpolation",
    "color-interpolation-filters",
    "cursor",
    "direction",
    "display",
    "dominant-baseline",
    "fill-rule",
    "font-family",
    "font-style",
    "font-variant",
    "image-rendering",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "mask-type",
    "overflow",
    "paint-order",
    "pointer-events",
    "shape-rendering",
    "stroke-linecap",
    "stroke-linejoin",
    "text-anchor",
    "text-decoration",
    "text-overflow",
    "text-rendering",
    "unicode-bidi",
    "vector-effect",
    "visibility",
    "white-space",
    "writing-mode",
];

/// The values of an animation
enum Values<T> {
    List(Vec<T>),
    FromBy(T, T),
    By(T),
    To(T),
}

impl<T> Values<T> {
    /// What the last value is come to from
    fn before_last(&self) -> Option<&T> {
        match self {
            Self::List(list) => list.len().checked_sub(2).and_then(|at| list.get(at)),
            Self::FromBy(from, _) => Some(from),
            Self::By(_) | Self::To(_) => None,
        }
    }

    fn count(&self) -> usize {
        match self {
            Self::List(list) => list.len(),
            _ => 2,
        }
    }

    fn any(&self, of: impl Fn(&T) -> bool) -> bool {
        match self {
            Self::List(list) => list.iter().any(of),
            Self::FromBy(one, other) => of(one) || of(other),
            Self::By(one) | Self::To(one) => of(one),
        }
    }

    fn map<U>(self, of: impl Fn(T) -> Option<U>) -> Option<Values<U>> {
        Some(match self {
            Self::List(list) => Values::List(list.into_iter().map(of).collect::<Option<_>>()?),
            Self::FromBy(from, by) => Values::FromBy(of(from)?, of(by)?),
            Self::By(by) => Values::By(of(by)?),
            Self::To(to) => Values::To(of(to)?),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Function {
    Translate,
    Scale,
    Rotate,
    SkewX,
    SkewY,
}

impl Function {
    /// All its arguments, given those that have to be there
    fn arguments(self, mut given: Vec<f64>) -> Option<Vec<f64>> {
        let count = given.len();
        let fits = match self {
            Self::Translate | Self::Scale => (1..=2).contains(&count),
            Self::Rotate => count == 1 || count == 3,
            Self::SkewX | Self::SkewY => count == 1,
        };
        if !fits {
            return None;
        }
        match self {
            Self::Translate => given.resize(2, 0.0),
            Self::Scale => given.resize(2, given[0]),
            Self::Rotate => given.resize(3, 0.0),
            Self::SkewX | Self::SkewY => {}
        }
        Some(given)
    }

    fn nothing(self) -> Vec<f64> {
        match self {
            Self::Translate => vec![0.0; 2],
            Self::Scale => vec![1.0; 2],
            Self::Rotate => vec![0.0; 3],
            Self::SkewX | Self::SkewY => vec![0.0],
        }
    }

    fn write(self, arguments: &[f64]) -> String {
        let name = match self {
            Self::Translate => "translate",
            Self::Scale => "scale",
            Self::Rotate => "rotate",
            Self::SkewX => "skewX",
            Self::SkewY => "skewY",
        };
        // without a centre that is not the origin it is written shorter
        let arguments = match (self, arguments) {
            (Self::Rotate, [angle, 0.0, 0.0]) => std::slice::from_ref(angle),
            _ => arguments,
        };
        let list: Vec<String> = arguments.iter().map(f64::to_string).collect();
        format!("{name}({})", list.join(" "))
    }
}

enum Path {
    Own(Option<Arc<Track>>),
    Element(NodeId),
}

enum Subject {
    Attribute {
        name: Box<str>,
        kind: Kind,
        /// what it is where the attribute is not there
        initial: &'static str,
        values: Values<Value>,
    },
    Style {
        property: &'static str,
        values: Values<String>,
    },
    Transform {
        name: Box<str>,
        function: Function,
        values: Values<Value>,
    },
    Motion {
        values: Values<Value>,
        turn: Turn,
    },
    MotionOnPath {
        path: Path,
        points: Option<Vec<f64>>,
        /// how many key times there are
        times: Option<usize>,
        turn: Turn,
    },
}

pub(super) struct Effect {
    pub(super) target: NodeId,
    subject: Subject,
    pace: Pace,
    adds: bool,
    accumulates: bool,
}

/// What the animations of one element come to
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shown {
    pub(super) attributes: Vec<(Box<str>, String)>,
    pub(super) styles: Vec<SvgEffect>,
    pub(super) motions: Vec<Motion>,
}

/// `xlink:href` stands for `href`
fn attribute_name(name: &str) -> &str {
    match name.trim_matches(is_space) {
        "xlink:href" => "href",
        name => name,
    }
}

fn values_of<'a>(attr: impl Fn(&str) -> Option<&'a str>, sets: bool) -> Option<Values<&'a str>> {
    let trimmed = |name| attr(name).map(|value: &str| value.trim_matches(is_space));
    let to = trimmed("to");
    if sets {
        return Some(Values::List(vec![to?]));
    }
    if let Some(list) = attr("values") {
        let list = list.trim_matches(is_space);
        let list = list.strip_suffix(';').unwrap_or(list);
        let values: Vec<&str> = list.split(';').map(|v| v.trim_matches(is_space)).collect();
        return (!list.is_empty()).then_some(Values::List(values));
    }
    match (trimmed("from"), to, trimmed("by")) {
        (Some(from), Some(to), _) => Some(Values::List(vec![from, to])),
        (None, Some(to), _) => Some(Values::To(to)),
        (Some(from), None, Some(by)) => Some(Values::FromBy(from, by)),
        (None, None, Some(by)) => Some(Values::By(by)),
        _ => None,
    }
}

impl Effect {
    /// What `animation` does to `target`, which is the element `on`; nothing when its attributes make no
    /// animation. `path` is the element its `<mpath>` names, if it has one
    pub(super) fn read(
        animation: &ElementData,
        (target, on): (NodeId, &ElementData),
        path: Option<Option<NodeId>>,
    ) -> Option<Self> {
        let attr = |name: &str| animation.attr(markup5ever::LocalName::from(name));
        let kind_of_element = &*animation.name.local;
        let sets = kind_of_element == "set";
        if kind_of_element == "animateMotion" {
            return Self::motion(attr, target, path);
        }
        let name = attribute_name(attr("attributeName")?);
        let tag = &*on.name.local;
        if attr("attributeType") == Some("CSS") && !crate::hints::is_svg_presentation(tag, name) {
            return None;
        }
        let values = values_of(attr, sets)?;
        // nothing can be added that is not there
        if matches!(values, Values::By("") | Values::FromBy(_, "")) {
            return None;
        }
        if kind_of_element == "animateTransform" {
            return Self::transform(attr, (target, tag), name, values);
        }
        let count = values.count();
        let has_by = matches!(values, Values::By(_) | Values::FromBy(..));
        // a keyword of CSS is a value of the property that the attribute is
        let property = crate::hints::svg_geometry_property(tag, name)
            .filter(|_| values.any(|text| CSS_WIDE.contains(text)));
        let (subject, is_discrete) = match (value::attribute(tag, name), property) {
            (_, Some(property)) => {
                let values = values.map(|text| Some(text.to_owned()))?;
                (Subject::Style { property, values }, false)
            }
            (Some((kind, initial)), None) => {
                let subject = Subject::Attribute {
                    name: name.into(),
                    kind,
                    initial,
                    values: values.map(|text| kind.parse(text))?,
                };
                (subject, kind.is_discrete())
            }
            (None, None) => {
                let property = crate::hints::svg_property(name)?;
                let is_discrete = DISCRETE.contains(&property);
                let values = values.map(|text| Some(text.to_owned()))?;
                (Subject::Style { property, values }, is_discrete)
            }
        };
        // of what cannot be added there is no `by`
        if is_discrete && has_by {
            return None;
        }
        let pace = match sets || is_discrete {
            true => {
                let discrete = |name: &str| match name {
                    "calcMode" => Some("discrete"),
                    "keyTimes" if sets => None,
                    name => attr(name),
                };
                let mut pace = Pace::read(discrete, Calc::Discrete, count, false)?;
                pace.lingers = attr("values").is_none() && attr("calcMode") != Some("discrete");
                pace
            }
            false => Pace::read(attr, Calc::Linear, count, false)?,
        };
        Some(Self {
            target,
            subject,
            pace,
            adds: !sets && !is_discrete && attr("additive") == Some("sum"),
            accumulates: !sets && !is_discrete && attr("accumulate") == Some("sum"),
        })
    }

    fn transform<'a>(
        attr: impl Fn(&str) -> Option<&'a str>,
        (target, tag): (NodeId, &str),
        name: &str,
        values: Values<&str>,
    ) -> Option<Self> {
        let fits = match tag {
            "linearGradient" | "radialGradient" => name == "gradientTransform",
            "pattern" => name == "patternTransform",
            _ => name == "transform",
        };
        let function = match attr("type") {
            None | Some("translate") => Function::Translate,
            Some("scale") => Function::Scale,
            Some("rotate") => Function::Rotate,
            Some("skewX") => Function::SkewX,
            Some("skewY") => Function::SkewY,
            Some(_) => return None,
        };
        let values = values.map(|text| {
            let given = super::super::units::only_numbers(text)?;
            Some(Value::Numbers(function.arguments(given)?))
        })?;
        Some(Self {
            target,
            pace: Pace::read(&attr, Calc::Linear, values.count(), false)?,
            subject: Subject::Transform {
                name: fits.then(|| name.into())?,
                function,
                values,
            },
            adds: attr("additive") == Some("sum"),
            accumulates: attr("accumulate") == Some("sum"),
        })
    }

    fn motion<'a>(
        attr: impl Fn(&str) -> Option<&'a str>,
        target: NodeId,
        path: Option<Option<NodeId>>,
    ) -> Option<Self> {
        let turn = Turn::parse(attr("rotate"));
        let own = |data: &str| {
            let commands = acss::values::svg::path_up_to_an_error(data);
            let path = crate::css_paths::svg_path(&commands)?.path;
            Track::new(&path).map(Arc::new)
        };
        let path = match path {
            Some(element) => Some(element.map_or(Path::Own(None), Path::Element)),
            None => attr("path").map(|data| Path::Own(own(data))),
        };
        let (subject, count, keyed) = match path {
            Some(path) => {
                let points = match attr("keyPoints") {
                    Some(list) => Some(portions(list)?),
                    None => None,
                };
                let times = attr("keyTimes").and_then(portions).map(|times| times.len());
                let keyed = points.is_some();
                let count = points.as_ref().map(Vec::len).or(times).unwrap_or(2);
                let subject = Subject::MotionOnPath {
                    path,
                    points,
                    times,
                    turn,
                };
                (subject, count, keyed)
            }
            None => {
                let values = values_of(&attr, false)?.map(|text| {
                    let point = super::super::units::only_numbers(text)?;
                    (point.len() == 2).then_some(Value::Numbers(point))
                })?;
                let count = values.count();
                (Subject::Motion { values, turn }, count, false)
            }
        };
        Some(Self {
            target,
            subject,
            pace: Pace::read(&attr, Calc::Paced, count, keyed)?,
            adds: attr("additive") == Some("sum"),
            accumulates: attr("accumulate") == Some("sum"),
        })
    }

    /// At which part of the simple duration, after `part`, it does something else; `part` if that is all the time
    pub(super) fn next_step(&self, part: f64) -> Option<f64> {
        let count = match &self.subject {
            Subject::Attribute { values, .. } | Subject::Transform { values, .. } => values.count(),
            Subject::Style { values, .. } => values.count(),
            Subject::Motion { .. } | Subject::MotionOnPath { .. } => return Some(part),
        };
        self.pace.next_step(part, count)
    }

    /// Puts what it does at `progress` over what the animations under it do. `base` gives the attributes
    /// of the element
    pub(super) fn apply<'a>(
        &self,
        progress: Progress,
        base: impl Fn(&str) -> Option<&'a str>,
        sizes: Sizes<'_>,
        shown: &mut Shown,
    ) {
        let repeats = if self.accumulates {
            progress.repetition
        } else {
            0
        };
        match &self.subject {
            Subject::Attribute {
                name,
                kind,
                initial,
                values,
            } => {
                let place = shown.attributes.iter().position(|(n, _)| n == name);
                let present = match place {
                    Some(at) => Some(shown.attributes[at].1.as_str()),
                    None => base(name),
                };
                let under = present.and_then(|text| kind.parse(text));
                let under = under.or_else(|| kind.parse(initial));
                let value = self.value(values, under.as_ref(), (progress.part, repeats), sizes);
                let Some(value) = value else { return };
                let text = kind.write(&value);
                match place {
                    Some(at) => shown.attributes[at].1 = text,
                    None => shown.attributes.push((name.clone(), text)),
                }
            }
            Subject::Transform {
                name,
                function,
                values,
            } => {
                let nothing = Value::Numbers(function.nothing());
                let over = self.goes_on(values);
                let value = self.own_value(values, Some(&nothing), (progress.part, repeats), sizes);
                let Some(Value::Numbers(arguments)) = value else {
                    return;
                };
                let own = function.write(&arguments);
                let place = shown.attributes.iter().position(|(n, _)| n == name);
                let under = match place {
                    Some(at) => Some(shown.attributes[at].1.as_str()),
                    None => base(name),
                };
                let text = match under.filter(|_| over) {
                    Some(under) => format!("{under} {own}"),
                    None => own,
                };
                match place {
                    Some(at) => shown.attributes[at].1 = text,
                    None => shown.attributes.push((name.clone(), text)),
                }
            }
            Subject::Style { property, values } => {
                self.style(
                    property,
                    values,
                    (progress.part, repeats),
                    &mut shown.styles,
                );
            }
            Subject::Motion { values, turn } => {
                let nothing = Value::Numbers(vec![0.0; 2]);
                let Some((from, to, last, part)) =
                    self.pair(values, Some(&nothing), progress.part, sizes)
                else {
                    return;
                };
                let point = |value: &Value| match value {
                    Value::Numbers(at) => Vec2::new(at[0], at[1]),
                    _ => Vec2::ZERO,
                };
                let (from, to, end) = (point(&from), point(&to), point(&last));
                let at = from.lerp(to, part);
                // at the end it still looks where it came from
                let from = match progress.part >= 1.0 && self.pace.calc != Calc::Discrete {
                    true => values.before_last().map_or(Vec2::ZERO, point),
                    false => from,
                };
                self.moves(
                    Motion {
                        way: Way::Points { at, from, to, end },
                        turn: *turn,
                        adds: self.goes_on(values),
                        repeats,
                    },
                    shown,
                );
            }
            Subject::MotionOnPath {
                path,
                points,
                times,
                turn,
            } => {
                let discrete = self.pace.calc == Calc::Discrete;
                let spot = match (points, times) {
                    (None, None) if discrete => Spot::Share(progress.part),
                    _ => {
                        let count = points.as_ref().map(Vec::len).or(*times).unwrap_or(2);
                        let place = self.pace.at(progress.part, count, None);
                        motion::spot(place, points.as_deref(), count, discrete)
                    }
                };
                let way = match path {
                    Path::Own(Some(track)) => Way::Path(track.clone(), spot),
                    Path::Element(element) => Way::Element(*element, spot),
                    Path::Own(None) => return,
                };
                self.moves(
                    Motion {
                        way,
                        turn: *turn,
                        adds: self.adds,
                        repeats,
                    },
                    shown,
                );
            }
        }
    }

    /// Whether it adds to what is under it
    fn goes_on(&self, values: &Values<Value>) -> bool {
        match values {
            Values::By(_) => true,
            Values::To(_) => false,
            _ => self.adds,
        }
    }

    fn moves(&self, motion: Motion, shown: &mut Shown) {
        if !motion.adds {
            shown.motions.clear();
        }
        shown.motions.push(motion);
    }

    /// The values it is between, the last of all, and how far it is
    fn pair(
        &self,
        values: &Values<Value>,
        under: Option<&Value>,
        part: f64,
        sizes: Sizes<'_>,
    ) -> Option<(Value, Value, Value, f64)> {
        let two = |from: Value, to: Value| {
            let steps = from.distance(&to, sizes).map(|step| vec![step]);
            let place = self.pace.at(part, 2, steps.as_deref());
            let of = |index| if index == 0 { from.clone() } else { to.clone() };
            (of(place.from), of(place.to), to.clone(), place.part)
        };
        Some(match values {
            Values::List(list) => {
                let steps = (self.pace.calc == Calc::Paced)
                    .then(|| {
                        list.windows(2)
                            .map(|w| w[0].distance(&w[1], sizes))
                            .collect::<Option<Vec<_>>>()
                    })
                    .flatten();
                let Place { from, to, part } = self.pace.at(part, list.len(), steps.as_deref());
                let last = list.last()?;
                (
                    list.get(from)?.clone(),
                    list.get(to)?.clone(),
                    last.clone(),
                    part,
                )
            }
            Values::FromBy(from, by) => two(from.clone(), from.plus(by, sizes)?),
            Values::By(by) => two(by.times(0.0)?, by.clone()),
            Values::To(to) => two(under?.clone(), to.clone()),
        })
    }

    /// Its value without what is under it, which only a `to` starts from
    fn own_value(
        &self,
        values: &Values<Value>,
        under: Option<&Value>,
        (part, repeats): (f64, u32),
        sizes: Sizes<'_>,
    ) -> Option<Value> {
        let (from, to, last, part) = self.pair(values, under, part, sizes)?;
        let between = from.between(&to, part, sizes);
        let value = between.unwrap_or(if part < 0.5 { from } else { to });
        if repeats == 0 || matches!(values, Values::To(_)) {
            return Some(value);
        }
        value.plus(&last.times(f64::from(repeats))?, sizes)
    }

    fn value(
        &self,
        values: &Values<Value>,
        under: Option<&Value>,
        at: (f64, u32),
        sizes: Sizes<'_>,
    ) -> Option<Value> {
        let own = self.own_value(values, under, at, sizes)?;
        match self.goes_on(values) {
            true => under?.plus(&own, sizes),
            false => Some(own),
        }
    }

    fn style(
        &self,
        property: &str,
        values: &Values<String>,
        (part, repeats): (f64, u32),
        styles: &mut Vec<SvgEffect>,
    ) {
        let place = self.pace.at(part, values.count(), None);
        let value = |text: &String| Keyframe::Value(text.clone());
        let mut push = |from, to, progress, additive, last: &String| {
            styles.push(SvgEffect {
                property: property.to_owned(),
                from,
                to,
                progress,
                additive,
                repeats: (repeats > 0).then(|| (last.clone(), repeats)),
            });
        };
        // of two values, the first one and the other
        let two = match (place.from, place.to) {
            (0, 0) => 0.0,
            (0, _) => place.part,
            _ => 1.0,
        };
        match values {
            Values::List(list) => {
                let (Some(from), Some(to), Some(last)) =
                    (list.get(place.from), list.get(place.to), list.last())
                else {
                    return;
                };
                push(value(from), value(to), place.part, self.adds, last);
            }
            Values::FromBy(from, by) => {
                push(value(from), value(from), 0.0, self.adds, from);
                push(Keyframe::Neutral, value(by), two, true, by);
            }
            Values::By(by) => push(Keyframe::Neutral, value(by), two, true, by),
            Values::To(to) => styles.push(SvgEffect {
                property: property.to_owned(),
                from: Keyframe::Neutral,
                to: value(to),
                progress: two,
                additive: false,
                repeats: None,
            }),
        }
    }
}
