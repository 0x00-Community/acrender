//! acrender: the lines of an inline root that is cut off after one of them (css-overflow-4 §5,
//! `line-clamp`), and the mark at the end of that line (`block-ellipsis`).
//!
//! The mark takes room of its line, which is broken again without it: at the last opportunity that
//! leaves enough. When there is none, all of the line gives way to the mark, but for the first line,
//! which is cut between characters. Of `-webkit-line-clamp`, the line stays as it is broken, and is cut
//! as `text-overflow` cuts one where the mark has no room ([`super::ellipsis`]), as in Chrome 159.
use icu_segmenter::GraphemeClusterSegmenter;
use parley::Alignment;
use parley::layout::{BreakReason, LineBreakData};

use super::balance::Cut;
use super::clones::Taken;
use crate::NodeId;
use crate::layout::LayoutPassState;
use crate::node::{EllipsisMark, TextLayout};

/// What rounding adds to the lines that fit a height (layout units)
const SLACK: f32 = 0.05;

/// Where an inline root is to be cut off
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Asked {
    /// After so many lines
    pub lines: Option<usize>,
    /// After the last line that fits this height, when not all of them do (CSS px)
    pub height: Option<f32>,
    /// The last line that shows has a mark though none comes after it here
    pub goes_on: bool,
    /// By `-webkit-line-clamp`
    pub is_legacy: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// The lines are broken as if nothing were cut off
    Whole,
    /// And with room for the mark
    Marked,
    Done,
}

/// How the lines of an inline root come out that is cut off
pub(super) struct Clamping {
    asked: Option<Asked>,
    /// How wide the mark is (layout units), if there is one
    mark: Option<f32>,
    rtl: bool,
    stage: Stage,
    /// How many lines show, when more come after them, there or behind the root
    shown: Option<usize>,
    /// The line with the mark
    line: Option<usize>,
    /// The line that is cut for the mark
    cut_line: Option<usize>,
    /// That line ends where it only may when nothing else is possible (`overflow-wrap`)
    emergency: bool,
    /// Nothing but the mark shows on its line
    alone: bool,
    /// The room over the first line and under the last one, which ruby annotations may take (layout
    /// units)
    free: [f32; 2],
    turns_over: bool,
    /// How wide and high the lines are when nothing is cut off (layout units)
    whole: Option<(f32, f32)>,
}

impl Clamping {
    /// `free` is the room over the first line and under the last one, which ruby annotations may take
    /// (layout units); `turns_over`: whether the lines will have their under sides first
    pub(super) fn new(
        asked: Option<Asked>,
        text: &TextLayout,
        (free, turns_over): ([f32; 2], bool),
    ) -> Self {
        let mark = text.block_ellipsis.as_ref();
        Self {
            asked,
            mark: mark.map(parley::Layout::full_width),
            rtl: text.layout.is_rtl(),
            stage: Stage::Whole,
            shown: None,
            line: None,
            cut_line: None,
            emergency: false,
            alone: false,
            free,
            turns_over,
            whole: None,
        }
    }

    /// Whether it is known which lines show, and where the last one ends
    pub(super) fn is_settled(&self) -> bool {
        self.asked.is_none() || self.stage == Stage::Done
    }

    /// What of the text shows, which has its lines balanced, if not all of it
    pub(super) fn cut(&self) -> Option<Cut> {
        let alone = self.alone;
        self.shown.map(|lines| Cut { lines, alone })
    }

    /// The lines were balanced, and what shows of the text ends on `line`
    pub(super) fn balanced(&mut self, line: usize) {
        self.alone = self.line.is_some_and(|mark| line < mark);
    }

    /// Whether the balanced lines are too high for the last one, which is given up then
    pub(super) fn gives_up_line(&mut self, text: &mut TextLayout, scale: f32) -> bool {
        let Some(asked) = self.asked.filter(|asked| asked.height.is_some()) else {
            return false;
        };
        let shown = self.shown.unwrap_or(line_count(text));
        if shown < 2 {
            return false;
        }
        if self.fitting(text, asked, scale) >= shown {
            return false;
        }
        self.asked = Some(Asked {
            lines: Some(shown - 1),
            ..asked
        });
        self.stage = Stage::Whole;
        (self.shown, self.line, self.cut_line, self.alone) = (None, None, None, false);
        true
    }

