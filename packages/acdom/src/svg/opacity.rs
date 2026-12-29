//! How opaque an SVG image is, for the shape it gives a float (CSS Shapes 1 §4): that is asked while
//! the page is laid out, when there is nothing that could paint it. Text, masks and filters are left
//! out, and a pattern counts as filled

use acde_scene::peniko::{Fill, Gradient};
use kurbo::{Affine, BezPath, Point, Rect, Shape as _};

use super::{Clip, Group, Item, Kind, Layer, Look, Paint, Pen, Picture, Shape, SvgTree};
use crate::BaseDocument;
use crate::node::{ImageData, SvgImageData};

/// The lines that are looked at in a row of pixels
const LINES: usize = 4;

/// The rows of paths and the pixels of layers that are looked at in an image at most
const MOST: usize = 1 << 25;

/// Layers are in others at most this deep
const DEEPEST: usize = 16;

/// How opaque each pixel of a picture is
#[derive(Clone)]
pub(crate) struct Sheet {
    columns: usize,
    alphas: Vec<f32>,
}

impl Sheet {
    fn new(columns: usize, rows: usize) -> Self {
        Self {
            columns,
            alphas: vec![0.0; columns * rows],
        }
    }

    fn rows(&self) -> usize {
        self.alphas.len() / self.columns.max(1)
    }

    pub(crate) fn at(&self, column: usize, row: usize) -> f32 {
        let known = self.alphas.get(row * self.columns + column);
        known.filter(|_| column < self.columns).map_or(0.0, |a| *a)
    }

    /// Puts something as opaque as `alpha` over a pixel
    fn cover(&mut self, column: usize, row: usize, alpha: f32) {
        if let Some(under) = self.alphas.get_mut(row * self.columns + column) {
            *under += alpha * (1.0 - *under);
        }
    }
}

/// What a path is filled with: how opaque that is at a point of the picture
type Ink<'a> = &'a dyn Fn(Point) -> f32;

struct Drawing {
    sheet: Sheet,
    /// what is left of [`MOST`]
    left: usize,
    depth: usize,
}

/// `svg`, looked at in `columns` x `rows` pixels as it is shown for `look`
pub(crate) fn of_image(
    svg: &SvgImageData,
    look: Look,
    (columns, rows): (usize, usize),
) -> Option<Sheet> {
    if svg.intrinsic_dimensions.degenerate_view_box {
        return None;
    }
    let read = |doc: &BaseDocument| of_document(doc, look, (columns, rows));
    svg.as_document()?.read(look, read)
}

fn of_document(doc: &BaseDocument, look: Look, (columns, rows): (usize, usize)) -> Sheet {
    let mut drawing = Drawing {
        sheet: Sheet::new(columns, rows),
        left: MOST,
        depth: 0,
    };
    let Some(root) = doc.try_root_element() else {
        return drawing.sheet;
    };
    let scale = Affine::scale_non_uniform(
        columns as f64 / f64::from(look.size.0),
        rows as f64 / f64::from(look.size.1),
    );
    let Some(style) = root.style() else {
        return drawing.sheet;
    };
    let ground = crate::css_values::dynamic_color(style, style.groups.background_color());
    drawing.sheet.alphas.fill(ground.components[3]);
    if let Some(ImageData::Svg(svg)) = root.element_data().and_then(|e| e.image_data())
        && let Some(inline) = svg.as_inline()
    {
        let layout = root.final_layout();
        let corner = (
            f64::from(layout.location.x + layout.border.left + layout.padding.left),
            f64::from(layout.location.y + layout.border.top + layout.padding.top),
        );
        drawing.tree(&inline.tree, scale * Affine::translate(corner));
    }
    let opacity = style.groups.opacity().0;
    for alpha in &mut drawing.sheet.alphas {
        *alpha *= opacity;
    }
    drawing.sheet
}

impl Drawing {
    fn tree(&mut self, tree: &SvgTree, at: Affine) {
        self.items(&tree.items, at * tree.transform);
    }

