//! acrender: boxes in space (CSS Transforms 2): the ones turned out of the plane of the screen,
//! seen in perspective, or in front of and behind each other
//!
//! A box whose transform leaves it a parallelogram on the screen has that [`Affine`] for its
//! `Node::transform`, and none of this. The others have a [`Space`]: where they are seen, from the
//! place the root of their 3D rendering context is laid out at. The root is the outermost box
//! around them whose children keep their depth (`transform-style: preserve-3d`), or the box itself.
//! What is in a box is painted in the box's own plane, which is then put in space as a whole;
//! only the members of its 3D rendering context have places of their own there.

mod homography;
mod matrix;
mod order;

use acss::properties::Groups;
use acss::properties::keywords::{
    BackfaceVisibility, ContentVisibility, Isolation, MixBlendMode, Overflow, Position,
    TransformStyle,
};
use acss::values::effects::ClipOf;
use acss::values::image::ImageOf;
use acss::values::number::ComputedZIndex;
use acss::values::shape::ClipPathOf;
use acss::values::transform::{
    ComputedPerspective, ComputedRotate, ComputedScale, ComputedTranslate,
};
use acss::values::ui::{ViewTransitionName, WillChange};
use kurbo::{Affine, Point, Rect};

use crate::traits::node_id::NodeId;
use crate::{BaseDocument, Node};

pub use homography::{Homography, clip as clip_polygon};
pub(crate) use matrix::Matrix4;

/// Where a box in space is seen
#[derive(Clone, Debug, PartialEq)]
pub struct Space {
    /// The root of its 3D rendering context (itself when it is alone in it)
    pub root: NodeId,
    /// From its border box to that of the root before the root's own transform, in device pixels
    pub map: Homography,
    /// Its back is to the viewer, which `backface-visibility` hides
    pub hidden: bool,
    /// Of the root: the boxes that share its space
    context: Option<Box<Context>>,
    matrix: Matrix4,
}

#[derive(Clone, Debug, PartialEq)]
struct Context {
    /// Its boxes in the order they paint, when that is not the order of the page
    planes: Option<Vec<Plane>>,
    /// Those of them that paint nothing, which are not among `planes`: a point where none of these
    /// is can still be in one
    bare: Vec<NodeId>,
    /// The area they take and the area they may paint, where `Space::map` puts them
    reach: [Rect; 2],
    /// The area they take in what is scrolled (see `layout::reach`)
    scrolled: Rect,
    /// Where the root is in the box around it, when it is seen in the perspective of that one
    seen_from: Option<taffy::Point<f32>>,
}

/// A box of a 3D rendering context: it and what it holds, but for the other members
#[derive(Clone, Debug, PartialEq)]
pub struct Plane {
    pub node: NodeId,
    /// The part of it that is seen there, when another plane goes through it: a convex polygon,
    /// where `Space::map` puts it
    pub part: Option<Vec<Point>>,
}

impl Space {
    /// The area that the 3D rendering context it is the root of takes in what is scrolled
    pub(super) fn scrolled_area(&self) -> Option<Rect> {
        Some(self.context.as_ref()?.scrolled)
    }

    /// The boxes of the 3D rendering context it is the root of, in the order they paint, when that
    /// is not the order of the page
    pub fn planes(&self) -> Option<&[Plane]> {
        self.context.as_ref()?.planes.as_deref()
    }

    /// With [`planes`](Self::planes): the boxes that are not among them as they paint nothing
    pub(crate) fn bare(&self) -> &[NodeId] {
        self.context.as_ref().map_or(&[], |context| &context.bare)
    }

    /// Of the root: the area it and the other boxes of its 3D rendering context may paint, where
    /// `map` puts them
    pub fn ink(&self) -> Option<Rect> {
        self.context.as_ref().map(|context| context.reach[1])
    }
}

/// How a box is in space
#[derive(Clone, Copy, PartialEq)]
enum Role {
    /// Not at all: an [`Affine`] is all there is to it
    Plain,
    /// It has a 3D rendering context of its own
    Root,
    /// It is in that of its parent
    Member,
}

