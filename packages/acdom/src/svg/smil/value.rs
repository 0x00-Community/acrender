//! What attributes that are animated hold, and what is between two values of one (SVG 2 § 11,
//! SVG animations § 5.12)

use std::fmt::Write as _;

use svgtypes::PathSegment;

use super::super::units::{Along, AspectRatio, Length, Scanner, only_numbers};
use super::clock::is_space;

type Words = &'static [&'static str];

/// What an attribute holds
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Number,
    /// A number or a percentage, which is a hundredth of one
    Portion,
    Integer,
    /// One number, or one for each axis
    Numbers2,
    Integers2,
    Numbers,
    Length(Along),
    Lengths(Along),
    Path,
    Points,
    /// `viewBox`
    Rect,
    /// `orient`
    Angle,
    /// One of these words
    Word(Words),
    AspectRatio,
    Text,
}

const UNITS: Words = &["userSpaceOnUse", "objectBoundingBox"];
const CHANNELS: Words = &["R", "G", "B", "A"];

/// What `attribute` of the SVG element `tag` holds and what it is when it is not there; nothing for an
/// attribute that cannot be animated as one
pub(super) fn attribute(tag: &str, attribute: &str) -> Option<(Kind, &'static str)> {
    use Along::{Other, X, Y};
    use Kind::*;
    let is_effect = tag.starts_with("fe") && !tag.starts_with("feFunc") && !is_light(tag);
    let has_view = matches!(tag, "svg" | "symbol" | "marker" | "pattern" | "view");
    let is_text = matches!(tag, "text" | "tspan" | "textPath");
    Some(match (tag, attribute) {
        (_, "class") => (Text, ""),
        (
            "a" | "use" | "image" | "feImage" | "textPath" | "linearGradient" | "radialGradient"
            | "pattern" | "mpath" | "filter",
            "href",
        ) => (Text, ""),
        ("a", "target") => (Text, ""),
        (_, "viewBox") if has_view => (Rect, ""),
        (_, "preserveAspectRatio") if has_view || matches!(tag, "image" | "feImage") => {
            (AspectRatio, "xMidYMid meet")
        }
        ("svg", "width") => (Length(X), "100%"),
        ("svg", "height") => (Length(Y), "100%"),
        ("filter" | "mask", "x") => (Length(X), "-10%"),
        ("filter" | "mask", "y") => (Length(Y), "-10%"),
        ("filter" | "mask", "width") => (Length(X), "120%"),
        ("filter" | "mask", "height") => (Length(Y), "120%"),
        (_, "width") if is_effect => (Length(X), "100%"),
        (_, "height") if is_effect => (Length(Y), "100%"),
        (_, "x") if is_effect => (Length(X), "0%"),
        (_, "y") if is_effect => (Length(Y), "0%"),
        (_, "result") if is_effect => (Text, ""),
        (
            "svg" | "symbol" | "use" | "image" | "foreignObject" | "rect" | "pattern",
            "x" | "width",
        ) => (Length(X), "0"),
        (
            "svg" | "symbol" | "use" | "image" | "foreignObject" | "rect" | "pattern",
            "y" | "height",
        ) => (Length(Y), "0"),
        ("rect" | "ellipse", "rx") => (Length(X), "0"),
        ("rect" | "ellipse", "ry") => (Length(Y), "0"),
        ("circle" | "ellipse", "cx") => (Length(X), "0"),
        ("circle" | "ellipse", "cy") => (Length(Y), "0"),
        ("circle", "r") => (Length(Other), "0"),
        ("linearGradient", "x2") => (Length(X), "100%"),
        ("line" | "linearGradient", "x1" | "x2") => (Length(X), "0"),
        ("line" | "linearGradient", "y1" | "y2") => (Length(Y), "0"),
        ("radialGradient", "cx" | "fx") => (Length(X), "50%"),
        ("radialGradient", "cy" | "fy") => (Length(Y), "50%"),
        ("radialGradient", "r") => (Length(Other), "50%"),
        ("radialGradient", "fr") => (Length(Other), "0%"),
        ("linearGradient" | "radialGradient", "gradientUnits") => (Word(UNITS), UNITS[1]),
        ("linearGradient" | "radialGradient", "spreadMethod") => {
            (Word(&["pad", "reflect", "repeat"]), "pad")
        }
        ("stop", "offset") => (Portion, "0"),
        ("pattern", "patternUnits") => (Word(UNITS), UNITS[1]),
        ("pattern", "patternContentUnits") => (Word(UNITS), UNITS[0]),
        ("clipPath", "clipPathUnits") => (Word(UNITS), UNITS[0]),
        ("mask", "maskUnits") => (Word(UNITS), UNITS[1]),
        ("mask", "maskContentUnits") => (Word(UNITS), UNITS[0]),
        ("filter", "filterUnits") => (Word(UNITS), UNITS[1]),
        ("filter", "primitiveUnits") => (Word(UNITS), UNITS[0]),
        ("marker", "refX") => (Length(X), "0"),
        ("marker", "refY") => (Length(Y), "0"),
        ("marker", "markerWidth") => (Length(X), "3"),
        ("marker", "markerHeight") => (Length(Y), "3"),
        ("marker", "markerUnits") => (Word(&["userSpaceOnUse", "strokeWidth"]), "strokeWidth"),
        ("marker", "orient") => (Angle, "0"),
        ("polyline" | "polygon", "points") => (Points, ""),
        ("path", "d") => (Path, ""),
        (
            "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon",
            "pathLength",
        ) => (Number, "0"),
        ("text" | "tspan", "x" | "dx") => (Lengths(X), ""),
        ("text" | "tspan", "y" | "dy") => (Lengths(Y), ""),
        ("text" | "tspan", "rotate") => (Numbers, ""),
        (_, "textLength") if is_text => (Length(X), "0"),
        (_, "lengthAdjust") if is_text => (Word(&["spacing", "spacingAndGlyphs"]), "spacing"),
        ("textPath", "startOffset") => (Length(X), "0"),
        ("textPath", "method") => (Word(&["align", "stretch"]), "align"),
        ("textPath", "spacing") => (Word(&["auto", "exact"]), "exact"),
        _ => return effect_attribute(tag, attribute),
    })
}

