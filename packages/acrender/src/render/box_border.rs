//! acrender: the border of a box whose sides differ (in colour, style or opacity), painted side by
//! side as Blink's `BoxBorderPainter` paints it.
//!
//! The sides are painted in Blink's order: the most transparent first, then dashed, dotted and
//! double sides before the filled ones, then top, bottom, right and left. A side runs square into
//! a corner when the side meeting it there is still to be painted and will cover the corner
//! (`ComputeMiter`'s `kNoMiter`), and is cut on the corner's diagonal otherwise, so a later side
//! lies over the earlier one along the diagonal and nothing shows through between them. Sides
//! sharing an opacity below 1 are painted opaque into a layer of that opacity, so they do not
//! darken where they overlap.
//!
//! Chrome rasterises with multisampling, so where two sides are both cut on one diagonal each
//! pixel there is shared between them and nothing behind shows through. Antialiasing each cut
//! instead lets the background through, so such a corner is painted as both sides' shares added
//! together in one layer (`paint_shared_corner`). Blink cuts a rounded side on both of its
//! diagonals; it is cut here as a straight side is, which gives Chrome's pixels. Blink's
//! non-antialiased cut (`kHardMiter`, two sides of one colour meeting in different styles) is
//! antialiased here, as Chrome's multisampling shows it.

use acde_scene::PaintScene;
use acdom::acss::properties::keywords::BorderStyle;
use kurbo::{BezPath, Insets, Point, Rect, Shape as _};
use peniko::{BlendMode, Color, Compose, Fill, Mix};
use smallvec::SmallVec;

use super::ElementCx;
use super::border::{beveled_edge_color, groove_split, grooved_edge_colors};
use crate::kurbo_css::{CssBox, Edge, saturate};

/// The sides in Blink's `BoxSide` order, which their flags follow
const SIDES: [Edge; 4] = [Edge::Top, Edge::Right, Edge::Bottom, Edge::Left];

fn index(side: Edge) -> usize {
    match side {
        Edge::Top => 0,
        Edge::Right => 1,
        Edge::Bottom => 2,
        Edge::Left => 3,
    }
}

fn flag(side: Edge) -> u8 {
    1 << index(side)
}

/// `v` as Blink's paint code holds it: in whole pixels, saturated to the `LayoutUnit` range
/// (`CssBox` saturates a box's lengths already; widths are saturated again once rounded)
fn whole(v: f64) -> f64 {
    saturate(v.round())
}

/// C++'s integer division of whole numbers, truncating towards zero
fn idiv(a: f64, b: f64) -> f64 {
    (a / b).trunc()
}

/// Whether a set of side flags holds a horizontal and a vertical side, which meet at a corner
fn includes_adjacent(flags: u8) -> bool {
    flags & 0b0101 != 0 && flags & 0b1010 != 0
}

/// Blink's `kStylePriority`: dashed, dotted and double sides are painted before filled ones
fn style_priority(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::None | BorderStyle::Hidden => 0,
        BorderStyle::Dotted | BorderStyle::Dashed | BorderStyle::Double => 1,
        BorderStyle::Inset | BorderStyle::Groove | BorderStyle::Outset | BorderStyle::Ridge => 2,
        BorderStyle::Solid => 3,
    }
}

/// Blink's `kSidePriority`: top, bottom, right, left, so that sides painted one after the other
/// seldom meet
fn side_priority(side: Edge) -> u8 {
    match side {
        Edge::Top => 0,
        Edge::Bottom => 1,
        Edge::Right => 2,
        Edge::Left => 3,
    }
}

fn is_dotted_or_dashed(style: BorderStyle) -> bool {
    matches!(style, BorderStyle::Dotted | BorderStyle::Dashed)
}

fn fills_border_area(style: BorderStyle) -> bool {
    !matches!(
        style,
        BorderStyle::Dotted | BorderStyle::Dashed | BorderStyle::Double
    )
}

fn has_inner_detail(style: BorderStyle) -> bool {
    matches!(
        style,
        BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Double
    )
}

/// Whether a bevelled style shades the two sides meeting at a corner differently: `inset`,
/// `outset`, `groove` and `ridge` do at the top right and bottom left corners
fn unmatched_colors_at_corner(style: BorderStyle, side: Edge, adjacent: Edge) -> bool {
    let bevelled = matches!(
        style,
        BorderStyle::Inset | BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Outset
    );
    let flags = flag(side) | flag(adjacent);
    bevelled
        && (flags == flag(Edge::Top) | flag(Edge::Right)
            || flags == flag(Edge::Bottom) | flag(Edge::Left))
}

fn styles_require_miter(
    side: Edge,
    adjacent: Edge,
    style: BorderStyle,
    other: BorderStyle,
) -> bool {
    if style == BorderStyle::Double
        || matches!(
            other,
            BorderStyle::Double | BorderStyle::Groove | BorderStyle::Ridge
        )
    {
        return true;
    }
    if is_dotted_or_dashed(style) != is_dotted_or_dashed(other) || style != other {
        return true;
    }
    unmatched_colors_at_corner(style, side, adjacent)
}

/// How a side ends at a corner (Blink's `MiterType`)
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Miter {
    /// square, into the whole corner
    #[default]
    None,
    /// cut on the corner's diagonal, antialiased
    Soft,
    /// cut on the corner's diagonal, not antialiased in Blink
    Hard,
}

/// One side of a border as Blink's `BorderEdge` holds it, its width in whole device pixels
#[derive(Clone, Copy)]
pub(super) struct BorderEdge {
    style: BorderStyle,
    color: Color,
    width: f64,
    present: bool,
}

