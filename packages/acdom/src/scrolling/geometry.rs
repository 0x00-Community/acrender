//! acrender: where boxes are in the content a scroller moves: its scrollport and the part of it
//! scrolls aim at (`scroll-padding`), and an element's box in it with the space it asks for around
//! itself (`scroll-margin`). Axes are indexed: 0 is x, 1 is y.

use acss::ComputedStyle;
use acss::properties::keywords::{Direction, WritingMode};
use acss::values::effects::Contain;
use acss::values::scroll::AutoOrOf;
use kurbo::{Insets, Rect, Size};
use markup5ever::local_name;

use super::ScrollTarget;
use crate::traits::node_id::NodeId;
use crate::util::Point;
use crate::{BaseDocument, Homography};

/// From one edge to the other, in one axis
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Span {
    pub(crate) start: f64,
    pub(crate) end: f64,
}

impl Span {
    pub(crate) fn len(self) -> f64 {
        self.end - self.start
    }

    /// The span of `rect` in the axis `axis`
    pub(crate) fn of(rect: Rect, axis: usize) -> Self {
        match axis {
            0 => Span {
                start: rect.x0,
                end: rect.x1,
            },
            _ => Span {
                start: rect.y0,
                end: rect.y1,
            },
        }
    }
}

/// Which way a style's block and inline axes go
#[derive(Clone, Copy, Debug)]
pub(crate) struct Flow {
    /// The physical axis of the block axis
    pub(crate) block: usize,
    /// Whether the block axis runs from right to left
    pub(crate) block_reversed: bool,
    /// Whether the inline axis runs from right to left, or from bottom to top
    pub(crate) inline_reversed: bool,
}

impl Flow {
    const HORIZONTAL: Self = Flow {
        block: 1,
        block_reversed: false,
        inline_reversed: false,
    };

    pub(crate) fn of(style: &ComputedStyle) -> Self {
        let rtl = *style.groups.direction() == Direction::Rtl;
        let mode = *style.groups.writing_mode();
        Flow {
            block: usize::from(mode == WritingMode::HorizontalTb),
            block_reversed: matches!(mode, WritingMode::VerticalRl | WritingMode::SidewaysRl),
            inline_reversed: rtl != (mode == WritingMode::SidewaysLr),
        }
    }
}

/// `value`, or the closest to it from `least` to `most`; unlike `f64::clamp` there for any three
pub(crate) fn between(value: f64, least: f64, most: f64) -> f64 {
    value.min(most).max(least)
}

pub(crate) fn along(point: Point<f64>, axis: usize) -> f64 {
    match axis {
        0 => point.x,
        _ => point.y,
    }
}

impl BaseDocument {
    /// The element whose style says how `target` scrolls: the root for the viewport
    pub(crate) fn scroller_style(&self, target: ScrollTarget) -> Option<&ComputedStyle> {
        let node = match self.canonical_scroll_target(target) {
            ScrollTarget::Node(id) => self.nodes.get(id)?,
            ScrollTarget::Viewport => self.try_root_element()?,
        };
        node.style().map(|style| &**style)
    }

    /// Which way the content of `target` goes. The viewport takes that of the body, as it does the
    /// body's `overflow` (css-writing-modes-3 §8), unless the root or the body is contained
    pub(crate) fn flow_of(&self, target: ScrollTarget) -> Flow {
        let mut style = self.scroller_style(target);
        if self.canonical_scroll_target(target) == ScrollTarget::Viewport
            && style.is_some_and(|style| *style.groups.contain() == Contain::None)
            && let Some(body) = self.try_root_element().and_then(|root| {
                root.children
                    .iter()
                    .filter_map(|id| self.nodes.get(*id))
                    .find(|node| node.data.is_element_with_tag_name(&local_name!("body")))?
                    .style()
            })
            && *body.groups.contain() == Contain::None
        {
            style = Some(&**body);
        }
        style.map_or(Flow::HORIZONTAL, Flow::of)
    }

    /// How large the scrollport of `target` is
    pub(crate) fn scroll_port(&self, target: ScrollTarget) -> Size {
        match self.canonical_scroll_target(target) {
            ScrollTarget::Viewport => {
                let scale = self.viewport.scale_f64();
                let (width, height) = self.viewport.window_size;
                let bars = self.nodes.styled_bars.room_in_viewport();
                Size::new(
                    (f64::from(width) / scale - f64::from(bars.width)).max(0.0),
                    (f64::from(height) / scale - f64::from(bars.height)).max(0.0),
                )
            }
            ScrollTarget::Node(id) => self.nodes.get(id).map_or(Size::ZERO, |node| {
                Size::new(
                    f64::from(node.client_width()),
                    f64::from((node.client_height() - self.legend_room(id)).max(0.0)),
                )
            }),
        }
    }

