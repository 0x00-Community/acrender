//! acrender: where the text of a text field of one line is, and where text would be in an element without any. The
//! editor lays that of a field out as wide as it is, so that it can be scrolled; the alignment and the indent of
//! the field place it in the field's content box.

use super::line_space::{LineSpace, line_shift, page_shift};
use super::{CutLine, Node, TextBrush, TextInputData};
use crate::scrolling::ScrollRange;
use crate::{BaseDocument, NodeId, Point, acss_to_parley};
use acss::ComputedStyle;
use acss::properties::keywords::Direction;
use kurbo::Rect;
use parley::{Alignment, Layout};

/// What of a text field is to be seen
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InField {
    /// The caret: in the middle if nothing of it is seen
    Caret,
    /// All that is selected, or else the caret: in the middle if nothing of it is seen
    Selection,
    /// The caret as the pointer moves it, by as little as it takes
    MovingCaret,
}

/// So much of something seen along the lines is as good as all of it, in CSS px
const ENOUGH_ALONG_LINES: f64 = 32.0;

/// The place of a window of `room`, which is `at`, that shows `from..to`: as it is if that is seen, or
/// `enough` of it, or if it fills the window; at the nearest edge of what is seen in part; around the
/// middle of what is not seen
fn at_that_shows(at: f64, (from, to): (f64, f64), room: f64, enough: f64) -> f64 {
    let seen = to.min(at + room) - from.max(at);
    if seen >= to - from || seen >= enough || seen >= room {
        at
    } else if seen <= 0.0 {
        (from + to - room) / 2.0
    } else if (to > at + room) == (to - from < room) {
        to - room
    } else {
        from
    }
}

impl Node {
    /// How long the lines of text in this box may be, in CSS px
    pub(crate) fn length_of_lines(&self) -> f32 {
        let content = self.final_layout().content_box_size();
        self.writing_mode().logical_size(content).width
    }

    /// Where the lines of a control are that take all of its content box
    pub fn field_box_space(&self) -> LineSpace {
        let frame = self.writing_mode();
        let content = frame.logical_size(self.final_layout().content_box_size());
        LineSpace::new(frame, content, (0.0, content.height))
    }

    /// The border box of this control as its lines go
    pub fn border_box_space(&self) -> LineSpace {
        let frame = self.writing_mode();
        let size = frame.logical_size(self.final_layout().size);
        LineSpace::new(frame, size, (0.0, size.height))
    }

    /// Where the lines of this text field are in its content box, as long as it is not scrolled: in the middle in
    /// a field of one line
    pub fn field_space(&self) -> LineSpace {
        let frame = self.writing_mode();
        let content = frame.logical_size(self.final_layout().content_box_size());
        let input = (self.element_data()).and_then(|element| element.text_input_data());
        let text = input.and_then(|input| input.editor.try_layout());
        let height = text.map_or(0.0, |text| text.height() / text.scale());
        let over = match self.is_one_line_field() {
            true => (content.height - height) / 2.0,
            false => 0.0,
        };
        LineSpace::new(frame, content, (over, height))
    }

    /// How far (CSS px of the page) the text of this field is from there with the field scrolled, when it starts
    /// `start` from where the lines do
    pub fn field_shift(&self, start: f64) -> kurbo::Vec2 {
        let start = page_shift(self.writing_mode(), taffy::Point { x: start, y: 0.0 });
        let input = (self.element_data()).and_then(|element| element.text_input_data());
        let scrolled = input.map_or(Point::ZERO, |input| input.scroll_offset);
        kurbo::Vec2::new(start.x, start.y) - kurbo::Vec2::new(scrolled.x, scrolled.y)
    }

