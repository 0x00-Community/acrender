//! acrender: table captions (css-tables-3 §2.1). A table's box holds its captions and its grid: those
//! with `caption-side: top` above the grid, those with `bottom` below it. Like Chrome's, the box of
//! the table element is the whole, while its `width` and `height`, padding, border and background are
//! the grid's. A caption is as wide as the table, which is no narrower than any of its captions'
//! contents.
use acss::properties::keywords::CaptionSide;
use taffy::{
    AvailableSpace, LayoutBlockContainer, LayoutInput, LayoutOutput, LayoutPartialTree, NodeId,
    Point, Rect, RequestedAxis, RunMode, ScrollableOverflow, Size, SizingMode, TraversePartialTree,
    TraverseTree, compute_block_layout,
};

use super::taffy_style::LayoutStyle;
use super::{LayoutPassState, dom_node_id, resolve_calc_value, taffy_node_id};
use crate::BaseDocument;
use crate::layout::table::TableContext;

/// What the captions take above and below the grid
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Captions {
    pub(crate) top: f32,
    pub(crate) bottom: f32,
}

impl Captions {
    pub(crate) fn sum(self) -> f32 {
        self.top + self.bottom
    }
}

/// A caption laid out as wide as its table
struct Laid {
    caption: crate::NodeId,
    at_bottom: bool,
    output: LayoutOutput,
}

impl BaseDocument {
    /// How far the grid of the table `node` is from the sides of its box, for its captions
    pub fn table_captions(&self, node: crate::NodeId) -> Option<Rect<f32>> {
        let node = self.get_node(node)?;
        let table = node.table_context()?;
        let captions = table.caption_sizes.get();
        if table.captions.is_empty() {
            return None;
        }
        let around = Rect {
            left: 0.0,
            right: 0.0,
            top: captions.top,
            bottom: captions.bottom,
        };
        Some(node.writing_mode().physical_rect(around))
    }
}

impl LayoutPassState<'_> {
    fn is_bottom_caption(&self, caption: crate::NodeId) -> bool {
        let style = self.nodes[caption].style();
        style.is_some_and(|style| *style.groups.caption_side() == CaptionSide::Bottom)
    }

    /// The least width the captions of a table have, with their margins
    pub(super) fn least_width_of_captions(&mut self, table: &TableContext) -> f32 {
        let mut least: f32 = 0.0;
        for &caption in &table.captions {
            let inputs = LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Horizontal,
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: Size::NONE,
                available_space: Size {
                    width: AvailableSpace::MinContent,
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: taffy::Line::FALSE,
            };
            let width = self
                .compute_child_layout(taffy_node_id(caption), inputs)
                .size
                .width;
            let margin = {
                use taffy::{CoreStyle as _, ResolveOrZero as _};
                let style = self.child_layout_style(&self.nodes[caption]);
                style.margin().resolve_or_zero(None, resolve_calc_value)
            };
            least = least.max(width + margin.left + margin.right);
        }
        least
    }

    fn lay_out_captions(
        &mut self,
        table: &TableContext,
        width: f32,
        run_mode: RunMode,
    ) -> Vec<Laid> {
        let direction = table.style.direction;
        let captions = table.captions.iter().map(|&caption| {
            let mut around = AroundCaption {
                doc: self,
                caption,
                style: taffy::Style {
                    display: taffy::Display::FlowRoot,
                    direction,
                    ..taffy::Style::default()
                },
            };
            let inputs = LayoutInput {
                run_mode,
                sizing_mode: SizingMode::ContentSize,
                axis: match run_mode {
                    RunMode::PerformLayout => RequestedAxis::Both,
                    _ => RequestedAxis::Vertical,
                },
                known_dimensions: Size {
                    width: Some(width),
                    height: None,
                },
                known_dimensions_are_definite: Size {
                    width: true,
                    height: false,
                },
                parent_size: Size {
                    width: Some(width),
                    height: None,
                },
                available_space: Size {
                    width: AvailableSpace::Definite(width),
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: taffy::Line::FALSE,
            };
            let output = compute_block_layout(&mut around, taffy_node_id(caption), inputs, None);
            (caption, output)
        });
        let captions: Vec<_> = captions.collect();
        let laid = captions.into_iter().map(|(caption, output)| Laid {
            caption,
            at_bottom: self.is_bottom_caption(caption),
            output,
        });
        laid.collect()
    }

    /// What the captions of `table` take in a table `width` wide
    pub(super) fn heights_of_captions(&mut self, table: &TableContext, width: f32) -> Captions {
        taken_by(&self.lay_out_captions(table, width, RunMode::ComputeSize))
    }

    /// Lays out the captions of `table`, `width` wide, around the grid that `lay_out_grid` lays out
    /// with what they take
    pub(super) fn lay_out_around_grid(
        &mut self,
        table: &TableContext,
        width: f32,
        run_mode: RunMode,
        lay_out_grid: impl FnOnce(&mut Self, Captions) -> LayoutOutput,
    ) -> LayoutOutput {
        let laid = self.lay_out_captions(table, width, run_mode);
        let captions = taken_by(&laid);
        table.caption_sizes.set(captions);
        let mut output = lay_out_grid(self, captions);
        let grid_height = output.size.height;
        output.size.height += captions.sum();
        for baseline in [&mut output.baselines.first, &mut output.baselines.last] {
            *baseline = baseline.map(|baseline| baseline + captions.top);
        }
        if run_mode != RunMode::PerformLayout {
            return output;
        }
        if let Some(area) = &mut output.oof_positioning_area {
            area.size.height += captions.sum();
        }
        use taffy::ResolveOrZero as _;
        let border = table.style.border;
        let border = border.resolve_or_zero(Some(width), resolve_calc_value);
        let overflow = output.scrollable_overflow_rect;
        let mut reach = Rect {
            top: overflow.top(),
            bottom: overflow.bottom() + captions.top,
            ..overflow.rect()
        };
        let mut top = 0.0;
        let mut bottom = captions.top + grid_height;
        for mut caption in laid {
            let edge = match caption.at_bottom {
                true => &mut bottom,
                false => &mut top,
            };
            let offset = Point { x: 0.0, y: *edge };
            *edge += caption.output.size.height;
            let layout = self.nodes[caption.caption].unrounded_layout_mut();
            layout.location.y += offset.y;
            let own = caption.output.scrollable_overflow_rect;
            // (the captions are beside the border of the table, what it scrolls over in it)
            reach.left = reach.left.min(own.left() - border.left);
            reach.right = reach.right.max(own.right() - border.left);
            reach.top = reach.top.min(own.top() + offset.y - border.top);
            reach.bottom = reach.bottom.max(own.bottom() + offset.y - border.top);
            let candidates = &mut caption.output.oof_candidates;
            candidates.translate(offset);
            output.oof_candidates.append(candidates);
        }
        output.scrollable_overflow_rect = ScrollableOverflow::new(reach, overflow.is_reversed());
        output
    }
}

