//! acrender: acss, the document's style engine. Its element table is kept in step with the DOM:
//! each DOM change point calls one of the `acss_*` methods below. Every `resolve` runs
//! `acss_before_restyle` (housekeeping; with `ACSS_AUDIT` set in the environment it first compares
//! acss's table with the DOM, `acss::Engine::audit`, and logs the counts), then `acss_restyle`
//! (feed.rs hands over hints and inline styles; acss restyles; the sheets and the device are
//! handed over where they change, see sheets.rs and `flush_pending_device_changes`) and
//! `acss_take_damage` (styles.rs puts the new styles and their damage on the boxes). See acss
//! `docs/host-interface.md`.

use std::sync::atomic::{AtomicU64, Ordering};

use markup5ever::{QualName, local_name, ns};

use crate::node::{ElementData, ElementState, Node, NodeData};
use crate::{BaseDocument, NodeId};

mod answer;
pub(crate) use answer::AcssInputs;
mod direction;
mod feed;
pub use feed::InlineEdit;
mod quirks;
mod relayout;
mod standalone;
pub use standalone::StandaloneStyle;
mod styles;

const LOGGED_AUDITS: u32 = 20;

pub(crate) struct AcssSync {
    /// acss's engine; a `RefCell` so on-demand queries (`getComputedStyle` of a
    /// `display: none` element or a pseudo-element) work from `&BaseDocument`
    pub(crate) engine: std::cell::RefCell<acss::Engine>,
    audit: bool,
    logged: u32,
    audits: u64,
    compared: u64,
    mismatches: u64,
    errors: u64,
    pub(crate) url: String,
    /// acrender: what acss has been fed (hints, inline styles), to hand over only changes
    pub(crate) feed: feed::Feed,
    /// acrender: the acss `calc()` handles Taffy holds during a layout pass
    pub(crate) calcs: acss_taffy::CalcHandles,
    /// acrender: the size of the viewport in the device the engine was last given, for the
    /// geometry asked for while the engine works
    pub(crate) viewport: (f32, f32),
    /// acrender: container query rounds after layout
    relayout: relayout::Relayout,
    /// acrender: the initial style, for a box layout finds without a style
    initial: std::sync::OnceLock<std::sync::Arc<acss::ComputedStyle>>,
    /// acrender: the user-agent sheets the engine was made with, for the standalone documents'
    ua: Option<crate::UserAgentStyles>,
    /// acrender: the standalone documents, by the node standing in for each (see standalone.rs)
    standalone: std::cell::RefCell<crate::maps::HashMap<NodeId, standalone::Standalone>>,
}

impl Drop for AcssSync {
    fn drop(&mut self) {
        let c = self.relayout.counts;
        if c.container_rounds > 0 {
            log::info!(
                "acss container totals: url={} container_rounds={} container_cycles={} container_unsettled={} incomplete={}",
                self.url,
                c.container_rounds,
                c.container_cycles,
                c.container_unsettled,
                c.incomplete
            );
        }
        if self.audit && self.audits > 0 {
            log::info!(
                "acss audit totals: url={} audits={} compared={} mismatches={} errors={}",
                self.url,
                self.audits,
                self.compared,
                self.mismatches,
                self.errors
            );
        }
    }
}

impl AcssSync {
    /// acrender: a document whose user-agent sheets are `ua` (parsed and indexed once per process)
    pub(crate) fn with_user_agent_styles(ua: &crate::UserAgentStyles) -> Self {
        Self::with(
            acss::Engine::with_shared(ua.shared()),
            std::env::var_os("ACSS_AUDIT").is_some_and(|v| !v.is_empty() && v != "0"),
            Some(ua.clone()),
        )
    }

    fn with(engine: acss::Engine, audit: bool, ua: Option<crate::UserAgentStyles>) -> Self {
        Self {
            engine: std::cell::RefCell::new(engine),
            audit,
            logged: 0,
            audits: 0,
            compared: 0,
            mismatches: 0,
            errors: 0,
            url: String::new(),
            feed: feed::Feed::default(),
            calcs: acss_taffy::CalcHandles::new(),
            viewport: (0.0, 0.0),
            relayout: relayout::Relayout::default(),
            initial: std::sync::OnceLock::new(),
            ua,
            standalone: Default::default(),
        }
    }

    /// acrender: gives the engine another device; whether its rules changed with it
    pub(crate) fn set_device(&mut self, device: acss::Device) -> bool {
        self.viewport = (device.width, device.height);
        self.engine.get_mut().set_device(device)
    }
}

impl Default for AcssSync {
    fn default() -> Self {
        Self::with(acss::Engine::new(), false, None)
    }
}

static PROCESS_AUDITS: AtomicU64 = AtomicU64::new(0);
static PROCESS_COMPARED: AtomicU64 = AtomicU64::new(0);
static PROCESS_MISMATCHES: AtomicU64 = AtomicU64::new(0);
static PROCESS_ERRORS: AtomicU64 = AtomicU64::new(0);

/// acrender: the audit counters of every document in the process so far: (audits run, elements
/// compared, mismatches, rejected notifications).
pub fn acss_audit_totals() -> (u64, u64, u64, u64) {
    (
        PROCESS_AUDITS.load(Ordering::Relaxed),
        PROCESS_COMPARED.load(Ordering::Relaxed),
        PROCESS_MISMATCHES.load(Ordering::Relaxed),
        PROCESS_ERRORS.load(Ordering::Relaxed),
    )
}

pub(crate) fn id(node: NodeId) -> acss::NodeId {
    acss::NodeId::from_u64(node.as_u64())
}

fn state(s: ElementState) -> acss::State {
    use acss::State as A;
    const MAP: &[(ElementState, acss::State)] = &[
        (ElementState::HOVER, A::HOVER),
        (ElementState::ACTIVE, A::ACTIVE),
        (ElementState::FOCUS, A::FOCUS),
        (ElementState::FOCUSRING, A::FOCUS_VISIBLE),
        (ElementState::FOCUS_WITHIN, A::FOCUS_WITHIN),
        (ElementState::CHECKED, A::CHECKED),
        (ElementState::INDETERMINATE, A::INDETERMINATE),
        (ElementState::DISABLED, A::DISABLED),
        (ElementState::ENABLED, A::ENABLED),
        (ElementState::UNVISITED, A::LINK),
        (ElementState::URLTARGET, A::TARGET),
        (ElementState::MODAL, A::MODAL),
        (ElementState::POPOVER_OPEN, A::POPOVER_OPEN),
        (ElementState::OPEN, A::OPEN),
        (ElementState::PLACEHOLDER_SHOWN, A::PLACEHOLDER_SHOWN),
        (ElementState::REQUIRED, A::REQUIRED),
        (ElementState::OPTIONAL_, A::OPTIONAL),
        (ElementState::VALID, A::VALID),
        (ElementState::INVALID, A::INVALID),
        (ElementState::READWRITE, A::READ_WRITE),
        (ElementState::DEFAULT, A::DEFAULT),
        (ElementState::AUTOFILL, A::AUTOFILL),
        (ElementState::FULLSCREEN, A::FULLSCREEN),
        (ElementState::FULLSCREEN, A::MODAL),
        (ElementState::DEFINED, A::DEFINED),
        (ElementState::INRANGE, A::IN_RANGE),
        (ElementState::OUTOFRANGE, A::OUT_OF_RANGE),
        (ElementState::USER_VALID, A::USER_VALID),
        (ElementState::USER_INVALID, A::USER_INVALID),
        (ElementState::PLAYING, A::PLAYING),
        (ElementState::SEEKING, A::SEEKING),
        (ElementState::BUFFERING, A::BUFFERING),
        (ElementState::MUTED, A::MUTED),
        (ElementState::VIEW_TRANSITION, A::VIEW_TRANSITION),
    ];
    MAP.iter()
        .filter(|(b, _)| s.contains(*b))
        .fold(A::empty(), |acc, (_, a)| acc.union(*a))
}

/// acrender: the state acss sees for an element: its `ElementState` plus `:open` of `<details open>` and
/// `<dialog open>`, which come from the attribute, what a media element does, and `:read-only` of an HTML element that is not
/// `:read-write` (as in Chrome, other elements match neither)
fn element_state(data: &ElementData) -> acss::State {
    if data.name.ns != ns!(html) {
        let s = state(data.element_state.difference(ElementState::READWRITE));
        return s.union(cue_state(data).unwrap_or_default());
    }
    let mut s = state(data.element_state);
    if !data.element_state.contains(ElementState::READWRITE) {
        s = s.union(acss::State::READ_ONLY);
    }
    if matches!(&*data.name.local, "details" | "dialog") && data.attr(local_name!("open")).is_some()
    {
        s = s.union(acss::State::OPEN);
    }
    if matches!(&*data.name.local, "audio" | "video") {
        let said = data.element_state;
        if !said.contains(ElementState::PLAYING) {
            s = s.union(acss::State::PAUSED);
        }
        if !said.contains(ElementState::AUDIBLE) && data.attr(local_name!("muted")).is_some() {
            s = s.union(acss::State::MUTED);
        }
    }
    if data.name.local == local_name!("select") {
        let multiple = data.attr(local_name!("multiple")).is_some();
        let (_, list) =
            crate::layout::select::select_mode(multiple, data.attr(local_name!("size")));
        if list {
            s = s.union(acss::State::LIST_BOX);
        }
    }
    s
}

/// Whether what `data` marks in a caption (`part="::cue()"` and no namespace, in the tree of a video) was said or is still to be: the
/// embedder writes it as `when="past"` or `when="future"`
fn cue_state(data: &ElementData) -> Option<acss::State> {
    if !data.name.ns.is_empty() {
        return None;
    }
    let when = data.attr(markup5ever::LocalName::from("when"))?;
    let part = data.attr(local_name!("part"))?;
    match when {
        _ if !part.split_ascii_whitespace().any(|name| name == "::cue()") => None,
        "past" => Some(acss::State::PAST),
        "future" => Some(acss::State::FUTURE),
        _ => None,
    }
}

