//! acrender: ink overflow, the area a box and what it holds may paint: its border box, grown by
//! its outset box shadows and outline, its text grown by glyph ink, decorations and text shadows,
//! and the ink of its children. Effect layers (`opacity`, `filter`) are bounded by it, as Chrome
//! bounds a paint layer by its ink overflow rather than its border box.
//!
//! Glyph ink is not measured: a run's glyphs and decorations are taken to stay within one em of
//! its piece of the line (its advance across, the line box down), as most fonts' do.

use std::collections::HashMap;

use acss::ComputedStyle;
use acss::properties::keywords::{BorderStyle, OutlineStyle};
use acss::values::border_image::SideOf;
use acss::values::decoration::ThicknessOf;
use acss::values::effects::ComputedFilterFunction;
use acss::values::image::ImageOf;
use acss::values::length::ComputedMargin;
use acss::values::outline::ComputedOutlineOffset;
use acss::values::text::TextDecorationInsetOf;
use kurbo::Rect;

use crate::node::TextLayout;
use crate::traits::node_id::NodeId;
use crate::tree::NodeTree;

/// How far ink reaches past a rect on each side (CSS px, zoomed)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Outsets {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Outsets {
    /// The same reach on every side
    pub fn all(v: f64) -> Self {
        Self {
            left: v,
            top: v,
            right: v,
            bottom: v,
        }
    }

    /// The farther reach of the two on each side
    pub fn max(self, o: Self) -> Self {
        Self {
            left: self.left.max(o.left),
            top: self.top.max(o.top),
            right: self.right.max(o.right),
            bottom: self.bottom.max(o.bottom),
        }
    }

    /// The reach of `self` and, past it, of `o` (ink of ink: a shadow of grown glyphs)
    pub fn add(self, o: Self) -> Self {
        Self {
            left: self.left + o.left,
            top: self.top + o.top,
            right: self.right + o.right,
            bottom: self.bottom + o.bottom,
        }
    }

    /// These, of a box of the page, as its lines in `frame` have them
    fn in_lines(self, frame: acss_taffy::Frame) -> Self {
        let sides = taffy::Rect {
            left: self.left,
            right: self.right,
            top: self.top,
            bottom: self.bottom,
        };
        let sides = crate::node::line_sides(frame, sides);
        Self {
            left: sides.left,
            right: sides.right,
            top: sides.top,
            bottom: sides.bottom,
        }
    }

    /// `rect` grown by these outsets, `scale` times (device px of a CSS px)
    pub fn grow(self, rect: Rect, scale: f64) -> Rect {
        Rect::new(
            rect.x0 - self.left * scale,
            rect.y0 - self.top * scale,
            rect.x1 + self.right * scale,
            rect.y1 + self.bottom * scale,
        )
    }

    /// The reach of a shadow `(x, y)` away, blurred `reach` and spread `spread` (outsets of a
    /// rect that, moved and grown so, the shadow stays in), never inward
    fn shadow(x: f64, y: f64, reach: f64) -> Self {
        Self {
            left: (reach - x).max(0.0),
            top: (reach - y).max(0.0),
            right: (reach + x).max(0.0),
            bottom: (reach + y).max(0.0),
        }
    }
}

