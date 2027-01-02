//! acrender: the referrer policy the page gives itself, `<meta name="referrer">` (HTML "standard metadata names")

use markup5ever::local_name;

use crate::net::referrer_policy;
use crate::{BaseDocument, NodeId};

impl BaseDocument {
    /// The policy the last `<meta name=referrer>` said that came into the document or was changed. One that says
    /// none, or leaves, changes nothing.
    pub fn meta_referrer_policy(&self) -> Option<&'static str> {
        self.meta_referrer_policy
    }

    /// `node_id`, a `<meta>`, came into the document or says something else now
    pub(crate) fn read_referrer_meta(&mut self, node_id: NodeId) {
        let node = &self.nodes[node_id];
        let is_referrer = node
            .attr(local_name!("name"))
            .is_some_and(|name| name.eq_ignore_ascii_case("referrer"));
        if !is_referrer || !self.is_in_light_tree(node_id) {
            return;
        }
        let content = node.attr(local_name!("content")).unwrap_or_default();
        let policy = match content.to_ascii_lowercase().as_str() {
            "never" => "no-referrer",
            "default" => "strict-origin-when-cross-origin",
            "always" => "unsafe-url",
            "origin-when-crossorigin" => "origin-when-cross-origin",
            _ => referrer_policy(Some(content)),
        };
        if !policy.is_empty() {
            self.meta_referrer_policy = Some(policy);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{BaseDocument, DocumentConfig, NodeId, qual_name};

    #[test]
    fn the_last_meta_that_names_a_referrer_policy_says_it() {
        for (html, policy) in [
            ("", None),
            (
                "<meta name=referrer content=no-referrer>",
                Some("no-referrer"),
            ),
            ("<meta name=Referrer content=NEVER>", Some("no-referrer")),
            ("<meta name=referrer content=always>", Some("unsafe-url")),
            (
                "<meta name=referrer content=default>",
                Some("strict-origin-when-cross-origin"),
            ),
            (
                "<meta name=referrer content=origin-when-crossorigin>",
                Some("origin-when-cross-origin"),
            ),
            (
                "<meta name=referrer content=origin><body><meta name=referrer content=unsafe-url>",
                Some("unsafe-url"),
            ),
            (
                "<meta name=referrer content=origin><meta name=referrer content=bogus><meta name=referrer>",
                Some("origin"),
            ),
            ("<meta name=referrer content='no-referrer, origin'>", None),
            ("<meta name=referrer content=' origin'>", None),
            ("<meta name=viewport content=origin>", None),
        ] {
            let doc = crate::test_html::load(html, DocumentConfig::default());
            assert_eq!(doc.meta_referrer_policy(), policy, "{html}");
        }
    }

    #[test]
    fn a_meta_that_changes_says_its_policy_and_one_that_leaves_says_nothing() {
        let mut doc = crate::test_html::load("<div id=d></div>", DocumentConfig::default());
        let root = doc.query_selector("#d").unwrap().unwrap();
        let add = |doc: &mut BaseDocument, content: &str| -> NodeId {
            let mut mutator = doc.mutate();
            let meta = mutator.create_element(qual_name!("meta", html), vec![]);
            mutator.set_attribute(meta, qual_name!("name"), "referrer");
            mutator.set_attribute(meta, qual_name!("content"), content);
            mutator.append_children(root, &[meta]);
            meta
        };
        let first = add(&mut doc, "origin");
        assert_eq!(doc.meta_referrer_policy(), Some("origin"));
        let second = add(&mut doc, "no-referrer");
        assert_eq!(doc.meta_referrer_policy(), Some("no-referrer"));
        let content = qual_name!("content");
        doc.mutate()
            .set_attribute(first, content.clone(), "unsafe-url");
        assert_eq!(doc.meta_referrer_policy(), Some("unsafe-url"));
        doc.mutate().clear_attribute(first, content);
        doc.mutate().remove_node(first);
        doc.mutate().remove_node(second);
        assert_eq!(doc.meta_referrer_policy(), Some("unsafe-url"));
    }
}
