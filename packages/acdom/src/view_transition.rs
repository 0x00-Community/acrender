//! acrender: view transitions (css-view-transitions-1 and the classes and types of level 2): a page
//! changes, and what it showed before goes over into what it shows now.
//!
//! The embedder drives one, a step at a time: [`BaseDocument::named_elements`] are what is captured before the
//! page changes (`acrender::capture_transition` records their pictures and starts it), [`BaseDocument::show_transition`]
//! finds what they are now and shows both, [`BaseDocument::follow_transition`] keeps up with the page after each
//! layout, and [`BaseDocument::end_transition`] takes it away.
//!
//! The pseudo-elements are elements in an overlay over the root element (see `shadow.rs`): a tree
//! of the browser's own that pages style through `::view-transition-group(name)` and so on. The outermost is on top of the
//! top layer. Where an element was and what it showed is recorded; what it is now is painted live, in its
//! `::view-transition-new()` and not in its own place ([`BaseDocument::shown_in_transition`]).

use crate::maps::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use acde_scene::RenderCommand;
use acss::TransitionPseudo;
use acss::values::ObjectFit;
use acss::values::ToCss as _;
use acss::values::misc::ViewTransitionGroup;
use acss::values::ui::ViewTransitionName;
use kurbo::{Affine, Point, Rect, Size, Vec2};
use markup5ever::{QualName, local_name, ns};

use crate::layout::damage::ALL_DAMAGE;
use crate::layout::replaced::IntrinsicSizes;
use crate::layout::space::Homography;
use crate::node::{ElementState, Node, NodeFlags};
use crate::traits::node_id::NodeId;
use crate::{Attribute, BaseDocument, DocumentMutator, qual_name};

#[cfg(test)]
mod tests;

/// The keys of the sheets among the constructed ones, away from those of the embedder
const SHEET: u32 = u32::MAX - 4;
const KEYFRAMES: u32 = u32::MAX - 5;

/// How many elements a transition takes: each is painted on its own every frame
const MOST_NAMED: usize = 2048;

/// As Chrome's sheet has them. What comes from the elements is a hint of each part
/// ([`BaseDocument::transition_hints`])
const STYLE: &str = "
[part~='::view-transition'] { position: absolute; inset: 0; pointer-events: auto }
[part~='::view-transition-group'] {
  position: absolute; top: 0; left: 0; animation-duration: 0.25s; animation-fill-mode: both;
}
[part~='::view-transition-image-pair'] {
  position: absolute; inset: 0; animation-duration: inherit; animation-fill-mode: inherit;
  animation-delay: inherit; animation-timing-function: inherit; animation-iteration-count: inherit;
  animation-direction: inherit; animation-play-state: inherit;
}
[part~='::view-transition-group-children'] {
  position: absolute; inset: 0; border-style: solid; border-color: transparent;
  animation-duration: inherit; animation-fill-mode: inherit; animation-delay: inherit;
  animation-timing-function: inherit; animation-iteration-count: inherit;
  animation-direction: inherit; animation-play-state: inherit;
}
[part~='::view-transition-old'], [part~='::view-transition-new'] {
  display: block; position: absolute; inset-block-start: 0; inline-size: 100%; block-size: auto;
  animation-duration: inherit; animation-fill-mode: inherit; animation-delay: inherit;
  animation-timing-function: inherit; animation-iteration-count: inherit;
  animation-direction: inherit; animation-play-state: inherit;
  overflow: visible; overflow-clip-margin: 0px;
}
[part~='::view-transition-old']:not([unshown]) { animation-name: -ua-view-transition-fade-out }
[part~='::view-transition-new']:not([unshown]) { animation-name: -ua-view-transition-fade-in }
[part~='::view-transition-old']:not(:only-child, [unshown]) {
  animation-name: -ua-view-transition-fade-out, -ua-mix-blend-mode-plus-lighter;
}
[part~='::view-transition-new']:not(:only-child, [unshown]) {
  animation-name: -ua-view-transition-fade-in, -ua-mix-blend-mode-plus-lighter;
}";

/// How many groups that are not shown are kept
const MOST_UNSHOWN: usize = 64;

/// Pseudo-elements that no transition shows ([`BaseDocument::ensure_unshown_part`])
pub(crate) struct UnshownParts {
    host: NodeId,
    holder: NodeId,
    root: NodeId,
    groups: HashMap<Box<str>, Parts>,
}

/// Why a transition does not go on
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransitionError {
    /// Two elements have this `view-transition-name`
    Duplicate(String),
    /// The viewport is another size than when the page was captured
    Resized,
    /// An element that is shown in it has no box any more
    NotRendered,
}

/// An element with a `view-transition-name`
#[derive(Clone, Debug)]
pub struct NamedElement {
    pub node: NodeId,
    pub name: Box<str>,
    pub classes: Vec<Box<str>>,
    /// The group its group is in
    within: Option<Box<str>>,
}

