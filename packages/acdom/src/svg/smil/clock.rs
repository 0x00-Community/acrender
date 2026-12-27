//! Times, and the `begin` and `end` lists, as SMIL writes them (SMIL 3.0 § 5.4)

/// Microseconds on the clock of a document fragment
pub(crate) type Time = i64;

/// Later than any other time
pub(crate) const INDEFINITE: Time = i64::MAX;
/// A list has no more conditions than this; the rest of them are left out
const CONDITIONS: usize = 1_000;
/// The latest time that is one
const LAST: Time = 1 << 61;

pub(crate) fn from_seconds(seconds: f64) -> Time {
    let last = LAST as f64;
    (seconds * 1e6).round().clamp(-last, last) as Time
}

pub(crate) fn seconds(time: Time) -> f64 {
    time as f64 / 1e6
}

/// `time` later by `by`
pub(crate) fn after(time: Time, by: Time) -> Time {
    if time == INDEFINITE || by == INDEFINITE {
        return INDEFINITE;
    }
    time.saturating_add(by).clamp(-LAST, LAST)
}

pub(crate) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c')
}

fn digits(text: &str) -> Option<f64> {
    let all = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    all.then(|| text.parse().ok()).flatten()
}

/// `12` or `12.5`
fn decimal(text: &str) -> Option<f64> {
    match text.split_once('.') {
        Some((whole, fraction)) => {
            digits(whole)?;
            digits(fraction)?;
            text.parse().ok()
        }
        None => digits(text),
    }
}

/// The two digits of minutes or seconds
fn sixtieths(text: &str) -> Option<f64> {
    let two = text.split('.').next().is_some_and(|whole| whole.len() == 2);
    decimal(text).filter(|&value| two && value < 60.0)
}

/// A clock value without a sign: `02:30:03`, `02:33.5`, `3.2h`, `45min`, `30s`, `5ms`, `12.467`
pub(crate) fn clock_value(text: &str) -> Option<Time> {
    let text = text.trim_matches(is_space);
    let parts: Vec<&str> = text.split(':').collect();
    let value = match parts[..] {
        [count] => {
            let unit = count
                .find(|c: char| c.is_ascii_alphabetic())
                .unwrap_or(count.len());
            let (count, unit) = count.split_at(unit);
            let unit = match unit {
                "h" => 3600.0,
                "min" => 60.0,
                "s" | "" => 1.0,
                "ms" => 1e-3,
                _ => return None,
            };
            decimal(count)? * unit
        }
        [minutes, seconds] => digits(minutes).and(sixtieths(minutes))? * 60.0 + sixtieths(seconds)?,
        [hours, minutes, seconds] => {
            let minutes = digits(minutes).and(sixtieths(minutes))?;
            digits(hours)? * 3600.0 + minutes * 60.0 + sixtieths(seconds)?
        }
        _ => return None,
    };
    Some(from_seconds(value))
}

/// A clock value with a sign or without
fn offset(text: &str) -> Option<Time> {
    let text = text.trim_matches(is_space);
    match text.strip_prefix('-') {
        Some(rest) => clock_value(rest).map(|time| -time),
        None => clock_value(text.strip_prefix('+').unwrap_or(text)),
    }
}

/// What gives an instance time of a `begin` or an `end` list
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Moment {
    /// The start of the fragment
    Start,
    Indefinite,
    /// Another animation begins, or ends
    Sync {
        id: String,
        begin: bool,
    },
    /// Another animation (or its own) comes to a repetition
    Repeat {
        id: Option<String>,
        count: u32,
    },
    /// An event at an element, the target of the animation if there is no id
    Event {
        id: Option<String>,
        name: String,
    },
    Key(char),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Condition {
    pub(crate) moment: Moment,
    pub(crate) offset: Time,
}

/// The conditions of a `begin` or `end` list; what is not one is left out
pub(crate) fn conditions(list: &str) -> Vec<Condition> {
    list.split(';')
        .filter_map(|item| condition(item.trim_matches(is_space)))
        .take(CONDITIONS)
        .collect()
}

fn condition(text: &str) -> Option<Condition> {
    if text == "indefinite" {
        return Some(Condition {
            moment: Moment::Indefinite,
            offset: 0,
        });
    }
    if text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-')) {
        return Some(Condition {
            moment: Moment::Start,
            offset: offset(text)?,
        });
    }
    let (name, offset) = split_offset(text);
    let (id, name) = split_id(name.trim_matches(is_space))?;
    let moment = match (id, name.as_str()) {
        (Some(id), "begin" | "end") => Moment::Sync {
            id,
            begin: name == "begin",
        },
        (None, "begin" | "end") => return None,
        (id, _) => match argument(&name) {
            Some(("repeat", count)) => Moment::Repeat {
                id,
                count: count.trim_matches(is_space).parse().ok()?,
            },
            Some(("accessKey", key)) if id.is_none() => {
                let mut key = key.chars();
                match (key.next(), key.next()) {
                    (Some(key), None) => Moment::Key(key),
                    _ => return None,
                }
            }
            Some(_) => return None,
            None => Moment::Event { id, name },
        },
    };
    Some(Condition { moment, offset })
}

