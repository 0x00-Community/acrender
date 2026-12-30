//! acrender: loads HTML text into a [`BaseDocument`] for blitz-paint's tests: html5ever straight
//! into the document's mutator. A copy of blitz-dom's private `test_html` (which blitz-paint cannot
//! reach), on blitz-dom's public API; [`load_page`] also inlines a frozen page's local
//! `<link rel=stylesheet>` sheets as `test_html::load_page` does.
#![allow(dead_code)]

pub mod dump;

use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::path::Path;

use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use acdom::traits::shell::{ColorScheme, Viewport};
use acdom::{
    Attribute, BaseDocument, DocumentConfig, DocumentMutator, NodeId, QualName, local_name, ns,
};
use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};

struct Sink<'a, 'd> {
    m: RefCell<&'a mut DocumentMutator<'d>>,
    document: NodeId,
}

fn attrs(attrs: Vec<html5ever::Attribute>) -> Vec<Attribute> {
    attrs
        .into_iter()
        .map(|a| Attribute {
            name: a.name,
            value: a.value.to_string(),
        })
        .collect()
}

impl<'a, 'd> TreeSink for Sink<'a, 'd> {
    type Output = ();
    type Handle = NodeId;
    type ElemName<'e>
        = Ref<'e, QualName>
    where
        Self: 'e;

    fn finish(self) {}
    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn get_document(&self) -> NodeId {
        self.document
    }
    fn elem_name<'e>(&'e self, target: &'e NodeId) -> Ref<'e, QualName> {
        Ref::map(self.m.borrow(), |m| m.element_name(*target).unwrap())
    }
    fn create_element(
        &self,
        name: QualName,
        a: Vec<html5ever::Attribute>,
        _flags: ElementFlags,
    ) -> NodeId {
        self.m.borrow_mut().create_element(name, attrs(a))
    }
    fn create_comment(&self, text: StrTendril) -> NodeId {
        self.m.borrow_mut().create_comment_node(&text)
    }
    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> NodeId {
        self.m.borrow_mut().create_comment_node(&data)
    }
    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        let mut m = self.m.borrow_mut();
        match child {
            NodeOrText::AppendNode(id) => m.append_children(*parent, &[id]),
            NodeOrText::AppendText(text) => {
                let merged = m.last_child_id(*parent).is_some_and(|last| {
                    m.doc.get_node(last).is_some_and(|n| n.is_text_node())
                        && m.append_text_to_node(last, &text).is_ok()
                });
                if !merged {
                    let id = m.create_text_node(&text);
                    m.append_children(*parent, &[id]);
                }
            }
        }
    }
    fn append_before_sibling(&self, sibling: &NodeId, child: NodeOrText<NodeId>) {
        let mut m = self.m.borrow_mut();
        match child {
            NodeOrText::AppendNode(id) => m.insert_nodes_before(*sibling, &[id]),
            NodeOrText::AppendText(text) => {
                let id = m.create_text_node(&text);
                m.insert_nodes_before(*sibling, &[id]);
            }
        }
    }
    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        let has_parent = self.m.borrow().node_has_parent(*element);
        if has_parent {
            self.append_before_sibling(element, child)
        } else {
            self.append(prev_element, child)
        }
    }
    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }
    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        self.m.borrow_mut().template_contents(*target)
    }
    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }
    fn set_quirks_mode(&self, _mode: QuirksMode) {}
    fn add_attrs_if_missing(&self, target: &NodeId, a: Vec<html5ever::Attribute>) {
        self.m.borrow_mut().add_attrs_if_missing(*target, attrs(a));
    }
    fn remove_from_parent(&self, target: &NodeId) {
        self.m.borrow_mut().remove_node(*target);
    }
    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.m.borrow_mut().reparent_children(*node, *new_parent);
    }
}

/// Answers `data:` URLs that are text
pub struct TextData;

