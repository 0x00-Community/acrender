//! acrender: boxes that are cut off after some of their content (css-overflow-4 §5.3.1, `line-clamp` and
//! `-webkit-line-clamp`).
//!
//! Such a box can be cut off where it starts, between two lines, and between two blocks that follow
//! each other, in it or in the blocks of its formatting context. All of its content is laid out first,
//! to find these places and to have what is cut off somewhere; then once more without that. For a
//! height (`line-clamp: auto`), the box is measured as cut off at each place, until it is too high.
//! Where its content is lines alone, `layout::inline` cuts them off itself.
use std::cell::{Ref, RefCell};
use std::collections::HashMap;

use acss::properties::keywords::{Continue, Float, WebkitBoxOrient};
use acss::values::display::{Display as AcssDisplay, Inside};
use taffy::{
    AvailableSpace, BlockFormattingContext, BlockItemStyle as _, CoreStyle as _, FloatInsets,
    LayoutInput, LayoutOutput, Line, MaybeMath as _, MaybeResolve as _, OofCandidate,
    RequestedAxis, ResolveOrZero as _, RunMode, Size, TraversePartialTree as _,
};

use super::damage::RestyleDamage;
use super::display::{Display, DisplayInside, DisplayOutside};
use super::inline::Asked;
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};
use crate::{BaseDocument, Node, NodeId};

/// Up to how many places are measured one after the other. Of more, those are measured that halve
/// what is left
const IN_ORDER: usize = 16;

/// What rounding adds to a height that fits another (CSS px)
const SLACK: f32 = 0.05;

/// What a box is cut off after (`max-lines`)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct LineClamp {
    pub lines: Option<usize>,
    /// What fits its height
    pub auto: bool,
}

impl Node {
    /// Whether the box is one that can be cut off, which is a formatting context of its own
    pub(crate) fn is_clamp_container(&self) -> bool {
        let Some(style) = self.style() else {
            return false;
        };
        let display = Display::from_acss(*style.groups.display());
        let applies = match style.groups.r#continue() {
            Continue::Collapse | Continue::Discard => true,
            Continue::WebkitLegacy => {
                let was = style.original_display;
                matches!(
                    was,
                    AcssDisplay::Pair {
                        inside: Inside::WebkitBox,
                        ..
                    }
                ) && *style.groups._webkit_box_orient() == WebkitBoxOrient::Vertical
            }
            _ => return false,
        };
        let holds_blocks = match display.inside() {
            DisplayInside::Flow => display.outside() == DisplayOutside::Block,
            DisplayInside::FlowRoot | DisplayInside::TableCell => true,
            _ => false,
        };
        applies
            && holds_blocks
            && !self.flags.is_table_root()
            && !self.is_multicol()
            && self.element_data().is_some_and(|element| {
                !super::replaced::is_replaced_element(element)
                    && !matches!(
                        &*element.name.local,
                        "input" | "select" | "textarea" | "fieldset"
                    )
            })
    }

    /// Whether its last line is cut for the mark as `text-overflow` cuts one (`-webkit-line-clamp`, as in Chrome 159)
    pub(crate) fn has_legacy_clamp(&self) -> bool {
        let style = self.style();
        style.is_some_and(|style| *style.groups.r#continue() == Continue::WebkitLegacy)
    }

    /// What it is cut off after, if it may be
    pub(crate) fn line_clamp(&self) -> Option<LineClamp> {
        let max = self.style()?.groups.max_lines();
        let lines = max.count.and_then(|count| usize::try_from(count).ok());
        let clamp = LineClamp {
            lines: lines.filter(|&lines| lines > 0),
            auto: max.auto,
        };
        ((clamp.auto || clamp.lines.is_some()) && self.is_clamp_container()).then_some(clamp)
    }
}

/// A box whose content is laid out at the moment, all of it or not
#[derive(Debug)]
pub(crate) struct ClampFlow {
    container: NodeId,
    /// The children that are laid out of the boxes with others that are cut off
    kept: Vec<(NodeId, RefCell<Vec<NodeId>>)>,
    /// The boxes that come out different than with all of their content
    touched: Vec<NodeId>,
    /// The inline root whose lines are cut off or have a mark
    lines: Option<(NodeId, Asked)>,
    /// The container is measured: it is as high as its content
    measured: bool,
    /// The boxes out of flow in the boxes that are cut off, as they are placed with all their content
    candidates: Vec<(NodeId, Vec<OofCandidate>)>,
    /// These are being found
    finds: bool,
}

