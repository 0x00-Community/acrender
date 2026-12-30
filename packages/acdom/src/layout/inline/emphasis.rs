//! acrender: emphasis marks (css-text-decor-4 §3): a small mark over or under each character.
//!
//! The mark of an element is shaped once, in its style at half the size ([`EmphasisMark`]); paint draws it
//! at the middle of each character that takes one ([`takes_mark`]). Marks need room half as high as the text
//! beyond its em box. Where the lines do not leave that, they are put further apart once they are
//! broken ([`moved`]), and the first one further down. As in Chrome a mark may be in the room that is
//! free on the line before, and for the first line in the padding and the margin over the box.
use crate::maps::HashMap;

use acss::ComputedStyle;
use acss::values::text::{TextEmphasisPosition, TextEmphasisStyle};
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use icu_segmenter::GraphemeClusterSegmenter;
use parley::{FontContext, Layout, LayoutContext, PositionedLayoutItem, TextWrapMode};
use taffy::Point;

use super::super::first_line::Styles;
use super::super::text_transform::GENERAL_CATEGORY;
use super::ruby::em_in;
use crate::acss_to_parley;
use crate::node::{InlineEdge, Node, TextBrush, TextLayout};
use crate::text_fonts::Fonts;
use crate::traits::node_id::NodeId;

/// The emphasis marks of an inline root
#[derive(Clone, Default)]
pub struct Emphasis {
    marks: HashMap<TextBrush, EmphasisMark>,
    /// The boxes in the lines that have some, by their ids, which leave room for them as well
    boxes: HashMap<u64, Room>,
    /// The stretches of text in the lines that are there
    stretches: Vec<Stretch>,
}

/// Text of one element in a line. Its marks are next to the em boxes of all the fonts in it, and so
/// level with each other, as in Chrome
#[derive(Clone)]
struct Stretch {
    brush: TextBrush,
    baseline: f32,
    /// From where to where it goes
    x: [f32; 2],
    /// How far its em boxes are over and under its baseline
    em: [f32; 2],
}

/// The emphasis mark of the text of an element, in the pixels of the layout
#[derive(Clone)]
pub struct EmphasisMark {
    pub layout: Layout<TextBrush>,
    /// Where the middle of the mark is from where it starts
    pub middle: f32,
    /// How far its em box is over and under its baseline
    em: [f32; 2],
    /// How much of the width of a character is the space between letters
    pub spacing: f32,
    room: Room,
}

/// How much room marks need, and where
#[derive(Clone, Copy)]
struct Room {
    under: bool,
    height: f32,
}

impl Room {
    fn of(node: &Node, style: &ComputedStyle, scale: f32) -> Option<Self> {
        if *style.groups.text_emphasis_style() == TextEmphasisStyle::None {
            return None;
        }
        let frame = acss_taffy::Frame(style.axes);
        let under = match style.groups.text_emphasis_position() {
            // (in lines that go down the page the marks are at its left or its right)
            TextEmphasisPosition::Side { left, .. } if frame.swaps_axes() => {
                *left != frame.line_left_is_bottom()
            }
            TextEmphasisPosition::Auto if frame.swaps_axes() => frame.line_left_is_bottom(),
            TextEmphasisPosition::Side { under, .. } => *under,
            // as Chinese is set
            TextEmphasisPosition::Auto => (node.declared_language())
                .and_then(|tag| tag.split('-').next())
                .is_some_and(|language| language.eq_ignore_ascii_case("zh")),
        };
        Some(Self {
            under,
            height: (acss_to_parley::font_size(style) * scale / 2.0).round(),
        })
    }

    /// How far beyond a box it is over and under it
    fn sides(room: Option<&Self>) -> [Option<f32>; 2] {
        let side = |under| room.filter(|room| room.under == under);
        [false, true].map(|under| side(under).map(|room| room.height))
    }
}

impl Emphasis {
    pub fn is_empty(&self) -> bool {
        self.marks.is_empty() && self.boxes.is_empty()
    }

    /// The mark of the text with `brush`
    pub fn mark(&self, brush: TextBrush) -> Option<&EmphasisMark> {
        self.marks.get(&brush)
    }