    /// The part of its scrollport that scrolls of `target` aim at: without its `scroll-padding`
    pub(crate) fn scroll_region(&self, target: ScrollTarget) -> Rect {
        let port = self.scroll_port(target);
        let whole = port.to_rect();
        let Some(style) = self.scroller_style(target) else {
            return whole;
        };
        let used = |padding: &acss::values::scroll::ComputedScrollPadding, basis: f64| match padding
        {
            AutoOrOf::Auto => 0.0,
            AutoOrOf::Value(length) => f64::from(length.resolve(basis as f32)),
        };
        let groups = &style.groups;
        let left = used(groups.scroll_padding_left(), port.width);
        let top = used(groups.scroll_padding_top(), port.height);
        let right = port.width - used(groups.scroll_padding_right(), port.width);
        let bottom = port.height - used(groups.scroll_padding_bottom(), port.height);
        Rect::new(left, top, right.max(left), bottom.max(top))
    }

    /// Whether `node` is positioned against the viewport itself and does not move with it
    pub(crate) fn is_fixed_to_viewport(&self, node: NodeId) -> bool {
        crate::layout::paint_tree::fixed_to_viewport(&self.nodes, node).is_some()
    }

    /// The box that places `node`, or the element around an inline one
    pub(crate) fn placed_in(&self, node: NodeId) -> Option<NodeId> {
        let node = self.nodes.get(node)?;
        let block = node.containing_block().or(node.parent)?;
        // the table places the cells of its rows, which may be layers with a transform
        if (self.nodes.get(block)).is_some_and(|block| block.flags.is_table_root()) {
            let up = |id: &NodeId| self.nodes.get(*id)?.parent;
            let mut around = std::iter::successors(node.parent, up).take_while(|id| *id != block);
            let is_moved = |id: &NodeId| {
                let part = &self.nodes[*id];
                part.layout_parent.get() == Some(block)
                    && part.is_row_or_group()
                    && (part.transform().is_some() || part.space().is_some())
            };
            return around.find(is_moved).or(Some(block));
        }
        Some(block)
    }

    /// The scroller that moves `node`; none when nothing does
    pub(crate) fn scroller_of(&self, node: NodeId) -> Option<ScrollTarget> {
        let mut current = self.drawn_by(node).unwrap_or(node);
        loop {
            if self.is_fixed_to_viewport(current) {
                return None;
            }
            let Some(above) = self.placed_in(current).filter(|id| {
                self.nodes
                    .get(*id)
                    .is_some_and(|node| node.is_element() || node.is_anonymous())
            }) else {
                return Some(ScrollTarget::Viewport);
            };
            if self.nodes[above].is_scroll_container() {
                return Some(ScrollTarget::Node(above));
            }
            current = above;
        }
    }

    /// The scroller that moves `node` along the physical `axis` (0 is x), past those that scroll in the
    /// other axis alone
    pub(crate) fn scroller_along(&self, node: NodeId, axis: usize) -> Option<ScrollTarget> {
        let along = match axis {
            0 => taffy::AbsoluteAxis::Horizontal,
            _ => taffy::AbsoluteAxis::Vertical,
        };
        let up = |scroller: &ScrollTarget| match scroller {
            ScrollTarget::Node(id) => self.scroller_of(*id),
            ScrollTarget::Viewport => None,
        };
        let scrolls = |scroller: &ScrollTarget| match scroller {
            ScrollTarget::Node(id) => self.nodes[*id].scrolls_along(along),
            ScrollTarget::Viewport => true,
        };
        std::iter::successors(self.scroller_of(node), up).find(scrolls)
    }

    /// The border box of `node` in the content of `scroller`, which moves it (transforms included):
    /// from the top left of what the scroller shows when it is not scrolled. An element drawn by an
    /// inline `<svg>` has no box of its own: what counts is its bounding box, which has the
    /// transforms inside the drawing
    pub(crate) fn box_in_scroller(&self, node: NodeId, scroller: ScrollTarget) -> Option<Rect> {
        let target = self.canonical_scroll_target(scroller);
        let stop = match target {
            ScrollTarget::Node(id) => Some(id),
            ScrollTarget::Viewport => None,
        };
        let (node, mut rect) = match self.drawn_by(node) {
            Some(svg) => (svg, self.svg_rect(node)?),
            None => (node, self.placed_rect(node)?),
        };
        let mut current = Some(node);
        while let Some(id) = current.filter(|id| Some(*id) != stop) {
            self.nodes.get(id)?;
            let (seen, above) = self.seen_in_parent(id);
            if seen != Homography::IDENTITY {
                rect = seen.rect_bbox(rect);
            }
            current = above;
        }
        let origin = self.content_origin(target)?;
        // the layout's own unit: what the scroll offset's fraction adds is not the box's
        let unit = |v: f64| (v * 64.0).round() / 64.0;
        let rect = Rect::new(
            unit(rect.x0 - origin.x),
            unit(rect.y0 - origin.y),
            unit(rect.x1 - origin.x),
            unit(rect.y1 - origin.y),
        );
        // a transform can take a box anywhere, even nowhere
        rect.is_finite().then_some(rect)
    }