fn is_light(tag: &str) -> bool {
    matches!(tag, "feDistantLight" | "fePointLight" | "feSpotLight")
}

fn effect_attribute(tag: &str, attribute: &str) -> Option<(Kind, &'static str)> {
    use Kind::*;
    Some(match (tag, attribute) {
        (
            "feBlend"
            | "feColorMatrix"
            | "feComponentTransfer"
            | "feComposite"
            | "feConvolveMatrix"
            | "feDiffuseLighting"
            | "feDisplacementMap"
            | "feDropShadow"
            | "feGaussianBlur"
            | "feMergeNode"
            | "feMorphology"
            | "feOffset"
            | "feSpecularLighting"
            | "feTile",
            "in",
        ) => (Text, ""),
        ("feBlend" | "feComposite" | "feDisplacementMap", "in2") => (Text, ""),
        ("feBlend", "mode") => {
            let modes: Words = &[
                "normal",
                "multiply",
                "screen",
                "overlay",
                "darken",
                "lighten",
                "color-dodge",
                "color-burn",
                "hard-light",
                "soft-light",
                "difference",
                "exclusion",
                "hue",
                "saturation",
                "color",
                "luminosity",
            ];
            (Word(modes), "normal")
        }
        ("feColorMatrix", "type") => (
            Word(&["matrix", "saturate", "hueRotate", "luminanceToAlpha"]),
            "matrix",
        ),
        ("feColorMatrix", "values") => (Numbers, ""),
        ("feComposite", "operator") => (
            Word(&["over", "in", "out", "atop", "xor", "lighter", "arithmetic"]),
            "over",
        ),
        ("feComposite", "k1" | "k2" | "k3" | "k4") => (Number, "0"),
        ("feConvolveMatrix", "order") => (Integers2, "3"),
        ("feConvolveMatrix", "kernelMatrix") => (Numbers, ""),
        ("feConvolveMatrix", "divisor") => (Number, "1"),
        ("feConvolveMatrix", "bias") => (Number, "0"),
        ("feConvolveMatrix", "targetX" | "targetY") => (Integer, "0"),
        ("feConvolveMatrix", "edgeMode") => (Word(&["duplicate", "wrap", "none"]), "duplicate"),
        ("feConvolveMatrix", "preserveAlpha") => (Word(&["true", "false"]), "false"),
        ("feConvolveMatrix" | "feDiffuseLighting" | "feSpecularLighting", "kernelUnitLength") => {
            (Numbers2, "0")
        }
        ("feDiffuseLighting" | "feSpecularLighting", "surfaceScale")
        | ("feDiffuseLighting", "diffuseConstant")
        | ("feSpecularLighting", "specularConstant" | "specularExponent") => (Number, "1"),
        ("feDisplacementMap", "scale") => (Number, "0"),
        ("feDisplacementMap", "xChannelSelector" | "yChannelSelector") => (Word(CHANNELS), "A"),
        ("feDropShadow", "dx" | "dy") => (Number, "2"),
        ("feDropShadow", "stdDeviation") => (Numbers2, "2"),
        ("feGaussianBlur", "stdDeviation") => (Numbers2, "0"),
        ("feGaussianBlur", "edgeMode") => (Word(&["duplicate", "wrap", "none"]), "none"),
        ("feMorphology", "operator") => (Word(&["erode", "dilate"]), "erode"),
        ("feMorphology", "radius") => (Numbers2, "0"),
        ("feOffset", "dx" | "dy") => (Number, "0"),
        ("feTurbulence", "baseFrequency") => (Numbers2, "0"),
        ("feTurbulence", "numOctaves") => (Integer, "1"),
        ("feTurbulence", "seed") => (Number, "0"),
        ("feTurbulence", "stitchTiles") => (Word(&["stitch", "noStitch"]), "noStitch"),
        ("feTurbulence", "type") => (Word(&["fractalNoise", "turbulence"]), "turbulence"),
        ("feDistantLight", "azimuth" | "elevation") => (Number, "0"),
        ("fePointLight" | "feSpotLight", "x" | "y" | "z") => (Number, "0"),
        ("feSpotLight", "pointsAtX" | "pointsAtY" | "pointsAtZ" | "limitingConeAngle") => {
            (Number, "0")
        }
        ("feSpotLight", "specularExponent") => (Number, "1"),
        ("feFuncR" | "feFuncG" | "feFuncB" | "feFuncA", _) => match attribute {
            "type" => (
                Word(&["identity", "table", "discrete", "linear", "gamma"]),
                "identity",
            ),
            "tableValues" => (Numbers, ""),
            "slope" | "amplitude" | "exponent" => (Number, "1"),
            "intercept" | "offset" => (Number, "0"),
            _ => return None,
        },
        _ => return None,
    })
}

