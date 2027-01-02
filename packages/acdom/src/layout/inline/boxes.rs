use crate::maps::HashMap;
use crate::traits::node_id::NodeId;
use acss::properties::keywords::BaselineSource;
use taffy::{
    AvailableSpace, CompactLength, CoreStyle as _, LayoutInput, LayoutPartialTree as _,
    MaybeMath as _, MaybeResolve as _, Overflow, ResolveOrZero as _, RunMode, Size,
};

#[cfg(feature = "floats")]
use taffy::{BlockItemStyle as _, Clear, Float};

use acss_taffy::StyleFlags;

use crate::layout::LayoutPassState;
use crate::layout::display::{Display, DisplayInside};
use crate::layout::{dom_node_id, resolve_calc_value};
use crate::node::TextBrush;

/// Subtract a child's margins from the definite axes of the available space it is laid out in.
/// Taffy's convention is that the parent subtracts a child's margins from the available space
/// before passing it to the child, and that the child does not subtract them again.
fn subtract_margins(mut child_inputs: LayoutInput, margin: taffy::Rect<f32>) -> LayoutInput {
    child_inputs.available_space = child_inputs
        .available_space
        .maybe_sub(margin.sum_axes())
        .maybe_max(Size::ZERO);
    child_inputs
}

/// acrender: where the content of a box can be scrolled to sideways
#[derive(Clone, Copy, Debug)]
pub(crate) enum Scrolls {
    /// The box is no scroll container
    No,
    /// From its left edge on
    Right,
    /// From its right edge on, which is as far from the left one, as in a box written from right to left
    Left(f32),
}

impl Scrolls {
    pub(crate) fn of(is_scroll_container: bool, direction: taffy::Direction, width: f32) -> Self {
        match (is_scroll_container, direction) {
            (false, _) => Self::No,
            (true, taffy::Direction::Ltr) => Self::Right,
            (true, taffy::Direction::Rtl) => Self::Left(width),
        }
    }
}

/// acrender: what a box laid out in an inline root (in its lines, or in its spans) reaches in the
/// root's scrollable overflow, as Taffy has a box add its children's
/// (`compute_scrollable_overflow_contribution`): its border box, and its own scrollable overflow
/// where its `overflow` (and `contain`) let that out. `frame` is the root's padding box (its border
/// widths), which the root's overflow is measured from. `None` for an empty box, or one wholly
/// before the scroll origin of a root that `scrolls`
pub(crate) fn overflow_reach(
    layout: &taffy::Layout,
    frame: taffy::Point<f32>,
    (overflow, contain): (taffy::Point<Overflow>, taffy::Contain),
    scrolls: Scrolls,
) -> Option<taffy::Rect<f32>> {
    let own = layout.scrollable_overflow_rect.rect();
    let own = taffy::Rect {
        left: own.left + layout.border.left,
        right: own.right + layout.border.left,
        top: own.top + layout.border.top,
        bottom: own.bottom + layout.border.top,
    };
    let clips = overflow.x.is_scroll_container()
        || overflow.y.is_scroll_container()
        || contain.contains_scrollable_overflow();
    let propagates_x = !clips && overflow.x == Overflow::Visible;
    let propagates_y = !clips && overflow.y == Overflow::Visible;
    let width = match propagates_x {
        true => layout.size.width.max(own.right),
        false => layout.size.width,
    };
    let height = match propagates_y {
        true => layout.size.height.max(own.bottom),
        false => layout.size.height,
    };
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let x = layout.location.x - frame.x;
    let y = layout.location.y - frame.y;
    let reach = taffy::Rect {
        left: x + if propagates_x { own.left.min(0.0) } else { 0.0 },
        right: x + width,
        top: y + if propagates_y { own.top.min(0.0) } else { 0.0 },
        bottom: y + height,
    };
    // acrender: a box wholly before the scroll origin cannot be scrolled to
    let is_reachable = match scrolls {
        Scrolls::No => true,
        Scrolls::Right => reach.right > 0.0 && reach.bottom > 0.0,
        Scrolls::Left(width) => reach.left < width && reach.bottom > 0.0,
    };
    is_reachable.then_some(reach)
}

/// Layout inputs for an atomic inline box, with any sizing keyword on its `width` style
/// (`min-content`, `max-content`, `fit-content`, `fit-content(...)`, `stretch`) resolved
/// into the available space or known width the box is measured with.
pub(super) fn inline_box_inputs(
    width_style: taffy::Dimension,
    margin: taffy::Rect<f32>,
    child_inputs: LayoutInput,
) -> LayoutInput {
    let mut inputs = subtract_margins(child_inputs, margin);
    let stretch_width = inputs.available_space.width.into_option();
    let percent_basis = child_inputs.parent_size.width;

    match width_style.tag() {
        CompactLength::MIN_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MinContent,
        CompactLength::MAX_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MaxContent,
        CompactLength::FIT_CONTENT_PX_TAG => {
            inputs.available_space.width = AvailableSpace::Definite(width_style.value())
        }
        CompactLength::FIT_CONTENT_PERCENT_TAG => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(basis * width_style.value());
            }
        }
        CompactLength::FIT_CONTENT_KEYWORD_TAG => {
            if let Some(width) = stretch_width {
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ if width_style.is_fit_content_calc() => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(resolve_calc_value(width_style.calc_value(), basis));
            }
        }
        CompactLength::STRETCH_TAG => {
            if let Some(width) = stretch_width {
                inputs.known_dimensions.width = Some(width);
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ => {}
    }
    inputs
}

