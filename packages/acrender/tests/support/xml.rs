//! acrender: XML pages (`.svg`, `.xht`) into a document, and a net provider that serves a directory, for the SVG judge

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request, Url};
use acdom::{
    Attribute, BaseDocument, DocumentConfig, DocumentMutator, LocalName, Namespace, NodeId, Prefix,
    QualName, ns,
};

/// Where pages are said to be; what follows is the path under [`Files`]' root
pub const ORIGIN: &str = "http://judge.invalid";

/// Serves the files under `root` at [`ORIGIN`], before `fetch` returns
pub struct Files {
    pub root: PathBuf,
}

impl NetProvider for Files {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url: Url = request.url;
        let resolved = url.to_string();
        if url.scheme() == "data" {
            let body = data_url::DataUrl::process(&resolved)
                .ok()
                .and_then(|data| data.decode_to_vec().ok());
            return match body {
                Some((bytes, _)) => handler.bytes(resolved, Bytes::from(bytes)),
                None => handler.failed(resolved),
            };
        }
        let path = percent_encoding::percent_decode_str(url.path().trim_start_matches('/'))
            .decode_utf8_lossy()
            .into_owned();
        let ours = resolved.starts_with(ORIGIN);
        match ours.then(|| std::fs::read(self.root.join(path))) {
            Some(Ok(bytes)) => handler.bytes(resolved, Bytes::from(bytes)),
            _ => handler.failed(resolved),
        }
    }
}

pub fn url_of(root: &Path, file: &Path) -> String {
    let path = file.strip_prefix(root).unwrap_or(file);
    format!("{ORIGIN}/{}", path.display())
}

fn name(prefix: Option<&str>, namespace: Option<&str>, local: &str) -> QualName {
    QualName::new(
        prefix.map(Prefix::from),
        namespace.map_or(ns!(), Namespace::from),
        LocalName::from(local),
    )
}

fn append(m: &mut DocumentMutator<'_>, parent: NodeId, node: roxmltree::Node<'_, '_>) {
    if let Some(text) = node.is_text().then(|| node.text()).flatten() {
        let text = m.create_text_node(text);
        return m.append_children(parent, &[text]);
    }
    if !node.is_element() {
        return;
    }
    let declared = node.namespaces().filter(|ns| {
        node.parent_element()
            .is_none_or(|p| !p.namespaces().any(|known| known == *ns))
    });
    let mut attrs: Vec<Attribute> = declared
        .filter(|ns| ns.name() != Some("xml"))
        .map(|ns| {
            const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
            let name = match ns.name() {
                Some(prefix) => name(Some("xmlns"), Some(XMLNS), prefix),
                None => name(None, Some(XMLNS), "xmlns"),
            };
            Attribute {
                name,
                value: ns.uri().to_owned(),
            }
        })
        .collect();
    attrs.extend(node.attributes().map(|a| Attribute {
        name: name(
            a.namespace().and_then(|uri| node.lookup_prefix(uri)),
            a.namespace(),
            a.name(),
        ),
        value: a.value().to_owned(),
    }));
    let tag = node.tag_name();
    let element = m.create_element(name(None, tag.namespace(), tag.name()), attrs);
    m.append_children(parent, &[element]);
    for child in node.children() {
        append(m, element, child);
    }
}

/// Parse `text` as an XML document (not resolved); `None` when it is not well-formed
pub fn load(text: &str, config: DocumentConfig) -> Option<BaseDocument> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let xml = roxmltree::Document::parse_with_options(text, options).ok()?;
    let mut doc = BaseDocument::new(config);
    let document = doc.root_node().id;
    let mut m = doc.mutate();
    append(&mut m, document, xml.root_element());
    drop(m);
    Some(doc)
}

pub fn provider(root: &Path) -> Arc<dyn NetProvider> {
    Arc::new(Files {
        root: root.to_owned(),
    })
}
