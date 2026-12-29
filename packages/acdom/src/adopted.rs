//! acrender: the style sheets that are no node's: the constructed ones the document and its shadow
//! roots adopt (`adoptedStyleSheets`, https://drafts.csswg.org/cssom/#dom-documentorshadowroot-adoptedstylesheets),
//! and those a script still has after their `<style>` or `<link>` got another sheet or went.
//!
//! Each is known by a key ([`BaseDocument::create_sheet`], or [`BaseDocument::set_constructed_sheet`]
//! for a key the caller chose). Each tree (the document, or a shadow root, named by its host) lists
//! the keys it adopts in order ([`BaseDocument::set_adopted_sheets`]); every entry of a list is an
//! acss author sheet of that tree, so a sheet adopted by two trees (or twice by one) is in acss once
//! per entry. Adopted sheets cascade after the tree's own `<style>` / `<link>` sheets: they are kept
//! after every node sheet in acss's order (`set_node_sheet` inserts before the first of them), each
//! tree's in its list's order.
//!
//! The rules a script reads and edits (`cssom.rs`) are those of one more copy, in an acss engine of
//! its own that styles nothing: a sheet no tree adopts has rules too. A sheet comes to it when its
//! rules are first asked for, and its text is written again from there when a tree adopts it after an
//! edit. An edit of an adopted sheet is made in every copy.

use std::cell::{Ref, RefCell};
use std::collections::HashMap;

use crate::traits::node_id::NodeId;

use crate::BaseDocument;
use crate::cssom::CssomError;

/// A sheet that is no node's
pub(crate) struct ConstructedSheet {
    /// Its rules, where `edited` does not say that only the copy on the shelf has them all
    text: String,
    edited: bool,
    media: String,
    disabled: bool,
    base_url: Option<String>,
    /// Whether it may have `@import` rules: it was a node's
    imports: bool,
    /// It was fetched from another origin without CORS
    opaque: bool,
}

/// The copies of the sheets scripts read and edit
#[derive(Default)]
struct Shelf {
    engine: Option<acss::Engine>,
    ids: HashMap<u32, acss::SheetId>,
}

/// The constructed sheets the page gave and the acss sheets the trees adopt them as
#[derive(Default)]
pub(crate) struct AdoptedSheets {
    sheets: HashMap<u32, ConstructedSheet>,
    /// Each tree's adopted sheets in cascade order (key, acss sheet); `None` is the document
    trees: HashMap<Option<NodeId>, Vec<(u32, acss::SheetId)>>,
    /// Every adopted acss sheet, in acss's order
    order: Vec<acss::SheetId>,
    /// The nodes whose sheets scripts have keys of
    pub(crate) node_keys: HashMap<u32, NodeId>,
    /// The styles of caption files, by the name of their track
    captions: HashMap<Box<str>, Vec<acss::SheetId>>,
    last_key: u32,
    shelf: RefCell<Shelf>,
    pub(crate) quirks: bool,
}

/// Whether the rule at `index` of a sheet is an `@import`
pub(crate) fn is_import(engine: &acss::Engine, id: acss::SheetId, index: usize) -> bool {
    engine
        .rule_summary(id, &[index])
        .is_some_and(|info| info.interface == "CSSImportRule")
}

/// A constructed sheet has no `@import` rules: they come before every rule but `@layer` statements
fn drop_imports(engine: &mut acss::Engine, id: acss::SheetId) {
    let mut at = 0;
    while let Some(info) = engine.rule_summary(id, &[at]) {
        match info.interface {
            "CSSImportRule" if engine.delete_rule(id, &[], at).is_ok() => {}
            "CSSLayerStatementRule" => at += 1,
            _ => return,
        }
    }
}

impl AdoptedSheets {
    /// The first adopted sheet in acss's order: node sheets go before it
    pub(crate) fn first(&self) -> Option<acss::SheetId> {
        self.order.first().copied()
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = acss::SheetId> + '_ {
        self.order.iter().copied()
    }

