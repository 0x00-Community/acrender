//! acrender: acdom's SVG tree ([`acdom::svg`]) painted into a scene

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use acde_scene::corner::LayerShape;
use acde_scene::{Filter, FilterEffect, GaussianBlur, PaintScene, Scene};
use acdom::NodeId;
use acdom::node::ImageData;
use acdom::svg::{
    Clip, Effects, Filter as Filtered, Foreign, Glyphs, Item, Kind, Layer, Mask, MaskContent,
    MaskSource, Op, Paint, Pattern, Pen, Picture, PictureMask, Shape, Step, SvgTree, Text,
};
use kurbo::{Affine, BezPath, Rect, Shape as _, Size, Stroke};
use peniko::{BlendMode, Color, Compose, Fill, Mix, StyleRef};

use crate::layers;
use crate::render::{ALMOST_OPAQUE, ShownSvg, draw_svg_image, to_image_quality, to_peniko_image};
use crate::text::smoothing::Outlines;
use crate::tiles::{Allowance, Budget, span};

/// Pattern tiles and filter images are painted inside others at most this deep
const MAX_PATTERN_DEPTH: u8 = 8;

/// How far past what an item paints its layer reaches, so that the antialiased edge is not cut
const MARGIN: f64 = 2.0;

/// The commands that the layers of an item or a mask take at most
const LAYERS: usize = 16;

/// What painting one tree shares
struct Patterns<'s> {
    /// each tile and filter image, recorded at its first use
    tiles: HashMap<TileKey, Rc<Scene>>,
    budget: Budget,
    /// what pays for whatever is painted for something that refers to it
    again: &'s Allowance,
}

impl<'s> Patterns<'s> {
    fn new(again: &'s Allowance) -> Self {
        Self {
            tiles: HashMap::new(),
            budget: Budget::new(again.clone()),
            again,
        }
    }
}

/// The content of a pattern or filter image, where it is in the tile and the tile's size
type TileKey = (*const Item, [u64; 8]);

/// The boxes of CSS in a tree (`<foreignObject>`), which the document lays out and paints
pub(crate) trait Boxes {
    /// What the box of `node` and what is in it paint, in CSS px (zoomed) from its top left corner
    fn ink(&self, node: NodeId) -> Rect;
    /// Paints the box of `node`, which is `foreign`, in the user space that `at` maps to the canvas
    fn paint(&self, scene: &mut Scene, node: NodeId, foreign: &Foreign, at: Affine);
    /// Paints the picture that is the `layer` of a mask, `mask`, in the user space that `at` maps to
    /// the canvas, of which it covers `area` at most
    fn mask(&self, scene: &mut Scene, mask: &PictureMask, layer: usize, at: Affine, area: Rect);
}

struct Painter<'s, 'p> {
    scene: &'s mut Scene,
    patterns: &'s mut Patterns<'p>,
    boxes: Option<&'s dyn Boxes>,
    depth: u8,
    /// it is not where it is in the document that is painted, but for something that refers to it: a
    /// marker, a mask, a pattern
    referred: bool,
    /// the source of a filter is what is behind an element
    behind: bool,
}

/// Paints `tree` with the origin of its content box at the origin of `at`; `again` pays for what in it
/// is painted more than once
pub(crate) fn draw(
    scene: &mut Scene,
    tree: &SvgTree,
    at: Affine,
    boxes: Option<&dyn Boxes>,
    again: &Allowance,
) {
    let mut patterns = Patterns::new(again);
    Painter {
        scene,
        patterns: &mut patterns,
        boxes,
        depth: 0,
        referred: false,
        behind: false,
    }
    .items(&tree.items, at * tree.transform);
}

/// What `tree` can paint, in CSS px from the origin of its content box
pub(crate) fn ink(tree: &SvgTree, boxes: Option<&dyn Boxes>) -> Option<Rect> {
    ink_of_all(&tree.items, tree.transform, boxes)
}

fn ink_of_all(items: &[Item], at: Affine, boxes: Option<&dyn Boxes>) -> Option<Rect> {
    let inks = items.iter().filter_map(|item| {
        let ink = ink_of(item, boxes)?;
        Some((at * item.transform).transform_rect_bbox(ink))
    });
    inks.reduce(|a, b| a.union(b))
}

