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
//! out for the whole text first and handed to Parley in the order it asks ([`Plan`]). So they are where
//! quotation marks stand beside East Asian characters: whether one opens or closes what is quoted then
//! depends on more than the pair ([`with_told_quotes`]).
//!
//! Parley lets a line end between two characters when the style of the first one wraps. To CSS it is the
//! nearest element around both that tells, but for a space, which goes by its own (css-text-4 §5.1);
//! Chrome lets it end where either does. Where only some of a root wraps, all of it does to Parley
//! ([`unwrapped`](super::build::unwrapped)), and the answers say where it does not.
use icu_properties::props::EastAsianWidth;
use icu_properties::{CodePointMapData, CodePointMapDataBorrowed};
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
        (OBJECT, NO_BREAK_SPACE) | (NO_BREAK_SPACE, OBJECT) => Some(true),
        // (since Unicode 15.1; the rules Parley has keep a Hebrew word with a hyphen in it together)
        (SOFT_HYPHEN, '\u{5D0}'..='\u{5F2}' | '\u{FB1D}'..='\u{FB4F}') => Some(true),
        _ => CHROMIUM_LINE_BREAK_OVERRIDE(pair),
    }
}

const EAST_ASIAN_WIDTH: CodePointMapDataBorrowed<'static, EastAsianWidth> =
    CodePointMapData::<EastAsianWidth>::new();

pub(super) fn is_wide(c: char) -> bool {
    matches!(
        EAST_ASIAN_WIDTH.get(c),
        EastAsianWidth::Wide | EastAsianWidth::Fullwidth | EastAsianWidth::Halfwidth
    )
}

/// Whether the quotation mark `c` opens what is quoted, or closes it
fn opens(c: char) -> Option<bool> {
    match c {
        '\u{2018}' | '\u{201C}' => Some(true),
        '\u{2019}' | '\u{201D}' => Some(false),
        _ => None,
    }
}

/// Whether there is a quotation mark beside an East Asian character in `text`
fn has_wide_quotes(text: &str) -> bool {
    if text.is_ascii() {
        return false;
    }
    let mut last = None;
    text.chars().any(|c| {
        let before = last.replace(c);
        before.is_some_and(|before| {
            (opens(c).is_some() && is_wide(before)) || (opens(before).is_some() && is_wide(c))
        })
    })
}

/// `text` with brackets for the quotation marks that lines break around as around those: ones between
/// East Asian characters (LB19a of UAX #14, since Unicode 16, which the rules Parley has do not know), and
/// all in Chinese, as Chrome has it. The brackets are no East Asian ones, and take as many bytes
fn with_told_quotes(text: String, configs: &[(Range<usize>, LineBreakConfig)]) -> String {
    if !has_wide_quotes(&text) {
        return text;
    }
    let mut told = String::with_capacity(text.len());
    let mut configs = configs.iter().peekable();
    let mut rest = text.char_indices().peekable();
    let mut before = None;
    while let Some((at, c)) = rest.next() {
        let last = before.replace(c);
        let Some(opens) = opens(c) else {
            told.push(c);
            continue;
        };
        while configs.next_if(|(range, _)| range.end <= at).is_some() {}
        let config = configs.peek().filter(|(range, _)| range.contains(&at));
        let language = config.and_then(|(_, config)| config.language);
        let is_told = language.is_some_and(|language| language.language() == "zh")
            || (last.is_some_and(is_wide) && rest.peek().is_some_and(|(_, next)| is_wide(*next)));
        told.push(match (is_told, opens) {
            (true, true) => '\u{2045}',
            (true, false) => '\u{2046}',
            (false, _) => c,
        });
    }
    told
}

