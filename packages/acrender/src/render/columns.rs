//! acrender: what multi-column layout (acdom `layout::multicol`) shows of the boxes themselves: a
//! box that goes on in the next column is painted part by part, and rules are between the columns
use super::ElementCx;
use super::border::{BorderPiece, grooved_edge_colors};
use crate::color::Color;
use crate::kurbo_css::{CssBox, Edge, NonUniformRoundedRectRadii};
use crate::{layers, values};
use acde_scene::PaintScene;
use acdom::acss::properties::keywords::{BorderStyle, RuleOverlap};
use acdom::acss::values::background::VisualBox;
use acdom::node::OverflowClip;
use acdom::{Part, value_of_gap};
use kurbo::{Affine, BezPath, Insets, PathEl, Point, Rect, Shape as _, Vec2};
use peniko::Fill;

/// The area of the box a part is (device px), and how far from there it is seen
fn placed(part: &Part, scale: f64) -> (Rect, Vec2) {
    let area = part.area.map(|v| f64::from(v) * scale);
    let moved = Vec2::new(f64::from(part.moved.x), f64::from(part.moved.y)) * scale;
    (
        Rect::new(area.left, area.top, area.right, area.bottom),
        moved,
    )
}

impl ElementCx<'_, '_> {
    /// Paints `paint`, which paints the box as if it were in one piece, or each part of it where
    /// that is: cut where the box goes on in another column (`box-decoration-break: slice`)
    pub(super) fn part_by_part<S: PaintScene>(
        &mut self,
        scene: &mut S,
        paint: impl Fn(&Self, &mut S),
    ) {
        let node = self.node;
        let Some(parts) = node.layout_data().parts.as_deref() else {
            return paint(self, scene);
        };
        let whole = self.frame.border_box;
        let ink = node.layer_ink();
        let transform = self.transform;
        for part in parts {
            let (area, moved) = placed(part, self.scale);
            let ink = ink.union(area + moved) - moved;
            let shown = Rect::new(
                if area.x0 > whole.x0 { area.x0 } else { ink.x0 },
                if area.y0 > whole.y0 { area.y0 } else { ink.y0 },
                if area.x1 < whole.x1 { area.x1 } else { ink.x1 },
                if area.y1 < whole.y1 { area.y1 } else { ink.y1 },
            );
            self.transform = transform.pre_translate(moved);
            layers::push_layer(scene, &shown, 1.0, self.transform, None, None);
            paint(self, scene);
            scene.pop_layer();
        }
        self.transform = transform;
    }

    /// Paints `paint` round each part of the box as a box of its own, as Chrome draws outlines
    pub(super) fn round_each_part<S: PaintScene>(
        &mut self,
        scene: &mut S,
        paint: impl Fn(&Self, &mut S),
    ) {
        let node = self.node;
        let Some(parts) = node.layout_data().parts.as_deref() else {
            return paint(self, scene);
        };
        let whole = self.frame.clone();
        for part in parts {
            let (area, moved) = placed(part, self.scale);
            self.frame = CssBox::new(
                area + moved,
                whole.border_width,
                Insets::ZERO,
                whole.outline_width,
                whole.border_radii,
            )
            .with_corner_shapes(whole.corner_shapes());
            paint(self, scene);
        }
        self.frame = whole;
    }

    /// The border box, or what all the parts of it take up
    pub(super) fn bounds(&self) -> Rect {
        let parts = self.node.layout_data().parts.as_deref();
        let places = parts.unwrap_or_default().iter().map(|part| {
            let (area, moved) = placed(part, self.scale);
            area + moved
        });
        places
            .reduce(|all, place| all.union(place))
            .unwrap_or(self.frame.border_box)
    }

    /// What the box shows of what it holds: `clip` of each part, cut where the box goes on
    pub(super) fn clip_of_parts(&self, clip: &OverflowClip) -> BezPath {
        let path = self.path_of_parts(|frame| clip_path(frame, clip, self.scale));
        // the line of a field is cut to the content box along it, and as high as it is over the padding
        if self.text_input.is_some() && self.node.is_one_line_field() {
            let (content, padding) = (self.frame.content_box, self.frame.padding_box);
            let port = match self.node.writing_mode().is_vertical() {
                true => Rect::new(padding.x0, content.y0, padding.x1, content.y1),
                false => Rect::new(content.x0, padding.y0, content.x1, padding.y1),
            };
            return cut_to(&path, port);
        }
        let bars = self.node.scrollbar_insets();
        if bars == taffy::Rect::ZERO {
            return path;
        }
        let bars = bars.map(f64::from);
        // its scrollbars are beside what it scrolls
        let of = self.frame.padding_box;
        let port = Rect::new(
            of.x0 + bars.left * self.scale,
            of.y0,
            of.x1 - bars.right * self.scale,
            of.y1 - bars.bottom * self.scale,
        );
        cut_to(&path, port)
    }