/// A place where a box may be cut off
#[derive(Clone, Copy, Debug)]
struct Place {
    at: At,
    /// The line right before it
    line: Option<(NodeId, usize)>,
    /// How many lines are before it
    above: usize,
}

#[derive(Clone, Copy, Debug)]
enum At {
    /// After a line of this inline root
    Line(NodeId),
    /// In this box, after this child (`None` before any)
    After(NodeId, Option<NodeId>),
}

/// The places in a box
#[derive(Default)]
struct Places {
    all: Vec<Place>,
    lines: usize,
    /// The floats in its formatting context
    floats: Vec<NodeId>,
}

/// What comes last in a box
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Last {
    Nothing,
    Line(NodeId, usize),
    Other,
}

/// How far a side of what shows of a float is that nothing cuts (CSS px)
const FAR: f64 = 100_000.0;

/// The floats in the boxes that can be cut off: they show down to the end of the content there
#[derive(Default)]
pub(crate) struct FloatCuts {
    floats: HashMap<NodeId, Box<[NodeId]>>,
    /// Those that are cut
    cut: Vec<NodeId>,
}

impl FloatCuts {
    pub(super) fn set(&mut self, container: NodeId, floats: &[NodeId]) {
        match floats.is_empty() {
            true => self.floats.remove(&container),
            false => self.floats.insert(container, floats.into()),
        };
    }
}

impl Node {
    /// What of the box, a float, shows in one around it that can be cut off (CSS px from its border
    /// box, before its own transform)
    pub fn cut_to(&self) -> Option<kurbo::Rect> {
        self.try_layout_data()?.cut_to.as_deref().copied()
    }

    /// Whether `(x, y)`, from its border box and before its own transform, is in what of it doesn't
    /// show
    pub(crate) fn is_cut_at(&self, x: f32, y: f32) -> bool {
        (self.cut_to()).is_some_and(|shown| !shown.contains((f64::from(x), f64::from(y))))
    }
}

impl BaseDocument {
    /// Finds what shows of the floats in the boxes that can be cut off, now that these are placed
    pub(crate) fn cut_floats(&mut self) {
        let mut cuts = std::mem::take(&mut self.float_cuts);
        if cuts.floats.is_empty() && cuts.cut.is_empty() {
            return;
        }
        (cuts.floats).retain(|id, _| self.nodes.get(*id).is_some_and(Node::is_clamp_container));
        let mut shown = Vec::new();
        for (container, floats) in &cuts.floats {
            let floats = floats.iter().copied();
            shown.extend(floats.filter_map(|id| Some((id, self.shown_of(id, *container)?))));
        }
        let before = std::mem::replace(&mut cuts.cut, shown.iter().map(|(id, _)| *id).collect());
        let gone = before.into_iter().filter(|id| !cuts.cut.contains(id));
        let gone: Vec<_> = gone.map(|id| (id, None)).collect();
        let shown = shown.into_iter().map(|(id, shown)| (id, Some(shown)));
        for (id, shown) in gone.into_iter().chain(shown) {
            let Some(node) = self.nodes.get_mut(id) else {
                continue;
            };
            if node.cut_to() == shown {
                continue;
            }
            node.layout_data_mut().cut_to = shown.map(Box::new);
            if let Some(element) = node.element_data_mut() {
                element.repaint();
            }
            // what the boxes around it hold is another area now
            let mut current = Some(id);
            while let Some(node) = current.and_then(|id| self.nodes.get_mut(id)) {
                node.layout_data_mut().laid_out = true;
                current = node.layout_parent.get();
            }
        }
        self.float_cuts = cuts;
    }

    /// What shows of the float `id` in `container`
    fn shown_of(&self, id: NodeId, container: NodeId) -> Option<kurbo::Rect> {
        let around = self.nodes.get(container)?;
        let mut at = kurbo::Vec2::ZERO;
        let mut current = id;
        while current != container {
            let node = self.nodes.get(current)?;
            let location = node.final_layout().location;
            at += kurbo::Vec2::new(location.x.into(), location.y.into());
            current = node.layout_parent.get()?;
        }
        let layout = around.final_layout();
        let inside = layout.border + layout.padding;
        let (width, height) = (layout.size.width, layout.size.height);
        let mut shown = kurbo::Rect::new(-FAR, -FAR, FAR, FAR);
        match around.style()?.writing_axes() {
            axes if !axes.vertical => shown.y1 = (height - inside.bottom).into(),
            axes if axes.vertical_lr => shown.x1 = (width - inside.right).into(),
            _ => shown.x0 = inside.left.into(),
        }
        Some(shown - at)
    }