    /// The last line that shows, when others don't
    pub(super) fn last_shown(&self) -> Option<usize> {
        self.shown?.checked_sub(1)
    }

    /// How wide the mark of the line `line` is, which may not go below a float for more
    pub(super) fn enough(&self, line: usize) -> f32 {
        match self.has_mark(line) {
            true => self.mark.unwrap_or(0.0),
            false => f32::INFINITY,
        }
    }

    pub(super) fn has_mark(&self, line: usize) -> bool {
        self.line == Some(line)
    }

    /// What is taken of the line `line`, with the mark at its end
    pub(super) fn taken(&self, line: usize, taken: Taken) -> Taken {
        let mark = self.mark.filter(|_| self.has_mark(line)).unwrap_or(0.0);
        Taken {
            before: taken.before + if self.rtl { mark } else { 0.0 },
            taken: taken.taken + mark,
        }
    }

    /// The line `line` ends, as `broken` says unless it was made to
    pub(super) fn ended(&mut self, line: usize, broken: Option<&LineBreakData>) {
        if self.has_mark(line)
            && let Some(broken) = broken
        {
            self.emergency = broken.reason == BreakReason::Emergency;
        }
    }

    /// Whether the lines of `text`, which are broken `width` wide, are to be broken again, where
    /// `forced` says
    pub(super) fn goes_on(
        &mut self,
        text: &mut TextLayout,
        forced: &mut Vec<(usize, u32)>,
        (width, scale): (f32, f32),
    ) -> bool {
        match self.stage {
            Stage::Whole => {
                self.stage = Stage::Done;
                self.shown = self.shown_of(text, scale);
                self.whole.get_or_insert_with(|| {
                    let lines = text.layout.lines().take(line_count(text));
                    lines.fold((0.0, 0.0), |(width, height): (f32, f32), line| {
                        let line = line.metrics();
                        let own = line.advance - line.hanging_advance;
                        (width.max(own), height.max(line.block_max_coord))
                    })
                });
                let line = self.shown.and_then(|shown| shown.checked_sub(1));
                self.line = line.filter(|_| self.mark.is_some());
                let Some(line) = self.line else {
                    return false;
                };
                // (a line that ends early for others, with room for the mark, still does)
                let has_room = text.layout.get(line).is_some_and(|line| {
                    let metrics = line.metrics();
                    let room = metrics.inline_max_coord - metrics.inline_min_coord;
                    let used = metrics.indent + metrics.advance - metrics.hanging_advance;
                    used + self.mark.unwrap_or(0.0) <= room + SLACK
                });
                if !has_room && self.asked.is_some_and(|asked| asked.is_legacy) {
                    self.cut_line = self.line.take();
                    return false;
                }
                self.stage = Stage::Marked;
                let last = line + usize::from(has_room);
                forced.retain(|(forced, _)| *forced < last);
                true
            }
            Stage::Marked => {
                self.stage = Stage::Done;
                let Some((at, line)) = self.line.and_then(|at| Some((at, text.layout.get(at)?)))
                else {
                    return false;
                };
                let metrics = line.metrics();
                let room = metrics.inline_max_coord - metrics.inline_min_coord;
                let used = metrics.indent + metrics.advance - metrics.hanging_advance;
                if used <= room + SLACK && !self.emergency {
                    return false;
                }
                let taken = self.mark.unwrap_or(0.0);
                // (nor does a line with one box alone give way to it)
                let mut items = line.items().filter(|item| {
                    !matches!(item, parley::PositionedLayoutItem::InlineBox(ibox)
                        if crate::node::InlineEdge::of(ibox.id).is_some())
                });
                if let Some(parley::PositionedLayoutItem::InlineBox(_)) = items.next()
                    && items.next().is_none()
                {
                    return false;
                }
                let is_whole = at == 0 && room + taken + 0.5 >= width;
                let chars = is_whole
                    .then(|| chars_in(text, &line, room - metrics.indent))
                    .flatten();
                let Some(chars) = chars else {
                    self.alone = true;
                    return false;
                };
                forced.retain(|(forced, _)| *forced < at);
                forced.push((at, chars));
                true
            }
            Stage::Done => false,
        }
    }

    fn shown_of(&self, text: &mut TextLayout, scale: f32) -> Option<usize> {
        let asked = self.asked?;
        let count = line_count(text);
        let fit = self.fitting(text, asked, scale);
        let shown = asked.lines.unwrap_or(count).min(fit);
        (shown < count || asked.goes_on && shown == count).then_some(shown)
    }

