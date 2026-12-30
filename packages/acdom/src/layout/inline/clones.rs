//! acrender: `box-decoration-break: clone` on inline elements (css-break-4 §5.4): where a line ends in one,
//! its piece there has the end padding, border and margin of the element, and that on the next line the start
//! ones, as if each were an element of its own.
//!
//! Such an element has a mark behind each of its edges ([`InlineEdge::mark_id`]), a floated box which takes
//! no room: the breaker tells of it when it comes by, so that it is known which elements a line starts and
//! ends in. A line starts after the edges of those it starts in, and has less room by the edges of those it
//! ends in: it is broken again when there is none for them. Unlike in Chrome, which has them stick out then.

use parley::layout::{BreakLines, BreakReason, BreakerState, LineBreakData};
use parley::{ContentWidths, Layout, YieldData};
use std::collections::HashMap;

use crate::NodeId;
use crate::node::{InlineEdge, LinePiece, TextBrush, TextLayout, hanging_white_space};

/// What rounding may make a line longer than its room, in device px
const SLACK: f32 = 0.02;

/// The most elements around each other whose edges are repeated
const MOST_NESTED: usize = 64;

#[derive(Clone, Copy, Debug)]
struct Mark {
    edge: InlineEdge,
    /// Which of the floated boxes of the text it is
    index: usize,
    /// Where it is in the text: what is before that has passed it
    at: usize,
}

