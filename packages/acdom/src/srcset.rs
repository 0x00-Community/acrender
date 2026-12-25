//! acrender: the image sources of `<img srcset sizes>`, `<picture><source>` and
//! `<link imagesrcset imagesizes>` (HTML "images", "source sets"): reading them, and which one is
//! picked. The picking is Chrome's (`PickBestImageCandidate`), the spec leaves it open.

use std::borrow::Cow;

/// One image source of a source set
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Candidate<'a> {
    pub url: Cow<'a, str>,
    pub size: Descriptor,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Descriptor {
    /// `1.5x`, or nothing, which is `1x`
    Density(f64),
    /// `640w`
    Width(u32),
}

/// The most candidates that are read of one `srcset`: more are not looked at
const MOST: usize = 4096;

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{c}' | '\r')
}

/// HTML "parse a srcset attribute"
pub(crate) fn parse_srcset(text: &str) -> Vec<Candidate<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    for _ in 0..MOST {
        rest = rest.trim_start_matches(|c| is_space(c) || c == ',');
        if rest.is_empty() {
            break;
        }
        let (url, after) = rest.split_at(rest.find(is_space).unwrap_or(rest.len()));
        rest = after;
        let bare = url.trim_end_matches(',');
        let descriptors = match bare.len() == url.len() {
            true => {
                let (own, after) = descriptors(rest);
                rest = after;
                own
            }
            false => Vec::new(),
        };
        if let Some(size) = descriptor(&descriptors) {
            out.push(Candidate {
                url: Cow::Borrowed(bare),
                size,
            });
        }
    }
    out
}

/// The descriptors at the start of `text`, up to a comma outside parentheses, and what is after it
fn descriptors(text: &str) -> (Vec<&str>, &str) {
    let mut out = Vec::new();
    let mut start = None;
    let mut in_parens = false;
    for (at, c) in text.char_indices() {
        let ends = !in_parens && (is_space(c) || c == ',');
        match (ends, start) {
            (true, Some(from)) => {
                out.push(&text[from..at]);
                start = None;
            }
            (false, None) => start = Some(at),
            _ => {}
        }
        if ends && c == ',' {
            return (out, &text[at + 1..]);
        }
        match c {
            '(' => in_parens = true,
            ')' => in_parens = false,
            _ => {}
        }
    }
    out.extend(start.map(|from| &text[from..]));
    (out, "")
}

/// What the descriptors of a candidate say, None when they are wrong: the candidate is dropped
fn descriptor(all: &[&str]) -> Option<Descriptor> {
    let (mut width, mut density, mut height) = (None, None, None);
    for descriptor in all {
        let mut chars = descriptor.chars();
        let unit = chars.next_back()?;
        let value = chars.as_str();
        match unit {
            'w' if width.is_none() && density.is_none() => {
                width = Some(positive_integer(value)?);
            }
            'x' if width.is_none() && density.is_none() && height.is_none() => {
                density = Some(floating_point(value).filter(|d| *d >= 0.0)?);
            }
            'h' if height.is_none() && density.is_none() => {
                height = Some(positive_integer(value)?);
            }
            _ => return None,
        }
    }
    match (width, density, height) {
        (None, _, Some(_)) => None,
        (Some(width), ..) => Some(Descriptor::Width(width)),
        (None, density, None) => Some(Descriptor::Density(density.unwrap_or(1.0))),
    }
}

/// HTML "valid non-negative integer", above zero
fn positive_integer(text: &str) -> Option<u32> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits
        .then(|| {
            text.parse::<u64>()
                .map_or(u32::MAX, |n| n.min(u32::MAX.into()) as u32)
        })
        .filter(|n| *n > 0)
}

/// HTML "valid floating-point number"
fn floating_point(text: &str) -> Option<f64> {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], Some(&unsigned[at + 1..])),
        None => (unsigned, None),
    };
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole.is_empty() || digits(whole)) && digits(fraction),
        None => digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)));
    (mantissa_ok && exponent_ok)
        .then(|| text.parse().ok())
        .flatten()
        .filter(|n: &f64| n.is_finite())
}

