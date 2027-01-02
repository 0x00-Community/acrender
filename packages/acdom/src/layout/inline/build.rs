use crate::layout::editable::holds_line_when_empty;
use crate::maps::HashMap;
use crate::traits::node_id::NodeId;
use acss::properties::keywords::{FontVariantCaps, LineBreak, WordBreak};
use acss::values::text::OverflowSide;
use markup5ever::local_name;
use std::borrow::Cow;

use parley::{
    FloatedBox, FontContext, InlineBox, LayoutContext, TextWrapMode, TreeBuilder,
    WhiteSpaceCollapse,
};

use super::bidi::{Bidi, Levels, Marks};
use super::breaks::{Object, Sources, Wrapping, tailored};
use super::hyphens::{self, Hyphenation, SOFT_HYPHEN, Syllables};
use super::line_ends::{LineEnds, has_content, makes_line};
use super::ruby::Building;
use super::spans::{OpenSpans, Span};
use super::tabs::Tabs;
use crate::{
    NodeData, acss_to_parley,
    layout::display::{Display, DisplayInside, DisplayOutside},
    layout::first_line::Styles,
    layout::list::marker_style,
    layout::replaced::is_inline_box_element,
    layout::text_transform::{CaseTransform, TextTransformer, upper_case},
    node::{ListItemLayout, ListItemLayoutPosition, Marker, TextBrush, TextLayout},
    small_caps::Caps,
    text_fonts::{Asks, FontsOfText, Shown, is_by_font},
};

/// acrender: one step of [`build_inline_layout_into`]: a node to add, with the element whose style its
/// text has, or the end of an element's span (and the box of its end edge, whether
/// it is one of [`Bidi`], or for an element without edges where in the text it starts), or the text of a `display: contents`
/// element that is laid out as if it were around it, or what the first line leaves of a text, from so
/// many bytes on, or a line break that comes after the end edges behind it
pub(super) enum Step {
    Visit(NodeId, NodeId),
    Rest(NodeId, NodeId, usize),
    Close(Option<InlineBox>, bool),
    CloseAt(NodeId, crate::node::SpanStart),
    Hoisted(NodeId),
    /// With the `<br>` that it is, if it is one
    Break(Option<NodeId>),
    /// The start of the base of a ruby annotation, or the end of both (`ruby`)
    Ruby(NodeId, bool),
}

/// acrender: makes `style` one that wraps, whose lines [`Sources`] says where not to end: preserved white
/// space at the end of a line takes room as before, and words do not break to fit
pub(super) fn unwrapped(style: &mut parley::TextStyle<'_, '_, TextBrush>) {
    if style.text_wrap_mode == TextWrapMode::Wrap {
        return;
    }
    style.text_wrap_mode = TextWrapMode::Wrap;
    style.overflow_wrap = parley::OverflowWrap::Normal;
    if style.white_space_collapse == WhiteSpaceCollapse::Preserve {
        style.white_space_collapse = WhiteSpaceCollapse::BreakSpaces;
    }
}

fn wraps(style: &acss::ComputedStyle) -> bool {
    acss_to_parley::text_wrap_mode(style) == TextWrapMode::Wrap
}

/// acrender: whether lines may end in the nearest element around both `one` and `other`, which are in `root`
fn wraps_around(nodes: &crate::NodeTree, root: NodeId, one: NodeId, other: NodeId) -> bool {
    let up = |id: NodeId| {
        let parent = |id: &NodeId| (*id != root).then(|| nodes.get(*id)?.parent).flatten();
        std::iter::successors(Some(id), parent)
    };
    let (mut one, mut other) = (up(one).peekable(), up(other).peekable());
    let depths = (one.clone().count(), other.clone().count());
    for _ in depths.1..depths.0 {
        one.next();
    }
    for _ in depths.0..depths.1 {
        other.next();
    }
    let common = one.zip(other).find(|(one, other)| one == other);
    let node = common.map_or(root, |(id, _)| id);
    let style = nodes[node]
        .style()
        .or_else(|| nodes[nodes[node].parent?].style());
    style.is_none_or(|style| wraps(style))
}

/// acrender: what the content of a layout is asked about later: where its empty spans start, and
/// the boxes out of flow that come after something on their line
type Marked<'a> = (
    &'a mut crate::maps::HashMap<NodeId, crate::node::SpanStart>,
    &'a mut crate::maps::HashSet<NodeId>,
    &'a mut Vec<(usize, NodeId)>,
);

const IDEOGRAPHIC_SPACE: char = '\u{3000}';

/// acrender: whether `font-variant-caps` asks for anything in text of `node`
fn has_caps(nodes: &crate::NodeTree, node: &crate::Node) -> bool {
    let first = nodes.first_line_style(node.id);
    let mut styles = first.into_iter().chain(node.style());
    styles.any(|style| *style.groups.font_variant_caps() != FontVariantCaps::Normal)
}

/// acrender: whether text of `node` may be shown other than its style says: with made capitals, or by the
/// font it is in
fn is_shown_apart(nodes: &crate::NodeTree, node: &crate::Node) -> bool {
    let first = nodes.first_line_style(node.id);
    let mut styles = first.into_iter().chain(node.style());
    has_caps(nodes, node) || styles.any(|style| is_by_font(style, &nodes.web_fonts))
}

/// acrender: whether text in this style may break between any two characters
fn breaks_anywhere(style: &acss::ComputedStyle) -> bool {
    *style.groups.word_break() == WordBreak::BreakAll
        || *style.groups.line_break() == LineBreak::Anywhere
}

/// acrender: starts a part of the text of an element whose style has other `properties`. It is on the
/// baseline of the element, which is moved by itself
pub(crate) fn push_part(
    builder: &mut TreeBuilder<TextBrush>,
    properties: &[parley::StyleProperty<'_, TextBrush>],
) {
    let on_baseline = parley::StyleProperty::VerticalAlign(Default::default());
    builder.push_style_modification_span(properties.iter().chain([&on_baseline]));
}

/// acrender: adds the edge of an inline element, on a line as high as `line_height` at least
fn push_edge(
    builder: &mut TreeBuilder<TextBrush>,
    edge: InlineBox,
    spacing: f32,
    line_height: Option<parley::LineHeight>,
) {
    if let Some(height) = line_height {
        push_part(builder, &[parley::StyleProperty::LineHeight(height)]);
    }
    push_box(builder, edge, spacing);
    if line_height.is_some() {
        builder.pop_style_span();
    }
}

/// acrender: adds `item` where the letters are `spacing` apart, which is none of its own: Parley has
/// inline boxes be letters there, Chrome does not
pub(super) fn push_box(builder: &mut TreeBuilder<TextBrush>, item: InlineBox, spacing: f32) {
    if spacing == 0.0 {
        builder.push_inline_box(item);
        return;
    }
    builder.push_style_modification_span(&[
        parley::StyleProperty::LetterSpacing(0.0),
        parley::StyleProperty::VerticalAlign(Default::default()),
    ]);
    builder.push_inline_box(item);
    builder.pop_style_span();
}

/// acrender: adds `text` with `push`, its ideographic spaces as preserved ones: they do not collapse, and
/// count at the end of a line (css-text-4 § 4.3.2 has them hang there, Chrome 159 only where the line
/// wraps), which Parley only does for preserved white space
fn push_wide_spaces(
    builder: &mut TreeBuilder<TextBrush>,
    text: &str,
    collapse: WhiteSpaceCollapse,
    mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
) {
    let hangs = matches!(
        collapse,
        WhiteSpaceCollapse::Collapse | WhiteSpaceCollapse::PreserveBreaks
    );
    if !hangs || !text.contains(IDEOGRAPHIC_SPACE) {
        push(builder, text);
        return;
    }
    let is_space = |c: char| c == IDEOGRAPHIC_SPACE;
    let mut rest = text;
    while let Some(start) = rest.find(is_space) {
        let (before, from) = rest.split_at(start);
        let (spaces, after) = from.split_at(from.len() - from.trim_start_matches(is_space).len());
        if !before.is_empty() {
            push(builder, before);
        }
        builder.push_style_modification_span(&[parley::StyleProperty::WhiteSpaceCollapse(
            WhiteSpaceCollapse::Preserve,
        )]);
        push(builder, spaces);
        builder.pop_style_span();
        rest = after;
    }
    if !rest.is_empty() {
        push(builder, rest);
    }
}

/// acrender: what is to know of the elements of a text before it is shaped
#[derive(Default)]
struct TextElements {
    /// Those without text right in them whose font is not the root's
    without_text: Vec<NodeId>,
    /// All of them, where only those with text of their own make a line higher
    of_no_height: Vec<NodeId>,
    /// The boxes that have their middle on that of an `x`
    on_middle: Vec<NodeId>,
    /// Those whose text is not shown in all fonts as their style says, and whether it says of characters
    /// whether they are emoji
    apart: Vec<(NodeId, Asks)>,
    /// Whether some of the text wraps and some does not
    wraps_differ: bool,
    /// Whether an inline element in it is not on the baseline of what it is in
    lifted: bool,
}

/// What the letters of a text are apart by: the tabs in it, the ruby and the punctuation
type Spaced<'a> = (
    &'a mut Tabs,
    &'a mut Building,
    &'a mut super::spacing::Building,
    &'a mut Hyphenation,
);