/// What of an element its group takes over
#[derive(Clone, Debug, PartialEq)]
struct Look {
    /// The size of its border box, in CSS pixels of the root element
    size: Size,
    /// In device pixels
    pixels: Size,
    /// What it paints in, from the corner of its border box, in device pixels
    ink: Rect,
    /// Where its border box is in the viewport
    place: Homography,
    /// How far from the corner of the border box it is painted, in device pixels: a box is on whole
    /// pixels in the viewport, and what is left of its place is in its picture
    shift: Vec2,
    /// How wide its left and top borders are
    borders: Vec2,
    /// What its `::view-transition-group-children()` has of it
    frame: String,
    /// What its group inherits nothing of, and has from it: as declarations
    styles: String,
    backdrop: String,
}

/// An element as it was before the page changed
pub struct CapturedElement {
    pub element: NamedElement,
    look: Look,
    /// What it showed, from the corner of its border box
    pub picture: Arc<[RenderCommand]>,
}

type Parts = [Option<NodeId>; 5];

struct Group {
    name: Box<str>,
    classes: Vec<Box<str>>,
    within: Option<Box<str>>,
    old: Option<(Look, Arc<[RenderCommand]>)>,
    new: Option<NodeId>,
    /// How that looks, once it was followed
    now: Option<Look>,
    /// The nodes of `::view-transition-{group,image-pair,old,new,group-children}()`
    parts: Parts,
}

/// A view transition from when the page was captured
pub struct ViewTransition {
    /// The size of the viewport then
    viewport: (u32, u32),
    groups: Vec<Group>,
    /// The box in the top layer that is as large as the viewport, with `::view-transition` in it,
    /// once it is shown
    holder: Option<NodeId>,
    root: Option<NodeId>,
    /// The elements that are painted in their `::view-transition-new()`
    shown: HashSet<NodeId>,
    hints: HashMap<NodeId, String>,
}

/// What a `::view-transition-old()` or `::view-transition-new()` shows, and how large the border box
/// of that is, in device pixels, and how far from its corner it is painted
pub enum TransitionPicture<'a> {
    Old(&'a Arc<[RenderCommand]>, Size),
    New(NodeId, Size, Vec2),
}

impl BaseDocument {
    /// The elements to capture, in the order they are painted in
    pub fn named_elements(&self) -> Result<Vec<NamedElement>, TransitionError> {
        let mut named = Vec::new();
        let mut names = HashSet::default();
        for node in self.layers_in_paint_order() {
            let Some(element) = self.named(node) else {
                continue;
            };
            if !names.insert(element.name.clone()) {
                return Err(TransitionError::Duplicate(element.name.into()));
            }
            if named.len() < MOST_NAMED {
                named.push(element);
            }
        }
        self.nest(&mut named);
        Ok(named)
    }

    /// Which group each group is in (`view-transition-group`)
    fn nest(&self, named: &mut [NamedElement]) {
        let names: HashMap<NodeId, Box<str>> = named
            .iter()
            .map(|element| (element.node, element.name.clone()))
            .collect();
        let grouping = |node: &Node| {
            let style = node.style();
            style.map(|style| style.groups.view_transition_group().clone())
        };
        let above = |id: NodeId| self.nodes.get(id)?.parent;
        for element in named {
            let own = self.nodes.get(element.node).and_then(grouping);
            let around = || {
                std::iter::successors(above(element.node), |id| above(*id))
                    .filter_map(|id| Some((self.nodes.get(id)?, names.get(&id)?)))
            };
            let holds = |node: &Node| {
                grouping(node).is_some_and(|of| of != ViewTransitionGroup::Keyword("normal"))
            };
            let found = match &own {
                Some(ViewTransitionGroup::Named(name)) => around().find(|(_, of)| *of == name),
                Some(ViewTransitionGroup::Keyword("nearest")) => around().next(),
                _ => around().find(|(node, _)| holds(node)),
            };
            element.within = found.map(|(_, name)| name.clone());
        }
    }

    /// `node` with its name, if it has one and is one box
    fn named(&self, node: NodeId) -> Option<NamedElement> {
        let element = self.nodes.get(node)?;
        let groups = &element.style()?.groups;
        let name = match groups.view_transition_name() {
            ViewTransitionName::None => return None,
            ViewTransitionName::Named(name) => name.clone(),
            ViewTransitionName::MatchElement => {
                format!("-ua-match-element-{}", node.as_u64()).into()
            }
        };
        self.is_one_box(element).then(|| NamedElement {
            node,
            name,
            classes: groups.view_transition_class().0.clone(),
            within: None,
        })
    }

    fn is_one_box(&self, element: &Node) -> bool {
        self.has_box(element.id)
            && !element.is_skipped()
            && self.inline_fragment_rects(element.id).is_none()
            && self.parts_of(element).is_empty()
    }

