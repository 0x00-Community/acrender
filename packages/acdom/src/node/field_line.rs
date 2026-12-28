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
