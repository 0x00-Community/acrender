//! acrender: `content-visibility: auto` (css-contain-2 §4): the contents of an element far off the screen are
//! skipped, neither built nor laid out nor painted, until they are near it.

use std::collections::{HashMap, HashSet};

use acss::ComputedStyle;
use acss::properties::keywords::ContentVisibility;
use acss::values::display::Display;
use kurbo::Rect;
use taffy::Size;

use crate::layout::construct::{ConstructionTask, ConstructionTaskData};
use crate::layout::damage::RestyleDamage;
use crate::layout::replaced::is_replaced_element;
use crate::node::{NodeFlags, TextLayout};
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, Node};

/// How far from the screen what is still laid out may be, in heights and widths of the viewport (as Chrome 159)
const REACH: f64 = 1.5;
/// How often layout runs again for the elements in others that have come near
const ROUNDS: usize = 10;
/// For how many frames one after the other elements that move each other are followed
const FRAMES: u32 = 10;

/// The elements with `content-visibility: auto`, and what is known of them
#[derive(Default)]
pub(crate) struct SkippedContents {
    elements: HashMap<NodeId, Known>,
    /// Those whose contents were left out and are now to be laid out
    uncovered: Vec<NodeId>,
    /// Those whose contents are laid out only because a script asked where something in them is
    forced: Vec<NodeId>,
    changes: Vec<(NodeId, bool)>,
    settled_at: Option<Seen>,
    /// What was used when it was last looked at what is
    used_at: Option<Used>,
    /// In how many frames one after the other elements have changed that only moved for each other
    restless: u32,
    /// The first and the last node of what a script has selected
    selected: Option<[NodeId; 2]>,
    /// The elements with `contain-intrinsic-size: auto`
    remembering: HashSet<NodeId>,
    /// How large the contents of those that had it were when they were last laid out: along their
    /// lines and across, in CSS px
    remembered: HashMap<NodeId, [Option<f32>; 2]>,
}

/// What is known of an element with `content-visibility: auto`
#[derive(Clone, Copy, Default)]
struct Known {
    /// Whether it skips its contents, as the page was last told; none before the first time
    told: Option<bool>,
    /// Whether it was near the screen when it was last looked at where it is
    near: bool,
}

/// What decides which elements skip their contents
#[derive(Clone, PartialEq)]
struct Seen {
    geometry: u64,
    viewport: (u32, u32),
    used: Used,
}

/// What keeps elements from skipping it, wherever it is
#[derive(Clone, PartialEq)]
struct Used {
    focus: Option<NodeId>,
    selection: [Option<NodeId>; 2],
    top_layer: Vec<NodeId>,
}

impl SkippedContents {
    pub(crate) fn removed(&mut self, node: NodeId) {
        self.unwatch(node);
        self.remembering.remove(&node);
    }

    /// `node` has a box with `style`, which keeps no size it remembered for a side that is not `auto`
    fn styled(&mut self, node: NodeId, style: &ComputedStyle) {
        if matches!(style.groups.display(), Display::None) {
            return;
        }
        let Some(known) = self.remembered.get_mut(&node) else {
            return;
        };
        let [mut along, mut across] = [
            style.groups.contain_intrinsic_width().auto,
            style.groups.contain_intrinsic_height().auto,
        ];
        if style.axes.vertical {
            std::mem::swap(&mut along, &mut across);
        }
        known[0] = known[0].filter(|_| along);
        known[1] = known[1].filter(|_| across);
    }

    fn unwatch(&mut self, node: NodeId) {
        if self.elements.remove(&node).is_some() {
            self.changes.retain(|(changed, _)| *changed != node);
        }
    }

    /// How wide and high the contents of `node` were
    pub(crate) fn remembered(&self, node: &Node) -> Size<Option<f32>> {
        let known = self.remembered.get(&node.id).copied();
        let [width, height] = by_axis(node, known.unwrap_or_default());
        Size { width, height }
    }
}

