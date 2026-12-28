//! acrender: ideographs have an eighth of an em between them and the letters and digits of other scripts
//! (css-text-4 §8.5, `text-autospace`).
//!
//! It is letter spacing of the character before the boundary, whose box it is in, as in Chrome. Where the
//! boundaries are is only known once all of the text is there: it is built again with the room then (see
//! `spacing`, which also takes it away where a line ends).
use std::ops::Range;

use acss::properties::keywords::{TextOrientation, WritingMode};
use acss::values::TextAutospace;
use acss::values::misc::ComputedTextCombineUpright;
use icu_properties::props::{EastAsianWidth, GeneralCategory};
use icu_properties::{CodePointMapData, CodePointMapDataBorrowed};
use parley::{Cluster, Layout};

use crate::acss_to_parley;
use crate::node::TextBrush;

const CATEGORY: CodePointMapDataBorrowed<'static, GeneralCategory> =
    CodePointMapData::<GeneralCategory>::new();
const WIDTH: CodePointMapDataBorrowed<'static, EastAsianWidth> =
    CodePointMapData::<EastAsianWidth>::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Ideograph,
    Letter,
    Digit,
    /// Goes with the character before
    Mark,
    Other,
}

impl Kind {
    /// What `c` is; the same ones as in Chrome: kana, Hangul and Yi are ideographs too, fullwidth and
    /// halfwidth forms are nothing
    fn of(c: char) -> Self {
        use GeneralCategory as G;
        if c.is_ascii() {
            return match c {
                'a'..='z' | 'A'..='Z' => Self::Letter,
                '0'..='9' => Self::Digit,
                _ => Self::Other,
            };
        }
        let width = WIDTH.get(c);
        let is_form = matches!(width, EastAsianWidth::Fullwidth | EastAsianWidth::Halfwidth);
        match CATEGORY.get(c) {
            G::NonspacingMark | G::SpacingMark | G::EnclosingMark => Self::Mark,
            _ if is_form => Self::Other,
            G::UppercaseLetter
            | G::LowercaseLetter
            | G::TitlecaseLetter
            | G::ModifierLetter
            | G::OtherLetter => match width == EastAsianWidth::Wide {
                true => Self::Ideograph,
                false => Self::Letter,
            },
            G::LetterNumber if width == EastAsianWidth::Wide => Self::Ideograph,
            G::DecimalNumber => Self::Digit,
            _ if matches!(c, '\u{309B}' | '\u{309C}') => Self::Ideograph,
            _ => Self::Other,
        }
    }
}

/// What an element has between ideographs and other characters
#[derive(Clone, Copy, Debug)]
pub(super) struct Around {
    letters: bool,
    digits: bool,
    /// CSS pixels
    room: f32,
}

impl Around {
    /// `None` when that is nothing
    pub(super) fn of(style: &acss::ComputedStyle) -> Option<Self> {
        let (letters, digits) = match style.groups.text_autospace() {
            TextAutospace::Normal | TextAutospace::Auto => (true, true),
            TextAutospace::NoAutospace => (false, false),
            TextAutospace::Spaces { alpha, numeric, .. } => (*alpha, *numeric),
        };
        // (letters that stand upright in a vertical line are like ideographs there)
        let is_vertical = matches!(
            style.groups.writing_mode(),
            WritingMode::VerticalRl | WritingMode::VerticalLr
        );
        let stand = *style.groups.text_orientation() == TextOrientation::Upright
            || !matches!(
                style.groups.text_combine_upright(),
                ComputedTextCombineUpright::None
            );
        if is_vertical && stand {
            return None;
        }
        (letters || digits).then(|| Self {
            letters,
            digits,
            room: acss_to_parley::font_size(style) / 8.0,
        })
    }

    fn has(self, kind: Kind) -> bool {
        match kind {
            Kind::Letter => self.letters,
            Kind::Digit => self.digits,
            _ => false,
        }
    }
}

/// The room between two characters
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Gap {
    /// The bytes of the character it is behind, with those it is one glyph with
    pub range: Range<usize>,
    /// CSS pixels
    pub room: f32,
}

/// The gaps in `text`, of which `sources` are the parts of elements that have some, in order. Over what is at
/// a byte that `is_passed`, two characters are beside each other
pub(super) fn find(
    text: &str,
    sources: &[(Range<usize>, Around)],
    layout: &Layout<TextBrush>,
    is_passed: impl Fn(usize) -> bool,
) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let mut last: Option<(Range<usize>, Kind, Around)> = None;
    // (up to where all is beside the last one)
    let mut reached = 0;
    for (source, around) in sources {
        let between = text.get(reached..source.start).unwrap_or_default();
        if !(between.char_indices()).all(|(at, _)| is_passed(reached + at)) {
            last = None;
        }
        reached = source.end;
        let Some(part) = text.get(source.clone()) else {
            continue;
        };
        for (at, c) in part.char_indices() {
            let at = source.start + at;
            let end = at + c.len_utf8();
            let kind = Kind::of(c);
            if kind == Kind::Mark {
                if let Some((range, ..)) = &mut last {
                    range.end = end;
                }
                continue;
            }
            if is_passed(at) {
                continue;
            }
            if let Some((before, was, own)) = &last {
                let has = |kind| own.has(kind) && around.has(kind);
                let is_boundary = match (*was, kind) {
                    (Kind::Ideograph, other) | (other, Kind::Ideograph) => has(other),
                    _ => false,
                };
                if is_boundary {
                    gaps.push(Gap {
                        range: glyph_start(layout, before.start)..before.end,
                        room: own.room,
                    });
                }
            }
            last = (kind != Kind::Other).then_some((at..end, kind, *around));
        }
    }
    gaps
}

