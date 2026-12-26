//! acrender: the width and margins of the root element. It is a block in the page (CSS2 §10.3.3):
//! Taffy fills the page with it, but takes neither its `min-width` and `max-width` for that nor its
//! `auto` margins, and no width of its contents. They are found here, and its style gives them to
//! Taffy as lengths.
use acss_taffy::RootBox;
use taffy::{
    AvailableSpace, CoreStyle as _, LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _,
    NodeId, ResolveOrZero as _, Size,
};

use super::limits::{Keyword, Room, keyword};
use super::{LayoutPassState, dom_node_id, resolve_calc_value};

impl LayoutPassState<'_> {
    /// Sizes the root element `node_id` in a page of the size `page` (in the root's own axes)
    pub(crate) fn size_root(&mut self, node_id: NodeId, page: Size<f32>) {
        self.doc.root_box = None;
        self.doc.root_box = self.root_box(node_id, page);
    }

    fn root_box(&mut self, node_id: NodeId, page: Size<f32>) -> Option<RootBox> {
        let id = dom_node_id(node_id);
        let basis = Some(page.width);
        let style = self.get_core_container_style(node_id);
        if style.position().is_out_of_flow() || style.is_replaced() {
            return None;
        }
        let margins = style.margin();
        let margin = margins.resolve_or_zero(basis, resolve_calc_value);
        let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
        let border = style.border().resolve_or_zero(basis, resolve_calc_value);
        let around = (padding + border).sum_axes();
        let adjustment = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => around,
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let given = style
            .size()
            .maybe_resolve(page.map(Some), resolve_calc_value)
            .maybe_add(adjustment);
        let ratio = style.aspect_ratio();
        let min = style.min_size().width;
        let min = min.maybe_resolve(basis, resolve_calc_value);
        let max = style.max_size().width;
        let max = max.maybe_resolve(basis, resolve_calc_value);
        let table = !style.is_block();
        let float = *style.style.groups.float() != acss::properties::keywords::Float::None;
        let auto = style.size().width.is_auto();
        drop(style);

        let groups = &self.doc.placed_style(&self.nodes[id])?.groups;
        let frame = self.layout_frame();
        let across = |width, height| frame.logical_size(Size { width, height }).width;
        let own = across(keyword(groups.width()), keyword(groups.height()));
        let least = across(keyword(groups.min_width()), keyword(groups.min_height()));
        let most = across(keyword(groups.max_width()), keyword(groups.max_height()));

        let available = (page.width - margin.horizontal_axis_sum()).max(0.0);
        let room = Room {
            child: node_id,
            parent: basis,
            available: AvailableSpace::Definite(available),
        };
        let mut width_of = |keyword| match keyword {
            Keyword::Stretch => available,
            keyword => self.content_width(room, keyword),
        };
        let limit = |limit: Option<f32>| limit.map(|width| width + adjustment.width);
        let mut min = least.map(&mut width_of).or(limit(min));
        let max = most.map(&mut width_of).or(limit(max));
        if table {
            let contents = width_of(Keyword::MinContent);
            min = Some(contents.max(min.unwrap_or(0.0)));
        }
        let by_height = given.height.zip(ratio).filter(|_| auto);
        let by_height = by_height.map(|(height, ratio)| {
            let height = height - adjustment.height;
            height * ratio + adjustment.width
        });
        let width = match (given.width.or(by_height), own) {
            (Some(width), _) => width,
            (None, Some(keyword)) => width_of(keyword),
            (None, None) if table || float => width_of(Keyword::FitContent),
            (None, None) => available,
        };
        let width = width.maybe_clamp(min, max).max(around.width);

        let left = (page.width - width - margin.horizontal_axis_sum()).max(0.0);
        let left = if float { 0.0 } else { left };
        let (before, after) = match (margins.left.is_auto(), margins.right.is_auto()) {
            (true, true) => (left / 2.0, left / 2.0),
            (true, false) => (left, 0.0),
            (false, true) => (0.0, left),
            (false, false) => (0.0, 0.0),
        };
        Some(RootBox {
            width: (!table).then_some(width - adjustment.width),
            margin: taffy::Line {
                start: margin.left + before,
                end: margin.right + after,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    /// Chrome 159 at 1440x868
    #[test]
    fn the_root_is_a_block_in_the_page() {
        let cases: &[(&str, [f64; 4], [f64; 4])] = &[
            ("", [0.0, 0.0, 1440.0, 10.0], [0.0, 0.0, 1440.0, 10.0]),
            (
                "display:flow-root",
                [0.0, 0.0, 1440.0, 10.0],
                [0.0, 0.0, 1440.0, 10.0],
            ),
            (
                "display:flex",
                [0.0, 0.0, 1440.0, 10.0],
                [0.0, 0.0, 72.0, 10.0],
            ),
            (
                "display:inline-flex",
                [0.0, 0.0, 1440.0, 10.0],
                [0.0, 0.0, 72.0, 10.0],
            ),
            (
                "display:grid",
                [0.0, 0.0, 1440.0, 10.0],
                [0.0, 0.0, 1440.0, 10.0],
            ),
            (
                "display:inline-block",
                [0.0, 0.0, 1440.0, 10.0],
                [0.0, 0.0, 1440.0, 10.0],
            ),
            (
                "display:table",
                [0.0, 0.0, 72.0, 10.0],
                [0.0, 0.0, 72.0, 10.0],
            ),
            (
                "overflow:hidden",
                [0.0, 0.0, 1440.0, 10.0],
                [0.0, 0.0, 1440.0, 10.0],
            ),
            (
                "columns:3;column-gap:0",
                [0.0, 0.0, 1440.0, 10.0],
                [0.0, 0.0, 480.0, 10.0],
            ),
            (
                "max-width:500px",
                [0.0, 0.0, 500.0, 10.0],
                [0.0, 0.0, 500.0, 10.0],
            ),
            (
                "max-width:500px;margin:auto",
                [470.0, 0.0, 500.0, 10.0],
                [470.0, 0.0, 500.0, 10.0],
            ),
            (
                "max-width:500px;margin:0 auto 0 30px",
                [30.0, 0.0, 500.0, 10.0],
                [30.0, 0.0, 500.0, 10.0],
            ),
            (
                "max-width:500px;margin-left:auto",
                [940.0, 0.0, 500.0, 10.0],
                [940.0, 0.0, 500.0, 10.0],
            ),
            (
                "width:300px;margin:0 auto",
                [570.0, 0.0, 300.0, 10.0],
                [570.0, 0.0, 300.0, 10.0],
            ),
            (
                "width:fit-content;margin:0 auto",
                [684.0, 0.0, 72.0, 10.0],
                [684.0, 0.0, 72.0, 10.0],
            ),
            (
                "width:max-content;max-width:50px;margin:0 auto",
                [695.0, 0.0, 50.0, 10.0],
                [695.0, 0.0, 50.0, 10.0],
            ),
            (
                "max-width:50%;margin:0 auto;padding:0 10px",
                [350.0, 0.0, 740.0, 10.0],
                [360.0, 0.0, 720.0, 10.0],
            ),
            (
                "max-width:500px;box-sizing:border-box;padding:10px;border:5px solid;margin:20px auto",
                [470.0, 20.0, 500.0, 40.0],
                [485.0, 35.0, 470.0, 10.0],
            ),
            (
                "display:flex;max-width:500px;margin:auto",
                [470.0, 0.0, 500.0, 10.0],
                [470.0, 0.0, 72.0, 10.0],
            ),
            (
                "display:table;margin:0 auto",
                [684.0, 0.0, 72.0, 10.0],
                [684.0, 0.0, 72.0, 10.0],
            ),
            (
                "direction:rtl;max-width:500px",
                [940.0, 0.0, 500.0, 10.0],
                [940.0, 0.0, 500.0, 10.0],
            ),
            (
                "direction:rtl;max-width:500px;margin:0 auto",
                [470.0, 0.0, 500.0, 10.0],
                [470.0, 0.0, 500.0, 10.0],
            ),
            (
                "min-width:2000px;margin:0 auto",
                [0.0, 0.0, 2000.0, 10.0],
                [0.0, 0.0, 2000.0, 10.0],
            ),
            (
                "width:2000px;margin:0 auto",
                [0.0, 0.0, 2000.0, 10.0],
                [0.0, 0.0, 2000.0, 10.0],
            ),
            (
                "width:50%",
                [0.0, 0.0, 720.0, 10.0],
                [0.0, 0.0, 720.0, 10.0],
            ),
            (
                "margin:0 20px",
                [20.0, 0.0, 1400.0, 10.0],
                [20.0, 0.0, 1400.0, 10.0],
            ),
            (
                "position:relative;left:10px;max-width:500px;margin:0 auto",
                [480.0, 0.0, 500.0, 10.0],
                [480.0, 0.0, 500.0, 10.0],
            ),
            (
                "writing-mode:vertical-rl;max-height:300px;margin:auto",
                [1368.0, 284.0, 72.0, 300.0],
                [1368.0, 284.0, 72.0, 300.0],
            ),
            (
                "writing-mode:vertical-lr;max-height:300px;margin:auto",
                [0.0, 284.0, 72.0, 300.0],
                [0.0, 284.0, 72.0, 300.0],
            ),
            (
                "height:50px;margin:auto",
                [0.0, 0.0, 1440.0, 50.0],
                [0.0, 0.0, 1440.0, 10.0],
            ),
            ("float:left", [0.0, 0.0, 72.0, 10.0], [0.0, 0.0, 72.0, 10.0]),
            (
                "position:absolute",
                [0.0, 0.0, 72.0, 10.0],
                [0.0, 0.0, 72.0, 10.0],
            ),
            (
                "position:absolute;max-width:500px;margin:auto;left:0;right:0",
                [470.0, 0.0, 500.0, 10.0],
                [470.0, 0.0, 500.0, 10.0],
            ),
            (
                "aspect-ratio:2;max-width:400px",
                [0.0, 0.0, 400.0, 200.0],
                [0.0, 0.0, 400.0, 10.0],
            ),
            (
                "max-width:500px;margin:auto;position:fixed;inset:0",
                [470.0, 0.0, 500.0, 868.0],
                [470.0, 0.0, 500.0, 10.0],
            ),
            (
                "width:30px;margin:0 auto;min-width:40px",
                [700.0, 0.0, 40.0, 10.0],
                [700.0, 0.0, 40.0, 10.0],
            ),
        ];
        for (style, root, body) in cases {
            if style.contains("vertical") && cfg!(not(feature = "writing-mode"))
                || style.contains("float") && cfg!(not(feature = "floats"))
            {
                continue;
            }
            let config = DocumentConfig {
                viewport: Some(Viewport::new(1440, 868, 1.0, ColorScheme::Light)),
                ..DocumentConfig::default()
            };
            let page = format!(
                "<!doctype html><html style=\"{style}\"><head></head><body style=\"margin:0\">\
                 <div style=\"width:72px;height:10px;contain:size\"></div></body></html>"
            );
            let mut doc: BaseDocument = crate::test_html::load(&page, config);
            doc.resolve(0.0);
            let place = |id| {
                let rect = doc.get_client_bounding_rect(id).unwrap();
                [rect.x, rect.y, rect.width, rect.height]
            };
            assert_eq!(place(doc.root_element().id), *root, "{style}: the root");
            let of_body = place(doc.find_body_node().unwrap().id);
            assert_eq!(of_body, *body, "{style}: the body");
        }
    }
}
