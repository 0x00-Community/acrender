//! acrender: paint fragment cache (incremental recording).
//!
//! The scene is recorded per *paint boundary* (the root element, stacking contexts, clipping /
//! scrolling containers, images and SVGs). A boundary's fragment holds its own commands, in the
//! boundary's local space (its border box at the origin, before its own transform), and references
//! to the boundary children painted inside it, at the command index where they paint. A frame is
//! the root fragment flattened through those references; only fragments whose inputs changed are
//! re-recorded.
//!
//! A fragment is reused while every element painted into it still has the same style (`Arc`
//! identity), layout box, scroll offset, element state, `paint_epoch` (replaced images / SVG data),
//! text layout generation, child list, hoisted-child positions, selection and scrollbar opacity, and
//! its references still point at boundaries. Form controls, iframes, canvases and custom widgets
//! are re-recorded every frame.
use crate::filters::Reach;
use acdom::maps::HashMap;
use std::cell::RefCell;
use std::sync::Arc;

use acde_scene::RenderCommand;
use acde_scene::Scene;
use acdom::acss::values::display::{Display, Outside};
use acdom::node::{NodeData, SpecialElementData};
use acdom::{BaseDocument, Columns, Homography, Node, NodeId, Part};
use kurbo::{Affine, Point, Rect, Vec2};
use taffy::Layout;

use crate::selection::{Selected, Selections};
use crate::values::Style;

/// What the painter saw of one element while recording a fragment.
struct Dep {
    node: NodeId,
    /// The fragment's own boundary: its location is applied when flattening, so it is not compared
    own: bool,
    /// The root element: the viewport scroll is compared too
    root: bool,
    /// The box's acss style: acss keeps the `Arc` while the style is unchanged
    style: Option<Style>,
    layout: Layout,
    /// Where its text starts (it is not on whole pixels across)
    text_shift: f32,
    /// The same down
    text_drop: f32,
    columns: InColumns,
    transform: Option<Affine>,
    scroll: (f64, f64),
    state: u64,
    epoch: u64,
    text: u64,
    children: Option<Vec<NodeId>>,
    /// (and whether something of it blends with what is under it)
    hoisted: Vec<(NodeId, (f32, f32), bool)>,
    selection: Option<Selected>,
    scrollbar: f32,
    /// acrender: its overlay scrollbars are painted by its stacking context (`Node::hoisted_scrollbars`)
    hoisted_scrollbars: bool,
    viewport_scroll: Option<(f64, f64)>,
    /// Culled: its ink overflow (which takes in its descendants, not visited), compared since a
    /// descendant can move into view on its own
    overflow: Option<Rect>,
    /// The row or row group whose fragment this is of, when the same table places both: where the
    /// two are to each other is what counts
    part: Option<(NodeId, taffy::Point<f32>)>,
}

/// acrender: the parts of a box in more than one column, and its own columns
type InColumns = (Option<Box<[Part]>>, Option<Box<Columns>>);

fn in_columns(node: &Node) -> InColumns {
    let data = node.layout_data();
    (data.parts.clone(), data.columns.clone())
}

/// acrender: inputs of an element that a Dep records and `holds` compares
fn scroll_of(node: &Node) -> (f64, f64) {
    node.element_data().map_or((0.0, 0.0), |_| {
        (node.scroll_offset().x, node.scroll_offset().y)
    })
}

/// acrender: the hover bit is left out: painting never reads it (the scrollbar thumb's hover is
/// part of the cache key), and a `:hover` rule that applies shows up as a new style
fn state_of(node: &Node) -> (u64, u64, u64) {
    node.element_data().map_or((0, 0, 0), |e| {
        let text = e.inline_layout_data.as_ref().map_or(0, |t| t.generation);
        let state = e.element_state - acdom::ElementState::HOVER;
        (state.bits(), e.paint_epoch, text)
    })
}

fn hoisted_of<'a>(
    doc: &'a BaseDocument,
    node: &'a Node,
) -> impl Iterator<Item = (NodeId, (f32, f32), bool)> + 'a {
    let tree = doc.as_ref().tree();
    node.stacking_context.iter().flat_map(move |sc| {
        sc.neg_z_hoisted_children()
            .chain(sc.pos_z_hoisted_children())
            .map(move |c| {
                let p = c.position(tree, node.id);
                let blends = tree
                    .get(c.node_id)
                    .is_some_and(|c| c.blend_mode().is_some());
                (c.node_id, (p.x, p.y), blends)
            })
    })
}