    /// Whether the box is cut off by the one around it
    pub(crate) fn is_suppressed(&self, node: NodeId) -> bool {
        let data = self.nodes.get(node).and_then(Node::try_layout_data);
        data.is_some_and(|data| data.suppressed_by.is_some())
    }

    /// Whether the box or one it is placed in is cut off: a box out of flow shows when the one it is
    /// placed by does
    pub(crate) fn is_in_suppressed(&self, node: NodeId) -> bool {
        let up = |id: &NodeId| self.nodes.get(*id)?.containing_block();
        std::iter::successors(Some(node), up).any(|id| self.is_suppressed(id))
    }

    /// `boxes` are more of what `by` cuts off
    pub(crate) fn suppress_more(&mut self, by: NodeId, boxes: Vec<NodeId>) {
        if boxes.is_empty() {
            return;
        }
        let before = self.nodes[by].layout_data_mut().suppresses.as_deref();
        let all = before.unwrap_or_default().iter().copied();
        let all = all.chain(boxes).collect();
        self.suppress(by, all);
    }

    /// `boxes` are what `by` cuts off now
    pub(crate) fn suppress(&mut self, by: NodeId, boxes: Vec<NodeId>) {
        let data = self.nodes[by].layout_data_mut();
        if boxes.is_empty() && data.suppresses.is_none() {
            return;
        }
        let before = data.suppresses.take().unwrap_or_default();
        data.suppresses = (!boxes.is_empty()).then(|| boxes.clone().into());
        let mut changed = Vec::new();
        for &node in &before {
            if boxes.contains(&node) {
                continue;
            }
            let data = self.nodes.get_mut(node).map(|node| node.layout_data_mut());
            if let Some(data) = data.filter(|data| data.suppressed_by == Some(by)) {
                data.suppressed_by = None;
                changed.push(node);
            }
        }
        for node in boxes {
            let data = self.nodes[node].layout_data_mut();
            if data.suppressed_by.replace(by).is_none() {
                changed.push(node);
            }
        }
        for node in changed {
            let mut current = Some(node);
            while let Some(node) = current.and_then(|id| self.nodes.get_mut(id)) {
                node.insert_damage(RestyleDamage::REBUILD_STACKING_CONTEXT);
                current = node.layout_parent.get();
            }
        }
    }
}

