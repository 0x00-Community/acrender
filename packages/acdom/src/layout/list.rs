//! acrender: the markers of list items (css-lists-3), as Blink lays them out.
//!
//! What a marker is follows from its item's styles when the item is built ([`build_marker`]): the
//! `content` of `::marker`, else `list-style-image`, else `list-style-type`: a string, the text of a
//! counter style, or a symbol that is drawn as a shape. It is drawn in the style of `::marker` when a
//! rule gives it one, by a box of its own (`Node::marker`), which an image has too.
//!
//! An inside marker is at the start of the item's lines (`inline::build`). An outside marker is no
//! part of the layout of the item: it goes beside the item, on the baseline of the first line in it
//! ([`LayoutPassState::place_marker`](super::LayoutPassState::place_marker)).

use crate::generated::GeneratedImage;
use crate::layout::construct::{create_generated, generated_image};
use crate::layout::display::Display;
use crate::layout::inline::Upright;
use crate::layout::text_transform::{CaseTransform, TextTransformer};
use crate::text_fonts::{Asks, Fonts};
use crate::traits::node_id::NodeId;
use acss::properties::keywords::{Direction, ListStylePosition, WritingMode};
use acss::values::content::ContentOf;
use acss::values::list::ListStyleType;
use thin_vec::ThinVec;

use crate::{
    BaseDocument, ElementData, acss_to_parley,
    generated::Piece,
    image_request::ImageUpdate,
    node::{
        LineSpace, ListItemLayout, ListItemLayoutPosition, Marker, MarkerShape, MarkerSymbol,
        Pointing, TextBrush,
    },
};

/// The gap between an image of `list-style-image` and the item's content (device px)
const IMAGE_GAP: f32 = 7.0;

/// Works out the marker of `item` from its styles; there is none when it is no list item
pub(super) fn build_marker(doc: &mut BaseDocument, item: NodeId) {
    let is_item = |display: Display| display.is_list_item();
    // (the anonymous block at the start of an item holds the marker of that one)
    let had = doc.nodes[item].element_data().is_some_and(|e| {
        let own = |marker: &ListItemLayout| marker.node == item || e.marker == Some(marker.node);
        e.list_item_data.as_deref().is_some_and(own)
    });
    let marker = match doc.nodes[item].display_style().is_some_and(is_item) {
        true => marker_of(doc, item),
        false if !had => return,
        false => None,
    };
    if marker.is_none() {
        sync_marker_box(doc, item, None);
    }
    let Some(element) = doc.nodes[item].element_data_mut() else {
        return;
    };
    let same = match (&element.list_item_data, &marker) {
        (Some(old), Some(new)) => old.marker == new.marker && old.node == new.node,
        (None, None) => true,
        _ => false,
    };
    element.list_item_data = marker.map(Box::new);
    if !same
        || (element.list_item_data.as_ref())
            .is_some_and(|m| matches!(m.marker, Marker::Image { .. }))
    {
        // the painted marker is cached with the element (see `ElementData::repaint`)
        element.repaint();
    }
}

/// What the box of a marker is made for
enum MarkerBox {
    Styled,
    Image(GeneratedImage),
}

/// Gives `item` the box its marker needs, in the marker's style now, and says which it is
fn sync_marker_box(doc: &mut BaseDocument, item: NodeId, wanted: Option<MarkerBox>) -> NodeId {
    let old = doc.nodes[item].marker();
    let is_wanted = |id: NodeId| {
        let node = &doc.nodes[id];
        match &wanted {
            None => false,
            Some(MarkerBox::Styled) => !node.is_generated_image(),
            Some(MarkerBox::Image(image)) => image.is_shown_by(node),
        }
    };
    if let Some(id) = old {
        if is_wanted(id) {
            doc.acss_refresh_box(id);
            return id;
        }
        doc.remove_and_drop_pe(id);
        if let Some(element) = doc.nodes[item].element_data_mut() {
            element.marker = None;
        }
    }
    let (data, image) = match wanted {
        None => return item,
        Some(MarkerBox::Styled) => {
            let name = crate::qual_name!("div", html);
            (ElementData::new(name, Vec::new()), false)
        }
        Some(MarkerBox::Image(image)) => (generated_image(&image), true),
    };
    let id = create_generated(doc, item, data);
    if let Some(element) = doc.nodes[item].element_data_mut() {
        element.marker = Some(id);
    }
    doc.acss_refresh_box(id);
    if image {
        doc.update_image(id, ImageUpdate::Element);
    }
    id
}

