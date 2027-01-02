use acde_scene::PaintScene;
use acdom::acss::ComputedStyle;
use acdom::acss::properties::keywords::{BorderStyle, TextDecorationSkipInk, Visibility};
use acdom::acss::values::calc::ComputedLp;
use acdom::acss::values::decoration::ComputedCorner;
use acdom::acss::values::image::ImageOf;
use acdom::acss::values::length::ComputedMargin;
use acdom::fonts::{Synthetic, UprightFont};
use acdom::maps::HashMap;
use acdom::node::{CutLine, Kept};
use acdom::{
    BaseDocument, NodeId,
    node::{InSquare, TextBrush, TextLayout, space_advance},
};
use kurbo::{Affine, Rect, Vec2};
use parley::{Layout, Line, PositionedLayoutItem};
use peniko::Fill;
use std::sync::Arc;

use crate::color::Color;
use crate::selection::{Behind, OnLine, Repainted, Selected};
use crate::values;

mod decoration;
mod emphasis; // acrender
mod ink;
mod line_run; // acrender
mod order; // acrender
mod painted; // acrender
mod pieces;
mod shadow;
pub(crate) mod smoothing; // acrender
#[cfg(test)]
mod tests;
use decoration::{
    DecorationRunGeometry, DecorationStackEntry, LineDecoration, lines_of, resolve_decoration_entry,
};
use ink::{InkCache, InkRun, east_asian_glyphs};
use line_run::LineRun;
use painted::{PaintedRun, Part, Which};

pub(crate) use decoration::{ResolvedDecoration, resolved_decoration};
pub(crate) use shadow::{TextShadow, text_shadows};

/// The pieces of the inline elements with an outline (border boxes, device px)
type OutlinedPieces = Vec<(NodeId, Vec<Rect>)>;

/// acrender: how far relative positioning moves what an inline element or text draws in the
/// lines of an inline root (the offsets of the relatively positioned spans it is in, and its own),
/// in device pixels; nothing for the lines of a box with none (a text field's, a marker's)
pub(crate) struct Moves<'a> {
    text: Option<&'a acdom::node::TextLayout>,
    scale: f64,
}

/// acrender: which part of an inline root's lines a pass draws: positioned spans paint as layers
/// of their stacking context (see `TextLayout::span_layers`), so the lines' own pass leaves them
/// out and each span's layer draws only what it draws itself
#[derive(Clone, Copy)]
pub(crate) struct LinePart<'a> {
    text: Option<&'a acdom::node::TextLayout>,
    /// the positioned span whose layer is drawn; `None` for the lines' own pass
    layer: Option<NodeId>,
    /// the text, when some of its lines are cut off
    cut: Option<&'a acdom::node::TextLayout>,
}

impl<'a> LinePart<'a> {
    pub(crate) fn of_root(
        doc: &'a BaseDocument,
        inline_root_id: NodeId,
        layer: Option<NodeId>,
    ) -> Self {
        let text = doc
            .get_node(inline_root_id)
            .and_then(|root| root.element_data())
            .and_then(|element| element.inline_layout_data.as_deref());
        Self {
            text: text.filter(|text| !text.span_layers.spans.is_empty()),
            layer,
            cut: text.filter(|text| text.clamp.is_some() || text.mark.is_some()),
        }
    }

    /// Whether what the node `id` draws itself (its runs, its edges, its own background) is in it
    fn draws(&self, id: NodeId) -> bool {
        self.text.and_then(|text| text.layer_of(id)) == self.layer
    }

    /// Whether this is the lines' own pass
    fn is_lines(&self) -> bool {
        self.layer.is_none()
    }

    /// Whether the line `index` holds nothing of it: a span's layer goes through the lines the
    /// span draws on only
    fn skips_line(&self, index: usize) -> bool {
        if self.cut.is_some_and(|text| !text.shows_line(index)) {
            return true;
        }
        let Some(layer) = self.layer else {
            return false;
        };
        self.text
            .and_then(|text| text.span_layers.lines.get(&layer))
            .is_none_or(|&(first, last)| index < first || index > last)
    }
}

impl<'a> Moves<'a> {
    pub(crate) fn of_root(doc: &'a BaseDocument, inline_root_id: NodeId, scale: f64) -> Self {
        let text = doc
            .get_node(inline_root_id)
            .and_then(|root| root.element_data())
            .and_then(|element| element.inline_layout_data.as_deref())
            .filter(|text| !text.span_shifts.is_empty() || !text.stuck.is_empty());
        Self { text, scale }
    }

    pub(crate) fn of(&self, id: NodeId) -> kurbo::Vec2 {
        let Some(text) = self.text else {
            return kurbo::Vec2::ZERO;
        };
        let shift = text.shift_of(id);
        kurbo::Vec2::new(shift.x as f64 * self.scale, shift.y as f64 * self.scale)
    }
}

/// acrender: `shift` (device px) in 64ths
fn in_units(shift: Vec2) -> [i64; 2] {
    [shift.x, shift.y].map(|px| (px * 64.0).round() as i64)
}

/// A piece on the line `line`, from `start`, of an edge-less element: which one of `pieces` it is.
/// `lines_of` has the first and the last line of each
fn place_piece(
    element: (NodeId, acdom::node::BaselinePlace),
    (start, line, order): (f64, usize, u64),
    lines_of: &mut HashMap<NodeId, (usize, usize)>,
    pieces: &mut Vec<InlineFragment>,
) -> usize {
    lines_of
        .entry(element.0)
        .and_modify(|(_, last)| *last = line)
        .or_insert((line, line));
    pieces.push(InlineFragment::new(
        element,
        Some(start),
        start,
        order,
        line,
    ));
    pieces.len() - 1
}

/// Draw the backgrounds of inline elements (e.g. `<span style="background: ...">`).
///
/// Each glyph run carries the node id of the innermost inline element it belongs to (via its
/// brush). acrender: each inline element with a background (colour or images) between that node
/// and the inline root covers the run: its piece of the line is the extent of its runs there,
/// its descendants' included, as Chrome paints an inline box's background under the elements in
/// it too (the run's advance and its font's ascent / descent, grown by the vertical padding).
///
/// acrender: an element with inline edges (padding / border / margin, or a rounded background; see
/// blitz-dom `InlineEdge`) is drawn per line between its edge boxes instead: the padding box (the
/// runs' content area grown by the vertical padding and border) with its background, rounded
/// corners and border only at the ends that are on this line (`box-decoration-break: slice`).
///
/// The inline root's own background is painted separately (as a normal block box), so
/// runs belonging to the root are skipped to avoid drawing it twice.
///
/// acrender: `what` picks the pieces' backgrounds (with their box shadows and borders, under the
/// text) or their outlines (in the outline phase, over all the inline content of the stacking
/// context, as Chrome draws them)
///
/// acrender: lines are painted one after the other (CSS2 appendix E), so the backgrounds that reach up to
/// the text of the line before go over that: they are returned, for `stroke_text`
/// ([`DrawTextContext::late`])
pub(crate) fn draw_inline_backgrounds<'dom>(
    scene: &mut impl PaintScene,
    layout: &'dom Layout<TextBrush>,
    painter: &'dom crate::render::DocumentPainter<'dom, '_>,
    transform: Affine,
    inline_root_id: NodeId,
    layer: Option<NodeId>,
    what: InlinePaint,
) -> LateBackgrounds {
    let of = (layout, transform, inline_root_id);
    draw_inline_pieces(scene, of, painter, layer, what, &mut Vec::new())
}

/// acrender: the backgrounds in lines that go over the text of the lines before them, by line
pub(crate) type LateBackgrounds = Vec<(usize, acde_scene::Scene)>;

/// acrender: the pieces of the lines that the `mask-image`s of the inline element `span`, a layer of
/// `inline_root`, are painted on (see [`draw_inline_backgrounds`])
pub(crate) fn mask_pieces<'dom>(
    of: (&'dom Layout<TextBrush>, Affine, NodeId),
    painter: &'dom crate::render::DocumentPainter<'dom, '_>,
    span: NodeId,
) -> Vec<InlinePiece> {
    let mut pieces = Vec::new();
    let (scene, what) = (&mut acde_scene::Scene::new(), InlinePaint::Masks);
    draw_inline_pieces(scene, of, painter, Some(span), what, &mut pieces);
    pieces
}