/// What is known of the text the boxes are in: the edges whose other side is theirs, the annotations, and
/// where boxes on the middle of their line are, and those not on its baseline
type KnownOfBoxes<'a> = (
    Option<&'a [u64]>,
    &'a crate::node::Rubies,
    (
        &'a HashMap<NodeId, f32>,
        &'a super::Middles,
        &'a super::RaisedBoxes,
    ),
);

impl LayoutPassState<'_> {
    /// acrender: how far relative positioning moves each node in the lines of the inline root
    /// `root_id` (see [`TextLayout::span_shifts`](crate::node::TextLayout::span_shifts)), and the
    /// positioned spans in them, which paint as layers (see
    /// [`TextLayout::span_layers`](crate::node::TextLayout::span_layers), but for their bounds,
    /// [`span_layer_bounds`]), worked out top-down in one walk of its inline content in tree order:
    /// a span moves by what moves its parent and by its own offset, `left` / `right` of the root's
    /// `content` width (`left` wins, `right` in an RTL root), `top` / `bottom` of its height when
    /// that is `definite_height` (`top` wins; otherwise a percentage counts as `auto`), as in
    /// Chrome 159; text and boxes move with their parent, and are in the layer of the innermost
    /// positioned span they are in
    pub(crate) fn inline_span_shifts(
        &self,
        (root_id, text): (NodeId, &crate::node::TextLayout),
        content: Size<f32>,
        definite_height: bool,
    ) -> (HashMap<NodeId, taffy::Point<f32>>, crate::node::SpanLayers) {
        let root = &self.nodes[root_id];
        let rtl = self.child_layout_style(root).direction() == taffy::Direction::Rtl;
        let frame = self.frame();
        let mut shifts = HashMap::default();
        let font_reach =
            |node: &crate::Node| 2.0 * node.style().map_or(0.0, |style| style.font_size());
        let mut layers = crate::node::SpanLayers {
            reach: font_reach(root),
            ..Default::default()
        };
        let mut boxes: Vec<(NodeId, u32)> = Vec::new();
        let mut place = 0u32;
        // (node, the shift of its parent, the layer it is in); the children of a node are pushed
        // in reverse, so that they are taken in tree order
        let mut pending: Vec<(NodeId, taffy::Point<f32>, Option<NodeId>)> = Vec::new();
        // (what is in a span moved by a part of a pixel moves with it)
        let mut rests: HashMap<NodeId, f32> = HashMap::default();
        let scale = text.layout.scale();
        let in_flow = |node: &crate::Node| self.nodes.inline_content(root_id, node).into_iter();
        pending.extend(in_flow(root).rev().map(|id| (id, taffy::Point::ZERO, None)));
        while let Some((id, shift, layer)) = pending.pop() {
            #[cfg(test)]
            crate::node::shift_work::step();
            let node = &self.nodes[id];
            if node.is_in_top_layer() {
                continue;
            }
            let span = node.is_non_atomic_inline();
            let contents = node
                .display_style()
                .is_some_and(|display| display.inside() == DisplayInside::Contents);
            if span {
                let edges = node.inline_padding_border(content.width);
                let reach = font_reach(node) + edges.top.max(edges.bottom);
                layers.reach = layers.reach.max(reach);
            }
            let shift = match span {
                true => self
                    .relative_offset(id, content, definite_height, rtl)
                    .map(|offset| crate::node::flow_shift(frame, offset))
                    .map_or(shift, |offset| taffy::Point {
                        x: shift.x + offset.x,
                        y: shift.y + offset.y,
                    }),
                false => shift,
            };
            if text.lifted.is_some() {
                let rest = match span {
                    true => text.rest_of(id) / scale,
                    false => (node.parent.and_then(|at| rests.get(&at)))
                        .copied()
                        .unwrap_or_default(),
                };
                if rest != 0.0 {
                    rests.insert(id, rest);
                    let y = shift.y + rest;
                    shifts.insert(id, taffy::Point { x: shift.x, y });
                } else if shift != taffy::Point::ZERO {
                    shifts.insert(id, shift);
                }
            } else if shift != taffy::Point::ZERO {
                shifts.insert(id, shift);
            }
            let layer = match span && node.is_layered_inline() {
                true => {
                    layers.spans.push((id, place));
                    if let Some(outer) = layer {
                        layers.outer.insert(id, outer);
                    }
                    Some(id)
                }
                false => layer,
            };
            if let Some(layer) = layer {
                layers.of.insert(id, layer);
            }
            if !span && !contents && node.is_element() {
                boxes.push((id, place));
            }
            place += 1;
            if span || contents {
                pending.extend(in_flow(node).rev().map(|id| (id, shift, layer)));
            }
        }
        if !layers.spans.is_empty() {
            layers.boxes = boxes.into_iter().collect();
        }
        (shifts, layers)
    }

    /// acrender: the offset of the relatively positioned inline span `id` (see
    /// [`inline_span_shifts`](Self::inline_span_shifts)); `None` when it is not one or does not move
    fn relative_offset(
        &self,
        id: NodeId,
        content: Size<f32>,
        definite_height: bool,
        rtl: bool,
    ) -> Option<taffy::Point<f32>> {
        let style = self.child_layout_style(&self.nodes[id]);
        if style.position() != taffy::Position::Relative {
            return None;
        }
        let inset = style.inset();
        let height = definite_height.then_some(content.height);
        let left = inset.left.maybe_resolve(content.width, resolve_calc_value);
        let right = inset.right.maybe_resolve(content.width, resolve_calc_value);
        let top = inset.top.maybe_resolve(height, resolve_calc_value);
        let bottom = inset.bottom.maybe_resolve(height, resolve_calc_value);
        let x = match rtl {
            true => right.map(|x| -x).or(left),
            false => left.or(right.map(|x| -x)),
        };
        let y = top.or(bottom.map(|y| -y));
        let offset = taffy::Point {
            x: x.unwrap_or(0.0),
            y: y.unwrap_or(0.0),
        };
        (offset != taffy::Point::ZERO).then_some(offset)
    }

    /// acrender: lay out the out-of-flow boxes of the inline root `node_id` whose containing block
    /// is one of its inline spans (CSS2 §10.1: the span is positioned, or for `fixed` boxes
    /// filtered), out of `output.oof_candidates`, and give the ids of those laid out. Their
    /// containing block is the rectangle from the padding box of the span's first fragment to that
    /// of its last (their start and end edges as the span's `direction` has them, and no narrower
    /// than nothing), moved by the span's relative offsets; the inline root holds them, as it has
    /// no box of its own. The root claimed them all before, as its own padding box: Chrome 159 puts
    /// a 14px `left: 0; top: 0` box in a relatively positioned label 22px into a cell with 3px
    /// borders and 14px / 9px padding at the label, 19,130 on the page, and acdom put it at 5,117
    pub(crate) fn lay_out_boxes_in_positioned_spans(
        &mut self,
        node_id: taffy::NodeId,
        output: &mut taffy::LayoutOutput,
    ) -> Vec<taffy::NodeId> {
        let root_id = crate::dom_node_id(node_id);
        let mut hoisted = Vec::new();
        let mut cut_off = Vec::new();
        let mut pending = output.oof_candidates.take();
        // acrender: a box laid out in a span can surface boxes that a span further out holds
        while !pending.is_empty() {
            let mut by_span: Vec<(NodeId, Vec<taffy::OofCandidate>)> = Vec::new();
            let mut rest = taffy::OofCandidates::new();
            for candidate in pending.as_slice() {
                match self.span_holding(root_id, candidate) {
                    Some(span) => match by_span.iter_mut().find(|(id, _)| *id == span) {
                        Some((_, list)) => list.push(*candidate),
                        None => by_span.push((span, vec![*candidate])),
                    },
                    None => rest.push(*candidate),
                }
            }
            if by_span.is_empty() {
                output.oof_candidates.append(&mut rest);
                break;
            }
            pending = rest;
            for (span, candidates) in by_span {
                let area = self.span_containing_block(root_id, span, &candidates[0]);
                let style = self.child_layout_style(&self.nodes[span]);
                let direction = style.direction();
                drop(style);
                let claims = self.nodes[span]
                    .style()
                    .map_or(taffy::ContainingBlockClaims::NONE, |style| {
                        acss_taffy::convert::inline_containing_block_claims(style)
                    });
                self.note_anchored_boxes([root_id, span], &candidates, area, claims);
                let mut result = taffy::compute_oof_layout_for_area(
                    self,
                    node_id,
                    &candidates,
                    area,
                    direction,
                    claims,
                );
                if self.is_span_cut_off(root_id, span) {
                    cut_off.extend(result.hoisted.iter().copied().map(crate::dom_node_id));
                }
                hoisted.append(&mut result.hoisted);
                pending.append(&mut result.unclaimed);
            }
        }
        self.suppress_more(root_id, cut_off);
        if !hoisted.is_empty() {
            self.add_overflow_of_boxes_in_spans(node_id, &hoisted, output);
        }
        hoisted
    }

    /// The inline span between `candidate` and the inline root `root_id` that is its containing
    /// block: the nearest one that claims boxes of its position. `None` when it has none, or a box
    /// below the root would hold it
    fn span_holding(&self, root_id: NodeId, candidate: &taffy::OofCandidate) -> Option<NodeId> {
        let root = &self.nodes[root_id];
        // The spans of an anonymous inline root are descendants of its parent
        let root_parent = root.is_anonymous().then_some(root.parent).flatten();
        let mut current = self.nodes[crate::dom_node_id(candidate.node)].parent;
        while let Some(id) = current {
            if id == root_id || Some(id) == root_parent {
                return None;
            }
            let ancestor = &self.nodes[id];
            if let Some(style) = ancestor.style() {
                let is_span = ancestor
                    .display_style()
                    .is_some_and(Display::is_inline_flow);
                let claims = match is_span {
                    true => acss_taffy::convert::inline_containing_block_claims(style),
                    false => acss_taffy::convert::containing_block_claims(style),
                };
                if claims.for_position(candidate.position) {
                    return is_span.then_some(id);
                }
            }
            current = ancestor.parent;
        }
        None
    }

    /// The containing block (relative to the border box of the inline root `root_id`) that the
    /// inline span `span` is for out-of-flow boxes, from its fragments on the root's lines; a span
    /// with none is an empty rectangle at the first box's static position
    fn span_containing_block(
        &self,
        root_id: NodeId,
        span: NodeId,
        first: &taffy::OofCandidate,
    ) -> taffy::OofPositioningArea {
        let root = &self.nodes[root_id];
        let Some(text) = root
            .element_data()
            .and_then(|element| element.inline_layout_data.as_deref())
        else {
            return taffy::OofPositioningArea {
                size: Size::ZERO,
                offset: taffy::Point::ZERO,
            };
        };
        let space = text.line_space();
        let origin = taffy::Point {
            x: text.padding_border.left,
            y: text.padding_border.top,
        };
        let fragments: Vec<taffy::Rect<f32>> = self.nodes[span]
            .inline_fragment_boxes_in(root, text)
            .map(|rect| moved_by(space.rect_to_flow(rect), origin))
            .collect();
        let (Some(start), Some(end)) = (fragments.first(), fragments.last()) else {
            let at = taffy::Point {
                x: first.static_position.x.area.start,
                y: first.static_position.y.area.start,
            };
            return taffy::OofPositioningArea {
                size: Size::ZERO,
                offset: at,
            };
        };
        let style = self.child_layout_style(&self.nodes[span]);
        let border = style
            .border()
            .resolve_or_zero(Some(text.content_size.width), resolve_calc_value);
        let (mut left, mut right) = match style.direction() {
            taffy::Direction::Rtl => (end.left + border.left, start.right - border.right),
            _ => (start.left + border.left, end.right - border.right),
        };
        match style.direction() {
            taffy::Direction::Rtl => left = left.min(right),
            _ => right = right.max(left),
        }
        let top = start.top + border.top;
        let bottom = (end.bottom - border.bottom).max(top);
        drop(style);
        taffy::OofPositioningArea {
            size: Size {
                width: right - left,
                height: bottom - top,
            },
            offset: taffy::Point { x: left, y: top },
        }
    }

    /// Add what the boxes laid out in the spans of the inline root `node_id` (`hoisted`) reach to
    /// its scrollable overflow ([`overflow_reach`]): measured from the root's padding box, not the
    /// span's, which Taffy would clip them to were the root a scroll container
    fn add_overflow_of_boxes_in_spans(
        &self,
        node_id: taffy::NodeId,
        hoisted: &[taffy::NodeId],
        output: &mut taffy::LayoutOutput,
    ) {
        let Some(frame) = output.oof_positioning_area else {
            return;
        };
        let root = self.child_layout_style(self.node_from_id(node_id));
        let (root_overflow, direction) = (root.overflow(), root.direction());
        drop(root);
        let is_scroll_container =
            root_overflow.x.is_scroll_container() || root_overflow.y.is_scroll_container();
        let scrolls = Scrolls::of(is_scroll_container, direction, frame.size.width);
        let mut rect = output.scrollable_overflow_rect.rect();
        for &id in hoisted {
            let node = self.node_from_id(id);
            let style = self.child_layout_style(node);
            let (overflow, contain) = (style.overflow(), style.contain());
            drop(style);
            if let Some(reach) = overflow_reach(
                node.unrounded_layout(),
                frame.offset,
                (overflow, contain),
                scrolls,
            ) {
                rect = rect.union(reach);
            }
        }
        let reversed = output.scrollable_overflow_rect.is_reversed();
        if is_scroll_container {
            rect.top = 0.0;
            match reversed.x {
                true => rect.right = rect.right.min(frame.size.width),
                false => rect.left = 0.0,
            }
        }
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(rect, reversed);
    }

    /// acrender: what the text in the lines of `text` and the boxes of the inline elements in it with
    /// padding or borders above or below take, which is more than the lines where these are less
    /// high than the font: from the corner of the content box of the inline root, which is `width` wide
    pub(super) fn reach_of_text(
        &self,
        text: &crate::node::TextLayout,
        space: crate::node::LineSpace,
        width: f32,
    ) -> Option<taffy::Rect<f32>> {
        let scale = text.layout.scale();
        let areas = text.pieces.iter().filter_map(|piece| {
            let (mut top, mut bottom) = piece.area;
            if top > bottom {
                return None;
            }
            let node = self.nodes.get(piece.node)?;
            let edges = match node.is_non_atomic_inline() {
                true => node.inline_padding_border(width),
                false => taffy::Rect::ZERO,
            };
            if !piece.run {
                if edges.top <= 0.0 && edges.bottom <= 0.0 {
                    return None;
                }
                let (ascent, descent) = node.inline_content_metrics_near(text, piece);
                (top, bottom) = (top - ascent, bottom + descent);
            }
            (top, bottom) = (top - edges.top * scale, bottom + edges.bottom * scale);
            let shift = piece.placed.map_or(taffy::Point::ZERO, |(_, shift)| shift);
            // (the lines have what is not moved, but for the white space at their ends)
            let (x0, x1) = match shift.x == 0.0 {
                true => (0.0, 0.0),
                false => (piece.x0 / scale, piece.x1 / scale),
            };
            Some(taffy::Rect {
                left: shift.x + x0,
                right: shift.x + x1,
                top: shift.y + top / scale,
                bottom: shift.y + bottom / scale,
            })
        });
        let reach = areas.reduce(taffy::Rect::union)?;
        Some(space.rect_to_flow(reach))
    }

    /// acrender: whether an atomic inline or a float in `layout`, or an edge of an inline element,
    /// has a width, padding or a side margin that is a percentage of its containing block's width
    pub(super) fn has_percentage_boxes(&self, layout: &parley::Layout<TextBrush>) -> bool {
        let boxes = layout.inline_boxes().map(|ibox| ibox.id);
        let floats = layout.floated_boxes().map(|ibox| ibox.id);
        boxes.chain(floats).any(|id| {
            let edge = crate::node::InlineEdge::of(id);
            let node = &self.nodes[edge.map_or(NodeId::from_u64(id), |edge| edge.node)];
            let style = self.child_layout_style(node);
            let margin = style.margin();
            super::super::has_percentages(&style)
                    // Some of these are as wide as the containing block
                    || edge.is_none() && style.is_replaced() && self.is_without_natural_width(node)
                    || margin.left.into_raw().uses_percentage()
                    || margin.right.into_raw().uses_percentage()
        })
    }

    pub(super) fn size_inline_boxes(
        &mut self,
        layout: &mut parley::Layout<TextBrush>,
        (rtl_edges, rubies, (on_middle, middles, raised)): KnownOfBoxes<'_>,
        child_inputs: LayoutInput,
        scale: f32,
    ) {
        // percentages are of the containing block's width: this inline container's content box
        let parent_size = child_inputs.parent_size;
        let box_count = layout.inline_boxes().len();
        let frame = self.frame();
        let is_mirrored = frame.line_left_is_bottom();
        let is_upside_down = crate::node::LineSpace::is_upside_down(frame);
        for index in 0..box_count {
            layout.edit_inline_box(index, |ibox| {
                // acrender: as wide as the lines need it (`hyphens`)
                if crate::node::InlineEdge::hyphen_of(ibox.id).is_some() {
                    return;
                }
                // acrender: the rooms beside the base of a ruby annotation, and the annotation, which is
                // over that (`ruby`)
                if let Some(width) = rubies.width_of(ibox.id) {
                    (ibox.width, ibox.height, ibox.baseline) = (width, 0.0, None);
                    return;
                }
                if rubies.has(ibox.id) {
                    (ibox.width, ibox.height, ibox.baseline) = (0.0, 0.0, None);
                    return;
                }
                // acrender: a symbol before a list item's content, or the gap after an image there
                if let Some(item) = crate::node::InlineEdge::marker_of(ibox.id) {
                    let marker = self.nodes[item].element_data();
                    let marker = marker.and_then(|e| e.list_item_data.as_deref());
                    let width = match marker.map(|marker| &marker.marker) {
                        Some(crate::node::Marker::Symbol(symbol)) => symbol.advance(),
                        Some(crate::node::Marker::Image { gap }) => *gap,
                        _ => 0.0,
                    };
                    (ibox.width, ibox.height, ibox.baseline) = (width, 0.0, None);
                    return;
                }
                // acrender: a span's edge: as wide as that side's margin + border + padding, no height
                if let Some(edge) = crate::node::InlineEdge::of(ibox.id) {
                    let mut style = self.child_layout_style(&self.nodes[edge.node]);
                    if parent_size.width.is_none() {
                        style.flags |= StyleFlags::OF_NO_WIDTH;
                    }
                    // (the right of lines that go up is where the inline axis starts)
                    let right = crate::node::is_right_side(edge, rtl_edges) != is_mirrored;
                    let side = |r: taffy::Rect<f32>| if right { r.right } else { r.left };
                    // percentages: of the containing block's width (this inline container's content box)
                    let basis = child_inputs.parent_size.width;
                    let width = side(style.margin().resolve_or_zero(basis, resolve_calc_value))
                        + side(style.border().resolve_or_zero(basis, resolve_calc_value))
                        + side(style.padding().resolve_or_zero(basis, resolve_calc_value));
                    (ibox.width, ibox.height, ibox.baseline) = (width * scale, 0.0, None);
                    return;
                }
                let mut style = self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                if parent_size.width.is_none() {
                    style.flags |= StyleFlags::OF_NO_WIDTH;
                }
                let margin = style
                    .margin()
                    .resolve_or_zero(parent_size.width, resolve_calc_value);

                #[cfg(feature = "floats")]
                let is_floated = style.float().is_floated();
                #[cfg(not(feature = "floats"))]
                let is_floated = false;

                let is_out_of_flow = style.position().is_out_of_flow();
                // `baseline-source: auto` selects the last baseline for inline-blocks and the first
                // for other atomic inlines. A block-axis scroll-container inline-block (except buttons)
                // instead uses its bottom margin edge, but only with `auto` (css-align-3 §9.1).
                // `overflow: clip` is not a scroll container. Exported scroll-container baselines
                // are clamped to the border box.
                // A layout-contained box is treated as having no baseline (css-contain-1 §3.3).
                let overflow = style.overflow();
                let box_style = &style.style.groups;
                let is_flow = matches!(
                    Display::from_acss(style.effective_display()).inside(),
                    DisplayInside::Flow | DisplayInside::FlowRoot
                );
                let baseline_source = *box_style.baseline_source();
                let uses_last_baseline = match baseline_source {
                    BaselineSource::Auto => is_flow,
                    BaselineSource::First => false,
                    BaselineSource::Last => true,
                };
                let is_scroll_container = !matches!(overflow.y, Overflow::Visible | Overflow::Clip);
                let is_block_axis_scroll_container = is_flow
                    && is_scroll_container
                    && !style
                        .flags
                        .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT);
                let exports_baseline =
                    !(baseline_source == BaselineSource::Auto && is_block_axis_scroll_container);
                // acrender: Chrome lays a button's content out as one anonymous flex item, whose
                // block-end edge stands in for a baseline the content does not have: an empty
                // button or one holding only blocks sits on the baseline by its content box's
                // bottom, its padding and border below
                let synthesized_baseline_inset = style
                    .flags
                    .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT)
                    .then(|| {
                        let padding = style
                            .padding()
                            .resolve_or_zero(parent_size.width, resolve_calc_value);
                        let border = style
                            .border()
                            .resolve_or_zero(parent_size.width, resolve_calc_value);
                        padding.bottom + border.bottom
                    });
                let box_inputs = inline_box_inputs(style.size().width, margin, child_inputs);
                let is_replaced = style.is_replaced();
                // how far over the baseline the middle of the box is, where it has a place
                let middle = match *box_style.alignment_baseline() {
                    acss::properties::keywords::AlignmentBaseline::WebkitBaselineMiddle => {
                        Some(0.0)
                    }
                    _ => on_middle.get(&NodeId::from_u64(ibox.id)).copied(),
                };
                drop(style);
                let holds_blocks = (self.nodes[NodeId::from_u64(ibox.id)].layout_children)
                    .borrow()
                    .as_ref()
                    .is_some_and(|children| !children.is_empty());

                if is_out_of_flow || is_floated {
                    ibox.width = 0.0;
                    ibox.height = 0.0;
                    ibox.baseline = None;
                } else {
                    let mut output =
                        self.compute_child_layout(taffy::NodeId::from(ibox.id), box_inputs);
                    if exports_baseline && !is_replaced {
                        self.look_for_baselines(
                            taffy::NodeId::from(ibox.id),
                            box_inputs,
                            uses_last_baseline && is_flow && holds_blocks,
                            &mut output,
                        );
                    }
                    ibox.width = (margin.left + margin.right + output.size.width) * scale;
                    let around = middles.around(NodeId::from_u64(ibox.id));
                    let synthesized_baseline_inset =
                        synthesized_baseline_inset.filter(|_| around.is_none());
                    ibox.baseline = if exports_baseline {
                        let baseline = match (uses_last_baseline, is_flow) {
                            (true, true) if holds_blocks => output.baselines.last,
                            (true, _) => output.baselines.last.or(output.baselines.first),
                            (false, _) => output.baselines.first.or(output.baselines.last),
                        }
                        .or_else(|| {
                            synthesized_baseline_inset.map(|inset| output.size.height - inset)
                        });
                        baseline.map(|baseline| {
                            let baseline = if is_scroll_container {
                                baseline.clamp(0.0, output.size.height)
                            } else {
                                baseline
                            };
                            (margin.top + baseline) * scale
                        })
                    } else {
                        None
                    };
                    // Vertical margins adjust the space the box reserves in the line. A box with a
                    // baseline splits that space into ascent (`margin.top + baseline`) and descent
                    // (`margin.bottom + height - baseline`), either of which may be negative. A box
                    // without a baseline sits on the baseline, or below it where its margins take more than
                    // its height.
                    // Kept finite: huge author lengths can sum to infinity, which is taller than
                    // the line breaker's `f32::MAX` height limit, and it then yields
                    // `MaxHeightExceeded` for this box forever without advancing.
                    let margin_box_height = margin.top + margin.bottom + output.size.height;
                    if is_upside_down && let Some(baseline) = &mut ibox.baseline {
                        *baseline = margin_box_height * scale - *baseline;
                    }
                    // (what stands on the middle of the line has its own there: that of its font, which its
                    // baseline is then, or half its height)
                    let half = acss_taffy::in_layout_units(margin_box_height / 2.0);
                    if let Some(around) = around {
                        ibox.baseline = Some(ibox.baseline.unwrap_or(half * scale) + around);
                    }
                    if let Some(over) = middle {
                        ibox.baseline = Some((half + over) * scale + around.unwrap_or(0.0));
                    }
                    ibox.height = (margin_box_height * scale).min(f32::MAX);
                    if ibox.height < 0.0 {
                        ibox.baseline.get_or_insert(ibox.height);
                    }
                    raised.raise(ibox);
                }
            });
        }
    }

    /// acrender: taffy measures a flex or grid container, and any box whose size its style says,
    /// without its baselines. A line puts such a box on its own bottom edge then, and what holds the
    /// line is measured less high than it is laid out: a grid or flex item with a button in it. The
    /// box is laid out for them, once for each size it is measured at
    pub(in crate::layout) fn look_for_baselines(
        &mut self,
        node: taffy::NodeId,
        inputs: LayoutInput,
        wants_last: bool,
        output: &mut taffy::LayoutOutput,
    ) {
        let measured = inputs.run_mode == RunMode::ComputeSize
            && inputs.axis != taffy::RequestedAxis::Horizontal;
        let known = match wants_last {
            true => output.baselines.last.is_some(),
            false => output.baselines != taffy::Baselines::NONE,
        };
        if !measured || known {
            return;
        }
        let data = self.nodes[dom_node_id(node)].layout_data_mut();
        if let Some(known) = data.measured_baselines.laid_out_at(output.size) {
            output.baselines = known;
            return;
        }
        let laid_out = self.compute_child_layout(
            node,
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                axis: taffy::RequestedAxis::Both,
                ..inputs
            },
        );
        output.baselines = laid_out.baselines;
        let data = self.nodes[dom_node_id(node)].layout_data_mut();
        data.measured_baselines.store_laid_out(output);
    }

    #[cfg(feature = "floats")]
    pub(super) fn float_content_width(
        &mut self,
        layout: &mut parley::Layout<TextBrush>,
        available: AvailableSpace,
        parent_size: Size<Option<f32>>,
        child_inputs: LayoutInput,
        scale: f32,
    ) -> f32 {
        match available {
            // acrender: shrink-to-fit takes what the content wants, floats beside the text, up to
            // the space there is
            AvailableSpace::Definite(_) => {
                let mut wanted = child_inputs;
                wanted.available_space.width = AvailableSpace::MaxContent;
                self.float_content_width(
                    layout,
                    AvailableSpace::MaxContent,
                    parent_size,
                    wanted,
                    scale,
                )
            }
            AvailableSpace::MinContent => {
                let mut width: f32 = 0.0;
                for ibox in layout.floated_boxes() {
                    if crate::node::InlineEdge::of(ibox.id).is_some() {
                        continue;
                    }
                    let (is_floated, margin) = {
                        let style = self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                        (
                            style.float().is_floated(),
                            style
                                .margin()
                                .resolve_or_zero(parent_size.width, resolve_calc_value),
                        )
                    };

                    if is_floated {
                        let output = self.compute_child_layout(
                            taffy::NodeId::from(ibox.id),
                            subtract_margins(child_inputs, margin),
                        );
                        width = width.max(output.size.width + margin.left + margin.right);
                    }
                }

                width * scale
            }
            AvailableSpace::MaxContent => {
                // When computing a max-content size the available width is effectively
                // infinite, so floats never wrap onto a new "band" due to a lack of
                // horizontal space. They only move below preceding floats when the `clear`
                // property forces them to.
                //
                // Floats that share a band sit side-by-side and so their widths sum, whereas
                // floats pushed onto a new band (via `clear`) stack vertically and so we
                // take the maximum extent across bands rather than summing.
                let mut left_band: f32 = 0.0;
                let mut right_band: f32 = 0.0;
                let mut width: f32 = 0.0;
                for ibox in layout.floated_boxes() {
                    if crate::node::InlineEdge::of(ibox.id).is_some() {
                        continue;
                    }
                    let (float, clear, margin) = {
                        let style = self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                        (
                            style.float(),
                            style.clear(),
                            style
                                .margin()
                                .resolve_or_zero(parent_size.width, resolve_calc_value),
                        )
                    };

                    if float.is_floated() {
                        if matches!(clear, Clear::Left | Clear::Both) {
                            left_band = 0.0;
                        }
                        if matches!(clear, Clear::Right | Clear::Both) {
                            right_band = 0.0;
                        }

                        let output = self.compute_child_layout(
                            taffy::NodeId::from(ibox.id),
                            subtract_margins(child_inputs, margin),
                        );
                        let box_width = output.size.width + margin.left + margin.right;

                        match float {
                            Float::Left => left_band += box_width,
                            Float::Right => right_band += box_width,
                            Float::None => {}
                        }
                        width = width.max(left_band + right_band);
                    }
                }

                width * scale
            }
        }
    }
}

