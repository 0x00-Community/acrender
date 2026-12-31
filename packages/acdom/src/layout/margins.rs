//! acrender: where the blocks of a block formatting context are while floats are placed in it. Taffy
//! lays a block out where its own top margin puts it, and only then knows the margins of the blocks in
//! it that go on through its top: those move it further down, or, where they go through the top of the
//! block around it too, move that one instead. What is beside a float in it was looked for elsewhere.
//! The same goes for a block that isn't at the left of what holds it: Taffy looks as if it were.

use taffy::{
    BlockContainerStyle, BlockContext, BlockItemStyle, Clear, CollapsibleMarginSet, CoreStyle,
    Direction, FloatInsets, LayoutBlockContainer, LayoutInput, LayoutOutput, MaybeResolve,
    RequestedAxis, ResolveOrZero, RunMode, TextAlign, TraversePartialTree,
};

use super::{LayoutPassState, resolve_calc_value};
use crate::{NodeId, dom_node_id, taffy_node_id};

/// The margins between the children of a block that is being laid out
pub(crate) struct Margins {
    block: NodeId,
    /// Whether those of the first of them are its own
    joined: bool,
    /// Whether something in the flow is before the next child
    begun: bool,
    /// Those before the next child, which its own join
    last: CollapsibleMarginSet,
}