/// The last sign with a clock value after it is where the offset starts: a name may have hyphens
fn split_offset(text: &str) -> (&str, Time) {
    let signs = text.char_indices().rev();
    for (at, _) in signs.filter(|(_, c)| matches!(c, '+' | '-')) {
        if text[..at].ends_with('\\') {
            continue;
        }
        if let Some(offset) = offset(&text[at..]) {
            return (&text[..at], offset);
        }
    }
    (text, 0)
}

/// `id.name`, where a dot of the id has a backslash before it
fn split_id(text: &str) -> Option<(Option<String>, String)> {
    let mut id = None;
    let mut name = String::new();
    let mut escaped = false;
    for c in text.chars() {
        match c {
            '\\' if !escaped => escaped = true,
            '.' if !escaped && id.is_none() => id = Some(std::mem::take(&mut name)),
            _ if is_space(c) => return None,
            _ => {
                name.push(c);
                escaped = false;
            }
        }
    }
    let empty = name.is_empty() || id.as_ref().is_some_and(String::is_empty);
    (!empty).then_some((id, name))
}

fn argument(name: &str) -> Option<(&str, &str)> {
    name.strip_suffix(')')?.split_once('(')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_values_are_read_as_smil_writes_them() {
        let good = [
            ("02:30:03", 9003.0),
            ("50:00:10.25", 180_010.25),
            ("02:33", 153.0),
            ("00:10.5", 10.5),
            ("3.2h", 11520.0),
            ("45min", 2700.0),
            ("30s", 30.0),
            ("5ms", 0.005),
            ("12.467", 12.467),
            (" 4 ", 4.0),
            ("100:00:01", 360_001.0),
        ];
        for (text, value) in good {
            assert_eq!(clock_value(text), Some(from_seconds(value)), "{text}");
        }
        let bad = [
            "",
            "s",
            "1 s",
            "1.",
            ".5",
            "30:99",
            "00:59:59.",
            "00:59:9.9",
            "00:59:.9",
            "00:59:009",
            ":30:01",
            "01::01",
            "5:30",
            "60:10",
            "1S",
            "-1s",
            "1:2:3:4",
            "1e3",
            "00.5:10",
        ];
        for text in bad {
            assert_eq!(clock_value(text), None, "{text}");
        }
    }

    #[test]
    fn a_list_has_times_and_the_moments_of_others() {
        let of = |moment, offset| Condition {
            moment,
            offset: from_seconds(offset),
        };
        let sync = |id: &str, begin| Moment::Sync {
            id: id.into(),
            begin,
        };
        let event = |id: Option<&str>, name: &str| Moment::Event {
            id: id.map(str::to_owned),
            name: name.into(),
        };
        let list = "1s; -2 ;+ 3s;indefinite;a.begin;b-c.end - 1.5s;click+1s;x.focusin; repeat(3);\
                    d.repeat( 2 )+1s;accessKey(k);my\\.a.begin;;1x;begin;.end;a b.end;c.repeat(x)";
        let repeat = |id: Option<&str>, count| Moment::Repeat {
            id: id.map(str::to_owned),
            count,
        };
        assert_eq!(
            conditions(list),
            [
                of(Moment::Start, 1.0),
                of(Moment::Start, -2.0),
                of(Moment::Start, 3.0),
                of(Moment::Indefinite, 0.0),
                of(sync("a", true), 0.0),
                of(sync("b-c", false), -1.5),
                of(event(None, "click"), 1.0),
                of(event(Some("x"), "focusin"), 0.0),
                of(repeat(None, 3), 0.0),
                of(Moment::Key('k'), 0.0),
                of(sync("my.a", true), 0.0),
            ]
        );
    }

    #[test]
    fn a_time_too_far_away_is_the_last_one() {
        assert_eq!(clock_value("99999999999999999999h"), Some(LAST));
        assert_eq!(after(LAST, LAST), LAST);
        assert_eq!(after(1, INDEFINITE), INDEFINITE);
    }
}