/// What `item` can paint, in its user space: with boxes in it the tree does not know
fn ink_of(item: &Item, boxes: Option<&dyn Boxes>) -> Option<Rect> {
    let filtered = item.effects.as_ref().is_some_and(|e| e.filter.is_some());
    let Some(boxes) = boxes.filter(|_| !filtered && item.kind.holds_boxes()) else {
        return item.ink;
    };
    match &item.kind {
        Kind::Foreign(foreign) => {
            let ink = boxes.ink(item.node);
            Some(foreign.transform.transform_rect_bbox(ink))
        }
        Kind::Group(group) => {
            let ink = ink_of_all(&group.items, group.transform, Some(boxes))?;
            Some(group.clip.map_or(ink, |clip| ink.intersect(clip)))
        }
        _ => item.ink,
    }
}

/// What `paint` paints, filtered, clipped and masked as `effects` say; `at` maps their coordinates to
/// the canvas, of which the picture covers `area` at most
pub(crate) fn with_effects(
    scene: &mut Scene,
    effects: &Effects,
    at: Affine,
    area: Rect,
    again: &Allowance,
    paint: impl FnOnce(&mut Scene),
) {
    if effects.clips.iter().any(shows_nothing) {
        return;
    }
    // what a box refers to is a copy for it
    if !again.pay(work_of(effects)) {
        return;
    }
    let mut patterns = Patterns::new(again);
    let area = match &effects.filter {
        Some(filter) => area.union(at.transform_rect_bbox(filter.region)),
        None => area,
    };
    Painter {
        scene,
        patterns: &mut patterns,
        // a tree of an `<svg>` has them, not what a box refers to
        boxes: None,
        depth: 0,
        referred: false,
        behind: false,
    }
    .cut(&effects.clips, &effects.masks, at, area, |this| {
        this.filtered(effects.filter.as_ref(), at, |this| paint(this.scene));
    });
}

/// Paints the `<mask>` that is `mask` as a picture whose alpha is the mask; `at` maps its coordinates to
/// the canvas, of which it covers `area` at most
pub(crate) fn draw_mask(scene: &mut Scene, mask: &Mask, at: Affine, area: Rect, again: &Allowance) {
    let mut patterns = Patterns::new(again);
    Painter {
        scene,
        patterns: &mut patterns,
        boxes: None,
        depth: 0,
        referred: false,
        behind: false,
    }
    .mask(mask, at, area);
}

/// What is behind `path` put through `filter`, both in a user space that `at` maps to the canvas;
/// `shape` is what the layer is of its element. A filter that moves its source is ignored
pub(crate) fn draw_backdrop(
    scene: &mut Scene,
    filter: &Filtered,
    at: Affine,
    path: &BezPath,
    shape: LayerShape,
    again: &Allowance,
) {
    let area = path.bounding_box();
    let Some(last) = filter.steps.len().checked_sub(1) else {
        return;
    };
    let mut patterns = Patterns::new(again);
    let mut beside = Scene::new();
    let mut painter = Painter {
        scene: &mut beside,
        patterns: &mut patterns,
        boxes: None,
        depth: 0,
        referred: false,
        behind: true,
    };
    if let Some(filter) = painter.chain_to(&filter.steps, last, area, at) {
        return layers::draw_backdrop(scene, at, path, Arc::new(filter), shape);
    }
    if !filter.keeps_source_in_place() || !again.pay(filter.steps.len() as u64) {
        return;
    }
    scene.push_clip_layer(Fill::NonZero, at, path);
    let start = scene.commands.len();
    Painter {
        scene,
        patterns: &mut patterns,
        boxes: None,
        depth: 0,
        referred: false,
        behind: true,
    }
    .step(&filter.steps, last, at, &mut |this, step, at| {
        // what is done with no more than what is behind reads past its edges as a whole
        let Some(filter) = this.chain_to(&filter.steps, step, area, at) else {
            return false;
        };
        let around = layers::open_after(&this.scene.commands[start..]);
        let own = shape.own.saturating_add(around).saturating_add(1);
        let shape = LayerShape { own, ..shape };
        layers::draw_backdrop(this.scene, at, path, Arc::new(filter), shape);
        true
    });
    scene.pop_layer();
}

/// How many elements the outline of a dash or gap has, on average
const DASH: u64 = 4;

/// What `clips` cost, as [`cost`]
fn weight_of(clips: &[Clip]) -> usize {
    let of = |clip: &Clip| {
        let shapes = clip.shapes.iter();
        let shapes = shapes.map(|s| s.path.elements().len() + weight_of(&s.clips));
        1 + shapes.sum::<usize>() + weight_of(&clip.clips)
    };
    clips.iter().map(of).sum()
}

