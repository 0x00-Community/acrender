//! acrender: the document's style sheets, held by acss.
//!
//! User-agent sheets are added once; each `<style>` / `<link>` has at most one author sheet,
//! kept in tree order (acss cascades sheets in the order they were inserted). A sheet's
//! `@import`s are fetched here: acss lists the ones it has no sheet for
//! (`acss::Engine::pending_imports`) and takes each fetched text back
//! (`acss::Engine::set_import_sheet`); a `<link>`'s load waits for them (see `net::SheetLoad`).
//! Its `@font-face` rules come from acss (`acss::Engine::font_faces`).

use crate::maps::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock};

use crate::traits::node_id::NodeId;
use markup5ever::local_name;
use url::Url;

use crate::BaseDocument;
use crate::net::{ImportHandler, ResourceHandler, SheetLoad};
use crate::node::SpecialElementData;

/// A user-agent style sheet (its text). Documents add each at most once.
#[derive(Clone, Debug, PartialEq)]
pub struct UserAgentStylesheet(Arc<str>);

impl UserAgentStylesheet {
    pub fn parse(css: &str) -> Self {
        Self(Arc::from(css))
    }

    /// The default user-agent stylesheet ([`DEFAULT_CSS`](crate::DEFAULT_CSS))
    pub fn default_sheet() -> Self {
        static SHEET: LazyLock<UserAgentStylesheet> =
            LazyLock::new(|| UserAgentStylesheet::parse(crate::DEFAULT_CSS));
        SHEET.clone()
    }

    pub fn text(&self) -> &str {
        &self.0
    }
}

/// acrender: the user-agent style sheets of a document, in cascade order, prepared once for every
/// document built with them: acss parses and indexes them when this is made (`acss::Shared`), and
/// each document starts from that instead of parsing them again. Cheap to clone.
#[derive(Clone)]
pub struct UserAgentStyles {
    sheets: Arc<[UserAgentStylesheet]>,
    shared: Arc<acss::Shared>,
}

impl UserAgentStyles {
    pub fn new(sheets: Vec<UserAgentStylesheet>) -> Self {
        let texts: Vec<&str> = sheets.iter().map(UserAgentStylesheet::text).collect();
        let shared = acss::Shared::new(&texts);
        Self {
            sheets: sheets.into(),
            shared,
        }
    }

    /// Just the default user-agent stylesheet ([`DEFAULT_CSS`](crate::DEFAULT_CSS)), made once per process
    pub fn default_styles() -> Self {
        static STYLES: LazyLock<UserAgentStyles> =
            LazyLock::new(|| UserAgentStyles::new(vec![UserAgentStylesheet::default_sheet()]));
        STYLES.clone()
    }

    pub fn sheets(&self) -> &[UserAgentStylesheet] {
        &self.sheets
    }

    pub(crate) fn shared(&self) -> &acss::Shared {
        &self.shared
    }
}

impl std::fmt::Debug for UserAgentStyles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserAgentStyles")
            .field("sheets", &self.sheets.len())
            .field("prepared", &self.shared.is_prepared())
            .finish()
    }
}

/// The author sheet of a `<style>` or `<link>`
pub(crate) struct NodeSheet {
    pub(crate) id: acss::SheetId,
    /// The `@import`s already requested (rule path, URL), so each is fetched once
    requested: HashSet<(Vec<usize>, String)>,
    /// The key scripts have of it (see `cssom.rs`)
    pub(crate) key: Option<u32>,
    /// A script disabled it (`CSSStyleSheet.disabled`); acss has it disabled as well when it is
    /// not among the chosen ones (`sheet_is_chosen`)
    pub(crate) disabled: bool,
    pub(crate) media: String,
    url: String,
}

impl BaseDocument {
    /// Append a user-agent stylesheet. Adding a sheet that is already present is a no-op.
    pub fn add_user_agent_stylesheet(&mut self, sheet: UserAgentStylesheet) {
        if self.ua_sheets.iter().any(|(s, _)| *s == sheet) {
            return;
        }
        let engine = self.acss.engine.get_mut();
        if let Some(id) = engine.add_sheet(sheet.text(), acss::Origin::UserAgent, "", None) {
            self.ua_sheets.push((sheet, id));
        }
    }

    pub fn remove_user_agent_stylesheet(&mut self, sheet: &UserAgentStylesheet) {
        if let Some(index) = self.ua_sheets.iter().position(|(s, _)| s == sheet) {
            let (_, id) = self.ua_sheets.remove(index);
            self.acss.engine.get_mut().remove_sheet(id);
        }
    }

    /// The `media` attribute of a `<style>` / `<link>` (no attribute: all media)
    pub(crate) fn sheet_media_text(&self, node_id: NodeId) -> String {
        self.nodes[node_id]
            .attr(local_name!("media"))
            .unwrap_or_default()
            .to_owned()
    }

    /// The acss sheet of `node_id`'s `<style>` / `<link>`
    pub(crate) fn node_sheet(&self, node_id: NodeId) -> Option<acss::SheetId> {
        self.node_sheets.get(&node_id).map(|s| s.id)
    }

    /// Give `node_id` (a `<style>`, or a `<link>` whose fetch `load` answered) the sheet `text`,
    /// whose relative URLs resolve against `url`, replacing the one it had
    pub(crate) fn set_node_sheet(
        &mut self,
        node_id: NodeId,
        text: &str,
        url: Url,
        load: Option<Arc<SheetLoad>>,
    ) {
        // a <link>'s stylesheet can arrive after the element was dropped
        let Some(node) = self.get_node(node_id) else {
            return;
        };
        let is_style = node.data.is_element_with_tag_name(&local_name!("style"));
        let (scope_root, tree) = self.sheet_scope(node_id, is_style);
        let media = self.sheet_media_text(node_id);

        // acrender: a <style> that still has its sheet has stayed in the document since it got it
        // (leaving drops the sheet), so its place in the cascade and its scope root are the same:
        // new text replaces the rules in place, and acss restyles only what the rules that
        // changed touch (identical text: nothing). A new sheet would make acss rebuild its rule
        // index and confirm every rule again, or restyle the whole page (`@keyframes`)
        self.part_from_script(node_id);
        let disabled = !self.sheet_is_chosen(node_id);
        if is_style && let Some(id) = self.node_sheet(node_id) {
            let engine = self.acss.engine.get_mut();
            engine.set_sheet_base_url(id, Some(url.as_str()));
            engine.set_sheet_scope_root(id, scope_root);
            engine.set_sheet_tree(id, tree);
            engine.set_sheet_disabled(id, disabled);
            if engine.set_sheet_text(id, text) {
                // the new rules' `@import`s are fetched anew, as for a new sheet
                if let Some(sheet) = self.node_sheets.get_mut(&node_id) {
                    sheet.requested.clear();
                    sheet.disabled = false;
                    sheet.url = url.to_string();
                }
                self.stylesheet_generation += 1;
                self.request_imports(node_id, load);
                self.font_faces_changed();
                return;
            }
        }

        if let Some(old) = self.node_sheets.remove(&node_id) {
            self.acss.engine.get_mut().remove_sheet(old.id);
        }
        // sheets cascade in tree order, not node id order (a <link> whose href changes keeps its id),
        // and before the adopted sheets (see `adopted.rs`)
        let before = self
            .node_sheets
            .iter()
            .filter(|&(&id, _)| self.tree_order(id, node_id).is_gt())
            .min_by(|&(&a, _), &(&b, _)| self.tree_order(a, b))
            .map(|(_, sheet)| sheet.id)
            .or(self.adopted.first());
        let engine = self.acss.engine.get_mut();
        let setup = acss::SheetSetup {
            base_url: Some(url.as_str()),
            scope_root,
            tree,
            disabled,
        };
        let Some(id) = engine.add_sheet_with(text, acss::Origin::Author, &media, before, setup)
        else {
            return;
        };
        self.node_sheets.insert(
            node_id,
            NodeSheet {
                id,
                requested: HashSet::default(),
                key: None,
                disabled: false,
                media,
                url: url.to_string(),
            },
        );
        if let Some(element) = self.nodes[node_id].element_data_mut() {
            element.special_data = SpecialElementData::Stylesheet;
        }
        self.stylesheet_generation += 1;
        self.request_imports(node_id, load);
        self.font_faces_changed();
    }