/// See [`draw_inline_backgrounds`]; what is not painted there is put in `kept`
fn draw_inline_pieces<'dom>(
    scene: &mut impl PaintScene,
    (layout, transform, inline_root_id): (&'dom Layout<TextBrush>, Affine, NodeId),
    painter: &'dom crate::render::DocumentPainter<'dom, '_>,
    layer: Option<NodeId>,
    what: InlinePaint,
    kept: &mut Vec<InlinePiece>,
) -> LateBackgrounds {
    let mut late = LateBackgrounds::new();
    let doc = painter.dom;
    use acdom::node::InlineEdge;
    use order::Step;
    use pieces::{Cover, OpenPieces, PainterWalk, Painters};
    let moves = Moves::of_root(doc, inline_root_id, doc.viewport().scale_f64());
    // acrender: a positioned span's edges and own background are drawn in its layer; its runs
    // still stretch the pieces of the elements around it (in the lines' pass, or in the layer of
    // the span it is in)
    let part = LinePart::of_root(doc, inline_root_id, layer);
    // elements open at the end of the previous line (they continue on this one), in opening order
    let mut carried: Vec<(NodeId, u64)> = Vec::new();
    let mut fragments: Vec<InlineFragment> = Vec::new();
    let mut opened = 0u64;
    // acrender: each element's own content area (ascent, descent), from a run of its own text
    // (in the first line of a block that styles that, and in the others)
    let mut own: HashMap<TextBrush, (f64, f64)> = HashMap::default();
    let first_line = doc.has_first_line(inline_root_id);
    // acrender: the first and last line each element without edges is on, so that its pieces are
    // cut where it wraps as those of an element with edges are (sides, corners and shadows)
    let mut lines_of: HashMap<NodeId, (usize, usize)> = HashMap::default();
    // acrender: whether a run sits on the baseline of an element it is in (`vertical-align`)
    let Some(root) = doc.get_node(inline_root_id) else {
        return late;
    };
    let mut chains = acdom::node::BaselineChains::new(root);
    // acrender: the pieces of the elements with edges open on a line, and those of the edge-less
    // elements with a background (a colour, images: gradient text spans...) a run is in:
    // `InlineEdge` gives them no edge boxes, so their piece of each line is the extent of their
    // runs there, their descendants' included. Each run is added to the innermost of them only,
    // so that nested spans cost a step each, not a step per run (see `pieces`)
    let mut open = OpenPieces::default();
    let mut painters = Painters::default();
    let mut walk = PainterWalk::new(doc, inline_root_id, part, what);
    let rtl = layout.is_rtl();
    // acrender: where text goes from right to left, the edges do not say between them what an
    // element takes of a line
    let text = root
        .element_data()
        .and_then(|data| data.inline_layout_data.as_deref());
    let hyphens = text.map(|text| &text.hyphens);
    let reordered = text.filter(|text| text.is_reordered());
    // acrender: the elements that go on here after a block that splits them
    if reordered.is_none() {
        for node in doc.tree().goes_on_in(inline_root_id) {
            let style = doc.get_node(node).and_then(|node| node.style());
            if part.draws(node) && style.is_some_and(|style| InlineEdge::needed(style)) {
                opened += 1;
                carried.push((node, opened));
            }
        }
    }
    for (line_index, line) in layout.lines().enumerate() {
        if part.skips_line(line_index) {
            continue;
        }
        let metrics = line.metrics();
        // acrender: Chrome takes the collapsible white space a line ends with out of the line, so
        // no background covers it (preserved white space hanging there keeps its background)
        let strip = acdom::node::hanging_white_space(&line, rtl);
        open.start_line(carried.drain(..).map(|(node, order)| {
            InlineFragment::new(
                (node, chains.place(node)),
                None,
                metrics.inline_min_coord as f64,
                order,
                line_index,
            )
        }));
        painters.start_line(&open);
        // the pieces of the edge-less elements on this line
        let mut runs_of: Vec<InlineFragment> = Vec::new();
        for step in order::steps(&line, (doc, inline_root_id), (reordered, strip), part) {
            let item = match step {
                Step::Item(item) => item,
                Step::Side {
                    node,
                    starts: true,
                    outer,
                    inner,
                    edge,
                } => {
                    opened += 1;
                    let place = chains.place(node);
                    let mut fragment =
                        InlineFragment::new((node, place), outer, inner, opened, line_index);
                    // an edge has no height and sits on the element's baseline
                    if let Some(at) = edge {
                        fragment.witness(1, at);
                    }
                    painters.before_toggle(node, &open, &mut runs_of);
                    open.open(fragment);
                    painters.after_toggle(node, &open);
                    continue;
                }
                Step::Side {
                    node,
                    outer,
                    inner,
                    edge,
                    ..
                } => {
                    if open.contains(node) {
                        painters.before_toggle(node, &open, &mut runs_of);
                        if let Some(mut fragment) = open.close(node) {
                            if let Some(at) = edge {
                                fragment.witness(1, at);
                                fragment.right = fragment.right.max(inner);
                            }
                            fragment.end = outer;
                            fragments.push(fragment);
                        }
                        painters.after_toggle(node, &open);
                    }
                    continue;
                }
            };
            match item {
                // acrender: a list item's marker, drawn with the text
                PositionedLayoutItem::InlineBox(ibox)
                    if InlineEdge::marker_of(ibox.id).is_some() => {}
                PositionedLayoutItem::InlineBox(ibox)
                    if InlineEdge::hyphen_of(ibox.id).is_none() =>
                {
                    // an image or an inline block: the elements it is in are under it, as under a
                    // run of text
                    let id = NodeId::from_u64(ibox.id);
                    let Some(parent) = line_parent(doc, id).filter(|_| ibox.width > 0.0) else {
                        continue;
                    };
                    let (x0, x1) = (ibox.x as f64, (ibox.x + ibox.width) as f64);
                    let (top, bottom) = (ibox.y as f64, (ibox.y + ibox.height) as f64);
                    let baseline = ibox.baseline.map_or(bottom, |rise| top + rise as f64);
                    let run = (id, chains.place(id), baseline);
                    let cover = Cover::run(x0, x1, top, bottom);
                    open.add_run(run, cover);
                    painters.enter(parent, (&mut walk, &mut chains), &open, &mut runs_of);
                    painters.place_pieces(|element| {
                        opened += 1;
                        place_piece(
                            element,
                            (x0, line_index, opened),
                            &mut lines_of,
                            &mut runs_of,
                        )
                    });
                    painters.add_run(run, cover, &open, &mut runs_of);
                }
                item => LineRun::of(item, hyphens).for_each(|glyph_run| {
                    let run_metrics = glyph_run.run().font_metrics();
                    let baseline = glyph_run.baseline() as f64;
                    let Some((x0, x1)) = covered(
                        doc,
                        glyph_run.style().brush.id,
                        (glyph_run.offset(), glyph_run.advance()),
                        strip,
                    ) else {
                        return;
                    };
                    let (x0, x1) = (x0 as f64, x1 as f64);
                    let node_id = glyph_run.style().brush.id;
                    let run_place = chains.place(node_id);
                    own.entry(glyph_run.style().brush).or_insert_with(|| {
                        let (ascent, descent) = font_height(text, &glyph_run);
                        (ascent as f64, descent as f64)
                    });
                    let cover = Cover::run(
                        x0,
                        x1,
                        baseline - run_metrics.ascent as f64,
                        baseline + run_metrics.descent as f64,
                    );
                    // acrender: text in an element tells its baseline only from its baseline:
                    // not from a `<sup>` in it
                    let run = (node_id, run_place, baseline);
                    open.add_run(run, cover);
                    // the run's edge-less ancestors (up to the inline root) with a background,
                    // and those with edges not open here (an element with edges open here: its
                    // edge fragment paints it); outermost first, so that an element opens (and
                    // paints) before those in it
                    painters.enter(node_id, (&mut walk, &mut chains), &open, &mut runs_of);
                    painters.place_pieces(|element| {
                        opened += 1;
                        place_piece(
                            element,
                            (x0, line_index, opened),
                            &mut lines_of,
                            &mut runs_of,
                        )
                    });
                    painters.add_run(run, cover, &open, &mut runs_of);
                }),
            }
        }
        painters.end_line(&open, &mut runs_of);
        fragments.append(&mut runs_of);
        // still open at the end of the line: sliced here, continues on the next one
        for fragment in open.end_line() {
            carried.push((fragment.node, fragment.order));
            fragments.push(fragment);
        }
    }
    for fragment in &mut fragments {
        // acrender: with nothing on the line telling where its baseline is, an element on the
        // inline root's baseline has it on the line's (acdom `BaselineChains`)
        if fragment.place.on_root_baseline()
            && let Some(line) = layout.get(fragment.line)
        {
            fragment.witness(4, line.metrics().baseline as f64);
        }
        if let Some(&(first, last)) = lines_of.get(&fragment.node) {
            // (its first line has the side it starts on)
            let style = doc.get_node(fragment.node).and_then(|node| node.style());
            let is_rtl = style.is_some_and(|style| {
                *style.groups.direction() == acdom::acss::properties::keywords::Direction::Rtl
            });
            let (starts, ends) = doc.tree().inline_ends(inline_root_id, fragment.node);
            let ((first, starts), (last, ends)) = match is_rtl {
                true => ((last, ends), (first, starts)),
                false => ((first, starts), (last, ends)),
            };
            // (nor has a part of it that is behind a block, or before one)
            if fragment.line != first || !starts {
                fragment.start = None;
            }
            if fragment.line != last || !ends {
                fragment.end = None;
            }
        }
    }
    if let Some(text) = text {
        repeat_edges(&mut fragments, (doc, inline_root_id), text);
        for fragment in &mut fragments {
            fragment.move_down(text.line_part(fragment.line).into());
        }
    }
    // line by line, outer elements first, so nested backgrounds sit on top: by how deep they are
    // in the inline root (an edge-less element is first seen at a run, maybe after an edge of an
    // element in it), then by when they opened
    let mut depths: HashMap<NodeId, usize> = HashMap::default();
    let mut depth = |id: NodeId| -> usize {
        // up to the inline root's child, or to a node already looked at; nested spans cost a
        // step each
        let mut path = Vec::new();
        let mut at = id;
        let mut depth = loop {
            #[cfg(test)]
            steps::step();
            if let Some(&depth) = depths.get(&at) {
                break depth;
            }
            match doc.get_node(at).and_then(|n| n.parent) {
                Some(parent) if parent != inline_root_id => {
                    path.push(at);
                    at = parent;
                }
                _ => {
                    depths.insert(at, 0);
                    break 0;
                }
            }
        };
        for &node in path.iter().rev() {
            depth += 1;
            depths.insert(node, depth);
        }
        depth
    };
    fragments.sort_by_cached_key(|f| (f.line, depth(f.node), f.order));
    // percentages of an inline element's padding / margin are of its containing block's width (the
    // inline root's content box)
    let basis = doc.get_node(inline_root_id).map_or(0.0, |root| {
        let l = root.final_layout();
        match text.is_some_and(|text| text.line_space().is_turned()) {
            true => {
                l.size.height - l.padding.top - l.padding.bottom - l.border.top - l.border.bottom
            }
            false => {
                l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right
            }
        }
    });
    let root = doc.get_node(inline_root_id);
    // acrender: the pieces of the elements with an outline, in the order they are first met
    let mut outlined: OutlinedPieces = Vec::new();
    if first_line && part.is_lines() && what == InlinePaint::Backgrounds {
        draw_first_line_background(scene, painter, (layout, transform, inline_root_id), &own);
    }
    if what == InlinePaint::Masks {
        fragments.retain(|fragment| Some(fragment.node) == layer);
    }
    let turn = Turn::of(text, doc.viewport().scale_f64());
    let mut pieces = Vec::with_capacity(fragments.len());
    // acrender: how wide the pieces of an element with images are in the order they follow each
    // other: its images are placed as if it were in one line (`box-decoration-break: slice`)
    let mut strips: HashMap<NodeId, Vec<(usize, f64)>> = HashMap::default();
    for fragment in &fragments {
        let brush = TextBrush {
            id: fragment.node,
            first_line: first_line && fragment.line == 0,
        };
        let moved = moves.of(fragment.node);
        // acrender: as tall as the element's own content area, as Chrome (and its client rects):
        // its first available font's ascent and descent about its baseline, not what it holds
        let content = own.get(&brush).copied().or_else(|| {
            let (ascent, descent) = doc
                .get_node(fragment.node)?
                .inline_content_metrics(text?, root?)?;
            Some((ascent as f64, descent as f64))
        });
        let content = content.map(|(ascent, descent)| {
            let area = (ascent as f32, descent as f32);
            let node = doc.get_node(fragment.node);
            let (ascent, descent) = node.map_or(area, |node| node.trimmed_content_area(area));
            (ascent as f64, descent as f64)
        });
        let piece = fragment.edges(doc, (transform, &turn), basis, (moved, content));
        if let Some(piece) = &piece
            && piece.has_images(what)
            && !acdom::node::repeats_edges(piece.style)
        {
            let strip = strips.entry(fragment.node).or_default();
            strip.push((fragment.line, piece.width()));
        }
        pieces.push((piece, moved, doc.text_style(brush)));
    }
    if what == InlinePaint::Backgrounds {
        for (fragment, (piece, ..)) in fragments.iter().zip(&pieces) {
            let line = fragment.line;
            let (Some(piece), Some(before)) = (piece, line.checked_sub(1)) else {
                continue;
            };
            let part = text.map_or(0.0, |text| text.line_part(before));
            let before = layout.get(before).map(|line| *line.metrics());
            let over = before.is_some_and(|before| {
                let bottom = before.content_block_max_coord.max(before.block_max_coord) + part;
                piece.at[1] < f64::from(bottom) - 0.01
            });
            if over && late.last().is_none_or(|(last, _)| *last != line) {
                late.push((line, acde_scene::Scene::new()));
            }
        }
    }
    let mut of_line = late.iter_mut().peekable();
    for (fragment, (piece, moved, line_style)) in fragments.iter().zip(pieces) {
        let Some(piece) = piece else { continue };
        let strip = strips.get(&fragment.node).filter(|strip| strip.len() > 1);
        let of = (layout, (transform, &turn), inline_root_id);
        let piece = (piece, strip.map(Vec::as_slice), moved);
        let how = (what, line_style, &mut outlined, &mut *kept);
        while of_line.next_if(|(line, _)| *line < fragment.line).is_some() {}
        match of_line
            .peek_mut()
            .filter(|(line, _)| *line == fragment.line)
        {
            Some((_, late)) => fragment.draw(late, painter, of, piece, how),
            None => fragment.draw(scene, painter, of, piece, how),
        }
    }
    for (node, pieces) in outlined {
        if let Some(node) = doc.get_node(node) {
            painter.draw_inline_outline(scene, node, transform * turn.back, &pieces);
        }
    }
    late
}