/// Whether the children of a box keep their depth: `transform-style: preserve-3d`, which the
/// properties that need the box and what it holds as one picture make flat (CSS Transforms 2 §3.1)
pub(crate) fn keeps_depth(groups: &Groups) -> bool {
    *groups.transform_style() == TransformStyle::Preserve3d
        && *groups.overflow_x() == Overflow::Visible
        && *groups.overflow_y() == Overflow::Visible
        && groups.opacity().0 >= 1.0
        && groups.filter().0.is_empty()
        && groups.backdrop_filter().0.is_empty()
        && matches!(groups.clip(), ClipOf::Auto)
        && matches!(groups.clip_path(), ClipPathOf::None)
        && !crate::node::has_mask_image(groups)
        && *groups.isolation() != Isolation::Isolate
        && *groups.mix_blend_mode() == MixBlendMode::Normal
        && !groups.contain().flags().paint
        && *groups.content_visibility() == ContentVisibility::Visible
        && *groups.view_transition_name() == ViewTransitionName::None
}

fn has_transform(groups: &Groups) -> bool {
    !groups.transform().0.is_empty()
        || !matches!(groups.translate(), ComputedTranslate::None)
        || !matches!(groups.rotate(), ComputedRotate::None)
        || !matches!(groups.scale(), ComputedScale::None)
        || super::offset::has_offset(groups)
}

fn has_perspective(groups: &Groups) -> bool {
    !matches!(groups.perspective(), ComputedPerspective::None)
}

fn hides_back(groups: &Groups) -> bool {
    *groups.backface_visibility() == BackfaceVisibility::Hidden
}

/// Whether `will-change` names a transform
fn will_be_moved(groups: &Groups) -> bool {
    let WillChange::Features(features) = groups.will_change() else {
        return false;
    };
    (features.iter()).any(|feature| {
        ["transform", "translate", "rotate", "scale", "offset-path"]
            .iter()
            .any(|name| feature.eq_ignore_ascii_case(name))
    })
}

/// Whether a box became one that shares the space of others, or stopped being one, its transforms
/// aside: that makes it a stacking context
pub(crate) fn sharing_changed(o: &Groups, n: &Groups) -> bool {
    keeps_depth(o) != keeps_depth(n) || hides_back(o) != hides_back(n)
}

/// Whether what puts a box or its children in space changed, its own transform aside
pub(crate) fn space_changed(o: &Groups, n: &Groups) -> bool {
    sharing_changed(o, n)
        || o.perspective() != n.perspective()
        || o.perspective_origin() != n.perspective_origin()
}

impl Node {
    /// Where it is seen, when it is in space (see [`Space`]): it has no [`Self::transform`] then
    pub fn space(&self) -> Option<&Space> {
        self.try_layout_data()?.space.as_deref()
    }

    /// Where it is seen, when it shares the space of another box
    pub fn space_of_other(&self) -> Option<&Space> {
        self.space().filter(|space| space.root != self.id)
    }

    /// Whether it shares the space of its parent: `Role::Member`. A layer without a transform does
    /// too, in the plane of its parent: others may be in front of it that come before it in the page
    pub(crate) fn shares_space(&self) -> bool {
        let own = self.style().filter(|_| self.is_transformable());
        let Some(style) = own.filter(|_| !self.is_in_top_layer()) else {
            return false;
        };
        let groups = &style.groups;
        let around = || {
            let parent = self.parent_with_box()?;
            let style = parent.style().filter(|_| parent.is_transformable())?;
            (keeps_depth(&style.groups) && !parent.is_shown_in_transition())
                .then(|| parent.lays_out_items())
        };
        let is_layer = |is_item: bool| {
            *groups.position() != Position::Static
                || is_item && *groups.z_index() != ComputedZIndex::Auto
                || crate::node::style_forms_stacking_context(style, true)
        };
        // (most boxes are neither: what is around them is only looked at for those that are)
        let could_be = is_layer(true) || hides_back(groups);
        could_be && around().is_some_and(|items| is_layer(items) || hides_back(groups))
    }

    /// Whether its children are flex or grid items
    fn lays_out_items(&self) -> bool {
        self.display_style()
            .is_some_and(|display| display.inside().holds_items())
    }