    /// `moved`, in the document before and after, were put under `parent`: the sheets of the `<style>`s
    /// and `<link>`s in them cascade from there. As in Chrome a `<style>` whose sheet a script has
    /// gets a new one: these are returned. A `<link>` keeps its sheet, which Chrome loads again
    /// from its cache.
    pub(crate) fn move_sheets_of(&mut self, parent: NodeId, moved: &[NodeId]) -> Vec<NodeId> {
        let is_moved = |doc: &Self, owner: NodeId| {
            let mut at = Some(owner);
            while let Some(id) = at {
                let above = doc.nodes.get(id).and_then(crate::Node::parent_or_host);
                if above == Some(parent) {
                    return moved.contains(&id);
                }
                at = above;
            }
            false
        };
        if !self.node_sheets.keys().any(|&id| is_moved(self, id)) {
            return Vec::new();
        }
        let owners: Vec<NodeId> = self.stylesheet_owner_nodes().collect();
        let mut anew = Vec::new();
        let mut before = self.adopted.first();
        for owner in owners.into_iter().rev() {
            let Some(sheet) = self.node_sheets.get(&owner) else {
                continue;
            };
            let (id, seen) = (sheet.id, sheet.key.is_some());
            if is_moved(self, owner) {
                let is_style = self.nodes[owner]
                    .data
                    .is_element_with_tag_name(&local_name!("style"));
                if is_style && seen {
                    anew.push(owner);
                    continue;
                }
                let (scope_root, tree) = self.sheet_scope(owner, is_style);
                let engine = self.acss.engine.get_mut();
                engine.move_sheet(id, before);
                engine.set_sheet_scope_root(id, scope_root);
                engine.set_sheet_tree(id, tree);
            }
            before = Some(id);
        }
        self.stylesheet_generation += 1;
        self.font_faces_changed();
        anew
    }

    /// The element whose `@scope` without a root the sheet of `owner` has, and the host of the
    /// shadow tree it is for
    fn sheet_scope(
        &self,
        owner: NodeId,
        is_style: bool,
    ) -> (Option<acss::NodeId>, Option<acss::NodeId>) {
        let scope_root = self.nodes[owner]
            .dom_parent()
            .map(|p| self.nodes[p].shadow_host().unwrap_or(p))
            .filter(|&p| is_style && self.nodes[p].is_element())
            .map(|p| acss::NodeId::from_u64(p.as_u64()));
        let tree = self
            .shadow_host_of(owner)
            .map(|host| acss::NodeId::from_u64(host.as_u64()));
        (scope_root, tree)
    }

    /// `node_id` is about to lose the sheet it has: a script that has the sheet's key keeps it as a
    /// sheet of its own, with the rules it has now
    fn part_from_script(&mut self, node_id: NodeId) {
        let Some(sheet) = self.node_sheets.get_mut(&node_id) else {
            return;
        };
        let Some(key) = sheet.key.take() else {
            return;
        };
        let engine = self.acss.engine.get_mut();
        let text = engine.sheet_css_text(sheet.id).unwrap_or_default();
        let disabled = sheet.disabled;
        let (media, url) = (sheet.media.clone(), sheet.url.clone());
        let opaque = self
            .stylesheet_source(node_id)
            .is_some_and(|(_, opaque, _)| opaque);
        self.adopted.quirks = self.quirks_mode();
        self.adopted
            .take_over(key, text, media, disabled, url, opaque);
    }

    /// Take the sheet of a `<style>` / `<link>` out of acss
    pub(crate) fn remove_stylesheet_of_node(&mut self, node_id: NodeId) {
        self.part_from_script(node_id);
        let Some(sheet) = self.node_sheets.remove(&node_id) else {
            return;
        };
        self.acss.engine.get_mut().remove_sheet(sheet.id);
        if let Some(element) = self
            .nodes
            .get_mut(node_id)
            .and_then(|n| n.element_data_mut())
            && matches!(element.special_data, SpecialElementData::Stylesheet)
        {
            element.special_data = SpecialElementData::None;
        }
        self.sheet_sources.remove(&node_id);
        self.stylesheet_generation += 1;
        self.font_faces_changed();
    }

    /// The `media` attribute of a `<style>` / `<link>` changed: its sheet (if it has one) applies
    /// under the new list from now on
    pub(crate) fn update_stylesheet_media(&mut self, node_id: NodeId) {
        if let Some(request) = self.sheet_loads.get(&node_id).map(|load| load.request)
            && !self.link_applies(node_id)
        {
            self.pending_critical_resources.remove(&request);
        }
        let Some(id) = self.node_sheet(node_id) else {
            return;
        };
        let media = self.sheet_media_text(node_id);
        self.acss.engine.get_mut().set_sheet_media(id, &media);
        if let Some(sheet) = self.node_sheets.get_mut(&node_id) {
            sheet.media = media;
        }
        self.stylesheet_generation += 1;
        self.font_faces_changed();
    }

    /// Fetch the `@import`s of `node_id`'s sheet acss has no sheet for yet; the `<link>` fetch
    /// `load` waits for each
    pub(crate) fn request_imports(&mut self, node_id: NodeId, load: Option<Arc<SheetLoad>>) {
        let Some(sheet) = self.node_sheets.get(&node_id) else {
            return;
        };
        let id = sheet.id;
        let pending = self.acss.engine.borrow().pending_imports(id);
        for import in pending {
            let key = (import.path.clone(), import.url.clone());
            let Some(sheet) = self.node_sheets.get_mut(&node_id) else {
                return;
            };
            if !sheet.requested.insert(key) {
                continue;
            }
            let Ok(url) = Url::parse(&import.url) else {
                self.acss.engine.get_mut().set_import_sheet(
                    id,
                    &import.path,
                    &import.url,
                    None,
                    None,
                    true,
                );
                continue;
            };
            // what a data: URL holds is here already
            if url.scheme() == "data" {
                let text = crate::net::data_url_bytes(&url).and_then(|b| String::from_utf8(b).ok());
                let loaded = Some(url.as_str());
                self.import_loaded(
                    node_id,
                    id,
                    &import.path,
                    &import.url,
                    text.as_deref(),
                    loaded,
                    true,
                    load.clone(),
                );
                continue;
            }
            if let Some(load) = &load {
                load.pending.fetch_add(1, Ordering::AcqRel);
            }
            let handler = ResourceHandler::boxed(
                self.tx.clone(),
                Some(node_id),
                self.shell_provider.clone(),
                ImportHandler {
                    sheet: id,
                    path: import.path,
                    url: import.url,
                    load: load.clone(),
                    opaque: false,
                },
            );
            self.net_provider
                .fetch(self.id(), self.build_request(url), handler);
        }
    }

    /// An `@import` of `node_id`'s sheet `sheet` was fetched (`text`, from `final_url`; readable by
    /// the page when `origin_clean`) or failed (`None`)
    #[allow(clippy::too_many_arguments)] // one call site, the fetch callback, passes each field
    pub(crate) fn import_loaded(
        &mut self,
        node_id: NodeId,
        sheet: acss::SheetId,
        path: &[usize],
        url: &str,
        text: Option<&str>,
        final_url: Option<&str>,
        origin_clean: bool,
        load: Option<Arc<SheetLoad>>,
    ) {
        if self.node_sheet(node_id) != Some(sheet) {
            return;
        }
        if self.acss.engine.get_mut().set_import_sheet(
            sheet,
            path,
            url,
            text,
            final_url,
            origin_clean,
        ) {
            self.stylesheet_generation += 1;
        }
        self.request_imports(node_id, load);
        self.font_faces_changed();
    }
}