/// The side of an element that is put where a line starts or ends in it
#[derive(Clone, Copy, Debug)]
pub struct CloneSide {
    pub line: usize,
    pub node: NodeId,
    /// Whether it is on the right of what the line has of the element
    pub right: bool,
    /// Where it starts and ends across, with the margin (as the lines are placed)
    pub x0: f32,
    pub x1: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Clones {
    marks: Vec<Mark>,
    /// In the order of the lines, those on the left of a line first, from the outermost element
    pub sides: Vec<CloneSide>,
}

/// Whether the pieces of an inline element styled `style` each have all of its edges
pub fn repeats_edges(style: &acss::ComputedStyle) -> bool {
    use acss::properties::keywords::BoxDecorationBreak;
    *style.groups.box_decoration_break() == BoxDecorationBreak::Clone
}

/// The elements around a place in the text, from the outermost, with how wide their start and end edges are
type Open = Vec<(NodeId, [f32; 2])>;

fn width(open: &Open, end: bool) -> f32 {
    open.iter()
        .map(|(_, widths)| widths[usize::from(end)])
        .sum()
}

impl Clones {
    pub(super) fn find(layout: &Layout<TextBrush>) -> Self {
        let marks = layout
            .floated_boxes()
            .enumerate()
            .filter_map(|(index, mark)| {
                let edge = InlineEdge::marked(mark.id)?;
                let at = mark.index;
                Some(Mark { edge, index, at })
            });
        Self {
            marks: marks.collect(),
            sides: Vec::new(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    /// The side of `node` that is on the `line`th line because it is repeated there
    pub fn side(&self, line: usize, node: NodeId, right: bool) -> Option<&CloneSide> {
        let from = self.sides.partition_point(|side| side.line < line);
        (self.sides[from..].iter())
            .take_while(|side| side.line == line)
            .find(|side| side.node == node && side.right == right)
    }

    /// The sides on the `line`th line
    pub(crate) fn on_line(&self, line: usize) -> impl Iterator<Item = &CloneSide> {
        let from = self.sides.partition_point(|side| side.line < line);
        (self.sides[from..].iter()).take_while(move |side| side.line == line)
    }

    /// Takes into `open`, the elements around the mark `from`, what the marks from there up to `to` do
    fn pass(&self, open: &mut Open, marks: std::ops::Range<usize>, widths: &Widths) {
        for mark in &self.marks[marks] {
            match mark.edge.end {
                false if open.len() < MOST_NESTED => {
                    open.push((mark.edge.node, widths.of(mark.edge.node)));
                }
                false => {}
                true => open.retain(|(node, _)| *node != mark.edge.node),
            }
        }
    }

    /// Works out the sides of the lines of `inline` as they are now
    pub(super) fn place(inline: &mut TextLayout) {
        let mut sides = std::mem::take(&mut inline.clones.sides);
        sides.clear();
        let clones = &inline.clones;
        if !clones.is_empty() {
            let widths = Widths::of_layout(&inline.layout);
            let rtl = inline.layout.is_rtl();
            let mut open = Open::new();
            let mut passed = 0;
            let count = inline.layout.len() - usize::from(inline.ends_with_no_line());
            for (index, line) in inline.layout.lines().enumerate().take(count) {
                let end = line.text_range().end;
                let next = clones.marks.partition_point(|mark| mark.at <= end);
                let starts_in = open.clone();
                clones.pass(&mut open, passed..next.max(passed), &widths);
                passed = next.max(passed);
                let nothing = line.metrics().inline_min_coord + line.metrics().offset;
                let (left, right) = extent(&line, rtl).unwrap_or((nothing, nothing));
                let of_line = sides.len();
                let mut x = if rtl { right } else { left };
                for (node, [width, _]) in starts_in.iter().rev() {
                    let to = if rtl { x + width } else { x - width };
                    sides.push(CloneSide {
                        line: index,
                        node: *node,
                        right: rtl,
                        x0: x.min(to),
                        x1: x.max(to),
                    });
                    x = to;
                }
                sides[of_line..].reverse();
                let ends = sides.len();
                let mut x = if rtl { left } else { right };
                for (node, [_, width]) in open.iter().rev() {
                    let to = if rtl { x - width } else { x + width };
                    sides.push(CloneSide {
                        line: index,
                        node: *node,
                        right: !rtl,
                        x0: x.min(to),
                        x1: x.max(to),
                    });
                    x = to;
                }
                if rtl {
                    sides[ends..].reverse();
                    sides[of_line..].sort_by_key(|side| side.right);
                }
            }
        }
        inline.clones.sides = sides;
    }

    /// Adds the sides on the left or right of the `line`th line to `pieces`
    pub(super) fn add_pieces(
        &self,
        pieces: &mut Vec<LinePiece>,
        (index, line, down): (usize, &parley::Line<'_, TextBrush>, f32),
        right: bool,
    ) {
        for side in self.on_line(index).filter(|side| side.right == right) {
            let part = (side.node, false, side.x0, side.x1);
            LinePiece::add_part(pieces, (index, line, down), part, crate::node::NOWHERE);
        }
    }
}

/// From where to where there is something on `line`, without the white space hanging at its end
fn extent(line: &parley::Line<'_, TextBrush>, rtl: bool) -> Option<(f32, f32)> {
    let places = line.items().map(|item| match item {
        parley::PositionedLayoutItem::GlyphRun(run) => (run.offset(), run.offset() + run.advance()),
        parley::PositionedLayoutItem::InlineBox(ibox) => (ibox.x, ibox.x + ibox.width),
    });
    let (left, right) = places.reduce(|(l, r), (x0, x1)| (l.min(x0), r.max(x1)))?;
    Some(match (hanging_white_space(line, rtl), rtl) {
        (Some((_, x1)), true) => (x1.min(right), right),
        (Some((x0, _)), false) => (left, x0.max(left)),
        (None, _) => (left, right),
    })
}

/// How long `line` is at the marks that are in it
fn advance_of(line: &LineBreakData) -> f32 {
    match line.reason {
        // (all that have been met are)
        BreakReason::Explicit | BreakReason::None => f32::INFINITY,
        _ => line.metrics.advance,
    }
}

/// How wide the edges are that inline elements have in the text
#[derive(Clone)]
struct Widths(HashMap<NodeId, [f32; 2]>);

impl Widths {
    fn of_layout(layout: &Layout<TextBrush>) -> Self {
        let mut widths: HashMap<NodeId, [f32; 2]> = HashMap::new();
        for ibox in layout.inline_boxes() {
            if InlineEdge::hyphen_of(ibox.id).is_none()
                && InlineEdge::marker_of(ibox.id).is_none()
                && let Some(edge) = InlineEdge::of(ibox.id)
            {
                widths.entry(edge.node).or_default()[usize::from(edge.end)] = ibox.width;
            }
        }
        Self(widths)
    }

    fn of(&self, node: NodeId) -> [f32; 2] {
        self.0.get(&node).copied().unwrap_or_default()
    }
}

/// Has the lines being broken start after the edges of the elements they start in, and end where there is
/// room for those of the elements they end in
#[derive(Clone)]
pub(super) struct Lines<'a> {
    clones: &'a Clones,
    text: &'a str,
    widths: Widths,
    rtl: bool,
    /// Where the lines started when they were broken before, for those that end after so many characters
    starts: Vec<usize>,
    /// Where the line starts, if all lines before it ended after so many
    at: Option<usize>,
    /// What the line starts in
    open: Open,
    /// The marks before the line
    passed: usize,
    /// How far the line was at the marks met in it
    met: Vec<(usize, f32)>,
    /// How much room is kept for the edges of what the line ends in
    kept: f32,
    /// The breaker where the line starts
    start: BreakerState,
}

/// The line starts `before` later than it does without the edges, and `taken` shorter
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Taken {
    pub before: f32,
    pub taken: f32,
}

impl Taken {
    #[cfg(not(feature = "floats"))]
    pub(super) fn of(taken: f32) -> Self {
        Self { before: 0.0, taken }
    }

    /// Has the line start later, at `x` without the edges, and be so much shorter than `room`; negative
    /// margins may make it longer than all of `width`
    pub(super) fn give(self, state: &mut BreakerState, x: f32, room: f32, width: f32) {
        state.set_line_x(x + self.before);
        // (Parley refuses a line longer than the longest, which rounding gives in huge widths)
        let room = room - self.taken;
        state.set_layout_max_advance((width + (-self.taken).max(0.0)).max(room));
        state.set_line_max_advance(room);
    }
}

/// What `clones` take of the line, and what it starts with (`spacing`)
pub(super) fn taken(
    clones: Option<&Lines<'_>>,
    spacing: Option<&super::spacing::Lines<'_>>,
) -> Taken {
    let edges = clones.map_or_else(Taken::default, |clones| clones.taken());
    Taken {
        taken: edges.taken + spacing.map_or(0.0, |spacing| spacing.taken()),
        ..edges
    }
}

impl<'a> Lines<'a> {
    /// `None` when there is nothing to repeat
    pub(super) fn new(
        (clones, text): (&'a Clones, &'a str),
        layout: &Layout<TextBrush>,
    ) -> Option<Self> {
        (!clones.is_empty()).then(|| Self {
            clones,
            text,
            widths: Widths::of_layout(layout),
            rtl: layout.is_rtl(),
            starts: (layout.lines())
                .map(|line| line.text_range().start)
                .collect(),
            at: Some(0),
            open: Open::new(),
            passed: 0,
            met: Vec::new(),
            kept: 0.0,
            start: BreakerState::default(),
        })
    }

    pub(super) fn taken(&self) -> Taken {
        let start = width(&self.open, false);
        Taken {
            before: if self.rtl { self.kept } else { start },
            taken: start + self.kept,
        }
    }

    /// The line starts here, at the place and in the room the breaker has
    pub(super) fn start(&mut self, breaker: &BreakLines<'_, TextBrush>) {
        self.start.clone_from(breaker.state());
        self.met.clear();
    }

    /// The line, the `index`th, ends after `chars` characters, whatever the room is
    pub(super) fn ends_after(&mut self, index: usize, chars: u32) {
        let Some(at) = self.at.or(self.starts.get(index).copied()) else {
            return;
        };
        let rest = self.text.get(at..).unwrap_or_default();
        let mut ends = rest.char_indices().map(|(at, c)| at + c.len_utf8());
        let last = usize::try_from(chars).unwrap_or(usize::MAX).max(1) - 1;
        let end = at + ends.nth(last).unwrap_or(rest.len());
        let marks = &self.clones.marks;
        self.met = (self.passed..marks.partition_point(|mark| mark.at <= end))
            .map(|nth| (nth, f32::NEG_INFINITY))
            .collect();
        self.kept = width(&self.ends_in(f32::INFINITY).0, true);
        self.at = Some(end);
    }

    /// Whether the floated box the breaker met is a mark
    pub(super) fn meets(&mut self, found: &parley::layout::FloatedBoxData) -> bool {
        let Some(edge) = InlineEdge::marked(found.id) else {
            return false;
        };
        let marks = &self.clones.marks;
        let nth = marks.partition_point(|mark| mark.index < found.index);
        if nth >= self.passed && marks.get(nth).is_some_and(|mark| mark.edge == edge) {
            self.met.push((nth, found.advance));
        }
        true
    }

    /// What the line ends in when it is `advance` long, and how many marks are before its end then
    fn ends_in(&self, advance: f32) -> (Open, usize) {
        let has_passed = |&&(nth, at): &&(usize, f32)| {
            let InlineEdge { node, end } = self.clones.marks[nth].edge;
            // (one that starts where the line ends is in it if its edge is)
            let in_line = end || self.widths.of(node)[0] > SLACK;
            at <= advance + if in_line { SLACK } else { -SLACK }
        };
        let last = self.met.iter().filter(has_passed).map(|(nth, _)| nth + 1);
        let passed = last.max().unwrap_or(self.passed).max(self.passed);
        let mut open = self.open.clone();
        self.clones
            .pass(&mut open, self.passed..passed, &self.widths);
        (open, passed)
    }

    /// Whether `line`, just broken with `room` for it and all edges, has no room for those of what it ends in,
    /// and is to be broken again: the breaker is back at its start then
    pub(super) fn refuses(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        line: &LineBreakData,
        room: f32,
    ) -> bool {
        let needed = width(&self.ends_in(advance_of(line)).0, true);
        let long = line.metrics.indent.max(0.0) + line.metrics.advance
            - line.metrics.hanging_advance
            + width(&self.open, false);
        let is_moved = self.rtl && needed > 0.0;
        if needed > self.kept + SLACK && (is_moved || long + needed > room + SLACK) {
            self.kept = needed;
            breaker.revert_to(self.start.clone());
            return true;
        }
        if needed != self.kept {
            // (the line is aligned in the room it has)
            let kept = if self.rtl { self.kept } else { needed };
            breaker.set_prior_line_width(room - width(&self.open, false) - kept);
        }
        false
    }

    /// `line` ends where it does; one that ends after so many characters is not known
    pub(super) fn end(&mut self, line: Option<&LineBreakData>) {
        let advance = line.map_or(f32::INFINITY, advance_of);
        (self.open, self.passed) = self.ends_in(advance);
        if line.is_some() {
            self.at = None;
        }
        self.kept = 0.0;
        self.met.clear();
    }
}

/// The widths of `inline` by its content, `widths` without what is repeated: the longest line there is when
/// lines end wherever they may (of a copy: `inline` may have been laid out already)
pub(super) fn content_widths(inline: &TextLayout, widths: ContentWidths) -> ContentWidths {
    let Some(mut lines) = Lines::new((&inline.clones, &inline.text), &inline.layout) else {
        return widths;
    };
    let mut min = widths.min;
    let mut part = 0.0;
    let mut layout = inline.layout.clone();
    let mut breaker = layout.break_lines();
    breaker.state_mut().set_layout_max_advance(f32::INFINITY);
    breaker.state_mut().set_line_max_advance(0.0);
    lines.start(&breaker);
    while let Some(next) = breaker.break_next() {
        let line = match next {
            YieldData::LineBreak(line) => line,
            YieldData::FloatedBox(found) => {
                lines.meets(&found);
                continue;
            }
            YieldData::MaxHeightExceeded(_) => continue,
        };
        let edges = width(&lines.open, false) + width(&lines.ends_in(advance_of(&line)).0, true);
        part += line.metrics.advance - line.metrics.hanging_advance;
        // (a word that is only broken where it does not fit is as long as all its parts)
        if line.reason != BreakReason::Emergency {
            min = min.max(part + edges);
            part = 0.0;
        }
        lines.end(Some(&line));
        lines.start(&breaker);
    }
    breaker.finish();
    let max = widths.max.max(min);
    ContentWidths { min, max }
}

#[cfg(test)]
mod tests {
    use crate::test_html;
    use crate::{BaseDocument, DocumentConfig};

    /// `html` in Go Mono at 20px, 12px a character, in a box `#p` 20 characters wide
    fn page(css: &str, html: &str) -> BaseDocument {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/20px monospace }} #p {{ width: 240px }}\
             .k {{ box-decoration-break: clone; padding: 0 12px }} {css}</style><div id=p>{html}</div>"
        );
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let mut doc: BaseDocument = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The lines of `#p`: what is on each, from where to where, with the edges repeated there
    fn lines(css: &str, html: &str) -> Vec<String> {
        let doc = page(css, html);
        let node = &doc.nodes[doc.get_element_by_id("p").unwrap()];
        let inline = (node.element_data().unwrap().inline_layout_data.as_ref()).unwrap();
        let line = |(index, line): (usize, parley::Line<'_, _>)| {
            let text = inline.text[line.text_range()].trim();
            let items = line.items().map(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(run) => run.offset(),
                parley::PositionedLayoutItem::InlineBox(ibox) => ibox.x,
            });
            let start = items.reduce(f32::min).map(f32::round);
            let start = start.map_or("nothing".to_owned(), |start| format!("{text} at {start}"));
            let sides = (inline.clones.on_line(index))
                .map(|side| format!(" {}..{}", side.x0.round(), side.x1.round()));
            format!("{start}{}", sides.collect::<String>())
        };
        inline.layout.lines().enumerate().map(line).collect()
    }

