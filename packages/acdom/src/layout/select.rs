//! acrender: box construction for `<select>` (https://html.spec.whatwg.org/#the-select-element-2).
//! Its options are not boxes, whatever their `display` is: the select is a leaf whose rows are
//! laid out here, one parley layout per option or optgroup label, in the select's own font.

use crate::font_metrics::FontLines;
use crate::layout::text_transform::{CaseTransform, TextTransformer};
use crate::node::ElementState;
use crate::text_fonts::{Asks, Fonts};
use crate::traits::node_id::NodeId;
use markup5ever::local_name;

use crate::node::{SelectData, SelectInset, SelectItem, SelectItemKind, SpecialElementData};
use crate::{BaseDocument, acss_to_parley};

/// The rules for parsing non-negative integers (https://html.spec.whatwg.org/#rules-for-parsing-non-negative-integers)
pub fn parse_non_negative_integer(value: &str) -> Option<u32> {
    let rest = value.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
    let rest = rest.strip_prefix('+').unwrap_or(rest);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    match digits {
        0 => None,
        _ => Some(
            rest[..digits]
                .parse::<u64>()
                .map_or(u32::MAX, |n| n.min(u32::MAX as u64) as u32),
        ),
    }
}

/// The display size and whether the select is shown as a list box
pub fn select_mode(multiple: bool, size: Option<&str>) -> (u32, bool) {
    let size = size
        .and_then(parse_non_negative_integer)
        .filter(|&n| n > 0)
        .unwrap_or(if multiple { 4 } else { 1 });
    (size, size > 1)
}

