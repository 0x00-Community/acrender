//! acrender: where the lines of a box that cuts its overflow end, and the mark after that (`text-overflow`,
//! css-overflow-4 §4.1).
//!
//! What is on a line is taken in the order it is seen in, from the side the line starts on. The first thing that
//! leaves no room for the mark is cut: text between its characters, and an atomic box goes as a whole. All that
//! is behind it goes too, and the mark is where what is kept ends. The first character or box of a line always
//! stays (Chrome 159).
use acss::properties::keywords::Overflow;
use acss::values::text::OverflowSide;
use parley::{Layout, Line, PositionedLayoutItem};
use taffy::{CoreStyle, ResolveOrZero};

use crate::layout::text_box::is_block_container;
use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::{InlineEdge, NodeFlags, TextBrush, TextLayout};
use crate::{BaseDocument, NodeId, NodeTree};

/// What is kept of a line that is cut (layout units)
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kept {
    /// What ends before this
    Before(f32),
    /// What starts after this, on a line from right to left
    After(f32),
}

impl Kept {
    /// What the same place comes to when it is worked out twice
    const HAIR: f32 = 0.01;

    /// Whether what is `advance` wide at `x` is kept
    pub fn has(self, x: f32, advance: f32) -> bool {
        match self {
            Kept::Before(end) => x + advance <= end + Self::HAIR,
            Kept::After(start) => x >= start - Self::HAIR,
        }
    }

    /// What is kept of what is from `x0` to `x1`
    pub fn part(self, (x0, x1): (f32, f32)) -> Option<(f32, f32)> {
        let (x0, x1) = match self {
            Kept::Before(end) => (x0, x1.min(end)),
            Kept::After(start) => (x0.max(start), x1),
        };
        (x0 < x1).then_some((x0, x1))
    }
}

/// A line that is cut
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CutLine {
    pub line: usize,
    pub kept: Kept,
    /// Where the mark starts
    pub mark: f32,
}

impl CutLine {
    /// Those of the lines of `text`, which have room from `room.0` to `room.1` (layout units), may be `slack` longer, and
    /// end with `mark`
    pub(crate) fn of(
        text: &Layout<TextBrush>,
        mark: &Layout<TextBrush>,
        room: (f32, f32),
        slack: f32,
    ) -> Vec<Self> {
        let lines = text.lines().enumerate();
        let (mark, rtl) = (mark.full_width(), text.is_rtl());
        let cut = lines.filter_map(|at| Self::of_line(at, mark, (room, Some(slack)), rtl, |_| 0.0));
        cut.map(|(cut, _)| cut).collect()
    }