    #[test]
    fn each_line_has_the_edges() {
        let text = "aaaa bbbb cccc dddd eeee";
        let all = |css: &str| lines(css, &format!("<span class=k>{text}</span>"));
        assert_eq!(
            all(""),
            [
                "\u{fffc}aaaa bbbb cccc at 0 180..192",
                "dddd eeee\u{fffc} at 12 0..12"
            ]
        );
        assert_eq!(
            all("#p { text-align: right }"),
            [
                "\u{fffc}aaaa bbbb cccc at 48 228..240",
                "dddd eeee\u{fffc} at 120 108..120"
            ]
        );
        assert_eq!(
            all("#p { text-wrap: balance }"),
            [
                "\u{fffc}aaaa bbbb cccc at 0 180..192",
                "dddd eeee\u{fffc} at 12 0..12"
            ]
        );
        assert_eq!(
            all("#p { text-indent: 24px }"),
            [
                "\u{fffc}aaaa bbbb cccc at 24 204..216",
                "dddd eeee\u{fffc} at 12 0..12"
            ]
        );
        assert_eq!(
            all(".k { margin: 0 -18px }"),
            [
                "\u{fffc}aaaa bbbb cccc dddd at -6 216..222",
                "eeee\u{fffc} at -6 -6..0"
            ]
        );
        assert_eq!(
            all(".k { box-decoration-break: slice }"),
            ["\u{fffc}aaaa bbbb cccc at 0", "dddd eeee\u{fffc} at 0"]
        );
        #[cfg(feature = "floats")]
        {
            let beside = format!(
                "<i style='float: left; width: 48px; height: 20px'></i><span class=k>{text}</span>"
            );
            assert_eq!(
                lines("", &beside),
                [
                    "\u{fffc}aaaa bbbb cccc at 48 228..240",
                    "dddd eeee\u{fffc} at 12 0..12"
                ]
            );
        }
    }