/// Where the ligature starts that the character at the byte `at` is in
fn glyph_start(layout: &Layout<TextBrush>, at: usize) -> usize {
    let mut cluster = Cluster::from_byte_index(layout, at);
    while let Some(now) = cluster
        .as_ref()
        .filter(|now| now.is_ligature_continuation())
    {
        cluster = now.previous_logical();
    }
    cluster.map_or(at, |cluster| cluster.text_range().start.min(at))
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, BoundingRect, DocumentConfig, test_html};

    /// `#t` is of 20px ideographs
    fn page(css: &str, content: &str) -> BaseDocument {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/20px sans-serif; text-autospace: normal }}
            #t {{ {css} }} .p {{ padding: 0 1px }} .s {{ font-size: 40px }}
            .n {{ text-autospace: no-autospace }} .b {{ display: inline-block }}</style>
            <div id=t>{content}</div>"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::punctuation_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The lines of `#t`, with a `+` for each eighth of 20px that a character is wider than in a page
    /// without
    fn lines(css: &str, content: &str) -> Vec<String> {
        let plain = page("text-align: left; white-space: nowrap", "国a");
        let widths = advances(&plain).concat();
        let width_of = |c: char| widths.iter().find(|(own, _)| own.starts_with(c));
        let size = |width: f32| if width > 30.0 { 2.0 } else { 1.0 };
        let mut lines = Vec::new();
        for line in advances(&page(css, content)) {
            let mut shown = String::new();
            for (own, advance) in line {
                shown.push_str(&own);
                if let Some((_, width)) = own.chars().next().and_then(width_of) {
                    let width = if own == "国" {
                        20.0 * size(advance)
                    } else {
                        *width
                    };
                    let more = ((advance - width) / 2.5).round() as usize;
                    shown.push_str(&"+".repeat(more));
                }
            }
            lines.push(shown);
        }
        lines
    }

    fn advances(doc: &BaseDocument) -> Vec<Vec<(String, f32)>> {
        let node = &doc.nodes[doc.get_element_by_id("t").unwrap()];
        let text = node.element_data().unwrap().inline_layout_data.as_ref();
        let text = text.unwrap();
        (text.layout.lines())
            .map(|line| {
                (line.runs())
                    .flat_map(|run| run.clusters().collect::<Vec<_>>())
                    .map(|it| (text.text[it.text_range()].to_string(), it.advance()))
                    .collect()
            })
            .collect()
    }

    fn rects(doc: &BaseDocument) -> Vec<BoundingRect> {
        doc.node_client_rects(doc.get_element_by_id("s").unwrap())
    }

    #[test]
    fn ideographs_have_room_beside_letters() {
        for (content, expected) in [
            ("国a国", "国+a+国"),
            ("国aa国国", "国+aa+国国"),
            ("国 a", "国 a"),
            ("国。a", "国。a"),
            ("国<b>a</b>国", "国+a+国"),
            ("国<b class=p>a</b>国", "国+\u{FFFC}a+\u{FFFC}国"),
            ("国<bdi>a</bdi>国", "国\u{2066}a\u{2069}国"),
            ("国<b class=n>a</b>国", "国a国"),
            ("国<b class=s>国</b>a", "国国++a"),
            ("<code>国a</code>国a", "国a国+a"),
        ] {
            assert_eq!(lines("", content), [expected], "{content}");
        }
        for (value, expected) in [
            ("no-autospace", "国a国"),
            ("ideograph-numeric", "国a国"),
            ("ideograph-alpha", "国+a+国"),
        ] {
            assert_eq!(
                lines(&format!("text-autospace: {value}"), "国a国"),
                [expected]
            );
        }
    }

    #[test]
    fn a_page_has_none_by_itself() {
        let html = "<style>body { font: 20px sans-serif }</style><div id=t>国a国</div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::punctuation_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        assert_eq!(advances(&doc).concat()[0], ("国".to_string(), 20.0));
        let id = doc.get_element_by_id("t").unwrap();
        doc.mutate()
            .set_style_property(id, "text-autospace", "normal");
        doc.resolve(0.0);
        assert_eq!(advances(&doc).concat()[0], ("国".to_string(), 22.5));
    }

    #[test]
    fn a_line_has_no_room_at_its_end() {
        assert_eq!(lines("width: 60px", "国国国a"), ["国国国", "a"]);
        assert_eq!(lines("width: 59px", "国国国a"), ["国国", "国+a"]);
        assert_eq!(lines("width: 60px", "国国国<b>a</b>"), ["国国国", "a"]);
        assert_eq!(lines("", "国<br>a"), ["国\n", "a"]);
        let doc = page(
            "width: 60px; text-align: right",
            "<span id=s>国国国</span>a",
        );
        let rects = rects(&doc);
        assert_eq!((rects[0].x.round(), rects[0].width), (0.0, 60.0));
    }

    #[test]
    fn the_widths_of_a_box_have_the_room_in_them() {
        let doc = page("", "<span class=b id=s>国a国</span>");
        let plain = page(
            "text-autospace: no-autospace",
            "<span class=b id=s>国a国</span>",
        );
        assert_eq!(rects(&doc)[0].width - rects(&plain)[0].width, 5.0);
    }
}
