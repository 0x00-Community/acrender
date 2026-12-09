//! acrender: the constructed style sheets the document and its shadow roots adopt
//! (`adoptedStyleSheets`, https://drafts.csswg.org/cssom/#dom-documentorshadowroot-adoptedstylesheets).
//!
//! The page keeps each constructed `CSSStyleSheet` (its rules, media list, disabled flag, base URL)
//! and gives it to the document under a key ([`BaseDocument::set_constructed_sheet`]). Each tree
//! (the document, or a shadow root, named by its host) lists the keys it adopts in order
//! ([`BaseDocument::set_adopted_sheets`]); every entry of a list is an acss author sheet of that
//! tree, so a sheet adopted by two trees (or twice by one) is in acss once per entry. Adopted sheets
//! cascade after the tree's own `<style>` / `<link>` sheets: they are kept after every node sheet in
//! acss's order (`set_node_sheet` inserts before the first of them), each tree's in its list's order.

use std::collections::HashMap;

use crate::traits::node_id::NodeId;

use crate::BaseDocument;

/// What the page gave for one constructed sheet
pub(crate) struct ConstructedSheet {
    text: String,
    media: String,
    disabled: bool,
    base_url: Option<String>,
}

/// The constructed sheets the page gave and the acss sheets the trees adopt them as
#[derive(Default)]
pub(crate) struct AdoptedSheets {
    sheets: HashMap<u32, ConstructedSheet>,
    /// Each tree's adopted sheets in cascade order (key, acss sheet); `None` is the document
    trees: HashMap<Option<NodeId>, Vec<(u32, acss::SheetId)>>,
    /// Every adopted acss sheet, in acss's order
    order: Vec<acss::SheetId>,
}

impl AdoptedSheets {
    /// The first adopted sheet in acss's order: node sheets go before it
    pub(crate) fn first(&self) -> Option<acss::SheetId> {
        self.order.first().copied()
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = acss::SheetId> + '_ {
        self.order.iter().copied()
    }
}

impl BaseDocument {
    /// Give the constructed sheet `key` its rules `text`, `media` list, disabled flag and base URL,
    /// first or again: every tree adopting it restyles by what changed
    pub fn set_constructed_sheet(
        &mut self,
        key: u32,
        text: &str,
        media: &str,
        disabled: bool,
        base_url: Option<&str>,
    ) {
        let new = ConstructedSheet {
            text: text.to_owned(),
            media: media.to_owned(),
            disabled,
            base_url: base_url.map(str::to_owned),
        };
        let old = self.adopted.sheets.insert(key, new);
        let copies = self.adopted_copies(key);
        if copies.is_empty() {
            return;
        }
        let engine = self.acss.engine.get_mut();
        for &id in &copies {
            if old
                .as_ref()
                .is_none_or(|old| old.base_url.as_deref() != base_url)
            {
                engine.set_sheet_base_url(id, base_url);
            }
            if old.as_ref().is_none_or(|old| old.media != media) {
                engine.set_sheet_media(id, media);
            }
            if old.as_ref().is_none_or(|old| old.disabled != disabled) {
                engine.set_sheet_disabled(id, disabled);
            }
            if old.as_ref().is_none_or(|old| old.text != text) {
                engine.set_sheet_text(id, text);
            }
        }
        self.stylesheet_generation += 1;
        if old.is_none_or(|old| old.text != text) {
            for id in copies {
                self.fetch_adopted_font_faces(id);
            }
        }
    }

    /// The page dropped the constructed sheet `key`: no tree adopts it any more
    pub fn drop_constructed_sheet(&mut self, key: u32) {
        if self.adopted.sheets.remove(&key).is_none() {
            return;
        }
        let trees: Vec<Option<NodeId>> = self
            .adopted
            .trees
            .iter()
            .filter(|(_, list)| list.iter().any(|&(k, _)| k == key))
            .map(|(&tree, _)| tree)
            .collect();
        for tree in trees {
            let keys: Vec<u32> = self.adopted.trees[&tree]
                .iter()
                .map(|&(k, _)| k)
                .filter(|&k| k != key)
                .collect();
            self.set_adopted_sheets(tree, &keys);
        }
    }