/// acrender: the background of the first line of a block, whose styles are in `::first-line`: as long
/// as the line, and as high as that style's own font (`own`: the ascent and descent of runs there)
fn draw_first_line_background<'dom>(
    scene: &mut impl PaintScene,
    painter: &'dom crate::render::DocumentPainter<'dom, '_>,
    (layout, transform, root): (&'dom Layout<TextBrush>, Affine, NodeId),
    own: &HashMap<TextBrush, (f64, f64)>,
) {
    let brush = TextBrush {
        id: root,
        first_line: true,
    };
    let what = InlinePaint::Backgrounds;
    let doc = painter.dom;
    let style = doc.text_style(brush).filter(|s| what.paints(s) && shown(s));
    let (Some(style), Some(line), Some(node)) = (style, layout.get(0), doc.get_node(root)) else {
        return;
    };
    let metrics = line.metrics();
    let font = || {
        let scale = doc.viewport().scale_f64();
        let (ascent, descent) = doc.first_line_font(root)?;
        Some((ascent as f64 * scale, descent as f64 * scale))
    };
    let Some((ascent, descent)) = own.get(&brush).copied().or_else(font) else {
        return;
    };
    let baseline = metrics.baseline as f64;
    let strip = acdom::node::hanging_white_space(&line, layout.is_rtl());
    let (start, end) = (metrics.offset, metrics.offset + metrics.advance);
    let Some((start, end)) = acdom::node::outside_hanging(start, end, strip) else {
        return;
    };
    let (start, end) = (start as f64, end as f64);
    let bounds = [start, baseline - ascent, end, baseline + descent];
    let [x0, y0, x1, y1] = snap_to_device(transform, bounds);
    if x1 <= x0 {
        return;
    }
    let text = (node.element_data()).and_then(|data| data.inline_layout_data.as_deref());
    let turn = Turn::of(text, doc.viewport().scale_f64());
    let Rect { x0, y0, x1, y1 } = turn.to_page(Rect::new(x0, y0, x1, y1));
    let none = kurbo::Insets::ZERO;
    let bounds = Rect::new(0.0, 0.0, x1 - x0, y1 - y0);
    let frame = crate::kurbo_css::CssBox::new(bounds, none, none, 0.0, Default::default());
    let text_clip = TextClip {
        layout,
        line: 0,
        node: root,
        inline_root: root,
        transform,
    };
    let transform = transform * turn.back * Affine::translate((x0, y0));
    let style = Some(style);
    let piece = InlinePiece {
        frame,
        grown: None,
        strip: None,
        transform,
    };
    painter.draw_inline_fragment(scene, node, piece, text_clip, (what, style));
}

/// acrender: where a run of the element `id`, `advance` long from `x0` on, starts and ends across without
/// the white space that `strip` leaves out at the end of its line; none for one that is all of it
fn covered(
    doc: &BaseDocument,
    id: NodeId,
    (x0, advance): (f32, f32),
    strip: Option<(f32, f32)>,
) -> Option<(f32, f32)> {
    let x1 = x0 + advance;
    let node = doc.get_node(id);
    match node.is_some_and(|node| node.preserves_white_space()) {
        true => Some((x0, x1)),
        false => acdom::node::outside_hanging(x0, x1, strip),
    }
}

/// acrender: the element that the box `id` in a line is in; none for one that is out of the flow
fn line_parent(doc: &BaseDocument, id: NodeId) -> Option<NodeId> {
    use acdom::acss::properties::keywords::Float;
    let node = doc.get_node(id).filter(|node| !node.is_out_of_flow())?;
    let floats = *node.style()?.groups.float() != Float::None;
    node.parent.filter(|_| !floats)
}

/// acrender: what [`draw_inline_backgrounds`] draws of the inline elements' pieces of the lines
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InlinePaint {
    /// Their outset box shadows, backgrounds, inset box shadows and borders
    Backgrounds,
    /// Their outlines
    Outlines,
    /// Nothing, only where the masks of the one that is the layer are
    Masks,
}

impl InlinePaint {
    /// Whether an element in `style` has something of this to draw (an element with edges is
    /// drawn for its borders whatever this says)
    fn paints(self, style: &values::ComputedStyle) -> bool {
        let g = &style.groups;
        match self {
            InlinePaint::Backgrounds => {
                values::color(style, g.background_color()) != Color::TRANSPARENT
                    || has_images(&g.background_image().0)
                    || !g.box_shadow().0.is_empty()
            }
            InlinePaint::Outlines => acdom::draws_outline(style),
            InlinePaint::Masks => has_images(&g.mask_image().0),
        }
    }
}

fn has_images(images: &[acdom::acss::values::image::ComputedImage]) -> bool {
    !images.iter().all(|image| matches!(image, ImageOf::None))
}

/// acrender: one line's piece of an inline element as a box, whose corner `transform` puts in place
pub(crate) struct InlinePiece {
    pub(crate) frame: crate::kurbo_css::CssBox,
    /// Where the element wraps: the box grown past the cuts, and the clip there, for its shadows
    pub(crate) grown: Option<(crate::kurbo_css::CssBox, Rect)>,
    /// Where the element wraps: all its pieces one after another, for its images
    pub(crate) strip: Option<crate::kurbo_css::CssBox>,
    pub(crate) transform: Affine,
}

/// acrender: how the page is turned from the lines of an inline root (see `acdom::node::LineSpace`): the
/// boxes in them have their sides, their corners and their backgrounds where the page has them
struct Turn {
    space: acdom::node::LineSpace,
    /// From the space of the lines to that of the page, and back
    there: Affine,
    back: Affine,
}

impl Turn {
    fn of(text: Option<&acdom::node::TextLayout>, scale: f64) -> Self {
        let text = text.filter(|text| text.line_space().is_turned());
        let there = text.map(|text| text.line_space().transform(scale));
        let there = there.unwrap_or(Affine::IDENTITY);
        Self {
            space: text.map_or_else(Default::default, |text| text.line_space()),
            there,
            back: there.inverse(),
        }
    }

    fn to_page(&self, rect: Rect) -> Rect {
        self.there.transform_rect_bbox(rect)
    }

    fn sides_of_lines<T>(&self, sides: taffy::Rect<T>) -> taffy::Rect<T> {
        self.space.sides_of_lines(sides)
    }

    fn sides_of_page<T>(&self, sides: taffy::Rect<T>) -> taffy::Rect<T> {
        self.space.sides_of_page(sides)
    }
}

fn insets(sides: taffy::Rect<f64>) -> kurbo::Insets {
    kurbo::Insets::new(sides.left, sides.top, sides.right, sides.bottom)
}

/// The place of an [`InlineFragment`]'s border box in its layout, and the borders and padding of
/// its element, both those of the piece and all of them (on the sides the page has)
struct Edges<'dom> {
    style: &'dom values::Style,
    at: [f64; 4],
    border: kurbo::Insets,
    padding: kurbo::Insets,
    all: [kurbo::Insets; 2],
}

impl Edges<'_> {
    fn width(&self) -> f64 {
        let [x0, _, x1, _] = self.at;
        x1 - x0
    }

    fn has_images(&self, what: InlinePaint) -> bool {
        let groups = &self.style.groups;
        match what {
            InlinePaint::Backgrounds => has_images(&groups.background_image().0),
            InlinePaint::Outlines => false,
            InlinePaint::Masks => has_images(&groups.mask_image().0),
        }
    }
}

/// acrender: gives the pieces of the elements with `box-decoration-break: clone` the edges they have on each
/// line, and has the pieces of those around them go around these
fn repeat_edges(
    fragments: &mut [InlineFragment],
    (doc, root): (&BaseDocument, NodeId),
    text: &acdom::node::TextLayout,
) {
    if text.clones.sides.is_empty() {
        return;
    }
    let mut pieces: HashMap<(usize, NodeId), Vec<usize>> = HashMap::default();
    for (index, fragment) in fragments.iter().enumerate() {
        let of = pieces.entry((fragment.line, fragment.node)).or_default();
        of.push(index);
    }
    for side in &text.clones.sides {
        let (x0, x1) = (f64::from(side.x0), f64::from(side.x1));
        let mut node = Some(side.node);
        while let Some(id) = node {
            for &index in pieces.get(&(side.line, id)).into_iter().flatten() {
                let fragment = &mut fragments[index];
                match (id == side.node, side.right) {
                    (true, true) => fragment.end = fragment.end.or(Some(x1)),
                    (true, false) => fragment.start = fragment.start.or(Some(x0)),
                    (false, true) => fragment.right = fragment.right.max(x1),
                    (false, false) => fragment.left = fragment.left.min(x0),
                }
            }
            let around = doc.get_node(id).and_then(|node| node.parent);
            node = around.filter(|&around| around != root);
        }
    }
}

/// acrender: one line's piece of an inline element with edges (see draw_inline_backgrounds)
struct InlineFragment {
    node: NodeId,
    /// The start / end edge box's outer x when that edge is on this line
    start: Option<f64>,
    end: Option<f64>,
    /// Content extent seen on this line (x of the first / last content, line-relative)
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    /// When the element opened (outer ones first)
    order: u64,
    /// acrender: the element's baseline on this line, from its best witness (lowest rank): its
    /// own text (0), an edge of it (1), text in it on its baseline (2), the line's baseline when
    /// it is on the inline root's (4)
    baseline: Option<(u8, f64)>,
    /// The line it is on (its glyphs are what `background-clip: text` clips to)
    line: usize,
    /// acrender: where the element is among the boxes of the lines, for which text in it is on
    /// its baseline
    place: acdom::node::BaselinePlace,
}

impl InlineFragment {
    fn new(
        (node, place): (NodeId, acdom::node::BaselinePlace),
        start: Option<f64>,
        x: f64,
        order: u64,
        line: usize,
    ) -> Self {
        Self {
            node,
            place,
            start,
            end: None,
            left: x,
            right: x,
            top: f64::INFINITY,
            bottom: f64::NEG_INFINITY,
            order,
            line,
            baseline: None,
        }
    }

    /// acrender: `at` is the element's baseline as far as a witness of rank `rank` tells
    fn witness(&mut self, rank: u8, at: f64) {
        if self.baseline.is_none_or(|(best, _)| rank < best) {
            self.baseline = Some((rank, at));
        }
    }

    /// acrender: puts it `by` further down
    fn move_down(&mut self, by: f64) {
        self.top += by;
        self.bottom += by;
        if let Some((_, baseline)) = &mut self.baseline {
            *baseline += by;
        }
    }

    fn cover(&mut self, x0: f64, x1: f64, y0: f64, y1: f64) {
        if self.top > self.bottom {
            self.left = x0;
        }
        self.right = self.right.max(x1);
        self.top = self.top.min(y0);
        self.bottom = self.bottom.max(y1);
    }

