//! acrender: the color schemes the page says it supports, `<meta name="color-scheme">` (HTML "page's supported
//! color schemes"): what `color-scheme: normal` uses, and what the page is painted on.

use acde_scene::peniko::Color;
use acss::values::PageColorSchemes;
use markup5ever::{local_name, ns};

use crate::device::DeviceChanges;
use crate::{BaseDocument, Node, NodeId};

/// What Chrome 159 paints a page on that uses a dark color scheme
const DARK_BASE: Color = Color::from_rgb8(18, 18, 18);

pub(crate) fn is_meta(node: &Node) -> bool {
    node.element_data()
        .is_some_and(|el| el.name.ns == ns!(html) && el.name.local == local_name!("meta"))
}

impl BaseDocument {
    /// `node_id`, a `<meta>`, came into the document or left it
    pub(crate) fn meta_element_moved(&mut self, node_id: NodeId, is_in: bool) {
        self.meta_elements.retain(|&id| id != node_id);
        if is_in {
            self.meta_elements.push(node_id);
        }
    }

    /// A `<meta>` came, went or says something else now
    pub(crate) fn update_page_schemes(&mut self) {
        let schemes = self.schemes_of_metas();
        if self.page_schemes != schemes {
            self.page_schemes = schemes;
            self.queue_device_changes(DeviceChanges::COLOR_SCHEME);
        }
    }

    fn schemes_of_metas(&self) -> PageColorSchemes {
        let says = |id: NodeId| {
            let node = self.nodes.get(id)?;
            let name = node.attr(local_name!("name"))?;
            let content = node.attr(local_name!("content"))?;
            let is_said = name.eq_ignore_ascii_case("color-scheme") && self.is_in_light_tree(id);
            PageColorSchemes::from_meta(content).filter(|_| is_said)
        };
        let metas = self.meta_elements.iter();
        metas
            .filter_map(|&id| Some((id, says(id)?)))
            .min_by(|&(a, _), &(b, _)| self.tree_order(a, b))
            .map_or_else(PageColorSchemes::default, |(_, schemes)| schemes)
    }

    /// Whether the page itself uses a dark color scheme
    pub fn is_page_dark(&self) -> bool {
        (self.try_root_element())
            .and_then(Node::style)
            .is_some_and(|style| style.uses_dark_scheme())
    }

    /// What the page is painted on, where its host shows no more through it
    pub fn set_page_base(&mut self, base: Option<Color>) {
        self.page_base = base;
    }

    /// What is under the page (see [`Self::set_page_base`]): of a dark one a dark color, whatever its
    /// host painted
    pub fn page_base(&self) -> Option<Color> {
        self.page_base
            .map(|base| if self.is_page_dark() { DARK_BASE } else { base })
    }
}

#[cfg(test)]
mod tests {
    use acde_scene::peniko::Color;

    use super::DARK_BASE;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, qual_name};

    fn load(html: &str, prefers: ColorScheme) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(200, 200, 1.0, prefers)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn is_dark(doc: &mut BaseDocument) -> bool {
        doc.resolve(0.0);
        let text = |doc: &BaseDocument| {
            let style = doc.try_root_element()?.style()?;
            Some(style.groups.color().c0)
        };
        let is_dark = doc.is_page_dark();
        assert_eq!(text(doc), Some(f32::from(u8::from(is_dark))));
        is_dark
    }

    #[test]
    fn the_first_meta_that_names_color_schemes_says_what_normal_uses() {
        for (metas, light, dark) in [
            ("", false, false),
            ("<meta name=color-scheme content=dark>", true, true),
            ("<meta name=Color-Scheme content='light dark'>", false, true),
            (
                "<meta name=color-scheme content='only light'>",
                false,
                false,
            ),
            (
                "<meta name=color-scheme content=normal><meta name=color-scheme content=dark>",
                false,
                false,
            ),
            (
                "<meta name=color-scheme><meta name=color-scheme content=',,no'><meta name=color-scheme content=dark>",
                true,
                true,
            ),
            ("<meta name=viewport content=dark>", false, false),
            (
                "<style>:root { color-scheme: light }</style><meta name=color-scheme content=dark>",
                false,
                false,
            ),
        ] {
            assert_eq!(
                is_dark(&mut load(metas, ColorScheme::Light)),
                light,
                "{metas}, light preferred"
            );
            assert_eq!(
                is_dark(&mut load(metas, ColorScheme::Dark)),
                dark,
                "{metas}, dark preferred"
            );
        }
    }

    #[test]
    fn a_meta_counts_while_it_is_in_the_page_and_as_it_is_now() {
        let mut doc = load(
            "<meta id=m name=color-scheme content=dark><p id=p>",
            ColorScheme::Light,
        );
        let meta = doc.get_element_by_id("m").unwrap();
        let p = doc.get_element_by_id("p").unwrap();
        assert!(is_dark(&mut doc));
        doc.mutate()
            .set_attribute(meta, qual_name!("content"), "light");
        assert!(!is_dark(&mut doc));
        doc.mutate()
            .set_attribute(meta, qual_name!("content"), "dark");
        assert!(is_dark(&mut doc));
        doc.mutate().clear_attribute(meta, qual_name!("name"));
        assert!(!is_dark(&mut doc));
        doc.mutate()
            .set_attribute(meta, qual_name!("name"), "color-scheme");
        doc.mutate().append_children(p, &[meta]);
        assert!(is_dark(&mut doc), "in the body too");
        let mut m = doc.mutate();
        let shadow = m.attach_shadow(p, false);
        m.append_children(shadow, &[meta]);
        drop(m);
        assert!(!is_dark(&mut doc), "not in a shadow tree");
        doc.mutate().append_children(p, &[meta]);
        assert!(is_dark(&mut doc));
        doc.mutate().remove_node(p);
        assert!(!is_dark(&mut doc));
    }

    #[test]
    fn a_dark_page_is_on_a_dark_color_where_its_host_paints_one() {
        let mut doc = load("<meta name=color-scheme content=dark>", ColorScheme::Light);
        assert_eq!(
            doc.page_base(),
            None,
            "what is behind the window shows through"
        );
        doc.set_page_base(Some(Color::WHITE));
        assert_eq!(doc.page_base(), Some(DARK_BASE));
        let mut doc = load("<p>", ColorScheme::Dark);
        doc.set_page_base(Some(Color::WHITE));
        assert_eq!(doc.page_base(), Some(Color::WHITE));
    }
}