/// What is of the axis along the lines of `node` and of the one across, by its width and height or
/// the other way round
fn by_axis<T>(node: &Node, [a, b]: [T; 2]) -> [T; 2] {
    match node.style().is_some_and(|style| style.axes.vertical) {
        true => [b, a],
        false => [a, b],
    }
}

fn is_auto(style: Option<&ComputedStyle>) -> bool {
    style.is_some_and(|style| *style.groups.content_visibility() == ContentVisibility::Auto)
}

impl Node {
    /// Whether what is in this element is neither built nor laid out: it is skipped, being far from
    /// the screen, and no script has asked for it
    pub fn leaves_contents_out(&self) -> bool {
        self.flags.contains(NodeFlags::IS_FAR_OFF)
            && !self.flags.contains(NodeFlags::IS_LAID_OUT_FAR_OFF)
            && self.skips_contents()
            && !self.element_data().is_some_and(is_replaced_element)
    }

    /// The next box or element around this one, whose skipped contents it would be in
    fn around(&self) -> Option<&Node> {
        self.parent.and_then(|id| self.tree().get(id))
    }
}

impl BaseDocument {
    /// The style of `node` is another one
    pub(crate) fn content_visibility_styled(
        &mut self,
        node: NodeId,
        old: Option<&ComputedStyle>,
        new: Option<&ComputedStyle>,
    ) {
        if let Some(style) = new {
            self.skipped_contents.styled(node, style);
        }
        let remembers = new.is_some_and(|style| {
            style.groups.contain_intrinsic_width().auto
                || style.groups.contain_intrinsic_height().auto
        });
        let has_changed = match remembers {
            true => self.skipped_contents.remembering.insert(node),
            false => self.skipped_contents.remembering.remove(&node),
        };
        if has_changed {
            self.skipped_contents.settled_at = None;
        }
        let is_known = self.skipped_contents.elements.contains_key(&node);
        match (is_known, is_auto(new)) {
            (false, true) => {
                self.skipped_contents
                    .elements
                    .insert(node, Known::default());
                self.skipped_contents.settled_at = None;
                // (what another box is anchored to goes on being laid out)
                let is_far = old.is_none() || !self.kept_by_use().contains(&node);
                self.nodes[node].flags.set(NodeFlags::IS_FAR_OFF, is_far);
                // (what was in it is painted no more, and it may be of another size)
                if old.is_some() {
                    self.nodes[node].insert_damage(RestyleDamage::RELAYOUT);
                }
            }
            (true, false) => {
                self.skipped_contents.unwatch(node);
                let was_far = self.nodes[node].flags.contains(NodeFlags::IS_FAR_OFF);
                self.nodes[node]
                    .flags
                    .remove(NodeFlags::IS_FAR_OFF | NodeFlags::IS_LAID_OUT_FAR_OFF);
                if was_far {
                    self.uncover(node);
                }
            }
            _ => {}
        }
    }

    /// What was left out of `node` is laid out with the next layout: what changed in it since the
    /// last one was not looked at
    fn uncover(&mut self, node: NodeId) {
        self.skipped_contents.uncovered.push(node);
        self.nodes[node].insert_damage(RestyleDamage::RELAYOUT);
        let mut pending = vec![node];
        while let Some(id) = pending.pop() {
            let Some(node) = self.nodes.get_mut(id) else {
                continue;
            };
            node.insert_damage(RestyleDamage::RECALCULATE_OVERFLOW);
            pending.extend(node.children.iter().copied());
            pending.extend(node.anonymous_blocks.iter().copied());
            pending.extend([node.before(), node.after()].into_iter().flatten());
        }
    }

