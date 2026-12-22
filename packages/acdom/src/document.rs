use crate::NodeTree;
use crate::device::DeviceChanges;
use crate::layout::construct::ConstructionTask;
use crate::layout::damage::ALL_DAMAGE;
use crate::mutator::ViewportMut;
use crate::net::{Resource, ResourceHandler, ResourceLoadResponse, StylesheetHandler};
use crate::node::{ImageData, ImageKey, NodeFlags, SpecialElementData, Status, TextBrush};
use crate::scrolling::ScrollAnimationState;
use crate::selection::TextSelection;
use crate::sheets::{NodeSheet, UserAgentStylesheet};
use crate::traits::events::HitResult;
use crate::traits::navigation::{DummyNavigationProvider, NavigationProvider};
use crate::traits::net::{AbortSignal, DummyNetProvider, NetProvider, Request};
use crate::traits::node_id::NodeId;
use crate::traits::shell::{DummyShellProvider, ShellProvider, Viewport};
use crate::traversal::TreeTraverser;
use crate::url::DocumentUrl;
use crate::util::ImageType;
use crate::{
    DocumentConfig, DocumentMutator, DummyHtmlParserProvider, ElementData, HtmlParserProvider,
    MediaType, Node, NodeData, Printing, TextNodeData,
};
use linebender_resource_handle::Blob;
use markup5ever::{LocalName, local_name};
use parley::PlainEditorDriver;
use smallvec::SmallVec;
use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, RwLockReadGuard, RwLockWriteGuard};
use std::task::{Context as TaskContext, Waker};
use thin_vec::ThinVec;
use url::Url;

pub enum DocGuard<'a> {
    Ref(&'a BaseDocument),
    RefCell(std::cell::Ref<'a, BaseDocument>),
    RwLock(RwLockReadGuard<'a, BaseDocument>),
    Mutex(MutexGuard<'a, BaseDocument>),
}

impl Deref for DocGuard<'_> {
    type Target = BaseDocument;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => refcell_guard,
            Self::RwLock(rw_lock_read_guard) => rw_lock_read_guard,
            Self::Mutex(mutex_guard) => mutex_guard,
        }
    }
}

pub enum DocGuardMut<'a> {
    Ref(&'a mut BaseDocument),
    RefCell(std::cell::RefMut<'a, BaseDocument>),
    RwLock(RwLockWriteGuard<'a, BaseDocument>),
    Mutex(MutexGuard<'a, BaseDocument>),
}

impl Deref for DocGuardMut<'_> {
    type Target = BaseDocument;
    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => refcell_guard,
            Self::RwLock(rw_lock_read_guard) => rw_lock_read_guard,
            Self::Mutex(mutex_guard) => mutex_guard,
        }
    }
}

impl DerefMut for DocGuardMut<'_> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Ref(base_document) => base_document,
            Self::RefCell(refcell_guard) => &mut *refcell_guard,
            Self::RwLock(rw_lock_read_guard) => &mut *rw_lock_read_guard,
            Self::Mutex(mutex_guard) => &mut *mutex_guard,
        }
    }
}

/// Abstraction over wrappers around [`BaseDocument`] to allow for them all to
/// be driven by [`blitz-shell`](https://docs.rs/blitz-shell)
pub trait Document: Any + 'static {
    fn inner(&self) -> DocGuard<'_>;
    fn inner_mut(&mut self) -> DocGuardMut<'_>;

    /// Poll any pending async operations, and flush changes to the underlying [`BaseDocument`]
    fn poll(&mut self, task_context: Option<TaskContext>) -> bool {
        // Default implementation does nothing
        let _ = task_context;
        false
    }

    /// Get the [`Document`]'s id
    fn id(&self) -> usize {
        self.inner().id
    }
}

pub struct PlainDocument(pub BaseDocument);
impl Document for PlainDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(&self.0)
    }
    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(&mut self.0)
    }
}

impl Document for BaseDocument {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::Ref(self)
    }
    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::Ref(self)
    }
}

impl Document for Rc<RefCell<BaseDocument>> {
    fn inner(&self) -> DocGuard<'_> {
        DocGuard::RefCell(self.borrow())
    }

    fn inner_mut(&mut self) -> DocGuardMut<'_> {
        DocGuardMut::RefCell(self.borrow_mut())
    }
}

pub enum DocumentEvent {
    ResourceLoad(ResourceLoadResponse),
    /// acrender: one response of a `<link>`'s stylesheet fetch was sent before this (see SheetLoad)
    SheetResponse {
        load: Arc<crate::net::SheetLoad>,
        failed: bool,
    },
    /// A navigation originating from within an iframe's sub-document
    /// (e.g. a link click), to be applied to the iframe identified by `node_id`.
    NavigateIframe {
        node_id: NodeId,
        url: Url,
    },
}

/// acrender: see [`BaseDocument::memory`]
#[derive(Clone, Copy, Debug, Default)]
pub struct MemoryStats {
    /// Live nodes
    pub nodes: usize,
    /// Decoded images kept by URL (raster bytes)
    pub images: usize,
    pub image_bytes: usize,
    /// Fonts registered from @font-face loads, and their bytes (never unregistered)
    pub fonts: usize,
    pub font_bytes: usize,
    /// Parsed SVGs cached by source text (this document's), and their estimated bytes
    pub svg_cache: usize,
    pub svg_cache_bytes: usize,
    /// Stylesheets owned by <style> / <link> elements
    pub stylesheets: usize,
    /// Style rules and their declarations in the document's sheets (CSS-in-JS inserting rules
    /// grows these)
    pub selectors: usize,
    pub declarations: usize,
    /// Entries of the id attribute map
    pub id_map: usize,
    /// acrender: always 0, form owners are not tracked any more (blitz-dom submits no forms);
    /// kept for acde-base's stats
    pub form_controls: usize,
    /// acrender: always 0, style invalidation keeps no snapshots any more (acss compares
    /// element facts itself); kept for acde-base's stats
    pub snapshots: usize,
}

pub struct BaseDocument {
    /// ID of the document
    id: usize,

    // Config
    /// Base url for resolving linked resources (stylesheets, images, fonts, etc)
    pub(crate) url: DocumentUrl,
    // Viewport details such as the dimensions, HiDPI scale, and zoom factor,
    pub(crate) viewport: Viewport,
    /// CSS media type used to evaluate `@media` rules.
    pub(crate) media_type: MediaType,
    /// acrender: how the document is being printed, while it is
    pub(crate) printing: Option<Printing>,
    /// Changes to the device media queries see that have been requested since the
    /// last [`resolve`](Self::resolve), applied to acss (coalesced into a single
    /// device change) at the start of the next resolve.
    pub(crate) pending_device_changes: DeviceChanges,
    /// Whether incremental layout is enabled for this document. When disabled,
    /// every node is treated as damaged on every `resolve`, so the same damage
    /// pipeline reconstructs and relays out the whole tree.
    pub(crate) incremental_layout: bool,
    /// How deeply this document is nested within other documents
    /// (0 for a root document). Used to limit `<iframe>` nesting depth.
    pub(crate) subdocument_depth: usize,

    // Events
    pub(crate) tx: Sender<DocumentEvent>,
    // rx will always be Some, except temporarily while processing events
    pub(crate) rx: Option<Receiver<DocumentEvent>>,

    /// A slotmap-backed tree of nodes
    ///
    /// We pin the tree to a guarantee to the nodes it creates that the tree is stable in memory.
    /// There is no way to create the tree - publicly or privately - that would invalidate that invariant.
    pub(crate) nodes: Box<NodeTree>,

    /// The id of the root node (a Document node)
    pub(crate) root_node_id: NodeId,

    /// acrender: acss's element table, kept in step with the DOM
    pub(crate) acss: crate::acss_sync::AcssSync,
    /// acrender: the user-agent sheets, in the order they were added, and their acss sheets
    pub(crate) ua_sheets: Vec<(UserAgentStylesheet, acss::SheetId)>,

    // Parley contexts
    /// A Parley font context
    pub(crate) font_ctx: Arc<Mutex<parley::FontContext>>,
    /// A Parley layout context
    pub(crate) layout_ctx: parley::LayoutContext<TextBrush>,

    /// The real (non-anonymous) node which is currently hovered (if any).
    /// This is never a layout-generated (anonymous) node, so it remains valid
    /// across box-tree reconstruction.
    pub(crate) hover_node_id: Option<NodeId>,
    /// The precise (may be anonymous) layout node under the pointer (if any).
    /// This can be invalidated by box-tree reconstruction, and is re-resolved against
    /// fresh layout at the end of every `resolve` pass.
    pub(crate) hover_hit_node_id: Option<NodeId>,
    /// Whether the node which is currently hovered is a text node/span
    pub(crate) hover_node_is_text: bool,
    /// The last known pointer position in client coordinates (viewport-relative, unscrolled).
    pub(crate) last_client_pointer_position: Option<taffy::Point<f32>>,
    /// The node which is currently focussed (if any)
    pub(crate) focus_node_id: Option<NodeId>,
    /// The node which is currently active (if any)
    pub(crate) active_node_id: Option<NodeId>,
    /// The node which recieved a mousedown event (if any)
    pub(crate) mousedown_node_id: Option<NodeId>,
    /// The scrollbar thumb currently under the pointer, if any
    pub(crate) hovered_scrollbar: Option<crate::node::ScrollbarRef>,
    /// When each scroll container's overlay scrollbars were last shown
    /// (scrolled, or the pointer left the thumb), on the animation clock;
    /// `None` until the next resolve stamps it. Drives their fade-out.
    pub(crate) scrollbar_activity: HashMap<NodeId, Option<f64>>,
    /// acrender: the animation time of the last resolve, in seconds: the clock that smooth
    /// scrolls and the scrollbar fade run on, so every paint of a frame (the incremental one and
    /// the full page one that checks it) reads the same opacity, and an embedder's clock drives
    /// them as it drives CSS animations
    pub(crate) animation_clock: f64,
    /// acrender: the nodes with a scroll offset other than zero, clamped after layout
    pub(crate) scrolled_nodes: HashSet<NodeId>,
    /// acrender: the `position: sticky` boxes of the last layout, ancestors first
    pub(crate) sticky_nodes: Vec<NodeId>,
    /// acrender: the boxes a sticky offset moved since the last layout (the sticky ones, and the
    /// rows and cells of a sticky row group or row)
    pub(crate) sticky_shifted: HashSet<NodeId>,
    /// acrender: the out-of-flow boxes in the rows and row groups of the tables with sticky parts,
    /// by the nearest part they are in (laid out against a positioned part but hoisted to the
    /// table, they move with it when it sticks); listed with the sticky boxes after each layout
    pub(crate) sticky_part_boxes: HashMap<NodeId, Vec<NodeId>>,
    /// Whether and what kind of scroll animation is currently in progress
    pub(crate) scroll_animation: ScrollAnimationState,

    /// Text selection state (for non-input text)
    pub(crate) text_selection: TextSelection,

    // TODO: collapse animating state into a bitflags
    /// Whether there are active CSS animations/transitions (so we should re-render every frame)
    pub(crate) has_active_animations: bool,
    /// Whether there are subdocuments that are animating (so we should re-render every frame)
    pub(crate) subdoc_is_animating: bool,

