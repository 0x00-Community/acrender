//! acrender: the tabs of preformatted text reach to the next tab stop (css-text-3 §4.2, `tab-size`).
//!
//! Parley gives a tab the width of a character. How far one reaches depends on what is before it in
//! its line, which is only known once the text is shaped and its lines are broken: a tab is given
//! `letter-spacing` that makes up the rest, and the text is shaped again where that changed
//! ([`LayoutPassState::settle_tabs`]). It is shaped as a space, as fonts have no glyph for a tab.
//! What each was given is kept with the text ([`Tab`]), so that text whose lines stay as they are
//! is not shaped a second time.
use acss::values::ui::TabSizeOf;
use parley::{Alignment, AlignmentOptions, IndentOptions, StyleProperty, TreeBuilder};

use crate::acss_to_parley;
use crate::layout::LayoutPassState;
use crate::node::{TextBrush, TextLayout};
use crate::traits::node_id::NodeId;

/// Shaping the text again moves what comes after a tab, and with it (where lines wrap) where the
/// lines after it start: this often at most
const ROUNDS: usize = 4;

/// A tab that `white-space` keeps
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tab {
    /// The byte of the text it is at
    at: usize,
    /// The element whose style it has
    source: NodeId,
    /// The letter spacing it was shaped with, in px, when it is not that of the style
    spacing: Option<f32>,
}

/// The tabs of an inline root while its text is built
pub(super) struct Tabs {
    /// Those the text had before, for the letter spacing they were given
    before: Vec<Tab>,
    now: Vec<Tab>,
}

impl Tabs {
    pub(super) fn new(before: Vec<Tab>) -> Self {
        Self {
            before,
            now: Vec::new(),
        }
    }

    /// Puts the tabs back into the text that was built
    pub(super) fn done(self, text: &mut String) -> Vec<Tab> {
        let mut rest = std::mem::take(text).into_bytes();
        for tab in &self.now {
            if let Some(space @ b' ') = rest.get_mut(tab.at) {
                *space = b'\t';
            }
        }
        *text = String::from_utf8(rest).unwrap_or_default();
        self.now
    }

    /// Adds `text` with the style of `source`, which keeps its tabs
    pub(super) fn push(
        &mut self,
        builder: &mut TreeBuilder<'_, TextBrush>,
        text: &str,
        source: NodeId,
    ) {
        let mut rest = text;
        while let Some(first) = rest.find('\t') {
            builder.push_text(&rest[..first]);
            rest = &rest[first..];
            let run = rest.len() - rest.trim_start_matches('\t').len();
            // (behind a collapsible space that waits for it)
            let start = super::build::len_with_space(builder);
            let mut done = 0;
            while done < run {
                let known = self.before.get(self.now.len()..).unwrap_or_default();
                let spacing = known.first().and_then(|tab| tab.spacing);
                let same = known.iter().take_while(|tab| tab.spacing == spacing);
                let count = same.count().clamp(1, run - done);
                if let Some(spacing) = spacing {
                    builder.push_style_modification_span(&[StyleProperty::LetterSpacing(spacing)]);
                }
                // (as many bytes: the text gets its tabs back once it is built)
                builder.push_text(&" ".repeat(count));
                if spacing.is_some() {
                    builder.pop_style_span();
                }
                self.now.extend((done..done + count).map(|nth| Tab {
                    at: start + nth,
                    source,
                    spacing,
                }));
                done += count;
            }
            rest = &rest[run..];
        }
        builder.push_text(rest);
    }
}