fn marker_of(doc: &mut BaseDocument, item: NodeId) -> Option<ListItemLayout> {
    let style = doc.nodes[item].style()?.clone();
    let own = {
        let engine = doc.acss.engine.borrow();
        engine.pseudo_style(crate::acss_sync::id(item), acss::Pseudo::Marker)
    };
    if own.as_ref().is_some_and(|own| own.is_display_none()) {
        return None;
    }
    let groups = &style.groups;
    let content = own.as_ref().and_then(|own| match own.groups.content() {
        ContentOf::Normal => None,
        ContentOf::None => Some(Vec::new()),
        ContentOf::Items(..) => doc.content_pieces(item, acss::Pseudo::Marker, own),
    });
    let image = match (&content, groups.list_style_image()) {
        (Some(pieces), _) => match &pieces[..] {
            [] => return None,
            [Piece::Image(image)] => Some(image.clone()),
            _ => None,
        },
        (None, image) => doc.generated_image(image),
    };
    // an image that cannot be shown leaves the marker to `list-style-type`
    let image = image.filter(|image| {
        let shown = doc.nodes[item].marker().map(|id| &doc.nodes[id]);
        !shown.is_some_and(|node| {
            image.is_shown_by(node)
                && (node.element_data())
                    .and_then(|e| e.image_request.as_ref())
                    .is_some_and(|request| request.failed)
        })
    });

    // what is written or drawn, its em and ascent still to come
    let symbol = |shape| {
        Marker::Symbol(MarkerSymbol {
            shape,
            ascent: 0.0,
            em: 0.0,
        })
    };
    let marker = match (&image, content) {
        (Some(_), content) => Marker::Image {
            gap: if content.is_some() { 0.0 } else { IMAGE_GAP },
        },
        (None, Some(pieces)) => {
            let text = pieces.into_iter().map(|piece| match piece {
                Piece::Text(text) => text,
                Piece::Image(_) => String::new(),
            });
            Marker::String(text.collect())
        }
        (None, None) => match groups.list_style_type() {
            ListStyleType::None => return None,
            ListStyleType::String(text) => Marker::String(text.clone()),
            kind @ ListStyleType::Name(name) => match &**name {
                "disc" => symbol(MarkerShape::Disc),
                "circle" => symbol(MarkerShape::Circle),
                "square" => symbol(MarkerShape::Square),
                // where the blocks go, which in `vertical-lr` is over its lines
                "disclosure-open" => symbol(MarkerShape::Triangle(match *groups.writing_mode() {
                    WritingMode::VerticalLr => Pointing::Up,
                    _ => Pointing::Down,
                })),
                "disclosure-closed" => symbol(MarkerShape::Triangle(match *groups.direction() {
                    Direction::Ltr => Pointing::Right,
                    Direction::Rtl => Pointing::Left,
                })),
                _ => Marker::String(doc.marker_text(item, kind)),
            },
            kind @ ListStyleType::Symbols(..) => Marker::String(doc.marker_text(item, kind)),
        },
    };
    let marker = match (marker, &own) {
        (Marker::String(text), Some(own)) => {
            let transform = CaseTransform::from_style(own, doc.nodes[item].language());
            let mut transformer = TextTransformer::default();
            Marker::String(
                transformer
                    .transform_after(&text, &transform, "")
                    .to_owned(),
            )
        }
        (marker, _) => marker,
    };
    let wanted = match (image, &own) {
        (Some(image), _) => Some(MarkerBox::Image(image)),
        (None, Some(_)) => Some(MarkerBox::Styled),
        (None, None) => None,
    };
    let node = sync_marker_box(doc, item, wanted);

    // an item in the lines of its parent has no side to put a marker outside at
    let inside = *groups.list_style_position() == ListStylePosition::Inside
        || Display::from_acss(*groups.display()).is_inline_flow();
    if inside && !matches!(marker, Marker::Symbol(_)) {
        return Some(ListItemLayout {
            marker,
            position: ListItemLayoutPosition::Inside,
            node,
        });
    }

    // the line of an outside marker, which has a symbol's font too
    let style = own.unwrap_or(style);
    let lang = doc.nodes[item].language().map(str::to_owned);
    let text = match &marker {
        Marker::String(text) => text,
        Marker::Symbol(_) | Marker::Image { .. } => " ",
    };
    let mut font_ctx = doc.font_ctx.lock().unwrap();
    crate::fonts::seed_fallbacks(&mut font_ctx.collection, text);
    (doc.nodes.web_fonts).want_styled(&mut font_ctx, &style, text);
    let asked = (Asks::of(text), lang.as_deref());
    let fonts = Fonts::with(&mut font_ctx, &style, &doc.nodes.web_fonts, asked);
    let scale = doc.viewport.scale();
    let own = marker_style(item, node, (&style, scale), lang.as_deref());
    let mut parley_style = fonts.first().styled_at(scale, own, &style);
    // the space of a suffix ("1. ") sets the marker off from the item
    parley_style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
    parley_style.text_wrap_mode = parley::TextWrapMode::NoWrap;
    let of_text = (&*style, lang.as_deref(), scale);
    let (layout, upright) = Upright::lay_out_apart(
        (&mut doc.layout_ctx, &mut font_ctx, scale),
        &parley_style,
        text,
        (node, &style, fonts.first()),
        |builder, text| {
            fonts.push(builder, text, (&style, scale), |builder, text, shown| {
                shown.push(builder, text, of_text, |builder, text| {
                    builder.push_text(text)
                });
            });
        },
    );
    drop(font_ctx);

    let marker = match marker {
        Marker::Symbol(symbol) => {
            let ascent = layout.lines().next().and_then(|line| {
                line.items().find_map(|item| match item {
                    parley::PositionedLayoutItem::GlyphRun(run) => {
                        Some(run.run().font_metrics().ascent)
                    }
                    _ => None,
                })
            });
            Marker::Symbol(MarkerSymbol {
                ascent: ascent.unwrap_or(0.0),
                em: acss_to_parley::font_size(&style) * doc.viewport.scale(),
                ..symbol
            })
        }
        marker => marker,
    };
    Some(ListItemLayout {
        marker,
        position: match inside {
            true => ListItemLayoutPosition::Inside,
            false => ListItemLayoutPosition::Outside(Box::new(layout), upright),
        },
        node,
    })
}

