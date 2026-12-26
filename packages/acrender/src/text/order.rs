//! acrender: what is on a line from left to right, with where the pieces of the elements that have
//! edges start and end.
//!
//! In a text from left to right those are the edges themselves, and an element whose end edge is not
//! on the line goes on to the next. Where some of the text goes from right to left they are not: the
//! start edge of an element may be on the right of it, and what is next to an element at the end of
//! the line need not come after it. Its piece is from the first item on the line that is in it to the
//! last then, with the sides whose edges are there.
use super::{LinePart, TextBrush};
use acdom::acss::values::display::{Display, Inside, Outside};
use acdom::node::{InlineEdge, TextLayout};
use acdom::{BaseDocument, NodeId};
use parley::{Line, PositionedLayoutItem};
use std::collections::HashSet;

pub(super) enum Step<'a> {
    /// The piece of an element starts, or ends
    Side {
        node: NodeId,
        starts: bool,
        /// The outer x of the side of its box, if that is here rather than on another line
        outer: Option<f64>,
        /// The x of what is next to that in the element
        inner: f64,
        /// The y of its edge, which is on its baseline
        edge: Option<f64>,
    },
    /// Text, or a box that is no edge
    Item(PositionedLayoutItem<'a, TextBrush>),
}

/// The edge that `item` is
fn edge_of(item: &PositionedLayoutItem<'_, TextBrush>) -> Option<InlineEdge> {
    match item {
        PositionedLayoutItem::InlineBox(ibox) if InlineEdge::marker_of(ibox.id).is_none() => {
            InlineEdge::of(ibox.id)
        }
        _ => None,
    }
}

/// Where `item` starts and ends across, and its top
fn extent(item: &PositionedLayoutItem<'_, TextBrush>) -> (f64, f64, f64) {
    match item {
        PositionedLayoutItem::GlyphRun(run) => {
            let x = run.offset() as f64;
            (x, x + run.advance() as f64, 0.0)
        }
        PositionedLayoutItem::InlineBox(ibox) => {
            let x = ibox.x as f64;
            (x, x + ibox.width as f64, ibox.y as f64)
        }
    }
}

/// The start or the end of the piece of `node` at `item`, which is its edge there if `own`
fn side<'a>(
    item: &PositionedLayoutItem<'_, TextBrush>,
    node: NodeId,
    starts: bool,
    own: bool,
) -> Step<'a> {
    let (x0, x1, top) = extent(item);
    let (outer, inner) = match starts {
        true => (x0, x1),
        false => (x1, x0),
    };
    Step::Side {
        node,
        starts,
        outer: own.then_some(outer),
        inner: if own { inner } else { outer },
        edge: own.then_some(top),
    }
}

/// What is on `line`, one after the other; `text` if it is that of an inline root whose items are not
/// in the order of the text (`TextLayout::is_reordered`), `strip` the white space hanging at the end
/// of the line
pub(super) fn steps<'a>(
    line: &Line<'a, TextBrush>,
    (doc, root): (&BaseDocument, NodeId),
    (text, strip): (Option<&TextLayout>, Option<(f32, f32)>),
    part: LinePart<'_>,
) -> Vec<Step<'a>> {
    let Some(text) = text else {
        let step = |item| match edge_of(&item) {
            Some(edge) => part
                .draws(edge.node)
                .then(|| side(&item, edge.node, !edge.end, true)),
            None => Some(Step::Item(item)),
        };
        return line.items().filter_map(step).collect();
    };

    // (white space hanging at the end of the line is beside the end edge of its element)
    let shown = |item: &PositionedLayoutItem<'_, TextBrush>| match item {
        PositionedLayoutItem::GlyphRun(run) => super::covered(doc, run, strip).is_some(),
        PositionedLayoutItem::InlineBox(_) => true,
    };
    let items: Vec<_> = line.items().filter(shown).collect();
    let innermost = |item: &PositionedLayoutItem<'_, TextBrush>| match item {
        PositionedLayoutItem::GlyphRun(run) => Some(run.style().brush.id),
        PositionedLayoutItem::InlineBox(ibox) => match InlineEdge::of(ibox.id) {
            Some(edge) => Some(edge.node),
            None => super::line_parent(doc, NodeId::from_u64(ibox.id)),
        },
    };
    // the elements around an item that were not met yet, from the innermost: each is looked at once
    let around = |item, met: &mut HashSet<NodeId>| {
        let mut found = Vec::new();
        let mut at = innermost(item);
        while let Some(id) = at.filter(|&id| id != root && met.insert(id)) {
            let Some(node) = doc.get_node(id) else {
                break;
            };
            let inline = node.style().filter(|style| {
                matches!(
                    style.groups.display(),
                    Display::Pair {
                        outside: Outside::Inline,
                        inside: Inside::Flow,
                        ..
                    } | Display::Contents
                )
            });
            let Some(style) = inline else {
                break;
            };
            let boxed = !matches!(style.groups.display(), Display::Contents);
            if boxed && part.draws(id) && InlineEdge::needed(style) {
                found.push(id);
            }
            at = node.parent;
        }
        found
    };
    let is_side = |item: &PositionedLayoutItem<'_, TextBrush>, node: NodeId, right: bool| {
        edge_of(item).is_some_and(|edge| edge.node == node && text.is_right_side(edge) == right)
    };
    let mut met = HashSet::new();
    let starting: Vec<Vec<NodeId>> = items.iter().map(|item| around(item, &mut met)).collect();
    met.clear();
    let mut ending: Vec<Vec<NodeId>> = (items.iter().rev())
        .map(|item| around(item, &mut met))
        .collect();
    ending.reverse();
    let mut steps = Vec::with_capacity(items.len());
    for ((item, starting), ending) in items.into_iter().zip(starting).zip(ending) {
        let side_of = |node, starts: bool| {
            let own = is_side(&item, node, !starts);
            side(&item, node, starts, own)
        };
        steps.extend((starting.into_iter().rev()).map(|node| side_of(node, true)));
        let ends: Vec<Step<'a>> = (ending.into_iter())
            .map(|node| side_of(node, false))
            .collect();
        if edge_of(&item).is_none() {
            steps.push(Step::Item(item));
        }
        steps.extend(ends);
    }
    steps
}
