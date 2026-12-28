//! The selector APIs (`querySelector`, `matches`, `closest`…), answered by acss's selector
//! matching, and the id map behind `getElementById`.

use crate::traits::node_id::NodeId;
use smallvec::SmallVec;

use crate::BaseDocument;
use crate::acss_sync::Facts;

/// A selector list that does not parse
pub use acss::InvalidSelector;

fn acss_id(node: NodeId) -> acss::NodeId {
    acss::NodeId::from_u64(node.as_u64())
}

pub(crate) fn document_id(node: acss::NodeId) -> NodeId {
    NodeId::from_u64(node.as_u64())
}

impl BaseDocument {
    /// Find the node with the specified id attribute (if one exists).
    /// If multiple nodes have the same id, the first in tree order is returned.
    pub fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        self.get_element_by_id_near(self.root_node_id, id)
    }

    /// acrender: the first element with the id `id` in the tree `node` is in: the document's, or a
    /// shadow tree in it
    pub fn get_element_by_id_near(&self, node: NodeId, id: &str) -> Option<NodeId> {
        self.first_in_tree_of(node, self.nodes_to_id.get(id)?)
    }

    /// acrender: the first of `candidates` that is in the tree `node` is in
    fn first_in_tree_of(&self, node: NodeId, candidates: &[NodeId]) -> Option<NodeId> {
        let near: SmallVec<[NodeId; 4]> = candidates
            .iter()
            .copied()
            .filter(|&candidate| self.in_same_tree(candidate, node))
            .collect();
        match near.as_slice() {
            [] => None,
            [node_id] => Some(*node_id),
            candidates => self.first_in_tree_order(self.tree_root(node), candidates),
        }
    }

    /// Find the first of `candidates` in tree order
    fn first_in_tree_order(&self, top: NodeId, candidates: &[NodeId]) -> Option<NodeId> {
        let mut stack = vec![top];
        while let Some(node_id) = stack.pop() {
            if candidates.contains(&node_id) {
                return Some(node_id);
            }
            stack.extend(self.nodes[node_id].dom_children().iter().rev().copied());
        }
        None
    }

    /// Add a node to the id-to-node map
    pub(crate) fn add_to_id_map(&mut self, id: &str, node_id: NodeId) {
        if id.is_empty() {
            return;
        }
        let node_ids = self.nodes_to_id.entry(id.to_string()).or_default();
        if !node_ids.contains(&node_id) {
            node_ids.push(node_id);
            #[cfg(feature = "svg")]
            {
                self.svg_refs.touch_id(id);
                self.svg_animation_ids_changed();
            }
        }
    }

    /// Remove a node from the id-to-node map
    pub(crate) fn remove_from_id_map(&mut self, id: &str, node_id: NodeId) {
        if let Some(node_ids) = self.nodes_to_id.get_mut(id) {
            node_ids.retain(|nid| *nid != node_id);
            if node_ids.is_empty() {
                self.nodes_to_id.remove(id);
            }
            #[cfg(feature = "svg")]
            {
                self.svg_refs.touch_id(id);
                self.svg_animation_ids_changed();
            }
        }
    }

    /// acrender: the element a window named property `name` stands for (HTML "named access on
    /// the Window object"): the first in tree order of the connected elements whose id is `name`
    /// and the connected `embed`, `form`, `img` and `object` elements whose name is `name`
    pub fn named_element(&self, name: &str) -> Option<NodeId> {
        if name.is_empty() {
            return None;
        }
        let ids = self
            .nodes_to_id
            .get(name)
            .map(SmallVec::as_slice)
            .unwrap_or_default();
        let names = self
            .nodes_to_name
            .get(name)
            .map(SmallVec::as_slice)
            .unwrap_or_default();
        let candidates: SmallVec<[NodeId; 4]> = ids.iter().chain(names).copied().collect();
        self.first_in_tree_of(self.root_node_id, &candidates)
    }

    /// acrender: add a node to the window-name map
    pub(crate) fn add_to_name_map(&mut self, name: &str, node_id: NodeId) {
        if name.is_empty() {
            return;
        }
        let node_ids = self.nodes_to_name.entry(name.to_string()).or_default();
        if !node_ids.contains(&node_id) {
            node_ids.push(node_id);
        }
    }

    /// acrender: remove a node from the window-name map
    pub(crate) fn remove_from_name_map(&mut self, name: &str, node_id: NodeId) {
        if let Some(node_ids) = self.nodes_to_name.get_mut(name) {
            node_ids.retain(|nid| *nid != node_id);
            if node_ids.is_empty() {
                self.nodes_to_name.remove(name);
            }
        }
    }

    /// Find the first node that matches the selector specified as a string
    /// Returns:
    ///   - Err(_) if parsing the selector fails
    ///   - Ok(None) if nothing matches
    ///   - Ok(Some(node_id)) with the first node ID that matches if one is found
    pub fn query_selector(&self, selector: &str) -> Result<Option<NodeId>, InvalidSelector> {
        self.query_selector_in(self.root_node_id, selector)
    }

    /// Find the first descendant of `scope` that matches the selector specified
    /// as a string.
    ///
    /// The scope node itself is never matched. Selector parts may match nodes
    /// outside the scope while evaluating relationships between descendants.
    ///
    /// Returns:
    ///   - `Err(_)` if parsing the selector fails
    ///   - `Ok(None)` if nothing matches
    ///   - `Ok(Some(node_id))` with the first matching descendant ID otherwise
    pub fn query_selector_in(
        &self,
        scope: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, InvalidSelector> {
        let (roots, scope) = self.query_roots(scope);
        let found =
            self.acss
                .engine
                .borrow_mut()
                .query_first(&Facts(self), &roots, scope, selector)?;
        Ok(found.map(document_id))
    }

    /// Find all nodes that match the selector specified as a string
    /// Returns:
    ///   - `Err(_)` if parsing the selector fails
    ///   - `Ok(SmallVec<usize>)` with all matching nodes otherwise
    pub fn query_selector_all(
        &self,
        selector: &str,
    ) -> Result<SmallVec<[NodeId; 32]>, InvalidSelector> {
        self.query_selector_all_in(self.root_node_id, selector)
    }

    /// Find all descendants of `scope` that match the selector specified as a
    /// string, in tree order.
    ///
    /// The scope node itself is never matched. Selector parts may match nodes
    /// outside the scope while evaluating relationships between descendants.
    ///
    /// Returns:
    ///   - `Err(_)` if parsing the selector fails
    ///   - `Ok(_)` with all matching descendant IDs otherwise
    pub fn query_selector_all_in(
        &self,
        scope: NodeId,
        selector: &str,
    ) -> Result<SmallVec<[NodeId; 32]>, InvalidSelector> {
        let (roots, scope) = self.query_roots(scope);
        let found =
            self.acss
                .engine
                .borrow_mut()
                .query_all(&Facts(self), &roots, scope, selector)?;
        Ok(found.into_iter().map(document_id).collect())
    }

    /// The element children of `scope` (whose subtrees are searched, in tree order) and the
    /// element `:scope` matches (none for a document: `:scope` is then the root element)
    fn query_roots(&self, scope: NodeId) -> (Vec<acss::NodeId>, Option<acss::NodeId>) {
        let Some(node) = self.nodes.get(scope) else {
            return (Vec::new(), None);
        };
        let roots = node
            .dom_children()
            .iter()
            .filter(|&&child| self.nodes[child].is_element())
            .map(|&child| acss_id(child))
            .collect();
        let is_scope = node.is_element() && node.shadow_host().is_none();
        (roots, is_scope.then(|| acss_id(scope)))
    }

    /// Test whether the node identified by `node_id` matches the selector
    /// specified as a string.
    ///
    /// Non-element nodes never match.
    pub fn matches_selector(
        &self,
        node_id: NodeId,
        selector: &str,
    ) -> Result<bool, InvalidSelector> {
        let mut engine = self.acss.engine.borrow_mut();
        // a selector that does not parse is an error even on a node that cannot match
        let matches = engine.matches(&Facts(self), acss_id(node_id), selector)?;
        Ok(matches && self.nodes.get(node_id).is_some_and(|n| n.is_element()))
    }

    /// Find the closest matching element at or above the node identified by
    /// `node_id`.
    ///
    /// Non-element nodes never match and return `None`.
    pub fn closest(
        &self,
        node_id: NodeId,
        selector: &str,
    ) -> Result<Option<NodeId>, InvalidSelector> {
        let mut engine = self.acss.engine.borrow_mut();
        let found = engine.closest(&Facts(self), acss_id(node_id), selector)?;
        let is_element = self.nodes.get(node_id).is_some_and(|n| n.is_element());
        Ok(found.filter(|_| is_element).map(document_id))
    }
}