impl LayoutPassState<'_> {
    /// Lays out `block` with `lay_out`, and knows meanwhile what margins its children have between them
    pub(super) fn among_margins(
        &mut self,
        block: taffy::NodeId,
        inputs: LayoutInput,
        lay_out: impl FnOnce(&mut Self) -> LayoutOutput,
    ) -> LayoutOutput {
        if !self.nodes.has_floats() {
            return lay_out(self);
        }
        let id = dom_node_id(block);
        let joined = inputs.vertical_margins_are_collapsible.start
            && self.is_in_flow(id)
            && self.is_in_flow_of_parent(id)
            && self.edge(id, inputs.parent_size.width, |edges| edges.top) <= 0.0;
        self.margins.push(Margins {
            block: id,
            joined,
            begun: false,
            last: CollapsibleMarginSet::ZERO,
        });
        let output = lay_out(self);
        self.margins.pop();
        output
    }

    /// Lays out the block `child` with `lay_out` where it comes to be in `around`
    pub(super) fn where_margins_put(
        &mut self,
        child: taffy::NodeId,
        inputs: LayoutInput,
        around: &mut BlockContext<'_>,
        lay_out: impl FnOnce(&mut Self, &mut BlockContext<'_>) -> LayoutOutput,
    ) -> LayoutOutput {
        let by = self.moved_by_margins(dom_node_id(child), inputs, around);
        let right = self.moved_right(dom_node_id(child), inputs);
        let output = if by == 0.0 && right == 0.0 {
            lay_out(self, around)
        } else {
            let mut moved = around.sub_context(by, FloatInsets::new(right, -right));
            let output = lay_out(self, &mut moved);
            let floats = moved.floated_content_height_contribution();
            around.add_child_floated_content_height_contribution(floats);
            output
        };
        self.note_margins(child, inputs, &output);
        output
    }

    /// How much further down than its own margin puts it `child` comes to be
    fn moved_by_margins(
        &self,
        child: NodeId,
        inputs: LayoutInput,
        around: &BlockContext<'_>,
    ) -> f32 {
        let Some(margins) = self.margins_around(child) else {
            return 0.0;
        };
        let clear = BlockItemStyle::clear(&self.child_layout_style(&self.nodes[child]));
        if clear != Clear::None && around.cleared_threshold(clear).is_some() {
            return 0.0;
        }
        let width = inputs.parent_size.width;
        let own = (margins.last).collapse_with_margin(self.margin(child, width, false));
        if margins.joined && !margins.begun {
            return -own.resolve();
        }
        let mut within = CollapsibleMarginSet::ZERO;
        self.first_margins(child, width, &mut within);
        own.collapse_with_set(within).resolve() - own.resolve()
    }

    /// How much further right than its left margin puts it `child` comes to be
    fn moved_right(&self, child: NodeId, inputs: LayoutInput) -> f32 {
        let (Some(room), Some(width)) = (inputs.parent_size.width, inputs.known_dimensions.width)
        else {
            return 0.0;
        };
        let Some(margins) = self.margins_around(child) else {
            return 0.0;
        };
        let margin = self.child_layout_style(&self.nodes[child]).margin();
        let known = margin.resolve_or_zero(Some(room), resolve_calc_value);
        let free = room - width - known.left - known.right;
        let around = self.get_block_container_style(taffy_node_id(margins.block));
        let rtl = around.direction() == Direction::Rtl;
        let shared = free.max(0.0);
        match (margin.left.is_auto(), margin.right.is_auto()) {
            (true, true) if rtl => free - shared / 2.0,
            (true, true) => shared / 2.0,
            (true, false) if rtl => free,
            (true, false) => shared,
            (false, true) if rtl => free - shared,
            (false, true) => 0.0,
            (false, false) => match around.text_align() {
                TextAlign::LegacyLeft if rtl => free - shared,
                TextAlign::LegacyCenter if rtl => free - shared / 2.0,
                TextAlign::LegacyCenter => shared / 2.0,
                TextAlign::LegacyRight => free,
                _ if rtl => free,
                _ => 0.0,
            },
        }
    }

    fn margins_around(&self, child: NodeId) -> Option<&Margins> {
        let around = self.nodes[child].layout_parent.get();
        (self.margins.last()).filter(|margins| Some(margins.block) == around)
    }

    /// Adds the margins that go on through the top of `block` to `found`: whether there is nothing in
    /// the flow in it, so that its margins join too
    fn first_margins(
        &self,
        block: NodeId,
        width: Option<f32>,
        found: &mut CollapsibleMarginSet,
    ) -> bool {
        let node = &self.nodes[block];
        if node.flags.is_inline_root() || node.is_multicol() {
            return false;
        }
        if self.edge(block, width, |edges| edges.top) > 0.0 {
            return false;
        }
        for child in self.child_ids(taffy_node_id(block)) {
            let child = dom_node_id(child);
            if !self.is_in_flow(child) {
                continue;
            }
            *found = found.collapse_with_margin(self.margin(child, width, false));
            if !self.is_in_flow_of_parent(child)
                || !crate::with_stack(|| self.first_margins(child, width, found))
            {
                return false;
            }
            *found = found.collapse_with_margin(self.margin(child, width, true));
        }
        let style = self.child_layout_style(node);
        let height = (style.size().height).maybe_resolve(None, resolve_calc_value);
        let least = (style.min_size().height).maybe_resolve(None, resolve_calc_value);
        height.unwrap_or(0.0) <= 0.0
            && least.unwrap_or(0.0) <= 0.0
            && self.edge(block, width, |edges| edges.bottom) <= 0.0
    }

    /// Notes that `child` was laid out, whose margins those of the next join
    pub(super) fn note_margins(
        &mut self,
        child: taffy::NodeId,
        inputs: LayoutInput,
        output: &LayoutOutput,
    ) {
        let measures =
            inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal;
        let id = dom_node_id(child);
        if measures || self.margins_around(id).is_none() || !self.is_in_flow(id) {
            return;
        }
        let width = inputs.parent_size.width;
        let (top, bottom) = (self.margin(id, width, false), self.margin(id, width, true));
        let Some(margins) = self.margins.last_mut() else {
            return;
        };
        if output.margins_can_collapse_through {
            margins.last = (margins.last)
                .collapse_with_margin(top)
                .collapse_with_set(output.top_margin)
                .collapse_with_set(output.bottom_margin)
                .collapse_with_margin(bottom);
        } else {
            margins.begun = true;
            margins.last = output.bottom_margin.collapse_with_margin(bottom);
        }
    }

    /// The margin of `child` above it, or below it
    fn margin(&self, child: NodeId, width: Option<f32>, below: bool) -> f32 {
        let margin = self.child_layout_style(&self.nodes[child]).margin();
        let side = if below { margin.bottom } else { margin.top };
        side.resolve_or_zero(width, resolve_calc_value)
    }

    /// A border of `block` with the padding there
    fn edge(&self, block: NodeId, width: Option<f32>, side: fn(taffy::Rect<f32>) -> f32) -> f32 {
        let style = self.child_layout_style(&self.nodes[block]);
        let padding = style.padding().resolve_or_zero(width, resolve_calc_value);
        let border = style.border().resolve_or_zero(width, resolve_calc_value);
        side(padding) + side(border)
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(300, 300, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let page = format!(
            "<!doctype html><style>body {{ margin: 0; line-height: 20px }} p {{ margin: 16px 0 }}\
             i {{ display: inline-block; width: 200px; height: 5px }}\
             .f {{ float: left; width: 60px; height: 50px }}</style>{html}"
        );
        let mut doc: BaseDocument = crate::test_html::load(&page, config);
        doc.resolve(0.0);
        doc
    }

    /// Chrome 159: the left edges of the images
    #[test]
    fn lines_beside_a_float_are_told_from_where_their_block_is_across() {
        let line = "<i style='width: 100px'></i>";
        let auto = format!("width: 110px; margin-left: auto'>{line}");
        let cases = [
            (format!("<div class=f></div><div style='{auto}"), 190.0, 0.0),
            (
                format!("<div class=f style='float: right'></div><div style='{auto}"),
                190.0,
                50.0,
            ),
            (
                format!("<div class=f></div><div style='width: 110px; margin: 0 auto'>{line}"),
                95.0,
                0.0,
            ),
            (
                format!("<div class=f></div><div style='width: 170px; margin: 0 auto'>{line}"),
                65.0,
                0.0,
            ),
            (
                format!(
                    "<div style='direction: rtl'><div class=f></div><div style='width: 110px'>{line}"
                ),
                200.0,
                0.0,
            ),
            (
                format!("<center><div class=f></div><div style='width: 110px'>{line}"),
                100.0,
                0.0,
            ),
        ];
        for (html, left, top) in cases {
            let doc = load(&html);
            let image = doc.query_selector("i").unwrap().unwrap();
            let place = doc.get_client_bounding_rect(image).unwrap();
            let line = if place.y >= 50.0 { 50.0 } else { 0.0 };
            assert_eq!((place.x, line), (left, top), "{html}");
        }
    }

    /// Chrome 159: how many of the lines are beside the float
    #[test]
    fn lines_beside_a_float_are_told_from_where_their_margins_put_them() {
        let text = "<i></i><br><i></i><br><i></i><br><i></i>";
        let padded = "<div style='padding: 1px'>";
        let cases = [
            (format!("<div class=f></div><p>{text}</p>"), 3),
            (format!("<div><div class=f></div><p>{text}</p></div>"), 3),
            (
                format!("<div><div class=f></div><p></p><p>{text}</p></div>"),
                3,
            ),
            (
                format!("<div><div><div class=f></div></div><p>{text}</p></div>"),
                3,
            ),
            (
                format!("{padded}<div><div class=f></div><p>{text}</p></div></div>"),
                3,
            ),
            (format!("{padded}<div class=f></div><p>{text}</p></div>"), 2),
            (
                format!("{padded}<div class=f></div><div><p>{text}</p></div></div>"),
                2,
            ),
            (
                format!("{padded}<div class=f></div><div><p>x</p><p>{text}</p></div></div>"),
                0,
            ),
            (
                format!(
                    "<div><p>x</p><div class=f></div><div><div><p>{text}</p></div></div></div>"
                ),
                3,
            ),
        ];
        for (html, beside) in cases {
            let doc = load(&html);
            let images = doc.query_selector_all("i").unwrap();
            let lefts = images
                .iter()
                .map(|&image| doc.get_client_bounding_rect(image).unwrap().x);
            assert_eq!(lefts.filter(|&left| left >= 60.0).count(), beside, "{html}");
        }
    }
}