/// How far a box's own painting reaches past its border box: its outset box shadows (offset,
/// spread and blur, as far as acrender draws a blur), its outline (offset and width) and its border
/// image (`border-image-outset`)
pub fn box_outsets(style: &ComputedStyle) -> Outsets {
    let g = &style.groups;
    let zoom = style.effective_zoom() as f64;
    let mut outsets = Outsets::default();
    for shadow in g.box_shadow().0.iter().filter(|s| !s.inset) {
        let reach = (shadow.spread.unwrap_or(0.0) as f64 + shadow.blur as f64 * 2.5) * zoom;
        outsets = outsets.max(Outsets::shadow(
            shadow.x as f64 * zoom,
            shadow.y as f64 * zoom,
            reach,
        ));
    }
    if !matches!(g.outline_style(), OutlineStyle::None) {
        let width = g.outline_width().0 as f64 * zoom;
        let offset = match *g.outline_offset() {
            ComputedOutlineOffset::Px(px) => px as f64 * zoom,
            ComputedOutlineOffset::Inset => -width,
        };
        // (`outline-style: auto`, a focus ring, reaches past the offset by two thirds of a 3px
        // ring in whole device pixels, Blink's `OutlineOutsetExtent`: within 3px zoomed, and 2
        // device px when zoomed out, the ring's least)
        let reach = match g.outline_style() {
            OutlineStyle::Auto => offset.max(0.0) + (3.0 * zoom).max(2.0),
            _ => offset + width,
        };
        outsets = outsets.max(Outsets::all(reach.max(0.0)));
    }
    if !matches!(g.border_image_source(), ImageOf::None) {
        let sides = [
            (g.border_top_style(), g.border_top_width()),
            (g.border_right_style(), g.border_right_width()),
            (g.border_bottom_style(), g.border_bottom_width()),
            (g.border_left_style(), g.border_left_width()),
        ];
        let [top, right, bottom, left] = [0, 1, 2, 3].map(|side| {
            let (border, width) = sides[side];
            let width = match *border {
                BorderStyle::None | BorderStyle::Hidden => 0.0,
                _ => f64::from(width.0),
            };
            let outset = match &g.border_image_outset().0[side] {
                SideOf::Number(number) => f64::from(*number) * width,
                SideOf::Length(length) => f64::from(length.resolve(0.0)),
                SideOf::Auto => 0.0,
            };
            // (it goes to whole pixels)
            if outset > 0.0 {
                outset * zoom + 1.0
            } else {
                0.0
            }
        });
        outsets = outsets.max(Outsets {
            left,
            top,
            right,
            bottom,
        });
    }
    outsets
}

/// How far the functions of `filter` spread what they are given, `zoom` px to one of theirs
/// (acde-scene `Filter::expansion`). What a `url()` does is not known here
pub fn filter_outsets(style: &acss::properties::Groups, zoom: f64) -> Outsets {
    let px = |length: f32| f64::from(length) * zoom;
    let reach = |filter: &ComputedFilterFunction| match filter {
        ComputedFilterFunction::Blur(deviation) => Outsets::all(3.0 * px(*deviation)),
        ComputedFilterFunction::DropShadow(shadow) => {
            Outsets::shadow(px(shadow.x), px(shadow.y), 3.0 * px(shadow.blur))
        }
        _ => Outsets::default(),
    };
    let filters = style.filter().0.iter().map(reach);
    filters.fold(Outsets::default(), Outsets::add)
}

/// Whether `filter` refers to a `<filter>`
pub fn refers_to_filter(style: &acss::properties::Groups) -> bool {
    let mut filters = style.filter().0.iter();
    filters.any(|f| matches!(f, ComputedFilterFunction::Url(_)))
}

/// Whether the ink of what `node` holds stops at its box: it clips its overflow (`overflow` other
/// than `visible`) or contains its paint (`contain: paint`, which a non-atomic inline does not
/// take), as Chrome's ink overflow stops at an overflow clip
pub(crate) fn clips_ink(node: &crate::Node) -> bool {
    node.clips_overflow()
        || (!node.is_non_atomic_inline()
            && node.style().is_some_and(|style| style.containment().paint))
}

/// Whether a box in `style` draws an outline (`outline-style: auto` draws a focus ring, whatever
/// the width)
pub fn draws_outline(style: &ComputedStyle) -> bool {
    let g = &style.groups;
    match *g.outline_style() {
        OutlineStyle::None => false,
        OutlineStyle::Auto => true,
        _ => g.outline_width().0 > 0.0,
    }
}

/// The ink of an inline root's lines (see [`text_ink`])
pub(crate) struct TextInk {
    /// All of it
    pub lines: Option<Rect>,
    /// What the lines take, which a box's scrollable overflow holds: each run's advance across and
    /// its line box down, and each edge of an inline element likewise (moved as their spans are)
    pub extent: Option<Rect>,
    /// What each positioned span draws in its layer
    pub layers: HashMap<NodeId, Rect>,
    /// Whether an inline element in the lines draws an outline
    pub outlines: bool,
    /// How far what is drawn of a line reaches over it and under it, the farthest of any
    pub past_line: (f64, f64),
}