/// What part of an HTML table an element is, for the table attributes that map to its cells
#[derive(Clone, Copy, PartialEq, Eq)]
enum TablePart {
    Table,
    RowGroup,
    Row,
    Cell,
}

fn plain_attr<'a>(node: &'a Node, local: &str) -> Option<&'a str> {
    let data = node.element_data()?;
    data.attrs()
        .iter()
        .find(|a| a.name.ns == ns!() && &*a.name.local == local)
        .map(|a| a.value.as_str())
}

/// The classes of `node`, as an SVG animation leaves them
fn shown_class(node: &Node) -> Option<&str> {
    let mut animated = node.element_data()?.animated.iter().flatten();
    match animated.find(|(name, _)| *name == local_name!("class")) {
        Some((_, class)) => Some(class),
        None => plain_attr(node, "class"),
    }
}

impl BaseDocument {
    /// acrender: acss restyles the document: it is fed what changed (feed.rs), its clock is set to
    /// `now` (seconds on the document timeline, as `resolve` gets it), and whether animations
    /// still need frames is read back
    ///
    /// The engine is borrowed through its `RefCell` while [`Facts`] reads the document (it never
    /// touches the engine), so a panic inside acss leaves the engine and its sheets in place for
    /// `repair_after_panic`.
    pub(crate) fn acss_restyle(&mut self, now: f64) {
        if self.acss.url.is_empty() {
            self.acss.url = self.url().to_string();
        }
        // a feed interrupted by a panic is lost and resynced in full next time
        let mut feed = std::mem::take(&mut self.acss.feed);
        self.acss_feed(&mut feed);
        self.acss.feed = feed;
        {
            let mut engine = self.acss.engine.borrow_mut();
            engine.set_time(now * 1000.0);
            engine.restyle(&Facts(self));
        }
        self.acss_after_restyle();
    }

    /// acrender: scroll-driven animations read this frame's scroll positions and the last layout;
    /// whether any of their elements has to be restyled
    pub(crate) fn acss_timelines_changed(&mut self) -> bool {
        !self.timelines_held && self.sample_timelines()
    }

    /// acrender: the same before the layout: an animation without a place yet waits for that one
    pub(crate) fn acss_placed_timelines_changed(&mut self) {
        if !self.timelines_held {
            (self.acss.engine.borrow_mut()).placed_timelines_changed(&Facts(self));
        }
    }

    /// acrender: whether the layouts from now on are of a frame that has begun: the time of the
    /// scroll-driven animations then stays as it is, and new ones have none before the next frame
    /// (scroll-animations-1 "avoiding cycles with layout")
    pub fn hold_timelines(&mut self, held: bool) {
        self.timelines_held = held;
    }

    /// acrender: a frame begins: the scroll-driven animations go to where the scrollers are now;
    /// whether one of their elements has to be restyled for it
    pub fn sample_timelines(&mut self) -> bool {
        (self.acss.engine.borrow_mut()).timelines_changed(&Facts(self))
    }

    /// acrender: whether an animation goes by how far something is scrolled
    pub fn animates_by_scrolling(&self) -> bool {
        (self.acss.engine.borrow()).has_scroll_driven_animations()
    }

    /// acrender: after any restyle (also those of the container query rounds): whether animations
    /// still need frames
    pub(crate) fn acss_after_restyle(&mut self) {
        self.has_active_animations = self.acss.engine.get_mut().needs_tick();
    }

    /// acrender: a layout pass starts; the `calc()` handles of the last one are dropped
    pub(crate) fn acss_layout_begins(&mut self) {
        self.acss.calcs.clear();
    }

    /// acrender: animation and transition events come from acss (it runs the animations)
    pub(crate) fn acss_take_events(&mut self) -> Vec<crate::AnimationEvent> {
        use crate::animation_events::AnimationEventKind as K;
        let events = self.acss.engine.get_mut().take_events();
        events
            .into_iter()
            .map(|e| crate::AnimationEvent {
                kind: match e.kind {
                    acss::EventKind::AnimationStart => K::AnimationStart,
                    acss::EventKind::AnimationIteration => K::AnimationIteration,
                    acss::EventKind::AnimationEnd => K::AnimationEnd,
                    acss::EventKind::AnimationCancel => K::AnimationCancel,
                    acss::EventKind::TransitionRun => K::TransitionRun,
                    acss::EventKind::TransitionStart => K::TransitionStart,
                    acss::EventKind::TransitionEnd => K::TransitionEnd,
                    acss::EventKind::TransitionCancel => K::TransitionCancel,
                },
                node: NodeId::from_u64(e.node.as_u64()),
                animation: e.animation.0,
                pseudo: e
                    .pseudo
                    .map(|p| p.selector().to_owned())
                    .unwrap_or_default(),
                name: e.name.to_string(),
                elapsed: e.elapsed,
                at: e.at,
            })
            .collect()
    }
}

impl BaseDocument {
    fn acss_result(&mut self, result: Result<(), acss::Error>, what: &str, node: NodeId) {
        if let Err(e) = result {
            self.acss.errors += 1;
            PROCESS_ERRORS.fetch_add(1, Ordering::Relaxed);
            log::debug!("acss: {what} {node:?} rejected: {e:?}");
        }
    }

    fn acss_is_element(&self, node: NodeId) -> bool {
        self.nodes.get(node).is_some_and(|n| n.is_element())
    }

    /// The table part `node` is: HTML `table`, `thead` / `tbody` / `tfoot`, `tr`, or `td` / `th`
    fn acss_table_part(&self, node: NodeId) -> Option<TablePart> {
        let data = self.nodes.get(node)?.element_data()?;
        if data.name.ns != ns!(html) {
            return None;
        }
        match &*data.name.local {
            "table" => Some(TablePart::Table),
            "thead" | "tbody" | "tfoot" => Some(TablePart::RowGroup),
            "tr" => Some(TablePart::Row),
            "td" | "th" => Some(TablePart::Cell),
            _ => None,
        }
    }

    /// The table `cell` belongs to in HTML's table model, whose `cellpadding` maps to its padding:
    /// its parent `<tr>` is a child of the `<table>` or of a row group child of it
    pub(crate) fn acss_cell_table(&self, cell: NodeId) -> Option<&ElementData> {
        if self.acss_table_part(cell) != Some(TablePart::Cell) {
            return None;
        }
        let row = self
            .nodes
            .get(cell)?
            .dom_parent()
            .filter(|&p| self.acss_table_part(p) == Some(TablePart::Row))?;
        let mut up = self.nodes.get(row)?.dom_parent()?;
        if self.acss_table_part(up) == Some(TablePart::RowGroup) {
            up = self.nodes.get(up)?.dom_parent()?;
        }
        (self.acss_table_part(up) == Some(TablePart::Table))
            .then(|| self.nodes.get(up)?.element_data())
            .flatten()
    }

    /// Hand acss the hints of the cells under table part `node` again: their table (and with it the
    /// `cellpadding` they take) may have changed
    fn acss_table_cells_changed(&mut self, node: NodeId) {
        let mut cells = Vec::new();
        let mut parts = vec![node];
        while let Some(part) = parts.pop() {
            let Some(kind) = self.acss_table_part(part) else {
                continue;
            };
            if kind == TablePart::Cell {
                cells.push(part);
                continue;
            }
            let Some(n) = self.nodes.get(part) else {
                continue;
            };
            for &child in n.dom_children() {
                let wanted = matches!(
                    (kind, self.acss_table_part(child)),
                    (TablePart::Table, Some(TablePart::RowGroup | TablePart::Row))
                        | (TablePart::RowGroup, Some(TablePart::Row))
                        | (TablePart::Row, Some(TablePart::Cell))
                );
                if wanted {
                    parts.push(child);
                }
            }
        }
        for cell in cells {
            self.acss.feed.changed(cell);
        }
    }

    fn acss_text_count(&self, node: NodeId) -> u32 {
        let Some(n) = self.nodes.get(node) else {
            return 0;
        };
        n.dom_children()
            .iter()
            .filter(|c| {
                self.nodes
                    .get(**c)
                    .is_some_and(|c| matches!(&c.data, NodeData::Text(t) if !t.content.is_empty()))
            })
            .count() as u32
    }

    fn acss_next_element_sibling(&self, parent: NodeId, child: NodeId) -> Option<NodeId> {
        let siblings = self.nodes.get(parent)?.dom_children();
        let at = siblings.iter().rposition(|c| *c == child)?;
        siblings[at + 1..]
            .iter()
            .copied()
            .find(|c| self.acss_is_element(*c))
    }

    /// A node was created (`create_node`).
    pub(crate) fn acss_created(&mut self, node: NodeId) {
        self.acss_standalone_changed(None);
        let Some(n) = self.nodes.get(node) else {
            return;
        };
        let NodeData::Element(data) = &n.data else {
            return;
        };
        let (namespace, local) = (data.name.ns.to_string(), data.name.local.to_string());
        let (dom_id, class) = (
            plain_attr(n, "id").map(str::to_owned),
            shown_class(n).map(str::to_owned),
        );
        let attributes: Vec<(String, String)> = data
            .attrs()
            .iter()
            .map(|a| (a.name.ns.to_string(), a.name.local.to_string()))
            .chain(custom_states(data).map(|(ns, state)| (ns.to_owned(), state.to_owned())))
            .collect();
        let element_state = element_state(data);
        self.acss.feed.changed(node);
        let engine = self.acss.engine.get_mut();
        let mut result = engine.create(id(node), &namespace, &local);
        if result.is_ok() {
            result = engine
                .set_id(id(node), dom_id.as_deref())
                .and_then(|_| engine.set_classes(id(node), class.as_deref()))
                .and_then(|_| engine.replace_state(id(node), element_state));
            for (ns, local) in &attributes {
                if result.is_ok() {
                    result = engine.attribute_changed(id(node), ns, local, None, Some(""));
                }
            }
        }
        if result.is_ok() && n.flags.in_xml_document() {
            result = engine.set_xml_document(id(node), true);
        }
        self.acss_result(result, "create", node);
    }