impl LayoutPassState<'_> {
    fn clamp_flow(&self) -> Option<&ClampFlow> {
        self.clamp_flows.last()
    }

    /// Whether the container is measured as high as its content
    pub(super) fn is_measured_as_cut_off(&self, node: NodeId) -> bool {
        (self.clamp_flow()).is_some_and(|flow| flow.measured && flow.container == node)
    }

    /// Whether the box is laid out without some of its content, which no cache is to know of
    pub(super) fn is_cut_off(&self, node: NodeId) -> bool {
        (self.clamp_flows.iter()).any(|flow| flow.touched.contains(&node))
    }

    /// The children of `node` that are laid out, when some are cut off
    pub(super) fn children_kept(&self, node: NodeId) -> Option<Ref<'_, [NodeId]>> {
        let kept = &self.clamp_flow()?.kept;
        let (_, children) = kept.iter().find(|(id, _)| *id == node)?;
        Some(Ref::map(children.borrow(), Vec::as_slice))
    }

    /// Where the inline root `node` is cut off by a box around it
    pub(super) fn asked_cut_around(&self, node: NodeId) -> Option<Asked> {
        let (root, asked) = self.clamp_flow()?.lines?;
        (root == node).then_some(asked)
    }

    /// Lays out the content of `node`, as much of it as shows
    pub(super) fn compute_clamped_blocks(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let id = dom_node_id(node_id);
        if inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
            return self.compute_blocks(node_id, inputs, None);
        }
        let performed = LayoutInput {
            run_mode: RunMode::PerformLayout,
            axis: RequestedAxis::Both,
            ..inputs
        };
        // (measuring moves what is in it: see `LayoutData::disturbed`)
        self.disturbances += 1;
        let flow = |touched: Vec<NodeId>| ClampFlow {
            container: id,
            kept: Vec::new(),
            touched,
            lines: None,
            measured: false,
            candidates: Vec::new(),
            finds: true,
        };
        self.clamp_flows.push(flow(vec![id]));
        let whole = self.compute_blocks(node_id, performed, None);
        let mut found = self.end_clamp_flow().candidates;

        let mut places = Places::default();
        places.all.push(Place {
            at: At::After(id, None),
            line: None,
            above: 0,
        });
        self.places_in(id, &mut places);
        self.float_cuts.set(id, &places.floats);
        let clamp = self.nodes[id].line_clamp();
        let lines = clamp.and_then(|clamp| clamp.lines);
        let after_lines = lines.and_then(|lines| {
            let is_after = |place: &Place| place.above >= lines;
            places.all.iter().position(is_after)
        });
        let sizes = self.sizes_of(node_id, inputs);
        let width = whole.size.width;
        let mut is_measured = false;
        let mut measure = |tree: &mut Self, place: Option<&Place>| {
            is_measured = true;
            tree.height_until(node_id, performed, width, place)
        };
        let fits = |height: f32| height <= sizes.limit + SLACK;
        let is_limited = clamp.is_some_and(|clamp| clamp.auto) && sizes.limit.is_finite();
        let by_height = if is_limited && !fits(measure(self, None)) {
            let among = after_lines.map_or(places.all.len(), |last| last + 1);
            let mut among = &places.all[..among];
            let mut skipped = 0;
            while among.len() > IN_ORDER {
                let middle = among.len() / 2;
                match fits(measure(self, Some(&among[middle]))) {
                    true => {
                        skipped += middle;
                        among = &among[middle..];
                    }
                    false => among = &among[..middle],
                }
            }
            let count = (among.iter())
                .take_while(|place| fits(measure(self, Some(place))))
                .count();
            Some((skipped + count).saturating_sub(1))
        } else {
            None
        };
        let chosen = by_height.or(after_lines).map(|at| places.all[at]);

        // (floats make the container no higher)
        let known = inputs.known_dimensions.height.or(sizes.height);
        let height = match known.is_none() && !places.floats.is_empty() {
            true => Some(measure(self, chosen.as_ref()).maybe_clamp(sizes.min, sizes.max)),
            false => None,
        };
        let mut last = LayoutInput {
            known_dimensions: Size {
                height: inputs.known_dimensions.height.or(height),
                ..inputs.known_dimensions
            },
            ..performed
        };
        last.known_dimensions_are_definite.height &= inputs.known_dimensions.height.is_some();

        let Some(place) = chosen else {
            self.suppress(id, Vec::new());
            if !is_measured && height.is_none() {
                return whole;
            }
            return self.compute_blocks(node_id, last, None);
        };
        let mut cut = self.cut_at(id, &place);
        // What is cut off is where it is with all of the content
        if is_measured || cut.touched.len() > 1 {
            self.clamp_flows.push(flow(cut.touched.clone()));
            self.compute_blocks(node_id, performed, None);
            found = self.end_clamp_flow().candidates;
        }
        let suppressed = self.suppressed_by(&cut);
        cut.candidates = found;
        self.clamp_flows.push(cut);
        let mut output = self.compute_blocks(node_id, last, None);
        self.end_clamp_flow();
        self.suppress(id, suppressed);
        if self.nodes[id].is_scroll_container() {
            // What is cut off is scrolled to in the box itself
            let shown = output.scrollable_overflow_rect;
            let all = shown.rect().union(whole.scrollable_overflow_rect.rect());
            output.scrollable_overflow_rect =
                taffy::ScrollableOverflow::new(all, shown.is_reversed());
        }
        output
    }

    /// Ends the last flow: what it touched is laid out again when it is asked for
    fn end_clamp_flow(&mut self) -> ClampFlow {
        let flow = self.clamp_flows.pop();
        let Some(flow) = flow else {
            unreachable!("a flow that was started is ended once");
        };
        for &node in &flow.touched {
            if node != flow.container {
                self.nodes[node].layout_data_mut().disturbed = true;
            }
        }
        flow
    }

    /// How high (border box) the container is, `width` wide, with what comes before `place` alone,
    /// or all of its content
    fn height_until(
        &mut self,
        node_id: taffy::NodeId,
        inputs: LayoutInput,
        width: f32,
        place: Option<&Place>,
    ) -> f32 {
        let id = dom_node_id(node_id);
        let mut flow = match place {
            Some(place) => self.cut_at(id, place),
            None => ClampFlow {
                container: id,
                kept: Vec::new(),
                touched: vec![id],
                lines: None,
                measured: false,
                candidates: Vec::new(),
                finds: false,
            },
        };
        flow.measured = true;
        self.clamp_flows.push(flow);
        let inputs = LayoutInput {
            known_dimensions: Size {
                width: Some(width),
                height: None,
            },
            available_space: Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
            run_mode: RunMode::ComputeSize,
            axis: RequestedAxis::Both,
            ..inputs
        };
        // (floats add to the height of the root of a formatting context alone)
        let mut context = BlockFormattingContext::new();
        let mut root = context.root_block_context();
        #[cfg(feature = "floats")]
        root.set_width(width);
        let mut inside = root.sub_context(0.0, FloatInsets::ZERO);
        let output = self.compute_blocks(node_id, inputs, Some(&mut inside));
        self.end_clamp_flow();
        output.size.height
    }

    /// Finds the places in `node`, a box of the formatting context that is laid out
    fn places_in(&self, id: NodeId, places: &mut Places) -> Last {
        let node = &self.nodes[id];
        if node.flags.is_inline_root() {
            let text = node.element_data();
            let Some(text) = text.and_then(|element| element.inline_layout_data.as_deref()) else {
                return Last::Nothing;
            };
            let floats = (text.layout.floated_boxes())
                .filter(|ibox| crate::node::InlineEdge::of(ibox.id).is_none())
                .map(|ibox| NodeId::from_u64(ibox.id));
            places.floats.extend(floats.filter(|id| self.is_float(*id)));
            let count = match text.has_lines() {
                true => text.layout.len() - usize::from(text.ends_with_no_line()),
                false => return Last::Nothing,
            };
            places.all.extend((1..count).map(|line| Place {
                at: At::Line(id),
                line: Some((id, line)),
                above: places.lines + line,
            }));
            places.lines += count;
            return Last::Line(id, count);
        }
        let mut last = Last::Nothing;
        let mut before = None;
        for child in self.child_ids(taffy_node_id(id)) {
            let child = dom_node_id(child);
            if self.is_float(child) {
                places.floats.push(child);
                continue;
            }
            if !self.is_in_flow(child) {
                continue;
            }
            let (found, above) = (places.all.len(), places.lines);
            let in_child = match self.is_in_flow_of_parent(child) {
                true => crate::with_stack(|| self.places_in(child, places)),
                false => Last::Other,
            };
            let is_empty = in_child == Last::Nothing;
            if is_empty && self.nodes[child].is_anonymous() {
                continue;
            }
            if let Some(before) = before {
                let place = Place {
                    at: At::After(id, Some(before)),
                    line: match last {
                        Last::Line(root, line) => Some((root, line)),
                        _ => None,
                    },
                    above,
                };
                places.all.insert(found, place);
            }
            before = Some(child);
            last = if is_empty { Last::Other } else { in_child };
        }
        last
    }

    fn is_float(&self, id: NodeId) -> bool {
        let node = &self.nodes[id];
        !node.is_out_of_flow()
            && (node.style()).is_some_and(|style| *style.groups.float() != Float::None)
    }

    pub(super) fn is_in_flow(&self, id: NodeId) -> bool {
        let node = &self.nodes[id];
        !node.is_out_of_flow()
            && !self.is_float(id)
            && node.taffy_display() != taffy::Display::None
            && !matches!(node.data, crate::NodeData::Text(_))
    }

    /// Whether the content of `id`, which is in the flow, is in the formatting context around it, as
    /// Taffy has it
    pub(super) fn is_in_flow_of_parent(&self, id: NodeId) -> bool {
        let style = self.child_layout_style(&self.nodes[id]);
        let overflow = style.overflow();
        style.is_block()
            && !style.is_table()
            && !style.is_replaced()
            && !overflow.x.is_scroll_container()
            && !overflow.y.is_scroll_container()
            && !style.contain().establishes_independent_formatting_context()
            && taffy::BlockItemStyle::align_content(&style).keyword()
                == taffy::AlignContentKeyword::Normal
    }

    /// The layout of `container` without what comes after `place`
    fn cut_at(&self, container: NodeId, place: &Place) -> ClampFlow {
        let up = |id: &NodeId| {
            let parent = self.nodes[*id].layout_parent.get();
            parent.filter(|_| *id != container)
        };
        let (inner, mut child) = match place.at {
            At::Line(root) => (up(&root), Some(root)),
            At::After(parent, child) => (Some(parent), child),
        };
        let mut kept = Vec::new();
        for parent in std::iter::successors(inner, up) {
            let children = self.child_ids(taffy_node_id(parent)).map(dom_node_id);
            let mut children: Vec<NodeId> = children.collect();
            let count = child.map_or(0, |child| {
                let at = children.iter().position(|id| *id == child);
                at.map_or(0, |at| at + 1)
            });
            children.truncate(count);
            kept.push((parent, RefCell::new(children)));
            child = Some(parent);
        }
        let lines = place.line.map(|(root, line)| {
            let asked = Asked {
                lines: Some(line),
                height: None,
                goes_on: true,
                is_legacy: self.nodes[container].has_legacy_clamp(),
            };
            (root, asked)
        });
        let mut touched: Vec<NodeId> = kept.iter().map(|(id, _)| *id).collect();
        for node in std::iter::successors(lines.map(|(root, _)| root), up) {
            if !touched.contains(&node) {
                touched.push(node);
            }
        }
        ClampFlow {
            container,
            kept,
            touched,
            lines,
            measured: false,
            candidates: Vec::new(),
            finds: false,
        }
    }

    /// The boxes in the flow and the floats that are cut off
    fn suppressed_by(&self, cut: &ClampFlow) -> Vec<NodeId> {
        let mut all = Vec::new();
        for (parent, kept) in &cut.kept {
            let children = self.child_ids(taffy_node_id(*parent)).map(dom_node_id);
            let behind = children.skip(kept.borrow().len());
            all.extend(behind.filter(|id| self.is_float(*id) || self.is_in_flow(*id)));
        }
        all
    }

    /// The boxes out of flow in the content of `id`, which was just laid out: they are remembered, or
    /// those come in that are in what is cut off
    pub(super) fn note_candidates(&mut self, id: NodeId, output: &mut LayoutOutput) {
        let Some(flow) = self.clamp_flows.last_mut() else {
            return;
        };
        if flow.finds {
            if flow.touched.contains(&id) {
                let candidates = output.oof_candidates.as_slice().to_vec();
                flow.candidates.push((id, candidates));
            }
            return;
        }
        if flow.measured {
            return;
        }
        let candidates = std::mem::take(&mut flow.candidates);
        let kept = flow.kept.iter().find(|(node, _)| *node == id);
        let (Some((_, kept)), Some((_, found))) =
            (kept, candidates.iter().rfind(|(node, _)| *node == id))
        else {
            flow.candidates = candidates;
            return;
        };
        let kept = kept.borrow().clone();
        let is_cut_off = |candidate: &&OofCandidate| {
            let up = |node: &NodeId| self.nodes[*node].layout_parent.get();
            let mut around = std::iter::successors(Some(dom_node_id(candidate.node)), up);
            let child = around.find(|node| up(node) == Some(id));
            child.is_some_and(|child| !kept.contains(&child))
        };
        for candidate in found.iter().filter(is_cut_off) {
            output.oof_candidates.push(*candidate);
        }
        if let Some(flow) = self.clamp_flows.last_mut() {
            flow.candidates = candidates;
        }
    }

    /// The heights `inputs` and its style have for the box (border box)
    fn sizes_of(&self, node_id: taffy::NodeId, inputs: LayoutInput) -> Heights {
        use taffy::LayoutPartialTree as _;
        let style = self.get_core_container_style(node_id);
        let parent = inputs.parent_size;
        let around = (style.padding()).resolve_or_zero(parent.width, resolve_calc_value)
            + (style.border()).resolve_or_zero(parent.width, resolve_calc_value);
        let around = around.sum_axes().height;
        let more = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => around,
            taffy::BoxSizing::BorderBox => 0.0,
        };
        let is_styled = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let resolved =
            |height: Option<f32>| height.filter(|_| is_styled).map(|height| height + more);
        let (min, max) = (
            resolved((style.min_size().height).maybe_resolve(parent.height, resolve_calc_value)),
            resolved((style.max_size().height).maybe_resolve(parent.height, resolve_calc_value)),
        );
        let height =
            resolved((style.size().height).maybe_resolve(parent.height, resolve_calc_value))
                .maybe_clamp(min, max);
        let limit = (inputs.known_dimensions.height)
            .or(height)
            .unwrap_or_else(|| f32::INFINITY.maybe_clamp(min, max));
        Heights {
            height,
            min,
            max,
            limit: limit.max(around),
        }
    }
}