/// A number and the unit after it
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Quantity {
    number: f64,
    unit: Box<str>,
}

impl Quantity {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim_matches(is_space);
        let mut rest = Scanner::new(text);
        let number = rest.number()?;
        let unit = rest.word();
        rest.is_empty().then(|| Self {
            number,
            unit: unit.into(),
        })
    }

    fn write(&self, out: &mut String) {
        let _ = write!(out, "{}{}", self.number, self.unit);
    }
}

/// How large one of a unit is in px; nothing when that cannot be known
pub(super) type Sizes<'a> = &'a dyn Fn(Along, &str) -> Option<f64>;

/// The command of a path, the points and radii it is written with (with places that are absolute),
/// and the flags of an arc
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Segment {
    command: char,
    numbers: Vec<f64>,
    flags: [bool; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    /// These have a kind of their own: how they are written, and what is a whole number
    Numbers(Vec<f64>),
    Lengths(Vec<Quantity>, Along),
    Angle(Quantity),
    Path(Vec<Segment>),
    Text(String),
}

/// What is between or in both of two lists that are alike
fn both(a: &[f64], b: &[f64], of: impl Fn(f64, f64) -> f64) -> Option<Vec<f64>> {
    let alike = a.len() == b.len();
    alike.then(|| a.iter().zip(b).map(|(&a, &b)| of(a, b)).collect())
}

fn degrees(unit: &str) -> Option<f64> {
    match unit {
        "" | "deg" => Some(1.0),
        "grad" => Some(0.9),
        "rad" => Some(180.0 / std::f64::consts::PI),
        "turn" => Some(360.0),
        _ => None,
    }
}

impl Kind {
    pub(super) fn parse(self, text: &str) -> Option<Value> {
        let text = text.trim_matches(is_space);
        let numbers = |least: usize, most: usize| {
            only_numbers(text).filter(|numbers| (least..=most).contains(&numbers.len()))
        };
        Some(match self {
            Self::Number => Value::Numbers(numbers(1, 1)?),
            Self::Portion => match text.strip_suffix('%') {
                Some(percent) => {
                    let one = only_numbers(percent).filter(|numbers| numbers.len() == 1)?;
                    Value::Numbers(vec![one[0] / 100.0])
                }
                None => Value::Numbers(numbers(1, 1)?),
            },
            Self::Integer => Value::Numbers(numbers(1, 1)?),
            Self::Numbers2 | Self::Integers2 => {
                let mut both = numbers(1, 2)?;
                both.resize(2, both[0]);
                Value::Numbers(both)
            }
            Self::Numbers => Value::Numbers(only_numbers(text)?),
            Self::Rect => {
                // a side below nothing is what a `by` may take away
                Value::Numbers(numbers(4, 4)?)
            }
            Self::Points => Value::Numbers(only_numbers(text).filter(|n| n.len() % 2 == 0)?),
            Self::Length(along) => {
                Length::parse(text)?;
                Value::Lengths(vec![Quantity::parse(text)?], along)
            }
            Self::Lengths(along) => {
                if !text.is_empty() && Length::list(text).is_empty() {
                    return None;
                }
                let items = text.split(|c| is_space(c) || c == ',');
                let items = items.filter(|item| !item.is_empty()).map(Quantity::parse);
                Value::Lengths(items.collect::<Option<_>>()?, along)
            }
            Self::Angle => match text {
                "auto" | "auto-start-reverse" => Value::Text(text.into()),
                _ => Value::Angle(Quantity::parse(text).filter(|a| degrees(&a.unit).is_some())?),
            },
            Self::Path => Value::Path(path(text)?),
            Self::Word(words) => {
                let word = words.contains(&text);
                Value::Text(word.then(|| text.to_owned())?)
            }
            Self::AspectRatio => {
                AspectRatio::parsed(text)?;
                Value::Text(text.into())
            }
            Self::Text => Value::Text(text.into()),
        })
    }

    /// Whether there is nothing between two values
    pub(super) fn is_discrete(self) -> bool {
        matches!(self, Self::Word(_) | Self::AspectRatio | Self::Text)
    }

    pub(super) fn write(self, value: &Value) -> String {
        let mut out = String::new();
        let whole = matches!(self, Self::Integer | Self::Integers2);
        match value {
            Value::Numbers(numbers) => {
                for (index, &number) in numbers.iter().enumerate() {
                    if index > 0 {
                        out.push(' ');
                    }
                    let number = if whole { number.round() } else { number };
                    let _ = write!(out, "{number}");
                }
            }
            Value::Lengths(lengths, _) => {
                for (index, length) in lengths.iter().enumerate() {
                    if index > 0 {
                        out.push(' ');
                    }
                    length.write(&mut out);
                }
            }
            Value::Angle(angle) => angle.write(&mut out),
            Value::Path(segments) => write_path(segments, &mut out),
            Value::Text(text) => out.push_str(text),
        }
        out
    }
}

impl Value {
    /// What is at `part` of the way from `self` to `other`, if there is something
    pub(super) fn between(&self, other: &Self, part: f64, sizes: Sizes<'_>) -> Option<Self> {
        let lerp = |a: f64, b: f64| a + (b - a) * part;
        Some(match (self, other) {
            (Self::Numbers(a), Self::Numbers(b)) => Self::Numbers(both(a, b, lerp)?),
            (Self::Lengths(a, along), Self::Lengths(b, _)) if a.len() == b.len() => {
                let size = |unit: &str| sizes(*along, unit);
                let items = a.iter().zip(b);
                let items = items.map(|(a, b)| of_both(a, b, part <= 0.5, &size, lerp));
                Self::Lengths(items.collect::<Option<_>>()?, *along)
            }
            (Self::Angle(a), Self::Angle(b)) => {
                Self::Angle(of_both(a, b, part <= 0.5, &degrees, lerp)?)
            }
            (Self::Path(a), Self::Path(b)) => {
                let flags = |a: &Segment, b: &Segment| if part < 0.5 { a.flags } else { b.flags };
                Self::Path(paths(a, b, lerp, flags)?)
            }
            _ => return None,
        })
    }

    pub(super) fn times(&self, by: f64) -> Option<Self> {
        let scaled = |q: &Quantity| Quantity {
            number: q.number * by,
            unit: q.unit.clone(),
        };
        Some(match self {
            Self::Numbers(a) => Self::Numbers(a.iter().map(|a| a * by).collect()),
            Self::Lengths(a, along) => Self::Lengths(a.iter().map(scaled).collect(), *along),
            Self::Angle(a) => Self::Angle(scaled(a)),
            Self::Path(a) => Self::Path(paths(a, a, |a, _| a * by, |a, _| a.flags)?),
            Self::Text(_) => return None,
        })
    }

    pub(super) fn plus(&self, other: &Self, sizes: Sizes<'_>) -> Option<Self> {
        let sum = |a: f64, b: f64| a + b;
        Some(match (self, other) {
            (Self::Numbers(a), Self::Numbers(b)) => Self::Numbers(both(a, b, sum)?),
            // a list that is not there is a place in the text that nothing moves
            (Self::Lengths(a, _), b @ Self::Lengths(..)) if a.is_empty() => b.clone(),
            (Self::Lengths(a, along), Self::Lengths(b, _)) if a.len() == b.len() => {
                let size = |unit: &str| sizes(*along, unit);
                let items = a
                    .iter()
                    .zip(b)
                    .map(|(a, b)| of_both(a, b, true, &size, sum));
                Self::Lengths(items.collect::<Option<_>>()?, *along)
            }
            (Self::Angle(a), Self::Angle(b)) => Self::Angle(of_both(a, b, true, &degrees, sum)?),
            (Self::Path(a), Self::Path(b)) => Self::Path(paths(a, b, sum, |a, _| a.flags)?),
            _ => return None,
        })
    }

    /// How far it is from one value to the other, for a pace that is even
    pub(super) fn distance(&self, other: &Self, sizes: Sizes<'_>) -> Option<f64> {
        match (self, other) {
            (Self::Numbers(a), Self::Numbers(b)) => {
                let steps = both(a, b, |a, b| (b - a) * (b - a))?;
                Some(steps.iter().sum::<f64>().sqrt())
            }
            (Self::Lengths(a, along), Self::Lengths(b, _)) => {
                let ([a], [b]) = (&a[..], &b[..]) else {
                    return None;
                };
                let px = |q: &Quantity| Some(q.number * sizes(*along, &q.unit)?);
                Some((px(b)? - px(a)?).abs())
            }
            (Self::Angle(a), Self::Angle(b)) => {
                let angle = |q: &Quantity| Some(q.number * degrees(&q.unit)?);
                Some((angle(b)? - angle(a)?).abs())
            }
            _ => None,
        }
    }
}

/// `of` for the numbers of two quantities, in the unit of the first one or the other
fn of_both(
    a: &Quantity,
    b: &Quantity,
    first: bool,
    size: &dyn Fn(&str) -> Option<f64>,
    of: impl Fn(f64, f64) -> f64,
) -> Option<Quantity> {
    let unit = if first { &a.unit } else { &b.unit };
    if a.unit == b.unit {
        return Some(Quantity {
            number: of(a.number, b.number),
            unit: unit.clone(),
        });
    }
    let (in_a, in_b) = (size(&a.unit)?, size(&b.unit)?);
    let one = if first { in_a } else { in_b };
    let number = of(a.number * in_a, b.number * in_b);
    Some(match one == 0.0 {
        true => Quantity {
            number,
            unit: "".into(),
        },
        false => Quantity {
            number: number / one,
            unit: unit.clone(),
        },
    })
}

fn paths(
    a: &[Segment],
    b: &[Segment],
    of: impl Fn(f64, f64) -> f64,
    flags: impl Fn(&Segment, &Segment) -> [bool; 2],
) -> Option<Vec<Segment>> {
    if a.len() != b.len() {
        return None;
    }
    let segments = a.iter().zip(b).map(|(a, b)| {
        let alike = a.command == b.command;
        alike.then(|| Segment {
            command: a.command,
            numbers: a
                .numbers
                .iter()
                .zip(&b.numbers)
                .map(|(&a, &b)| of(a, b))
                .collect(),
            flags: flags(a, b),
        })
    });
    segments.collect()
}

/// The commands of path data with absolute places; nothing when it has an error
fn path(text: &str) -> Option<Vec<Segment>> {
    let mut out = Vec::new();
    let (mut at, mut start) = ((0.0, 0.0), (0.0, 0.0));
    for segment in svgtypes::PathParser::from(text) {
        let segment = segment.ok()?;
        let from = if segment.is_abs() { (0.0, 0.0) } else { at };
        let place = |x: f64, y: f64| (from.0 + x, from.1 + y);
        let mut flags = [false; 2];
        let (command, numbers) = match segment {
            PathSegment::MoveTo { x, y, .. } => {
                at = place(x, y);
                start = at;
                ('M', vec![at.0, at.1])
            }
            PathSegment::LineTo { x, y, .. } => {
                at = place(x, y);
                ('L', vec![at.0, at.1])
            }
            PathSegment::HorizontalLineTo { x, .. } => {
                at.0 = from.0 + x;
                ('H', vec![at.0])
            }
            PathSegment::VerticalLineTo { y, .. } => {
                at.1 = from.1 + y;
                ('V', vec![at.1])
            }
            PathSegment::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
                ..
            } => {
                let (one, two) = (place(x1, y1), place(x2, y2));
                at = place(x, y);
                ('C', vec![one.0, one.1, two.0, two.1, at.0, at.1])
            }
            PathSegment::SmoothCurveTo { x2, y2, x, y, .. } => {
                let two = place(x2, y2);
                at = place(x, y);
                ('S', vec![two.0, two.1, at.0, at.1])
            }
            PathSegment::Quadratic { x1, y1, x, y, .. } => {
                let one = place(x1, y1);
                at = place(x, y);
                ('Q', vec![one.0, one.1, at.0, at.1])
            }
            PathSegment::SmoothQuadratic { x, y, .. } => {
                at = place(x, y);
                ('T', vec![at.0, at.1])
            }
            PathSegment::EllipticalArc {
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
                ..
            } => {
                at = place(x, y);
                flags = [large_arc, sweep];
                ('A', vec![rx, ry, x_axis_rotation, at.0, at.1])
            }
            PathSegment::ClosePath { .. } => {
                at = start;
                ('Z', Vec::new())
            }
        };
        out.push(Segment {
            command,
            numbers,
            flags,
        });
    }
    Some(out)
}

