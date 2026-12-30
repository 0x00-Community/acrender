//! acrender: what a `<select>` shows, built from its list of options when its box is constructed
//! (`layout::select`). A drop-down box shows its first selected option; a list box (`multiple`, or a
//! display size above 1) shows rows for every option and optgroup label. The embedder keeps each
//! option's selectedness in its `:checked` state (`ElementState::CHECKED`).

use acss::ComputedStyle;
use acss::properties::keywords::Direction;
use kurbo::Rect;

use crate::acss_to_parley::{text_align, text_align_last};
use crate::font_metrics::FontLines;
use crate::traits::node_id::NodeId;

use super::TextBrush;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectItemKind {
    /// An `<option>` in the select's list of options
    Option,
    /// An `<optgroup>`'s label
    Group,
    /// A `<hr>` between options: some room in a list box, a line in a drop-down box's list
    Separator,
}

#[derive(Clone)]
pub struct SelectItem {
    pub node: NodeId,
    pub kind: SelectItemKind,
    /// An option inside an `<optgroup>` (drawn indented)
    pub grouped: bool,
    /// The option is disabled, or its optgroup is
    pub disabled: bool,
    pub selected: bool,
    /// Its `display` is `none`, or that of something it is in: it has no row
    pub hidden: bool,
    /// The label, laid out on one line in the select's font (device pixels)
    pub layout: parley::Layout<TextBrush>,
}

impl SelectItem {
    /// How far from the left of a room `room` wide a label `width` wide starts, `before` behind the
    /// side the text in `style` starts at: aligned as a line of its own, from that side when it
    /// is too wide (in the unit `scale` has to the CSS px)
    pub fn label_start(
        style: &ComputedStyle,
        (width, room, before): (f64, f64, f64),
        scale: f64,
    ) -> f64 {
        use parley::Alignment;
        let indent = style
            .groups
            .text_indent()
            .length
            .resolve((room / scale) as f32);
        let zoom = f64::from(style.effective_zoom());
        let before = before + f64::from(indent) * zoom * scale;
        let left = (room - before - width).max(0.0);
        let rtl = *style.groups.direction() == Direction::Rtl;
        let from_start = before
            + match text_align_last(style).unwrap_or_else(|| text_align(style)) {
                Alignment::Center => left / 2.0,
                Alignment::End => left,
                Alignment::Right if !rtl => left,
                Alignment::Left if rtl => left,
                _ => 0.0,
            };
        match rtl {
            true => room - from_start - width,
            false => from_start,
        }
    }
}

#[derive(Clone, Default)]
pub struct SelectData {
    /// Whether the select draws all this itself: with base appearance it is made of boxes, and
    /// this is for the list a drop-down box may open
    pub drawn: bool,
    /// Rows instead of a drop-down box
    pub list_box: bool,
    /// The display size: the rows a list box shows
    pub size: u32,
    pub items: Vec<SelectItem>,
    /// The item a drop-down box shows (the first selected option)
    pub shown: Option<usize>,
    /// Whether a drop-down box takes several options, which its list marks
    pub several: bool,
    /// What such a box shows instead of a label while more than one is selected
    pub summary: Option<parley::Layout<TextBrush>>,
    /// The widest label, indent included (CSS px)
    pub label_width: f32,
    /// One row of a list box, or of a drop-down box's picker (CSS px)
    pub row_height: f32,
    /// One of a list box without options (CSS px)
    pub(crate) empty_row: f32,
    /// The select's font size (CSS px)
    pub font_size: f32,
    /// acrender: a drop-down box's label line (CSS px): the page's `line-height`, or for `normal` the
    /// height of the select's font, its ascent and descent each rounded to whole pixels as Chrome
    /// does
    pub label_height: f32,
    pub font: FontLines,
    /// acrender: the room the content box keeps before the labels, after them (a drop-down box's
    /// arrow) and above and below a drop-down box's label: Chrome's internal padding of the
    /// select, or its options' (CSS px)
    pub inset: SelectInset,
    /// The indent of an option inside an `<optgroup>` (CSS px): Chrome's 20px of padding in a list
    /// box, and the four spaces it puts before the label in a drop-down box
    pub indent: f32,
}

/// acrender: see [`SelectData::inset`] (CSS px)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelectInset {
    pub start: f32,
    pub end: f32,
    pub block: f32,
}

impl SelectData {
    /// The width a drop-down box keeps for its arrow (CSS px)
    pub fn arrow_width(&self) -> f32 {
        self.inset.end
    }

    /// The content box a drop-down box or a list box asks for (CSS px): a list box its widest
    /// option and `size` rows (Chrome's options are boxes), a drop-down box its widest label
    /// rounded up and one line (Chrome's `MenuListIntrinsicInlineSize` /
    /// `MenuListIntrinsicBlockSize`)
    pub fn content_size(&self) -> (f32, f32) {
        let inline = self.inset.start + self.inset.end;
        match self.list_box {
            true => (
                self.label_width + inline,
                self.row_height * self.size as f32,
            ),
            false => (
                self.label_width.ceil() + inline,
                self.label_height + 2.0 * self.inset.block,
            ),
        }
    }

    /// acrender: where a drop-down box with a content box `height` high has the baseline of its label,
    /// or would have it, from the top of that box (CSS px): the line is in the middle of what the
    /// inset leaves, or begins there when it is higher, as in Chrome
    pub fn label_baseline(&self, height: f32) -> f32 {
        let around = (height - 2.0 * self.inset.block - self.label_height) / 2.0;
        let over = ((self.label_height - self.font.height) / 2.0).floor();
        self.inset.block + around.max(0.0) + over + self.font.ascent
    }