    /// The text of the boxes in the elements that came near is built after all
    pub(crate) fn build_uncovered_text(&mut self) {
        for element in std::mem::take(&mut self.skipped_contents.uncovered) {
            let mut pending = vec![element];
            while let Some(id) = pending.pop() {
                let Some(node) = self.nodes.get_mut(id) else {
                    continue;
                };
                if node.leaves_contents_out() {
                    continue;
                }
                if node.flags.contains(NodeFlags::TEXT_IS_LEFT_OUT) {
                    node.flags.remove(NodeFlags::TEXT_IS_LEFT_OUT);
                    let is_root = node.flags.is_inline_root();
                    let text = (node.element_data_mut())
                        .filter(|_| is_root)
                        .and_then(|element| element.inline_layout_data.take());
                    if let Some(text) = text {
                        self.deferred_construction_nodes.push(ConstructionTask {
                            node_id: id,
                            data: ConstructionTaskData::InlineLayout(text),
                        });
                    }
                }
                pending.extend(self.nodes[id].layout_children.borrow().iter().flatten());
            }
        }
    }

    /// Whether the text of the inline root `node` is not to be built, as it is in something left out
    pub(crate) fn is_left_out(&self, node: NodeId) -> bool {
        if self.skipped_contents.elements.is_empty() {
            return false;
        }
        std::iter::successors(self.nodes.get(node), |node| {
            self.nodes.get(node.layout_parent.get()?)
        })
        .any(Node::leaves_contents_out)
    }

    /// Its text is not built for now; the lines it had are gone, what they were of may be too
    pub(crate) fn leave_text_out(&mut self, task: ConstructionTask) {
        let Some(node) = self.nodes.get_mut(task.node_id) else {
            return;
        };
        node.clear_layout_cache();
        node.flags.insert(NodeFlags::TEXT_IS_LEFT_OUT);
        if let Some(element) = node.element_data_mut() {
            element.inline_layout_data = Some(Box::new(TextLayout::new()));
        }
    }

    /// What is in the skipped elements around `node` is laid out by the next layout, as a script
    /// asks where it is; false when it is laid out already. They stay skipped otherwise
    pub fn lay_out_skipped(&mut self, node: NodeId) -> bool {
        if self.skipped_contents.elements.is_empty() {
            return false;
        }
        let start = self.nodes.get(node).and_then(Node::around);
        let around: Vec<NodeId> = std::iter::successors(start, |node| node.around())
            .filter(|node| node.leaves_contents_out())
            .map(|node| node.id)
            .collect();
        for &element in &around {
            self.nodes[element]
                .flags
                .insert(NodeFlags::IS_LAID_OUT_FAR_OFF);
            self.skipped_contents.forced.push(element);
            self.uncover(element);
        }
        !around.is_empty()
    }

    /// Whether something skips `node` that `other` is not in
    pub(crate) fn is_skipped_apart_from(&self, node: NodeId, other: NodeId) -> bool {
        let skips = |id: NodeId| {
            let start = self.nodes.get(id).and_then(Node::around);
            std::iter::successors(start, |node| node.around())
                .find(|node| node.skips_contents())
                .map(|node| node.id)
        };
        skips(node).is_some_and(|by| {
            !std::iter::successors(self.nodes.get(other), |node| node.around())
                .any(|node| node.id == by)
        })
    }

    /// The elements around `node` do not skip it until it is looked again where they are, as something
    /// is to scroll to it. Whether the page is to be laid out again for it
    pub fn show_skipped(&mut self, node: NodeId) -> bool {
        if self.skipped_contents.elements.is_empty() {
            return false;
        }
        let start = self.nodes.get(node).and_then(Node::around);
        let around = std::iter::successors(start, |node| node.around());
        let changes: Vec<(NodeId, bool)> = around
            .filter(|node| node.flags.contains(NodeFlags::IS_FAR_OFF) && node.skips_contents())
            .map(|node| (node.id, false))
            .collect();
        let relayout = self.change_skipped_contents(&changes);
        self.skipped_contents.settled_at = None;
        relayout
    }

    /// Whether the elements that skip their contents may be others by now
    pub fn skips_unsettled(&self) -> bool {
        let known = &self.skipped_contents;
        let has_any = !known.elements.is_empty()
            || !known.remembering.is_empty()
            || !known.remembered.is_empty();
        has_any && self.skipped_contents.settled_at.as_ref() != Some(&self.seen_now())
    }

    /// Whether something else has the focus or is selected than when it was last looked at it, which
    /// shows in a script at once
    pub fn uses_unsettled(&self) -> bool {
        let known = &self.skipped_contents;
        !known.elements.is_empty() && known.used_at.as_ref() != Some(&self.used_now())
    }