fn viewport_scroll_of(doc: &BaseDocument) -> (f64, f64) {
    let s = doc.as_ref().viewport_scroll();
    (s.x, s.y)
}

impl Dep {
    fn of(doc: &BaseDocument, node: &Node, own: bool, selection: Option<Selected>) -> Self {
        let root = doc.try_root_element().map(|r| r.id) == Some(node.id);
        let (state, epoch, text) = state_of(node);
        Self {
            node: node.id,
            own,
            root,
            style: node.style().cloned(),
            layout: *node.final_layout(),
            text_shift: node.layout_data().text_shift,
            text_drop: node.layout_data().text_drop,
            columns: in_columns(node),
            transform: node.transform().as_deref().copied(),
            scroll: scroll_of(node),
            state,
            epoch,
            text,
            children: node.paint_children.borrow().as_ref().map(|c| c.to_vec()),
            hoisted: hoisted_of(doc, node).collect(),
            selection,
            scrollbar: doc.scrollbar_opacity(node.id),
            hoisted_scrollbars: node.hoisted_scrollbars.get(),
            viewport_scroll: root.then(|| viewport_scroll_of(doc)),
            overflow: None,
            part: None,
        }
    }

    /// acrender: compared in place, cheapest first (this runs for every element of every reused
    /// fragment, every frame; building a fresh Dep cloned its child list and hoisted children)
    fn holds(&self, doc: &BaseDocument, selection: &Selections<'_>) -> bool {
        let Some(node) = doc.get_node(self.node) else {
            return false;
        };
        let same_style = match (&self.style, node.style()) {
            (Some(a), Some(b)) => Style::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        let now = node.final_layout();
        let mut layout = self.layout;
        let moved = self.part.is_some_and(|(part, was)| {
            let part = doc.get_node(part).map(|part| part.final_layout().location);
            let same = |was: f32, is: f32| (was - is).abs() < 1e-3;
            part.is_some_and(|is| {
                same(layout.location.x - was.x, now.location.x - is.x)
                    && same(layout.location.y - was.y, now.location.y - is.y)
            })
        });
        if self.own || moved {
            layout.location = now.location;
        }
        same_style
            && layout == *now
            && self.text_shift == node.layout_data().text_shift
            && self.text_drop == node.layout_data().text_drop
            && self.columns.0 == node.layout_data().parts
            && self.columns.1 == node.layout_data().columns
            && self.transform == node.transform().as_deref().copied()
            && (self.state, self.epoch, self.text) == state_of(node)
            && self.scroll == scroll_of(node)
            && self.selection == selection.get(self.node)
            && self.scrollbar == doc.scrollbar_opacity(node.id)
            && self.hoisted_scrollbars == node.hoisted_scrollbars.get()
            && self.viewport_scroll == self.root.then(|| viewport_scroll_of(doc))
            && self.children.as_deref() == node.paint_children.borrow().as_deref()
            && self.hoisted.iter().copied().eq(hoisted_of(doc, node))
            && self.overflow.is_none_or(|o| o == node.seen_ink())
    }
}

/// acrender: an ink overflow the painter read while recording a fragment, to bound an effect layer
/// (see acdom `layout::ink`): a box's own, or what a positioned span draws of its inline root's
/// lines. A box's ink takes in the ink of the boxes in it, which change in fragments of their own
/// without reaching this one, so it is compared on its own, and only where it was read (an
/// ancestor of a moving box keeps its fragment).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum InkDep {
    /// a box: what it and its layers paint, and where its filter shows that
    Box(NodeId, [Rect; 2]),
    Span {
        root: NodeId,
        span: NodeId,
        ink: Option<Rect>,
    },
}

impl InkDep {
    /// The ink of the box `node` as it is now
    pub(crate) fn of_box(node: &Node) -> Self {
        InkDep::Box(node.id, [node.layer_ink(), node.seen_ink()])
    }