/// How wide the outlines of the glyphs are drawn, half of it inside them (CSS px)
fn text_stroke_width(style: &ComputedStyle) -> f32 {
    style.groups._webkit_text_stroke_width().0 * style.effective_zoom()
}

/// How far the ink of a run of text in `style` reaches past its piece of the line (its advance,
/// the line box): its glyphs and decorations within one em, more for an explicit underline offset
/// or thickness, and its text shadows (offset, and blur as far as acrender draws it). `along` is how long
/// all the lines are together, for a decoration line that is longer than its text by a part of that
pub fn text_outsets(style: &ComputedStyle, along: f64) -> Outsets {
    let g = &style.groups;
    let zoom = style.effective_zoom();
    let em = (g.font_size().px * zoom) as f64;
    let mut glyphs = Outsets::all(em);
    let offset = match g.text_underline_offset() {
        ComputedMargin::Lp(lp) => lp.zoomed(zoom).resolve(em as f32).abs() as f64,
        ComputedMargin::Auto => 0.0,
    };
    let thickness = match g.text_decoration_thickness() {
        ThicknessOf::Length(lp) => lp.zoomed(zoom).resolve(em as f32).abs() as f64,
        _ => 0.0,
    };
    glyphs.top += offset + thickness;
    glyphs.bottom += offset + thickness;
    if let TextDecorationInsetOf::Sides(start, end) = g.text_decoration_inset() {
        let beyond = [start, end]
            .map(|inset| -inset.zoomed(zoom).resolve(along as f32))
            .into_iter()
            .fold(0.0, f32::max) as f64;
        glyphs.left += beyond;
        glyphs.right += beyond;
    }
    // (its corners reach as far as its width twice over: they are cut off at a miter of 4)
    glyphs = glyphs.add(Outsets::all(f64::from(text_stroke_width(style)) * 2.0));
    let mut outsets = glyphs;
    for shadow in g.text_shadow().0.iter() {
        let reach = shadow.blur as f64 * zoom as f64 * 1.5;
        let moved = crate::node::line_shift(
            acss_taffy::Frame(style.axes),
            taffy::Point {
                x: shadow.x * zoom,
                y: shadow.y * zoom,
            },
        );
        let shadow = Outsets::shadow(moved.x.into(), moved.y.into(), reach);
        outsets = outsets.max(glyphs.add(shadow));
    }
    outsets
}