    /// The document `node` belongs to became (or stopped being) an XML document.
    pub(crate) fn acss_xml_document_changed(&mut self, node: NodeId) {
        self.acss_standalone_changed(None);
        let Some(n) = self.nodes.get(node).filter(|n| n.is_element()) else {
            return;
        };
        let xml = n.flags.in_xml_document();
        let result = self.acss.engine.get_mut().set_xml_document(id(node), xml);
        self.acss_result(result, "xml document", node);
    }

    /// A node left the slab (`remove_node_from_tree`).
    pub(crate) fn acss_destroyed(&mut self, node: NodeId, removed: &Node) {
        self.acss_standalone_changed(Some(node));
        #[cfg(feature = "svg")]
        {
            self.svg_refs.forget(node);
            self.svg_files.forget(node);
            self.svg_ledger.get_mut().forget(node);
        }
        if removed.is_element() {
            self.acss.feed.changed(node);
            let result = self.acss.engine.get_mut().destroy(id(node));
            self.acss_result(result, "destroy", node);
        }
    }

    /// `child` was appended or inserted: its `parent` is set and it is in the parent's `children`.
    pub(crate) fn acss_attached(&mut self, child: NodeId) {
        self.base_select_changed(child);
        self.acss_standalone_changed(None);
        let Some(parent) = self.nodes.get(child).and_then(|n| n.dom_parent()) else {
            return;
        };
        #[cfg(feature = "svg")]
        self.svg_changed(parent);
        let parent_is_element = self.acss_is_element(parent);
        if self.acss_is_element(child) {
            let host = self.nodes[parent].shadow_host();
            let result = if let Some(host) = host {
                let before = self.acss_next_element_sibling(parent, child);
                self.acss
                    .engine
                    .borrow_mut()
                    .insert_shadow(id(child), id(host), before.map(id))
            } else if parent_is_element {
                let before = self.acss_next_element_sibling(parent, child);
                self.acss
                    .engine
                    .borrow_mut()
                    .insert(id(child), id(parent), before.map(id))
            } else if parent == self.root_node_id {
                self.acss_document_element_changed()
            } else {
                Ok(())
            };
            self.acss_result(result, "insert", child);
            if parent_is_element {
                self.acss_direction_changed_from(parent);
            }
            if self
                .acss_table_part(child)
                .is_some_and(|k| k != TablePart::Table)
            {
                self.acss_table_cells_changed(child);
            }
        } else if parent_is_element {
            self.acss_text_changed_in(parent);
        }
    }

    /// acrender: `host` has a shadow root now
    pub(crate) fn acss_shadow_attached(&mut self, host: NodeId) {
        self.acss_standalone_changed(None);
        let result = self.acss.engine.get_mut().attach_shadow(id(host));
        self.acss_result(result, "attach_shadow", host);
    }

    /// acrender: an overlay was put over `host`, or taken away
    pub(crate) fn acss_overlay_changed(&mut self, host: NodeId, attached: bool) {
        self.acss_standalone_changed(None);
        let engine = self.acss.engine.get_mut();
        let result = match attached {
            true => engine.attach_overlay(id(host)),
            false => engine.detach_overlay(id(host)),
        };
        self.acss_result(result, "attach_overlay", host);
    }

    /// acrender: what `slot` was given changed
    pub(crate) fn acss_slot_filled(&mut self, slot: NodeId) {
        self.acss_standalone_changed(None);
        let given = Facts(self).slot_elements(slot);
        let result = self
            .acss
            .engine
            .get_mut()
            .set_assigned(id(slot), given.as_deref());
        self.acss_result(result, "set_assigned", slot);
        self.acss_direction_changed_of(slot);
    }

    /// `child` was taken out of `old_parent`'s `children` (and its `parent` cleared). `lifted`: it
    /// is put elsewhere at once and keeps its animations.
    pub(crate) fn acss_detached(&mut self, child: NodeId, old_parent: NodeId, lifted: bool) {
        self.acss_standalone_changed(None);
        self.base_select_changed(old_parent);
        #[cfg(feature = "svg")]
        self.svg_changed(old_parent);
        let parent_is_element = self.acss_is_element(old_parent);
        if self.acss_is_element(child) {
            let result = if parent_is_element && lifted {
                self.acss.engine.get_mut().lift(id(child))
            } else if parent_is_element {
                self.acss.engine.get_mut().remove(id(child))
            } else if old_parent == self.root_node_id {
                self.acss_document_element_changed()
            } else {
                Ok(())
            };
            self.acss_result(result, "remove", child);
            if parent_is_element {
                self.acss_direction_changed_from(old_parent);
            }
            if self
                .acss_table_part(child)
                .is_some_and(|k| k != TablePart::Table)
            {
                self.acss_table_cells_changed(child);
            }
        } else if parent_is_element {
            self.acss_text_changed_in(old_parent);
        }
    }

    /// The document's element children changed: its document element is the first of them (a
    /// `replaceWith` of the root element inserts the new one before taking the old one out)
    fn acss_document_element_changed(&mut self) -> Result<(), acss::Error> {
        let element = self.root_node().first_element_child().map(|n| id(n.id));
        self.acss.engine.get_mut().set_document_element(element)
    }

    /// The text children of `parent` changed (added, removed, or one of them was edited).
    pub(crate) fn acss_text_changed_in(&mut self, parent: NodeId) {
        self.acss_standalone_changed(None);
        self.base_select_changed(parent);
        #[cfg(feature = "svg")]
        self.svg_changed(parent);
        if !self.acss_is_element(parent) {
            return;
        }
        let count = self.acss_text_count(parent);
        let result = self
            .acss
            .engine
            .get_mut()
            .set_text_children(id(parent), count);
        self.acss_result(result, "text", parent);
        self.acss_direction_changed_from(parent);
    }

    /// The text node `node` was edited.
    pub(crate) fn acss_text_edited(&mut self, node: NodeId) {
        if let Some(parent) = self.nodes.get(node).and_then(|n| n.dom_parent()) {
            self.acss_text_changed_in(parent);
        }
    }

    /// The custom element `node` took on or gave up the state `name`.
    pub(crate) fn acss_custom_state_changed(&mut self, node: NodeId, name: &str, on: bool) {
        self.acss_standalone_changed(None);
        self.acss.feed.changed(node);
        let engine = self.acss.engine.get_mut();
        let result =
            engine.attribute_changed(id(node), acss::CUSTOM_STATES, name, None, on.then_some(""));
        self.acss_result(result, "custom state", node);
    }

    /// The attribute `name` of `node` was set or removed; it may have changed the element's state too.
    pub(crate) fn acss_attribute_changed(&mut self, node: NodeId, name: &QualName) {
        self.acss_standalone_changed(None);
        self.base_select_changed(node);
        let Some(n) = self.nodes.get(node).filter(|n| n.is_element()) else {
            return;
        };
        let Some(data) = n.element_data() else { return };
        // what an inline style changes in what is not SVG is seen in its style
        #[cfg(feature = "svg")]
        if data.name.ns == ns!(svg) || name.local != local_name!("style") {
            self.svg_refs.touch(node);
        }
        #[cfg(feature = "svg")]
        self.svg_animated_attribute_changed(node, &name.local);
        let Some(data) = self.nodes.get(node).and_then(|n| n.element_data()) else {
            return;
        };
        let value = data
            .attrs()
            .iter()
            .find(|a| a.name == *name)
            .map(|a| a.value.clone());
        let (namespace, local) = (name.ns.to_string(), name.local.to_string());
        let plain = name.ns == ns!();
        self.acss.feed.changed(node);
        let engine = self.acss.engine.get_mut();
        let mut result =
            engine.attribute_changed(id(node), &namespace, &local, None, value.as_deref());
        if result.is_ok() && plain && name.local == local_name!("id") {
            result = engine.set_id(id(node), value.as_deref());
        }
        if result.is_ok() && plain && name.local == local_name!("class") {
            let class = self.nodes.get(node).and_then(shown_class);
            result = engine.set_classes(id(node), class);
        }
        self.acss_result(result, "attribute", node);
        self.acss_state_changed(node);
        if plain && (name.local == local_name!("type") || name.local == local_name!("value")) {
            self.acss_direction_changed_of(node);
        }
        if plain
            && &*name.local == "cellpadding"
            && self.acss_table_part(node) == Some(TablePart::Table)
        {
            self.acss_table_cells_changed(node);
        }
    }

    /// SVG animations have other effects on the properties of `node`
    #[cfg(feature = "svg")]
    pub(crate) fn acss_svg_effects_changed(&mut self, node: NodeId, effects: Vec<acss::SvgEffect>) {
        self.acss_standalone_changed(None);
        self.acss
            .engine
            .get_mut()
            .set_svg_effects(id(node), effects);
    }

    /// SVG animations give the attributes of `node` other values, its classes too when `class`
    #[cfg(feature = "svg")]
    pub(crate) fn acss_animated_attributes_changed(&mut self, node: NodeId, class: bool) {
        self.acss_standalone_changed(None);
        self.acss.feed.changed(node);
        if class {
            let classes = self.nodes.get(node).and_then(shown_class);
            let result = self.acss.engine.get_mut().set_classes(id(node), classes);
            self.acss_result(result, "class", node);
        }
    }

