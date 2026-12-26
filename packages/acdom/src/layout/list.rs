use crate::traits::node_id::NodeId;
use acss::properties::keywords::ListStylePosition;
use acss::values::list::ListStyleType;
use markup5ever::local_name;
use parley::FontFamily;

use crate::{
    BaseDocument, acss_to_parley,
    node::{ListItemLayout, ListItemLayoutPosition, Marker},
};

pub(super) const BULLET_FONT_FAMILY: &str = "Bullet, monospace, sans-serif";

pub(super) fn collect_list_item_children(
    doc: &mut BaseDocument,
    index: &mut usize,
    reversed: bool,
    node_id: NodeId,
) {
    let mut children = doc.nodes[node_id].children.clone();
    if reversed {
        children.reverse();
    }
    for child in children.into_iter() {
        if let Some(layout) = node_list_item_child(doc, child, *index) {
            let node = &mut doc.nodes[child];
            let element = node.element_data_mut().unwrap();
            // acrender: the painted marker is cached with the element (see ElementData::repaint)
            if element
                .list_item_data
                .as_ref()
                .is_none_or(|old| old.marker != layout.marker)
            {
                element.repaint();
            }
            element.list_item_data = Some(Box::new(layout));
            *index += 1;
            crate::with_stack(|| collect_list_item_children(doc, index, reversed, child));
        } else {
            // Unset marker in case it was previously set
            let node = &mut doc.nodes[child];
            if let Some(element_data) = node.element_data_mut() {
                if element_data.list_item_data.take().is_some() {
                    element_data.repaint(); // acrender
                }
            }
        }
    }
}

// Return a child node which is of display: list-item
fn node_list_item_child(
    doc: &mut BaseDocument,
    child_id: NodeId,
    index: usize,
) -> Option<ListItemLayout> {
    let node = &doc.nodes[child_id];

    // We only care about elements with display: list-item (li's have this automatically)
    if !node
        .display_style()
        .is_some_and(|display| display.is_list_item())
    {
        return None;
    }

    //Break on container elements when already in a list
    if node
        .element_data()
        .map(|element_data| {
            matches!(
                element_data.name.local,
                local_name!("ol") | local_name!("ul"),
            )
        })
        .unwrap_or(false)
    {
        return None;
    };

    let styles = node.style()?.clone();
    let lang = node.language().map(str::to_owned);
    let list_style_type = styles.groups.list_style_type();
    let list_style_position = *styles.groups.list_style_position();
    let marker = marker_for_style(list_style_type, index)?;

    let position = match list_style_position {
        ListStylePosition::Inside => ListItemLayoutPosition::Inside,
        ListStylePosition::Outside => {
            let mut parley_style = acss_to_parley::style(child_id, &styles, lang.as_deref());

            if let Some(font_family) = font_for_bullet_style(list_style_type) {
                parley_style.font_family = font_family;
            }
            // acrender: `::marker` is `white-space: pre` (UA stylesheet), so the suffix's space ("1. ") is
            // kept at the end of the marker and separates it from the item's text
            parley_style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
            parley_style.text_wrap_mode = parley::TextWrapMode::NoWrap;

            // Create a parley tree builder
            let mut font_ctx = doc.font_ctx.lock().unwrap();
            // acrender: the marker's scripts' fallbacks, before it is shaped
            if let Marker::String(text) = &marker {
                crate::fonts::seed_fallbacks(&mut font_ctx.collection, text);
                doc.nodes
                    .web_fonts
                    .want_styled(&mut font_ctx, &styles, text);
            }
            let mut builder = doc.layout_ctx.tree_builder(
                &mut font_ctx,
                doc.viewport.scale(),
                true,
                &parley_style,
            );

            match &marker {
                Marker::Char(char) => {
                    let mut buf = [0u8; 4];
                    builder.push_text(char.encode_utf8(&mut buf));
                }
                Marker::String(str) => builder.push_text(str),
            };

            let mut layout = builder.build().0;
            layout.break_all_lines(None);

            ListItemLayoutPosition::Outside(Box::new(layout))
        }
    };

    Some(ListItemLayout { marker, position })
}