impl LayoutPassState<'_> {
    /// Gives the tabs of `text`, the inline root `node_id`, the widths they have in lines as wide as
    /// `width` (layout units, `None` for lines that do not wrap)
    pub(super) fn settle_tabs(
        &mut self,
        node_id: NodeId,
        text: &mut TextLayout,
        width: Option<f32>,
        (indent, indent_options): (f32, IndentOptions),
    ) {
        if text.tabs.is_empty() {
            return;
        }
        let scale = self.viewport.scale();
        let Some(space) = self.space_of(node_id) else {
            return;
        };
        self.disturbances += 1;
        for _ in 0..ROUNDS {
            text.layout.set_text_indent(indent, indent_options);
            // justified lines would stretch the text before a tab
            text.layout
                .set_alignment(Alignment::Start, AlignmentOptions::default());
            text.layout.break_all_lines(width);
            if !self.space_tabs(text, space, scale) {
                return;
            }
            let boxes: Vec<_> = text.layout.inline_boxes().cloned().collect();
            self.build_again(node_id, text);
            for (index, sized) in boxes.into_iter().enumerate() {
                text.layout.edit_inline_box(index, |item| {
                    item.width = sized.width;
                    item.height = sized.height;
                    item.baseline = sized.baseline;
                });
            }
        }
    }

    /// The least a tab reaches in the font of an inline root, half of a `0`, and the advance of a space
    /// with the spacing around it (px)
    fn space_of(&self, node_id: NodeId) -> Option<(f32, f32)> {
        let node = &self.nodes[node_id];
        let style = node.style().or_else(|| self.nodes[node.parent?].style())?;
        let advance = crate::font_metrics::space_advance(&self.font_ctx, style);
        let spacing = acss_to_parley::letter_spacing(style) + acss_to_parley::word_spacing(style);
        let zero = crate::font_metrics::zero_advance(&self.font_ctx, style) as f32;
        Some((zero * 0.5, advance + spacing))
    }

    /// Works out the letter spacing that lets each tab of `text` reach to its tab stop. Whether that
    /// of one is another than it was shaped with
    fn space_tabs(&self, text: &mut TextLayout, space: (f32, f32), scale: f32) -> bool {
        let TextLayout { layout, tabs, .. } = text;
        let boxes: Vec<(usize, f32)> = layout
            .inline_boxes()
            .map(|item| (item.index, item.width))
            .collect();
        let mut changed = false;
        let mut next = 0;
        let mut pieces: Vec<(usize, f32)> = Vec::new();
        for line in layout.lines() {
            let range = line.text_range();
            let first = next + tabs[next..].partition_point(|tab| tab.at < range.start);
            next = first + tabs[first..].partition_point(|tab| tab.at < range.end);
            if first == next {
                continue;
            }
            // what is in the line, in the order of the text
            let in_line =
                |boxes: &[(usize, f32)], at| boxes.partition_point(|(index, _)| *index < at);
            let boxes = &boxes[in_line(&boxes, range.start)..in_line(&boxes, range.end)];
            pieces.clear();
            pieces.extend_from_slice(boxes);
            pieces.extend(
                line.runs()
                    .flat_map(|run| run.clusters())
                    .filter_map(|cluster| {
                        let at = cluster.text_range().start;
                        let is_box = boxes.binary_search_by_key(&at, |(index, _)| *index).is_ok();
                        (!is_box).then(|| (at, cluster.advance()))
                    }),
            );
            pieces.sort_by_key(|(at, _)| *at);
            let mut tabs = tabs[first..next].iter_mut().peekable();
            let mut x = line.metrics().indent / scale;
            for (at, advance) in &pieces {
                let advance = advance / scale;
                let Some(tab) = tabs.next_if(|tab| tab.at == *at) else {
                    x += advance;
                    continue;
                };
                let Some(style) = self.nodes[tab.source].style() else {
                    x += advance;
                    continue;
                };
                let own = acss_to_parley::letter_spacing(style);
                let reach = tab_reach(style, x, space).unwrap_or(own);
                if (reach - advance).abs() * scale > 0.01 {
                    tab.spacing = Some(tab.spacing.unwrap_or(own) + reach - advance);
                    changed = true;
                }
                x += reach;
            }
        }
        changed
    }
}