    /// Map of id attribute values to node IDs for fast lookups.
    /// May contain multiple nodes for the same id: `get_element_by_id`
    /// returns the first in tree order.
    pub(crate) nodes_to_id: HashMap<String, SmallVec<[NodeId; 1]>>,
    /// acrender: map of the `name` of connected `embed`, `form`, `img` and `object` elements to
    /// node IDs, for the window's named properties (`named_element`)
    pub(crate) nodes_to_name: HashMap<String, SmallVec<[NodeId; 1]>>,
    /// Map of `<style>` and `<link>` node IDs to their acss sheets
    pub(crate) node_sheets: BTreeMap<NodeId, NodeSheet>,
    /// acrender: the constructed sheets the document and its shadow roots adopt (see `adopted.rs`)
    pub(crate) adopted: crate::adopted::AdoptedSheets,
    /// Incremented whenever a node's sheet changes (a stylesheet is
    /// added, replaced or removed), so that CSSOM wrappers can detect that
    /// their cached rule data is stale.
    pub(crate) stylesheet_generation: u64,
    /// Nodes that contain sub documents
    pub(crate) sub_document_nodes: HashSet<NodeId>,
    /// acrender: what each `<canvas>` has drawn (2D context commands, in its bitmap's pixels), painted
    /// into its content box
    pub(crate) canvas_pictures: HashMap<NodeId, Arc<acde_scene::Scene>>,
    /// acrender: each `<video>`'s intrinsic size (its current frame's), laid out like an image's
    pub(crate) video_sizes: HashMap<NodeId, (f32, f32)>,
    /// acrender: simple inline SVGs built straight from the DOM (see DocumentConfig::svg_text_only)
    pub(crate) svg_from_dom: bool,
    /// acrender: see DocumentConfig::svg_native
    pub(crate) svg_native: bool,
    /// acrender: SVG files inline `<use>` elements point into, by URL, and the inline `<svg>` roots waiting for each
    #[cfg(feature = "svg")]
    pub(crate) svg_sprites: HashMap<String, crate::net::SvgSprite>,
    /// acrender: the SVG files that what is in it refers to
    #[cfg(feature = "svg")]
    pub(crate) svg_files: crate::svg::Files,
    #[cfg(feature = "svg")]
    pub(crate) svg_sprite_waiters: HashMap<String, Vec<NodeId>>,
    /// acrender: pictures inline `<image>` elements link to, by URL and CORS mode, and the inline `<svg>` roots
    /// waiting for each
    #[cfg(feature = "svg")]
    pub(crate) svg_pictures: HashMap<(String, &'static str), crate::net::SvgPicture>,
    #[cfg(feature = "svg")]
    pub(crate) svg_picture_waiters: HashMap<(String, &'static str), Vec<NodeId>>,
    /// acrender: `DocumentConfig::skip_iframe_content`
    pub(crate) skip_iframe_content: bool,
    /// Load state (abort controller and in-flight request id) for each
    /// `<iframe>` element whose sub-document is loaded automatically
    pub(crate) iframe_loads: HashMap<NodeId, crate::iframe::IframeLoad>,
    /// Box construction deferred to `resolve_deferred_tasks`
    pub(crate) deferred_construction_nodes: Vec<ConstructionTask>,

    /// Nodes that contain custom widgets
    /// Rendering resources allocated by custom widgets that should be deallocated during the next render

    /// Cache of loaded images, keyed by URL. Allows reusing images across multiple
    /// elements without re-fetching from the network.
    pub(crate) image_cache: HashMap<ImageKey, ImageData>,
    /// acrender: fonts registered from @font-face loads (count, bytes), see `memory`
    pub(crate) fonts_registered: (usize, usize),
    /// acrender: the viewport (CSS px) the last layout ran for; resolve skips layout when it has not
    /// changed and nothing needs relayout
    pub(crate) laid_out_viewport: Option<(f32, f32)>,
    /// acrender: geometry generation `refresh_hover` last ran at
    pub(crate) hover_geometry_generation: u64,
    /// acrender: @font-face faces registered, by hash of bytes + descriptors (the blob is the one
    /// fontique keeps, so holding it costs nothing)
    pub(crate) font_faces: HashMap<u64, Vec<(Blob<u8>, String)>>,
    /// acrender: faces added through the CSS Font Loading API, by the caller's key (font_loading.rs)
    pub(crate) script_faces: HashMap<u64, crate::font_loading::ScriptFace>,
    /// acrender: see `net::FontSources`
    pub(crate) font_sources: crate::net::FontSources,
    /// acrender: the font database SVG `<text>` is laid out with (see svg_fonts), and the
    /// `font_generation` it was made at
    #[cfg(feature = "svg")]
    pub(crate) svg_fonts: Option<(u64, Arc<usvg::fontdb::Database>)>,
    /// acrender: this document's parsed SVGs (see util::SvgCache)
    pub(crate) svg_cache: crate::util::SvgCache,
    /// acrender: how it is shown, when it is the document of an SVG image (see [`crate::svg::SvgDocument`])
    #[cfg(feature = "svg")]
    pub(crate) svg_image: Option<Box<crate::svg::View>>,
    /// acrender: what is left to inflate of the SVG image it is the document of
    #[cfg(feature = "svg")]
    pub(crate) svgz: Option<crate::util::SvgzBudget>,
    /// acrender: bumped whenever the document's own faces change (an @font-face or a CSS Font Loading
    /// face registered or unregistered)
    pub(crate) font_generation: u64,
    /// acrender: image_cache keys, oldest first (evicted past IMAGE_CACHE_*)
    pub(crate) image_order: std::collections::VecDeque<ImageKey>,

    /// Tracks in-flight image requests. When an image is being fetched, additional
    /// requests for the same URL are queued here instead of starting new fetches.
    /// Value is a list of (node_id, image_type) pairs waiting for the image.
    pub(crate) pending_images: HashMap<ImageKey, Vec<(NodeId, ImageType)>>,

    /// Nodes whose `background-image`/`mask-image` layers need flushing to
    /// dedicated storage on the node because their style changed (populated by
    /// the style traversal and by pseudo-element box construction).
    pub(crate) pending_style_image_nodes: Vec<NodeId>,

    // Tracks in-flight "critical" resources (e.g. stylesheets linked from the `<head>`),
    // keyed by request id
    pub(crate) pending_critical_resources: HashSet<usize>,

    /// acrender: the current stylesheet or preload fetch of each `<link>` in the document (see
    /// SheetLoad), and the links whose fetch has settled since `take_settled_stylesheets`
    pub(crate) sheet_loads: HashMap<NodeId, Arc<crate::net::SheetLoad>>,
    pub(crate) settled_sheets: Vec<NodeId>,
    /// acrender: for the sheet each `<link>` has now, the URL it was fetched from, whether its
    /// response was opaque (NetHandler::opaque) and the id of the request that brought it, which
    /// tells this sheet from the one the link had before or gets later. Decided by the fetch
    /// that made the sheet, not by what the link's attributes say later
    pub(crate) sheet_sources: HashMap<NodeId, (String, bool, usize)>,

    // Service providers
    /// Network provider. Can be used to fetch assets.
    pub net_provider: Arc<dyn NetProvider>,
    /// Navigation provider. Can be used to navigate to a new page (bubbles up the event
    /// on e.g. clicking a Link)
    pub navigation_provider: Arc<dyn NavigationProvider>,
    /// Shell provider. Can be used to request a redraw or set the cursor icon
    pub shell_provider: Arc<dyn ShellProvider>,
    /// HTML parser provider. Used to parse HTML for setInnerHTML
    pub html_parser_provider: Arc<dyn HtmlParserProvider>,
    /// Carried on every sub-resource `Request` this document issues; aborting
    /// it cancels all in-flight fetches tied to this document. Set via
    /// [`DocumentConfig::abort_signal`].
    pub(crate) abort_signal: Option<AbortSignal>,
}

impl BaseDocument {
    /// Create a new (empty) [`BaseDocument`] with the specified configuration
    pub fn new(config: DocumentConfig) -> Self {
        static ID_GENERATOR: AtomicUsize = AtomicUsize::new(1);

        let id = ID_GENERATOR.fetch_add(1, Ordering::SeqCst);

        let font_ctx = config
            .font_ctx
            .map(|mut font_ctx| {
                font_ctx.source_cache.make_shared();
                // font_ctx.collection.make_shared();
                font_ctx
            })
            // acrender: a clone of the process's system font context (scanned once)
            .unwrap_or_else(crate::fonts::system_font_ctx);
        let mut font_ctx = font_ctx;
        if let Some(language) = &config.default_lang {
            crate::fonts::seed_language(&mut font_ctx.collection, language); // acrender
        }
        let font_ctx = Arc::new(Mutex::new(font_ctx));

        let viewport = config.viewport.unwrap_or_default();
        let media_type = config.media_type.unwrap_or_default();
        let mut nodes = Box::new(NodeTree::new());
        nodes.default_lang = config.default_lang.clone(); // acrender
        let nodes_to_id = HashMap::new();

        let base_url = config
            .base_url
            .and_then(|url| DocumentUrl::from_str(&url).ok())
            .unwrap_or_default();

        let net_provider = config
            .net_provider
            .unwrap_or_else(|| Arc::new(DummyNetProvider));
        let navigation_provider = config
            .navigation_provider
            .unwrap_or_else(|| Arc::new(DummyNavigationProvider));
        let shell_provider = config
            .shell_provider
            .unwrap_or_else(|| Arc::new(DummyShellProvider));
        let html_parser_provider = config
            .html_parser_provider
            .unwrap_or_else(|| Arc::new(DummyHtmlParserProvider));

        let (tx, rx) = channel();
        let ua_styles = config
            .ua_styles
            .unwrap_or_else(crate::UserAgentStyles::default_styles);

        let mut doc = Self {
            id,
            tx,
            rx: Some(rx),

            nodes,
            root_node_id: NodeId::default(),
            acss: crate::acss_sync::AcssSync::with_user_agent_styles(&ua_styles),
            ua_sheets: Vec::new(),
            nodes_to_id,
            nodes_to_name: HashMap::new(),
            viewport,
            media_type,
            printing: None, // acrender
            pending_device_changes: DeviceChanges::empty(),
            incremental_layout: config.incremental.unwrap_or(true),
            subdocument_depth: config.subdocument_depth,
            url: base_url,
            node_sheets: BTreeMap::new(),
            adopted: Default::default(),
            stylesheet_generation: 0,
            font_ctx,
            layout_ctx: parley::LayoutContext::new(),

            hover_node_id: None,
            hover_hit_node_id: None,
            hover_node_is_text: false,
            last_client_pointer_position: None,
            focus_node_id: None,
            active_node_id: None,
            mousedown_node_id: None,
            has_active_animations: false,
            subdoc_is_animating: false,
            sub_document_nodes: HashSet::new(),
            canvas_pictures: HashMap::new(),
            video_sizes: HashMap::new(),
            svg_from_dom: !config.svg_text_only,
            svg_native: config.svg_native,
            #[cfg(feature = "svg")]
            svg_sprites: HashMap::new(),
            #[cfg(feature = "svg")]
            svg_files: Default::default(),
            #[cfg(feature = "svg")]
            svg_sprite_waiters: HashMap::new(),
            #[cfg(feature = "svg")]
            svg_pictures: HashMap::new(),
            #[cfg(feature = "svg")]
            svg_picture_waiters: HashMap::new(),
            skip_iframe_content: config.skip_iframe_content,
            iframe_loads: HashMap::new(),

            deferred_construction_nodes: Vec::new(),
            image_cache: HashMap::new(),
            fonts_registered: (0, 0),
            laid_out_viewport: None,
            hover_geometry_generation: 0,
            #[cfg(feature = "svg")]
            svg_fonts: None,
            svg_cache: Default::default(),
            #[cfg(feature = "svg")]
            svg_image: None,
            #[cfg(feature = "svg")]
            svgz: None,
            font_generation: 0,
            font_faces: Default::default(),
            script_faces: Default::default(),
            font_sources: Default::default(),
            image_order: Default::default(),
            pending_images: HashMap::new(),
            pending_style_image_nodes: Vec::new(),
            pending_critical_resources: HashSet::new(),
            sheet_loads: HashMap::new(),
            settled_sheets: Vec::new(),
            sheet_sources: HashMap::new(),
            net_provider,
            navigation_provider,
            shell_provider,
            html_parser_provider,
            abort_signal: config.abort_signal,
            hovered_scrollbar: None,
            scrollbar_activity: HashMap::new(),
            animation_clock: 0.0,
            scrolled_nodes: HashSet::new(),
            sticky_nodes: Vec::new(),
            sticky_shifted: HashSet::new(),
            sticky_part_boxes: HashMap::new(),
            scroll_animation: ScrollAnimationState::None,
            text_selection: TextSelection::default(),
        };

        let device = doc.css_device();
        doc.acss.engine.get_mut().set_device(device);

        // Initialise document with root Document node
        doc.root_node_id = doc.create_node(NodeData::Document(Box::default()));
        doc.root_node_mut().flags.insert(NodeFlags::IS_IN_DOCUMENT);

        let ids = doc.acss.engine.get_mut().shared_sheets().to_vec();
        doc.ua_sheets = (ua_styles.sheets().iter().cloned())
            .zip(ids)
            .filter_map(|(sheet, id)| Some((sheet, id?)))
            .collect();

        doc
    }

    /// Set the Document's networking provider
    pub fn set_net_provider(&mut self, net_provider: Arc<dyn NetProvider>) {
        self.net_provider = net_provider;
    }

    /// Set the Document's navigation provider
    pub fn set_navigation_provider(&mut self, navigation_provider: Arc<dyn NavigationProvider>) {
        self.navigation_provider = navigation_provider;
    }

    /// Set the Document's shell provider
    pub fn set_shell_provider(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        self.shell_provider = shell_provider;
    }

    /// Set the Document's html parser provider
    pub fn set_html_parser_provider(&mut self, html_parser_provider: Arc<dyn HtmlParserProvider>) {
        self.html_parser_provider = html_parser_provider;
    }

    /// Set base url for resolving linked resources (stylesheets, images, fonts, etc)
    pub fn set_base_url(&mut self, url: &str) {
        self.url = DocumentUrl::from(Url::parse(url).unwrap());
    }

    /// The base url used for resolving linked resources (stylesheets, images, fonts, etc)
    pub fn base_url(&self) -> &Url {
        &self.url
    }

    pub fn tree(&self) -> &NodeTree {
        &self.nodes
    }

    pub fn id(&self) -> usize {
        self.id
    }

    /// Wrapper around [`crate::net::stamped_request`]. Use the free function
    /// when `&self` would conflict with a held `&mut` borrow on a field.
    pub(crate) fn build_request(&self, url: url::Url) -> Request {
        crate::net::stamped_request(url, self.abort_signal.as_ref())
    }

    pub fn favicon_url(&self) -> Option<String> {
        self.tree().iter().find_map(|(_, node)| {
            let data = &node.data;
            if !data.is_element_with_tag_name(&local_name!("link")) {
                return None;
            }
            let rel = data.attr(local_name!("rel"))?;
            if !rel
                .split_ascii_whitespace()
                .any(|v| v.eq_ignore_ascii_case("icon"))
            {
                return None;
            }
            data.attr(local_name!("href")).map(|s| s.to_string())
        })
    }

    pub fn get_node(&self, node_id: NodeId) -> Option<&Node> {
        self.nodes.get(node_id)
    }

    pub fn get_node_mut(&mut self, node_id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(node_id)
    }

    /// acrender: record whether `node_id` belongs to an XML document (XHTML, `DOMParser`, adoption into
    /// one). Selectors match tag and attribute names case-sensitively there. acss keeps its own copy
    /// of the flag, so set it through here rather than on the flags directly.
    pub fn set_in_xml_document(&mut self, node_id: NodeId, xml: bool) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        if node.flags.in_xml_document() == xml {
            return;
        }
        node.flags.set(NodeFlags::IN_XML_DOCUMENT, xml);
        self.acss_xml_document_changed(node_id);
    }

    /// acrender: whether `node_id`'s node document has a browsing context: it is not in a document
    /// the embedder marked inert ([`NodeFlags::IN_INERT_DOCUMENT`]) nor in a `<template>`'s contents
    pub fn has_browsing_context(&self, node_id: NodeId) -> bool {
        let mut at = Some(node_id);
        while let Some(id) = at {
            let Some(node) = self.nodes.get(id) else {
                return false;
            };
            if node.flags.in_inert_document()
                || node.flags.contains(NodeFlags::IS_TEMPLATE_CONTENTS)
            {
                return false;
            }
            at = node.parent;
        }
        true
    }

    /// acrender: whether an `<img>` has already started loading its current `src` (loaded, failed
    /// or still pending), so inserting or adopting it does not load it again
    pub(crate) fn image_known(&self, node_id: NodeId) -> bool {
        self.is_image_pending(node_id)
            || self.nodes[node_id].element_data().is_some_and(|e| {
                e.image_tried.is_some() && e.image_tried.as_deref() == e.image_source()
            })
    }

    /// acrender: whether `node_id` is an SVG `<image>` that is loaded as an `<img>` is (with usvg the
    /// `<svg>` around it loads it, see `svg_with_pictures`)
    pub(crate) fn shows_svg_picture(&self, node_id: NodeId) -> bool {
        #[cfg(feature = "svg")]
        return self.svg_native
            && self.nodes[node_id]
                .element_data()
                .is_some_and(crate::node::ElementData::is_svg_picture);
        #[cfg(not(feature = "svg"))]
        {
            let _ = node_id;
            false
        }
    }

    pub fn get_focussed_node_id(&self) -> Option<NodeId> {
        self.focus_node_id
            .or(self.try_root_element().map(|el| el.id))
    }

    pub fn mutate<'doc>(&'doc mut self) -> DocumentMutator<'doc> {
        DocumentMutator::new(self)
    }

    pub fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    /// Find the label's bound input elements:
    /// the element id referenced by the "for" attribute of a given label element
    /// or the first input element which is nested in the label
    /// Note that although there should only be one bound element,
    /// we return all possibilities instead of just the first
    /// in order to allow the caller to decide which one is correct
    pub fn label_bound_input_element(&self, label_node_id: NodeId) -> Option<&Node> {
        let label_element = self.nodes[label_node_id].element_data()?;
        if let Some(target_element_dom_id) = label_element.attr(local_name!("for")) {
            TreeTraverser::new(self)
                .filter_map(|id| {
                    let node = self.get_node(id)?;
                    let element_data = node.element_data()?;
                    if element_data.name.local != local_name!("input") {
                        return None;
                    }
                    let id = element_data.attr(local_name!("id"))?;
                    if id == target_element_dom_id {
                        Some(node)
                    } else {
                        None
                    }
                })
                .next()
        } else {
            TreeTraverser::new_with_root(self, label_node_id)
                .filter_map(|child_id| {
                    let node = self.get_node(child_id)?;
                    let element_data = node.element_data()?;
                    if element_data.name.local == local_name!("input") {
                        Some(node)
                    } else {
                        None
                    }
                })
                .next()
        }
    }

    pub fn toggle_checkbox(el: &mut ElementData) -> bool {
        let Some(is_checked) = el.checkbox_input_checked() else {
            return false;
        };
        let checked = !is_checked;
        el.set_checkbox_input_checked(checked);

        checked
    }

    pub fn toggle_radio(&mut self, radio_set_name: String, target_radio_id: NodeId) {
        let radio_ids: Vec<NodeId> = self
            .nodes
            .iter()
            .filter_map(|(i, node)| {
                let el = node.data.downcast_element()?;
                (el.attr(local_name!("name")) == Some(&radio_set_name)
                    && el.checkbox_input_checked().is_some())
                .then_some(i)
            })
            .collect();

        for i in radio_ids {
            let checked = i == target_radio_id;
            self.change_state(i, |node| {
                if let Some(el) = node.element_data_mut() {
                    el.set_checkbox_input_checked(checked);
                }
            });
        }
    }

    /// Toggle the `open` attribute of a `<details>` element, expanding or
    /// collapsing it. This is the default action triggered when the element's
    /// first `<summary>` child is activated.
    pub fn toggle_details_open(&mut self, details_id: NodeId) {
        use crate::qual_name;

        let node = &self.nodes[details_id];
        if !node.data.is_element_with_tag_name(&local_name!("details")) {
            return;
        }
        let is_open = node.data.has_attr(local_name!("open"));

        // Note: HTML attributes are in the empty (null) namespace, so the
        // QualName must not use the html namespace here, else it won't match
        // an `open` attribute created by the HTML parser.
        let mut mutator = self.mutate();
        if is_open {
            mutator.clear_attribute(details_id, qual_name!("open"));
        } else {
            mutator.set_attribute(details_id, qual_name!("open"), "");
        }
        drop(mutator);

        self.shell_provider.request_redraw();
    }

    /// acrender: set one declaration of the element's inline style (as
    /// `element.style.setProperty` does, see `edit_inline_style`); an invalid value changes nothing
    pub fn set_style_property(&mut self, node_id: NodeId, name: &str, value: &str) {
        if let Some(text) =
            self.edit_inline_style(node_id, &[crate::InlineEdit::Set(name, value, false)])
        {
            self.mutate()
                .set_attribute(node_id, crate::qual_name!("style"), &text);
        }
    }

    /// acrender: remove one declaration of the element's inline style
    pub fn remove_style_property(&mut self, node_id: NodeId, name: &str) {
        if let Some(text) =
            self.edit_inline_style(node_id, &[crate::InlineEdit::Set(name, "", false)])
        {
            self.mutate()
                .set_attribute(node_id, crate::qual_name!("style"), &text);
        }
    }

    pub fn sub_document_node_ids(&self) -> Vec<NodeId> {
        self.sub_document_nodes.iter().copied().collect()
    }

    pub fn set_sub_document(&mut self, node_id: NodeId, sub_document: Box<dyn Document>) {
        self.nodes[node_id]
            .element_data_mut()
            .unwrap()
            .set_sub_document(sub_document);
        self.sub_document_nodes.insert(node_id);
    }

    pub fn remove_sub_document(&mut self, node_id: NodeId) {
        self.nodes[node_id]
            .element_data_mut()
            .unwrap()
            .remove_sub_document();
        self.sub_document_nodes.remove(&node_id);
        if let Some(load) = self.iframe_loads.remove(&node_id) {
            load.abort_controller.abort();
        }
    }

    /// Poll all sub-documents (see [`Document::poll`]), allowing them to make progress
    /// on any pending async operations (e.g. JavaScript timers). Hosts which poll a
    /// wrapper around a [`BaseDocument`] should call this from their `poll` implementation.
    ///
    /// Returns `true` if any sub-document reported changes.
    pub fn poll_subdocuments(&mut self, waker: Option<&Waker>) -> bool {
        let mut has_changes = false;
        for node_id in self.sub_document_nodes.iter().copied() {
            let Some(sub_doc) = self
                .nodes
                .get_mut(node_id)
                .and_then(|node| node.subdoc_mut())
            else {
                continue;
            };
            let task_context = waker.map(TaskContext::from_waker);
            has_changes |= sub_doc.poll(task_context);
        }
        has_changes
    }

    pub fn root_node(&self) -> &Node {
        &self.nodes[self.root_node_id]
    }

    pub fn root_node_mut(&mut self) -> &mut Node {
        &mut self.nodes[self.root_node_id]
    }

    pub fn try_root_element(&self) -> Option<&Node> {
        self.root_node().first_element_child()
    }

    pub fn root_element(&self) -> &Node {
        self.root_node().first_element_child().unwrap()
    }

    /// acrender: a `lang` attribute's language reaches the fonts: its own fallback keys get the
    /// system's cascade list before text in it is laid out (`fonts::seed_language`)
    pub(crate) fn note_language(&self, language: &str) {
        let mut font_ctx = self.font_ctx.lock().unwrap_or_else(|p| p.into_inner());
        crate::fonts::seed_language(&mut font_ctx.collection, language);
    }

    pub fn create_node(&mut self, node_data: NodeData) -> NodeId {
        let tree_ptr = self.nodes.as_mut() as *mut NodeTree;
        let id = self
            .nodes
            .insert_with_key(|id| Node::new(tree_ptr, id, node_data));
        // acrender: upstream also added `id` to `changed_nodes` here, a set nothing read or cleared
        // (it grew with every node ever created)
        self.acss_created(id); // acrender
        id
    }

    /// Remove a node from the node tree, clearing any interaction state
    /// (hover/active/focus/mousedown/selection/drag/scrollbar) that references
    /// it so that stale NodeIds are never dereferenced after the slot is freed.
    pub(crate) fn remove_node_from_tree(&mut self, node_id: NodeId) -> Option<Node> {
        self.clear_interaction_state_for_removed_node(node_id);
        self.canvas_pictures.remove(&node_id);
        self.video_sizes.remove(&node_id);
        let node = self.nodes.remove(node_id)?;
        self.acss_destroyed(node_id, &node); // acrender
        self.forget_layout_child(&node, node_id);
        // acrender: paint geometry memoised for the current generation (layer offsets, the
        // overflow clips between a layer and its stacking context) may name this node; hit
        // testing before the next resolve recomputes it from the live tree
        self.nodes.bump_geometry_generation();
        Some(node)
    }

    /// acrender: a removed node's layout parent (an anonymous block, a `display: contents` ancestor's
    /// parent, a pseudo-element, ...) and containing block are not always its DOM parent, which is the only one marked
    /// damaged on removal: its layout / paint child lists kept the removed key, and the next layout
    /// (taffy's round_layout) indexed it ("invalid SlotMap key used", CodeMirror opening / closing).
    /// Every removal path (dropping a subtree, pseudo-elements, anonymous blocks, generated text)
    /// goes through `remove_node_from_tree`, so the lists are fixed here. The layout parent is
    /// marked for relayout only while its ancestors are all still in the tree: inside a subtree
    /// being dropped it is itself on its way out, and walking up would index a removed ancestor.
    fn forget_layout_child(&mut self, node: &Node, node_id: NodeId) {
        // An out-of-flow box is also listed by its containing block, which taffy's rounding pass
        // walks for every node whether or not it was laid out again (CodeMirror's position:
        // absolute cursor / selection layers, closing the editor)
        if let Some(block) = node
            .oof_containing_block
            .get()
            .and_then(|b| self.nodes.get(b))
        {
            block
                .hoisted_children
                .borrow_mut()
                .retain(|c| *c != node_id);
        }
        // acrender: a layer (a positioned box or a stacking-context root) is painted from a stacking
        // context's hoisted children, further up than its layout parent; they are only rebuilt for
        // damaged subtrees, and hit testing reads them before the next resolve
        // (a removed subtree's styles may already be gone: an out-of-flow box still has its block)
        let layer = node.oof_containing_block.get().is_some()
            || node.paints_as_layer(node.is_stacking_context_root(true));
        if layer {
            for start in [node.oof_containing_block.get(), node.layout_parent.get()] {
                let mut up = start;
                while let Some(ancestor) = up.and_then(|id| self.nodes.get_mut(id)) {
                    if let Some(children) = ancestor.paint_children.get_mut() {
                        children.retain(|c| *c != node_id);
                    }
                    if let Some(context) = ancestor.stacking_context.as_mut() {
                        context.forget(node_id);
                    }
                    up = ancestor.parent;
                }
            }
        }
        let Some(layout_parent) = node
            .layout_parent
            .get()
            .filter(|p| self.nodes.contains_key(*p))
        else {
            return;
        };
        let parent = &mut self.nodes[layout_parent];
        if let Some(children) = parent.layout_children.get_mut() {
            children.retain(|c| *c != node_id);
        }
        if let Some(children) = parent.paint_children.get_mut() {
            children.retain(|c| *c != node_id);
        }
        let mut up = parent.parent;
        while let Some(id) = up {
            match self.nodes.get(id) {
                Some(ancestor) => up = ancestor.parent,
                None => return,
            }
        }
        let parent = &mut self.nodes[layout_parent];
        parent.insert_damage(crate::layout::damage::ALL_DAMAGE);
    }

    /// The nearest element ancestor of `node_id` that is still in the
    /// document. Used to retarget hover/active state when the node they
    /// reference is removed. Tolerates already-removed ancestors (subtree
    /// teardown proceeds root-first) by giving up and returning `None`.
    fn nearest_surviving_element_ancestor(&self, node_id: NodeId) -> Option<NodeId> {
        let mut current = self.get_node(node_id)?.parent;
        while let Some(id) = current {
            let node = self.get_node(id)?;
            if node.is_element() && node.flags.is_in_document() {
                return Some(id);
            }
            current = node.parent;
        }
        None
    }

    /// Clear any interaction state (hover/active/focus/mousedown/selection/
    /// drag/scrollbar) that references `node_id`, which is being removed from
    /// the document, running the usual teardown steps. `node_id` must still be
    /// present in the slab.
    ///
    /// This matches browser semantics (WebKit `hoveredElementDidDetach` /
    /// `elementInActiveChainDidDetach`, Blink `HoveredElementDetached` /
    /// `ActiveChainNodeDetached`):
    /// - Hover and active retarget to the nearest surviving element ancestor
    ///   as a *transient bridge*: the HOVER/ACTIVE element-state bits along
    ///   the surviving chain stay lit (no one-frame gap in `:hover`/`:active`
    ///   styling), and the subsequent hover diff can unset exactly the right
    ///   bits. Hover is then re-resolved against the pointer position by
    ///   [`Self::refresh_hover`] at the end of the next resolve pass (the
    ///   analogue of WebKit's "fake mouse move"), which corrects the bridge
    ///   value — including cases where the removed node overflowed its
    ///   ancestor's box, so the ancestor was never truly under the pointer.
    /// - Focus resets to the body (encoded as `None`), running blur
    ///   side-effects (clearing focus element state and disabling IME for
    ///   text inputs).
    pub(crate) fn clear_interaction_state_for_removed_node(&mut self, node_id: NodeId) {
        if !self.nodes.contains_key(node_id) {
            return;
        }

        if self.hover_node_id == Some(node_id) {
            self.hover_node_id = self.nearest_surviving_element_ancestor(node_id);
            self.hover_node_is_text = false;
        }
        if self.hover_hit_node_id == Some(node_id) {
            self.hover_hit_node_id = None;
        }
        if self.active_node_id == Some(node_id) {
            self.active_node_id = self.nearest_surviving_element_ancestor(node_id);
        }
        if self.focus_node_id == Some(node_id) {
            let shell_provider = self.shell_provider.clone();
            self.nodes[node_id].blur(shell_provider);
            self.acss_state_changed(node_id); // acrender
            // Nothing on the chain contains the focus anymore. Only the surviving
            // ancestors need a snapshot for restyling: nodes in the removed subtree had
            // theirs dropped already and may be freed entirely.
            let mut maybe_id = Some(node_id);
            while let Some(node) = maybe_id.and_then(|id| self.get_node(id)) {
                let id = node.id;
                maybe_id = node.parent;
                if node.flags.is_in_document() {
                    self.change_state(id, |node| node.remove_focus_within());
                } else {
                    self.nodes[id].remove_focus_within();
                    self.acss_state_changed(id); // acrender
                }
            }
            self.focus_node_id = None;
        }
        if self.mousedown_node_id == Some(node_id) {
            self.mousedown_node_id = None;
        }
        if self.text_selection.anchor.node_or_parent == Some(node_id)
            || self.text_selection.focus.node_or_parent == Some(node_id)
        {
            self.text_selection.clear();
        }
        if self
            .hovered_scrollbar
            .is_some_and(|scrollbar| scrollbar.node_id == node_id)
        {
            self.hovered_scrollbar = None;
        }
        self.scrollbar_activity.remove(&node_id);
        self.scrolled_nodes.remove(&node_id);
    }

    pub(crate) fn drop_node_ignoring_parent(&mut self, node_id: NodeId) -> Option<Node> {
        self.drop_node_ignoring_parent_with(node_id, &mut |_| {})
    }

    /// Like [`Self::drop_node_ignoring_parent`], but calls `on_drop` with the id of
    /// every dropped node (the node itself and all of its descendants).
    pub(crate) fn drop_node_ignoring_parent_with(
        &mut self,
        node_id: NodeId,
        on_drop: &mut dyn FnMut(NodeId),
    ) -> Option<Node> {
        // acrender: an explicit stack rather than a call per level, so dropping a subtree tens of
        // thousands deep does not run the thread out of stack. The order is as before: a node, its
        // ::before subtree, its ::after subtree, its children's subtrees, then its anonymous blocks.
        let node = self.remove_node_from_tree(node_id);
        if let Some(node) = &node {
            on_drop(node_id);
            let mut steps = Vec::new();
            DropStep::queue(node, true, &mut steps);
            while let Some(step) = steps.pop() {
                match step {
                    DropStep::Node(id) => {
                        if let Some(node) = self.remove_node_from_tree(id) {
                            on_drop(id);
                            DropStep::queue(&node, true, &mut steps);
                        }
                    }
                    // Anonymous blocks live only in the slab, so deallocate the ones this
                    // node owns rather than leaking them.
                    DropStep::Anonymous(blocks) => {
                        for anon_id in blocks {
                            self.deallocate_anonymous_block(anon_id);
                        }
                    }
                }
            }
        }
        node
    }

    /// Deallocate an anonymous block created in a previous construction
    /// round, along with any anonymous blocks nested within it.
    pub(crate) fn deallocate_anonymous_block(&mut self, anon_id: NodeId) {
        // The block may already have been removed from the slab (e.g. a
        // whitespace-only anonymous block dropped during construction).
        if !self.nodes.contains_key(anon_id) {
            return;
        }

        // Free any anonymous blocks that this block owns before removing it (acrender: with an
        // explicit stack, nested blocks first in order, then the block that owns them).
        let mut stack = vec![(anon_id, false)];
        while let Some((id, owned_freed)) = stack.pop() {
            if owned_freed {
                self.remove_node_from_tree(id);
                continue;
            }
            if !self.nodes.contains_key(id) {
                continue;
            }
            let nested = std::mem::take(&mut self.nodes[id].anonymous_blocks);
            stack.push((id, true));
            stack.extend(nested.into_iter().rev().map(|nested_id| (nested_id, false)));
        }
    }

    pub fn create_text_node(&mut self, text: &str) -> NodeId {
        let content = text.to_string();
        let data = NodeData::Text(TextNodeData::new(content));
        self.create_node(data)
    }

    pub fn deep_clone_node(&mut self, node_id: NodeId) -> NodeId {
        // acrender: an explicit stack rather than a call per level, so a subtree tens of thousands
        // deep is cloned without running the thread out of stack. As before, nodes are made in
        // preorder, and a copy's children are attached (and given to acss last first) once their
        // own subtrees are complete.
        let mut open = vec![self.clone_one(node_id)];
        loop {
            let top = open.last_mut().unwrap();
            if let Some(&child_id) = top.from.get(top.next) {
                top.next += 1;
                let child = self.clone_one(child_id);
                open.push(child);
                continue;
            }
            let done = open.pop().unwrap();
            for &child_id in &done.copies {
                self.nodes[child_id].parent = Some(done.copy);
            }
            let count = done.copies.len();
            self.nodes[done.copy].children = done.copies;
            for at in (0..count).rev() {
                let child_id = self.nodes[done.copy].children[at];
                self.acss_attached(child_id);
            }
            match open.last_mut() {
                Some(parent) => parent.copies.push(done.copy),
                None => return done.copy,
            }
        }
    }

    /// acrender: a copy of a node without its children, for `deep_clone_node`.
    fn clone_one(&mut self, node_id: NodeId) -> CloneStep {
        let node = &self.nodes[node_id];
        let data = node.data.clone();
        let from = node.children.clone();
        let copy = self.create_node(data);
        CloneStep {
            copies: ThinVec::with_capacity(from.len()),
            from,
            next: 0,
            copy,
        }
    }

    pub(crate) fn remove_and_drop_pe(&mut self, node_id: NodeId) -> Option<Node> {
        let node = self.remove_node_from_tree(node_id);
        if let Some(node) = &node {
            let mut steps = Vec::new();
            DropStep::queue(node, false, &mut steps);
            while let Some(step) = steps.pop() {
                match step {
                    DropStep::Node(id) => {
                        if let Some(node) = self.remove_node_from_tree(id) {
                            DropStep::queue(&node, false, &mut steps);
                        }
                    }
                    DropStep::Anonymous(blocks) => {
                        for anon_id in blocks {
                            self.deallocate_anonymous_block(anon_id);
                        }
                    }
                }
            }
        }

        // Update child_idx values
        if let Some(parent_id) = node.as_ref().and_then(|node| node.parent) {
            let parent = &mut self.nodes[parent_id];
            parent.children.retain(|id| *id != node_id);
        }

        node
    }

    /// acrender: `None` when `raw` is not a URL (`http://[`), or is relative and the document has no
    /// base for it: there is nothing to load, as when a fetch fails
    pub(crate) fn resolve_url(&self, raw: &str) -> Option<url::Url> {
        let url = self.url.resolve_relative(raw);
        if url.is_none() {
            log::warn!("not loaded: {raw} is not a URL from {}", self.url.as_str());
        }
        url
    }

    pub fn print_tree(&self) {
        crate::util::walk_tree(0, self.root_node());
    }

    pub fn print_subtree(&self, node_id: NodeId) {
        crate::util::walk_tree(0, &self.nodes[node_id]);
    }

    pub fn reload_resource_by_href(&mut self, href_to_reload: &str) {
        // acrender: through fetch_link, like any other fetch of a link's sheet
        let links: Vec<NodeId> = self
            .node_sheets
            .keys()
            .copied()
            .filter(|&node_id| {
                let element = self.nodes[node_id].element_data();
                element.is_some_and(|e| {
                    e.name.local == local_name!("link")
                        && e.attr(local_name!("href")) == Some(href_to_reload)
                })
            })
            .collect();
        for node_id in links {
            self.fetch_link(node_id);
        }
    }

    /// acrender: whether `node_id` is a `<link>` in the document whose `rel` has `stylesheet` and
    /// that has an `href` (an external resource link that contributes to styling)
    pub(crate) fn links_stylesheet(&self, node_id: NodeId) -> bool {
        let node = &self.nodes[node_id];
        node.flags.is_in_document()
            && node.attr(local_name!("href")).is_some()
            && node.attr(local_name!("rel")).is_some_and(|rels| {
                rels.split_ascii_whitespace()
                    .any(|rel| rel.eq_ignore_ascii_case("stylesheet"))
            })
    }

    /// acrender: fetch the stylesheet of the `<link>` `node_id` (was in
    /// `DocumentMutator::load_linked_stylesheet`), or what it preloads (`preload_link`). The
    /// fetch is recorded as the link's current one (see SheetLoad): what an earlier fetch of this
    /// link still answers is dropped. A link that does not link a stylesheet (any more) loses the
    /// sheet it has.
    pub(crate) fn fetch_link(&mut self, node_id: NodeId) {
        if !self.links_stylesheet(node_id) {
            self.unload_linked_stylesheet(node_id);
            return self.preload_link(node_id);
        }
        let node = &self.nodes[node_id];
        let mut is_in_head = false;
        let mut parent_id = node.parent;
        while let Some(id) = parent_id
            && !is_in_head
        {
            let parent = &self.nodes[id];
            is_in_head |= parent.data.is_element_with_tag_name(&local_name!("head"));
            parent_id = parent.parent;
        }

        let Some(url) = self.resolve_url(node.attr(local_name!("href")).unwrap_or_default()) else {
            self.unload_linked_stylesheet(node_id);
            return;
        };
        let node = &self.nodes[node_id];
        let mut handler = ResourceHandler::new(
            self.tx.clone(),
            Some(node_id),
            self.shell_provider.clone(),
            StylesheetHandler {
                source_url: url.clone(),
                cors: crate::net::cors_setting(node.attr(local_name!("crossorigin"))), // acrender
                load: None,
            },
        );
        let load = Arc::new(crate::net::SheetLoad {
            node: node_id,
            request: handler.request_id(),
            pending: AtomicUsize::new(1),
            failed: std::sync::atomic::AtomicBool::new(false),
            opaque: std::sync::atomic::AtomicBool::new(false),
        });
        handler.data.load = Some(load.clone());
        if let Some(earlier) = self.sheet_loads.insert(node_id, load) {
            self.pending_critical_resources.remove(&earlier.request);
        }
        self.settled_sheets.retain(|&id| id != node_id);

        if is_in_head && !self.net_provider.is_noop() {
            self.pending_critical_resources.insert(handler.request_id());
        }

        self.net_provider
            .fetch(self.id(), self.build_request(url), Box::new(handler));
    }

    /// acrender: the `<link>` `node_id` stops linking a stylesheet (it left the document, lost
    /// its href or `stylesheet` in rel) or what it preloaded: its sheet goes, and its fetch is
    /// forgotten, so what that fetch still answers is dropped and nothing is reported for it; a
    /// fetch that is forgotten (here or by a newer one) stops holding back the first paint
    pub(crate) fn unload_linked_stylesheet(&mut self, node_id: NodeId) {
        if let Some(load) = self.sheet_loads.remove(&node_id) {
            self.pending_critical_resources.remove(&load.request);
        }
        self.settled_sheets.retain(|&id| id != node_id);
        self.remove_stylesheet_of_node(node_id);
    }

    /// acrender: the URL the sheet the `<link>` `node_id` has now was fetched from, whether the
    /// page may not read its rules, and what tells it from the link's other sheets (see
    /// `sheet_sources`); None when it has no sheet
    pub fn stylesheet_source(&self, node_id: NodeId) -> Option<(&str, bool, usize)> {
        let (url, opaque, request) = self.sheet_sources.get(&node_id)?;
        Some((url.as_str(), *opaque, *request))
    }

    /// acrender: where the current stylesheet or preload fetch of the `<link>` `node_id` stands:
    /// None when it has none (not in the document, no href, rel without `stylesheet`, nothing it
    /// preloads)
    pub fn stylesheet_load(&self, node_id: NodeId) -> Option<crate::net::SheetLoadState> {
        use crate::net::SheetLoadState;
        let load = self.sheet_loads.get(&node_id)?;
        Some(if load.pending.load(Ordering::Acquire) > 0 {
            SheetLoadState::Loading
        } else if load.failed.load(Ordering::Acquire) {
            SheetLoadState::Failed
        } else {
            SheetLoadState::Loaded
        })
    }

    /// acrender: the links whose stylesheet fetch settled (loaded and applied, or failed) since
    /// the last call, or whose preload fetch did, each once for each fetch
    pub fn take_settled_stylesheets(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.settled_sheets)
    }

    /// acrender: one response of `load` was handled; the last one settles the link's fetch, if
    /// it is still the link's current one
    fn sheet_response(&mut self, load: Arc<crate::net::SheetLoad>, failed: bool) {
        if failed {
            load.failed.store(true, Ordering::Release);
        }
        let left = load.pending.fetch_sub(1, Ordering::AcqRel) - 1;
        let current = self
            .sheet_loads
            .get(&load.node)
            .is_some_and(|l| Arc::ptr_eq(l, &load));
        if left == 0 && current {
            self.settled_sheets.push(load.node);
        }
    }

    /// acrender: image_cache was never evicted: every distinct URL (data: / blob: URLs a web app makes
    /// again each time it opens) kept its decoded pixels for good. Oldest entries go past 256 images
    /// or 64 MB; images in use stay alive in their nodes (the data is reference-counted).
    pub(crate) fn cache_image(&mut self, key: ImageKey, image: ImageData) {
        const MAX_IMAGES: usize = 256;
        const MAX_BYTES: usize = 64 << 20;
        if self.image_cache.insert(key.clone(), image).is_none() {
            self.image_order.push_back(key);
        }
        while self.image_cache.len() > MAX_IMAGES || self.memory().image_bytes > MAX_BYTES {
            let Some(old) = self.image_order.pop_front() else {
                break;
            };
            self.image_cache.remove(&old);
        }
    }

    /// acrender: what a `<canvas>` shows (`None`: nothing); the canvas is painted again
    pub fn set_canvas_picture(&mut self, node_id: NodeId, picture: Option<Arc<acde_scene::Scene>>) {
        match picture {
            Some(p) => _ = self.canvas_pictures.insert(node_id, p),
            None => _ = self.canvas_pictures.remove(&node_id),
        }
        if let Some(element) = self
            .nodes
            .get_mut(node_id)
            .and_then(|n| n.element_data_mut())
        {
            element.repaint();
        }
    }

    /// acrender: bumped whenever laid-out boxes may have moved (a layout, a scroll); see `NodeTree::geometry_generation`
    pub fn geometry_generation(&self) -> u64 {
        self.nodes.geometry_generation()
    }

    pub fn canvas_picture(&self, node_id: NodeId) -> Option<&Arc<acde_scene::Scene>> {
        self.canvas_pictures.get(&node_id)
    }

    /// acrender: a `<video>`'s intrinsic size (`None`: no frame yet, the 300x150 default object size); a change lays it out again
    pub fn set_video_size(&mut self, node_id: NodeId, size: Option<(f32, f32)>) {
        if self.video_sizes.get(&node_id).copied() == size {
            return;
        }
        match size {
            Some(size) => _ = self.video_sizes.insert(node_id, size),
            None => _ = self.video_sizes.remove(&node_id),
        }
        if let Some(node) = self.get_node_mut(node_id) {
            node.clear_layout_cache();
            node.insert_damage(crate::layout::damage::ALL_DAMAGE);
        }
    }

    /// acrender: whether an `<object>` shows a document (its nested frame, drawn as its canvas picture) or its
    /// fallback content. The change lays out the object and its parent again: the object goes from a span of its
    /// fallback in the parent's inline layout to a replaced box of its own, or back
    pub fn set_object_shows_document(&mut self, node_id: NodeId, shows: bool) {
        let Some(node) = self.get_node_mut(node_id) else {
            return;
        };
        let parent = node.parent;
        let Some(element) = node
            .element_data_mut()
            .filter(|e| e.name.local == local_name!("object") && e.shows_document != shows)
        else {
            return;
        };
        element.shows_document = shows;
        node.clear_layout_cache();
        node.insert_damage(ALL_DAMAGE);
        if let Some(parent) = parent.and_then(|id| self.get_node_mut(id)) {
            parent.insert_damage(ALL_DAMAGE);
        }
    }

    /// acrender: makes lines of the inline root `node_id` (an element or anonymous block with an
    /// inline layout) start at `starts`, byte offsets into its text as in its lines' text ranges,
    /// and lays it out again; an empty list lifts them. Print sets them where a page of another
    /// width resumes a paragraph in the middle of a line, as Chrome lays the rest of a paragraph
    /// out again from where the page before left it.
    ///
    /// A start inside a character or at either end of the text, and every start in a paragraph
    /// that has a float at or after it (its place depends on the lines before it), is left out.
    pub fn set_line_starts(&mut self, node_id: NodeId, mut starts: Vec<usize>) {
        starts.sort_unstable();
        starts.dedup();
        let Some(node) = self.get_node_mut(node_id) else {
            return;
        };
        let parent = node.layout_parent.get();
        let anonymous = node.is_anonymous();
        let Some(element) = node.element_data_mut().filter(|e| e.line_starts != starts) else {
            return;
        };
        element.line_starts = starts;
        node.invalidate_layout_cache();
        node.insert_damage(crate::layout::damage::ONLY_RELAYOUT);
        if anonymous && let Some(parent) = parent.and_then(|id| self.get_node_mut(id)) {
            parent.insert_damage(crate::layout::damage::ONLY_RELAYOUT);
        }
    }

    pub fn video_size(&self, node_id: NodeId) -> Option<(f32, f32)> {
        self.video_sizes.get(&node_id).copied()
    }

    /// acrender: one line of text for a 2D canvas (`fillText` / `measureText`), with the document's fonts.
    /// `family` is a CSS family list; sizes, `letter_spacing` and `word_spacing` in canvas pixels
    #[allow(clippy::too_many_arguments)] // public API that libacde's canvas calls
    pub fn layout_canvas_text(
        &mut self,
        text: &str,
        family: &str,
        size: f32,
        weight: f32,
        italic: bool,
        letter_spacing: f32,
        word_spacing: f32,
    ) -> parley::Layout<crate::node::TextBrush> {
        let font = crate::CanvasFont {
            family,
            size,
            weight,
            italic,
            letter_spacing,
            word_spacing,
        };
        let lang = self
            .nodes
            .default_lang
            .as_deref()
            .and_then(|l| parley::Language::parse(l).ok());
        let brush = TextBrush::from_id(self.root_node().id);
        let mut font_ctx = self.font_ctx.lock().unwrap();
        crate::fonts::layout_canvas_line(
            &mut font_ctx,
            &mut self.layout_ctx,
            lang,
            brush,
            text,
            &font,
        )
    }

    /// acrender: the document's fonts, to share with text laid out elsewhere (`CanvasTextShaper`)
    pub fn font_context(&self) -> Arc<Mutex<parley::FontContext>> {
        self.font_ctx.clone()
    }

    /// acrender: sizes of what the document keeps around, to find what grows in long sessions
    pub fn memory(&self) -> MemoryStats {
        let image_bytes = self
            .image_cache
            .values()
            .map(|i| match i {
                crate::node::ImageData::Raster(r) => r.data.len(),
                _ => 0,
            })
            .sum();
        let engine = self.acss.engine.borrow();
        let (style_rules, declarations) = (self.ua_sheets.iter().map(|(_, id)| *id))
            .chain(self.node_sheets.values().map(|sheet| sheet.id))
            .chain(self.adopted.ids())
            .filter_map(|id| engine.sheet_stats(id))
            .fold((0, 0), |(rules, declarations), stats| {
                (rules + stats.style_rules, declarations + stats.declarations)
            });
        drop(engine);
        let svg_cache = self.svg_cache.stats();
        MemoryStats {
            nodes: self.nodes.len(),
            images: self.image_cache.len(),
            image_bytes,
            fonts: self.fonts_registered.0,
            font_bytes: self.fonts_registered.1,
            svg_cache: svg_cache.0,
            svg_cache_bytes: svg_cache.1,
            stylesheets: self.node_sheets.len(),
            selectors: style_rules,
            declarations,
            id_map: self.nodes_to_id.values().map(|ids| ids.len()).sum(),
            form_controls: 0,
            snapshots: 0,
        }
    }

    /// acrender: whether some element under `node` is a `<local>` (SVG `text`, say)
    #[cfg(feature = "svg")]
    pub(crate) fn has_descendant(&self, node: NodeId, local: &str) -> bool {
        self.nodes[node].children.iter().any(|&child| {
            self.nodes[child]
                .element_data()
                .is_some_and(|e| &*e.name.local == local)
                || self.has_descendant(child, local)
        })
    }

    /// acrender: the document's preferred color scheme (`prefers-color-scheme`) is dark
    pub(crate) fn prefers_dark(&self) -> bool {
        self.viewport.color_scheme == crate::traits::shell::ColorScheme::Dark
    }

    /// acrender: fonts for SVG `<text>` (usvg has its own font database): the document's @font-face faces,
    /// then the system fonts fontique picks for monospace / sans-serif / serif and for Han text as
    /// fallbacks. A few files instead of every system font (crate::util::FONT_DB). Made again when a
    /// face is added.
    #[cfg(feature = "svg")]
    pub(crate) fn svg_fonts(&mut self) -> Arc<usvg::fontdb::Database> {
        use parley::fontique::{FallbackKey, GenericFamily, Script, SourceKind};
        use usvg::fontdb;
        let faces = self.font_generation;
        if let Some((n, db)) = &self.svg_fonts
            && *n == faces
        {
            return db.clone();
        }
        let mut db = fontdb::Database::new();
        let own_faces = self.font_faces.values().flatten().map(|(blob, _)| blob);
        let script_faces = self.script_faces.values().map(|face| face.blob());
        for blob in own_faces.chain(script_faces) {
            // acrender: the page's fonts without their SVG glyphs (see util::without_svg_glyphs)
            match crate::util::without_svg_glyphs(blob.as_ref()) {
                Some(std::borrow::Cow::Borrowed(_)) => {
                    db.load_font_source(fontdb::Source::Binary(Arc::new(blob.clone())));
                }
                Some(std::borrow::Cow::Owned(stripped)) => db.load_font_data(stripped),
                None => {}
            }
        }
        let lang = self
            .nodes
            .default_lang
            .as_deref()
            .and_then(|l| parley::Language::parse(l).ok());
        let mut ctx = self.font_ctx.lock().unwrap();
        let collection = &mut ctx.collection;
        let han = collection
            .fallback_families(FallbackKey::new(
                Script::from_bytes(*b"Hani"),
                lang.as_ref(),
            ))
            .next();
        let generics = [
            GenericFamily::Monospace,
            GenericFamily::SansSerif,
            GenericFamily::Serif,
        ]
        .map(|g| collection.generic_families(g).next());
        for id in generics.iter().copied().chain([han]).flatten() {
            for font in collection
                .family(id)
                .iter()
                .flat_map(|f| f.fonts().to_vec())
            {
                if let SourceKind::Path(path) = font.source().kind() {
                    _ = db.load_font_file(&**path);
                }
            }
        }
        let name = |id: Option<parley::fontique::FamilyId>| {
            id.and_then(|id| collection.family_name(id))
                .map(str::to_owned)
        };
        let [mono, sans, serif] = generics.map(name);
        drop(ctx);
        if let Some(f) = mono {
            db.set_monospace_family(f);
        }
        if let Some(f) = sans {
            db.set_sans_serif_family(f);
        }
        if let Some(f) = serif {
            db.set_serif_family(f);
        }
        let db = Arc::new(db);
        self.svg_fonts = Some((faces, db.clone()));
        db
    }

    /// acrender: after a panic interrupted a mutation or a resolve, the tree may still refer to nodes
    /// that were dropped (layout / paint child lists, hover / focus state, stylesheets), so every
    /// later resolve would panic again. Drops those references, forgets all derived layout / paint
    /// structure and marks everything for restyle, reconstruction and relayout.
    pub fn repair_after_panic(&mut self) {
        let live: std::collections::HashSet<NodeId> = self.nodes.iter().map(|(id, _)| id).collect();
        let alive = |id: &NodeId| live.contains(id);
        for (_, node) in self.nodes.iter_mut() {
            node.children.retain(|id| alive(id));
            node.anonymous_blocks.retain(|id| alive(id));
            if node.parent.is_some_and(|p| !alive(&p)) {
                node.parent = None;
            }
            node.layout_parent.set(None);
            *node.layout_children.borrow_mut() = None;
            *node.paint_children.borrow_mut() = None;
            node.hoisted_children.borrow_mut().clear();
            node.stacking_context = None;
            node.clear_layout_cache();
            node.insert_damage(crate::layout::damage::ALL_DAMAGE);
        }
        for id in [
            &mut self.hover_node_id,
            &mut self.hover_hit_node_id,
            &mut self.focus_node_id,
            &mut self.active_node_id,
        ] {
            if id.is_some_and(|n| !alive(&n)) {
                *id = None;
            }
        }
        let dead: Vec<NodeId> = self
            .node_sheets
            .keys()
            .copied()
            .filter(|id| !alive(id))
            .collect();
        for id in dead {
            if let Some(sheet) = self.node_sheets.remove(&id) {
                self.acss.engine.get_mut().remove_sheet(sheet.id);
            }
        }
        self.drop_adopted_of_dead_hosts(alive);
        self.sheet_loads.retain(|id, _| alive(id));
        self.sheet_sources.retain(|id, _| alive(id));
        self.settled_sheets.retain(|id| alive(id));
        self.pending_style_image_nodes.retain(|id| alive(id));
        self.acss_rebuild(); // acrender
    }

    pub fn process_style_element(&mut self, target_id: NodeId) {
        let css = self.nodes[target_id].text_content();
        let css = html_escape::decode_html_entities(&css);
        let url = (*self.url).clone();
        self.set_node_sheet(target_id, &css, url, None);
    }

    /// The document's base URL
    pub fn url(&self) -> &url::Url {
        &self.url
    }

    /// Give the `<style>` `node_id` the sheet its text says now
    pub fn upsert_stylesheet_for_node(&mut self, node_id: NodeId) {
        // acrender: any other `type` than CSS's makes no style sheet (HTML "update a style block")
        let is_css = self.nodes[node_id]
            .attr(local_name!("type"))
            .is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("text/css"));
        let css = match is_css {
            true => self.nodes[node_id].text_content(),
            false => String::new(),
        };
        let url = (*self.url).clone();
        self.set_node_sheet(node_id, &css, url, None);
    }

    // acrender: document order of two nodes; nodes in different trees fall back to id order
    pub(crate) fn tree_order(&self, a: NodeId, b: NodeId) -> std::cmp::Ordering {
        let path = |mut id: NodeId| {
            let mut path = vec![id];
            while let Some(parent) = self.nodes.get(id).and_then(|n| n.parent) {
                path.push(parent);
                id = parent;
            }
            path.reverse();
            path
        };
        let (pa, pb) = (path(a), path(b));
        if pa[0] != pb[0] {
            return a.cmp(&b);
        }
        let common = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
        match (pa.get(common), pb.get(common)) {
            (Some(&x), Some(&y)) => {
                let children = &self.nodes[pa[common - 1]].children;
                let at = |n: NodeId| children.iter().position(|&c| c == n);
                at(x).cmp(&at(y))
            }
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    }

    /// acrender: whether there were any
    pub fn handle_messages(&mut self) -> bool {
        // Remove event Reciever from the Document so that we can process events
        // without holding a borrow to the Document
        let rx = self.rx.take().unwrap();

        let mut any = false;
        while let Ok(msg) = rx.try_recv() {
            self.handle_message(msg);
            any = true;
        }

        // Put Reciever back
        self.rx = Some(rx);
        #[cfg(feature = "svg")]
        {
            any |= self.poll_svg_files();
        }
        any
    }

    pub fn handle_message(&mut self, msg: DocumentEvent) {
        match msg {
            DocumentEvent::ResourceLoad(resource) => self.load_resource(resource),
            DocumentEvent::SheetResponse { load, failed } => self.sheet_response(load, failed),
            DocumentEvent::NavigateIframe { node_id, url } => self.navigate_iframe(node_id, url),
        }
    }

    /// Whether the Document has pending requests for "critical" resources (that should block rendering)
    pub fn has_pending_critical_resources(&self) -> bool {
        !self.pending_critical_resources.is_empty()
    }

    pub fn load_resource(&mut self, res: ResourceLoadResponse) {
        self.pending_critical_resources.remove(&res.request_id);

        // acrender: a response for a `<link>`'s sheet counts only while it answers the link's
        // current fetch; the sheet the link had goes when that fetch fails
        // (https://html.spec.whatwg.org/#link-type-stylesheet, "process the linked resource")
        let sheet_of = res.node_id.filter(|id| {
            matches!(res.result, Ok(Resource::Css(..)) | Err(_))
                && self
                    .sheet_loads
                    .get(id)
                    .is_some_and(|load| load.request == res.request_id)
        });
        if matches!(res.result, Ok(Resource::Css(..))) && sheet_of.is_none() {
            return;
        }
        if let (Some(node_id), Err(_)) = (sheet_of, &res.result) {
            self.remove_stylesheet_of_node(node_id);
        }

        let resource = match res.result {
            Ok(resource) => resource,
            Err(err) => {
                if let Some(url) = res.resolved_url.as_ref() {
                    #[cfg(feature = "tracing")]
                    tracing::warn!(
                        url = url.as_str(),
                        error = err.as_str(),
                        "Resource load failed"
                    );
                    #[cfg(not(feature = "tracing"))]
                    let _ = (url, err);
                } else {
                    #[cfg(feature = "tracing")]
                    tracing::warn!(error = err.as_str(), "Resource load failed (no url)");
                    #[cfg(not(feature = "tracing"))]
                    let _ = err;
                }
                return;
            }
        };

        match resource {
            Resource::Css(css, base_url) => {
                let node_id = res.node_id.unwrap();
                // acrender: the link's fetch counts the imports this sheet requests (SheetLoad)
                let load = self.sheet_loads.get(&node_id).cloned();
                self.set_node_sheet(node_id, &css, base_url, load);
                // acrender: see `sheet_sources`
                if let Some(load) = self.sheet_loads.get(&node_id) {
                    let opaque = load.opaque.load(Ordering::Acquire);
                    let url = res.resolved_url.clone().unwrap_or_default();
                    self.sheet_sources
                        .insert(node_id, (url, opaque, load.request));
                }
            }
            Resource::ImportedCss {
                sheet,
                path,
                url,
                text,
                final_url,
                origin_clean,
                load,
            } => {
                if let Some(node_id) = res.node_id {
                    self.import_loaded(
                        node_id,
                        sheet,
                        &path,
                        &url,
                        text.as_deref(),
                        final_url.as_deref(),
                        origin_clean,
                        load,
                    );
                }
            }
            Resource::Image(key, Ok(image)) => self.apply_loaded_image(key, image),
            Resource::Image(key, Err(err)) => self.image_failed(&key, err),
            Resource::DocumentSrc(html) => {
                let Some(node_id) = res.node_id else {
                    return;
                };
                self.apply_iframe_html(node_id, res.request_id, res.resolved_url, &html);
            }
            Resource::Font(bytes, overrides) => {
                // acrender: each <style> / stylesheet with an @font-face fetches its fonts again (a web app
                // opened again brings its CSS again); register a face (bytes + descriptors) only once,
                // fontique never unregisters it
                // (compared by hash, then by content on a hash match)
                let descriptors = format!("{overrides:?}");
                let key = {
                    use std::hash::{Hash, Hasher};
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    bytes.hash(&mut h);
                    descriptors.hash(&mut h);
                    h.finish()
                };
                let faces = self.font_faces.entry(key).or_default();
                if faces
                    .iter()
                    .any(|(b, d)| *d == descriptors && b.as_ref() == &bytes[..])
                {
                    return;
                }
                let font = Blob::new(Arc::new(bytes));
                faces.push((font.clone(), descriptors));

                // Build a `FontInfoOverride` from the `@font-face` descriptors
                // captured during stylesheet parsing. Without this, parley
                // reads the family name from the TTF's own metadata, which
                // means CSS `font-family: 'Avenir Book'` won't match a font
                // file that internally identifies as `Avenir 45 Book`.
                let weight_override = overrides.weight.map(parley::fontique::FontWeight::new);
                let info_override = parley::fontique::FontInfoOverride {
                    family_name: overrides.family_name.as_deref(),
                    weight: weight_override,
                    style: overrides.style,
                    ..Default::default()
                };

                // acrender: counted for memory()
                self.fonts_registered.0 += 1;
                self.fonts_registered.1 += font.len();
                self.font_generation += 1;

                // TODO: Investigate eliminating double-box
                let mut global_font_ctx = self.font_ctx.lock().unwrap();
                if let Some(family) = info_override.family_name {
                    crate::fonts::make_way_for_page_faces(&mut global_font_ctx.collection, family);
                }
                global_font_ctx
                    .collection
                    .register_fonts(font.clone(), Some(info_override));

                drop(global_font_ctx);

                // TODO: see if we can only invalidate if resolved fonts may have changed
                self.invalidate_inline_contexts();
            }
            #[cfg(feature = "svg")]
            Resource::SvgSprite(url, text) if self.svg_native => self.svg_file_came(&url, text),
            #[cfg(feature = "svg")]
            Resource::SvgSprite(url, text) => {
                let sprite = text.map_or(crate::net::SvgSprite::Unusable, |text| {
                    crate::net::SvgSprite::Loaded(Arc::from(text))
                });
                self.svg_sprites.insert(url.clone(), sprite);
                for node_id in self.svg_sprite_waiters.remove(&url).unwrap_or_default() {
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        node.insert_damage(crate::layout::damage::CONSTRUCT_BOX);
                    }
                }
            }
            #[cfg(feature = "svg")]
            Resource::SvgPicture(url, cors, data) => {
                let picture = data.map_or(crate::net::SvgPicture::Unusable, |data| {
                    crate::net::SvgPicture::Loaded(Arc::from(data))
                });
                let key = (url, cors);
                for node_id in self.svg_picture_waiters.remove(&key).unwrap_or_default() {
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        node.insert_damage(crate::layout::damage::CONSTRUCT_BOX);
                    }
                }
                self.svg_pictures.insert(key, picture);
            }
            Resource::None => {
                // Do nothing
            }
        }
    }

    /// acrender: `source` (an inline `<svg>` written out) with the elements its external `<use>`s point at
    /// copied in and the pictures its `<image>`s link to put in (see svg_with_pictures); files not loaded yet
    /// are fetched, and `node_id` is built again when they arrive
    #[cfg(feature = "svg")]
    pub(crate) fn svg_with_sprites(&mut self, node_id: NodeId, source: String) -> String {
        let source = self.svg_with_document_refs(source);
        let source = self.svg_with_external_uses(node_id, source);
        self.svg_with_pictures(node_id, source)
    }

    /// acrender: `source` with each `<image>` link to a picture outside it (resolved against the document's URL,
    /// as an `<img>`'s `src` is) replaced by the loaded picture as a `data:` URL, so usvg, which loads nothing
    /// itself (util::image_svg_options), draws it; one not loaded yet is fetched (see SvgPictureHandler) and
    /// draws nothing until it arrives
    #[cfg(feature = "svg")]
    fn svg_with_pictures(&mut self, node_id: NodeId, source: String) -> String {
        let links = crate::node::external_images(&source);
        if links.is_empty() {
            return source;
        }
        let mut keys: HashMap<(String, &'static str), (String, &'static str)> = HashMap::new();
        let mut wanted: Vec<(String, &'static str)> = Vec::new();
        for (href, cors) in links {
            let Some(mut url) = self.url.resolve_relative(&href) else {
                continue;
            };
            url.set_fragment(None);
            let key = (url.to_string(), cors);
            if !wanted.contains(&key) {
                wanted.push(key.clone());
            }
            keys.insert((href, cors), key);
        }
        for key in &wanted {
            match self.svg_pictures.get(key) {
                Some(crate::net::SvgPicture::Loaded(_) | crate::net::SvgPicture::Unusable) => {
                    continue;
                }
                Some(crate::net::SvgPicture::Loading) => {
                    let waiting = self.svg_picture_waiters.entry(key.clone()).or_default();
                    if !waiting.contains(&node_id) {
                        waiting.push(node_id);
                    }
                    continue;
                }
                None => {}
            }
            let Ok(parsed) = url::Url::parse(&key.0) else {
                continue;
            };
            self.svg_pictures
                .insert(key.clone(), crate::net::SvgPicture::Loading);
            self.svg_picture_waiters.insert(key.clone(), vec![node_id]);
            let handler = crate::net::SvgPictureHandler::new(key.0.clone(), key.1);
            let boxed = crate::net::ResourceHandler::boxed(
                self.tx.clone(),
                Some(node_id),
                self.shell_provider.clone(),
                handler,
            );
            self.net_provider
                .fetch(self.id(), self.build_request(parsed), boxed);
        }
        let pictures = &self.svg_pictures;
        crate::node::inline_external_images(&source, |href, cors| {
            match pictures.get(keys.get(&(href.to_owned(), cors))?)? {
                crate::net::SvgPicture::Loaded(data) => Some(data.clone()),
                crate::net::SvgPicture::Loading | crate::net::SvgPicture::Unusable => None,
            }
        })
    }

    /// acrender: `source` with the elements its external `<use>`s point at copied in (see svg_with_sprites)
    #[cfg(feature = "svg")]
    fn svg_with_external_uses(&mut self, node_id: NodeId, source: String) -> String {
        let hrefs = crate::node::external_uses(&source);
        if hrefs.is_empty() {
            return source;
        }
        let mut urls: HashMap<String, String> = HashMap::new();
        for href in &hrefs {
            let path = href.split_once('#').map_or(href.as_str(), |(path, _)| path);
            let Some(mut url) = self.url.resolve_relative(path) else {
                continue;
            };
            url.set_fragment(None);
            urls.insert(path.to_owned(), url.to_string());
        }
        for url in urls.values() {
            match self.svg_sprites.get(url) {
                Some(crate::net::SvgSprite::Loaded(_) | crate::net::SvgSprite::Unusable) => {
                    continue;
                }
                Some(crate::net::SvgSprite::Loading) => {
                    if let Some(waiting) = self.svg_sprite_waiters.get_mut(url) {
                        waiting.push(node_id);
                    }
                    continue;
                }
                None => {}
            }
            let Ok(parsed) = url::Url::parse(url) else {
                continue;
            };
            self.svg_sprites
                .insert(url.clone(), crate::net::SvgSprite::Loading);
            self.svg_sprite_waiters.insert(url.clone(), vec![node_id]);
            let handler = crate::net::SvgSpriteHandler::new(url.clone());
            let boxed = crate::net::ResourceHandler::boxed(
                self.tx.clone(),
                Some(node_id),
                self.shell_provider.clone(),
                handler,
            );
            self.net_provider
                .fetch(self.id(), self.build_request(parsed), boxed);
        }
        let sprites = &self.svg_sprites;
        crate::node::inline_external_uses(&source, |path| match sprites.get(urls.get(path)?)? {
            crate::net::SvgSprite::Loaded(text) => Some(text.clone()),
            crate::net::SvgSprite::Loading | crate::net::SvgSprite::Unusable => None,
        })
    }

    /// acrender: usvg resolves `<use href="#id">` and `url(#id)` only inside the SVG it parses, while a page often keeps
    /// its `<symbol>`s and gradients in another `<svg>` (a hidden sprite sheet): copy each element referred to but not
    /// defined into a `<defs>`, and what those refer to in turn
    #[cfg(feature = "svg")]
    fn svg_with_document_refs(&self, source: String) -> String {
        let mut defs = String::new();
        let mut done: Vec<String> = Vec::new();
        let mut pending = crate::node::missing_local_refs(&source);
        while let Some(id) = pending.pop() {
            if done.contains(&id) {
                continue;
            }
            done.push(id.clone());
            let Some(node) = self.get_element_by_id(&id).and_then(|n| self.get_node(n)) else {
                continue;
            };
            if node
                .element_data()
                .is_none_or(|e| e.name.ns != markup5ever::ns!(svg))
            {
                continue;
            }
            let mut piece = String::new();
            match node.style().is_some() {
                true => {
                    let mut svg = node.parent;
                    while let Some(p) = svg.filter(|&p| {
                        self.nodes[p]
                            .element_data()
                            .is_some_and(|e| e.name.local != local_name!("svg"))
                    }) {
                        svg = self.nodes[p].parent;
                    }
                    let viewport = svg.map_or((0.0, 0.0), |p| self.nodes[p].svg_viewport());
                    node.write_svg(&mut piece, false, viewport);
                }
                false => node.write_svg_raw(&mut piece),
            }
            pending.extend(crate::node::missing_local_refs(&piece));
            defs.push_str(&piece);
        }
        match (defs.is_empty(), source.rfind("</svg>")) {
            (false, Some(end)) => {
                let mut out = source;
                out.insert_str(end, &format!("<defs>{defs}</defs>"));
                out
            }
            _ => source,
        }
    }

    /// Cache a loaded image and apply it to all nodes waiting on it
    /// (`<img>` elements, `background-image` layers and `mask-image` layers).
    /// acrender: an image response that could not be decoded: a failed attempt of an <img> ends too (see
    /// ElementData::image_loads)
    fn image_failed(&mut self, key: &ImageKey, err: String) {
        let waiting_nodes = self.pending_images.remove(key).unwrap_or_default();
        for (node_id, image_type) in &waiting_nodes {
            if matches!(image_type, ImageType::Image)
                && let Some(element) = self
                    .get_node_mut(*node_id)
                    .and_then(|n| n.element_data_mut())
            {
                element.image_loads += 1;
            }
        }
        #[cfg(feature = "tracing")]
        tracing::warn!(
            url = key.url.as_str(),
            waiting_nodes = waiting_nodes.len(),
            error = err.as_str(),
            "Image load failed"
        );
        #[cfg(not(feature = "tracing"))]
        let _ = err;
    }

    fn apply_loaded_image(&mut self, key: ImageKey, image: ImageData) {
        // Get all nodes waiting for this image
        let waiting_nodes = self.pending_images.remove(&key).unwrap_or_default();

        #[cfg(feature = "tracing")]
        tracing::info!(
            "Image {} loaded, applying to {} nodes",
            key.url,
            waiting_nodes.len()
        );

        // Cache the image
        self.cache_image(key, image.clone());

        // Apply to all waiting nodes
        for (node_id, image_type) in waiting_nodes {
            let Some(node) = self.get_node_mut(node_id) else {
                continue;
            };

            match image_type {
                ImageType::Image => {
                    let element = node.element_data_mut().unwrap();
                    element.special_data = SpecialElementData::Image(Box::new(image.clone()));
                    element.image_loads += 1; // acrender: see ElementData::image_loads
                    element.repaint(); // acrender

                    // Clear layout cache
                    node.clear_layout_cache();
                    node.insert_damage(ALL_DAMAGE);
                }
                ImageType::Background(idx) | ImageType::Mask(idx) => {
                    let layer_image = node.element_data_mut().and_then(|el| {
                        el.paint_epoch += 1; // acrender: see ElementData::repaint
                        let images = match image_type {
                            ImageType::Background(_) => &mut el.background_images,
                            ImageType::Mask(_) => &mut el.mask_images,
                            ImageType::Image => unreachable!(),
                        };
                        images.get_mut(idx)
                    });
                    if let Some(Some(layer_image)) = layer_image {
                        layer_image.status = Status::Ok;
                        layer_image.image = image.clone();
                    }
                }
            }
        }
    }

    /// Apply a state change (`cb` sets or clears [`ElementState`](crate::ElementState) bits:
    /// hover, focus, active…) to a node; acss hears about it (it invalidates what depends on the
    /// state, `:has()` anchors included)
    pub fn change_state(&mut self, node_id: NodeId, cb: impl FnOnce(&mut Node)) {
        cb(&mut self.nodes[node_id]);
        self.acss_state_changed(node_id); // acrender
    }

    /// acrender: rebuild a `<select>`'s rows (layout::select) after a change its style does not
    /// show, like an option's selectedness
    pub fn rebuild_select(&mut self, node_id: NodeId) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        node.insert_damage(crate::layout::damage::CONSTRUCT_BOX);
    }

    // Takes (x, y) co-ordinates (relative to the )
    pub fn hit(&self, x: f32, y: f32) -> Option<HitResult> {
        self.hit_with_scrollbar(x, y).0
    }

    /// The topmost element at viewport coordinates (x, y), or `None` if the point
    /// is outside the viewport. Anonymous boxes and text nodes are resolved to
    /// their nearest element; a point over the background hits the root element.
    ///
    /// This implements the hit-testing semantics of `document.elementFromPoint()`.
    /// Hit testing consults layout, so [`resolve`](Self::resolve) should be called
    /// before this method to ensure layout is up to date.
    pub fn element_from_point(&self, x: f32, y: f32) -> Option<NodeId> {
        let viewport = self.viewport();
        let scale = viewport.scale();
        let (viewport_width, viewport_height) = (
            viewport.window_size.0 as f32 / scale,
            viewport.window_size.1 as f32 / scale,
        );
        // acrender: as Chrome checks the point against the viewport: rounded to whole pixels, then
        // from its left and top edges up to but not including its right and bottom ones (Chrome
        // 159 at 800x600: (799.4, 50) and (-0.4, 50) are in it, (799.5, 50), (-0.5, 50) and
        // (50, 599.5) are not)
        let (rounded_x, rounded_y) = (x.round(), y.round());
        if !(0.0..viewport_width).contains(&rounded_x)
            || !(0.0..viewport_height).contains(&rounded_y)
        {
            return None;
        }

        // acrender: `hit` takes page coordinates (it starts at the root element's box, which the
        // viewport scrolls), so the viewport's scroll offset is added; without it a scrolled page
        // answered with whatever lay at that point before scrolling
        let scroll = self.viewport_scroll();
        let Some(hit) = self.hit(x + scroll.x as f32, y + scroll.y as f32) else {
            // The point is within the viewport but over no box: the root element
            // (which covers the viewport in an HTML document) is the hit target
            return self.try_root_element().map(|root| root.id);
        };

        // Resolve anonymous boxes / pseudo-elements, then text nodes, to elements
        let mut node_id = self.nearest_non_anonymous_ancestor(hit.node_id)?;
        loop {
            let node = self.get_node(node_id)?;
            if node.is_element() {
                return Some(node_id);
            }
            node_id = node.parent?;
        }
    }

    /// All elements at viewport coordinates (x, y), from topmost to bottommost,
    /// as for `document.elementsFromPoint()`.
    ///
    /// The spec's paint-order list is approximated with the hit element followed
    /// by its ancestor elements (which is correct for non-overlapping content).
    /// As with [`element_from_point`](Self::element_from_point), layout should be
    /// resolved before calling this method.
    pub fn elements_from_point(&self, x: f32, y: f32) -> Vec<NodeId> {
        use acss::properties::keywords::Visibility;
        let mut element_ids = Vec::new();
        let mut current = self.element_from_point(x, y);
        while let Some(node_id) = current {
            // acrender: an ancestor with `visibility: hidden` is not a hit-test target (only the visible
            // box inside it was hit)
            let hidden = self
                .get_node(node_id)
                .and_then(|node| node.style())
                .is_some_and(|style| *style.groups.visibility() != Visibility::Visible);
            if !hidden {
                element_ids.push(node_id);
            }
            current = self
                .get_node(node_id)
                .and_then(|node| node.parent)
                .filter(|parent_id| {
                    self.get_node(*parent_id)
                        .is_some_and(|node| node.is_element())
                });
        }
        element_ids
    }

    /// Walk up the tree to the nearest DOM node whose id is stable across
    /// box-tree reconstruction, so canonicalized interaction state never goes
    /// stale.
    ///
    /// Layout-generated nodes (anonymous blocks and `::before`/`::after`
    /// pseudo-elements, both stored as anonymous blocks) get new ids on every
    /// reconstruction, so we skip any anonymous node *and* a non-anonymous node
    /// whose parent is anonymous (the pseudo's text content). The first
    /// non-anonymous node with a non-anonymous parent is a real DOM node; the
    /// root element's `Document` parent guarantees termination.
    ///
    /// Returns `None` if `node_id` (or an ancestor) no longer exists.
    pub fn nearest_non_anonymous_ancestor(&self, node_id: NodeId) -> Option<NodeId> {
        // Recurse up the tree keeping a window of the current node and its
        // parent, advancing one step per iteration so each node is looked up
        // exactly once.
        let mut node = self.get_node(node_id)?;
        loop {
            let parent = match node.parent {
                Some(parent_id) => self.get_node(parent_id)?,
                None => return Some(node.id),
            };
            if !node.is_anonymous() && !parent.is_anonymous() {
                return Some(node.id);
            }
            node = parent;
        }
    }

    pub fn focus_next_node(&mut self) -> Option<NodeId> {
        let focussed_node_id = self.get_focussed_node_id()?;
        let id = self.next_node(&self.nodes[focussed_node_id], |node| node.is_focussable())?;
        self.set_focus_to(id);
        Some(id)
    }

    /// Move focus to the previous focussable node in the document
    pub fn focus_prev_node(&mut self) -> Option<NodeId> {
        let focussed_node_id = self.get_focussed_node_id()?;
        let id = self.prev_node(&self.nodes[focussed_node_id], |node| node.is_focussable())?;
        self.set_focus_to(id);
        Some(id)
    }

    /// Clear the focussed node
    pub fn clear_focus(&mut self) {
        if let Some(id) = self.focus_node_id {
            let shell_provider = self.shell_provider.clone();
            self.change_state(id, |node| node.blur(shell_provider));
            for &ancestor in self.node_element_ancestors(id).iter() {
                self.change_state(ancestor, |node| node.remove_focus_within());
            }
            self.focus_node_id = None;
            self.shell_provider.request_redraw();
        }
    }

    pub fn set_mousedown_node_id(&mut self, node_id: Option<NodeId>) {
        self.mousedown_node_id = node_id.and_then(|id| self.nearest_non_anonymous_ancestor(id));
    }
    pub fn set_focus_to(&mut self, focus_node_id: NodeId) -> bool {
        let Some(focus_node_id) = self.nearest_non_anonymous_ancestor(focus_node_id) else {
            return false;
        };
        if Some(focus_node_id) == self.focus_node_id {
            return false;
        }
        // A node that is not in the document cannot be focused
        if !self.nodes[focus_node_id].flags.is_in_document() {
            return false;
        }

        #[cfg(feature = "tracing")]
        tracing::info!("Focussed node {focus_node_id}");

        let shell_provider = self.shell_provider.clone();

        // Remove focus from the old node
        if let Some(id) = self.focus_node_id {
            self.change_state(id, |node| node.blur(shell_provider.clone()));
        }

        // Focus the new node
        self.change_state(focus_node_id, |node| node.focus(shell_provider));

        // Update :focus-within on the ancestor chains (shared prefix stays)
        let old_node_path = self.maybe_node_element_ancestors(self.focus_node_id);
        let new_node_path = self.node_element_ancestors(focus_node_id);
        let same_count = old_node_path
            .iter()
            .zip(&new_node_path)
            .take_while(|(o, n)| o == n)
            .count();
        for &id in old_node_path.iter().skip(same_count) {
            self.change_state(id, |node| node.remove_focus_within());
        }
        for &id in new_node_path.iter().skip(same_count) {
            self.change_state(id, |node| node.add_focus_within());
        }

        self.focus_node_id = Some(focus_node_id);

        // The focus is styled (:focus, :focus-visible, :focus-within), so
        // moving it changes what is on screen. Nothing else asks for the
        // frame: a keyboard focus change touches no layout and no content.
        self.shell_provider.request_redraw();

        true
    }

    pub fn active_node(&mut self) -> bool {
        let Some(hover_node_id) = self.get_hover_node_id() else {
            return false;
        };

        if let Some(active_node_id) = self.active_node_id {
            if active_node_id == hover_node_id {
                return true;
            }
            self.unactive_node();
        }

        // hover_node_id is canonicalized when stored, so this always holds.
        debug_assert!(
            self.get_node(hover_node_id)
                .is_some_and(|node| !node.is_anonymous()),
            "interaction state must reference DOM nodes, not layout-generated nodes"
        );
        let active_node_id = Some(hover_node_id);

        let node_path = self.maybe_node_element_ancestors(active_node_id);
        for &id in node_path.iter() {
            self.change_state(id, |node| node.active());
        }

        self.active_node_id = active_node_id;

        true
    }

    pub fn unactive_node(&mut self) -> bool {
        let Some(active_node_id) = self.active_node_id.take() else {
            return false;
        };

        let node_path = self.maybe_node_element_ancestors(Some(active_node_id));
        for &id in node_path.iter() {
            self.change_state(id, |node| node.unactive());
        }

        true
    }

    /// The scrollbar thumb currently under the pointer, if any.
    pub fn hovered_scrollbar(&self) -> Option<crate::node::ScrollbarRef> {
        self.hovered_scrollbar
    }

    /// The scrollbar thumb currently being dragged, if any.
    /// acrender: none, blitz-dom handles no pointer events (the embedder does)
    pub fn scrollbar_drag_target(&self) -> Option<crate::node::ScrollbarRef> {
        None
    }

    /// The current opacity of `node_id`'s overlay scrollbars. They show at
    /// full opacity on scroll and fade out after a delay (Chromium's overlay
    /// timings); the pointer resting on a thumb, or dragging it, holds them
    /// visible.
    pub fn scrollbar_opacity(&self, node_id: NodeId) -> f32 {
        let interacting = |scrollbar: &crate::node::ScrollbarRef| scrollbar.node_id == node_id;
        if self.hovered_scrollbar.as_ref().is_some_and(interacting)
            || self
                .scrollbar_drag_target()
                .as_ref()
                .is_some_and(interacting)
        {
            return 1.0;
        }
        self.scrollbar_activity.get(&node_id).map_or(0.0, |last| {
            let since = last.map_or(0.0, |at| (self.animation_clock - at).max(0.0));
            crate::node::scrollbar::opacity_at(std::time::Duration::from_secs_f64(since))
        })
    }

    /// Show `node_id`'s overlay scrollbars at full opacity and restart their
    /// fade-out delay.
    pub(crate) fn show_scrollbars(&mut self, node_id: NodeId) {
        if cfg!(feature = "scrollbars") {
            self.scrollbar_activity.insert(node_id, None);
        }
    }

    /// Whether any overlay scrollbars are awaiting or animating their
    /// fade-out (so frames must keep rendering until they finish).
    ///
    /// acrender: until the resolve that drops the finished entries (in
    /// `resolve`), not until the fade's time is up: the last frame painted
    /// while the fade ran had the thumb still faintly visible, and nothing
    /// painted it hidden until something else changed.
    fn scrollbars_animating(&self) -> bool {
        !self.scrollbar_activity.is_empty()
    }

    /// [`hit`](Self::hit), also resolving the innermost overlay scrollbar
    /// thumb under the point (shares the traversal, so it costs nothing
    /// extra).
    pub(crate) fn hit_with_scrollbar(
        &self,
        x: f32,
        y: f32,
    ) -> (Option<HitResult>, Option<crate::node::ScrollbarRef>) {
        if self.root_node().first_element_child().is_none() {
            #[cfg(feature = "tracing")]
            tracing::warn!("No DOM - not resolving hit test");
            return (None, None);
        }
        let mut scrollbar = None;
        let hit = self
            .root_element()
            .hit_inner(x, y, self.viewport().scale_f64(), &mut scrollbar);
        (hit, scrollbar)
    }

    pub fn set_hover_to(&mut self, x: f32, y: f32) -> bool {
        // Record the pointer position in client (unscrolled) coordinates so
        // that `refresh_hover` can re-resolve hover state after layout or
        // scroll changes.
        self.last_client_pointer_position = Some(taffy::Point {
            x: x - self.viewport_scroll().x as f32,
            y: y - self.viewport_scroll().y as f32,
        });

        let (hit, hovered_scrollbar) = self.hit_with_scrollbar(x, y);
        // A faded-out thumb is not interactive: pointer moves never fade
        // overlay scrollbars back in (only scrolling shows them).
        let hovered_scrollbar =
            hovered_scrollbar.filter(|scrollbar| self.scrollbar_opacity(scrollbar.node_id) > 0.0);
        // Scrollbar-thumb hover is part of hover state: track it here so a
        // pointer crossing a thumb restyles it even when the hit node (the
        // content under the overlay thumb) is unchanged.
        let scrollbar_changed = hovered_scrollbar != self.hovered_scrollbar;
        if scrollbar_changed {
            // Entering a thumb restores full opacity mid-fade; leaving one
            // restarts the fade-out delay.
            for scrollbar in [self.hovered_scrollbar, hovered_scrollbar]
                .into_iter()
                .flatten()
            {
                self.show_scrollbars(scrollbar.node_id);
            }
        }
        self.hovered_scrollbar = hovered_scrollbar;

        // Store both the precise layout node that was hit (transient: used for
        // cursor/style queries) and its canonical DOM target (persistent: must
        // not reference layout-generated nodes, whose ids die on box-tree
        // reconstruction).
        let hit_node_id = hit.map(|hit| hit.node_id);
        let hover_node_id = hit_node_id.and_then(|id| self.nearest_non_anonymous_ancestor(id));
        let new_is_text = hit.map(|hit| hit.is_text).unwrap_or(false);

        self.hover_hit_node_id = hit_node_id;
        self.hover_node_is_text = new_is_text;

        // Return early if the new node is the same as the already-hovered node
        if hover_node_id == self.hover_node_id {
            return scrollbar_changed;
        }

        let old_node_path = self.maybe_node_element_ancestors(self.hover_node_id);
        let new_node_path = self.maybe_node_element_ancestors(hover_node_id);
        let same_count = old_node_path
            .iter()
            .zip(&new_node_path)
            .take_while(|(o, n)| o == n)
            .count();
        for &id in old_node_path.iter().skip(same_count) {
            self.change_state(id, |node| node.unhover());
        }
        for &id in new_node_path.iter().skip(same_count) {
            self.change_state(id, |node| node.hover());
        }

        self.hover_node_id = hover_node_id;

        // Request redraw
        self.shell_provider.request_redraw();

        true
    }

    pub fn clear_hover(&mut self) -> bool {
        // The pointer is no longer over the document, so stop re-resolving
        // hover state against it.
        self.last_client_pointer_position = None;
        self.hover_hit_node_id = None;

        let Some(hover_node_id) = self.hover_node_id else {
            return false;
        };

        let old_node_path = self.maybe_node_element_ancestors(Some(hover_node_id));
        for &id in old_node_path.iter() {
            self.change_state(id, |node| node.unhover());
        }

        self.hover_node_id = None;
        self.hover_node_is_text = false;

        // Request redraw
        self.shell_provider.request_redraw();

        true
    }

    /// Re-resolve hover state against the current layout using the last known
    /// pointer position.
    ///
    /// TODO: synthesizing pointerenter/pointerleave DOM events for
    /// hover changes caused by layout shifts.
    pub fn refresh_hover(&mut self) -> bool {
        let Some(pos) = self.last_client_pointer_position else {
            return false;
        };
        let x = pos.x + self.viewport_scroll().x as f32;
        let y = pos.y + self.viewport_scroll().y as f32;
        // acrender: no cursor is sent to the shell (the embedder picks its own)
        self.set_hover_to(x, y)
    }

    pub fn get_hover_node_id(&self) -> Option<NodeId> {
        self.hover_node_id
    }

    /// acrender: whether the hover hit landed on text; the embedder resolves
    /// `cursor: auto` from it (text over selectable text, default otherwise)
    pub fn hover_is_text(&self) -> bool {
        self.hover_node_is_text
    }

    pub fn get_mousedown_node_id(&self) -> Option<NodeId> {
        self.mousedown_node_id
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        let changes = DeviceChanges::from_viewports(&self.viewport, &viewport);
        self.viewport = viewport;
        self.queue_device_changes(changes);
    }

    /// Returns the current CSS media type used to evaluate `@media` rules.
    pub fn media_type(&self) -> &MediaType {
        &self.media_type
    }

    /// acrender: how the document is being printed (Chrome's `Document::Printing()` and the print
    /// settings it reads while painting), `None` when it is not
    pub fn printing(&self) -> Option<Printing> {
        self.printing
    }

    /// acrender: marks the document as being printed (or no longer): painting then follows
    /// `print-color-adjust` and the print settings. Media and viewport are set apart
    /// ([`set_media_type`](Self::set_media_type), [`set_viewport`](Self::set_viewport))
    pub fn set_printing(&mut self, printing: Option<Printing>) {
        self.printing = printing;
    }

    /// Sets the CSS media type used to evaluate `@media` rules (e.g. `screen` or `print`)
    /// and queues a device change so updated rules apply on the next restyle.
    pub fn set_media_type(&mut self, media_type: MediaType) {
        if self.media_type == media_type {
            return;
        }
        self.media_type = media_type;
        self.queue_device_changes(DeviceChanges::MEDIA_TYPE);
    }

    /// acrender: the size of the initial containing block in CSS pixels: the viewport as of the
    /// last device change acss was given (`flush_pending_device_changes`), the one media queries
    /// and viewport units see
    pub(crate) fn css_viewport_size(&self) -> (f32, f32) {
        let engine = self.acss.engine.borrow();
        let device = engine.device();
        (device.width, device.height)
    }

    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    pub fn viewport_mut(&mut self) -> ViewportMut<'_> {
        ViewportMut::new(self)
    }

    pub fn zoom_by(&mut self, increment: f32) {
        *self.viewport_mut().zoom_mut() += increment;
    }

    pub fn zoom_to(&mut self, zoom: f32) {
        *self.viewport_mut().zoom_mut() = zoom;
    }

    pub fn get_viewport(&self) -> Viewport {
        self.viewport.clone()
    }

    /// Returns whether incremental layout is currently enabled for this document.
    ///
    /// Both modes run the same style → damage → box construction → layout
    /// pipeline. In incremental mode only nodes carrying `RestyleDamage` (from
    /// mutations or restyles) are reconstructed and have their layout caches
    /// cleared; in non-incremental mode every node is marked damaged at the
    /// start of each `resolve`, so everything is rebuilt each frame.
    pub fn incremental_layout(&self) -> bool {
        self.incremental_layout
    }

    /// Enables or disables incremental layout for this document.
    ///
    /// Disabling it does not switch to a separate code path: all nodes are
    /// simply treated as damaged on every `resolve` (see [`Self::incremental_layout`]).
    pub fn set_incremental_layout(&mut self, enabled: bool) {
        self.incremental_layout = enabled;
    }

    pub fn subdoc(&self, node_id: NodeId) -> Option<&dyn Document> {
        self.get_node(node_id)
            .and_then(|node| node.element_data())
            .and_then(|el| el.sub_doc_data())
    }

    pub fn subdoc_mut(&mut self, node_id: NodeId) -> Option<&mut dyn Document> {
        self.get_node_mut(node_id)
            .and_then(|node| node.element_data_mut())
            .and_then(|el| el.sub_doc_data_mut())
    }

    /// acrender: the CSS animation and transition events queued since the last call, in the order
    /// they are dispatched; whether anyone listens is the embedder's call when it takes them
    /// (acss bounds the queue)
    pub fn take_animation_events(&mut self) -> Vec<crate::AnimationEvent> {
        self.acss_take_events()
    }

    /// acrender: whether CSS animations or transitions are running or about to
    pub fn has_css_animations(&self) -> bool {
        self.has_active_animations
    }

    pub fn is_animating(&self) -> bool {
        self.has_active_animations
            | self.subdoc_is_animating
            | (self.scroll_animation != ScrollAnimationState::None)
            | self.scrollbars_animating()
    }

    /// Record pending [`DeviceChanges`] and request a redraw so that they are
    /// flushed (via [`Self::flush_pending_device_changes`]) on the next resolve.
    pub(crate) fn queue_device_changes(&mut self, changes: DeviceChanges) {
        if changes.is_empty() {
            return;
        }
        self.pending_device_changes |= changes;
        self.shell_provider.request_redraw();
    }

    /// acrender: whether it is the document of an SVG image ([`crate::svg::SvgDocument`])
    pub(crate) fn is_svg_image(&self) -> bool {
        #[cfg(feature = "svg")]
        return self.svg_image.is_some();
        #[cfg(not(feature = "svg"))]
        false
    }

    /// acrender: the device its media queries see; an SVG image's viewport is not of whole px
    fn css_device(&self) -> acss::Device {
        let device = crate::device::acss_device(&self.viewport, self.media_type);
        #[cfg(feature = "svg")]
        if let Some(view) = &self.svg_image {
            let (width, height) = view.size;
            return acss::Device {
                width,
                height,
                ..device
            };
        }
        device
    }

    /// Apply any pending device changes to acss, coalescing all changes since the last flush
    /// into a single device change (acss restyles what depends on it: media queries, viewport
    /// units, `light-dark()` and system colours)
    pub(crate) fn flush_pending_device_changes(&mut self) {
        let changes = std::mem::take(&mut self.pending_device_changes);
        if changes.is_empty() {
            return;
        }

        let device = self.css_device();
        let rules_changed = self.acss.engine.get_mut().set_device(device);
        self.scroll_viewport_by(0.0, 0.0); // Clamp scroll offset

        // acrender: `@font-face` rules under a media condition (`@media`, an `@import`'s media
        // list) may apply now; faces already loaded or in flight are not fetched again. Only when
        // the rules in effect changed: a resize that flips no media query keeps them, and reading
        // every sheet's faces again (their `src` URLs parsed anew, `data:` fonts included) took
        // milliseconds on every frame of a window resize
        if rules_changed {
            let owners: Vec<NodeId> = self.node_sheets.keys().copied().collect();
            for owner in owners {
                self.fetch_node_font_faces(owner);
            }
            self.fetch_all_adopted_font_faces();
        }

        // Text is shaped at a specific scale factor, so cached inline layouts
        // must be invalidated when the scale changes.
        if changes.contains(DeviceChanges::SCALE) {
            self.invalidate_inline_contexts();
        }
    }

    pub fn viewport_scroll(&self) -> crate::Point<f64> {
        self.nodes.viewport_scroll()
    }

    pub fn set_viewport_scroll(&mut self, scroll: crate::Point<f64>) {
        self.nodes.set_viewport_scroll(scroll);
        self.update_sticky_offsets();
    }

    /// Find the node targeted by a URL fragment (the `#...` part of a URL).
    ///
    /// Per the HTML spec, this is the element whose `id` matches the fragment, falling
    /// back to the first `<a>` element whose `name` attribute matches.
    pub fn get_fragment_target(&self, fragment: &str) -> Option<NodeId> {
        if let Some(node_id) = self.get_element_by_id(fragment) {
            return Some(node_id);
        }

        // Fall back to a named anchor: `<a name="...">`
        self.nodes.iter().find_map(|(id, node)| {
            let el = node.element_data()?;
            (el.name.local == local_name!("a") && el.attr(local_name!("name")) == Some(fragment))
                .then_some(id)
        })
    }

    /// `node_id`'s document-relative position and unrounded (sub-pixel) layout in physical
    /// coordinates, for CSSOM geometry APIs such as `getBoundingClientRect`.
    #[cfg(not(feature = "writing-mode"))]
    pub(crate) fn physical_unrounded_geometry(
        &self,
        node_id: NodeId,
    ) -> (crate::util::Point<f32>, taffy::Layout) {
        (
            self.unrounded_chain_position(node_id),
            *self.nodes[node_id].unrounded_layout(),
        )
    }

    /// `node_id`'s document-relative position before rounding, its location summed up the
    /// containing-block chain as laid out (in each box's own frame, so physical only without a
    /// vertical writing mode on the chain).
    pub(crate) fn unrounded_chain_position(&self, node_id: NodeId) -> crate::util::Point<f32> {
        // acrender: the node's own scroll offset moves its contents, not its border box: only the
        // containing blocks' scroll offsets apply (a scrolled container's getBoundingClientRect
        // moved by its own scroll offset)
        // acrender: a box positioned against the viewport (a fixed box, or inside one) does not
        // move with the viewport's scroll: cancel it as painting does
        // acrender: a sticky box (or one inside it) is where its sticky offset puts it
        let start = &self.nodes[node_id];
        let cancel = crate::layout::paint_tree::fixed_scroll_cancel(&self.nodes, node_id);
        let sticky = start.sticky_offset();
        let mut pos = crate::util::Point {
            x: start.unrounded_layout().location.x + sticky.x + cancel.x,
            y: start.unrounded_layout().location.y + sticky.y + cancel.y,
        };
        let mut current = start.containing_block();
        // acrender: a cached containing block can be a node dropped since (stale query watches hit it)
        while let Some(node) = current.and_then(|id| self.nodes.get(id)) {
            let cancel = crate::layout::paint_tree::fixed_scroll_cancel(&self.nodes, node.id);
            let sticky = node.sticky_offset();
            pos.x += node.unrounded_layout().location.x + sticky.x - node.scroll_offset().x as f32
                + cancel.x;
            pos.y += node.unrounded_layout().location.y + sticky.y - node.scroll_offset().y as f32
                + cancel.y;
            current = node.containing_block();
        }
        pos
    }

    /// `node_id`'s layout before rounding (its size, edges, scrollbars and overflow as laid out,
    /// not as `final_layout` paints them) in physical coordinates, for CSSOM geometry such as
    /// clientWidth or scrollHeight: `unrounded_layout` is written in the writing mode of the box
    /// that placed it, so it is transposed under a vertical one
    pub fn physical_unrounded_layout(&self, node_id: NodeId) -> Option<taffy::Layout> {
        self.get_node(node_id)?;
        Some(self.physical_unrounded_geometry(node_id).1)
    }

    /// Computes the size and position of the `Node` relative to the viewport
    pub fn get_client_bounding_rect(&self, node_id: NodeId) -> Option<BoundingRect> {
        // Non-atomic inline elements have no layout box of their own: return
        // the union of their per-line-box fragment rects.
        if let Some(rects) = self.inline_fragment_rects(node_id) {
            return rects.reduce(BoundingRect::union);
        }

        self.get_node(node_id)?;
        let (pos, layout) = self.physical_unrounded_geometry(node_id);
        let size = layout.size;

        Some(BoundingRect {
            x: snap_to_layout_unit(pos.x as f64 - self.viewport_scroll().x),
            y: snap_to_layout_unit(pos.y as f64 - self.viewport_scroll().y),
            width: snap_to_layout_unit(size.width as f64),
            height: snap_to_layout_unit(size.height as f64),
        })
    }

    /// CSSOM View's `offsetLeft`/`offsetTop`/`offsetWidth`/`offsetHeight` as a single rect:
    /// the node's border box, positioned relative to the padding edge of its `offsetParent`
    /// (or to the initial containing block when the `offsetParent` is a non-positioned
    /// `body`, or there is none).
    ///
    /// Nodes with their own layout box use that box directly. Non-atomic inline elements
    /// have no layout box: they are placed at their first fragment's top left and are as wide
    /// and tall as the bounding box of their per-line-box fragments (as in Chrome, whose
    /// offsetLeft / offsetTop of a wrapped inline are its first line's), and their
    /// `offsetParent` is resolved from the containing inline root.
    pub fn offset_rect(&self, node_id: NodeId) -> Option<BoundingRect> {
        let node = self.get_node(node_id)?;

        // Nodes with their own layout box: use it directly
        let Some(rects) = self.inline_fragment_rects(node_id) else {
            // acrender: a text node outside inline layout (whitespace between blocks) has no box, and
            // no layout data to read one from
            if !(node.is_element() || node.is_anonymous()) {
                return None;
            }
            let pos = self.offset_place(node);
            let size = node.unrounded_layout().size;
            #[cfg(feature = "writing-mode")]
            let size = match node.containing_block() {
                Some(parent) if self.nodes[parent].layout_data().writing_mode.is_vertical() => {
                    size.transpose()
                }
                _ => size,
            };
            return Some(BoundingRect {
                x: pos.x as f64,
                y: pos.y as f64,
                width: size.width as f64,
                height: size.height as f64,
            });
        };

        // Union the per-line-box fragments into a single bounding box, placed at the first
        let mut rects = rects.peekable();
        let first = *rects.peek()?;
        let bounds = rects.reduce(BoundingRect::union)?;

        // Fragment rects are viewport-relative; convert to document-relative
        let scroll = self.viewport_scroll();
        let mut x = first.x + scroll.x;
        let mut y = first.y + scroll.y;

        // Resolve the offsetParent up through the inline elements around this one to the inline
        // root (the root itself if it is positioned) and above
        // Make the position relative to the offsetParent's padding edge
        if let Some(parent) = node
            .offset_parent()
            .filter(|parent| !parent.is_static_body())
        {
            let (left, top) = self.offset_origin(parent);
            x -= left;
            y -= top;
        }

        Some(BoundingRect {
            x,
            y,
            width: bounds.width,
            height: bounds.height,
        })
    }

    /// acrender: `node`'s offsetLeft / offsetTop unrounded, as Chrome keeps them until it rounds
    /// them: its border box's place in the document less its offset parent's padding edge, with
    /// no scroll offset between them (`offset_top_left` adds the rounded layout's places, which
    /// lose the fraction Chrome snaps offsetWidth / offsetHeight with). An out-of-flow box whose
    /// offset parent is not on its way up (an element at another zoom between it and its
    /// containing block) is placed as Blink's `AdjustedPositionRelativeTo` places it: where it is
    /// in its containing block, less the offset parent's border
    fn offset_place(&self, node: &Node) -> crate::util::Point<f32> {
        let parent = node
            .offset_parent()
            .filter(|parent| !parent.is_static_body());
        let (mut place, _) = self.physical_unrounded_geometry(node.id);
        let mut reached = false;
        let mut current = node.offset_chain_parent();
        while let Some(block) = current.and_then(|id| self.nodes.get(id)) {
            let scroll = block.scroll_offset();
            place.x += scroll.x as f32;
            place.y += scroll.y as f32;
            if parent.is_some_and(|parent| parent.id == block.id) {
                reached = true;
                break;
            }
            current = block.offset_chain_parent();
        }
        if let Some(parent) = parent
            && !reached
            && node.oof_containing_block.get().is_some()
        {
            return self.out_of_flow_offset_place(node, parent);
        }
        if let Some(parent) = parent {
            let (left, top) = self.offset_origin(parent);
            place.x -= left as f32;
            place.y -= top as f32;
        }
        place
    }

    /// acrender: an out-of-flow `node`'s place in its containing block (in the page where that is
    /// the viewport or the root, a fixed box without the viewport's scroll) less the border of
    /// `parent`, its offset parent off the way up
    fn out_of_flow_offset_place(&self, node: &Node, parent: &Node) -> crate::util::Point<f32> {
        let (at, _) = self.physical_unrounded_geometry(node.id);
        let cancel = crate::layout::paint_tree::fixed_scroll_cancel(&self.nodes, node.id);
        let mut place = crate::util::Point {
            x: at.x - cancel.x,
            y: at.y - cancel.y,
        };
        if let Some(block) = node.containing_block().and_then(|id| self.nodes.get(id))
            && block.is_element()
            && block
                .containing_block()
                .is_some_and(|above| self.nodes[above].is_element())
        {
            let (origin, _) = self.physical_unrounded_geometry(block.id);
            let scroll = block.scroll_offset();
            place.x -= origin.x - scroll.x as f32;
            place.y -= origin.y - scroll.y as f32;
        }
        // acrender: Blink takes no border off `body` nor off an inline, which has no box of its own
        if !parent.data.is_element_with_tag_name(&local_name!("body"))
            && !parent.is_non_atomic_inline()
        {
            let (_, layout) = self.physical_unrounded_geometry(parent.id);
            place.x -= layout.border.left;
            place.y -= layout.border.top;
        }
        place
    }

    /// acrender: where in the document the offsets of an element whose `offsetParent` is
    /// `parent` are measured from: the padding edge of its box, or for a non-atomic inline the
    /// top left of its first fragment (Blink's `AdjustedPositionRelativeTo` with
    /// `FirstLineBoxTopLeft`)
    fn offset_origin(&self, parent: &Node) -> (f64, f64) {
        if let Some(first) = self
            .inline_fragment_rects(parent.id)
            .and_then(|mut rects| rects.next())
        {
            let scroll = self.viewport_scroll();
            return (first.x + scroll.x, first.y + scroll.y);
        }
        let (at, layout) = self.physical_unrounded_geometry(parent.id);
        (
            (at.x + layout.border.left) as f64,
            (at.y + layout.border.top) as f64,
        )
    }

    /// Computes the sizes and positions of the `Node`'s box fragments relative to the
    /// viewport (CSSOM `getClientRects()` semantics). Nodes with their own layout box
    /// return a single rect. Non-atomic inline elements (which are laid out as style
    /// spans within an inline root's text layout) return one rect per line box.
    pub fn node_client_rects(&self, node_id: NodeId) -> Vec<BoundingRect> {
        match self.inline_fragment_rects(node_id) {
            Some(rects) => rects.collect(),
            None => self.get_client_bounding_rect(node_id).into_iter().collect(),
        }
    }

    /// Computes per-line-box fragment rects for a non-atomic inline element by walking
    /// the containing inline root's text layout. Returns `None` for nodes that have
    /// their own layout box (which should use `get_client_bounding_rect` instead).
    pub fn inline_fragment_rects(
        &self,
        node_id: NodeId,
    ) -> Option<impl Iterator<Item = BoundingRect> + '_> {
        let node = self.get_node(node_id)?;

        // Only non-atomic inline elements lack their own layout box: they are
        // flattened into the containing inline root's text layout as style spans.
        let fragments = node.inline_fragment_boxes()?;
        let inline_root = node.inline_root_ancestor()?;

        // Fragment boxes are relative to the inline root's border box.
        // (they move with the inline root's own scroll offset, see physical_unrounded_geometry)
        let (root_pos, _) = self.physical_unrounded_geometry(inline_root.id);
        let origin_x = root_pos.x as f64 - inline_root.scroll_offset().x - self.viewport_scroll().x;
        let origin_y = root_pos.y as f64 - inline_root.scroll_offset().y - self.viewport_scroll().y;

        Some(fragments.map(move |rect| BoundingRect {
            x: snap_to_layout_unit(origin_x + rect.left as f64),
            y: snap_to_layout_unit(origin_y + rect.top as f64),
            width: snap_to_layout_unit((rect.right - rect.left) as f64),
            height: snap_to_layout_unit((rect.bottom - rect.top) as f64),
        }))
    }

    /// The first element in tree order with the given tag name. The root element and
    /// its children are checked first as a fast path before a full tree search, making
    /// this suitable for the `documentElement`/`head`/`body` document accessors.
    pub fn find_element_by_tag_name(&self, tag: &LocalName) -> Option<&Node> {
        let root = self.try_root_element()?;
        if root.data.is_element_with_tag_name(tag) {
            return Some(root);
        }
        root.children
            .iter()
            .copied()
            .find(|child_id| {
                self.get_node(*child_id)
                    .is_some_and(|child| child.data.is_element_with_tag_name(tag))
            })
            .or_else(|| {
                TreeTraverser::new(self)
                    .find(|node_id| self.nodes[*node_id].data.is_element_with_tag_name(tag))
            })
            .map(|node_id| &self.nodes[node_id])
    }

    /// The document's `body` element, as for `document.body`
    pub fn find_body_node(&self) -> Option<&Node> {
        self.find_element_by_tag_name(&local_name!("body"))
    }

    /// The document's `head` element, as for `document.head`
    pub fn find_head_node(&self) -> Option<&Node> {
        self.find_element_by_tag_name(&local_name!("head"))
    }

    /// The document's `title` element
    pub fn find_title_node(&self) -> Option<&Node> {
        self.find_element_by_tag_name(&local_name!("title"))
    }

    pub fn with_text_input(
        &mut self,
        node_id: NodeId,
        cb: impl FnOnce(PlainEditorDriver<TextBrush>),
    ) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };

        if let Some(text_input) = node
            .element_data_mut()
            .and_then(|el| el.text_input_data_mut())
        {
            let mut font_ctx = self.font_ctx.lock().unwrap();
            let layout_ctx = &mut self.layout_ctx;
            let driver = text_input.editor.driver(&mut font_ctx, layout_ctx);
            cb(driver)
        }
    }

    // Text selection methods

    /// Find the text position (inline_root_id, byte_offset) at a given point.
    /// Uses hit() for proper coordinate transformation, then finds the inline root
    /// and byte offset.
    pub fn find_text_position(&self, x: f32, y: f32) -> Option<(NodeId, usize)> {
        let hit = self.hit(x, y)?;
        let hit_node = self.get_node(hit.node_id)?;
        let inline_root = hit_node.inline_root_ancestor()?;
        let byte_offset = inline_root.text_offset_at_point(hit.x, hit.y)?;
        Some((inline_root.id, byte_offset))
    }

    /// Set the text selection range (creates a new selection from anchor to focus)
    pub fn set_text_selection(
        &mut self,
        anchor_node: NodeId,
        anchor_offset: usize,
        focus_node: NodeId,
        focus_offset: usize,
    ) {
        self.text_selection =
            TextSelection::new(anchor_node, anchor_offset, focus_node, focus_offset);

        // For anonymous blocks, switch to storing parent+sibling_index (stable reference)
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(anchor_node) {
            self.text_selection
                .anchor
                .set_anonymous(parent, idx, anchor_offset);
        }
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(focus_node) {
            self.text_selection
                .focus
                .set_anonymous(parent, idx, focus_offset);
        }
    }

    /// Get the parent ID and sibling index for a node if it's an anonymous block.
    /// Returns (None, None) for non-anonymous blocks.
    fn anonymous_block_location(&self, node_id: NodeId) -> (Option<NodeId>, Option<usize>) {
        let Some(node) = self.get_node(node_id) else {
            return (None, None);
        };

        if !node.is_anonymous() {
            return (None, None);
        }

        let Some(parent_id) = node.parent else {
            return (None, None);
        };

        let Some(parent) = self.get_node(parent_id) else {
            return (Some(parent_id), None);
        };

        let layout_children = parent.layout_children.borrow();
        let Some(children) = layout_children.as_ref() else {
            return (Some(parent_id), None);
        };

        // Find the index of this anonymous block among siblings
        let mut anon_index = 0;
        for &child_id in children.iter() {
            if child_id == node_id {
                return (Some(parent_id), Some(anon_index));
            }
            if self.get_node(child_id).is_some_and(|n| n.is_anonymous()) {
                anon_index += 1;
            }
        }

        (Some(parent_id), None)
    }

    /// Clear the text selection
    pub fn clear_text_selection(&mut self) {
        self.text_selection.clear();
    }

    /// Update the selection focus point (used during mouse drag to extend selection).
    pub fn update_selection_focus(&mut self, focus_node: NodeId, focus_offset: usize) {
        // For anonymous blocks, store parent+sibling_index; otherwise store node directly
        if let (Some(parent), Some(idx)) = self.anonymous_block_location(focus_node) {
            self.text_selection
                .focus
                .set_anonymous(parent, idx, focus_offset);
        } else {
            self.text_selection.set_focus(focus_node, focus_offset);
        }
    }

    /// Extend text selection to the given point. Returns true if selection was updated.
    /// This is a convenience method that combines find_text_position and update_selection_focus.
    pub fn extend_text_selection_to_point(&mut self, x: f32, y: f32) -> bool {
        if !self.text_selection.anchor.is_some() {
            return false;
        }

        if let Some((node, offset)) = self.find_text_position(x, y) {
            self.update_selection_focus(node, offset);
            self.shell_provider.request_redraw();
            true
        } else {
            false
        }
    }

    /// Find the Nth anonymous block under a parent.
    fn find_anonymous_block_by_index(
        &self,
        parent_id: NodeId,
        target_index: usize,
    ) -> Option<NodeId> {
        let parent = self.get_node(parent_id)?;
        let layout_children = parent.layout_children.borrow();
        let children = layout_children.as_ref()?;

        children
            .iter()
            .filter(|&&child_id| self.get_node(child_id).is_some_and(|n| n.is_anonymous()))
            .nth(target_index)
            .copied()
    }

    /// Check if there is an active (non-empty) text selection
    pub fn has_text_selection(&self) -> bool {
        self.text_selection.is_active()
    }

    /// Get the selected text content, supporting selection across multiple inline roots.
    pub fn get_selected_text(&self) -> Option<String> {
        let ranges = self.get_text_selection_ranges();
        if ranges.is_empty() {
            return None;
        }

        let mut result = String::new();
        for (node_id, start, end) in &ranges {
            let node = self.get_node(*node_id)?;
            let element_data = node.element_data()?;
            let inline_layout = element_data.inline_layout_data.as_ref()?;

            if *end > inline_layout.text.len() {
                continue;
            }

            if !result.is_empty() {
                result.push(' ');
            }
            result.push_str(&inline_layout.text[*start..*end]);
        }

        if result.is_empty() {
            None
        } else {
            Some(result)
        }
    }

    /// Get all selection ranges as Vec<(node_id, start_offset, end_offset)>.
    /// Returns empty vec if no selection.
    pub fn get_text_selection_ranges(&self) -> Vec<(NodeId, usize, usize)> {
        let lookup = |parent_id, idx| self.find_anonymous_block_by_index(parent_id, idx);

        let anchor_node = match self.text_selection.anchor.resolve_node_id(lookup) {
            Some(id) => id,
            None => return Vec::new(),
        };
        let focus_node = match self.text_selection.focus.resolve_node_id(lookup) {
            Some(id) => id,
            None => return Vec::new(),
        };

        // Guard against stale selection endpoints: nodes may have been removed from
        // the document (e.g. by script) since the selection was made.
        let node_is_in_doc = |node_id: NodeId| {
            self.nodes
                .get(node_id)
                .is_some_and(|node| node.flags.is_in_document())
        };
        if !node_is_in_doc(anchor_node) || !node_is_in_doc(focus_node) {
            return Vec::new();
        }

        // Single node selection
        if anchor_node == focus_node {
            let start = self
                .text_selection
                .anchor
                .offset
                .min(self.text_selection.focus.offset);
            let end = self
                .text_selection
                .anchor
                .offset
                .max(self.text_selection.focus.offset);

            if start == end {
                return Vec::new();
            }
            return vec![(anchor_node, start, end)];
        }

        // Multi-node selection: collect all inline roots between anchor and focus
        let inline_roots = self.collect_inline_roots_in_range(anchor_node, focus_node);
        if inline_roots.is_empty() {
            return Vec::new();
        }

        // Determine document order using the collected inline_roots order
        // (inline_roots is already in document order from first to last)
        let first_in_roots = inline_roots[0];

        let (first_node, first_offset, last_node, last_offset) =
            if first_in_roots == anchor_node || (first_in_roots != focus_node) {
                // anchor is first (or neither endpoint is in roots, which shouldn't happen)
                (
                    anchor_node,
                    self.text_selection.anchor.offset,
                    focus_node,
                    self.text_selection.focus.offset,
                )
            } else {
                // focus is first
                (
                    focus_node,
                    self.text_selection.focus.offset,
                    anchor_node,
                    self.text_selection.anchor.offset,
                )
            };

        let mut ranges = Vec::with_capacity(inline_roots.len());

        for &node_id in &inline_roots {
            let Some(node) = self.get_node(node_id) else {
                continue;
            };
            let Some(element_data) = node.element_data() else {
                continue;
            };
            let Some(inline_layout) = element_data.inline_layout_data.as_ref() else {
                continue;
            };

            let text_len = inline_layout.text.len();

            if node_id == first_node && node_id == last_node {
                let start = first_offset.min(last_offset);
                let end = first_offset.max(last_offset);
                if start < end && end <= text_len {
                    ranges.push((node_id, start, end));
                }
            } else if node_id == first_node {
                if first_offset < text_len {
                    ranges.push((node_id, first_offset, text_len));
                }
            } else if node_id == last_node {
                if last_offset > 0 && last_offset <= text_len {
                    ranges.push((node_id, 0, last_offset));
                }
            } else if text_len > 0 {
                ranges.push((node_id, 0, text_len));
            }
        }

        ranges
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoundingRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl BoundingRect {
    /// The smallest rect containing both `self` and `other`.
    pub fn union(self, other: BoundingRect) -> BoundingRect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        BoundingRect {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }
}

/// Snap a CSSOM geometry value to a 1/64px grid (the precision of Blink's `LayoutUnit`).
/// Layout values are accumulated in `f32`, so e.g. seven `55/7`-wide flex items would
/// otherwise end at `55.0000005` and appear to overflow their 55px container.
fn snap_to_layout_unit(value: f64) -> f64 {
    (value * 64.0).round() / 64.0
}

impl AsRef<BaseDocument> for BaseDocument {
    fn as_ref(&self) -> &BaseDocument {
        self
    }
}

impl AsMut<BaseDocument> for BaseDocument {
    fn as_mut(&mut self) -> &mut BaseDocument {
        self
    }
}

#[cfg(test)]
mod zoom_tests {
    use super::*;
    use crate::traits::shell::ColorScheme;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct CountingShellProvider {
        redraw_count: AtomicUsize,
    }
    impl ShellProvider for CountingShellProvider {
        fn request_redraw(&self) {
            self.redraw_count.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn zoom_requests_redraw() {
        let shell_provider = Arc::new(CountingShellProvider::default());
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            shell_provider: Some(shell_provider.clone() as _),
            ..Default::default()
        });
        doc.resolve(0.0);

        let base = shell_provider.redraw_count.load(Ordering::SeqCst);
        doc.zoom_by(0.5);
        assert!(shell_provider.redraw_count.load(Ordering::SeqCst) > base);

        let base = shell_provider.redraw_count.load(Ordering::SeqCst);
        doc.zoom_to(1.0);
        assert!(shell_provider.redraw_count.load(Ordering::SeqCst) > base);
    }
}

#[cfg(test)]
mod hover_state_tests {
    use super::*;
    use crate::traits::shell::ColorScheme;
    use crate::{Attribute, qual_name};

    /// Build `<html><body style="margin:0"><div style="width:300px">some text
    /// <div style="height:50px"></div></div></body></html>` manually (the HTML
    /// parser lives in blitz-html, which would be a circular dev-dependency).
    /// The bare text next to a block sibling gets wrapped in an anonymous
    /// block, which becomes the inline root: text hits report the anonymous
    /// block as the hit node.
    fn make_doc() -> (BaseDocument, NodeId) {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let container = mutator.create_element(qual_name!("div"), vec![style("width:300px")]);
        let text = mutator.create_text_node("some text");
        let block = mutator.create_element(qual_name!("div"), vec![style("height:50px")]);
        mutator.append_children(container, &[text, block]);
        mutator.append_children(body, &[container]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        (doc, container)
    }

    /// Whether text laid out with a real (non-zero-metric) font. Without the
    /// `system-fonts` feature text measures 0x0 and text hits are impossible,
    /// making these tests vacuous.
    fn text_has_size(doc: &BaseDocument, container: NodeId) -> bool {
        doc.nodes[container].final_layout().size.height > 50.0
    }

    /// Regression test: hovering bare text wrapped in an anonymous block is a
    /// text hit. The hit node for such text is the anonymous inline root
    /// itself, while the *stored* hover target is canonicalized to the
    /// containing element.
    #[test]
    fn hovering_text_in_anonymous_block_is_a_text_hit() {
        let (mut doc, container) = make_doc();
        if !text_has_size(&doc, container) {
            eprintln!("skipping: no usable font (text measures 0x0)");
            return;
        }

        doc.set_hover_to(5.0, 8.0);
        assert!(doc.hover_node_is_text, "expected a text hit");
        let hit_id = doc.hover_hit_node_id.expect("expected a hit node");
        assert!(
            doc.nodes[hit_id].is_anonymous(),
            "expected the hit node to be the anonymous inline root"
        );
        assert_eq!(
            doc.get_hover_node_id(),
            Some(container),
            "expected the stored hover target to be the containing element"
        );
    }

    /// Hovering the empty region of the anonymous block (right of the text) is
    /// not a text hit, same canonical hover target.
    #[test]
    fn hovering_anonymous_block_whitespace_is_not_a_text_hit() {
        let (mut doc, container) = make_doc();
        if !text_has_size(&doc, container) {
            eprintln!("skipping: no usable font (text measures 0x0)");
            return;
        }

        doc.set_hover_to(250.0, 8.0);
        assert!(!doc.hover_node_is_text);
        assert_eq!(doc.get_hover_node_id(), Some(container));
    }

    /// Hovering below the content hits no box.
    #[test]
    fn hovering_below_content_hits_nothing() {
        let (mut doc, _) = make_doc();

        doc.set_hover_to(5.0, 250.0);
        assert_eq!(doc.get_hover_node_id(), None);
    }
}

#[cfg(test)]
mod hover_invalidation_tests {
    use super::*;
    use crate::traits::shell::ColorScheme;
    use crate::{Attribute, QualName, qual_name};

    /// Build `<html><body style="margin:0"><div style="width:300px;height:100px">
    /// <span>text</span></div></body></html>` with a `div:hover` rule.
    fn make_doc() -> (BaseDocument, NodeId, NodeId) {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "div:hover { background-color: rgb(255, 0, 0); } div:hover span { color: rgb(0, 255, 0); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let div =
            mutator.create_element(qual_name!("div"), vec![style("width:300px;height:100px")]);
        let span = mutator.create_element(qual_name!("span"), vec![]);
        let text = mutator.create_text_node("some text");
        mutator.append_children(span, &[text]);
        mutator.append_children(div, &[span]);
        mutator.append_children(body, &[div]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        (doc, div, span)
    }

    fn bg_color(doc: &BaseDocument, id: NodeId) -> String {
        doc.nodes[id]
            .style()
            .unwrap()
            .value("background-color")
            .unwrap()
    }

    fn text_color(doc: &BaseDocument, id: NodeId) -> String {
        doc.nodes[id].style().unwrap().value("color").unwrap()
    }

    #[test]
    fn hover_styles_apply_and_clear() {
        let (mut doc, div, span) = make_doc();
        let initial_bg = bg_color(&doc, div);
        let initial_color = text_color(&doc, span);

        // Hover the div
        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        let hovered_bg = bg_color(&doc, div);
        let hovered_color = text_color(&doc, span);
        assert_ne!(initial_bg, hovered_bg, "hover should change div background");
        assert_ne!(
            initial_color, hovered_color,
            "hover should change span color"
        );

        // Move the pointer off the div (below it, over the body)
        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            bg_color(&doc, div),
            initial_bg,
            "unhover should restore div background"
        );
        assert_eq!(
            text_color(&doc, span),
            initial_color,
            "unhover should restore span color"
        );
    }

    /// Mimics BBC's headline hover pattern: `a:link:hover .headline` with the
    /// headline several levels below the anchor.
    #[test]
    fn ancestor_hover_with_link_state_updates_descendant() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            ".promo:link:hover .headline, .promo:visited:hover .headline { color: rgb(184, 0, 0); text-decoration-line: underline; }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let attr = |name: QualName, value: &str| Attribute {
            name,
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(
            qual_name!("body"),
            vec![attr(qual_name!("style"), "margin:0")],
        );
        let a = mutator.create_element(
            qual_name!("a"),
            vec![
                attr(qual_name!("href"), "https://example.com"),
                attr(qual_name!("class"), "promo"),
                attr(
                    qual_name!("style"),
                    "display:block;width:300px;height:100px",
                ),
            ],
        );
        let p = mutator.create_element(qual_name!("p"), vec![]);
        let span = mutator.create_element(
            qual_name!("span"),
            vec![attr(qual_name!("class"), "headline")],
        );
        let text = mutator.create_text_node("Headline text");
        mutator.append_children(span, &[text]);
        mutator.append_children(p, &[span]);
        mutator.append_children(a, &[p]);
        mutator.append_children(body, &[a]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        let initial_color = text_color(&doc, span);

        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[a].is_hovered());
        doc.resolve(0.0);
        let hovered_color = text_color(&doc, span);
        assert_ne!(
            initial_color, hovered_color,
            "hovering the anchor should change the headline color"
        );

        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[a].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            text_color(&doc, span),
            initial_color,
            "unhovering the anchor should restore the headline color"
        );
    }

    /// Toggling a checkbox must invalidate `:checked`-dependent styles.
    #[test]
    fn checkbox_toggle_updates_checked_styles() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "input:checked { color: rgb(184, 0, 0); } input:checked + label { color: rgb(0, 184, 0); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let attr = |name: QualName, value: &str| Attribute {
            name,
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(
            qual_name!("body"),
            vec![attr(qual_name!("style"), "margin:0")],
        );
        let input = mutator.create_element(
            qual_name!("input"),
            vec![attr(qual_name!("type"), "checkbox")],
        );
        let label = mutator.create_element(qual_name!("label"), vec![]);
        let text = mutator.create_text_node("label text");
        mutator.append_children(label, &[text]);
        mutator.append_children(body, &[input, label]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        let initial_input_color = text_color(&doc, input);
        let initial_label_color = text_color(&doc, label);

        // Toggle the checkbox on (as the click handler does)
        doc.change_state(input, |node| {
            if let Some(el) = node.element_data_mut() {
                BaseDocument::toggle_checkbox(el);
            }
        });
        doc.resolve(0.0);
        assert_ne!(
            text_color(&doc, input),
            initial_input_color,
            "checking should change the input color"
        );
        assert_ne!(
            text_color(&doc, label),
            initial_label_color,
            "checking should change the sibling label color"
        );

        // Toggle the checkbox back off
        doc.change_state(input, |node| {
            if let Some(el) = node.element_data_mut() {
                BaseDocument::toggle_checkbox(el);
            }
        });
        doc.resolve(0.0);
        assert_eq!(
            text_color(&doc, input),
            initial_input_color,
            "unchecking should restore the input color"
        );
        assert_eq!(
            text_color(&doc, label),
            initial_label_color,
            "unchecking should restore the sibling label color"
        );
    }

    /// A repaint-only style change to an existing `::before` pseudo-element
    /// (no box construction damage) must be flushed to the pseudo-element's
    /// anonymous node during the style traversal.
    #[test]
    fn hover_updates_existing_pseudo_element_style() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "div::before { content: \"x\"; color: rgb(1, 2, 3); } \
             div:hover::before { color: rgb(0, 0, 255); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let div = mutator.create_element(
            qual_name!("div"),
            vec![style("display:block;width:300px;height:100px")],
        );
        let text = mutator.create_text_node("some text");
        mutator.append_children(div, &[text]);
        mutator.append_children(body, &[div]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        doc.resolve(0.0);
        let before = doc.nodes[div].before().expect("::before node should exist");
        let initial_color = text_color(&doc, before);

        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_ne!(
            text_color(&doc, before),
            initial_color,
            "hover should change the ::before color"
        );

        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            text_color(&doc, before),
            initial_color,
            "unhover should restore the ::before color"
        );
    }

    /// Background-image layers must be flushed to the node's dedicated image
    /// storage when its style changes (queued during the style traversal),
    /// now that image flushing no longer runs on every node in the flush pass.
    #[test]
    fn hover_updates_background_image_layers() {
        let mut doc = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let sheet = UserAgentStylesheet::parse(
            "div { background-image: url(\"https://example.com/a.png\"); } \
             div:hover { background-image: url(\"https://example.com/b.png\"); }",
        );
        doc.add_user_agent_stylesheet(sheet);
        let root_id = doc.root_node().id;
        let style = |value: &str| Attribute {
            name: qual_name!("style"),
            value: value.to_string(),
        };

        let mut mutator = doc.mutate();
        let html = mutator.create_element(qual_name!("html"), vec![]);
        let body = mutator.create_element(qual_name!("body"), vec![style("margin:0")]);
        let div = mutator.create_element(
            qual_name!("div"),
            vec![style("display:block;width:300px;height:100px")],
        );
        mutator.append_children(body, &[div]);
        mutator.append_children(html, &[body]);
        mutator.append_children(root_id, &[html]);
        drop(mutator);

        let background_image_url = |doc: &BaseDocument, id: NodeId| -> Option<String> {
            let elem = doc.nodes[id].data.downcast_element().unwrap();
            elem.background_images
                .first()
                .and_then(|img| img.as_ref())
                .map(|img| img.url.as_str().to_string())
        };

        doc.resolve(0.0);
        assert_eq!(
            background_image_url(&doc, div).as_deref(),
            Some("https://example.com/a.png"),
            "initial resolve should flush the background image"
        );

        doc.set_hover_to(10.0, 10.0);
        assert!(doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            background_image_url(&doc, div).as_deref(),
            Some("https://example.com/b.png"),
            "hover should flush the changed background image"
        );

        doc.set_hover_to(10.0, 200.0);
        assert!(!doc.nodes[div].is_hovered());
        doc.resolve(0.0);
        assert_eq!(
            background_image_url(&doc, div).as_deref(),
            Some("https://example.com/a.png"),
            "unhover should flush the restored background image"
        );
    }
}