/// Whether a line may end between two characters is up to the style of the first one, as in Chrome, and to
/// Parley to that of the second: `configs`, for its characters
fn of_the_text_before(
    text: &str,
    configs: Vec<(Range<usize>, LineBreakConfig)>,
) -> Vec<(Range<usize>, LineBreakConfig)> {
    let behind = |at: usize| {
        let c = text.get(at..).and_then(|rest| rest.chars().next());
        at + c.map_or(0, char::len_utf8)
    };
    let mut last = None;
    let mut shifted: Vec<(Range<usize>, LineBreakConfig)> = Vec::with_capacity(configs.len());
    for (range, config) in configs {
        let start = match last == Some(range.start) {
            true => behind(range.start),
            false => range.start,
        };
        if let Some((before, _)) = shifted.last_mut().filter(|_| start != range.start) {
            before.end = start;
        }
        last = Some(range.end);
        shifted.push((start..range.end.max(start), config));
    }
    shifted.retain(|(range, _)| !range.is_empty());
    shifted
}

/// How lines end in the text of an element
#[derive(Clone, Copy, Default)]
pub(crate) struct Wrapping {
    pub(crate) config: LineBreakConfig,
    /// Its white space is `break-spaces`
    pub(crate) break_spaces: bool,
    /// They do not end at its soft hyphens
    pub(crate) unhyphenated: bool,
    /// Its white space collapses
    pub(crate) collapses: bool,
    /// They may end in it (`text-wrap-mode`)
    pub(crate) wraps: bool,
}

/// A stretch of the text and the element whose style it has
struct Owned<S> {
    range: Range<usize>,
    source: S,
    wrapping: Wrapping,
}

/// Whether a line may end between two characters of `last` and of `next`, which it `may` for what they
/// are. `common`: whether the nearest element around two others wraps
fn wraps_between<S: Copy + PartialEq>(
    may: bool,
    (before, after): (char, char),
    (last, next): (&Owned<S>, &Owned<S>),
    common: &dyn Fn(S, S) -> bool,
) -> bool {
    // (a tab is a space here)
    let kept = after == ' ' && !next.wrapping.collapses && !next.wrapping.wraps;
    if before == ' ' && last.wrapping.collapses && kept {
        return last.wrapping.wraps;
    }
    let own = before == ' ' || last.source == next.source;
    may && (last.wrapping.wraps || (!own && common(last.source, next.source)))
}

/// What the text of an inline root is made of, noted as it is built
pub(crate) struct Sources<S> {
    /// Stretches of the text (bytes), in order, each with the element whose style it has
    runs: Vec<(Range<usize>, S)>,
    /// The inline boxes: the byte each is at, in order, and for an atomic one the element it is in
    objects: Vec<(usize, Object, Option<S>)>,
    /// Where a line may end, whatever is there
    chances: Vec<usize>,
    /// Whether some of the text wraps and some does not
    mixed: bool,
    /// The element of a collapsible space that is in the text once something follows it
    waiting: Option<S>,
    /// Where no line may end, whatever is there
    kept: Vec<Range<usize>>,
    /// Whether the table alone does not tell where the lines may break
    planned: bool,
}

impl<S: Copy + PartialEq> Sources<S> {
    /// For a text of which some wraps and some does not, when `mixed`
    pub(crate) fn new(mixed: bool) -> Self {
        Self {
            runs: Vec::new(),
            objects: Vec::new(),
            chances: Vec::new(),
            mixed,
            waiting: None,
            kept: Vec::new(),
            planned: mixed,
        }
    }

    pub(crate) fn is_mixed(&self) -> bool {
        self.mixed
    }

    /// The element that what was added last is in
    pub(crate) fn last(&self) -> Option<S> {
        let run = self.runs.last().map(|(range, source)| (range.end, *source));
        let boxes = self.objects.iter().rev();
        let object = boxes.filter_map(|(at, _, source)| Some((*at + 1, (*source)?)));
        let last = run.into_iter().chain(object.take(1));
        last.max_by_key(|(end, _)| *end).map(|(_, source)| source)
    }

    /// A line may end at `at`, unless white space that collapses follows
    pub(crate) fn chance(&mut self, at: usize) {
        self.planned = true;
        self.chances.push(at);
    }

    /// Text of `source` is at `range`; `own` if the table does not tell where its lines may break: its
    /// style lets them end inside words, or not at its soft hyphens. `waits`: a collapsible space comes
    /// after it when something else does
    pub(crate) fn text(&mut self, range: Range<usize>, source: S, own: bool, waits: bool) {
        if !range.is_empty() {
            self.planned |= own;
            let start = self.waited(range.start);
            self.run(start..range.end, source);
        }
        self.waiting = waits.then(|| self.waiting.unwrap_or(source));
    }