    /// `tree` (`None`: the document; else the host of a shadow root) adopts the constructed sheets
    /// `keys`, in this order, instead of the ones it adopted. Keys the page never gave are left out.
    /// The entries the old and new lists start with stay in place; the rest leave acss and the new
    /// ones are added after every other adopted sheet
    pub fn set_adopted_sheets(&mut self, tree: Option<NodeId>, keys: &[u32]) {
        let keys: Vec<u32> = keys
            .iter()
            .copied()
            .filter(|k| self.adopted.sheets.contains_key(k))
            .collect();
        let mut list = self.adopted.trees.remove(&tree).unwrap_or_default();
        let kept = list
            .iter()
            .zip(&keys)
            .take_while(|((old, _), new)| old == *new)
            .count();
        let engine = self.acss.engine.get_mut();
        for (_, id) in list.drain(kept..) {
            engine.remove_sheet(id);
            self.adopted.order.retain(|&o| o != id);
        }
        let host = tree.map(|host| acss::NodeId::from_u64(host.as_u64()));
        let mut added = Vec::new();
        for &key in &keys[kept..] {
            let sheet = &self.adopted.sheets[&key];
            let setup = acss::SheetSetup {
                base_url: sheet.base_url.as_deref(),
                scope_root: None,
                tree: host,
                disabled: sheet.disabled,
            };
            let Some(id) =
                engine.add_sheet_with(&sheet.text, acss::Origin::Author, &sheet.media, None, setup)
            else {
                continue;
            };
            list.push((key, id));
            self.adopted.order.push(id);
            added.push(id);
        }
        if !list.is_empty() {
            self.adopted.trees.insert(tree, list);
        }
        self.stylesheet_generation += 1;
        for id in added {
            self.fetch_adopted_font_faces(id);
        }
    }

    /// The keys `tree` adopts, in order
    pub fn adopted_sheet_keys(&self, tree: Option<NodeId>) -> Vec<u32> {
        self.adopted
            .trees
            .get(&tree)
            .map(|list| list.iter().map(|&(key, _)| key).collect())
            .unwrap_or_default()
    }

    /// The shadow trees whose host is gone drop what they adopted
    pub(crate) fn drop_adopted_of_dead_hosts(&mut self, alive: impl Fn(&NodeId) -> bool) {
        let dead: Vec<Option<NodeId>> = self
            .adopted
            .trees
            .keys()
            .copied()
            .filter(|tree| tree.is_some_and(|host| !alive(&host)))
            .collect();
        for tree in dead {
            self.set_adopted_sheets(tree, &[]);
        }
    }

    /// Fetch the fonts of the `@font-face` rules of every adopted sheet (the media they apply
    /// under changed)
    pub(crate) fn fetch_all_adopted_font_faces(&mut self) {
        let ids: Vec<acss::SheetId> = self.adopted.ids().collect();
        for id in ids {
            self.fetch_adopted_font_faces(id);
        }
    }

    fn adopted_copies(&self, key: u32) -> Vec<acss::SheetId> {
        self.adopted
            .trees
            .values()
            .flatten()
            .filter(|&&(k, _)| k == key)
            .map(|&(_, id)| id)
            .collect()
    }

    fn fetch_adopted_font_faces(&mut self, id: acss::SheetId) {
        let faces = self.acss.engine.borrow().font_faces(id);
        let doc_id = self.id();
        for face in &faces {
            crate::net::fetch_font_face(
                self.tx.clone(),
                doc_id,
                None,
                face,
                &self.net_provider,
                &self.shell_provider,
                self.abort_signal.as_ref(),
                &self.font_sources,
            );
        }
    }
}