    /// Whether a transform is given to it, even one that leaves it where it is, or `will-change`
    /// says one will be
    pub fn has_transform(&self) -> bool {
        self.is_transformable()
            && (self.style())
                .is_some_and(|style| has_transform(&style.groups) || will_be_moved(&style.groups))
    }

    /// Whether its transforms do more than move it: what is between the pixels it starts at is left
    /// out then, as Blink does, for it cannot be turned with it (`layout::round`)
    pub(crate) fn is_turned(&self) -> bool {
        let styled = (self.style()).filter(|style| has_transform(&style.groups));
        styled
            .filter(|_| self.is_transformable())
            .is_some_and(|style| {
                let own =
                    crate::acss_to_kurbo::resolve_2d_transform(style, kurbo::Rect::ZERO, None);
                own.is_some_and(|own| own.as_coeffs()[..4] != [1.0, 0.0, 0.0, 1.0])
            })
    }

    /// The element around it whose children share its space, if any do: one with
    /// `display: contents` is as good as not there
    fn parent_with_box(&self) -> Option<&Node> {
        let around = |node: &Node| node.parent.and_then(|parent| self.tree().get(parent));
        let has_no_box =
            |node: &&Node| (node.display_style()).is_some_and(|display| display.is_contents());
        std::iter::successors(around(self), |node| around(node)).find(|node| !has_no_box(node))
    }

    fn set_space(&mut self, space: Option<Space>) {
        if space.is_some() || self.space().is_some() {
            self.layout_data_mut().space = space.map(Box::new);
        }
    }

    /// Whether a transform applies to it: it has a box of its own
    fn is_transformable(&self) -> bool {
        // (a `::before` is an anonymous box)
        (self.is_element() || self.is_anonymous())
            && !self.is_non_atomic_inline()
            && !self.is_svg_foreign_object()
            && self
                .display_style()
                .is_some_and(|display| !display.is_none() && !display.is_contents())
    }
}

impl BaseDocument {
    fn role_in_space(&self, id: NodeId, scale: f64) -> Role {
        let node = &self.nodes[id];
        let Some(style) = node.style() else {
            return Role::Plain;
        };
        let groups = &style.groups;
        let (moved, deep, one_sided) = (
            has_transform(groups),
            keeps_depth(groups) && !node.is_shown_in_transition(),
            hides_back(groups),
        );
        if node.shares_space() {
            return Role::Member;
        }
        if !(moved || deep || one_sided) || !node.is_transformable() {
            return Role::Plain;
        }
        let parent = node.parent_with_box();
        let around = parent.and_then(|parent| Some((parent, &parent.style()?.groups)));
        if deep || (one_sided && moved) {
            return Role::Root;
        }
        let seen_from = || {
            around.is_some_and(|(parent, around)| {
                has_perspective(around) && parent.is_transformable()
            })
        };
        let turned = || {
            self.own_matrix(node, scale).is_some_and(|own| {
                own.flattened().as_affine().is_none()
                    || own.is_singular()
                    || seen_from() && !own.is_flat()
            })
        };
        match moved && turned() {
            true => Role::Root,
            false => Role::Plain,
        }
    }

    fn own_matrix(&self, node: &Node, scale: f64) -> Option<Matrix4> {
        let style = node.style()?;
        let zoom = f64::from(style.effective_zoom());
        let reference = node.transform_reference();
        let offset = self.offset_of(node, reference);
        Matrix4::of_box(style, reference, offset, zoom).map(|own| own.zoomed(scale))
    }

    /// Whether the box `id` was in space, or is now: its place depends on more than itself
    pub(crate) fn is_in_space(&self, id: NodeId, scale: f64) -> bool {
        self.nodes[id].space().is_some() || self.role_in_space(id, scale) != Role::Plain
    }

    /// Whether the root of a 3D rendering context places the box `id`, which is not that root
    pub(super) fn is_placed_in_space(&self, id: NodeId, scale: f64) -> bool {
        self.role_in_space(id, scale) == Role::Member
    }