impl BorderEdge {
    /// The side of a border `width` device pixels wide; `double` thinner than 3 device pixels and
    /// `groove` or `ridge` thinner than 2 are painted solid
    pub(super) fn new(style: BorderStyle, color: Color, width: f64) -> Self {
        let width = whole(width);
        let style = Self::drawn_style(style, width);
        let present = !matches!(style, BorderStyle::None | BorderStyle::Hidden);
        Self {
            style,
            color,
            width,
            present,
        }
    }

    /// The style a side in `style` is painted in, `width` device pixels wide
    pub(super) fn drawn_style(style: BorderStyle, width: f64) -> BorderStyle {
        match style {
            BorderStyle::Double if whole(width) < 3.0 => BorderStyle::Solid,
            BorderStyle::Groove | BorderStyle::Ridge if whole(width) <= 1.0 => BorderStyle::Solid,
            style => style,
        }
    }

    fn used_width(&self) -> f64 {
        if self.present { self.width } else { 0.0 }
    }

    fn has_visible_color_and_style(&self) -> bool {
        self.present && self.color.components[3] > 0.0
    }

    fn should_render(&self) -> bool {
        self.width != 0.0 && self.has_visible_color_and_style()
    }

    fn present_but_invisible(&self) -> bool {
        self.used_width() != 0.0 && !self.has_visible_color_and_style()
    }

    fn alpha(&self) -> f32 {
        self.color.components[3]
    }
}

/// The four sides of a box's border and what Blink's `ComputeBorderProperties` learns of them
pub(super) struct BoxBorder {
    edges: [BorderEdge; 4],
    /// the flags of the sides painted
    visible: u8,
    first_visible: usize,
    uniform_color: bool,
    uniform_style: bool,
    has_transparency: bool,
}

/// Sides sharing an opacity, painted together
struct OpacityGroup {
    sides: SmallVec<[Edge; 4]>,
    flags: u8,
    alpha: f32,
}

impl BoxBorder {
    /// The border of the sides `edges`, top, right, bottom, left
    pub(super) fn new(edges: [BorderEdge; 4]) -> Self {
        let mut border = Self {
            edges,
            visible: 0,
            first_visible: 0,
            uniform_color: true,
            uniform_style: true,
            has_transparency: false,
        };
        let mut count = 0;
        for (i, edge) in edges.iter().enumerate() {
            if !edge.should_render() {
                if edge.present_but_invisible() {
                    border.uniform_color = false;
                }
                continue;
            }
            count += 1;
            border.visible |= 1 << i;
            border.has_transparency |= edge.alpha() < 1.0;
            if count == 1 {
                border.first_visible = i;
                continue;
            }
            let first = &edges[border.first_visible];
            border.uniform_style &= edge.style == first.style;
            border.uniform_color &= edge.color == first.color;
        }
        border
    }

    /// Whether no side is painted
    pub(super) fn is_empty(&self) -> bool {
        self.visible == 0
    }

    /// Whether Blink paints this border by its fast path, as one ring: four sides of one colour,
    /// all solid or all double
    pub(super) fn is_one_ring(&self) -> bool {
        let style = self.edges[self.first_visible].style;
        self.visible == 0b1111
            && self.uniform_color
            && self.uniform_style
            && matches!(style, BorderStyle::Solid | BorderStyle::Double)
    }

    /// How far in from the border box the background can end unseen, when each side covers its own
    /// outer edge: Blink's `BorderObscuresBackgroundEdge` and the "safe" amounts of its
    /// `BackgroundRoundedRectAdjustedForBleedAvoidance`
    pub(super) fn covered(&self) -> Option<Insets> {
        let covers = |edge: &BorderEdge| {
            edge.should_render() && edge.alpha() >= 1.0 && !is_dotted_or_dashed(edge.style)
        };
        let share = |width: f64, side: Edge| match self.edge(side).style {
            BorderStyle::Double => width / 6.0,
            _ => width / 2.0,
        };
        (self.edges.iter().all(covers)).then(|| insets_of(self, share))
    }

    /// Whether Blink fills this border as its sides' rectangles together: solid sides, not all
    /// four, of one translucent colour, on a box with square corners
    fn is_side_rects(&self, rounded: bool) -> bool {
        self.uniform_color
            && self.uniform_style
            && self.edges[self.first_visible].style == BorderStyle::Solid
            && !rounded
            && self.has_transparency
    }

    fn edge(&self, side: Edge) -> &BorderEdge {
        &self.edges[index(side)]
    }

    /// The visible sides grouped by opacity, the groups from the most transparent, each group's
    /// sides in Blink's paint order (`ComplexBorderInfo`)
    fn opacity_groups(&self) -> SmallVec<[OpacityGroup; 4]> {
        let mut sides: SmallVec<[Edge; 4]> = SIDES
            .into_iter()
            .filter(|side| self.visible & flag(*side) != 0)
            .collect();
        sides.sort_by(|a, b| {
            let (ea, eb) = (self.edge(*a), self.edge(*b));
            ea.alpha()
                .total_cmp(&eb.alpha())
                .then(style_priority(ea.style).cmp(&style_priority(eb.style)))
                .then(side_priority(*a).cmp(&side_priority(*b)))
        });
        let mut groups: SmallVec<[OpacityGroup; 4]> = SmallVec::new();
        for side in sides {
            let alpha = self.edge(side).alpha();
            if groups.last().is_none_or(|group| group.alpha != alpha) {
                groups.push(OpacityGroup {
                    sides: SmallVec::new(),
                    flags: 0,
                    alpha,
                });
            }
            let group = groups.last_mut().expect("a group was just pushed");
            group.sides.push(side);
            group.flags |= flag(side);
        }
        groups
    }

