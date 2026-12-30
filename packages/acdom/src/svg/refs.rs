//! Which inline `<svg>`s are drawn with something from elsewhere in the page (a gradient, a sprite) or
//! with elements that are not displayed (`<defs>`), so that they are drawn again when that changes. What
//! changes in an `<svg>` itself damages its box; of an element that is not displayed no style is kept
//! that could be seen to change.
//!
//! What a selector says of the siblings or the content of an element *around* what is not displayed
//! (`.on + div stop`, `section:has(...) stop`) goes unnoticed until something else changes.

use crate::maps::{HashMap, HashSet};
use std::hash::Hash;

use acss::ComputedStyle;
use markup5ever::ns;

use super::external;
use crate::layout::damage::CONSTRUCT_BOX;
use crate::{BaseDocument, NodeId};

/// What one `<svg>` is drawn with, found while its tree is built
#[derive(Debug, Default)]
pub(crate) struct Uses {
    /// the ids it refers to, and the element of each when there is one
    ids: HashMap<Box<str>, Option<NodeId>>,
    /// the outermost `<svg>`s around those that are in another one
    roots: HashSet<NodeId>,
    /// the parents of the elements whose style was worked out although they are not displayed
    hidden: HashSet<NodeId>,
    /// the outermost `<svg>`s whose viewport percentages were taken of, each with the content box it
    /// had then
    sizes: HashMap<NodeId, (f32, f32)>,
}

impl Uses {
    /// The content box of `svg` is `content`, which matters
    pub(super) fn measure(&mut self, svg: NodeId, content: (f32, f32)) {
        self.sizes.insert(svg, content);
    }

    /// `user` refers to the element `id`, which is `target`
    pub(super) fn refer(
        &mut self,
        doc: &BaseDocument,
        user: NodeId,
        id: &str,
        target: Option<NodeId>,
    ) {
        if self.ids.get(id) == Some(&target) {
            return;
        }
        self.ids.insert(id.into(), target);
        let Some(target) = target else { return };
        if !around(doc, target).any(|node| node == user) {
            self.roots.extend(outermost(doc, target));
        }
    }

    /// The style of `node` was asked for
    pub(super) fn read(&mut self, doc: &BaseDocument, node: NodeId) {
        if let Some(node) = doc.nodes.get(node)
            && node.style().is_none()
        {
            self.hidden.insert(node.parent.unwrap_or(node.id));
        }
    }

    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.roots.is_empty() && self.hidden.is_empty()
    }
}

/// `node` and the elements around it, itself first
fn around(doc: &BaseDocument, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(doc.nodes.get(node), |node| doc.nodes.get(node.parent?)).map(|n| n.id)
}

fn is_svg(doc: &BaseDocument, node: NodeId) -> bool {
    let element = doc.nodes.get(node).and_then(|node| node.element_data());
    element.is_some_and(|element| element.name.ns == ns!(svg))
}

/// The outermost SVG element around `node`, or it itself
fn outermost(doc: &BaseDocument, node: NodeId) -> Option<NodeId> {
    around(doc, node).filter(|&node| is_svg(doc, node)).last()
}

/// Who uses what
type By<K> = HashMap<K, HashSet<NodeId>>;

fn take<K: Eq + Hash>(by: &mut By<K>, key: &K, user: NodeId) {
    if let Some(users) = by.get_mut(key) {
        users.remove(&user);
        if users.is_empty() {
            by.remove(key);
        }
    }
}

/// The [`Uses`] of all the `<svg>`s of a document, and what changed since they were last looked at
#[derive(Default)]
pub(crate) struct Refs {
    users: HashMap<NodeId, Uses>,
    by_id: By<Box<str>>,
    by_root: By<NodeId>,
    by_hidden: By<NodeId>,
    touched: HashSet<NodeId>,
    ids: HashSet<Box<str>>,
    /// the number of changes to the style sheets that were taken into account
    sheets: (u64, u64),
}

impl Refs {
    /// `user` is drawn with `uses` now
    pub(crate) fn set(&mut self, user: NodeId, uses: Uses) {
        self.forget(user);
        if uses.is_empty() {
            return;
        }
        for id in uses.ids.keys() {
            self.by_id.entry(id.clone()).or_default().insert(user);
        }
        for &root in &uses.roots {
            self.by_root.entry(root).or_default().insert(user);
        }
        for &node in &uses.hidden {
            self.by_hidden.entry(node).or_default().insert(user);
        }
        self.users.insert(user, uses);
    }