/// The text style of the marker of `item` in `style`, drawn by `node`. The digits of one without a
/// style of its own are of one width as the UA style sheet has it for `::marker`
pub(super) fn marker_style(
    item: NodeId,
    node: NodeId,
    (style, scale): (&acss::ComputedStyle, f32),
    lang: Option<&str>,
) -> parley::TextStyle<'static, 'static, TextBrush> {
    let mut parley_style = acss_to_parley::style(node, style, lang, scale);
    if node == item {
        acss_to_parley::use_tabular_digits(&mut parley_style);
    }
    parley_style
}

/// The box of an inside marker that is an image is the first of those in the lines of its item
pub(super) fn push_marker_image(
    doc: &mut BaseDocument,
    item: NodeId,
    root: NodeId,
    layout_children: &mut ThinVec<NodeId>,
) {
    let image = (doc.nodes[item].element_data())
        .and_then(|e| e.list_item_data.as_deref())
        .filter(|marker| matches!(marker.position, ListItemLayoutPosition::Inside))
        .filter(|marker| matches!(marker.marker, Marker::Image { .. }))
        .map(|marker| marker.node);
    if let Some(image) = image {
        doc.nodes[image].layout_parent.set(Some(root));
        layout_children.push(image);
    }
}

impl crate::Node {
    /// The outside marker of this list item, if it has one, and its line
    fn outside_marker(&self) -> Option<(&ListItemLayout, &parley::Layout<TextBrush>)> {
        let marker = self.element_data()?.list_item_data.as_deref()?;
        match &marker.position {
            ListItemLayoutPosition::Outside(layout, _) => Some((marker, layout)),
            ListItemLayoutPosition::Inside => None,
        }
    }

