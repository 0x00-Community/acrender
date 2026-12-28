//! acrender: `text-wrap: balance`: the lines of a paragraph (what a forced break ends) are broken so that they come out
//! about as long as each other, in no more of them than it takes. As in Chrome only for a few lines, as in a heading,
//! and where the squares of what they leave of their room add up to least ([`Even`]).
//!
//! Text with hyphens in words, or with edges repeated on every line, is broken in the least room that takes no more
//! lines instead, and so is text with very many places to break it at.

use parley::{BreakLines, BreakReason, BreakerState, YieldData};
use std::collections::HashMap;

use crate::node::{TextBrush, TextLayout};

const MOST_LINES: usize = 6;

/// How many lines are tried for a paragraph
const MOST_TRIES: usize = 4000;

/// A line as it was broken in all the room it has
struct Line {
    room: f32,
    /// the paragraph ends with it
    last: bool,
}

/// The rest of a paragraph from the start of one of its lines on, broken best
#[derive(Clone, Copy)]
struct Rest {
    /// The squares of what its lines leave of their room, added up; none when it does not fit
    left: f32,
    /// The room that ends its first line where it should
    room: f32,
}

/// The search for the lines of a paragraph that are most even
struct Even<'a> {
    lines: &'a [Line],
    width: f32,
    tries: usize,
    /// What was found out, by the number of the line and how much of the text is before it, in quarters of a pixel
    found: HashMap<(usize, i64), Rest>,
    /// Where it ends, when it is cut off
    end: Option<End>,
}

/// A line as it is tried
struct Try {
    reason: BreakReason,
    /// how long its text is, and how long the line is without the white space hanging at its end
    advance: f32,
    shown: f32,
}

/// Where the text of a paragraph ends that is cut off
struct End {
    /// How wide the text is that shows, without what hangs at its end
    advance: f32,
}

/// The lines that show of text that is cut off
#[derive(Clone, Copy)]
pub(super) struct Cut {
    pub lines: usize,
    /// The last of them has the mark alone
    pub alone: bool,
}

/// How lines come out that are balanced
#[derive(Default)]
pub(super) struct Balanced {
    /// The lines that end elsewhere than they would, each with how many characters it has
    pub ends: Vec<(usize, u32)>,
    /// Which line has the end of what shows of text that is cut off
    pub last: Option<usize>,
}

impl Even<'_> {
    /// Whether `advance` of the paragraph is all that shows of it
    fn reaches_end(&self, advance: f32) -> bool {
        (self.end.as_ref()).is_some_and(|end| advance >= end.advance - STEP)
    }

    /// The next line in `room`; none when there is no more text
    fn line(&mut self, breaker: &mut BreakLines<'_, TextBrush>, room: f32) -> Option<Try> {
        self.tries += 1;
        super::clones::Taken::default().give(breaker.state_mut(), 0.0, room, self.width);
        loop {
            match breaker.break_next()? {
                YieldData::LineBreak(line) => {
                    return Some(Try {
                        reason: line.reason,
                        advance: line.metrics.advance,
                        shown: line.metrics.indent + line.metrics.advance
                            - line.metrics.hanging_advance,
                    });
                }
                YieldData::FloatedBox(_) | YieldData::MaxHeightExceeded(_) => {}
            }
        }
    }

    /// The rest of the paragraph from `breaker` on, which is at its line `nth` and has `before` behind it. None when
    /// too many lines were tried
    fn rest(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        nth: usize,
        before: f32,
    ) -> Option<Rest> {
        let mut best = Rest {
            left: f32::INFINITY,
            room: f32::INFINITY,
        };
        let Some(own) = self.lines.get(nth).map(|line| line.room) else {
            return Some(best);
        };
        let key = (nth, (before * 4.0).round() as i64);
        if let Some(known) = self.found.get(&key) {
            return Some(*known);
        }
        let start: BreakerState = breaker.state().clone();
        let mut room = own + ROUNDING;
        loop {
            if self.tries > MOST_TRIES {
                return None;
            }
            let line = self.line(breaker, room);
            let is_longest = best.room.is_infinite();
            let reached =
                (line.as_ref()).is_none_or(|line| self.reaches_end(before + line.advance));
            let (ends, fits, shown) = match &line {
                _ if reached && let Some(end) = &self.end => {
                    let shown = end.advance - before;
                    (true, shown <= room, shown)
                }
                Some(line) => (
                    matches!(line.reason, BreakReason::Explicit | BreakReason::None),
                    line.shown <= room && line.reason != BreakReason::Emergency,
                    line.shown,
                ),
                None => (true, true, 0.0),
            };
            // a line is not shorter than its first word, and that word is broken for none
            if !fits && !is_longest {
                breaker.revert_to(start);
                break;
            }
            let after = match &line {
                Some(line) if !ends => self.rest(breaker, nth + 1, before + line.advance)?.left,
                _ if self.end.is_none() => 0.0,
                _ if !fits => f32::INFINITY,
                // the mark is behind the text, or alone on the line after it
                _ => match self.lines.get(nth + 1..) {
                    Some([]) | None => 0.0,
                    Some([line]) => line.room.powi(2),
                    Some(_) => f32::INFINITY,
                },
            };
            breaker.revert_to(start.clone());
            let left = (own - shown).max(0.0).powi(2) + after;
            // (of ones as good the longer)
            if is_longest || left < best.left * (1.0 - 1e-4) {
                best = Rest { left, room };
            }
            room = shown - STEP;
            if !fits || room <= 0.0 {
                break;
            }
        }
        self.found.insert(key, best);
        Some(best)
    }

    /// Breaks the lines of the paragraph `breaker` is at the start of; which of them is the
    /// last, when it did
    fn break_lines(mut self, breaker: &mut BreakLines<'_, TextBrush>) -> Option<usize> {
        let start = breaker.state().clone();
        let Some(all) = self
            .rest(breaker, 0, 0.0)
            .filter(|all| all.left.is_finite())
        else {
            breaker.revert_to(start);
            return None;
        };
        let mut before = 0.0;
        let mut rest = all;
        for nth in 1.. {
            let line = self.line(breaker, rest.room);
            let Some(line) = line
                .filter(|line| !matches!(line.reason, BreakReason::Explicit | BreakReason::None))
                .filter(|line| !self.reaches_end(before + line.advance))
            else {
                return Some(nth - 1);
            };
            before += line.advance;
            let key = (nth, (before * 4.0_f32).round() as i64);
            let Some(next) = self.found.get(&key) else {
                breaker.revert_to(start);
                return None;
            };
            rest = *next;
        }
        None
    }
}