/// How far a tab at `x` of its line reaches (px), as in Blink: to the next tab stop, or to the one
/// after it where that is less than `least` away. `None` without tab stops (`tab-size: 0`)
fn tab_reach(style: &acss::ComputedStyle, x: f32, (least, spaced): (f32, f32)) -> Option<f32> {
    let interval = match style.groups.tab_size() {
        TabSizeOf::Number(count) => count * spaced,
        TabSizeOf::Length(length) => acss_to_parley::used_lp(length, 0.0, style.effective_zoom()),
    };
    if !interval.is_finite() || interval <= 0.0 {
        return None;
    }
    let rest = interval - x.rem_euclid(interval);
    Some(match rest < least {
        true => rest + interval,
        false => rest,
    })
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    /// A page of `body` in Go Mono, whose characters are 12px wide
    fn page(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let style = "body { margin: 0 } p { position: absolute; margin: 0; font: 20px/20px sans-serif; white-space: pre }";
        let html = format!("<!DOCTYPE html><style>{style}</style>{body}");
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The size of `text` in a box styled `css` that is as wide as its text
    fn size(css: &str, text: &str) -> (f32, f32) {
        let doc = page(&format!("<p style='{css}'>{text}</p>"));
        size_in(&doc)
    }

    fn size_in(doc: &BaseDocument) -> (f32, f32) {
        let found = doc.query_selector("p").unwrap().unwrap();
        let size = doc.nodes[found].final_layout().size;
        (size.width.round(), size.height.round())
    }

    /// As in Chrome 159
    #[test]
    fn tabs_reach_to_the_next_stop() {
        let width = |css: &str, text: &str| size(css, text).0;
        assert_eq!(width("", "\ta"), 108.0);
        assert_eq!(width("", "abc\ta"), 108.0);
        assert_eq!(width("", "\t\ta"), 204.0);
        assert_eq!(width("", "abcdeabc\ta\tb"), 300.0);
        assert_eq!(width("", "a\n\ta\tb\n"), 204.0);
        assert_eq!(width("tab-size: 4", "abc\ta"), 60.0);
        assert_eq!(width("tab-size: 0", "abc\ta"), 48.0);
        assert_eq!(width("tab-size: 50px", "abc\ta"), 62.0);
        // less than half a space before a stop is no room for a tab
        assert_eq!(width("tab-size: 40px", "abc\ta"), 92.0);
        assert_eq!(width("tab-size: 43px", "abc\ta"), 55.0);
        assert_eq!(width("letter-spacing: 3px", "abc\ta"), 135.0);
        assert_eq!(width("word-spacing: 5px", "\ta"), 148.0);
        assert_eq!(width("text-indent: 20px", "\ta"), 108.0);
        // the size of the tab's own text, in spaces of the block
        assert_eq!(width("", "a<b style=tab-size:3>\t</b>b"), 48.0);
        assert_eq!(width("", "a<b style=font-size:40px>\t</b>b"), 108.0);
        let atom = "<b style=display:inline-block;width:21px></b>\ta";
        assert_eq!(width("", atom), 108.0);
        assert_eq!(width("", "<b style=padding-left:7px>a</b>\ta"), 108.0);
        assert_eq!(width("white-space: normal", "a\t\ta"), 36.0);
        assert_eq!(width("white-space: pre-line", "a\t\ta"), 36.0);
    }

    #[test]
    fn tabs_in_lines_that_wrap_start_from_their_line() {
        let css = "white-space: pre-wrap; width: 120px";
        assert_eq!(size(css, "abc\ta\tab"), (120.0, 40.0));
        let doc = page(&format!(
            "<p style='{css}'>aaaa aaaa ab\t<b style=display:inline-block;width:1px;height:1px></b></p>"
        ));
        let atom = doc.query_selector("b").unwrap().unwrap();
        assert_eq!(doc.nodes[atom].absolute_position(0.0, 0.0).x, 96.0);
    }

    #[test]
    fn a_tab_among_text_that_wraps_reaches_from_its_line() {
        let css = "white-space: normal; width: 60px";
        let tab = |text: &str| {
            let doc = page(&format!("<p style='{css}'>{text}</p>"));
            let found = doc.query_selector("b").unwrap().unwrap();
            let rects = doc.node_client_rects(found);
            let rects = rects.iter().map(|r| (r.x, r.y, r.width));
            rects.collect::<Vec<_>>()
        };
        assert_eq!(
            tab("a <b style='white-space: pre'>\t</b> a"),
            [(0.0, 18.0, 96.015625)]
        );
    }

    #[test]
    fn tabs_follow_changes_of_their_text_and_style() {
        let mut doc = page("<p>ab\ta</p>");
        assert_eq!(size_in(&doc).0, 108.0);
        let p = doc.query_selector("p").unwrap().unwrap();
        doc.set_style_property(p, "tab-size", "2");
        doc.resolve(0.0);
        assert_eq!(size_in(&doc).0, 60.0);
        doc.set_style_property(p, "tab-size", "8");
        doc.set_style_property(p, "font-size", "10px");
        doc.resolve(0.0);
        assert_eq!(size_in(&doc).0, 54.0);
        let text = doc.nodes[p].children[0];
        doc.mutate().set_node_text(text, "\tabcdefgh\ta");
        doc.resolve(0.0);
        assert_eq!(size_in(&doc).0, 150.0);
    }
}