impl crate::Node {
    /// acrender: the outside marker of this list item, if it has one
    fn outside_marker(&self) -> Option<(&Marker, &parley::Layout<crate::node::TextBrush>)> {
        match self.element_data()?.list_item_data.as_deref()? {
            ListItemLayout {
                marker,
                position: ListItemLayoutPosition::Outside(layout),
            } => Some((marker, layout)),
            _ => None,
        }
    }

    /// acrender: where the text of this list item's outside marker starts, from the top left of
    /// its content box (CSS px): outside its border box, before its start edge, on the baseline of
    /// its first line
    pub fn outside_marker_place(&self) -> Option<taffy::Point<f32>> {
        let (marker, layout) = self.outside_marker()?;
        let scale = layout.scale();
        // a bullet is set off from the item, a counter ends with a space
        let gap = match marker {
            Marker::Char(_) => 8.0,
            Marker::String(_) => 0.0,
        };
        let geometry = self.final_layout();
        let inset = geometry.padding + geometry.border;
        let rtl = self.style().is_some_and(|style| {
            *style.groups.direction() == acss::properties::keywords::Direction::Rtl
        });
        let x = match rtl {
            true => geometry.size.width - inset.left + gap,
            false => -(layout.full_width() / scale + gap + inset.left),
        };
        let baseline = layout.lines().next()?.metrics().baseline;
        let element = self.element_data()?;
        let first_line = |text: &crate::node::TextLayout| {
            let line = text.layout.lines().next()?;
            Some((line.metrics().baseline - baseline) / scale + text.block_offset)
        };
        let y = match element.unplaced_marker_line {
            // with no line box in the item, on the baseline of the line of its own that it was
            // given at the top of the content box
            Some((_, own)) => own - baseline / scale,
            None => (element.inline_layout_data.as_deref())
                .and_then(first_line)
                .unwrap_or(0.0),
        };
        Some(taffy::Point { x, y })
    }

    /// acrender: the area of this list item's outside marker in its border-box space (CSS px):
    /// across the marker's text and as tall as a line of it
    pub(crate) fn outside_marker_area(&self) -> Option<taffy::Rect<f32>> {
        let at = self.outside_marker_place()?;
        let (_, layout) = self.outside_marker()?;
        let metrics = *layout.lines().next()?.metrics();
        let scale = layout.scale();
        let geometry = self.final_layout();
        let left = geometry.padding.left + geometry.border.left + at.x;
        let top = geometry.padding.top + geometry.border.top + at.y;
        Some(taffy::Rect {
            left,
            right: left + layout.full_width() / scale,
            top: top + metrics.block_min_coord / scale,
            bottom: top + metrics.block_max_coord / scale,
        })
    }
}

/// acrender: the struts of a layout pass's list items (`LayoutPassState::strut_of`), by what
/// they are of: the font properties of a style (its `font` group, which holds `line-height`), the
/// zoom they are used at and the language, which picks the first available font. The scale and
/// the document's fonts are the same in a layout pass, and nothing else in a style changes the
/// line of a root box with a space in it. Found by a hash of the font's family, size, line height
/// and weight, then by identity (acss shares the group between the styles of one rule set) or
/// value (an inline style has a group of its own)
#[derive(Default)]
pub(crate) struct Struts(std::collections::HashMap<u64, Vec<Strut>>);

struct Strut {
    font: std::sync::Arc<acss::properties::Font>,
    zoom: f32,
    lang: Option<String>,
    /// The baseline below the line's top and its height (CSS px)
    line: (f32, f32),
}

impl Struts {
    fn hash(font: &acss::properties::Font, zoom: f32, lang: Option<&str>) -> u64 {
        use acss::values::font::{ComputedLineHeight, Family};
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for family in font.font_family.0.iter() {
            match family {
                Family::Generic(name) => (0u8, *name).hash(&mut hasher),
                Family::Named(name) => (1u8, &**name).hash(&mut hasher),
            }
        }
        font.font_size.px.to_bits().hash(&mut hasher);
        match font.line_height {
            ComputedLineHeight::Normal => 0u32.hash(&mut hasher),
            ComputedLineHeight::Number(n) => (1u32, n.to_bits()).hash(&mut hasher),
            ComputedLineHeight::Length(px) => (2u32, px.to_bits()).hash(&mut hasher),
        }
        font.font_weight.0.to_bits().hash(&mut hasher);
        zoom.to_bits().hash(&mut hasher);
        lang.hash(&mut hasher);
        hasher.finish()
    }