/// acrender: whether an element's `name` attribute makes it a window named property (HTML:
/// `embed`, `form`, `img` and `object` in the HTML namespace)
pub(crate) fn names_window(node: &crate::node::Node) -> bool {
    node.element_data().is_some_and(|e| {
        e.name.ns == markup5ever::ns!(html)
            && matches!(
                e.name.local,
                markup5ever::local_name!("embed")
                    | markup5ever::local_name!("form")
                    | markup5ever::local_name!("img")
                    | markup5ever::local_name!("object")
            )
    })
}

/// acrender: the name an element is a window named property by, if any
pub(crate) fn window_name(node: &crate::node::Node) -> Option<String> {
    if !names_window(node) {
        return None;
    }
    node.attr(markup5ever::local_name!("name"))
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn page() -> BaseDocument {
        crate::test_html::load(
            "<div id=outer class=box><section id=scope><p id=a class='x y'>a</p><div><p id=b class=x>b</p></div></section></div>",
            DocumentConfig::default(),
        )
    }

    fn ids(doc: &BaseDocument, found: &[NodeId]) -> Vec<String> {
        found
            .iter()
            .map(|&n| {
                doc.nodes[n]
                    .attr(markup5ever::local_name!("id"))
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn queries_search_below_the_scope_and_match_across_it() {
        let doc = page();
        let scope = doc.get_element_by_id("scope").unwrap();
        let all = doc.query_selector_all_in(scope, "p").unwrap();
        assert_eq!(ids(&doc, &all), ["a", "b"]);
        // the scope itself never matches, but ancestors outside it take part in combinators
        assert_eq!(doc.query_selector_in(scope, "section").unwrap(), None);
        assert_eq!(
            ids(&doc, &doc.query_selector_all_in(scope, ".box p.x").unwrap()),
            ["a", "b"]
        );
        assert_eq!(
            ids(
                &doc,
                &doc.query_selector_all_in(scope, ":scope > p").unwrap()
            ),
            ["a"]
        );
        let first = doc.query_selector("p.x.y").unwrap();
        assert_eq!(ids(&doc, &first.into_iter().collect::<Vec<_>>()), ["a"]);
        assert!(doc.query_selector("p[").is_err());
    }

    #[test]
    fn matches_and_closest() {
        let doc = page();
        let b = doc.get_element_by_id("b").unwrap();
        assert!(doc.matches_selector(b, "section p").unwrap());
        assert!(!doc.matches_selector(b, ":scope > p.y").unwrap());
        let closest = doc.closest(b, ".box").unwrap();
        assert_eq!(closest, doc.get_element_by_id("outer"));
        assert_eq!(doc.closest(b, "p").unwrap(), Some(b));
        let text = doc.nodes[b].children[0];
        assert!(!doc.matches_selector(text, "*").unwrap());
        assert_eq!(doc.closest(text, "*").unwrap(), None);
        assert!(doc.matches_selector(b, "p >").is_err());
    }

    #[test]
    fn detached_subtrees_are_searched_too() {
        let mut doc = page();
        let (root, leaf) = {
            let mut m = doc.mutate();
            let root = m.create_element(crate::qual_name!("div", html), vec![]);
            let leaf = m.create_element(
                crate::qual_name!("span", html),
                vec![crate::Attribute {
                    name: crate::qual_name!("class"),
                    value: "k".into(),
                }],
            );
            m.append_children(root, &[leaf]);
            (root, leaf)
        };
        assert_eq!(doc.query_selector_in(root, ".k").unwrap(), Some(leaf));
        assert_eq!(
            doc.query_selector(".k").unwrap(),
            None,
            "not in the document"
        );
    }
}