    /// How many lines of `text` fit the height that is asked for, with their ruby annotations
    fn fitting(&self, text: &mut TextLayout, asked: Asked, scale: f32) -> usize {
        let count = line_count(text);
        let Some(height) = asked.height else {
            return count;
        };
        super::ruby::place(text);
        let moved = super::emphasis::moved(text, self.free, (scale, self.turns_over));
        let room = height * text.layout.scale() + SLACK;
        let lines = text.layout.lines().take(count).enumerate();
        let fits = |(index, line): &(usize, parley::Line<'_, _>)| {
            let more = moved.as_ref().map_or(0.0, |moved| {
                let down = moved.lines.get(*index).map_or(0.0, |by| by.y * scale);
                down + moved.beyond.get(*index).copied().unwrap_or(0.0)
            });
            line.metrics().block_max_coord + more <= room
        };
        lines.take_while(fits).count()
    }

    /// Once the lines are where they are: how many show, and where the mark is
    pub(super) fn place(&self, text: &mut TextLayout, alignment: Alignment, strut: (f32, f32)) {
        let count = text.layout.len() - usize::from(text.ends_with_no_line());
        text.clamp = self.shown.filter(|&shown| shown < count);
        text.whole = self.whole.filter(|_| text.clamp.is_some());
        text.mark = None;
        text.clamp_cut = self.cut_line;
        let (Some(width), Some(at)) = (self.mark, self.line) else {
            return;
        };
        let Some(line) = text.layout.get(at) else {
            return;
        };
        let metrics = line.metrics();
        let ends = |line: &parley::Line<'_, crate::node::TextBrush>| {
            (line.items()).fold(None, |ends: Option<(f32, f32)>, item| {
                let (x0, x1) = match item {
                    parley::PositionedLayoutItem::GlyphRun(run) => {
                        (run.offset(), run.offset() + run.advance())
                    }
                    parley::PositionedLayoutItem::InlineBox(b) => (b.x, b.x + b.width),
                };
                Some(ends.map_or((x0, x1), |(left, right)| (left.min(x0), right.max(x1))))
            })
        };
        let shown = ends(&line).filter(|_| !self.alone);
        let x = match (shown, self.rtl) {
            (Some((_, right)), false) => right - metrics.hanging_advance,
            (Some((left, _)), true) => left + metrics.hanging_advance - width,
            (None, rtl) => {
                let (start, end) = (metrics.inline_min_coord, metrics.inline_max_coord);
                let (start, end) = match rtl {
                    false => (start + metrics.indent, end),
                    true => (start - width, end - width - metrics.indent),
                };
                match alignment {
                    Alignment::Center => (start + end) / 2.0,
                    Alignment::Right => end,
                    Alignment::Left => start,
                    Alignment::End => [end, start][usize::from(rtl)],
                    Alignment::Start | Alignment::Justify => [start, end][usize::from(rtl)],
                }
            }
        };
        let (height, baseline) = strut;
        let top = metrics.block_min_coord;
        let (baseline, alone) = match self.alone {
            true => (top + baseline, Some(top + height)),
            false => (metrics.baseline, None),
        };
        text.mark = Some(EllipsisMark {
            line: at,
            x,
            baseline,
            alone,
            in_first_line: at == 0 && self.asked.is_some_and(|asked| asked.is_legacy),
        });
    }

    /// Whether the mark is all that shows of its line
    pub(super) fn is_alone(&self) -> bool {
        self.alone
    }
}

/// How many lines `text` has
fn line_count(text: &TextLayout) -> usize {
    match text.text.is_empty() && text.layout.inline_boxes().len() == 0 {
        true => 0,
        false => text.layout.len() - usize::from(text.ends_with_no_line()),
    }
}