#[cfg(test)]
mod tests {
    use crate::maps::HashMap;
    use std::sync::{Arc, Mutex};

    use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::net::SheetLoadState;
    use crate::{BaseDocument, DocumentConfig};

    /// Serves `files` by URL path at once (a missing one fails), counting the fetches of each
    #[derive(Default)]
    struct Files {
        files: HashMap<&'static str, &'static str>,
        /// Paths answered as opaque responses (another origin, no CORS)
        opaque: Vec<&'static str>,
        fetched: Mutex<HashMap<String, usize>>,
    }

    impl NetProvider for Files {
        fn fetch(&self, _: usize, request: Request, mut handler: Box<dyn NetHandler>) {
            let path = request.url.path().to_owned();
            if self.opaque.contains(&path.as_str()) {
                handler.opaque();
            }
            *self
                .fetched
                .lock()
                .unwrap()
                .entry(path.clone())
                .or_default() += 1;
            match self.files.get(path.as_str()) {
                Some(text) => {
                    handler.bytes(request.url.to_string(), Bytes::from_static(text.as_bytes()))
                }
                None => handler.failed(request.url.to_string()),
            }
        }
    }

    fn page(html: &str, files: &[(&'static str, &'static str)]) -> (BaseDocument, Arc<Files>) {
        page_with(html, files, &[])
    }

