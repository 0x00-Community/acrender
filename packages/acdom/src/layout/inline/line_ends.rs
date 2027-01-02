//! acrender: the collapsible white space a line begins or ends with, where the edges of inline
//! elements are between it and the end of the line (`<a style="padding: 4px"> text </a>`).
//!
//! It is taken out of the line (css-text-3 §4.1.1, §4.1.2), to which those edges are no content.
//! Parley does so at the start and the end of the text and next to a forced break, but the edges
//! are inline boxes to it (see [`InlineEdge`](crate::node::InlineEdge)), which it keeps white space
//! next to. So that white space is left out of the text.
use super::bidi::Bidi;
use super::build::Step;
use crate::layout::construct::has_inside_marker;
use crate::layout::display::{Display, DisplayInside, DisplayOutside};
use crate::layout::replaced::is_inline_box_element;
use crate::node::InlineEdge;
use crate::{Node, NodeData, NodeId, NodeTree, acss_to_parley};
use acss::properties::keywords::Float;
use parley::WhiteSpaceCollapse;
use std::borrow::Cow;

/// White space of no width, where a line may end
const ZERO_WIDTH_SPACE: char = '\u{200B}';

/// Where a line that is built has come to
pub(super) struct LineEnds {
    /// Nothing is on the line but edges
    at_start: bool,
    /// What is last on it but for edges is a collapsible space, which more of them go into
    after_space: bool,
    /// Whether something else follows on the line, once that is known
    goes_on: Option<bool>,
    /// What is last on it but for edges is a zero width space or a `<wbr>`
    after_zero_width: bool,
}

/// What an element or a text does to the line it is on
enum Content {
    /// Nothing: it has none, or is not in the line
    None,
    /// It is something on the line
    Some,
    /// It ends the line
    Break,
    /// What is in it does
    Inside,
}

fn collapse_of(nodes: &NodeTree, text: &Node) -> WhiteSpaceCollapse {
    let style = text.parent.and_then(|parent| nodes.get(parent)?.style());
    style.map_or(WhiteSpaceCollapse::Collapse, |style| {
        acss_to_parley::white_space_collapse(style)
    })
}

fn is_collapsible(collapse: WhiteSpaceCollapse) -> fn(char) -> bool {
    match collapse {
        WhiteSpaceCollapse::Collapse => |c| c.is_ascii_whitespace(),
        WhiteSpaceCollapse::PreserveBreaks => |c| matches!(c, ' ' | '\t'),
        WhiteSpaceCollapse::Preserve | WhiteSpaceCollapse::BreakSpaces => |_| false,
    }
}

/// Whether `node` is not there at the start of a line, not even as a box out of flow
pub(super) fn is_nothing(nodes: &NodeTree, node: NodeId) -> bool {
    nodes.get(node).is_none_or(|node| {
        matches!(Content::of(nodes, node), Content::None)
            && !node.is_out_of_flow()
            && (node.style()).is_none_or(|style| *style.groups.float() == Float::None)
    })
}

fn is_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

impl Content {
    fn of(nodes: &NodeTree, node: &Node) -> Self {
        let element = match &node.data {
            NodeData::Text(data) => {
                let text = nodes
                    .text_in_lines(node.id, data)
                    .trim_start_matches(is_collapsible(collapse_of(nodes, node)));
                return match text.chars().next() {
                    None => Content::None,
                    Some(c) if is_break(c) => Content::Break,
                    Some(_) => Content::Some,
                };
            }
            NodeData::Element(element) | NodeData::AnonymousBlock(element) => element,
            _ => return Content::None,
        };
        let hidden = *element.name.local == *"input"
            && element.attr(crate::local_name!("type")) == Some("hidden");
        if hidden || node.is_in_top_layer() {
            return Content::None;
        }
        let display = node.display_style().unwrap_or(Display::inline());
        match (display.outside(), display.inside()) {
            (DisplayOutside::None, DisplayInside::None) => Content::None,
            (DisplayOutside::None, DisplayInside::Contents) => Content::Inside,
            (DisplayOutside::Inline, DisplayInside::Flow) if !is_inline_box_element(element) => {
                match *element.name.local == *"br" {
                    true => Content::Break,
                    false => Content::Inside,
                }
            }
            _ if node.is_out_of_flow()
                || (node.style()).is_some_and(|style| *style.groups.float() != Float::None) =>
            {
                Content::None
            }
            _ => Content::Some,
        }
    }
}