    /// What the positioned span `span` draws of the lines of `root` as it is now
    pub(crate) fn of_span(root: &Node, span: NodeId) -> Self {
        let ink = root
            .element_data()
            .and_then(|e| e.inline_layout_data.as_deref())
            .and_then(|text| {
                text.span_layers
                    .ink
                    .get(&span)
                    .map(|ink| *ink + text.stuck_by(span))
            });
        InkDep::Span {
            root: root.id,
            span,
            ink,
        }
    }

    fn holds(&self, doc: &BaseDocument) -> bool {
        match *self {
            InkDep::Box(node, _) => doc.get_node(node).map(Self::of_box) == Some(*self),
            InkDep::Span { root, span, .. } => {
                doc.get_node(root).map(|root| Self::of_span(root, span)) == Some(*self)
            }
        }
    }
}

/// A boundary child painted inside a fragment: at command index `at`, with the transform the parent
/// passed it (the child's own location is applied on top when flattening).
/// acrender: and what the parent painted of it (`phase`: the child's slice of that phase, or all
/// of it), in the parent's slice `slice` (see [`Builder::begin_slice`]); for an in-flow child,
/// its parent in the paint order and where it was painted whole then
/// ([`acdom::Node::painted_whole_in`]), which a reuse checks (the child's own changes don't
/// reach its parent's fragment)
#[derive(Clone, Copy)]
pub(crate) struct Ref {
    pub(crate) at: usize,
    pub(crate) node: NodeId,
    pub(crate) transform: Affine,
    pub(crate) phase: crate::render::Phase,
    pub(crate) slice: u8,
    pub(crate) flow: Option<(NodeId, Option<acdom::node::FlowPhase>)>,
    /// How far the filters around it in the fragment spread what is in them, as [`crate::filters::Reach`]
    pub(crate) reach: Reach,
    pub(crate) shows: Shows,
}

/// What a [`Ref`] is to
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shows {
    Child,
    /// An element shown in the `::view-transition-new()` whose fragment this is in
    Snapshot,
    /// What the `::view-transition-old()` shows that the reference is in and to
    Picture,
}

pub(crate) struct Fragment {
    pub(crate) commands: std::sync::Arc<[RenderCommand]>,
    pub(crate) refs: Vec<Ref>,
    deps: Vec<Dep>,
    /// acrender: the ink overflows it bounds effect layers by
    inks: Vec<InkDep>,
    volatile: bool,
    last_used: u64,
    /// Where it was recorded (local space → scene) and what of the screen for, whether culling
    /// left anything out there, and the bounds of what it paints (local space): a fragment that
    /// culled something is only right there; one that culled nothing, wherever all of it stays in view
    placement: Affine,
    viewport: Rect,
    culled: bool,
    content: Rect,
    /// It paints a `background-attachment: fixed` layer: placed against the viewport, so only
    /// right at the placement it was recorded for
    fixed: bool,
    /// acrender: a box painted in phases (see `Phase`) records them one after another: where
    /// each phase after the first starts
    slices: Option<[usize; 3]>,
    /// acrender: parts of its commands as they were last seen in perspective
    seen: RefCell<Vec<Seen>>,
}

/// acrender: a part of a fragment's commands as it is seen in perspective
struct Seen {
    range: std::ops::Range<usize>,
    through: Homography,
    area: Rect,
    commands: Arc<[RenderCommand]>,
    /// The last frame it was used in
    frame: u64,
}

impl Fragment {
    /// The commands `range` as they are seen `through`, in `area`: the same ones as long as that
    /// is so
    pub(crate) fn seen(
        &self,
        range: std::ops::Range<usize>,
        (through, area): (&Homography, Rect),
        frame: u64,
    ) -> Arc<[RenderCommand]> {
        let mut seen = self.seen.borrow_mut();
        seen.retain(|part| part.frame + 1 >= frame);
        let same =
            |part: &&mut Seen| part.range == range && part.through == *through && part.area == area;
        if let Some(part) = seen.iter_mut().find(same) {
            part.frame = frame;
            return part.commands.clone();
        }
        let commands: Arc<[RenderCommand]> =
            crate::project::project(&self.commands[range.clone()], through, area).into();
        seen.push(Seen {
            range,
            through: *through,
            area,
            commands: commands.clone(),
            frame,
        });
        commands
    }

    /// acrender: which of its slices its parent paints in `phase` (see `Phase`): `None` (all of
    /// it) for `All` and for a box not painted in phases
    pub(crate) fn slice_of(&self, phase: crate::render::Phase) -> Option<usize> {
        self.slices.and(phase.slice())
    }

