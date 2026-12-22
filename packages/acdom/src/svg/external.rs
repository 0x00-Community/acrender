//! SVG files that something in a document refers to: `<use href="icons.svg#x">`, `fill:
//! url(defs.svg#g)`. A file is a document of its own, which resolves the links and the rules in it;
//! what is shown of it is built into the tree of the `<svg>` that refers to it, with styles inherited
//! from there (SVG 2 §5.6). As in Chrome 159 its viewport is 0 x 0 and light, it loads pictures but
//! neither style sheets nor fonts, and a `<use>` shows nothing of a `data:` URL

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use usvg::roxmltree;

use super::xml;
use crate::iframe::MAX_SUBDOCUMENT_DEPTH;
use crate::layout::damage::CONSTRUCT_BOX;
use crate::net::{ResourceHandler, SvgSpriteHandler};
use crate::node::ElementState;
use crate::traits::net::{NetHandler, NetProvider, Request};
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, NodeId, UserAgentStyles, UserAgentStylesheet};

/// How deep the elements of a file may nest: what is further down is left out
const DEEPEST: usize = 256;

const STYLES: &str =
    "*, *::before, *::after { animation: none !important; transition: none !important; }";

/// An element of a file: `fragment` without the `#`, or the root element
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Link {
    pub file: String,
    pub fragment: Option<String>,
}

/// The files a document refers to, by URL without a fragment
#[derive(Default)]
pub(crate) struct Files(HashMap<String, File>);

struct File {
    state: State,
    /// what is built with something of it, and again when that changes
    users: HashSet<NodeId>,
}

enum State {
    Loading,
    /// there is none, or it may not be read: it is not asked for again
    Unusable,
    Loaded {
        text: String,
        /// for the element that is the `:target`, when there are rules for that
        documents: HashMap<Option<String>, Box<BaseDocument>>,
    },
}

impl State {
    /// Which of its documents `link` is to
    fn document(text: &str, link: &Link) -> Option<String> {
        link.fragment.clone().filter(|_| text.contains(":target"))
    }
}

impl Files {
    /// The document `link` is to, when it is there
    pub(super) fn document(&self, link: &Link) -> Option<&BaseDocument> {
        match &self.0.get(&link.file)?.state {
            State::Loaded { text, documents } => documents
                .get(&State::document(text, link))
                .map(|document| &**document),
            State::Loading | State::Unusable => None,
        }
    }
}

/// Loads the pictures of a file as the page that refers to it does, and nothing else
struct Pictures {
    page: usize,
    provider: Arc<dyn NetProvider>,
}

impl NetProvider for Pictures {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        match handler.destination() {
            "image" => self.provider.fetch(self.page, request, handler),
            _ => handler.failed(request.url.to_string()),
        }
    }

    fn is_noop(&self) -> bool {
        self.provider.is_noop()
    }
}

impl BaseDocument {
    /// Notes that `user` is built with what `links` are to, and asks for what there is not yet of it;
    /// whether something that was missing is there now
    pub(crate) fn use_svg_files(&mut self, user: NodeId, links: Vec<Link>) -> bool {
        let mut found = false;
        for link in links {
            if let Some(file) = self.svg_files.0.get_mut(&link.file) {
                file.users.insert(user);
                found |= self.open_svg_file(&link);
                continue;
            }
            let Ok(url) = url::Url::parse(&link.file) else {
                continue;
            };
            let file = File {
                state: State::Loading,
                users: HashSet::from([user]),
            };
            self.svg_files.0.insert(link.file.clone(), file);
            let handler = ResourceHandler::boxed(
                self.tx.clone(),
                Some(user),
                self.shell_provider.clone(),
                SvgSpriteHandler::new(link.file),
            );
            let request = self.build_request(url);
            self.net_provider.fetch(self.id(), request, handler);
        }
        found
    }

    /// The file `url` came as `text`, or not at all
    pub(crate) fn svg_file_came(&mut self, url: &str, text: Option<String>) {
        let Some(file) = self.svg_files.0.get_mut(url) else {
            return;
        };
        file.state = match text {
            Some(text) if parse(&text).is_ok() => State::Loaded {
                text,
                documents: HashMap::new(),
            },
            _ => State::Unusable,
        };
        self.svg_file_changed(url);
    }