    /// Works out the transform of the box `id`, with where it is in space when it has a 3D
    /// rendering context of its own: what it holds has been worked out
    pub(crate) fn place_box(&mut self, id: NodeId, scale: f64) {
        self.note_offset(id);
        match self.role_in_space(id, scale) {
            Role::Plain => {
                self.nodes[id].set_space(None);
                let node = &self.nodes[id];
                let offset = self.offset_of(node, node.transform_reference());
                self.nodes[id].set_transform(scale as f32, offset);
            }
            // (the root places it)
            Role::Member => *self.nodes[id].transform_mut() = None,
            Role::Root => {
                *self.nodes[id].transform_mut() = None;
                self.place_context(id, scale);
            }
        }
    }

    /// The area the box `id` takes and the area it may paint, in the box that places it: `within`
    /// are the two in its own space
    pub(crate) fn placed_areas(&self, id: NodeId, within: [Rect; 2], scale: f64) -> [Rect; 2] {
        let node = &self.nodes[id];
        let location = node.final_layout().location;
        let place =
            Affine::translate((f64::from(location.x) * scale, f64::from(location.y) * scale));
        if let Some(space) = node.space() {
            // the root of its 3D rendering context answers for all its members
            return match &space.context {
                Some(context) => context.reach.map(|area| place.transform_rect_bbox(area)),
                None => [Rect::ZERO; 2],
            };
        }
        let cut = node.cut_to().map(|cut| {
            let cut = cut.scale_from_origin(scale);
            place.transform_rect_bbox(cut)
        });
        let place = place * node.transform().as_deref().copied().unwrap_or_default();
        within.map(|area| {
            let area = place.transform_rect_bbox(area);
            match cut {
                Some(cut) if area.overlaps(cut) => area.intersect(cut),
                Some(cut) => {
                    let at = area.origin();
                    let at = (at.x.clamp(cut.x0, cut.x1), at.y.clamp(cut.y0, cut.y1));
                    Rect::from_origin_size(at, (0.0, 0.0))
                }
                None => area,
            }
        })
    }

    /// Where the border box of `id` is in that of the box `around` it, with what that one is
    /// scrolled by
    fn seen_from(&self, id: NodeId, around: NodeId) -> taffy::Point<f32> {
        let chain = super::paint_tree::hoisted_child_position(&self.nodes, around, id);
        let location = self.nodes[id].final_layout().location;
        let scroll = *self.nodes[around].scroll_offset();
        taffy::Point {
            x: chain.x + location.x - scroll.x as f32,
            y: chain.y + location.y - scroll.y as f32,
        }
    }

    fn perspective_of(&self, id: NodeId, scale: f64) -> Option<Matrix4> {
        let node = self.nodes.get(id)?;
        let style = node.style().filter(|_| node.is_transformable())?;
        let zoom = f64::from(style.effective_zoom());
        Matrix4::perspective(style, size_of(node, scale), zoom * scale)
    }

