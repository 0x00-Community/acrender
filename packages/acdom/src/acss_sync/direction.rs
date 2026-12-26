//! acrender: the text direction acss asks for when it matches `:dir()` on a `dir=auto` element or a
//! `<bdi>` (`acss::Host::auto_direction`), and the notice blitz gives when that text changes.
//!
//! HTML's auto directionality (<https://html.spec.whatwg.org/multipage/dom.html#auto-directionality>):
//! the first character of bidi class L, R or AL in the element's text, leaving out descendants that
//! have a direction of their own (a valid `dir` attribute, `<bdi>`), `<script>`, `<style>` and
//! `<textarea>`. A field looks at its value, a `<slot>` at what it was given, and a `<slot>` found in
//! the text stands for the direction of its host.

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

/// The direction that the `dir` attribute of `data` names
fn named_direction(data: &ElementData) -> Option<Direction> {
    let dir = data.attr(local_name!("dir"))?;
    if dir.eq_ignore_ascii_case("ltr") {
        return Some(Direction::Ltr);
    }
    (dir.eq_ignore_ascii_case("rtl")).then_some(Direction::Rtl)
}

/// Whether the direction of `data` is its own business, not its ancestors' text
fn keeps_its_direction(data: &ElementData) -> bool {
    is_auto(data) || named_direction(data).is_some()
}

/// Whether the auto directionality of `data` is that of its value
fn is_field(data: &ElementData) -> bool {
    if is_html(data, local_name!("textarea")) {
        return true;
    }
    let without = [
        "date",
        "month",
        "week",
        "time",
        "datetime-local",
        "number",
        "range",
        "color",
        "checkbox",
        "radio",
        "file",
        "image",
    ];
    is_html(data, local_name!("input"))
        && data.attr(local_name!("type")).is_none_or(|kind| {
            let mut without = without.iter();
            !without.any(|name| kind.eq_ignore_ascii_case(name))
        })
}

impl BaseDocument {
    /// The auto directionality of element `node`; `None` when its text has no strong character
    pub(crate) fn acss_auto_direction(&self, node: NodeId) -> Option<Direction> {
        let data = self.nodes.get(node)?.element_data()?;
        if is_field(data) && data.value_direction.is_some() {
            return data.value_direction.flatten();
        }
        if is_html(data, local_name!("input")) {
            let value = data.attr(local_name!("value")).filter(|_| is_field(data));
            return strong_direction(value?);
        }
        self.first_strong_direction(node)
    }

    /// The value of the field `node` is `value` now, whatever its `value` attribute or its text says
    pub fn set_field_direction(&mut self, node: NodeId, value: &str) {
        let Some(data) = self.nodes.get_mut(node).and_then(|n| n.element_data_mut()) else {
            return;
        };
        let direction = Some(strong_direction(value));
        if data.value_direction != direction {
            data.value_direction = direction;
            self.acss_direction_changed_of(node);
        }
    }

    /// The direction of element `node`: its own, or that of the first above it with one
    fn direction_above(&self, node: NodeId) -> Direction {
        let mut at = Some(node);
        while let Some(current) = at.and_then(|at| self.nodes.get(at)) {
            if let Some(data) = current.element_data() {
                if let Some(named) = named_direction(data) {
                    return named;
                }
                if is_auto(data) {
                    let auto = crate::with_stack(|| self.acss_auto_direction(current.id));
                    return auto.unwrap_or(Direction::Ltr);
                }
            }
            at = current.parent_or_host();
        }
        Direction::Ltr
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
            if is_html(data, local_name!("slot"))
                && !keeps_its_direction(data)
                && let Some(host) = self.nodes[self.tree_root(child)].shadow_host()
            {
                return Some(self.direction_above(host));
            }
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

    /// What the direction of `node` comes from may have changed: tell acss, if that is its text
    pub(super) fn acss_direction_changed_of(&mut self, node: NodeId) {
        let data = self.nodes.get(node).and_then(|n| n.element_data());
        if data.is_some_and(is_auto) {
            let result = self.acss.engine.get_mut().direction_changed(id(node));
            self.acss_result(result, "direction", node);
        }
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
            let own = keeps_its_direction(data);
            self.acss_direction_changed_of(current);
            // the slot it is in reads it too
            let (dom, flat) = (self.nodes[current].dom_parent(), self.nodes[current].parent);
            if let Some(slot) = flat.filter(|_| flat != dom) {
                self.acss_direction_changed_of(slot);
            }
            if own {
                return;
            }
            cursor = dom;
        }
    }
}