impl NetProvider for TextData {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        match url.split_once(',') {
            Some((_, text)) => {
                let bytes: Vec<u8> = percent_encoding::percent_decode_str(text).collect();
                handler.bytes(url.clone(), Bytes::from(bytes));
            }
            None => handler.failed(url),
        }
    }
}

/// The document config the tests use: a `width` x `height` CSS px viewport at device `scale`
pub fn config(width: u32, height: u32, scale: f32, base_url: Option<String>) -> DocumentConfig {
    DocumentConfig {
        viewport: Some(Viewport::new(
            (width as f32 * scale) as u32,
            (height as f32 * scale) as u32,
            scale,
            ColorScheme::Light,
        )),
        base_url,
        default_lang: Some("zh-Hans".into()),
        ..DocumentConfig::default()
    }
}

/// Parse `text` as an HTML document (not resolved)
pub fn load(text: &str, config: DocumentConfig) -> BaseDocument {
    load_into(BaseDocument::new(config), text)
}

/// Parse `text` into the empty document `doc`
pub fn load_into(mut doc: BaseDocument, text: &str) -> BaseDocument {
    let document = doc.root_node().id;
    {
        let mut m = doc.mutate();
        let sink = Sink {
            m: RefCell::new(&mut m),
            document,
        };
        html5ever::parse_document(sink, Default::default()).one(text);
    }
    doc
}

/// Parse and resolve (style and layout) `text` in an 800 x 600 viewport at scale 1
pub fn resolved(text: &str) -> BaseDocument {
    let mut doc = load(text, config(800, 600, 1.0, None));
    doc.resolve(0.0);
    doc
}

/// Parse a page from disk; each `<link rel=stylesheet>` whose file is in the page's directory
/// (`/assets/x.css` or `x.css`) becomes a `<style>` with that file's text in its place.
/// Returns the document and the hrefs of the sheets that could not be inlined.
pub fn load_page(index: &Path, config: DocumentConfig) -> (BaseDocument, Vec<String>) {
    let dir = index.parent().unwrap_or(Path::new("."));
    let text = std::fs::read_to_string(index).unwrap();
    let mut doc = load(&text, config);
    let mut missing = Vec::new();
    let links: Vec<(NodeId, String, Option<String>)> = doc
        .tree()
        .iter()
        .filter_map(|(id, node)| {
            let el = node.element_data()?;
            let rel = el.attr(local_name!("rel"))?;
            let is_sheet = el.name.local == local_name!("link")
                && rel
                    .split_ascii_whitespace()
                    .any(|r| r.eq_ignore_ascii_case("stylesheet"));
            is_sheet.then(|| {
                (
                    id,
                    el.attr(local_name!("href")).unwrap_or("").to_owned(),
                    el.attr(local_name!("media")).map(str::to_owned),
                )
            })
        })
        .collect();
    for (link, href, media) in links {
        let local = (!href.contains("://")).then(|| dir.join(href.trim_start_matches('/')));
        let Some(css) = local.and_then(|path| std::fs::read_to_string(path).ok()) else {
            missing.push(href);
            continue;
        };
        let mut m = doc.mutate();
        let attrs = media
            .map(|media| {
                vec![Attribute {
                    name: QualName::new(None, ns!(), local_name!("media")),
                    value: media,
                }]
            })
            .unwrap_or_default();
        let style = m.create_element(QualName::new(None, ns!(html), local_name!("style")), attrs);
        let text = m.create_text_node(&css);
        m.append_children(style, &[text]);
        m.insert_nodes_before(link, &[style]);
        m.remove_node(link);
    }
    (doc, missing)
}

/// The element with DOM id `id`
pub fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
    doc.tree()
        .iter()
        .find(|(_, n)| {
            n.element_data()
                .is_some_and(|e| e.attr(local_name!("id")) == Some(id))
        })
        .map(|(id, _)| id)
        .unwrap_or_else(|| panic!("no element #{id}"))
}
