//! acrender: the last baseline of a block container that holds blocks. An `inline-block` sits on its
//! line by the last of its own (CSS2 §10.8.1), and Taffy gives a block container only the first.

use acss_taffy::StyleFlags;
use taffy::{
    Baselines, BlockContext, BlockItemStyle, CoreStyle, Display, LayoutOutput,
    LengthPercentageAuto, MaybeResolve, ResolveOrZero, RunMode, Size,
};

use super::flex::{finds_width, with_width};
use super::replaced::is_replaced_element;
use super::{LayoutPassState, resolve_calc_value};
use crate::{NodeId, dom_node_id};

impl LayoutPassState<'_> {
    /// Taffy's block layout, with the last baseline of what it laid out. A container as wide as its
    /// contents is found that width first (`layout::flex`)
    pub(super) fn compute_blocks(
        &mut self,
        node_id: taffy::NodeId,
        inputs: taffy::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        let inputs = match self.width_of_blocks(node_id, inputs) {
            Some(output) if finds_width(inputs) => return output,
            Some(output) => with_width(inputs, output.size.width),
            None => inputs,
        };
        #[cfg(feature = "floats")]
        let mut output = self.among_margins(node_id, inputs, |tree| {
            taffy::compute_block_layout(tree, node_id, inputs, block_ctx)
        });
        #[cfg(not(feature = "floats"))]
        let mut output = taffy::compute_block_layout(self, node_id, inputs, block_ctx);
        self.note_candidates(dom_node_id(node_id), &mut output);
        if inputs.run_mode == RunMode::PerformLayout {
            output.baselines.last = self.last_baseline(dom_node_id(node_id), inputs, &output);
        }
        output
    }

    fn last_baseline(
        &self,
        id: NodeId,
        inputs: taffy::LayoutInput,
        output: &LayoutOutput,
    ) -> Option<f32> {
        let node = &self.nodes[id];
        let style = self.layout_style_of(node);
        if node.suppresses_baseline() {
            return None;
        }
        let parent = inputs.parent_size;
        let edges = style
            .padding()
            .resolve_or_zero(parent.width, resolve_calc_value)
            + style
                .border()
                .resolve_or_zero(parent.width, resolve_calc_value);
        let has_height = inputs.known_dimensions.height.is_some()
            || (style.size().height)
                .maybe_resolve(parent.height, resolve_calc_value)
                .is_some();
        let inner = output.size - edges.sum_axes();
        let basis = Size {
            width: Some(inner.width),
            height: has_height.then_some(inner.height),
        };
        if let Some(children) = self.children_kept(id) {
            let mut children = children.iter().rev();
            return children.find_map(|child| self.last_baseline_of_child(*child, basis));
        }
        let children = node.layout_children.borrow();
        let mut children = children.iter().flatten().rev();
        children.find_map(|child| self.last_baseline_of_child(*child, basis))
    }

    /// The last baseline of a block in the container that has the content box `basis`. A scroll
    /// container's is its bottom margin edge, and a table has none
    /// (Chrome 159's `PropagateBaselineFromBlockChild`)
    fn last_baseline_of_child(&self, id: NodeId, basis: Size<Option<f32>>) -> Option<f32> {
        let child = &self.nodes[id];
        let style = self.child_layout_style(child);
        let in_flow = !style.position().is_out_of_flow() && !Self::floats(&style);
        if !in_flow || style.box_generation_mode() == taffy::BoxGenerationMode::None {
            return None;
        }
        // (lines across the container's have no baseline for it)
        if child.writing_mode().swaps_axes() != self.frame().swaps_axes() {
            return None;
        }
        let layout = child.unrounded_layout();
        let moved = match style.position() {
            taffy::Position::Relative => {
                let inset = style.inset();
                let px = |inset: LengthPercentageAuto| {
                    inset.maybe_resolve(basis.height, resolve_calc_value)
                };
                px(inset.top).or(px(inset.bottom).map(|bottom: f32| -bottom))
            }
            _ => None,
        };
        let top = layout.location.y - moved.unwrap_or(0.0);
        let is_replaced = child.element_data().is_some_and(is_replaced_element);
        let is_button =
            (style.flags).intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT);
        // (a `<textarea>` scrolls whatever its `overflow`)
        let is_text_area = (child.element_data())
            .is_some_and(|element| element.name.local == markup5ever::local_name!("textarea"));
        let scrolls = style.overflow().y.is_scroll_container() && !is_button && !is_replaced;
        if scrolls || is_text_area {
            let margin = (style.margin().bottom).resolve_or_zero(basis.width, resolve_calc_value);
            return Some(top + layout.size.height + margin);
        }
        let own: Baselines = child.layout_data().baselines;
        let own = match child.taffy_display() {
            _ if child.flags.is_table_root() => None,
            Display::Flex | Display::Grid | Display::GridLanes => own.first,
            _ => own.last,
        };
        own.map(|own| top + own)
    }

    #[cfg(feature = "floats")]
    fn floats(style: &impl BlockItemStyle) -> bool {
        style.float().is_floated()
    }

    #[cfg(not(feature = "floats"))]
    fn floats(_: &impl BlockItemStyle) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, test_html};

    /// How far down an `inline-block` of one line is beside one of `content`, in a block and in a
    /// flex item, whose lines are measured before
    fn beside(style: &str, content: &str) -> f32 {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let line = |id| {
            format!(
                "<div><div class=i id={id}1>x</div><div class=i id={id}2 style='{style}'>{content}</div><div class=i id={id}3>y</div></div>"
            )
        };
        let html = format!(
            "<!doctype html><style>body {{ font: 20px/20px 'Go Mono' }} p {{ margin: 0 }}
             .i {{ font: inherit; display: inline-block }} table {{ border-spacing: 0 }}
             td {{ padding: 0 }}</style>
             {}<div style='display: flex'>{}</div>",
            line("a"),
            line("b"),
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let top = |id: &str| {
            let id = doc.get_element_by_id(id).unwrap();
            doc.nodes[id].absolute_position(0.0, 0.0).y
        };
        let down = top("a1") - top("a2");
        assert_eq!(top("b1") - top("b2"), down, "{content}");
        assert_eq!(top("a3") - top("a2"), down, "{content}");
        down
    }

    /// That of a line that ends its column is not one of the next column
    #[test]
    fn a_line_at_the_end_of_a_column_is_in_that_column() {
        let line = "<div style='height: 20px'><b style='display: inline-block; height: 20px; width: 9px'></b></div>";
        let columns = format!("<div style='columns: 2; width: 100px'>{line}{line}</div>");
        assert_eq!(beside("", &columns), beside("", line));
    }

    /// The values are Chrome 159's
    #[test]
    fn a_box_of_blocks_sits_on_its_last_line() {
        for (content, down) in [
            ("<p>a<p>b", 20.0),
            ("a<p>b", 20.0),
            ("<i>a<p>b</p></i>", 20.0),
            ("<div><p>a<p>b<p style='height: 5px'></div>", 20.0),
            (
                "<p>a<p style='float: left'>b",
                if cfg!(feature = "floats") { 0.0 } else { 20.0 },
            ),
            ("<p>a<p style='position: absolute'>b", 0.0),
            ("<p>a<p style='position: relative; top: 7px'>b", 20.0),
            (
                "<div style='height: 90px'><p>a<p style='position: relative; top: 10%'>b</div>",
                20.0,
            ),
            ("<p>a<p style='visibility: hidden'>b", 20.0),
            ("<p>a<p><br>", 20.0),
            ("<p>a<p style='contain: layout'>b", 0.0),
            ("<p>a<div style='display: flex'>b</div><p>", 20.0),
            (
                "<div style='display: flex; flex-direction: column'><p>a<p>b</div>",
                0.0,
            ),
            ("<div style='display: grid'><p>a<p>b</div>", 0.0),
            ("<p>a<table><tr><td>b</table>", 0.0),
            ("<p>a<img style='display: block; height: 9px'>", 0.0),
            (
                "<p>a<div style='display: list-item; list-style: decimal; margin-left: 40px'></div>",
                20.0,
            ),
        ] {
            assert_eq!(beside("", content), down, "{content}");
        }
    }

    /// (its baseline, 16px down its line, on the bottom margin edge of what scrolls)
    #[test]
    fn what_scrolls_gives_its_bottom_margin_edge() {
        let line = beside("", "<p style='overflow: hidden; height: 60px'>b") - 60.0;
        assert!((-20.0..-10.0).contains(&line), "{line}");
        for (content, bottom) in [
            (
                "<p>a<p style='overflow: hidden; margin-bottom: 7px'>b",
                47.0,
            ),
            ("<p>a<p style='overflow: hidden; height: 0'>b", 20.0),
            (
                "<p>a<textarea style='display: block; height: 30px; box-sizing: border-box; margin: 0'></textarea>",
                50.0,
            ),
            ("<table><tr><td>b</table>", 20.0),
        ] {
            assert_eq!(beside("", content), bottom + line, "{content}");
        }
        assert_eq!(beside("", "<p>a<p style='overflow: clip'>b"), 20.0);
    }

    #[test]
    fn columns_give_the_lowest_of_their_last_lines() {
        let columns = "columns: 2; column-gap: 0; column-fill: auto; height: 60px; width: 100px; orphans: 1; widows: 1";
        assert_eq!(beside(columns, "<p>a<br>b<br>a"), 40.0);
        assert_eq!(beside(columns, "<p>a<br>b<br>a<br>b"), 40.0);
        assert_eq!(beside(columns, "a<br>b"), 20.0);
        let first = format!("{columns}; baseline-source: first");
        assert_eq!(beside(&first, "<p style='height: 60px'><p>a"), 0.0);
        assert_eq!(
            beside(&first, "<p style='height: 20px'></p><p>a<br>b<br>a"),
            0.0
        );
    }

    #[test]
    fn baseline_source_chooses_the_first_line() {
        assert_eq!(beside("baseline-source: first", "<p>a<p>b"), 0.0);
        assert_eq!(beside("height: 5px", "<p>a<p>b<p>a"), 40.0);
        assert_eq!(beside("display: inline-flex", "<div><p>a<p>b</div>"), 0.0);
    }

    #[cfg(feature = "writing-mode")]
    #[test]
    fn a_box_with_lines_across_has_no_baseline() {
        let across = "writing-mode: vertical-rl; height: 20px";
        assert_eq!(beside("", &format!("<p>a<p style='{across}'>b")), 0.0);
        let scrolling = format!("<p>a<p style='{across}; overflow: hidden'>b");
        assert_eq!(beside("", &scrolling), 0.0);
        assert_eq!(beside("", "<p>a<p style='overflow: hidden'>b"), 23.0);
    }

    /// Laying out a box for its baselines does not double with every box around it
    #[test]
    fn nested_boxes_are_laid_out_in_time() {
        let nested = (0..14).fold("<p>a<p>b".to_owned(), |inner, _| {
            format!("<p>a</p><div>x<div class=i>{inner}</div></div>")
        });
        let start = std::time::Instant::now();
        beside("", &nested);
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
    }
}