    /// acrender: the commands its parent paints of it in `phase` (see `slice_of`)
    pub(crate) fn range(&self, phase: crate::render::Phase) -> std::ops::Range<usize> {
        let end = self.commands.len();
        match (self.slice_of(phase), self.slices) {
            (Some(i), Some(starts)) => {
                let start = i.checked_sub(1).map_or(0, |i| starts[i]);
                start..starts.get(i).copied().unwrap_or(end)
            }
            _ => 0..end,
        }
    }

    /// acrender: whether it paints anything in `phase` (commands or references in that slice)
    pub(crate) fn paints(&self, phase: crate::render::Phase) -> bool {
        let slice = self.slice_of(phase);
        !self.range(phase).is_empty()
            || self
                .refs
                .iter()
                .any(|r| slice.is_none_or(|slice| usize::from(r.slice) == slice))
    }
}

/// A fragment being recorded.
pub(crate) struct Builder {
    pub(crate) node: NodeId,
    pub(crate) refs: Vec<Ref>,
    deps: Vec<Dep>,
    /// acrender: see [`Fragment::inks`]
    pub(crate) inks: Vec<InkDep>,
    pub(crate) placement: Affine,
    /// What of the screen it is recorded for
    pub(crate) viewport: Rect,
    culled: bool,
    content: Rect,
    /// See [`Fragment::fixed`]
    pub(crate) fixed: bool,
    /// Something painted into it reads what is not among `deps`: it is recorded again every frame
    pub(crate) volatile: bool,
    /// acrender: the slice being recorded (see `begin_slice`)
    pub(crate) slice: u8,
    slices: Option<[usize; 3]>,
    /// The row or row group of a table that it is of, that table, and where that has it
    part: Option<(NodeId, NodeId, taffy::Point<f32>)>,
}

impl Builder {
    pub(crate) fn new(node: NodeId, placement: Affine, viewport: Rect) -> Self {
        Self {
            node,
            refs: Vec::new(),
            deps: Vec::new(),
            inks: Vec::new(),
            placement,
            viewport,
            culled: false,
            content: Rect::ZERO,
            fixed: false,
            volatile: false,
            slice: 0,
            slices: None,
            part: None,
        }
    }

    /// acrender: the fragment's box, painted in phases (see `Phase`), begins `phase` at command
    /// `at`: what it paints from there is that phase's slice
    pub(crate) fn begin_slice(&mut self, phase: crate::render::Phase, at: usize) {
        let Some(i) = phase.slice() else {
            return;
        };
        self.slice = i as u8;
        if let Some(start) = i.checked_sub(1) {
            self.slices.get_or_insert([at; 3])[start] = at;
        }
    }

    /// The element last visited was culled (with this scrollable overflow), or painted within
    /// `bounds` (local space).
    pub(crate) fn painted(&mut self, culled: Option<Rect>, bounds: Rect) {
        if let Some(overflow) = culled {
            self.culled = true;
            if let Some(dep) = self.deps.last_mut() {
                dep.overflow = Some(overflow);
            }
        } else if self.content == Rect::ZERO {
            self.content = bounds;
        } else {
            self.content = self.content.union(bounds);
        }
    }

    /// acrender: painting left part of an element out where this placement does not show it
    /// (dots and dashes of a border far longer than the viewport): as when culling an element,
    /// the fragment is only right where it was recorded
    pub(crate) fn cut_short(&mut self) {
        self.culled = true;
    }

    /// Notes an element the painter is about to paint into this fragment.
    pub(crate) fn visit(&mut self, doc: &BaseDocument, node: &Node, selection: Option<Selected>) {
        let own = node.id == self.node;
        if own && node.is_row_or_group() {
            let location = node.final_layout().location;
            let table = node.layout_parent.get();
            self.part = table.map(|table| (node.id, table, location));
        }
        self.push(Dep::of(doc, node, own, selection), node);
        self.visit_table(doc, node);
        // acrender: a fieldset paints its border around its rendered legend's box
        if let Some(legend) = doc.rendered_legend(node.id).and_then(|id| doc.get_node(id)) {
            self.deps.push(Dep::of(doc, legend, false, None));
        }
    }