    fn colors_match_at_corner(&self, side: Edge, adjacent: Edge) -> bool {
        let (edge, other) = (self.edge(side), self.edge(adjacent));
        other.should_render()
            && edge.color == other.color
            && !unmatched_colors_at_corner(edge.style, side, adjacent)
    }

    /// How `side` ends where it meets `adjacent`, the sides in `completed` painted already
    fn compute_miter(&self, side: Edge, adjacent: Edge, completed: u8) -> Miter {
        let other = self.edge(adjacent);
        if other.used_width() == 0.0 {
            return Miter::None;
        }
        // acrender: a side still to be painted in a filling style covers the corner
        if completed & flag(adjacent) == 0 && fills_border_area(other.style) {
            return Miter::None;
        }
        if !self.colors_match_at_corner(side, adjacent) {
            return Miter::Soft;
        }
        if styles_require_miter(side, adjacent, self.edge(side).style, other.style) {
            return Miter::Hard;
        }
        Miter::None
    }
}

/// The sides meeting `side` at its first and second corner, in Blink's order
fn adjacent_sides(side: Edge) -> [Edge; 2] {
    match side {
        Edge::Top | Edge::Bottom => [Edge::Left, Edge::Right],
        Edge::Left | Edge::Right => [Edge::Top, Edge::Bottom],
    }
}

/// The corner (top left, top right, bottom right, bottom left) where `side` meets its `k`th
/// adjacent side
fn corner_of(side: Edge, k: usize) -> usize {
    match (side, k) {
        (Edge::Top, 0) | (Edge::Left, 0) => 0,
        (Edge::Top, _) | (Edge::Right, 0) => 1,
        (Edge::Bottom, 0) | (Edge::Left, _) => 3,
        (Edge::Bottom, _) | (Edge::Right, _) => 2,
    }
}

/// How one side is painted: where it ends square or cut at its two corners, when it is painted
/// (its place in the paint order and its opacity group), and at which corners it shares the
/// corner with the side meeting it there, both cut on the diagonal
#[derive(Clone, Copy, Default)]
struct SidePlan {
    miters: [Miter; 2],
    order: usize,
    group: usize,
    shared: [bool; 2],
}

impl SidePlan {
    fn cut(&self) -> (bool, bool) {
        (self.miters[0] != Miter::None, self.miters[1] != Miter::None)
    }
}

impl BoxBorder {
    /// The plan of each visible side, painted in the order of `groups`
    fn plans(&self, groups: &[OpacityGroup]) -> [SidePlan; 4] {
        let mut plans = [SidePlan::default(); 4];
        let mut completed = !self.visible & 0b1111;
        let mut order = 0;
        for (group, sides) in groups.iter().enumerate() {
            for &side in &sides.sides {
                let [a1, a2] = adjacent_sides(side);
                plans[index(side)] = SidePlan {
                    miters: [
                        self.compute_miter(side, a1, completed),
                        self.compute_miter(side, a2, completed),
                    ],
                    order,
                    group,
                    shared: [false; 2],
                };
                order += 1;
                completed |= flag(side);
            }
        }
        // acrender: a corner both its sides are cut at is painted by the later one (see
        // `paint_shared_corner`), when the two sides share an opacity
        for side in SIDES {
            if self.visible & flag(side) == 0 {
                continue;
            }
            for (k, adjacent) in adjacent_sides(side).into_iter().enumerate() {
                if self.visible & flag(adjacent) == 0 {
                    continue;
                }
                let back = adjacent_sides(adjacent)
                    .iter()
                    .position(|other| index(*other) == index(side))
                    .expect("adjacent sides meet");
                let (own, other) = (plans[index(side)], plans[index(adjacent)]);
                plans[index(side)].shared[k] = own.miters[k] != Miter::None
                    && other.miters[back] != Miter::None
                    && own.group == other.group;
            }
        }
        plans
    }
}

/// A corner of the border box as its two sides share it: the outer corner `at`, the directions
/// into the box from it, the widths of the horizontal and vertical side there, and the extent of
/// the corner's area (the larger of each side's width and the corner's radius)
#[derive(Clone, Copy)]
struct CornerArea {
    at: Point,
    inward: (f64, f64),
    horizontal_width: f64,
    vertical_width: f64,
    extent: (f64, f64),
}

impl CornerArea {
    fn point(&self, dx: f64, dy: f64) -> Point {
        Point::new(
            self.at.x + self.inward.0 * dx,
            self.at.y + self.inward.1 * dy,
        )
    }

    /// The part of the corner's area that the horizontal side (`horizontal`) or the vertical
    /// side paints: all of it, or when `cut`, its side of the corner's diagonal (from the outer
    /// corner through the inner one, Blink's miter line)
    fn piece(&self, horizontal: bool, cut: bool) -> SmallVec<[Point; 4]> {
        let (cx, cy) = self.extent;
        let (wh, wv) = (self.horizontal_width, self.vertical_width);
        if !cut || wh <= 0.0 || wv <= 0.0 {
            return SmallVec::from_slice(&[
                self.point(0.0, 0.0),
                self.point(cx, 0.0),
                self.point(cx, cy),
                self.point(0.0, cy),
            ]);
        }
        let exits_across = cx / wv <= cy / wh;
        let t = (cx / wv).min(cy / wh);
        let exit = self.point(t * wv, t * wh);
        let corner = self.point(0.0, 0.0);
        match (horizontal, exits_across) {
            (true, true) => SmallVec::from_slice(&[corner, exit, self.point(cx, 0.0)]),
            (true, false) => {
                SmallVec::from_slice(&[corner, exit, self.point(cx, cy), self.point(cx, 0.0)])
            }
            (false, true) => {
                SmallVec::from_slice(&[corner, exit, self.point(cx, cy), self.point(0.0, cy)])
            }
            (false, false) => SmallVec::from_slice(&[corner, exit, self.point(0.0, cy)]),
        }
    }
}