impl LineEnds {
    /// At the end of `text`
    pub(super) fn new(text: &str) -> Self {
        let text = Bidi::trim_end(text);
        Self {
            at_start: text.is_empty() || text.ends_with(is_break),
            after_space: false,
            goes_on: None,
            after_zero_width: text.ends_with(ZERO_WIDTH_SPACE),
        }
    }

    /// A `<wbr>` was met
    pub(super) fn added_break_opportunity(&mut self) {
        self.after_zero_width = !self.after_space;
    }

    /// `text`, that of `node`, without the line breaks next to a zero width space, with the white
    /// space around them (css-text-3 §4.1.3): others become a space
    pub(super) fn without_breaks<'t>(
        &mut self,
        nodes: &NodeTree,
        node: &Node,
        text: &'t str,
    ) -> Cow<'t, str> {
        let after = std::mem::take(&mut self.after_zero_width);
        self.after_zero_width = match text.is_empty() {
            true => after,
            false => text.ends_with(ZERO_WIDTH_SPACE),
        };
        if !(after || text.contains(ZERO_WIDTH_SPACE))
            || !text.contains('\n')
            || collapse_of(nodes, node) != WhiteSpaceCollapse::Collapse
        {
            return Cow::Borrowed(text);
        }
        let collapsible = is_collapsible(WhiteSpaceCollapse::Collapse);
        let mut kept = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find(collapsible) {
            let (before, white) = rest.split_at(start);
            kept.push_str(before);
            rest = white.trim_start_matches(collapsible);
            let white = &white[..white.len() - rest.len()];
            let is_after = match kept.is_empty() {
                true => after,
                false => kept.ends_with(ZERO_WIDTH_SPACE),
            };
            let is_removed =
                white.contains('\n') && (is_after || rest.starts_with(ZERO_WIDTH_SPACE));
            if !is_removed {
                kept.push_str(white);
            } else if rest.is_empty() {
                self.after_zero_width = true;
            }
        }
        kept.push_str(rest);
        Cow::Owned(kept)
    }

    /// Whether a text is on the line that something would be added to now
    pub(super) fn is_at_start(&self) -> bool {
        self.at_start
    }

    pub(super) fn is_after_space(&self) -> bool {
        self.after_space
    }

    /// A box or a line break was added, and `text` is the text now
    pub(super) fn added(&mut self, text: &str) {
        *self = Self::new(text);
    }

    /// What [`Self::trim`] gave was added, and `text` is the text now
    pub(super) fn added_text(&mut self, text: &str) {
        self.at_start = Bidi::trim_end(text).ends_with(is_break);
        self.goes_on = None;
    }

    /// What of `text`, that of `node`, is on the line. `pending`: what comes after it, last first
    pub(super) fn trim<'t>(
        &mut self,
        (nodes, root): (&NodeTree, NodeId),
        node: &Node,
        text: &'t str,
        pending: &[Step],
    ) -> &'t str {
        let collapsible = is_collapsible(collapse_of(nodes, node));
        let text = match self.at_start || self.after_space {
            true => text.trim_start_matches(collapsible),
            false => text,
        };
        if text.is_empty() {
            return text;
        }
        self.after_space = text.ends_with(collapsible);
        if !self.after_space {
            return text;
        }
        let goes_on = *(self.goes_on).get_or_insert_with(|| goes_on((nodes, root), pending));
        match goes_on {
            true => text,
            false => text.trim_end_matches(collapsible),
        }
    }
}

/// Whether what is `pending` puts anything on the line, if only its end
pub(super) fn has_more((nodes, root): (&NodeTree, NodeId), pending: &[Step]) -> bool {
    let visits = pending.iter().rev().map_while(|step| match step {
        Step::Break(_) | Step::Rest(..) => None,
        Step::Visit(node, _) | Step::Hoisted(node) => Some(Some(*node)),
        Step::Close(..) | Step::CloseAt(..) | Step::Ruby(..) => Some(None),
    });
    pending
        .iter()
        .any(|step| matches!(step, Step::Break(_) | Step::Rest(..)))
        || has_content((nodes, root), visits.flatten())
}