    /// Something was added at `at`: where it starts, behind the space that waited for it
    fn waited(&mut self, at: usize) -> usize {
        let Some(source) = self.waiting.take() else {
            return at;
        };
        self.run(at..at + 1, source);
        at + 1
    }

    fn run(&mut self, range: Range<usize>, source: S) {
        match self.runs.last_mut() {
            _ if range.is_empty() => {}
            Some((last, of)) if last.end == range.start && *of == source => last.end = range.end,
            _ => self.runs.push((range, source)),
        }
    }

    /// A forced break was added, which no collapsible space stays before
    pub(crate) fn broken(&mut self) {
        self.waiting = None;
    }

    /// Where the box is that the text ends with
    fn boxed(&mut self, text: &str) -> usize {
        let at = text.len() - OBJECT.len_utf8();
        match self.waiting.is_some() && text[..at].ends_with(' ') {
            true => self.waited(at - 1),
            false => at,
        }
    }

    /// No line ends between two characters of `range`, or before the box behind it
    pub(crate) fn keep(&mut self, range: Range<usize>) {
        self.planned = true;
        self.kept.push(range);
    }

    /// The text ends with the character of an inline box, which is no content of the line
    pub(crate) fn edge(&mut self, text: &str, object: Object) {
        self.planned = true;
        let at = self.boxed(text);
        self.objects.push((at, object, None));
    }

    /// The text ends with the character of an atomic inline box in `source`
    pub(crate) fn atomic(&mut self, text: &str, source: S) {
        let at = self.boxed(text);
        self.objects.push((at, Object::Atomic, Some(source)));
    }