    /// The elements with `content-visibility: auto` that have begun (true) or ceased to skip their
    /// contents since this was asked last
    pub fn take_visibility_changes(&mut self) -> Vec<(NodeId, bool)> {
        std::mem::take(&mut self.skipped_contents.changes)
    }

    fn seen_now(&self) -> Seen {
        Seen {
            geometry: self.nodes.geometry_generation(),
            viewport: self.viewport.window_size,
            used: self.used_now(),
        }
    }

    fn used_now(&self) -> Used {
        Used {
            focus: self.focus_node_id,
            selection: self.selected_ends(),
            top_layer: self.top_layer.clone(),
        }
    }

    /// What has the focus or is selected now is laid out at once, and what had it or was no more
    pub(crate) fn settle_used_contents(&mut self) {
        if self.skipped_contents.elements.is_empty() {
            return;
        }
        let used = Some(self.used_now());
        if self.skipped_contents.used_at == used {
            return;
        }
        self.skipped_contents.used_at = used;
        let kept = self.kept_by_use();
        let decide = |(&id, known): (&NodeId, &Known)| {
            let node = (self.nodes.get(id)).filter(|node| node.flags.is_in_document())?;
            let skips = !(known.near || kept.contains(&id) || self.is_selected_in(node));
            let is_news = known.told.unwrap_or(true) != skips && node.takes_size_containment();
            is_news.then_some((id, skips))
        };
        let elements = &self.skipped_contents.elements;
        let changes: Vec<(NodeId, bool)> = elements.iter().filter_map(decide).collect();
        self.change_skipped_contents(&changes);
    }

    /// Runs the layout again for the elements that came near or are no longer
    pub(crate) fn settle_skipped_contents(&mut self, now: f64) {
        for element in std::mem::take(&mut self.skipped_contents.forced) {
            if let Some(node) = self.nodes.get_mut(element) {
                node.flags.remove(NodeFlags::IS_LAID_OUT_FAR_OFF);
            }
        }
        if self.skips_unsettled() {
            let mut has_changed = false;
            for round in 0..ROUNDS {
                let changed = self.decide_skipped_contents(round > 0);
                self.skipped_contents.settled_at = Some(self.seen_now());
                has_changed |= changed;
                if !changed {
                    break;
                }
                self.resolve_unsettled(now);
            }
            self.look_again(has_changed);
        }
        self.remember_sizes();
    }

    /// Elements that changed moved others, which may be near now: the next frame finds them. Where each
    /// frame changes some, the page may never come to rest, and waits for another reason to be drawn
    fn look_again(&mut self, changed: bool) {
        let restless = match changed {
            true => self.skipped_contents.restless.saturating_add(1),
            false => 0,
        };
        self.skipped_contents.restless = restless;
        if changed && restless <= FRAMES && self.skips_unsettled() {
            self.shell_provider.request_redraw();
        }
    }

    /// Decides anew which elements skip their contents, or only of those it was not decided of yet
    fn decide_skipped_contents(&mut self, only_new: bool) -> bool {
        self.forget_detached();
        let kept = self.kept_by_use();
        let look = |(&id, known): (&NodeId, &Known)| {
            let node = self.nodes.get(id).filter(|node| {
                node.flags.is_in_document()
                    && node.takes_size_containment()
                    && !node.is_skipped()
                    && (known.told.is_none() || !only_new)
            })?;
            let is_near = self.is_near_screen(id);
            let shows = is_near || kept.contains(&id) || self.is_selected_in(node);
            Some((id, is_near, known.told != Some(!shows), !shows))
        };
        let looked: Vec<_> = (self.skipped_contents.elements.iter())
            .filter_map(look)
            .collect();
        for &(id, near, ..) in &looked {
            if let Some(known) = self.skipped_contents.elements.get_mut(&id) {
                known.near = near;
            }
        }
        self.skipped_contents.used_at = Some(self.used_now());
        let news = looked.into_iter().filter(|&(_, _, is_news, _)| is_news);
        let mut changes: Vec<(NodeId, bool)> = news.map(|(id, _, _, skips)| (id, skips)).collect();
        changes.sort_by(|a, b| self.compare_document_order(a.0, b.0));
        self.change_skipped_contents(&changes)
    }

