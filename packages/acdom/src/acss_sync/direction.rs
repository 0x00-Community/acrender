//! acrender: the text direction acss asks for when it matches `:dir()` on a `dir=auto` element or a
//! `<bdi>` (`acss::Host::auto_direction`), and the notice blitz gives when that text changes.
//!
//! HTML's auto directionality (<https://html.spec.whatwg.org/multipage/dom.html#auto-directionality>):
//! the first character of bidi class L, R or AL in the element's text, leaving out descendants that
//! have a `dir` attribute and `<bdi>`, `<script>`, `<style>` and `<textarea>`; an `<input>` looks at
//! its value, a `<textarea>` at its text.

use acss::properties::keywords::Direction;
use icu_properties::CodePointMapData;
use icu_properties::props::BidiClass;
use markup5ever::{local_name, ns};

use super::id;
use crate::node::ElementData;
use crate::{BaseDocument, NodeId};

fn strong_direction(text: &str) -> Option<Direction> {
    let classes = CodePointMapData::<BidiClass>::new();
    text.chars().find_map(|c| match classes.get(c) {
        BidiClass::LeftToRight => Some(Direction::Ltr),
        BidiClass::RightToLeft | BidiClass::ArabicLetter => Some(Direction::Rtl),
        _ => None,
    })
}

fn is_html(data: &ElementData, local: markup5ever::LocalName) -> bool {
    data.name.ns == ns!(html) && data.name.local == local
}

/// Whether `data` is `dir=auto`, or a `<bdi>` without a valid `dir`: its direction comes from its text
fn is_auto(data: &ElementData) -> bool {
    match data.attr(local_name!("dir")) {
        Some(dir) if dir.eq_ignore_ascii_case("auto") => true,
        Some(dir) if dir.eq_ignore_ascii_case("ltr") || dir.eq_ignore_ascii_case("rtl") => false,
        _ => is_html(data, local_name!("bdi")),
    }
}

/// Whether the direction of `data` is its own business, not its ancestors' text
fn keeps_its_direction(data: &ElementData) -> bool {
    data.attr(local_name!("dir")).is_some() || is_html(data, local_name!("bdi"))
}

impl BaseDocument {
    /// The auto directionality of element `node`; `None` when its text has no strong character
    pub(crate) fn acss_auto_direction(&self, node: NodeId) -> Option<Direction> {
        let data = self.nodes.get(node)?.element_data()?;
        if is_html(data, local_name!("input")) {
            return strong_direction(data.attr(local_name!("value"))?);
        }
        self.first_strong_direction(node)
    }

    fn first_strong_direction(&self, node: NodeId) -> Option<Direction> {
        let node = self.nodes.get(node)?;
        let given = node.assigned_nodes().unwrap_or(node.dom_children());
        given.iter().find_map(|&child| {
            let child_node = self.nodes.get(child)?;
            if let Some(text) = child_node.text_data() {
                return strong_direction(&text.content);
            }
            let data = child_node.element_data()?;
            let unread = [
                local_name!("script"),
                local_name!("style"),
                local_name!("textarea"),
            ];
            if keeps_its_direction(data) || unread.into_iter().any(|l| is_html(data, l)) {
                return None;
            }
            crate::with_stack(|| self.first_strong_direction(child))
        })
    }

    /// The text under `node` changed: tell acss about each `dir=auto` element (or `<bdi>`) from
    /// `node` up whose auto directionality reads that text, up to the first element whose
    /// direction is its own
    pub(super) fn acss_direction_changed_from(&mut self, node: NodeId) {
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            let Some(data) = self.nodes.get(current).and_then(|n| n.element_data()) else {
                return;
            };
            let (auto, own) = (is_auto(data), keeps_its_direction(data));
            if auto {
                let result = self.acss.engine.get_mut().direction_changed(id(current));
                self.acss_result(result, "direction", current);
            }
            if own {
                return;
            }
            cursor = self.nodes[current].dom_parent();
        }
    }
}