/// acrender: whether there is anything yet on the line that what is added to `builder` next is on
fn has_line(
    builder: &TreeBuilder<TextBrush>,
    line_ends: &LineEnds,
    last_on_line: Option<usize>,
) -> bool {
    !line_ends.is_at_start()
        || last_on_line.is_some_and(|at| !builder.text()[at..].contains(super::ends_line))
}

/// acrender: adds a forced break, as high as `line_height`, or no higher than what is on its line in a
/// document where only text makes lines higher
fn add_break(
    builder: &mut TreeBuilder<TextBrush>,
    bidi: &mut Bidi,
    breaks: &mut Sources<NodeId>,
    line_height: Option<parley::LineHeight>,
) {
    bidi.suspend(builder, breaks);
    // (on the baseline of the element it is in, which is moved by itself)
    builder.push_style_modification_span(&[
        parley::StyleProperty::WhiteSpaceCollapse(WhiteSpaceCollapse::Preserve),
        parley::StyleProperty::VerticalAlign(Default::default()),
    ]);
    if let Some(height) = line_height {
        push_part(builder, &[parley::StyleProperty::LineHeight(height)]);
    }
    builder.push_text("\n");
    if line_height.is_some() {
        builder.pop_style_span();
    }
    builder.pop_style_span();
    breaks.broken();
    bidi.resume(builder, breaks);
}

/// acrender: `breaks`, whose places are where they end in `text`, with how many line breaks are before
/// each instead
fn numbered(mut breaks: Vec<(usize, NodeId)>, text: &str) -> Vec<(usize, NodeId)> {
    let mut before = (0, 0);
    breaks.retain_mut(|(place, _)| {
        let Some(text) = text.get(before.0..*place) else {
            return false;
        };
        let ends = before.1 + text.matches(super::ends_line).count();
        before = (*place, ends);
        *place = ends.saturating_sub(1);
        true
    });
    breaks
}

/// acrender: whether a line that the inline element `node`, in `parent`, is on may be higher for it when it
/// has nothing in it: in another font or size (not only bolder or slanted), with another `line-height`, or not on the baseline
fn is_line_of_its_own(node: &crate::Node, parent: &crate::Node) -> bool {
    use acss::values::content::ContentOf;
    node.style().zip(parent.style()).is_some_and(|(own, of)| {
        // (a pseudo-element that is not there)
        let is_none = matches!(own.groups.content(), ContentOf::None | ContentOf::Normal);
        if node.is_anonymous() && is_none {
            return false;
        }
        own.groups.font_family() != of.groups.font_family()
            || acss_to_parley::font_size(own) != acss_to_parley::font_size(of)
            || acss_to_parley::line_height(own, 1.0) != acss_to_parley::line_height(of, 1.0)
            || crate::node::shifts_off_baseline(node)
    })
}

/// acrender: how many of the next steps of `pending` are up to the last end edge that a line break before
/// them has on its line: as in Chrome, all those that nothing comes before
fn end_edges(nodes: &crate::NodeTree, pending: &[Step]) -> usize {
    let mut edges = 0;
    for (nth, step) in pending.iter().rev().enumerate() {
        match step {
            Step::Close(Some(_), _) => edges = nth + 1,
            Step::Close(None, _) | Step::CloseAt(..) => {}
            Step::Visit(node, _) if super::line_ends::is_nothing(nodes, *node) => {}
            _ => break,
        }
    }
    edges
}

/// acrender: marks where `edge` is, just added, when the lines repeat it (`clones`)
/// `text` with a space for each of its line breaks
fn on_one_line(text: &str) -> Cow<'_, str> {
    if !text.contains(super::ends_line) {
        return text.into();
    }
    let lines: Vec<&str> = text.split(super::ends_line).collect();
    let last = lines.len() - 1;
    let trimmed = lines.iter().enumerate().map(|(at, line)| {
        let line = if at > 0 { line.trim_start() } else { line };
        if at < last { line.trim_end() } else { line }
    });
    trimmed.collect::<Vec<_>>().join(" ").into()
}

fn mark_clone(
    builder: &mut TreeBuilder<TextBrush>,
    nodes: &crate::NodeTree,
    edge: crate::node::InlineEdge,
) {
    let style = nodes.get(edge.node).and_then(|node| node.style());
    if style.is_some_and(|style| super::clones::repeats_edges(style)) {
        builder.push_floated_box(FloatedBox {
            id: edge.mark_id(),
            index: 0,
        });
    }
}

/// acrender: what comes next for `children`, last first, whose text is styled as `styled`: those of a ruby
/// element with where the bases of its annotations start and end. `is_text`: whether one is a text of a
/// `display: contents` element around them
fn steps(
    nodes: &crate::NodeTree,
    (children, styled, ruby): (Vec<NodeId>, NodeId, bool),
    is_text: impl Fn(NodeId) -> bool,
) -> Vec<Step> {
    let mut steps = Vec::with_capacity(children.len());
    let mut from = 0;
    for child in children {
        let annotates = ruby && super::ruby::is_annotation(nodes, &nodes[child]);
        if annotates {
            steps.insert(from, Step::Ruby(child, false));
        }
        steps.push(match is_text(child) {
            true => Step::Hoisted(child),
            false => Step::Visit(child, styled),
        });
        if annotates {
            steps.push(Step::Ruby(child, true));
            from = steps.len();
        }
    }
    steps.reverse();
    steps
}

fn is_collapsed(collapse: WhiteSpaceCollapse) -> bool {
    matches!(
        collapse,
        WhiteSpaceCollapse::Collapse | WhiteSpaceCollapse::PreserveBreaks
    )
}

fn letter_spacing_of(styles: Styles<'_>, id: NodeId) -> f32 {
    let style = styles.nodes.get(id).and_then(|node| styles.of(node));
    style.map_or(0.0, |style| acss_to_parley::letter_spacing(style))
}