#[cfg(test)]
mod font_face_override_tests {
    use super::*;
    use crate::net::{FontFaceOverrides, Resource, ResourceLoadResponse};

    /// Regression-pin for the `@font-face` descriptor-honouring fix.
    ///
    /// The bug was that `Resource::Font` carried only the raw font bytes,
    /// so `load_resource` registered fonts with `info_override = None` and
    /// parley fell back to the TTF's internal `name` table. After the fix,
    /// `Resource::Font` carries `FontFaceOverrides` and `load_resource`
    /// builds a `FontInfoOverride` from them — meaning a CSS-declared
    /// `font-family` alias wins over the file's own metadata.
    ///
    /// We drive `load_resource` directly with a fabricated response rather
    /// than go through HTML parsing → `fetch_font_face`, because the
    /// downstream HTML parser lives in `blitz-html` (would be a circular
    /// crate dependency). The mapping from `@font-face` descriptors into
    /// `FontFaceOverrides` is covered by the unit tests in `net.rs`; this
    /// test pins the load-side of the pipeline.
    #[test]
    fn font_face_overrides_alias_family_name() {
        const ALIAS: &str = "AliasedFamily";

        let mut document = BaseDocument::new(DocumentConfig::default());

        // Sanity: the alias name is not registered before we feed the font.
        {
            let mut ctx = document.font_ctx.lock().unwrap();
            assert!(
                ctx.collection.family_id(ALIAS).is_none(),
                "alias must not exist before registration",
            );
        }

        // Drive `load_resource` with a `Resource::Font` whose overrides
        // assert the CSS-side family name. We use the bullet font as a
        // valid font payload — its internal `name` table is irrelevant to
        // the assertion; what matters is whether the override wins.
        let response = ResourceLoadResponse {
            request_id: 0,
            node_id: None,
            resolved_url: Some(String::from("test://aliased-family")),
            result: Ok(Resource::Font(
                crate::traits::net::Bytes::from_static(crate::BULLET_FONT),
                FontFaceOverrides {
                    family_name: Some(String::from(ALIAS)),
                    weight: Some(800.0),
                    style: Some(parley::fontique::FontStyle::Italic),
                },
            )),
        };
        document.load_resource(response);

        // The override must have taken effect: parley's `Collection` now
        // resolves the CSS-declared alias to a registered family.
        let mut ctx = document.font_ctx.lock().unwrap();
        let family_id = ctx
            .collection
            .family_id(ALIAS)
            .expect("CSS-declared family name should be registered as a family alias");
        let resolved_name = ctx
            .collection
            .family_name(family_id)
            .expect("family id should resolve back to a name");
        assert_eq!(
            resolved_name, ALIAS,
            "registered family should report the CSS-declared name, \
             not the font file's internal `name` table entry",
        );
    }