    /// Places the 3D rendering context of its root `id`
    fn place_context(&mut self, id: NodeId, scale: f64) {
        let mut matrix = self
            .own_matrix(&self.nodes[id], scale)
            .unwrap_or(Matrix4::IDENTITY);
        let mut seen_from = None;
        if let Some(parent) = self.nodes[id].parent_with_box().map(|parent| parent.id)
            && let Some(perspective) = self.perspective_of(parent, scale)
        {
            let place = self.seen_from(id, parent);
            matrix = moved(place, -scale) * perspective * moved(place, scale) * matrix;
            seen_from = Some(place);
            self.spaces.insert(id);
        }
        let mut members = Vec::new();
        self.place_members(id, id, matrix, scale, &mut members);

        let space = |id: NodeId| self.nodes[id].space();
        let shown = (members.iter())
            .filter(|id| space(**id).is_some_and(|space| !space.hidden))
            .copied();
        let shown: Vec<NodeId> = shown.collect();
        let mut reach: [Option<Rect>; 2] = [None; 2];
        for &member in &shown {
            let (node, map) = (
                &self.nodes[member],
                self.nodes[member].space().map(|s| s.map),
            );
            let Some(map) = map else { continue };
            let areas = [*node.scrollable_overflow(), *node.filtered_ink()];
            for (all, area) in reach.iter_mut().zip(areas) {
                let area = map.rect_bbox(area);
                if area.is_finite() && !area.is_zero_area() {
                    *all = Some(all.map_or(area, |all| all.union(area)));
                }
            }
        }
        let reach = reach.map(Option::unwrap_or_default);
        let scrolled = shown.iter().filter_map(|&member| {
            let map = self.nodes[member].space()?.map;
            let area = map.rect_bbox(self.reach_in_space(member, scale));
            (area.is_finite() && !area.is_zero_area()).then_some(area)
        });
        let scrolled = scrolled.reduce(|all, area| all.union(area));

        // the order of the page unless something is in front of what comes after it
        let (bare, drawn): (Vec<NodeId>, Vec<NodeId>) = match members.len() {
            1 => Default::default(),
            _ => shown.into_iter().partition(|id| self.is_bare(*id)),
        };
        let planes = (drawn.iter()).filter_map(|id| Some((*id, self.nodes[*id].space()?)));
        let (drawn, planes): (Vec<NodeId>, Vec<_>) = planes
            .map(|(id, space)| {
                let area = homography::corners(*self.nodes[id].filtered_ink());
                (id, space.matrix.polygon(&area))
            })
            .unzip();
        let planes = order::order(planes).map(|placed| {
            let plane = |(at, part): (usize, _)| Plane {
                node: drawn[at],
                part,
            };
            placed.into_iter().map(plane).collect()
        });

        let own = (self.nodes[id].layout_data_mut().space.as_deref_mut()).expect("just placed");
        let alone = members.len() == 1 && !own.hidden && seen_from.is_none();
        if let Some(affine) = own.map.as_affine().filter(|_| alone) {
            self.nodes[id].set_space(None);
            if affine != Affine::IDENTITY {
                *self.nodes[id].transform_mut() = Some(Box::new(affine));
            }
        } else {
            own.context = Some(Box::new(Context {
                planes,
                bare,
                reach,
                scrolled: scrolled.unwrap_or_default(),
                seen_from,
            }));
        }
    }

    /// Puts the box `id` where `matrix` has it in the 3D rendering context of `root`, and those of
    /// its children that are in it; `members` gets them in the order of the page
    fn place_members(
        &mut self,
        root: NodeId,
        id: NodeId,
        matrix: Matrix4,
        scale: f64,
        members: &mut Vec<NodeId>,
    ) {
        let map = matrix.flattened();
        let node = &self.nodes[id];
        let groups = node.style().map(|style| &style.groups);
        let hidden = groups.is_some_and(hides_back) && matrix.shows_back();
        let deep = groups.is_some_and(keeps_depth) && !node.is_shown_in_transition();
        let items = node.lays_out_items();
        let z_index = |child: &NodeId| self.nodes[*child].used_z_index(items);
        let inner: Vec<NodeId> = match deep {
            true => {
                let mut inner = Vec::new();
                self.each_inner_box(node, &mut |child| {
                    if child.shares_space() {
                        inner.push(child.id);
                    }
                });
                inner.sort_by_key(z_index);
                inner
            }
            false => Vec::new(),
        };
        let under = (inner.iter())
            .take_while(|child| z_index(child) < 0)
            .count();
        self.nodes[id].set_space(Some(Space {
            root,
            map,
            // (what is nowhere, or has no way back, is not shown)
            hidden: hidden || !map.is_finite() || matrix.is_singular(),
            context: None,
            matrix,
        }));
        let around = match deep {
            true => matrix * self.perspective_of(id, scale).unwrap_or(Matrix4::IDENTITY),
            false => matrix,
        };
        for (at, child) in inner.iter().enumerate() {
            if at == under {
                members.push(id);
            }
            let place = moved(self.seen_from(*child, id), scale);
            let own = self
                .own_matrix(&self.nodes[*child], scale)
                .unwrap_or(Matrix4::IDENTITY);
            *self.nodes[*child].transform_mut() = None;
            let matrix = around * place * own;
            crate::with_stack(|| self.place_members(root, *child, matrix, scale, members));
        }
        if under == inner.len() {
            members.push(id);
        }
    }