    /// Takes the pictures that came for the files
    pub(crate) fn poll_svg_files(&mut self) -> bool {
        let mut changed = Vec::new();
        for (url, file) in &mut self.svg_files.0 {
            if let State::Loaded { documents, .. } = &mut file.state
                && (documents.values_mut()).fold(false, |any, d| d.handle_messages() | any)
            {
                changed.push(url.clone());
            }
        }
        for url in &changed {
            self.svg_file_changed(url);
        }
        !changed.is_empty()
    }

    /// Asks for the files that the `clip-path`, `mask` and `filter` of the CSS box of `node` are in
    pub(crate) fn use_svg_effects(&mut self, node: NodeId) {
        if !self.svg_native || self.nodes[node].is_svg_content() {
            return;
        }
        loop {
            let links = super::build::links_of_box(self, node);
            if links.is_empty() || !self.use_svg_files(node, links) {
                break;
            }
        }
    }

    fn svg_file_changed(&mut self, url: &str) {
        let Some(file) = self.svg_files.0.get_mut(url) else {
            return;
        };
        // whoever still uses it says so when it is built again
        for user in std::mem::take(&mut file.users) {
            let Some(node) = self.nodes.get_mut(user) else {
                continue;
            };
            // the content of an `<svg>` is built when its box is; what a box looks like is asked for
            // with its pictures
            node.insert_damage(CONSTRUCT_BOX);
            if let Some(element) = node.element_data_mut() {
                element.repaint();
            }
            self.pending_style_image_nodes.push(user);
        }
    }

    /// Makes the document `link` is to when its file came and it is not there yet; whether it did
    fn open_svg_file(&mut self, link: &Link) -> bool {
        let Some(State::Loaded { text, documents }) =
            self.svg_files.0.get(&link.file).map(|file| &file.state)
        else {
            return false;
        };
        let target = State::document(text, link);
        if documents.contains_key(&target) {
            return false;
        }
        let Some(document) = self.svg_file_document(&link.file, text, target.as_deref()) else {
            return false;
        };
        if let Some(file) = self.svg_files.0.get_mut(&link.file)
            && let State::Loaded { documents, .. } = &mut file.state
        {
            documents.insert(target, document);
        }
        true
    }

    fn svg_file_document(
        &self,
        url: &str,
        text: &str,
        target: Option<&str>,
    ) -> Option<Box<BaseDocument>> {
        static SHEETS: std::sync::LazyLock<UserAgentStyles> = std::sync::LazyLock::new(|| {
            UserAgentStyles::new(vec![
                UserAgentStylesheet::default_sheet(),
                UserAgentStylesheet::parse(STYLES),
            ])
        });
        if self.subdocument_depth >= MAX_SUBDOCUMENT_DEPTH {
            return None;
        }
        let file = parse(text).ok()?;
        let mut document = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(0, 0, 1.0, ColorScheme::Light)),
            ua_styles: Some(SHEETS.clone()),
            base_url: Some(url.to_owned()),
            net_provider: Some(Arc::new(Pictures {
                page: self.id(),
                provider: self.net_provider.clone(),
            })),
            shell_provider: Some(self.shell_provider.clone()),
            default_lang: self.nodes.default_lang.clone(),
            abort_signal: self.abort_signal.clone(),
            subdocument_depth: self.subdocument_depth + 1,
            svg_native: true,
            skip_iframe_content: true,
            ..Default::default()
        });
        let root = document.root_node().id;
        xml::append(&mut document.mutate(), root, file.root_element(), DEEPEST);
        if let Some(target) = target.and_then(|id| element(&document, id)) {
            document.change_state(target, |node| {
                if let Some(element) = node.element_data_mut() {
                    element.element_state.insert(ElementState::URLTARGET);
                }
            });
        }
        document.resolve_styles();
        Some(Box::new(document))
    }
}

fn parse(text: &str) -> Result<roxmltree::Document<'_>, roxmltree::Error> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    roxmltree::Document::parse_with_options(text, options)
}

/// The element a fragment `id` (without the `#`) names in `doc`
pub(super) fn element(doc: &BaseDocument, id: &str) -> Option<NodeId> {
    if id.is_empty() {
        return None;
    }
    doc.get_element_by_id(id).or_else(|| {
        let decoded = percent_encoding::percent_decode_str(id)
            .decode_utf8()
            .ok()?;
        doc.get_element_by_id(&decoded)
    })
}