    /// acrender: a stylesheet brought again does not fetch the fonts it already loaded
    #[test]
    fn font_face_source_is_fetched_once() {
        use crate::traits::net::NetHandler;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Fonts(AtomicUsize);
        impl NetProvider for Fonts {
            fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
                self.0.fetch_add(1, Ordering::Relaxed);
                handler.bytes(
                    request.url.to_string(),
                    crate::traits::net::Bytes::from_static(crate::BULLET_FONT),
                );
            }
        }

        let net = Arc::new(Fonts(AtomicUsize::new(0)));
        let mut document = BaseDocument::new(DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("http://test.local/".into()),
            ..Default::default()
        });
        let style = document
            .mutate()
            .create_element(crate::qual_name!("style", html), vec![]);
        let url = url::Url::parse("http://test.local/").unwrap();
        let css = "@font-face { font-family: A; src: url(a.ttf); }";
        document.set_node_sheet(style, css, url.clone(), None);
        document.handle_messages();
        assert_eq!(net.0.load(Ordering::Relaxed), 1);

        document.set_node_sheet(style, css, url.clone(), None);
        assert_eq!(net.0.load(Ordering::Relaxed), 1);

        // Other descriptors are another face
        let bold = "@font-face { font-family: A; font-weight: 700; src: url(a.ttf); }";
        document.set_node_sheet(style, bold, url, None);
        assert_eq!(net.0.load(Ordering::Relaxed), 2);
    }
}