    /// The presentational hints of `node` come from another element, or from one that changed.
    pub(crate) fn acss_hints_changed(&mut self, node: NodeId) {
        self.acss_standalone_changed(None);
        self.acss.feed.changed(node);
    }

    /// The element state of `node` may have changed.
    pub(crate) fn acss_state_changed(&mut self, node: NodeId) {
        self.acss_standalone_changed(None);
        self.base_select_changed(node);
        let Some(s) = self
            .nodes
            .get(node)
            .filter(|n| n.is_element())
            .and_then(|n| n.element_data())
            .map(element_state)
        else {
            return;
        };
        let result = self.acss.engine.get_mut().replace_state(id(node), s);
        #[cfg(feature = "svg")]
        self.svg_refs.touch(node);
        self.acss_result(result, "state", node);
    }

    /// The DOM may have lost track of acss's table (after a panic in a mutation): rebuild it.
    pub(crate) fn acss_rebuild(&mut self) {
        self.acss.feed.resync();
        self.acss.engine.borrow_mut().rebuild(&Facts(self));
    }

    /// The start of a `resolve`: audit (with `ACSS_AUDIT`), then acss's own housekeeping.
    pub(crate) fn acss_before_restyle(&mut self) {
        if self.acss.audit {
            if self.acss.url.is_empty() {
                self.acss.url = self.url().to_string();
            }
            let audit = self.acss.engine.borrow_mut().audit(&Facts(self));
            let sync = &mut self.acss;
            sync.audits += 1;
            sync.compared += audit.elements as u64;
            sync.mismatches += audit.mismatches as u64;
            PROCESS_AUDITS.fetch_add(1, Ordering::Relaxed);
            PROCESS_COMPARED.fetch_add(audit.elements as u64, Ordering::Relaxed);
            PROCESS_MISMATCHES.fetch_add(audit.mismatches as u64, Ordering::Relaxed);
            if audit.mismatches > 0 && sync.logged < LOGGED_AUDITS {
                sync.logged += 1;
                let sync = &self.acss;
                let mut fields: Vec<String> = audit
                    .by_field
                    .iter()
                    .map(|(f, n)| format!("{}={n}", f.name()))
                    .collect();
                fields.sort();
                let examples: Vec<String> = audit
                    .examples
                    .iter()
                    .take(8)
                    .map(|m| {
                        let name = m
                            .node
                            .and_then(|n| self.nodes.get(NodeId::from_u64(n.as_u64())))
                            .and_then(|n| n.element_data())
                            .map(|d| d.name.local.to_string())
                            .unwrap_or_default();
                        format!("{}:{}", m.field.name(), name)
                    })
                    .collect();
                log::warn!(
                    "acss audit: url={} {} mismatches in {} elements ({}); e.g. {}",
                    sync.url,
                    audit.mismatches,
                    audit.elements,
                    fields.join(" "),
                    examples.join(" ")
                );
            }
        }
        self.acss.engine.borrow_mut().maintain(&Facts(self));
    }
}

pub(crate) struct Facts<'a>(pub(crate) &'a BaseDocument);

impl acss::Host for Facts<'_> {
    fn font_metrics(&self, face: &acss::FontFace, size: f32) -> Option<acss::FontMetrics> {
        crate::font_metrics::acss_font_metrics(
            &self.0.font_ctx,
            Some(&self.0.nodes.web_fonts),
            face,
            (size, self.0.viewport.scale()),
        )
    }

    /// acrender: the content box (less scrollbars) of the element's box in the last layout pass,
    /// before rounding; nothing for an element never laid out
    fn container_size(&self, node: acss::NodeId) -> Option<(f32, f32)> {
        let element = self
            .0
            .nodes
            .get(NodeId::from_u64(node.as_u64()))?
            .element_data()?;
        let layout = &element.layout_data.as_deref()?.unrounded_layout;
        Some((
            (layout.content_box_width() - layout.scrollbar_size.width).max(0.0),
            (layout.content_box_height() - layout.scrollbar_size.height).max(0.0),
        ))
    }

    /// acrender: as it was when it was last taken (`scrolling/state.rs`)
    fn scroll_state(&self, node: acss::NodeId) -> acss::ScrollState {
        self.0.scroll_states.of(NodeId::from_u64(node.as_u64()))
    }

    /// acrender: how far a scroll container is from its left and top ends, how far it scrolls, and
    /// its scrollport
    /// (the padding box less scrollbars; for the root element, the viewport, which it scrolls) in
    /// the last layout pass; nothing for an element never laid out
    fn scroll_geometry(&self, scroller: acss::NodeId) -> Option<acss::ScrollGeometry> {
        let doc = self.0;
        let node_id = NodeId::from_u64(scroller.as_u64());
        let node = doc.nodes.get(node_id)?;
        node.element_data()?.layout_data.as_deref()?;
        let (offset, range) = doc.scroll_state(crate::scrolling::ScrollTarget::Node(node_id), true);
        let port = match doc
            .try_root_element()
            .is_some_and(|root| root.id == node_id)
        {
            true => {
                let scale = doc.viewport.scale();
                [
                    doc.viewport.window_size.0 as f32 / scale,
                    doc.viewport.window_size.1 as f32 / scale,
                ]
            }
            false => [node.client_width(), node.client_height()],
        };
        Some(acss::ScrollGeometry {
            offset: [
                (offset.x - range.min.x) as f32,
                (offset.y - range.min.y) as f32,
            ],
            max: [
                (range.max.x - range.min.x) as f32,
                (range.max.y - range.min.y) as f32,
            ],
            port,
        })
    }

    /// acrender: the subject's border box in the scroller's scrollable area as it is with the
    /// scroller at its origin, and without what `sticky_in_scroller` tells of: relative to the
    /// left and top end of what the scroller scrolls (before its padding box where that is to the
    /// left, or above). The root element's box is placed in the initial containing block
    /// (the viewport scrolls it). In 64ths of a pixel, as Chrome lays out: a box that fits its
    /// scroller is at the very ends of the range it is contained for
    fn box_in_scroller(&self, subject: acss::NodeId, scroller: acss::NodeId) -> Option<[f32; 4]> {
        let doc = self.0;
        let subject = NodeId::from_u64(subject.as_u64());
        let (subject, rect) = doc.drawn_rect(subject)?;
        let node = doc.nodes.get(subject)?;
        if node.element_data()?.layout_data.is_none() && !node.is_non_atomic_inline() {
            return None;
        }
        let around = self.scroller_around(subject, scroller)?;
        let scroller = NodeId::from_u64(scroller.as_u64());
        let node = crate::scrolling::ScrollTarget::Node(scroller);
        let (_, range) = doc.scroll_state(node, true);
        let target = around.map_or(crate::scrolling::ScrollTarget::Viewport, |_| node);
        let origin = doc.content_origin(target)?;
        let moved = |axis| -> f64 {
            let sticks = doc.sticky_boxes_around(subject, around, axis);
            sticks.iter().map(|stick| f64::from(stick.moved)).sum()
        };
        let found = [
            rect.x0 - origin.x - range.min.x - moved(taffy::AbsoluteAxis::Horizontal),
            rect.y0 - origin.y - range.min.y - moved(taffy::AbsoluteAxis::Vertical),
            rect.width(),
            rect.height(),
        ];
        Some(found.map(|at| ((at * 64.0).round() / 64.0) as f32))
    }

    /// acrender: with the scroll offsets as they are to each box, which the ones around it move
    /// along with
    fn sticky_in_scroller(
        &self,
        subject: acss::NodeId,
        scroller: acss::NodeId,
        vertical: bool,
    ) -> Vec<acss::StickyRoom> {
        let doc = self.0;
        let subject = NodeId::from_u64(subject.as_u64());
        let subject = doc.drawn_rect(subject).map_or(subject, |(node, _)| node);
        let Some(around) = self.scroller_around(subject, scroller) else {
            return Vec::new();
        };
        let scroller = NodeId::from_u64(scroller.as_u64());
        let target = crate::scrolling::ScrollTarget::Node(scroller);
        let (offset, range) = doc.scroll_state(target, true);
        let (axis, mut at) = match vertical {
            true => (taffy::AbsoluteAxis::Vertical, offset.y - range.min.y),
            false => (taffy::AbsoluteAxis::Horizontal, offset.x - range.min.x),
        };
        let sticks = doc.sticky_boxes_around(subject, around, axis);
        let room = |stick: crate::layout::sticky::Stick| {
            let (back, on) = (stick.pull.back, stick.pull.on);
            let found = acss::StickyRoom {
                until: back.map_or(f64::NEG_INFINITY, |[by, _]| at - f64::from(by)),
                back: back.map_or(0.0, |[_, most]| f64::from(-most.min(0.0))),
                from: on.map_or(f64::INFINITY, |[by, _]| at - f64::from(by)),
                on: on.map_or(0.0, |[_, most]| f64::from(most.max(0.0))),
            };
            at -= f64::from(stick.moved);
            found
        };
        sticks.into_iter().map(room).collect()
    }

    fn document_element(&self) -> Option<acss::NodeId> {
        let doc = self.0;
        doc.nodes
            .get(doc.root_node_id)?
            .children
            .iter()
            .copied()
            .find(|c| doc.acss_is_element(*c))
            .map(id)
    }

    fn elements(&self) -> Vec<acss::NodeId> {
        self.0
            .nodes
            .iter()
            .filter(|(_, n)| n.is_element())
            .map(|(k, _)| id(k))
            .collect()
    }

    fn in_xml_document(&self, node: acss::NodeId) -> bool {
        self.0
            .nodes
            .get(NodeId::from_u64(node.as_u64()))
            .is_some_and(|n| n.flags.in_xml_document())
    }

    fn shadow_children(&self, host: acss::NodeId) -> Option<Vec<acss::NodeId>> {
        let host = self.0.nodes.get(NodeId::from_u64(host.as_u64()))?;
        let root = self.0.nodes.get(host.shadow_root()?)?;
        Some(self.element_ids(root.dom_children()))
    }

    fn assigned(&self, slot: acss::NodeId) -> Option<Vec<acss::NodeId>> {
        self.slot_elements(NodeId::from_u64(slot.as_u64()))
    }

    fn default_language(&self) -> Option<&str> {
        self.0.nodes.page_language.as_deref()
    }

    fn auto_direction(&self, node: acss::NodeId) -> Option<acss::properties::keywords::Direction> {
        self.0.acss_auto_direction(NodeId::from_u64(node.as_u64()))
    }

    fn element(&self, node: acss::NodeId) -> Option<acss::ElementFacts<'_>> {
        let doc = self.0;
        let key = NodeId::from_u64(node.as_u64());
        let n = doc.nodes.get(key)?;
        let NodeData::Element(data) = &n.data else {
            return None;
        };
        Some(acss::ElementFacts {
            namespace: &data.name.ns,
            local: &data.name.local,
            id: plain_attr(n, "id"),
            class: shown_class(n),
            attributes: data
                .attrs()
                .iter()
                .map(|a| (&*a.name.ns, &*a.name.local))
                .chain(custom_states(data))
                .collect(),
            state: element_state(data),
            text_children: doc.acss_text_count(key),
        })
    }

    fn attr(&self, node: acss::NodeId, namespace: Option<&str>, local: &str) -> Option<&str> {
        let data = self
            .0
            .nodes
            .get(NodeId::from_u64(node.as_u64()))?
            .element_data()?;
        if namespace == Some(acss::CUSTOM_STATES) {
            return custom_states(data)
                .any(|(_, state)| state == local)
                .then_some("");
        }
        data.attrs()
            .iter()
            .find(|a| &*a.name.local == local && namespace.is_none_or(|ns| &*a.name.ns == ns))
            .map(|a| a.value.as_str())
    }

    fn children(&self, node: acss::NodeId) -> Vec<acss::NodeId> {
        self.0
            .nodes
            .get(NodeId::from_u64(node.as_u64()))
            .filter(|n| n.shadow_host().is_none())
            .map(|n| self.element_ids(n.dom_children()))
            .unwrap_or_default()
    }
}

