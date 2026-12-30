//! acrender: what a box scrolls over with the transforms of what it holds (css-overflow-3 §2.2,
//! `LayoutObject::AddLayoutOverflowFromChild` in Blink). Taffy adds up the boxes where layout put
//! them. Here, once the transforms of its children are worked out, a box that holds a transformed
//! one takes each child's reach where the transform shows it. What the flow itself takes in a box
//! that scrolls (its children's own places, with their margins and its padding) stays.
//!
//! The result replaces `scrollable_overflow_rect` in `final_layout`, which everything that scrolls
//! or measures reads; that of the layout is kept beside it ([`Moved`]) for when it is worked out
//! again. A rounding of the layout keeps the replaced one until then (`Node::laid_out`).
use crate::layout::display::LaysOut as _;
use acss::properties::keywords::Position;
use kurbo::Rect;
use taffy::{CoreStyle as _, ScrollableOverflow};

use super::inline::boxes::overflow_reach;
use crate::BaseDocument;
use crate::node::{Node, SpecialElementData};
use crate::traits::node_id::NodeId;

/// Lengths closer than this are the same
const NEAR: f32 = 1.0 / 32.0;

/// The scrollable overflow of a box that holds a transformed one
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moved {
    /// With the transforms
    pub shown: ScrollableOverflow,
    /// As layout had it
    pub laid: ScrollableOverflow,
}

impl Node {
    /// What the box scrolls over, when transforms of what it holds change that
    pub fn moved_overflow(&self) -> Option<ScrollableOverflow> {
        self.layout_data().moved.as_deref().map(|moved| moved.shown)
    }
}

fn union(all: &mut Option<Rect>, area: Option<Rect>) {
    *all = match (*all, area) {
        (Some(all), Some(area)) => Some(all.union(area)),
        (all, area) => all.or(area),
    };
}

impl BaseDocument {
    /// What the box `id` adds to the scrollable overflow of the one around it, in its own border
    /// box (CSS px): the box, and what it lets out. `None` when that is nothing
    fn let_out_by(&self, id: NodeId, laid: bool) -> Option<Rect> {
        let node = &self.nodes[id];
        let mut layout = *node.final_layout();
        layout.location = taffy::Point::ZERO;
        if let Some(moved) = node.layout_data().moved.as_deref().filter(|_| laid) {
            layout.scrollable_overflow_rect = moved.laid;
        }
        let style = self.layout_style_in(node, Default::default());
        let lets_out = (style.overflow(), style.contain());
        let reach = overflow_reach(
            &layout,
            taffy::Point::ZERO,
            lets_out,
            super::inline::Scrolls::No,
        )?;
        Some(Rect::new(
            f64::from(reach.left),
            f64::from(reach.top),
            f64::from(reach.right),
            f64::from(reach.bottom),
        ))
    }

    /// That of a box in space, where its 3D rendering context shows it (device px)
    pub(super) fn reach_in_space(&self, id: NodeId, scale: f64) -> Rect {
        let reach = self.let_out_by(id, false).unwrap_or_default();
        reach.scale_from_origin(scale)
    }

    /// The boxes the box `id` places
    fn placed_by(&self, id: NodeId) -> Vec<NodeId> {
        let node = &self.nodes[id];
        let children = node.layout_children.borrow();
        let hoisted = node.hoisted_children.borrow();
        let in_flow = (children.iter().flatten())
            .copied()
            .chain([node.before(), node.after()].into_iter().flatten())
            .filter(|&child| !self.nodes[child].is_out_of_flow())
            .filter(|&child| !self.is_suppressed(child) || self.is_behind_cut(child));
        let is_root = self.root_element().id == id;
        let fixed = |child: &Node| {
            (child.style()).is_some_and(|style| *style.groups.position() == Position::Fixed)
        };
        let hoisted = (hoisted.iter().copied())
            .filter(|&child| self.nodes.get(child).is_some_and(|c| !is_root || !fixed(c)));
        in_flow.chain(hoisted).collect()
    }

