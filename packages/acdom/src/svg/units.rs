//! Lengths, number lists, `viewBox` and `preserveAspectRatio` as SVG attributes write them. The ones
//! acss reads as properties (`x`, `r`, `d`, `transform`...) come from the computed style instead.

use std::sync::Mutex;

use acss::ComputedStyle;
use kurbo::{Affine, Rect};

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

/// Reads numbers off the front of an attribute
pub(crate) struct Scanner<'a>(&'a str);

impl<'a> Scanner<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self(text.trim_start_matches(is_space))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// A number as SVG writes them (`.5`, `-3e2`, `1.` is not one with its dot)
    pub(crate) fn number(&mut self) -> Option<f64> {
        let bytes = self.0.as_bytes();
        let digits = |mut at: usize| {
            while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
            }
            at
        };
        let start = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
        let mut end = digits(start);
        let mut any = end > start;
        if bytes.get(end) == Some(&b'.') {
            let fraction = digits(end + 1);
            if fraction > end + 1 {
                end = fraction;
                any = true;
            }
        }
        if !any {
            return None;
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
            let exponent = digits(end + 1 + sign);
            // `1em` is a number and a unit
            if exponent > end + 1 + sign {
                end = exponent;
            }
        }
        let value: f64 = self.0.get(..end)?.parse().ok()?;
        self.0 = &self.0[end..];
        value.is_finite().then_some(value)
    }

    /// Skips white space and at most one comma
    pub(crate) fn separator(&mut self) {
        self.0 = self.0.trim_start_matches(is_space);
        if let Some(rest) = self.0.strip_prefix(',') {
            self.0 = rest.trim_start_matches(is_space);
        }
    }

    pub(crate) fn word(&mut self) -> &'a str {
        let end = self
            .0
            .find(|c: char| !c.is_ascii_alphabetic() && c != '%')
            .unwrap_or(self.0.len());
        let (word, rest) = self.0.split_at(end);
        self.0 = rest;
        word
    }

    fn length(&mut self) -> Option<Length> {
        let value = self.number()?;
        Some(Length {
            value,
            unit: Unit::named(self.word())?,
        })
    }
}

/// The numbers of a list, up to the first thing that is not one
pub(crate) fn numbers(text: &str) -> Vec<f64> {
    let mut scanner = Scanner::new(text);
    let mut out = Vec::new();
    while let Some(n) = scanner.number() {
        out.push(n);
        scanner.separator();
    }
    out
}

/// The numbers of a list of nothing else
pub(crate) fn only_numbers(text: &str) -> Option<Vec<f64>> {
    let mut scanner = Scanner::new(text);
    let mut out = Vec::new();
    while let Some(n) = scanner.number() {
        out.push(n);
        scanner.separator();
    }
    scanner.is_empty().then_some(out)
}

/// A whole attribute as one number
pub(crate) fn number(text: &str) -> Option<f64> {
    let mut scanner = Scanner::new(text);
    let value = scanner.number()?;
    scanner.separator();
    scanner.is_empty().then_some(value)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Unit {
    /// px, the absolute units (their px) and plain numbers
    Px(f64),
    Percent,
    Em,
    Ex,
    Rem,
    Ch,
    Vw,
    Vh,
    Vmin,
    Vmax,
}

impl Unit {
    fn named(name: &str) -> Option<Self> {
        const UNITS: [(&str, Unit); 18] = [
            ("", Unit::Px(1.0)),
            ("px", Unit::Px(1.0)),
            ("%", Unit::Percent),
            ("em", Unit::Em),
            ("ex", Unit::Ex),
            ("rem", Unit::Rem),
            ("ch", Unit::Ch),
            ("in", Unit::Px(96.0)),
            ("cm", Unit::Px(96.0 / 2.54)),
            ("mm", Unit::Px(96.0 / 25.4)),
            ("q", Unit::Px(96.0 / 101.6)),
            ("pt", Unit::Px(96.0 / 72.0)),
            ("pc", Unit::Px(16.0)),
            ("vw", Unit::Vw),
            ("vh", Unit::Vh),
            ("vmin", Unit::Vmin),
            ("vmax", Unit::Vmax),
            ("Q", Unit::Px(96.0 / 101.6)),
        ];
        UNITS
            .iter()
            .find(|(known, _)| known.eq_ignore_ascii_case(name))
            .map(|(_, unit)| *unit)
    }
}

/// A length or percentage of an attribute that is not a CSS property (`x1`, `refX`, a mask's `width`)
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Length {
    value: f64,
    unit: Unit,
}

/// What percentages are of (SVG 2 §8.9)
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Along {
    X,
    Y,
    /// neither: `sqrt((w² + h²) / 2)`
    Other,
}

/// What the lengths of an element resolve against
#[derive(Clone, Copy)]
pub(crate) struct Metrics<'a> {
    /// the nearest viewport's size in user units
    pub viewport: (f64, f64),
    /// the page's viewport, in CSS px
    pub page: (f64, f64),
    pub root_font_size: f64,
    /// measured for `ex` and `ch`; not to be locked where lengths are resolved
    pub fonts: &'a Mutex<parley::FontContext>,
}