/// How many characters of `line` fit `room`, if any, cut wherever it takes
fn chars_in(
    text: &TextLayout,
    line: &parley::Line<'_, crate::node::TextBrush>,
    room: f32,
) -> Option<u32> {
    let range = line.text_range();
    let mut widths: Vec<(usize, f32)> = Vec::new();
    for run in line.runs() {
        widths.extend((run.clusters()).map(|it| (it.text_range().end, it.advance())));
    }
    let boxes = text.layout.inline_boxes();
    let boxes = boxes.filter(|ibox| range.contains(&ibox.index));
    widths.extend(boxes.map(|ibox| (ibox.index + 1, ibox.width)));
    widths.sort_by_key(|(end, _)| *end);
    let content = &text.text[range.clone()];
    let mut widths = widths.into_iter().peekable();
    let (mut used, mut kept) = (0.0, 0);
    for end in GraphemeClusterSegmenter::new().segment_str(content).skip(1) {
        while let Some((_, width)) = widths.next_if(|(at, _)| *at <= range.start + end) {
            used += width;
        }
        if used > room + SLACK {
            break;
        }
        kept = end;
    }
    let chars = content.get(..kept)?.chars().count();
    u32::try_from(chars).ok().filter(|&chars| chars > 0)
}

impl TextLayout {
    /// Where in the text what is cut off starts, if anything is
    pub(crate) fn cut_off(&self) -> Option<usize> {
        let line = self.layout.get(self.lines_shown()?)?;
        Some(line.text_range().start)
    }

    /// How many lines show that have more than a mark, when not all of them do
    pub(crate) fn lines_shown(&self) -> Option<usize> {
        let alone = self.mark.filter(|mark| mark.alone.is_some());
        alone.map(|mark| mark.line).or(self.clamp)
    }

    /// Whether anything of the line `line` shows but a mark
    pub fn shows_line(&self, line: usize) -> bool {
        self.clamp.is_none_or(|shown| line < shown)
            && !(self.mark).is_some_and(|mark| mark.alone.is_some() && mark.line == line)
    }
}