/// The states a custom element gave itself, as acss has them: attributes in a namespace of their own
fn custom_states(data: &ElementData) -> impl Iterator<Item = (&str, &str)> {
    data.custom_states
        .iter()
        .map(|state| (acss::CUSTOM_STATES, &**state))
}

impl Facts<'_> {
    /// acrender: `scroller` if it scrolls `subject` in its box, `Some(None)` if it is the root
    /// element, for which the viewport scrolls; `None` if it does not scroll it
    fn scroller_around(&self, subject: NodeId, scroller: acss::NodeId) -> Option<Option<NodeId>> {
        let doc = self.0;
        let scroller = NodeId::from_u64(scroller.as_u64());
        let root = doc.try_root_element().map(|root| root.id);
        if root == Some(scroller) {
            return Some(None);
        }
        let around = |id: &NodeId| doc.nodes.get(*id).and_then(|node| node.containing_block());
        std::iter::successors(around(&subject), around)
            .any(|id| id == scroller)
            .then_some(Some(scroller))
    }

    fn element_ids(&self, nodes: &[NodeId]) -> Vec<acss::NodeId> {
        nodes
            .iter()
            .copied()
            .filter(|node| self.0.acss_is_element(*node))
            .map(id)
            .collect()
    }

    /// acrender: the elements `slot` was given; `None` while it shows its fallback content
    fn slot_elements(&self, slot: NodeId) -> Option<Vec<acss::NodeId>> {
        let given = self.0.nodes.get(slot)?.assigned_nodes()?;
        Some(self.element_ids(given))
    }
}

#[cfg(test)]
impl BaseDocument {
    pub(crate) fn acss_audit_now(&self) -> acss::Audit {
        self.acss.engine.borrow().audit(&Facts(self))
    }
}

#[cfg(test)]
mod tests {
    use crate::node::{Attribute, ElementData};
    use crate::qual_name;
    use crate::{BaseDocument, DocumentConfig, NodeData, NodeId};
    use markup5ever::{QualName, local_name, ns};

    fn clean(doc: &BaseDocument) {
        let audit = doc.acss_audit_now();
        assert_eq!(audit.mismatches, 0, "{audit:?}");
        assert_eq!(
            audit.elements,
            doc.nodes.iter().filter(|(_, n)| n.is_element()).count()
        );
    }

    fn page() -> (BaseDocument, NodeId, NodeId) {
        let mut doc = BaseDocument::new(DocumentConfig::default());
        let root = doc.root_node().id;
        let (html, body) = {
            let mut m = doc.mutate();
            let html = m.create_element(qual_name!("html", html), vec![]);
            let body = m.create_element(qual_name!("body", html), vec![]);
            m.append_children(html, &[body]);
            m.append_children(root, &[html]);
            (html, body)
        };
        (doc, html, body)
    }

    fn attr(name: &str, value: &str) -> Attribute {
        Attribute {
            name: QualName::new(None, ns!(), name.into()),
            value: value.into(),
        }
    }

    fn font_px(doc: &BaseDocument, node: NodeId) -> f32 {
        doc.get_node(node)
            .and_then(|n| n.style())
            .map(|s| s.font_size())
            .unwrap_or_default()
    }

    fn lang_page(
        doc: &mut BaseDocument,
        html: NodeId,
        body: NodeId,
        langs: &[&str],
    ) -> Vec<NodeId> {
        let mut m = doc.mutate();
        let head = m.create_element(qual_name!("head", html), vec![]);
        let style = m.create_element(qual_name!("style", html), vec![]);
        let css = m.create_text_node(
            ".t { font-size: 10px } :lang(en) .t { font-size: 20px } .t:lang(de-DE) { font-size: 30px } \
             .t:lang(\"*-Latn\") { margin-left: 4px } .t:lang(fr) { font-size: 25px }",
        );
        m.append_children(style, &[css]);
        m.append_children(head, &[style]);
        m.append_children(html, &[head]);
        let mut targets = Vec::new();
        for lang in langs {
            let outer = m.create_element(qual_name!("div", html), vec![attr("lang", lang)]);
            let target = m.create_element(qual_name!("p", html), vec![attr("class", "t")]);
            m.append_children(outer, &[target]);
            m.append_children(body, &[outer]);
            targets.push(target);
        }
        targets
    }

    #[test]
    fn custom_states_match_and_are_no_attributes() {
        let (mut doc, _, body) = page();
        let mut m = doc.mutate();
        let style = m.create_element(qual_name!("style", html), vec![]);
        let css = m.create_text_node(
            "x-a:state(on) { font-size: 10px } [*|on] { font-size: 20px } x-a:has(+ p):state(off) + p { font-size: 30px }",
        );
        let host = m.create_element(QualName::new(None, ns!(html), "x-a".into()), vec![]);
        let after = m.create_element(qual_name!("p", html), vec![]);
        m.append_children(style, &[css]);
        m.append_children(body, &[style, host, after]);
        drop(m);
        doc.resolve(0.0);
        assert_eq!(font_px(&doc, host), 16.0);
        doc.mutate().set_custom_state(host, "on", true);
        doc.resolve(0.0);
        assert_eq!(font_px(&doc, host), 10.0);
        assert_eq!(font_px(&doc, after), 16.0);
        let mut m = doc.mutate();
        m.set_custom_state(host, "on", false);
        m.set_custom_state(host, "off", true);
        drop(m);
        doc.resolve(0.0);
        assert_eq!(font_px(&doc, host), 16.0);
        assert_eq!(font_px(&doc, after), 30.0);
        assert!(doc.nodes[host].element_data().unwrap().attrs().is_empty());
        assert!(doc.matches_selector(host, ":state(off)").unwrap());
    }

    /// acrender: an element is `:defined` unless it has a custom element's name; an HTML element
    /// is `:read-only` until it is said to be `:read-write`, an SVG one neither (as in Chrome)
    #[test]
    fn elements_start_defined_and_read_only() {
        let mut doc = crate::test_html::load(
            "<body><p id=p></p><my-el></my-el><font-face></font-face><svg><rect></rect></svg>",
            crate::DocumentConfig::default(),
        );
        let count = |doc: &crate::BaseDocument, selector: &str| {
            doc.query_selector_all(selector).unwrap().len()
        };
        assert_eq!(count(&doc, "body :defined"), 4);
        assert_eq!(count(&doc, "my-el:defined"), 0);
        assert_eq!(count(&doc, "body :read-only"), 3);
        let p = doc.query_selector("p").unwrap().unwrap();
        doc.change_state(p, |node| {
            let element = node.element_data_mut().unwrap();
            element.element_state.insert(crate::ElementState::READWRITE);
        });
        assert_eq!(count(&doc, "p:read-only"), 0);
        assert_eq!(count(&doc, "p:read-write"), 1);
        let svg = doc.query_selector("svg").unwrap().unwrap();
        doc.change_state(svg, |node| {
            let element = node.element_data_mut().unwrap();
            element.element_state.insert(crate::ElementState::READWRITE);
        });
        assert_eq!(count(&doc, "svg:read-write"), 0, "in an editing host");
    }