    /// The answers for `text`, when [`tailored`] is not enough; `wrapping` gives how lines end in
    /// the text of an element, `common` whether they may in the nearest one around two others
    pub(crate) fn plan(
        &self,
        text: &str,
        wrapping: impl Fn(S) -> Wrapping,
        common: &dyn Fn(S, S) -> bool,
    ) -> Option<Plan> {
        if !self.planned && !has_wide_quotes(text) {
            return None;
        }
        // the text without the edges, and what is known of it
        let mut bare = String::with_capacity(text.len());
        let mut copied = 0;
        let mut atomic = Vec::new();
        let mut owners = Vec::new();
        for &(at, object, source) in &self.objects {
            bare.push_str(&text[copied..at]);
            copied = at + OBJECT.len_utf8();
            if object == Object::Atomic {
                atomic.push(InlineObject {
                    break_before: Some(true),
                    break_after: Some(true),
                    ..InlineObject::new(bare.len())
                });
                owners.extend(source.filter(|_| self.mixed).map(|source| Owned {
                    range: bare.len()..bare.len() + OBJECT.len_utf8(),
                    source,
                    wrapping: wrapping(source),
                }));
                bare.push(OBJECT);
            }
        }
        bare.push_str(&text[copied..]);
        let edges: Vec<usize> = self
            .objects
            .iter()
            .filter(|(_, object, _)| *object != Object::Atomic)
            .map(|(at, ..)| *at)
            .collect();
        let in_bare = |at: usize| at - edges.partition_point(|&edge| edge < at) * OBJECT.len_utf8();
        let mut configs = Vec::new();
        let mut break_spaces: Vec<Range<usize>> = Vec::new();
        let mut unhyphenated: Vec<Range<usize>> = Vec::new();
        // (a space that waited may have been noted before the text around it)
        let mut runs: Vec<_> = self.runs.iter().collect();
        runs.sort_by_key(|(range, _)| range.start);
        let mut done = 0;
        for (range, source) in runs {
            let range = range.start.max(done)..range.end.min(text.len());
            done = done.max(range.end);
            if range.is_empty() {
                continue;
            }
            let range = in_bare(range.start)..in_bare(range.end);
            if range.is_empty() {
                continue;
            }
            let wrapping = wrapping(*source);
            if self.mixed {
                owners.push(Owned {
                    range: range.clone(),
                    source: *source,
                    wrapping,
                });
            }
            if wrapping.break_spaces {
                match break_spaces.last_mut() {
                    Some(last) if last.end == range.start => last.end = range.end,
                    _ => break_spaces.push(range.clone()),
                }
            }
            if wrapping.unhyphenated {
                unhyphenated.push(range.clone());
            }
            configs.push((range, wrapping.config));
        }
        owners.sort_by_key(|owned| owned.range.start);
        let bare = with_told_quotes(bare, &configs);
        let configs = of_the_text_before(&bare, configs);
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
        let mut owners = owners.iter().peekable();
        let mut last_owner = None;
        let mut chances = self.chances.iter().map(|at| in_bare(*at)).peekable();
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
            let mut may = hyphenated
                && match own {
                    Some(own) if style.line_break != parley::LineBreak::Anywhere => {
                        own || (usual && style.word_break == WordBreak::BreakAll)
                    }
                    _ => usual,
                };
            while owners.next_if(|owned| owned.range.end <= at).is_some() {}
            let owner = owners.peek().filter(|owned| owned.range.contains(&at));
            let owner = owner.copied();
            if let Some((before, both)) = before.zip(last_owner.zip(owner)) {
                may = wraps_between(may, (before, after), both, common);
            }
            last_owner = owner;
            while chances.next_if(|chance| *chance < at).is_some() {}
            while chances.next_if_eq(&at).is_some() {
                may |= after != ' ' || owner.is_some_and(|owned| !owned.wrapping.collapses);
            }
            allowed.push(may);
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
                .next_if(|(of, ..)| *of == at)
                .map(|(_, object, _)| *object);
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

#[cfg(test)]
mod tests {
    use crate::{DocumentConfig, test_html};

    /// `content` in lines that end wherever they may
    fn lines(lang: &str, content: &str) -> String {
        let css = ".n { white-space: nowrap } .w { white-space: normal } .p { white-space: pre } \
                   .a { overflow-wrap: anywhere } .e { padding: 1px } .box { display: inline-block } \
                   .k { word-break: break-all } .l { line-break: anywhere }";
        let html = format!(
            "<style>{css}</style><div id=t lang='{lang}' style='width: 1px'>{content}</div>"
        );
        let config = DocumentConfig {
            font_ctx: Some(test_html::punctuation_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let node = &doc.nodes[doc.get_element_by_id("t").unwrap()];
        let text = node.element_data().unwrap().inline_layout_data.as_ref();
        let text = text.unwrap();
        let lines = text
            .layout
            .lines()
            .map(|line| &text.text[line.text_range()]);
        lines.collect::<Vec<_>>().join("|")
    }

    #[test]
    fn lines_end_beside_text_that_does_not_wrap() {
        // (what Chrome 159 does)
        for (content, expected) in [
            ("<b class=n>国国</b>国国", "国国|国|国"),
            ("国<b class=n>国</b>国", "国|国|国"),
            ("<b class=n>国</b><b class=n>国</b>", "国|国"),
            ("<b class=n>国国</b><i class=box></i>", "国国|\u{fffc}"),
            ("<b class=n>国<b class=w>国</b>国</b>国", "国国|国|国"),
            ("<b class=n>国 国</b> 国", "国 国 |国"),
            ("<b class=n>国 </b>a", "国 a"),
            ("<b class=n>国-</b>a", "国-|a"),
            ("a<b class=n> a</b>", "a a"),
            ("a <b class=n>a a</b>", "a |a a"),
            ("a <b class=p> \t</b> a", "a | \t |a"),
            ("a<b class=p>a </b>a", "aa a"),
            ("<b class=n><b class=w>国</b>国</b>", "国|国"),
            ("<b class=n>国<b class=w>国</b></b>", "国国"),
            ("<b class=n><b class=w>a a</b>-a</b>", "a |a-a"),
            // a space that collapses with the one before
            ("<b class=n><b class=w><b class=n>a </b> </b>a</b>", "a |a"),
            // words break before and after it to fit, not in it
            ("<b class=a>aa<b class=n>aa</b>aa</b>", "a|a|aa|a|a"),
        ] {
            assert_eq!(lines("", content), expected, "{content}");
        }
    }

    #[test]
    fn where_a_line_ends_between_two_elements_is_up_to_the_first() {
        // (what Chrome 159 does)
        for (content, expected) in [
            ("aa<b class=k>aa</b>aa", "aaa|a|aa"),
            ("<b class=k>aa</b>aa", "a|a|aa"),
            ("aa<b class=k>aa</b>", "aaa|a"),
            ("a<b class=k>a</b>a<b class=k>a</b>a", "aa|aa|a"),
            ("aa<b class=l>aa</b>aa", "aaa|a|aa"),
            ("aa<b class='k e'>aa</b>aa", "aa\u{fffc}a|a\u{fffc}|aa"),
        ] {
            assert_eq!(lines("", content), expected, "{content}");
        }
    }

    #[test]
    fn a_no_break_space_does_not_hold_a_box() {
        let content = "aa&nbsp;<b class='box e'></b>&nbsp;aa";
        assert_eq!(lines("", content), "aa\u{a0}|\u{fffc}|\u{a0}aa");
        let content = "<b class=k>aa&nbsp;<b class='box e'></b></b>&nbsp;aa";
        assert_eq!(lines("", content), "a|a\u{a0}|\u{fffc}|\u{a0}aa");
    }

    #[test]
    fn lines_end_at_wbr() {
        for (content, expected) in [
            ("aa<wbr>aa", "aa|aa"),
            ("aa<wbr> aa", "aa |aa"),
            ("aa <wbr>aa", "aa |aa"),
            ("<b class=n>aa<wbr>aa</b>", "aa|aa"),
            (
                "<b class=n>a a<wbr><b class=e>a a</b></b>",
                "a a|\u{fffc}a a\u{fffc}",
            ),
            ("<b class=e>aa</b><wbr>aa", "\u{fffc}aa\u{fffc}|aa"),
            ("国<wbr>。国", "国|。|国"),
        ] {
            assert_eq!(lines("", content), expected, "{content}");
        }
    }

    #[test]
    fn a_line_break_next_to_a_zero_width_space_is_removed() {
        for (content, expected) in [
            ("ab\u{200B}\ncd", "ab\u{200B}|cd"),
            ("ab \n \u{200B}cd", "ab\u{200B}|cd"),
            ("ab\u{200B}<b>\n cd</b>", "ab\u{200B}|cd"),
            ("ab<wbr>\n<b>cd</b>", "ab|cd"),
            ("<b>ab<wbr></b>\ncd", "ab|cd"),
            // white space without a line break is a space there too
            ("ab\u{200B} cd", "ab\u{200B} |cd"),
            ("ab<wbr> cd", "ab |cd"),
            ("ab\ncd", "ab |cd"),
        ] {
            assert_eq!(lines("en", content), expected, "{content:?}");
        }
    }

    #[test]
    fn lines_break_around_quotes_among_ideographs() {
        // (what Chrome 159 does)
        for (lang, content, expected) in [
            ("", "国国“国国”国", "国|国|“国|国”|国"),
            ("", "“国”，“国”。", "“国”，|“国”。"),
            ("", "国，“国", "国，|“国"),
            ("", "国。’国", "国。’|国"),
            ("", "国）“（国", "国）|“（国"),
            // the ones around other letters stay with what is on both sides
            ("", "国国“ab”国国", "国|国“ab”国|国"),
            ("ja", "国“a", "国“a"),
            // but Chinese tells which side they belong to by themselves
            ("zh", "国国“ab”国国", "国|国|“ab”|国|国"),
            ("zh-Hant", "ab“国国”ab", "ab“国|国”|ab"),
            ("zh", "“‘国’”国", "“‘国’”|国"),
            ("zh", "国<b>“</b>国", "国|“国"),
            ("en", "it’s “it”", "it’s |“it”"),
        ] {
            assert_eq!(lines(lang, content), expected, "{lang} {content}");
        }
    }
}
