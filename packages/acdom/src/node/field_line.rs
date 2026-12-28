//! acrender: where the text of a text field of one line is, and where text would be in an element without any. The
//! editor lays that of a field out as wide as it is, so that it can be scrolled; the alignment and the indent of
//! the field place it in the field's content box.

use super::{Node, TextBrush};
use crate::{BaseDocument, NodeId, acss_to_parley};
use acss::ComputedStyle;
use acss::properties::keywords::Direction;
use parley::{Alignment, Layout};

impl Node {
    /// How far in from the left of its content box this text field has `text` (the field's own, or its
    /// placeholder) as long as it is not scrolled, in CSS px; 0 in a field of more lines
    pub fn text_field_start(&self, text: &Layout<TextBrush>) -> f64 {
        self.style()
            .map_or(0.0, |style| self.start_of_text(text, style))
    }

    /// Where this empty text field has its placeholder, laid out as `text`, from where its text would
    /// be, in CSS px: how far in, and in a field of one line how far down, so that they share the
    /// baseline
    pub fn placeholder_place(&self, text: &Layout<TextBrush>) -> (f64, f64) {
        let input = (self.element_data()).and_then(|element| element.text_input_data());
        let Some((input, style)) = input.zip(self.style()) else {
            return (0.0, 0.0);
        };
        let start = self.start_of_text(text, input.placeholder_style.as_ref().unwrap_or(style));
        let baseline = |text: &Layout<TextBrush>| {
            let line = text.get(0)?;
            Some(line.metrics().baseline / text.scale())
        };
        let own = (input.editor.try_layout().filter(|_| !input.is_multiline)).and_then(baseline);
        let down = own.zip(baseline(text)).map_or(0.0, |(own, of)| own - of);
        (start, f64::from(down))
    }

    /// The mark that a line of this text field, or of its placeholder, ends in where it has no more room
    /// (`text-overflow`), and how far that is from the start of the line, in CSS px. There is none while
    /// the field has the focus, as in Chrome
    pub fn text_field_mark(&self, placeholder: bool) -> Option<(&Layout<TextBrush>, f64)> {
        let input = self.element_data()?.text_input_data()?;
        let mark = input.marks[usize::from(placeholder)].as_ref()?;
        if self.is_focussed() {
            return None;
        }
        let (text, scrolled) = match placeholder {
            true => (input.placeholder.as_ref()?, 0.0),
            false if input.is_multiline => (&input.editor, 0.0),
            false => (&input.editor, input.scroll_offset),
        };
        let text = text.try_layout()?;
        let start = match placeholder {
            true => self.placeholder_place(text).0,
            false => self.text_field_start(text),
        };
        let (beside_button, room) = self.text_field_box();
        let end = f64::from(beside_button + room + scrolled) - start;
        Some((mark.try_layout()?, end))
    }

    fn start_of_text(&self, text: &Layout<TextBrush>, style: &ComputedStyle) -> f64 {
        if !self.is_one_line_field() {
            return 0.0;
        }
        let (beside_button, _) = self.text_field_box();
        let room = self.text_field_room().width;
        let free = (room - text.full_width() / text.scale()).max(0.0);
        let indent = if text.is_rtl() {
            0.0
        } else {
            self.text_indent()
        };
        f64::from(beside_button + indent + free * share_before(style, text.is_rtl()))
    }

    /// The size of the content box of this text field, less its button and the indent of its text, in
    /// CSS px
    pub(crate) fn text_field_room(&self) -> taffy::Size<f32> {
        let content = self.final_layout().content_box_size();
        let indent = if self.is_one_line_field() {
            self.text_indent()
        } else {
            0.0
        };
        taffy::Size {
            width: self.text_field_box().1 - indent,
            height: content.height,
        }
    }

    /// How far in the first line of the text in this box starts, in CSS px
    fn text_indent(&self) -> f32 {
        let Some(style) = self.style() else {
            return 0.0;
        };
        let zoom = style.effective_zoom();
        let content = self.final_layout().content_box_size().width.max(0.0);
        style.groups.text_indent().length.resolve(content / zoom) * zoom
    }

    fn is_one_line_field(&self) -> bool {
        let element = self.element_data();
        let input = element.and_then(|element| element.text_input_data());
        input.is_some_and(|input| !input.is_multiline)
    }
}

impl BaseDocument {
    /// Where the first line of the text in `node`, which has none, would start: how far in from the left of its
    /// content box, and from where to where down it the font reaches, in CSS px
    pub fn start_of_text_in(&self, node: NodeId) -> Option<(f64, (f64, f64))> {
        let node = self.get_node(node)?;
        let style = node.style()?;
        let mut fonts = (self.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
        let line = crate::font_metrics::text_line(&mut fonts, style, self.viewport.scale());
        let rtl = *style.groups.direction() == Direction::Rtl;
        let indent = node.text_indent();
        let width = node.final_layout().content_box_size().width;
        let free = (width - indent).max(0.0) * share_before(style, rtl);
        let start = if rtl { free } else { indent + free };
        let (top, bottom) = (line.baseline - line.ascent, line.baseline + line.descent);
        Some((start.into(), (top.into(), bottom.into())))
    }
}

impl Node {
    /// Where a line with nothing on it is as aligned in this block, from the left of its content box (CSS px)
    pub(super) fn start_of_empty_line(&self, rtl: bool) -> f32 {
        let share = self.style().map_or(0.0, |style| share_before(style, rtl));
        share * self.unrounded_layout().content_box_size().width.max(0.0)
    }
}

/// How much of the free room of a line of text styled `style` is on its left
fn share_before(style: &ComputedStyle, rtl: bool) -> f32 {
    let own = acss_to_parley::text_align(style);
    let at_right = match acss_to_parley::text_align_last(style).unwrap_or(own) {
        Alignment::Start | Alignment::Justify => rtl,
        Alignment::End => !rtl,
        Alignment::Left => false,
        Alignment::Right => true,
        Alignment::Center => return 0.5,
    };
    if at_right { 1.0 } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    /// Chrome 159: a field ends its text in what its `text-overflow` says, but while it has the focus;
    /// so it does its placeholder's, unless that says something else
    #[test]
    fn a_field_marks_where_its_text_is_cut() {
        let html = "<style>input { width: 100px; padding: 0; border: 0; text-overflow: ellipsis }\
            .clip::placeholder { text-overflow: clip }</style>\
            <input id=a value='a long text that is cut'><input id=b placeholder='a long text that is cut'>\
            <input id=c class=clip placeholder=x><input id=d value=x style='text-overflow: clip'>\
            <textarea id=e style='text-overflow: \"cut\"'></textarea>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        let mark = |doc: &BaseDocument, id: &str, placeholder: bool| {
            let node = doc.get_node(doc.get_element_by_id(id).unwrap()).unwrap();
            let mark = node.text_field_mark(placeholder);
            mark.map(|(mark, end)| (mark.lines().count(), end))
        };
        assert_eq!(mark(&doc, "a", false), Some((1, 100.0)));
        assert_eq!(mark(&doc, "a", true), None);
        assert_eq!(mark(&doc, "b", true), Some((1, 100.0)));
        assert_eq!(mark(&doc, "c", true), None);
        assert_eq!(mark(&doc, "d", false), None);
        assert!(mark(&doc, "e", false).is_some());
        let a = doc.get_element_by_id("a").unwrap();
        doc.set_focus_to(a);
        doc.resolve(0.0);
        assert_eq!(mark(&doc, "a", false), None);
        doc.clear_focus();
        doc.resolve(0.0);
        assert!(mark(&doc, "a", false).is_some());
    }
}