    /// The line of the strut of `font` at `zoom` in `lang`, when there is one
    fn get(
        &self,
        hash: u64,
        font: &std::sync::Arc<acss::properties::Font>,
        zoom: f32,
        lang: Option<&str>,
    ) -> Option<(f32, f32)> {
        self.0.get(&hash)?.iter().find_map(|strut| {
            let same = (std::sync::Arc::ptr_eq(&strut.font, font) || *strut.font == **font)
                && strut.zoom.to_bits() == zoom.to_bits()
                && strut.lang.as_deref() == lang;
            same.then_some(strut.line)
        })
    }
}

impl super::LayoutPassState<'_> {
    /// acrender: an outside marker that finds no line box in its list item's in-flow content (an
    /// empty item, or one holding only empty blocks or replaced blocks) sits on a line of its own
    /// at the top of the item's content box, and the item's content is at least as tall as that
    /// line, before its min and max sizes apply (Blink's `PositionListMarkerWithoutLineBoxes`;
    /// css-lists leaves it open, csswg-drafts#2418). Chrome 159 makes an empty `<li>` 20px tall
    /// in a 20px line height (padding around it), 74px at `line-height: normal` in 64px Go Mono,
    /// 20px around a 5px empty block and 30px around a 30px one, and keeps a `height` or
    /// `max-height` below it; a float in it does not count. The line is kept for the marker's
    /// paint (`ElementData::unplaced_marker_line`)
    pub(super) fn place_marker_without_line_box(
        &mut self,
        node_id: taffy::NodeId,
        inputs: taffy::LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        use taffy::{CoreStyle as _, MaybeMath as _, MaybeResolve as _, ResolveOrZero as _};
        let perform = inputs.run_mode == taffy::RunMode::PerformLayout;
        // a box measured at a known height may not have laid out what it holds: nothing to do
        if !perform && inputs.known_dimensions.height.is_some() {
            return;
        }
        let id = crate::dom_node_id(node_id);
        let line = self.unplaced_marker_line(id);
        if perform
            && let Some(element) = self.nodes[id].element_data_mut()
            && element.unplaced_marker_line != line
        {
            element.unplaced_marker_line = line;
            element.repaint();
        }
        let Some((line, _)) = line else {
            return;
        };
        if inputs.known_dimensions.height.is_some() {
            return;
        }
        let parent = inputs.parent_size;
        let inherent = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let style = self.child_layout_style(&self.nodes[id]);
        if inherent
            && style
                .size()
                .height
                .maybe_resolve(parent.height, super::resolve_calc_value)
                .is_some()
        {
            return;
        }
        let padding_border = (style
            .padding()
            .resolve_or_zero(parent.width, super::resolve_calc_value)
            + style
                .border()
                .resolve_or_zero(parent.width, super::resolve_calc_value))
        .sum_axes();
        let mut height = line + padding_border.height;
        if inherent {
            let box_sizing = match style.box_sizing() {
                taffy::BoxSizing::ContentBox => padding_border,
                taffy::BoxSizing::BorderBox => taffy::Size::ZERO,
            };
            let min = style
                .min_size()
                .maybe_resolve(parent, super::resolve_calc_value)
                .maybe_add(box_sizing);
            let max = style
                .max_size()
                .maybe_resolve(parent, super::resolve_calc_value)
                .maybe_add(box_sizing);
            height = height.maybe_clamp(min.height, max.height);
        }
        if height > output.size.height {
            output.size.height = height;
            output.margins_can_collapse_through = false;
        }
    }

    /// The line (height, baseline below its top; CSS px) of the element's outside marker when no
    /// line box in the element holds it: the element's own strut (its font and `line-height`, as
    /// the marker's box has them), and at `line-height: normal` the marker's text on the same
    /// baseline too, as Blink counts a fallback font's height then only. The bundled bullet font
    /// draws a bullet in acdom: its line is 54px, not 74, at `line-height: normal` in 64px Go Mono
    fn unplaced_marker_line(&mut self, id: NodeId) -> Option<(f32, f32)> {
        let outside = self.nodes[id]
            .element_data()
            .and_then(|e| e.list_item_data.as_deref())
            .is_some_and(|l| matches!(l.position, ListItemLayoutPosition::Outside(_)));
        if !outside || self.holds_a_line_box(id) {
            return None;
        }
        let node = &self.nodes[id];
        let Some(ListItemLayout {
            position: ListItemLayoutPosition::Outside(marker),
            ..
        }) = node
            .element_data()
            .and_then(|e| e.list_item_data.as_deref())
        else {
            return None;
        };
        let metrics = marker.lines().next()?.metrics();
        let scale = marker.scale();
        let text = (metrics.baseline / scale, metrics.line_height / scale);
        let normal = node.style().is_some_and(|s| {
            matches!(
                *s.groups.line_height(),
                acss::values::font::ComputedLineHeight::Normal
            )
        });
        let Some(strut) = self.strut_of(id) else {
            return Some((text.1, text.0));
        };
        if !normal {
            return Some((strut.1, strut.0));
        }
        let ascent = text.0.max(strut.0);
        let descent = (text.1 - text.0).max(strut.1 - strut.0);
        Some((ascent + descent, ascent))
    }

    /// The baseline and height (CSS px) of a line of the element's own font and `line-height`
    /// with nothing in it: its strut. Kept on the element while its style, the scale and the
    /// document's fonts stay the same, so that laying the item out again shapes nothing; and
    /// shaped once in a layout pass for the items of one font (`LayoutPassState::struts`)
    fn strut_of(&mut self, id: NodeId) -> Option<(f32, f32)> {
        let (scale, font_generation) = (self.viewport.scale(), self.font_generation);
        let node = &self.nodes[id];
        let styles = node.style()?.clone();
        if let Some(kept) = node.element_data()?.marker_strut.as_ref()
            && std::sync::Arc::ptr_eq(&kept.style, &styles)
            && kept.scale == scale
            && kept.font_generation == font_generation
        {
            return Some(kept.line);
        }
        let lang = node.language().map(str::to_owned);
        let (font, zoom) = (styles.groups.font.clone(), styles.effective_zoom());
        let hash = Struts::hash(&font, zoom, lang.as_deref());
        let line = match self.struts.get(hash, &font, zoom, lang.as_deref()) {
            Some(line) => line,
            None => {
                let mut style = acss_to_parley::style(id, &styles, lang.as_deref());
                style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
                let doc = &mut **self;
                let mut font_ctx = doc.font_ctx.lock().unwrap();
                let mut builder = doc
                    .layout_ctx
                    .tree_builder(&mut font_ctx, scale, true, &style);
                builder.push_text(" ");
                #[cfg(test)]
                strut_work::step();
                let mut layout = builder.build().0;
                layout.break_all_lines(None);
                let metrics = layout.lines().next()?.metrics();
                let line = (
                    metrics.baseline / layout.scale(),
                    metrics.line_height / layout.scale(),
                );
                drop(font_ctx);
                let strut = Strut {
                    font,
                    zoom,
                    lang,
                    line,
                };
                self.struts.0.entry(hash).or_default().push(strut);
                line
            }
        };
        self.nodes[id].element_data_mut()?.marker_strut = Some(crate::node::MarkerStrut {
            style: styles,
            scale,
            font_generation,
            line,
        });
        Some(line)
    }

    /// Whether the box or an in-flow box in it (not a float or out-of-flow box, nor what those
    /// hold) has a line box with content in it, which a list marker would sit on. Each box's
    /// answer is kept for the rest of the layout pass (`holds_a_line_box`), so that nested list
    /// items look through each box once
    fn holds_a_line_box(&mut self, id: NodeId) -> bool {
        // an item with lines of its own, the most of them, needs no walk
        if self.has_lines(id) {
            return true;
        }
        if let Some(&holds) = self.holds_a_line_box.get(&id) {
            return holds;
        }
        // boxes still to answer, each with whether its children are answered
        let mut stack = vec![(id, false)];
        while let Some((id, children_answered)) = stack.pop() {
            if self.holds_a_line_box.contains_key(&id) {
                continue;
            }
            let lines = self.has_lines(id);
            let in_flow: Vec<NodeId> = match lines {
                true => Vec::new(),
                false => self.nodes[id]
                    .layout_children
                    .borrow()
                    .iter()
                    .flatten()
                    .copied()
                    .filter(|&child| {
                        let child = &self.nodes[child];
                        !child.is_out_of_flow()
                            && child.style().is_none_or(|s| {
                                *s.groups.float() == acss::properties::keywords::Float::None
                            })
                    })
                    .collect(),
            };
            if lines || children_answered {
                let holds = lines || in_flow.iter().any(|child| self.holds_a_line_box[child]);
                self.holds_a_line_box.insert(id, holds);
                continue;
            }
            stack.push((id, true));
            stack.extend(
                in_flow
                    .into_iter()
                    .filter(|child| !self.holds_a_line_box.contains_key(child))
                    .map(|child| (child, false)),
            );
        }
        self.holds_a_line_box[&id]
    }

    /// Whether the box is an inline root with a line box with content in it
    fn has_lines(&self, id: NodeId) -> bool {
        let node = &self.nodes[id];
        node.flags.is_inline_root()
            && node
                .element_data()
                .and_then(|e| e.inline_layout_data.as_deref())
                .is_some_and(|text| {
                    (!text.text.is_empty() || text.layout.inline_boxes().len() > 0)
                        && text
                            .layout
                            .lines()
                            .any(|line| line.items().next().is_some())
                })
    }
}