    /// Each of the elements skips its contents from now on, or no longer. Whether the page is to be
    /// laid out again
    fn change_skipped_contents(&mut self, changes: &[(NodeId, bool)]) -> bool {
        let mut relayout = false;
        for &(id, skips) in changes {
            if let Some(known) = self.skipped_contents.elements.get_mut(&id) {
                known.told = Some(skips);
            }
            let was_far = self.nodes[id].flags.contains(NodeFlags::IS_FAR_OFF);
            if was_far == skips {
                continue;
            }
            relayout = true;
            #[cfg(feature = "svg")]
            self.svg_refs.touch(id);
            self.nodes[id].flags.set(NodeFlags::IS_FAR_OFF, skips);
            match skips {
                true => self.nodes[id].insert_damage(RestyleDamage::RELAYOUT),
                false => self.uncover(id),
            }
        }
        self.skipped_contents.changes.extend(changes);
        relayout
    }

    /// An element taken out of the document starts anew when it comes back
    fn forget_detached(&mut self) {
        for (&id, known) in &mut self.skipped_contents.elements {
            if known.told.is_some()
                && let Some(node) =
                    (self.nodes.get_mut(id)).filter(|node| !node.flags.is_in_document())
            {
                *known = Known::default();
                node.flags.insert(NodeFlags::IS_FAR_OFF);
            }
        }
    }

    /// The elements around what has the focus, around those in the top layer and around the anchors
    /// that boxes elsewhere take their places from
    fn kept_by_use(&self) -> HashSet<NodeId> {
        let around = |id: NodeId| {
            std::iter::successors(self.nodes.get(id), |node| node.around()).map(|node| node.id)
        };
        let used = self.focus_node_id.iter().chain(&self.top_layer);
        let mut kept: HashSet<NodeId> = used.flat_map(|&id| around(id)).collect();
        for (of, anchors) in self.anchors_asked() {
            let own: HashSet<NodeId> = around(of).collect();
            let others = anchors.iter().flat_map(|&anchor| around(anchor));
            kept.extend(others.filter(|id| !own.contains(id)));
        }
        kept
    }

    /// What is selected begins in `ends[0]` and ends in `ends[1]`, though its text may not be laid out yet
    pub fn set_selected_ends(&mut self, ends: Option<[NodeId; 2]>) {
        self.skipped_contents.selected = ends;
    }

    fn selected_ends(&self) -> [Option<NodeId>; 2] {
        let laid_out = [&self.text_selection.anchor, &self.text_selection.focus];
        match self.skipped_contents.selected {
            Some(ends) => ends.map(Some),
            None if self.text_selection.is_active() => laid_out.map(|end| end.node_or_parent),
            None => [None; 2],
        }
    }

    /// Whether something in `element`, or all of it, is selected
    fn is_selected_in(&self, element: &Node) -> bool {
        let [Some(a), Some(b)] = self.selected_ends() else {
            return false;
        };
        let holds = |id: NodeId| {
            std::iter::successors(self.nodes.get(id), |node| node.around())
                .any(|node| node.id == element.id)
        };
        let is_after = |id: NodeId| self.compare_document_order(element.id, id).is_gt();
        holds(a) || holds(b) || is_after(a) != is_after(b)
    }