    /// The rectangle around [`clip_of_parts`](Self::clip_of_parts)
    pub(super) fn bounds_of_clip(&self, clip: &OverflowClip) -> Rect {
        clip_bounds(&self.frame, clip, self.scale)
    }

    /// The border box of each part, cut where the box goes on
    pub(super) fn border_of_parts(&self) -> BezPath {
        self.path_of_parts(CssBox::border_box_path)
    }

    fn path_of_parts(&self, path: impl Fn(&CssBox) -> BezPath) -> BezPath {
        let Some(parts) = self.node.layout_data().parts.as_deref() else {
            return path(&self.frame);
        };
        let whole = &self.frame;
        let mut clip = BezPath::new();
        for part in parts {
            let (area, moved) = placed(part, self.scale);
            let bounds = whole.border_box;
            let (left, right) = (area.x0 <= bounds.x0, area.x1 >= bounds.x1);
            let (top, bottom) = (area.y0 <= bounds.y0, area.y1 >= bounds.y1);
            let on = |side: bool, width: f64| if side { width } else { 0.0 };
            let sides = |of: Insets| {
                Insets::new(
                    on(left, of.x0),
                    on(top, of.y0),
                    on(right, of.x1),
                    on(bottom, of.y1),
                )
            };
            let corner = |on: bool, radius: Vec2| if on { radius } else { Vec2::ZERO };
            let radii = NonUniformRoundedRectRadii {
                top_left: corner(top && left, whole.border_radii.top_left),
                top_right: corner(top && right, whole.border_radii.top_right),
                bottom_right: corner(bottom && right, whole.border_radii.bottom_right),
                bottom_left: corner(bottom && left, whole.border_radii.bottom_left),
            };
            let (border, padding) = (sides(whole.border_width), sides(whole.padding_width));
            let piece = CssBox::new(area, border, padding, 0.0, radii)
                .with_corner_shapes(whole.corner_shapes());
            let mut piece = path(&piece);
            piece.apply_affine(Affine::translate(moved));
            clip.extend(piece);
        }
        clip
    }

    /// `shape`, placed from the box's corner, from that of each part, as Chrome clips a box in
    /// more than one column by its `clip-path`
    pub(super) fn placed_by_each_part(&self, shape: BezPath) -> BezPath {
        let Some(parts) = self.node.layout_data().parts.as_deref() else {
            return shape;
        };
        let mut all = BezPath::new();
        for part in parts {
            let (area, moved) = placed(part, self.scale);
            let corner = (area + moved).origin().to_vec2();
            all.extend(Affine::translate(corner) * &shape);
        }
        all
    }

    /// The rules in the gaps of the box, over its background and under what is in it
    pub(super) fn draw_gap_rules(&self, scene: &mut impl PaintScene) {
        let g = &self.style.groups;
        let [columns, rows] = acdom::draws_gap_rules(&self.style);
        if self.node.hides_contents() {
            return;
        }
        let order = match g.rule_overlap() {
            RuleOverlap::RowOverColumn => [false, true],
            RuleOverlap::ColumnOverRow => [true, false],
        };
        for of_rows in order {
            if if of_rows { rows } else { columns } {
                self.draw_rules(scene, of_rows);
            }
        }
    }

    fn draw_rules(&self, scene: &mut impl PaintScene, of_rows: bool) {
        let g = &self.style.groups;
        let scale = self.scale;
        let snap = |v: f32| (f64::from(v) * scale).round() / scale;
        let (styles, widths, colors) = match of_rows {
            true => (g.row_rule_style(), g.row_rule_width(), g.row_rule_color()),
            false => (
                g.column_rule_style(),
                g.column_rule_width(),
                g.column_rule_color(),
            ),
        };
        let mut visible = None;
        for rule in self.context.dom.gap_rules(self.node, of_rows) {
            let (index, count) = (rule.index, rule.count);
            let style = value_of_gap(styles, index, count).copied();
            let width = value_of_gap(widths, index, count);
            let color = value_of_gap(colors, index, count);
            let (Some(style), Some(width), Some(color)) = (style, width, color) else {
                continue;
            };
            let width = f64::from(values::zoomed(&self.style, width.0));
            let color = values::color(&self.style, color);
            if matches!(style, BorderStyle::None | BorderStyle::Hidden)
                || width <= 0.0
                || color == Color::TRANSPARENT
            {
                continue;
            }
            let near = snap(rule.at - width as f32 / 2.0);
            let piece = BorderPiece {
                horizontal: rule.horizontal,
                start: snap(rule.start),
                end: snap(rule.end),
                at: near + width / 2.0,
            };
            if piece.end <= piece.start {
                continue;
            }
            let mut fill = |color: Color, path: &BezPath| {
                scene.fill(Fill::NonZero, self.transform, color, None, path);
            };
            // (as the borders of a collapsed table, `inset` is a `ridge` and `outset` a `groove`)
            let ridge = match style {
                BorderStyle::Ridge | BorderStyle::Inset => true,
                BorderStyle::Groove | BorderStyle::Outset => false,
                _ => {
                    let visible = *visible
                        .get_or_insert_with(|| self.visible_part(self.node.layer_ink(), 0.0));
                    fill(color, &piece.path(style, width, scale, visible));
                    continue;
                }
            };
            let side = match piece.horizontal {
                true => Edge::Top,
                false => Edge::Left,
            };
            let (outer_color, inner_color) = grooved_edge_colors(color, side, ridge);
            let (outer, inner) = piece.halves(width, scale);
            fill(outer_color, &outer);
            fill(inner_color, &inner);
        }
    }
}