struct Heights {
    height: Option<f32>,
    min: Option<f32>,
    max: Option<f32>,
    /// How high the box would be if its content had no end
    limit: f32,
}

#[cfg(test)]
mod tests {
    use crate::layout::damage::RestyleDamage;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, qual_name, test_html};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_font_ctx()),
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let html = format!(
            "<style>body, p {{ margin: 0; font: 20px/40px monospace }} #c {{ width: 125px }} \
             i {{ float: left; width: 20px }}</style>{html}"
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// How high `#c` is, and which of the elements in `ids` it cuts off
    fn cut(doc: &BaseDocument, ids: &str) -> String {
        let id = |id: &str| doc.get_element_by_id(id).unwrap();
        let height = doc.nodes[id("c")].final_layout().size.height;
        let cut = ids.split(' ').filter(|name| doc.is_in_suppressed(id(name)));
        format!("{height} {}", cut.collect::<Vec<_>>().join(" "))
    }

    fn cut_with(css: &str, content: &str, ids: &str) -> String {
        cut(
            &load(&format!("<div id=c style='{css}'>{content}</div>")),
            ids,
        )
    }

    #[test]
    fn blocks_are_cut_off_after_the_lines_of_all_of_them() {
        let content = "<p id=p>abcd efgh ikln<p id=q>orst uxab<p id=r>abcd";
        assert_eq!(cut_with("line-clamp: 1", content, "p q r"), "40 q r");
        assert_eq!(cut_with("line-clamp: 2", content, "p q r"), "80 q r");
        assert_eq!(cut_with("line-clamp: 3", content, "p q r"), "120 r");
        assert_eq!(cut_with("line-clamp: 4", content, "p q r"), "160 ");
        assert_eq!(
            cut_with("line-clamp: auto; max-height: 100px", content, "p q r"),
            "80 q r"
        );
        assert_eq!(
            cut_with("line-clamp: auto; height: 130px", content, "p q r"),
            "130 r"
        );
        assert_eq!(cut_with("line-clamp: auto", content, "p q r"), "160 ");
    }

    #[test]
    fn boxes_of_their_own_are_not_counted_and_not_cut_in_two() {
        let content = "<p id=p>abcd<div id=q style='overflow: hidden'>ab<br>cd<br>ef</div><p id=r>gh<p id=s>ik";
        assert_eq!(cut_with("line-clamp: 2", content, "p q r s"), "200 s");
        let css = "line-clamp: auto; max-height: 150px";
        assert_eq!(cut_with(css, content, "p q r s"), "40 q r s");
    }

    #[test]
    fn margins_at_the_place_of_the_cut_are_as_at_the_end() {
        let content = "<p id=p style='margin: 10px 0'>abcd<p id=q style='margin: 20px 0'>abcd";
        assert_eq!(cut_with("line-clamp: 1", content, "p q"), "60 q");
        let css = "line-clamp: auto; max-height: 70px";
        assert_eq!(cut_with(css, content, "p q"), "60 q");
        assert_eq!(
            cut_with("line-clamp: auto; max-height: 50px", content, "p q"),
            "0 p q"
        );
    }

    #[test]
    fn a_box_out_of_flow_shows_when_the_one_it_is_placed_by_does() {
        let content = "<p id=p>ab<p id=q>cd<b id=a style='position: absolute'></b>\
                       <p id=r style='position: relative'>ef<b id=b style='position: absolute'></b>";
        assert_eq!(cut_with("line-clamp: 1", content, "p q r a b"), "40 q r b");
        let content = "<p id=p>ab<br>cd <u id=u style='position: relative'>ef<b id=b style='position: absolute'></b></u>\
                       <u style='position: relative'><b id=a style='position: absolute'></b>ef ik ln</u>";
        assert_eq!(cut_with("line-clamp: 2", content, "p b a"), "80 ");
        assert_eq!(cut_with("line-clamp: 1", content, "p b a"), "40 b a");
    }

    /// Pages find out by its scroll height whether a box is cut off
    #[test]
    fn a_box_scrolls_over_what_is_cut_off_of_it() {
        let text = "abcd efgh ikln orst uxab abcd";
        let blocks = "<p>abcd efgh ikln<p>orst";
        let legacy = "display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2";
        let cases = [
            ("line-clamp: 2; overflow: hidden", text, [40.0, 0.0]),
            ("line-clamp: 2; overflow: auto", text, [40.0, 0.0]),
            ("line-clamp: 1; overflow: hidden", text, [80.0, 0.0]),
            ("line-clamp: 3; overflow: hidden", text, [0.0, 0.0]),
            (
                "line-clamp: 2; overflow: hidden; padding: 7px",
                text,
                [40.0, 0.0],
            ),
            (
                "line-clamp: 2; overflow: hidden; height: 50px",
                text,
                [70.0, 0.0],
            ),
            (
                "line-clamp: auto; overflow: hidden; height: 90px",
                text,
                [30.0, 0.0],
            ),
            ("line-clamp: 1; overflow: hidden", blocks, [80.0, 0.0]),
            ("line-clamp: 1", text, [0.0, 0.0]),
            ("line-clamp: 1", blocks, [0.0, 0.0]),
            (&format!("{legacy}; overflow: hidden"), text, [40.0, 0.0]),
        ];
        for (style, content, expected) in cases {
            let doc = load(&format!(
                "<div id=o style='display: flow-root; overflow: hidden'>\
                 <div id=c style='{style}'>{content}</div></div>"
            ));
            let more = ["c", "o"].map(|id| {
                let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
                node.final_layout().scroll_height()
            });
            assert_eq!(more, expected, "{style}: {content}");
        }
    }

    #[test]
    #[cfg(feature = "floats")]
    fn floats_show_down_to_the_end_of_the_content() {
        let html = |content: &str| {
            format!(
                "<div id=s style='overflow: hidden; height: 89px'>\
                 <div id=c style='line-clamp: 2; padding: 5px 0'>{content}</div></div>"
            )
        };
        let own =
            "<i id=f style='height: 200px'></i>ab<br>cd<br>ef<i id=g style='height: 90px'></i>";
        let blocks =
            "<i id=f style='height: 200px'></i><p>ab<br>cd<p>ef<i id=g style='height: 90px'></i>";
        for content in [own, blocks] {
            let mut doc = load(&html(content));
            let id = |doc: &BaseDocument, id: &str| doc.get_element_by_id(id).unwrap();
            assert_eq!(cut(&doc, "f g"), "90 g");
            let (f, c, s) = (id(&doc, "f"), id(&doc, "c"), id(&doc, "s"));
            assert_eq!(doc.nodes[f].cut_to().unwrap().y1, 80.0);
            assert!(doc.nodes[f].seen_ink().y1 >= 200.0);
            // (the text that doesn't show may count)
            assert!(doc.nodes[c].seen_ink().y1 < 130.0);
            // as far as the box goes
            let scrolled = doc.nodes[s].final_layout().scrollable_overflow_rect.rect();
            assert_eq!(scrolled.bottom, 90.0);
            assert_eq!(doc.hit(10.0, 50.0).unwrap().node_id, f);
            assert_ne!(doc.hit(10.0, 87.0).unwrap().node_id, f);

            // they are cut elsewhere with another number of lines, and not at all without one
            (doc.mutate()).set_attribute(c, qual_name!("style"), "line-clamp: 1");
            doc.resolve(0.0);
            assert_eq!(doc.nodes[f].cut_to().unwrap().y1, 40.0);
            doc.mutate().set_attribute(c, qual_name!("style"), "");
            doc.resolve(0.0);
            assert_eq!(cut(&doc, "f g").split(' ').next_back(), Some(""));
            assert_eq!(doc.nodes[f].cut_to(), None);
            assert!(doc.nodes[c].seen_ink().y1 >= 200.0);
        }
    }

    #[test]
    fn what_changes_in_a_box_that_is_cut_off_moves_the_cut() {
        let mut doc = load("<div id=c style='line-clamp: 2'><p id=p>ab<p id=q>cd<p id=r>ef</div>");
        assert_eq!(cut(&doc, "p q r"), "80 r");
        let p = doc.get_element_by_id("p").unwrap();
        doc.mutate()
            .set_attribute(p, qual_name!("style"), "display: none");
        doc.resolve(0.0);
        assert_eq!(cut(&doc, "q r"), "80 ");
        doc.mutate()
            .set_attribute(p, qual_name!("style"), "width: 30px");
        doc.resolve(0.0);
        assert_eq!(cut(&doc, "p q r"), "80 r");
        // a layout of all of it comes to the same
        let before = cut(&doc, "p q r");
        let root = doc.root_element().id;
        doc.nodes[root].insert_damage(RestyleDamage::RELAYOUT);
        doc.resolve(0.0);
        assert_eq!(cut(&doc, "p q r"), before);
    }

    #[test]
    fn boxes_in_boxes_that_are_cut_off_take_little_work() {
        let nested = |depth: usize| {
            let open = "<div style='line-clamp: auto; max-height: 100px'><p>ab<p>cd".repeat(depth);
            load(&format!("<div id=c>{open}{}</div>", "</div>".repeat(depth)));
        };
        let time = |depth: usize| {
            let start = std::time::Instant::now();
            nested(depth);
            start.elapsed()
        };
        let (few, many) = (time(4), time(12));
        assert!(
            many < few * 40 + std::time::Duration::from_millis(500),
            "{few:?} {many:?}"
        );
    }
}