    pub(crate) fn forget(&mut self, user: NodeId) {
        let Some(uses) = self.users.remove(&user) else {
            return;
        };
        for id in uses.ids.keys() {
            take(&mut self.by_id, id, user);
        }
        for root in &uses.roots {
            take(&mut self.by_root, root, user);
        }
        for node in &uses.hidden {
            take(&mut self.by_hidden, node, user);
        }
    }

    /// An attribute, the state, the text or the children of `node` changed
    pub(crate) fn touch(&mut self, node: NodeId) {
        if !self.users.is_empty() {
            self.touched.insert(node);
        }
    }

    /// Another element may have the id `id`
    pub(crate) fn touch_id(&mut self, id: &str) {
        if let Some((id, _)) = self.by_id.get_key_value(id) {
            self.ids.insert(id.clone());
        }
    }
}

impl BaseDocument {
    /// An element of an `<svg>` changed
    pub(crate) fn svg_changed(&mut self, node: NodeId) {
        if is_svg(self, node) {
            self.svg_refs.touch(node);
        }
    }

    /// The style of the element `node` is `new` where it was `old`
    pub(crate) fn svg_style_changed(
        &mut self,
        node: NodeId,
        old: Option<&ComputedStyle>,
        new: Option<&ComputedStyle>,
    ) {
        if self.svg_refs.users.is_empty() {
            return;
        }
        // of what is not SVG only what it hands down matters, to what is not displayed in it
        let handed_down = || match (old, new) {
            (Some(old), Some(new)) => {
                !old.groups.same_inherited(&new.groups)
                    || old.custom != new.custom
                    || old.groups.content_visibility() != new.groups.content_visibility()
            }
            _ => true,
        };
        if is_svg(self, node) || handed_down() {
            self.svg_refs.touch(node);
        }
    }

    /// Damages the `<svg>`s that are drawn with something that changed
    pub(crate) fn settle_svg_refs(&mut self) {
        let short = self.svg_ledger.get_mut().take_short();
        self.build_svgs_again(short);
        let sheets = (self.stylesheet_generation, self.rule_edits);
        let restyled = std::mem::replace(&mut self.svg_refs.sheets, sheets) != sheets;
        let touched = std::mem::take(&mut self.svg_refs.touched);
        let ids = std::mem::take(&mut self.svg_refs.ids);
        if self.svg_refs.users.is_empty() || !restyled && touched.is_empty() && ids.is_empty() {
            return;
        }
        self.build_svgs_again(self.stale_svgs(restyled, &touched, &ids));
    }

    /// Builds the `<svg>`s again that percentages of the size of another are in, where that is not what
    /// it was: they may be laid out before it. Their own size does not depend on it
    pub(crate) fn settle_svg_sizes(&mut self) {
        let has_changed = |(&svg, &size): (&NodeId, &(f32, f32))| {
            let node = self.nodes.get(svg);
            node.is_some_and(|node| crate::node::content_size(node.final_layout()) != size)
        };
        let users = self.svg_refs.users.iter();
        let stale = users.filter(|(_, uses)| uses.sizes.iter().any(has_changed));
        let stale: Vec<NodeId> = stale.map(|(&user, _)| user).collect();
        for user in stale {
            crate::layout::svg::build_again(self, user);
        }
    }

    /// What is drawn of `node` is not its style alone, and changed
    pub(crate) fn svg_drawn_anew(&mut self, node: NodeId) {
        self.svg_refs.touch(node);
        match self.outermost_svg(node) {
            Some(svg) => self.build_svgs_again(HashSet::from_iter([svg])),
            None => self.nodes[node].insert_damage(crate::layout::damage::ALL_DAMAGE),
        }
    }

    fn build_svgs_again(&mut self, svgs: HashSet<NodeId>) {
        for user in svgs {
            let Some(node) = self.nodes.get_mut(user) else {
                self.svg_refs.forget(user);
                continue;
            };
            node.insert_damage(CONSTRUCT_BOX);
            if let Some(element) = node.element_data_mut() {
                element.repaint();
            }
        }
    }

