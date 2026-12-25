use crate::traits::node_id::NodeId;
use acss::properties::keywords::{Float, Position as PositionProperty};
use acss::values::text::OverflowSide;
use markup5ever::local_name;
use parley::{FloatedBox, FontContext, InlineBox, LayoutContext, TreeBuilder, WhiteSpaceCollapse};
use std::rc::Rc;

use crate::{
    NodeData, acss_to_parley,
    layout::display::{Display, DisplayInside, DisplayOutside},
    layout::list::BULLET_FONT_FAMILY,
    layout::replaced::is_inline_box_element,
    layout::text_transform::{CaseTransform, TextTransformer},
    node::{ListItemLayout, ListItemLayoutPosition, Marker, TextBrush, TextLayout},
};

pub(crate) fn build_inline_layout_into(
    nodes: &crate::NodeTree,
    layout_ctx: &mut LayoutContext<TextBrush>,
    font_ctx: &mut FontContext,
    text_layout: &mut TextLayout,
    scale: f32,
    inline_context_root_node_id: NodeId,
) {
    // Get the inline context's root node's text styles
    let root_node = &nodes[inline_context_root_node_id];
    let root_node_style = root_node.style().or_else(|| {
        root_node
            .parent
            .and_then(|parent_id| nodes[parent_id].style())
    });
    let root_lang = root_node.language();

    let parley_style = root_node_style
        .map(|s| acss_to_parley::style(inline_context_root_node_id, s, root_lang))
        .unwrap_or_else(|| parley::TextStyle {
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            ..Default::default()
        });

    // acrender: the fallbacks of the text's scripts are ready before it is shaped (the builder
    // holds the font context until it is built)
    let mut scripts = crate::fonts::TextScripts::default();
    add_text_scripts(nodes, inline_context_root_node_id, true, &mut scripts);
    scripts.seed(&mut font_ctx.collection);

    // Create a parley tree builder
    let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, &parley_style);
    if let Some(style) = root_node_style {
        builder.set_base_direction(acss_to_parley::base_direction(style));
    }

    let text_transform = root_node_style
        .map(|s| CaseTransform::from_style(s, root_lang))
        .unwrap_or(CaseTransform::NONE);

    // Render position-inside list items
    if let Some(ListItemLayout {
        marker,
        position: ListItemLayoutPosition::Inside,
    }) = root_node
        .element_data()
        .and_then(|el| el.list_item_data.as_deref())
    {
        match marker {
            // Bullet glyphs live in the bundled bullet font. The position-outside
            // path already asks for it; without the same span here a marker like
            // disclosure-closed (U+25B8) falls back to the element's own font and
            // renders as a missing glyph.
            Marker::Char(char) => {
                let mut marker_style = parley_style.clone();
                marker_style.font_family = BULLET_FONT_FAMILY.into();
                builder.push_style_span(marker_style);
                builder.push_text(&format!("{char} "));
                builder.pop_style_span();
            }
            Marker::String(str) => builder.push_text(str),
        }
    };
    // The marker is a separate box, so words in the content don't continue from it.
    let mut text_transformer = TextTransformer::default();
    text_transformer.word_break(&builder);

    if let Some(before_id) = root_node.before() {
        build_inline_layout_recursive(
            &mut builder,
            &mut text_transformer,
            nodes,
            before_id,
            &text_transform,
            scale,
        );
    }
    for child_id in root_node.children.iter().copied() {
        build_inline_layout_recursive(
            &mut builder,
            &mut text_transformer,
            nodes,
            child_id,
            &text_transform,
            scale,
        );
    }
    if let Some(after_id) = root_node.after() {
        build_inline_layout_recursive(
            &mut builder,
            &mut text_transformer,
            nodes,
            after_id,
            &text_transform,
            scale,
        );
    }

    text_layout.text = builder.build_into(&mut text_layout.layout);
    text_layout.generation = nodes.next_text_generation(); // acrender
    text_layout.pieces.clear(); // acrender: of lines no longer there

    // acrender: `text-overflow: ellipsis` marker, see `TextLayout::ellipsis`
    // the end side (the second value, or the only one) of `text-overflow`
    // or, for a clamped box (`line-clamp`), its `block-ellipsis`
    let text_overflow = root_node_style.is_some_and(|s| {
        matches!(
            s.groups.text_overflow().0.last(),
            Some(OverflowSide::Ellipsis)
        )
    });
    let marker: Option<&str> = if text_overflow {
        Some("\u{2026}")
    } else if super::line_clamp(nodes, inline_context_root_node_id).is_some() {
        root_node_style.and_then(|s| match s.groups.block_ellipsis() {
            acss::values::BlockEllipsis::NoEllipsis => None,
            acss::values::BlockEllipsis::Ellipsis => Some("\u{2026}"),
            acss::values::BlockEllipsis::String(text) => Some(&**text),
        })
    } else {
        None
    };
    text_layout.ellipsis = marker.map(|marker| {
        crate::fonts::seed_fallbacks(&mut font_ctx.collection, marker);
        let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, &parley_style);
        builder.push_text(marker);
        let mut layout = builder.build().0;
        layout.break_all_lines(None);
        layout
    });
    return;

    /// acrender: the scripts of the text below `node_id` that the inline context lays out: text
    /// nodes, generated content and list markers, through inline elements and `display:
    /// contents`, not into inline boxes (their own contexts). In document order, with a stack of
    /// its own rather than recursively, as inline content can nest deeper than a thread's stack
    /// holds frames
    fn add_text_scripts(
        nodes: &crate::NodeTree,
        node_id: NodeId,
        root: bool,
        scripts: &mut crate::fonts::TextScripts,
    ) {
        let mut pending = vec![(node_id, root)];
        while let Some((node_id, root)) = pending.pop() {
            let node = &nodes[node_id];
            match &node.data {
                NodeData::Text(data) => scripts.add(&data.content),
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
                            continue;
                        }
                    }
                    if let Some(ListItemLayout {
                        marker: Marker::String(marker),
                        ..
                    }) = element.list_item_data.as_deref()
                    {
                        scripts.add(marker);
                    }
                    pending.extend(node.after().map(|after| (after, false)));
                    pending.extend(node.children.iter().rev().map(|&child| (child, false)));
                    pending.extend(node.before().map(|before| (before, false)));
                }
                NodeData::Comment { .. } | NodeData::Document(_) => {}
            }
        }
    }

    /// acrender: one step of [`build_inline_layout_recursive`]: a node to add, with the text
    /// transform of its parent, or the end of an element's span (and the box of its end edge)
    enum Step {
        Visit(NodeId, Rc<CaseTransform>),
        Close(Option<InlineBox>),
    }

    /// acrender: adds `node_id` and what is in it to `builder` in document order, with a stack of
    /// its own rather than recursively, as inline content can nest deeper than a thread's stack
    /// holds frames: an element's span is closed once its content is in
    fn build_inline_layout_recursive(
        builder: &mut TreeBuilder<TextBrush>,
        text_transformer: &mut TextTransformer,
        nodes: &crate::NodeTree,
        node_id: NodeId,
        parent_text_transform: &CaseTransform,
        scale: f32,
    ) {
        // acrender: `vertical-align` of a box in the line, against its parent box's font
        let vertical_align = |node: &crate::Node, style: &acss::ComputedStyle| {
            acss_to_parley::vertical_align_in(style, parent_box_font_size(nodes, node), scale)
        };
        let mut pending = vec![Step::Visit(node_id, Rc::new(parent_text_transform.clone()))];
        while let Some(step) = pending.pop() {
            let (node_id, parent_text_transform) = match step {
                Step::Visit(node_id, text_transform) => (node_id, text_transform),
                Step::Close(edge) => {
                    if let Some(edge) = edge {
                        builder.push_inline_box(edge);
                    }
                    builder.pop_style_span();
                    continue;
                }
            };
            let node = &nodes[node_id];
            if node.is_in_top_layer() {
                continue;
            }

            let style = node.style();

            let text_transform = style
                .map(|s| CaseTransform::from_style(s, node.language()))
                .unwrap_or(CaseTransform::NONE);

            match &node.data {
                NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                    // if the input type is hidden, hide it
                    if *element_data.name.local == *"input" {
                        if let Some("hidden") = element_data.attr(local_name!("type")) {
                            continue;
                        }
                    }

                    let display = node.display_style().unwrap_or(Display::inline());
                    let position = style
                        .map(|s| *s.groups.position())
                        .unwrap_or(PositionProperty::Static);
                    let float = style.map(|s| *s.groups.float()).unwrap_or(Float::None);
                    let is_out_of_flow = matches!(
                        position,
                        PositionProperty::Absolute | PositionProperty::Fixed
                    ) || float != Float::None;

                    match (display.outside(), display.inside()) {
                        (DisplayOutside::None, DisplayInside::None) => {
                            // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                        }
                        (DisplayOutside::None, DisplayInside::Contents) => {
                            let whitespace = style.map(|s| {
                                [
                                    parley::StyleProperty::WhiteSpaceCollapse(
                                        acss_to_parley::white_space_collapse(s),
                                    ),
                                    parley::StyleProperty::TextWrapMode(
                                        acss_to_parley::text_wrap_mode(s),
                                    ),
                                ]
                            });
                            builder.push_style_modification_span(
                                whitespace
                                    .as_ref()
                                    .map_or(&[][..], |styles| styles.as_slice()),
                            );
                            pending.push(Step::Close(None));
                            let text_transform = Rc::new(text_transform);
                            pending.extend(
                                node.children
                                    .iter()
                                    .rev()
                                    .map(|&child| Step::Visit(child, text_transform.clone())),
                            );
                        }
                        (DisplayOutside::Inline, DisplayInside::Flow) => {
                            let tag_name = &element_data.name.local;

                            if is_inline_box_element(element_data) {
                                if is_out_of_flow {
                                    builder.push_floated_box(FloatedBox {
                                        id: node_id.as_u64(),
                                        index: 0,
                                    });
                                } else {
                                    text_transformer.word_break(builder);
                                    builder.push_inline_box(InlineBox {
                                        id: node_id.as_u64(),
                                        // Overridden by push_inline_box method
                                        index: 0,
                                        // Width and height are set during layout
                                        width: 0.0,
                                        height: 0.0,
                                        baseline: None,
                                        vertical_align: node
                                            .style()
                                            .map(|s| vertical_align(node, s))
                                            .unwrap_or_default(),
                                    });
                                }
                            } else if *tag_name == local_name!("br") {
                                // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                                // TODO: update span id for br spans
                                builder.push_style_modification_span(&[
                                    parley::StyleProperty::WhiteSpaceCollapse(
                                        WhiteSpaceCollapse::Preserve,
                                    ),
                                ]);
                                builder.push_text("\n");
                                builder.pop_style_span();
                                text_transformer.word_break(builder);
                            } else {
                                // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                                let style = node
                                    .style()
                                    .map(|s| parley::TextStyle {
                                        vertical_align: vertical_align(node, s),
                                        ..acss_to_parley::style(node.id, s, node.language())
                                    })
                                    .unwrap_or_else(|| parley::TextStyle {
                                        white_space_collapse: WhiteSpaceCollapse::Collapse,
                                        ..Default::default()
                                    });

                                builder.push_style_span(style);
                                // acrender: padding / border / margin of the span (see node::InlineEdge)
                                let edges = node
                                    .style()
                                    .is_some_and(|s| crate::node::InlineEdge::needed(s));
                                let edge = |end: bool| InlineBox {
                                    id: crate::node::InlineEdge { node: node_id, end }.id(),

                                    index: 0,
                                    // Set during layout
                                    width: 0.0,
                                    height: 0.0,
                                    baseline: None,
                                    vertical_align: Default::default(),
                                };
                                if edges {
                                    builder.push_inline_box(edge(false));
                                }

                                pending.push(Step::Close(edges.then(|| edge(true))));
                                let text_transform = Rc::new(text_transform);
                                let pseudo = |id: Option<NodeId>| id.into_iter();
                                let inside = pseudo(node.before())
                                    .chain(node.children.iter().copied())
                                    .chain(pseudo(node.after()));
                                let inside: Vec<NodeId> = inside.collect();
                                pending.extend(
                                    inside
                                        .into_iter()
                                        .rev()
                                        .map(|child| Step::Visit(child, text_transform.clone())),
                                );
                            }
                        }
                        // Inline box
                        (_, _) => {
                            if is_out_of_flow {
                                builder.push_floated_box(FloatedBox {
                                    id: node_id.as_u64(),
                                    index: 0,
                                });
                            } else {
                                text_transformer.word_break(builder);
                                builder.push_inline_box(InlineBox {
                                    id: node_id.as_u64(),
                                    // Overridden by push_inline_box method
                                    index: 0,
                                    // Width and height are set during layout
                                    width: 0.0,
                                    height: 0.0,
                                    baseline: None,
                                    vertical_align: node
                                        .style()
                                        .map(|s| vertical_align(node, s))
                                        .unwrap_or_default(),
                                });
                            }
                        }
                    };
                }
                NodeData::Text(data) => {
                    // node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                    // dbg!(&data.content);

                    let text =
                        text_transformer.transform(&data.content, &parent_text_transform, builder);
                    builder.push_text(text);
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
fn parent_box_font_size(nodes: &crate::NodeTree, node: &crate::Node) -> f32 {
    let mut at = node.parent;
    while let Some(id) = at {
        let parent = &nodes[id];
        let contents = parent.display_style().is_some_and(|display| {
            (display.outside(), display.inside()) == (DisplayOutside::None, DisplayInside::Contents)
        });
        if !contents && let Some(style) = parent.style() {
            return acss_to_parley::font_size(style);
        }
        at = parent.parent;
    }
    parley::TextStyle::<TextBrush>::default().font_size
}