    /// Whether the box `id` shows in the boxes around it and on the screen, each of them larger
    fn is_near_screen(&self, id: NodeId) -> bool {
        let (width, height) = self.page_size();
        let screen = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let reach = [REACH * screen.width(), REACH * screen.height()];
        let grown = |port: Rect| port.inflate(reach[0], reach[1]);
        let Some(at) = self.get_client_bounding_rect(id) else {
            return false;
        };
        let corner = kurbo::Vec2::new(at.x, at.y);
        let place = Rect::new(0.0, 0.0, at.width, at.height);
        // (`overflow-clip-margin` lets what is in it show farther out)
        let place = match self.nodes[id].overflow_clip_rect() {
            Some(shown) => place.union(shown) + corner,
            None => place + corner,
        };
        let shown = self.part_shown(id, place, false, None, grown);
        let screen = grown(screen);
        shown.is_some_and(|shown| {
            shown.x0 <= screen.x1
                && shown.x1 >= screen.x0
                && shown.y0 <= screen.y1
                && shown.y1 >= screen.y0
        })
    }

    /// How large the contents of the elements that remember it are, unless they are skipped now
    /// (css-sizing-4 §5.1)
    fn remember_sizes(&mut self) {
        let known = &self.skipped_contents;
        let ids: HashSet<NodeId> = (known.remembering.iter().chain(known.remembered.keys()))
            .copied()
            .collect();
        let sizes: Vec<(NodeId, [Option<f32>; 2])> = ids
            .into_iter()
            .filter_map(|id| Some((id, self.size_to_remember(id)?)))
            .collect();
        for (id, size) in sizes {
            match size {
                [None, None] => self.skipped_contents.remembered.remove(&id),
                size => self.skipped_contents.remembered.insert(id, size),
            };
        }
    }