    pub(crate) fn next_key(&mut self) -> u32 {
        loop {
            self.last_key = self.last_key.checked_add(1).unwrap_or(1);
            let key = self.last_key;
            if !self.sheets.contains_key(&key) && !self.node_keys.contains_key(&key) {
                return key;
            }
        }
    }

    pub(crate) fn has(&self, key: u32) -> bool {
        self.sheets.contains_key(&key)
    }

    pub(crate) fn disabled(&self, key: u32) -> bool {
        self.sheets.get(&key).is_some_and(|sheet| sheet.disabled)
    }

    pub(crate) fn set_disabled(&mut self, key: u32, disabled: bool) {
        if let Some(sheet) = self.sheets.get_mut(&key) {
            sheet.disabled = disabled;
        }
    }

    pub(crate) fn media(&self, key: u32) -> Option<&str> {
        self.sheets.get(&key).map(|sheet| &*sheet.media)
    }

    pub(crate) fn set_media(&mut self, key: u32, media: &str) {
        if let Some(sheet) = self.sheets.get_mut(&key) {
            sheet.media = media.to_owned();
        }
    }

    pub(crate) fn opaque(&self, key: u32) -> bool {
        self.sheets.get(&key).is_some_and(|sheet| sheet.opaque)
    }

    pub(crate) fn takes_imports(&self, key: u32) -> bool {
        self.sheets.get(&key).is_some_and(|sheet| sheet.imports)
    }

    /// A node's sheet that a script has the key of is no node's any more
    pub(crate) fn take_over(
        &mut self,
        key: u32,
        text: String,
        media: String,
        disabled: bool,
        base_url: String,
        opaque: bool,
    ) {
        self.node_keys.remove(&key);
        self.sheets.insert(
            key,
            ConstructedSheet {
                text,
                edited: false,
                media,
                disabled,
                base_url: Some(base_url),
                imports: true,
                opaque,
            },
        );
    }

    /// The copy of the sheet `key` on the shelf, put there when it is not
    fn shelved(&self, key: u32) -> Option<acss::SheetId> {
        let sheet = self.sheets.get(&key)?;
        let shelf = &mut *self.shelf.borrow_mut();
        if let Some(&id) = shelf.ids.get(&key) {
            return Some(id);
        }
        let quirks = self.quirks;
        let engine = shelf.engine.get_or_insert_with(|| {
            let mut engine = acss::Engine::new();
            engine.set_quirks_mode(quirks);
            engine
        });
        let setup = acss::SheetSetup {
            base_url: sheet.base_url.as_deref(),
            scope_root: None,
            tree: None,
            disabled: true,
        };
        let id = engine.add_sheet_with(&sheet.text, acss::Origin::Author, "", None, setup)?;
        if !sheet.imports {
            drop_imports(engine, id);
        }
        shelf.ids.insert(key, id);
        Some(id)
    }

    fn unshelve(&mut self, key: u32) {
        let shelf = self.shelf.get_mut();
        if let (Some(id), Some(engine)) = (shelf.ids.remove(&key), shelf.engine.as_mut()) {
            engine.remove_sheet(id);
        }
        if shelf.ids.is_empty() {
            shelf.engine = None;
        }
    }

    pub(crate) fn read<R>(
        &self,
        key: u32,
        read: impl FnOnce(&acss::Engine, acss::SheetId) -> R,
    ) -> Option<R> {
        let id = self.shelved(key)?;
        let shelf = Ref::filter_map(self.shelf.borrow(), |shelf| shelf.engine.as_ref()).ok()?;
        Some(read(&shelf, id))
    }