    fn page_with(
        html: &str,
        files: &[(&'static str, &'static str)],
        opaque: &[&'static str],
    ) -> (BaseDocument, Arc<Files>) {
        let net = Arc::new(Files {
            files: files.iter().copied().collect(),
            opaque: opaque.to_vec(),
            ..Files::default()
        });
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            base_url: Some("http://test.local/".into()),
            net_provider: Some(net.clone()),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.handle_messages();
        doc.resolve(0.0);
        (doc, net)
    }

    /// A font context with no system fonts: Go Regular as `serif`, Go Mono as `sans-serif`, so
    /// that tests of family resolution do not depend on the machine's fonts
    fn go_fonts() -> parley::FontContext {
        use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};
        let mut ctx = parley::FontContext {
            source_cache: SourceCache::new_shared(),
            collection: Collection::new(CollectionOptions {
                shared: false,
                system_fonts: false,
            }),
        };
        let fonts: [(&'static [u8], GenericFamily); 2] = [
            (
                include_bytes!("../assets/test-fonts/go-regular.ttf"),
                GenericFamily::Serif,
            ),
            (
                include_bytes!("../assets/test-fonts/go-mono.ttf"),
                GenericFamily::SansSerif,
            ),
        ];
        for (bytes, generic) in fonts {
            let registered = ctx
                .collection
                .register_fonts(Blob::new(Arc::new(bytes) as _), None);
            ctx.collection
                .set_generic_families(generic, registered.iter().map(|(id, _)| *id));
        }
        ctx
    }

    fn page_in_fonts(html: &str, font_ctx: parley::FontContext) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(font_ctx),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn value(doc: &BaseDocument, id: &str, property: &str) -> String {
        doc.resolved_style_value(doc.get_element_by_id(id).unwrap(), property)
    }

    #[test]
    fn imports_load_nested_and_once_in_a_cycle() {
        let (doc, net) = page(
            "<style>@import 'a.css'; @import 'loop.css'; @import 'missing.css';</style><div id=t></div>",
            &[
                ("/a.css", "@import 'b.css'; #t { width: 77px }"),
                ("/b.css", "#t { height: 33px }"),
                ("/loop.css", "@import 'loop.css'; #t { order: 4 }"),
            ],
        );
        assert_eq!(value(&doc, "t", "width"), "77px");
        assert_eq!(value(&doc, "t", "height"), "33px");
        assert_eq!(value(&doc, "t", "order"), "4");
        let fetched = net.fetched.lock().unwrap();
        assert_eq!(
            fetched.get("/loop.css"),
            Some(&1),
            "a sheet that imports itself is fetched once"
        );
        assert_eq!(fetched.get("/missing.css"), Some(&1));
    }

    #[test]
    fn an_opaque_import_applies_but_its_rules_are_not_readable() {
        let (mut doc, _) = page_with(
            "<style id=s>@import 'x.css'; @import 'y.css';</style><div id=t></div>",
            &[
                ("/x.css", "#t { width: 5px }"),
                ("/y.css", "#t { height: 6px }"),
            ],
            &["/x.css"],
        );
        assert_eq!(value(&doc, "t", "width"), "5px");
        let style = doc.get_element_by_id("s").unwrap();
        let sheet = doc.sheet_key_of(style).unwrap();
        assert!(!doc.stylesheet_rules_readable(sheet, &[0]));
        assert_eq!(doc.stylesheet_rule_count(sheet, &[0]), None);
        assert!(doc.stylesheet_rules_readable(sheet, &[1]));
        assert_eq!(doc.stylesheet_rule_count(sheet, &[1]), Some(1));
    }

    #[test]
    fn font_faces_under_a_media_condition_load_when_it_starts_to_match() {
        let (mut doc, net) = page(
            "<style>@media (min-width: 1000px) { @font-face { font-family: W; src: url(w.ttf) } }</style>\
             <p style='font-family: W'>text",
            &[],
        );
        assert_eq!(net.fetched.lock().unwrap().get("/w.ttf"), None);
        doc.set_viewport(Viewport::new(1200, 600, 1.0, ColorScheme::Light));
        doc.resolve(0.0);
        assert_eq!(net.fetched.lock().unwrap().get("/w.ttf"), Some(&1));
        doc.handle_messages();
        doc.set_viewport(Viewport::new(800, 600, 1.0, ColorScheme::Light));
        doc.resolve(0.0);
        doc.set_viewport(Viewport::new(1300, 600, 1.0, ColorScheme::Light));
        doc.resolve(0.0);
        // the font was not found, which the face remembers (Chrome 159: `status` stays "error")
        assert_eq!(net.fetched.lock().unwrap().get("/w.ttf"), Some(&1));
    }

    #[test]
    fn a_link_settles_after_its_imports() {
        let (mut doc, _) = page(
            "<link id=l rel=stylesheet href=l.css><div id=t></div>",
            &[
                ("/l.css", "@import 'i.css'; #t { width: 10px }"),
                ("/i.css", "#t { height: 20px }"),
            ],
        );
        let link = doc.get_element_by_id("l").unwrap();
        assert_eq!(doc.stylesheet_load(link), Some(SheetLoadState::Loaded));
        assert_eq!(doc.take_settled_stylesheets(), vec![link]);
        assert_eq!(value(&doc, "t", "width"), "10px");
        assert_eq!(value(&doc, "t", "height"), "20px");

        let (mut doc, _) = page("<link id=l rel=stylesheet href=gone.css>", &[]);
        let link = doc.get_element_by_id("l").unwrap();
        assert_eq!(doc.stylesheet_load(link), Some(SheetLoadState::Failed));
        assert_eq!(doc.take_settled_stylesheets(), vec![link]);
        let key = doc.sheet_key_of(link).unwrap();
        assert_eq!(
            doc.stylesheet_rule_count(key, &[]),
            Some(0),
            "an empty sheet"
        );
        assert!(!doc.stylesheet_source(link).unwrap().1);

        let html = "<link id=l rel=stylesheet href=http://far.example/gone.css>";
        let (doc, _) = page(html, &[]);
        let (url, opaque, _) = doc.stylesheet_source(link).unwrap();
        assert_eq!((url, opaque), ("http://far.example/gone.css", true));
    }

    #[test]
    fn a_disabled_link_has_no_sheet_and_an_enabled_one_applies() {
        let files = [
            ("/a.css", "#a { width: 10px }"),
            ("/b.css", "#a { width: 20px }"),
        ];
        let html = "<html><head><link id=l rel=stylesheet disabled href=a.css>\
            <link id=x rel='alternate stylesheet' title=x href=b.css></head><body><div id=a></div>";
        let (mut doc, net) = page(html, &files);
        let id = |doc: &BaseDocument, id: &str| doc.get_element_by_id(id).unwrap();
        let (link, alternate) = (id(&doc, "l"), id(&doc, "x"));
        let disabled = crate::qual_name!("disabled");
        let width = |doc: &mut BaseDocument| {
            doc.handle_messages();
            doc.resolve(0.0);
            let a = doc.get_element_by_id("a").unwrap();
            doc.resolved_style_value(a, "width")
        };
        assert_eq!(width(&mut doc), "784px");
        assert_eq!(doc.stylesheet_load(link), None);
        assert_eq!(net.fetched.lock().unwrap().get("/a.css"), None);
        assert!(doc.sheet_key_of(link).is_none() && doc.sheet_key_of(alternate).is_some());

        doc.mutate().clear_attribute(link, disabled.clone());
        assert_eq!(width(&mut doc), "10px");
        let key = doc.sheet_key_of(link).unwrap();
        doc.mutate().set_attribute(link, disabled.clone(), "");
        assert_eq!(width(&mut doc), "784px");
        assert!(doc.sheet_key_of(link).is_none() && !doc.stylesheet_disabled(key));

        doc.mutate().set_attribute(alternate, disabled.clone(), "");
        doc.mutate().clear_attribute(alternate, disabled);
        assert_eq!(width(&mut doc), "20px");
        let key = doc.sheet_key_of(alternate).unwrap();
        doc.set_stylesheet_disabled(key, true);
        assert_eq!(width(&mut doc), "784px");
        doc.set_stylesheet_disabled(key, false);
        assert_eq!(width(&mut doc), "20px");
    }

    #[test]
    fn a_link_whose_type_is_not_css_has_no_sheet() {
        let files = [("/a.css", "#a { width: 10px }")];
        let html = "<html><head><link id=l rel=stylesheet type=text/less href=a.css></head><body><div id=a></div>";
        let (mut doc, net) = page(html, &files);
        let link = doc.get_element_by_id("l").unwrap();
        let attr = crate::qual_name!("type");
        doc.handle_messages();
        assert_eq!(doc.stylesheet_load(link), None);
        assert_eq!(net.fetched.lock().unwrap().get("/a.css"), None);
        for (to, applies) in [
            (Some(" TEXT/CSS "), true),
            (Some("text/css2"), false),
            (Some("text/css; charset=utf-8"), true),
            (Some("text/plain"), false),
            (Some(""), true),
            (Some("x"), false),
            (None, true),
        ] {
            match to {
                Some(to) => doc.mutate().set_attribute(link, attr.clone(), to),
                None => doc.mutate().clear_attribute(link, attr.clone()),
            }
            doc.handle_messages();
            assert_eq!(doc.sheet_key_of(link).is_some(), applies, "{to:?}");
        }
    }

    #[test]
    fn of_the_titled_sheets_those_of_the_first_title_apply() {
        let html = "<style>#a { width: 1px }</style><style id=p title=one>#a { width: 2px }</style>\
            <style id=q title=two>#a { width: 3px }</style><div id=a></div>";
        let (mut doc, _) = page(html, &[]);
        let width = |doc: &mut BaseDocument| {
            doc.resolve(0.0);
            let a = doc.get_element_by_id("a").unwrap();
            doc.resolved_style_value(a, "width")
        };
        assert_eq!(width(&mut doc), "2px");
        let other = doc.get_element_by_id("q").unwrap();
        let key = doc.sheet_key_of(other).unwrap();
        assert!(!doc.stylesheet_disabled(key), "it only does not apply");
        let title = crate::qual_name!("title");
        doc.mutate().set_attribute(other, title.clone(), "one");
        assert_eq!(width(&mut doc), "3px");
        doc.mutate().set_attribute(other, title.clone(), "three");
        assert_eq!(width(&mut doc), "2px");
        doc.mutate().clear_attribute(other, title);
        assert_eq!(width(&mut doc), "3px");
    }

    #[test]
    fn a_style_settles_once_its_imports_are_here() {
        let html = "<style id=s></style><style id=t>@import 'a.css'; @import 'no.css'</style>\
            <style id=u>@import 'data:text/css,@import %22data:text/css,p{color:red}%22'</style>";
        let (mut doc, _) = page(html, &[("/a.css", "")]);
        let id = |doc: &BaseDocument, id: &str| doc.get_element_by_id(id).unwrap();
        let (s, t, u) = (id(&doc, "s"), id(&doc, "t"), id(&doc, "u"));
        doc.handle_messages();
        let mut settled = doc.take_settled_stylesheets();
        settled.sort();
        assert_eq!(settled, vec![s, t, u]);
        assert_eq!(doc.stylesheet_load(s), Some(SheetLoadState::Loaded));
        assert_eq!(doc.stylesheet_load(t), Some(SheetLoadState::Failed));
        let key = doc.sheet_key_of(u).unwrap();
        assert_eq!(doc.stylesheet_rule_count(key, &[0, 0]), Some(1));

        let text = doc.mutate().create_text_node("p {}");
        doc.mutate().append_children(s, &[text]);
        assert_eq!(doc.take_settled_stylesheets(), vec![s]);
        doc.mutate().remove_node(s);
        assert_eq!(doc.stylesheet_load(s), None);
    }

    #[test]
    fn only_the_parsers_links_that_apply_block_rendering() {
        struct Never;
        impl NetProvider for Never {
            fn fetch(&self, _: usize, _: Request, _: Box<dyn NetHandler>) {}
        }
        let load = |links: &str| {
            let config = DocumentConfig {
                net_provider: Some(Arc::new(Never)),
                base_url: Some("https://page.example/".into()),
                ..Default::default()
            };
            let html = format!("<html><head>{links}</head><body><div id=t></div></body></html>");
            crate::test_html::load(&html, config)
        };
        for links in [
            "<link rel=stylesheet media=print href=a.css>",
            "<link rel=stylesheet disabled href=a.css>",
            "<link rel='alternate stylesheet' href=a.css>",
        ] {
            assert!(!load(links).has_pending_critical_resources(), "{links}");
        }
        let mut doc = load("<link id=l rel=stylesheet media=screen href=a.css>");
        assert!(doc.has_pending_critical_resources());
        let link = doc.get_element_by_id("l").unwrap();
        let media = crate::qual_name!("media");
        doc.mutate().set_attribute(link, media, "print");
        assert!(!doc.has_pending_critical_resources());

        doc.set_links_block_rendering(false);
        let rel = crate::qual_name!("rel");
        doc.mutate().clear_attribute(link, rel.clone());
        doc.mutate()
            .set_attribute(link, crate::qual_name!("media"), "screen");
        doc.mutate().set_attribute(link, rel, "stylesheet");
        assert_eq!(doc.stylesheet_load(link), Some(SheetLoadState::Loading));
        assert!(!doc.has_pending_critical_resources());

        let href = crate::qual_name!("href");
        doc.mutate().set_attribute(link, href.clone(), "");
        assert_eq!(
            doc.stylesheet_load(link),
            None,
            "an empty href links nothing"
        );
        doc.mutate().set_attribute(link, href.clone(), "b.css");
        assert_eq!(doc.stylesheet_load(link), Some(SheetLoadState::Loading));
        let mut m = doc.mutate();
        m.set_attribute(link, crate::qual_name!("rel"), "preload");
        m.set_attribute(link, crate::qual_name!("as"), "style");
        drop(m);
        assert_eq!(doc.stylesheet_load(link), Some(SheetLoadState::Loading));
        doc.mutate().set_attribute(link, href, "");
        assert_eq!(doc.stylesheet_load(link), None, "nor is anything preloaded");
    }

    #[test]
    fn a_request_says_whether_the_styles_ask_for_it() {
        #[derive(Default)]
        struct Asked(Mutex<Vec<(String, bool)>>);
        impl NetProvider for Asked {
            fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
                let asked = (request.url.path().to_owned(), handler.asked_by_styles());
                self.0.lock().unwrap().push(asked);
                if request.url.path() == "/a.css" {
                    let text = "@import 'b.css'; @font-face { font-family: f; src: url(f.woff) } \
                                div { background: url(c.png); font-family: f }";
                    handler.bytes(request.url.to_string(), Bytes::from_static(text.as_bytes()));
                }
            }
        }
        let net = Arc::new(Asked::default());
        let config = DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("https://page.example/".into()),
            ..Default::default()
        };
        let html = "<link rel=stylesheet href=a.css><img src=d.png><div>text</div>";
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let mut asked = net.0.lock().unwrap().clone();
        asked.sort();
        let asked: Vec<_> = asked.iter().map(|(url, of)| (url.as_str(), *of)).collect();
        assert_eq!(
            asked,
            [
                ("/a.css", false),
                ("/b.css", true),
                ("/c.png", true),
                ("/d.png", false),
                ("/f.woff", true)
            ]
        );
    }

    #[test]
    fn a_link_s_request_says_what_its_response_has_to_match() {
        #[derive(Default)]
        struct Asked(Mutex<Vec<(String, String)>>);
        impl NetProvider for Asked {
            fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
                let asked = (
                    request.url.path().to_owned(),
                    handler.integrity().to_owned(),
                );
                self.0.lock().unwrap().push(asked);
            }
        }
        let net = Arc::new(Asked::default());
        let config = DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("https://page.example/".into()),
            ..Default::default()
        };
        let html = "<link rel=stylesheet href=a.css integrity=sha256-a>\
                    <link rel=preload as=script href=b.js integrity=sha256-b><link rel=stylesheet href=c.css>";
        let _doc = crate::test_html::load(html, config);
        let mut asked = net.0.lock().unwrap().clone();
        asked.sort();
        let asked: Vec<_> = (asked.iter())
            .map(|(url, of)| (url.as_str(), of.as_str()))
            .collect();
        assert_eq!(
            asked,
            [
                ("/a.css", "sha256-a"),
                ("/b.js", "sha256-b"),
                ("/c.css", "")
            ]
        );
    }

    #[test]
    fn a_lazy_image_waits_until_it_is_asked_for() {
        #[derive(Default)]
        struct Asked(Mutex<Vec<String>>);
        impl NetProvider for Asked {
            fn fetch(&self, _: usize, request: Request, _: Box<dyn NetHandler>) {
                self.0.lock().unwrap().push(request.url.path().to_owned());
            }
        }
        let net = Arc::new(Asked::default());
        let config = DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("https://page.example/".into()),
            ..Default::default()
        };
        let mut doc = crate::test_html::load("<div id=t></div>", config);
        doc.set_defers_lazy_images(true);
        let host = doc.get_element_by_id("t").unwrap();
        let mut image = |src: &str, loading: Option<&str>| {
            let mut m = doc.mutate();
            let id = m.create_element(crate::qual_name!("img", html), Vec::new());
            if let Some(loading) = loading {
                m.set_attribute(id, crate::qual_name!("loading"), loading);
            }
            m.set_attribute(id, crate::qual_name!("src"), src);
            m.append_children(host, &[id]);
            id
        };
        image("a.png", None);
        image("b.png", Some("eager"));
        let (near, changed, gone) = (
            image("c.png", Some("LAZY")),
            image("d.png", Some("lazy")),
            image("e.png", Some("lazy")),
        );
        let asked = || net.0.lock().unwrap().clone();
        assert_eq!(asked(), ["/a.png", "/b.png"]);
        assert_eq!(doc.lazy_images().len(), 3);
        doc.load_lazy_image(near);
        doc.mutate()
            .clear_attribute(changed, crate::qual_name!("loading"));
        assert_eq!(asked()[2..], ["/c.png", "/d.png"]);
        assert!(doc.is_image_pending(near) && !doc.is_lazy_image(near));
        doc.mutate().clear_attribute(gone, crate::qual_name!("src"));
        doc.load_lazy_image(gone);
        assert_eq!((asked().len(), doc.lazy_images().len()), (4, 0));
        // the poster of a video as well
        let mut m = doc.mutate();
        let video = m.create_element(crate::qual_name!("video", html), Vec::new());
        m.set_attribute(video, crate::qual_name!("loading"), "lazy");
        m.set_attribute(video, crate::qual_name!("poster"), "f.png");
        m.append_children(host, &[video]);
        drop(m);
        assert_eq!((asked().len(), doc.lazy_images().len()), (4, 1));
        let eager = crate::qual_name!("loading");
        doc.mutate().set_attribute(video, eager, "eager");
        assert_eq!(asked()[4..], ["/f.png"]);
    }

    #[test]
    fn a_shadow_root_childs_style_applies_to_its_tree_only() {
        let (mut doc, _) = page(
            "<x-host id=host><style id=s>:host { z-index: 3 } b { z-index: 2 }</style><b id=inner></b></x-host><b id=out></b>",
            &[],
        );
        assert_eq!(value(&doc, "out", "z-index"), "2");
        assert_eq!(value(&doc, "host", "z-index"), "auto");
        let id = |doc: &BaseDocument, id: &str| doc.get_element_by_id(id).unwrap();
        let (host, style, inner) = (id(&doc, "host"), id(&doc, "s"), id(&doc, "inner"));
        let mut m = doc.mutate();
        let root = m.attach_shadow(host, false);
        m.append_children(root, &[style, inner]);
        drop(m);
        doc.resolve(0.0);
        assert_eq!(value(&doc, "out", "z-index"), "auto");
        assert_eq!(doc.resolved_style_value(inner, "z-index"), "2");
        assert_eq!(value(&doc, "host", "z-index"), "3");
        doc.mutate().append_children(host, &[style]);
        doc.resolve(0.0);
        assert_eq!(value(&doc, "out", "z-index"), "2");
        assert_eq!(doc.resolved_style_value(inner, "z-index"), "auto");
    }

    #[test]
    fn sheets_cascade_in_tree_order() {
        let (mut doc, _) = page(
            "<div id=t></div><style id=late>#t { z-index: 2 }</style>",
            &[],
        );
        assert_eq!(value(&doc, "t", "z-index"), "2");
        // a sheet inserted before the existing one cascades before it
        let late = doc.get_element_by_id("late").unwrap();
        {
            let mut m = doc.mutate();
            let early = m.create_element(crate::qual_name!("style", html), vec![]);
            let text = m.create_text_node("#t { z-index: 1 }");
            m.append_children(early, &[text]);
            m.insert_nodes_before(late, &[early]);
        }
        doc.resolve(0.0);
        assert_eq!(value(&doc, "t", "z-index"), "2");
        assert_eq!(doc.stylesheet_owner_nodes().count(), 2);
    }

    #[test]
    fn sheets_that_move_cascade_from_their_new_place() {
        let (mut doc, _) = page(
            "<div id=t></div><style id=a>#t { z-index: 1 }</style><p id=p><style id=b>#t { z-index: 2 }</style></p>",
            &[],
        );
        let [a, b, p] = ["a", "b", "p"].map(|id| doc.get_element_by_id(id).unwrap());
        let look = |doc: &mut BaseDocument| {
            doc.resolve(0.0);
            value(doc, "t", "z-index")
        };
        assert_eq!(look(&mut doc), "2");
        let sheet = doc.node_sheet(b);
        doc.mutate().insert_nodes_before(a, &[p]);
        assert_eq!(look(&mut doc), "1", "with what it is in");
        assert_eq!(doc.node_sheet(b), sheet, "the same sheet");
        let key = doc.sheet_key_of(a);
        doc.mutate().insert_nodes_before(p, &[a]);
        assert_eq!(look(&mut doc), "2");
        assert_ne!(doc.sheet_key_of(a), key, "a script has the old one");
    }

    #[test]
    fn the_ua_sheet_loses_no_rule_to_acss() {
        let (doc, _) = page("", &[]);
        let engine = doc.acss.engine.borrow();
        for (_, id) in &doc.ua_sheets {
            let stats = engine.sheet_stats(*id).unwrap();
            assert_eq!(stats.invalid_rules, 0, "{stats:?}");
        }
    }

    /// The values Chrome computes for these (its UA sheet and the HTML spec's rendering section)
    #[test]
    fn ua_sheet_values_follow_the_html_spec() {
        let (doc, _) = page(
            "<pre id=pre>x</pre><p><code id=code>c</code><kbd id=kbd>k</kbd><samp id=samp>s</samp><tt id=tt>t</tt></p>\
             <listing id=listing>l</listing><div style='font-size: 15px'><code id=code15>c</code><listing id=listing15>l</listing></div>\
             <bdo id=bdo dir=rtl>b</bdo><bdo id=bdo2>b</bdo><pre id=pauto dir=auto>p</pre><textarea id=tauto dir=auto></textarea>\
             <input id=iauto dir=auto type=search><input id=itext dir=auto>\
             <dialog id=dlg open>d</dialog><marquee id=mq>m</marquee>\
             <table><tr><td>x</td></tr><form id=tf></form></table>",
            &[],
        );
        for id in ["pre", "code", "kbd", "samp", "tt", "listing"] {
            assert_eq!(value(&doc, id, "font-family"), "monospace", "{id}");
            assert_eq!(value(&doc, id, "font-size"), "13px", "{id}");
        }
        assert_eq!(value(&doc, "code15", "font-size"), "15px");
        assert_eq!(value(&doc, "listing15", "font-size"), "15px");
        assert_eq!(value(&doc, "bdo", "unicode-bidi"), "isolate-override");
        assert_eq!(value(&doc, "bdo2", "unicode-bidi"), "isolate-override");
        assert_eq!(value(&doc, "pauto", "unicode-bidi"), "plaintext");
        assert_eq!(value(&doc, "tauto", "unicode-bidi"), "plaintext");
        assert_eq!(value(&doc, "iauto", "unicode-bidi"), "plaintext");
        assert_ne!(value(&doc, "itext", "unicode-bidi"), "plaintext");
        let px = |id: &str, property: &str| {
            let text = value(&doc, id, property);
            text.trim_end_matches("px").parse::<f32>().unwrap()
        };
        let dialog = value(&doc, "dlg", "width");
        assert!(
            px("dlg", "width") < 40.0,
            "the dialog fits its content: {dialog}"
        );
        let marquee = value(&doc, "mq", "width");
        assert!(
            px("mq", "width") > 700.0,
            "the marquee fills the line: {marquee}"
        );
        assert_eq!(value(&doc, "tf", "display"), "none");
    }

    /// `border`, `cellspacing` and `cellpadding` on a table, as Chrome computes them
    #[test]
    fn table_attributes_map_to_the_table_and_its_cells() {
        let (mut doc, _) = page(
            "<table id=cp cellpadding=7 cellspacing=5 border=3><tr><td id=cpc>x</td></tr></table>\
             <table id=b0 border=0px><tbody><tr><td id=b0c>x</td></tr></tbody></table>\
             <table id=bx border=abc><thead><tr><th id=bxc>x</th></tr></thead></table>\
             <table id=ra border=1 rules=all><tr><td id=rac>x</td></tr></table>\
             <table id=fv border=2 frame=void><tr><td id=fvc>x</td></tr></table>\
             <table id=plain><tr><td id=plainc>x</td></tr></table>\
             <table id=nested cellpadding=4><tr><td id=outer><table><tr><td id=inner>x</td></tr></table></td></tr></table>",
            &[],
        );
        let get = |doc: &BaseDocument, id: &str, props: &[&str]| {
            props.iter().map(|p| value(doc, id, p)).collect::<Vec<_>>()
        };
        let table = ["border-spacing", "border-top-width", "border-top-style"];
        let cell = ["padding-top", "border-top-width", "border-top-style"];
        assert_eq!(get(&doc, "cp", &table), ["5px", "3px", "outset"]);
        assert_eq!(get(&doc, "cpc", &cell), ["7px", "1px", "inset"]);
        assert_eq!(get(&doc, "b0", &table), ["2px", "0px", "none"]);
        assert_eq!(get(&doc, "b0c", &cell), ["1px", "0px", "none"]);
        assert_eq!(get(&doc, "bx", &table), ["2px", "1px", "outset"]);
        assert_eq!(get(&doc, "bxc", &cell), ["1px", "1px", "inset"]);
        assert_eq!(get(&doc, "ra", &["border-top-style"]), ["outset"]);
        assert_eq!(
            get(&doc, "rac", &["border-top-style", "border-top-width"]),
            ["solid", "1px"]
        );
        assert_eq!(get(&doc, "fv", &["border-top-style"]), ["hidden"]);
        assert_eq!(get(&doc, "plain", &table), ["2px", "0px", "none"]);
        assert_eq!(get(&doc, "plainc", &cell), ["1px", "0px", "none"]);
        assert_eq!(value(&doc, "outer", "padding-top"), "4px");
        assert_eq!(value(&doc, "inner", "padding-top"), "1px");

        let cp = doc.get_element_by_id("cp").unwrap();
        let plain_row = doc
            .get_node(doc.get_element_by_id("plainc").unwrap())
            .unwrap()
            .parent
            .unwrap();
        let mut m = doc.mutate();
        m.set_attribute(cp, crate::qual_name!("cellpadding"), "9");
        m.set_attribute(cp, crate::qual_name!("border"), "0");
        let row = m.create_element(crate::qual_name!("tr", html), vec![]);
        let added = m.create_element(crate::qual_name!("td", html), vec![]);
        m.append_children(row, &[added]);
        m.append_children(cp, &[row]);
        m.append_children(cp, &[plain_row]);
        drop(m);
        doc.resolve(0.0);
        assert_eq!(get(&doc, "cpc", &cell), ["9px", "0px", "none"]);
        assert_eq!(doc.resolved_style_value(added, "padding-top"), "9px");
        assert_eq!(value(&doc, "plainc", "padding-top"), "9px");
        assert_eq!(get(&doc, "cp", &table), ["5px", "0px", "none"]);
        let mut m = doc.mutate();
        m.clear_attribute(cp, crate::qual_name!("cellpadding"));
        drop(m);
        doc.resolve(0.0);
        assert_eq!(value(&doc, "cpc", "padding-top"), "1px");
    }

    /// The other presentational attributes, as Chrome 159 maps them (measured with a page that sets each
    /// on each element)
    #[test]
    fn legacy_attributes_map_to_what_chrome_maps_them_to() {
        let (doc, _) = page(
            "<body text=red><div id=text></div>\
             <table id=bc bordercolor=lime border=1><tr id=row valign=TOP><td id=cell valign=bottom></td></tr></table>\
             <table id=rules rules=ROWS><tr><td id=ruled></td></tr></table>\
             <table id=wrong rules=foo frame=foo><tr><td id=wrongc></td></tr></table>\
             <table cellspacing=5% id=sp></table>\
             <hr id=hr1 align=right width=50 color=red size=1><hr id=hr2 noshade size=9><hr id=hr3 color=>\
             <span id=sa align=RIGHT></span><div id=da align=right></div>\
             <span id=bg bgcolor=red></span><input id=in align=right hspace=3 vspace=4>\
             <img id=im border=x width=3*><pre id=pre wrap></pre>\
             <div id=ed contenteditable></div><div id=dr draggable=true></div>\
             <fieldset id=fs><legend id=le align=CENTER></legend></fieldset>\
             <iframe id=fr frameborder=0></iframe>",
            &[],
        );
        let is = |id: &str, expected: &[(&str, &str)]| {
            for (property, wanted) in expected {
                assert_eq!(value(&doc, id, property), *wanted, "{id} {property}");
            }
        };
        let red = "rgb(255, 0, 0)";
        is("text", &[("color", red)]);
        is(
            "bc",
            &[
                ("border-top-style", "solid"),
                ("border-top-color", "rgb(0, 255, 0)"),
            ],
        );
        is("row", &[("vertical-align", "top")]);
        is(
            "cell",
            &[
                ("vertical-align", "bottom"),
                ("border-top-style", "solid"),
                ("border-top-color", "rgb(0, 255, 0)"),
            ],
        );
        is(
            "rules",
            &[
                ("border-collapse", "collapse"),
                ("border-top-style", "hidden"),
            ],
        );
        is(
            "ruled",
            &[("border-top-style", "solid"), ("border-left-style", "none")],
        );
        is(
            "wrong",
            &[
                ("border-collapse", "separate"),
                ("border-top-style", "none"),
            ],
        );
        is("wrongc", &[("border-top-style", "none")]);
        is("sp", &[("border-spacing", "2px")]);
        is(
            "hr1",
            &[
                ("margin-right", "0px"),
                ("border-top-style", "solid"),
                ("border-top-color", red),
                ("background-color", red),
                ("border-bottom-width", "0px"),
            ],
        );
        let grey = "rgb(128, 128, 128)";
        is(
            "hr2",
            &[
                ("border-top-color", grey),
                ("background-color", grey),
                ("height", "7px"),
            ],
        );
        is(
            "hr3",
            &[
                ("border-top-style", "solid"),
                ("background-color", "rgba(0, 0, 0, 0)"),
            ],
        );
        is("sa", &[("text-align", "right")]);
        is("da", &[("text-align", "-webkit-right")]);
        is("bg", &[("background-color", "rgba(0, 0, 0, 0)")]);
        is(
            "in",
            &[
                ("text-align", "start"),
                ("margin-left", "3px"),
                ("margin-top", "4px"),
            ],
        );
        is(
            "im",
            &[("border-top-width", "0px"), ("border-top-style", "solid")],
        );
        is("pre", &[("white-space", "pre-wrap")]);
        is("ed", &[("overflow-wrap", "break-word")]);
        is(
            "dr",
            &[("user-select", "none"), ("-webkit-user-drag", "element")],
        );
        is("le", &[("justify-self", "center"), ("text-align", "start")]);
        is(
            "fs",
            &[
                ("unicode-bidi", "normal"),
                ("border-top-color", "rgb(239, 239, 239)"),
            ],
        );
        is("fr", &[("border-top-width", "0px")]);
    }

    /// The margins of a `<body>`: `marginwidth` is of the left and the right, as `leftmargin` is where
    /// there is none
    #[test]
    fn body_margins_come_from_its_attributes() {
        let margins = |attributes: &str| {
            let (doc, _) = page(&format!("<body {attributes}><p id=p>"), &[]);
            let p = doc.get_element_by_id("p").unwrap();
            let body = doc.get_node(p).unwrap().dom_parent().unwrap();
            ["top", "right", "bottom", "left"]
                .map(|side| doc.resolved_style_value(body, &format!("margin-{side}")))
        };
        let all = "topmargin=1 leftmargin=2 rightmargin=3 bottommargin=4";
        assert_eq!(margins(all), ["1px", "2px", "1px", "2px"]);
        let all = "marginwidth=20 marginheight=10 topmargin=1 leftmargin=2";
        assert_eq!(margins(all), ["10px", "20px", "10px", "20px"]);
        assert_eq!(
            margins("marginwidth=x leftmargin=2"),
            ["8px", "2px", "8px", "2px"]
        );
    }

    /// `<body link>` and `<body alink>` colour the links, also once they change
    #[test]
    fn the_body_colours_its_links() {
        let (mut doc, _) = page(
            "<body link=red alink=lime><a id=a href=x>x</a><a id=plain>x</a>",
            &[],
        );
        assert_eq!(value(&doc, "a", "color"), "rgb(255, 0, 0)");
        assert_eq!(value(&doc, "plain", "color"), "rgb(0, 0, 0)");
        let a = doc.get_element_by_id("a").unwrap();
        let body = doc.get_node(a).unwrap().dom_parent().unwrap();
        doc.mutate()
            .set_attribute(body, crate::qual_name!("link"), "#00f");
        doc.resolve(0.0);
        assert_eq!(value(&doc, "a", "color"), "rgb(0, 0, 255)");
        doc.mutate()
            .clear_attribute(body, crate::qual_name!("link"));
        doc.resolve(0.0);
        assert_eq!(value(&doc, "a", "color"), "rgb(0, 0, 238)");
    }

    /// The pointer over controls, as in Chrome: the pointer of what is around stays out
    #[test]
    fn controls_have_pointers_of_their_own() {
        let (doc, _) = page(
            "<div style='cursor: pointer'><input id=text><textarea id=area></textarea><button id=button></button>\
             <select id=select></select><input id=check type=checkbox><input id=off disabled>\
             <input id=image type=image><label id=label></label><span id=span></span></div>",
            &[],
        );
        for (id, wanted) in [
            ("text", "text"),
            ("area", "text"),
            ("button", "default"),
            ("select", "default"),
            ("check", "default"),
            ("off", "default"),
            ("image", "pointer"),
            ("label", "default"),
            ("span", "pointer"),
        ] {
            assert_eq!(value(&doc, id, "cursor"), wanted, "{id}");
        }
    }

    #[test]
    fn implicit_document_scope_stays_in_its_owner_element() {
        let (doc, _) = page(
            "<div><style>@scope { span { color: red } } :host { color: blue }</style><span id=inside></span></div><span id=outside></span>",
            &[],
        );
        assert_eq!(value(&doc, "inside", "color"), "rgb(255, 0, 0)");
        assert_eq!(value(&doc, "outside", "color"), "rgb(0, 0, 0)");
    }

    /// New text in a `<style>` that stays in the document replaces its rules in place: the same
    /// acss sheet, only what changed is restyled, a CSSOM-disabled sheet is enabled again (a new
    /// sheet for the new text, as in HTML), and a `<style>` that left and came back gets a new one
    /// Chrome 159
    #[test]
    fn the_text_of_elements_in_a_style_is_none_of_its_sheet() {
        let (mut doc, _) = page("<style id=s></style><div id=t></div>", &[]);
        let style = doc.get_element_by_id("s").unwrap();
        let mut m = doc.mutate();
        let inner = m.create_element(crate::qual_name!("b", html), vec![]);
        let other = m.create_text_node("zzz {");
        m.append_children(inner, &[other]);
        let texts = ["div { color: rgb(2, ", "3, 4) }"].map(|text| m.create_text_node(text));
        m.append_children(style, &[texts[0], inner, texts[1]]);
        drop(m);
        doc.resolve(0.0);
        assert_eq!(value(&doc, "t", "color"), "rgb(2, 3, 4)");
    }

    #[test]
    fn a_style_whose_text_changes_keeps_its_sheet() {
        let (mut doc, _) = page(
            "<style id=s>@keyframes k { to { opacity: 0 } } div { color: red }</style><div id=t></div><div id=u class=x></div>",
            &[],
        );
        let style = doc.get_element_by_id("s").unwrap();
        let text = doc.get_node(style).unwrap().children[0];
        let sheet = doc.node_sheet(style).unwrap();
        assert_eq!(value(&doc, "t", "color"), "rgb(255, 0, 0)");
        let set_text = |doc: &mut BaseDocument, css: &str| {
            let mut m = doc.mutate();
            m.set_node_text(text, css);
            drop(m);
            doc.resolve(0.0);
        };
        let stats = |doc: &BaseDocument| doc.acss.engine.borrow().restyle_stats();

        let before = stats(&doc);
        set_text(
            &mut doc,
            "@keyframes k { to { opacity: 0 } } div { color: red } ",
        );
        assert_eq!(doc.node_sheet(style), Some(sheet));
        let after = stats(&doc);
        assert_eq!(
            (after.full, after.elements),
            (before.full, before.elements),
            "the same rules restyle nothing"
        );

        set_text(
            &mut doc,
            "@keyframes k { to { opacity: 0 } } div { color: red } .x { color: green }",
        );
        assert_eq!(doc.node_sheet(style), Some(sheet));
        assert_eq!(value(&doc, "t", "color"), "rgb(255, 0, 0)");
        assert_eq!(value(&doc, "u", "color"), "rgb(0, 128, 0)");
        let last = stats(&doc);
        assert_eq!(
            last.full, before.full,
            "an appended rule restyles only the elements it matches"
        );
        assert!(
            last.elements - before.elements <= 1,
            "restyled {}",
            last.elements - before.elements
        );

        let key = doc.sheet_key_of(style).unwrap();
        assert!(doc.set_stylesheet_disabled(key, true));
        doc.resolve(0.0);
        assert_eq!(value(&doc, "u", "color"), "rgb(0, 0, 0)");
        set_text(&mut doc, "div { color: blue }");
        assert!(doc.stylesheet_disabled(key));
        let key = doc.sheet_key_of(style).unwrap();
        assert!(!doc.stylesheet_disabled(key));
        assert_eq!(value(&doc, "u", "color"), "rgb(0, 0, 255)");

        let parent = doc.get_node(style).unwrap().parent.unwrap();
        let mut m = doc.mutate();
        m.remove_node(style);
        drop(m);
        assert_eq!(doc.node_sheet(style), None);
        let mut m = doc.mutate();
        m.append_children(parent, &[style]);
        drop(m);
        doc.resolve(0.0);
        assert!(doc.node_sheet(style).is_some_and(|again| again != sheet));
        assert_eq!(value(&doc, "t", "color"), "rgb(0, 0, 255)");
    }

    #[test]
    fn the_text_of_a_style_is_css_as_it_is_written_and_only_of_the_css_type() {
        let (mut doc, _) = page(
            "<style>.a { width: 1px } .b[title='&lt;'] { width: 2px } .b[title='<'] { width: 3px }</style>\
             <style id=t type=text/template>.a { width: 4px }</style>\
             <div id=a class=a></div><div id=b class=b title='&amp;lt;'></div>",
            &[],
        );
        assert_eq!(value(&doc, "a", "width"), "1px");
        assert_eq!(value(&doc, "b", "width"), "2px");
        let other = doc.get_element_by_id("t").unwrap();
        assert_eq!(doc.sheet_key_of(other), None);
    }

    /// An `@import` that new text of a `<style>` drops and brings back is fetched again
    #[test]
    fn a_style_whose_text_brings_back_an_import_loads_it_again() {
        let (mut doc, net) = page(
            "<style id=s>@import 'a.css';</style><div id=t></div>",
            &[("/a.css", "#t { width: 77px }")],
        );
        assert_eq!(value(&doc, "t", "width"), "77px");
        let style = doc.get_element_by_id("s").unwrap();
        let text = doc.get_node(style).unwrap().children[0];
        let set_text = |doc: &mut BaseDocument, css: &str| {
            let mut m = doc.mutate();
            m.set_node_text(text, css);
            drop(m);
            doc.handle_messages();
            doc.resolve(0.0);
        };
        set_text(&mut doc, "#t { height: 3px }");
        assert_ne!(value(&doc, "t", "width"), "77px");
        set_text(&mut doc, "@import 'a.css';");
        assert_eq!(value(&doc, "t", "width"), "77px");
        assert_eq!(net.fetched.lock().unwrap().get("/a.css"), Some(&2));
    }

    /// Text widths that depend on the font the family list resolves to, as in Chrome
    #[test]
    fn text_follows_optical_size_and_falls_back_to_serif() {
        let text = "This is bold, italic, struck, code and highlighted text.";
        let span = |id: &str, font: &str| {
            format!(
                "<span id={id} style='display: inline-block; white-space: nowrap; font: {font}'>{text}</span>"
            )
        };
        let html = [
            span("auto", "15px system-ui"),
            span("none", "15px system-ui; font-optical-sizing: none"),
            span("missing", "15px NoSuchFamily"),
            span("serif", "15px serif"),
            span("sans", "15px sans-serif"),
        ]
        .join("<br>");
        let width = |doc: &BaseDocument, id: &str| {
            let text = value(doc, id, "width");
            text.trim_end_matches("px").parse::<f32>().unwrap()
        };
        let doc = page_in_fonts(&html, go_fonts());
        assert_eq!(width(&doc, "missing"), width(&doc, "serif"));
        assert_ne!(width(&doc, "missing"), width(&doc, "sans"));
        // macOS's system font has an opsz axis: Chrome gives 355.8px and, without optical
        // sizing, 303.1px
        if cfg!(target_os = "macos") {
            let (doc, _) = page(&html, &[]);
            let (auto, none) = (width(&doc, "auto"), width(&doc, "none"));
            assert!(auto > none * 1.1, "{auto} vs {none}");
        }
    }

    /// Canvas text (`ctx.font`) resolves its family list and optical size as element text does
    #[test]
    fn canvas_text_picks_fonts_as_element_text() {
        let text = "This is bold, italic, struck, code and highlighted text.";
        let span = |id: &str, family: &str| {
            format!(
                "<span id={id} style='display: inline-block; white-space: nowrap; font: 15px {family}'>{text}</span>"
            )
        };
        let html = [span("ui", "system-ui"), span("missing", "NoSuchFamily")].join("<br>");
        let (mut doc, _) = page(&html, &[]);
        let element = |id: &str| {
            let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
            node.unrounded_layout().size.width
        };
        let (ui, missing) = (element("ui"), element("missing"));
        let mut canvas = |family: &str| {
            let css = &format!("font: 15px {family}");
            let font = crate::CanvasFont {
                css,
                lang: None,
                rtl: false,
            };
            doc.layout_canvas_text(text, &font).unwrap().layout.width()
        };
        // an inline-block is as wide as its text, rounded up to Blink's LayoutUnit (1/64px)
        let layout_unit = |width: f32| crate::layout::inline::ceil_to_layout_unit(width, 1.0);
        let system = canvas("system-ui");
        assert_eq!(layout_unit(system), ui, "{system} vs {ui}");
        assert_eq!(layout_unit(canvas("NoSuchFamily")), missing);
        assert_eq!(canvas("NoSuchFamily"), canvas("serif"));
        assert_eq!(canvas("\"NoSuchFamily\", NotThisOne"), canvas("serif"));
    }
}