    /// The stacking contexts, in the order they are painted in
    fn layers_in_paint_order(&self) -> Vec<NodeId> {
        let mut order = Vec::new();
        let mut open: Vec<NodeId> = self
            .try_root_element()
            .map(|root| root.id)
            .into_iter()
            .collect();
        while let Some(id) = open.pop() {
            order.push(id);
            let context = self
                .nodes
                .get(id)
                .and_then(|node| node.stacking_context.as_ref());
            if let Some(context) = context {
                let above = context.pos_z_hoisted_children().rev();
                let layers = above.chain(context.neg_z_hoisted_children().rev());
                open.extend(
                    layers
                        .filter(|layer| !layer.scrollbars)
                        .map(|layer| layer.node_id),
                );
            }
        }
        order
    }

    /// How `node` looks to its group
    fn look_of(&self, node: NodeId) -> Option<Look> {
        let root = self.try_root_element()?;
        let zoom = root.style().map_or(1.0, |s| f64::from(s.effective_zoom()));
        if root.id == node {
            let (width, height) = self.viewport.window_size;
            let scale = self.viewport.scale_f64() * zoom;
            return Some(Look {
                size: Size::new(f64::from(width) / scale, f64::from(height) / scale),
                pixels: Size::new(width.into(), height.into()),
                ink: Rect::new(0.0, 0.0, width.into(), height.into()),
                place: Homography::IDENTITY,
                shift: Vec2::ZERO,
                borders: Vec2::ZERO,
                frame: self.frame_for_group(node),
                styles: self.styles_for_group(node),
                backdrop: self.resolved_style_value(node, "backdrop-filter"),
            });
        }
        let rect = self.get_client_bounding_rect(node)?;
        let (own, mut at) = self.seen_in_parent(node);
        let mut seen = Homography::IDENTITY;
        while let Some(id) = at {
            let (map, above) = self.seen_in_parent(id);
            seen = map * seen;
            at = above;
        }
        let scale = self.viewport.scale_f64();
        let moves = |map: Affine| map.as_coeffs()[..4] == [1.0, 0.0, 0.0, 1.0];
        let (mut onto_pixels, mut shift) = (Vec2::ZERO, Vec2::ZERO);
        if let Some(seen) = seen.as_affine().filter(|seen| moves(*seen)) {
            let at = (seen * Point::new(rect.x, rect.y)).to_vec2() * scale;
            let whole = Vec2::new((at.x + 0.5).floor(), (at.y + 0.5).floor());
            onto_pixels = (whole - at) / scale;
            if own.as_affine().is_some_and(moves) {
                let painted = |at: f64| (at * scale + 0.5).floor() / scale;
                let painted = seen * Point::new(painted(rect.x), painted(rect.y));
                shift = painted.to_vec2() * scale - whole;
            }
        }
        let place = Affine::translate(onto_pixels) * seen * own;
        let place = Affine::scale(1.0 / zoom)
            * place
            * Affine::translate((rect.x, rect.y))
            * Affine::scale(zoom);
        let border = self.nodes[node].final_layout().border;
        Some(Look {
            size: Size::new(rect.width / zoom, rect.height / zoom),
            pixels: Size::new(rect.width, rect.height) * scale,
            ink: self.nodes[node].seen_ink() + shift,
            place,
            shift,
            borders: Vec2::new(border.left.into(), border.top.into()) / zoom,
            frame: self.frame_for_group(node),
            styles: self.styles_for_group(node),
            backdrop: self.resolved_style_value(node, "backdrop-filter"),
        })
    }

    fn styles_for_group(&self, node: NodeId) -> String {
        let mut text = String::new();
        for name in [
            "writing-mode",
            "direction",
            "text-orientation",
            "mix-blend-mode",
            "color-scheme",
        ] {
            let value = self.resolved_style_value(node, name);
            _ = write!(text, "{name}:{value};");
        }
        text
    }

    /// What has the shape of its border for the groups that are in its group
    fn frame_for_group(&self, node: NodeId) -> String {
        let mut text = String::new();
        for name in [
            "border-top-width",
            "border-right-width",
            "border-bottom-width",
            "border-left-width",
            "border-top-left-radius",
            "border-top-right-radius",
            "border-bottom-right-radius",
            "border-bottom-left-radius",
            "corner-top-left-shape",
            "corner-top-right-shape",
            "corner-bottom-right-shape",
            "corner-bottom-left-shape",
        ] {
            let value = self.resolved_style_value(node, name);
            _ = write!(text, "{name}:{value};");
        }
        text
    }

    /// Where the border box of `node` is in the viewport, in CSS pixels, without perspective, and
    /// how far from its corner it is painted there, in device pixels
    pub fn place_in_viewport(&self, node: NodeId) -> Option<(Affine, Vec2)> {
        let look = self.look_of(node)?;
        Some((look.place.without_perspective(), look.shift))
    }