/// The corner areas of `frame`, top left, top right, bottom right, bottom left, in whole device
/// pixels where they fit; two corners on one side whose areas would overlap share the side
/// between them
fn corner_areas(frame: &CssBox) -> [CornerArea; 4] {
    let bb = frame.border_box;
    let w = frame.border_width;
    let r = frame.border_radii;
    // (what a border takes of a hollow corner goes on past its radius by the widths of the sides)
    let past = |width: f64, radius: f64| match frame.has_round_corners() {
        true => width.max(radius).ceil(),
        false => (width + radius).ceil(),
    };
    let mut areas = [
        (Point::new(bb.x0, bb.y0), (1.0, 1.0), w.y0, w.x0, r.top_left),
        (
            Point::new(bb.x1, bb.y0),
            (-1.0, 1.0),
            w.y0,
            w.x1,
            r.top_right,
        ),
        (
            Point::new(bb.x1, bb.y1),
            (-1.0, -1.0),
            w.y1,
            w.x1,
            r.bottom_right,
        ),
        (
            Point::new(bb.x0, bb.y1),
            (1.0, -1.0),
            w.y1,
            w.x0,
            r.bottom_left,
        ),
    ]
    .map(
        |(at, inward, horizontal_width, vertical_width, radius)| CornerArea {
            at,
            inward,
            horizontal_width,
            vertical_width,
            extent: (
                past(vertical_width, radius.x),
                past(horizontal_width, radius.y),
            ),
        },
    );
    let share = |a: f64, b: f64, length: f64| {
        let factor = if a + b > length && a + b > 0.0 {
            length / (a + b)
        } else {
            1.0
        };
        (a * factor, b * factor)
    };
    for (a, b) in [(0, 1), (3, 2)] {
        let (x0, x1) = share(areas[a].extent.0, areas[b].extent.0, bb.width());
        areas[a].extent.0 = x0;
        areas[b].extent.0 = x1;
    }
    for (a, b) in [(0, 3), (1, 2)] {
        let (y0, y1) = share(areas[a].extent.1, areas[b].extent.1, bb.height());
        areas[a].extent.1 = y0;
        areas[b].extent.1 = y1;
    }
    areas
}

/// Adds the polygon `points` to `path`, wound clockwise, so that polygons sharing an edge fill
/// it as one shape
fn push_polygon(path: &mut BezPath, points: &[Point]) {
    let area: f64 = (0..points.len())
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % points.len()]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    if area.abs() < 1e-9 {
        return;
    }
    let mut ordered: SmallVec<[Point; 4]> = SmallVec::from_slice(points);
    if area < 0.0 {
        ordered.reverse();
    }
    path.move_to(ordered[0]);
    for point in &ordered[1..] {
        path.line_to(*point);
    }
    path.close_path();
}

/// The area `side` of `frame` paints, Blink's `ClipBorderSidePolygon`: its straight stretch and
/// its share of each corner, all of a corner where it is not `cut` there and none of one it
/// `skip`s (its first and second corner in Blink's order)
fn side_area(frame: &CssBox, side: Edge, cut: (bool, bool), skip: (bool, bool)) -> BezPath {
    let areas = corner_areas(frame);
    let (tl, tr, br, bl) = (areas[0], areas[1], areas[2], areas[3]);
    let bb = frame.border_box;
    let w = frame.border_width;
    // acrender: the corners at the side's first and second end (`adjacent_sides`) and its stretch
    let (first, second, horizontal, stretch) = match side {
        Edge::Top => (
            tl,
            tr,
            true,
            Rect::new(
                bb.x0 + tl.extent.0,
                bb.y0,
                bb.x1 - tr.extent.0,
                bb.y0 + w.y0,
            ),
        ),
        Edge::Bottom => (
            bl,
            br,
            true,
            Rect::new(
                bb.x0 + bl.extent.0,
                bb.y1 - w.y1,
                bb.x1 - br.extent.0,
                bb.y1,
            ),
        ),
        Edge::Left => (
            tl,
            bl,
            false,
            Rect::new(
                bb.x0,
                bb.y0 + tl.extent.1,
                bb.x0 + w.x0,
                bb.y1 - bl.extent.1,
            ),
        ),
        Edge::Right => (
            tr,
            br,
            false,
            Rect::new(
                bb.x1 - w.x1,
                bb.y0 + tr.extent.1,
                bb.x1,
                bb.y1 - br.extent.1,
            ),
        ),
    };
    let mut path = BezPath::new();
    if !skip.0 {
        push_polygon(&mut path, &first.piece(horizontal, cut.0));
    }
    if stretch.width() > 0.0 && stretch.height() > 0.0 {
        push_polygon(
            &mut path,
            &[
                Point::new(stretch.x0, stretch.y0),
                Point::new(stretch.x1, stretch.y0),
                Point::new(stretch.x1, stretch.y1),
                Point::new(stretch.x0, stretch.y1),
            ],
        );
    }
    if !skip.1 {
        push_polygon(&mut path, &second.piece(horizontal, cut.1));
    }
    path
}

