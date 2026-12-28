//! acrender: the language of what has none of its own or above it: the pragma-set default language
//! (<https://html.spec.whatwg.org/#attr-meta-http-equiv-content-language>), or the `Content-Language` the document came
//! with. `:lang()`, the fonts of a script, hyphens, line breaks and quotation marks go by it.

use crate::layout::damage::ALL_DAMAGE;
use crate::{BaseDocument, NodeId};
use markup5ever::{LocalName, local_name, ns};

/// The language that the value of `Content-Language` names; one with several names none
pub fn content_language(value: &str) -> Option<&str> {
    let one = Some(value).filter(|value| !value.contains(','));
    one.and_then(|value| value.split_ascii_whitespace().next())
}

pub(crate) fn may_name_language(name: &LocalName) -> bool {
    *name == local_name!("content") || *name == local_name!("http-equiv")
}

impl BaseDocument {
    /// The language of the document, for what says none itself
    pub fn set_page_language(&mut self, language: &str) {
        if self.nodes.page_language.as_deref() == Some(language) {
            return;
        }
        self.note_language(language);
        self.nodes.page_language = Some(language.to_owned());
        self.acss.engine.get_mut().default_language_changed();
        self.note_generated_all();
        if let Some(root) = self.try_root_element().map(|root| root.id) {
            self.nodes[root].insert_damage(ALL_DAMAGE);
        }
    }

    /// `node` came into the document, or an attribute of it changed: a `<meta>` may name the language
    pub(crate) fn note_page_language(&mut self, node: NodeId) {
        let data = self.nodes.get(node).filter(|n| n.flags.is_in_document());
        let Some(data) = data.and_then(|n| n.element_data()) else {
            return;
        };
        let is_meta = data.name.ns == ns!(html) && data.name.local == local_name!("meta");
        let pragma = data.attr(local_name!("http-equiv"));
        if !is_meta || !pragma.is_some_and(|name| name.eq_ignore_ascii_case("content-language")) {
            return;
        }
        let named = data.attr(local_name!("content")).and_then(content_language);
        if let Some(language) = named.map(str::to_owned) {
            self.set_page_language(&language);
        }
    }
}

#[cfg(test)]
mod tests {
    fn width(html: &str) -> f32 {
        let mut doc = crate::test_html::load(html, Default::default());
        doc.resolve(0.0);
        let id = doc.query_selector("#x").unwrap().unwrap();
        doc.nodes[id].final_layout().size.width
    }

    #[test]
    fn a_meta_names_the_language_of_what_has_none() {
        let page = |meta: &str, more: &str| {
            width(&format!(
                "{meta}<style>div {{ width: 10px }} div:lang(ja) {{ width: 20px }}</style><div id=x {more}>a</div>"
            ))
        };
        let japanese = "<meta http-equiv=Content-Language content=' ja-JP x'>";
        assert_eq!(page("", ""), 10.0);
        assert_eq!(page(japanese, ""), 20.0);
        assert_eq!(page(japanese, "lang=en"), 10.0);
        assert_eq!(
            page("<meta http-equiv=content-language content='ja, en'>", ""),
            10.0
        );
    }

    #[test]
    fn a_page_may_name_its_language_late() {
        let page = "<style>div { width: 10px } div:lang(ja) { width: 20px }</style><meta id=m http-equiv=content-language>\
             <div id=x>a</div>";
        let mut doc = crate::test_html::load(page, Default::default());
        doc.resolve(0.0);
        let [meta, x] = ["#m", "#x"].map(|id| doc.query_selector(id).unwrap().unwrap());
        doc.mutate()
            .set_attribute(meta, crate::qual_name!("content"), "ja");
        doc.resolve(0.0);
        assert_eq!(doc.nodes[x].final_layout().size.width, 20.0);
        assert_eq!(doc.nodes[x].declared_language(), Some("ja"));
    }
}