impl Metrics<'_> {
    pub(crate) fn basis(&self, along: Along) -> f64 {
        let (w, h) = self.viewport;
        match along {
            Along::X => w,
            Along::Y => h,
            Along::Other => ((w * w + h * h) / 2.0).sqrt(),
        }
    }
}

impl Length {
    pub(crate) const fn percent(value: f64) -> Self {
        Self {
            value,
            unit: Unit::Percent,
        }
    }

    pub(crate) fn is_percent(self) -> bool {
        self.unit == Unit::Percent
    }

    pub(crate) fn as_percent(self) -> Option<f64> {
        self.is_percent().then_some(self.value)
    }

    /// In px, when nothing has to be known for that
    pub(crate) fn absolute(self) -> Option<f64> {
        match self.unit {
            Unit::Px(px) => Some(self.value * px),
            _ => None,
        }
    }

    pub(crate) const fn px(value: f64) -> Self {
        Self {
            value,
            unit: Unit::Px(1.0),
        }
    }

    /// A whole attribute as one length
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut scanner = Scanner::new(text.trim_end_matches(is_space));
        let length = scanner.length()?;
        scanner.is_empty().then_some(length)
    }

    /// The lengths of a list; none when some of it is not one
    pub(crate) fn list(text: &str) -> Vec<Self> {
        let mut scanner = Scanner::new(text.trim_end_matches(is_space));
        let mut out = Vec::new();
        while !scanner.is_empty() {
            let Some(length) = scanner.length() else {
                return Vec::new();
            };
            out.push(length);
            scanner.separator();
        }
        out
    }

    /// In user units, a percentage being one of `basis`
    pub(crate) fn resolve(self, basis: f64, metrics: &Metrics<'_>, style: &ComputedStyle) -> f64 {
        let font_size = f64::from(style.font_size());
        let (vw, vh) = metrics.page;
        let one = match self.unit {
            Unit::Px(px) => px,
            Unit::Percent => basis / 100.0,
            Unit::Em => font_size,
            Unit::Ex => crate::font_metrics::x_height(metrics.fonts, style),
            Unit::Ch => crate::font_metrics::zero_advance(metrics.fonts, style),
            Unit::Rem => metrics.root_font_size,
            Unit::Vw => vw / 100.0,
            Unit::Vh => vh / 100.0,
            Unit::Vmin => vw.min(vh) / 100.0,
            Unit::Vmax => vw.max(vh) / 100.0,
        };
        self.value * one
    }

    /// As a fraction of a bounding box's side (`objectBoundingBox` units): `50%` and `0.5` are half,
    /// `1in` is 96 times the side
    pub(crate) fn fraction(self, metrics: &Metrics<'_>, style: &ComputedStyle) -> f64 {
        self.resolve(1.0, metrics, style)
    }
}

/// A `viewBox`: `Err` when it is there but has a zero side, which disables rendering (SVG 2 §8.6);
/// `Ok(None)` when there is none or it is invalid
pub(crate) fn view_box(text: Option<&str>) -> Result<Option<Rect>, ()> {
    let Some(text) = text else { return Ok(None) };
    let mut scanner = Scanner::new(text);
    let mut sides = [0.0; 4];
    for side in &mut sides {
        let Some(n) = scanner.number() else {
            return Ok(None);
        };
        *side = n;
        scanner.separator();
    }
    let [x, y, w, h] = sides;
    if !scanner.is_empty() || w < 0.0 || h < 0.0 {
        return Ok(None);
    }
    if w == 0.0 || h == 0.0 {
        return Err(());
    }
    Ok(Some(Rect::new(x, y, x + w, y + h)))
}

/// `preserveAspectRatio`
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct AspectRatio {
    /// where the free space goes: 0 (min), 0.5 (mid) or 1 (max) in each axis; `None` stretches
    align: Option<(f64, f64)>,
    slice: bool,
}