/// `side`'s share of the `corner`th corner area of `frame`, cut on the diagonal, and that area
fn corner_piece(frame: &CssBox, side: Edge, corner: usize) -> (BezPath, Rect) {
    let area = corner_areas(frame)[corner];
    let horizontal = matches!(side, Edge::Top | Edge::Bottom);
    let mut path = BezPath::new();
    push_polygon(&mut path, &area.piece(horizontal, true));
    let (cx, cy) = area.extent;
    (
        path,
        Rect::from_points(area.point(0.0, 0.0), area.point(cx, cy)),
    )
}

/// The insets of each side's width `share(width, side)`
fn insets_of(border: &BoxBorder, share: impl Fn(f64, Edge) -> f64) -> Insets {
    let width = |side: Edge| border.edge(side).used_width();
    Insets {
        x0: share(width(Edge::Left), Edge::Left),
        y0: share(width(Edge::Top), Edge::Top),
        x1: share(width(Edge::Right), Edge::Right),
        y1: share(width(Edge::Bottom), Edge::Bottom),
    }
}

impl ElementCx<'_, '_> {
    /// Paint `border`, whose sides differ, side by side (see the module docs); `false` when Blink
    /// paints it as one ring, which the caller does
    pub(super) fn paint_box_border(&self, scene: &mut impl PaintScene, border: &BoxBorder) -> bool {
        if border.is_empty() {
            return true;
        }
        if border.is_one_ring() {
            if self.frame.has_round_corners() {
                return false;
            }
            self.fill_shaped_ring(scene, border);
            return true;
        }
        let rounded = self.frame.has_border_radius();
        if border.is_side_rects(rounded) {
            self.fill_side_rects(scene, border);
            return true;
        }
        if rounded {
            let mut ring = self.frame.border_box_path();
            ring.extend(self.frame.padding_box_path());
            scene.push_clip_layer(Fill::EvenOdd, self.transform, &ring);
        }
        let groups = border.opacity_groups();
        let plans = border.plans(&groups);
        self.paint_opacity_group(scene, border, &groups, &plans, 0, 1.0);
        if rounded {
            scene.pop_layer();
        }
        true
    }

    /// One ring, or the two lines of one, along corners that are not round
    fn fill_shaped_ring(&self, scene: &mut impl PaintScene, border: &BoxBorder) {
        let edge = border.edge(SIDES[0]);
        let mut ring = self.frame.border_box_path();
        if edge.style == BorderStyle::Double {
            ring.extend(self.double_gap(border));
        }
        ring.extend(self.frame.padding_box_path());
        scene.fill(Fill::EvenOdd, self.transform, edge.color, None, &ring);
    }

    /// Between the two lines of a double border
    fn double_gap(&self, border: &BoxBorder) -> BezPath {
        let line = |share: f64| {
            let by = insets_of(border, |w, _| (w * share).round());
            self.frame.inset(by).border_box_path()
        };
        let mut gap = line(1.0 / 3.0);
        gap.extend(line(2.0 / 3.0));
        gap
    }

    /// The solid sides of one translucent colour filled as one shape, so that they do not
    /// darken where they meet
    fn fill_side_rects(&self, scene: &mut impl PaintScene, border: &BoxBorder) {
        let outer = self.outer_rect();
        let mut path = BezPath::new();
        for side in SIDES {
            if border.visible & flag(side) == 0 {
                continue;
            }
            let rect = side_rect(outer, side, border.edge(side).width);
            path.extend(rect.path_elements(0.1));
        }
        let color = border.edges[border.first_visible].color;
        scene.fill(Fill::NonZero, self.transform, color, None, &path);
    }

    /// The border box in whole device pixels, as Blink paints sides on it
    fn outer_rect(&self) -> [f64; 4] {
        let bb = self.frame.border_box;
        [bb.x0, bb.y0, bb.x1, bb.y1].map(whole)
    }

    /// Blink's `PaintOpacityGroup`: the groups from `index` on (from the most opaque), each
    /// translucent one in a layer of its opacity relative to the layers around it, painted from
    /// the most transparent; returns the sides painted
    fn paint_opacity_group(
        &self,
        scene: &mut impl PaintScene,
        border: &BoxBorder,
        groups: &[OpacityGroup],
        plans: &[SidePlan; 4],
        index: usize,
        mut effective_opacity: f32,
    ) -> u8 {
        if index >= groups.len() {
            return !border.visible & 0b1111;
        }
        let group = &groups[groups.len() - index - 1];
        let mut paint_alpha = group.alpha / effective_opacity;
        let needs_layer =
            group.alpha != 1.0 && (includes_adjacent(group.flags) || index + 1 < groups.len());
        if needs_layer {
            scene.push_layer(
                Fill::NonZero,
                Mix::Normal,
                group.alpha / effective_opacity,
                self.transform,
                &self.frame.border_box,
                None,
                None,
            );
            effective_opacity = group.alpha;
            paint_alpha = 1.0;
        }
        let mut completed =
            self.paint_opacity_group(scene, border, groups, plans, index + 1, effective_opacity);
        for &side in &group.sides {
            self.paint_side(scene, border, plans, side, paint_alpha);
            completed |= flag(side);
        }
        if needs_layer {
            scene.pop_layer();
        }
        completed
    }