    #[test]
    fn dir_auto_follows_its_text_and_its_changes() {
        let (mut doc, _html, body) = page();
        let (p, text, bdi) = {
            let mut m = doc.mutate();
            let head = m.create_element(qual_name!("head", html), vec![]);
            let style = m.create_element(qual_name!("style", html), vec![]);
            let css = m.create_text_node("p, b { font-size: 10px } :dir(rtl) { font-size: 20px }");
            m.append_children(style, &[css]);
            m.append_children(head, &[style]);
            m.insert_nodes_before(body, &[head]);
            let p = m.create_element(qual_name!("p", html), vec![attr("dir", "auto")]);
            let text = m.create_text_node("123 abc");
            m.append_children(p, &[text]);
            let bdi = m.create_element(qual_name!("bdi", html), vec![]);
            let hebrew = m.create_text_node("\u{5e9}\u{5dc}\u{5d5}\u{5dd}");
            m.append_children(bdi, &[hebrew]);
            m.append_children(body, &[p, bdi]);
            (p, text, bdi)
        };
        doc.resolve(0.0);
        assert_eq!((font_px(&doc, p), font_px(&doc, bdi)), (10.0, 20.0));
        doc.mutate().set_node_text(text, "\u{627}\u{628}");
        doc.resolve(0.0);
        assert_eq!(
            font_px(&doc, p),
            20.0,
            "the paragraph turns rtl with its text"
        );
        clean(&doc);
    }

    /// (Chrome 159)
    #[test]
    fn dir_auto_of_a_field_follows_its_value() {
        let html = "<input id=i dir=auto value='\u{5d0}'><input id=c type=checkbox dir=auto \
                    value='\u{5d0}'><textarea id=t dir=auto>\u{5d0}</textarea><div id=d dir=auto>\
                    <p dir=foo>\u{5d0}</p></div>";
        let mut doc = crate::test_html::load(html, DocumentConfig::default());
        let rtl = |doc: &BaseDocument| {
            let found = doc.query_selector_all("[id]:dir(rtl)").unwrap();
            let id = |node: &NodeId| doc.nodes[*node].attr(local_name!("id")).unwrap().to_owned();
            found.iter().map(id).collect::<Vec<_>>().join(" ")
        };
        doc.resolve(0.0);
        assert_eq!(
            rtl(&doc),
            "i t d",
            "a checkbox has no text, `foo` is no direction"
        );
        let [input, area] = ["i", "t"].map(|id| doc.get_element_by_id(id).unwrap());
        doc.set_field_direction(input, "12 a \u{5d0}");
        doc.set_field_direction(area, "");
        doc.resolve(0.0);
        assert_eq!(rtl(&doc), "d");
        doc.set_field_direction(input, "\u{5d0}");
        assert_eq!(rtl(&doc), "i d");
        doc.mutate()
            .set_attribute(input, qual_name!("type"), "radio");
        assert_eq!(rtl(&doc), "d");
    }

    #[test]
    fn lang_matches_the_element_language() {
        let (mut doc, html, body) = page();
        let targets = lang_page(&mut doc, html, body, &["en-US", "de-Latn-DE", "", "EN"]);
        doc.resolve(0.0);
        let sizes: Vec<f32> = targets.iter().map(|t| font_px(&doc, *t)).collect();
        assert_eq!(sizes, vec![20.0, 30.0, 10.0, 20.0]);
    }

    #[test]
    fn lang_ignores_the_embedders_default_language() {
        let mut doc = BaseDocument::new(DocumentConfig {
            default_lang: Some("fr-CA".into()),
            ..DocumentConfig::default()
        });
        let root = doc.root_node().id;
        let (html, body) = {
            let mut m = doc.mutate();
            let html = m.create_element(qual_name!("html", html), vec![]);
            let body = m.create_element(qual_name!("body", html), vec![]);
            m.append_children(html, &[body]);
            m.append_children(root, &[html]);
            (html, body)
        };
        let targets = lang_page(&mut doc, html, body, &["de"]);
        let unmarked = {
            let mut m = doc.mutate();
            let p = m.create_element(qual_name!("p", html), vec![attr("class", "t")]);
            m.append_children(body, &[p]);
            p
        };
        doc.resolve(0.0);
        assert_eq!(font_px(&doc, targets[0]), 10.0);
        assert_eq!(font_px(&doc, unmarked), 10.0);
    }

    #[test]
    fn the_feed_hands_over_only_what_changed() {
        let (mut doc, html, body) = page();
        let (cell, div) = {
            let mut m = doc.mutate();
            let div = m.create_element(qual_name!("div", html), vec![attr("align", "center")]);
            let cell = m.create_element(qual_name!("div", html), vec![]);
            m.append_children(body, &[div, cell]);
            (cell, div)
        };
        let value = |doc: &BaseDocument, node: NodeId, name: &str| {
            doc.acss
                .engine
                .borrow()
                .style(super::id(node))
                .and_then(|s| s.value(name))
        };
        doc.resolve(0.0);
        assert_eq!(
            value(&doc, div, "text-align").as_deref(),
            Some("-webkit-center")
        );
        // an attribute (a presentational hint), a CSSOM inline edit, a new sheet
        doc.mutate().set_attribute(
            div,
            markup5ever::QualName::new(None, markup5ever::ns!(), "align".into()),
            "right",
        );
        doc.set_style_property(cell, "order", "3");
        {
            let mut m = doc.mutate();
            let style = m.create_element(qual_name!("style", html), vec![]);
            let css = m.create_text_node("div { z-index: 7 }");
            m.append_children(style, &[css]);
            m.append_children(html, &[style]);
        }
        doc.resolve(0.0);
        assert_eq!(
            value(&doc, div, "text-align").as_deref(),
            Some("-webkit-right")
        );
        assert_eq!(value(&doc, cell, "order").as_deref(), Some("3"));
        assert_eq!(value(&doc, cell, "z-index").as_deref(), Some("7"));
        doc.remove_style_property(cell, "order");
        doc.resolve(0.0);
        assert_eq!(value(&doc, cell, "order").as_deref(), Some("0"));
    }

    #[test]
    fn inline_edits_keep_what_was_set_and_are_not_parsed_again() {
        let (mut doc, _html, body) = page();
        let div = {
            let mut m = doc.mutate();
            let div = m.create_element(qual_name!("div", html), vec![attr("style", "order: 2")]);
            m.append_children(body, &[div]);
            div
        };
        let value = |doc: &BaseDocument, name: &str| {
            doc.acss
                .engine
                .borrow()
                .style(super::id(div))
                .and_then(|s| s.value(name))
        };
        doc.set_style_property(div, "color", "hsl(from hsl(180 0 50%) h s l)");
        doc.resolve(0.0);
        assert_eq!(
            doc.nodes[div].attr(local_name!("style")),
            Some("order: 2; color: hsl(from rgb(128, 128, 128) h s l);"),
            "the attribute is the serialization"
        );
        assert_eq!(
            value(&doc, "color").as_deref(),
            Some("color(srgb 0.5 0.5 0.5)"),
            "not the reparsed serialization"
        );
        assert_eq!(value(&doc, "order").as_deref(), Some("2"));
        assert_eq!(
            doc.edit_inline_style(div, &[crate::InlineEdit::Set("color", "bogus(", false)]),
            None
        );
        assert_eq!(
            doc.edit_inline_style(div, &[crate::InlineEdit::Set("nonsense", "1", false)]),
            None
        );
        let both = doc.edit_inline_style(
            div,
            &[
                crate::InlineEdit::Set("z-index", "4", false),
                crate::InlineEdit::Set("opacity", "0.5", true),
            ],
        );
        assert_eq!(
            both.as_deref(),
            Some(
                "order: 2; color: hsl(from rgb(128, 128, 128) h s l); z-index: 4; opacity: 0.5 !important;"
            ),
            "a batch keeps every edit"
        );
        let text = doc
            .edit_inline_style(
                div,
                &[crate::InlineEdit::Text(
                    "color: hsl(from hsl(0 50% 50%) h s l)",
                )],
            )
            .unwrap_or_default();
        doc.mutate().set_attribute(div, qual_name!("style"), &text);
        doc.resolve(0.0);
        assert_eq!(
            value(&doc, "color").as_deref(),
            Some("color(srgb 0.75 0.25 0.25)")
        );
        assert_eq!(value(&doc, "order").as_deref(), Some("0"));
        doc.mutate()
            .set_attribute(div, qual_name!("style"), "order: 5");
        doc.resolve(0.0);
        assert_eq!(
            value(&doc, "order").as_deref(),
            Some("5"),
            "a script's own attribute text is parsed as usual"
        );
    }

    #[test]
    fn acss_answers_computed_styles_and_events() {
        let (mut doc, html, body) = page();
        let animated = {
            let mut m = doc.mutate();
            let head = m.create_element(qual_name!("head", html), vec![]);
            let style = m.create_element(qual_name!("style", html), vec![]);
            let css = m.create_text_node(
                "@keyframes fade { from { opacity: 0.25 } to { opacity: 0.75 } } \
                 .a { animation: fade 10s linear; width: 40px }",
            );
            m.append_children(style, &[css]);
            m.append_children(head, &[style]);
            m.append_children(html, &[head]);
            let animated = m.create_element(qual_name!("div", html), vec![attr("class", "a")]);
            m.append_children(body, &[animated]);
            animated
        };
        doc.resolve(0.0);
        let first = doc.take_animation_events();
        assert!(
            first.iter().any(|e| e.node == animated
                && e.name == "fade"
                && e.kind == crate::animation_events::AnimationEventKind::AnimationStart),
            "{first:?}"
        );
        doc.resolve(5.0);
        assert_eq!(doc.resolved_style_value(animated, "opacity"), "0.5");
        assert_eq!(
            doc.resolved_style_value(animated, "width"),
            "40px",
            "the used width, over acss's style"
        );
    }