/// The ink of the lines of an inline root (CSS px, from the top left of its content box above its
/// first line, as [`SpanLayers::bounds`](crate::node::SpanLayers::bounds)): all of it, and what
/// each of its positioned spans draws in its layer (the spans in it included, as their bounds).
/// A run reaches as far as its own text does and as the boxes of the inline elements it is in do
/// (their padding, border, shadows and outline; an edge of an element, as far as its box does).
/// `basis` is the root's content width (CSS px), which percentages of padding are of. The ink of
/// the layers is put in `layers`, emptied first, whose room it takes again.
///
/// It goes through what the elements take of the lines ([`TextLayout::pieces`]), not the lines'
/// glyph runs, which inline layout went through as it broke them.
pub(crate) fn text_ink(
    nodes: &NodeTree,
    root_id: NodeId,
    text: &TextLayout,
    basis: f32,
    mut layers: HashMap<NodeId, Rect>,
) -> TextInk {
    let mut all: Option<Rect> = None;
    let mut extent: Option<Rect> = None;
    layers.clear();
    // the reach of the boxes each inline element is in, itself included, up to the root
    let mut boxes: HashMap<NodeId, Outsets> = HashMap::new();
    let basis = basis as f64;
    let scale = text.layout.scale() as f64;
    let mut outlines = false;
    let mut past_line = (0.0_f64, 0.0_f64);
    // the ink of the layer the last pieces are in, put in `layers` when a piece is in another
    let mut open: Option<(NodeId, Rect)> = None;
    // (an element's reach, shift and layer are the same for each of its items, and the rects below
    // move monotonically with an item's bounds, so a piece's rects are the bounds of its items')
    let root = nodes.get(root_id);
    // (how long all the lines are together, for lines that are longer than their text by a part of that)
    let lengths = text.layout.lines().map(|line| line.metrics().advance);
    let along = f64::from(lengths.sum::<f32>()) / scale;
    let lines_around = root.and_then(|root| root.outsets_of_decorations_around(along));
    for piece in &text.pieces {
        let Some(style) = nodes.get(piece.node).and_then(|node| node.style()) else {
            continue;
        };
        let mut reach = inline_boxes(
            nodes,
            (root_id, piece.node),
            basis,
            &mut boxes,
            &mut outlines,
        );
        if piece.run {
            reach = reach.max(text_outsets(style, along));
            reach = lines_around.map_or(reach, |lines| reach.max(lines));
        }
        let (layer, shift) = text.placement(root_id, piece);
        let down = f64::from(shift.y);
        past_line.0 = past_line.0.max(reach.top - down);
        past_line.1 = past_line.1.max(reach.bottom + down);
        let piece = Rect::new(
            piece.x0 as f64 / scale + shift.x as f64,
            piece.top as f64 / scale + shift.y as f64,
            piece.x1 as f64 / scale + shift.x as f64,
            piece.bottom as f64 / scale + shift.y as f64,
        );
        extent = Some(extent.map_or(piece, |e| e.union(piece)));
        let rect = reach.grow(piece, 1.0);
        all = Some(all.map_or(rect, |a| a.union(rect)));
        open = match (open, layer) {
            (Some((at, ink)), Some(layer)) if at == layer => Some((at, ink.union(rect))),
            (open, layer) => {
                if let Some((at, ink)) = open {
                    add_ink(&mut layers, at, ink);
                }
                layer.map(|layer| (layer, rect))
            }
        };
    }
    if let Some((at, ink)) = open {
        add_ink(&mut layers, at, ink);
    }
    // a span's layer holds the layers of the positioned spans in it, where they would be without
    // their own offsets (innermost first, as `span_layer_bounds`)
    for &(span, _) in text.span_layers.spans.iter().rev() {
        let (Some(&outer), Some(&inner)) = (text.span_layers.outer.get(&span), layers.get(&span))
        else {
            continue;
        };
        let (from, to) = (text.laid_shift_of(span), text.laid_shift_of(outer));
        let moved = inner + kurbo::Vec2::new((to.x - from.x) as f64, (to.y - from.y) as f64);
        add_ink(&mut layers, outer, moved);
    }
    TextInk {
        lines: all,
        extent,
        layers,
        outlines,
        past_line,
    }
}

/// Adds `ink` to the ink of the layer `at` in `layers`
fn add_ink(layers: &mut HashMap<NodeId, Rect>, at: NodeId, ink: Rect) {
    layers
        .entry(at)
        .and_modify(|r| *r = r.union(ink))
        .or_insert(ink);
}