    fn items(&mut self, items: &[Item], at: Affine) {
        for item in items {
            self.item(item, at * item.transform);
        }
    }

    fn item(&mut self, item: &Item, at: Affine) {
        let Some(effects) = &item.effects else {
            return self.kind(&item.kind, at);
        };
        if effects.opacity >= 1.0 && effects.clips.is_empty() {
            return self.kind(&item.kind, at);
        }
        self.layer(effects.opacity, |this| {
            this.kind(&item.kind, at);
            this.clip(&effects.clips, at);
        });
    }

    /// Puts what `draw` draws over the rest, as a whole
    fn layer(&mut self, opacity: f32, draw: impl FnOnce(&mut Self)) {
        let own = Sheet::new(self.sheet.columns, self.sheet.rows());
        if self.depth == DEEPEST || !self.may(own.alphas.len()) {
            return;
        }
        let under = std::mem::replace(&mut self.sheet, own);
        self.depth += 1;
        draw(self);
        self.depth -= 1;
        let own = std::mem::replace(&mut self.sheet, under);
        for (under, alpha) in self.sheet.alphas.iter_mut().zip(own.alphas) {
            *under += alpha * opacity * (1.0 - *under);
        }
    }

    /// Whether there is still room for `work`, which it then takes
    fn may(&mut self, work: usize) -> bool {
        let left = self.left.checked_sub(work);
        self.left = left.unwrap_or(0);
        left.is_some()
    }

    /// Leaves of the sheet what is inside all of `clips`
    fn clip(&mut self, clips: &[Clip], at: Affine) {
        for clip in clips {
            let mut inside = Sheet::new(self.sheet.columns, self.sheet.rows());
            if !self.may(inside.alphas.len()) {
                return;
            }
            std::mem::swap(&mut self.sheet, &mut inside);
            for shape in &clip.shapes {
                let fill = |this: &mut Self| this.fill(&shape.path, shape.rule, at, &|_| 1.0);
                match shape.clips.is_empty() || self.depth == DEEPEST {
                    true => fill(self),
                    false => self.layer(1.0, |this| {
                        fill(this);
                        this.clip(&shape.clips, at);
                    }),
                }
            }
            if self.depth < DEEPEST {
                self.depth += 1;
                self.clip(&clip.clips, at);
                self.depth -= 1;
            }
            std::mem::swap(&mut self.sheet, &mut inside);
            for (alpha, inside) in self.sheet.alphas.iter_mut().zip(inside.alphas) {
                *alpha *= inside;
            }
        }
    }

    fn kind(&mut self, kind: &Kind, at: Affine) {
        match kind {
            Kind::Group(group) => crate::with_stack(|| self.group(group, at)),
            Kind::Shape(shape) if shape.visible => self.shape(shape, at),
            Kind::Image(picture) if picture.visible => self.picture(picture, at),
            Kind::Shape(_) | Kind::Image(_) | Kind::Text(_) | Kind::Foreign(_) => {}
        }
    }

    fn group(&mut self, group: &Group, at: Affine) {
        let within = at * group.transform;
        // (most clip nothing: the viewport of the picture itself)
        let all = Rect::new(
            0.0,
            0.0,
            self.sheet.columns as f64,
            self.sheet.rows() as f64,
        );
        let clip = (group.clip).filter(|clip| {
            let is_upright = at.as_coeffs()[1] == 0.0 && at.as_coeffs()[2] == 0.0;
            !(is_upright && at.transform_rect_bbox(*clip).contains_rect(all))
        });
        let Some(clip) = clip else {
            return self.items(&group.items, within);
        };
        let clip = Clip {
            shapes: vec![super::ClipShape {
                path: clip.to_path(0.1),
                rule: Fill::NonZero,
                clips: Vec::new(),
            }],
            clips: Vec::new(),
        };
        self.layer(1.0, |this| {
            this.items(&group.items, within);
            this.clip(std::slice::from_ref(&clip), at);
        });
    }