    #[test]
    fn lines_have_the_edges_of_what_they_start_and_end_in() {
        let nested = "<span class=k>aaaa <b class=k>bbbb cccc dddd</b> eeee</span>";
        assert_eq!(
            lines("", nested),
            [
                "\u{fffc}aaaa \u{fffc}bbbb cccc at 0 192..204 204..216",
                "dddd\u{fffc} eeee\u{fffc} at 24 0..12 12..24"
            ]
        );
        // (one that is over, or not there yet, has none)
        let after = "<span class=k>aaaa</span> bbbb cccc dddd <span class=k>eeee ffff</span>";
        assert_eq!(
            lines("", after),
            [
                "\u{fffc}aaaa\u{fffc} bbbb cccc at 0",
                "dddd \u{fffc}eeee ffff\u{fffc} at 0"
            ]
        );
        assert_eq!(
            lines("", "<span class=k>aaaa<br><br>bbbb</span>"),
            [
                "\u{fffc}aaaa at 0 60..72",
                "nothing 0..12 12..24",
                "bbbb\u{fffc} at 12 0..12"
            ]
        );
        assert_eq!(
            lines("", "<span class=k><br>bbbb</span>"),
            ["\u{fffc} at 0 12..24", "bbbb\u{fffc} at 12 0..12"]
        );
        // there is room for the edges, or the line ends before
        let text = "<span class=k>aaaa bbbb cccc ddd eeee</span>";
        assert_eq!(
            lines("#p { width: 241px }", text),
            [
                "\u{fffc}aaaa bbbb cccc ddd at 0 228..240",
                "eeee\u{fffc} at 12 0..12"
            ]
        );
        assert_eq!(
            lines("#p { width: 239px }", text),
            [
                "\u{fffc}aaaa bbbb cccc at 0 180..192",
                "ddd eeee\u{fffc} at 12 0..12"
            ]
        );
        assert_eq!(
            lines("", "<span class=k>aaaaaaaaaaaaaaaaaaaaaaaa bbbb</span>"),
            [
                "\u{fffc}aaaaaaaaaaaaaaaaaaaaaaaa at 0 300..312",
                "bbbb\u{fffc} at 12 0..12"
            ]
        );
    }

