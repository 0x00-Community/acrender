//! acrender: where the lines of an inline root may break, as Chrome has it.
//!
//! Between two ASCII characters Blink goes by a table of its own rather than UAX #14 (no break in
//! `and/or`, one before the `!` of `a !b`), which Parley ships as an override. A no-break space
//! next to an atomic inline box keeps the two together, all other sides of such a box may break
//! (css-text-4 §5.1).
//!
//! The edges of an inline element (see [`InlineEdge`](crate::node::InlineEdge)) are inline boxes
//! to Parley, which would let a line end on either side of each. To CSS they are not there: a line
//! may only end between them where it could without them, and there is one place for that, after
//! the end edges that come first and before the start edges that follow. Parley takes no such
//! wish per box, only an override called for one pair of characters after another, so with edges
//! (or with `break-all` and `anywhere`, which the table must not hold back) the answers are worked
//! out for the whole text first and handed to Parley in the order it asks ([`Plan`]).
use parley::{CHROMIUM_LINE_BREAK_OVERRIDE, LineBreakContext, WordBreak};
use parley_engine::{
    Analysis, AnalysisDataSources, AnalysisOptions, Analyzer, InlineObject, LineBreakConfig,
};
use std::ops::Range;
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicUsize, Ordering},
};

use super::hyphens::SOFT_HYPHEN;

const OBJECT: char = '\u{FFFC}';
const NO_BREAK_SPACE: char = '\u{A0}';

/// What an inline box in the text, or a control character of `unicode-bidi`, stands for
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Object {
    Atomic,
    StartEdge,
    EndEdge,
}

/// Whether a line may end between two characters, where Chrome differs from UAX #14
pub(crate) fn tailored(pair: LineBreakContext) -> Option<bool> {
    match (pair.before, pair.after) {
        (OBJECT, NO_BREAK_SPACE) | (NO_BREAK_SPACE, OBJECT) => Some(false),
        // (since Unicode 15.1; the rules Parley has keep a Hebrew word with a hyphen in it together)
        (SOFT_HYPHEN, '\u{5D0}'..='\u{5F2}' | '\u{FB1D}'..='\u{FB4F}') => Some(true),
        _ => CHROMIUM_LINE_BREAK_OVERRIDE(pair),
    }
}

/// What the text of an inline root is made of, noted as it is built
#[derive(Default)]
pub(crate) struct Sources<S> {
    /// Stretches of the text (bytes), in order, each with the element whose style it has
    runs: Vec<(Range<usize>, S)>,
    /// The inline boxes: the byte each is at, in order
    objects: Vec<(usize, Object)>,
    /// Where no line may end, whatever is there
    kept: Vec<Range<usize>>,
    /// Whether the table alone does not tell where the lines may break
    planned: bool,
}

impl<S: Copy + PartialEq> Sources<S> {
    /// Text of `source` is at `range`; `own` if the table does not tell where its lines may break: its
    /// style lets them end inside words, or not at its soft hyphens
    pub(crate) fn text(&mut self, range: Range<usize>, source: S, own: bool) {
        if range.is_empty() {
            return;
        }
        self.planned |= own;
        match self.runs.last_mut() {
            Some((last, of)) if last.end == range.start && *of == source => last.end = range.end,
            _ => self.runs.push((range, source)),
        }
    }

    /// No line ends between two characters of `range`, or before the box behind it
    pub(crate) fn keep(&mut self, range: Range<usize>) {
        self.planned = true;
        self.kept.push(range);
    }

    /// The text ends with the character of an inline box
    pub(crate) fn object(&mut self, text: &str, object: Object) {
        self.planned |= object != Object::Atomic;
        self.objects.push((text.len() - OBJECT.len_utf8(), object));
    }