/// acrender: `rect` moved by `by`
pub(crate) fn moved_by(rect: taffy::Rect<f32>, by: taffy::Point<f32>) -> taffy::Rect<f32> {
    taffy::Rect {
        left: rect.left + by.x,
        right: rect.right + by.x,
        top: rect.top + by.y,
        bottom: rect.bottom + by.y,
    }
}

/// acrender: what each positioned span of `text` draws of its lines itself, and on which lines
/// (see [`SpanLayers::bounds`](crate::node::SpanLayers::bounds) and
/// [`SpanLayers::lines`](crate::node::SpanLayers::lines)), from what its elements take of the
/// lines ([`TextLayout::pieces`](crate::node::TextLayout::pieces)) once its layers and shifts are
/// known; empty when it has no positioned spans
#[allow(clippy::type_complexity)]
pub(crate) fn span_layer_bounds(
    root_id: NodeId,
    text: &crate::node::TextLayout,
) -> (
    HashMap<NodeId, taffy::Rect<f32>>,
    HashMap<NodeId, (usize, usize)>,
) {
    let mut bounds: HashMap<NodeId, taffy::Rect<f32>> = HashMap::default();
    let mut lines: HashMap<NodeId, (usize, usize)> = HashMap::default();
    if text.span_layers.spans.is_empty() {
        return (bounds, lines);
    }
    let scale = text.layout.scale();
    for piece in &text.pieces {
        let (Some(layer), shift) = text.placement(root_id, piece) else {
            continue;
        };
        lines
            .entry(layer)
            .and_modify(|(_, last)| *last = piece.lines.1)
            .or_insert(piece.lines);
        // (each bound moves monotonically with the piece's, so the bounds of the pieces' rects
        // are those of the items' rects)
        let rect = taffy::Rect {
            left: piece.x0 / scale + shift.x,
            right: piece.x1 / scale + shift.x,
            top: piece.top / scale + shift.y,
            bottom: piece.bottom / scale + shift.y,
        };
        bounds
            .entry(layer)
            .and_modify(|b| {
                b.left = b.left.min(rect.left);
                b.right = b.right.max(rect.right);
                b.top = b.top.min(rect.top);
                b.bottom = b.bottom.max(rect.bottom);
            })
            .or_insert(rect);
    }
    // A span's background is under the positioned spans in it, where they would be without their
    // own offsets: their bounds and lines join the span's, innermost first (each span comes after
    // the one it is in in tree order), moved by the offsets between them
    for &(span, _) in text.span_layers.spans.iter().rev() {
        let Some(&outer) = text.span_layers.outer.get(&span) else {
            continue;
        };
        if let Some(&(first, last)) = lines.get(&span) {
            lines
                .entry(outer)
                .and_modify(|(f, l)| (*f, *l) = ((*f).min(first), (*l).max(last)))
                .or_insert((first, last));
        }
        let Some(&inner) = bounds.get(&span) else {
            continue;
        };
        let (from, to) = (text.laid_shift_of(span), text.laid_shift_of(outer));
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let rect = taffy::Rect {
            left: inner.left + dx,
            right: inner.right + dx,
            top: inner.top + dy,
            bottom: inner.bottom + dy,
        };
        bounds
            .entry(outer)
            .and_modify(|b| {
                b.left = b.left.min(rect.left);
                b.right = b.right.max(rect.right);
                b.top = b.top.min(rect.top);
                b.bottom = b.bottom.max(rect.bottom);
            })
            .or_insert(rect);
    }
    (bounds, lines)
}