    /// How far under where `text`, that of this field, has the line at `y` the space of the lines has it (device
    /// px): in `vertical-lr` that has the last one first
    pub fn field_line_shift(&self, text: &Layout<TextBrush>, y: f32) -> f32 {
        if !LineSpace::is_upside_down(self.writing_mode()) {
            return 0.0;
        }
        let edges = |line: &parley::Line<'_, TextBrush>| {
            let metrics = line.metrics();
            (metrics.block_min_coord, metrics.block_max_coord)
        };
        let of_line = text.lines().find(|line| y < edges(line).1);
        of_line.or_else(|| text.lines().last()).map_or(0.0, |line| {
            let (top, bottom) = edges(&line);
            text.height() - bottom - top
        })
    }

    /// How far in from where the lines of its content box start this text field has `text` (the field's own, or its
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
    /// (`text-overflow`), and the lines that do. There is none while the field has the focus or is scrolled, as
    /// in Chrome
    pub fn text_field_mark(&self, placeholder: bool) -> Option<(&Layout<TextBrush>, Vec<CutLine>)> {
        let input = self.element_data()?.text_input_data()?;
        let mark = input.marks[usize::from(placeholder)].as_ref()?;
        if self.is_focussed() || input.scroll_offset != Point::ZERO {
            return None;
        }
        let text = match placeholder {
            true => input.placeholder.as_ref()?,
            false => &input.editor,
        };
        let text = text.try_layout()?;
        let start = match placeholder {
            true => self.placeholder_place(text).0,
            false => self.text_field_start(text),
        };
        let (beside_button, room) = self.text_field_box();
        let from = f64::from(beside_button) - start;
        let room = (from as f32, from as f32 + room);
        let room = (room.0 * text.scale(), room.1 * text.scale());
        let mark = mark.try_layout()?;
        // (the room is in whole device px, which the text need not be)
        Some((mark, CutLine::of(text, mark, room, 0.5)))
    }

    /// The offsets that this text field can be scrolled to: over as much of its text, or in one of more
    /// lines of the placeholder it shows, as it has no room for; none for any other element
    pub(crate) fn text_field_range(&self) -> Option<ScrollRange> {
        let input = self.element_data()?.text_input_data()?;
        let empty = input.is_multiline && input.editor.raw_text().is_empty();
        let text = match input.placeholder.as_ref().filter(|_| empty) {
            Some(placeholder) => placeholder.try_layout(),
            None => input.editor.try_layout(),
        };
        let Some(text) = text else {
            return Some(ScrollRange::NONE);
        };
        let room = self.text_field_room();
        // (white space that hangs at the end of a line is no reason to scroll. A line that goes over
        // its end shows in the padding there, as in Chrome, which has the offsets be whole px)
        let (width, height, beside) = match input.is_multiline {
            true => {
                let padding = self
                    .field_box_space()
                    .sides_of_lines(self.final_layout().padding);
                let beside = if text.is_rtl() {
                    padding.left
                } else {
                    padding.right
                };
                (text.width(), text.height() / text.scale(), beside)
            }
            false => (text.full_width(), 0.0, 0.0),
        };
        let beyond = |extent: f32| f64::from(extent.max(0.0).round());
        let along = beyond(width / text.scale() - room.width - beside);
        let along = match text.is_rtl() {
            true => (-along, 0.0),
            false => (0.0, along),
        };
        Some(self.range_of_lines(along, beyond(height - room.height)))
    }

    /// The offsets of the page for this field to be scrolled by from `along.0` to `along.1` along its lines, and
    /// over as many as are `across` high
    fn range_of_lines(&self, along: (f64, f64), across: f64) -> ScrollRange {
        let one = self.offset_of_lines((along.0, 0.0));
        let other = self.offset_of_lines((along.1, across));
        ScrollRange {
            min: Point {
                x: one.x.min(other.x),
                y: one.y.min(other.y),
            },
            max: Point {
                x: one.x.max(other.x),
                y: one.y.max(other.y),
            },
        }
    }

    /// The offset of the page that has this field scrolled that far along its lines and over them
    fn offset_of_lines(&self, (along, over): (f64, f64)) -> Point<f64> {
        let frame = self.writing_mode();
        let over = match LineSpace::is_upside_down(frame) {
            true => -over,
            false => over,
        };
        let moved = page_shift(frame, taffy::Point { x: along, y: over });
        Point {
            x: moved.x,
            y: moved.y,
        }
    }

    /// How far along its lines and over them this field is scrolled with the offset `at` of the page
    fn lines_scrolled(&self, at: Point<f64>) -> (f64, f64) {
        let frame = self.writing_mode();
        let moved = line_shift(frame, taffy::Point { x: at.x, y: at.y });
        let over = match LineSpace::is_upside_down(frame) {
            true => -moved.y,
            false => moved.y,
        };
        (moved.x, over)
    }

    /// Where this text field is to be scrolled to for `what` to be seen
    pub(crate) fn offset_that_shows(&self, what: InField) -> Option<Point<f64>> {
        let (input, text, caret) = self.field_caret()?;
        let sought = match what {
            InField::Selection => self.field_selection().unwrap_or(caret),
            InField::Caret | InField::MovingCaret => caret,
        };
        let room = self.text_field_room();
        if room.width <= 0.0 || room.height <= 0.0 {
            return None;
        }
        let shift = match (input.is_multiline, self.style()) {
            (false, Some(style)) => f64::from(self.room_before(text, style)),
            _ => 0.0,
        };
        let reveal = |at: f64, span: (f64, f64), room: f32, enough: f64| match what {
            InField::MovingCaret => at.max(span.1 - f64::from(room)).min(span.0),
            _ => at_that_shows(at, span, f64::from(room), enough),
        };
        let (along, over) = self.lines_scrolled(input.scroll_offset);
        let across = (sought.x0 + shift, sought.x1 + shift);
        let to = self.offset_of_lines((
            reveal(along, across, room.width, ENOUGH_ALONG_LINES),
            match input.is_multiline {
                true => reveal(over, (sought.y0, sought.y1), room.height, f64::INFINITY),
                false => 0.0,
            },
        ));
        Some(self.text_field_range()?.clamp(to))
    }

    /// The box around what is selected in this text field, in its text, in CSS px
    fn field_selection(&self) -> Option<Rect> {
        let input = self.element_data()?.text_input_data()?;
        let text = input.editor.try_layout()?;
        let scale = f64::from(text.scale());
        let boxes = input.editor.raw_selection().geometry(text);
        boxes
            .iter()
            .map(|(b, _)| Rect::new(b.x0 / scale, b.y0 / scale, b.x1 / scale, b.y1 / scale))
            .reduce(|all, one| all.union(one))
    }

    /// The caret of this text field, in its text, in CSS px
    fn field_caret(&self) -> Option<(&TextInputData, &Layout<TextBrush>, Rect)> {
        let input = self.element_data()?.text_input_data()?;
        let text = input.editor.try_layout()?;
        let caret = input.caret_bar()?;
        let scale = f64::from(text.scale());
        let caret = Rect::new(
            caret.x0 / scale,
            caret.y0 / scale,
            caret.x1 / scale,
            caret.y1 / scale,
        );
        Some((input, text, caret))
    }

    fn start_of_text(&self, text: &Layout<TextBrush>, style: &ComputedStyle) -> f64 {
        if !self.is_one_line_field() {
            return 0.0;
        }
        let (beside_button, _) = self.text_field_box();
        let indent = if text.is_rtl() {
            0.0
        } else {
            self.text_indent()
        };
        f64::from(beside_button + indent + self.room_before(text, style))
    }

    /// How much of the room of this text field of one line is on the left of `text`, styled `style`: a
    /// text too long for it has its start in the field, so one from right to left goes over the left side
    fn room_before(&self, text: &Layout<TextBrush>, style: &ComputedStyle) -> f32 {
        let free = self.text_field_room().width - text.full_width() / text.scale();
        match (free < 0.0, text.is_rtl()) {
            (true, true) => free,
            (true, false) => 0.0,
            _ => free * share_before(style, text.is_rtl()),
        }
    }

    /// The size of the content box of this text field, along its lines and across them, less its button and
    /// the indent of its text, in CSS px
    fn text_field_room(&self) -> taffy::Size<f32> {
        // (the lines of one of more lines are as wide as layout has the box, before that is rounded)
        let content = self.final_layout().content_box_size();
        let height = self.writing_mode().logical_size(content).height;
        let indent = if self.is_one_line_field() {
            self.text_indent()
        } else {
            0.0
        };
        taffy::Size {
            width: self.text_field_box().1 - indent,
            height,
        }
    }

    /// How far in the first line of the text in this box starts, in CSS px
    fn text_indent(&self) -> f32 {
        let Some(style) = self.style() else {
            return 0.0;
        };
        let zoom = style.effective_zoom();
        let content = self.length_of_lines().max(0.0);
        style.groups.text_indent().length.resolve(content / zoom) * zoom
    }

    /// Whether this is a text field with one line
    pub fn is_one_line_field(&self) -> bool {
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
    use super::InField;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, qual_name, test_html};

    /// Chrome 159: a field ends its text in what its `text-overflow` says, but while it has the focus;
    /// so it does its placeholder's, unless that says something else
    #[test]
    fn a_field_marks_where_its_text_is_cut() {
        let html = "<style>input { width: 100px; padding: 0; border: 0; text-overflow: ellipsis }\
            .clip::placeholder { text-overflow: clip }</style>\
            <input id=a value='a long text that is cut'><input id=b placeholder='a long text that is cut'>\
            <input id=c class=clip placeholder=x><input id=d value=x style='text-overflow: clip'>\
            <input id=f placeholder=x style='text-overflow: clip'>\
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
            mark.map(|(mark, cut)| (mark.lines().count(), cut.len()))
        };
        assert_eq!(mark(&doc, "a", false), Some((1, 1)));
        assert_eq!(mark(&doc, "a", true), None);
        assert_eq!(mark(&doc, "b", true), Some((1, 1)));
        // (the field decides it for its placeholder, whatever the page says)
        assert!(mark(&doc, "c", true).is_some());
        assert_eq!(mark(&doc, "f", true), None);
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

    /// Chrome 159: the font makes the line of a field whose `line-height` is no more than the font size,
    /// and of one that is higher than it or as high as a percentage says
    #[test]
    fn a_field_has_the_line_height_it_is_low_enough_for() {
        let mut doc = laid_out(
            "<style>input { font: 20px/40px 'Go Mono'; height: auto; box-sizing: border-box }</style>\
             <div style='height: 100px'><input id=plain value=x><input id=as style='height: 40px' value=x>\
             <input id=higher style='height: 41px' value=x><input id=calc style='height: calc(20px + 30px)' value=x>\
             <input id=part style='height: 50%' value=x><input id=least style='min-height: 60px' value=x>\
             <input id=low style='line-height: 20px' value=x><input id=tight style='line-height: 21px' value=x></div>",
        );
        let lines = |doc: &BaseDocument, id: &str| {
            let node = doc.get_node(doc.get_element_by_id(id).unwrap()).unwrap();
            let input = node.element_data().unwrap().text_input_data().unwrap();
            let text = input.editor.try_layout().unwrap().height();
            (text, node.final_layout().size.height)
        };
        let font = lines(&doc, "low").0;
        assert!(font > 21.0 && font < 30.0, "{font}");
        for (id, line, height) in [
            ("plain", 40.0, 40.0),
            ("as", 40.0, 40.0),
            ("higher", font, 41.0),
            ("calc", font, 50.0),
            ("part", font, 50.0),
            ("least", 40.0, 60.0),
            ("low", font, font),
            ("tight", 21.0, 21.0),
        ] {
            assert_eq!(lines(&doc, id), (line, height), "{id}");
        }
        let higher = doc.get_element_by_id("higher").unwrap();
        for (style, line) in [("height: 39px", 40.0), ("height: 45px", font)] {
            doc.mutate()
                .set_attribute(higher, qual_name!("style"), style);
            doc.resolve(0.0);
            assert_eq!(lines(&doc, "higher").0, line, "{style}");
        }
    }

    fn laid_out(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let html = format!(
            "<style>input, textarea {{ font: 20px Go Mono; width: 120px; height: 46px; padding: 0; border: 0 }}</style>{html}"
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The offsets that the field `id` can be scrolled to: left, right, down
    fn range(doc: &BaseDocument, id: &str) -> [f64; 3] {
        let node = doc.get_node(doc.get_element_by_id(id).unwrap()).unwrap();
        let range = node.text_field_range().unwrap();
        [range.min.x, range.max.x, range.max.y]
    }

    /// Chrome 159: a field of more lines scrolls sideways over lines that do not wrap, to the left in one from
    /// right to left; white space that hangs scrolls nothing; what is seen of a placeholder counts too
    #[test]
    fn fields_scroll_over_the_text_they_have_no_room_for() {
        let doc = laid_out(
            "<textarea id=pre style='white-space: pre'>aaaaaaaaaaaaaaaaaaaa\nb\nc</textarea>\
            <textarea id=off wrap=off>aaaaaaaaaaaaaaaaaaaa</textarea>\
            <textarea id=wrap>aaaa aaaa aaaa aaaa</textarea>\
            <textarea id=hangs>aaaaaaaa                </textarea>\
            <textarea id=rtl dir=rtl wrap=off>aaaaaaaaaaaaaaaaaaaa</textarea>\
            <textarea id=padded wrap=off style='padding: 0 10px 0 7px'>aaaaaaaaaaaaaaaaaaaa</textarea>\
            <textarea id=hint wrap=off placeholder=aaaaaaaaaaaaaaaaaaaa></textarea>\
            <textarea id=nohint wrap=off placeholder=aaaaaaaaaaaaaaaaaaaa>b</textarea>\
            <input id=line value=aaaaaaaaaaaaaaaaaaaa><input id=back dir=rtl value=aaaaaaaaaaaaaaaaaaaa>\
            <input id=inhint placeholder=aaaaaaaaaaaaaaaaaaaa>",
        );
        assert_eq!(range(&doc, "pre"), [0.0, 120.0, 23.0]);
        assert_eq!(range(&doc, "off"), [0.0, 120.0, 0.0]);
        assert_eq!(range(&doc, "wrap"), [0.0, 0.0, 0.0]);
        assert_eq!(range(&doc, "hangs"), [0.0, 0.0, 0.0]);
        assert_eq!(range(&doc, "rtl"), [-120.0, 0.0, 0.0]);
        assert_eq!(range(&doc, "padded"), [0.0, 110.0, 0.0]);
        assert_eq!(range(&doc, "hint"), [0.0, 120.0, 0.0]);
        assert_eq!(range(&doc, "nohint"), [0.0, 0.0, 0.0]);
        assert_eq!(range(&doc, "line"), [0.0, 120.0, 0.0]);
        assert_eq!(range(&doc, "back"), [-120.0, 0.0, 0.0]);
        assert_eq!(range(&doc, "inhint"), [0.0, 0.0, 0.0]);
    }

    /// The text of a field follows its caret, in both directions, and stays where it was as long as the caret
    /// is seen; a field cannot be scrolled past its text
    #[test]
    fn fields_follow_their_caret() {
        let mut doc = laid_out(
            "<textarea id=pre wrap=off>aaaaaaaaaaaaaaaaaaaa\nb\nc\nd</textarea>\
            <textarea id=wrap>aaaa aaaa aaaa aaaa aaaa</textarea>\
            <input id=line value=aaaaaaaaaaaaaaaaaaaa><input id=back dir=rtl value=aaaaaaaaaaaaaaaaaaaa>\
            <input id=short value=aa>",
        );
        let mut at = |id: &str, byte: usize, how: InField| {
            let node = doc.get_element_by_id(id).unwrap();
            doc.set_focus_to(node);
            doc.with_text_input(node, |mut driver| driver.move_to_byte(byte));
            doc.reveal_in_field(node, how);
            let field = doc.get_node(node).unwrap().element_data().unwrap();
            let at = field.text_input_data().unwrap().scroll_offset;
            (at.x.round(), at.y.round())
        };
        assert_eq!(at("pre", 0, InField::MovingCaret), (0.0, 0.0));
        assert_eq!(at("pre", 5, InField::MovingCaret), (0.0, 0.0));
        assert_eq!(at("pre", 15, InField::MovingCaret), (62.0, 0.0));
        assert_eq!(at("pre", 20, InField::MovingCaret), (120.0, 0.0));
        assert_eq!(at("pre", 15, InField::MovingCaret), (120.0, 0.0));
        assert_eq!(at("pre", 21, InField::MovingCaret), (0.0, 0.0));
        assert_eq!(at("pre", 26, InField::MovingCaret), (0.0, 46.0));
        assert_eq!(at("wrap", 24, InField::MovingCaret), (0.0, 23.0));
        assert_eq!(at("line", 20, InField::MovingCaret), (120.0, 0.0));
        assert_eq!(at("line", 0, InField::MovingCaret), (0.0, 0.0));
        assert_eq!(at("back", 20, InField::MovingCaret), (-120.0, 0.0));
        assert_eq!(at("back", 0, InField::MovingCaret), (0.0, 0.0));
        assert_eq!(at("short", 2, InField::MovingCaret), (0.0, 0.0));
        let line = doc.get_element_by_id("line").unwrap();
        doc.scroll_to(line, 1000.0, 1000.0, crate::ScrollBehavior::Instant);
        assert_eq!(doc.text_field_scroll(line).unwrap().0.x.round(), 120.0);
        doc.scroll_by(line, -20.0, 0.0, crate::ScrollBehavior::Instant);
        assert_eq!(doc.text_field_scroll(line).unwrap().0.x.round(), 100.0);
    }

    /// What is not seen at all comes to the middle, what is seen in part to the nearest edge, and a selection
    /// that goes on past the field on both sides leaves it as it is
    #[test]
    fn what_is_sought_in_a_field_comes_to_its_middle() {
        let mut doc = laid_out(
            "<input id=line value=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa>\
            <textarea id=area>a\na\na\na\na\na\na\na</textarea>",
        );
        let mut at = |id: &str, span: (usize, usize), what: InField| {
            let node = doc.get_element_by_id(id).unwrap();
            doc.with_text_input(node, |mut driver| {
                driver.select_byte_range(span.0, span.1);
            });
            doc.reveal_in_field(node, what);
            let to = doc.text_field_scroll(node).unwrap().0;
            [to.x, to.y].map(f64::round)
        };
        let caret = |byte: usize| (byte, byte);
        assert_eq!(at("line", caret(5), InField::Caret), [0.0, 0.0]);
        assert_eq!(at("line", caret(15), InField::Caret), [121.0, 0.0]);
        assert_eq!(at("line", caret(18), InField::Caret), [121.0, 0.0]);
        assert_eq!(at("line", caret(30), InField::Caret), [240.0, 0.0]);
        assert_eq!(at("line", (0, 30), InField::Selection), [240.0, 0.0]);
        assert_eq!(at("line", (18, 21), InField::Selection), [216.0, 0.0]);
        assert_eq!(at("line", (0, 21), InField::Selection), [216.0, 0.0]);
        assert_eq!(at("line", (2, 6), InField::Selection), [0.0, 0.0]);
        assert_eq!(at("line", caret(0), InField::Selection), [0.0, 0.0]);
        assert_eq!(at("area", caret(8), InField::Caret), [0.0, 81.0]);
        assert_eq!(at("area", caret(15), InField::Caret), [0.0, 138.0]);
        assert_eq!(at("area", caret(0), InField::Caret), [0.0, 0.0]);
    }
}