    /// Works out what the box `id` scrolls over: the transforms of what it holds are known. Whether
    /// that is another area now
    pub(crate) fn settle_scrolled_area(&mut self, id: NodeId, scale: f64) -> bool {
        let node = &self.nodes[id];
        let before = node.final_layout().scrollable_overflow_rect;
        let known = node.layout_data().moved.as_deref().copied();
        let laid = known.map_or(before, |moved| moved.laid);
        let is_moved = |id: &NodeId| {
            let child = &self.nodes[*id];
            self.is_placed_in_space(*id, scale)
                || child.transform().is_some()
                || child.space().is_some()
                || child.cut_to().is_some()
                || child.layout_data().moved.is_some()
        };
        let children = self.placed_by(id);
        let shown = match children.iter().any(is_moved) {
            true => self.scrolled_area(id, laid, &children, scale),
            false => laid,
        };
        if shown == before && known.is_some() == (shown != laid) {
            return false;
        }
        self.nodes[id].layout_data_mut().moved =
            (shown != laid).then(|| Box::new(Moved { shown, laid }));
        self.nodes[id].final_layout_mut().scrollable_overflow_rect = shown;
        shown != before
    }

    fn scrolled_area(
        &self,
        id: NodeId,
        laid: ScrollableOverflow,
        children: &[NodeId],
        scale: f64,
    ) -> ScrollableOverflow {
        let node = &self.nodes[id];
        let layout = node.final_layout();
        let scrolls = node.is_scroll_container();
        let is_root = self.root_element().id == id;
        let reversed = match is_root {
            true => self.viewport_is_reversed(),
            false => laid.is_reversed(),
        };
        let inner = kurbo::Size::new(
            f64::from(layout.size.width - layout.border.left - layout.border.right),
            f64::from(layout.size.height - layout.border.top - layout.border.bottom),
        );
        // (what is all before the start of what scrolls is out of reach)
        let reachable = |area: &Rect| {
            let across = match reversed.x {
                true => area.x0 < inner.width,
                false => area.x1 > 0.0,
            };
            let down = match reversed.y {
                true => area.y0 < inner.height,
                false => area.y1 > 0.0,
            };
            !(scrolls || is_root) || across && down
        };

        let (mut as_laid, mut as_shown) = (None, None);
        for &child in children {
            let node = &self.nodes[child];
            let (at, stuck) = (node.final_layout().location, node.sticky_offset());
            let at = kurbo::Vec2::new(
                f64::from(at.x - stuck.x - layout.border.left),
                f64::from(at.y - stuck.y - layout.border.top),
            );
            let own = self.let_out_by(child, true).map(|area| area + at);
            union(&mut as_laid, own.filter(reachable));
            // (the root of a 3D rendering context answers for all its members)
            if self.is_placed_in_space(child, scale) {
                continue;
            }
            let shown = match (node.space(), node.transform().as_deref()) {
                (Some(space), _) => space.scrolled_area(),
                (None, transform) => self.let_out_by(child, false).map(|area| match transform {
                    Some(transform) => transform.transform_rect_bbox(area.scale_from_origin(scale)),
                    None => area.scale_from_origin(scale),
                }),
            };
            // (a float in a box that can be cut off)
            let shown = match node.cut_to() {
                Some(cut) => shown.map(|area| area.intersect(cut.scale_from_origin(scale))),
                None => shown,
            };
            let shown = shown
                .filter(|area| area.is_finite() && !area.is_zero_area())
                .map(|area| area.scale_from_origin(1.0 / scale) + at);
            union(&mut as_shown, shown.filter(reachable));
        }

        // what is not of the children is of the flow: the lines of the box, and in one that scrolls
        // the room its children take there
        let flow = match self.is_flow_known(node) {
            true => self.flow_area(node, children, scrolls),
            false => None,
        };
        let (old, new) = (as_laid.unwrap_or_default(), as_shown.unwrap_or_default());
        let side = |laid: f32, old: f64, new: f64, flow: Option<f64>, sign: f64| {
            let laid = f64::from(laid);
            let from_flow = (laid - old) * sign > f64::from(NEAR);
            let base = match flow {
                Some(flow) if !from_flow => flow.min(laid * sign) * sign,
                _ => laid,
            };
            ((base * sign).max(new * sign).max(0.0) * scale).round() / scale * sign
        };
        let rect = laid.rect();
        ScrollableOverflow::new(
            taffy::Rect {
                left: match (scrolls || is_root) && !reversed.x {
                    true => rect.left,
                    false => side(rect.left, old.x0, new.x0, flow.map(|f| -f.x0), -1.0) as f32,
                },
                top: match (scrolls || is_root) && !reversed.y {
                    true => rect.top,
                    false => side(rect.top, old.y0, new.y0, flow.map(|f| -f.y0), -1.0) as f32,
                },
                right: match scrolls && reversed.x {
                    true => rect.right,
                    false => side(rect.right, old.x1, new.x1, flow.map(|f| f.x1), 1.0) as f32,
                },
                bottom: match scrolls && reversed.y {
                    true => rect.bottom,
                    false => side(rect.bottom, old.y1, new.y1, flow.map(|f| f.y1), 1.0) as f32,
                },
            },
            laid.is_reversed(),
        )
    }