// Determine the marker to render for a given list style type
fn marker_for_style(list_style_type: &ListStyleType, index: usize) -> Option<Marker> {
    Some(match list_style_type {
        ListStyleType::None => return None,
        ListStyleType::Name(name) => match &**name {
            "lower-alpha" => {
                let mut marker = String::new();
                build_alpha_marker(index, &mut marker);
                Marker::String(format!("{marker}. "))
            }
            "upper-alpha" => {
                let mut marker = String::new();
                build_alpha_marker(index, &mut marker);
                Marker::String(format!("{}. ", marker.to_ascii_uppercase()))
            }
            "decimal" => Marker::String(format!("{}. ", index + 1)),
            "disc" => Marker::Char('•'),
            "circle" => Marker::Char('◦'),
            "square" => Marker::Char('▪'),
            "disclosure-open" => Marker::Char('▾'),
            "disclosure-closed" => Marker::Char('▸'),
            _ => Marker::Char('□'),
        },
        ListStyleType::String(string) => Marker::String(string.clone()),
        ListStyleType::Symbols(_kind, symbols) => {
            // Use symbols from counter-style definition, cycling through them by index
            match symbols.len() {
                0 => Marker::Char('•'),
                len => Marker::String(symbols[index % len].clone()),
            }
        }
    })
}

