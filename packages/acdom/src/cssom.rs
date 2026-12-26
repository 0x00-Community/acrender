//! CSSOM stylesheet access (`document.styleSheets`, `CSSStyleSheet`,
//! `CSSRuleList`, `CSSRule` and friends), backed by acss's sheets.
//!
//! acrender: a script addresses a sheet by a key: the author sheet a `<style>` / `<link>` has now
//! ([`BaseDocument::sheet_key_of`]), or a sheet the page made ([`BaseDocument::create_sheet`], see
//! `adopted.rs`). A key names one sheet for good: a node's sheet that is replaced or removed while a
//! script has its key goes on under that key as a sheet of its own, which styles nothing, and the
//! node's next sheet gets another key. [`BaseDocument::drop_sheet`] ends a key.
//!
//! Rules are addressed by a *path* of indices from the stylesheet's top-level
//! rule list down through nested rule lists (`@media`, `@supports`, nested
//! style rules, `@keyframes`, ...). An empty path denotes the stylesheet's own
//! top-level rule list. acss keeps the rules and restyles what an edit changes.

use crate::traits::node_id::NodeId;

use crate::BaseDocument;

pub use acss::{CssRuleInfo, CssomError};

/// acrender: what a script may set of a rule that has no declarations of its own to edit
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleField {
    /// `selectorText` of a style rule or `@page`; selectors that do not parse leave the rule as it is
    Selectors,
    /// `media.mediaText` of `@media` and `@import`
    Media,
    /// `CSSKeyframeRule.keyText`
    KeyframeKey,
    /// `CSSKeyframesRule.name`
    KeyframesName,
}

/// acrender: where the sheet of a key is
enum Place {
    /// The sheet of a `<style>` or `<link>`
    Node(NodeId, acss::SheetId),
    /// A sheet that is no node's (see `adopted.rs`)
    Own,
}