fn taken_by(laid: &[Laid]) -> Captions {
    let mut captions = Captions::default();
    for caption in laid {
        match caption.at_bottom {
            true => captions.bottom += caption.output.size.height,
            false => captions.top += caption.output.size.height,
        }
    }
    captions
}

/// The block a caption is laid out in, as wide as its table: its margins are its own
struct AroundCaption<'a, 'doc> {
    doc: &'a mut LayoutPassState<'doc>,
    caption: crate::NodeId,
    style: taffy::Style<String>,
}

impl TraversePartialTree for AroundCaption<'_, '_> {
    type ChildIter<'a>
        = std::iter::Once<NodeId>
    where
        Self: 'a;

    fn child_ids(&self, _: NodeId) -> Self::ChildIter<'_> {
        std::iter::once(taffy_node_id(self.caption))
    }

    fn child_count(&self, _: NodeId) -> usize {
        1
    }

    fn get_child_id(&self, _: NodeId, _: usize) -> NodeId {
        taffy_node_id(self.caption)
    }
}

impl TraverseTree for AroundCaption<'_, '_> {}

impl LayoutPartialTree for AroundCaption<'_, '_> {
    type CoreContainerStyle<'a>
        = &'a taffy::Style<String>
    where
        Self: 'a;

    type CustomIdent = String;

    fn get_core_container_style(&self, _: NodeId) -> &taffy::Style<String> {
        &self.style
    }

    fn resolve_calc_value(&self, calc_ptr: taffy::style::CalcHandle, parent_size: f32) -> f32 {
        resolve_calc_value(calc_ptr, parent_size)
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &taffy::Layout) {
        self.doc.set_unrounded_layout(node_id, layout);
    }

    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.doc.compute_child_layout(node_id, inputs)
    }
}

impl LayoutBlockContainer for AroundCaption<'_, '_> {
    type BlockContainerStyle<'a>
        = &'a taffy::Style<String>
    where
        Self: 'a;

    type BlockItemStyle<'a>
        = LayoutStyle<'a>
    where
        Self: 'a;

    fn get_block_container_style(&self, _: NodeId) -> &taffy::Style<String> {
        &self.style
    }

    fn get_block_child_style(&self, child_node_id: NodeId) -> LayoutStyle<'_> {
        let child = &self.doc.nodes[dom_node_id(child_node_id)];
        self.doc.child_layout_style(child)
    }
}