    /// Where the baseline of the marks of the text with `brush` is, at `x` in a line whose text there has
    /// this `baseline`, from that; and whether they are under the text
    pub fn place(&self, brush: TextBrush, baseline: f32, x: f32) -> Option<(f32, bool)> {
        let mark = self.mark(brush)?;
        let stretch = self.stretches.iter().find(|stretch| {
            stretch.brush == brush
                && (stretch.baseline - baseline).abs() < 0.5
                && (stretch.x[0]..=stretch.x[1]).contains(&x)
        })?;
        let from = match mark.room.under {
            false => -stretch.em[0] - mark.em[1],
            true => stretch.em[1] + mark.em[0],
        };
        Some((from, mark.room.under))
    }

    /// The marks of what is in `layout`, just built
    pub(super) fn find(
        nodes: &crate::NodeTree,
        layout: &Layout<TextBrush>,
        layout_ctx: &mut LayoutContext<TextBrush>,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Self {
        let mut found = Self::default();
        for style in layout.styles() {
            let brush = style.brush;
            if found.marks.contains_key(&brush) {
                continue;
            }
            let first_line = brush.first_line;
            let styles = Styles { nodes, first_line };
            if let Some(node) = nodes.get(brush.id)
                && let Some(style) = styles.of(node)
                && let Some(room) = Room::of(node, style, scale)
                && let Some(mark) =
                    EmphasisMark::shape(nodes, (brush, style), room, layout_ctx, font_ctx, scale)
            {
                found.marks.insert(brush, mark);
            }
        }
        for ibox in layout.inline_boxes() {
            if InlineEdge::of(ibox.id).is_none()
                && let Some(node) = nodes.get(NodeId::from_u64(ibox.id))
                && let Some(room) = node.style().and_then(|style| Room::of(node, style, scale))
            {
                found.boxes.insert(ibox.id, room);
            }
        }
        found
    }
}

impl EmphasisMark {
    fn shape(
        nodes: &crate::NodeTree,
        (brush, style): (TextBrush, &ComputedStyle),
        room: Room,
        layout_ctx: &mut LayoutContext<TextBrush>,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Option<Self> {
        let text = match style.groups.text_emphasis_style() {
            TextEmphasisStyle::None => return None,
            TextEmphasisStyle::String(text) => first_grapheme(text),
            TextEmphasisStyle::Mark { open, shape } => match (shape.as_deref(), open) {
                (Some("dot"), false) => "\u{2022}",
                (Some("dot"), true) => "\u{25e6}",
                (Some("double-circle"), false) => "\u{25c9}",
                (Some("double-circle"), true) => "\u{25ce}",
                (Some("triangle"), false) => "\u{25b2}",
                (Some("triangle"), true) => "\u{25b3}",
                (Some("sesame"), false) => "\u{fe45}",
                (Some("sesame"), true) => "\u{fe46}",
                (_, false) => "\u{25cf}",
                (_, true) => "\u{25cb}",
            },
        };
        crate::fonts::seed_fallbacks(&mut font_ctx.collection, text);
        nodes.web_fonts.want_styled(font_ctx, style, text);
        let spacing = acss_to_parley::letter_spacing(style) * scale;
        let language = nodes.get(brush.id).and_then(|node| node.language());
        let fonts = Fonts::of(font_ctx, style, &nodes.web_fonts);
        let own = acss_to_parley::style(brush.id, style, language, scale);
        let style = fonts.first().without_caps().styled_at(scale, own, style);
        let style = parley::TextStyle {
            brush,
            font_size: style.font_size / 2.0,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            text_wrap_mode: TextWrapMode::NoWrap,
            vertical_align: Default::default(),
            ..style
        };
        let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, &style);
        builder.push_text(text);
        let mut layout = builder.build().0;
        layout.break_all_lines(None);
        let (middle, em) = {
            let line = layout.lines().next()?;
            let run = line.items().find_map(|item| match item {
                PositionedLayoutItem::GlyphRun(run) => Some(run),
                PositionedLayoutItem::InlineBox(_) => None,
            })?;
            (
                middle_of(&run)?,
                em_of(run.run().font_size(), em_over(run.run())),
            )
        };
        Some(Self {
            layout,
            middle,
            em,
            spacing,
            room,
        })
    }
}

/// The em box of text of `size`, `part` of which is over the baseline, as text is drawn: in whole
/// pixels
fn em_of(size: f32, part: f32) -> [f32; 2] {
    [part, 1.0 - part].map(|part| (part * size).round())
}

/// Notes where the text with marks is in the lines of `text`
pub(super) fn place(text: &mut TextLayout) {
    let mut stretches: Vec<Stretch> = Vec::new();
    if text.emphasis.marks.is_empty() {
        return;
    }
    let mut ems: HashMap<(u64, u32), f32> = HashMap::default();
    for line in text.layout.lines() {
        // (whether the last stretch goes on with what follows)
        let mut goes_on = false;
        for item in line.items() {
            let run = match item {
                PositionedLayoutItem::GlyphRun(run) => run,
                PositionedLayoutItem::InlineBox(ibox) => {
                    goes_on &= InlineEdge::of(ibox.id).is_some();
                    continue;
                }
            };
            let (brush, baseline) = (run.style().brush, run.baseline());
            if !text.emphasis.marks.contains_key(&brush) {
                goes_on = false;
                continue;
            }
            let font = run.run().font();
            let part = ems.entry((font.data.id(), font.index));
            let part = *part.or_insert_with(|| em_over(run.run()));
            let em = em_of(text.font_size(&run), part);
            let (start, end) = (run.offset(), run.offset() + run.advance());
            match stretches.last_mut() {
                Some(last) if goes_on && last.brush == brush && last.baseline == baseline => {
                    last.x[1] = end;
                    last.em = [0, 1].map(|side| last.em[side].max(em[side]));
                }
                _ => stretches.push(Stretch {
                    brush,
                    baseline,
                    x: [start, end],
                    em,
                }),
            }
            goes_on = true;
        }
    }
    text.emphasis.stretches = stretches;
}

fn first_grapheme(text: &str) -> &str {
    let end = GraphemeClusterSegmenter::new().segment_str(text).nth(1);
    &text[..end.unwrap_or(0)]
}

/// Where the middle of what the first glyph of `run` draws is
fn middle_of(run: &parley::GlyphRun<'_, TextBrush>) -> Option<f32> {
    let glyph = run.positioned_glyphs().next()?;
    let font = run.run().font();
    let font = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    let coords: Vec<skrifa::instance::NormalizedCoord> = (run.run().normalized_coords().iter())
        .map(|coord| skrifa::instance::NormalizedCoord::from_bits(coord.to_bits()))
        .collect();
    let size = skrifa::instance::Size::new(run.run().font_size());
    let location = skrifa::instance::LocationRef::new(&coords);
    let bounds = skrifa::metrics::GlyphMetrics::new(&font, size, location)
        .bounds(skrifa::GlyphId::new(glyph.id));
    let own = bounds.map_or(glyph.advance / 2.0, |ink| (ink.x_min + ink.x_max) / 2.0);
    Some(glyph.x + own)
}

/// Whether the character `text` takes an emphasis mark: not white space, and no punctuation but
/// what stands for a word (css-text-decor-4 §3.1)
pub fn takes_mark(text: &str) -> bool {
    let Some(c) = text.chars().next() else {
        return false;
    };
    let category = GENERAL_CATEGORY.get(c);
    match category {
        GeneralCategory::Unassigned
        | GeneralCategory::Control
        | GeneralCategory::Format
        | GeneralCategory::SpaceSeparator
        | GeneralCategory::LineSeparator
        | GeneralCategory::ParagraphSeparator => false,
        _ if GeneralCategoryGroup::Punctuation.contains(category) => matches!(
            c,
            '#' | '%'
                | '&'
                | '@'
                | '\u{a7}'
                | '\u{b6}'
                | '\u{609}'
                | '\u{60a}'
                | '\u{66a}'
                | '\u{2030}'
                | '\u{2031}'
                | '\u{204a}'
                | '\u{204b}'
                | '\u{2053}'
                | '\u{303d}'
                | '\u{fe5f}'
                | '\u{fe60}'
                | '\u{fe6a}'
                | '\u{fe6b}'
                | '\u{ff03}'
                | '\u{ff05}'
                | '\u{ff06}'
                | '\u{ff20}'
        ),
        _ => true,
    }
}

/// How much of the em box of the font of `run` is over the baseline
pub(super) fn em_over(run: &parley::Run<'_, TextBrush>) -> f32 {
    let (font, metrics) = (run.font(), run.font_metrics());
    skrifa::FontRef::from_index(font.data.as_ref(), font.index).map_or(0.8, |font| {
        crate::font_metrics::em_over(&font, (metrics.ascent, metrics.descent))
    })
}

/// Where lines go for the marks and the annotations
pub(super) struct Moved {
    /// How far each goes down (CSS px)
    pub lines: Vec<Point<f32>>,
    /// How far what is under it goes beyond it, and beyond the room under the lines (layout units)
    pub beyond: Vec<f32>,
    /// How much higher all of them are (layout units)
    pub height: f32,
}

/// How far (CSS px) each line of `inline` goes down for the marks and the ruby annotations of the lines, and how much higher all of them
/// are then, when some do. `turns_over`: whether the lines will have their under sides first. `free`: the room over the first line and under the last one, in the pixels of the layout
pub(super) fn moved(
    inline: &TextLayout,
    free: [f32; 2],
    (scale, turns_over): (f32, bool),
) -> Option<Moved> {
    let emphasis = &inline.emphasis;
    let annotations = &inline.rubies.placed();
    if emphasis.is_empty() && annotations.is_empty() {
        return None;
    }
    let mut ems: HashMap<(u64, u32), f32> = HashMap::default();
    let count = inline.layout.len() - usize::from(inline.ends_with_no_line());
    let mut moved = Vec::with_capacity(inline.layout.len());
    let mut beyond = Vec::with_capacity(count);
    let mut down = 0.0;
    // how far what is on the line before goes beyond it, or how far it stays inside
    let mut before = -free[0];
    let mut annotations = annotations.to_vec();
    annotations.sort_by_key(|annotation| annotation.line);
    let mut annotations = annotations.into_iter().peekable();
    for (index, line) in inline.layout.lines().take(count).enumerate() {
        let metrics = line.metrics();
        let [mut over, mut under] = [f32::NEG_INFINITY; 2];
        let mut has_marks = [false; 2];
        while let Some(annotation) = annotations.next_if(|annotation| annotation.line <= index) {
            match annotation.under {
                false => over = over.max(annotation.beyond),
                true => under = under.max(annotation.beyond),
            }
            has_marks[usize::from(annotation.under)] = true;
        }
        for item in line.items() {
            let (top, bottom, room) = match &item {
                PositionedLayoutItem::GlyphRun(run) => {
                    let (font, size) = (run.run().font(), run.run().font_size());
                    let (ascent, descent) = inline.font_height(run);
                    let [em_over, em_under] = match inline.middles.stands() {
                        true => [(ascent, descent), (descent, ascent)]
                            .map(|(own, other)| em_in(own, own - (own + other - size) / 2.0)),
                        false => {
                            let part = *(ems.entry((font.data.id(), font.index)))
                                .or_insert_with(|| em_over(run.run()));
                            [(ascent, part), (descent, 1.0 - part)]
                                .map(|(own, part)| em_in(own, part * size))
                        }
                    };
                    let (top, bottom) = (run.baseline() - em_over, run.baseline() + em_under);
                    let mark = emphasis.marks.get(&run.style().brush);
                    // (beyond the ruby annotation there, if there is one)
                    let middle = run.offset() + run.advance() / 2.0;
                    let ruby = |under| inline.rubies.beyond(metrics.baseline, middle, under);
                    let (top, bottom) = match mark {
                        Some(_) => (top - ruby(false), bottom + ruby(true)),
                        None => (top, bottom),
                    };
                    (top, bottom, mark.map(|mark| &mark.room))
                }
                PositionedLayoutItem::InlineBox(ibox) if InlineEdge::of(ibox.id).is_none() => {
                    let room = emphasis.boxes.get(&ibox.id);
                    (ibox.y, ibox.y + ibox.height, room)
                }
                PositionedLayoutItem::InlineBox(_) => continue,
            };
            let [for_over, for_under] = Room::sides(room);
            has_marks[0] |= for_over.is_some();
            has_marks[1] |= for_under.is_some();
            over = over.max(metrics.block_min_coord - top + for_over.unwrap_or(0.0));
            under = under.max(bottom - metrics.block_max_coord + for_under.unwrap_or(0.0));
        }
        // (the lines that are turned over later are still in order, each with its other side first)
        if turns_over {
            std::mem::swap(&mut over, &mut under);
            has_marks.swap(0, 1);
        }
        // (text without marks may be higher than its line)
        let reach = |far: f32, has_marks: bool| match has_marks {
            true => far,
            false if far.is_finite() => far.min(0.0),
            false => 0.0,
        };
        down += (before + reach(over, has_marks[0])).max(0.0);
        moved.push(Point {
            x: 0.0,
            y: down / scale,
        });
        before = reach(under, has_marks[1]);
        beyond.push((before - free[1]).max(0.0));
    }
    let height = down + beyond.last().copied().unwrap_or(0.0);
    moved.resize(
        inline.layout.len(),
        Point {
            x: 0.0,
            y: height / scale,
        },
    );
    (height > 0.0).then_some(Moved {
        lines: moved,
        beyond,
        height,
    })
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, QualName, ns, test_html};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_and_cjk_font_ctx()),
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let html = format!(
            "<style>body {{ margin: 0; font: 40px/40px monospace }} em {{ font-style: normal; \
             text-emphasis: dot }}</style>{html}"
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// How far the lines of `#p` are apart, how much further the first is down than without marks, and
    /// how much higher `#p` is
    fn lines(css: &str, content: &str) -> (Vec<f32>, f32, f32) {
        let measured = |on: &str| {
            let doc = load(&format!("<div id=p style='{css}; {on}'>{content}</div>"));
            let node = &doc.nodes[doc.get_element_by_id("p").unwrap()];
            let inline = (node.element_data().unwrap().inline_layout_data.as_ref()).unwrap();
            let lines = inline.layout.lines().map(|line| line.metrics().baseline);
            (lines.collect::<Vec<_>>(), node.final_layout().size.height)
        };
        let (with, height) = measured("");
        let (without, plain) = measured("text-emphasis: none !important");
        let apart = with.windows(2).map(|two| two[1] - two[0]).collect();
        (apart, with[0] - without[0], height - plain)
    }

    #[test]
    fn lines_make_room_for_the_marks_between_them() {
        let over = "text-emphasis: dot";
        let under = "text-emphasis: dot; text-emphasis-position: under";
        let text = "aa<br>bb<br>cc";
        for (css, content, apart) in [
            // half the size of the text is needed next to its em box, which is 3px lower than a line of
            // 40px here. As in Chrome that much of the line before is not kept free
            (over.to_owned(), text, [57.0, 57.0]),
            (under.to_owned(), text, [60.0, 60.0]),
            (format!("{over}; line-height: 50px"), text, [60.0, 60.0]),
            (format!("{over}; line-height: 60px"), text, [60.0, 60.0]),
            (format!("{over}; line-height: 80px"), text, [80.0, 80.0]),
            // of the marks that are there
            (String::new(), "aa<br><em>bb</em><br>cc", [57.0, 40.0]),
            (
                String::new(),
                "aa<br><em style='text-emphasis-position: under'>bb</em><br>cc",
                [40.0, 60.0],
            ),
            (
                String::new(),
                "<em style='text-emphasis-position: under'>aa</em><br><em>bb</em><br>cc",
                [80.0, 40.0],
            ),
            (String::new(), "aa<br>b<em></em>b<br>cc", [40.0, 40.0]),
        ] {
            let found = lines(&css, content).0;
            assert_eq!(found, apart, "{css} {content}");
        }
    }

    #[test]
    fn the_first_line_uses_the_room_over_the_box() {
        let over = "text-emphasis: dot; line-height: 80px";
        assert_eq!(lines(over, "a"), (vec![], 0.0, 0.0));
        let over = "text-emphasis: dot";
        let (_, down, higher) = lines(over, "a");
        assert!(
            (15.0..=25.0).contains(&down) && down == higher,
            "{down} {higher}"
        );
        for room in [
            "margin-top: 25px",
            "padding-top: 25px",
            "padding-top: 25px; border-top: 1px solid",
            "margin-top: 12px; padding-top: 13px",
        ] {
            assert_eq!(lines(&format!("{over}; {room}"), "a").1, 0.0, "{room}");
        }
        for none in [
            "margin-top: 25px; border-top: 1px solid",
            "margin-top: 25px; overflow: auto",
            "margin-top: 25px; display: inline-block",
        ] {
            assert_eq!(lines(&format!("{over}; {none}"), "a").1, down, "{none}");
        }
        let under = "text-emphasis: dot; text-emphasis-position: under";
        let (_, down, higher) = lines(under, "a");
        assert!(down == 0.0 && (15.0..=25.0).contains(&higher), "{higher}");
        // (as in Chrome 159, marks are over the padding below as well)
        let (_, _, over_padding) = lines(&format!("{under}; padding-bottom: 25px"), "a");
        assert_eq!(over_padding, 0.0);
        let (_, _, partly) = lines(&format!("{under}; padding-bottom: 10px"), "a");
        assert_eq!(partly, higher - 10.0);
    }

    #[test]
    fn marks_are_next_to_the_highest_of_the_fonts_of_the_text() {
        let from = |lang: &str, content: &str| -> Vec<String> {
            let doc = load(&format!("<div id=p {lang}>{content}</div>"));
            let node = &doc.nodes[doc.get_element_by_id("p").unwrap()];
            let inline = (node.element_data().unwrap().inline_layout_data.as_ref()).unwrap();
            let stretches = inline.emphasis.stretches.iter();
            let places = stretches.map(|of| {
                let x = (of.x[0] + of.x[1]) / 2.0;
                let (from, under) = (inline.emphasis.place(of.brush, of.baseline, x)).unwrap();
                format!("{from} {}", if under { "under" } else { "over" })
            });
            places.collect()
        };
        let under = "text-emphasis-position: under";
        assert_eq!(
            from("", "<em>a</em>b<em>\u{56fd}</em>"),
            ["-36 over", "-39 over"]
        );
        assert_eq!(from("", "<em>a\u{56fd}a</em>"), ["-39 over"]);
        let both = format!("<em style='{under}'>a</em>b<em style='{under}'>\u{56fd}</em>");
        assert_eq!(from("", &both), ["24 under", "21 under"]);
        let one = format!("<em style='{under}'>a\u{56fd}</em>");
        assert_eq!(from("", &one), ["24 under"]);
        // where nothing is said it depends on the language
        let auto = "<em style='text-emphasis-position: auto'>a</em>";
        assert_eq!(from("lang=ZH-tw", auto), ["24 under"]);
        assert_eq!(from("lang=ja", auto), ["-36 over"]);
        assert_eq!(from("", auto), ["-36 over"]);
    }

    #[test]
    fn marks_that_come_and_go_move_the_lines() {
        let mut doc = load("<div id=p>aa<br><em id=e>bb</em></div>");
        let node = doc.get_element_by_id("p").unwrap();
        let height = |doc: &BaseDocument| doc.nodes[node].final_layout().size.height;
        assert_eq!(height(&doc), 97.0);
        let em = doc.get_element_by_id("e").unwrap();
        for (style, expected) in [("text-emphasis: none", 80.0), ("", 97.0)] {
            let name = QualName::new(None, ns!(), "style".into());
            doc.mutate().set_attribute(em, name, style);
            doc.resolve(0.0);
            assert_eq!(height(&doc), expected, "{style}");
        }
    }

    #[test]
    fn white_space_and_most_punctuation_have_no_mark() {
        for text in ["a", "中", "1", "%", "&", "＠", "e\u{301}", "👍🏽", "+", "§"] {
            assert!(super::takes_mark(text), "{text}");
        }
        for text in [
            "", " ", "\u{3000}", "\n", ",", "。", "（", "-", "\u{ad}", "\u{2066}",
        ] {
            assert!(!super::takes_mark(text), "{text:?}");
        }
    }
}