/// acrender: an inside marker of `item`, before its content: a text as a span of its own, a symbol as
/// the room it is drawn in, an image as a box and the gap after it
fn push_inside_marker(
    builder: &mut TreeBuilder<TextBrush>,
    (breaks, bidi, upright): (&mut Sources<NodeId>, &mut Bidi, &mut super::Upright),
    (nodes, widened, fonts, middles): (
        &crate::NodeTree,
        &super::justify::Widened,
        &FontsOfText,
        &super::Middles,
    ),
    item: &crate::Node,
) {
    let Some(ListItemLayout {
        marker,
        position: ListItemLayoutPosition::Inside,
        node,
    }) = (item.element_data()).and_then(|el| el.list_item_data.as_deref())
    else {
        return;
    };
    let place = |id| InlineBox {
        id,
        index: 0,
        width: 0.0,
        height: 0.0,
        baseline: None,
        vertical_align: Default::default(),
    };
    let Some(style) = nodes[*node].style().or(item.style()) else {
        return;
    };
    let scale = fonts.scale;
    let mut own = marker_style(item.id, *node, (style, scale), item.language());
    own.vertical_align = middles.raise(*node, own.vertical_align);
    let fonts = fonts.of(TextBrush::from_id(*node));
    builder.push_style_span(fonts.first().styled_at(scale, own, style));
    match marker {
        Marker::String(text) => {
            let apart = bidi.isolate(text, *style.groups.direction(), builder, breaks);
            let start = builder.text().len();
            let spacing = acss_to_parley::letter_spacing(style);
            let behind = &mut super::justify::Behind {
                gaps: &[],
                features: &[],
                mark: |_: &mut TreeBuilder<TextBrush>| {},
            };
            let of_text = (&**style, item.language(), scale);
            fonts.push(builder, text, (style, scale), |builder, text, shown| {
                let of_upright = (*node, &**style, shown);
                upright.push(builder, text, of_upright, |builder, text| {
                    shown.push(builder, text, of_text, |builder, text| {
                        widened.push(builder, text, spacing, behind, |builder, text| {
                            builder.push_text(text);
                        });
                    });
                });
            });
            breaks.text(
                start..builder.text().len(),
                *node,
                breaks_anywhere(style),
                builder.has_pending_whitespace(),
            );
            if apart {
                bidi.close(builder, breaks);
            }
        }
        Marker::Symbol(_) | Marker::Image { .. } => {
            let image = matches!(marker, Marker::Image { .. }).then(|| node.as_u64());
            let room = crate::node::InlineEdge::marker_id(item.id);
            for id in image.into_iter().chain([room]) {
                push_box(builder, place(id), acss_to_parley::letter_spacing(style));
                // (the first word or picture goes to the next line where it has no room beside the marker)
                if id == room {
                    breaks.atomic(builder.text(), *node);
                } else {
                    breaks.edge(builder.text(), Object::StartEdge);
                }
            }
        }
    }
    builder.pop_style_span();
}

/// acrender: how much text `builder` has with the space that comes before what is added next
pub(super) fn len_with_space(builder: &TreeBuilder<TextBrush>) -> usize {
    let text = builder.text();
    let starts = text.is_empty() || text.ends_with('\n');
    text.len() + usize::from(builder.has_pending_whitespace() && !starts)
}

pub(crate) fn build_inline_layout_into(
    nodes: &crate::NodeTree,
    layout_ctx: &mut LayoutContext<TextBrush>,
    font_ctx: &mut FontContext,
    text_layout: &mut TextLayout,
    scale: f32,
    inline_context_root_node_id: NodeId,
) {
    let mut build = |known| {
        let root = inline_context_root_node_id;
        build_with_marks(nodes, layout_ctx, font_ctx, text_layout, scale, root, known)
    };
    // acrender: the directions around an edge are known once the text is there, and so is how wide its
    // punctuation is
    let (marks, (narrow, differs)) = build((Marks::default(), None));
    if differs || !marks.is_empty() {
        build((marks, Some(narrow)));
    }
}

