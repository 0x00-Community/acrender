//! SVG files that something in a document refers to: `<use href="icons.svg#x">`, `fill:
//! url(defs.svg#g)`. A file is a document of its own, which resolves the links and the rules in it;
//! what is shown of it is built into the tree of the `<svg>` that refers to it, with styles inherited
//! from there (SVG 2 §5.6). As in Chrome 159 its viewport is 0 x 0 and light, it loads pictures but
//! neither style sheets nor fonts, and a `<use>` shows nothing of a `data:` URL

use crate::maps::{HashMap, HashSet};
use std::sync::Arc;

use super::xml;
use crate::iframe::MAX_SUBDOCUMENT_DEPTH;
use crate::layout::damage::CONSTRUCT_BOX;
use crate::net::{ResourceHandler, SvgFileHandler};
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

/// How many files are kept, and how many documents of one file; past that, those nothing uses are dropped,
/// and there is one without a `:target` for all fragments
const MOST_FILES: usize = 64;
const MOST_DOCUMENTS: usize = 32;

/// The same for the bytes of text the documents of one file are made of
const MOST_TEXT: usize = 4 << 20;

/// What is built with something of a file: the content of an `<svg>`, or the effects of a CSS box, which
/// may be the same element
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum User {
    Content(NodeId),
    Box(NodeId),
}

impl User {
    fn node(self) -> NodeId {
        match self {
            Self::Content(node) | Self::Box(node) => node,
        }
    }
}

/// The files a document refers to, by URL without a fragment
#[derive(Default)]
pub(crate) struct Files {
    files: HashMap<String, File>,
    /// which of them something is built with
    used: HashMap<User, Vec<String>>,
}

struct File {
    state: State,
    /// what is built with something of it, and again when that changes
    users: HashSet<User>,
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
    /// Which of its documents `link` is to: one of its own when there are rules for a `:target` and
    /// something may be it
    fn document(text: &str, link: &Link) -> Option<String> {
        let id = link
            .fragment
            .as_ref()
            .filter(|_| text.contains(":target"))?;
        let is_there = || {
            let decoded = percent_encoding::percent_decode_str(id).decode_utf8();
            decoded.is_ok_and(|decoded| text.contains(&*decoded))
        };
        (text.contains(id.as_str()) || is_there()).then(|| id.clone())
    }

    /// Whether there may be another document of `text` besides `documents`
    fn has_room(text: &str, documents: usize) -> bool {
        documents < MOST_DOCUMENTS && text.len().saturating_mul(documents) < MOST_TEXT
    }
}

impl Files {
    /// The document `link` is to, when it is there
    pub(super) fn document(&self, link: &Link) -> Option<&BaseDocument> {
        match &self.files.get(&link.file)?.state {
            State::Loaded { text, documents } => {
                let own = documents.get(&State::document(text, link));
                own.or_else(|| documents.get(&None)).map(|d| &**d)
            }
            State::Loading | State::Unusable => None,
        }
    }

    fn join(&mut self, user: User, url: &str) {
        if let Some(file) = self.files.get_mut(url)
            && file.users.insert(user)
        {
            self.used.entry(user).or_default().push(url.to_owned());
        }
    }

    /// `user` is not built with any of them any more
    pub(crate) fn leave(&mut self, user: User) {
        for url in self.used.remove(&user).into_iter().flatten() {
            if let Some(file) = self.files.get_mut(&url) {
                file.users.remove(&user);
            }
        }
    }

    /// `node` is gone
    pub(crate) fn forget(&mut self, node: NodeId) {
        self.leave(User::Content(node));
        self.leave(User::Box(node));
    }

    fn add(&mut self, url: String) {
        if self.files.len() >= MOST_FILES {
            (self.files).retain(|_, f| !f.users.is_empty() || matches!(f.state, State::Loading));
        }
        let file = File {
            state: State::Loading,
            users: HashSet::default(),
        };
        self.files.insert(url, file);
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
    pub(crate) fn use_svg_files(&mut self, user: User, links: Vec<Link>) -> bool {
        let mut found = false;
        // those there are first: one nothing uses may go for a new one
        let there = |link: &Link| self.svg_files.files.contains_key(&link.file);
        let (kept, new): (Vec<Link>, Vec<Link>) = links.into_iter().partition(there);
        for link in kept {
            self.svg_files.join(user, &link.file);
            found |= self.open_svg_file(&link);
        }
        for link in new {
            // (two links may be to one file)
            if self.svg_files.files.contains_key(&link.file) {
                continue;
            }
            let Ok(url) = url::Url::parse(&link.file) else {
                continue;
            };
            self.svg_files.add(link.file.clone());
            self.svg_files.join(user, &link.file);
            let handler = ResourceHandler::boxed(
                self.tx.clone(),
                Some(user.node()),
                self.shell_provider.clone(),
                SvgFileHandler::new(link.file),
            );
            let request = self.build_request(url);
            self.net_provider.fetch(self.id(), request, handler);
        }
        found
    }

    /// The file `url` came as `text`, or not at all
    pub(crate) fn svg_file_came(&mut self, url: &str, text: Option<String>) {
        let Some(file) = self.svg_files.files.get_mut(url) else {
            return;
        };
        file.state = match text {
            Some(text) if xml::parse(&text).is_ok() => State::Loaded {
                text,
                documents: HashMap::default(),
            },
            _ => State::Unusable,
        };
        self.svg_file_changed(url);
    }

    /// Takes the pictures that came for the files
    pub(crate) fn poll_svg_files(&mut self) -> bool {
        let mut changed = Vec::new();
        for (url, file) in &mut self.svg_files.files {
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
        if self.nodes[node].is_svg_content() {
            return;
        }
        self.svg_files.leave(User::Box(node));
        loop {
            let links = super::build::links_of_box(self, node);
            if links.is_empty() || !self.use_svg_files(User::Box(node), links) {
                break;
            }
        }
    }

    fn svg_file_changed(&mut self, url: &str) {
        let Some(file) = self.svg_files.files.get_mut(url) else {
            return;
        };
        for user in file
            .users
            .iter()
            .map(|user| user.node())
            .collect::<Vec<_>>()
        {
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
            self.svg_files.files.get(&link.file).map(|file| &file.state)
        else {
            return false;
        };
        let mut target = State::document(text, link);
        if !documents.contains_key(&target) && !State::has_room(text, documents.len()) {
            target = None;
        }
        if documents.contains_key(&target) {
            return false;
        }
        let Some(document) = self.svg_file_document(&link.file, text, target.as_deref()) else {
            return false;
        };
        if let Some(file) = self.svg_files.files.get_mut(&link.file)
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
        let file = xml::parse(text).ok()?;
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

/// The element a fragment `id` (without the `#`) names in `doc`
pub(super) fn element(doc: &BaseDocument, id: &str) -> Option<NodeId> {
    element_near(doc, doc.root_node().id, id)
}

/// The same in the tree of `doc` that `near` is in
pub(super) fn element_near(doc: &BaseDocument, near: NodeId, id: &str) -> Option<NodeId> {
    if id.is_empty() {
        return None;
    }
    doc.get_element_by_id_near(near, id).or_else(|| {
        let decoded = percent_encoding::percent_decode_str(id)
            .decode_utf8()
            .ok()?;
        doc.get_element_by_id_near(near, &decoded)
    })
}
