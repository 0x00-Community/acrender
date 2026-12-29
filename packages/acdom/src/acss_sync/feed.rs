//! acrender: what acss is fed besides the element table and the sheets (which the document hands
//! acss itself, see sheets.rs): each element's presentational hints and inline style, and the base
//! URL. Done before each restyle, handing over only what changed since the last time.

use std::collections::{HashMap, HashSet};

use super::id;
use crate::hints::Hints;
use crate::node::NodeData;
use crate::{BaseDocument, NodeId};

/// acrender: one CSSOM edit of an element's inline style (`BaseDocument::edit_inline_style`)
#[derive(Clone, Copy, Debug)]
pub enum InlineEdit<'a> {
    /// `style.setProperty(name, value, important ? "important" : "")`; an empty value removes it
    Set(&'a str, &'a str, bool),
    /// `style.cssText = text`
    Text(&'a str),
}

/// What acss has been handed, to hand over only changes
#[derive(Default)]
pub(crate) struct Feed {
    inline: HashMap<NodeId, String>,
    hints: HashMap<NodeId, Hints>,
    /// The inline styles and hints have been handed over once; after that only what changed is
    /// (`dirty_nodes`)
    synced: bool,
    /// Elements whose attributes, inline style or existence changed since the last feed
    dirty_nodes: HashSet<NodeId>,
    /// The browser's rules for links that `<body link>` and `<body alink>` ask for, and their sheet
    links: (String, Option<acss::SheetId>),
}

impl Feed {
    /// Hand acss every inline style and hint again at the next feed
    pub(crate) fn resync(&mut self) {
        self.synced = false;
        self.dirty_nodes.clear();
    }

    /// `node`'s attributes, inline style or existence changed
    pub(crate) fn changed(&mut self, node: NodeId) {
        self.dirty_nodes.insert(node);
    }
}

impl BaseDocument {
    /// Hand acss the rules for links that the attributes of the `<body>` ask for when they changed
    fn acss_feed_links(&self, feed: &mut Feed) {
        let body = self.find_body_node().and_then(|body| body.element_data());
        let rules = body.map(crate::hints::link_rules).unwrap_or_default();
        let (written, sheet) = &mut feed.links;
        if *written == rules {
            return;
        }
        let mut engine = self.acss.engine.borrow_mut();
        match *sheet {
            Some(sheet) => {
                engine.set_sheet_text(sheet, &rules);
            }
            None => {
                let origin = acss::Origin::UserAgent;
                *sheet = engine.add_sheet(&rules, origin, "", None);
            }
        }
        *written = rules;
    }

    pub(super) fn acss_feed(&self, feed: &mut Feed) {
        self.acss_feed_links(feed);
        self.acss
            .engine
            .borrow_mut()
            .set_base_url(Some(self.url().as_ref()));
        if feed.synced {
            for key in std::mem::take(&mut feed.dirty_nodes) {
                match self.nodes.get(key) {
                    Some(node) if node.is_element() => self.acss_sync_node(feed, key, node),
                    _ => {
                        feed.inline.remove(&key);
                        feed.hints.remove(&key);
                    }
                }
            }
        } else {
            feed.dirty_nodes.clear();
            for (key, node) in self.nodes.iter() {
                if node.is_element() {
                    self.acss_sync_node(feed, key, node);
                }
            }
            feed.synced = true;
        }
    }

    /// acrender: CSSOM edits of `node`'s inline style, applied in order: `InlineEdit::Set` is
    /// `style.setProperty` (an empty value removes the property), `InlineEdit::Text` is
    /// `style.cssText = text`. acss edits the element's own declaration block, so a value whose
    /// serialization does not parse back the same (the `hsl()` origin of a relative color, written
    /// as legacy `rgb()`) keeps what was set. Returns the serialized block for the caller to write
    /// to the `style` attribute (the feed takes that text as handed over already, so it is not
    /// parsed again), or `None` when nothing changed or the node is not an element acss knows
    pub fn edit_inline_style(&mut self, node: NodeId, edits: &[InlineEdit<'_>]) -> Option<String> {
        self.acss_standalone_changed(None);
        let written = self
            .nodes
            .get(node)?
            .element_data()?
            .attr(markup5ever::local_name!("style"))
            .map(|w| w.trim().to_owned())
            .unwrap_or_default();
        let feed = &mut self.acss.feed;
        let engine = self.acss.engine.get_mut();
        if feed.inline.get(&node) != Some(&written) {
            engine
                .set_inline_style(
                    id(node),
                    if written.is_empty() {
                        None
                    } else {
                        Some(&written)
                    },
                )
                .ok()?;
            feed.inline.insert(node, written.clone());
        }
        let mut changed = false;
        for edit in edits {
            changed |= match *edit {
                InlineEdit::Set(name, "", _) => {
                    let count = |engine: &acss::Engine| {
                        engine.inline_style(id(node)).map_or(0, |block| block.len())
                    };
                    let before = count(engine);
                    engine.remove_inline_property(id(node), name).ok()?;
                    count(engine) != before
                }
                InlineEdit::Set(name, value, important) => {
                    let priority = if important { "important" } else { "" };
                    engine
                        .set_inline_property(id(node), name, value, priority)
                        .ok()?
                }
                InlineEdit::Text(text) => {
                    let text = text.trim();
                    engine
                        .set_inline_style(id(node), if text.is_empty() { None } else { Some(text) })
                        .ok()?;
                    true
                }
            };
        }
        if !changed {
            return None;
        }
        let serialized = engine
            .inline_style(id(node))
            .map(acss::properties::DeclarationBlock::css_text)
            .unwrap_or_default();
        feed.inline.insert(node, serialized.clone());
        Some(serialized)
    }

    /// acrender: hand acss `node`'s presentational hints and inline style when they changed
    fn acss_sync_node(&self, feed: &mut Feed, key: NodeId, node: &crate::node::Node) {
        let NodeData::Element(data) = &node.data else {
            return;
        };
        let hints = crate::hints::presentational_hints(
            data,
            self.acss_cell_table(key),
            self.dimension_source(data),
        );
        let hints = match self.transition_hints(key) {
            Some(text) => Hints::Html(text.to_owned()),
            None => self.with_hints_of_the_frame(key, hints),
        };
        if (!hints.is_empty() || feed.hints.contains_key(&key))
            && feed.hints.get(&key) != Some(&hints)
        {
            let mut engine = self.acss.engine.borrow_mut();
            let _ = match &hints {
                Hints::Html(text) => {
                    engine.set_hints(id(key), (!text.is_empty()).then_some(text.as_str()))
                }
                Hints::Svg(attributes) => {
                    let attributes: Vec<(&str, &str)> = attributes
                        .iter()
                        .map(|(name, value)| (*name, value.as_str()))
                        .collect();
                    engine.set_presentation_attributes(id(key), &attributes)
                }
            };
        }
        if hints.is_empty() {
            feed.hints.remove(&key);
        } else {
            feed.hints.insert(key, hints);
        }
        let text = data
            .attr(markup5ever::local_name!("style"))
            .map(|written| written.trim().to_owned())
            .unwrap_or_default();
        if feed.inline.get(&key) != Some(&text) {
            let _ = self
                .acss
                .engine
                .borrow_mut()
                .set_inline_style(id(key), if text.is_empty() { None } else { Some(&text) });
        }
        feed.inline.insert(key, text);
    }
}