    /// What was captured of `element`: `picture` is what it shows, from the corner of its border
    /// box in device pixels
    pub fn captured(
        &self,
        element: NamedElement,
        picture: Arc<[RenderCommand]>,
    ) -> Option<CapturedElement> {
        let look = self.look_of(element.node)?;
        Some(CapturedElement {
            element,
            look,
            picture,
        })
    }

    /// The page is about to change, from what `old` shows
    pub fn begin_transition(&mut self, old: Vec<CapturedElement>) {
        self.end_transition();
        let groups = old.into_iter().map(|captured| Group {
            name: captured.element.name,
            classes: captured.element.classes,
            within: captured.element.within,
            old: Some((captured.look, captured.picture)),
            new: None,
            now: None,
            parts: [None; 5],
        });
        self.view_transition = Some(Box::new(ViewTransition {
            viewport: self.viewport.window_size,
            groups: groups.collect(),
            holder: None,
            root: None,
            shown: HashSet::default(),
            hints: HashMap::default(),
        }));
    }

    /// The page has changed, and is laid out: shows what was captured, and what there is now
    pub fn show_transition(&mut self) -> Result<(), TransitionError> {
        let named = self.named_elements();
        let Some(mut transition) = self.view_transition.take() else {
            return Ok(());
        };
        if transition.viewport != self.viewport.window_size {
            return Err(TransitionError::Resized);
        }
        for element in named? {
            let known = transition.groups.iter_mut();
            let mut known = known.filter(|group| group.name == element.name);
            match known.next() {
                Some(group) => {
                    group.new = Some(element.node);
                    group.classes = element.classes;
                    group.within = element.within;
                }
                None => transition.groups.push(Group {
                    name: element.name,
                    classes: element.classes,
                    within: element.within,
                    old: None,
                    new: Some(element.node),
                    now: None,
                    parts: [None; 5],
                }),
            }
            transition.shown.insert(element.node);
            let node = &mut self.nodes[element.node];
            node.flags.insert(NodeFlags::SHOWN_IN_TRANSITION);
            if let Some(element) = node.element_data_mut() {
                element.repaint();
            }
        }
        self.build_transition(&mut transition);
        self.view_transition = Some(transition);
        self.follow_transition().map(|_| ())
    }

    fn build_transition(&mut self, transition: &mut ViewTransition) {
        let Some(host) = self.try_root_element().map(|root| root.id) else {
            return;
        };
        self.drop_unshown_parts();
        let tree = self.attach_overlay(host);
        let mut mutator = self.mutate();
        let holder = make_box(&mut mutator, "position:fixed;inset:0;pointer-events:none");
        let root = make_part(&mut mutator, TransitionPseudo::Root, "", &[]);
        let nested = transition.nesting();
        for (at, group) in transition.groups.iter_mut().enumerate() {
            let has = [
                group.old.is_some(),
                group.new.is_some(),
                nested.contains(&Some(at)),
            ];
            group.parts = make_group(&mut mutator, &group.name, &group.classes, has);
        }
        for (group, within) in transition.groups.iter().zip(&nested) {
            let around = within.and_then(|at| transition.groups[at].parts[4]);
            mutator.append_children(around.unwrap_or(root), group.parts[0].as_slice());
        }
        mutator.append_children(holder, &[root]);
        mutator.append_children(tree, &[holder]);
        drop(mutator);
        for group in &transition.groups {
            if let (Some(part), Some((look, _))) = (group.parts[2], &group.old) {
                self.set_content_sizes(part, Some(natural(look.size)));
            }
        }
        transition.root = Some(root);
        transition.holder = Some(holder);
        self.top_layer.push(holder);
        self.set_constructed_sheet(SHEET, STYLE, "", false, None);
        let keyframes = transition.keyframes(|node| self.look_of(node));
        self.set_constructed_sheet(KEYFRAMES, &keyframes, "", false, None);
        self.set_adopted_sheets(Some(host), &[SHEET, KEYFRAMES]);
    }

