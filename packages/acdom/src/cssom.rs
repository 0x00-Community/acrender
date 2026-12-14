//! CSSOM stylesheet access (`document.styleSheets`, `CSSStyleSheet`,
//! `CSSRuleList`, `CSSRule` and friends), backed by acss's sheets.
//!
//! Stylesheets are identified by the `NodeId` of their owner node (`<style>` or
//! `<link>`), and rules by a *path* of indices from the stylesheet's top-level
//! rule list down through nested rule lists (`@media`, `@supports`, nested
//! style rules, `@keyframes`, ...). An empty path denotes the stylesheet's own
//! top-level rule list. acss keeps the rules and restyles what an edit changes.

use crate::traits::node_id::NodeId;

use crate::BaseDocument;

pub use acss::{CssRuleInfo, CssomError};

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

    /// Whether the stylesheet owned by `node_id` has been disabled through the
    /// CSSOM (`CSSStyleSheet.disabled` / `HTMLStyleElement.disabled` /
    /// `HTMLLinkElement.disabled`). `false` if the node owns no stylesheet.
    pub fn stylesheet_disabled(&self, node_id: NodeId) -> bool {
        self.node_sheet(node_id)
            .and_then(|id| self.acss.engine.borrow().sheet_disabled(id))
            .unwrap_or(false)
    }

    /// Set the disabled flag of the stylesheet owned by `node_id`. A disabled
    /// stylesheet stays associated with its owner node but its rules no longer
    /// apply to the document.
    ///
    /// Returns `false` if the node owns no stylesheet.
    pub fn set_stylesheet_disabled(&mut self, node_id: NodeId, disabled: bool) -> bool {
        let Some(id) = self.node_sheet(node_id) else {
            return false;
        };
        let engine = self.acss.engine.get_mut();
        if engine.sheet_disabled(id) != Some(disabled) {
            engine.set_sheet_disabled(id, disabled);
            self.stylesheet_generation += 1;
        }
        true
    }

    /// Whether the page may read the rules at `path` of `node_id`'s sheet: false when the path
    /// goes through an `@import` fetched from another origin without CORS (reading its
    /// `cssRules` throws `SecurityError`; the rules apply all the same). The sheet of a `<link>`
    /// fetched that way is told by [`stylesheet_source`](Self::stylesheet_source).
    pub fn stylesheet_rules_readable(&self, node_id: NodeId, path: &[usize]) -> bool {
        self.node_sheet(node_id)
            .is_some_and(|id| self.acss.engine.borrow().rule_path_readable(id, path))
    }

    /// The number of rules in the rule list at `path` (`CSSRuleList.length`)
    pub fn stylesheet_rule_count(&self, node_id: NodeId, path: &[usize]) -> Option<usize> {
        let id = self.node_sheet(node_id)?;
        self.acss.engine.borrow().rule_count(id, path)
    }

    /// The CSSOM-visible attributes of the rule at `path`
    pub fn stylesheet_rule_info(&self, node_id: NodeId, path: &[usize]) -> Option<CssRuleInfo> {
        let id = self.node_sheet(node_id)?;
        self.acss.engine.borrow().rule_info(id, path)
    }

    /// Insert a rule parsed from `rule` at `index` in the rule list at `path`
    /// (`CSSStyleSheet.insertRule` / `CSSGroupingRule.insertRule` /
    /// `CSSKeyframesRule.appendRule`). Returns the index of the inserted rule.
    pub fn stylesheet_insert_rule(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        rule: &str,
        index: usize,
    ) -> Result<usize, CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        let index = self
            .acss
            .engine
            .get_mut()
            .insert_rule(id, path, rule, index)?;
        // an inserted `@import` loads its sheet, an `@font-face` its fonts
        self.request_imports(node_id, None);
        self.fetch_node_font_faces(node_id);
        Ok(index)
    }

    /// Remove the rule at `index` from the rule list at `path`
    /// (`CSSStyleSheet.deleteRule` / `CSSGroupingRule.deleteRule` /
    /// `CSSKeyframesRule.deleteRule`).
    pub fn stylesheet_delete_rule(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        index: usize,
    ) -> Result<(), CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        self.acss.engine.get_mut().delete_rule(id, path, index)
    }

    /// The serialized declarations of the rule at `path` (`CSSRule.style.cssText`)
    pub fn stylesheet_rule_style_css_text(
        &self,
        node_id: NodeId,
        path: &[usize],
    ) -> Option<String> {
        let id = self.node_sheet(node_id)?;
        self.acss.engine.borrow().rule_style_css_text(id, path)
    }

    /// The names of the declarations of the rule at `path`, in order
    /// (`CSSRule.style.length` / `.item()`)
    pub fn stylesheet_rule_style_property_names(
        &self,
        node_id: NodeId,
        path: &[usize],
    ) -> Option<Vec<String>> {
        let id = self.node_sheet(node_id)?;
        self.acss
            .engine
            .borrow()
            .rule_style_property_names(id, path)
    }

    /// The serialized value of `property` in the declarations of the rule at
    /// `path`, and whether it is `!important`
    /// (`CSSRule.style.getPropertyValue()` / `.getPropertyPriority()`).
    /// Returns an empty string for unset or unknown properties.
    pub fn stylesheet_rule_style_get_property(
        &self,
        node_id: NodeId,
        path: &[usize],
        property: &str,
    ) -> Option<(String, bool)> {
        let id = self.node_sheet(node_id)?;
        self.acss
            .engine
            .borrow()
            .rule_style_get_property(id, path, property)
    }

    /// Set `property` to `value` in the declarations of the rule at `path`
    /// (`CSSRule.style.setProperty()`). Invalid declarations are ignored, per
    /// CSSOM. An empty `value` removes the property.
    pub fn stylesheet_rule_style_set_property(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        property: &str,
        value: &str,
        important: bool,
    ) -> Result<(), CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        self.acss
            .engine
            .get_mut()
            .rule_style_set_property(id, path, property, value, important)
    }

    /// Remove `property` from the declarations of the rule at `path`
    /// (`CSSRule.style.removeProperty()`). Returns the removed property's
    /// previous serialized value.
    pub fn stylesheet_rule_style_remove_property(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        property: &str,
    ) -> Result<String, CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        self.acss
            .engine
            .get_mut()
            .rule_style_remove_property(id, path, property)
    }

    /// Replace the selectors of the style rule at `path` with those parsed
    /// from `selectors` (`CSSStyleRule.selectorText` setter). Per CSSOM, an
    /// invalid selector list leaves the rule unchanged (without throwing).
    pub fn stylesheet_rule_set_selector_text(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        selectors: &str,
    ) -> Result<(), CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        self.acss
            .engine
            .get_mut()
            .rule_set_selector_text(id, path, selectors)
    }

    /// Replace the declarations of the rule at `path` with those parsed from
    /// `css` (`CSSRule.style.cssText` setter).
    pub fn stylesheet_rule_style_set_css_text(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        css: &str,
    ) -> Result<(), CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        self.acss
            .engine
            .get_mut()
            .rule_style_set_css_text(id, path, css)
    }

    /// Set the key of the keyframe at `path` (`CSSKeyframeRule.keyText` setter)
    pub fn stylesheet_keyframe_set_key_text(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        key: &str,
    ) -> Result<(), CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        self.acss
            .engine
            .get_mut()
            .keyframe_set_key_text(id, path, key)
    }

    /// Rename the `@keyframes` rule at `path` (`CSSKeyframesRule.name` setter)
    pub fn stylesheet_keyframes_set_name(
        &mut self,
        node_id: NodeId,
        path: &[usize],
        name: &str,
    ) -> Result<(), CssomError> {
        let id = self.node_sheet(node_id).ok_or(CssomError::NotFound)?;
        self.acss
            .engine
            .get_mut()
            .keyframes_set_name(id, path, name)
    }

    /// The index of the keyframe in the `@keyframes` rule at `path` whose key is `key`
    /// (`CSSKeyframesRule.findRule()`)
    pub fn stylesheet_keyframes_find_rule(
        &self,
        node_id: NodeId,
        path: &[usize],
        key: &str,
    ) -> Option<usize> {
        let id = self.node_sheet(node_id)?;
        self.acss.engine.borrow().keyframes_find_rule(id, path, key)
    }
}