    /// Whether this is a list item with a marker outside it
    pub(crate) fn has_outside_marker(&self) -> bool {
        self.outside_marker().is_some()
    }

    /// Where this list item's outside marker is, from the top left of its content box (CSS px)
    pub fn outside_marker_place(&self) -> Option<kurbo::Rect> {
        let (space, place) = self.outside_marker_in_line()?;
        Some(space.kurbo_rect_to_box(place))
    }

    /// What puts its text or its shape there, at `scale` device pixels a CSS pixel
    pub fn outside_marker_transform(&self, scale: f64) -> Option<kurbo::Affine> {
        let (space, place) = self.outside_marker_in_line()?;
        let at = kurbo::Affine::translate(place.origin().to_vec2() * scale);
        Some(space.transform(scale) * at)
    }

    /// The outside marker in the space of the item's lines: outside its border box, before its start
    /// edge, on the baseline of its first line. That is the line of a text, the box of a symbol or an
    /// image
    fn outside_marker_in_line(&self) -> Option<(LineSpace, kurbo::Rect)> {
        let (marker, layout) = self.outside_marker()?;
        let scale = f64::from(layout.scale());
        let line = layout.lines().next()?;
        let metrics = line.metrics();
        // its size, its top from the baseline and the gap before the item: a counter's text ends
        // with a space
        let frame = self.style().map(|style| acss_taffy::Frame(style.axes));
        let frame = frame.unwrap_or_default();
        let (width, height, top, gap) = match &marker.marker {
            Marker::Symbol(symbol) => {
                let size = f64::from(symbol.size()) / scale;
                let gap = f64::from(symbol.gap()) / scale;
                (size, size, f64::from(symbol.top()) / scale, gap)
            }
            Marker::String(_) => (
                f64::from(layout.full_width()) / scale,
                f64::from(metrics.line_height) / scale,
                -f64::from(metrics.baseline) / scale,
                0.0,
            ),
            Marker::Image { gap } => {
                let size = self.with(marker.node).final_layout().size;
                let size = frame.logical_size(size);
                let height = f64::from(size.height);
                let gap = f64::from(*gap) / scale;
                (f64::from(size.width), height, -height, gap)
            }
        };
        let geometry = self.final_layout();
        let inset = geometry.padding + geometry.border;
        let content = geometry.size - inset.sum_axes();
        let space = LineSpace::new(frame, frame.logical_size(content), (0.0, 0.0));
        let border_box = frame.logical_size(geometry.size);
        let inset = crate::node::line_sides(frame, inset);
        let rtl = (self.style()).is_some_and(|style| *style.groups.direction() == Direction::Rtl);
        let x = match rtl {
            true => f64::from(border_box.width - inset.left) + gap,
            false => -(width + gap + f64::from(inset.left)),
        };
        let baseline = self.element_data()?.marker_baseline.unwrap_or_default();
        let at = (x, f64::from(baseline) + top);
        Some((space, kurbo::Rect::from_origin_size(at, (width, height))))
    }

    /// The area of this list item's outside marker in its border-box space (CSS px)
    pub(crate) fn outside_marker_area(&self) -> Option<taffy::Rect<f32>> {
        self.in_border_box(self.outside_marker_place()?)
    }

    /// The area it takes hits in, in device pixels: as wide as it is and as high as its line
    pub(crate) fn outside_marker_target(&self) -> Option<taffy::Rect<f32>> {
        let (marker, layout) = self.outside_marker()?;
        let (space, mut place) = self.outside_marker_in_line()?;
        if !matches!(marker.marker, Marker::String(_)) {
            let line = layout.lines().next()?;
            let metrics = line.metrics();
            let scale = f64::from(layout.scale());
            let baseline = self.element_data()?.marker_baseline.unwrap_or_default();
            let top = f64::from(baseline) - f64::from(metrics.baseline) / scale;
            place.y0 = place.y0.min(top);
            place.y1 = (place.y1).max(top + f64::from(metrics.line_height) / scale);
        }
        let area = self.in_border_box(space.kurbo_rect_to_box(place))?;
        Some(area.map(|edge| edge * layout.scale()))
    }

