//! acrender: the document's base URL (HTML "document base URL"): its address, or what the `href` of
//! the first `<base href>` in tree order says from there. Every relative URL of the document (images,
//! sheets, `url()` in its own CSS, SVG files) is resolved from it; what is *in* the document, a link
//! of only a fragment, is told by its address.

use markup5ever::{local_name, ns};

use crate::BaseDocument;
use crate::node::Node;
use crate::traits::node_id::NodeId;
use crate::url::DocumentUrl;
use url::Url;

pub(crate) fn is_base(node: &Node) -> bool {
    node.element_data()
        .is_some_and(|el| el.name.ns == ns!(html) && el.name.local == local_name!("base"))
}

impl BaseDocument {
    /// The document is at `url` now
    pub fn set_document_url(&mut self, url: Url) {
        self.document_url = DocumentUrl::from(url);
        self.update_base_url();
    }

    /// Where the document is, which a `<base>` does not change
    pub fn document_url(&self) -> &Url {
        &self.document_url
    }

    /// `node_id`, a `<base>`, came into the document or left it
    pub(crate) fn base_element_moved(&mut self, node_id: NodeId, is_in: bool) {
        self.base_elements.retain(|&id| id != node_id);
        if is_in {
            self.base_elements.push(node_id);
        }
    }

    pub(crate) fn update_base_url(&mut self) {
        let url = self
            .first_base()
            .and_then(|href| self.document_url.resolve_relative(href))
            .filter(|url| !matches!(url.scheme(), "data" | "javascript"))
            .map_or_else(|| self.document_url.clone(), DocumentUrl::from);
        if url.as_str() != self.url.as_str() {
            self.url = url;
            self.acss.url.clear();
        }
    }

    fn first_base(&self) -> Option<&str> {
        let href = |id: NodeId| self.nodes.get(id)?.attr(local_name!("href"));
        self.base_elements
            .iter()
            .copied()
            .filter(|&id| href(id).is_some() && self.is_in_light_tree(id))
            .min_by(|&a, &b| self.tree_order(a, b))
            .and_then(href)
    }

    /// Whether `id` is in the document's own tree, not in a shadow tree of it
    pub(crate) fn is_in_light_tree(&self, id: NodeId) -> bool {
        self.tree_root(id) == self.root_node().id
    }
}

#[cfg(test)]
mod tests {
    use crate::{BaseDocument, DocumentConfig, qual_name};

    fn load(html: &str) -> BaseDocument {
        crate::test_html::load(
            html,
            DocumentConfig {
                base_url: Some("https://page.example/a/b.html".into()),
                ..DocumentConfig::default()
            },
        )
    }

    #[test]
    fn the_first_base_with_an_href_says_where_relative_urls_start() {
        let mut doc = load(
            "<!doctype html><head><base target=x><base id=one href=\"../c/\"><base id=two href=\"https://other.example/\"></head>",
        );
        let base = |doc: &BaseDocument| doc.base_url().to_string();
        assert_eq!(base(&doc), "https://page.example/c/");
        assert_eq!(doc.document_url().as_str(), "https://page.example/a/b.html");
        let [one, two] = ["one", "two"].map(|id| doc.get_element_by_id(id).unwrap());
        doc.mutate().set_attribute(one, qual_name!("href"), "d/");
        assert_eq!(base(&doc), "https://page.example/a/d/");
        doc.mutate().clear_attribute(one, qual_name!("href"));
        assert_eq!(base(&doc), "https://other.example/");
        for unusable in ["data:text/plain,x", "javascript:1", "http://["] {
            doc.mutate()
                .set_attribute(two, qual_name!("href"), unusable);
            assert_eq!(base(&doc), "https://page.example/a/b.html", "{unusable}");
        }
        doc.mutate().set_attribute(two, qual_name!("href"), "e/");
        doc.set_document_url("https://page.example/f/g".parse().unwrap());
        assert_eq!(base(&doc), "https://page.example/f/e/");
        doc.mutate().remove_node(two);
        assert_eq!(base(&doc), "https://page.example/f/g");
        let mut m = doc.mutate();
        let host = m.create_element(qual_name!("div", html), Vec::new());
        m.append_children(one, &[host]);
        let shadow = m.attach_shadow(host, false);
        m.append_children(shadow, &[two]);
        drop(m);
        assert_eq!(base(&doc), "https://page.example/f/g", "in a shadow tree");
    }
}