#[cfg(feature = "svg")]
impl BaseDocument {
    /// acrender: an element inside an inline `<svg>` has no layout box: the outermost `<svg>` it is drawn in and its
    /// bounding box there (usvg's, text included, placed as the paint places it), as fractions of that `<svg>`'s content box.
    /// For getBoundingClientRect and, through it, getBBox.
    pub fn svg_box(&mut self, node_id: NodeId) -> Option<(NodeId, [f32; 4])> {
        let node = self.get_node(node_id)?;
        if node.element_data()?.name.ns != markup5ever::ns!(svg) {
            return None;
        }
        if self.svg_native {
            return self.native_svg_box(node_id);
        }
        let mut root = None;
        let mut current = node.parent;
        while let Some(parent) = current {
            let n = &self.nodes[parent];
            match n.element_data() {
                Some(e) if e.name.ns == markup5ever::ns!(svg) && !n.is_svg_foreign_object() => {
                    if e.name.local == local_name!("svg") {
                        root = Some(parent);
                    }
                    current = n.parent;
                }
                _ => break,
            }
        }
        let root = root?;
        let mut source = String::new();
        let svg = &self.nodes[root];
        let layout = svg.final_layout();
        let w = layout.size.width
            - layout.border.left
            - layout.border.right
            - layout.padding.left
            - layout.padding.right;
        let h = layout.size.height
            - layout.border.top
            - layout.border.bottom
            - layout.padding.top
            - layout.padding.bottom;
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        svg.write_svg_marked(&mut source, true, svg.svg_viewport(), Some(node_id));
        let source = self.svg_with_sprites(root, source);
        let fonts = self.has_descendant(root, "text").then(|| self.svg_fonts());
        let parsed =
            crate::util::parse_svg_with(source.as_bytes(), fonts.clone(), &self.svg_cache).ok()?;
        let parsed = parsed.for_inline(&source, fonts, &self.svg_cache, Some((w, h)));
        let rect = parsed
            .tree
            .node_by_id(crate::node::SVG_BOX_ID)?
            .abs_bounding_box()?;
        let rect = rect.transform(parsed.inline_viewport_transform(w, h))?;
        Some((
            root,
            [
                rect.x() / w,
                rect.y() / h,
                rect.width() / w,
                rect.height() / h,
            ],
        ))
    }
}