    /// Has the pseudo-elements that `getComputedStyle` is asked for and that no transition shows
    /// where they have styles all the same: in what is not displayed. Whether they are new, so that
    /// the page is to be laid out again
    pub fn ensure_unshown_part(&mut self, of: TransitionPseudo, name: &str) -> bool {
        let Some(host) = self.try_root_element().map(|root| root.id) else {
            return false;
        };
        let there = |parts: &UnshownParts| parts.host == host && parts.groups.contains_key(name);
        if self.transition_part(of, name).is_some()
            || self.unshown_parts.as_deref().is_some_and(there)
        {
            return false;
        }
        let full = |parts: &UnshownParts| parts.host != host || parts.groups.len() >= MOST_UNSHOWN;
        if self.unshown_parts.as_deref().is_some_and(full) {
            self.drop_unshown_parts();
        }
        let root = match &self.unshown_parts {
            Some(parts) => parts.root,
            None => {
                let shown = self.nodes[host].is_overlaid();
                let tree = match self.nodes[host].shadow_root().filter(|_| shown) {
                    Some(tree) => tree,
                    None => self.attach_overlay(host),
                };
                let mut mutator = self.mutate();
                let holder = make_box(&mut mutator, "display:none");
                let root = make_part(&mut mutator, TransitionPseudo::Root, "", &[]);
                mutator.append_children(holder, &[root]);
                mutator.append_children(tree, &[holder]);
                drop(mutator);
                if !shown {
                    self.set_constructed_sheet(SHEET, STYLE, "", false, None);
                    self.set_adopted_sheets(Some(host), &[SHEET]);
                }
                let groups = HashMap::default();
                self.unshown_parts = Some(Box::new(UnshownParts {
                    host,
                    holder,
                    root,
                    groups,
                }));
                root
            }
        };
        let mut mutator = self.mutate();
        let parts = make_group(&mut mutator, name, &[], [true; 3]);
        for part in parts.into_iter().flatten() {
            mutator.set_attribute(part, unshown_name(), "");
        }
        mutator.append_children(root, parts[0].as_slice());
        drop(mutator);
        if let Some(unshown) = &mut self.unshown_parts {
            unshown.groups.insert(name.into(), parts);
        }
        true
    }

    /// The node [`Self::ensure_unshown_part`] made
    pub fn unshown_part(&self, of: TransitionPseudo, name: &str) -> Option<NodeId> {
        let unshown = self.unshown_parts.as_ref()?;
        match part_index(of) {
            Some(at) => unshown.groups.get(name)?[at],
            None => (of == TransitionPseudo::Root).then_some(unshown.root),
        }
    }

    fn drop_unshown_parts(&mut self) {
        let Some(unshown) = self.unshown_parts.take() else {
            return;
        };
        if self.nodes.contains_key(unshown.holder) {
            self.mutate().remove_and_drop_node(unshown.holder);
        }
        if self.transition_holder().is_none() {
            self.take_overlay(unshown.host);
        }
    }

    fn take_overlay(&mut self, host: NodeId) {
        if self.nodes.contains_key(host) {
            self.set_adopted_sheets(Some(host), &[]);
            self.detach_overlay(host);
        }
    }

    /// After a layout: gives the groups the places and sizes their elements have now. Whether that
    /// changed anything, so that the page is to be laid out again
    pub fn follow_transition(&mut self) -> Result<bool, TransitionError> {
        let Some(mut transition) = self.view_transition.take() else {
            return Ok(false);
        };
        let followed = self.follow(&mut transition);
        self.view_transition = Some(transition);
        followed
    }

    fn follow(&mut self, transition: &mut ViewTransition) -> Result<bool, TransitionError> {
        if transition.root.is_none() {
            return Ok(false);
        }
        if transition.viewport != self.viewport.window_size {
            return Err(TransitionError::Resized);
        }
        let there: HashSet<NodeId> = self.layers_in_paint_order().into_iter().collect();
        let mut changed = false;
        let mut looks = Vec::with_capacity(transition.groups.len());
        for group in &transition.groups {
            let now = match group.new {
                Some(node) => {
                    let element = self.nodes.get(node).filter(|_| there.contains(&node));
                    let whole = element.filter(|element| self.is_one_box(element));
                    let look = whole.and_then(|_| self.look_of(node));
                    Some(look.ok_or(TransitionError::NotRendered)?)
                }
                None => None,
            };
            looks.push(now);
        }
        let nested = transition.nesting();
        // (what is no more stays where it was in its group as that was)
        let around = |at: usize| {
            let within = nested[at]?;
            let old = transition.groups[within].old.as_ref().map(|(look, _)| look);
            match looks[at] {
                Some(_) => looks[within].as_ref().or(old),
                None => old.or(looks[within].as_ref()),
            }
        };
        let hints: Vec<_> = (transition.groups.iter().enumerate())
            .map(|(at, group)| {
                let old = group.old.as_ref().map(|(look, _)| look);
                let look = looks[at].as_ref().or(old)?;
                let both = old.is_some() && looks[at].is_some();
                let named = |of: String| match both {
                    true => format!("animation-name:{};", ident(&of)),
                    false => String::new(),
                };
                let mut group_has = look.declarations(around(at));
                group_has += &named(group.keyframes_name());
                let children_have = look.frame.clone() + &named(group.children_keyframes_name());
                let isolated = String::from(if both { "isolation:isolate" } else { "" });
                Some([(0, group_has), (1, isolated), (4, children_have)])
            })
            .collect();
        for ((group, now), hints) in transition.groups.iter_mut().zip(looks).zip(hints) {
            for (part, hint) in hints.into_iter().flatten() {
                let part = group.parts[part];
                let Some(part) = part.filter(|_| !hint.is_empty()) else {
                    continue;
                };
                if transition.hints.get(&part) != Some(&hint) {
                    transition.hints.insert(part, hint);
                    self.acss_hints_changed(part);
                    changed = true;
                }
            }
            if let (Some(part), Some(look)) = (group.parts[3], &now) {
                let sizes = Some(natural(look.size));
                let was = group.now.as_ref().map(|look| look.ink);
                if self.content_sizes.get(&part).copied() != sizes || was != Some(look.ink) {
                    self.nodes[part].insert_damage(ALL_DAMAGE);
                    changed = true;
                }
                self.set_content_sizes(part, sizes);
            }
            group.now = now;
        }
        Ok(changed)
    }

