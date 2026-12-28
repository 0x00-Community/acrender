//! acrender: the shadow trees of `<input type=range>`, `<progress>` and `<meter>`, the browser's own,
//! whose elements pages style as `::-webkit-slider-thumb`, `::-webkit-progress-bar` and so on. The
//! elements, their names and their styles are those of Chrome.
//!
//! Most of these controls are drawn natively and need none: one gets a tree when a style sheet names a
//! part of its kind, or when it has `appearance: none`, with which its parts are what is seen of it.

use std::collections::HashSet;
use std::fmt::Write as _;

use kurbo::Rect;
use markup5ever::{LocalName, QualName, local_name, ns};

use crate::node::{Gauge, GaugeRegion, Node};
use crate::traits::node_id::NodeId;
use crate::{Attribute, BaseDocument, qual_name};

/// The key of `STYLE` among the constructed sheets, away from those of the embedder
const SHEET: u32 = u32::MAX - 3;

const CONTAINER: &str = "::-webkit-slider-container";
const TRACK: &str = "::-webkit-slider-runnable-track";
const THUMB: &str = "::-webkit-slider-thumb";
const PROGRESS: &str = "::-webkit-progress-inner-element";
const PROGRESS_BAR: &str = "::-webkit-progress-bar";
const PROGRESS_VALUE: &str = "::-webkit-progress-value";
const METER: &str = "::-webkit-meter-inner-element";
const METER_BAR: &str = "::-webkit-meter-bar";
const METER_VALUES: [&str; 3] = [
    "::-webkit-meter-optimum-value",
    "::-webkit-meter-suboptimum-value",
    "::-webkit-meter-even-less-good-value",
];