    #[test]
    fn what_moves_starts_its_animation_again_unless_it_keeps_its_state() {
        let html = "<style>@keyframes fade { from { opacity: 0 } } p { animation: fade 10s linear }</style>\
                    <div id=a><p id=p></p></div><div id=b></div>";
        let mut doc = crate::test_html::load(html, crate::DocumentConfig::default());
        let [a, b, p] = ["a", "b", "p"].map(|id| doc.get_element_by_id(id).unwrap());
        doc.resolve(0.0);
        doc.resolve(4.0);
        assert_eq!(doc.resolved_style_value(p, "opacity"), "0.4");
        let mut m = doc.mutate();
        m.keep_state();
        m.append_children(b, &[p]);
        drop(m);
        doc.resolve(5.0);
        assert_eq!(doc.resolved_style_value(p, "opacity"), "0.5");
        doc.mutate().append_children(a, &[p]);
        doc.resolve(5.0);
        doc.resolve(6.0);
        assert_eq!(doc.resolved_style_value(p, "opacity"), "0.1");
    }

    #[test]
    fn scripts_animate_elements_and_their_pseudo_elements() {
        use crate::script_animations::*;
        let (mut doc, _, body) = page();
        doc.resolve(0.0);
        let id = doc.create_animation();
        let frame = |offset: f64, width: &str| KeyframeValues {
            offset,
            values: vec![("width".to_owned(), width.to_owned())],
            ..Default::default()
        };
        let frames = [frame(0.0, "0px"), frame(1.0, "100px")];
        let timing = TimingChange {
            duration: Some(1000.0),
            ..Default::default()
        };
        let on = |pseudo: &str| AnimationTarget {
            node: body,
            pseudo: pseudo.to_owned(),
        };
        let playback = Playback::started(0.0);
        let effect = (&frames[..], Composite::Replace);
        assert!(doc.set_animation(id, &on(""), effect, &timing, playback, None));
        doc.resolve(0.5);
        assert_eq!(doc.resolved_style_value(body, "width"), "50px");
        assert_eq!(doc.animated_properties(id, &on("")), ["width"]);
        assert!(doc.remove_animation(id, &on("")));
        assert!(doc.set_animation(id, &on("::before"), effect, &timing, playback, None));
        doc.resolve(0.6);
        let read = |doc: &crate::BaseDocument, pseudo: &str| {
            doc.resolved_ungenerated_values(body, pseudo, &["width", "content"])
        };
        assert_eq!(read(&doc, "::before"), ["60px", "none"]);
        assert_eq!(read(&doc, "::after"), ["auto", "none"]);
        assert_eq!(read(&doc, "::nothing"), ["", ""]);
    }

    #[test]
    fn scroll_and_view_timelines_follow_the_scroll_offset() {
        let (mut doc, html, body) = page();
        let (scroller, bar, subject) = {
            let mut m = doc.mutate();
            let head = m.create_element(qual_name!("head", html), vec![]);
            let style = m.create_element(qual_name!("style", html), vec![]);
            let css = m.create_text_node(
                "@keyframes fade { from { opacity: 0 } to { opacity: 1 } } \
                 .s { overflow-y: auto; width: 100px; height: 100px } \
                 .bar { height: 10px; animation: fade linear both; animation-timeline: scroll() } \
                 .gap { height: 240px } \
                 .v { height: 50px; animation: fade linear both; animation-timeline: view() }",
            );
            m.append_children(style, &[css]);
            m.append_children(head, &[style]);
            m.append_children(html, &[head]);
            let scroller = m.create_element(qual_name!("div", html), vec![attr("class", "s")]);
            let bar = m.create_element(qual_name!("div", html), vec![attr("class", "bar")]);
            let gap = m.create_element(qual_name!("div", html), vec![attr("class", "gap")]);
            let subject = m.create_element(qual_name!("div", html), vec![attr("class", "v")]);
            m.append_children(scroller, &[bar, gap, subject]);
            m.append_children(body, &[scroller]);
            (scroller, bar, subject)
        };
        let opacity = |doc: &BaseDocument, node: NodeId| {
            doc.acss
                .engine
                .borrow()
                .style(super::id(node))
                .and_then(|s| s.value("opacity"))
                .unwrap_or_default()
        };
        doc.resolve(0.0);
        assert_eq!(
            opacity(&doc, bar),
            "0",
            "a new animation reads the first layout"
        );
        assert_eq!(
            opacity(&doc, subject),
            "0",
            "the subject is below the scrollport"
        );
        for (y, at_bar, at_subject) in [
            (100.0, "0.5", "0"),
            (175.0, "0.875", "0.166667"),
            (200.0, "1", "0.333333"),
        ] {
            doc.scroll_to(scroller, 0.0, y, crate::ScrollBehavior::Instant);
            doc.resolve(0.0);
            assert_eq!(opacity(&doc, bar), at_bar, "scroll() at {y}");
            assert_eq!(opacity(&doc, subject), at_subject, "view() at {y}");
        }
    }

    #[test]
    fn align_maps_to_text_align_only_where_html_says() {
        let (mut doc, _html, body) = page();
        let (table, div) = {
            let mut m = doc.mutate();
            let table = m.create_element(qual_name!("table", html), vec![attr("align", "center")]);
            let div = m.create_element(qual_name!("div", html), vec![attr("align", "center")]);
            m.append_children(body, &[table, div]);
            (table, div)
        };
        doc.resolve(0.0);
        let acss = |doc: &BaseDocument, node: NodeId, p: &str| {
            doc.acss
                .engine
                .borrow()
                .style(super::id(node))
                .and_then(|s| s.value(p))
        };
        assert_eq!(acss(&doc, table, "text-align").as_deref(), Some("start"));
        assert_eq!(acss(&doc, table, "margin-left").as_deref(), Some("auto"));
        assert_eq!(
            acss(&doc, div, "text-align").as_deref(),
            Some("-webkit-center")
        );
    }

    #[test]
    fn font_maps_color_face_and_size() {
        let (mut doc, _html, body) = page();
        let (font, quoted, sneaky, other) = {
            let mut m = doc.mutate();
            let font = m.create_element(
                qual_name!("font", html),
                vec![
                    attr("color", "#ff0000"),
                    attr("face", "Arial, serif"),
                    attr("size", "+2"),
                ],
            );
            let quoted = m.create_element(
                qual_name!("font", html),
                vec![attr("face", "'Times New Roman'"), attr("size", "1")],
            );
            let sneaky = m.create_element(
                qual_name!("font", html),
                vec![attr("face", "a\";color:red;x:\""), attr("size", "nonsense")],
            );
            let other = m.create_element(
                qual_name!("span", html),
                vec![attr("color", "red"), attr("size", "7")],
            );
            m.append_children(body, &[font, quoted, sneaky, other]);
            (font, quoted, sneaky, other)
        };
        doc.resolve(0.0);
        let acss = |doc: &BaseDocument, node: NodeId, p: &str| {
            doc.acss
                .engine
                .borrow()
                .style(super::id(node))
                .and_then(|s| s.value(p))
        };
        assert_eq!(acss(&doc, font, "color").as_deref(), Some("rgb(255, 0, 0)"));
        assert_eq!(
            acss(&doc, font, "font-family").as_deref(),
            Some("Arial, serif")
        );
        assert_eq!(acss(&doc, font, "font-size").as_deref(), Some("24px"));
        assert_eq!(
            acss(&doc, quoted, "font-family").as_deref(),
            Some("Times New Roman")
        );
        assert_eq!(acss(&doc, quoted, "font-size").as_deref(), Some("10px"));
        assert_eq!(acss(&doc, sneaky, "color").as_deref(), Some("rgb(0, 0, 0)"));
        assert_eq!(acss(&doc, sneaky, "font-size").as_deref(), Some("16px"));
        assert_eq!(acss(&doc, other, "color").as_deref(), Some("rgb(0, 0, 0)"));
        assert_eq!(acss(&doc, other, "font-size").as_deref(), Some("16px"));
    }

    #[test]
    fn open_details_and_dialogs_match_open() {
        let (mut doc, html, body) = page();
        let (details, dialog) = {
            let mut m = doc.mutate();
            let head = m.create_element(qual_name!("head", html), vec![]);
            let style = m.create_element(qual_name!("style", html), vec![]);
            let css = m.create_text_node(":open { z-index: 7 }");
            m.append_children(style, &[css]);
            m.append_children(head, &[style]);
            m.append_children(html, &[head]);
            let details = m.create_element(qual_name!("details", html), vec![]);
            let dialog = m.create_element(qual_name!("dialog", html), vec![attr("open", "")]);
            m.append_children(body, &[details, dialog]);
            (details, dialog)
        };
        doc.resolve(0.0);
        let z = |doc: &BaseDocument, node: NodeId| {
            doc.acss
                .engine
                .borrow()
                .style(super::id(node))
                .and_then(|s| s.value("z-index"))
        };
        assert_eq!(z(&doc, details).as_deref(), Some("auto"));
        assert_eq!(z(&doc, dialog).as_deref(), Some("7"));
        doc.mutate().set_attribute(details, qual_name!("open"), "");
        doc.resolve(0.0);
        assert_eq!(z(&doc, details).as_deref(), Some("7"));
        clean(&doc);
    }

