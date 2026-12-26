//! acrender: the shadow tree of a `<details>` element, the browser's own
//! (<https://html.spec.whatwg.org/#the-details-and-summary-elements>): a slot for its first
//! `<summary>`, which has one of its own while there is none, and one for the rest, which pages
//! style as `::details-content` and whose contents are skipped while the element is closed.

use markup5ever::{local_name, ns};
use thin_vec::ThinVec;

use crate::node::Node;
use crate::traits::node_id::NodeId;
use crate::{Attribute, BaseDocument, qual_name};

/// The key of `STYLE` among the constructed sheets, away from those of the embedder
const SHEET: u32 = u32::MAX - 1;

const STYLE: &str = "summary { display: list-item; counter-increment: list-item 0; list-style: disclosure-closed inside; }
:host([open]) summary { list-style-type: disclosure-open; }";

const DEFAULT_SUMMARY: &str = "Details";

impl Node {
    pub(crate) fn is_details(&self) -> bool {
        self.element_data()
            .is_some_and(|e| e.name.local == local_name!("details") && e.name.ns == ns!(html))
    }

    fn is_summary(&self) -> bool {
        self.element_data()
            .is_some_and(|e| e.name.local == local_name!("summary") && e.name.ns == ns!(html))
    }
}

impl BaseDocument {
    /// Gives a `<details>` that came into the document its shadow tree
    pub(crate) fn attach_details_tree(&mut self, details: NodeId) {
        if self.nodes[details].shadow_root().is_some() {
            return;
        }
        let root = self.attach_shadow(details, false);
        self.nodes[root].set_own_shadow_root();
        let mut mutator = self.mutate();
        let summary = mutator.create_element(qual_name!("slot", html), Vec::new());
        let part = Attribute {
            name: qual_name!("part"),
            value: "::details-content".into(),
        };
        let content = mutator.create_element(qual_name!("slot", html), vec![part]);
        mutator.append_children(root, &[summary, content]);
    }

    /// The first `<summary>` of a `<details>` and everything else in it, for its two slots
    pub(crate) fn details_slottables(&self, details: NodeId) -> Vec<ThinVec<NodeId>> {
        let children = self.nodes[details].dom_children().iter().copied();
        let mut slottables = children.filter(|&child| self.nodes[child].is_slottable());
        let mut content = ThinVec::new();
        for child in slottables.by_ref() {
            if self.nodes[child].is_summary() {
                content.extend(slottables);
                return vec![ThinVec::from([child].as_slice()), content];
            }
            content.push(child);
        }
        vec![ThinVec::new(), content]
    }

    /// Makes the summary a `<details>` without one shows, in `slot`, its first
    pub(crate) fn fill_in_summary(&mut self, details: NodeId, slot: NodeId) {
        if !self.nodes[slot].dom_children().is_empty() {
            return;
        }
        let mut mutator = self.mutate();
        let summary = mutator.create_element(qual_name!("summary", html), Vec::new());
        let text = mutator.create_text_node(DEFAULT_SUMMARY);
        mutator.append_children(summary, &[text]);
        mutator.append_children(slot, &[summary]);
        drop(mutator);
        self.set_constructed_sheet(SHEET, STYLE, "", false, None);
        self.set_adopted_sheets(Some(details), &[SHEET]);
    }

    /// The summary the browser made for a `<details>` that has none
    pub fn default_summary(&self, details: NodeId) -> Option<NodeId> {
        let node = self.get_node(details).filter(|node| node.is_details())?;
        let slot = self.get_node(*self.get_node(node.shadow_root()?)?.dom_children().first()?)?;
        slot.assigned_nodes()
            .is_none()
            .then(|| slot.dom_children().first().copied())?
    }

    /// The box of the content of a `<details>`, which pages style as `::details-content`
    pub fn details_content(&self, details: NodeId) -> Option<NodeId> {
        let node = self.get_node(details).filter(|node| node.is_details())?;
        self.get_node(node.shadow_root()?)?
            .dom_children()
            .get(1)
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use crate::config::DocumentConfig;
    use crate::traits::node_id::NodeId;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, qual_name};