/// The slider asks for the 129px its theme has and takes what it is given; its thumb is between two
/// boxes that share the rest of the track as the value says. In a native slider the thumb is the
/// theme's, whatever the page says of it
const STYLE: &str = "
[part='::-webkit-slider-container'] {
  display: flex; box-sizing: border-box;
  inline-size: 129px; min-inline-size: 100%; max-inline-size: 100%; block-size: 100%;
}
[part='::-webkit-slider-runnable-track'] {
  display: flex; align-items: flex-start; box-sizing: border-box;
  flex: 1; min-inline-size: 0; align-self: center;
}
[part='::-webkit-slider-thumb'] {
  display: block; box-sizing: border-box; appearance: auto;
  flex: none; inline-size: 16px; block-size: 16px;
}
.native [part='::-webkit-slider-thumb'] {
  appearance: auto !important; inline-size: 16px !important; block-size: 16px !important;
}
[part='::-webkit-progress-inner-element'] { box-sizing: inherit; inline-size: 100%; block-size: 100% }
[part='::-webkit-progress-bar'] {
  box-sizing: border-box; inline-size: 100%; block-size: 100%; background: gray;
}
[part='::-webkit-progress-value'] { box-sizing: border-box; block-size: 100%; background: green }
[part='::-webkit-meter-inner-element'] {
  display: grid; grid-template-rows: 1fr [line1] 2fr [line2] 1fr; position: relative;
  box-sizing: inherit; inline-size: 100%; block-size: 100%;
}
[part='::-webkit-meter-bar'] {
  grid-row: line1 / line2; align-self: unsafe center; overflow: hidden; position: absolute;
  box-sizing: border-box; inline-size: 100%; block-size: 100%;
  background: linear-gradient(#ddd, #eee 20%, #ccc 45%, #ccc 55%, #ddd);
}
[part='::-webkit-meter-bar'] > * { box-sizing: border-box; block-size: 100% }
[part='::-webkit-meter-optimum-value'] {
  background: linear-gradient(#ad7, #cea 20%, #7a3 45%, #7a3 55%, #ad7);
}
[part='::-webkit-meter-suboptimum-value'] {
  background: linear-gradient(#fe7, #ffc 20%, #db3 45%, #db3 55%, #fe7);
}
[part='::-webkit-meter-even-less-good-value'] {
  background: linear-gradient(#f77, #fcc 20%, #d44 45%, #d44 55%, #f77);
}
.native > [part='::-webkit-meter-bar'] {
  background: light-dark(#efefef, #3b3b3b); border-radius: 20px;
  border: thin solid light-dark(rgb(118 118 118 / 0.3), rgb(133 133 133));
}
.native [part='::-webkit-meter-optimum-value'] {
  background: light-dark(rgb(16 124 16), rgb(116 179 116));
}
.native [part='::-webkit-meter-suboptimum-value'] {
  background: light-dark(rgb(255 185 0), rgb(242 200 18));
}
.native [part='::-webkit-meter-even-less-good-value'] {
  background: light-dark(rgb(216 59 1), rgb(233 143 109));
}";

/// When to look again for controls that are gone among those that wait
const LEAST_TO_SWEEP: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Range,
    Progress,
    Meter,
}

const KINDS: [Kind; 3] = [Kind::Range, Kind::Progress, Kind::Meter];

impl Kind {
    /// What the names of its parts start with
    fn parts(self) -> &'static str {
        match self {
            Self::Range => "::-webkit-slider",
            Self::Progress => "::-webkit-progress",
            Self::Meter => "::-webkit-meter",
        }
    }

    /// The part all others are in
    fn outermost(self) -> &'static str {
        match self {
            Self::Range => CONTAINER,
            Self::Progress => PROGRESS,
            Self::Meter => METER,
        }
    }
}

/// The controls whose trees are to be made or brought up to date
#[derive(Default)]
pub(crate) struct ControlParts {
    pending: HashSet<NodeId>,
    /// The ones that have no tree as nothing asks for it yet
    waiting: HashSet<NodeId>,
    sweep_at: usize,
}

/// Where the track and the thumb of a slider are, from the corner of its border box, in CSS pixels
#[derive(Clone, Copy, Debug)]
pub struct Slider {
    /// The content box of the track, which the thumb is moved in
    pub track: Rect,
    pub thumb: Rect,
}

impl Node {
    /// Whether this is a \<progress\> or \<meter\>
    pub(crate) fn is_gauge(&self) -> bool {
        matches!(self.control_kind(), Some(Kind::Progress | Kind::Meter))
    }

    fn control_kind(&self) -> Option<Kind> {
        let element = self.element_data().filter(|e| e.name.ns == ns!(html))?;
        match element.name.local {
            local_name!("progress") => Some(Kind::Progress),
            local_name!("meter") => Some(Kind::Meter),
            local_name!("input") => {
                let is_range = |t: &str| t.eq_ignore_ascii_case("range");
                (element.attr(local_name!("type")).is_some_and(is_range)).then_some(Kind::Range)
            }
            _ => None,
        }
    }

    /// The outermost part in the tree of this control
    fn outermost_part(&self, kind: Kind) -> Option<NodeId> {
        let children = self.with(self.shadow_root()?).dom_children().iter();
        children
            .copied()
            .find(|&id| self.with(id).attr(local_name!("part")) == Some(kind.outermost()))
    }

    /// Whether the boxes of this control are those of its parts
    pub fn shows_parts(&self) -> bool {
        self.shadow_root().is_some()
            && self.control_kind().is_some_and(|kind| {
                // (a native progress bar shows none, as in Chrome)
                (kind != Kind::Progress || !self.has_native_appearance())
                    && self.outermost_part(kind).is_some()
            })
    }

    /// The slider this is the thumb of
    pub fn slider_of_thumb(&self) -> Option<&Node> {
        if self.attr(local_name!("part")) != Some(THUMB) {
            return None;
        }
        let track = self.with(self.parent?);
        let slider = self.with(self.with(track.parent?).parent?);
        (slider.control_kind() == Some(Kind::Range)).then_some(slider)
    }
}

impl BaseDocument {
    /// `node` has another style or attribute than before: its parts may have to follow
    pub(crate) fn note_control_parts(&mut self, node: NodeId) {
        let node = &self.nodes[node];
        let was_range = || node.outermost_part(Kind::Range).is_some();
        if node.control_kind().is_some() || was_range() {
            self.control_parts.pending.insert(node.id);
        }
    }

    /// Whether the attribute `name` may change what the parts of a control show
    pub(crate) fn feeds_control_parts(name: &LocalName) -> bool {
        matches!(
            *name,
            local_name!("type")
                | local_name!("value")
                | local_name!("min")
                | local_name!("max")
                | local_name!("low")
                | local_name!("high")
                | local_name!("optimum")
        )
    }

    /// Sets how far the thumb of a slider is along its track, from 0 to 1
    pub fn set_range_fraction(&mut self, node: NodeId, fraction: f64) {
        let Some(element) = self.nodes.get_mut(node).and_then(Node::element_data_mut) else {
            return;
        };
        if element.range_input_fraction() != Some(fraction) {
            element.special_data = crate::node::SpecialElementData::RangeInput(fraction);
            element.repaint();
            self.note_control_parts(node);
        }
    }

    /// Makes the trees of the controls that need one now, and has the others show what their
    /// elements say; whether anything changed, after which the document has to be restyled
    pub(crate) fn update_control_parts(&mut self) -> bool {
        let waits = !self.control_parts.waiting.is_empty();
        if !waits && self.control_parts.pending.is_empty() {
            return false;
        }
        let engine = self.acss.engine.get_mut();
        let styled = KINDS.map(|kind| engine.styles_part(kind.parts()));
        let is_styled = |kind: Kind| styled[kind as usize];
        let mut pending = std::mem::take(&mut self.control_parts.pending);
        if waits && styled.contains(&true) {
            let nodes = &self.nodes;
            self.control_parts.waiting.retain(|&node| {
                let kind = nodes.get(node).and_then(Node::control_kind);
                if kind.is_some_and(is_styled) {
                    pending.insert(node);
                }
                kind.is_some_and(|kind| !is_styled(kind))
            });
        }
        let mut pending: Vec<NodeId> = pending.into_iter().collect();
        pending.sort_unstable();
        let mut changed = false;
        for id in pending {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            let Some(kind) = node.control_kind() else {
                if let Some(container) = node.outermost_part(Kind::Range) {
                    self.mutate().remove_and_drop_node(container);
                    changed = true;
                }
                continue;
            };
            if node.outermost_part(kind).is_none() {
                if node.style().is_none() || (!is_styled(kind) && node.has_native_appearance()) {
                    self.control_parts.waiting.insert(id);
                    continue;
                }
                self.attach_control_parts(id, kind);
                self.control_parts.waiting.remove(&id);
                changed = true;
            }
            changed |= self.show_control_state(id, kind);
        }
        if self.control_parts.waiting.len() > self.control_parts.sweep_at.max(LEAST_TO_SWEEP) {
            let nodes = &self.nodes;
            let waiting = &mut self.control_parts.waiting;
            waiting.retain(|&node| nodes.get(node).is_some_and(|n| n.control_kind().is_some()));
            self.control_parts.sweep_at = waiting.len() * 2;
        }
        if changed {
            self.update_slots();
        }
        changed
    }

    fn attach_control_parts(&mut self, node: NodeId, kind: Kind) {
        if self.nodes[node].shadow_root().is_none() {
            let root = self.attach_shadow(node, false);
            self.nodes[root].set_own_shadow_root();
        }
        let Some(root) = self.nodes[node].shadow_root() else {
            return;
        };
        let mut mutator = self.mutate();
        let mut make = |part: Option<&str>, inside: &[NodeId]| {
            let part = part.map(|part| Attribute {
                name: qual_name!("part"),
                value: part.into(),
            });
            let made = mutator.create_element(qual_name!("div", html), part.into_iter().collect());
            mutator.append_children(made, inside);
            made
        };
        let inside = match kind {
            Kind::Range => {
                let parts = [make(None, &[]), make(Some(THUMB), &[]), make(None, &[])];
                make(Some(TRACK), &parts)
            }
            Kind::Progress => {
                let value = make(Some(PROGRESS_VALUE), &[]);
                make(Some(PROGRESS_BAR), &[value])
            }
            Kind::Meter => {
                let value = make(None, &[]);
                make(Some(METER_BAR), &[value])
            }
        };
        let outermost = make(Some(kind.outermost()), &[inside]);
        mutator.append_children(root, &[outermost]);
        drop(mutator);
        self.set_constructed_sheet(SHEET, STYLE, "", false, None);
        self.set_adopted_sheets(Some(node), &[SHEET]);
    }

    /// The part in the outermost one, and what is in it
    fn control_bar(&self, node: NodeId, kind: Kind) -> Option<(NodeId, &[NodeId])> {
        let outermost = self.nodes[node].outermost_part(kind)?;
        let bar = *self.nodes[outermost].dom_children().first()?;
        Some((bar, self.nodes[bar].dom_children()))
    }

    fn show_control_state(&mut self, node: NodeId, kind: Kind) -> bool {
        let Some((_, inside)) = self.control_bar(node, kind) else {
            return false;
        };
        let element = self.nodes[node].element_data();
        let style = qual_name!("style");
        let size = |fraction: f64| {
            let mut text = String::new();
            let _ = write!(text, "inline-size: {}%", fraction * 100.0);
            text
        };
        match (kind, inside) {
            (Kind::Range, &[before, _, after]) => {
                let fraction = element.and_then(|e| e.range_input_fraction());
                let fraction = fraction.unwrap_or(0.5).clamp(0.0, 1.0);
                let changed = self.set_part(before, &style, &format!("flex: {fraction} 0 0px"));
                let rest = 1.0 - fraction;
                let changed =
                    self.set_part(after, &style, &format!("flex: {rest} 0 0px")) | changed;
                self.show_native(node, kind) | changed
            }
            (Kind::Progress | Kind::Meter, &[value]) => match element.and_then(|e| e.gauge()) {
                Some(Gauge::Progress(fraction)) => {
                    self.set_part(value, &style, &size(fraction.unwrap_or(0.0)))
                }
                Some(Gauge::Meter(fraction, region)) => {
                    let part = match region {
                        GaugeRegion::Optimum => METER_VALUES[0],
                        GaugeRegion::Suboptimal => METER_VALUES[1],
                        GaugeRegion::EvenLessGood => METER_VALUES[2],
                    };
                    let changed = self.set_part(value, &style, &size(fraction));
                    let changed = self.set_part(value, &qual_name!("part"), part) | changed;
                    self.show_native(node, kind) | changed
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Tells the parts whether their control is native
    fn show_native(&mut self, node: NodeId, kind: Kind) -> bool {
        let native = self.nodes[node].has_native_appearance();
        let class = if native { "native" } else { "" };
        let outermost = self.nodes[node].outermost_part(kind);
        outermost.is_some_and(|part| self.set_part(part, &qual_name!("class"), class))
    }

    fn set_part(&mut self, part: NodeId, name: &QualName, value: &str) -> bool {
        if self.nodes[part].attr(name.local.clone()) == Some(value) {
            return false;
        }
        self.mutate().set_attribute(part, name.clone(), value);
        true
    }

    /// Where the parts of a slider are; `None` when it is drawn natively
    pub fn slider(&self, node: NodeId) -> Option<Slider> {
        let (track, inside) = self.control_bar(node, Kind::Range)?;
        let thumb = *inside.get(1)?;
        let within = |id: NodeId| {
            let mut at = kurbo::Vec2::ZERO;
            let mut current = id;
            while current != node {
                let part = self.get_node(current)?;
                let location = part.final_layout().location;
                at += kurbo::Vec2::new(location.x.into(), location.y.into());
                current = part.parent?;
            }
            let layout = self.nodes[id].final_layout();
            let size = kurbo::Size::new(layout.size.width.into(), layout.size.height.into());
            Some((Rect::from_origin_size(at.to_point(), size), layout))
        };
        let (track, layout) = within(track)?;
        let edge =
            |of: fn(&taffy::Rect<f32>) -> f32| f64::from(of(&layout.border) + of(&layout.padding));
        let track = Rect::new(
            track.x0 + edge(|e| e.left),
            track.y0 + edge(|e| e.top),
            track.x1 - edge(|e| e.right),
            track.y1 - edge(|e| e.bottom),
        );
        let (thumb, _) = within(thumb)?;
        Some(Slider { track, thumb })
    }
}

#[cfg(test)]
mod tests;