    /// basis: the containing block's width (CSS px), for percentage padding / margin; `transform`
    /// places the layout (the inline root's); acrender: `moved`, how far relative positioning moves
    /// the element (device px), moves the piece; `content`, the ascent and descent of the element's
    /// own content area, sets its height about its baseline (else the runs it covers do). None when
    /// there is nothing of it
    fn edges<'dom>(
        &self,
        doc: &'dom BaseDocument,
        (transform, turn): (Affine, &Turn),
        basis: f32,
        (moved, content): (Vec2, Option<(f64, f64)>),
    ) -> Option<Edges<'dom>> {
        use taffy::Rect;
        let transform = transform * Affine::translate(moved);
        let style = doc.get_node(self.node)?.style()?;
        // (one with nothing in it but its edges is as high as its font)
        if self.top > self.bottom && (content.is_none() || self.baseline.is_none()) {
            return None;
        }
        let scale = doc.viewport().scale_f64();
        let zoom = style.effective_zoom();
        let g = &style.groups;
        let px = |l: &ComputedLp| values::resolve(l, basis, zoom) as f64 * scale;
        let of_margin = |v: &ComputedMargin| match v {
            ComputedMargin::Lp(l) => px(l),
            ComputedMargin::Auto => 0.0,
        };
        let width = |w: f32, s: &BorderStyle| match s {
            BorderStyle::None | BorderStyle::Hidden => 0.0,
            _ => values::zoomed(style, w) as f64 * scale,
        };
        let (at_start, at_end) = (self.start.is_some(), self.end.is_some());
        let border = Rect {
            left: width(g.border_left_width().0, g.border_left_style()),
            right: width(g.border_right_width().0, g.border_right_style()),
            top: width(g.border_top_width().0, g.border_top_style()),
            bottom: width(g.border_bottom_width().0, g.border_bottom_style()),
        };
        let padding = Rect {
            left: px(g.padding_left()),
            right: px(g.padding_right()),
            top: px(g.padding_top()),
            bottom: px(g.padding_bottom()),
        };
        let margin = turn.sides_of_lines(Rect {
            left: g.margin_left(),
            right: g.margin_right(),
            top: g.margin_top(),
            bottom: g.margin_bottom(),
        });
        let all = [border, padding];
        // the left / right sides only at the ends that are on this line (`box-decoration-break: slice`)
        let [border, padding] = all.map(|sides| {
            let sides = turn.sides_of_lines(sides);
            Rect {
                left: if at_start { sides.left } else { 0.0 },
                right: if at_end { sides.right } else { 0.0 },
                ..sides
            }
        });
        // border box: the edge boxes hold margin + border + padding; vertically the content area grown
        let x0 = self.start.map_or(self.left, |x| x + of_margin(margin.left));
        let x1 = self.end.map_or(self.right, |x| x - of_margin(margin.right));
        let (top, bottom) = match (content, self.baseline) {
            (Some((ascent, descent)), Some((_, baseline))) => {
                (baseline - ascent, baseline + descent)
            }
            _ => (self.top, self.bottom),
        };
        let y0 = top - padding.top - border.top;
        let y1 = bottom + padding.bottom + border.bottom;
        // acrender: Blink paints the piece on whole device pixels (`ToPixelSnappedRect`)
        let at = snap_to_device(transform, [x0, y0, x1, y1]);
        (at[2] > at[0]).then_some(Edges {
            style,
            at,
            border: insets(turn.sides_of_page(border)),
            padding: insets(turn.sides_of_page(padding)),
            all: all.map(insets),
        })
    }

    /// Draws the piece with the border box and edges of `edges`; `strip`: the width of each piece of
    /// the element, by the line it is on, when it has images and is in more than one; acrender:
    /// `moved`, how far relative positioning moves the element (its text clip moves its runs itself);
    /// a piece with an outline is added to `outlined`, to be outlined with the element's others, not
    /// drawn, and that of a mask to `kept`; `line_style`: the element's on that
    /// line
    fn draw<'dom>(
        &self,
        scene: &mut impl PaintScene,
        painter: &'dom crate::render::DocumentPainter<'dom, '_>,
        (layout, (transform, turn), inline_root): (
            &'dom Layout<TextBrush>,
            (Affine, &Turn),
            NodeId,
        ),
        (edges, strip, moved): (Edges<'dom>, Option<&[(usize, f64)]>, Vec2),
        (what, line_style, outlined, kept): (
            InlinePaint,
            Option<&Arc<values::ComputedStyle>>,
            &mut OutlinedPieces,
            &mut Vec<InlinePiece>,
        ),
    ) {
        use crate::kurbo_css::{CssBox, NonUniformRoundedRectRadii};
        let unmoved = transform;
        let transform = transform * Affine::translate(moved);
        let Edges {
            style,
            at: on_line,
            border,
            padding,
            all,
        } = edges;
        if (what != InlinePaint::Masks && !shown(style))
            || (what == InlinePaint::Outlines && !what.paints(style))
        {
            return;
        }
        let Some(node) = painter.dom.get_node(self.node) else {
            return;
        };
        let scale = painter.dom.viewport().scale_f64();
        let zoom = style.effective_zoom();
        let g = &style.groups;
        let on_line = Rect::new(on_line[0], on_line[1], on_line[2], on_line[3]);
        let Rect { x0, y0, x1, y1 } = turn.to_page(on_line);
        let corner = Vec2::new(x0, y0);
        // acrender: an outline goes round all the element's pieces at once, those that touch
        // as one (`draw_inline_outline`); the piece, where the unmoved lines are
        if what == InlinePaint::Outlines {
            let piece = turn.to_page(on_line + moved);
            match outlined.iter_mut().find(|(node, _)| *node == self.node) {
                Some((_, pieces)) => pieces.push(piece),
                None => outlined.push((self.node, vec![piece])),
            }
            return;
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let radius = |r: &ComputedCorner, on: bool| match on {
            true => Vec2::new(
                values::resolve(&r.horizontal, (w / scale) as f32, zoom) as f64 * scale,
                values::resolve(&r.vertical, (h / scale) as f32, zoom) as f64 * scale,
            ),
            false => Vec2::ZERO,
        };
        // (the sides where the element goes on in another line)
        let cut = turn.sides_of_page(taffy::Rect {
            left: self.start.is_none(),
            right: self.end.is_none(),
            top: false,
            bottom: false,
        });
        let radii = NonUniformRoundedRectRadii {
            top_left: radius(g.border_top_left_radius(), !(cut.top || cut.left)),
            top_right: radius(g.border_top_right_radius(), !(cut.top || cut.right)),
            bottom_right: radius(g.border_bottom_right_radius(), !(cut.bottom || cut.right)),
            bottom_left: radius(g.border_bottom_left_radius(), !(cut.bottom || cut.left)),
        };
        // acrender: a piece cut where the element wraps draws its box shadows as the whole box's,
        // cut there (`box-decoration-break: slice`, as Chrome): none along a cut side, and those
        // of the other sides running on to it. The box is drawn grown past each cut side by more
        // than its shadows reach, inside a clip at the cut
        let is_cut = self.start.is_none() || self.end.is_none();
        let grown = (what == InlinePaint::Backgrounds && is_cut)
            .then(|| {
                let reach = g.box_shadow().0.iter().fold(0.0_f64, |reach, shadow| {
                    let px = |v: f32| values::zoomed(style, v) as f64 * scale;
                    let offset = px(shadow.x).abs().max(px(shadow.y).abs());
                    let spread = px(shadow.spread.unwrap_or(0.0)).abs();
                    reach.max(offset + spread + px(shadow.blur) * 2.5)
                });
                (reach > 0.0).then_some(reach + 1.0)
            })
            .flatten()
            .map(|reach| {
                let own = Rect::new(0.0, 0.0, w, h);
                let past = |is_past: bool| if is_past { reach } else { 0.0 };
                let around = own + insets(cut.map(past));
                let grown = CssBox::new(around, border, padding, 0.0, radii);
                (grown, own + insets(cut.map(|is_cut| past(!is_cut))))
            });
        let frame = CssBox::new(Rect::new(0.0, 0.0, w, h), border, padding, 0.0, radii);
        let strip = strip.map(|pieces| {
            use acdom::acss::properties::keywords::Direction;
            let is_rtl = *g.direction() == Direction::Rtl;
            let is_before = |line: usize| match is_rtl {
                true => line > self.line,
                false => line < self.line,
            };
            let all_widths: f64 = pieces.iter().map(|(_, width)| width).sum();
            let before = pieces.iter().filter(|(line, _)| is_before(*line));
            let before: f64 = before.map(|(_, width)| width).sum();
            let [border, padding] = all;
            let radii = NonUniformRoundedRectRadii::default();
            let x0 = on_line.x0 - before;
            let area = Rect::new(x0, on_line.y0, x0 + all_widths, on_line.y1);
            let area = turn.to_page(area) - corner;
            CssBox::new(area, border, padding, 0.0, radii)
        });
        let piece = InlinePiece {
            frame,
            grown,
            strip,
            transform: transform * turn.back * Affine::translate((x0, y0)),
        };
        if what == InlinePaint::Masks {
            return kept.push(piece);
        }
        let text_clip = TextClip {
            layout,
            line: self.line,
            node: self.node,
            inline_root,
            transform: unmoved,
        };
        painter.draw_inline_fragment(scene, node, piece, text_clip, (what, line_style));
    }
}

/// acrender: the text an inline element's piece of a line clips its `background-clip: text`
/// layers to: the glyphs of the runs on `line` of `layout` (placed by `transform`) that belong to
/// `node` or its descendants
#[derive(Clone, Copy)]
pub(crate) struct TextClip<'a> {
    pub(crate) layout: &'a Layout<TextBrush>,
    pub(crate) line: usize,
    pub(crate) node: NodeId,
    pub(crate) inline_root: NodeId,
    pub(crate) transform: Affine,
}

impl TextClip<'_> {
    /// The mask: the element's runs on the line and their decorations, opaque
    pub(crate) fn draw(
        &self,
        scene: &mut impl PaintScene,
        doc: &BaseDocument,
        scale: f64,
        screen: &crate::render::Screen<'_>,
    ) {
        let mut context = DrawTextContext {
            mask: Some(TextMask {
                only: Some(self.node),
                from_line: self.line,
            }),
            ..DrawTextContext::default()
        };
        let line = self.layout.lines().skip(self.line).take(1);
        stroke_text(
            scene,
            line,
            doc,
            self.transform,
            scale,
            self.inline_root,
            None,
            None,
            &mut context,
            screen,
        );
    }
}

/// acrender: a whole inline formatting context's text as a mask (`background-clip: text` of a
/// block box): its glyphs and decorations, opaque
pub(crate) fn draw_text_mask<'a>(
    scene: &mut impl PaintScene,
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    scale: f64,
    inline_root_id: NodeId,
    screen: &crate::render::Screen<'_>,
) {
    let mut context = DrawTextContext {
        mask: Some(TextMask::default()),
        ..DrawTextContext::default()
    };
    stroke_text(
        scene,
        lines,
        doc,
        transform,
        scale,
        inline_root_id,
        None,
        None,
        &mut context,
        screen,
    );
}

/// Reusable scratch storage for drawing text across all inline formatting contexts in a
/// document. The vectors are cleared between uses without releasing their allocations.
#[derive(Default)]
pub(crate) struct DrawTextContext {
    stack: Vec<DecorationStackEntry>,
    /// acrender: where each node of `stack` is in it
    on_stack: HashMap<TextBrush, usize>,
    /// acrender: the places in `stack` of the nodes with a decoration, in order
    decorated: Vec<usize>,
    path_scratch: Vec<TextBrush>,
    deco_boxes: Vec<LineDecoration>,
    /// acrender: where each element's piece of the line (by how far a span moves it) is in
    /// `deco_boxes`
    deco_at: HashMap<(NodeId, bool, [i64; 2]), usize>,
    ink: InkCache,
    /// acrender: glyph colour for the next stroke_text instead of the runs' own (an input's placeholder)
    pub(crate) color: Option<Color>,
    /// acrender: the next stroke_text draws a mask (`background-clip: text`): glyphs and
    /// decorations opaque
    pub(crate) mask: Option<TextMask>,
    /// acrender: the next stroke_text draws the layer of this positioned span (see [`LinePart`]),
    /// not the lines' own pass
    pub(crate) layer: Option<NodeId>,
    /// acrender: the selected glyphs the next stroke_text draws in the colours of `::selection`
    pub(crate) selected: Option<Repainted>,
    /// acrender: the next stroke_text draws a line that is not one of the element's text (that of its
    /// marker), of which this stands upright
    pub(crate) apart: Option<acdom::node::Upright>,
    /// acrender: how far under where they were laid out the next stroke_text draws its lines, for those that
    /// are not
    pub(crate) moved_lines: Vec<f32>,
    /// acrender: the backgrounds the next stroke_text draws before the text of their lines
    pub(crate) late: LateBackgrounds,
}

