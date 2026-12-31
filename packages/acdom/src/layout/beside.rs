//! acrender: what is beside floats in a block container that is as wide as its contents. A box that
//! no float overlaps (it has a block formatting context of its own, or is a table or an image) and
//! lines of text go beside the floats before them where there is room, so that room is theirs together.
//! Taffy makes the container only as wide as the wider of the two. It adds up floats, so for as long as
//! the width is looked for such a box is one of those.

use taffy::{
    AvailableSpace, BlockItemStyle, BoxSizing, Clear, CoreStyle, Line, MaybeMath, MaybeResolve,
    ResolveOrZero,
};

use super::{LayoutPassState, resolve_calc_value};
use crate::maps::HashMap;
use crate::{NodeId, dom_node_id, taffy_node_id};

/// What of a container is beside floats, each with its margins at both sides as far as they reach
/// further than those, and what the floats before it have nothing to do with
#[derive(Default)]
pub(crate) struct Beside {
    margins: HashMap<NodeId, Line<f32>>,
    apart: crate::maps::HashSet<NodeId>,
}

impl Beside {
    pub(super) fn margins(&self, child: NodeId) -> Option<Line<f32>> {
        self.margins.get(&child).copied()
    }

    pub(super) fn is_apart(&self, child: NodeId) -> bool {
        self.apart.contains(&child)
    }
}