    /// The border box of the box `node` relative to the viewport, before any transform; of an
    /// element an inline `<svg>` draws its bounding box, and that `<svg>`, whose box it is part of
    pub(crate) fn drawn_rect(&self, node: NodeId) -> Option<(NodeId, Rect)> {
        if let Some(svg) = self.drawn_by(node) {
            return Some((svg, self.svg_rect(node)?));
        }
        let view = self.viewport_scroll();
        let (_, at, layout) = self.placed_box(node)?;
        let at = (f64::from(at.x) - view.x, f64::from(at.y) - view.y);
        let size = (f64::from(layout.size.width), f64::from(layout.size.height));
        Some((node, Rect::from_origin_size(at, size)))
    }

    /// The border box of `node` relative to the viewport, before any transform
    fn placed_rect(&self, node: NodeId) -> Option<Rect> {
        let own = self.get_client_bounding_rect(node)?;
        if self.inline_fragment_rects(node).is_some() {
            return Some(Rect::new(
                own.x,
                own.y,
                own.x + own.width,
                own.y + own.height,
            ));
        }
        let (at, layout) = self.physical_unrounded_geometry(node);
        let view = self.viewport_scroll();
        let at = (f64::from(at.x) - view.x, f64::from(at.y) - view.y);
        let size = (f64::from(layout.size.width), f64::from(layout.size.height));
        Some(Rect::from_origin_size(at, size))
    }

    /// The inline `<svg>` that draws `node`, which then has no box of its own
    fn drawn_by(&self, node: NodeId) -> Option<NodeId> {
        #[cfg(feature = "svg")]
        return self.outermost_svg(node);
        #[cfg(not(feature = "svg"))]
        {
            let _ = node;
            None
        }
    }

    #[cfg(not(feature = "svg"))]
    fn svg_rect(&self, _node: NodeId) -> Option<Rect> {
        None
    }

    /// The bounding box of `node`, drawn by an inline `<svg>`, relative to the viewport, before any
    /// transform of the `<svg>` itself
    #[cfg(feature = "svg")]
    fn svg_rect(&self, node: NodeId) -> Option<Rect> {
        let (svg, [x, y, width, height]) = self.svg_box(node)?;
        let around = self.placed_rect(svg)?;
        let layout = self.nodes.get(svg)?.final_layout();
        let (w, h) = crate::node::content_size(layout);
        let (w, h) = (f64::from(w), f64::from(h));
        let at = (
            around.x0 + f64::from(layout.border.left + layout.padding.left) + f64::from(x) * w,
            around.y0 + f64::from(layout.border.top + layout.padding.top) + f64::from(y) * h,
        );
        Some(Rect::from_origin_size(
            at,
            (f64::from(width) * w, f64::from(height) * h),
        ))
    }

    /// Where the content of `target` starts, relative to the viewport
    pub(crate) fn content_origin(&self, target: ScrollTarget) -> Option<Point<f64>> {
        let view = self.viewport_scroll();
        match target {
            ScrollTarget::Viewport => Some(Point {
                x: -view.x,
                y: -view.y,
            }),
            ScrollTarget::Node(id) => {
                let scroll = *self.nodes.get(id)?.scroll_offset();
                let (at, layout) = self.physical_unrounded_geometry(id);
                Some(Point {
                    x: f64::from(at.x + layout.border.left) - view.x - scroll.x,
                    y: f64::from(at.y + layout.border.top + self.legend_room(id))
                        - view.y
                        - scroll.y,
                })
            }
        }
    }

    /// `box_in_scroller` with the `scroll-margin` of `node`
    pub(crate) fn scroll_area(&self, node: NodeId, scroller: ScrollTarget) -> Option<Rect> {
        let rect = self.box_in_scroller(node, scroller)?;
        Some(self.with_scroll_margin(node, rect))
    }

    /// `rect`, what is seen of `node`, with the space `node` asks for around it
    pub(crate) fn with_scroll_margin(&self, node: NodeId, rect: Rect) -> Rect {
        let Some(style) = self.nodes.get(node).and_then(|node| node.style()) else {
            return rect;
        };
        let groups = &style.groups;
        let grown = rect
            + Insets::new(
                f64::from(groups.scroll_margin_left().0),
                f64::from(groups.scroll_margin_top().0),
                f64::from(groups.scroll_margin_right().0),
                f64::from(groups.scroll_margin_bottom().0),
            );
        Rect::new(
            grown.x0,
            grown.y0,
            grown.x1.max(grown.x0),
            grown.y1.max(grown.y0),
        )
    }
}