impl LayoutPassState<'_> {
    /// Whether the inline element `span` of the inline root `root` is all in what is cut off there
    pub(super) fn is_span_cut_off(&self, root: NodeId, span: NodeId) -> bool {
        let root = &self.nodes[root];
        let text = root.element_data();
        let Some(text) = text.and_then(|element| element.inline_layout_data.as_deref()) else {
            return false;
        };
        let Some(shown) = text.lines_shown() else {
            return false;
        };
        let span = &self.nodes[span];
        let on = |lines| {
            let mut pieces = span.inline_fragment_boxes_on(root, text, 0.0, lines);
            pieces.next().is_some()
        };
        !on(0..shown) && on(shown..text.layout.len())
    }

    /// Where the inline root `node` is to be cut off, whose content is at most `height` high
    pub(super) fn asked_cut(&self, node: NodeId, height: Option<f32>) -> Option<Asked> {
        if let Some(asked) = self.asked_cut_around(node) {
            return Some(asked);
        }
        let clamp = self.nodes[node].line_clamp()?;
        Some(Asked {
            lines: clamp.lines,
            height: height.filter(|_| clamp.auto),
            goes_on: false,
            is_legacy: self.nodes[node].has_legacy_clamp(),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_and_cjk_font_ctx()),
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        // (a character is 12px wide)
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/40px monospace }} #p {{ width: 125px }}</style>{html}"
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The lines of `#t` that show, `…` where the mark is, and how high `#p` is
    fn shown(css: &str, content: &str) -> String {
        let doc = load(&format!("<div id=p style='{css}'>{content}</div>"));
        let root = (doc.get_element_by_id("t")).unwrap_or(doc.get_element_by_id("p").unwrap());
        let text = doc.nodes[root].element_data().unwrap();
        let text = text.inline_layout_data.as_ref().unwrap();
        let mark = text.shown_mark();
        let mut lines: Vec<String> = Vec::new();
        for (at, line) in text.layout.lines().enumerate() {
            let is_marked = mark.is_some_and(|(mark, _)| mark.line == at);
            let content = match text.shows_line(at) {
                true => text.text[line.text_range()]
                    .trim_end()
                    .replace('\u{fffc}', ""),
                false if is_marked => String::new(),
                false => break,
            };
            lines.push(format!("{content}{}", if is_marked { "…" } else { "" }));
        }
        let box_of = doc.get_element_by_id("p").unwrap();
        let height = doc.nodes[box_of].final_layout().size.height;
        format!("{} = {height}", lines.join("|"))
    }

    #[test]
    fn a_text_ends_after_some_lines_with_a_mark() {
        let text = "abcd efgh ikln orst";
        assert_eq!(shown("line-clamp: 1", text), "abcd efgh… = 40");
        assert_eq!(shown("line-clamp: 2", text), "abcd efgh|ikln orst = 80");
        assert_eq!(shown("line-clamp: 3", text), "abcd efgh|ikln orst = 80");
        assert_eq!(
            shown("-webkit-line-clamp: 1", text),
            "abcd efgh|ikln orst = 80"
        );
        let legacy = "display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 1";
        assert_eq!(shown(legacy, text), "abcd efgh… = 40");
        assert_eq!(shown("line-clamp: 1 no-ellipsis", text), "abcd efgh = 40");
        assert_eq!(shown("line-clamp: 1 \"etc.\"", text), "abcd… = 40");
    }

    #[test]
    fn a_text_ends_where_its_height_does() {
        let text = "abcd efgh ikln orst";
        assert_eq!(
            shown("line-clamp: auto; height: 70px", text),
            "abcd efgh… = 70"
        );
        assert_eq!(
            shown("line-clamp: auto; max-height: 80px", text),
            "abcd efgh|ikln orst = 80"
        );
        assert_eq!(shown("line-clamp: auto; max-height: 10px", text), " = 0");
        assert_eq!(shown("line-clamp: auto", text), "abcd efgh|ikln orst = 80");
    }

    #[test]
    fn a_word_that_leaves_no_room_for_the_mark_gives_way_to_it() {
        assert_eq!(shown("line-clamp: 1", "abcdefghikln"), "abcdefghikln = 40");
        assert_eq!(shown("line-clamp: 2", "abc abcdefghik abc"), "abc|… = 80");
    }

    #[test]
    fn what_shows_is_balanced_with_the_mark() {
        let text = "a b c d e g h i k abcdefghiklnorst abc";
        let css = "text-wrap: balance; width: 110px;";
        assert_eq!(
            shown(&format!("{css} line-clamp: 3"), text),
            "a b c|d e g|h i k… = 120"
        );
        assert_eq!(
            shown(&format!("{css} line-clamp: 4"), "a b c d e g h i k"),
            "a b c d e|g h i k = 80"
        );
        // and as the last line is higher then, there is room for one alone
        let text =
            "<style>u { font-size: 40px; line-height: 80px }</style>a b <u>c</u> <u>d</u> e g";
        let css = "text-wrap: balance; width: 110px; line-clamp: auto; max-height: 125px";
        assert_eq!(shown(css, text), "a b c… = 80");
    }

    #[test]
    fn the_annotations_of_the_last_line_that_shows_count() {
        let text = "abc<br><ruby style='ruby-position: under'>abc<rt style='font-size: 40px'>a</rt></ruby>";
        assert_eq!(
            shown("line-clamp: 2", &format!("{text}<br>abc")),
            "abc|abc… = 111"
        );
        assert_eq!(shown("", text), "abc|abc = 111");
        let css = "line-clamp: auto; max-height: 80px";
        assert_eq!(shown(css, &format!("{text}<br>abc")), "abc… = 40");
        assert_eq!(
            shown(
                &format!("{css}; padding-bottom: 60px"),
                &format!("{text}<br>abc")
            ),
            "abc|abc… = 140"
        );
    }

    #[test]
    fn a_mark_comes_and_goes_with_the_style() {
        let mut doc = load("<p id=p style='overflow: hidden'>abc defghijklmn opqr</p>");
        let id = doc.get_element_by_id("p").unwrap();
        let mut marks = |style: &str| {
            let style = format!("overflow: hidden; {style}");
            (doc.mutate()).set_attribute(id, crate::qual_name!("style"), &style);
            doc.resolve(0.0);
            let text = doc.nodes[id].element_data().unwrap();
            let text = text.inline_layout_data.as_ref().unwrap();
            let runs = |mark: &Option<parley::Layout<_>>| mark.as_ref().map(|mark| mark.width());
            (runs(&text.ellipsis), runs(&text.block_ellipsis))
        };
        assert_eq!(marks(""), (None, None));
        let of = |mark: (Option<f32>, Option<f32>)| (mark.0.is_some(), mark.1.is_some());
        assert_eq!(of(marks("text-overflow: ellipsis")), (true, false));
        assert_eq!(of(marks("")), (false, false));
        assert_eq!(of(marks("line-clamp: 1")), (false, true));
        let short = marks("line-clamp: 1 'x'").1.unwrap();
        assert!(marks("line-clamp: 1 'xxx'").1.unwrap() > short * 2.0);
        assert_eq!(of(marks("line-clamp: 1 no-ellipsis")), (false, false));
    }
}
