//! acrender: outlines, as Blink's `OutlinePainter` paints them: round one rectangle as the border
//! of a box that far out (`BoxBorderPainter::PaintSingleRectOutline`), in every style a border has;
//! round the pieces of an inline element that wraps as one line round those whose outlines touch
//! (`ComplexOutlinePainter`). `outline-style: auto` is a focus ring (`draw_focus_ring`).

use acde_scene::PaintScene;
use acdom::acss::properties::keywords::{BorderStyle, OutlineStyle};
use acdom::acss::values::outline::ComputedOutlineOffset;
use kurbo::{Affine, BezPath, Circle, Insets, PathEl, Point, Rect, Shape as _, Stroke, Vec2};
use peniko::{Color, Fill, Mix};

use super::border::{dashed_ratios, sample_points_along_path};
use super::focus_ring::{baked_radii, region_contours};
use super::{ElementCx, MOST_DASHES};
use crate::color::blink_dark;
use crate::kurbo_css::{CssBox, Edge, NonUniformRoundedRectRadii};
use crate::values;

/// The line round a box or several: its style, colour and width, and how far its inner edge is from
/// the boxes
#[derive(Clone, Copy)]
struct Line {
    style: BorderStyle,
    color: Color,
    width: f64,
    offset: f64,
}

impl Line {
    /// How far the outer edge is from a box of this size: a negative `outline-offset` brings the
    /// sides together in the middle of the box at most (css-ui-4, `AdjustedOutlineOffset`)
    fn outset(&self, inner: Rect) -> Vec2 {
        let from = |length: f64| self.offset.max(-(length / 2.0).floor()) + self.width;
        Vec2::new(from(inner.width()), from(inner.height()))
    }
}

fn grown(radii: &NonUniformRoundedRectRadii, by: Vec2) -> NonUniformRoundedRectRadii {
    let grown = |r: Vec2| match r.x > 0.0 && r.y > 0.0 {
        true => Vec2::new((r.x + by.x).max(0.0), (r.y + by.y).max(0.0)),
        false => Vec2::ZERO,
    };
    NonUniformRoundedRectRadii {
        top_left: grown(radii.top_left),
        top_right: grown(radii.top_right),
        bottom_right: grown(radii.bottom_right),
        bottom_left: grown(radii.bottom_left),
    }
}

/// The right-angled `contour` with its sides moved `by` into the area on their right
fn moved_in(contour: &[Point], by: f64) -> Vec<Point> {
    let n = contour.len();
    let inwards = |from: Point, to: Point| {
        let along = to - from;
        Vec2::new(-along.y.signum_or_zero(), along.x.signum_or_zero())
    };
    (0..n)
        .map(|k| {
            let (before, at, after) = (contour[(k + n - 1) % n], contour[k], contour[(k + 1) % n]);
            at + (inwards(before, at) + inwards(at, after)) * by
        })
        .collect()
}

trait SignumOrZero {
    fn signum_or_zero(self) -> f64;
}

impl SignumOrZero for f64 {
    fn signum_or_zero(self) -> f64 {
        if self == 0.0 { 0.0 } else { self.signum() }
    }
}