const ROUNDING: f32 = 0.01;

/// How much shorter a line is tried next
const STEP: f32 = 0.05;

/// The lines of `inline`, broken already, that end elsewhere when they are balanced: how many characters each keeps, as
/// `break_next_with_length` takes them. Of text that is
/// `cut` off, only what shows is balanced, in as many lines as it had with its mark. `narrowest` is
/// the min-content width: a line never gets less room; `width` is that of the box, and `precision` is how close to the least room it goes.
pub(super) fn balanced_lines(
    inline: &mut TextLayout,
    cut: Option<Cut>,
    [narrowest, width]: [f32; 2],
    precision: f32,
) -> Balanced {
    let rounding = super::slack(inline.layout.scale());
    // the room beside a float is known for the lines there were when it was placed
    let is_float = |id| crate::node::InlineEdge::of(id).is_none();
    let beside = |float: &parley::FloatedBox| float.index > 0 && is_float(float.id);
    if inline.layout.floated_boxes().any(beside) {
        return Balanced::default();
    }
    // where the text that shows ends, and how much of it the lines before each have
    let end = cut.and_then(|cut| {
        let with_text = cut.lines - usize::from(cut.alone);
        let last = inline.layout.get(with_text.checked_sub(1)?)?;
        let hanging = last.metrics().hanging_advance;
        let lines = inline.layout.lines().take(with_text);
        let advances: Vec<f32> = lines.map(|line| line.metrics().advance).collect();
        Some((last.text_range().end, advances, hanging))
    });
    let lines: Vec<Line> = inline
        .layout
        .lines()
        .map(|line| {
            let metrics = line.metrics();
            Line {
                room: match inline.clones.is_empty() {
                    true => metrics.inline_max_coord - metrics.inline_min_coord,
                    // (that is without the edges repeated on the line)
                    false => width,
                },
                last: matches!(
                    line.break_reason(),
                    BreakReason::Explicit | BreakReason::None
                ),
            }
        })
        .collect();

    let mut balanced: Vec<std::ops::Range<usize>> = Vec::new();
    let mut hyphens = super::hyphens::Lines::new(&inline.hyphens);
    let mut clones = super::clones::Lines::new((&inline.clones, &inline.text), &inline.layout);
    let is_plain = hyphens.is_none() && clones.is_none();
    let mut breaker = inline.layout.break_lines();
    breaker.state_mut().set_layout_max_advance(width + rounding);
    // Breaks the lines of one paragraph, each in `less` than the room it has; whether that was all of it
    let mut fill = |breaker: &mut parley::BreakLines<'_, _>,
                    clones: &mut Option<super::clones::Lines<'_>>,
                    lines: &[Line],
                    less: f32| {
        for line in lines {
            let room = line.room - less + rounding;
            let edges = (clones.as_ref()).map_or_else(Default::default, |clones| clones.taken());
            edges.give(breaker.state_mut(), 0.0, room, width + rounding);
            if let Some(clones) = clones {
                clones.start(breaker);
            }
            if let Some(hyphens) = &mut hyphens {
                hyphens.start(breaker);
            }
            loop {
                match breaker.break_next() {
                    Some(YieldData::FloatedBox(found)) => {
                        if let Some(hyphens) = &mut hyphens {
                            hyphens.meets(&found);
                        }
                        if let Some(clones) = clones {
                            clones.meets(&found);
                        }
                    }
                    Some(YieldData::LineBreak(line))
                        if hyphens
                            .as_mut()
                            .is_some_and(|hyphens| hyphens.refuses(breaker, &line)) => {}
                    Some(YieldData::LineBreak(line)) => {
                        if let Some(clones) = clones {
                            if clones.refuses(breaker, &line, room) {
                                let edges = clones.taken();
                                edges.give(breaker.state_mut(), 0.0, room, width + rounding);
                                if let Some(hyphens) = &mut hyphens {
                                    hyphens.start(breaker);
                                }
                                continue;
                            }
                            clones.end(Some(&line));
                        }
                        match line.reason {
                            BreakReason::Explicit | BreakReason::None => return true,
                            _ => break,
                        }
                    }
                    Some(_) => {}
                    None => return true,
                }
            }
        }
        false
    };
    let mut first = 0;
    let mut ends_at = None;
    for paragraph in lines.split_inclusive(|line| line.last) {
        let range = first..first + paragraph.len();
        first = range.end;
        let most = paragraph.iter().map(|line| line.room).fold(0.0, f32::max);
        let is_cut = cut.is_some_and(|cut| range.end >= cut.lines && range.start < cut.lines);
        let is_behind = cut.is_some_and(|cut| range.start >= cut.lines);
        if is_cut
            && is_plain
            && let (Some(cut), Some((_, advances, hanging))) = (cut, &end)
        {
            let shown = &lines[range.start..cut.lines];
            let advances = advances.get(range.start..).unwrap_or_default();
            let even = Even {
                lines: shown,
                width: width + rounding,
                tries: 0,
                found: HashMap::default(),
                end: Some(End {
                    advance: advances.iter().sum::<f32>() - hanging,
                }),
            };
            if (2..=MOST_LINES).contains(&shown.len())
                && !advances.is_empty()
                && let Some(last) = even.break_lines(&mut breaker)
            {
                ends_at = Some(range.start + last);
                balanced.push(range.start..range.start + last + 1);
            }
            break;
        }
        if is_cut || is_behind || !(2..=MOST_LINES).contains(&paragraph.len()) || narrowest >= most
        {
            fill(&mut breaker, &mut clones, paragraph, 0.0);
            continue;
        }
        let even = Even {
            lines: paragraph,
            width: width + rounding,
            tries: 0,
            found: HashMap::default(),
            end: None,
        };
        if is_plain && even.break_lines(&mut breaker).is_some() {
            balanced.push(range);
            continue;
        }
        let start = breaker.state().clone();
        let edges = clones.clone();
        let enough = least_room([narrowest, most], precision, |room| {
            // (a line beside a float has less of the room, however much there is)
            let all = fill(&mut breaker, &mut clones, paragraph, most - room);
            breaker.revert_to(start.clone());
            clones.clone_from(&edges);
            all
        });
        fill(&mut breaker, &mut clones, paragraph, most - enough);
        balanced.push(range);
    }
    // (what is behind the lines that show)
    if cut.is_some() {
        super::clones::Taken::default().give(
            breaker.state_mut(),
            0.0,
            width + rounding,
            width + rounding,
        );
        while breaker.break_next().is_some() {}
    }
    breaker.finish();

    let ends = balanced
        .into_iter()
        .flat_map(|range| range.start..range.end - 1);
    let ends = ends.chain(ends_at).filter_map(|index| {
        let mut range = inline.layout.get(index)?.text_range();
        if let Some((end, ..)) = &end
            && ends_at == Some(index)
        {
            range.end = *end;
        }
        let chars = inline.text.get(range)?.chars().count();
        Some((index, u32::try_from(chars).ok()?))
    });
    Balanced {
        ends: ends.collect(),
        last: ends_at,
    }
}