impl BaseDocument {
    /// The owner nodes (`<style>` / `<link>` elements) of the document's author
    /// stylesheets (`document.styleSheets`), in tree order (the order they cascade in).
    pub fn stylesheet_owner_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        let mut owners: Vec<NodeId> = self.node_sheets.keys().copied().collect();
        owners.sort_by(|&a, &b| self.tree_order(a, b));
        owners.into_iter()
    }

    /// Whether `node_id` currently owns a stylesheet
    pub fn node_has_stylesheet(&self, node_id: NodeId) -> bool {
        self.node_sheets.contains_key(&node_id)
    }

    /// A counter which changes whenever the set of stylesheets (or the
    /// stylesheet object owned by some node) changes. CSSOM wrappers use it to
    /// detect that rule data cached on the script side is stale.
    pub fn stylesheet_generation(&self) -> u64 {
        self.stylesheet_generation
    }

    /// acrender: the key of the sheet `node_id` has now, given when it is first asked for
    pub fn sheet_key_of(&mut self, node_id: NodeId) -> Option<u32> {
        let sheet = self.node_sheets.get_mut(&node_id)?;
        if let Some(key) = sheet.key {
            return Some(key);
        }
        let key = self.adopted.next_key();
        sheet.key = Some(key);
        self.adopted.node_keys.insert(key, node_id);
        Some(key)
    }

    /// acrender: no script has the sheet `key` any more. A sheet the page made leaves the trees that
    /// adopt it; a node's stays as it is
    pub fn drop_sheet(&mut self, key: u32) {
        if let Some(node) = self.adopted.node_keys.remove(&key) {
            if let Some(sheet) = self.node_sheets.get_mut(&node) {
                sheet.key = None;
            }
            return;
        }
        self.drop_constructed_sheet(key);
    }

    fn sheet_place(&self, key: u32) -> Option<Place> {
        if let Some(&node) = self.adopted.node_keys.get(&key) {
            return self.node_sheet(node).map(|id| Place::Node(node, id));
        }
        self.adopted.has(key).then_some(Place::Own)
    }

    /// Read the rules of the sheet `key`
    fn read_sheet<R>(
        &self,
        key: u32,
        read: impl FnOnce(&acss::Engine, acss::SheetId) -> R,
    ) -> Option<R> {
        match self.sheet_place(key)? {
            Place::Node(_, id) => Some(read(&self.acss.engine.borrow(), id)),
            Place::Own => self.adopted.read(key, read),
        }
    }

    /// Edit the rules of the sheet `key`: of every copy the trees adopt, for a sheet the page made
    fn edit_sheet<R>(
        &mut self,
        key: u32,
        edit: impl Fn(&mut acss::Engine, acss::SheetId) -> Result<R, CssomError>,
    ) -> Result<R, CssomError> {
        match self.sheet_place(key).ok_or(CssomError::NotFound)? {
            Place::Node(_, id) => {
                self.rule_edits += 1;
                edit(self.acss.engine.get_mut(), id)
            }
            Place::Own => {
                let result = self.adopted.edit(key, &edit)?;
                let copies = self.adopted_copies(key);
                if !copies.is_empty() {
                    self.rule_edits += 1;
                }
                for id in copies {
                    if edit(self.acss.engine.get_mut(), id).is_err() {
                        log::warn!(
                            "acdom: an adopted copy of a style sheet took no edit its sheet took"
                        );
                    }
                }
                Ok(result)
            }
        }
    }

    /// Whether the stylesheet `key` has been disabled through the CSSOM
    /// (`CSSStyleSheet.disabled` / `HTMLStyleElement.disabled` / `HTMLLinkElement.disabled`)
    pub fn stylesheet_disabled(&self, key: u32) -> bool {
        match self.sheet_place(key) {
            Some(Place::Node(node, _)) => self
                .node_sheets
                .get(&node)
                .is_some_and(|sheet| sheet.disabled),
            Some(Place::Own) => self.adopted.disabled(key),
            None => false,
        }
    }

    /// Set the disabled flag of the stylesheet `key`. A disabled stylesheet stays associated with
    /// its owner node but its rules no longer apply to the document.
    ///
    /// Returns `false` if there is no such sheet.
    pub fn set_stylesheet_disabled(&mut self, key: u32, disabled: bool) -> bool {
        match self.sheet_place(key) {
            Some(Place::Node(node, _)) => {
                if let Some(sheet) = self.node_sheets.get_mut(&node) {
                    sheet.disabled = disabled;
                }
                self.sheet_choice_changed(node);
            }
            Some(Place::Own) => {
                self.adopted.set_disabled(key, disabled);
                for id in self.adopted_copies(key) {
                    self.set_sheet_disabled(id, disabled);
                }
            }
            None => return false,
        }
        true
    }

    /// What decides whether the sheet of the `<style>` or `<link>` `node_id` applies changed
    pub(crate) fn sheet_choice_changed(&mut self, node_id: NodeId) {
        if let Some((id, disabled)) = self.node_sheets.get(&node_id).map(|s| (s.id, s.disabled)) {
            self.set_sheet_disabled(id, disabled || !self.sheet_is_chosen(node_id));
        }
    }

    fn set_sheet_disabled(&mut self, id: acss::SheetId, disabled: bool) {
        let engine = self.acss.engine.get_mut();
        if engine.sheet_disabled(id) != Some(disabled) {
            engine.set_sheet_disabled(id, disabled);
            self.stylesheet_generation += 1;
            self.font_faces_changed();
        }
    }

    /// acrender: the media list of the stylesheet `key`, as it was given (`CSSStyleSheet.media`)
    pub fn stylesheet_media(&self, key: u32) -> Option<&str> {
        match self.sheet_place(key)? {
            Place::Node(node, _) => self.node_sheets.get(&node).map(|sheet| &*sheet.media),
            Place::Own => self.adopted.media(key),
        }
    }

    /// acrender: set the media list of the stylesheet `key`. The `media` attribute of its owner
    /// node stays; setting that sets this list again
    pub fn set_stylesheet_media(&mut self, key: u32, media: &str) {
        let ids = match self.sheet_place(key) {
            Some(Place::Node(node, id)) => {
                if let Some(sheet) = self.node_sheets.get_mut(&node) {
                    sheet.media = media.to_owned();
                }
                vec![id]
            }
            Some(Place::Own) => {
                self.adopted.set_media(key, media);
                self.adopted_copies(key)
            }
            None => return,
        };
        for id in ids {
            self.acss.engine.get_mut().set_sheet_media(id, media);
            self.stylesheet_generation += 1;
            self.font_faces_changed();
        }
    }

    /// acrender: whether the page may read and change the stylesheet `key`: not one fetched from
    /// another origin without CORS
    pub fn stylesheet_readable(&self, key: u32) -> bool {
        match self.sheet_place(key) {
            Some(Place::Node(node, _)) => !self
                .stylesheet_source(node)
                .is_some_and(|(_, opaque, _)| opaque),
            Some(Place::Own) => !self.adopted.opaque(key),
            None => true,
        }
    }

    /// Whether the page may read the rules at `path` of the sheet `key`: false when the path
    /// goes through an `@import` fetched from another origin without CORS (reading its
    /// `cssRules` throws `SecurityError`; the rules apply all the same), and for a sheet that is not
    /// [readable](Self::stylesheet_readable) itself
    pub fn stylesheet_rules_readable(&self, key: u32, path: &[usize]) -> bool {
        self.stylesheet_readable(key)
            && self
                .read_sheet(key, |engine, id| engine.rule_path_readable(id, path))
                .unwrap_or(false)
    }

    /// The number of rules in the rule list at `path` (`CSSRuleList.length`)
    pub fn stylesheet_rule_count(&self, key: u32, path: &[usize]) -> Option<usize> {
        self.read_sheet(key, |engine, id| engine.rule_count(id, path))?
    }

    /// The CSSOM-visible attributes of the rule at `path`, without its text
    pub fn stylesheet_rule_info(&self, key: u32, path: &[usize]) -> Option<CssRuleInfo> {
        self.read_sheet(key, |engine, id| engine.rule_summary(id, path))?
    }

    /// The serialized rule at `path` (`CSSRule.cssText`)
    pub fn stylesheet_rule_css_text(&self, key: u32, path: &[usize]) -> Option<String> {
        self.read_sheet(key, |engine, id| engine.rule_css_text(id, path))?
    }

    /// Insert a rule parsed from `rule` at `index` in the rule list at `path`
    /// (`CSSStyleSheet.insertRule` / `CSSGroupingRule.insertRule` /
    /// `CSSKeyframesRule.appendRule`). Returns the index of the inserted rule.
    /// A sheet the page made takes no `@import`
    pub fn stylesheet_insert_rule(
        &mut self,
        key: u32,
        path: &[usize],
        rule: &str,
        index: usize,
    ) -> Result<usize, CssomError> {
        let imports = match self.sheet_place(key) {
            Some(Place::Node(..)) => true,
            _ => self.adopted.takes_imports(key),
        };
        let index = self.edit_sheet(key, |engine, id| {
            let at = engine.insert_rule(id, path, rule, index)?;
            if !imports && path.is_empty() && crate::adopted::is_import(engine, id, at) {
                engine.delete_rule(id, path, at)?;
                return Err(CssomError::Syntax);
            }
            Ok(at)
        })?;
        // an inserted `@import` loads its sheet, an `@font-face` its fonts
        if let Some(Place::Node(node, _)) = self.sheet_place(key) {
            self.request_imports(node, None);
        }
        self.font_faces_changed();
        Ok(index)
    }

    /// Remove the rule at `index` from the rule list at `path`
    /// (`CSSStyleSheet.deleteRule` / `CSSGroupingRule.deleteRule` /
    /// `CSSKeyframesRule.deleteRule`).
    pub fn stylesheet_delete_rule(
        &mut self,
        key: u32,
        path: &[usize],
        index: usize,
    ) -> Result<(), CssomError> {
        self.font_faces_changed();
        self.edit_sheet(key, |engine, id| engine.delete_rule(id, path, index))
    }

    /// Set `field` of the rule at `path` to `text`
    pub fn stylesheet_set_rule_field(
        &mut self,
        key: u32,
        path: &[usize],
        field: RuleField,
        text: &str,
    ) -> Result<(), CssomError> {
        if field == RuleField::Media {
            self.font_faces_changed();
        }
        self.edit_sheet(key, |engine, id| match field {
            RuleField::Selectors => engine.rule_set_selector_text(id, path, text),
            RuleField::Media => engine.rule_set_media_text(id, path, text),
            RuleField::KeyframeKey => engine.keyframe_set_key_text(id, path, text),
            RuleField::KeyframesName => engine.keyframes_set_name(id, path, text),
        })
    }

    /// The serialized declarations of the rule at `path` (`CSSRule.style.cssText`)
    pub fn stylesheet_rule_style_css_text(&self, key: u32, path: &[usize]) -> Option<String> {
        self.read_sheet(key, |engine, id| engine.rule_style_css_text(id, path))?
    }

    /// The names of the declarations of the rule at `path`, in order
    /// (`CSSRule.style.length` / `.item()`)
    pub fn stylesheet_rule_style_property_names(
        &self,
        key: u32,
        path: &[usize],
    ) -> Option<Vec<String>> {
        self.read_sheet(key, |engine, id| engine.rule_style_property_names(id, path))?
    }

    /// The serialized value of `property` in the declarations of the rule at
    /// `path`, and whether it is `!important`
    /// (`CSSRule.style.getPropertyValue()` / `.getPropertyPriority()`).
    /// Returns an empty string for unset or unknown properties.
    pub fn stylesheet_rule_style_get_property(
        &self,
        key: u32,
        path: &[usize],
        property: &str,
    ) -> Option<(String, bool)> {
        self.read_sheet(key, |engine, id| {
            engine.rule_style_get_property(id, path, property)
        })?
    }

    /// Set `property` to `value` in the declarations of the rule at `path`
    /// (`CSSRule.style.setProperty()`). Invalid declarations are ignored, per
    /// CSSOM. An empty `value` removes the property.
    pub fn stylesheet_rule_style_set_property(
        &mut self,
        key: u32,
        path: &[usize],
        property: &str,
        value: &str,
        important: bool,
    ) -> Result<(), CssomError> {
        self.edit_sheet(key, |engine, id| {
            engine.rule_style_set_property(id, path, property, value, important)
        })?;
        self.descriptors_edited(key, path);
        Ok(())
    }

    /// Replace the declarations of the rule at `path` with those parsed from
    /// `css` (`CSSRule.style.cssText` setter).
    pub fn stylesheet_rule_style_set_css_text(
        &mut self,
        key: u32,
        path: &[usize],
        css: &str,
    ) -> Result<(), CssomError> {
        self.edit_sheet(key, |engine, id| {
            engine.rule_style_set_css_text(id, path, css)
        })?;
        self.descriptors_edited(key, path);
        Ok(())
    }

    /// The declarations of the rule at `path` were edited: those of an `@font-face` say what loads
    fn descriptors_edited(&mut self, key: u32, path: &[usize]) {
        let is_face = self
            .stylesheet_rule_info(key, path)
            .is_some_and(|info| info.interface == "CSSFontFaceRule");
        if is_face {
            self.font_faces_changed();
        }
    }

    /// The index of the keyframe in the `@keyframes` rule at `path` whose key is `select`
    /// (`CSSKeyframesRule.findRule()`)
    pub fn stylesheet_keyframes_find_rule(
        &self,
        key: u32,
        path: &[usize],
        select: &str,
    ) -> Option<usize> {
        self.read_sheet(key, |engine, id| {
            engine.keyframes_find_rule(id, path, select)
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_html;
    use crate::{DocumentConfig, traits::shell::Viewport};

    fn page(html: &str) -> BaseDocument {
        let mut doc = test_html::load(
            html,
            DocumentConfig {
                viewport: Some(Viewport::default()),
                ..Default::default()
            },
        );
        doc.resolve(0.0);
        doc
    }

    fn width(doc: &mut BaseDocument, id: &str) -> f32 {
        doc.resolve(0.0);
        let node = doc.get_element_by_id(id).unwrap();
        doc.get_node(node).unwrap().final_layout().size.width
    }

    fn text(doc: &BaseDocument, key: u32) -> Vec<String> {
        (0..doc.stylesheet_rule_count(key, &[]).unwrap())
            .map(|i| doc.stylesheet_rule_css_text(key, &[i]).unwrap())
            .collect()
    }

    #[test]
    fn edits_of_a_made_sheet_reach_every_tree_that_adopts_it() {
        let mut doc = page("<div id=a></div>");
        let full = width(&mut doc, "a");
        let key = doc.create_sheet("", false, None);
        assert_eq!(doc.stylesheet_rule_count(key, &[]), Some(0));
        doc.set_sheet_source(key, "@import 'x.css'; div { width: 10px } @media all { }");
        assert_eq!(text(&doc, key).len(), 2, "no @import in it");
        doc.set_adopted_sheets(None, &[key]);
        assert_eq!(width(&mut doc, "a"), 10.0);
        doc.stylesheet_rule_style_set_property(key, &[0], "width", "20px", false)
            .unwrap();
        assert_eq!(width(&mut doc, "a"), 20.0);
        doc.stylesheet_insert_rule(key, &[1], "#a { width: 30px }", 0)
            .unwrap();
        assert_eq!(width(&mut doc, "a"), 30.0);
        doc.stylesheet_set_rule_field(key, &[1], RuleField::Media, "print")
            .unwrap();
        assert_eq!(width(&mut doc, "a"), 20.0);
        assert_eq!(
            doc.stylesheet_insert_rule(key, &[], "@import 'y.css'", 0),
            Err(CssomError::Syntax)
        );
        doc.set_adopted_sheets(None, &[]);
        doc.stylesheet_delete_rule(key, &[], 0).unwrap();
        doc.set_adopted_sheets(None, &[key]);
        assert_eq!(
            text(&doc, key),
            ["@media print {\n  #a { width: 30px; }\n}"]
        );
        assert_eq!(width(&mut doc, "a"), full, "the edited rules are adopted");
        doc.set_stylesheet_media(key, "print");
        assert_eq!(doc.stylesheet_media(key), Some("print"));
        doc.drop_sheet(key);
        assert_eq!(doc.stylesheet_rule_count(key, &[]), None);
        assert_eq!(doc.adopted_sheet_keys(None), []);
    }

    #[test]
    fn a_nodes_sheet_goes_on_under_its_key_when_it_is_replaced_or_removed() {
        let mut doc = page("<style id=s media=all>div { width: 10px }</style><div id=a></div>");
        let style = doc.get_element_by_id("s").unwrap();
        let key = doc.sheet_key_of(style).unwrap();
        assert_eq!(doc.sheet_key_of(style), Some(key));
        doc.stylesheet_insert_rule(key, &[], "#a { width: 20px }", 1)
            .unwrap();
        assert_eq!(width(&mut doc, "a"), 20.0);
        let child = doc.get_node(style).unwrap().children[0];
        doc.mutate().set_node_text(child, "div { width: 5px }");
        assert_eq!(width(&mut doc, "a"), 5.0);
        assert_eq!(
            text(&doc, key),
            ["div { width: 10px; }", "#a { width: 20px; }"]
        );
        assert_eq!(doc.stylesheet_media(key), Some("all"));
        doc.stylesheet_delete_rule(key, &[], 0).unwrap();
        assert_eq!(width(&mut doc, "a"), 5.0, "it styles nothing");

        let next = doc.sheet_key_of(style).unwrap();
        assert_ne!(next, key);
        assert_eq!(text(&doc, next), ["div { width: 5px; }"]);
        doc.mutate().remove_node(style);
        assert_eq!(doc.sheet_key_of(style), None);
        assert_eq!(text(&doc, next), ["div { width: 5px; }"]);
        assert_eq!(text(&doc, key), ["#a { width: 20px; }"]);
        doc.drop_sheet(next);
        assert_eq!(doc.stylesheet_rule_count(next, &[]), None);
    }
}
