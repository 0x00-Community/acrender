//! acrender: the button beside the text of `<input type=number>` and `<input type=search>`: which of its
//! halves the pointer is over, which one is held down, and where the text is beside it.

use taffy::prelude::TaffyMaxContent as _;
use taffy::{
    AvailableSpace, Layout, LayoutInput, LayoutOutput, LayoutPartialTree as _, Line, Point,
    RequestedAxis, RunMode, Size, SizingMode,
};

use crate::layout::LayoutPassState;
use crate::node::Node;
use crate::traits::events::HitResult;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, taffy_node_id};

/// What the pointer does with the button beside the text of a field
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldButton {
    /// The upper half of a spin button
    Up,
    /// Its lower half
    Down,
    /// Empties a search field
    Clear,
}

/// What the pointer is on, each with the element of the button
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct FieldButtons {
    hovered: Option<(NodeId, FieldButton)>,
    held: Option<(NodeId, FieldButton)>,
}

impl BaseDocument {
    /// The text field whose button is at the point (x, y) of the window, and what that does there
    pub fn field_button_at(&self, x: f32, y: f32) -> Option<(NodeId, FieldButton)> {
        let scroll = self.viewport_scroll();
        let hit = self.hit(x + scroll.x as f32, y + scroll.y as f32)?;
        let (button, does) = self.field_button_hit(&hit)?;
        Some((self.nodes[button].field_of_button()?.0.id, does))
    }

    fn field_button_hit(&self, hit: &HitResult) -> Option<(NodeId, FieldButton)> {
        let button = self.nearest_non_anonymous_ancestor(hit.node_id)?;
        let node = self.get_node(button)?;
        let (_, spins) = node.field_of_button()?;
        let place = node
            .border_box_space()
            .from_box(Point { x: hit.x, y: hit.y });
        let size = node.writing_mode().logical_size(node.final_layout().size);
        let is_upper = place.y < size.height / 2.0;
        let does = match (spins, is_upper) {
            (false, _) => FieldButton::Clear,
            (true, true) => FieldButton::Up,
            (true, false) => FieldButton::Down,
        };
        Some((button, does))
    }

    /// The pointer holds the button of `field` down, or none any more
    pub fn hold_field_button(&mut self, held: Option<(NodeId, FieldButton)>) {
        let held = held.and_then(|(field, does)| {
            let container = self.get_node(field)?.field_container()?;
            let button = *self.nodes[container].dom_children().get(1)?;
            Some((button, does))
        });
        let buttons = self.control_parts.buttons;
        self.set_field_buttons(FieldButtons { held, ..buttons });
    }

    pub(crate) fn hover_field_button(&mut self, hit: Option<&HitResult>) {
        let hovered = hit.and_then(|hit| self.field_button_hit(hit));
        let buttons = self.control_parts.buttons;
        self.set_field_buttons(FieldButtons { hovered, ..buttons });
    }

    fn set_field_buttons(&mut self, new: FieldButtons) {
        let old = std::mem::replace(&mut self.control_parts.buttons, new);
        if old == new {
            return;
        }
        for (button, _) in [old.hovered, old.held, new.hovered, new.held]
            .into_iter()
            .flatten()
        {
            if let Some(element) = self.nodes.get_mut(button).and_then(Node::element_data_mut) {
                element.repaint();
            }
        }
        self.shell_provider.request_redraw();
    }

    /// Of a button beside the text of a field: what of it the pointer is over, and what it holds down
    pub fn field_button_state(&self, button: NodeId) -> (Option<FieldButton>, Option<FieldButton>) {
        let FieldButtons { hovered, held } = self.control_parts.buttons;
        let of_it = |on: Option<(NodeId, FieldButton)>| {
            on.filter(|&(id, _)| id == button).map(|(_, does)| does)
        };
        (of_it(hovered), of_it(held))
    }
}

impl Node {
    /// Where the text of this text field may be, beside its button: how far in from where the lines of
    /// its content box start (on their left) that room is, and how long, in CSS px
    pub fn text_field_box(&self) -> (f32, f32) {
        let beside_button = || {
            let container = self.with(self.field_container()?);
            let text = self.with(*container.dom_children().first()?);
            let edge = self.final_layout().padding + self.final_layout().border;
            let (around, own) = (container.final_layout().location, text.final_layout());
            let (x, y) = (
                around.x + own.location.x - edge.left,
                around.y + own.location.y - edge.top,
            );
            let room = self.field_box_space().rect_from_box(taffy::Rect {
                left: x,
                right: x + own.size.width,
                top: y,
                bottom: y + own.size.height,
            });
            Some((room.left, room.right - room.left))
        };
        beside_button().unwrap_or((0.0, self.length_of_lines()))
    }
}

impl LayoutPassState<'_> {
    /// How high the text and the button of a field are, which is what the field is without a height
    pub(crate) fn height_of_field(&mut self, container: NodeId) -> f32 {
        let inputs = LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Vertical,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size::MAX_CONTENT,
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let output = self.compute_child_layout(taffy_node_id(container), inputs);
        output.size.height
    }

    /// Lays out the text and the button of a field in its content box, whose corner is at `corner`,
    /// in the middle of its height; as high as `line` where the field is no higher than that
    pub(crate) fn place_field(
        &mut self,
        container: NodeId,
        corner: Point<f32>,
        content: Size<f32>,
        line: f32,
        output: &mut LayoutOutput,
    ) {
        let height = (content.height <= line).then_some(line);
        let inputs = LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size {
                width: Some(content.width),
                height,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: content.map(Some),
            available_space: content.map(AvailableSpace::Definite),
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let mut placed = self.compute_child_layout(taffy_node_id(container), inputs);
        let location = Point {
            x: corner.x,
            y: corner.y + (content.height - placed.size.height) / 2.0,
        };
        let layout = Layout {
            location,
            size: placed.size,
            scrollable_overflow_rect: placed.scrollable_overflow_rect,
            ..Layout::default()
        };
        self.set_unrounded_layout(taffy_node_id(container), &layout);
        if !placed.oof_candidates.is_empty() {
            placed.oof_candidates.translate(location);
            output.oof_candidates.append(&mut placed.oof_candidates);
        }
    }
}