    fn shape(&mut self, shape: &Shape, at: Affine) {
        for layer in shape.order {
            match layer {
                Layer::Fill => {
                    if let Some(paint) = &shape.fill {
                        self.paint(paint, &shape.path, shape.rule, at, at);
                    }
                }
                Layer::Stroke => {
                    if let (Some(paint), Some(pen)) = (&shape.stroke, &shape.pen) {
                        self.stroke(paint, pen, pen.path.as_ref().unwrap_or(&shape.path), at);
                    }
                }
                Layer::Markers => {
                    for set in &shape.markers {
                        for place in &set.places {
                            if self.left == 0 {
                                return;
                            }
                            let at = at * *place * set.marker.transform;
                            crate::with_stack(|| self.item(&set.marker, at));
                        }
                    }
                }
            }
        }
    }

    fn stroke(&mut self, paint: &Paint, pen: &Pen, path: &BezPath, at: Affine) {
        let space = pen.space.unwrap_or_default();
        let options = kurbo::StrokeOpts::default();
        if !self.may(pen.dashes as usize) {
            return;
        }
        let outline = kurbo::stroke(space * path.clone(), &pen.stroke, &options, 0.1);
        self.paint(paint, &outline, Fill::NonZero, at * space.inverse(), at);
    }

    /// Fills `path`, placed by `at`, with `paint`, whose user space `user` places
    fn paint(&mut self, paint: &Paint, path: &BezPath, rule: Fill, at: Affine, user: Affine) {
        match paint {
            Paint::Solid(color) => self.fill(path, rule, at, &|_| color.components[3]),
            Paint::Pattern(_, opacity) => self.fill(path, rule, at, &|_| *opacity),
            Paint::Gradient(gradient, own) => {
                let gradient: &Gradient = gradient;
                let into = (user * *own).inverse();
                let ink = |p| crate::gradient::opacity(gradient, into * p);
                self.fill(path, rule, at, &ink);
            }
        }
    }

    fn picture(&mut self, picture: &Picture, at: Affine) {
        let size = picture.size;
        let area = size.to_rect();
        let place = at * picture.transform;
        let into = place.inverse();
        let shown = match picture.clip {
            // (in the user space, as it is painted)
            Some(clip) => clip.intersect(picture.transform.transform_rect_bbox(area)),
            None => picture.transform.transform_rect_bbox(area),
        };
        let path = shown.to_path(0.1);
        let pixel = |p: Point, columns: u32, rows: u32| {
            let p = into * p;
            let along = |at: f64, side: f64, count: u32| {
                ((at / side * f64::from(count)).max(0.0) as usize).min(count as usize - 1)
            };
            (
                along(p.x, size.width, columns),
                along(p.y, size.height, rows),
            )
        };
        match &picture.image {
            ImageData::Raster(raster) if raster.width > 0 && raster.height > 0 => {
                let ink = |p| {
                    let (x, y) = pixel(p, raster.width, raster.height);
                    let at = (y * raster.width as usize + x) * 4 + 3;
                    f32::from(raster.data.as_ref().get(at).copied().unwrap_or(0)) / 255.0
                };
                self.fill(&path, Fill::NonZero, at, &ink);
            }
            ImageData::Svg(svg) => {
                let look = Look {
                    size: (size.width as f32, size.height as f32),
                    dark: picture.dark,
                    fitted: true,
                };
                let count = |side: f64| side.ceil().clamp(1.0, 256.0) as u32;
                let (columns, rows) = (count(size.width), count(size.height));
                let sheet = of_image(svg, look, (columns as usize, rows as usize));
                if let Some(sheet) = sheet {
                    let ink = |p| {
                        let (x, y) = pixel(p, columns, rows);
                        sheet.at(x, y)
                    };
                    self.fill(&path, Fill::NonZero, at, &ink);
                }
            }
            ImageData::Raster(_) | ImageData::None => {}
        }
    }