    /// A table paints its columns, rows and their groups with its own, and a row or row group that is
    /// a layer the rows in it (`render::table_parts`): none of them is visited itself. What they
    /// paint is at the boxes of the cells, which are dependencies too where they are not visited:
    /// boundaries, and those in a layer.
    fn visit_table(&mut self, doc: &BaseDocument, node: &Node) {
        let is_boundary = |id: NodeId| doc.get_node(id).is_some_and(PaintCache::is_boundary);
        let mut ids: Vec<NodeId> = Vec::new();
        if let Some(table) = node.table_context() {
            let in_layers: acdom::maps::HashSet<NodeId> = (table.parts())
                .filter(|part| is_boundary(*part))
                .flat_map(|part| table.held_by(part))
                .collect();
            let columns = table.columns.iter();
            ids.extend(columns.flat_map(|c| [Some(c.node_id), c.group]).flatten());
            ids.extend(table.parts());
            let cells = table.cells.iter().map(|cell| cell.node_id);
            let boxes = cells.chain(table.captions.iter().copied());
            ids.extend(boxes.filter(|id| is_boundary(*id) || in_layers.contains(id)));
            ids.sort_unstable();
            ids.dedup();
        } else if node.is_row_or_group() {
            let table = node.layout_parent.get().and_then(|id| doc.get_node(id));
            let table = table.and_then(Node::table_context);
            ids.extend(table.into_iter().flat_map(|table| table.held_by(node.id)));
        }
        for node in ids.into_iter().filter_map(|id| doc.get_node(id)) {
            self.push(Dep::of(doc, node, false, None), node);
        }
    }

    /// Adds `dep`, of `node`: in the fragment of a row or row group of a table, the boxes that the
    /// table places are placed from its own (they move with it when it sticks)
    fn push(&mut self, mut dep: Dep, node: &Node) {
        if let Some((part, table, location)) = self.part
            && node.id != part
            && node.layout_parent.get() == Some(table)
        {
            dep.part = Some((part, location));
        }
        self.deps.push(dep);
    }
}

/// acrender: a slice of a fragment's commands in a frame, placed with `transform` (the frame
/// references the cached fragments instead of copying their commands).
#[derive(Clone)]
pub struct Piece {
    pub commands: std::sync::Arc<[RenderCommand]>,
    pub range: std::ops::Range<usize>,
    pub transform: Affine,
}

/// A run of the flattened frame's commands that come from one fragment: `len` commands at
/// `start` in the frame, `local` in the fragment.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    pub start: usize,
    pub len: usize,
    pub node: NodeId,
    pub local: usize,
}

/// How a fragment's commands in this frame relate to the previous frame's (see [`PaintCache::change`]).
pub enum Change<'c> {
    /// Reused at the same place: its commands are the same as last frame's
    Same,
    /// Placed elsewhere (re-recorded or not), newly painted, or gone: all of its commands changed
    Moved,
    /// Re-recorded at the same place: compare its old and new local commands
    Recorded {
        old: &'c [RenderCommand],
        new: &'c [RenderCommand],
    },
}

/// Counters of the last frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct CacheStats {
    pub recorded: u32,
    pub reused: u32,
    pub fragments: u32,
    pub commands: u32,
}

/// Paint fragments kept between frames (see the module docs). Owned by the caller of
/// [`crate::paint_scene_cached`].
pub struct PaintCache {
    fragments: HashMap<NodeId, Fragment>,
    /// Scale and scrollbar hover / drag state: anything else changing clears the cache
    key: Option<String>,
    frame: u64,
    /// Upper bound on the commands kept; past it the least recently used fragments go
    limit: usize,
    /// This paint's and the previous paint's runs and fragment placements (see [`Run`]); the
    /// previous ones are only meaningful while `continuous`
    runs: Vec<Run>,
    prev_runs: Vec<Run>,
    places: HashMap<NodeId, Affine>,
    prev_places: HashMap<NodeId, Affine>,
    continuous: bool,
    /// Fragments re-recorded this paint, with their old commands (`None`: new)
    recorded: HashMap<NodeId, Option<std::sync::Arc<[RenderCommand]>>>,
    pub stats: CacheStats,
}

impl Default for PaintCache {
    fn default() -> Self {
        Self::new(200_000)
    }
}