/// Builds the text with `marks` at the edges of inline elements and the punctuation that is `narrow`, and
/// says which ones it needs (and whether some of that is otherwise in it)
fn build_with_marks(
    nodes: &crate::NodeTree,
    layout_ctx: &mut LayoutContext<TextBrush>,
    font_ctx: &mut FontContext,
    text_layout: &mut TextLayout,
    scale: f32,
    inline_context_root_node_id: NodeId,
    (marks, narrow): (Marks, Option<super::spacing::Known>),
) -> (Marks, (super::spacing::Known, bool)) {
    // Get the inline context's root node's text styles
    let root_node = &nodes[inline_context_root_node_id];
    let root_node_style = root_node.style().or_else(|| {
        root_node
            .parent
            .and_then(|parent_id| nodes[parent_id].style())
    });
    let root_lang = root_node.language();

    let mut parley_style = root_node_style
        .map(|s| acss_to_parley::style(inline_context_root_node_id, s, root_lang, scale))
        .unwrap_or_else(|| parley::TextStyle {
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            ..Default::default()
        });

    // acrender: the fallbacks of the text's scripts are ready before it is shaped (the builder
    // holds the font context until it is built)
    let mut scripts = crate::fonts::TextScripts::default();
    let root_wraps = root_node_style.is_none_or(|style| wraps(style));
    // (a list item has the height of a line of its own beside its marker)
    let is_item = (root_node.display_style()).is_some_and(|display| display.is_list_item());
    let quirk = nodes.line_height_quirk && !is_item;
    let elements = add_text_scripts(
        nodes,
        (inline_context_root_node_id, root_wraps, quirk),
        true,
        &mut scripts,
        font_ctx,
    );
    if elements.wraps_differ {
        unwrapped(&mut parley_style);
    }
    scripts.seed(&mut font_ctx.collection);
    let fonts = FontsOfText::find(nodes, elements.apart, font_ctx, scale);
    text_layout.on_middle = half_x_heights(
        nodes,
        inline_context_root_node_id,
        elements.on_middle,
        font_ctx,
    );
    text_layout.middles = super::Middles::find(nodes, inline_context_root_node_id, font_ctx, scale);
    text_layout.fonts_without_text = (elements.without_text.into_iter())
        .filter_map(|id| {
            let line = crate::font_metrics::text_line(font_ctx, nodes[id].style()?, scale);
            Some((id, (line.ascent * scale, line.descent * scale)))
        })
        .collect();

    let no_heights: super::spans::NoHeights = (elements.of_no_height.into_iter())
        .filter_map(|id| {
            let style = nodes[id].style().or(root_node_style)?;
            let line = crate::font_metrics::text_line(font_ctx, style, scale);
            let height = (line.descent * scale).round() - (line.ascent * scale).round();
            Some((id, height))
        })
        .collect();

    let own_brush = TextBrush::from_id(inline_context_root_node_id);
    if let Some(style) = root_node_style {
        parley_style = fonts
            .of(own_brush)
            .first()
            .styled_at(scale, parley_style, style);
    }

    // acrender: the first line, when it has styles of its own. Parley makes all lines at least as high
    // as the one style of the root: that is the one of the other lines where the first is higher both
    // ways, and none where it is not, as the text of the root itself makes its lines as high too
    let first_line_style = nodes.first_line_style(inline_context_root_node_id);
    let first_line = first_line_style.map(|style| {
        let normal = &parley_style;
        let brush = TextBrush {
            first_line: true,
            ..own_brush
        };
        let own = acss_to_parley::style(inline_context_root_node_id, style, root_lang, scale);
        parley::TextStyle {
            brush,
            vertical_align: Default::default(),
            white_space_collapse: normal.white_space_collapse,
            text_wrap_mode: normal.text_wrap_mode,
            overflow_wrap: normal.overflow_wrap,
            ..fonts.of(brush).first().styled_at(scale, own, style)
        }
    });
    let strut = first_line_style
        .zip(root_node_style)
        .and_then(|(first, style)| {
            let mut line = |style| {
                let line = crate::font_metrics::text_line(font_ctx, style, scale);
                (line.baseline, line.height - line.baseline)
            };
            let (first, others) = (line(first), line(style));
            (first.0 < others.0 || first.1 < others.1).then(|| parley::TextStyle {
                line_height: parley::LineHeight::Absolute(0.0),
                ..parley_style.clone()
            })
        });
    let strut = match quirk {
        true => {
            let height = no_heights.get(&inline_context_root_node_id);
            Some(parley::TextStyle {
                line_height: parley::LineHeight::Absolute(height.map_or(0.0, |px| px / scale)),
                ..parley_style.clone()
            })
        }
        false => strut,
    };
    let strut = strut.as_ref().unwrap_or(&parley_style);
    let old_end = text_layout.first_line.take().and_then(|line| line.end);

    // Create a parley tree builder
    let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, strut);
    // acrender: `unicode-bidi` of a block is that of the anonymous ones in it
    let block_style = match root_node.is_anonymous() {
        true => (root_node.parent).and_then(|parent| nodes.get(parent)?.style()),
        false => root_node_style,
    };
    let base_direction = (block_style.or(root_node_style))
        .map_or(parley::BaseDirection::Auto, |style| {
            acss_to_parley::base_direction(style)
        });
    builder.set_base_direction(base_direction);

    // Render position-inside list items
    let mut breaks = Sources::new(elements.wraps_differ); // acrender
    let before = std::mem::take(&mut text_layout.spacing);
    let is_first = narrow.is_none();
    let mut spacing = super::spacing::Building::new(before, narrow); // acrender
    let mut upright = std::mem::take(&mut text_layout.upright); // acrender
    upright.clear();
    if is_first {
        upright.forget_widths();
    }
    spacing.stand(&upright.heights);
    text_layout.unfitted = None; // acrender: of text that was another one
    // (its lines are known, and end after so many characters)
    let has_lines = !spacing.widened.is_empty() || text_layout.hyphens.is_settled();
    let own = (nodes, &spacing.rooms, &fonts, &text_layout.middles);
    let mut bidi = Bidi::with(marks, base_direction);
    let added = (&mut breaks, &mut bidi, &mut upright);
    push_inside_marker(&mut builder, added, own, root_node);
    // The marker is a separate box, so words in the content don't continue from it.
    let mut text_transformer = TextTransformer::default();
    text_transformer.word_break(&builder);
    let mut empty_spans = std::mem::take(&mut text_layout.empty_spans); // acrender
    empty_spans.clear();
    let mut after_boxes = std::mem::take(&mut text_layout.after_boxes);
    after_boxes.clear();
    let mut line_breaks = std::mem::take(&mut text_layout.breaks);
    line_breaks.clear();
    let mut tabs = Tabs::new(std::mem::take(&mut text_layout.tabs)); // acrender
    let annotation = super::ruby::is_annotation(nodes, root_node);
    let mut ruby = Building::new(std::mem::take(&mut text_layout.rubies), annotation); // acrender
    let mut hyphenation = Hyphenation::new(std::mem::take(&mut text_layout.hyphens)); // acrender

    let content = root_node.boxes_and_pseudos();
    let overridden = (block_style.map(|style| acss_to_parley::own_bidi_controls(style)))
        .filter(|(start, _)| {
            !start.is_empty()
                && has_content(
                    (nodes, inline_context_root_node_id),
                    content.iter().copied(),
                )
        })
        .is_some_and(|controls| bidi.open(controls, &mut builder, &mut breaks));
    let own = (first_line, old_end);
    let mut spans = OpenSpans::new(
        (nodes, &fonts, elements.wraps_differ),
        &mut builder,
        &parley_style,
        own,
        quirk.then_some((inline_context_root_node_id, &no_heights)),
    );
    build_inline_layout_recursive(
        &mut builder,
        (
            &mut spans,
            &mut text_transformer,
            (&mut empty_spans, &mut after_boxes, &mut line_breaks),
            &mut breaks,
            (&mut tabs, &mut ruby, &mut spacing, &mut hyphenation),
            &mut bidi,
        ),
        nodes,
        content,
        inline_context_root_node_id,
        (
            scale,
            (&text_layout.on_middle, &text_layout.middles),
            &fonts,
        ),
        &mut upright,
    );
    if overridden {
        bidi.close(&mut builder, &mut breaks);
    }
    text_layout.first_line = spans.done(&mut builder);

    // acrender: where the lines may break, see `breaks`
    let wrapping = |id| {
        let node: &crate::Node = &nodes[id];
        node.style().map_or_else(Wrapping::default, |style| {
            let collapse = acss_to_parley::white_space_collapse(style);
            Wrapping {
                config: acss_to_parley::line_break_config(style, node.language()),
                break_spaces: collapse == WhiteSpaceCollapse::BreakSpaces,
                unhyphenated: hyphens::are_off(style),
                collapses: is_collapsed(collapse),
                wraps: wraps(style),
            }
        })
    };
    let common = |one, other| wraps_around(nodes, inline_context_root_node_id, one, other);
    let plan = match has_lines {
        true => None,
        false => breaks.plan(builder.text(), wrapping, &common),
    };
    let planned;
    builder.set_line_break_override(Some(match plan {
        Some(plan) => {
            planned = move |pair| plan.answer(pair);
            &planned
        }
        None => &tailored,
    }));
    text_layout.text = builder.build_into(&mut text_layout.layout);
    text_layout.generation = nodes.next_text_generation(); // acrender
    text_layout.pieces.clear(); // acrender: of lines no longer there
    text_layout.empty_spans = empty_spans; // acrender
    text_layout.fonts = fonts; // acrender
    text_layout.upright = upright; // acrender
    text_layout.after_boxes = after_boxes; // acrender
    text_layout.breaks = numbered(line_breaks, &text_layout.text); // acrender
    text_layout.tabs = tabs.done(&mut text_layout.text); // acrender
    text_layout.bidi_controls = bidi.done(); // acrender
    let mut narrow;
    (text_layout.spacing, narrow) = spacing.find(
        &mut text_layout.layout,
        (&text_layout.text, &text_layout.upright),
        &text_layout.bidi_controls,
    ); // acrender
    let texts = (&mut text_layout.layout, &text_layout.text);
    let taken = |at| text_layout.spacing.taken(&narrow.0, at);
    narrow.1 |= text_layout.upright.measure(texts.0, texts.1, taken); // acrender
    text_layout.hyphens = hyphens::find(
        hyphenation,
        nodes,
        &text_layout.layout,
        layout_ctx,
        font_ctx,
        scale,
    ); // acrender
    text_layout.emphasis = // acrender
        super::Emphasis::find(nodes, &text_layout.layout, layout_ctx, font_ctx, scale);
    let vertical = |id| text_layout.middles.around(id).is_some();
    let root = (inline_context_root_node_id, vertical);
    text_layout.raised =
        super::RaisedBoxes::take_from(&mut text_layout.layout, nodes, root, font_ctx, scale);
    let style = nodes[inline_context_root_node_id].style();
    text_layout.strut = (style.filter(|_| text_layout.has_boxes_at_ends())).map_or(0.0, |style| {
        crate::font_metrics::text_line(font_ctx, style, scale).height * scale
    });
    let may_lift = elements.lifted && first_line_style.is_none();
    text_layout.lifted = (may_lift
        .then(|| super::Lifted::find(nodes, inline_context_root_node_id, font_ctx, scale)))
    .flatten()
    .map(Box::new); // acrender
    text_layout.rubies = ruby.done(&text_layout.layout); // acrender
    text_layout.clones = super::clones::Clones::find(&text_layout.layout); // acrender
    let boxes = || (text_layout.layout.inline_boxes()).map(|ibox| (ibox.id, ibox.index));
    let floats = || (text_layout.layout.floated_boxes()).map(|float| (float.id, float.index));
    let levels = match boxes().len() + floats().len() {
        0 => None,
        _ => Levels::of(&text_layout.text, base_direction),
    };
    text_layout.rtl_floats = levels
        .as_ref()
        .map_or_else(Vec::new, |levels| levels.rtl_floats(floats()));
    let marks = levels.as_ref().map_or_else(Marks::default, |levels| {
        levels.marks(boxes(), &text_layout.bidi_controls)
    });
    text_layout.rtl_edges = levels.and_then(|levels| levels.rtl_edges(boxes()));

    // acrender: see `TextLayout::empty_line`
    let empty_line = text_layout.text.is_empty()
        && (holds_line_when_empty(nodes, inline_context_root_node_id)
            || super::line_ends::has_break_opportunity(nodes, inline_context_root_node_id));
    text_layout.empty_line = empty_line.then(|| {
        let builder = layout_ctx.tree_builder(font_ctx, scale, true, &parley_style);
        let mut layout = builder.build().0;
        layout.break_all_lines(None);
        layout.height()
    });

    // acrender: `text-overflow: ellipsis` marker, see `TextLayout::ellipsis`
    let rtl = text_layout.layout.is_rtl();
    let cutting = super::ellipsis::cutting_box(nodes, inline_context_root_node_id);
    let text_overflow = (cutting.and_then(|id| nodes[id].style()))
        .and_then(|style| text_layout.overflow_at_end(style));
    let marker: Option<Cow<'_, str>> = match text_overflow {
        Some(OverflowSide::Ellipsis) => Some("\u{2026}".into()),
        Some(OverflowSide::String(text)) if !text.is_empty() => Some(on_one_line(text)),
        _ => None,
    };
    // and what a line ends with behind which text is cut off (its line breaks are none)
    let block_ellipsis: Option<Cow<'_, str>> =
        root_node_style.and_then(|s| match s.groups.block_ellipsis() {
            acss::values::BlockEllipsis::NoEllipsis => None,
            acss::values::BlockEllipsis::Ellipsis => Some("\u{2026}".into()),
            acss::values::BlockEllipsis::String(text) => Some(on_one_line(text)),
        });
    let mut shape = |marker: &str| {
        crate::fonts::seed_fallbacks(&mut font_ctx.collection, marker);
        if let Some(style) = root_node_style {
            nodes.web_fonts.want_styled(font_ctx, style, marker);
        }
        let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, &parley_style);
        // (it is apart from the text, in a line that goes as its paragraph does)
        builder.set_base_direction(match rtl {
            true => parley::BaseDirection::Rtl,
            false => parley::BaseDirection::Ltr,
        });
        builder.push_text(marker);
        let mut layout = builder.build().0;
        layout.break_all_lines(None);
        layout
    };
    text_layout.ellipsis = marker.map(|marker| shape(&marker));
    let block_ellipsis = block_ellipsis.filter(|marker| !marker.is_empty());
    text_layout.block_ellipsis = block_ellipsis.map(|marker| shape(&marker));
    return (marks, narrow);

    /// acrender: the scripts of the text below `node_id` that the inline context lays out: text
    /// nodes, generated content and list markers, through inline elements and `display:
    /// contents`, not into inline boxes (their own contexts). In document order, with a stack of
    /// its own rather than recursively, as inline content can nest deeper than a thread's stack
    /// holds frames. The document's faces it would be shown in are asked for
    fn add_text_scripts(
        nodes: &crate::NodeTree,
        (node_id, root_wraps, quirk): (NodeId, bool, bool),
        root: bool,
        scripts: &mut crate::fonts::TextScripts,
        font_ctx: &mut FontContext,
    ) -> TextElements {
        let mut elements = TextElements::default();
        let inline_root = node_id;
        let root_style = nodes[inline_root].style();
        let mut add = |text: &str, styled: Option<&crate::Node>| {
            scripts.add(text);
            if let Some(style) = styled.and_then(crate::Node::style) {
                nodes.web_fonts.want_styled(font_ctx, style, text);
                // tabs are as wide as spaces
                if text.contains('\t') {
                    nodes.web_fonts.want_styled(font_ctx, style, " ");
                }
            }
        };
        let mut pending = vec![(node_id, root)];
        while let Some((node_id, root)) = pending.pop() {
            let node = &nodes[node_id];
            match &node.data {
                NodeData::Text(data) => {
                    let parent = node.parent.and_then(|id| nodes.get(id));
                    add(&data.content, parent);
                    if let Some(parent) = parent.filter(|parent| has_caps(nodes, parent)) {
                        add(&upper_case(&data.content, parent.language()), Some(parent));
                    }
                    let asks = Asks::of(&data.content);
                    let is_apart = |parent: &&crate::Node| is_shown_apart(nodes, parent);
                    let parent = parent.filter(|parent| asks.any() || is_apart(parent));
                    elements
                        .apart
                        .extend(parent.map(|parent| (parent.id, asks)));
                }
                NodeData::Element(element) | NodeData::AnonymousBlock(element) => {
                    if !root {
                        let display = node.display_style().unwrap_or(Display::inline());
                        let descends = match (display.outside(), display.inside()) {
                            (DisplayOutside::None, DisplayInside::Contents) => true,
                            (DisplayOutside::Inline, DisplayInside::Flow) => {
                                !is_inline_box_element(element)
                            }
                            _ => false,
                        };
                        if !descends {
                            if (node.style())
                                .is_some_and(|style| acss_to_parley::is_on_middle(style))
                            {
                                elements.on_middle.push(node_id);
                            }
                            continue;
                        }
                        elements.lifted |= crate::node::shifts_off_baseline(node);
                        elements.wraps_differ |=
                            node.style().is_some_and(|style| wraps(style) != root_wraps)
                                || (!root_wraps && element.name.local == local_name!("wbr"));
                    }
                    if quirk {
                        elements.of_no_height.push(node_id);
                    }
                    // a line is as high as the first font of the elements in it, text or not
                    add(" ", Some(node));
                    if is_shown_apart(nodes, node) {
                        elements.apart.push((node.id, Asks::default()));
                    }
                    if let Some(ListItemLayout {
                        marker: Marker::String(marker),
                        node: drawn,
                        ..
                    }) = element.list_item_data.as_deref()
                    {
                        let drawn = nodes.get(*drawn);
                        add(marker, drawn);
                        let asks = Asks::of(marker);
                        let is_apart =
                            |drawn: &&crate::Node| asks.any() || is_shown_apart(nodes, drawn);
                        let drawn = drawn.filter(is_apart).map(|drawn| (drawn.id, asks));
                        elements.apart.extend(drawn);
                    }
                    let inside = nodes.inline_content(inline_root, node);
                    let has_text = |id: &NodeId| {
                        let node = &nodes[*id];
                        node.is_text_node() && !node.is_whitespace_node()
                    };
                    if !root
                        && let Some((style, of_root)) = node.style().zip(root_style)
                        && !inside.iter().any(has_text)
                        && !crate::node::same_first_font(style, of_root)
                    {
                        elements.without_text.push(node_id);
                    }
                    pending.extend(inside.into_iter().rev().map(|child| (child, false)));
                }
                NodeData::Comment { .. } | NodeData::Document(_) => {}
            }
        }
        elements
    }

    /// acrender: adds `content` and what is in it to `builder` in document order, with a stack of
    /// its own rather than recursively, as inline content can nest deeper than a thread's stack
    /// holds frames: an element's span is closed once its content is in
    fn build_inline_layout_recursive(
        builder: &mut TreeBuilder<TextBrush>,
        (
            spans,
            text_transformer,
            (empty_spans, after_boxes, line_breaks),
            breaks,
            (tabs, ruby, spacing, hyphenation),
            bidi,
        ): (
            &mut OpenSpans<'_>,
            &mut TextTransformer,
            Marked<'_>,
            &mut Sources<NodeId>,
            Spaced<'_>,
            &mut Bidi,
        ),
        nodes: &crate::NodeTree,
        content: Vec<NodeId>,
        root: NodeId,
        (scale, (on_middle, middles), fonts): (
            f32,
            (&HashMap<NodeId, f32>, &super::Middles),
            &FontsOfText,
        ),
        upright: &mut super::Upright,
    ) {
        // acrender: where in the text the last atomic box was added
        let mut last_box = None;
        // and the last on a line, and whether anything comes on the line if there is nothing on it
        let mut last_on_line = None;
        let mut has_more: Option<bool> = None;
        // acrender: `vertical-align` of a box in the line, against its parent box's font
        let vertical_align =
            |styles: Styles<'_>, node: &crate::Node, style: &acss::ComputedStyle| {
                let size = parent_box_style(styles, node, root).map_or_else(
                    || parley::TextStyle::<TextBrush>::default().font_size,
                    acss_to_parley::font_size,
                );
                let mut align = acss_to_parley::vertical_align_in(style, size, scale);
                // (Parley takes whole pixels for the height of an `x`; the middle of the box is what
                // stands on the baseline, see `size_inline_boxes`)
                if on_middle.contains_key(&node.id) {
                    align.alignment = parley::AlignmentBaseline::Baseline;
                }
                middles.raise(node.id, align)
            };
        let of_contents = |id: NodeId| {
            let node = &nodes[id];
            let parent = node.parent.and_then(|parent| nodes.get(parent));
            matches!(node.data, NodeData::Text(_))
                && parent
                    .and_then(|parent| parent.display_style())
                    .is_some_and(|display| display.is_contents())
        };
        let of_ruby = |id: NodeId| {
            let node = &nodes[id];
            let block = match node.is_anonymous() {
                true => node.parent.and_then(|parent| nodes.get(parent)),
                false => Some(node),
            };
            block.is_some_and(super::ruby::is_ruby)
        };
        let mut pending = steps(nodes, (content, root, of_ruby(root)), of_contents);
        // the text transform of the element that had it last, there
        let mut transforms: Option<(TextBrush, CaseTransform)> = None;
        let mut line_ends = LineEnds::new(builder.text());
        while let Some(step) = pending.pop() {
            if !matches!(step, Step::Close(..) | Step::CloseAt(..)) {
                hyphenation.settle(builder);
            }
            let (node_id, styled, from) = match step {
                Step::Visit(node_id, styled) => (node_id, styled, 0),
                Step::Rest(node_id, styled, from) => (node_id, styled, from),
                Step::Close(edge, in_bidi) => {
                    if let Some(edge) = edge {
                        let of = crate::node::InlineEdge::of(edge.id);
                        let styles = spans.styles();
                        let spacing = of.map_or(0.0, |edge| letter_spacing_of(styles, edge.node));
                        let line = of.and_then(|of| spans.line_height_of_edge(of.node, of.end));
                        push_edge(builder, edge, spacing, line);
                        breaks.edge(builder.text(), Object::EndEdge);
                        if let Some(of) = of {
                            mark_clone(builder, nodes, of);
                            bidi.hold(of, builder, breaks);
                        }
                    }
                    spans.pop(builder);
                    if in_bidi {
                        bidi.close(builder, breaks);
                    }
                    continue;
                }
                Step::CloseAt(node_id, start) => {
                    last_box = Some(builder.text().len());
                    // (one with line breaks alone is on the line that the first ends)
                    if (builder.text()[start.text..].chars()).all(super::ends_line) {
                        empty_spans.insert(node_id, start);
                    }
                    spans.pop(builder);
                    continue;
                }
                Step::Ruby(annotation, end) => {
                    let room = InlineBox {
                        id: crate::node::InlineEdge::ruby_id(annotation, end),
                        index: 0,
                        width: 0.0,
                        height: 0.0,
                        baseline: None,
                        vertical_align: Default::default(),
                    };
                    push_box(builder, room, letter_spacing_of(spans.styles(), annotation));
                    match end {
                        true => breaks.edge(builder.text(), Object::EndEdge),
                        false => {
                            breaks.edge(builder.text(), Object::StartEdge);
                            ruby.starts(builder.text());
                        }
                    }
                    continue;
                }
                Step::Break(element) => {
                    has_more = None;
                    let has_line = has_line(builder, &line_ends, last_on_line);
                    let before = (builder.text(), last_on_line);
                    let own = element.and_then(|element| nodes[element].style());
                    let line = spans.line_height_of_break(has_line, before).map(|around| {
                        own.map_or(around, |own| acss_to_parley::parley_line_height(own, scale))
                    });
                    add_break(builder, bidi, breaks, line);
                    // (where the break ends in the text, until all of that is there)
                    line_breaks.extend(element.map(|element| (builder.text().len(), element)));
                    line_ends.added(builder.text());
                    text_transformer.word_break(builder);
                    spans.end_first_line(builder);
                    continue;
                }
                Step::Hoisted(node_id) => {
                    let Some(parent) = nodes[node_id].parent else {
                        continue;
                    };
                    spans.push(builder, Span::Contents(parent));
                    pending.push(Step::Close(None, false));
                    (node_id, parent, 0)
                }
            };
            let node = &nodes[node_id];
            if node.is_in_top_layer() {
                continue;
            }

            let start = len_with_space(builder);
            // acrender: how much of its text is in the first line, when that ends in it
            let cut = spans.end_in(node);
            if cut == Some(0) {
                spans.end_first_line(builder);
            }
            let cut = cut.filter(|&cut| cut > 0);
            let styles = spans.styles();
            if node.text_data().is_none() {
                spans.meet(node_id, styled, start);
            }

            match &node.data {
                NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                    // if the input type is hidden, hide it
                    if *element_data.name.local == *"input" {
                        if let Some("hidden") = element_data.attr(local_name!("type")) {
                            continue;
                        }
                    }

                    let display = node.display_style().unwrap_or(Display::inline());
                    let is_out_of_flow = node.leaves_the_flow();

                    match (display.outside(), display.inside()) {
                        (DisplayOutside::None, DisplayInside::None) => {
                            // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                        }
                        (DisplayOutside::None, DisplayInside::Contents) => {
                            spans.push(builder, Span::Contents(node_id));
                            pending.push(Step::Close(None, false));
                            let inside = node.boxes_and_pseudos();
                            pending.extend(
                                (inside.into_iter().rev()).map(|child| Step::Visit(child, node_id)),
                            );
                        }
                        (DisplayOutside::Inline, DisplayInside::Flow) => {
                            let tag_name = &element_data.name.local;

                            if is_inline_box_element(element_data) {
                                if is_out_of_flow {
                                    if last_box == Some(builder.text().len()) {
                                        after_boxes.insert(node_id);
                                    }
                                    builder.push_floated_box(FloatedBox {
                                        id: node_id.as_u64(),
                                        index: 0,
                                    });
                                } else {
                                    text_transformer.word_break(builder);
                                    push_box(
                                        builder,
                                        InlineBox {
                                            id: node_id.as_u64(),
                                            // Overridden by push_inline_box method
                                            index: 0,
                                            // Width and height are set during layout
                                            width: 0.0,
                                            height: 0.0,
                                            baseline: None,
                                            vertical_align: node
                                                .style()
                                                .map(|s| vertical_align(styles, node, s))
                                                .unwrap_or_default(),
                                        },
                                        letter_spacing_of(styles, styled),
                                    );
                                    last_box = Some(builder.text().len());
                                    last_on_line = last_box;
                                    spans.meet_box();
                                    breaks.atomic(builder.text(), styled);
                                    line_ends.added(builder.text());
                                }
                            } else if *tag_name == local_name!("br") {
                                // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                                // TODO: update span id for br spans
                                // acrender: on the line it ends, it has a place but no width there
                                empty_spans.insert(
                                    node_id,
                                    crate::node::SpanStart {
                                        text: builder.text().len(),
                                        space: false,
                                    },
                                );
                                // (in ruby it is as a space)
                                if ruby.is_inside() {
                                    builder.push_text(" ");
                                    continue;
                                }
                                let edges = end_edges(nodes, &pending);
                                let step = Step::Break(Some(node_id));
                                pending.insert(pending.len() - edges, step);
                            } else if *tag_name == local_name!("wbr") {
                                // acrender: only a place where a line may end: it has no fragment,
                                // and its own font counts for nothing, as in Chrome
                                breaks.chance(len_with_space(builder));
                                line_ends.added_break_opportunity();
                            } else {
                                // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                                let inside = || nodes.inline_content(root, node).into_iter();
                                let (starts, ends) = nodes.inline_ends(root, node_id);
                                let in_bidi = (node.style())
                                    .map(|style| acss_to_parley::bidi_controls(style))
                                    .filter(|(start, _)| {
                                        !start.is_empty() && has_content((nodes, root), inside())
                                    })
                                    .is_some_and(|controls| bidi.open(controls, builder, breaks));
                                let align = [true, false].map(|first_line| {
                                    let styles = Styles { nodes, first_line };
                                    let style = styles.of(node);
                                    style.map(|s| vertical_align(styles, node, s))
                                });
                                spans.push(builder, Span::Inline(node_id, align));
                                // acrender: padding / border / margin of the span (see node::InlineEdge)
                                let edges = makes_line((nodes, root), node)
                                    && (node.style())
                                        .is_some_and(|s| crate::node::InlineEdge::needed(s));
                                // (one with nothing in it, or white space that may go, has the height
                                // of a line of its own on that of others)
                                let edges = edges
                                    || starts
                                        && ends
                                        && is_line_of_its_own(node, &nodes[styled])
                                        && !has_content((nodes, root), inside())
                                        && (has_line(builder, &line_ends, last_on_line)
                                            || *has_more.get_or_insert_with(|| {
                                                super::line_ends::has_more((nodes, root), &pending)
                                            }));
                                let of = |end| crate::node::InlineEdge { node: node_id, end };
                                let edge = |end: bool| InlineBox {
                                    id: of(end).id(),
                                    index: 0,
                                    // Set during layout
                                    width: 0.0,
                                    height: 0.0,
                                    baseline: None,
                                    vertical_align: Default::default(),
                                };
                                pending.push(match edges {
                                    true if !starts => {
                                        Step::Close(ends.then(|| edge(true)), in_bidi)
                                    }
                                    true => {
                                        bidi.hold(of(false), builder, breaks);
                                        push_edge(
                                            builder,
                                            edge(false),
                                            letter_spacing_of(styles, node_id),
                                            spans.line_height_of_edge(node_id, false),
                                        );
                                        breaks.edge(builder.text(), Object::StartEdge);
                                        mark_clone(builder, nodes, of(false));
                                        Step::Close(ends.then(|| edge(true)), in_bidi)
                                    }
                                    false if in_bidi => Step::Close(None, true),
                                    false => Step::CloseAt(
                                        node_id,
                                        crate::node::SpanStart {
                                            text: builder.text().len(),
                                            space: builder.has_pending_whitespace(),
                                        },
                                    ),
                                });
                                if starts {
                                    let own = (nodes, &spacing.rooms, fonts, middles);
                                    push_inside_marker(builder, (breaks, bidi, upright), own, node);
                                }
                                let inside: Vec<NodeId> = inside().collect();
                                let is_ruby = super::ruby::is_ruby(node);
                                let inside = (inside, node_id, is_ruby);
                                pending.extend(steps(nodes, inside, |id| {
                                    let of = nodes[id].parent;
                                    of != Some(node_id) && of_contents(id)
                                }));
                            }
                        }
                        // Inline box
                        (_, _) => {
                            if is_out_of_flow {
                                if last_box == Some(builder.text().len()) {
                                    after_boxes.insert(node_id);
                                }
                                builder.push_floated_box(FloatedBox {
                                    id: node_id.as_u64(),
                                    index: 0,
                                });
                            } else {
                                text_transformer.word_break(builder);
                                push_box(
                                    builder,
                                    InlineBox {
                                        id: node_id.as_u64(),
                                        // Overridden by push_inline_box method
                                        index: 0,
                                        // Width and height are set during layout
                                        width: 0.0,
                                        height: 0.0,
                                        baseline: None,
                                        vertical_align: node
                                            .style()
                                            .map(|s| vertical_align(styles, node, s))
                                            .unwrap_or_default(),
                                    },
                                    letter_spacing_of(styles, styled),
                                );
                                if super::ruby::is_annotation(nodes, node) {
                                    breaks.edge(builder.text(), Object::EndEdge);
                                    if let Some(base) = ruby.ends(node_id, builder.text()) {
                                        breaks.keep(base);
                                    }
                                    continue;
                                }
                                last_box = Some(builder.text().len());
                                last_on_line = last_box;
                                spans.meet_box();
                                breaks.atomic(builder.text(), styled);
                                line_ends.added(builder.text());
                            }
                        }
                    };
                }
                NodeData::Text(data) => {
                    has_more = None;
                    // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                    // dbg!(&data.content);

                    let brush = styles.brush(styled);
                    let transform = match &mut transforms {
                        Some((of, transform)) if *of == brush => transform,
                        transforms => {
                            let of = &nodes[styled];
                            let transform = styles.of(of).map_or(CaseTransform::NONE, |style| {
                                CaseTransform::from_style(style, of.language())
                            });
                            &mut transforms.insert((brush, transform)).1
                        }
                    };
                    let text = nodes.text_in_lines(node_id, data);
                    let text = &text[from.min(text.len())..];
                    let text = match cut {
                        Some(cut) => {
                            if cut < text.len() {
                                pending.push(Step::Rest(node_id, styled, from + cut));
                            }
                            &text[..cut.min(text.len())]
                        }
                        None => text,
                    };
                    let text = line_ends.without_breaks(nodes, node, text);
                    let text = &*text;
                    let len = text.len();
                    let text = text_transformer.transform(text, transform, builder);
                    // acrender: a space that collapses with the one before still lets a line end there
                    if breaks.is_mixed()
                        && text.starts_with([' ', '\t', '\n'])
                        && (builder.has_pending_whitespace() || line_ends.is_after_space())
                        && let Some(style) = node.parent.and_then(|id| nodes[id].style())
                        && wraps(style)
                        && is_collapsed(acss_to_parley::white_space_collapse(style))
                    {
                        breaks.chance(len_with_space(builder));
                    }
                    let text = line_ends.trim((nodes, root), node, text, &pending);
                    let added_from = start;
                    let start = builder.text().len();
                    // acrender: the style the text has is its parent's
                    let parent = node.parent.unwrap_or(node_id);
                    let collapse = nodes[parent]
                        .style()
                        .map_or(WhiteSpaceCollapse::Collapse, |style| {
                            acss_to_parley::white_space_collapse(style)
                        });
                    // a line break at its end comes after the end edges behind it
                    let is_blank = match collapse {
                        WhiteSpaceCollapse::PreserveBreaks => |c| matches!(c, ' ' | '\t'),
                        _ => |_| false,
                    };
                    let before = text.trim_end_matches(is_blank).strip_suffix('\n');
                    let edges = match before {
                        Some(_) if collapse == WhiteSpaceCollapse::Collapse => 0,
                        Some(_) if !spans.has_first_line() => end_edges(nodes, &pending),
                        _ => 0,
                    };
                    let text = match edges {
                        0 => text,
                        _ => {
                            pending.insert(pending.len() - edges, Step::Break(None));
                            before.unwrap_or(text).trim_end_matches(is_blank)
                        }
                    };
                    let keeps_tabs = text.contains('\t')
                        && matches!(
                            collapse,
                            WhiteSpaceCollapse::Preserve | WhiteSpaceCollapse::BreakSpaces
                        );
                    let soft = text.contains(SOFT_HYPHEN);
                    let syllables = (nodes[parent].style())
                        .and_then(|style| Syllables::of(style, nodes[parent].language()));
                    let style = nodes[parent].style().filter(|_| soft);
                    let hyphenated = style.is_some_and(|style| Hyphenation::applies(style));
                    let unhyphenated = style.is_some_and(|style| hyphens::are_off(style));
                    let own_spacing = letter_spacing_of(styles, styled);
                    let mut push =
                        |builder: &mut TreeBuilder<TextBrush>, text: &str, shown: Shown<'_>| {
                            let of = (&nodes[parent], own_spacing, shown);
                            spacing.push(builder, text, of, |builder, text| match keeps_tabs {
                                true => tabs.push(builder, text, parent),
                                false => {
                                    push_wide_spaces(builder, text, collapse, |builder, text| {
                                        ruby.push(builder, text, own_spacing)
                                    });
                                }
                            });
                        };
                    let of_text = styles
                        .of(&nodes[styled])
                        .map(|style| (&**style, nodes[styled].language(), fonts.scale));
                    let own_fonts = fonts.of(brush);
                    let mut push = |builder: &mut TreeBuilder<TextBrush>, text: &str| {
                        let Some(of_text) = of_text else {
                            return push(builder, text, Shown::plain(Caps::Own));
                        };
                        let (style, _, scale) = of_text;
                        own_fonts.push(builder, text, (style, scale), |builder, text, shown| {
                            let of = (brush.id, style, shown);
                            upright.push(builder, text, of, |builder, text| {
                                shown.push(builder, text, of_text, |builder, text| {
                                    push(builder, text, shown)
                                });
                            });
                        });
                    };
                    // acrender: a line may end before text that does not wrap to fit it, like one
                    // after it, where the element around both has words break
                    let mut first = (nodes[parent].style())
                        .filter(|style| breaks.is_mixed() && !wraps(style))
                        .map(|style| acss_to_parley::overflow_wrap(style))
                        .filter(|_| !text.starts_with(char::is_whitespace))
                        .filter(|_| {
                            let last = breaks.last();
                            last.is_some_and(|last| wraps_around(nodes, root, last, parent))
                        });
                    // (a line break behind something on its line does not make that higher)
                    let height = spans.line_height_of_text();
                    let after = height.is_some()
                        && text.starts_with('\n')
                        && collapse != WhiteSpaceCollapse::Collapse
                        && (spans.line_height_of_break(
                            has_line(builder, &line_ends, last_on_line),
                            (builder.text(), last_on_line),
                        ))
                        .is_none();
                    let (end, text) = text.split_at(usize::from(after));
                    let mut add = |builder: &mut TreeBuilder<TextBrush>,
                                   breaks: &mut Sources<NodeId>,
                                   text: &str| {
                        bidi.text(text, collapse, builder, breaks, |builder, breaks, text| {
                            let text = match first.take().zip(text.chars().next()) {
                                Some((overflow_wrap, c)) => {
                                    let (c, rest) = text.split_at(c.len_utf8());
                                    push_part(
                                        builder,
                                        &[parley::StyleProperty::OverflowWrap(overflow_wrap)],
                                    );
                                    push(builder, c);
                                    builder.pop_style_span();
                                    rest
                                }
                                None => text,
                            };
                            match hyphenated || syllables.is_some() {
                                true => hyphenation.text(
                                    text,
                                    (parent, letter_spacing_of(styles, styled)),
                                    (hyphenated, syllables),
                                    builder,
                                    breaks,
                                    &mut push,
                                ),
                                false => push(builder, text),
                            }
                        });
                    };
                    if after {
                        add(builder, breaks, end);
                    }
                    if let Some(height) = height {
                        push_part(builder, &[parley::StyleProperty::LineHeight(height)]);
                    }
                    add(builder, breaks, text);
                    if height.is_some() {
                        builder.pop_style_span();
                    }
                    if builder.text().len() > start {
                        line_ends.added_text(builder.text());
                    }
                    let anywhere = nodes[parent]
                        .style()
                        .is_some_and(|style| breaks_anywhere(style));
                    breaks.text(
                        start..builder.text().len(),
                        parent,
                        anywhere || unhyphenated,
                        builder.has_pending_whitespace(),
                    );
                    spans.added((node_id, styled), len, added_from, builder);
                    if cut.is_some() {
                        spans.end_first_line(builder);
                    }
                }
                NodeData::Comment { .. } => {
                    // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                }
                NodeData::Document(_) => unreachable!(),
            }
        }
    }
}