    /// Blink's `PaintSide`: one side in its colour at `alpha`, as `plans` has it
    fn paint_side(
        &self,
        scene: &mut impl PaintScene,
        border: &BoxBorder,
        plans: &[SidePlan; 4],
        side: Edge,
        alpha: f32,
    ) {
        let plan = plans[index(side)];
        let skip = (plan.shared[0], plan.shared[1]);
        if self.is_curved(border, side) {
            let area = side_area(&self.frame, side, plan.cut(), skip);
            self.paint_curved_side(scene, border, side, alpha, &area);
        } else {
            let edge = border.edge(side);
            let [miter1, miter2] = plan.miters;
            let should_clip = miter1 == Miter::Hard
                || miter2 == Miter::Hard
                || ((miter1 != Miter::None || miter2 != Miter::None)
                    && is_dotted_or_dashed(edge.style))
                || skip.0
                || skip.1;
            let adjacent = adjacent_sides(side);
            let width = |k: usize| match plan.miters[k] {
                Miter::None => 0.0,
                _ => border.edge(adjacent[k]).width,
            };
            let line = self.side_line(border, side, alpha);
            if should_clip {
                let area = side_area(&self.frame, side, plan.cut(), skip);
                scene.push_clip_layer(Fill::NonZero, self.transform, &area);
                self.paint_side_line(scene, line, 0.0, 0.0);
                scene.pop_layer();
            } else {
                self.paint_side_line(scene, line, width(0), width(1));
            }
        }
        for (k, adjacent) in adjacent_sides(side).into_iter().enumerate() {
            if plan.shared[k] && plans[index(adjacent)].order < plan.order {
                self.paint_shared_corner(
                    scene,
                    border,
                    [adjacent, side],
                    corner_of(side, k),
                    alpha,
                );
            }
        }
    }

    /// The straight line of `side` along the border box, in its colour at `alpha`
    fn side_line(&self, border: &BoxBorder, side: Edge, alpha: f32) -> SideLine {
        let edge = border.edge(side);
        let [x1, y1, x2, y2] = side_rect_coords(self.outer_rect(), side, edge.width);
        SideLine {
            x1,
            y1,
            x2,
            y2,
            side,
            color: edge.color.with_alpha(alpha),
            style: edge.style,
        }
    }

    /// A corner both of whose sides are cut on its diagonal: each side's share of it, the later
    /// side's added to the earlier one's (`Compose::Plus`), so that where the diagonal crosses a
    /// pixel the two shares fill it together as Chrome's multisampling does, and nothing behind
    /// shows through
    fn paint_shared_corner(
        &self,
        scene: &mut impl PaintScene,
        border: &BoxBorder,
        sides: [Edge; 2],
        corner: usize,
        alpha: f32,
    ) {
        let (_, area) = corner_piece(&self.frame, sides[0], corner);
        let blends = [
            BlendMode::new(Mix::Normal, Compose::SrcOver),
            BlendMode::new(Mix::Normal, Compose::Plus),
        ];
        for (side, blend) in sides.into_iter().zip(blends) {
            scene.push_layer(Fill::NonZero, blend, 1.0, self.transform, &area, None, None);
            let (piece, _) = corner_piece(&self.frame, side, corner);
            if self.is_curved(border, side) {
                self.paint_curved_side(scene, border, side, alpha, &piece);
            } else {
                scene.push_clip_layer(Fill::NonZero, self.transform, &piece);
                self.paint_side_line(scene, self.side_line(border, side, alpha), 0.0, 0.0);
                scene.pop_layer();
            }
        }
        scene.pop_layer();
        scene.pop_layer();
    }

    /// Whether Blink paints `side` along the curves of the box's rounded corners rather than as
    /// a straight line
    fn is_curved(&self, border: &BoxBorder, side: Edge) -> bool {
        if !self.frame.has_border_radius() {
            return false;
        }
        if !self.frame.has_round_corners() || has_inner_detail(border.edge(side).style) {
            return true;
        }
        let r = self.frame.border_radii;
        let w = self.frame.border_width;
        let arcs = |radius: kurbo::Vec2, wx: f64, wy: f64| radius.x > wx || radius.y > wy;
        match side {
            Edge::Top => arcs(r.top_left, w.x0, w.y0) || arcs(r.top_right, w.x1, w.y0),
            Edge::Bottom => arcs(r.bottom_left, w.x0, w.y1) || arcs(r.bottom_right, w.x1, w.y1),
            Edge::Left => arcs(r.top_left, w.x0, w.y0) || arcs(r.bottom_left, w.x0, w.y1),
            Edge::Right => arcs(r.top_right, w.x1, w.y0) || arcs(r.bottom_right, w.x1, w.y1),
        }
    }