impl Default for AspectRatio {
    fn default() -> Self {
        Self {
            align: Some((0.5, 0.5)),
            slice: false,
        }
    }
}

impl AspectRatio {
    /// `none`
    pub(crate) const STRETCH: Self = Self {
        align: None,
        slice: false,
    };

    /// The attribute, the default when it is missing or invalid
    pub(crate) fn parse(text: Option<&str>) -> Self {
        text.and_then(Self::parsed).unwrap_or_default()
    }

    pub(crate) fn parsed(text: &str) -> Option<Self> {
        let mut words = text.split_ascii_whitespace();
        let align = match words.next()? {
            "none" => None,
            word => {
                let along = |name: &str| match name {
                    "Min" => Some(0.0),
                    "Mid" => Some(0.5),
                    "Max" => Some(1.0),
                    _ => None,
                };
                let (x, y) = word.strip_prefix('x')?.split_once('Y')?;
                Some((along(x)?, along(y)?))
            }
        };
        let slice = match words.next() {
            None | Some("meet") => false,
            Some("slice") => true,
            Some(_) => return None,
        };
        words.next().is_none().then_some(Self { align, slice })
    }

    /// The transform that fits `content` into `viewport`
    pub(crate) fn fit(self, content: Rect, viewport: Rect) -> Affine {
        let (sx, sy) = (
            viewport.width() / content.width(),
            viewport.height() / content.height(),
        );
        let (sx, sy, (ax, ay)) = match self.align {
            None => (sx, sy, (0.0, 0.0)),
            Some(align) => {
                let k = if self.slice { sx.max(sy) } else { sx.min(sy) };
                (k, k, align)
            }
        };
        let tx = viewport.x0 + (viewport.width() - content.width() * sx) * ax - content.x0 * sx;
        let ty = viewport.y0 + (viewport.height() - content.height() * sy) * ay - content.y0 * sy;
        Affine::new([sx, 0.0, 0.0, sy, tx, ty])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_svg_writes_them() {
        assert_eq!(numbers("1,2 -3.5e1,.5-1"), [1.0, 2.0, -35.0, 0.5, -1.0]);
        assert_eq!(numbers("10 20 x 30"), [10.0, 20.0]);
        assert_eq!(only_numbers("10 20 x 30"), None);
        assert_eq!(only_numbers(" 10,20 "), Some(vec![10.0, 20.0]));
        assert_eq!(number(" 4 "), Some(4.0));
        assert_eq!(number("4px"), None);
    }

    #[test]
    fn lengths_have_units() {
        assert_eq!(Length::parse("2em").map(|l| l.unit), Some(Unit::Em));
        assert_eq!(Length::parse("1e1%"), Some(Length::percent(10.0)));
        assert_eq!(Length::parse("12"), Some(Length::px(12.0)));
        assert_eq!(Length::parse("12 px"), None);
        assert_eq!(Length::parse("12furlong"), None);
        assert_eq!(Length::list("1, 2 3").len(), 3);
        assert_eq!(Length::list("1, x").len(), 0);
    }

    #[test]
    fn a_view_box_with_a_zero_side_disables_rendering() {
        assert_eq!(view_box(Some("0 0 0 10")), Err(()));
        assert_eq!(view_box(Some("0 0 -1 10")), Ok(None));
        assert_eq!(
            view_box(Some("1,2,3,4")),
            Ok(Some(Rect::new(1.0, 2.0, 4.0, 6.0)))
        );
    }

    #[test]
    fn preserve_aspect_ratio_places_the_free_space() {
        let content = Rect::new(0.0, 0.0, 10.0, 10.0);
        let viewport = Rect::new(0.0, 0.0, 40.0, 20.0);
        let fit = |text: &str| {
            AspectRatio::parse(Some(text))
                .fit(content, viewport)
                .as_coeffs()
        };
        assert_eq!(fit("xMidYMid"), [2.0, 0.0, 0.0, 2.0, 10.0, 0.0]);
        assert_eq!(fit("xMaxYMin meet"), [2.0, 0.0, 0.0, 2.0, 20.0, 0.0]);
        assert_eq!(fit("xMidYMax slice"), [4.0, 0.0, 0.0, 4.0, 0.0, -20.0]);
        assert_eq!(fit("none"), [4.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        assert_eq!(fit("bogus"), fit("xMidYMid meet"));
    }
}