    fn stale_svgs(
        &self,
        restyled: bool,
        touched: &HashSet<NodeId>,
        ids: &HashSet<Box<str>>,
    ) -> HashSet<NodeId> {
        let refs = &self.svg_refs;
        let mut stale = HashSet::default();
        if restyled {
            let of_rules = refs.by_root.values().chain(refs.by_hidden.values());
            stale.extend(of_rules.flatten());
        }
        for id in ids {
            let users = refs.by_id.get(id).into_iter().flatten();
            stale.extend(users.filter(|&&user| {
                let now = external::element_near(self, user, id);
                refs.users[&user].ids.get(id) != Some(&now)
            }));
        }
        if touched.is_empty() {
            return stale;
        }
        if !refs.by_root.is_empty() {
            let roots: HashSet<_> = touched.iter().filter_map(|&t| outermost(self, t)).collect();
            stale.extend(roots.iter().filter_map(|r| refs.by_root.get(r)).flatten());
        }
        // whether something from each node up was touched
        let mut known: HashMap<NodeId, bool> = HashMap::default();
        for (&hidden, users) in &refs.by_hidden {
            let mut path = Vec::new();
            let mut found = false;
            for node in around(self, hidden) {
                if let Some(&is) = known.get(&node) {
                    found = is;
                    break;
                }
                path.push(node);
                if touched.contains(&node) {
                    found = true;
                    break;
                }
            }
            known.extend(path.into_iter().map(|node| (node, found)));
            if found {
                stale.extend(users);
            }
        }
        stale
    }
}

#[cfg(test)]
mod tests {
    use markup5ever::{LocalName, QualName, ns};

