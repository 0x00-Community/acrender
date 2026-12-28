//! acrender: an image that `content` puts in place of what is in an element (css-content-3 §2.1): the element is laid
//! out and painted as an `<img>` of it. As in Chrome, `content` says nothing of the elements that are replaced
//! themselves, but for `<img>`, nor of form controls, but for image buttons.

use acss::ComputedStyle;
use acss::values::content::{ContentOf, ItemOf};
use acss::values::image::{ComputedImage, ImageOf};
use markup5ever::{local_name, ns};

use super::damage::ALL_DAMAGE;
use crate::generated::GeneratedImage;
use crate::node::ContentImage;
use crate::node::ElementData;
use crate::util::ImageType;
use crate::{BaseDocument, NodeId};

/// The image that an element is to show, loaded from where or drawn
enum Wanted {
    Loaded(url::Url, f64),
    Drawn(ComputedImage),
}

/// The one image that is the whole `content`
fn image_of(style: &ComputedStyle) -> Option<&ComputedImage> {
    match style.groups.content() {
        ContentOf::Items(items, _) => match &items[..] {
            [ItemOf::Image(ImageOf::CrossFade(_) | ImageOf::None)] => None,
            [ItemOf::Image(image)] => Some(image),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn puts_one(style: &ComputedStyle) -> bool {
    image_of(style).is_some()
}

/// Whether `content` has a say in what `element` shows
fn may_be_replaced(element: &ElementData) -> bool {
    let control = element.name.local == local_name!("input") && !element.is_image_button();
    element.name.ns == ns!(html)
        && !control
        && !matches!(
            element.name.local,
            local_name!("audio")
                | local_name!("button")
                | local_name!("canvas")
                | local_name!("embed")
                | local_name!("fieldset")
                | local_name!("iframe")
                | local_name!("meter")
                | local_name!("object")
                | local_name!("progress")
                | local_name!("select")
                | local_name!("textarea")
                | local_name!("video")
        )
}

impl BaseDocument {
    /// Gives the elements whose `content` may be another image than before the one it is now
    pub(crate) fn update_content_images(&mut self) {
        let mut nodes = std::mem::take(&mut self.pending_content_images);
        nodes.sort_unstable();
        nodes.dedup();
        for node in nodes {
            self.update_content_image(node);
        }
    }

    fn update_content_image(&mut self, node_id: NodeId) {
        let Some(node) = self.nodes.get(node_id).filter(|node| !node.is_anonymous()) else {
            return;
        };
        let Some(element) = node.element_data().filter(|e| may_be_replaced(e)) else {
            return;
        };
        let image = node.style().and_then(|style| image_of(style));
        let wanted = image.and_then(|image| {
            Some(match self.generated_image(image)? {
                GeneratedImage::Loaded { url, density } => {
                    Wanted::Loaded(url::Url::parse(&url).ok()?, f64::from(density))
                }
                GeneratedImage::Drawn(image) => Wanted::Drawn(image),
            })
        });
        let known = element.content_image.as_deref();
        let same = match (&wanted, known) {
            (
                Some(Wanted::Loaded(url, density)),
                Some(ContentImage::Loaded {
                    resource,
                    density: known,
                }),
            ) => *resource.url == *url && known == density,
            (Some(Wanted::Drawn(image)), Some(ContentImage::Drawn(known))) => image == known,
            (wanted, known) => wanted.is_none() && known.is_none(),
        };
        if same {
            return;
        }
        let image = wanted.map(|wanted| {
            Box::new(match wanted {
                Wanted::Loaded(url, density) => ContentImage::Loaded {
                    resource: self.css_image(url, (node_id, ImageType::Content)),
                    density,
                },
                Wanted::Drawn(image) => ContentImage::Drawn(image),
            })
        });
        if let Some(element) = self.nodes[node_id].element_data_mut() {
            element.content_image = image;
        }
        self.content_image_answered(node_id);
        self.note_moving_images(node_id);
    }

    /// The image that is in place of what is in `node` came, or will not
    pub(crate) fn content_image_answered(&mut self, node: NodeId) {
        let Some(node) = self.nodes.get_mut(node) else {
            return;
        };
        if let Some(element) = node.element_data_mut() {
            element.repaint();
        }
        node.clear_layout_cache();
        node.insert_damage(ALL_DAMAGE);
    }
}

#[cfg(all(test, feature = "svg"))]
mod tests {
    use std::sync::Arc;

    use crate::moving::tests::Data;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    /// 30 x 10
    const WIDE: &str = "url(\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='30' height='10'/>\")";
    /// 5 x 20
    const TALL: &str =
        "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='5' height='20'/>";

    fn page(html: &str) -> BaseDocument {
        let mut doc = test_html::load(
            html,
            DocumentConfig {
                viewport: Some(Viewport::new(200, 100, 1.0, ColorScheme::Light)),
                net_provider: Some(Arc::new(Data)),
                base_url: Some("https://page.example/".into()),
                ..DocumentConfig::default()
            },
        );
        settle(&mut doc);
        doc
    }

    fn settle(doc: &mut BaseDocument) {
        for _ in 0..3 {
            doc.resolve(0.0);
        }
    }

    fn place(doc: &BaseDocument, id: &str) -> [f64; 4] {
        let rect = doc.get_client_bounding_rect(doc.get_element_by_id(id).unwrap());
        let rect = rect.unwrap();
        [rect.x, rect.y, rect.width, rect.height]
    }

    #[test]
    fn an_image_is_in_place_of_what_is_in_an_element() {
        let mut doc = page(&format!(
            "<style>body {{ margin: 0; font-size: 0 }} .c {{ content: {WIDE} }} img, span {{ vertical-align: top }}
             p {{ margin: 0 }} #two {{ content: {WIDE} {WIDE} }} .c::before {{ content: 'x'; font-size: 40px }}</style>
             <p id=p class=c>text <b id=b>bold</b></p><p id=high class=c style='height: 20px'>text</p>
             <p><img id=img class=c src=\"{TALL}\"><span id=span class=c>text</span
             ><img id=bad style='content: url(data:image/png,none)' src=\"{TALL}\"
             ><img id=two src=\"{TALL}\"></p>
             <input id=input class=c type=checkbox>"
        ));
        let at = |doc: &BaseDocument, id| place(doc, id);
        assert_eq!(at(&doc, "p"), [0.0, 0.0, 30.0, 10.0]);
        assert_eq!(at(&doc, "high"), [0.0, 10.0, 60.0, 20.0]);
        assert_eq!(at(&doc, "img"), [0.0, 30.0, 30.0, 10.0]);
        assert_eq!(at(&doc, "span"), [30.0, 30.0, 30.0, 10.0]);
        assert_eq!(at(&doc, "bad"), [60.0, 30.0, 5.0, 20.0]);
        assert_eq!(at(&doc, "two"), [65.0, 30.0, 5.0, 20.0]);
        let input = doc.get_element_by_id("input").unwrap();
        assert!(
            doc.nodes[input]
                .element_data()
                .unwrap()
                .content_image()
                .is_none()
        );

        for id in ["p", "img", "span"] {
            let node = doc.get_element_by_id(id).unwrap();
            let class = crate::QualName::new(None, markup5ever::ns!(), "class".into());
            doc.mutate().set_attribute(node, class, "");
        }
        settle(&mut doc);
        assert_eq!(at(&doc, "p")[2], 200.0);
        assert_eq!(at(&doc, "img")[2..], [5.0, 20.0]);
        let span = doc.get_element_by_id("span").unwrap();
        assert!(doc.nodes[span].is_non_atomic_inline());
    }

    #[test]
    fn an_image_is_in_place_of_that_of_an_image_button() {
        let doc = page(&format!(
            "<style>input {{ content: {WIDE} }}</style>
             <input id=button type=image src=\"{TALL}\"><input id=text>"
        ));
        assert_eq!(place(&doc, "button")[2..], [30.0, 10.0]);
        assert!(place(&doc, "text")[2] > 30.0);
    }

    #[test]
    fn an_element_may_be_gone_when_its_image_comes() {
        use crate::traits::net::{NetHandler, NetProvider, Request};
        #[derive(Default)]
        struct Late(std::sync::Mutex<Vec<(String, Box<dyn NetHandler>)>>);
        impl NetProvider for Late {
            fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
                self.0
                    .lock()
                    .unwrap()
                    .push((request.url.to_string(), handler));
            }
        }
        for fails in [false, true] {
            let late = Arc::new(Late::default());
            let mut doc = test_html::load(
                "<style>div { content: url(https://page.example/a.svg) }</style><div id=a></div><div id=b></div>",
                DocumentConfig {
                    viewport: Some(Viewport::new(200, 100, 1.0, ColorScheme::Light)),
                    net_provider: Some(late.clone()),
                    ..DocumentConfig::default()
                },
            );
            settle(&mut doc);
            let gone = doc.get_element_by_id("a").unwrap();
            doc.mutate().remove_and_drop_node(gone);
            let asked: Vec<_> = late.0.lock().unwrap().drain(..).collect();
            assert_eq!(asked.len(), 1);
            for (url, handler) in asked {
                let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='30' height='10'/>";
                handler.bytes(url, if fails { "none".into() } else { svg.into() });
            }
            settle(&mut doc);
            assert!(!doc.nodes.contains_key(gone));
            let width = if fails { 0.0 } else { 30.0 };
            assert_eq!(place(&doc, "b")[2], width);
        }
    }

    #[test]
    fn the_density_of_an_image_set_counts() {
        let doc = page(&format!(
            "<style>div {{ content: image-set({WIDE} 2x); float: left }}</style><div id=d>text</div>"
        ));
        assert_eq!(place(&doc, "d")[2..], [15.0, 5.0]);
    }

    #[test]
    fn an_image_without_a_size_that_marks_an_item_is_half_as_high_as_its_font() {
        let svg = |rest: &str| {
            format!("url(\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' {rest}/>\")")
        };
        let doc = page(&format!(
            "<style>li {{ font: 20px sans-serif }}</style><ul><li id=none style='list-style-image: {}'>a\
             <li id=ratio style='list-style-image: {}'>b<li id=wide style='list-style-image: {}'>c</ul>",
            svg("").replace('\'', "&#39;"),
            svg("viewBox='0 0 40 20'").replace('\'', "&#39;"),
            svg("width='30'").replace('\'', "&#39;"),
        ));
        let size = |id: &str| {
            let item = &doc.nodes[doc.get_element_by_id(id).unwrap()];
            doc.nodes[item.marker().unwrap()].final_layout().size
        };
        let none = size("none");
        assert!((7.0..12.0).contains(&none.height), "{none:?}");
        assert_eq!(none.width, none.height);
        assert_eq!(size("ratio"), none);
        assert_eq!(
            (size("wide").width, size("wide").height),
            (30.0, none.height)
        );
    }
}