    /// Blink's `DrawCurvedBoxSide`: `side` filled over its `area` of the rounded border (the
    /// caller clips to the border's ring), its stripes or halves as rounded rings
    fn paint_curved_side(
        &self,
        scene: &mut impl PaintScene,
        border: &BoxBorder,
        side: Edge,
        alpha: f32,
        area: &BezPath,
    ) {
        let edge = border.edge(side);
        let (style, color) = (edge.style, edge.color.with_alpha(alpha));
        match style {
            BorderStyle::None | BorderStyle::Hidden => {}
            BorderStyle::Solid => scene.fill(Fill::NonZero, self.transform, color, None, area),
            BorderStyle::Inset | BorderStyle::Outset => {
                let shade = beveled_edge_color(color, side, style == BorderStyle::Inset);
                scene.fill(Fill::NonZero, self.transform, shade, None, area);
            }
            BorderStyle::Dotted | BorderStyle::Dashed => {
                self.draw_cut_border_edge(scene, side, (style, color), Some(area))
            }
            BorderStyle::Double => {
                // acrender: Blink's stripes, a third and two thirds of each side in, rounded
                let mut stripes = self.frame.border_box_path();
                stripes.extend(self.double_gap(border));
                scene.push_clip_layer(Fill::NonZero, self.transform, area);
                scene.fill(Fill::EvenOdd, self.transform, color, None, &stripes);
                scene.pop_layer();
            }
            BorderStyle::Groove | BorderStyle::Ridge => {
                let (outer, inner) = grooved_edge_colors(color, side, style == BorderStyle::Ridge);
                let center = self
                    .frame
                    .inset(insets_of(border, |w, side| w * groove_split(w, side)));
                scene.push_clip_layer(Fill::NonZero, self.transform, area);
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    outer,
                    None,
                    &self.frame.border_box,
                );
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    inner,
                    None,
                    &center.border_box_path(),
                );
                scene.pop_layer();
            }
        }
    }

    /// Blink's `DrawLineForBoxSide`: a straight side over `line`, cut on its corners' diagonals
    /// where the sides meeting it there are `width1` and `width2` device pixels wide (0: square)
    fn paint_side_line(
        &self,
        scene: &mut impl PaintScene,
        line: SideLine,
        width1: f64,
        width2: f64,
    ) {
        let SideLine {
            x1,
            y1,
            x2,
            y2,
            side,
            color,
            style,
        } = line;
        let horizontal = matches!(side, Edge::Top | Edge::Bottom);
        let (thickness, length) = match horizontal {
            true => (y2 - y1, x2 - x1),
            false => (x2 - x1, y2 - y1),
        };
        if length <= 0.0 || thickness <= 0.0 {
            return;
        }
        let style = match style {
            BorderStyle::Double if thickness < 3.0 => BorderStyle::Solid,
            BorderStyle::Groove | BorderStyle::Ridge if thickness <= 1.0 => BorderStyle::Solid,
            style => style,
        };
        match style {
            BorderStyle::None | BorderStyle::Hidden => {}
            BorderStyle::Dotted | BorderStyle::Dashed => {
                self.draw_cut_border_edge(scene, side, (style, color), None)
            }
            BorderStyle::Double => self.paint_double_side(scene, line, thickness, width1, width2),
            BorderStyle::Groove | BorderStyle::Ridge => {
                self.paint_ridge_or_groove_side(scene, line, width1, width2)
            }
            BorderStyle::Inset | BorderStyle::Outset => {
                let shade = beveled_edge_color(color, side, style == BorderStyle::Inset);
                self.paint_solid_side(
                    scene,
                    SideLine {
                        color: shade,
                        ..line
                    },
                    width1,
                    width2,
                );
            }
            BorderStyle::Solid => self.paint_solid_side(scene, line, width1, width2),
        }
    }

    /// Blink's `DrawSolidBoxSide`: the side's rectangle, or the quad cut from it on the
    /// diagonals of the corners where it meets sides `width1` and `width2` wide
    fn paint_solid_side(
        &self,
        scene: &mut impl PaintScene,
        line: SideLine,
        width1: f64,
        width2: f64,
    ) {
        let SideLine {
            x1,
            y1,
            x2,
            y2,
            side,
            color,
            ..
        } = line;
        if width1 == 0.0 && width2 == 0.0 {
            let rect = Rect::new(x1, y1, x2, y2);
            scene.fill(Fill::NonZero, self.transform, color, None, &rect);
            return;
        }
        let p = Point::new;
        let (a1, a2) = (width1.max(0.0), width2.max(0.0));
        let (n1, n2) = ((-width1).max(0.0), (-width2).max(0.0));
        let quad = match side {
            Edge::Top => [
                p(x1 + n1, y1),
                p(x1 + a1, y2),
                p(x2 - a2, y2),
                p(x2 - n2, y1),
            ],
            Edge::Bottom => [
                p(x1 + a1, y1),
                p(x1 + n1, y2),
                p(x2 - n2, y2),
                p(x2 - a2, y1),
            ],
            Edge::Left => [
                p(x1, y1 + n1),
                p(x1, y2 - n2),
                p(x2, y2 - a2),
                p(x2, y1 + a1),
            ],
            Edge::Right => [
                p(x1, y1 + a1),
                p(x1, y2 - a2),
                p(x2, y2 - n2),
                p(x2, y1 + n1),
            ],
        };
        let mut path = BezPath::new();
        path.move_to(quad[0]);
        for point in &quad[1..] {
            path.line_to(*point);
        }
        path.close_path();
        scene.fill(Fill::NonZero, self.transform, color, None, &path);
    }

    /// Blink's `DrawDoubleBoxSide`: two solid lines a third of the side thick (rounded up), cut
    /// on the corners' diagonals in step with the sides meeting them
    fn paint_double_side(
        &self,
        scene: &mut impl PaintScene,
        line: SideLine,
        thickness: f64,
        width1: f64,
        width2: f64,
    ) {
        let SideLine {
            x1,
            y1,
            x2,
            y2,
            side,
            ..
        } = line;
        let third = idiv(thickness + 1.0, 3.0);
        let solid = |x1, y1, x2, y2| SideLine {
            x1,
            y1,
            x2,
            y2,
            style: BorderStyle::Solid,
            ..line
        };
        if width1 == 0.0 && width2 == 0.0 {
            let (outer, inner) = match side {
                Edge::Top | Edge::Bottom => {
                    (solid(x1, y1, x2, y1 + third), solid(x1, y2 - third, x2, y2))
                }
                Edge::Left | Edge::Right => {
                    (solid(x1, y1, x1 + third, y2), solid(x2 - third, y1, x2, y2))
                }
            };
            self.paint_solid_side(scene, outer, 0.0, 0.0);
            self.paint_solid_side(scene, inner, 0.0, 0.0);
            return;
        }
        let big_third = |w: f64| match w > 0.0 {
            true => idiv(w + 1.0, 3.0),
            false => idiv(w - 1.0, 3.0),
        };
        let (b1, b2) = (big_third(width1), big_third(width2));
        let out = |w: f64| idiv(-w * 2.0 + 1.0, 3.0).max(0.0);
        let inn = |w: f64| idiv(w * 2.0 + 1.0, 3.0).max(0.0);
        let (first, second) = match side {
            Edge::Top => (
                solid(x1 + out(width1), y1, x2 - out(width2), y1 + third),
                solid(x1 + inn(width1), y2 - third, x2 - inn(width2), y2),
            ),
            Edge::Left => (
                solid(x1, y1 + out(width1), x1 + third, y2 - out(width2)),
                solid(x2 - third, y1 + inn(width1), x2, y2 - inn(width2)),
            ),
            Edge::Bottom => (
                solid(x1 + inn(width1), y1, x2 - inn(width2), y1 + third),
                solid(x1 + out(width1), y2 - third, x2 - out(width2), y2),
            ),
            Edge::Right => (
                solid(x1, y1 + inn(width1), x1 + third, y2 - inn(width2)),
                solid(x2 - third, y1 + out(width1), x2, y2 - out(width2)),
            ),
        };
        self.paint_side_line(scene, first, b1, b2);
        self.paint_side_line(scene, second, b1, b2);
    }

    /// Blink's `DrawRidgeOrGrooveBoxSide`: an outer and an inner half, shaded as `inset` and
    /// `outset` (`groove`) or the reverse (`ridge`), split on a whole device pixel
    fn paint_ridge_or_groove_side(
        &self,
        scene: &mut impl PaintScene,
        line: SideLine,
        width1: f64,
        width2: f64,
    ) {
        let SideLine {
            x1,
            y1,
            x2,
            y2,
            side,
            style,
            ..
        } = line;
        let (s1, s2) = match style {
            BorderStyle::Groove => (BorderStyle::Inset, BorderStyle::Outset),
            _ => (BorderStyle::Outset, BorderStyle::Inset),
        };
        let big_half = |w: f64| match w > 0.0 {
            true => idiv(w + 1.0, 2.0),
            false => idiv(w - 1.0, 2.0),
        };
        let half_of = |w: f64| idiv(w.max(0.0), 2.0);
        let (b1, b2) = (big_half(width1), big_half(width2));
        let half = |x1, y1, x2, y2, style| SideLine {
            x1,
            y1,
            x2,
            y2,
            style,
            ..line
        };
        // (an outline's sides are before the origin of the box: not towards zero)
        let middle = |a: f64, b: f64| ((a + b + 1.0) / 2.0).floor();
        let (mid_y, mid_x) = (middle(y1, y2), middle(x1, x2));
        let (first, second) = match side {
            Edge::Top => (
                half(x1 + half_of(-width1), y1, x2 - half_of(-width2), mid_y, s1),
                half(
                    x1 + half_of(width1 + 1.0),
                    mid_y,
                    x2 - half_of(width2 + 1.0),
                    y2,
                    s2,
                ),
            ),
            Edge::Left => (
                half(x1, y1 + half_of(-width1), mid_x, y2 - half_of(-width2), s1),
                half(
                    mid_x,
                    y1 + half_of(width1 + 1.0),
                    x2,
                    y2 - half_of(width2 + 1.0),
                    s2,
                ),
            ),
            Edge::Bottom => (
                half(x1 + half_of(width1), y1, x2 - half_of(width2), mid_y, s2),
                half(
                    x1 + half_of(-width1 + 1.0),
                    mid_y,
                    x2 - half_of(-width2 + 1.0),
                    y2,
                    s1,
                ),
            ),
            Edge::Right => (
                half(x1, y1 + half_of(width1), mid_x, y2 - half_of(width2), s2),
                half(
                    mid_x,
                    y1 + half_of(-width1 + 1.0),
                    x2,
                    y2 - half_of(-width2 + 1.0),
                    s1,
                ),
            ),
        };
        self.paint_side_line(scene, first, b1, b2);
        self.paint_side_line(scene, second, idiv(width1, 2.0), idiv(width2, 2.0));
    }
}

/// A straight side's rectangle in whole device pixels, and how to paint it
#[derive(Clone, Copy)]
struct SideLine {
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    side: Edge,
    color: Color,
    style: BorderStyle,
}

/// The rectangle of `side`, `width` device pixels wide, along the border box `outer`
fn side_rect_coords(outer: [f64; 4], side: Edge, width: f64) -> [f64; 4] {
    let [x0, y0, x1, y1] = outer;
    match side {
        Edge::Top => [x0, y0, x1, y0 + width],
        Edge::Bottom => [x0, y1 - width, x1, y1],
        Edge::Left => [x0, y0, x0 + width, y1],
        Edge::Right => [x1 - width, y0, x1, y1],
    }
}

fn side_rect(outer: [f64; 4], side: Edge, width: f64) -> Rect {
    let [x1, y1, x2, y2] = side_rect_coords(outer, side, width);
    Rect::new(x1, y1, x2, y2)
}