/// acrender: what a text mask takes (see [`DrawTextContext::mask`])
#[derive(Clone, Copy, Default)]
pub(crate) struct TextMask {
    /// Only the runs of this node and its descendants (an inline element's own text)
    pub(crate) only: Option<NodeId>,
    /// Which line of the inline root the first of the lines is
    pub(crate) from_line: usize,
}

/// Whether `node` is `ancestor` or one of its descendants
fn inside(doc: &BaseDocument, mut node: NodeId, ancestor: NodeId) -> bool {
    loop {
        if node == ancestor {
            return true;
        }
        match doc.get_node(node).and_then(|n| n.parent) {
            Some(parent) => node = parent,
            None => return false,
        }
    }
}

/// acrender: the lines that end in a mark, "…" or another string (`text-overflow`)
#[derive(Clone)]
pub(crate) struct Ellipsis<'a> {
    /// In their order
    pub cuts: std::borrow::Cow<'a, [CutLine]>,
    /// The mark, shaped in the box's own style
    pub marker: &'a parley::Layout<TextBrush>,
}

/// acrender: the ascent and descent (physical px) of the font of the element whose text `run` is, in
/// the lines of `text`
fn font_height(
    text: Option<&acdom::node::TextLayout>,
    run: &parley::GlyphRun<'_, TextBrush>,
) -> (f32, f32) {
    let of_run = || {
        let font = run.span_metrics();
        (font.ascent, font.descent)
    };
    text.map_or_else(of_run, |text| text.font_height(run))
}

/// acrender: how the outlines of a run of `font_size` (physical px) in `color` are drawn
fn outlines(font_size: f32, scale: f64, synthetic: Synthetic, color: Color) -> smoothing::Outlines {
    let bold = synthetic_bold(font_size, scale, synthetic.bold);
    smoothing::Outlines::of(font_size as f64, synthetic.is_smoothed, bold, color)
}

/// acrender: the glyphs of a formula that are of no line of text, in a box at `transform` styled `style`
pub(crate) fn draw_glyphs_of_math(
    scene: &mut impl PaintScene,
    glyphs: &acdom::MathGlyphs,
    style: &ComputedStyle,
    (color, scale): (Color, f64),
    transform: Affine,
) {
    let size = glyphs.size * scale as f32;
    let synthetic = Synthetic {
        bold: false,
        slant: glyphs.is_mirrored.then_some(Affine::FLIP_X),
        is_smoothed: Synthetic::is_smoothed_in(style),
    };
    let outlines = outlines(size, scale, synthetic, color);
    let placed = glyphs.glyphs.iter().map(|&(id, x, y)| acde_scene::Glyph {
        id: id as _,
        x: x * scale as f32,
        y: y * scale as f32,
    });
    scene.draw_glyphs(
        &glyphs.font,
        size,
        outlines.hint,
        &glyphs.coords,
        outlines.grown,
        Fill::NonZero,
        &acde_scene::Paint::from(color),
        1.0,
        transform,
        outlines.of_glyphs(synthetic.slant),
        placed,
    );
}

/// acrender: the synthetic bold a run gets when its font has no face as heavy as asked for (`synthetic`, from
/// fontique's synthesis), as Skia (Chrome) makes it: the outline grows by 1/24 of the size at 9 px or less, 1/32 at
/// 36 px or more and in between linearly (SkScalerContext's fake-bold keys), half of that on each side.
fn synthetic_bold(font_size: f32, scale: f64, synthetic: bool) -> kurbo::Vec2 {
    if !synthetic {
        return kurbo::Vec2::ZERO;
    }
    let fs = font_size as f64 / scale;
    let ratio = 1.0 / 24.0 + (fs.clamp(9.0, 36.0) - 9.0) / 27.0 * (1.0 / 32.0 - 1.0 / 24.0);
    let each = font_size as f64 * ratio / 2.0;
    kurbo::Vec2::new(each, each)
}

/// acrender: the text `glyph_run`'s first `count` glyphs (in visual order) show, taken from `source`, the text its
/// layout was built from: each glyph gets its shaped cluster's range, so a ligature's glyph covers all the characters
/// it joins and the glyphs of one cluster share them. `None` when the run's glyphs and clusters do not line up.
fn glyph_text(
    glyph_run: &parley::GlyphRun<'_, TextBrush>,
    source: &str,
    count: usize,
) -> Option<std::sync::Arc<acde_scene::GlyphText>> {
    let run = glyph_run.run();
    let span = run.text_range();
    let text: std::sync::Arc<str> = source.get(span.clone())?.into();
    let logical: Vec<(std::ops::Range<usize>, usize)> = run
        .clusters()
        .map(|cluster| (cluster.text_range(), cluster.glyphs().count()))
        .collect();
    let mut atoms: Vec<std::ops::Range<usize>> = Vec::with_capacity(logical.len());
    let mut atom_of = Vec::with_capacity(logical.len());
    for (range, glyphs) in &logical {
        match atoms.last_mut() {
            Some(atom) if *glyphs == 0 => {
                *atom = atom.start.min(range.start)..atom.end.max(range.end);
            }
            _ => atoms.push(range.clone()),
        }
        atom_of.push(atoms.len() - 1);
    }
    let mut clusters = Vec::with_capacity(count);
    for visual in 0..logical.len() {
        let index = match run.is_rtl() {
            true => logical.len() - 1 - visual,
            false => visual,
        };
        let atom = &atoms[atom_of[index]];
        let relative = (atom.start.checked_sub(span.start)? as u32)
            ..(atom.end.checked_sub(span.start)? as u32);
        clusters.extend(std::iter::repeat_n(relative, logical[index].1));
    }
    if clusters.len() != glyph_run.glyphs().count() {
        return None;
    }
    clusters.truncate(count);
    acde_scene::GlyphText::new(text, clusters, count).map(std::sync::Arc::new)
}

/// acrender: which glyphs of `glyph_run` (in visual order) stand for a tab of `source` that its font has
/// no glyph for, which would show as a box. The text of an inline root is shaped with spaces in their
/// place (`acdom`'s `layout::inline::tabs`), but not that of a text field
fn tab_glyphs(glyph_run: &parley::GlyphRun<'_, TextBrush>, source: &str) -> Vec<usize> {
    let run = glyph_run.run();
    let has_tabs = source
        .get(run.text_range())
        .is_some_and(|text| text.contains('\t'));
    if !has_tabs {
        return Vec::new();
    }
    let of_tabs: Vec<bool> = run
        .visual_clusters()
        .flat_map(|cluster| {
            let is_tab = source.get(cluster.text_range()) == Some("\t");
            cluster.glyphs().map(move |glyph| is_tab && glyph.id == 0)
        })
        .collect();
    if of_tabs.len() != glyph_run.glyphs().count() {
        return Vec::new();
    }
    let tabs = of_tabs.into_iter().enumerate();
    tabs.filter(|(_, is_tab)| *is_tab)
        .map(|(at, _)| at)
        .collect()
}

