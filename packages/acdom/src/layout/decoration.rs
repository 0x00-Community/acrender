//! acrender: text decorations of boxes around a box (CSS Text Decoration 3 §2.1): the lines of a block
//! are drawn under the text of the blocks in it (`<del><p>…</p></del>`), though the properties are not
//! inherited.
//!
//! The painter finds them by a walk up from the inline root ([`Node::decorated_around`]). What it records
//! for a root is kept until the root is repainted, so a change of a block's lines repaints the roots it
//! draws them in.
use acss::properties::Groups;
use acss::properties::keywords::Float;
use acss::values::decoration::{ComputedThickness, DecorationLine};

use super::damage::RestyleDamage;
use super::display::{Display, DisplayInside, DisplayOutside};
use super::ink::{self, Outsets};
use crate::{BaseDocument, Node, NodeId};

/// Whether an element with this style draws lines under text in it (or over it, or through it).
/// `display: contents` has no box to decorate
pub(crate) fn decorates(style: &acss::ComputedStyle) -> bool {
    let groups = &style.groups;
    let some = !matches!(groups.text_decoration_line(), DecorationLine::Lines(0));
    some && !Display::from_acss(*groups.display()).is_contents()
}

impl Node {
    /// Whether the decorations of the boxes around this one are drawn in it: not in what floats, is out of
    /// the flow or is one box in a line (as in Chrome, also not in ruby annotations and the markers of lists)
    fn takes_decorations(&self) -> bool {
        if self.element_data().is_none() {
            return true;
        }
        let Some(style) = self.style() else {
            return true;
        };
        if Display::from_acss(*style.groups.display()).is_contents() {
            return true;
        }
        if self.is_in_top_layer() || self.is_out_of_flow() {
            return false;
        }
        if *style.groups.float() != Float::None || is_ruby_text(&style.groups) {
            return false;
        }
        let display = self.display_style().unwrap_or(Display::inline());
        let atomic = display.outside() == DisplayOutside::Inline
            && !matches!(
                display.inside(),
                DisplayInside::Flow | DisplayInside::Contents
            );
        !atomic
    }

    /// The box around this one whose decorations are drawn in it too, with those of the boxes around that
    /// one, if there are any that are
    pub fn decorated_around(&self) -> Option<&Node> {
        if !self.takes_decorations() {
            return None;
        }
        let around = self.tree().get(self.parent?)?;
        (around.marker() != Some(self.id)).then_some(around)
    }

    /// How far decorations of the boxes around this one, an inline root, reach past the text more than its
    /// own do (CSS px); its lines are `along` long, all of them together
    pub(crate) fn outsets_of_decorations_around(&self, along: f64) -> Option<Outsets> {
        fn above(node: &Node) -> Option<&Node> {
            node.parent.and_then(|parent| node.tree().get(parent))
        }
        let decorated = |node: &Node| node.style().is_some_and(|style| decorates(style));
        if !std::iter::successors(above(self), |&node| above(node)).any(decorated) {
            return None;
        }
        let around = std::iter::successors(self.decorated_around(), |node| node.decorated_around());
        around
            .filter_map(|node| node.style().filter(|style| decorates(style)))
            .map(|style| ink::text_outsets(style, along))
            .reduce(Outsets::max)
    }
}

fn is_ruby_text(groups: &Groups) -> bool {
    use acss::values::display::{Display, Internal};
    *groups.display() == Display::Internal(Internal::RubyText)
}

impl BaseDocument {
    /// `node`'s style was `old` and is `new`: the text in the blocks in it is painted again when the lines
    /// it draws there are others
    pub(crate) fn repaint_decorated(
        &mut self,
        node: NodeId,
        old: Option<&acss::ComputedStyle>,
        new: Option<&acss::ComputedStyle>,
    ) {
        if !lines_changed(old, new) {
            return;
        }
        let damage = RestyleDamage::REPAINT | RestyleDamage::RECALCULATE_OVERFLOW;
        let mut pending = vec![node];
        while let Some(id) = pending.pop() {
            let Some(at) = self.nodes.get_mut(id) else {
                continue;
            };
            if id != node && (at.element_data().is_none() || !at.takes_decorations()) {
                continue;
            }
            if id != node && at.flags.is_inline_root() {
                at.insert_damage(damage);
                if let Some(element) = at.element_data_mut() {
                    element.repaint();
                }
            }
            pending.extend(at.children.iter().copied());
            pending.extend(at.anonymous_blocks.iter().copied());
            pending.extend(at.before().into_iter().chain(at.after()));
        }
    }
}

/// Whether other lines are drawn for the style `new` than for `old`
fn lines_changed(old: Option<&acss::ComputedStyle>, new: Option<&acss::ComputedStyle>) -> bool {
    let (old, new) = (old.filter(|s| decorates(s)), new.filter(|s| decorates(s)));
    let (Some(old), Some(new)) = (old, new) else {
        return old.is_some() != new.is_some();
    };
    let (o, n) = (&old.groups, &new.groups);
    o.text_decoration_line() != n.text_decoration_line()
        || o.text_decoration_style() != n.text_decoration_style()
        || o.text_decoration_color() != n.text_decoration_color()
        || thickness(o) != thickness(n)
        || o.text_decoration_inset() != n.text_decoration_inset()
        || o.text_underline_offset() != n.text_underline_offset()
        || o.text_underline_position() != n.text_underline_position()
        || o._webkit_text_fill_color() != n._webkit_text_fill_color()
        || old.color() != new.color()
        || old.effective_zoom() != new.effective_zoom()
}

fn thickness(groups: &Groups) -> &ComputedThickness {
    groups.text_decoration_thickness()
}