    /// Takes the transition away: the page is shown as it is
    pub fn end_transition(&mut self) {
        self.drop_unshown_parts();
        let Some(transition) = self.view_transition.take() else {
            return;
        };
        for shown in transition.shown {
            if let Some(node) = self.nodes.get_mut(shown) {
                node.flags.remove(NodeFlags::SHOWN_IN_TRANSITION);
                node.insert_damage(ALL_DAMAGE);
                if let Some(element) = node.element_data_mut() {
                    element.repaint();
                }
            }
        }
        if let Some(holder) = transition.holder {
            self.top_layer.retain(|id| *id != holder);
            let host = self.nodes.get(holder).and_then(|node| node.parent);
            if self.nodes.contains_key(holder) {
                self.mutate().remove_and_drop_node(holder);
            }
            if let Some(host) = host {
                self.take_overlay(host);
            }
            self.drop_constructed_sheet(KEYFRAMES);
        }
    }

    /// Whether the root element matches `:active-view-transition`, and which types it has for
    /// `:active-view-transition-type()`; `None`: there is no transition
    pub fn set_transition_types(&mut self, types: Option<&[String]>) {
        let Some(root) = self.try_root_element() else {
            return;
        };
        let id = root.id;
        let name = |of: &String| format!("{}{of}", acss::VIEW_TRANSITION_TYPE);
        // (`none` and what begins with `-ua-` are there for scripts, and match nothing)
        let can_match = |of: &&String| {
            !(of.eq_ignore_ascii_case("none") || of.to_ascii_lowercase().starts_with("-ua-"))
        };
        let wanted = types.unwrap_or_default().iter().filter(can_match);
        let wanted: Vec<String> = wanted.map(name).collect();
        let states = root.element_data().map(|e| e.custom_states.clone());
        let had = states.into_iter().flatten().map(|state| state.to_string());
        let had: Vec<String> = had
            .filter(|state| state.starts_with(acss::VIEW_TRANSITION_TYPE))
            .collect();
        let active = root
            .element_data()
            .is_some_and(|e| e.element_state.contains(ElementState::VIEW_TRANSITION));
        let mut mutator = self.mutate();
        for gone in had.iter().filter(|state| !wanted.contains(state)) {
            mutator.set_custom_state(id, gone, false);
        }
        for new in &wanted {
            mutator.set_custom_state(id, new, true);
        }
        drop(mutator);
        if active != types.is_some() {
            self.change_state(id, |node| {
                if let Some(element) = node.element_data_mut() {
                    element
                        .element_state
                        .set(ElementState::VIEW_TRANSITION, types.is_some());
                }
            });
        }
    }

    /// What the page is painted on, where its host shows no more through it
    pub fn set_page_base(&mut self, base: Option<acde_scene::peniko::Color>) {
        self.page_base = base;
    }

    pub fn page_base(&self) -> Option<acde_scene::peniko::Color> {
        self.page_base
    }

    /// The box with `::view-transition` in it, over all else, while one is shown
    pub fn transition_holder(&self) -> Option<NodeId> {
        self.view_transition.as_ref()?.holder
    }

    /// The elements that are painted in the transition that is shown, and not in their own places
    pub fn shown_in_transition(&self) -> impl Iterator<Item = NodeId> {
        let shown = self.view_transition.iter().filter(|t| t.root.is_some());
        shown.flat_map(|transition| transition.shown.iter().copied())
    }

    /// The node of the pseudo-element `of` of the group `name`
    pub fn transition_part(&self, of: TransitionPseudo, name: &str) -> Option<NodeId> {
        let transition = self.view_transition.as_ref()?;
        if of == TransitionPseudo::Root {
            return transition.root;
        }
        let at = part_index(of)?;
        let mut groups = transition.groups.iter();
        groups.find(|group| &*group.name == name)?.parts[at]
    }