/// Whether there is something to come before the line ends
fn goes_on((nodes, root): (&NodeTree, NodeId), pending: &[Step]) -> bool {
    // (what comes after a part of a text is the rest of it)
    if let Some(Step::Rest(node, _, from)) = pending.last()
        && let Some(node) = nodes.get(*node)
        && let Some(data) = node.text_data()
    {
        let rest = nodes.text_in_lines(node.id, data).get(*from..);
        let rest = rest.unwrap_or_default();
        let rest = rest.trim_start_matches(is_collapsible(collapse_of(nodes, node)));
        if let Some(first) = rest.chars().next() {
            return !is_break(first);
        }
    }
    let before_break = (pending.iter().rev()).take_while(|step| !matches!(step, Step::Break(_)));
    let visits = before_break.filter_map(|step| match step {
        Step::Visit(node, _) | Step::Hoisted(node) => Some(*node),
        Step::Rest(..) | Step::Close(..) | Step::CloseAt(..) | Step::Break(_) | Step::Ruby(..) => {
            None
        }
    });
    first_content((nodes, root), visits).unwrap_or(false)
}

/// Whether there is anything on a line of `root` in `visits`, nodes in the tree order
pub(super) fn has_content(
    (nodes, root): (&NodeTree, NodeId),
    visits: impl Iterator<Item = NodeId>,
) -> bool {
    first_content((nodes, root), visits).is_some()
}

/// Whether the part in `root` of the inline element `node` can make a line: there is something in it,
/// or padding, a border or a margin beside it (those above and below it make none, CSS2 §9.4.2).
/// White space counts, whether or not it is on the line in the end
pub(super) fn makes_line((nodes, root): (&NodeTree, NodeId), node: &Node) -> bool {
    let mut inside = vec![node.id];
    while let Some(node) = inside.pop().and_then(|node| nodes.get(node)) {
        if let NodeData::Text(text) = &node.data {
            match nodes.text_in_lines(node.id, text).is_empty() {
                true => continue,
                false => return true,
            }
        }
        match Content::of(nodes, node) {
            Content::None => {}
            Content::Some | Content::Break => return true,
            Content::Inside => {
                let (starts, ends) = nodes.inline_ends(root, node.id);
                let (before, after) = (node.style())
                    .filter(|_| !node.display_constructed_as().is_contents())
                    .map_or((false, false), |style| InlineEdge::sides(style));
                let marker = starts && has_inside_marker(node);
                if marker || before && starts || after && ends {
                    return true;
                }
                inside.extend(nodes.inline_content(root, node));
            }
        }
    }
    false
}

/// Whether a `<wbr>` is in the lines of `root`, which makes a line by itself as in Chrome
pub(super) fn has_break_opportunity(nodes: &NodeTree, root: NodeId) -> bool {
    let mut inside = vec![root];
    while let Some(node) = inside.pop().and_then(|node| nodes.get(node)) {
        let is_root = node.id == root;
        let name = node.element_data().map(|element| &*element.name.local);
        if !is_root && name == Some("wbr") && node.is_line_break() {
            let shown = (node.display_style()).is_some_and(Display::is_inline_flow);
            if shown {
                return true;
            }
        } else if is_root || matches!(Content::of(nodes, node), Content::Inside) {
            inside.extend(nodes.inline_content(root, node));
        }
    }
    false
}

/// Whether the first that `visits` have on a line is content or, `false`, a forced break
fn first_content(
    (nodes, root): (&NodeTree, NodeId),
    visits: impl Iterator<Item = NodeId>,
) -> Option<bool> {
    let mut inside: Vec<NodeId> = Vec::new();
    for node in visits {
        inside.push(node);
        while let Some(node) = inside.pop().and_then(|node| nodes.get(node)) {
            match Content::of(nodes, node) {
                Content::None => {}
                Content::Some => return Some(true),
                Content::Break => return Some(false),
                Content::Inside => {
                    inside.extend(nodes.inline_content(root, node).into_iter().rev());
                }
            }
        }
    }
    None
}