/// Fills the line `width` wide inside the contours `outer`: the sides at the top and left in the
/// dark shade of `color` and the others in `color` itself when what is inside is `sunk`, else the
/// other way round (`ComplexOutlinePainter` does not lighten the light sides, as borders' are)
fn draw_bevels(
    scene: &mut impl PaintScene,
    at: Affine,
    color: Color,
    sunk: bool,
    (outer, width): (&[Vec<Point>], f64),
) {
    let mut all = Rect::new(f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut dark = BezPath::new();
    for outer in outer {
        let inner = moved_in(outer, width);
        for k in 0..outer.len() {
            let next = (k + 1) % outer.len();
            all = all.union_pt(outer[k]);
            let top_or_left = matches!(edge_of(outer[k], outer[next]), Edge::Top | Edge::Left);
            if top_or_left == sunk {
                dark.move_to(outer[k]);
                dark.extend([outer[next], inner[next], inner[k]].map(PathEl::LineTo));
                dark.close_path();
            }
        }
    }
    scene.fill(Fill::NonZero, at, color, None, &all);
    scene.fill(Fill::NonZero, at, blink_dark(color), None, &dark);
}

/// Whether `inner` is all in `outer`
fn holds(outer: Rect, inner: Rect) -> bool {
    outer.x0 <= inner.x0 && outer.y0 <= inner.y0 && outer.x1 >= inner.x1 && outer.y1 >= inner.y1
}

/// Which side of a box the side `from`..`to` of a clockwise contour is
fn edge_of(from: Point, to: Point) -> Edge {
    match (to.x - from.x, to.y - from.y) {
        (x, _) if x > 0.0 => Edge::Top,
        (x, _) if x < 0.0 => Edge::Bottom,
        (_, y) if y > 0.0 => Edge::Right,
        _ => Edge::Left,
    }
}

impl<'dom, 'a> ElementCx<'dom, 'a> {
    /// The outline of the box
    pub(crate) fn draw_outline(&self, scene: &mut impl PaintScene) {
        if *self.style.groups.outline_style() == OutlineStyle::Auto {
            let (pieces, radii) = ([self.frame.border_box], &self.frame.border_radii);
            return self.draw_focus_ring(scene, (self.outline_color(), 1.0), &pieces, radii);
        }
        if let Some(line) = self.outline(self.frame.outline_width) {
            self.draw_line_round(scene, line, self.frame.border_box, &self.frame.border_radii);
        }
    }

    /// The outline of an inline element, whose pieces of the lines are `pieces` (border boxes) with
    /// corner radii `radii`
    pub(crate) fn draw_outline_of_pieces(
        &self,
        scene: &mut impl PaintScene,
        pieces: &[Rect],
        radii: &NonUniformRoundedRectRadii,
    ) {
        let g = &self.style.groups;
        if *g.outline_style() == OutlineStyle::Auto {
            return self.draw_focus_ring(scene, (self.outline_color(), 1.0), pieces, radii);
        }
        let width = f64::from(values::zoomed(&self.style, g.outline_width().0)) * self.scale;
        let Some(line) = self.outline(width) else {
            return;
        };
        let outer = |piece: &Rect| {
            let by = line.outset(*piece);
            piece.inflate(by.x, by.y)
        };
        let outers: Vec<Rect> = pieces.iter().map(outer).collect();
        let mut joined: Vec<Rect> = pieces.to_vec();
        for contour in region_contours(&outers) {
            let around = Rect::from_points(contour[0], contour[2]);
            let alone = outers.iter().position(|outer| *outer == around);
            if let Some(piece) = alone.filter(|_| contour.len() == 4) {
                self.draw_line_round(scene, line, pieces[piece], radii);
                joined.retain(|piece| !holds(around, outer(piece)));
            }
        }
        if !joined.is_empty() {
            let by = Vec2::new(line.offset + line.width, line.offset + line.width);
            self.draw_joined_line(scene, line, &joined, &grown(radii, by));
        }
    }

    fn outline(&self, width: f64) -> Option<Line> {
        let g = &self.style.groups;
        let style = match *g.outline_style() {
            OutlineStyle::Auto | OutlineStyle::None => return None,
            OutlineStyle::Dotted => BorderStyle::Dotted,
            OutlineStyle::Dashed => BorderStyle::Dashed,
            OutlineStyle::Solid => BorderStyle::Solid,
            OutlineStyle::Double => BorderStyle::Double,
            OutlineStyle::Groove => BorderStyle::Groove,
            OutlineStyle::Ridge => BorderStyle::Ridge,
            OutlineStyle::Inset => BorderStyle::Inset,
            OutlineStyle::Outset => BorderStyle::Outset,
        };
        // (`outline-offset: inset` puts the outline just inside the border box)
        let offset = match *g.outline_offset() {
            ComputedOutlineOffset::Px(px) => {
                (f64::from(values::zoomed(&self.style, px)) * self.scale).trunc()
            }
            ComputedOutlineOffset::Inset => -width,
        };
        (width > 0.0).then_some(Line {
            style,
            color: self.outline_color(),
            width,
            offset,
        })
    }

    fn draw_line_round(
        &self,
        scene: &mut impl PaintScene,
        line: Line,
        inner: Rect,
        radii: &NonUniformRoundedRectRadii,
    ) {
        let by = line.outset(inner);
        let (outer, width) = (inner.inflate(by.x, by.y), Insets::uniform(line.width));
        let frame = CssBox::new(outer, width, Insets::ZERO, 0.0, grown(radii, by))
            .with_corner_shapes(self.frame.corner_shapes);
        self.framed(frame)
            .draw_sides(scene, [(line.style, line.color); 4]);
    }

    /// The line round `pieces`, each of which touches others; `radii` are its outer corners'
    fn draw_joined_line(
        &self,
        scene: &mut impl PaintScene,
        line: Line,
        pieces: &[Rect],
        radii: &NonUniformRoundedRectRadii,
    ) {
        let Line {
            style,
            color,
            width,
            ..
        } = line;
        // the contours `depth` into the line, and as rounded (between the pieces there is no line,
        // however far apart they are, when their outer edges touch)
        let outer = |piece: &Rect| {
            let by = line.outset(*piece);
            piece.inflate(by.x, by.y)
        };
        let outer = region_contours(&pieces.iter().map(outer).collect::<Vec<_>>());
        let contours_at = |depth: f64| outer.iter().map(move |contour| moved_in(contour, depth));
        let rounded = |contour: &[Point], depth: f64| {
            let convex = grown(radii, Vec2::new(-depth, -depth));
            let concave = grown(radii, Vec2::new(depth - width, depth - width));
            baked_radii(contour, &convex, &concave)
        };
        let path_at = |depth: f64| {
            let mut path = BezPath::new();
            for contour in contours_at(depth) {
                path.extend(&rounded(&contour, depth));
            }
            path
        };
        let ring = |from: f64, to: f64| {
            let mut ring = path_at(from);
            ring.extend(&path_at(to));
            ring
        };
        let mut fill = |color: Color, path: &BezPath| {
            scene.fill(Fill::EvenOdd, self.transform, color, None, path);
        };
        let thin = width < 3.0 * self.scale;
        match style {
            BorderStyle::None | BorderStyle::Hidden => {}
            BorderStyle::Double if !thin => {
                let mut rings = ring(0.0, width / 3.0);
                rings.extend(&ring(width * 2.0 / 3.0, width));
                fill(color, &rings);
            }
            BorderStyle::Solid | BorderStyle::Double => fill(color, &ring(0.0, width)),
            BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge => {
                let (sunk, halves) = match style {
                    BorderStyle::Inset => (true, false),
                    BorderStyle::Groove => (true, true),
                    BorderStyle::Ridge => (false, true),
                    _ => (false, false),
                };
                let (at, alpha) = (self.transform, color.components[3]);
                let area = ring(0.0, width);
                scene.push_layer(Fill::EvenOdd, Mix::Normal, alpha, at, &area, None, None);
                draw_bevels(scene, at, color.with_alpha(1.0), sunk, (&outer, width));
                if halves {
                    scene.push_clip_layer(Fill::NonZero, at, &path_at(width / 2.0));
                    draw_bevels(scene, at, color.with_alpha(1.0), !sunk, (&outer, width));
                    scene.pop_layer();
                }
                scene.pop_layer();
            }
            BorderStyle::Dotted | BorderStyle::Dashed => {
                for contour in contours_at(width / 2.0) {
                    let middle = rounded(&contour, width / 2.0);
                    self.draw_dashes(scene, line, &middle);
                }
            }
        }
    }

    /// Dots or dashes along `middle`, a whole number of them, so that the last one is as far from
    /// the first as from the one before
    fn draw_dashes(&self, scene: &mut impl PaintScene, line: Line, middle: &BezPath) {
        let Line { color, width, .. } = line;
        let around = middle.perimeter(0.1);
        let (dash, gap) = match line.style {
            BorderStyle::Dotted => (1.0, 1.0),
            _ => dashed_ratios(width, self.scale),
        };
        let count = (around / ((dash + gap) * width)).round().max(1.0);
        let period = around / count;
        if count > MOST_DASHES {
            return scene.stroke(&Stroke::new(width), self.transform, color, None, middle);
        }
        if line.style == BorderStyle::Dashed {
            let dash = period * dash / (dash + gap);
            let stroke = Stroke::new(width)
                .with_caps(kurbo::Cap::Butt)
                .with_dashes(0.0, [dash, period - dash]);
            return scene.stroke(&stroke, self.transform, color, None, middle);
        }
        let visible = self.visible_part(middle.bounding_box(), width);
        let mut dots = BezPath::new();
        for at in sample_points_along_path(middle, period, count as usize, visible) {
            dots.extend(Circle::new(at, width / 2.0).to_path(0.1));
        }
        scene.fill(Fill::NonZero, self.transform, color, None, &dots);
    }

    /// This box with other edges
    fn framed(&self, frame: CssBox) -> ElementCx<'dom, 'a> {
        ElementCx {
            context: self.context,
            frame,
            legend_gap: None,
            style: self.style.clone(),
            scale: self.scale,
            node: self.node,
            element: self.element,
            transform: self.transform,
            #[cfg(feature = "svg")]
            svg: None,
            text_input: None,
            list_item: None,
            canvas: None,
            text_clip: None,
            positioning_area: None,
            strip: None,
        }
    }
}