    /// Which pseudo-element of the root element `node` is, and the name of its group
    pub fn transition_pseudo_of(&self, node: NodeId) -> Option<(TransitionPseudo, &str)> {
        let transition = self.view_transition.as_ref()?;
        if transition.root == Some(node) {
            return Some((TransitionPseudo::Root, ""));
        }
        transition.groups.iter().find_map(|group| {
            let at = group.parts.iter().position(|part| *part == Some(node))?;
            Some((TransitionPseudo::NAMED[at], &*group.name))
        })
    }

    /// All its pseudo-elements, in the order `getAnimations()` has them: the groups, then what is
    /// in each
    pub fn transition_parts(&self) -> impl Iterator<Item = NodeId> {
        self.view_transition.iter().flat_map(|transition| {
            let groups = transition.groups.iter().filter_map(|group| group.parts[0]);
            let inside = (transition.groups.iter()).flat_map(|group| {
                let [_, pair, old, new, children] = group.parts;
                [children, pair, new, old].into_iter().flatten()
            });
            transition.root.into_iter().chain(groups).chain(inside)
        })
    }

    /// What `node` shows, if it is an `::view-transition-old()` or `::view-transition-new()`
    pub fn transition_picture(&self, node: NodeId) -> Option<TransitionPicture<'_>> {
        let transition = self.view_transition.as_ref()?;
        transition.groups.iter().find_map(|group| {
            let [_, _, old, new, _] = group.parts;
            if old == Some(node) {
                let (look, picture) = group.old.as_ref()?;
                return Some(TransitionPicture::Old(picture, look.pixels));
            }
            let shown = group.new.filter(|_| new == Some(node))?;
            let look = self.look_of(shown)?;
            Some(TransitionPicture::New(shown, look.pixels, look.shift))
        })
    }

    /// What the picture in `node` paints in, if it is one, from the corner of the border box, whose
    /// content is in `content`, both in device pixels
    pub(crate) fn ink_of_transition(&self, node: &Node, content: Rect) -> Option<Rect> {
        let transition = self.view_transition.as_ref()?;
        let look = transition.groups.iter().find_map(|group| {
            let old = group.old.as_ref().map(|(look, _)| look);
            let old = old.filter(|_| group.parts[2] == Some(node.id));
            old.or(group
                .now
                .as_ref()
                .filter(|_| group.parts[3] == Some(node.id)))
        })?;
        let (natural, ink) = (look.pixels, look.ink);
        let across = content.width() / natural.width;
        let down = content.height() / natural.height;
        let (across, down) = match *node.style()?.groups.object_fit() {
            ObjectFit::Fill => (across, down),
            // (as large as any of them can make it, wherever it is put)
            _ => (across.max(down).max(1.0), across.max(down).max(1.0)),
        };
        let past = |natural: f64, content: f64| (natural - content).max(0.0);
        let picture = content.inflate(
            past(natural.width * across, content.width()),
            past(natural.height * down, content.height()),
        );
        let ink = Rect::new(
            picture.x0 + ink.x0.min(0.0) * across,
            picture.y0 + ink.y0.min(0.0) * down,
            picture.x1 + past(ink.x1, natural.width) * across,
            picture.y1 + past(ink.y1, natural.height) * down,
        );
        ink.is_finite().then_some(ink)
    }

    /// The presentational hints of `node`, if it is a part of the transition
    pub(crate) fn transition_hints(&self, node: NodeId) -> Option<&str> {
        let transition = self.view_transition.as_ref()?;
        transition.hints.get(&node).map(String::as_str)
    }
}

impl Look {
    /// `around`: how the element of the group it is in looks
    fn declarations(&self, around: Option<&Look>) -> String {
        let Look { size, styles, .. } = self;
        let mut text = format!(
            "width:{}px;height:{}px;transform:{};{styles}",
            size.width,
            size.height,
            self.transform(around)
        );
        if self.backdrop != "none" && !self.backdrop.is_empty() {
            _ = write!(text, "backdrop-filter:{};", self.backdrop);
        }
        text
    }

    /// `place` for a box whose transforms are about its middle
    fn transform(&self, around: Option<&Look>) -> String {
        let middle = (self.size / 2.0).to_vec2();
        let from = around.and_then(|of| (of.place * Affine::translate(of.borders)).inverse());
        let place = from.unwrap_or(Homography::IDENTITY) * self.place;
        let about = Affine::translate(-middle) * place * Affine::translate(middle);
        if let Some(about) = about.as_affine() {
            let [a, b, c, d, e, f] = about.as_coeffs();
            return format!("matrix({a},{b},{c},{d},{e},{f})");
        }
        let [[a, c, e], [b, d, f], [g, h, w]] = about.rows();
        format!("matrix3d({a},{b},0,{g},{c},{d},0,{h},0,0,1,0,{e},{f},0,{w})")
    }
}