    #[test]
    fn a_media_element_is_paused_until_it_plays_and_muted_by_its_attribute_until_it_is_told() {
        let css = ":paused { opacity: .5 } :playing { opacity: .25 } :muted { order: 1 }";
        let html = format!("<style>{css}</style><video id=v muted></video><b id=out muted></b>");
        let mut doc = crate::test_html::load(&html, Default::default());
        let video = doc.query_selector("#v").unwrap().unwrap();
        let out = doc.query_selector("#out").unwrap().unwrap();
        let seen = |doc: &mut BaseDocument, node: NodeId| {
            doc.resolve(0.0);
            ["opacity", "order"].map(|name| doc.resolved_style_value(node, name))
        };
        let put = |doc: &mut BaseDocument, state: crate::ElementState| {
            doc.change_state(video, |node| {
                node.element_data_mut().unwrap().element_state = state;
            });
        };
        assert_eq!(seen(&mut doc, out), ["1", "0"]);
        assert_eq!(seen(&mut doc, video), ["0.5", "1"]);
        put(&mut doc, crate::ElementState::PLAYING);
        assert_eq!(seen(&mut doc, video), ["0.25", "1"]);
        put(&mut doc, crate::ElementState::AUDIBLE);
        assert_eq!(seen(&mut doc, video), ["0.5", "0"]);
        put(&mut doc, crate::ElementState::empty());
        doc.mutate().clear_attribute(video, qual_name!("muted"));
        assert_eq!(seen(&mut doc, video), ["0.5", "0"]);
        put(&mut doc, crate::ElementState::MUTED);
        assert_eq!(seen(&mut doc, video), ["0.5", "1"]);
    }

    #[test]
    fn what_a_caption_marks_matches_past_or_future() {
        let css = "video::cue(b:past) { opacity: .5 } video::cue(:future) { opacity: .25 } :future { opacity: .75 }";
        let html = format!("<style>{css}</style><video id=v></video><b id=out when=future></b>");
        let mut doc = crate::test_html::load(&html, Default::default());
        let video = doc.query_selector("#v").unwrap().unwrap();
        let bold = {
            let mut m = doc.mutate();
            let root = m.attach_shadow(video, false);
            let bold = m.create_element(
                QualName::new(None, "".into(), "b".into()),
                vec![attr("part", "::cue()"), attr("when", "past")],
            );
            m.append_children(root, &[bold]);
            bold
        };
        let opacity = |doc: &mut BaseDocument, node: NodeId| {
            doc.resolve(0.0);
            doc.resolved_style_value(node, "opacity")
        };
        let out = doc.query_selector("#out").unwrap().unwrap();
        assert_eq!(opacity(&mut doc, bold), "0.5");
        assert_eq!(
            opacity(&mut doc, out),
            "1",
            "a page's own attribute says nothing"
        );
        doc.mutate()
            .set_attribute(bold, qual_name!("when"), "future");
        assert_eq!(opacity(&mut doc, bold), "0.25");
        doc.mutate().clear_attribute(bold, qual_name!("when"));
        assert_eq!(opacity(&mut doc, bold), "1");
        doc.set_caption_styles(
            "::track-1",
            &[
                "::cue(b) { opacity: .125".into(),
                "::cue(b) { z-index: 1 }".into(),
            ],
        );
        assert_eq!(opacity(&mut doc, bold), "1", "the cue of another track");
        doc.mutate()
            .set_attribute(bold, qual_name!("part"), "::cue() ::track-1");
        assert_eq!(opacity(&mut doc, bold), "0.125");
        doc.set_caption_styles("::track-1", &[]);
        assert_eq!(opacity(&mut doc, bold), "1");
        clean(&doc);
    }

    #[test]
    fn replacing_the_root_element_keeps_a_document_element() {
        let (mut doc, html, _) = page();
        doc.resolve(0.0);
        let fresh = {
            let mut m = doc.mutate();
            let fresh = m.create_element(qual_name!("html", html), vec![]);
            m.replace_node_with(html, &[fresh]);
            fresh
        };
        clean(&doc);
        doc.resolve(0.0);
        assert!(doc.acss.engine.borrow().is_in_document(super::id(fresh)));
        assert!(
            doc.nodes[fresh].style().is_some(),
            "the new root element is styled"
        );
    }

    #[test]
    fn tree_edits_keep_the_table_in_step() {
        let (mut doc, html, body) = page();
        clean(&doc);
        assert!(doc.acss.engine.borrow().is_in_document(super::id(html)));
        let mut m = doc.mutate();
        let a = m.create_element(
            qual_name!("div", html),
            vec![attr("id", "a"), attr("class", "x y")],
        );
        let b = m.create_element(qual_name!("p", html), vec![]);
        let c = m.create_element(qual_name!("span", html), vec![]);
        let t = m.create_text_node("hello");
        m.append_children(body, &[a, t, c]);
        m.insert_nodes_before(c, &[b]);
        m.prepend_nodes(body, &[c]);
        m.after_node(a, &[t]);
        m.replace_with_nodes(b, &[b, t]);
        m.set_node_text(t, "");
        m.append_text_to_node(t, "again").unwrap();
        let clone = m.deep_clone_node(body);
        m.append_children(a, &[clone]);
        m.reparent_children(clone, c);
        m.remove_node(a);
        m.replace_children(body, &[a, b]);
        let gone = m.create_element(qual_name!("i", html), vec![]);
        m.append_children(b, &[gone]);
        m.remove_and_drop_node(gone);
        m.remove_and_drop_all_children(c);
        drop(m);
        clean(&doc);
        assert!(doc.acss.engine.borrow().is_in_document(super::id(b)));
        assert!(!doc.acss.engine.borrow().is_in_document(super::id(c)));
    }

    #[test]
    fn attributes_and_state_keep_the_table_in_step() {
        let (mut doc, _, body) = page();
        let mut m = doc.mutate();
        let button = m.create_element(qual_name!("button", html), vec![attr("disabled", "")]);
        let input = m.create_element(qual_name!("input", html), vec![attr("type", "checkbox")]);
        let link = m.create_element(qual_name!("a", html), vec![]);
        let svg = m.create_element(qual_name!("svg", svg), vec![]);
        m.append_children(body, &[button, input, link, svg]);
        m.set_attribute(body, qual_name!("class", html), "one two");
        m.set_attribute(body, qual_name!("id", html), "main");
        m.set_attribute(link, QualName::new(None, ns!(), local_name!("href")), "#x");
        m.set_attribute(svg, QualName::new(None, ns!(xlink), "href".into()), "#y");
        m.set_attribute(
            input,
            QualName::new(None, ns!(), local_name!("checked")),
            "",
        );
        m.clear_attribute(button, QualName::new(None, ns!(), local_name!("disabled")));
        m.clear_attribute(body, qual_name!("id", html));
        drop(m);
        doc.change_state(body, |n| n.hover());
        doc.change_state(button, |n| n.active());
        clean(&doc);
    }

    #[test]
    fn nodes_created_outside_the_mutator_are_known() {
        let mut doc = BaseDocument::new(DocumentConfig::default());
        doc.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button", html),
            vec![attr("disabled", "")],
        ))));
        clean(&doc);
    }

    #[test]
    fn the_audit_sees_an_edit_that_skipped_the_hooks() {
        let (mut doc, _, body) = page();
        let orphan = doc.mutate().create_element(qual_name!("div", html), vec![]);
        doc.nodes[orphan].parent = Some(body);
        doc.nodes[body].children.push(orphan);
        let audit = doc.acss_audit_now();
        assert!(audit.mismatches > 0);
        doc.acss_rebuild();
        clean(&doc);
    }

    #[test]
    fn removing_the_focused_element_reports_its_state() {
        let (mut doc, _, body) = page();
        let (form, button) = {
            let mut m = doc.mutate();
            let form = m.create_element(qual_name!("form", html), vec![]);
            let button = m.create_element(qual_name!("button", html), vec![]);
            m.append_children(form, &[button]);
            m.append_children(body, &[form]);
            (form, button)
        };
        doc.resolve(0.0);
        assert!(doc.set_focus_to(button));
        clean(&doc);
        doc.mutate().remove_node(form);
        clean(&doc);
    }

    #[test]
    fn resolve_runs_the_housekeeping() {
        let (mut doc, _, _) = page();
        doc.resolve(0.0);
        clean(&doc);
    }

    #[test]
    fn acss_matches_names_case_sensitively_in_xml_documents() {
        let build = |xml: bool| {
            let (mut doc, html, body) = page();
            let (outer, inner) = {
                let mut m = doc.mutate();
                let head = m.create_element(qual_name!("head", html), vec![]);
                let style = m.create_element(qual_name!("style", html), vec![]);
                let css = m.create_text_node("[fooBar] > i { margin-top: 1px }");
                m.append_children(style, &[css]);
                m.append_children(head, &[style]);
                m.append_children(html, &[head]);
                let outer = m.create_element(qual_name!("div", html), vec![attr("fooBar", "")]);
                let inner = m.create_element(qual_name!("i", html), vec![]);
                m.append_children(outer, &[inner]);
                m.append_children(body, &[outer]);
                (outer, inner)
            };
            if xml {
                let all: Vec<NodeId> = doc
                    .nodes
                    .iter()
                    .filter(|(_, n)| n.is_element())
                    .map(|(k, _)| k)
                    .collect();
                for node in all {
                    doc.set_in_xml_document(node, true);
                }
            }
            doc.resolve(0.0);
            let margin = doc.acss.engine.borrow_mut().computed_value(
                &super::Facts(&doc),
                super::id(inner),
                "margin-top",
            );
            (doc, outer, margin)
        };
        let (_, _, margin) = build(false);
        assert_eq!(
            margin.as_deref(),
            Some("0px"),
            "HTML documents lowercase the selector, not the attribute"
        );
        let (mut doc, outer, margin) = build(true);
        assert_eq!(margin.as_deref(), Some("1px"));
        assert_eq!(doc.acss_audit_now().mismatches, 0);
        doc.set_in_xml_document(outer, false);
        assert_eq!(
            doc.acss_audit_now().mismatches,
            0,
            "the flag reaches acss when it changes"
        );
    }
}