    pub(crate) fn edit<R>(
        &mut self,
        key: u32,
        edit: impl FnOnce(&mut acss::Engine, acss::SheetId) -> Result<R, CssomError>,
    ) -> Result<R, CssomError> {
        let id = self.shelved(key).ok_or(CssomError::NotFound)?;
        let engine = self.shelf.get_mut().engine.as_mut();
        let result = edit(engine.ok_or(CssomError::NotFound)?, id)?;
        if let Some(sheet) = self.sheets.get_mut(&key) {
            sheet.edited = true;
        }
        Ok(result)
    }

    /// Bring the text of the sheet `key` up to its edits
    fn write_out(&mut self, key: u32) {
        if self.sheets.get(&key).is_some_and(|sheet| sheet.edited)
            && let Some(Some(text)) = self.read(key, |engine, id| engine.sheet_css_text(id))
            && let Some(sheet) = self.sheets.get_mut(&key)
        {
            sheet.text = text;
            sheet.edited = false;
        }
    }
}

impl BaseDocument {
    /// Make a sheet with no rules (`new CSSStyleSheet()`), and give its key
    pub fn create_sheet(&mut self, media: &str, disabled: bool, base_url: Option<&str>) -> u32 {
        let key = self.adopted.next_key();
        self.set_constructed_sheet(key, "", media, disabled, base_url);
        key
    }

    /// Give the sheet `key`, which [`create_sheet`](Self::create_sheet) made, other rules
    /// (`CSSStyleSheet.replaceSync()`), without the `@import`s in `text`
    pub fn set_sheet_source(&mut self, key: u32, text: &str) {
        self.adopted.unshelve(key);
        let Some(sheet) = self.adopted.sheets.get_mut(&key) else {
            return;
        };
        sheet.text = text.to_owned();
        sheet.edited = false;
        let copies = self.adopted_copies(key);
        if copies.is_empty() {
            return;
        }
        let engine = self.acss.engine.get_mut();
        for id in copies {
            engine.set_sheet_text(id, text);
            drop_imports(engine, id);
        }
        self.stylesheet_generation += 1;
        self.font_faces_changed();
    }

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
            edited: false,
            media: media.to_owned(),
            disabled,
            base_url: base_url.map(str::to_owned),
            imports: false,
            opaque: false,
        };
        self.adopted.quirks = self.quirks_mode();
        self.adopted.unshelve(key);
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
            if old
                .as_ref()
                .is_none_or(|old| old.edited || old.text != text)
            {
                engine.set_sheet_text(id, text);
                drop_imports(engine, id);
            }
        }
        self.stylesheet_generation += 1;
        self.font_faces_changed();
    }

    /// The page dropped the constructed sheet `key`: no tree adopts it any more
    pub fn drop_constructed_sheet(&mut self, key: u32) {
        self.adopted.unshelve(key);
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
        for &key in &keys {
            self.adopted.write_out(key);
        }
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
            drop_imports(engine, id);
            list.push((key, id));
            self.adopted.order.push(id);
        }
        if !list.is_empty() {
            self.adopted.trees.insert(tree, list);
        }
        self.stylesheet_generation += 1;
        self.font_faces_changed();
    }

    /// The `STYLE` blocks of the caption file whose cues have `track` in their `part`, each a sheet of its own
    pub fn set_caption_styles(&mut self, track: &str, blocks: &[String]) {
        let engine = self.acss.engine.get_mut();
        for old in self.adopted.captions.remove(track).unwrap_or_default() {
            engine.remove_sheet(old);
        }
        let new: Vec<_> = blocks
            .iter()
            .filter_map(|text| engine.add_captions_sheet(text, track))
            .collect();
        if !new.is_empty() {
            self.adopted.captions.insert(track.into(), new);
        }
        self.stylesheet_generation += 1;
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

    pub(crate) fn adopted_copies(&self, key: u32) -> Vec<acss::SheetId> {
        self.adopted
            .trees
            .values()
            .flatten()
            .filter(|&&(k, _)| k == key)
            .map(|&(_, id)| id)
            .collect()
    }
}