// Override the font to our specific bullet font when rendering bullets
fn font_for_bullet_style(list_style_type: &ListStyleType) -> Option<FontFamily<'static>> {
    let is_bullet = matches!(list_style_type, ListStyleType::Name(name)
        if matches!(&**name, "disc" | "circle" | "square" | "disclosure-open" | "disclosure-closed"));
    is_bullet.then(|| BULLET_FONT_FAMILY.into())
}

const ALPHABET: [char; 26] = [
    'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's',
    't', 'u', 'v', 'w', 'x', 'y', 'z',
];

// Construct alphanumeric marker from index, appending characters when index exceeds powers of 26
fn build_alpha_marker(index: usize, str: &mut String) {
    let rem = index % 26;
    let sym = ALPHABET[rem];
    str.insert(0, sym);
    let rest = (index - rem) as i64 / 26 - 1;
    if rest >= 0 {
        build_alpha_marker(rest as usize, str);
    }
}

#[cfg(test)]
mod tests {
    use crate::node::Marker;
    use acss::values::list::ListStyleType;

    fn marker_for_style(style: ListStyleType, index: usize) -> Option<Marker> {
        super::marker_for_style(&style, index)
    }

    fn list_style(s: &str) -> ListStyleType {
        ListStyleType::Name(s.into())
    }

    #[test]
    fn test_marker_for_disc() {
        let result = marker_for_style(list_style("disc"), 0);
        assert_eq!(result, Some(Marker::Char('•')));
    }

    #[test]
    fn test_marker_for_decimal() {
        let result_1 = marker_for_style(list_style("decimal"), 0);
        let result_2 = marker_for_style(list_style("decimal"), 1);
        assert_eq!(result_1, Some(Marker::String("1. ".to_string())));
        assert_eq!(result_2, Some(Marker::String("2. ".to_string())));
    }