    /// acrender: the content box size with `field-sizing: content` (CSS px): that of all rows of a
    /// list box, and of a drop-down box with the option it shows, or none
    pub fn size_of_content(&self) -> (f32, f32) {
        if self.list_box {
            if self.items.is_empty() {
                return (0.0, 0.0);
            }
            return (self.content_size().0, self.rows().height() as f32);
        }
        let first = || Some(&self.options().next()?.1.layout);
        let label = self.label().or_else(first);
        let width = label.map_or(0.0, |label| label.width() / label.scale());
        let line = label.map_or(0.0, |_| self.label_height);
        (
            width + self.inset.start + self.inset.end,
            line + 2.0 * self.inset.block,
        )
    }

    /// Where the rows of a list box are (CSS px)
    pub fn rows(&self) -> SelectRows {
        self.rows_of(f64::from(self.row_height), f64::from(self.font_size) * 0.5)
    }

    fn rows_of(&self, height: f64, separator: f64) -> SelectRows {
        let mut edges = Vec::with_capacity(self.items.len() + 1);
        let mut at = 0.0;
        edges.push(at);
        for item in &self.items {
            at += match item.kind {
                _ if item.hidden => 0.0,
                SelectItemKind::Separator => separator,
                SelectItemKind::Option | SelectItemKind::Group => height,
            };
            edges.push(at);
        }
        SelectRows { edges }
    }

    /// The option whose label that is, when it is of one
    pub fn shown_option(&self) -> Option<crate::NodeId> {
        let shown = self.shown.filter(|_| self.summary.is_none())?;
        self.items.get(shown).map(|item| item.node)
    }

    /// What a drop-down box shows
    pub fn label(&self) -> Option<&parley::Layout<TextBrush>> {
        let shown = || Some(&self.items.get(self.shown?)?.layout);
        self.summary.as_ref().or_else(shown)
    }

    /// The options, in the order of the select's list of options: (item index, item)
    pub fn options(&self) -> impl Iterator<Item = (usize, &SelectItem)> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.kind == SelectItemKind::Option)
    }

    /// The item index of the option at `index` in the list of options
    pub fn item_of_option(&self, index: usize) -> Option<usize> {
        self.options().nth(index).map(|(i, _)| i)
    }

    /// The index in the list of options of the option shown as item `item`
    pub fn option_of_item(&self, item: usize) -> Option<usize> {
        self.options().position(|(i, _)| i == item)
    }
}

/// Where the rows of a select's items are, one after the other
#[derive(Clone, Debug, PartialEq)]
pub struct SelectRows {
    /// The top of each row, and the bottom of the last
    edges: Vec<f64>,
}

impl SelectRows {
    /// The height all rows take
    pub fn height(&self) -> f64 {
        self.edges.last().copied().unwrap_or_default()
    }

    /// The top and the bottom of the row of item `item`, one and the same when it has none
    pub fn row(&self, item: usize) -> (f64, f64) {
        let edge = |at: usize| self.edges.get(at).copied().unwrap_or(self.height());
        (edge(item), edge(item + 1))
    }

    /// The item whose row is at `offset` from the top of the first
    pub fn at(&self, offset: f64) -> Option<usize> {
        if offset < 0.0 || offset >= self.height() {
            return None;
        }
        self.edges
            .partition_point(|&edge| edge <= offset)
            .checked_sub(1)
    }
}

/// The room a `<hr>` takes in the list of a drop-down box (CSS px)
const PICKER_SEPARATOR: f64 = 9.0;

/// An open drop-down box's list of options: drawn above the page (it is not in the document), in
/// viewport coordinates (CSS px). `rows` is one row per item of the select's [`SelectData`].
#[derive(Clone, Debug, PartialEq)]
pub struct SelectPicker {
    pub select: NodeId,
    pub rect: Rect,
    /// Space above the first row and below the last
    pub padding: f64,
    pub row_height: f64,
    /// The room before the labels for the marks of the selected ones, none without
    pub marks: f64,
    /// How far the rows are scrolled
    pub scroll: f64,
    /// The highlighted item (an item index)
    pub active: Option<usize>,
}

impl SelectPicker {
    /// Where its rows are, those of `select`
    pub fn rows(&self, select: &SelectData) -> SelectRows {
        select.rows_of(self.row_height, PICKER_SEPARATOR)
    }

    /// The farthest the rows scroll
    pub fn max_scroll(&self, rows: &SelectRows) -> f64 {
        (rows.height() + 2.0 * self.padding - self.rect.height()).max(0.0)
    }

    /// The item under a viewport point: `Err(())` outside the picker, `Ok(None)` inside it but on
    /// no row
    #[allow(clippy::result_unit_err)]
    pub fn item_at(&self, rows: &SelectRows, x: f64, y: f64) -> Result<Option<usize>, ()> {
        if !self.rect.contains(kurbo::Point::new(x, y)) {
            return Err(());
        }
        Ok(rows.at(y - self.rect.y0 - self.padding + self.scroll))
    }

    /// Scrolls just enough to show `item` whole
    pub fn reveal(&mut self, rows: &SelectRows, item: usize) {
        let (top, bottom) = rows.row(item);
        let view = self.rect.height() - 2.0 * self.padding;
        if top < self.scroll {
            self.scroll = top;
        } else if bottom > self.scroll + view {
            self.scroll = bottom - view;
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll(rows));
    }
}