    /// Whether [`Self::flow_area`] knows all that the box holds by itself
    fn is_flow_known(&self, node: &Node) -> bool {
        #[cfg(feature = "writing-mode")]
        if node.layout_data().writing_mode.is_vertical() {
            return false;
        }
        // (a table holds its cells and nothing else, and does not scroll)
        if matches!(node.element_data(), Some(element) if matches!(element.special_data, SpecialElementData::TableRoot(_)))
        {
            return !node.clips_overflow();
        }
        let ordinary = matches!(
            node.taffy_display(),
            taffy::Display::Block
                | taffy::Display::Flex
                | taffy::Display::FlowRoot
                | taffy::Display::Grid
                | taffy::Display::GridLanes
        );
        ordinary
            && node.layout_data().columns.is_none()
            && node
                .element_data()
                .is_none_or(|element| matches!(element.special_data, SpecialElementData::None))
    }

    /// What the lines of the box take, and in one that scrolls its children in the flow with their
    /// margins and its padding, from its padding box (CSS px)
    fn flow_area(&self, node: &Node, children: &[NodeId], scrolls: bool) -> Option<Rect> {
        let layout = node.final_layout();
        let (border, padding) = (layout.border, layout.padding);
        let mut flow = Rect::ZERO;
        let mut take = |left: f32, top: f32, right: f32, bottom: f32| {
            let pad = |side: f32| if scrolls { side } else { 0.0 };
            flow = flow.union(Rect::new(
                f64::from(left - pad(padding.left)),
                f64::from(top - pad(padding.top)),
                f64::from(right + pad(padding.right)),
                f64::from(bottom + pad(padding.bottom)),
            ));
        };
        if let Some(text) =
            (node.element_data()).and_then(|element| element.inline_layout_data.as_deref())
        {
            let scale = text.layout.scale().max(f32::MIN_POSITIVE);
            let (x, y) = (padding.left, padding.top + text.block_offset);
            let (width, height) = match text.lines_shown() {
                None => (text.layout.width(), text.layout.height()),
                // (what is cut off is not scrolled to, but in the box that is cut off itself)
                Some(_) if scrolls && text.whole.is_some() => text.whole.unwrap_or_default(),
                Some(shown) => {
                    let (mut width, mut height) = (0.0_f32, 0.0_f32);
                    for line in text.layout.lines().take(shown) {
                        let line = line.metrics();
                        width = width.max(line.advance - line.hanging_advance);
                        height = height.max(line.block_max_coord);
                    }
                    if let Some((mark, layout)) = text.shown_mark() {
                        width = width.max(mark.x + layout.full_width());
                        height = height.max(mark.alone.unwrap_or(0.0));
                    }
                    (width, height)
                }
            };
            take(x, y, x + width / scale, y + height / scale);
        } else if scrolls {
            for &child in children {
                let node = &self.nodes[child];
                if node.is_out_of_flow() {
                    continue;
                }
                let child = node.final_layout();
                let stuck = node.sticky_offset();
                let moved = super::overflow::relative_offset(
                    &self.layout_style_in(node, Default::default()),
                );
                let x = child.location.x - stuck.x - moved.x - border.left;
                let y = child.location.y - stuck.y - moved.y - border.top;
                take(
                    x - child.margin.left,
                    y - child.margin.top,
                    x + child.size.width + child.margin.right,
                    y + child.size.height + child.margin.bottom,
                );
            }
        }
        if scrolls
            && node.taffy_display().is_grid()
            && let Some(tracks) = node.grid_tracks()
        {
            let (x, y) = (border.left, border.top);
            take(
                tracks.left - x,
                tracks.top - y,
                tracks.right - x,
                tracks.bottom - y,
            );
        }
        Some(flow)
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, Point, test_html};