/// The candidate of `set` that suits a screen of `dppx` device pixels per CSS px, with its density.
/// `src` is the `src` beside it, a candidate of `1x` that `w` descriptors put aside; `source_size` is
/// asked for only when there are `w` descriptors.
pub(crate) fn pick<'a>(
    set: Vec<Candidate<'a>>,
    src: Option<&'a str>,
    dppx: f64,
    source_size: impl FnOnce() -> f64,
) -> Option<(Cow<'a, str>, f64)> {
    let has_widths = set.iter().any(|c| matches!(c.size, Descriptor::Width(_)));
    let size = if has_widths { source_size() } else { 1.0 };
    let mut all: Vec<(Cow<'a, str>, f64)> = set
        .into_iter()
        .map(|candidate| {
            let density = match candidate.size {
                Descriptor::Density(density) => density,
                Descriptor::Width(width) if size > 0.0 => f64::from(width) / size,
                Descriptor::Width(_) => f64::INFINITY,
            };
            (candidate.url, density)
        })
        .collect();
    if let Some(src) = src.filter(|src| !src.is_empty() && !has_widths) {
        all.push((Cow::Borrowed(src), 1.0));
    }
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    all.dedup_by(|later, first| later.1 == first.1);
    let mut picked = 0;
    while let Some((_, next)) = all.get(picked + 1) {
        let current = all[picked].1;
        if *next >= dppx {
            let nearer = dppx >= (current * next).sqrt() || (dppx <= 1.0 && dppx > current);
            picked += usize::from(nearer);
            break;
        }
        picked += 1;
    }
    (picked < all.len()).then(|| all.swap_remove(picked))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Vec<(String, Descriptor)> {
        parse_srcset(text)
            .into_iter()
            .map(|c| (c.url.into_owned(), c.size))
            .collect()
    }

    #[test]
    fn a_srcset_is_urls_with_descriptors() {
        let x = |url: &str, density| (url.to_owned(), Descriptor::Density(density));
        let w = |url: &str, width| (url.to_owned(), Descriptor::Width(width));
        assert_eq!(read(""), []);
        assert_eq!(read(" , ,, "), []);
        assert_eq!(read("a"), [x("a", 1.0)]);
        assert_eq!(
            read("a, b 2x,c 1.5x"),
            [x("a", 1.0), x("b", 2.0), x("c", 1.5)]
        );
        assert_eq!(read("a,b 2x"), [x("a,b", 2.0)]);
        assert_eq!(
            read("data:,a ( , data:,b 1x, ), data:,c"),
            [x("data:,c", 1.0)]
        );
        assert_eq!(read("a 100w 50h, b 200w"), [w("a", 100), w("b", 200)]);
        assert_eq!(
            read("a 1e2x, b .5x, c -0x"),
            [x("a", 100.0), x("b", 0.5), x("c", 0.0)]
        );
        for wrong in [
            "0w", "-1w", "+1w", "1.5w", "1x 1x", "1w 1x", "50h", "1h 1x", "x", "w", "1.x", "+1x",
            "-1x", "1", "1X", "1dppx", "é",
        ] {
            assert_eq!(read(&format!("a {wrong}")), [], "{wrong}");
        }
    }

    #[test]
    fn the_candidate_near_the_density_of_the_screen_is_picked() {
        let picked = |set: &str, src: Option<&str>, dppx: f64, size: f64| {
            pick(parse_srcset(set), src, dppx, || size).map(|(url, d)| format!("{url} {d}"))
        };
        let of = |text: &str| Some(text.to_owned());
        assert_eq!(picked("", None, 1.0, 1.0), None);
        assert_eq!(picked("", Some(""), 1.0, 1.0), None);
        assert_eq!(picked("", Some("s"), 2.0, 1.0), of("s 1"));
        assert_eq!(picked("b 2x", Some("s"), 1.0, 1.0), of("s 1"));
        assert_eq!(picked("b 2x", Some("s"), 1.5, 1.0), of("b 2"));
        assert_eq!(picked("b 2x", Some("s"), 1.4, 1.0), of("s 1"));
        assert_eq!(picked("b 2x", Some("s"), 3.0, 1.0), of("b 2"));
        assert_eq!(picked("a 1x, b 1x", Some("s"), 1.0, 1.0), of("a 1"));
        assert_eq!(picked("a .5x, b 9x", None, 0.9, 1.0), of("b 9"));
        let widths = "s 400w, m 800w, l 1600w";
        assert_eq!(picked(widths, Some("src"), 1.0, 400.0), of("s 1"));
        assert_eq!(picked(widths, Some("src"), 2.0, 400.0), of("m 2"));
        assert_eq!(picked(widths, Some("src"), 2.0, 1000.0), of("l 1.6"));
        assert_eq!(picked(widths, None, 1.0, 0.0), of("s inf"));
    }
}