    /// Fills `path`, placed by `at`, with `ink`
    fn fill(&mut self, path: &BezPath, rule: Fill, at: Affine, ink: Ink<'_>) {
        let (columns, rows) = (self.sheet.columns, self.sheet.rows());
        let mut edges = Vec::new();
        let (mut start, mut from) = (Point::ZERO, Point::ZERO);
        let mut edge = |from: Point, to: Point| {
            let is_down = from.y < to.y;
            let (top, bottom) = if is_down { (from, to) } else { (to, from) };
            let is_seen = bottom.y > 0.0 && top.y < rows as f64 && top.y < bottom.y;
            if is_seen && top.is_finite() && bottom.is_finite() {
                edges.push(Edge {
                    top,
                    bottom,
                    turn: if is_down { 1 } else { -1 },
                });
            }
        };
        kurbo::flatten(at * path.clone(), 0.05, |part| match part {
            kurbo::PathEl::MoveTo(p) => {
                edge(from, start);
                (start, from) = (p, p);
            }
            kurbo::PathEl::LineTo(p) => {
                edge(from, p);
                from = p;
            }
            kurbo::PathEl::ClosePath => {
                edge(from, start);
                from = start;
            }
            kurbo::PathEl::QuadTo(..) | kurbo::PathEl::CurveTo(..) => {}
        });
        edge(from, start);
        edges.sort_by(|a, b| a.top.y.total_cmp(&b.top.y));
        let Some(first) = edges.first() else {
            return;
        };
        let mut waiting = edges.iter().peekable();
        let mut crossed: Vec<&Edge> = Vec::new();
        let mut met: Vec<(f64, i32)> = Vec::new();
        let mut covered = vec![0.0_f32; columns];
        for row in first.top.y.max(0.0) as usize..rows {
            if (crossed.is_empty() && waiting.peek().is_none()) || !self.may(1 + crossed.len()) {
                return;
            }
            let mut reach = columns..0;
            for line in 0..LINES {
                let y = row as f64 + (line as f64 + 0.5) / LINES as f64;
                while let Some(edge) = waiting.next_if(|edge| edge.top.y <= y) {
                    crossed.push(edge);
                }
                crossed.retain(|edge| edge.bottom.y > y);
                met.clear();
                met.extend(crossed.iter().map(|edge| (edge.at(y), edge.turn)));
                met.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut winding = 0;
                for pair in met.windows(2) {
                    winding += pair[0].1;
                    let is_inside = match rule {
                        Fill::NonZero => winding != 0,
                        Fill::EvenOdd => winding % 2 != 0,
                    };
                    let within = |x: f64| x.clamp(0.0, columns as f64);
                    let (from, to) = (within(pair[0].0), within(pair[1].0));
                    if !is_inside || from >= to {
                        continue;
                    }
                    let (one, end) = (from as usize, to.ceil() as usize);
                    reach = reach.start.min(one)..reach.end.max(end);
                    for (column, covered) in covered[one..end].iter_mut().enumerate() {
                        let left = (one + column) as f64;
                        let wide = to.min(left + 1.0) - from.max(left);
                        *covered += wide as f32 / LINES as f32;
                    }
                }
            }
            if !self.may(reach.len()) {
                return;
            }
            for column in reach {
                let covered = std::mem::take(&mut covered[column]).min(1.0);
                if covered > 0.0 {
                    let here = Point::new(column as f64 + 0.5, row as f64 + 0.5);
                    self.sheet.cover(column, row, covered * ink(here));
                }
            }
        }
    }
}

/// A side of a path, from the top down
struct Edge {
    top: Point,
    bottom: Point,
    /// 1 when the path goes down here, else -1
    turn: i32,
}

impl Edge {
    fn at(&self, y: f64) -> f64 {
        let along = (y - self.top.y) / (self.bottom.y - self.top.y);
        self.top.x + (self.bottom.x - self.top.x) * along
    }
}