    fn page(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let style = "body { margin: 0 } #s { width: 100px; height: 100px; overflow: scroll; scrollbar-width: none } \
                     .b { width: 50px; height: 50px }";
        let html = format!("<!DOCTYPE html><style>{style}</style>{body}");
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// How far `#s` scrolls
    fn range(doc: &BaseDocument) -> (f32, f32) {
        let layout = doc.nodes[doc.get_element_by_id("s").unwrap()].final_layout();
        (layout.scroll_width(), layout.scroll_height())
    }

    fn range_of(css: &str, inner: &str) -> (f32, f32) {
        range(&page(&format!("<div id=s style='{css}'>{inner}</div>")))
    }

    fn boxed(css: &str, inner: &str) -> String {
        format!("<div class=b style='{css}'>{inner}</div>")
    }

    /// As in Chrome 159
    #[test]
    fn what_a_transform_shows_past_the_end_is_scrolled_to() {
        let of = |css: &str| range_of("", &boxed(css, ""));
        assert_eq!(of("transform: translate(80px, 90px)"), (30.0, 40.0));
        assert_eq!(of("translate: 80px 90px"), (30.0, 40.0));
        assert_eq!(of("transform: translate(-80px, -90px)"), (0.0, 0.0));
        assert_eq!(of("transform: scale(4)"), (25.0, 25.0));
        assert_eq!(of("transform: rotateY(60deg) translateX(300px)").1, 0.0);
        assert_eq!(
            of("display: inline-block; transform: translateX(80px)").0,
            30.0
        );
        assert_eq!(
            of("transform: translateX(60px); overflow: hidden; width: 120px").0,
            80.0
        );
        let small = "width: 200px; height: 200px; transform: scale(.25); transform-origin: 0 0";
        assert_eq!(of(small), (100.0, 100.0));
        let moved = boxed("transform: translate(60px, 70px)", "");
        assert_eq!(
            range_of("", &boxed("transform: translateX(20px)", &moved)),
            (30.0, 20.0)
        );
        let doubled = boxed("transform: scale(2); transform-origin: 0 0", &moved);
        assert_eq!(range_of("", &doubled), (120.0, 140.0));
        let moved = boxed("transform: translate(80px, 90px)", "");
        assert_eq!(range_of("padding: 10px", &moved), (20.0, 30.0));
        let left = boxed("transform: translate(-80px, 90px)", "");
        assert_eq!(range_of("direction: rtl", &left), (30.0, 40.0));
        let absolute = boxed("position: absolute; transform: translateX(80px)", "");
        assert_eq!(range_of("position: relative", &absolute).0, 30.0);
        // what is centered at the end of a box is not past it
        let centered = "position: absolute; left: 100%; transform: translateX(-100%)";
        for display in ["block", "flex", "grid"] {
            let around = format!("position: relative; display: {display}");
            let within = |scrolls: &str| {
                let css = format!("{around}; width: 100px; height: 60px; {scrolls}");
                format!("<div style='{css}'>{}</div>", boxed(centered, ""))
            };
            assert_eq!(range_of(&around, &boxed(centered, "")).0, 0.0, "{display}");
            let outer = format!("display: {display}");
            assert_eq!(range_of(&outer, &within("")).0, 0.0, "{display}");
            assert_eq!(range_of(&outer, &within("overflow: auto")).0, 0.0);
        }
        let area = "display: grid; grid-template: 150px / 160px";
        let gone = boxed("transform: translate(-90px, -90px)", "");
        assert_eq!(range_of(area, &gone), (60.0, 50.0));
        // a grid scrolls over its tracks, with an item in them or not
        assert_eq!(range_of(area, ""), (60.0, 50.0));
        let padded = format!("{area}; padding: 10px");
        assert_eq!(range_of(&padded, ""), (60.0, 50.0));
        assert_eq!(range_of(&format!("{area}; direction: rtl"), "").1, 50.0);
        assert_eq!(
            range_of(&format!("{area}; overflow: visible"), ""),
            (0.0, 0.0)
        );
        assert_eq!(range_of("", &absolute).0, 0.0);
    }

    #[test]
    fn what_is_scrolled_follows_a_transform_and_a_layout() {
        let mut doc = page("<div id=s><div id=t class=b></div></div><div id=o class=b></div>");
        let [s, t, o] = ["s", "t", "o"].map(|name| doc.get_element_by_id(name).unwrap());
        doc.set_style_property(t, "transform", "translateX(120px)");
        doc.resolve(0.0);
        assert_eq!(range(&doc).0, 70.0);
        // a layout elsewhere leaves it
        doc.set_style_property(o, "width", "60px");
        doc.resolve(0.0);
        assert_eq!(range(&doc).0, 70.0);
        doc.scroll_node_by(s, -60.0, 0.0, |_| {});
        assert_eq!(*doc.nodes[s].scroll_offset(), Point { x: 60.0, y: 0.0 });
        doc.set_style_property(t, "width", "30px");
        doc.resolve(0.0);
        assert_eq!(range(&doc).0, 50.0);
        assert_eq!(doc.nodes[s].scroll_offset().x, 50.0);
        doc.set_style_property(t, "transform", "none");
        doc.resolve(0.0);
        assert_eq!(range(&doc).0, 0.0);
        assert_eq!(doc.nodes[s].scroll_offset().x, 0.0);
    }

    /// A box that sticks is where it was in the flow to what it is scrolled in
    #[test]
    fn a_stuck_box_with_a_transform_does_not_make_room_as_it_moves() {
        let stuck = "position: sticky; top: 0; transform: translateY(80px)";
        let body = format!(
            "<div id=s>{}<div class=b style='height: 300px'></div></div>",
            boxed(stuck, "")
        );
        let mut doc = page(&body);
        let s = doc.get_element_by_id("s").unwrap();
        for _ in 0..3 {
            doc.scroll_node_by(s, 0.0, -500.0, |_| {});
            doc.resolve(0.0);
            assert_eq!(range(&doc).1, 250.0);
            assert_eq!(doc.nodes[s].scroll_offset().y, 250.0);
        }
    }

    #[test]
    fn the_page_scrolls_to_what_a_transform_shows() {
        let far = "position: absolute; left: 0; top: 0; transform: translate(3000px, 4000px)";
        let doc = page(&boxed(far, ""));
        let size = doc.viewport_scroll_size();
        assert_eq!((size.width, size.height), (3050.0, 4050.0));
        let fixed = "position: fixed; left: 0; top: 0; transform: translate(3000px, 4000px)";
        let size = page(&boxed(fixed, "")).viewport_scroll_size();
        assert_eq!((size.width, size.height), (800.0, 600.0));
    }
}
