//! acrender: the value a \<progress\> or \<meter\> shows, from its attributes
//! (https://html.spec.whatwg.org/#the-progress-element, https://html.spec.whatwg.org/#the-meter-element)

use markup5ever::{LocalName, local_name, ns};

use super::ElementData;

/// Which region of its gauge a \<meter\>'s value is in
/// (https://html.spec.whatwg.org/#the-meter-element, "UA requirements for regions of the gauge")
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaugeRegion {
    Optimum,
    Suboptimal,
    EvenLessGood,
}

/// What a \<progress\> or \<meter\> shows
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gauge {
    /// A \<progress\>: the done part as a fraction (0..=1), `None` while indeterminate
    Progress(Option<f64>),
    /// A \<meter\>: its value as a fraction of its range (0..=1) and the region it is in
    Meter(f64, GaugeRegion),
}

impl ElementData {
    /// The gauge of an HTML \<progress\> or \<meter\>, `None` for any other element
    pub fn gauge(&self) -> Option<Gauge> {
        if self.name.ns != ns!(html) {
            return None;
        }
        match self.name.local {
            local_name!("progress") => Some(Gauge::Progress(self.progress_position())),
            local_name!("meter") => Some(self.meter_gauge()),
            _ => None,
        }
    }

    /// Whether the attribute `name` changes what the element's gauge shows
    pub(crate) fn feeds_gauge(&self, name: &LocalName) -> bool {
        if self.name.ns != ns!(html) {
            return false;
        }
        match self.name.local {
            local_name!("progress") => matches!(*name, local_name!("value") | local_name!("max")),
            local_name!("meter") => matches!(
                *name,
                local_name!("value")
                    | local_name!("min")
                    | local_name!("max")
                    | local_name!("low")
                    | local_name!("high")
                    | local_name!("optimum")
            ),
            _ => false,
        }
    }

    /// A progress bar is indeterminate without a `value` attribute; otherwise its position is
    /// value / max, max being 1 unless it parses to more than 0 and value clamped to 0..=max (an
    /// unparsable value is 0)
    fn progress_position(&self) -> Option<f64> {
        let value = self.attr(local_name!("value"))?;
        let max = self
            .number(local_name!("max"))
            .filter(|max| *max > 0.0)
            .unwrap_or(1.0);
        let value = parse_float(value).unwrap_or(0.0).clamp(0.0, max);
        Some(value / max)
    }

    /// The meter's minimum, maximum, value, low, high and optimum points, each defaulted and
    /// clamped as the HTML standard says, and the region the value falls in (with the boundaries
    /// Chromium uses)
    fn meter_gauge(&self) -> Gauge {
        let min = self.number(local_name!("min")).unwrap_or(0.0);
        let max = self.number(local_name!("max")).unwrap_or(1.0).max(min);
        let value = self
            .number(local_name!("value"))
            .unwrap_or(0.0)
            .clamp(min, max);
        let low = self
            .number(local_name!("low"))
            .unwrap_or(min)
            .clamp(min, max);
        let high = self
            .number(local_name!("high"))
            .unwrap_or(max)
            .clamp(low, max);
        let optimum = self
            .number(local_name!("optimum"))
            .unwrap_or((min + max) / 2.0)
            .clamp(min, max);
        let region = if (low..=high).contains(&optimum) {
            if (low..=high).contains(&value) {
                GaugeRegion::Optimum
            } else {
                GaugeRegion::Suboptimal
            }
        } else if optimum > high {
            if value > high {
                GaugeRegion::Optimum
            } else if value >= low {
                GaugeRegion::Suboptimal
            } else {
                GaugeRegion::EvenLessGood
            }
        } else if value < low {
            GaugeRegion::Optimum
        } else if value <= high {
            GaugeRegion::Suboptimal
        } else {
            GaugeRegion::EvenLessGood
        };
        let fraction = if max > min {
            (value - min) / (max - min)
        } else {
            0.0
        };
        Gauge::Meter(fraction, region)
    }

    fn number(&self, name: LocalName) -> Option<f64> {
        self.attr(name).and_then(parse_float)
    }
}

/// The HTML rules for parsing floating-point number values
/// (https://html.spec.whatwg.org/#rules-for-parsing-floating-point-number-values): leading ASCII
/// white space is skipped, then a sign, digits, a fraction and an exponent are read for as long as
/// they form a number and the rest is ignored
pub(crate) fn parse_float(input: &str) -> Option<f64> {
    let text = input.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let bytes = text.as_bytes();
    let digits_from = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        at
    };
    let start = usize::from(matches!(bytes.first(), Some(b'-' | b'+')));
    let mut end = digits_from(start);
    if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end = digits_from(end + 1);
    } else if end == start {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'-' | b'+')));
        let exponent = digits_from(end + 1 + sign);
        if exponent > end + 1 + sign {
            end = exponent;
        }
    }
    let number: f64 = text[..end].parse().ok()?;
    number.is_finite().then_some(number + 0.0)
}

#[cfg(test)]
mod tests {
    use super::parse_float;

    #[test]
    fn floats_parse_as_the_html_rules_say() {
        let cases = [
            ("0.25", Some(0.25)),
            ("  3", Some(3.0)),
            ("+2", Some(2.0)),
            ("-.5", Some(-0.5)),
            (".5", Some(0.5)),
            ("1.", Some(1.0)),
            ("1.e3", Some(1.0)),
            ("2e2", Some(200.0)),
            ("2E-1x", Some(0.2)),
            ("7e", Some(7.0)),
            ("4px", Some(4.0)),
            ("-0", Some(0.0)),
            ("", None),
            ("-", None),
            ("x1", None),
            (".", None),
            ("1e400", None),
        ];
        for (text, want) in cases {
            assert_eq!(parse_float(text), want, "{text:?}");
        }
    }
}