    /// The size to remember of `id` from now on; none where the one that is known stays
    fn size_to_remember(&self, id: NodeId) -> Option<[Option<f32>; 2]> {
        let Some(node) = (self.nodes.get(id)).filter(|node| node.flags.is_in_document()) else {
            return Some([None; 2]);
        };
        let style = node.style()?;
        if !node.takes_size_containment() || node.skips_contents() || node.is_skipped() {
            return None;
        }
        let placed_by = match node.is_out_of_flow() {
            true => node.containing_block(),
            false => node.layout_parent.get(),
        };
        let content = node.try_layout_data()?.unrounded_layout.content_box_size();
        let content = [content.width, content.height].map(|side| side / style.effective_zoom());
        // (it is kept along the lines of the box around it and across)
        let size = match placed_by.and_then(|id| self.nodes.get(id)) {
            Some(around) => by_axis(around, content),
            None => content,
        };
        let remembers = [
            style.groups.contain_intrinsic_width().auto,
            style.groups.contain_intrinsic_height().auto,
        ];
        let kept = [0, 1].map(|axis| remembers[axis].then_some(size[axis]));
        Some(by_axis(node, kept))
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    const STYLE: &str = "body { margin: 0; font: 20px/20px Go Mono }
        section { content-visibility: auto; contain-intrinsic-height: 100px }
        p { margin: 0; height: 30px }";

    fn load(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(200, 200, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        test_html::load(&format!("<style>{STYLE}</style>{body}"), config)
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.query_selector(&format!("#{name}")).unwrap().unwrap()
    }

    fn height(doc: &BaseDocument, name: &str) -> f32 {
        doc.nodes[by_id(doc, name)].final_layout().size.height
    }

    fn top(doc: &BaseDocument, name: &str) -> f64 {
        doc.get_client_bounding_rect(by_id(doc, name)).unwrap().y
    }

    fn told(doc: &mut BaseDocument) -> Vec<(NodeId, bool)> {
        doc.take_visibility_changes()
    }

    #[test]
    fn what_is_far_off_is_left_out_until_it_is_near() {
        let page = "<section id=a><p>one</p></section><div style='height: 600px'></div>\
            <section id=b><p id=in>two</p></section>";
        let mut doc = load(page);
        doc.resolve(0.0);
        let (a, b, inner) = (by_id(&doc, "a"), by_id(&doc, "b"), by_id(&doc, "in"));
        assert_eq!([height(&doc, "a"), height(&doc, "b")], [30.0, 100.0]);
        assert_eq!(told(&mut doc), [(a, false), (b, true)]);
        assert!(doc.nodes[inner].is_skipped());
        assert_eq!(height(&doc, "in"), 0.0);

        doc.set_viewport_scroll(crate::Point { x: 0.0, y: 200.0 });
        doc.resolve(0.0);
        assert_eq!([height(&doc, "b"), height(&doc, "in")], [30.0, 30.0]);
        assert_eq!(told(&mut doc), [(b, false)]);
        let text = doc.nodes[inner].element_data().unwrap();
        assert_eq!(text.inline_layout_data.as_ref().unwrap().text, "two");
    }

    #[test]
    fn what_shows_around_the_box_counts() {
        let page = "<style>#b { overflow-clip-margin: 300px }</style>\
            <div style='height: 700px'></div><section id=a></section><section id=b></section>";
        let mut doc = load(page);
        doc.resolve(0.0);
        let [a, b] = ["a", "b"].map(|name| by_id(&doc, name));
        assert!(doc.nodes[a].skips_contents() && !doc.nodes[b].skips_contents());
    }

    #[test]
    fn a_script_finds_what_is_left_out_where_it_would_be() {
        let mut doc = load(
            "<div style='height: 600px'></div>\
            <section id=b><p>two</p><p id=in>three</p></section>",
        );
        doc.resolve(0.0);
        let inner = by_id(&doc, "in");
        assert!(doc.lay_out_skipped(inner));
        doc.resolve_unsettled(0.0);
        assert!(!doc.lay_out_skipped(inner));
        assert_eq!([top(&doc, "in"), top(&doc, "b")], [630.0, 600.0]);
        assert_eq!([height(&doc, "in"), height(&doc, "b")], [30.0, 100.0]);
        assert!(doc.nodes[inner].is_skipped());
    }

    #[test]
    fn a_new_element_is_skipped_until_it_is_decided() {
        let mut doc = load("<section id=a><p>one</p></section>");
        doc.resolve_unsettled(0.0);
        assert_eq!(height(&doc, "a"), 100.0);
        assert!(told(&mut doc).is_empty() && doc.skips_unsettled());
        doc.resolve(0.0);
        assert_eq!(height(&doc, "a"), 30.0);
        assert!(!doc.skips_unsettled());
    }

    #[test]
    fn it_is_as_large_as_it_was() {
        let mut doc = load(
            "<style>section { contain-intrinsic-height: auto 100px }</style>\
            <section id=a><p>one</p></section><div style='height: 900px'></div>",
        );
        doc.resolve(0.0);
        doc.set_viewport_scroll(crate::Point { x: 0.0, y: 700.0 });
        doc.resolve(0.0);
        let a = by_id(&doc, "a");
        assert!(doc.nodes[a].skips_contents());
        assert_eq!(height(&doc, "a"), 30.0);
    }

    #[test]
    fn those_in_others_are_decided_in_the_same_frame() {
        let mut doc = load(
            "<section id=a><section id=b><section id=c><p>one</p></section></section></section>",
        );
        doc.resolve(0.0);
        assert_eq!(height(&doc, "a"), 30.0);
        let [a, b, c] = ["a", "b", "c"].map(|name| by_id(&doc, name));
        assert_eq!(told(&mut doc), [(a, false), (b, false), (c, false)]);
    }

    #[test]
    fn what_changes_in_it_shows_when_it_comes_near() {
        let mut doc = load(
            "<style>.big p { height: 50px; transform: translateX(7px) }</style>\
            <div style='height: 600px'></div><section id=b><p id=in>two</p></section>",
        );
        doc.resolve(0.0);
        let b = by_id(&doc, "b");
        let class = markup5ever::QualName::new(None, markup5ever::ns!(), "class".into());
        doc.mutate().set_attribute(b, class, "big");
        doc.resolve(0.0);
        assert_eq!(height(&doc, "b"), 100.0);
        doc.set_viewport_scroll(crate::Point { x: 0.0, y: 400.0 });
        doc.resolve(0.0);
        assert_eq!(height(&doc, "b"), 50.0);
        assert!(doc.nodes[by_id(&doc, "in")].transform().is_some());
    }

    fn set_class(doc: &mut BaseDocument, id: &str, name: &str) {
        let class = markup5ever::QualName::new(None, markup5ever::ns!(), "class".into());
        let node = by_id(doc, id);
        doc.mutate().set_attribute(node, class, name);
    }

    #[test]
    fn what_is_used_is_laid_out_at_once() {
        let mut doc = load(
            "<div style='height: 600px'></div><section id=b><p id=in tabindex=0>two</p></section>",
        );
        doc.resolve(0.0);
        let (b, inner) = (by_id(&doc, "b"), by_id(&doc, "in"));
        assert!(!doc.uses_unsettled());
        doc.set_selected_ends(Some([inner; 2]));
        assert!(doc.uses_unsettled());
        doc.resolve_unsettled(0.0);
        assert_eq!(height(&doc, "b"), 30.0);
        doc.set_selected_ends(None);
        doc.resolve_unsettled(0.0);
        assert_eq!(height(&doc, "b"), 100.0);
        doc.set_focus_to(inner);
        doc.resolve_unsettled(0.0);
        assert_eq!(height(&doc, "b"), 30.0);
        doc.take_visibility_changes();
        doc.clear_focus();
        doc.resolve(0.0);
        assert_eq!(told(&mut doc), [(b, true)]);
        assert!(!doc.uses_unsettled() && !doc.skips_unsettled());
    }

    #[test]
    fn what_is_scrolled_to_is_laid_out_first() {
        let mut doc = load(
            "<div style='height: 900px'></div>\
            <section id=b><p>one</p><p>two</p><p>three</p><p id=in>four</p></section>\
            <div style='height: 900px'></div>",
        );
        doc.resolve(0.0);
        let inner = by_id(&doc, "in");
        assert!(doc.show_skipped(inner));
        doc.resolve_unsettled(0.0);
        assert!(!doc.show_skipped(inner));
        assert_eq!([top(&doc, "in") as f32, height(&doc, "b")], [990.0, 120.0]);
        doc.resolve(0.0);
        assert_eq!(height(&doc, "b"), 100.0);
    }

    #[test]
    fn a_size_is_remembered_for_the_sides_that_are_auto() {
        let mut doc = load(
            "<style>#a { width: max-content; contain-intrinsic-size: auto 1px auto 2px }
            #a.one { contain-intrinsic-height: 2px } .far { content-visibility: hidden !important }
            #a.none { display: none; contain-intrinsic-size: none }
            #a { content-visibility: visible } p { width: 50px }</style>\
            <section id=a><p></p></section>",
        );
        let size = |doc: &BaseDocument| {
            let size = doc.nodes[by_id(doc, "a")].final_layout().size;
            [size.width, size.height]
        };
        doc.resolve(0.0);
        set_class(&mut doc, "a", "far");
        doc.resolve(0.0);
        assert_eq!(size(&doc), [50.0, 30.0]);
        set_class(&mut doc, "a", "far one");
        doc.resolve_unsettled(0.0);
        assert_eq!(size(&doc), [50.0, 2.0]);
        set_class(&mut doc, "a", "none");
        doc.resolve_unsettled(0.0);
        set_class(&mut doc, "a", "far");
        doc.resolve_unsettled(0.0);
        assert_eq!(size(&doc), [50.0, 2.0]);
    }

    #[test]
    fn what_another_box_is_anchored_to_is_not_skipped() {
        let mut doc = load(
            "<style>#in { anchor-name: --a; width: 40px }
            #box { position: absolute; left: anchor(--a right, 7px); top: 0 }</style>\
            <div style='position: relative'><section id=a><p id=in></p></section>\
            <div id=box>x</div></div><div style='height: 900px'></div>",
        );
        let left = |doc: &BaseDocument| doc.get_client_bounding_rect(by_id(doc, "box")).unwrap().x;
        doc.resolve(0.0);
        assert_eq!(left(&doc), 40.0);
        let a = by_id(&doc, "a");
        doc.set_viewport_scroll(crate::Point { x: 0.0, y: 700.0 });
        doc.resolve(0.0);
        assert!(!doc.nodes[a].skips_contents());
        assert_eq!(left(&doc), 40.0);
    }
}