#[cfg(test)]
mod geometry_tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, scrolling::ScrollBehavior};

    fn by_id(doc: &BaseDocument, name: &str) -> crate::NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .is_some_and(|el| el.attr(markup5ever::local_name!("id")) == Some(name))
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    /// acrender: a box's layout before rounding, in physical coordinates: in a vertical-rl parent its
    /// width and left border stay horizontal (Chrome 159: clientLeft 3, clientWidth 55)
    #[cfg(feature = "writing-mode")]
    #[test]
    fn a_physical_unrounded_layout_is_not_transposed_by_a_vertical_parent() {
        let html = "<style>body { margin: 0 } #v { writing-mode: vertical-rl; width: 300px; height: 200px }
             #c { width: 50.5px; height: 20px; border-left: 3px solid; padding-right: 5px }</style>
             <div id=v><div id=c></div></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let layout = doc.physical_unrounded_layout(by_id(&doc, "c")).unwrap();
        assert_eq!((layout.size.width, layout.size.height), (58.5, 20.0));
        assert_eq!((layout.border.left, layout.border.top), (3.0, 0.0));
        assert_eq!((layout.padding.right, layout.padding.bottom), (5.0, 0.0));
    }

    /// acrender: fixed boxes stay in the viewport when it scrolls under the writing-mode build too,
    /// horizontal or vertical (Chrome 159 after scrollTo(0, 1000): the bar at 0,0 800x40, the
    /// vertical-rl box at 10,50 and its child at its right edge, 30,55 10x20)
    #[cfg(feature = "writing-mode")]
    #[test]
    fn fixed_boxes_keep_their_viewport_place_in_any_writing_mode() {
        let html = "<style>body { margin: 0 } .bar { position: fixed; top: 0; left: 0; right: 0; height: 40px } \
             .v { position: fixed; top: 50px; left: 10px; width: 30px; height: 60px; writing-mode: vertical-rl } \
             .v div { width: 10px; height: 20px; margin-top: 5px } .tall { height: 3000px }</style>\
             <div class=bar id=bar></div><div class=v id=v><div id=vk></div></div><div class=tall></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc.set_viewport_scroll(crate::Point { x: 0.0, y: 1000.0 });
        doc.resolve(0.0);
        let rect = |name: &str| {
            let r = doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
            (r.x, r.y, r.width, r.height)
        };
        assert_eq!(rect("bar"), (0.0, 0.0, 800.0, 40.0));
        assert_eq!(rect("v"), (10.0, 50.0, 30.0, 60.0));
        assert_eq!(rect("vk"), (30.0, 55.0, 10.0, 20.0));
    }

    /// acrender: a table with collapsed borders has half its outer borders as its own border, and
    /// each cell's border box reaches the middle of the borders around it, as in Chrome: its rows
    /// and cells are offset from the table's padding edge by 0, not by the half border (libacde#65)
    #[test]
    fn a_collapsed_tables_parts_are_offset_from_its_padding_edge() {
        let html = "<style>body { margin: 10px } table { border-collapse: collapse } \
             td { border: 2px solid; width: 60px; height: 20px; padding: 1px; font-size: 1px }</style>\
             <table id=t><tr id=r><td id=a></td><td id=b></td></tr></table>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let rect = |name: &str| {
            let r = doc.offset_rect(by_id(&doc, name)).unwrap();
            (r.x, r.y, r.width, r.height)
        };
        let border = |name: &str| doc.nodes[by_id(&doc, name)].final_layout().border;
        assert_eq!(rect("t"), (10.0, 10.0, 130.0, 26.0));
        assert_eq!(
            (border("t").left, border("t").top),
            (1.0, 1.0),
            "the table's border"
        );
        assert_eq!(rect("r"), (0.0, 0.0, 128.0, 24.0), "the row");
        assert_eq!(rect("a"), (0.0, 0.0, 64.0, 24.0), "the first cell");
        assert_eq!(rect("b"), (64.0, 0.0, 64.0, 24.0), "the second cell");
        assert_eq!(
            (border("a").left, border("a").top),
            (1.0, 1.0),
            "a cell's half borders"
        );
    }

    /// acrender: the collapsed borders on each edge are resolved from those of the cells, rows,
    /// columns and the table (hidden wins, then the wider), each cell's border is half of the
    /// borders around it (the widest where it spans several), and the table's half of the widest
    /// outer ones; borders and widths measured in Chrome
    #[test]
    fn collapsed_borders_are_resolved_on_each_edge() {
        let html = "<style>body { margin: 0 } table { border-collapse: collapse } \
             td { padding: 1px; font-size: 1px; width: 30px; height: 10px; border: 1px solid }</style>\
             <table id=m2 style=\"border: 2px solid\"><tr><td id=a2></td><td></td></tr></table>\
             <table id=m4><tr><td id=a4></td><td></td></tr>\
             <tr><td id=c4 style=\"border-left-width: 6px\"></td><td></td></tr></table>\
             <table id=m6 style=\"border: 1px solid\"><tr style=\"border: 4px solid\"><td id=a6></td>\
             <td id=b6></td></tr><tr><td></td><td></td></tr></table>\
             <table id=m7><colgroup><col style=\"border: 4px solid\"><col></colgroup>\
             <tr><td id=a7></td><td id=b7></td></tr></table>\
             <table id=m8 style=\"border: 3px hidden\"><tr><td id=a8></td>\
             <td id=b8 style=\"border: 5px solid\"></td></tr></table>\
             <table id=m9><tr><td id=a9></td><td id=b9 style=\"border-left: 4px hidden\"></td><td></td></tr></table>\
             <table id=r dir=rtl><tr><td></td><td></td></tr>\
             <tr><td id=rc style=\"border-left-width: 6px\"></td><td id=rd></td></tr></table>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let layout = |name: &str| doc.nodes[by_id(&doc, name)].unrounded_layout();
        let border = |name: &str| {
            let b = layout(name).border;
            (b.left, b.right, b.top, b.bottom)
        };
        let size = |name: &str| (layout(name).size.width, layout(name).size.height);

        assert_eq!(border("m2"), (1.0, 1.0, 1.0, 1.0), "a wider table border");
        assert_eq!(border("a2"), (1.0, 0.5, 1.0, 1.0));
        assert_eq!(size("m2"), (69.0, 16.0));

        assert_eq!(
            border("m4"),
            (3.0, 0.5, 0.5, 0.5),
            "the widest outer border"
        );
        assert_eq!((border("a4").0, border("c4").0), (0.5, 3.0));

        assert_eq!(border("a6"), (2.0, 0.5, 2.0, 2.0), "a row's border");
        assert_eq!(border("b6"), (0.5, 2.0, 2.0, 2.0));
        assert_eq!(border("m6"), (2.0, 2.0, 2.0, 0.5));
        assert_eq!(size("m6"), (73.0, 33.0));

        assert_eq!(border("a7"), (2.0, 2.0, 2.0, 2.0), "a column's border");
        assert_eq!(border("b7"), (2.0, 0.5, 0.5, 0.5));
        assert_eq!(size("m7"), (73.0, 20.0));

        assert_eq!(border("m8"), (0.0, 0.0, 0.0, 0.0), "a hidden table border");
        assert_eq!(
            (border("a8"), border("b8")),
            ((0.0, 2.5, 0.0, 0.0), (2.5, 0.0, 0.0, 0.0))
        );
        assert_eq!(size("m8"), (69.0, 12.0));

        assert_eq!(
            (border("a9").1, border("b9").0),
            (0.0, 0.0),
            "a hidden cell border"
        );
        assert_eq!(size("m9"), (99.0, 14.0));

        assert_eq!(border("r"), (0.5, 0.5, 0.5, 0.5), "right to left");
        assert_eq!((border("rc").0, border("rd").1), (3.0, 3.0));
    }

    /// acrender: a cell fills the rows it spans, its `height` is only a minimum, and `min-height`
    /// does not apply to it (offsets measured in Chrome)
    #[test]
    fn a_cell_fills_its_rows_whatever_its_height() {
        let html = "<style>body { margin: 10px } td { padding: 1px; font-size: 1px; width: 30px } \
             #a { height: 16px } #b, #c { height: 30px } #d { min-height: 50px } #e { height: 10px } \
             #f { max-height: 5px; height: 20px } #g { height: 20px; box-sizing: border-box; padding: 3px }</style>\
             <table><tr><td id=a rowspan=2></td><td id=b></td></tr><tr><td id=c></td></tr></table>\
             <table><tr><td id=d></td><td id=e></td></tr></table>\
             <table><tr><td id=f></td></tr></table><table><tr><td id=g></td></tr></table>\
             <table><tr><td id=h style=\"height: 20px\"><div style=\"height: 30px\"></div></td></tr></table>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let height = |name: &str| doc.offset_rect(by_id(&doc, name)).unwrap().height;
        assert_eq!(height("a"), 66.0, "a cell spanning two rows");
        assert_eq!(
            (height("b"), height("c")),
            (32.0, 32.0),
            "the rows it spans"
        );
        assert_eq!(
            (height("d"), height("e")),
            (12.0, 12.0),
            "min-height on a cell"
        );
        assert_eq!(height("f"), 22.0, "max-height on a cell");
        assert_eq!(height("g"), 20.0, "a border-box height");
        assert_eq!(height("h"), 32.0, "content taller than the height");
    }

    /// acrender: a scroller's own scroll offset moves its contents, not its border box; with the
    /// `writing-mode` feature as well, also inside a vertical writing mode
    #[test]
    fn a_scrollers_own_scroll_offset_does_not_move_its_box() {
        for wm in ["horizontal-tb", "vertical-rl"] {
            let html = format!(
                "<style>body {{ margin: 0 }} #outer {{ writing-mode: {wm}; width: 300px; height: 300px }} \
                 #s {{ width: 100px; height: 100px; overflow: scroll; margin: 20px }} \
                 #c {{ width: 500px; height: 500px }}</style>\
                 <div id=outer><div id=s><div id=c></div></div></div>"
            );
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..DocumentConfig::default()
            };
            let mut doc = crate::test_html::load(&html, config);
            doc.resolve(0.0);
            let (s, c) = (by_id(&doc, "s"), by_id(&doc, "c"));
            let before = (
                doc.get_client_bounding_rect(s).unwrap(),
                doc.get_client_bounding_rect(c).unwrap(),
            );
            doc.scroll_to(s, 30.0, 40.0, ScrollBehavior::Instant);
            doc.resolve(0.0);
            let after = (
                doc.get_client_bounding_rect(s).unwrap(),
                doc.get_client_bounding_rect(c).unwrap(),
            );
            assert_eq!(
                (after.0.x, after.0.y),
                (before.0.x, before.0.y),
                "{wm}: the scroller stays"
            );
            assert_ne!(
                (after.1.x, after.1.y),
                (before.1.x, before.1.y),
                "{wm}: its content moves"
            );
        }
    }

    /// acrender: offsetLeft / offsetTop keep a box's sub-pixel place (Chrome rounds it, and snaps
    /// offsetWidth / offsetHeight with its fraction, only when script reads them), and a scrolled
    /// box between an element and its offset parent does not move it
    #[test]
    fn an_offset_keeps_its_fraction_and_ignores_scrolling() {
        let html = "<style>body { margin: 0 } #a { position: absolute; left: 8.25px; top: 135.5px; width: 20px; height: 18px } \
             #p { position: relative; margin: 10.5px; border: 2px solid } #s { height: 50px; overflow: scroll } \
             #in { height: 200px; margin-top: 30.25px }</style>\
             <div id=a></div><div id=p><div id=s><div id=in></div></div></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let offset = |doc: &BaseDocument, name: &str| {
            let r = doc.offset_rect(by_id(doc, name)).unwrap();
            (r.x, r.y)
        };
        assert_eq!(offset(&doc, "a"), (8.25, 135.5));
        assert_eq!(offset(&doc, "in"), (0.0, 30.25));
        doc.scroll_to(by_id(&doc, "s"), 0.0, 40.0, ScrollBehavior::Instant);
        doc.resolve(0.0);
        assert_eq!(offset(&doc, "in"), (0.0, 30.25), "scrolled");
    }

    /// acrender: an inline element's box is its own content area (its first available font's
    /// ascent and descent around its baseline) grown by its vertical padding and border, on each
    /// line, as in Chrome: not the line box, and not what it contains (libacde#92)
    #[test]
    fn an_inline_box_is_its_content_area_not_its_line() {
        let html = "<style>body { margin: 0; font-size: 16px } p { margin: 0 0 4px } \
             .tall { display: inline-block; width: 10px; height: 150px }</style>\
             <p><span id=alone>alone</span></p>\
             <p><span id=beside>beside</span> <span class=tall></span></p>\
             <p style=\"line-height: 3\"><span id=spaced>spaced</span></p>\
             <p><span id=padded style=\"padding: 5px; border: 2px solid\">padded</span> <span class=tall></span></p>\
             <p><span id=holds>holds <span class=tall></span> a box</span></p>\
             <p><span id=bigger>small <span style=\"font-size: 40px\">BIG</span></span></p>\
             <p><span id=nested><b>only a child</b></span> <span class=tall></span></p>\
             <p><span id=image><img width=10 height=50></span></p>\
             <p>x<span id=empty style=\"padding: 3px; border: 1px solid\"></span> <span class=tall></span></p>\
             <p><span id=raised style=\"vertical-align: 20px\">raised</span> <span id=level>level</span> <span class=tall></span></p>\
             <p style=\"width: 60px\"><span id=wraps>wraps over lines</span> <span class=tall></span></p>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 900, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let rect = |name: &str| doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
        let alone = rect("alone").height;
        assert!(alone > 0.0 && alone < 30.0, "a line's own span: {alone}");
        for name in [
            "beside", "spaced", "holds", "bigger", "nested", "image", "raised",
        ] {
            assert_eq!(rect(name).height, alone, "{name}");
        }
        assert_eq!(rect("padded").height, alone + 14.0, "padding and border");
        assert_eq!(rect("empty").height, alone + 8.0, "an empty span");
        assert_eq!(rect("raised").y, rect("level").y - 20.0, "vertical-align");
        let lines = doc.node_client_rects(by_id(&doc, "wraps"));
        assert!(lines.len() > 1, "{lines:?}");
        assert!(lines.iter().all(|l| l.height == alone), "{lines:?}");
    }

    /// acrender: an inline element's piece of a line holding only a box raised or lowered in it
    /// (`<sup>`, `vertical-align: 10px`) sits about the element's own baseline, the line's when
    /// it is on its inline root's, not about the raised box's. Chrome 159 (Go Mono 16px/30px):
    /// the second line's rect of a span holding only `vertical-align: 10px` text is 40px below
    /// its first line's (y 55.5..74 in its row, after 15.5..34), with only `-8px` 30px text 30px
    /// below (45.5..64), as tall as the first; with only a `<sup>` or `<sub>` it is as tall and as
    /// far from its line's baseline as the first line's is from its own (the line's height is
    /// another matter). acdom took the raised box's baseline, or with a `<sup>` the line box
    #[test]
    fn an_inline_elements_piece_of_a_line_sits_about_its_own_baseline() {
        let rows = [
            "<sup class=k>cc</sup>",
            "<span class=k style='vertical-align: 10px'>cc</span>",
            "<sub class=k>cc</sub>",
            "<span class=k style='vertical-align: -8px; font-size: 30px'>cc</span>",
            "<span><sup class=k>cc</sup></span>",
        ];
        let html: String = rows
            .iter()
            .enumerate()
            .map(|(i, middle)| {
                format!("<div class=r id=r{i}><span id=s{i}>bbbb<br>{middle}<br>dddd</span></div>")
            })
            .collect();
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(
            &format!(
                "<style>body {{ margin: 0; font: 16px/30px monospace }} \
                 .r {{ height: 120px; padding: 10px 20px 0; box-sizing: border-box }}</style>{html}"
            ),
            config,
        );
        doc.resolve(0.0);
        for i in 0..rows.len() {
            let row = doc
                .get_client_bounding_rect(by_id(&doc, &format!("r{i}")))
                .unwrap();
            let lines: Vec<(f64, f64)> = doc
                .node_client_rects(by_id(&doc, &format!("s{i}")))
                .iter()
                .map(|r| (r.y - row.y, r.y + r.height - row.y))
                .collect();
            assert_eq!(lines.len(), 3, "{i}: {lines:?}");
            let height = |(top, bottom): (f64, f64)| bottom - top;
            assert_eq!(height(lines[1]), height(lines[0]), "{i}: {lines:?}");
            // the baselines of the row's lines, from the top of its content box
            let root = &doc.nodes[by_id(&doc, &format!("r{i}"))];
            let text = root
                .element_data()
                .unwrap()
                .inline_layout_data
                .as_ref()
                .unwrap();
            let baseline = |line: usize| {
                10.0 + (text.block_offset + text.layout.get(line).unwrap().metrics().baseline)
                    as f64
            };
            assert_eq!(
                lines[1].0 - baseline(1),
                lines[0].0 - baseline(0),
                "{i}: as far from the line's baseline as the first line's piece: {lines:?}"
            );
        }
        // how far below the first line's piece the second line's is
        let below = |i: usize| {
            let rects = doc.node_client_rects(by_id(&doc, &format!("s{i}")));
            rects[1].y - rects[0].y
        };
        assert_eq!(below(1), 40.0, "vertical-align: 10px");
        assert_eq!(below(3), 30.0, "vertical-align: -8px");
    }

    /// acrender: a box laid out again without a change of its own (its container narrower, the
    /// viewport smaller) works out its overflow again, as in the page loaded so: it no longer
    /// keeps the overflow of its old size, which a scroller holding it scrolled sideways over
    #[test]
    fn a_box_laid_out_again_without_damage_of_its_own_works_out_its_overflow_again() {
        let page = |width: &str| {
            format!(
                "<style>body {{ margin: 0; font: 16px/20px monospace }}</style>\
                 <div id=w style='width: {width}; overflow: auto'><div id=t style='height: 20px'>{}</div></div>",
                "word ".repeat(40)
            )
        };
        let load = |html: &str, width: u32| {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(width, 600, 1.0, ColorScheme::Light)),
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                ..DocumentConfig::default()
            };
            let mut doc = crate::test_html::load(html, config);
            doc.resolve(0.0);
            doc
        };
        let overflow = |doc: &BaseDocument| {
            ["w", "t"].map(|name| *doc.nodes[by_id(doc, name)].scrollable_overflow())
        };
        let mut doc = load(&page("380px"), 400);
        let w = by_id(&doc, "w");
        doc.set_style_property(w, "width", "100px");
        doc.resolve(0.0);
        assert_eq!(
            overflow(&doc),
            overflow(&load(&page("100px"), 400)),
            "narrower"
        );
        doc.set_style_property(w, "width", "auto");
        doc.set_viewport(Viewport::new(120, 600, 1.0, ColorScheme::Light));
        doc.resolve(0.0);
        assert_eq!(
            overflow(&doc),
            overflow(&load(&page("auto"), 120)),
            "smaller viewport"
        );
    }
}

/// acrender: a node being copied by `deep_clone_node`: the children of the original, how many of
/// them are copied, and their copies.
struct CloneStep {
    from: ThinVec<NodeId>,
    next: usize,
    copy: NodeId,
    copies: ThinVec<NodeId>,
}

/// acrender: a step of dropping a subtree without a call per level.
enum DropStep {
    Node(NodeId),
    Anonymous(thin_vec::ThinVec<NodeId>),
}

impl DropStep {
    /// Queues what comes after `node` itself, so that popping runs its ::before and ::after subtrees
    /// (when `pseudos`), its children's subtrees in order, and then frees its anonymous blocks.
    fn queue(node: &Node, pseudos: bool, steps: &mut Vec<DropStep>) {
        if !node.anonymous_blocks.is_empty() {
            steps.push(DropStep::Anonymous(node.anonymous_blocks.clone()));
        }
        steps.extend(
            node.children
                .iter()
                .rev()
                .map(|&child| DropStep::Node(child)),
        );
        if pseudos {
            steps.extend(node.after().map(DropStep::Node));
            steps.extend(node.before().map(DropStep::Node));
        }
    }
}