/// What the layers, clips and filter of `effects` cost, as [`cost`]
fn work_of(effects: &Effects) -> u64 {
    let steps = effects.filter.as_ref().map_or(0, |f| f.steps.len());
    (LAYERS + weight_of(&effects.clips) + steps) as u64
}

/// What painting `item` costs at least, but for what is in it: see [`crate::tiles::weight`]
fn cost(item: &Item) -> u64 {
    let shape = |shape: &Shape| shape.path.elements().len() + 1;
    let own = match &item.kind {
        Kind::Group(group) => group.items.len(),
        Kind::Shape(own) => {
            let places = own.markers.iter().map(|set| set.places.len());
            shape(own) + places.sum::<usize>()
        }
        Kind::Text(text) => {
            let glyphs = text.glyphs.iter().map(|run| run.glyphs.len() + 1);
            let lines = text.under.iter().chain(&text.over).map(shape);
            (glyphs.sum::<usize>() + lines.sum::<usize>()) * (text.shadows.len() + 1)
        }
        Kind::Image(_) | Kind::Foreign(_) => 0,
    };
    let effects = item.effects.as_ref().map_or(0, |effects| work_of(effects));
    1 + own as u64 + effects
}

impl<'p> Painter<'_, 'p> {
    /// What `paint` paints, put through `filter`
    fn filtered(
        &mut self,
        filter: Option<&Filtered>,
        at: Affine,
        paint: impl FnOnce(&mut Painter<'_, 'p>),
    ) {
        let Some(filter) = filter else {
            return paint(self);
        };
        let last = filter.steps.len() - 1;
        if filter.paints_source_in_place() {
            let mut paint = Some(paint);
            return self.step(&filter.steps, last, at, &mut |this, step, _| {
                let is_source = matches!(filter.steps[step].op, Op::Source);
                if is_source && let Some(paint) = paint.take() {
                    paint(this);
                }
                is_source
            });
        }
        let source = self.recorded(paint);
        let back = at.inverse();
        self.step(&filter.steps, last, at, &mut |this, step, at| {
            let is_source = matches!(filter.steps[step].op, Op::Source);
            if is_source && this.patterns.budget.spend("SVG filter", 1, &source) {
                this.scene.append_scene(source.clone(), at * back);
            }
            is_source
        });
    }

    /// The effects that make the step `last` of a filter of what is behind `area`, a user space
    /// that `at` maps to the canvas
    fn chain_to(&mut self, steps: &[Step], last: usize, area: Rect, at: Affine) -> Option<Filter> {
        Filtered::chain_to(steps, last, area, |other| {
            self.beside(steps, other, at, &mut |_, _, _| false)
        })
    }

    /// The step `index` of a filter as a picture in the user space that `at` maps to the canvas, for
    /// an effect that reads it besides what it is of
    fn beside(
        &mut self,
        steps: &[Step],
        index: usize,
        at: Affine,
        source: &mut dyn FnMut(&mut Painter<'_, 'p>, usize, Affine) -> bool,
    ) -> Option<Scene> {
        if !(at.determinant().is_normal() && at.is_finite()) {
            return None;
        }
        let picture = self.recorded(|this| this.step(steps, index, at, source));
        if !self.patterns.budget.spend("SVG filter input", 1, &picture) {
            return None;
        }
        let mut own = Scene::new();
        own.append_scene(picture, at.inverse());
        Some(own)
    }

    /// What `paint` paints, as a scene of its own
    fn recorded(&mut self, paint: impl FnOnce(&mut Painter<'_, 'p>)) -> Scene {
        let mut scene = Scene::new();
        paint(&mut Painter {
            scene: &mut scene,
            patterns: &mut *self.patterns,
            boxes: self.boxes,
            depth: self.depth,
            referred: self.referred,
            behind: self.behind,
        });
        scene
    }

    /// Paints the step `index` of a filter over what there is; `source` paints a step in the user
    /// space it is given, if it knows how: at least the element's own picture
    fn step(
        &mut self,
        steps: &[Step],
        index: usize,
        at: Affine,
        source: &mut dyn FnMut(&mut Painter<'_, 'p>, usize, Affine) -> bool,
    ) {
        if source(self, index, at) {
            return;
        }
        let Step { op, reach } = &steps[index];
        let area = at.transform_rect_bbox(*reach).inflate(MARGIN, MARGIN);
        match op {
            Op::Source | Op::Nothing => {}
            Op::Picture(items, transform) => {
                let picture = self.kept(items, *transform, None);
                if let Some(picture) = picture
                    && self.patterns.budget.spend("SVG filter image", 1, &picture)
                {
                    self.scene.append_scene((*picture).clone(), at);
                }
            }
            Op::Flood(color) => self.scene.fill(Fill::NonZero, at, *color, None, reach),
            Op::Effects(of, effects) => {
                self.scene.push_layer(
                    Fill::NonZero,
                    BlendMode::default(),
                    1.0,
                    at,
                    reach,
                    Some(effects.clone()),
                    None,
                );
                self.step(steps, *of, at, source);
                self.scene.pop_layer();
            }
            Op::Paired(of, other, effect) => {
                // there is nothing to read in a picture of its own of what is behind an element
                let known = !self.behind || !Filtered::shows_source(steps, *other);
                let other = known.then(|| self.beside(steps, *other, at, source));
                let Some(other) = other.flatten() else {
                    return self.step(steps, *of, at, source);
                };
                let effect = effect.clone().with_other(Arc::new(other));
                self.scene.push_layer(
                    Fill::NonZero,
                    BlendMode::default(),
                    1.0,
                    at,
                    reach,
                    Some(Arc::new([effect].into_iter().collect())),
                    None,
                );
                self.step(steps, *of, at, source);
                self.scene.pop_layer();
            }
            Op::Moved(of, by) => self.step(steps, *of, at * Affine::translate(*by), source),
            Op::Cut(of) => {
                self.scene.push_clip_layer(Fill::NonZero, at, reach);
                self.step(steps, *of, at, source);
                self.scene.pop_layer();
            }
            Op::Stack(of) => {
                for of in of {
                    self.step(steps, *of, at, source);
                }
            }
            Op::Blend { top, bottom, blend } => {
                self.layer(Mix::Normal, ALMOST_OPAQUE, area);
                self.step(steps, *bottom, at, source);
                self.layer(*blend, 1.0, area);
                self.step(steps, *top, at, source);
                self.scene.pop_layer();
                self.scene.pop_layer();
            }
            Op::Tile(of, tile) => {
                let (w, h) = (tile.width(), tile.height());
                let (Some((column, columns)), Some((row, rows))) = (
                    span(tile.x0, w, reach.x0, reach.x1),
                    span(tile.y0, h, reach.y0, reach.y1),
                ) else {
                    return;
                };
                let picture = self.recorded(|this| {
                    this.scene.push_clip_layer(Fill::NonZero, at, tile);
                    this.step(steps, *of, at, source);
                    this.scene.pop_layer();
                });
                let count = columns.saturating_mul(rows);
                if !self
                    .patterns
                    .budget
                    .spend("SVG filter tile", count, &picture)
                {
                    return;
                }
                self.scene.push_clip_layer(Fill::NonZero, at, reach);
                for j in 0..rows {
                    for i in 0..columns {
                        let by = ((column + i as i64) as f64 * w, (row + j as i64) as f64 * h);
                        let to = at * Affine::translate(by) * at.inverse();
                        self.scene.append_scene(picture.clone(), to);
                    }
                }
                self.scene.pop_layer();
            }
        }
    }

    /// Paints with `paint` what something refers to
    fn for_others(&mut self, paint: impl FnOnce(&mut Self)) {
        let referred = std::mem::replace(&mut self.referred, true);
        paint(self);
        self.referred = referred;
    }

    fn items(&mut self, items: &[Item], at: Affine) {
        for item in items {
            self.item(item, at);
        }
    }

    /// `item`, in a user space that `around` maps to the canvas
    fn item(&mut self, item: &Item, around: Affine) {
        let Some(ink) = ink_of(item, self.boxes) else {
            return;
        };
        if self.referred && !self.patterns.again.pay(cost(item)) {
            return;
        }
        let at = around * item.transform;
        let Some(effects) = &item.effects else {
            return self.content(item, at);
        };
        if effects.opacity <= 0.0 || effects.clips.iter().any(shows_nothing) {
            return;
        }
        let on_canvas = at.transform_rect_bbox(ink).inflate(MARGIN, MARGIN);
        let plain = effects.blend == BlendMode::new(Mix::Normal, Compose::SrcOver)
            && effects.opacity >= 1.0
            && !effects.isolate;
        if !plain {
            self.layer(effects.blend, effects.opacity, on_canvas);
        }
        self.cut(&effects.clips, &effects.masks, at, on_canvas, |this| {
            this.filtered(effects.filter.as_ref(), at, |this| this.content(item, at));
        });
        if !plain {
            self.scene.pop_layer();
        }
    }

    fn layer(&mut self, blend: impl Into<BlendMode>, alpha: f32, area: Rect) {
        self.scene.push_shaped_layer(
            Fill::NonZero,
            blend,
            alpha,
            Affine::IDENTITY,
            &area,
            None,
            None,
            LayerShape::root(),
        );
    }

    /// What `paint` paints within `area` (canvas), where all of `clips` and `masks` let it show
    fn cut(
        &mut self,
        clips: &[Clip],
        masks: &[Mask],
        at: Affine,
        area: Rect,
        paint: impl FnOnce(&mut Painter<'_, 'p>),
    ) {
        let isolated = !masks.is_empty() || !clips.iter().all(is_nested);
        if isolated {
            self.layer(Mix::Normal, ALMOST_OPAQUE, area);
        }
        let mut layers = 0;
        for clip in clips.iter().filter(|clip| is_nested(clip)) {
            layers += self.push_nested(clip, at);
        }
        paint(self);
        for _ in 0..layers {
            self.scene.pop_layer();
        }
        if !isolated {
            return;
        }
        for clip in clips.iter().filter(|clip| !is_nested(clip)) {
            self.keep(area, |this| this.clip(clip, at, area));
        }
        if !masks.is_empty() {
            self.keep(area, |this| this.masks(masks, at, area));
        }
        self.scene.pop_layer();
    }

    /// `masks` as one picture, each over those after it
    fn masks(&mut self, masks: &[Mask], at: Affine, area: Rect) {
        for (index, mask) in masks.iter().enumerate().rev() {
            if index + 1 == masks.len() {
                self.mask(mask, at, area);
                continue;
            }
            self.layer(BlendMode::new(Mix::Normal, mask.compose), 1.0, area);
            self.mask(mask, at, area);
            self.scene.pop_layer();
        }
    }

    /// Keeps of the layer being painted what `mask`'s alpha covers
    fn keep(&mut self, area: Rect, mask: impl FnOnce(&mut Self)) {
        self.layer(BlendMode::new(Mix::Normal, Compose::DestIn), 1.0, area);
        mask(self);
        self.scene.pop_layer();
    }

    /// `clip` as clip layers one in another; how many
    fn push_nested(&mut self, clip: &Clip, at: Affine) -> usize {
        let mut layers = 0;
        for clip in &clip.clips {
            layers += self.push_nested(clip, at);
        }
        for shape in &clip.shapes {
            for clip in &shape.clips {
                layers += self.push_nested(clip, at);
            }
            self.scene.push_clip_layer(shape.rule, at, &shape.path);
            layers += 1;
        }
        layers
    }

    /// `clip` as an opaque picture
    fn clip(&mut self, clip: &Clip, at: Affine, area: Rect) {
        self.cut(&clip.clips, &[], at, area, |this| {
            for shape in &clip.shapes {
                if shape.clips.iter().any(shows_nothing) {
                    continue;
                }
                this.cut(&shape.clips, &[], at, area, |this| {
                    this.scene
                        .fill(shape.rule, at, Color::BLACK, None, &shape.path);
                });
            }
        });
    }

    /// `mask` as a picture whose alpha is the mask
    fn mask(&mut self, mask: &Mask, at: Affine, area: Rect) {
        match &mask.source {
            MaskSource::Nothing => {}
            MaskSource::Element(content) => self.mask_content(content, at, area),
            MaskSource::Picture(picture) => {
                if let Some(boxes) = self.boxes
                    && self.patterns.again.pay(LAYERS as u64)
                {
                    boxes.mask(self.scene, picture, mask.layer, at, area);
                }
            }
        }
    }

    fn mask_content(&mut self, mask: &MaskContent, at: Affine, area: Rect) {
        if mask.region.area() <= 0.0 || mask.clips.iter().any(shows_nothing) {
            return;
        }
        let cost = LAYERS + mask.items.len() + mask.masks.len() + weight_of(&mask.clips);
        if !self.patterns.again.pay(cost as u64) {
            return;
        }
        if mask.luminance {
            layers::push_luminance(self.scene, &area, (at, &mask.region));
        }
        self.scene.push_clip_layer(Fill::NonZero, at, &mask.region);
        self.cut(&mask.clips, &mask.masks, at, area, |this| {
            this.for_others(|this| this.items(&mask.items, at * mask.transform));
        });
        self.scene.pop_layer();
        if mask.luminance {
            self.scene.pop_layer();
        }
    }

    fn content(&mut self, item: &Item, at: Affine) {
        match &item.kind {
            Kind::Group(group) => {
                if let Some(clip) = &group.clip {
                    self.scene.push_clip_layer(Fill::NonZero, at, clip);
                }
                acdom::with_stack(|| self.items(&group.items, at * group.transform));
                if group.clip.is_some() {
                    self.scene.pop_layer();
                }
            }
            Kind::Shape(shape) if shape.visible => self.shape(shape, at),
            Kind::Text(text) if text.visible => self.text(text, at, item.ink.unwrap_or_default()),
            Kind::Image(picture) if picture.visible => self.picture(picture, at),
            Kind::Foreign(foreign) => {
                if let Some(boxes) = self.boxes {
                    boxes.paint(self.scene, item.node, foreign, at);
                }
            }
            Kind::Shape(_) | Kind::Text(_) | Kind::Image(_) => {}
        }
    }

    fn picture(&mut self, picture: &Picture, at: Affine) {
        if let Some(clip) = &picture.clip {
            self.scene.push_clip_layer(Fill::NonZero, at, clip);
        }
        let at = at * picture.transform;
        match &picture.image {
            ImageData::Raster(raster) => {
                let quality = to_image_quality(picture.rendering);
                let image = to_peniko_image(raster, quality);
                self.scene.draw_image(image.as_ref(), at);
            }
            ImageData::Svg(svg) => {
                let size = picture.size;
                let shown = ShownSvg {
                    size: (size.width as f32, size.height as f32),
                    px: (size.width as f32, size.height as f32),
                    dark: picture.dark,
                    fitted: true,
                };
                draw_svg_image(self.scene, svg, shown, at, self.patterns.again);
            }
            ImageData::None => {}
        }
        if picture.clip.is_some() {
            self.scene.pop_layer();
        }
    }

    /// `text` over its shadows
    fn text(&mut self, text: &Text, at: Affine, ink: Rect) {
        for shadow in text.shadows.iter().rev() {
            let shaded = text.in_color(shadow.color);
            let at = at * Affine::translate(shadow.offset);
            if shadow.std_deviation <= 0.0 {
                self.text_itself(&shaded, at);
                continue;
            }
            let blur = GaussianBlur {
                std_deviation: shadow.std_deviation as f32,
            };
            let filter: Filter = [FilterEffect::from(blur)].into_iter().collect();
            self.scene.push_layer(
                Fill::NonZero,
                BlendMode::default(),
                1.0,
                at,
                &ink,
                Some(Arc::new(filter)),
                None,
            );
            self.text_itself(&shaded, at);
            self.scene.pop_layer();
        }
        self.text_itself(text, at);
    }

    fn text_itself(&mut self, text: &Text, at: Affine) {
        for line in &text.under {
            self.shape(line, at);
        }
        // as outlines, made when some paint needs them
        let mut outline = None;
        for layer in text.order {
            let (paint, pen) = match (layer, &text.pen) {
                (Layer::Fill, _) => (&text.fill, None),
                (Layer::Stroke, Some(pen)) => (&text.stroke, Some(pen)),
                _ => continue,
            };
            let Some(paint) = paint else { continue };
            if let (Paint::Solid(color), None) = (paint, pen.and_then(|pen| pen.space)) {
                let stroke = pen.map(|pen| self.dashed(pen, 1));
                let drawn = match &stroke {
                    None => StyleRef::from(Fill::NonZero),
                    Some(stroke) => StyleRef::from(&**stroke),
                };
                for run in &text.glyphs {
                    self.glyphs(run, at, *color, drawn);
                }
                continue;
            }
            let path = outline.get_or_insert_with(|| {
                let mut path = BezPath::new();
                path.extend(text.glyphs.iter().flat_map(Glyphs::outline));
                path
            });
            match pen {
                None => {
                    self.fill_path(paint, Fill::NonZero, path, at);
                    let opacity = Color::BLACK.with_alpha(opacity_of(paint));
                    for run in text.glyphs.iter().filter_map(Glyphs::coloured) {
                        self.glyphs(&run, at, opacity, Fill::NonZero.into());
                    }
                }
                Some(pen) => self.stroke_path(paint, pen, path, at),
            }
        }
        for line in &text.over {
            self.shape(line, at);
        }
    }

    fn glyphs(&mut self, run: &Glyphs, at: Affine, color: Color, style: StyleRef<'_>) {
        if color.components[3] <= 0.0 {
            return;
        }
        let face = &*run.face;
        let bold = match face.embolden {
            true => acdom::svg::synthetic_bold(f64::from(face.size)) / 2.0,
            false => 0.0,
        };
        let at = at * run.transform;
        let scale = at.determinant().abs().sqrt();
        if !scale.is_normal() {
            return;
        }
        let size = f64::from(face.size) * scale;
        let bold = kurbo::Vec2::new(bold, bold) * scale;
        let outlines = Outlines::of(size, face.is_smoothed, bold, color)
            .over(scale)
            .in_style(&style);
        let baseline = run.glyphs.first().map_or(0.0, |glyph| f64::from(glyph.y));
        self.scene.draw_glyphs(
            &face.font,
            face.size,
            outlines.hint,
            &face.coords,
            outlines.grown,
            style,
            color,
            1.0,
            outlines.placed(at, baseline),
            face.skew,
            run.glyphs.iter().copied(),
        );
    }

    fn shape(&mut self, shape: &Shape, at: Affine) {
        for layer in shape.order {
            match layer {
                Layer::Fill => self.fill(shape, at),
                Layer::Stroke => self.stroke(shape, at),
                Layer::Markers => self.for_others(|this| {
                    for set in &shape.markers {
                        for place in &set.places {
                            this.item(&set.marker, at * *place);
                        }
                    }
                }),
            }
        }
    }

    fn fill(&mut self, shape: &Shape, at: Affine) {
        if let Some(paint) = &shape.fill {
            self.fill_path(paint, shape.rule, &shape.path, at);
        }
    }

    fn fill_path(&mut self, paint: &Paint, rule: Fill, path: &BezPath, at: Affine) {
        match paint {
            Paint::Solid(color) => {
                if color.components[3] > 0.0 {
                    self.scene.fill(rule, at, *color, None, path);
                }
            }
            Paint::Gradient(gradient, own) => {
                self.scene.fill(rule, at, &**gradient, Some(*own), path);
            }
            Paint::Pattern(pattern, opacity) => {
                self.pattern(pattern, *opacity, at, Affine::IDENTITY, rule, path);
            }
        }
    }

    fn stroke(&mut self, shape: &Shape, at: Affine) {
        if let (Some(paint), Some(pen)) = (&shape.stroke, &shape.pen) {
            self.stroke_path(paint, pen, pen.path.as_ref().unwrap_or(&shape.path), at);
        }
    }

    /// The stroke of `pen`, solid when the paint has nothing left for its dashes, `each` for one: they
    /// are not written one by one
    fn dashed<'a>(&self, pen: &'a Pen, each: u64) -> Cow<'a, Stroke> {
        let mut stroke = Cow::Borrowed(&pen.stroke);
        if pen.dashes > 0 && !self.patterns.again.may(each * u64::from(pen.dashes)) {
            stroke.to_mut().dash_pattern.clear();
        }
        stroke
    }

    fn stroke_path(&mut self, paint: &Paint, pen: &Pen, path: &BezPath, at: Affine) {
        // a stroke that does not scale is drawn in the coordinates of the content box
        let moved;
        let (at, space, path) = match pen.space {
            None => (at, Affine::IDENTITY, path),
            Some(to) => {
                moved = to * path.clone();
                (at * to.inverse(), to, &moved)
            }
        };
        match paint {
            Paint::Solid(color) => {
                if color.components[3] > 0.0 {
                    let stroke = self.dashed(pen, 1);
                    self.scene.stroke(&stroke, at, *color, None, path);
                }
            }
            Paint::Gradient(gradient, own) => {
                let stroke = self.dashed(pen, 1);
                let brush = Some(space * *own);
                self.scene.stroke(&stroke, at, &**gradient, brush, path);
            }
            Paint::Pattern(pattern, opacity) => {
                let stroke = self.dashed(pen, DASH);
                let options = kurbo::StrokeOpts::default();
                let outline = kurbo::stroke(path, &stroke, &options, Scene::TOLERANCE);
                self.pattern(pattern, *opacity, at, space, Fill::NonZero, &outline);
            }
        }
    }

    /// `area` painted with `pattern`, whose user space `space` maps to the one of `area`: the tile,
    /// recorded once, is replayed wherever it meets the area, or its colours are painted over all of
    /// that when it has nothing else. The replays are paid from the tree's budget before they are made
    fn pattern(
        &mut self,
        pattern: &Pattern,
        opacity: f32,
        at: Affine,
        space: Affine,
        rule: Fill,
        area: &BezPath,
    ) {
        let to_area = space * pattern.transform;
        let (w, h) = (pattern.tile.width(), pattern.tile.height());
        let reach = (to_area.inverse() * area.clone()).bounding_box();
        let (Some((column, columns)), Some((row, rows))) = (
            span(pattern.tile.x0, w, reach.x0, reach.x1),
            span(pattern.tile.y0, h, reach.y0, reach.y1),
        ) else {
            return;
        };
        let Some(tile) = self.tile(pattern).filter(|tile| !tile.commands.is_empty()) else {
            return;
        };
        let count = columns.saturating_mul(rows);
        if !self.patterns.budget.spend("SVG pattern", count, &tile) {
            return;
        }
        self.scene
            .push_layer(rule, BlendMode::default(), opacity, at, area, None, None);
        let origin = |i: u64, j: u64| {
            Affine::translate((
                pattern.tile.x0 + (column + i as i64) as f64 * w,
                pattern.tile.y0 + (row + j as i64) as f64 * h,
            ))
        };
        let first = at * to_area * origin(0, 0);
        let fits = paintable(first) && paintable(at * to_area * origin(columns, rows));
        let tolerance = Scene::TOLERANCE / first.determinant().abs().sqrt().max(f64::MIN_POSITIVE);
        let size = pattern.tile.size();
        let budget = &mut self.patterns.budget;
        let threads = fits.then(|| budget.threads(&tile, size, tolerance, count));
        if let Some(threads) = threads.flatten() {
            for thread in threads {
                let (rule, color, all) = thread.over((columns, rows), size);
                self.scene.fill(rule, first, color, None, &all);
            }
            self.scene.pop_layer();
            return;
        }
        for j in 0..rows {
            for i in 0..columns {
                let placed = at * to_area * origin(i, j);
                if paintable(placed) {
                    self.scene.append_scene(Scene::clone(&tile), placed);
                }
            }
        }
        self.scene.pop_layer();
    }

    /// The tile of `pattern`, its top left corner at the origin; none for one too deep inside others
    fn tile(&mut self, pattern: &Pattern) -> Option<Rc<Scene>> {
        self.kept(&pattern.items, pattern.content, Some(pattern.tile.size()))
    }

    /// `items` placed by `at`, and cut to `size` from the origin, painted once however often they are
    /// used: what is in them may be used many times over, too. None when too deep inside others
    fn kept(&mut self, items: &[Item], at: Affine, size: Option<Size>) -> Option<Rc<Scene>> {
        let [a, b, c, d, e, f] = at.as_coeffs();
        let (w, h) = size.map_or((-1.0, -1.0), |size| (size.width, size.height));
        let key = (items.as_ptr(), [a, b, c, d, e, f, w, h].map(f64::to_bits));
        if let Some(known) = self.patterns.tiles.get(&key) {
            return Some(known.clone());
        }
        if self.depth >= MAX_PATTERN_DEPTH {
            return None;
        }
        let mut scene = Scene::new();
        if let Some(size) = size {
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &size.to_rect());
        }
        Painter {
            scene: &mut scene,
            patterns: &mut *self.patterns,
            boxes: self.boxes,
            depth: self.depth + 1,
            referred: true,
            behind: false,
        }
        .items(items, at);
        if size.is_some() {
            scene.pop_layer();
        }
        let scene = Rc::new(scene);
        self.patterns.tiles.insert(key, scene.clone());
        Some(scene)
    }
}