    fn in_border_box(&self, at: kurbo::Rect) -> Option<taffy::Rect<f32>> {
        let geometry = self.final_layout();
        let left = geometry.padding.left + geometry.border.left;
        let top = geometry.padding.top + geometry.border.top;
        Some(taffy::Rect {
            left: left + at.x0 as f32,
            right: left + at.x1 as f32,
            top: top + at.y0 as f32,
            bottom: top + at.y1 as f32,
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
pub(crate) struct Struts(crate::maps::HashMap<u64, Vec<Strut>>);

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
    /// Puts the outside marker of a list item on the baseline of the first line in it, which goes
    /// down when the marker reaches higher above that (Blink's `UnpositionedListMarker`).
    ///
    /// A marker that finds no line box in the item's in-flow content (an empty item, or one holding
    /// only empty blocks or replaced blocks) sits on a line of its own at the top of the item's
    /// content box, and the item's content is at least as tall as that line, before its min and max
    /// sizes apply (Blink's `PositionListMarkerWithoutLineBoxes`; css-lists leaves it open,
    /// csswg-drafts#2418). Chrome 159 makes an empty `<li>` 20px tall in a 20px line height (padding
    /// around it), 74px at `line-height: normal` in 64px Go Mono, 20px around a 5px empty block and
    /// 30px around a 30px one, and keeps a `height` or `max-height` below it; a float in it does not
    /// count
    pub(super) fn place_marker(
        &mut self,
        node_id: taffy::NodeId,
        inputs: taffy::LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        use taffy::{CoreStyle as _, MaybeMath as _, MaybeResolve as _, ResolveOrZero as _};
        let id = crate::dom_node_id(node_id);
        if self.nodes[id].outside_marker().is_none() {
            return;
        }
        let perform = inputs.run_mode == taffy::RunMode::PerformLayout;
        // a box measured at a known height, or for its width, may not have laid out what it holds:
        // nothing to do
        let of_width = inputs.axis == taffy::RequestedAxis::Horizontal;
        if !perform && (of_width || inputs.known_dimensions.height.is_some()) {
            return;
        }
        let holds_a_line = self.holds_a_line_box(id);
        let Some((line, own)) = self.marker_line(id, holds_a_line) else {
            return;
        };
        let parent = inputs.parent_size;
        let style = self.child_layout_style(&self.nodes[id]);
        let padding = (style.padding()).resolve_or_zero(parent.width, super::resolve_calc_value);
        let border = (style.border()).resolve_or_zero(parent.width, super::resolve_calc_value);
        let inset = padding + border;
        // how far the content goes down, and where the baseline is then
        let first = output.baselines.first.filter(|_| holds_a_line);
        // (its baseline is where the axis of the blocks has it)
        let frame = self.frame();
        let central = self.central_baseline_of(id) / self.viewport.scale();
        let own = match LineSpace::is_upside_down(frame) {
            true => line - (own - central),
            false => own - central,
        };
        // (the line of the marker is cut off where that of the item is: `text-box-trim`)
        let own = first.map_or(own, |_| own - self.cut_of_first_line(id));
        // the block of the item that holds the line, and how far down in it that is: the margins and
        // the blocks before it have no part in how high the marker reaches
        let holder = first.and_then(|_| self.block_with_first_line(id));
        let within = holder.and_then(|holder| self.lines_in_items.get(&holder).copied());
        let inherent = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let resolved = (style.size().height)
            .maybe_resolve(parent.height, super::resolve_calc_value)
            .filter(|_| inherent);
        let definite = inputs.known_dimensions.height.or(resolved).is_some();
        // `align-content` moves the content after the marker has made room in it
        let align = taffy::BlockContainerStyle::align_content(&style);
        let moved = align.keyword() != taffy::AlignContentKeyword::Normal
            && (definite || !style.min_size().height.is_auto())
            && [-1.0, 1.0]
                .into_iter()
                .any(|free| taffy::compute_block_align_content_offset(align, free) != 0.0);
        let (down, baseline) = match first.map(|first| first - inset.top) {
            Some(first) if moved => (0.0, first),
            Some(first) => {
                let down = (own - within.unwrap_or(first)).max(0.0);
                (down, first + down)
            }
            None => (0.0, own),
        };
        let mut height = match holds_a_line {
            true => output.size.height + down,
            false => line + inset.vertical_axis_sum(),
        };
        if inherent {
            let box_sizing = match style.box_sizing() {
                taffy::BoxSizing::ContentBox => inset.sum_axes(),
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
        drop(style);
        if !definite && height > output.size.height {
            output.size.height = height;
            output.margins_can_collapse_through = false;
        }
        if down > 0.0 {
            for baseline in [&mut output.baselines.first, &mut output.baselines.last] {
                *baseline = baseline.map(|baseline| baseline + down);
            }
        }
        if first.is_none() {
            output.baselines = taffy::Baselines {
                first: Some(inset.top + own),
                last: Some(inset.top + own),
            };
        }
        if !perform {
            return;
        }
        if down > 0.0 {
            self.move_content_down(id, holder, down);
        }
        // (that of its letters, in the space of the lines)
        let marker = self.nodes[id]
            .outside_marker()
            .map(|(marker, _)| marker.node);
        let central = marker.map_or(0.0, |marker| self.central_baseline_of(marker));
        let baseline = crate::node::flow_shift(
            frame,
            taffy::Point {
                x: 0.0,
                y: baseline,
            },
        );
        let baseline = baseline.y + central / self.viewport.scale();
        if let Some(element) = self.nodes[id].element_data_mut()
            && element.marker_baseline != Some(baseline)
        {
            element.marker_baseline = Some(baseline);
            element.repaint();
        }
        self.size_marker_image(id);
    }

    /// The block of the list item `id` that its first line is in, if it has no lines of its own
    fn block_with_first_line(&self, id: NodeId) -> Option<NodeId> {
        if self.nodes[id].flags.is_inline_root() {
            return None;
        }
        let children = self.nodes[id].layout_children.borrow();
        let mut children = children.iter().flatten().copied();
        children.find(|&child| {
            self.is_in_flow(child) && self.holds_a_line_box.get(&child) == Some(&true)
        })
    }

    /// Notes how far down in `node_id`, a block in a list item with an outside marker, its first
    /// line is, for [`Self::place_marker`]
    pub(super) fn note_line_in_item(
        &mut self,
        node_id: taffy::NodeId,
        inputs: taffy::LayoutInput,
        output: &mut taffy::LayoutOutput,
    ) {
        // (its lines are not broken yet)
        if inputs.run_mode == taffy::RunMode::ComputeSize
            && inputs.axis == taffy::RequestedAxis::Horizontal
        {
            return;
        }
        let id = crate::dom_node_id(node_id);
        let parent = self.nodes[id].layout_parent.get();
        if parent.is_none_or(|parent| self.nodes[parent].outside_marker().is_none())
            || !self.holds_a_line_box(id)
        {
            return;
        }
        self.look_for_baselines(node_id, inputs, false, output);
        if let Some(first) = output.baselines.first {
            self.lines_in_items.insert(id, first);
        }
    }

    /// Moves the lines and the boxes in `id` that are in its flow down by `down`, from the box
    /// `first` on if there is one
    fn move_content_down(&mut self, id: NodeId, first: Option<NodeId>, down: f32) {
        let children = self.nodes[id].layout_children.borrow().clone();
        let mut children = children.into_iter().flatten().peekable();
        while first.is_some() && children.peek() != first.as_ref() && children.next().is_some() {}
        for child in children {
            let child = &mut self.nodes[child];
            if !child.is_out_of_flow() {
                child.unrounded_layout_mut().location.y += down;
            }
        }
        if let Some(text) = (self.nodes[id].element_data_mut())
            .and_then(|element| element.inline_layout_data.as_deref_mut())
        {
            text.block_offset += down;
        }
    }

    /// An outside marker that is an image is as large as the image
    fn size_marker_image(&mut self, item: NodeId) {
        let image = (self.nodes[item].outside_marker())
            .filter(|(marker, _)| matches!(marker.marker, Marker::Image { .. }))
            .map(|(marker, _)| marker.node);
        let Some(image) = image else {
            return;
        };
        let size = self.marker_image_size(image);
        let node = &mut self.nodes[image];
        node.unrounded_layout_mut().size = size;
        node.final_layout_mut().size = size;
    }

    fn marker_image_size(&mut self, image: NodeId) -> taffy::Size<f32> {
        let inputs = taffy::LayoutInput {
            known_dimensions: taffy::Size::NONE,
            parent_size: taffy::Size::NONE,
            known_dimensions_are_definite: taffy::Size {
                width: false,
                height: false,
            },
            available_space: taffy::Size {
                width: taffy::AvailableSpace::MaxContent,
                height: taffy::AvailableSpace::MaxContent,
            },
            sizing_mode: taffy::SizingMode::InherentSize,
            run_mode: taffy::RunMode::ComputeSize,
            axis: taffy::RequestedAxis::Both,
            vertical_margins_are_collapsible: taffy::Line::FALSE,
        };
        use taffy::LayoutPartialTree as _;
        self.compute_child_layout(crate::taffy_node_id(image), inputs)
            .size
    }

    /// The line (height, baseline below its top; CSS px) of the element's outside marker: the
    /// strut of its box (its font and `line-height`), and at `line-height: normal` its text on the
    /// same baseline too, as Blink counts a fallback font's height then only. In a line of the item
    /// only the baseline counts
    fn marker_line(&mut self, id: NodeId, in_line: bool) -> Option<(f32, f32)> {
        let (item, layout) = self.nodes[id].outside_marker()?;
        let (marker, node, scale) = (item.marker.clone(), item.node, layout.scale());
        let metrics = layout.lines().next().map(|line| {
            let metrics = line.metrics();
            (metrics.baseline / scale, metrics.line_height / scale)
        });
        if matches!(marker, Marker::Image { .. }) {
            // it stands on the baseline
            let size = self.marker_image_size(node);
            let height = self.frame().logical_size(size).height;
            let (baseline, line) = metrics.unwrap_or_default();
            let ascent = height.max(baseline);
            return Some((ascent + line - baseline, ascent));
        }
        if node != id || in_line || matches!(marker, Marker::Symbol(_)) {
            return metrics.map(|(baseline, line)| (line, baseline));
        }
        let normal = self.nodes[id].style().is_some_and(|s| {
            matches!(
                *s.groups.line_height(),
                acss::values::font::ComputedLineHeight::Normal
            )
        });
        let Some(strut) = self.strut_of(id) else {
            return metrics.map(|(baseline, line)| (line, baseline));
        };
        let text = metrics.unwrap_or(strut);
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
                let mut style = acss_to_parley::style(id, &styles, lang.as_deref(), scale);
                style.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
                crate::fonts::for_scale(&mut style, scale);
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
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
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
            doc.nodes[id].outside_marker_place()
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

    /// Content that `align-content` takes above its item's top is not pushed down for the marker,
    /// as in Chrome 159: 10px of text with margins of 10px and 5px in 5px, aligned at the end
    #[test]
    fn a_marker_leaves_content_where_align_content_put_it() {
        let doc = load(
            "<style>#l { height: 5px; margin-top: 40px; align-content: unsafe end } \
             #c { margin: 10px 0 5px; line-height: 10px }</style>\
             <ul style='display: flow-root'><li id=l><div id=c>a</div></li></ul>",
        );
        assert_eq!(boxes(&doc, &["l", "c"]), vec![(40.0, 5.0), (30.0, 10.0)]);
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
            "<style>.big {{ font-size: 30px }} li {{ list-style-type: decimal }}</style>\
             <div id=w><ul>{items}</ul></div>"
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
                        .map(|text| text.text.starts_with(['\u{fffc}', '1']))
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

    /// An outside marker takes hits over the whole height of its line, whatever the size of its
    /// symbol, as in Chrome 159
    #[test]
    fn an_outside_marker_takes_hits_all_along_its_line() {
        let doc = load("<ul id=u><li id=l style='line-height: 60px; height: 80px'>a</ul>");
        let place = doc.nodes[doc.get_element_by_id("l").unwrap()].outside_marker_place();
        let x = 40.0 + place.unwrap().center().x as f32;
        let at = |x, y| {
            let hit = doc.hit(x, y).unwrap().node_id;
            [doc.get_element_by_id("u"), doc.get_element_by_id("l")].map(|id| id == Some(hit))
        };
        let [list, item] = [[true, false], [false, true]];
        let hits = [(x, 1.0), (x, 30.0), (x, 59.0), (x, 61.0), (10.0, 30.0)];
        assert_eq!(hits.map(|(x, y)| at(x, y)), [item, item, item, list, list]);
    }

    /// Chrome 159: what makes room for the marker is how high the first line is in its block of the
    /// item; the block's margin and the blocks before it do not count, and stay where they are. The
    /// same after the item was in the flow
    #[test]
    fn the_marker_makes_room_in_the_block_with_the_first_line() {
        let small = "font-size: 10px; line-height: 10px";
        for (inner, top, height) in [
            ("<p id=p style='margin: -5px 0'>a</p>".into(), -5.0, 10.0),
            (format!("<p id=p style='margin-top: 3px; {small}'>a</p>"), 11.0, 21.0),
            (format!("<div style='height: 3px'></div><p id=p style='{small}'>a</p>"), 11.0, 21.0),
            ("<p id=p style='display: flex; margin-top: -4px'><i>a</i></p>".into(), -4.0, 16.0),
            (
                "<p id=p style='overflow: hidden'><b style='display: block; margin: -5px'></b>a</p>".into(),
                5.0,
                20.0,
            ),
        ] {
            for before in ["absolute", "static"] {
                let mut doc = load(&format!(
                    "<style>p {{ margin: 0 }}</style><ul><li id=a style='position: {before}'>{inner}</li></ul>"
                ));
                let [a, p] = ["a", "p"].map(|id| doc.get_element_by_id(id).unwrap());
                doc.mutate().set_style_property(a, "position", "absolute");
                doc.resolve(0.0);
                let got = (
                    doc.nodes[p].final_layout().location.y,
                    doc.nodes[a].final_layout().size.height,
                );
                assert_eq!(got, (top, height), "{before} {inner}");
            }
        }
    }

    /// The lines of a box on a line of the item, or of one out of the flow, are not that line
    #[test]
    fn what_is_on_the_line_of_the_marker_makes_no_room_for_it() {
        let small = "font-size: 5px; line-height: 5px; height: 9px";
        for inner in [
            format!("a<b style='display: inline-flex; vertical-align: top; {small}'>b</b>"),
            format!("<b style='display: inline-block; vertical-align: top; {small}'>b</b>a"),
            #[cfg(feature = "floats")]
            format!("<div style='float: right; {small}'>b</div><p style='margin: 0'>a</p>"),
            format!("<div style='position: absolute; {small}'>b</div><p style='margin: 0'>a</p>"),
        ] {
            let doc = load(&format!("<ul><li id=a>{inner}</ul>"));
            assert_eq!(boxes(&doc, &["a"])[0].1, 20.0, "{inner}");
        }
    }

    /// The marker is on the first line in the item, whatever empty scroll containers (an `<hr>` is
    /// one) are before it: Chrome 159 puts nothing in their place
    #[test]
    fn an_empty_scroll_container_has_no_line_for_the_marker() {
        let doc = load(
            "<ul><li id=a><hr>a</ul><ul><li id=b><div class=n style='overflow: hidden'></div>a</ul>\
             <ul><li id=c><div><div class=n style='overflow: auto'></div></div>a</ul>",
        );
        let heights = boxes(&doc, &["a", "b", "c"]).into_iter().map(|b| b.1);
        assert_eq!(heights.collect::<Vec<_>>(), [30.0, 30.0, 30.0]);
    }

    /// Chrome 159
    #[test]
    fn what_has_no_room_beside_an_inside_marker_is_on_the_next_line() {
        let doc = load(
            "<style>li { list-style-position: inside }</style><ul style='width: 50px; padding: 0'>\
             <li id=a><i style='display: inline-block; width: 40px; height: 5px'></i></li>\
             <li id=b><i style='display: inline-block; width: 10px; height: 5px'></i></li>\
             <li id=c>abcdefgh</li><li id=d style='white-space: nowrap'>abcdefgh</li></ul>",
        );
        let heights = boxes(&doc, &["a", "b", "c", "d"]).into_iter().map(|b| b.1);
        assert_eq!(heights.collect::<Vec<_>>(), [40.0, 20.0, 40.0, 20.0]);
    }
}