    #[test]
    fn test_marker_for_lower_alpha() {
        let result_1 = marker_for_style(list_style("lower-alpha"), 0);
        let result_2 = marker_for_style(list_style("lower-alpha"), 1);
        let result_extended_1 = marker_for_style(list_style("lower-alpha"), 26);
        let result_extended_2 = marker_for_style(list_style("lower-alpha"), 27);
        assert_eq!(result_1, Some(Marker::String("a. ".to_string())));
        assert_eq!(result_2, Some(Marker::String("b. ".to_string())));
        assert_eq!(result_extended_1, Some(Marker::String("aa. ".to_string())));
        assert_eq!(result_extended_2, Some(Marker::String("ab. ".to_string())));
    }

    #[test]
    fn test_marker_for_upper_alpha() {
        let result_1 = marker_for_style(list_style("upper-alpha"), 0);
        let result_2 = marker_for_style(list_style("upper-alpha"), 1);
        let result_extended_1 = marker_for_style(list_style("upper-alpha"), 26);
        let result_extended_2 = marker_for_style(list_style("upper-alpha"), 27);
        assert_eq!(result_1, Some(Marker::String("A. ".to_string())));
        assert_eq!(result_2, Some(Marker::String("B. ".to_string())));
        assert_eq!(result_extended_1, Some(Marker::String("AA. ".to_string())));
        assert_eq!(result_extended_2, Some(Marker::String("AB. ".to_string())));
    }
}

/// acrender: struts shaped (`LayoutPassState::strut_of`), counted on the test's thread
#[cfg(test)]
pub(crate) mod strut_work {
    use std::cell::Cell;

    thread_local! {
        static STEPS: Cell<u64> = const { Cell::new(0) };
    }

    pub(crate) fn step() {
        STEPS.with(|steps| steps.set(steps.get() + 1));
    }

    /// The struts shaped on this thread since the last call
    pub(crate) fn take() -> u64 {
        STEPS.with(|steps| steps.replace(0))
    }
}