/// An option's label: its `label` attribute when not empty, else its text with whitespace stripped and collapsed
pub(crate) fn label(doc: &BaseDocument, id: NodeId) -> String {
    let node = &doc.nodes[id];
    if let Some(label) = node.attr(local_name!("label")).filter(|l| !l.is_empty()) {
        return label.to_owned();
    }
    node.text_content()
        .split_ascii_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl BaseDocument {
    /// The text that stands for the option `option`
    pub fn label_of_option(&self, option: NodeId) -> String {
        label(self, option)
    }
}

struct Row {
    node: NodeId,
    kind: SelectItemKind,
    grouped: bool,
    disabled: bool,
    selected: bool,
    hidden: bool,
    text: String,
}

fn rows(doc: &BaseDocument, select: NodeId) -> Vec<Row> {
    let has = |id: NodeId, name| doc.nodes[id].attr(name).is_some();
    let option = |id: NodeId, grouped: bool, group_disabled: bool| Row {
        node: id,
        kind: SelectItemKind::Option,
        grouped,
        disabled: group_disabled || has(id, local_name!("disabled")),
        selected: doc.nodes[id]
            .element_data()
            .is_some_and(|e| e.element_state.contains(ElementState::CHECKED)),
        hidden: doc.is_hidden_in_select(id),
        text: label(doc, id),
    };
    let mut rows = Vec::new();
    doc.visit_select(select, &mut |node, group, kind| {
        let disabled = |group| has(group, local_name!("disabled"));
        if kind == SelectItemKind::Option {
            rows.push(option(node, group.is_some(), group.is_some_and(disabled)));
            return;
        }
        let text = doc.nodes[node].attr(local_name!("label"));
        let text = text.filter(|_| kind == SelectItemKind::Group);
        rows.push(Row {
            node,
            kind,
            grouped: false,
            disabled: disabled(node),
            selected: false,
            hidden: doc.is_hidden_in_select(node),
            text: text.unwrap_or_default().to_owned(),
        });
    });
    rows
}

/// What a drop-down box that takes several options says while it has `selected` ones, more than one
pub(crate) fn several_selected(selected: usize) -> String {
    format!("{selected} selected")
}

pub(crate) fn create_select(doc: &mut BaseDocument, select: NodeId) {
    let Some(styles) = doc.nodes[select].style().cloned() else {
        return;
    };
    let lang = doc.nodes[select].language().map(str::to_owned);
    let element = doc.nodes[select]
        .element_data()
        .expect("a select is an element");
    let multiple = element.has_attr(local_name!("multiple"));
    let (size, list_box) = select_mode(multiple, element.attr(local_name!("size")));
    let rows = rows(doc, select);

    let font_size = acss_to_parley::font_size(&styles);
    let scale = doc.viewport.scale();
    let zoom = styles.effective_zoom();
    let row_height = acss_to_parley::used_line_height(&styles, font_size, zoom, scale);
    let mut parley_style = acss_to_parley::style(select, &styles, lang.as_deref(), scale);
    parley_style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
    parley_style.text_wrap_mode = parley::TextWrapMode::NoWrap;
    super::inline::with_vertical_forms(&styles, &mut parley_style.font_features);
    let text_transform = CaseTransform::from_style(&styles, lang.as_deref());
    let mut text_transformer = TextTransformer::default();

    let mut items = Vec::with_capacity(rows.len());
    let font_lines;
    let space;
    let several = multiple && !list_box;
    let mut summary = None;
    {
        let mut font_ctx = doc.font_ctx.lock().unwrap();
        // acrender: the options' scripts' fallbacks, before they are shaped
        let mut scripts = crate::fonts::TextScripts::default();
        for row in &rows {
            scripts.add(&row.text);
            doc.nodes
                .web_fonts
                .want_styled(&mut font_ctx, &styles, &row.text);
        }
        scripts.seed(&mut font_ctx.collection);
        let of_text = (&*styles, lang.as_deref(), scale);
        let asks = (rows.iter()).fold(Asks::default(), |asks, row| asks.and(Asks::of(&row.text)));
        let asked = (asks, lang.as_deref());
        let fonts = Fonts::with(&mut font_ctx, &styles, &doc.nodes.web_fonts, asked);
        let push = |builder: &mut parley::TreeBuilder<_>, text: &str| {
            fonts.push(builder, text, (&styles, scale), |builder, text, shown| {
                shown.push(builder, text, of_text, |builder, text| {
                    builder.push_text(text)
                });
            });
        };
        parley_style = fonts.first().styled_at(scale, parley_style, &styles);
        for row in rows {
            let mut style = parley_style.clone();
            if row.kind == SelectItemKind::Group {
                style.font_weight = parley::FontWeight::BOLD;
            }
            let mut builder = doc
                .layout_ctx
                .tree_builder(&mut font_ctx, scale, true, &style);
            text_transformer.word_break(&builder);
            let text = text_transformer.transform(&row.text, &text_transform, &builder);
            push(&mut builder, text);
            let mut layout = builder.build().0;
            layout.break_all_lines(None);
            items.push(SelectItem {
                node: row.node,
                kind: row.kind,
                grouped: row.grouped,
                disabled: row.disabled,
                selected: row.selected,
                hidden: row.hidden,
                layout,
            });
        }
        let selected = items.iter().filter(|item| item.selected).count();
        if several && selected > 1 {
            let mut builder =
                doc.layout_ctx
                    .tree_builder(&mut font_ctx, scale, true, &parley_style);
            let text = several_selected(selected);
            push(&mut builder, &text);
            let mut layout = builder.build().0;
            layout.break_all_lines(None);
            summary = Some(layout);
        }
        // acrender: the font's own line, whatever the select's `line-height` (Chrome sizes a
        // drop-down box whose line is `normal` by its font's height and forces that on its options)
        let style = parley_style.clone();
        let mut builder = doc
            .layout_ctx
            .tree_builder(&mut font_ctx, scale, true, &style);
        builder.push_text(" ");
        let mut layout = builder.build().0;
        layout.break_all_lines(None);
        space = layout.full_width() / scale;
        font_lines = crate::font_metrics::rounded_font_lines(&layout, font_size, scale);
    }
    let font = font_lines.unwrap_or(FontLines {
        ascent: font_size,
        height: row_height,
        spacing: row_height,
    });
    let has_own_line =
        *styles.groups.line_height() != acss::values::font::ComputedLineHeight::Normal;
    let label_height = if has_own_line {
        row_height
    } else {
        font.height
    };
    let zoom = styles.effective_zoom();
    let native = *styles.groups.appearance() != acss::properties::keywords::Appearance::None;
    // acrender: Chrome's internal padding of a drop-down box (4px before the label; 1px and its
    // theme's arrow, 11px on macOS and the 15px scrollbar arrow elsewhere, after it; 1px above and
    // below), none without a native appearance; a list box's options pad their labels 2px and
    // are at least 1.2em tall plus 1px below (an empty one keeps Chrome's default row, the
    // font's height plus 1px)
    const ARROW: f32 = if cfg!(target_os = "macos") {
        11.0
    } else {
        15.0
    };
    let empty_row = font.height + zoom;
    let (inset, row_height) = match (list_box, native) {
        (true, _) if items.is_empty() => (SelectInset::default(), empty_row),
        (true, _) => {
            let inset = SelectInset {
                start: 2.0 * zoom,
                end: 2.0 * zoom,
                block: 0.0,
            };
            // acrender: Blink holds the options' `min-block-size: 1.2em` as a `LayoutUnit` of
            // device pixels, cut down to 1/64 (16px options are 19.1875px at 1x, not 19.2px)
            let units = scale * 64.0;
            let min_row = (font_size * 1.2 * units + 1e-3).floor() / units;
            (inset, font.spacing.max(min_row) + zoom)
        }
        (false, true) => {
            // (whole device pixels, and the arrow is never smaller)
            let of_device = zoom * scale;
            let whole = |px: f32| (px + 1e-4).floor() / scale;
            let inset = SelectInset {
                start: whole(4.0 * of_device),
                end: whole(of_device + ARROW * of_device.max(1.0)),
                block: whole(of_device),
            };
            (inset, row_height)
        }
        (false, false) => (SelectInset::default(), row_height),
    };
    let mut data = SelectData {
        drawn: !styles.has_base_select_appearance(),
        list_box,
        size,
        items,
        shown: None,
        several,
        summary,
        label_width: 0.0,
        row_height,
        empty_row,
        font_size,
        label_height,
        font,
        inset,
        indent: match list_box {
            true => 18.0 * zoom,
            false => 4.0 * space,
        },
    };
    let indent = data.indent;
    data.label_width = data
        .items
        .iter()
        // (Chrome 159: a drop-down box is as wide as its hidden options too)
        .filter(|item| !(list_box && item.hidden))
        .map(|item| item.layout.width() / scale + if item.grouped { indent } else { 0.0 })
        .chain(data.summary.iter().map(|summary| summary.width() / scale))
        .fold(0.0, f32::max);
    data.label_width = acss_taffy::in_layout_units(data.label_width);
    let shown = data
        .options()
        .find(|(_, item)| item.selected)
        .map(|(i, _)| i);
    data.shown = shown;

    let element = doc.nodes[select]
        .element_data_mut()
        .expect("a select is an element");
    element.special_data = SpecialElementData::Select(Box::new(data));
    element.repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_negative_integers() {
        assert_eq!(parse_non_negative_integer("4"), Some(4));
        assert_eq!(parse_non_negative_integer("  +7px"), Some(7));
        assert_eq!(parse_non_negative_integer("-1"), None);
        assert_eq!(parse_non_negative_integer(""), None);
        assert_eq!(parse_non_negative_integer("x3"), None);
    }

    /// As Chrome 159 has them
    #[test]
    fn hidden_options_have_no_row_and_a_rule_has_half_a_line() {
        use crate::traits::shell::{ColorScheme, Viewport};
        let config = crate::DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let options = "<option id=a>abc</option><option id=b hidden>abcdeabcde</option><hr>
             <optgroup id=g label=de><option>abcd</option><hr hidden></optgroup>";
        let html = format!(
            "<style>select {{ font: 20px 'Go Mono' }}</style>
             <select id=l size=9>{options}</select><select id=d>{options}</select>"
        );
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        let data = |doc: &BaseDocument, id: &str| {
            let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
            node.element_data().unwrap().select_data().unwrap().clone()
        };
        let tops = |doc: &BaseDocument| {
            let data = data(doc, "l");
            let row = f64::from(data.row_height);
            let rows = data.rows();
            let of = |item| {
                let (top, bottom) = rows.row(item);
                ((top / row * 100.0).round(), bottom - top)
            };
            (0..data.items.len())
                .map(of)
                .map(|(top, height)| (top, (height / row * 100.0).round()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tops(&doc),
            [
                (0.0, 100.0),
                (100.0, 0.0),
                (100.0, 40.0),
                (140.0, 100.0),
                (240.0, 100.0),
                (340.0, 0.0)
            ]
        );
        let list = data(&doc, "l");
        assert_eq!(list.indent, 18.0);
        let (rows, row) = (list.rows(), f64::from(list.row_height));
        assert_eq!(rows.at(-1.0), None);
        assert_eq!(rows.at(row + 1.0), Some(2));
        assert_eq!(rows.at(rows.height()), None);
        assert_eq!(list.label_width.round(), 48.0 + 18.0);
        let box_ = data(&doc, "d");
        assert_eq!(box_.indent.round(), 48.0);
        assert_eq!(box_.label_width.round(), 120.0);
        let b = doc.get_element_by_id("b").unwrap();
        doc.mutate().clear_attribute(b, crate::qual_name!("hidden"));
        let g = doc.get_element_by_id("g").unwrap();
        doc.mutate()
            .set_attribute(g, crate::qual_name!("hidden"), "");
        doc.resolve(0.0);
        assert_eq!(
            tops(&doc),
            [
                (0.0, 100.0),
                (100.0, 100.0),
                (200.0, 40.0),
                (240.0, 0.0),
                (240.0, 0.0),
                (240.0, 0.0)
            ]
        );
    }

    #[test]
    fn display_size() {
        assert_eq!(select_mode(false, None), (1, false));
        assert_eq!(select_mode(true, None), (4, true));
        assert_eq!(select_mode(false, Some("3")), (3, true));
        assert_eq!(select_mode(false, Some("0")), (1, false));
        assert_eq!(select_mode(true, Some("1")), (1, false));
        assert_eq!(select_mode(false, Some("nope")), (1, false));
    }
}