fn write_path(segments: &[Segment], out: &mut String) {
    for segment in segments {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push(segment.command);
        for (index, number) in segment.numbers.iter().enumerate() {
            if segment.command == 'A' && index == 3 {
                let [large, sweep] = segment.flags.map(u8::from);
                let _ = write!(out, " {large} {sweep}");
            }
            let _ = write!(out, " {number}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(_: Along, unit: &str) -> Option<f64> {
        match unit {
            "" | "px" => Some(1.0),
            "em" => Some(10.0),
            "%" => Some(2.0),
            _ => None,
        }
    }

    fn between(kind: Kind, a: &str, b: &str, part: f64) -> Option<String> {
        let (a, b) = (kind.parse(a)?, kind.parse(b)?);
        Some(kind.write(&a.between(&b, part, &sizes)?))
    }

    #[test]
    fn numbers_and_lengths_are_between_their_neighbours() {
        let width = Kind::Length(Along::X);
        assert_eq!(between(Kind::Number, "1", "3", 0.5).unwrap(), "2");
        assert_eq!(between(width, "100", "200", 0.25).unwrap(), "125");
        assert_eq!(between(width, "100px", "20em", 0.25).unwrap(), "125px");
        assert_eq!(between(width, "100px", "20em", 0.5).unwrap(), "150px");
        assert_eq!(between(width, "100px", "20em", 0.75).unwrap(), "17.5em");
        assert_eq!(between(width, "10%", "20%", 0.5).unwrap(), "15%");
        assert_eq!(between(Kind::Integer, "0", "3", 0.5).unwrap(), "2");
        assert_eq!(
            between(Kind::Numbers2, "40 10", "5", 0.5).unwrap(),
            "22.5 7.5"
        );
        assert_eq!(between(Kind::Portion, "50%", "1", 0.5).unwrap(), "0.75");
        assert_eq!(
            between(Kind::Angle, "0deg", "200grad", 0.5).unwrap(),
            "90deg"
        );
        assert_eq!(between(Kind::Angle, "0", "auto", 0.5), None);
        let xs = Kind::Lengths(Along::X);
        assert_eq!(
            between(xs, "10 20,30px", "20 30 50px", 0.5).unwrap(),
            "15 25 40px"
        );
        assert_eq!(between(xs, "10 20", "20", 0.5), None);
    }

    #[test]
    fn what_is_not_a_value_is_none() {
        let width = Kind::Length(Along::X);
        for text in ["", "100   px", "a", "1px 2px", "1foo", "1."] {
            assert_eq!(width.parse(text), None, "{text}");
        }
        assert_eq!(Kind::Points.parse("1 2 3"), None);
        assert_eq!(Kind::Rect.parse("0 0 1"), None);
        assert_eq!(Kind::Path.parse("M 0 0 L 1 x"), None);
        assert_eq!(Kind::Word(UNITS).parse("userspace"), None);
        assert_eq!(Kind::AspectRatio.parse("some"), None);
        assert_eq!(Kind::Integers2.parse("A B"), None);
        assert!(Kind::Path.parse("").is_some());
    }

    #[test]
    fn paths_of_the_same_commands_have_something_between_them() {
        let middle = between(
            Kind::Path,
            "m 10 10 l 10 0 h5 z",
            "M 20 20 L 40 20 H 100 Z",
            0.5,
        );
        assert_eq!(middle.unwrap(), "M 15 15 L 30 15 H 62.5 Z");
        let arc = between(Kind::Path, "M0 0A1 2 0 0 1 4 4", "M0 0A3 4 9 1 0 8 8", 0.5);
        assert_eq!(arc.unwrap(), "M 0 0 A 2 3 4.5 1 0 6 6");
        assert_eq!(between(Kind::Path, "M0 0L1 1", "M0 0H1", 0.5), None);
        assert_eq!(between(Kind::Path, "", "M0 0", 0.5), None);
        let sum = |a: &str, b: &str| {
            let of = |text| Kind::Path.parse(text).unwrap();
            Some(Kind::Path.write(&of(a).plus(&of(b), &sizes)?))
        };
        assert_eq!(sum("M1 1L2 2", "M1 1l2 2").unwrap(), "M 2 2 L 5 5");
        assert_eq!(sum("", "M1 1"), None);
    }

    #[test]
    fn an_attribute_belongs_to_its_elements() {
        assert_eq!(
            attribute("rect", "width").unwrap().0,
            Kind::Length(Along::X)
        );
        assert_eq!(attribute("g", "width"), None);
        assert_eq!(attribute("text", "x").unwrap().0, Kind::Lengths(Along::X));
        assert_eq!(attribute("feSpotLight", "x").unwrap().0, Kind::Number);
        assert_eq!(
            attribute("feOffset", "x").unwrap().0,
            Kind::Length(Along::X)
        );
        assert_eq!(attribute("rect", "fill"), None);
        assert_eq!(attribute("svg", "viewbox"), None);
    }
}