/// How opaque `paint` is as a whole, for glyphs with colours of their own
fn opacity_of(paint: &Paint) -> f32 {
    match paint {
        Paint::Solid(color) => color.components[3],
        Paint::Gradient(..) => 1.0,
        Paint::Pattern(_, opacity) => *opacity,
    }
}

/// Whether a tile placed by `placed` can be drawn: one of extreme geometry lands at coordinates that
/// overflow in f32 when flattened
fn paintable(placed: Affine) -> bool {
    const FAR: f64 = 1e12;
    let [_, _, _, _, x, y] = placed.as_coeffs();
    placed.is_finite() && x.abs() < FAR && y.abs() < FAR
}

/// Whether nothing shows inside `clip`
fn shows_nothing(clip: &Clip) -> bool {
    let shown = |shape: &acdom::svg::ClipShape| !shape.clips.iter().any(shows_nothing);
    !clip.shapes.iter().any(shown) || clip.clips.iter().any(shows_nothing)
}

/// Whether `clip` is one shape inside another at every step, which nested clip layers do; the union
/// of several takes a layer of its own
fn is_nested(clip: &Clip) -> bool {
    clip.shapes.len() == 1
        && clip.shapes[0].clips.iter().all(is_nested)
        && clip.clips.iter().all(is_nested)
}