/// Where a [`Group`] has the node of `of`
fn part_index(of: TransitionPseudo) -> Option<usize> {
    TransitionPseudo::NAMED
        .iter()
        .position(|named| *named == of)
}

/// What the parts that no transition shows are told by
fn unshown_name() -> QualName {
    QualName::new(None, ns!(), "unshown".into())
}

/// A box of no name, which the page does not hear of
fn make_box(mutator: &mut DocumentMutator<'_>, style: &str) -> NodeId {
    let style = Attribute {
        name: qual_name!("style"),
        value: String::from(style),
    };
    mutator.create_element(
        QualName::new(None, ns!(html), local_name!("div")),
        vec![style],
    )
}

fn make_part(
    mutator: &mut DocumentMutator<'_>,
    of: TransitionPseudo,
    name: &str,
    classes: &[Box<str>],
) -> NodeId {
    let part = Attribute {
        name: qual_name!("part"),
        value: of.part(name, classes),
    };
    let tag = match of {
        TransitionPseudo::Old | TransitionPseudo::New => local_name!("canvas"),
        _ => local_name!("div"),
    };
    mutator.create_element(QualName::new(None, ns!(html), tag), vec![part])
}

/// The nodes of a group in each other, with those of its `old` and `new` pictures and that of the
/// groups in it
fn make_group(
    mutator: &mut DocumentMutator<'_>,
    name: &str,
    classes: &[Box<str>],
    [old, new, nested]: [bool; 3],
) -> Parts {
    let [outer, pair] = [TransitionPseudo::Group, TransitionPseudo::ImagePair]
        .map(|of| make_part(mutator, of, name, classes));
    let [old, new] = [(old, TransitionPseudo::Old), (new, TransitionPseudo::New)]
        .map(|(there, of)| there.then(|| make_part(mutator, of, name, classes)));
    let inside: Vec<NodeId> = old.into_iter().chain(new).collect();
    mutator.append_children(pair, &inside);
    mutator.append_children(outer, &[pair]);
    let children =
        nested.then(|| make_part(mutator, TransitionPseudo::GroupChildren, name, classes));
    mutator.append_children(outer, children.as_slice());
    [Some(outer), Some(pair), old, new, children]
}

impl Group {
    fn keyframes_name(&self) -> String {
        format!("-ua-view-transition-group-anim-{}", self.name)
    }

    fn children_keyframes_name(&self) -> String {
        format!("-ua-view-transition-group-children-anim-{}", self.name)
    }
}

impl ViewTransition {
    /// The index of the group each group is in
    fn nesting(&self) -> Vec<Option<usize>> {
        let at: HashMap<&str, usize> = (self.groups.iter().enumerate())
            .map(|(at, group)| (&*group.name, at))
            .collect();
        let mut nested: Vec<Option<usize>> = vec![None; self.groups.len()];
        for (own, group) in self.groups.iter().enumerate() {
            let within = group
                .within
                .as_deref()
                .and_then(|name| at.get(name).copied());
            // (one from before the page changed, the other from after, they may be in each other)
            let mut around = std::iter::successors(within, |at| nested[*at]);
            if !around.any(|at| at == own) {
                nested[own] = within;
            }
        }
        nested
    }

    /// Each group that was there comes from where its element was
    fn keyframes(&self, look_of: impl Fn(NodeId) -> Option<Look>) -> String {
        let mut text = String::new();
        let nested = self.nesting();
        for (at, group) in self.groups.iter().enumerate() {
            let Some((look, _)) = group.old.as_ref().filter(|_| group.new.is_some()) else {
                continue;
            };
            let around = nested[at].and_then(|within| {
                let group = &self.groups[within];
                let old = group.old.as_ref().map(|(look, _)| look.clone());
                old.or_else(|| look_of(group.new?))
            });
            if group.parts[4].is_some() {
                let name = ident(&group.children_keyframes_name());
                _ = write!(text, "@keyframes {name} {{ from {{ {} }} }}", look.frame);
            }
            _ = write!(
                text,
                "@keyframes {} {{ from {{ width:{}px;height:{}px;transform:{};backdrop-filter:{} }} }}",
                ident(&group.keyframes_name()),
                look.size.width,
                look.size.height,
                look.transform(around.as_ref()),
                match look.backdrop.is_empty() {
                    true => "none",
                    false => &look.backdrop,
                },
            );
        }
        text
    }
}

/// The natural sizes of the picture of a box of `size`
fn natural(size: Size) -> IntrinsicSizes {
    let (width, height) = (size.width as f32, size.height as f32);
    IntrinsicSizes {
        width: Some(width),
        height: Some(height),
        ratio: (width > 0.0 && height > 0.0).then(|| width / height),
    }
}

/// `name` as an identifier of CSS
fn ident(name: &str) -> String {
    ViewTransitionName::Named(name.into()).css()
}