/// How far the boxes of the inline elements from `id` up to (not including) the inline root
/// `root_id` reach past a run or an edge in them: each one's content area (within one em of the
/// line), vertical padding and border, and past those its box outsets, the farthest of them.
/// Memoised in `boxes` along the way up, so that a root's lines cost one walk of its inline
/// elements however deep they nest (but for the elements right in the root, one step up from
/// anything in them); `outlines` is set when one of them draws an outline.
fn inline_boxes(
    nodes: &NodeTree,
    (root_id, id): (NodeId, NodeId),
    basis: f64,
    boxes: &mut HashMap<NodeId, Outsets>,
    outlines: &mut bool,
) -> Outsets {
    let mut path: smallvec::SmallVec<[NodeId; 8]> = smallvec::SmallVec::new();
    let mut walk = Some(id);
    let mut above = Outsets::default();
    while let Some(at) = walk.filter(|&at| at != root_id) {
        if let Some(&known) = boxes.get(&at) {
            above = known;
            break;
        }
        let Some(node) = nodes.get(at) else {
            break;
        };
        if !node.is_non_atomic_inline() {
            break;
        }
        path.push(at);
        walk = node.parent;
    }
    for &at in path.iter().rev() {
        let own = nodes[at].style().map_or(Outsets::default(), |style| {
            let g = &style.groups;
            let zoom = style.effective_zoom();
            let lp = |l: &acss::values::calc::ComputedLp| {
                l.zoomed(zoom).resolve(basis as f32).max(0.0) as f64
            };
            let border = |w: f32, s: &BorderStyle| match s {
                BorderStyle::None | BorderStyle::Hidden => 0.0,
                _ => (w * zoom) as f64,
            };
            let em = (g.font_size().px * zoom) as f64;
            *outlines |= draws_outline(style);
            let frame = acss_taffy::Frame(style.axes);
            let sides = crate::node::line_sides(
                frame,
                taffy::Rect {
                    left: lp(g.padding_left())
                        + border(g.border_left_width().0, g.border_left_style()),
                    right: lp(g.padding_right())
                        + border(g.border_right_width().0, g.border_right_style()),
                    top: lp(g.padding_top()) + border(g.border_top_width().0, g.border_top_style()),
                    bottom: lp(g.padding_bottom())
                        + border(g.border_bottom_width().0, g.border_bottom_style()),
                },
            );
            let edges = Outsets {
                left: 0.0,
                right: 0.0,
                top: em + sides.top,
                bottom: em + sides.bottom,
            };
            edges.add(box_outsets(style).in_lines(frame))
        });
        above = above.max(own);
        if nodes[at].parent != Some(root_id) {
            boxes.insert(at, above);
        }
    }
    above
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    fn load(html: &str, scale: f32) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, scale, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn ink(doc: &BaseDocument, name: &str) -> kurbo::Rect {
        *doc.nodes[doc.get_element_by_id(name).unwrap()].ink_overflow()
    }

    /// A box's ink is its border box grown by its outset shadows (offset, spread, blur) and its
    /// outline (offset, width), in device pixels; an inset shadow adds nothing
    #[test]
    fn a_boxs_ink_holds_its_shadows_and_outline() {
        let html = "<style>body { margin: 0 } div { width: 100px; height: 20px }</style>\
            <div id=s style='box-shadow: 0 30px 0 red, inset 0 90px red'></div>\
            <div id=b style='box-shadow: -10px 0 2px 3px red'></div>\
            <div id=o style='outline: 4px solid red; outline-offset: 10px'></div>\
            <div id=i style='outline: 4px solid red; outline-offset: -10px'></div>\
            <div id=n style='outline: 4px none red'></div>";
        let doc = load(html, 2.0);
        assert_eq!(ink(&doc, "s"), kurbo::Rect::new(0.0, 0.0, 200.0, 100.0));
        // 3px spread and 2px blur (drawn to 2.5 times the blur) past 10px to the left
        assert_eq!(ink(&doc, "b"), kurbo::Rect::new(-36.0, -16.0, 200.0, 56.0));
        assert_eq!(ink(&doc, "o"), kurbo::Rect::new(-28.0, -28.0, 228.0, 68.0));
        assert_eq!(ink(&doc, "i"), kurbo::Rect::new(0.0, 0.0, 200.0, 40.0));
        assert_eq!(ink(&doc, "n"), kurbo::Rect::new(0.0, 0.0, 200.0, 40.0));
    }

    /// A box holds what the filters of its children spread: past them, in their own space, and as
    /// far as the region of a `<filter>`
    #[test]
    fn a_boxs_ink_holds_what_its_childrens_filters_spread() {
        let html = "<style>body { margin: 0 } div { width: 100px } p { margin: 0; height: 20px }</style>\
            <div id=b><p id=c style='filter: blur(2px) drop-shadow(10px 0 1px red)'></p></div>\
            <div id=t><p style='filter: blur(2px); transform: scale(2); transform-origin: 0 0'></p></div>\
            <div id=u><p style='filter: url(#f)'></p></div>\
            <svg width=0 height=0><filter id=f x=-1 y=-1 width=3 height=3><feGaussianBlur stdDeviation=1 /></filter></svg>";
        let mut doc = load(html, 2.0);
        assert_eq!(ink(&doc, "b"), kurbo::Rect::new(-12.0, -18.0, 238.0, 58.0));
        assert_eq!(ink(&doc, "c"), kurbo::Rect::new(0.0, 0.0, 200.0, 40.0));
        assert_eq!(ink(&doc, "t"), kurbo::Rect::new(-24.0, -24.0, 424.0, 104.0));
        if cfg!(feature = "svg") {
            assert_eq!(ink(&doc, "u"), kurbo::Rect::new(-200.0, -40.0, 400.0, 80.0));
        }
        let c = doc.get_element_by_id("c").unwrap();
        doc.mutate().set_style_property(c, "filter", "blur(5px)");
        doc.resolve(0.0);
        assert_eq!(ink(&doc, "b"), kurbo::Rect::new(-30.0, -30.0, 230.0, 70.0));
    }

    /// A box holds its children's ink and its lines': its text grown by an em, and its text
    /// shadows past that; a positioned span's layer gets the ink of what it draws
    #[test]
    fn a_boxs_ink_holds_its_childrens_and_its_texts() {
        let html = "<style>body { margin: 0; font: 16px/20px monospace } div { width: 200px }</style>\
            <div id=p><div id=c style='height: 10px; box-shadow: 0 50px red'></div></div>\
            <div id=t style='height: 20px'>aaaa <span id=s style='position: relative; \
            text-shadow: 0 40px 0 red'>bb</span></div>";
        let doc = load(html, 1.0);
        assert_eq!(ink(&doc, "p").y1, 60.0);
        let t = ink(&doc, "t");
        assert_eq!((t.x0, t.y0, t.y1), (-16.0, -16.0, 20.0 + 16.0 + 40.0));
        let text = doc.nodes[doc.get_element_by_id("t").unwrap()]
            .element_data()
            .and_then(|e| e.inline_layout_data.as_deref())
            .unwrap();
        let span = doc.get_element_by_id("s").unwrap();
        let layer = text.span_layers.ink[&span];
        let bounds = text.span_layers.bounds[&span];
        assert_eq!(layer.y1, bounds.bottom as f64 + 16.0 + 40.0);
        assert_eq!(layer.x0, bounds.left as f64 - 16.0);
    }

    /// A box laid out again with no damage of its own and the same box (an inline block as wide as
    /// its text in a container made wider) has the ink of its positioned spans' layers worked out
    /// again with its overflow
    #[test]
    fn a_box_laid_out_again_the_same_keeps_its_span_layers_ink() {
        let html = "<style>body { margin: 0; font: 16px/20px monospace }</style>\
            <div id=w style='width: 500px'><div id=b style='display: inline-block'>aaaa \
            <span id=s style='position: relative; text-shadow: 0 40px 0 red'>bb</span></div></div>";
        let mut doc = load(html, 1.0);
        let layer = |doc: &BaseDocument| {
            let text = doc.nodes[doc.get_element_by_id("b").unwrap()]
                .element_data()
                .and_then(|e| e.inline_layout_data.as_deref())
                .unwrap();
            text.span_layers
                .ink
                .get(&doc.get_element_by_id("s").unwrap())
                .copied()
        };
        let before = layer(&doc).expect("the span's layer has ink");
        let w = doc.get_element_by_id("w").unwrap();
        doc.mutate().set_style_property(w, "width", "600px");
        doc.resolve(0.0);
        assert_eq!(layer(&doc), Some(before));
    }

    /// The ink of the layer of the span `s` in the box of lines `b`, its bounds, and `b`'s ink
    /// overflow on the page `html` once `property` of `target` is set to `value`: they are those
    /// of the page `changed`, loaded so
    fn span_ink_after(html: &str, changed: &str, (target, property, value): (&str, &str, &str)) {
        let layers = |doc: &BaseDocument| {
            let b = doc.get_element_by_id("b").unwrap();
            let text = doc.nodes[b]
                .element_data()
                .and_then(|e| e.inline_layout_data.as_deref())
                .unwrap();
            let span = doc.get_element_by_id("s").unwrap();
            (
                text.span_layers.ink.get(&span).copied(),
                text.span_layers.bounds[&span],
                *doc.nodes[b].ink_overflow(),
            )
        };
        let mut doc = load(html, 1.0);
        let before = layers(&doc);
        let id = doc.get_element_by_id(target).unwrap();
        doc.mutate().set_style_property(id, property, value);
        doc.resolve(0.0);
        let after = layers(&doc);
        let fresh = layers(&load(changed, 1.0));
        assert_ne!(before.1, fresh.1, "the change moves the span");
        assert_eq!(after, fresh);
    }

    /// A container a fraction of a pixel wider (300.3px to 300.4px) rounds to the same box for
    /// the box of lines in it, which breaks its lines elsewhere: its span layer's ink and its own
    /// ink overflow follow them
    #[test]
    fn a_span_layers_ink_follows_lines_broken_elsewhere_in_the_same_box() {
        let page = |width: &str| {
            format!(
                "<style>body {{ margin: 0; font: 16px/20px monospace }}</style>\
                 <div id=w style='width: {width}'><div id=b style='word-spacing: 2.7px'>\
                 aaaaaaaaaaaaaaa <span id=s style='position: relative; text-shadow: 0 9px red'>\
                 bbbbbbbbbbbbbbb</span> c</div></div>"
            )
        };
        span_ink_after(
            &page("300.3px"),
            &page("300.4px"),
            ("w", "width", "300.4px"),
        );
    }

    /// A positioned span and the outlined element in it wrapped onto more lines by a narrower
    /// container (the pieces of the lines are taken again as they are broken again, one piece
    /// going over several lines): the span's layer, its ink and the box's ink are those of the
    /// page loaded at that width
    #[test]
    fn a_span_wrapped_onto_more_lines_has_the_ink_of_its_new_lines() {
        let page = |width: &str| {
            format!(
                "<style>body {{ margin: 0; font: 16px/20px monospace }}</style>\
                 <div id=w style='width: {width}'><div id=b>aa <span id=s style='position: \
                 relative; opacity: .5; text-shadow: 3px 9px red'>bb cc <b style='outline: 2px \
                 solid red'>dd ee ff</b> gg hh</span> ii</div></div>"
            )
        };
        span_ink_after(&page("400px"), &page("60px"), ("w", "width", "60px"));
    }

    /// The lines of a block holding a block are an anonymous block's, which is no element's
    /// parent: a shadow given to a span on them (no layout) grows the anonymous block's ink, its
    /// span layer's and the block's, as on a page loaded with it
    #[test]
    fn a_shadow_on_a_span_of_an_anonymous_blocks_lines_grows_their_ink() {
        let page = |span: &str, shadow: &str| {
            format!(
                "<style>body {{ margin: 0; font: 16px/20px monospace }}</style>\
                 <div id=b>aa <span id=s style='{span}text-shadow: {shadow}'>bb cc</span> dd\
                 <div>block</div></div>"
            )
        };
        let ink_of = |doc: &BaseDocument| {
            let b = doc.get_element_by_id("b").unwrap();
            let s = doc.get_element_by_id("s").unwrap();
            let lines = doc.nodes[b].anonymous_blocks[0];
            let text = doc.nodes[lines]
                .element_data()
                .and_then(|e| e.inline_layout_data.as_deref())
                .expect("the anonymous block holds the lines");
            (
                *doc.nodes[b].ink_overflow(),
                *doc.nodes[lines].ink_overflow(),
                text.span_layers.ink.get(&s).copied(),
            )
        };
        for span in ["", "position: relative; opacity: .5; "] {
            let mut doc = load(&page(span, "0 9px red"), 1.0);
            let s = doc.get_element_by_id("s").unwrap();
            doc.mutate()
                .set_style_property(s, "text-shadow", "0 60px red");
            doc.resolve(0.0);
            let fresh = ink_of(&load(&page(span, "0 60px red"), 1.0));
            // (the shadow of the glyphs of the line at 0 to 20px, a font size around them, 60px
            // down: Chrome paints it from 64 to 76px)
            assert_eq!(fresh.0.y1, 96.0, "{span}");
            assert_eq!(fresh.2.is_some(), !span.is_empty(), "{span}");
            assert_eq!(ink_of(&doc), fresh, "{span}");
        }
    }

    /// So too for a span in a span, in a `display: contents` element or for a `::before` on an
    /// anonymous block's lines, and for a span whose text shadow it inherits from the span it is in
    #[test]
    fn a_shadow_in_an_anonymous_blocks_lines_grows_their_ink() {
        let pages = [
            "<b>aa <span id=s>bb</span></b>",
            "<b id=s>aa <span>bb</span></b>",
            "<i style='display: contents'>aa <span id=s>bb</span></i>",
            "<span id=s>bb</span>",
        ];
        for inner in pages {
            let page = |on: bool| {
                format!(
                    "<style>body {{ margin: 0; font: 16px/20px monospace }} #s::before {{ \
                     content: 'cc' }} .on {{ text-shadow: 0 60px red }} .on::before {{ \
                     text-shadow: 0 60px red }}</style><div id=b>{} dd<div>block</div></div>",
                    match on {
                        true => inner.replacen("id=s", "id=s class=on", 1),
                        false => inner.to_string(),
                    }
                )
            };
            let ink_of = |doc: &BaseDocument| {
                let b = doc.get_element_by_id("b").unwrap();
                let lines = doc.nodes[b].anonymous_blocks[0];
                (
                    *doc.nodes[b].ink_overflow(),
                    *doc.nodes[lines].ink_overflow(),
                )
            };
            let mut doc = load(&page(false), 1.0);
            let s = doc.get_element_by_id("s").unwrap();
            doc.mutate().set_attribute(
                s,
                markup5ever::QualName::new(
                    None,
                    markup5ever::ns!(),
                    markup5ever::local_name!("class"),
                ),
                "on",
            );
            doc.resolve(0.0);
            let fresh = ink_of(&load(&page(true), 1.0));
            assert_eq!(fresh.0.y1, 96.0, "{inner}");
            assert_eq!(ink_of(&doc), fresh, "{inner}");
        }
    }

    /// An inline block on an anonymous block's lines is a box of the anonymous block: a shadow
    /// given to it (no layout) grows the anonymous block's ink and the block's
    #[test]
    fn a_shadow_on_an_inline_block_of_an_anonymous_blocks_lines_grows_their_ink() {
        let page = |shadow: &str| {
            format!(
                "<style>body {{ margin: 0; font: 16px/20px monospace }}</style>\
                 <div id=b>aa <i id=s style='display: inline-block; box-shadow: {shadow}'>bb</i>\
                 <div>block</div></div>"
            )
        };
        let ink_of = |doc: &BaseDocument| {
            let b = doc.get_element_by_id("b").unwrap();
            let lines = doc.nodes[b].anonymous_blocks[0];
            (
                *doc.nodes[b].ink_overflow(),
                *doc.nodes[lines].ink_overflow(),
            )
        };
        let mut doc = load(&page("0 9px red"), 1.0);
        let s = doc.get_element_by_id("s").unwrap();
        doc.mutate()
            .set_style_property(s, "box-shadow", "0 60px red");
        doc.resolve(0.0);
        let fresh = ink_of(&load(&page("0 60px red"), 1.0));
        // (the inline block's box, 60px down: Chrome paints it from 60 to 80px)
        assert_eq!(fresh.0.y1, 80.0);
        assert_eq!(ink_of(&doc), fresh);
    }

    /// A box that clips its overflow (or contains its paint) has its own ink only, its border box
    /// grown by its shadows and outline: what it scrolls paints within it, as Chrome's ink
    /// overflow stops at an overflow clip
    #[test]
    fn a_box_clipping_its_overflow_holds_its_own_ink_only() {
        let html = "<style>body { margin: 0; font: 16px/20px monospace } div { width: 100px }\
            .s { height: 50px; outline: 2px solid red } .c { height: 1000px; box-shadow: 0 50px red }\
            </style><div id=a class=s style='overflow: auto'><div class=c></div></div>\
            <div id=b class=s style='contain: paint'><div class=c></div></div>\
            <div id=v class=s><div class=c></div></div>";
        let doc = load(html, 1.0);
        for name in ["a", "b"] {
            assert_eq!(
                ink(&doc, name),
                kurbo::Rect::new(-2.0, -2.0, 102.0, 52.0),
                "{name}"
            );
        }
        assert_eq!(
            ink(&doc, "v").y1,
            1050.0,
            "a box that does not clip holds its children's"
        );
    }
}