/// The least room, to within `precision`, that is `enough`, between one that may be too little and one that is enough.
/// Ends as well where two neighbouring numbers are further apart than `precision`, and for ones that are not finite.
fn least_room(
    [mut too_little, mut room]: [f32; 2],
    precision: f32,
    mut enough: impl FnMut(f32) -> bool,
) -> f32 {
    while room - too_little > precision {
        let middle = too_little + (room - too_little) / 2.0;
        if !(too_little < middle && middle < room) {
            break;
        }
        match enough(middle) {
            true => room = middle,
            false => too_little = middle,
        }
    }
    room
}

#[cfg(test)]
mod tests {
    use super::least_room;
    use crate::test_html;
    use crate::{BaseDocument, DocumentConfig};

    /// The lines of `#p` in Go Mono at 20px: 12px a character
    fn lines(css: &str, content: &str) -> Vec<String> {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/20px monospace }} #p {{ width: 240px; text-wrap: balance; {css} }}\
             .f {{ float: left; width: 60px; height: 20px }}</style><div id=p>{content}</div>"
        );
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let mut doc: BaseDocument = test_html::load(&html, config);
        doc.resolve(0.0);
        let node = &doc.nodes[doc.get_element_by_id("p").unwrap()];
        let inline = (node.element_data().unwrap().inline_layout_data.as_ref()).unwrap();
        inline
            .layout
            .lines()
            .map(|line| inline.text[line.text_range()].trim().to_owned())
            .collect()
    }

    #[test]
    fn the_lines_of_balanced_text_are_about_as_long_as_each_other() {
        let text = "aaa bbb ccc ddd eee hhh";
        let even = ["aaa bbb ccc", "ddd eee hhh"];
        assert_eq!(
            lines("text-wrap: wrap", text),
            ["aaa bbb ccc ddd eee", "hhh"]
        );
        assert_eq!(lines("", text), even);
        assert_eq!(lines("text-align: center", text), even);
        assert_eq!(lines("white-space: nowrap", text), [text]);
        // every paragraph by itself
        let two = lines("", &format!("{text}<br>{text}"));
        assert_eq!(two, [even, even].concat());
        // the first line has less room beside a float, and what a text indent leaves
        #[cfg(feature = "floats")]
        assert_eq!(
            lines("", &format!("<i class=f></i>{text}")),
            ["aaa bbb", "ccc ddd eee hhh"]
        );
        assert_eq!(
            lines("text-indent: 96px", text),
            ["aaa bbb", "ccc ddd eee hhh"]
        );
        // a word is not broken for it
        let long = "aaaabbbbccccdddd ee";
        let lone = lines("overflow-wrap: break-word; width: 200px", long);
        assert_eq!(lone, ["aaaabbbbccccdddd", "ee"]);
    }

    #[test]
    fn balanced_lines_leave_as_little_as_they_can() {
        // (the lines of Chrome 159; the first could be as long as the last)
        let text = "This passes if this div has the exact correct breaking points";
        assert_eq!(
            lines("width: 361px", text),
            [
                "This passes if this",
                "div has the exact",
                "correct breaking points"
            ]
        );
        // of ones as good the first line is the longer
        assert_eq!(
            lines("width: 181px", text),
            [
                "This passes",
                "if this div",
                "has the exact",
                "correct",
                "breaking points"
            ]
        );
        // where there is too much to try, the lines are broken in the least room
        let many = "a ".repeat(400);
        let many = lines("width: 2000px", &many);
        assert!((5..=6).contains(&many.len()), "{}", many.len());
        let lengths = || many.iter().map(String::len);
        assert!(lengths().max().unwrap() - lengths().min().unwrap() < 12);
    }

    #[test]
    fn the_search_for_the_least_room_ends() {
        let least = least_room([0.0, 100.0], 0.5, |room| room >= 30.0);
        assert!((30.0..=30.5).contains(&least), "{least}");
        // numbers this large are 4 apart
        let large = 40_000_000.0;
        let least = least_room([large, large * 2.0], 0.5, |room| room >= large * 1.5);
        assert_eq!(least, large * 1.5);
        assert_eq!(
            least_room([0.0, f32::INFINITY], 0.5, |_| true),
            f32::INFINITY
        );
        assert_eq!(least_room([f32::NAN, 9.0], 0.5, |_| true), 9.0);
        let text = "aaa bbb ccc ddd eee hhh";
        let huge = lines("letter-spacing: 10000000px; width: 90000000px", text);
        assert!((2..=6).contains(&huge.len()), "{huge:?}");
    }

    #[test]
    fn many_lines_and_clamped_ones_are_as_they_come() {
        let long = "aaa bbb ccc ddd eee ".repeat(6) + "hhh";
        assert_eq!(lines("", &long), lines("text-wrap: wrap", &long));
        let clamp = "display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden";
        let three = "aaa bbb ccc ddd eee ".repeat(2) + "hhh";
        assert_eq!(lines(clamp, &three)[0], "aaa bbb ccc ddd eee");
    }
}