impl PaintCache {
    pub fn new(limit: usize) -> Self {
        Self {
            fragments: HashMap::default(),
            key: None,
            frame: 0,
            limit,
            runs: Vec::new(),
            prev_runs: Vec::new(),
            places: HashMap::default(),
            prev_places: HashMap::default(),
            continuous: false,
            recorded: HashMap::default(),
            stats: CacheStats::default(),
        }
    }

    pub fn clear(&mut self) {
        self.fragments.clear();
        self.key = None;
    }

    /// Starts a frame; a changed `key` drops everything.
    pub(crate) fn begin(&mut self, key: String) {
        self.continuous = self.key.as_ref() == Some(&key);
        if !self.continuous {
            self.fragments.clear();
            self.key = Some(key);
        }
        self.frame += 1;
        self.stats = CacheStats::default();
        self.prev_runs = std::mem::take(&mut self.runs);
        self.prev_places = std::mem::take(&mut self.places);
        self.recorded.clear();
    }

    /// Notes a run of `node`'s commands appended to the frame, and where `node` was placed.
    pub(crate) fn ran(&mut self, run: Run, place: Affine) {
        self.places.insert(run.node, place);
        if run.len > 0 {
            self.runs.push(run);
        }
    }

    /// This paint's number; [`Self::previous`] is the one before when its runs are comparable.
    pub fn sequence(&self) -> u64 {
        self.frame
    }

    pub fn previous(&self) -> Option<u64> {
        self.continuous.then(|| self.frame - 1)
    }

    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    pub fn previous_runs(&self) -> &[Run] {
        &self.prev_runs
    }