    /// How the `index`th line is cut that has room from `start` to `end` and may be `slack` longer, if at all,
    /// and the atomic boxes on it that go. `margin` is what one has on its left
    fn of_line(
        (index, line): (usize, Line<'_, TextBrush>),
        mark: f32,
        ((start, end), slack): ((f32, f32), Option<f32>),
        rtl: bool,
        margin: impl Fn(u64) -> f32,
    ) -> Option<(Self, Vec<u64>)> {
        let metrics = line.metrics();
        let is_too_long = slack.is_none_or(|slack| match rtl {
            false => metrics.offset + metrics.advance - metrics.hanging_advance > end + slack,
            true => metrics.offset + metrics.hanging_advance < start - slack,
        });
        if !is_too_long {
            return None;
        }
        // (how far things reach from the side where the line starts)
        let far = |x: f32, width: f32| match rtl {
            false => x + width,
            true => -x,
        };
        // (measured in 64ths, as in Chrome: text that would fit exactly may not)
        let down = |side: f32| (side * 64.0 + Kept::HAIR).floor() / 64.0;
        let mark_room = -down(-mark);
        let room = match rtl {
            false => down(end) - mark_room,
            true => -(down(start) + mark_room),
        } + Kept::HAIR / 64.0;
        let mut items: Vec<_> = line.items().collect();
        if rtl {
            items.reverse();
        }
        // Up to where the line is kept, and whether it ends there
        let (mut kept, mut is_over) = (None, false);
        let mut take = |reach: f32| {
            let stays = !is_over && (reach <= room || kept.is_none());
            is_over |= reach > room;
            if stays {
                kept = Some(reach);
            }
            stays
        };
        let mut gone = Vec::new();
        for item in items {
            match item {
                PositionedLayoutItem::GlyphRun(run) => {
                    let mut glyphs: Vec<_> = run.positioned_glyphs().collect();
                    if rtl {
                        glyphs.reverse();
                    }
                    for glyph in glyphs.iter().filter(|glyph| glyph.advance > 0.0) {
                        take(far(glyph.x, glyph.advance));
                    }
                }
                PositionedLayoutItem::InlineBox(ibox) if InlineEdge::of(ibox.id).is_none() => {
                    // (as wide as it is with its margins, from its left border on, as in Chrome 159)
                    if !take(far(ibox.x + margin(ibox.id), ibox.width)) {
                        gone.push(ibox.id);
                    }
                }
                PositionedLayoutItem::InlineBox(_) => {}
            }
        }
        let at = kept.filter(|_| is_over || slack.is_none())?;
        let (kept, mark) = match rtl {
            false => (Kept::Before(at), at),
            true => (Kept::After(-at), -at - mark),
        };
        let line = index;
        Some((Self { line, kept, mark }, gone))
    }
}

/// The box whose `overflow` and `text-overflow` the lines of `root` go by: an anonymous one has those of the block
/// container it is in
pub(super) fn cutting_box(nodes: &NodeTree, root: NodeId) -> Option<NodeId> {
    let root = nodes.get(root)?;
    if !root.is_anonymous() {
        return Some(root.id);
    }
    let up = |node: &&crate::Node| nodes.get(node.parent?);
    let is_split = |node: &&crate::Node| node.flags.contains(NodeFlags::IS_SPLIT_INLINE);
    let around = std::iter::successors(up(&root), up).find(|node| !is_split(node))?;
    is_block_container(around).then_some(around.id)
}

impl LayoutPassState<'_> {
    /// The lines of `root` that are cut, laid out as `text` in a box as wide as `content` (layout units), and the
    /// atomic boxes that are gone with what is behind the cuts
    pub(super) fn cut_lines(
        &self,
        root: NodeId,
        text: &TextLayout,
        (content, scale): (f32, f32),
    ) -> (Vec<CutLine>, Vec<NodeId>) {
        let cuts = || {
            let by = &self.nodes[cutting_box(&self.nodes, root)?];
            let overflow = by.used_overflow();
            let along = match text.line_space().is_turned() {
                true => overflow.y,
                false => overflow.x,
            };
            let side = text.overflow_at_end(by.style()?);
            // (nothing is hidden of what is being written)
            let is_written = by.is_focussed()
                && crate::layout::editable::holds_line_when_empty(&self.nodes, by.id);
            let cuts = along != Overflow::Visible
                && !matches!(side, None | Some(OverflowSide::Clip))
                && !is_written;
            text.ellipsis.as_ref().filter(|_| cuts)
        };
        let clamp = || {
            text.block_ellipsis
                .as_ref()
                .filter(|_| text.clamp_cut.is_some())
        };
        let all = cuts();
        let Some(mark) = all.or_else(clamp).map(Layout::full_width) else {
            return Default::default();
        };
        let slack = super::slack(scale) + Kept::HAIR;
        let is_upside_down = crate::node::LineSpace::is_upside_down(text.frame);
        let rtl = text.layout.is_rtl();
        let margin = |id: u64| {
            let style = self.child_layout_style(&self.nodes[NodeId::from_u64(id)]);
            let margin = CoreStyle::margin(&style).left;
            margin.resolve_or_zero(Some(content / scale), resolve_calc_value) * scale
        };
        let lines = text.layout.lines().enumerate();
        let cut = lines.filter_map(|(index, line)| {
            // (a line beside a float is shorter)
            let beside = match is_upside_down {
                true => (f32::NEG_INFINITY, f32::INFINITY),
                false => (
                    line.metrics().inline_min_coord,
                    line.metrics().inline_max_coord,
                ),
            };
            let room = (beside.0.max(0.0), beside.1.min(content));
            let is_clamped = text.clamp_cut == Some(index);
            let is_cut = is_clamped || all.is_some() && text.shows_line(index);
            let slack = (!is_clamped).then_some(slack);
            is_cut.then(|| CutLine::of_line((index, line), mark, (room, slack), rtl, margin))?
        });
        let (cut, gone): (Vec<_>, Vec<_>) = cut.unzip();
        let gone = gone.into_iter().flatten().map(NodeId::from_u64);
        (cut, gone.collect())
    }
}