/// acrender: draws the mark at the end of a line that is cut off, starting at `x` on the line with
/// baseline `baseline`.
fn draw_ellipsis_marker(
    scene: &mut impl PaintScene,
    marker: &parley::Layout<TextBrush>,
    style: Option<&Arc<ComputedStyle>>,
    (x, baseline): (f32, f32),
    color: Color,
    transform: Affine,
    scale: f64,
) {
    let line = marker.lines().next();
    for item in line.iter().flat_map(|line| line.items()) {
        let PositionedLayoutItem::GlyphRun(glyphs) = item else {
            continue;
        };
        let run = glyphs.run();
        let synthetic = Synthetic::of(run, style.map(|style| &**style));
        let outlines = outlines(run.font_size(), scale, synthetic, color);
        let dy = baseline - glyphs.baseline();
        scene.draw_glyphs(
            run.font(),
            run.font_size(),
            outlines.hint,
            bytemuck::cast_slice(run.normalized_coords()),
            outlines.grown,
            Fill::NonZero,
            &acde_scene::Paint::from(color),
            1.0,
            transform,
            outlines.of_glyphs(synthetic.slant),
            glyphs.positioned_glyphs().map(|glyph| acde_scene::Glyph {
                id: glyph.id as _,
                x: glyph.x + x,
                y: glyph.y + dy,
            }),
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_text<'a>(
    scene: &mut impl PaintScene,
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    scale: f64,
    inline_root_id: NodeId,
    ellipsis: Option<Ellipsis<'a>>,
    source: Option<&str>,
    context: &mut DrawTextContext,
    screen: &crate::render::Screen<'_>,
) {
    let DrawTextContext {
        stack,
        on_stack,
        decorated,
        path_scratch,
        deco_boxes,
        deco_at,
        ink,
        color,
        mask,
        layer,
        selected,
        apart,
        moved_lines,
        late,
    } = context;
    let apart = apart.take();
    let moved_lines = std::mem::take(moved_lines);
    let mut late = std::mem::take(late).into_iter().peekable();
    let selected = selected.take();
    let mask = mask.take();
    // acrender: the lines' own pass, or the layer of a positioned span (a mask takes all the text)
    let part = LinePart::of_root(doc, inline_root_id, layer.take());
    // acrender: a printed document's glyph runs carry their text, so its PDF gives copy and search the source text
    // (ligatures included) as Chrome's does
    let all_text = source;
    let typed = source.filter(|text| text.contains('\t'));
    let source = source.filter(|_| mask.is_none() && doc.printing().is_some());
    let color = match mask {
        Some(_) => Some(Color::BLACK),
        None => color.take(),
    };
    stack.clear();
    on_stack.clear();
    decorated.clear();
    path_scratch.clear();
    deco_boxes.clear();
    deco_at.clear();
    let moves = Moves::of_root(doc, inline_root_id, scale);

    // Persistent stack mirroring the ancestor path (inline root -> current run's
    // node) as we walk the runs. The `text-decoration-*` properties are *not*
    // inherited; instead a decoration set on an ancestor is propagated to the
    // descendant text it wraps. Rather than re-resolving styles for the whole
    // ancestor chain on every run, we cache each node's resolved values here and,
    // for each run, only resolve styles for the nodes newly descended into (popping
    // as we ascend). `path_scratch` is a reusable buffer for the run's node path.
    // acrender: no decoration goes under the collapsible white space a line ends with, which
    // Chrome takes out of the line (see draw_inline_backgrounds). It hangs on the side of the
    // inline root's layout direction; lines of a text control's editor (no inline layout of the
    // root's) hold no such white space, as inputs do not wrap and text areas preserve it
    let root_text = doc
        .get_node(inline_root_id)
        .and_then(|root| root.element_data())
        .and_then(|element| element.inline_layout_data.as_deref())
        .filter(|_| apart.is_none());
    // acrender: `text-overflow`, which layout works out but in a text field
    let ellipsis = ellipsis.or_else(|| {
        let (cuts, marker) = root_text?.cut_lines()?;
        let cuts = cuts.into();
        Some(Ellipsis { cuts, marker })
    });
    let rtl = root_text.is_some_and(|text| text.layout.is_rtl());
    let hyphens = root_text.map(|text| &text.hyphens);
    let root_style = doc.get_node(inline_root_id).and_then(|node| node.style());
    let color_of_root = |first_line: bool| {
        let root = TextBrush {
            id: inline_root_id,
            first_line,
        };
        resolve_decoration_entry(doc, root).text_color
    };
    // acrender: the block around an anonymous root, whose inline elements are its children
    let around_root = doc
        .get_node(inline_root_id)
        .filter(|root| root.is_anonymous())
        .and_then(|root| root.parent);
    let shown_lines = {
        let past_text = selected.as_ref().map_or((0.0, 0.0), |s| s.past_text);
        let root = doc.get_node(inline_root_id);
        ShownLines::of(root, past_text, transform, scale, screen)
    };
    // (what percentages of the edges of inline elements are of, and how far under a whole pixel the text is)
    let (basis, drop) = doc.get_node(inline_root_id).map_or((0.0, 0.0), |root| {
        let layout = root.final_layout();
        let around = layout.padding.left + layout.padding.right + layout.border.left;
        let drop = root.layout_data().text_drop * scale as f32;
        (layout.size.width - around - layout.border.right, drop)
    });
    let from_line = mask.map_or(0, |mask| mask.from_line);
    for (index, line) in (from_line..).zip(lines) {
        while let Some((_, backgrounds)) = late.next_if(|(line, _)| *line <= index) {
            scene.append_scene(backgrounds, Affine::IDENTITY);
        }
        if part.skips_line(index) {
            continue;
        }
        let under = (moved_lines.get(index).copied())
            .or_else(|| Some(root_text?.line_part(index)))
            .unwrap_or_default();
        let transform = transform * Affine::translate((0.0, under.into()));
        if !shown_lines.has_at(&line, under) {
            screen.cut_short();
            continue;
        }
        let strip = acdom::node::hanging_white_space(&line, rtl);
        let highlights = selected
            .as_ref()
            .map_or(Vec::new(), |selected| selected.on_line(index));
        let named = !highlights.is_empty() && selected.as_ref().is_some_and(|s| s.named);
        // acrender: the lines that highlights draw at their text, by the highlight
        let mut lines_there: Vec<Vec<LineDecoration>> = Vec::new();
        lines_there.resize_with(highlights.len(), Vec::new);
        // Decorations accumulated for this line, keyed by decorating box, so each box is
        // painted once (spanning all its runs) using its own font — matching Firefox, which
        // draws one decoration per box rather than one stepped segment per differently-sized
        // run. Clearing preserves the allocation for the next line and inline context.
        deco_boxes.clear();
        deco_at.clear();
        // acrender: the runs its decoration lines are left out around
        let mut inks: Vec<InkRun<'_>> = Vec::new();
        let mut runs: Vec<PaintedRun<'_>> = Vec::new();
        // acrender: the rooms beside the bases of ruby annotations on this line
        let mut rooms: Vec<(NodeId, f64, f64)> = Vec::new();

        // acrender: a line that overflows the box shows what leaves room for the mark after it
        let cut = ellipsis.as_ref().and_then(|ellipsis| {
            let at = (ellipsis.cuts).binary_search_by_key(&index, |cut| cut.line);
            ellipsis.cuts.get(at.ok()?).copied()
        });
        let kept = cut.map(|cut| cut.kept);

        for item in line.items() {
            // acrender: the symbol of a list item's inside marker
            if let PositionedLayoutItem::InlineBox(ibox) = &item
                && let Some(item) = acdom::node::InlineEdge::marker_of(ibox.id)
                && part.draws(item)
                && mask.is_none_or(|mask| mask.only.is_none_or(|only| inside(doc, item, only)))
                && let Some(marker) = (doc.get_node(item))
                    .and_then(|node| node.element_data()?.list_item_data.as_deref())
                && let acdom::node::Marker::Symbol(symbol) = &marker.marker
            {
                let x = match rtl {
                    true => ibox.x + ibox.width - symbol.size(),
                    false => ibox.x,
                };
                let at = kurbo::Point::new(x.into(), line.metrics().baseline.into());
                crate::marker::draw(scene, symbol, doc, marker.node, transform, at);
            }
            if let PositionedLayoutItem::InlineBox(ibox) = &item
                && let Some(room) = acdom::node::InlineEdge::ruby_of(ibox.id)
                && kept.is_none_or(|kept| kept.has(ibox.x, ibox.width))
                && let Some(ruby) = doc.get_node(room.node).and_then(|node| node.parent)
            {
                let (x0, x1) = (ibox.x, ibox.x + ibox.width);
                rooms.push((ruby, x0.into(), x1.into()));
                let across = root_text.and_then(|text| text.rubies.across(room.node, index));
                if let Some((x0, x1)) = across.filter(|_| !room.end) {
                    rooms.push((ruby, x0.into(), x1.into()));
                }
            }
            for glyph_run in LineRun::of(item, hyphens) {
                let run = glyph_run.run();
                let font_size = run.font_size();
                let style = glyph_run.style();
                if let Some(only) = mask.and_then(|m| m.only) {
                    if !inside(doc, style.brush.id, only) {
                        continue;
                    }
                }
                if mask.is_none() && !part.draws(style.brush.id) {
                    continue;
                }
                let run_style = doc.text_style(style.brush);
                let synthetic = Synthetic::in_page(run, run_style.map(|style| &**style), doc);
                // Reconcile the stack with this run's ancestor path (inline root -> run
                // node): keep what the stack shares of it, pop the rest, and resolve styles
                // only for the newly-descended nodes. acrender: the walk up from the run stops
                // at the first node on the stack (the path above it is the stack's), so nested
                // spans cost a step each, not a walk each
                path_scratch.clear();
                let mut walk = Some(style.brush);
                let mut shared = 0;
                while let Some(at) = walk {
                    #[cfg(test)]
                    steps::step();
                    if let Some(&at) = on_stack.get(&at) {
                        shared = at + 1;
                        break;
                    }
                    path_scratch.push(at);
                    // (the root's own decorations go on under its first line's, and those of the
                    // blocks around it under its own)
                    let outer = match at.id == inline_root_id && at.first_line {
                        true => Some(at.id),
                        false => doc
                            .get_node(at.id)
                            .and_then(|node| node.decorated_around())
                            .map(|around| around.id),
                    };
                    walk = outer.map(|id| match at.first_line && Some(id) == around_root {
                        true => TextBrush {
                            id: inline_root_id,
                            first_line: true,
                        },
                        false => TextBrush {
                            id,
                            first_line: at.first_line && at.id != inline_root_id,
                        },
                    });
                }
                for entry in stack.drain(shared..) {
                    on_stack.remove(&TextBrush {
                        id: entry.node_id,
                        first_line: entry.first_line,
                    });
                }
                while decorated.last().is_some_and(|&at| at >= shared) {
                    decorated.pop();
                }
                for &at in path_scratch.iter().rev() {
                    let mut entry = resolve_decoration_entry(doc, at);
                    let around = stack.last().filter(|around| around.in_lines);
                    entry.in_lines = around.is_some() || at.id == inline_root_id;
                    if let Some(around) = around.filter(|_| at.id != inline_root_id) {
                        let node = doc.get_node(at.id);
                        let own = (node.zip(doc.get_node(inline_root_id)).zip(root_text))
                            .and_then(|((node, root), text)| node.over_text(root, text, basis));
                        entry.around = own.map(|over| (at.id, over)).or(around.around);
                    }
                    if entry.decoration.is_some() {
                        decorated.push(stack.len());
                    }
                    on_stack.insert(at, stack.len());
                    stack.push(entry);
                }

                // The glyph colour comes from the run's own node (the stack top): `color`
                // inherits, so the innermost inline element already carries the right value.
                let text_color = color
                    .or(stack.last().map(|e| e.text_color))
                    .unwrap_or(Color::BLACK);

                let outlines = outlines(font_size, scale, synthetic, text_color);

                // (what is kept of this run, when it is where the line is cut)
                let (run_x0, advance) = (glyph_run.offset(), glyph_run.advance());
                let whole = (run_x0, run_x0 + advance);
                let cut_here = kept.filter(|kept| !kept.has(run_x0, advance));
                let Some(kept_across) = cut_here.map_or(Some(whole), |kept| kept.part(whole))
                else {
                    continue;
                };

                let blank = typed
                    .filter(|_| !glyph_run.hyphen)
                    .map_or(Vec::new(), |text| tab_glyphs(&glyph_run, text));
                let in_square = (root_text.filter(|_| apart.is_none() && !glyph_run.hyphen))
                    .and_then(|text| text.in_square(glyph_run.run()));
                // acrender: how the highlights on this run look, and which of its glyphs each is on
                let (looks, chosen): (Vec<_>, Vec<_>) = highlights
                    .iter()
                    .filter_map(|on| {
                        let look = on.look(style.brush.id)?;
                        Some((
                            look,
                            selected_glyphs(&glyph_run, in_square.as_ref(), on.places),
                        ))
                    })
                    .unzip();
                let is_lined = looks.iter().any(|look| look.decoration.is_some());
                let marks = emphasis::Marks::of(doc, &glyph_run, root_text);
                let own = run_style.map(|style| &**style);
                // acrender: the text of a box with `visibility: hidden` is not painted; decorations its
                // ancestors propagate are still drawn under the visible text around it
                let shown = run_style.is_none_or(|own| self::shown(own));
                // acrender: moved with the relatively positioned spans it is in
                let mut moved = moves.of(style.brush.id);
                // (besides what `vertical-align` moves it by, which the lines of what it is in do not
                // follow)
                let mut carried = moved;
                if let Some(text) = root_text {
                    carried.y -= f64::from(text.rest_of(style.brush.id));
                    let around = stack.last().and_then(|entry| entry.around);
                    let around = around.map(|(id, over)| (id, over * scale as f32));
                    let with_box = text.moved_with_box(
                        (index, style.brush.id),
                        glyph_run.baseline(),
                        around,
                        drop,
                    );
                    moved.y += f64::from(with_box);
                }
                let across = match named {
                    true => decoration::without_hanging(doc, style.brush.id, kept_across, strip),
                    false => Some(kept_across),
                };
                let across = across.unwrap_or((glyph_run.offset(), glyph_run.offset()));
                runs.push(PaintedRun {
                    font: doc
                        .font_in_palette(glyph_run.run().font(), own)
                        .into_owned(),
                    style: own,
                    synthetic,
                    outlines,
                    color: text_color,
                    stroke: own.and_then(|own| painted::stroke_of(own, scale)),
                    stroke_first: own.is_some_and(painted::is_stroked_first),
                    shown,
                    upright: match &apart {
                        Some(upright) => upright.has_run(glyph_run.run()),
                        None if glyph_run.hyphen => glyph_run.upright,
                        None => (root_text).is_some_and(|text| text.is_upright(glyph_run.run())),
                    },
                    in_square,
                    moved,
                    cut: cut_here,
                    blank,
                    parts: match own {
                        Some(own) => Part::of(&looks, &chosen, *own.color()),
                        None => Vec::new(),
                    },
                    marks: marks.map(|marks| marks.only(cut_here)),
                    decorations: Vec::new(),
                    across: (across.0.into(), across.1.into()),
                    font_height: font_height(root_text, &glyph_run),
                    run: glyph_run,
                });
                // Accumulate this run's contribution to each decorating box on its ancestor
                // path. The decoration is drawn once per box for the whole line, so mixed font
                // sizes within a box produce a single straight line rather than one stepped
                // segment per run.
                // acrender: only when some box on the path has a decoration
                let Some(painted) =
                    (runs.last_mut()).filter(|_| shown && (is_lined || !decorated.is_empty()))
                else {
                    continue;
                };
                let glyph_run = &painted.run;
                let run = glyph_run.run();
                let metrics = run.font_metrics();
                // (of the element's text, also where that is in capitals made smaller)
                let own_size = root_text.map_or(font_size, |text| text.font_size(glyph_run));
                let of_own = own_size / font_size;
                let (style, css_font_size) = (glyph_run.style(), own_size as f64 / scale);
                let geometry = DecorationRunGeometry {
                    baseline: glyph_run.baseline(),
                    ascent: metrics.ascent * of_own,
                    descent: metrics.descent * of_own,
                    underline_offset: metrics.underline_offset * of_own,
                    underline_size: metrics.underline_size * of_own,
                    strikethrough_size: metrics.strikethrough_size * of_own,
                    font_size: own_size,
                    css_font_size,
                };
                let run_node_id = style.brush.id;
                let shown = decoration::without_hanging(doc, run_node_id, kept_across, strip);
                let Some((run_x0, run_x1)) = shown else {
                    continue;
                };
                let (run_x0, run_x1) = (run_x0 as f64, run_x1 as f64);
                painted.across = (run_x0, run_x1);

                let skips = own.map(|own| *own.groups.text_decoration_skip_ink());
                let ink_run = match skips {
                    None | Some(TextDecorationSkipInk::None) => None,
                    Some(skips) => {
                        inks.push(InkRun {
                            run: glyph_run.clone(),
                            synthetic,
                            embolden: synthetic_bold(font_size, scale, synthetic.bold),
                            kept: cut_here,
                            through: match painted.upright || painted.in_square.is_some() {
                                true => vec![true; glyph_run.glyphs().count()],
                                false => all_text
                                    .filter(|_| {
                                        skips == TextDecorationSkipInk::Auto && !glyph_run.hyphen
                                    })
                                    .map_or(Vec::new(), |text| east_asian_glyphs(glyph_run, text)),
                            },
                        });
                        Some(inks.len() - 1)
                    }
                };
                let colored = match highlights.is_empty() {
                    true => Vec::new(),
                    false => {
                        let own = named.then_some(painted.color);
                        highlight_colors(&highlights, run_node_id, (run_x0, run_x1), own)
                    }
                };
                for (place, lines) in lines_there.iter_mut().enumerate() {
                    let looks = painted.looks_on(&highlights[..=place], (run_x0, run_x1));
                    let mut last = None;
                    for (x0, x1, look) in looks {
                        let Some(deco) = look.decoration.clone() else {
                            continue;
                        };
                        if last.replace(deco.clone()) == Some(deco.clone())
                            && let Some(line) = lines.last_mut()
                        {
                            line.covered.push((x0, x1));
                            continue;
                        }
                        lines.push(LineDecoration {
                            node_id: run_node_id,
                            first_line: true,
                            shift: moved,
                            deco,
                            covered: vec![(x0, x1)],
                            own: Some(geometry.clone()),
                            first: None,
                            selected: Vec::new(),
                            runs: ink_run.into_iter().collect(),
                        });
                    }
                }
                for &at in decorated.iter() {
                    let entry = &stack[at];
                    // acrender: the runs a span moves have their own piece of the line
                    // (as a key: a zero is a zero whatever its sign)
                    let key = (entry.node_id, entry.first_line, in_units(carried));
                    let is_own =
                        entry.node_id == run_node_id && entry.first_line == style.brush.first_line;
                    let idx = *deco_at.entry(key).or_insert_with(|| {
                        let is_inline = (doc.get_node(entry.node_id))
                            .is_some_and(|node| node.is_non_atomic_inline());
                        let shift = match root_text.filter(|_| !is_inline && !is_own) {
                            Some(text) => {
                                let at = (index, inline_root_id);
                                let baseline = line.metrics().baseline;
                                let with_box = text.moved_with_box(at, baseline, None, drop);
                                carried + Vec2::new(0.0, with_box.into())
                            }
                            None => moved,
                        };
                        deco_boxes.push(LineDecoration {
                            node_id: entry.node_id,
                            first_line: entry.first_line,
                            shift,
                            deco: entry.decoration.clone().unwrap(),
                            covered: Vec::new(),
                            own: None,
                            first: None,
                            selected: Vec::new(),
                            runs: Vec::new(),
                        });
                        deco_boxes.len() - 1
                    });
                    painted.decorations.push(idx);
                    let acc = &mut deco_boxes[idx];
                    acc.cover(run_x0, run_x1);
                    acc.runs.extend(ink_run);
                    acc.selected.extend_from_slice(&colored);
                    if acc.first.is_none() {
                        acc.first = Some(geometry.clone());
                    }
                    // A run whose innermost node is the box itself is the box's own text, so
                    // its font is the one Firefox positions and sizes the decoration with.
                    if is_own {
                        acc.own = Some(geometry.clone());
                        acc.shift = moved;
                    }
                }
            }
        }

        // acrender: a line under a base goes on under the rooms beside it, and
        // under the text next to those that its annotation is over
        if !deco_boxes.is_empty() {
            for (ruby, x0, x1) in rooms {
                let shift = in_units(moves.of(ruby));
                let mut at = Some(ruby);
                while let Some(id) = at {
                    for first_line in [false, true] {
                        if let Some(&place) = deco_at.get(&(id, first_line, shift)) {
                            deco_boxes[place].cover(x0, x1);
                        }
                    }
                    at = (id != inline_root_id)
                        .then(|| doc.get_node(id).and_then(|node| node.parent))
                        .flatten();
                }
            }
        }

        let mut lines_of = |deco_boxes: &[LineDecoration]| match deco_boxes.is_empty() {
            true => Vec::new(),
            false => lines_of(
                transform,
                scale,
                deco_boxes,
                doc,
                root_text,
                (index, line.metrics().baseline),
                mask.is_some(),
                screen,
                (&inks, ink),
            ),
        };
        let decorations = lines_of(deco_boxes);
        let of_highlights: Vec<_> = lines_there.iter().flat_map(|own| lines_of(own)).collect();
        if mask.is_none() {
            painted::paint_shadows(scene, &runs, &decorations, transform, scale);
        }
        if !highlights.is_empty() {
            painted::paint_behind(scene, &runs, &highlights, transform);
        }
        if !highlights.is_empty() {
            painted::paint_shadows_of_highlights(scene, &runs, transform, scale);
        }
        // (outermost boxes first: those in them are drawn over them)
        let decorate = |scene: &mut _, through: bool| {
            for lines in decorations.iter().chain(&of_highlights) {
                let at = transform * Affine::translate(lines.shift);
                lines.paint(scene, at, Some(through), None);
            }
        };
        decorate(scene, false);
        for painted in &runs {
            let at = transform * Affine::translate(painted.moved);
            if painted.shown {
                let stroke = painted.stroke.as_ref().map(|(_, stroke)| *stroke);
                let stroke = color.or(stroke).unwrap_or(painted.color);
                let count = painted.glyphs(Which::All).count();
                let source = source.filter(|_| {
                    painted.blank.is_empty()
                        && painted.parts.is_empty()
                        && painted.stroke.is_none()
                        && !painted.run.hyphen
                });
                let run = painted.run.run();
                let printed = source.map(|_| painted.placed(at, Which::All));
                match source.and_then(|source| glyph_text(&painted.run, source, count)) {
                    Some(text) => scene.draw_glyph_run(acde_scene::GlyphRunCommand {
                        font_data: painted.font.clone(),
                        font_size: run.font_size(),
                        hint: painted.outlines.hint,
                        normalized_coords: bytemuck::cast_slice(run.normalized_coords()).to_vec(),
                        embolden: painted.outlines.grown,
                        style: Fill::NonZero.into(),
                        brush: acde_scene::Paint::from(painted.color),
                        brush_alpha: 1.0,
                        transform: printed.as_ref().map_or(at, |(at, _)| *at),
                        glyph_transform: painted.outlines.of_glyphs(painted.synthetic.slant),
                        glyphs: printed.map_or_else(Vec::new, |(_, glyphs)| glyphs),
                        text: Some(text),
                    }),
                    None => painted.paint(scene, (painted.color, stroke), at, painted.rest()),
                }
                for (place, part) in painted.parts.iter().enumerate() {
                    let color = part.color().unwrap_or(painted.color);
                    painted.paint(scene, (color, stroke), at, Which::Part(place));
                }
                if let (Some(marks), Some(own)) = (&painted.marks, painted.style) {
                    let color = color.unwrap_or_else(|| emphasis::color(own));
                    marks.paint(scene, scale, color, at);
                }
            }
        }
        decorate(scene, true);
        // the mark in the box's own font and colour
        if let Some((cut, marker)) = cut.zip(ellipsis.as_ref().map(|ellipsis| ellipsis.marker))
            && part.is_lines()
            && mask.is_none_or(|mask| mask.only.is_none_or(|only| only == inline_root_id))
            && root_style.is_none_or(|style| shown(style))
        {
            let at = (cut.mark, line.metrics().baseline);
            let color = color.unwrap_or_else(|| color_of_root(index == 0));
            draw_ellipsis_marker(scene, marker, root_style, at, color, transform, scale);
        }
    }

    // acrender: the mark where text is cut off
    if let Some((mark, layout)) = root_text.and_then(|text| text.shown_mark())
        && part.is_lines()
        && mask.is_none_or(|mask| mask.only.is_none_or(|only| only == inline_root_id))
        && root_style.is_none_or(|style| shown(style))
    {
        let color = color.unwrap_or_else(|| color_of_root(mark.in_first_line));
        let under = root_text.map_or(0.0, |text| text.line_part(mark.line));
        let at = (mark.x, mark.baseline + under);
        draw_ellipsis_marker(scene, layout, root_style, at, color, transform, scale);
    }
}

/// acrender: the lines of a text that show: of those before and after them nothing is drawn, which counts where a
/// text of thousands of lines is scrolled
pub(crate) struct ShownLines {
    /// From where to where a line shows of which something is there
    rows: (f64, f64),
}

impl ShownLines {
    /// Of the inline root or the text field `node`, whose lines `transform` places and whose highlights
    /// reach `past_text` (see [`Selected::past_text`])
    pub(crate) fn of(
        node: Option<&acdom::Node>,
        past_text: (f64, f64),
        transform: Affine,
        scale: f64,
        screen: &crate::render::Screen<'_>,
    ) -> Self {
        let element = node.and_then(|node| node.element_data());
        let text = element.and_then(|element| element.inline_layout_data.as_deref());
        let past_line = match text {
            Some(text) => Some(text.ink_past_line),
            None => node.and_then(|node| node.style()).map(|style| {
                let reach = acdom::text_outsets(style, 0.0);
                (reach.top, reach.bottom)
            }),
        };
        let seen = screen.seen(transform);
        let rows = past_line.map_or((f64::NEG_INFINITY, f64::INFINITY), |(over, under)| {
            let (over, under) = (over + past_text.0, under + past_text.1);
            // (what sticks is drawn away from its line)
            let stuck = text.into_iter().flat_map(|text| text.stuck.values());
            let (up, down) = stuck.fold((0.0f64, 0.0f64), |(up, down), by| {
                (up.max((-by.y).into()), down.max(by.y.into()))
            });
            let (over, under) = (over + up, under + down);
            (seen.y0 - under * scale - 1.0, seen.y1 + over * scale + 1.0)
        });
        Self { rows }
    }

    fn has(&self, line: &Line<'_, TextBrush>) -> bool {
        self.has_at(line, 0.0)
    }

    /// Whether `line` shows, drawn `under` where it was laid out
    fn has_at(&self, line: &Line<'_, TextBrush>, under: f32) -> bool {
        let metrics = line.metrics();
        let top = metrics.block_min_coord.min(metrics.content_block_min_coord) + under;
        let bottom = metrics.block_max_coord.max(metrics.content_block_max_coord) + under;
        f64::from(bottom) >= self.rows.0 && f64::from(top) <= self.rows.1
    }

    /// The part of the bytes `range` that is in the lines from the first that shows to the last
    pub(crate) fn cut(
        &self,
        layout: &Layout<TextBrush>,
    ) -> impl Fn((usize, usize)) -> Option<(usize, usize)> + use<> {
        let mut shown = layout.lines().filter(|line| self.has(line));
        let first = shown.next().map(|line| line.text_range());
        let last = shown.next_back().map(|line| line.text_range());
        let bytes = first.map(|first| (first.start, last.unwrap_or(first).end));
        move |(from, to)| {
            let (start, end) = bytes?;
            let (from, to) = (from.max(start), to.min(end));
            (from < to).then_some((from, to))
        }
    }
}

/// acrender: which glyphs of a run are selected: those with their middle in one of the selected
/// stretches of the line; a glyph without an advance (a combining mark) goes with its base
fn selected_glyphs(
    run: &LineRun<'_>,
    square: Option<&InSquare>,
    places: &[(usize, f64, f64)],
) -> Vec<bool> {
    let font = square.and_then(|_| UprightFont::of(run.run()));
    let start = square.map_or(run.offset(), |square| square.left);
    let mut chosen: Vec<Option<bool>> = run
        .positioned_glyphs()
        .scan(start, |x, glyph| {
            let wide = (font.as_ref()).map_or(glyph.advance, |font| font.width(glyph.id));
            let middle = *x + wide / 2.0;
            *x += wide;
            let middle = square.map_or(middle, |square| square.along(run.offset(), middle));
            let middle = f64::from(middle);
            let inside = || {
                places
                    .iter()
                    .any(|&(_, x0, x1)| x0 <= middle && middle < x1)
            };
            Some((wide != 0.0).then(inside))
        })
        .collect();
    let mut last = None;
    let mut take = |glyph: &mut Option<bool>| match *glyph {
        Some(own) => last = Some(own),
        None => *glyph = last,
    };
    match run.run().is_rtl() {
        true => chosen.iter_mut().rev().for_each(&mut take),
        false => chosen.iter_mut().for_each(&mut take),
    }
    chosen.into_iter().map(|c| c == Some(true)).collect()
}

/// acrender: the stretches of what is from `x0` to `x1` on a line that highlights of the text of `node` are on, with
/// those that are
fn highlight_pieces(
    highlights: &[OnLine<'_>],
    node: NodeId,
    (x0, x1): (f64, f64),
) -> Vec<(f64, f64, Vec<usize>)> {
    let mut on = Vec::new();
    for (place, highlight) in highlights.iter().enumerate() {
        if highlight.look(node).is_some() {
            on.extend((highlight.within((x0, x1))).map(|(from, to)| (from, to, place)));
        }
    }
    let mut edges: Vec<f64> = on.iter().flat_map(|&(from, to, _)| [from, to]).collect();
    edges.sort_by(f64::total_cmp);
    edges.dedup();
    let pieces = edges.windows(2).map(|edge| {
        let here = on.iter().filter(|on| on.0 <= edge[0] && on.1 >= edge[1]);
        (edge[0], edge[1], here.map(|on| on.2).collect())
    });
    pieces
        .filter(|(.., on): &(_, _, Vec<_>)| !on.is_empty())
        .collect()
}

/// acrender: those that they colour, with the colour of the last that gives one there, `own` where none does
fn highlight_colors(
    highlights: &[OnLine<'_>],
    node: NodeId,
    across: (f64, f64),
    own: Option<Color>,
) -> Vec<(f64, f64, Color)> {
    let mut colored: Vec<(f64, f64, Color)> = Vec::new();
    for (from, to, on) in highlight_pieces(highlights, node, across) {
        let mut colors = (on.iter().rev()).filter_map(|&at| highlights[at].look(node)?.color);
        let Some(color) = colors.next().or(own) else {
            continue;
        };
        match colored.last_mut() {
            Some(last) if last.1 == from && last.2 == color => last.1 = to,
            _ => colored.push((from, to, color)),
        }
    }
    colored
}

/// acrender: paints what is behind highlighted text
pub(crate) fn draw_behind(scene: &mut impl PaintScene, transform: Affine, behind: &[Behind]) {
    for piece in behind {
        let at = transform * Affine::translate(piece.shift);
        let part = piece.part((piece.rect.x0, piece.rect.x1));
        let [x0, y0, x1, y1] = snap_to_device(at, part);
        let rect = Rect::new(x0, y0, x1, y1);
        scene.fill(Fill::NonZero, at, piece.color, None, &rect);
    }
}

/// The highlight rectangles for the selected part of a layout, by line.
///
/// acrender: each run's piece in the highlight of the element its text is in, moved with the
/// relatively positioned spans that move it (`moves`); what is between the runs has the root's
pub(crate) fn behind_selection(
    text: &TextLayout,
    root: NodeId,
    selected: &Selected,
    moves: &Moves<'_>,
    shown: &ShownLines,
) -> Vec<Behind> {
    let layout = &text.layout;
    let mut behind = Vec::new();
    let of_root = selected.highlight(root);
    let space = selected.goes_on.then(|| space_after(layout)).flatten();
    let Some((start, end)) = shown.cut(layout)(selected.range) else {
        return behind;
    };
    text.highlight_geometry(start..end, |rect, line_idx| {
        let mut rect = kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1);
        // (what is behind the cut of a line is not there)
        if let Some(kept) = text.kept_of_line(line_idx) {
            let Some((x0, x1)) = kept.part((rect.x0 as f32, rect.x1 as f32)) else {
                return;
            };
            (rect.x0, rect.x1) = (rect.x0.max(x0.into()), rect.x1.min(x1.into()));
        }
        // where the last run's piece goes on with the space after the text
        let mut after = (f64::NEG_INFINITY, f64::INFINITY);
        if let Some((line, end, space)) = space
            && line == line_idx
        {
            if space < 0.0 && (rect.x0 - end).abs() < 0.5 {
                rect.x0 = end + space;
                after.0 = end;
            } else if space > 0.0 && (rect.x1 - end).abs() < 0.5 {
                rect.x1 = end + space;
                after.1 = end;
            }
        }
        let mut fill = |node, shift: Vec2, (x0, x1), square, color: Option<Color>| {
            behind.extend(color.map(|color| Behind {
                line: line_idx,
                node,
                shift,
                rect: Rect::new(x0, rect.y0, x1, rect.y1),
                square,
                color,
            }));
        };
        // acrender: the pieces of the highlight that are not the root's, or are moved
        let mut own: Vec<(f64, f64)> = Vec::new();
        if (moves.text.is_some() || selected.styled() || text.has_squares())
            && let Some(line) = layout.get(line_idx)
        {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let id = run.style().brush.id;
                let shift = moves.of(id);
                let color = selected.highlight(id);
                let (x0, x1) = (run.offset() as f64, (run.offset() + run.advance()) as f64);
                let x0 = if x0 <= after.0 {
                    rect.x0
                } else {
                    x0.max(rect.x0)
                };
                let x1 = if x1 >= after.1 {
                    rect.x1
                } else {
                    x1.min(rect.x1)
                };
                let square = text.in_square(run.run()).and_then(|square| {
                    let middle = run.baseline() - UprightFont::of(run.run())?.middle();
                    Some((square, run.offset(), middle))
                });
                let relative = selected
                    .look(id)
                    .is_some_and(crate::selection::Look::is_relative);
                let is_as_root = shift == kurbo::Vec2::ZERO && color == of_root && !relative;
                if is_as_root && square.is_none() || x1 <= x0 {
                    continue;
                }
                fill(id, shift, (x0, x1), square, color);
                own.push((x0, x1));
            }
        }
        own.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut from = rect.x0;
        for (x0, x1) in own.into_iter().chain([(rect.x1, rect.x1)]) {
            if x0 > from {
                fill(root, Vec2::ZERO, (from, x0), None, of_root);
            }
            from = from.max(x1);
        }
    });
    behind
}

/// acrender: the space that shows the selection going on after the end of the text, as Chrome has
/// it: where the last line ends and how much wider the highlight is there (to the left in RTL)
fn space_after(layout: &Layout<TextBrush>) -> Option<(usize, f64, f64)> {
    let line = layout.lines().last()?;
    let runs = line.items().filter_map(|item| match item {
        PositionedLayoutItem::GlyphRun(run) => Some(run),
        PositionedLayoutItem::InlineBox(_) => None,
    });
    let by_place = |a: &parley::GlyphRun<'_, _>, b: &parley::GlyphRun<'_, _>| {
        a.offset().total_cmp(&b.offset())
    };
    let rtl = layout.is_rtl();
    let run = match rtl {
        true => runs.min_by(by_place)?,
        false => runs.max_by(by_place)?,
    };
    let space = space_advance(run.run())?;
    Some(match rtl {
        true => (layout.len() - 1, run.offset() as f64, -space),
        false => (
            layout.len() - 1,
            (run.offset() + run.advance()) as f64,
            space,
        ),
    })
}

/// acrender: whether a box's own painting shows (`visibility: visible`)
fn shown(style: &values::ComputedStyle) -> bool {
    *style.groups.visibility() == Visibility::Visible
}

/// acrender: the rectangle `[x0, y0, x1, y1]` with its edges moved to the nearest device pixel
/// (halves up) where `transform` only translates; unchanged under any other transform
pub(crate) fn snap_to_device(transform: Affine, rect: [f64; 4]) -> [f64; 4] {
    let [a, b, c, d, tx, ty] = transform.as_coeffs();
    let snap = |v: f64, t: f64| (v + t + 0.5).floor() - t;
    let [x0, y0, x1, y1] = rect;
    // (the lines of vertical text are turned)
    let is_turned = (a, d) == (0.0, 0.0) && b * c == -1.0 && b.abs() == 1.0;
    if is_turned {
        // (an edge along is one of the page's height, and halves go to the pixel under it there)
        let turned = |v: f64, by: f64, t: f64| snap(v * by, t) * by;
        return [
            turned(x0, b, ty),
            turned(y0, c, tx),
            turned(x1, b, ty),
            turned(y1, c, tx),
        ];
    }
    if (a, b, c, d) != (1.0, 0.0, 0.0, 1.0) {
        return rect;
    }
    [snap(x0, tx), snap(y0, ty), snap(x1, tx), snap(y1, ty)]
}

/// acrender: the steps drawing the lines of an inline root takes up the tree from its runs and
/// through the pieces of its inline elements (tests only)
#[cfg(test)]
pub(crate) mod steps {
    use std::cell::Cell;

    thread_local! {
        static STEPS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn step() {
        STEPS.with(|steps| steps.set(steps.get() + 1));
    }

    /// The steps since the last call
    pub(crate) fn take() -> usize {
        STEPS.with(|steps| steps.replace(0))
    }
}