    /// How `node`'s commands changed since the previous paint.
    pub fn change(&self, node: NodeId) -> Change<'_> {
        let same_place = match (self.prev_places.get(&node), self.places.get(&node)) {
            (Some(a), Some(b)) => Self::close(*a, *b),
            _ => false,
        };
        match (same_place, self.recorded.get(&node)) {
            (false, _) => Change::Moved,
            (true, None) => Change::Same,
            // re-recorded in place: its old and new local commands can be compared directly
            (true, Some(old)) => match (old, self.fragments.get(&node)) {
                (Some(old), Some(new)) => Change::Recorded {
                    old,
                    new: &new.commands,
                },
                _ => Change::Moved,
            },
        }
    }

    /// What of the screen the fragment of `node` was recorded for, when it was at `placement`
    pub(crate) fn recorded_for(&self, node: NodeId, placement: Affine) -> Option<Rect> {
        let fragment = self.fragments.get(&node)?;
        Self::close(fragment.placement, placement).then_some(fragment.viewport)
    }

    /// Whether `node`'s fragment can be reused this frame (and marks it used).
    pub(crate) fn reuse(
        &mut self,
        doc: &BaseDocument,
        node: NodeId,
        (selection, pinned): (&Selections<'_>, &acdom::maps::HashSet<NodeId>),
        placement: Affine,
        viewport: Rect,
    ) -> bool {
        let frame = self.frame;
        let Some(fragment) = self.fragments.get_mut(&node) else {
            return false;
        };
        let same_place =
            Self::close(fragment.placement, placement) && fragment.viewport == viewport;
        let in_view = || {
            let r = placement.transform_rect_bbox(fragment.content);
            viewport.contains(r.origin()) && viewport.contains(Point::new(r.x1, r.y1))
        };
        let valid = !fragment.volatile
            && (same_place || (!fragment.culled && !fragment.fixed && in_view()))
            && fragment.deps.iter().all(|d| d.holds(doc, selection))
            && fragment.inks.iter().all(|ink| ink.holds(doc))
            && fragment.refs.iter().all(|r| {
                (pinned.contains(&r.node)
                    || r.shows != Shows::Child
                    || doc.get_node(r.node).is_some_and(Self::is_boundary))
                    && r.flow.is_none_or(|(parent, whole)| {
                        let (Some(parent), Some(child)) =
                            (doc.get_node(parent), doc.get_node(r.node))
                        else {
                            return false;
                        };
                        child.painted_whole_in(parent) == whole
                    })
            });
        if valid {
            fragment.last_used = frame;
            self.stats.reused += 1;
        }
        valid
    }

    pub(crate) fn store(
        &mut self,
        node: NodeId,
        scene: Scene,
        builder: Builder,
        doc: &BaseDocument,
    ) {
        let volatile = builder.volatile || doc.get_node(node).is_some_and(Self::is_volatile);
        self.stats.recorded += 1;
        let Builder {
            refs,
            deps,
            inks,
            placement,
            viewport,
            culled,
            content,
            fixed,
            slices,
            ..
        } = builder;
        let last_used = self.frame;
        let old = self.fragments.insert(
            node,
            Fragment {
                commands: scene.commands.into(),
                refs,
                deps,
                inks,
                volatile,
                last_used,
                placement,
                viewport,
                culled,
                content,
                fixed,
                slices,
                seen: RefCell::default(),
            },
        );
        self.recorded.entry(node).or_insert(old.map(|f| f.commands));
    }

    pub(crate) fn get(&self, node: NodeId) -> Option<&Fragment> {
        self.fragments.get(&node)
    }

    /// Ends a frame: drops fragments of removed nodes, then the least recently used ones while
    /// over the command limit (never ones used this frame).
    pub(crate) fn end(&mut self, doc: &BaseDocument) {
        self.fragments.retain(|id, _| doc.get_node(*id).is_some());
        let mut commands: usize = self.fragments.values().map(|f| f.commands.len()).sum();
        if commands > self.limit {
            let mut old: Vec<_> = self
                .fragments
                .iter()
                .filter(|(_, f)| f.last_used < self.frame)
                .map(|(id, f)| (f.last_used, *id))
                .collect();
            old.sort_unstable_by_key(|(used, _)| *used);
            for (_, id) in old {
                if commands <= self.limit {
                    break;
                }
                commands -= self.fragments.remove(&id).map_or(0, |f| f.commands.len());
            }
        }
        self.stats.fragments = self.fragments.len() as u32;
        self.stats.commands = commands as u32;
    }

    /// The fragment the last frame's `index`-th command came from.
    pub fn owner(&self, index: usize) -> Option<NodeId> {
        let i = self.runs.partition_point(|r| r.start <= index);
        i.checked_sub(1).map(|i| self.runs[i].node)
    }

    /// Whether `node` gets a fragment of its own.
    pub(crate) fn is_boundary(node: &Node) -> bool {
        let Some(element) = node.element_data() else {
            return false;
        };
        node.stacking_context.is_some()
            || node.clips_overflow()
            || !matches!(element.special_data, SpecialElementData::None | SpecialElementData::Stylesheet)
            || node.parent.is_some_and(|p| matches!(node.with(p).data, NodeData::Document(_)))
            || Self::list_item(node)
            // acrender: a 2D canvas's picture changes on its own (repaint), without re-recording its parent
            || &*element.name.local == "canvas"
    }

    /// A block-level child of an element with many children (rows of a list, messages, cards):
    /// on its own, a change in one of them doesn't re-record its siblings.
    fn list_item(node: &Node) -> bool {
        const MANY: usize = 16;
        let block = node.style().is_some_and(|s| {
            matches!(
                s.groups.display(),
                Display::Pair {
                    outside: Outside::Block,
                    ..
                }
            )
        });
        block
            && node
                .parent
                .is_some_and(|p| node.with(p).children.len() >= MANY)
    }

    /// Boundaries whose painting depends on state the dependencies don't see.
    /// acrender: not table roots: what they paint from the table comes in as dependencies
    /// (Builder::visit_table), and a rebuilt table context bumps `paint_epoch`
    fn is_volatile(node: &Node) -> bool {
        node.element_data().is_some_and(|e| {
            !matches!(
                e.special_data,
                SpecialElementData::None
                    | SpecialElementData::Stylesheet
                    | SpecialElementData::Image(_)
                    | SpecialElementData::TableRoot(_)
            )
        })
    }

    fn close(a: Affine, b: Affine) -> bool {
        a.as_coeffs()
            .iter()
            .zip(b.as_coeffs())
            .all(|(x, y)| (x - y).abs() < 1e-6)
    }

    /// Where a boundary child's commands go in its parent's space: the parent's transform for it,
    /// then the child's (current) location.
    pub(crate) fn place(node: &Node, transform: Affine, scale: f64) -> Affine {
        let location = node.final_layout().location;
        transform * Affine::translate(Vec2::new(location.x as f64, location.y as f64) * scale)
    }
}