impl BaseDocument {
    /// The focus came to `node` or left it: its lines are cut now, or no longer
    pub(crate) fn cuts_other_lines(&mut self, node: NodeId) {
        let Some(style) = self.nodes.get(node).and_then(|node| node.style()) else {
            return;
        };
        let cuts =
            !(style.groups.text_overflow().0.iter()).all(|side| matches!(side, OverflowSide::Clip));
        if cuts && crate::layout::editable::holds_line_when_empty(&self.nodes, node) {
            self.nodes[node].insert_damage(crate::layout::damage::ALL_DAMAGE);
        }
    }

    /// Whether `node` is an atomic box that is behind where its line is cut: it still takes its place
    pub(crate) fn is_behind_cut(&self, node: NodeId) -> bool {
        let by = || self.nodes.get(node)?.layout_data().suppressed_by;
        let text = by().and_then(|by| {
            self.nodes
                .get(by)?
                .element_data()?
                .inline_layout_data
                .as_ref()
        });
        text.is_some_and(|text| text.behind_cuts.contains(&node))
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    /// A character is as good as 10px wide, and so is the mark
    const STYLE: &str = "<style>body { margin: 0; width: 400px } \
        .e { width: 101px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; \
             font: calc(50px / 3) Go Mono } \
        b { display: inline-block; width: 30px; height: 10px } </style>";

    fn page(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(&format!("{STYLE}{html}"), config);
        doc.resolve(0.0);
        doc
    }

    fn id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.get_element_by_id(id).unwrap()
    }

    /// Where the marks of the lines of all inline roots in `doc` are
    fn marks(doc: &BaseDocument) -> Vec<i32> {
        let mut all = Vec::new();
        for (_, node) in doc.nodes.iter() {
            let text = (node.element_data()).and_then(|e| e.inline_layout_data.as_deref());
            let cuts = text.and_then(|text| text.cut_lines());
            all.extend(
                (cuts.into_iter())
                    .flat_map(|(cuts, _)| cuts.iter().map(|cut| cut.mark.round() as i32)),
            );
        }
        all
    }

    fn gone(doc: &BaseDocument, name: &str) -> bool {
        doc.is_suppressed(id(doc, name))
    }

    #[test]
    fn text_is_cut_between_characters() {
        assert_eq!(marks(&page("<div class=e>0123456789</div>")), []);
        assert_eq!(marks(&page("<div class=e>0123456789a</div>")), [90]);
        assert_eq!(marks(&page("<div class=e>012 <i>345678</i>9a</div>")), [90]);
        // the first character always stays
        let narrow = "<div class=e style='width: 5px'>0123</div>";
        assert_eq!(marks(&page(narrow)), [10]);
        // where the characters and the mark take the width to the 64th of a px there is no room for them
        let exact = "<div class=e style='font-size: 16px; width: 96.0234px'>0123456789a</div>";
        assert_eq!(marks(&page(exact)), [77]);
        let rtl = "<div class=e dir=rtl>אבגדהוזחטיכל</div>";
        let there = marks(&page(rtl));
        assert_eq!(there.len(), 1);
        // two lines, each with its own
        let two = "<div class=e>0123456789a<br>0<br>0123456789a</div>";
        assert_eq!(marks(&page(two)), [90, 90]);
        for css in ["overflow: visible", "text-overflow: clip"] {
            let html = format!("<div class=e style='{css}'>0123456789a</div>");
            assert_eq!(marks(&page(&html)), [], "{css}");
        }
    }