    /// The answers for `text`, when [`tailored`] is not enough; `config` gives the line breaking
    /// style of a stretch, whether its white space is `break-spaces`, and whether lines do not end at
    /// its soft hyphens
    pub(crate) fn plan(
        &self,
        text: &str,
        config: impl Fn(S) -> (LineBreakConfig, bool, bool),
    ) -> Option<Plan> {
        if !self.planned {
            return None;
        }
        // the text without the edges, and what is known of it
        let mut bare = String::with_capacity(text.len());
        let mut copied = 0;
        let mut atomic = Vec::new();
        for &(at, object) in &self.objects {
            bare.push_str(&text[copied..at]);
            copied = at + OBJECT.len_utf8();
            if object == Object::Atomic {
                atomic.push(InlineObject {
                    break_before: Some(true),
                    break_after: Some(true),
                    ..InlineObject::new(bare.len())
                });
                bare.push(OBJECT);
            }
        }
        bare.push_str(&text[copied..]);
        let edges: Vec<usize> = self
            .objects
            .iter()
            .filter(|(_, object)| *object != Object::Atomic)
            .map(|(at, _)| *at)
            .collect();
        let in_bare = |at: usize| at - edges.partition_point(|&edge| edge < at) * OBJECT.len_utf8();
        let mut configs = Vec::new();
        let mut break_spaces: Vec<Range<usize>> = Vec::new();
        let mut unhyphenated: Vec<Range<usize>> = Vec::new();
        for (range, source) in &self.runs {
            let range = in_bare(range.start)..in_bare(range.end.min(text.len()));
            if range.is_empty() {
                continue;
            }
            let (config, spaces, no_hyphens) = config(*source);
            if spaces {
                match break_spaces.last_mut() {
                    Some(last) if last.end == range.start => last.end = range.end,
                    _ => break_spaces.push(range.clone()),
                }
            }
            if no_hyphens {
                unhyphenated.push(range.clone());
            }
            configs.push((range, config));
        }
        // what the table says of each pair, next to what UAX #14 and the styles do
        // (Parley only takes an override that owns what it uses)
        let table = Arc::new(Mutex::new(Vec::new()));
        let noted = table.clone();
        let note = move |pair: LineBreakContext| {
            let mut table = noted.lock().unwrap_or_else(PoisonError::into_inner);
            table.push((pair.before, pair.after, tailored(pair)));
            None
        };
        let options = AnalysisOptions {
            line_break: &configs,
            break_spaces: &break_spaces,
            line_break_override: Some(&note),
            inline_objects: &atomic,
            ..Default::default()
        };
        let mut analysis = Analysis::new();
        Analyzer::new().analyze(
            &bare,
            &options,
            &mut analysis,
            &AnalysisDataSources::new(None),
        );

        // for each character of `bare`, whether a line may end before it
        let mut allowed = Vec::with_capacity(analysis.char_info().len());
        let table = std::mem::take(&mut *table.lock().unwrap_or_else(PoisonError::into_inner));
        let mut table = table.into_iter().peekable();
        let mut before = None;
        let mut styles = configs.iter().peekable();
        let mut unhyphenated = unhyphenated.iter().peekable();
        for ((at, after), info) in bare.char_indices().zip(analysis.char_info()) {
            while styles.next_if(|(range, _)| range.end <= at).is_some() {}
            let style = styles
                .peek()
                .filter(|(range, _)| range.contains(&at))
                .map(|(_, config)| *config)
                .unwrap_or_default();
            let usual = info.is_soft_wrap_opportunity();
            // a pair with a forced break in it is not asked for
            let own = before
                .and_then(|before| table.next_if(|&(b, a, _)| (b, a) == (before, after)))
                .and_then(|(_, _, own)| own);
            // (where the soft hyphen before is)
            let last = at.saturating_sub(SOFT_HYPHEN.len_utf8());
            while unhyphenated.next_if(|range| range.end <= last).is_some() {}
            let hyphenated = before != Some(SOFT_HYPHEN)
                || unhyphenated
                    .peek()
                    .is_none_or(|range| !range.contains(&last));
            allowed.push(
                hyphenated
                    && match own {
                        Some(own) if style.line_break != parley::LineBreak::Anywhere => {
                            own || (usual && style.word_break == WordBreak::BreakAll)
                        }
                        _ => usual,
                    },
            );
            before = Some(after);
        }

        // the same for `text`: a run of edges has the answer of its place in `bare` at one of the
        // places in it
        let chars: Vec<char> = text.chars().collect();
        let mut before_char = vec![false; chars.len() + 1];
        let mut objects = self.objects.iter().peekable();
        let mut places = Vec::with_capacity(self.objects.len());
        let mut next = 0;
        let mut run: Vec<Object> = Vec::new();
        for (index, (at, _)) in text.char_indices().enumerate() {
            let object = objects
                .next_if(|(of, _)| *of == at)
                .map(|(_, object)| *object);
            if object.is_some() {
                places.push(index);
            }
            match object {
                Some(edge @ (Object::StartEdge | Object::EndEdge)) => run.push(edge),
                _ => {
                    let place = index - run.len() + ends(&run);
                    before_char[place] = allowed.get(next).copied().unwrap_or(false);
                    next += 1;
                    run.clear();
                }
            }
        }
        for kept in &self.kept {
            let from = text[..kept.start].chars().count();
            let count = text[kept.clone()].chars().count();
            before_char[from..=from + count].fill(false);
        }

        let pair = |after: usize| {
            let before = after.checked_sub(1)?;
            Some((*chars.get(before)?, *chars.get(after)?, before_char[after]))
        };
        let every = (1..chars.len()).filter_map(pair);
        // (the controls of `unicode-bidi` are none to Parley)
        let boxes = places.iter().filter(|&&at| chars[at] == OBJECT);
        let around = boxes.flat_map(|&at| [at, at + 1]).filter_map(pair);
        Some(Plan {
            answers: every.chain(around).collect(),
            next: AtomicUsize::new(0),
        })
    }
}

/// How many of the edges `run` stay on the line before when it ends among them: end edges, and
/// those of elements with nothing in them, up to the first element that has something
fn ends(run: &[Object]) -> usize {
    let mut kept = 0;
    loop {
        kept += match run[kept..] {
            [Object::EndEdge, ..] => 1,
            [Object::StartEdge, Object::EndEdge, ..] => 2,
            _ => return kept,
        };
    }
}

/// Whether a line may end between each two characters of a text, in the order Parley asks: for
/// each pair, then for the pairs around each inline box once more. It asks for none with a forced
/// break in it
pub(crate) struct Plan {
    answers: Vec<(char, char, bool)>,
    next: AtomicUsize,
}

impl Plan {
    pub(crate) fn answer(&self, pair: LineBreakContext) -> Option<bool> {
        let from = self.next.load(Ordering::Relaxed);
        let found = self.answers[from..]
            .iter()
            .position(|&(before, after, _)| (before, after) == (pair.before, pair.after))?;
        self.next.store(from + found + 1, Ordering::Relaxed);
        Some(self.answers[from + found].2)
    }
}