    /// The nodes in `node` that may have a box of their own, those in one without a box included
    fn each_inner_box(&self, node: &Node, visit: &mut dyn FnMut(&Node)) {
        let children = (node.before().into_iter())
            .chain(node.box_children())
            .chain(node.after());
        for child in children.filter_map(|child| self.nodes.get(child)) {
            match (child.display_style()).is_some_and(|display| display.is_contents()) {
                true => crate::with_stack(|| self.each_inner_box(child, visit)),
                false => visit(child),
            }
        }
    }

    /// Whether the box `id` paints nothing in its own plane: it is there to hold the members of its
    /// 3D rendering context
    fn is_bare(&self, id: NodeId) -> bool {
        let node = &self.nodes[id];
        let Some(style) = node.style() else {
            return true;
        };
        let groups = &style.groups;
        let border_box = {
            let size = node.final_layout().size;
            Rect::new(0.0, 0.0, size.width.into(), size.height.into())
        };
        let border = node.final_layout().border;
        let plain = node.element_data().is_some_and(|element| {
            element.inline_layout_data.is_none()
                && element.list_item_data.is_none()
                && matches!(element.special_data, crate::node::SpecialElementData::None)
        });
        plain
            && groups.background_color().resolve(style.color()).to_srgb()[3] == 0.0
            && (groups.background_image().0.iter()).all(|image| matches!(image, ImageOf::None))
            && border == taffy::Rect::ZERO
            && super::ink::box_outsets(style).grow(border_box, 1.0) == border_box
            && (node.layout_children.borrow().iter().flatten())
                .all(|child| self.nodes[*child].space_of_other().is_some())
    }

    /// Where what is laid out in the box `id` is seen in the box around it, both in the
    /// coordinates of [`get_client_bounding_rect`](Self::get_client_bounding_rect), which have no
    /// transforms; and the box to go on from
    pub fn seen_in_parent(&self, id: NodeId) -> (Homography, Option<NodeId>) {
        let Some(node) = self.nodes.get(id) else {
            return (Homography::IDENTITY, None);
        };
        let above = |id: NodeId| self.placed_in(id);
        if !(node.is_element() || node.is_anonymous()) {
            return (Homography::IDENTITY, above(id));
        }
        let scale = self.viewport.scale_f64();
        let place = |id: NodeId| {
            let rect = self.get_client_bounding_rect(id)?;
            Some(Affine::translate((rect.x, rect.y)))
        };
        let (map, root) = match (node.space(), node.transform().as_deref()) {
            (Some(space), _) => (space.map, space.root),
            (None, Some(transform)) => (Homography::from(*transform), id),
            (None, None) => return (Homography::IDENTITY, above(id)),
        };
        let (Some(from), Some(to)) = (place(id), place(root)) else {
            return (Homography::IDENTITY, above(id));
        };
        let map = Affine::scale(1.0 / scale) * map * Affine::scale(scale);
        (to * map * from.inverse(), above(root))
    }

    /// Where the 3D rendering contexts are now that the boxes whose perspective they are seen in
    /// are scrolled
    pub(crate) fn follow_scroll_in_space(&mut self) {
        let scale = self.viewport.scale_f64();
        let mut roots = std::mem::take(&mut self.spaces);
        let mut moved = Vec::new();
        roots.retain(|id| {
            let Some(node) = self.nodes.get(*id) else {
                return false;
            };
            let Some(context) = node.space().and_then(|space| space.context.as_ref()) else {
                return false;
            };
            let parent = node.parent_with_box().map(|parent| parent.id);
            let Some(parent) = parent.filter(|_| node.flags.is_in_document()) else {
                return false;
            };
            let now = self.seen_from(*id, parent);
            if context.seen_from.is_some_and(|then| then != now) {
                moved.push(*id);
            }
            context.seen_from.is_some()
        });
        self.spaces = roots;
        for id in moved {
            self.place_context(id, scale);
        }
    }
}

fn size_of(node: &Node, scale: f64) -> (f64, f64) {
    let size = node.layout_data().exact_size;
    (
        f64::from(size.width) * scale,
        f64::from(size.height) * scale,
    )
}

fn moved(by: taffy::Point<f32>, scale: f64) -> Matrix4 {
    Matrix4::translate(f64::from(by.x) * scale, f64::from(by.y) * scale, 0.0)
}