    fn load(html: &str) -> BaseDocument {
        let html = format!("<style>body {{ margin: 0; font: 10px/20px sans-serif }}</style>{html}");
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.get_element_by_id(id).unwrap()
    }

    fn height(doc: &BaseDocument, id: &str) -> f32 {
        doc.get_node(by_id(doc, id))
            .unwrap()
            .final_layout()
            .size
            .height
    }

    #[test]
    fn a_closed_element_shows_its_summary_only() {
        let mut doc = load(
            "<details id=a><summary>s</summary>text<b id=b>b</b><div>d</div></details>
             <details id=c>text</details>
             <details id=e><div>one</div><summary id=s>s</summary><summary>t</summary></details>",
        );
        assert_eq!(
            (height(&doc, "a"), height(&doc, "c"), height(&doc, "e")),
            (20.0, 20.0, 20.0)
        );
        assert!(doc.get_node(by_id(&doc, "b")).unwrap().is_skipped());
        assert!(!doc.get_node(by_id(&doc, "s")).unwrap().is_skipped());
        for id in ["a", "c", "e"] {
            let id = by_id(&doc, id);
            doc.mutate().set_attribute(id, qual_name!("open"), "");
        }
        doc.resolve(0.0);
        assert_eq!(
            (height(&doc, "a"), height(&doc, "c"), height(&doc, "e")),
            (60.0, 40.0, 60.0)
        );
        assert!(!doc.get_node(by_id(&doc, "b")).unwrap().is_skipped());
    }

    #[test]
    fn the_first_summary_is_the_one_there_is_now() {
        let mut doc = load("<details id=a>text</details>");
        let a = by_id(&doc, "a");
        assert!(doc.default_summary(a).is_some());
        let mut m = doc.mutate();
        let summary = m.create_element(qual_name!("summary", html), Vec::new());
        let line = m.create_element(qual_name!("br", html), Vec::new());
        let text = m.create_text_node("s");
        m.append_children(summary, &[line, text]);
        m.append_children(a, &[summary]);
        drop(m);
        doc.resolve(0.0);
        assert!(doc.default_summary(a).is_none());
        assert_eq!(height(&doc, "a"), 40.0);
        doc.mutate().remove_node(summary);
        doc.resolve(0.0);
        assert!(doc.default_summary(a).is_some());
        assert_eq!(height(&doc, "a"), 20.0);
        assert!(doc.take_slot_changes().is_empty());
    }

    #[test]
    fn elements_in_closed_elements_have_styles() {
        let mut doc = load(
            "<details id=a><summary>s</summary><details id=b><summary id=c>s</summary><div id=d>a<b id=e>t</b></div></details></details>",
        );
        for id in ["b", "c", "d", "e"] {
            let node = doc.get_node(by_id(&doc, id)).unwrap();
            assert!(node.style().is_some() && node.is_skipped(), "{id}");
        }
        for id in ["a", "b"] {
            let id = by_id(&doc, id);
            doc.mutate().set_attribute(id, qual_name!("open"), "");
        }
        doc.resolve(0.0);
        assert_eq!((height(&doc, "a"), height(&doc, "b")), (60.0, 40.0));
    }

    #[test]
    fn pages_style_the_content() {
        let doc = load(
            "<style>#a::details-content { padding: 5px } #b::details-content { content-visibility: visible }</style>
             <details id=a open><summary>s</summary>text</details><details id=b><summary>s</summary>text</details>",
        );
        assert_eq!((height(&doc, "a"), height(&doc, "b")), (50.0, 40.0));
        let content = doc.details_content(by_id(&doc, "a")).unwrap();
        assert_eq!(
            doc.get_node(content).unwrap().final_layout().size.height,
            30.0
        );
    }
}