/// acrender: the used font size (px) of the box a box in an inline root's lines is aligned in: the
/// nearest element above it with a box (`display: contents` makes none), as Blink takes its
/// parent in the stack of inline boxes
pub(super) fn parent_box_style<'a>(
    styles: Styles<'a>,
    node: &crate::Node,
    root: NodeId,
) -> Option<&'a acss::ComputedStyle> {
    let nodes = styles.nodes;
    let mut at = node.parent;
    while let Some(id) = at {
        // (the first line of a block has its style with the anonymous box around the lines)
        let parent = match styles.first_line && nodes[root].parent == Some(id) {
            true if nodes[root].is_anonymous() => &nodes[root],
            _ => &nodes[id],
        };
        let contents = parent.display_style().is_some_and(|display| {
            (display.outside(), display.inside()) == (DisplayOutside::None, DisplayInside::Contents)
        });
        if !contents && let Some(style) = styles.of(parent) {
            return Some(style);
        }
        at = parent.parent;
    }
    None
}

/// acrender: half the height of an `x` of what each of `boxes` is in (px), which its middle is that far
/// over the baseline of
fn half_x_heights(
    nodes: &crate::NodeTree,
    root: NodeId,
    boxes: Vec<NodeId>,
    font_ctx: &mut FontContext,
) -> HashMap<NodeId, f32> {
    let first_line = false;
    let mut last: Option<(&acss::ComputedStyle, f32)> = None;
    let of = |id| {
        let around = parent_box_style(Styles { nodes, first_line }, &nodes[id], root)?;
        let half = match last {
            Some((style, half)) if std::ptr::eq(style, around) => half,
            _ => crate::font_metrics::text_edges(font_ctx, around, 1.0).x_height / 2.0,
        };
        last = Some((around, half));
        Some((id, half))
    };
    boxes.into_iter().filter_map(of).collect()
}