    #[test]
    fn the_last_line_of_a_legacy_clamp_is_cut_between_characters() {
        let marks = |css: &str, text: &str| {
            let clamp = "display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2";
            let doc = page(&format!(
                "<div class=e style='white-space: normal; text-overflow: clip; {clamp}; {css}'>{text}</div>"
            ));
            marks(&doc)
        };
        assert_eq!(marks("", "0<br>01 3456789<br>0"), [90]);
        assert_eq!(marks("", "0<br>0123456789abcd<br>0"), [90]);
        assert_eq!(marks("overflow: visible", "0<br>0123456789abcd<br>0"), [90]);
        assert_eq!(
            marks("text-overflow: ellipsis", "0<br>0123456789abcd<br>0"),
            [90]
        );
        assert_eq!(marks("", "<p>0<p>0123456789<p>0"), [90]);
        // where there is room for the mark, it comes after the line
        assert_eq!(marks("", "0<br>01 345678 abcd<br>0"), []);
        assert_eq!(marks("", "0<br>0123456789"), []);
    }

    #[test]
    fn a_box_goes_as_a_whole() {
        let doc = page("<div class=e id=e>01234 <b id=a></b><b id=b></b></div>");
        assert_eq!(marks(&doc), [90]);
        assert_eq!((gone(&doc, "a"), gone(&doc, "b")), (false, true));
        // (it is still scrolled to)
        assert_eq!(
            doc.nodes[id(&doc, "e")]
                .final_layout()
                .scrollable_overflow_rect
                .right(),
            120.0
        );
        let doc = page("<div class=e>01234567 <b id=a></b><b id=b></b></div>");
        assert_eq!(marks(&doc), [90]);
        assert_eq!((gone(&doc, "a"), gone(&doc, "b")), (true, true));
        // the first stays, however wide it is
        let doc = page("<div class=e><b id=a style='width: 95px'></b>x</div>");
        assert_eq!((marks(&doc), gone(&doc, "a")), (vec![95], false));
        // a margin on its left counts twice (Chrome 159)
        let doc = page("<div class=e>01<b id=a style='margin-left: 20px'></b><b></b><b></b></div>");
        assert_eq!((marks(&doc), gone(&doc, "a")), (vec![90], false));
        let doc = page("<div class=e>01<b id=a style='margin-left: 22px'></b><b></b><b></b></div>");
        assert_eq!((marks(&doc), gone(&doc, "a")), (vec![20], true));
    }

    #[test]
    fn an_anonymous_box_goes_by_the_block_around_it() {
        let doc = page("<div class=e>0123456789a<div>0123456789a</div></div>");
        assert_eq!(marks(&doc), [90]);
        let doc = page("<div class=e style='display: flex'>0123456789a</div>");
        assert_eq!(marks(&doc), []);
        let mut doc = page("<div class=e id=e style='overflow: visible'>0123456789a<p></p></div>");
        assert_eq!(marks(&doc), []);
        let e = id(&doc, "e");
        doc.mutate().set_style_property(e, "overflow", "hidden");
        doc.resolve(0.0);
        assert_eq!(marks(&doc), [90]);
    }

    #[cfg(feature = "floats")]
    #[test]
    fn a_line_beside_a_float_is_shorter() {
        let float = "<div class=e><b style='float: right'></b>0123456789a<br>01234567</div>";
        assert_eq!(marks(&page(float))[..1], [60]);
    }

    #[test]
    fn nothing_is_cut_of_what_is_written() {
        let html = "<div class=e id=e contenteditable>01234567 <b id=a></b></div>\
                    <div class=e><i id=i contenteditable>0123456789a</i></div>";
        let mut doc = page(html);
        assert_eq!(marks(&doc), [90, 90]);
        let (e, i) = (id(&doc, "e"), id(&doc, "i"));
        doc.set_focus_to(e);
        doc.resolve(0.0);
        assert_eq!((marks(&doc), gone(&doc, "a")), (vec![90], false));
        doc.set_focus_to(i);
        doc.resolve(0.0);
        assert_eq!((marks(&doc), gone(&doc, "a")), (vec![90, 90], true));
    }
}