impl LayoutPassState<'_> {
    /// What is beside floats in `container`, if anything
    pub(super) fn find_beside_floats(
        &mut self,
        container: taffy::NodeId,
        room: AvailableSpace,
    ) -> Option<Beside> {
        if room == AvailableSpace::MinContent || !self.nodes.has_floats() {
            return None;
        }
        let children: Vec<NodeId> = self.child_ids_of(container);
        let is_float = |tree: &Self, child| tree.nodes[child].is_float();
        if !children.iter().any(|&child| is_float(self, child)) {
            return None;
        }
        let mut beside = Beside::default();
        // The floats there still are at the left and at the right
        let mut floats: Line<Vec<NodeId>> = Line {
            start: Vec::new(),
            end: Vec::new(),
        };
        let mut is_after = false;
        for child in children {
            let is_float = is_float(self, child);
            if !is_float && !self.is_in_flow(child) {
                continue;
            }
            // (a block whose lines are beside them is no wider for it, and nothing after it is)
            if !is_float && self.shares_floats(child) {
                floats.start.clear();
                floats.end.clear();
                is_after = true;
                continue;
            }
            let style = self.child_layout_style(&self.nodes[child]);
            let (side, clear) = (style.float(), style.clear());
            drop(style);
            if matches!(clear, Clear::Left | Clear::Both) {
                floats.start.clear();
            }
            if matches!(clear, Clear::Right | Clear::Both) {
                floats.end.clear();
            }
            if is_float {
                if std::mem::take(&mut is_after) {
                    beside.apart.insert(child);
                }
                match side {
                    taffy::Float::Right => floats.end.push(child),
                    _ => floats.start.push(child),
                }
                continue;
            }
            if floats.start.is_empty() && floats.end.is_empty() {
                continue;
            }
            let margin = self.margins_across(child);
            let start = self.reach_of(margin.start, &std::mem::take(&mut floats.start));
            let end = self.reach_of(margin.end, &std::mem::take(&mut floats.end));
            if std::mem::take(&mut is_after) {
                beside.apart.insert(child);
            }
            beside.margins.insert(child, Line { start, end });
            is_after = true;
        }
        (!beside.margins.is_empty()).then_some(beside)
    }

    /// Whether floats before `child`, a block in the flow, are beside what is in it and not beside itself
    fn shares_floats(&self, child: NodeId) -> bool {
        let node = &self.nodes[child];
        if matches!(node.data, crate::NodeData::AnonymousBlock(_)) && node.flags.is_inline_root() {
            return false;
        }
        let style = self.child_layout_style(node);
        let overflow = style.overflow();
        style.is_block()
            && !style.is_table()
            && !style.is_replaced()
            && !overflow.x.is_scroll_container()
            && !overflow.y.is_scroll_container()
            && !style.contain().establishes_independent_formatting_context()
            && style.align_content().keyword == taffy::AlignContentKeyword::Normal
    }

    /// How much further than `floats` at a side a box with `margin` there keeps from it: a margin is
    /// over them, and a negative one takes of the room of theirs
    fn reach_of(&mut self, margin: f32, floats: &[NodeId]) -> f32 {
        if margin == 0.0 || floats.is_empty() {
            return margin;
        }
        let width = floats.iter().map(|&float| self.width_of_float(float));
        let width = width.sum::<f32>();
        match margin > 0.0 {
            true => (margin - width).max(0.0),
            false => margin.max(-width),
        }
    }

    fn margins_across(&self, child: NodeId) -> Line<f32> {
        let style = self.child_layout_style(&self.nodes[child]);
        let margin = style.margin().resolve_or_zero(None, resolve_calc_value);
        Line {
            start: margin.left,
            end: margin.right,
        }
    }

    /// How wide `float` is with nothing to keep it from that, with its margins
    fn width_of_float(&mut self, float: NodeId) -> f32 {
        let margin = self.margins_across(float);
        let style = self.child_layout_style(&self.nodes[float]);
        let edges = style.padding().resolve_or_zero(None, resolve_calc_value)
            + style.border().resolve_or_zero(None, resolve_calc_value);
        let more = match style.box_sizing() {
            BoxSizing::ContentBox => edges.horizontal_axis_sum(),
            BoxSizing::BorderBox => 0.0,
        };
        let known = |size: taffy::Dimension| {
            let size = size.maybe_resolve(None, resolve_calc_value);
            size.map(|size: f32| size + more)
        };
        let least = known(style.min_size().width.into());
        let most = known(style.max_size().width.into());
        let width = known(style.size().width).maybe_clamp(least, most);
        drop(style);
        let width = width
            .unwrap_or_else(|| self.width_in(taffy_node_id(float), AvailableSpace::MaxContent));
        (width.max(edges.horizontal_axis_sum()) + margin.start + margin.end).max(0.0)
    }

    fn child_ids_of(&self, container: taffy::NodeId) -> Vec<NodeId> {
        use taffy::TraversePartialTree as _;
        self.child_ids(container).map(dom_node_id).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    fn width_of(html: &str) -> f64 {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(600, 300, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let page = format!(
            "<!doctype html><style>body {{ margin: 0 }} i {{ float: left; width: 50px; height: 30px }}\
             .r {{ float: right; width: 40px }} b {{ display: flow-root }} p {{ margin: 0 }}\
             u {{ display: inline-block; width: 70px; height: 10px }}</style>{html}"
        );
        let mut doc: BaseDocument = crate::test_html::load(&page, config);
        doc.resolve(0.0);
        let id = doc.query_selector("#m").unwrap().unwrap();
        doc.get_client_bounding_rect(id).unwrap().width
    }

    /// Chrome 159
    #[test]
    fn a_box_beside_floats_adds_to_how_wide_what_is_around_them_is() {
        let cases = [
            ("<i></i><b><u></u></b>", 120.0),
            ("<i></i><i class=r></i><b><u></u></b>", 160.0),
            ("<i></i><b style='width: 60px'></b>", 110.0),
            ("<i></i><b style='margin-left: 60px'><u></u></b>", 130.0),
            ("<i></i><b style='margin-left: 20px'><u></u></b>", 120.0),
            ("<i></i><b style='margin-left: -20px'><u></u></b>", 100.0),
            ("<i></i><b style='margin-right: 20px'><u></u></b>", 140.0),
            ("<i></i><b style='clear: left'><u></u></b>", 70.0),
            ("<i class=r></i><b style='clear: left'><u></u></b>", 110.0),
            ("<i></i><p><u></u></p>", 70.0),
            ("<p></p><i></i><u></u>", 120.0),
            ("<i></i><p></p><u></u>", 70.0),
            ("<i></i><p></p><i></i><u></u>", 120.0),
            ("<i></i><b><u></u></b><b><u></u></b>", 120.0),
            ("<i></i><b><u></u></b><i></i>", 120.0),
            ("<i></i><b><u></u></b><i></i><b><u></u><u></u></b>", 190.0),
        ];
        for (html, width) in cases {
            let floated = format!("<div id=m style='float: left'>{html}</div>");
            assert_eq!(width_of(&floated), width, "{html}");
        }
        let narrow = "<div style='width: 100px'><div id=m style='display: inline-block'>\
                      <i></i><b><u></u></b></div></div>";
        assert_eq!(width_of(narrow), 100.0);
        let least = "<div id=m style='width: min-content'><i></i><b><u></u></b></div>";
        assert_eq!(width_of(least), 70.0);
    }
}