#[cfg(test)]
mod user_agent_styles_tests {
    use crate::{BaseDocument, DocumentConfig, UserAgentStyles, UserAgentStylesheet};

    #[test]
    fn documents_start_from_the_prepared_user_agent_sheets() {
        assert!(UserAgentStyles::default_styles().shared().is_prepared());
        let extra = UserAgentStylesheet::parse("input[type=range] { width: 129px }");
        let styles =
            UserAgentStyles::new(vec![UserAgentStylesheet::default_sheet(), extra.clone()]);
        assert!(styles.shared().is_prepared());
        let mut doc = BaseDocument::new(DocumentConfig {
            ua_styles: Some(styles),
            ..Default::default()
        });
        assert_eq!(doc.ua_sheets.len(), 2);
        let own = doc.acss.engine.borrow().atom_count();
        let mut alone = acss::Engine::new();
        alone.add_sheet(crate::DEFAULT_CSS, acss::Origin::UserAgent, "", None);
        assert!(
            own * 10 < alone.atom_count(),
            "a document's own atoms: {own}, parsing the default sheet itself: {}",
            alone.atom_count()
        );
        doc.add_user_agent_stylesheet(extra.clone());
        assert_eq!(doc.ua_sheets.len(), 2);
        doc.remove_user_agent_stylesheet(&extra);
        assert_eq!(doc.ua_sheets.len(), 1);
    }
}