/// How far a clip reaches along an axis that it does not cut, in device px: farther than any page
const FAR: f64 = 1e6;

/// The rectangle that the overflow `clip` of the box `frame`, at `scale`, leaves to be seen
pub(super) fn clip_bounds(frame: &CssBox, clip: &OverflowClip, scale: f64) -> Rect {
    let from = match clip.from {
        VisualBox::BorderBox => frame.border_box,
        VisualBox::PaddingBox => frame.padding_box,
        VisualBox::ContentBox => frame.content_box,
    };
    let by = f64::from(clip.margin) * scale;
    let span = |cuts: bool, start: f64, end: f64| match cuts {
        true => (start - by, (end + by).max(start - by)),
        false => (start - FAR, end + FAR),
    };
    let (x0, x1) = span(clip.cuts.x, from.x0, from.x1);
    let (y0, y1) = span(clip.cuts.y, from.y0, from.y1);
    Rect::new(x0, y0, x1, y1)
}

/// The shape of the same: along the corners of the box when it cuts in both axes
pub(super) fn clip_path(frame: &CssBox, clip: &OverflowClip, scale: f64) -> BezPath {
    if !clip.is_whole() {
        return clip_bounds(frame, clip, scale).to_path(0.1);
    }
    let of = |shaped: &CssBox| match clip.from {
        VisualBox::BorderBox => shaped.border_box_path(),
        VisualBox::PaddingBox => shaped.padding_box_path(),
        VisualBox::ContentBox => shaped.content_box_path(),
    };
    if clip.margin == 0.0 {
        return of(frame);
    }
    let inset = match clip.from {
        VisualBox::BorderBox => Insets::ZERO,
        VisualBox::PaddingBox => frame.border_width,
        VisualBox::ContentBox => frame.border_width + frame.padding_width,
    };
    let by = f64::from(clip.margin) * scale;
    frame.inset(inset).grown_path(Insets::uniform(by))
}

/// What of `path`, whose outlines are convex, is in `area`
fn cut_to(path: &BezPath, area: Rect) -> BezPath {
    /// To a tenth of a pixel, as the corners of a box are drawn
    const TOLERANCE: f64 = 0.1;
    let mut outlines: Vec<Vec<Point>> = Vec::new();
    kurbo::flatten(
        path.path_elements(TOLERANCE),
        TOLERANCE,
        |element| match element {
            PathEl::MoveTo(to) => outlines.push(vec![to]),
            PathEl::LineTo(to) => outlines
                .iter_mut()
                .last()
                .into_iter()
                .for_each(|o| o.push(to)),
            _ => {}
        },
    );
    // how far inside of each side of the area a point is
    let sides: [fn(Rect, Point) -> f64; 4] = [
        |area, p| p.x - area.x0,
        |area, p| area.x1 - p.x,
        |area, p| p.y - area.y0,
        |area, p| area.y1 - p.y,
    ];
    let mut cut = BezPath::new();
    for mut outline in outlines {
        for inside in sides {
            let mut left = Vec::with_capacity(outline.len() + 1);
            for (at, &to) in outline.iter().enumerate() {
                let from = outline[(at + outline.len() - 1) % outline.len()];
                let (before, after) = (inside(area, from), inside(area, to));
                if (before < 0.0) != (after < 0.0) {
                    left.push(from.lerp(to, before / (before - after)));
                }
                if after >= 0.0 {
                    left.push(to);
                }
            }
            outline = left;
            if outline.is_empty() {
                break;
            }
        }
        let mut points = outline.into_iter();
        if let Some(first) = points.next() {
            cut.move_to(first);
            points.for_each(|point| cut.line_to(point));
            cut.close_path();
        }
    }
    cut
}