#[cfg(test)]
mod unplaced_marker_tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    fn load(html: &str) -> BaseDocument {
        use parley::fontique::Blob;
        // the bundled bullet font draws the bullets, as on a page: its line is not Go Mono's
        let mut font_ctx = test_html::go_mono_font_ctx();
        let bullet: &'static [u8] = crate::BULLET_FONT;
        font_ctx
            .collection
            .register_fonts(Blob::new(std::sync::Arc::new(bullet) as _), None);
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(font_ctx),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(
            &format!(
                "<style>body {{ margin: 0; font: 16px/20px monospace }} \
                 ul {{ margin: 0; padding: 0 0 0 40px }} li {{ list-style: square }} \
                 .n {{ height: 10px }}</style>{html}"
            ),
            config,
        );
        doc.resolve(0.0);
        doc
    }

    /// The top and border-box height of each element with an id, in the order given
    fn boxes(doc: &BaseDocument, names: &[&str]) -> Vec<(f32, f32)> {
        names
            .iter()
            .map(|name| {
                let node = &doc.nodes[doc.get_element_by_id(name).unwrap()];
                let height = node.final_layout().size.height;
                (node.absolute_position(0.0, 0.0).y, height)
            })
            .collect()
    }

    /// An outside marker that finds no line box in its list item makes the item's content as tall
    /// as the marker's line, before the item's min and max sizes: Chrome 159's heights of each
    /// `<li>` (Go Mono, 16px/20px): empty 20 with any marker type, 74 at `line-height: normal` in
    /// 64px, 0 without a marker; 20 around an empty block, an empty span, white space, an empty
    /// nested item, a float or a replaced block; 30 with 10px padding above, 30 around a 30px
    /// block, 30 at `min-height: 30px`, 5 at `height: 5px`, 8 at `max-height: 8px`. acdom made each
    /// empty one 0px tall
    #[test]
    fn an_outside_marker_without_a_line_box_holds_a_line_open() {
        let mut cases = vec![
            ("", "", 20.0),
            ("font-size: 64px; list-style: disc", "", 20.0),
            ("font-size: 64px; list-style: decimal", "", 20.0),
            ("font-size: 64px; line-height: normal", "", 74.0),
            ("font-size: 64px; list-style: none", "", 0.0),
            ("padding-top: 10px", "", 30.0),
            ("padding: 10px 0; border-top: 3px solid", "", 43.0),
            ("min-height: 30px", "", 30.0),
            ("height: 5px", "", 5.0),
            ("max-height: 8px", "", 8.0),
            ("", "<div></div>", 20.0),
            ("", "<div style='height: 5px'></div>", 20.0),
            ("", "<div style='height: 30px'></div>", 30.0),
            ("", "<ul><li></li></ul>", 20.0),
            ("", "<span></span>", 20.0),
            ("", " ", 20.0),
            ("", "<div style='position: absolute'></div>", 20.0),
            (
                "",
                "<img style='display: block; width: 4px; height: 4px'>",
                20.0,
            ),
            ("", "<div style='display: flow-root'></div>", 20.0),
            ("", "<div style='display: flex'></div>", 20.0),
            ("", "<div>x</div>", 20.0),
            ("", "x", 20.0),
        ];
        // a float is a block in the item without them
        if cfg!(feature = "floats") {
            cases.push((
                "",
                "<div style='float: left; width: 10px; height: 40px'></div>",
                20.0,
            ));
        }
        let html: String = cases
            .iter()
            .enumerate()
            .map(|(i, (style, content, _))| {
                format!("<ul><li id=l{i} style='{style}'>{content}</li></ul><div class=n></div>")
            })
            .collect();
        let doc = load(&html);
        let names: Vec<String> = (0..cases.len()).map(|i| format!("l{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let heights: Vec<f32> = boxes(&doc, &names).into_iter().map(|b| b.1).collect();
        let want: Vec<f32> = cases.iter().map(|c| c.2).collect();
        assert_eq!(heights, want, "{cases:?}");
    }

    /// An item whose marker comes or goes, or whose content gets or loses a line, is laid out as
    /// the page loaded so: the line its marker holds open comes and goes with it
    #[test]
    fn an_unplaced_markers_line_follows_changes_of_the_item() {
        let page = |style: &str, text: &str| {
            format!(
                "<ul><li id=l style='list-style-type: {style}'>{text}</li></ul>\
                 <div id=b class=n></div>"
            )
        };
        let line = |doc: &BaseDocument| {
            let id = doc.get_element_by_id("l").unwrap();
            doc.nodes[id].element_data().unwrap().unplaced_marker_line
        };
        let mut doc = load(&page("none", ""));
        let l = doc.get_element_by_id("l").unwrap();
        for (style, text) in [
            ("square", ""),
            ("none", ""),
            ("square", "x"),
            ("square", ""),
        ] {
            let children = doc.nodes[l].children.clone();
            {
                let mut mutator = doc.mutate();
                mutator.set_style_property(l, "list-style-type", style);
                for child in children {
                    mutator.remove_node(child);
                }
                if !text.is_empty() {
                    let child = mutator.create_text_node(text);
                    mutator.append_children(l, &[child]);
                }
            }
            doc.resolve(0.0);
            let fresh = load(&page(style, text));
            assert_eq!(
                (boxes(&doc, &["l", "b"]), line(&doc)),
                (boxes(&fresh, &["l", "b"]), line(&fresh)),
                "{style} {text:?}"
            );
        }
    }

    /// The margin of an empty block in the item still collapses through the item's top and bottom
    /// as when the item was empty: Chrome 159 puts the item 7px below the block before it, 20px
    /// tall, and the block after it 7px below it
    #[test]
    fn an_unplaced_markers_line_leaves_the_margins_of_the_items_content_collapsing() {
        let doc = load(
            "<div id=a class=n></div><ul><li id=l><div style='margin-top: 7px'></div></li></ul>\
             <div id=b class=n></div>",
        );
        assert_eq!(
            boxes(&doc, &["a", "l", "b"]),
            vec![(0.0, 10.0), (17.0, 20.0), (44.0, 10.0)]
        );
    }

    /// The empty items of one font shape one strut in a layout pass, and none when laid out
    /// again: 40 empty items, 5 of them in another colour (whose style shares the font
    /// properties), 5 of another size by a class and 5 of a third size each by its own inline
    /// style, shape 3 struts; acdom shaped one for each item (40)
    #[test]
    fn the_empty_items_of_one_font_shape_one_strut() {
        let items: String = (0..40)
            .map(|i| match i % 8 {
                0 => "<li style='color: red'></li>".to_owned(),
                1 => "<li class=big></li>".to_owned(),
                2 => "<li style='font-size: 24px'></li>".to_owned(),
                _ => "<li></li>".to_owned(),
            })
            .collect();
        super::strut_work::take();
        let mut doc = load(&format!(
            "<style>.big {{ font-size: 30px }}</style><div id=w><ul>{items}</ul></div>"
        ));
        assert_eq!(super::strut_work::take(), 3);
        let w = doc.get_element_by_id("w").unwrap();
        doc.mutate().set_style_property(w, "width", "300px");
        doc.resolve(0.0);
        assert_eq!(super::strut_work::take(), 0);
    }

    /// An inside marker is the first inline box of its item's content: an item with nothing else
    /// holds a line for it, and a block first in the item puts it on a line of its own above.
    /// Chrome 159's heights of each `<li>` (Go Mono, 16px/20px, `list-style: square inside`):
    /// empty 20, with 10px padding above 30, around an empty block 20, around a block of text 40,
    /// decimal 20, at `height: 5px` 5, 74 at `line-height: normal` in 64px, 0 without a marker,
    /// with white space 20, text then a block 40, a block then text 60, decimal around a block 40,
    /// around an empty span 20, around an absolutely positioned block 20, around two blocks 60.
    /// acdom gave the empty ones no line and drew no marker in them nor above a block (0, 10, 0,
    /// 20, 0, 5, 0, 0, 0, 40, 40, 20, 20, 0, 40). A marker that comes or goes later does so too
    #[test]
    fn an_inside_marker_is_the_first_inline_box_of_its_item() {
        let cases = [
            ("", "", 20.0, true),
            ("padding-top: 10px", "", 30.0, true),
            ("", "<div></div>", 20.0, true),
            ("", "<div>x</div>", 40.0, true),
            ("list-style-type: decimal", "", 20.0, true),
            ("height: 5px", "", 5.0, true),
            ("font-size: 64px; line-height: normal", "", 74.0, true),
            ("list-style-type: none", "", 0.0, false),
            ("", " ", 20.0, true),
            ("", "x<div>y</div>", 40.0, true),
            ("", "<div>y</div>x", 60.0, true),
            ("list-style-type: decimal", "<div>y</div>", 40.0, true),
            ("", "<span></span>", 20.0, true),
            ("", "<div style='position: absolute'></div>", 20.0, true),
            ("", "<div>y</div><div>z</div>", 60.0, true),
        ];
        let html: String = cases
            .iter()
            .enumerate()
            .map(|(i, (style, content, _, _))| {
                format!(
                    "<ul><li id=l{i} style='list-style-position: inside; {style}'>{content}</li>\
                     </ul><div class=n></div>"
                )
            })
            .collect();
        let doc = load(&html);
        let names: Vec<String> = (0..cases.len()).map(|i| format!("l{i}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let heights: Vec<f32> = boxes(&doc, &names).into_iter().map(|b| b.1).collect();
        let want: Vec<f32> = cases.iter().map(|c| c.2).collect();
        assert_eq!(heights, want, "{cases:?}");
        // the marker is the start of the item's first lines: its own, or its first block's
        let marked: Vec<bool> = names
            .iter()
            .map(|name| {
                let item = &doc.nodes[doc.get_element_by_id(name).unwrap()];
                let first = item
                    .layout_children
                    .borrow()
                    .as_ref()
                    .and_then(|c| c.first().copied());
                let lines = |node: &crate::Node| {
                    node.element_data()
                        .and_then(|e| e.inline_layout_data.as_deref())
                        .map(|text| text.text.starts_with(['▪', '1']))
                };
                lines(item)
                    .or_else(|| first.and_then(|id| lines(&doc.nodes[id])))
                    .unwrap_or(false)
            })
            .collect();
        let want: Vec<bool> = cases.iter().map(|c| c.3).collect();
        assert_eq!(marked, want, "{cases:?}");

        let mut doc = doc;
        for (name, value) in [("l7", "square"), ("l0", "none"), ("l3", "none")] {
            let id = doc.get_element_by_id(name).unwrap();
            doc.mutate()
                .set_style_property(id, "list-style-type", value);
        }
        doc.resolve(0.0);
        let heights: Vec<f32> = boxes(&doc, &["l7", "l0", "l3"])
            .into_iter()
            .map(|b| b.1)
            .collect();
        assert_eq!(heights, vec![20.0, 0.0, 20.0]);
    }
}
