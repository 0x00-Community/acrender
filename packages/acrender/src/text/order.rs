//! acrender: what is on a line from left to right, with where the pieces of the elements that have
//! edges start and end.
//!
//! In a text from left to right those are the edges themselves, and an element whose end edge is not
//! on the line goes on to the next. Where some of the text goes from right to left they are not: the
//! start edge of an element may be on the right of it, and what is next to an element at the end of
//! the line need not come after it. What an element takes is each run of items that are in it then,
//! which may be more than one, with the sides whose edges are there.
use super::{LinePart, TextBrush};
use acdom::acss::values::display::{Display, Inside, Outside};
use acdom::node::{InlineEdge, TextLayout};
use acdom::{BaseDocument, NodeId};
use parley::{Line, PositionedLayoutItem};
use std::collections::HashMap;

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
        PositionedLayoutItem::InlineBox(ibox)
            if InlineEdge::marker_of(ibox.id).is_none()
                && InlineEdge::hyphen_of(ibox.id).is_none() =>
        {
            InlineEdge::of(ibox.id)
        }
        _ => None,
    }
}

/// Where an item starts and ends across, its top, and the edge it is
#[derive(Clone, Copy)]
struct Place {
    x0: f64,
    x1: f64,
    top: f64,
    edge: Option<InlineEdge>,
}

impl Place {
    fn of(item: &PositionedLayoutItem<'_, TextBrush>) -> Self {
        let (x0, width, top) = match item {
            PositionedLayoutItem::GlyphRun(run) => (run.offset(), run.advance(), 0.0),
            PositionedLayoutItem::InlineBox(ibox) => (ibox.x, ibox.width, ibox.y),
        };
        Self {
            x0: x0.into(),
            x1: f64::from(x0) + f64::from(width),
            top: top.into(),
            edge: edge_of(item),
        }
    }

    /// The start or the end of a piece of `node` here, which is its edge if `own`
    fn side<'a>(&self, node: NodeId, starts: bool, own: bool) -> Step<'a> {
        let (outer, inner) = match starts {
            true => (self.x0, self.x1),
            false => (self.x1, self.x0),
        };
        Step::Side {
            node,
            starts,
            outer: own.then_some(outer),
            inner: if own { inner } else { outer },
            edge: own.then_some(self.top),
        }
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
                .then(|| Place::of(&item).side(edge.node, !edge.end, true)),
            None => Some(Step::Item(item)),
        };
        return line.items().filter_map(step).collect();
    };

    // (white space hanging at the end of the line is beside the end edge of its element)
    let shown = |item: &PositionedLayoutItem<'_, TextBrush>| match item {
        PositionedLayoutItem::GlyphRun(run) => {
            let place = (run.offset(), run.advance());
            super::covered(doc, run.style().brush.id, place, strip).is_some()
        }
        // (a soft hyphen in a line is not seen)
        PositionedLayoutItem::InlineBox(ibox) => {
            ibox.width > 0.0 || InlineEdge::hyphen_of(ibox.id).is_none()
        }
    };
    let innermost = |item: &PositionedLayoutItem<'_, TextBrush>| match item {
        PositionedLayoutItem::GlyphRun(run) => Some(run.style().brush.id),
        PositionedLayoutItem::InlineBox(ibox) => match InlineEdge::of(ibox.id) {
            Some(edge) => Some(edge.node),
            None => super::line_parent(doc, NodeId::from_u64(ibox.id)),
        },
    };
    // whether what is in the element `node` is in its root's lines, and whether it has edges to draw
    let around = |node: &acdom::Node| {
        let style = node.style()?;
        let boxed = match style.groups.display() {
            Display::Pair {
                outside: Outside::Inline,
                inside: Inside::Flow,
                ..
            } => true,
            Display::Contents => false,
            _ => return None,
        };
        Some(boxed && part.draws(node.id) && InlineEdge::needed(style))
    };
    let is_side = |place: &Place, node: NodeId, right: bool| {
        let edge = place.edge.filter(|edge| edge.node == node);
        edge.is_some_and(|edge| text.is_right_side(edge) == right)
    };

    let mut steps = Vec::new();
    // the elements around the last item, from the outermost, each with whether it has edges, and
    // where each is among them
    let mut open: Vec<(NodeId, bool)> = Vec::new();
    let mut place_of: HashMap<NodeId, usize> = HashMap::new();
    let mut last: Option<Place> = None;
    let mut entered = Vec::new();
    for item in line.items().filter(shown) {
        let mut at = innermost(&item).filter(|&id| id != root);
        let mut kept = 0;
        while let Some(node) = at.and_then(|id| doc.get_node(id)) {
            if let Some(place) = place_of.get(&node.id) {
                kept = place + 1;
                break;
            }
            let Some(edges) = around(node) else {
                break;
            };
            entered.push((node.id, edges));
            at = node.parent.filter(|&id| id != root);
        }
        for (node, edges) in open.drain(kept..).rev() {
            place_of.remove(&node);
            if let Some(last) = last.filter(|_| edges) {
                steps.push(last.side(node, false, is_side(&last, node, true)));
            }
        }
        let place = Place::of(&item);
        for (node, edges) in entered.drain(..).rev() {
            place_of.insert(node, open.len());
            open.push((node, edges));
            if edges {
                steps.push(place.side(node, true, is_side(&place, node, false)));
            }
        }
        if place.edge.is_none() {
            steps.push(Step::Item(item));
        }
        last = Some(place);
    }
    for (node, edges) in open.into_iter().rev() {
        if let Some(last) = last.filter(|_| edges) {
            steps.push(last.side(node, false, is_side(&last, node, true)));
        }
    }
    steps
}
