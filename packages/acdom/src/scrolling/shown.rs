//! acrender: what of an element the boxes around it let show, as an `IntersectionObserver` tells it.

use kurbo::Rect;

use crate::node::OverflowClip;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, Node};

/// Where both are, their edges among it: two rects that only touch have a side in common
fn common(a: Rect, b: Rect) -> Option<Rect> {
    let [x0, y0] = [a.x0.max(b.x0), a.y0.max(b.y0)];
    let [x1, y1] = [a.x1.min(b.x1), a.y1.min(b.y1)];
    (x0 <= x1 && y0 <= y1).then(|| Rect::new(x0, y0, x1, y1))
}

impl BaseDocument {
    /// What shows of `rect`, the place of `node` or of something in it that has no box of its own
    /// (`is_content`), in the boxes between it and `root`, in the coordinates of [`get_client_bounding_rect`](Self::get_client_bounding_rect), before the
    /// transforms of `root`; without a `root` in the document as a whole, transformed. None where
    /// one of them cuts all of it off, or `root` doesn't hold `node`.
    ///
    /// A box cuts what it holds by its `overflow` and `contain: paint` (its padding box, no matter
    /// how round), its `clip-path` (the bounds of it) and its `clip`. `room` gives what the overflow
    /// and the `clip-path` of a scroll container let show the room around it that counts as inside.
    pub fn part_shown(
        &self,
        node: NodeId,
        rect: Rect,
        is_content: bool,
        root: Option<NodeId>,
        room: impl Fn(Rect) -> Rect,
    ) -> Option<Rect> {
        let mut shown = rect;
        let mut inner: Option<&Node> = None;
        let mut current = Some(node);
        while let Some(id) = current {
            if root == Some(id) {
                return Some(shown);
            }
            let Some(around) = self.nodes.get(id) else {
                break;
            };
            if around.is_element() || around.is_anonymous() {
                let at = self.get_client_bounding_rect(id)?;
                let at = kurbo::Vec2::new(at.x, at.y);
                let with_room = |port| match around.is_scroll_container() {
                    true => room(port),
                    false => port,
                };
                let holds_it = inner.map_or(is_content, |inner| !inner.is_unclipped_by(around));
                let port = around.overflow_clip_rect().filter(|_| holds_it);
                let cuts = [port, around.clip_path_bounds()].map(|cut| cut.map(with_room));
                let own = [around.clip_rect(), around.cut_to()];
                for cut in cuts.into_iter().chain(own).flatten() {
                    shown = common(shown, cut + at)?;
                }
            }
            if self.is_fixed_to_viewport(id) {
                let own = self.seen_in_parent(id).0;
                return root.is_none().then(|| own.rect_bbox(shown));
            }
            let (own, above) = self.seen_in_parent(id);
            shown = own.rect_bbox(shown);
            inner = Some(around);
            current = above;
        }
        root.is_none().then_some(shown)
    }
    /// The box of `root` that what it holds shows in, in the coordinates of
    /// [`get_client_bounding_rect`](Self::get_client_bounding_rect): its padding box if it cuts off
    /// what is outside that in both axes, or its border box
    pub fn box_around_shown(&self, root: NodeId) -> Option<Rect> {
        let at = self.get_client_bounding_rect(root)?;
        let node = self.nodes.get(root)?;
        let clip = (node.overflow_clip().filter(OverflowClip::is_whole))
            .and_then(|_| node.overflow_clip_rect());
        Some(match clip {
            Some(clip) => clip + kurbo::Vec2::new(at.x, at.y),
            None => Rect::from_origin_size((at.x, at.y), (at.width, at.height)),
        })
    }
}