    #[test]
    fn widths_by_content_have_the_edges() {
        let width = |css: &str| {
            let doc = page(css, "<span class=k>aaaa bb cccccc dd</span>");
            doc.nodes[doc.get_element_by_id("p").unwrap()]
                .final_layout()
                .size
                .width
        };
        assert_eq!(width("#p { width: min-content }"), 96.0);
        assert_eq!(width("#p { width: max-content }"), 228.0);
        assert_eq!(
            width("#p { width: min-content } .k { box-decoration-break: slice }"),
            72.0
        );
    }

    #[test]
    fn a_line_break_is_after_the_end_edges_behind_it() {
        let k = |text: &str| format!("<b class=k>{text}</b>");
        let slice = ".k { box-decoration-break: slice }";
        for css in ["", slice] {
            assert_eq!(
                lines(css, &(k("aaaa<br>") + "bbbb")),
                ["\u{fffc}aaaa\u{fffc} at 0", "bbbb at 0"]
            );
            assert_eq!(
                lines(css, &(k("aaaa<br> <!-- -->") + "bbbb")),
                ["\u{fffc}aaaa\u{fffc} at 0", "bbbb at 0"]
            );
            let nested = k(&format!("aa {}", k("bb<br>")));
            assert_eq!(
                lines(css, &(nested + "cccc")),
                ["\u{fffc}aa \u{fffc}bb\u{fffc}\u{fffc} at 0", "cccc at 0"]
            );
        }
        let with_more = k("aaaa<br><i></i>") + "bbbb";
        assert_eq!(
            lines(slice, &with_more),
            ["\u{fffc}aaaa at 0", "\u{fffc}bbbb at 0"]
        );
        let height = |css: &str, html: &str| {
            let doc = page(css, html);
            doc.nodes[doc.get_element_by_id("p").unwrap()]
                .final_layout()
                .size
                .height
        };
        assert_eq!(height(slice, &k("aaaa<br>")), 20.0);
        assert_eq!(height(slice, &k("<br>")), 20.0);
        assert_eq!(height(slice, &k("aaaa\nbbbb\n")), 20.0);
        for kept in ["pre", "pre-wrap", "pre-line", "break-spaces"] {
            let css = format!("{slice} #p {{ white-space: {kept} }}");
            assert_eq!(height(&css, &k("aaaa\nbbbb\n")), 40.0, "{kept}");
            assert_eq!(height(&css, &k("aaaa\nbbbb\n\n")), 60.0, "{kept}");
            assert_eq!(
                lines(&css, &(k("aaaa\n") + "bbbb")),
                ["\u{fffc}aaaa\u{fffc} at 0", "bbbb at 0"],
                "{kept}"
            );
        }
    }

    /// Sizes past all numbers: the line is as long as there is room, and no longer
    #[test]
    fn an_endless_zoom_is_laid_out() {
        let html = "<style>* { zoom: 18446744073709551617 }</style>\
                    <fieldset>a <svg height=0em viewbox='0,65537,0,0'></svg></fieldset>";
        for css in [
            "",
            "#p { float: left; width: auto }",
            "#p::before { content: ''; float: left; width: 9px }",
        ] {
            page(css, html);
        }
    }
}