    use crate::node::ImageData;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    fn load(html: &str) -> BaseDocument {
        let viewport = Some(Viewport::new(400, 300, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.get_element_by_id(id).unwrap()
    }

    fn set(doc: &mut BaseDocument, id: &str, name: &str, value: &str) {
        let node = by_id(doc, id);
        let name = QualName::new(None, ns!(), LocalName::from(name));
        doc.mutate().set_attribute(node, name, value);
    }

    /// The trees of the `<svg>`s shown as they are kept, and as they are when made anew
    fn trees(doc: &BaseDocument) -> (Vec<String>, Vec<String>) {
        let kept = doc.nodes.iter().filter_map(|(id, node)| {
            let ImageData::Svg(data) = node.element_data()?.image_data()? else {
                return None;
            };
            if node.style()?.is_display_none() {
                return None;
            }
            let content = crate::node::content_size(node.final_layout());
            let anew = crate::svg::build(doc, id, content).0;
            Some((format!("{:?}", data.as_inline()?.tree), format!("{anew:?}")))
        });
        kept.unzip()
    }

    fn drawn_again(html: &str, change: impl FnOnce(&mut BaseDocument)) {
        let mut doc = load(html);
        let before = trees(&doc).0;
        change(&mut doc);
        doc.resolve(1.0);
        let (kept, anew) = trees(&doc);
        assert_ne!(before, anew, "nothing changes in {html}");
        assert!(kept == anew, "drawn as before: {html}\n{kept:?}\n{anew:?}");
    }

    const GRADIENT: &str = "<svg width=9 height=9><linearGradient id=g>\
        <stop id=s class=s stop-color=red /><stop offset=1 stop-color=blue /></linearGradient></svg>\
        <svg width=9 height=9><rect width=9 height=9 fill=url(#g) /></svg>";

    /// Percentages in it are of the viewport it is in, which may be laid out after what uses it
    #[test]
    fn a_definition_in_another_svg_gets_another_size() {
        let shape =
            "<svg width=90 height=90><rect width=80 height=80 fill=red clip-path=url(#c) />";
        let clip =
            "<svg id=s width=40 height=20><clipPath id=c><rect width=50% height=50% /></clipPath>";
        for html in [
            format!("{shape}</svg>{clip}</svg>"),
            format!("{clip}</svg>{shape}</svg>"),
        ] {
            let (kept, anew) = trees(&load(&html));
            assert!(kept == anew, "{html}\n{kept:?}\n{anew:?}");
            drawn_again(&html, |doc| set(doc, "s", "width", "60"));
            drawn_again(&html, |doc| set(doc, "s", "viewBox", "0 0 10 10"));
        }
        // its own size it knows while it is laid out
        drawn_again(&format!("{shape}{clip}</svg></svg>"), |doc| {
            set(doc, "s", "width", "60");
        });
    }

    #[test]
    fn a_gradient_in_another_svg_changes() {
        drawn_again(GRADIENT, |doc| set(doc, "s", "stop-color", "lime"));
        drawn_again(GRADIENT, |doc| set(doc, "s", "style", "stop-color: lime"));
        drawn_again(GRADIENT, |doc| set(doc, "g", "id", "other"));
        drawn_again(GRADIENT, |doc| {
            let gradient = by_id(doc, "g");
            doc.mutate().remove_node(gradient);
        });
        drawn_again(GRADIENT, |doc| {
            let stop = by_id(doc, "s");
            doc.mutate().remove_node(stop);
        });
        drawn_again(&GRADIENT.replace("id=g", "id=h"), |doc| {
            set(doc, "h", "id", "g");
        });
    }

    #[test]
    fn what_a_use_alone_draws_is_animated() {
        let html = "<svg width=9 height=9><use href=#s /></svg><svg style='display: none'>\
            <symbol id=s><rect width=9 height=9 fill=red>\
            <set attributeName=fill to=lime begin=0.5s /></rect></symbol></svg>";
        drawn_again(html, |_| {});
    }

    #[test]
    fn a_rule_for_what_is_not_displayed_changes() {
        let with = |style: &str| format!("<style id=css>{style}</style><div id=d>{GRADIENT}</div>");
        for (style, value) in [
            (".on .s { stop-color: lime }", "on"),
            (".on { --c: lime } .s { stop-color: var(--c, tan) }", "on"),
            (".on { color: lime } .s { stop-color: currentColor }", "on"),
        ] {
            drawn_again(&with(style), |doc| set(doc, "d", "class", value));
        }
        drawn_again(&with(".s { stop-color: var(--c, tan) }"), |doc| {
            set(doc, "d", "style", "--c: lime");
        });
        drawn_again(&with("b { color: red }"), |doc| {
            let sheet = doc.sheet_key_of(by_id(doc, "css")).unwrap();
            doc.stylesheet_insert_rule(sheet, &[], ".s { stop-color: lime }", 0)
                .unwrap();
        });
        // and for what is in the `<svg>` itself
        let own = "<style>.on .s { stop-color: lime } .s { stop-color: var(--c, tan) }</style>\
            <div id=d><svg width=9 height=9><defs><linearGradient id=g><stop class=s />\
            <stop offset=1 stop-color=blue /></linearGradient></defs>\
            <rect width=9 height=9 fill=url(#g) /></svg></div>";
        drawn_again(own, |doc| set(doc, "d", "class", "on"));
        drawn_again(own, |doc| set(doc, "d", "style", "--c: lime"));
    }

    #[test]
    fn a_shape_used_from_another_svg_changes() {
        for around in ["", "style=display:none"] {
            let html = format!(
                "<svg width=9 height=9 {around}><symbol id=y><path id=p d=\"M0 0h5v5\" /></symbol>\
                <text id=t>a</text><path id=q d=\"M0 9h99\" /><g><g id=u><use href=#y /></g></g></svg>\
                <div id=d><svg width=9 height=9><use href=#u /><use href=#t />\
                <text><textPath href=#q>abc</textPath></text></svg></div>"
            );
            drawn_again(&html, |doc| set(doc, "p", "d", "M0 0h7v7"));
            drawn_again(&html, |doc| set(doc, "p", "fill", "lime"));
            drawn_again(&html, |doc| set(doc, "q", "d", "M0 0v99"));
            drawn_again(&html, |doc| {
                let path = by_id(doc, "p");
                doc.mutate().remove_node(path);
            });
            drawn_again(&html, |doc| {
                let text = doc.nodes[by_id(doc, "t")].children[0];
                doc.mutate().set_node_text(text, "bcd");
            });
        }
    }

    #[test]
    fn another_element_gets_an_id_first() {
        let html = "<div id=d></div><svg width=9 height=9><symbol id=y><path d=\"M0 0h5v5\" /></symbol>\
            <use href=#y /></svg><svg width=9 height=9><symbol id=x><path d=\"M0 0h7v7\" /></symbol>\
            <use href=#y /></svg>";
        drawn_again(html, |doc| {
            let symbol = by_id(doc, "x");
            let place = by_id(doc, "d");
            doc.mutate().append_children(place, &[symbol]);
            set(doc, "x", "id", "y");
        });
    }

    #[test]
    fn what_no_svg_is_drawn_with_draws_none_again() {
        let mut doc = load(&format!("<div id=d>{GRADIENT}<p id=p>a</p></div>"));
        let kept = |doc: &BaseDocument| -> Vec<usize> {
            let svgs = doc.nodes.iter().filter_map(|(_, node)| {
                let ImageData::Svg(data) = node.element_data()?.image_data()? else {
                    return None;
                };
                Some(std::sync::Arc::as_ptr(data.as_inline()?) as usize)
            });
            svgs.collect()
        };
        let before = kept(&doc);
        assert_eq!(before.len(), 2);
        set(&mut doc, "p", "class", "a");
        set(&mut doc, "p", "id", "q");
        set(&mut doc, "d", "style", "opacity: 0.5");
        doc.resolve(1.0);
        assert_eq!(kept(&doc), before);
        // and nothing is kept of those that are gone
        let all = by_id(&doc, "d");
        doc.mutate().remove_and_drop_node(all);
        doc.resolve(2.0);
        let refs = &doc.svg_refs;
        assert!(refs.users.is_empty() && refs.by_id.is_empty() && refs.by_hidden.is_empty());
    }
}
