use std::ops::Range;
use std::sync::Arc;

use kurbo::{Affine, BezPath, Rect, Shape, Stroke, Vec2};
use peniko::{BlendMode, Brush, BrushRef, Color, Fill, FontData, Gradient, ImageBrush, ImageBrushRef, Style, StyleRef};

use crate::Filter;
use crate::corner::LayerShape;

pub type NormalizedCoord = i16;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

/// The text a glyph run shows: `text` and, per glyph, the byte range of `text` its cluster covers. Several glyphs
/// may share a range (a cluster drawn with more than one glyph) and one range may cover several characters (a ligature),
/// so a PDF can give each glyph its source text as Chrome's do.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphText {
    pub text: Arc<str>,
    pub clusters: Vec<Range<u32>>,
}

impl GlyphText {
    /// `text` with `clusters`, when there is one range per glyph of `glyphs` and each lies within `text` on character
    /// boundaries
    pub fn new(text: Arc<str>, clusters: Vec<Range<u32>>, glyphs: usize) -> Option<Self> {
        let fits = |r: &Range<u32>| {
            r.start <= r.end && text.is_char_boundary(r.start as usize) && text.is_char_boundary(r.end as usize) && (r.end as usize) <= text.len()
        };
        (clusters.len() == glyphs && clusters.iter().all(fits)).then_some(Self { text, clusters })
    }

    /// The text of the glyph at `index`
    pub fn of(&self, index: usize) -> Option<&str> {
        let range = self.clusters.get(index)?;
        self.text.get(range.start as usize..range.end as usize)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Paint<I = ImageBrush, G = Gradient> {
    Solid(Color),
    Gradient(G),
    Image(I),
}

pub type PaintRef<'a> = Paint<ImageBrushRef<'a>, &'a Gradient>;

impl<'a> From<&'a Paint> for PaintRef<'a> {
    fn from(paint: &'a Paint) -> Self {
        match paint {
            Paint::Solid(color) => Paint::Solid(*color),
            Paint::Gradient(gradient) => Paint::Gradient(gradient),
            Paint::Image(image) => Paint::Image(image.as_ref()),
        }
    }
}

impl From<PaintRef<'_>> for Paint {
    fn from(paint: PaintRef<'_>) -> Self {
        match paint {
            Paint::Solid(color) => Paint::Solid(color),
            Paint::Gradient(gradient) => Paint::Gradient(gradient.clone()),
            Paint::Image(image) => Paint::Image(image.to_owned()),
        }
    }
}

impl<'a> From<PaintRef<'a>> for BrushRef<'a> {
    fn from(paint: PaintRef<'a>) -> Self {
        match paint {
            Paint::Solid(color) => Brush::Solid(color),
            Paint::Gradient(gradient) => Brush::Gradient(gradient),
            Paint::Image(image) => Brush::Image(image),
        }
    }
}

impl<'a> From<BrushRef<'a>> for PaintRef<'a> {
    fn from(brush: BrushRef<'a>) -> Self {
        match brush {
            BrushRef::Solid(color) => Paint::Solid(color),
            BrushRef::Gradient(gradient) => Paint::Gradient(gradient),
            BrushRef::Image(image) => Paint::Image(image),
        }
    }
}

impl<I, G> From<Color> for Paint<I, G> {
    fn from(color: Color) -> Self {
        Paint::Solid(color)
    }
}

impl<'a, I> From<&'a Gradient> for Paint<I, &'a Gradient> {
    fn from(gradient: &'a Gradient) -> Self {
        Paint::Gradient(gradient)
    }
}

impl<'a, G> From<ImageBrushRef<'a>> for Paint<ImageBrushRef<'a>, G> {
    fn from(image: ImageBrushRef<'a>) -> Self {
        Paint::Image(image)
    }
}

pub trait PaintScene {
    fn reset(&mut self);

    #[allow(clippy::too_many_arguments, reason = "every argument is part of a CSS layer")]
    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    );

    #[allow(clippy::too_many_arguments, reason = "a CSS layer and the shape (corners, glass) of its element")]
    fn push_shaped_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
        _shape: LayerShape,
    ) {
        self.push_layer(fill, blend, alpha, transform, clip, filter, backdrop_filter);
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape);

    fn pop_layer(&mut self);

    fn stroke<'a>(&mut self, style: &Stroke, transform: Affine, paint: impl Into<PaintRef<'a>>, paint_transform: Option<Affine>, shape: &impl Shape);

    fn fill<'a>(&mut self, fill: Fill, transform: Affine, paint: impl Into<PaintRef<'a>>, paint_transform: Option<Affine>, shape: &impl Shape);

    #[allow(clippy::too_many_arguments, reason = "a glyph run's parameters, as vello takes them")]
    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        paint: impl Into<PaintRef<'a>>,
        paint_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
    );

    /// A glyph run with the text it shows, if known (see [`GlyphText`]): a scene that keeps it (a [`Scene`], and through
    /// it a PDF) does, the others draw the glyphs alone
    fn draw_glyph_run(&mut self, run: GlyphRunCommand) {
        let GlyphRunCommand { font_data, font_size, hint, normalized_coords, embolden, style, brush, brush_alpha, transform, glyph_transform, glyphs, text: _ } =
            run;
        self.draw_glyphs(
            &font_data,
            font_size,
            hint,
            &normalized_coords,
            embolden,
            &style,
            &brush,
            brush_alpha,
            transform,
            glyph_transform,
            glyphs.into_iter(),
        );
    }

    /// A rounded rect blurred by a Gaussian of standard deviation `std_dev` (for CSS box-shadow,
    /// half the blur radius), in the space of `transform`.
    fn draw_box_shadow(&mut self, transform: Affine, rect: Rect, color: Color, radius: f64, std_dev: f64);

    fn append_scene(&mut self, scene: Scene, transform: Affine) {
        for command in scene.commands {
            command.replay(self, transform);
        }
    }

    fn draw_image(&mut self, image: ImageBrushRef<'_>, transform: Affine) {
        let rect = Rect::new(0.0, 0.0, f64::from(image.image.width), f64::from(image.image.height));
        self.fill(Fill::NonZero, transform, image, None, &rect);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RenderCommand {
    PushLayer(LayerCommand),
    PushClipLayer(ClipCommand),
    PopLayer,
    Stroke(StrokeCommand),
    Fill(FillCommand),
    GlyphRun(GlyphRunCommand),
    BoxShadow(BoxShadowCommand),
}

impl RenderCommand {
    /// What a fill, a stroke or a glyph run paints with
    pub fn brush(&self) -> Option<&Paint> {
        match self {
            Self::Fill(FillCommand { brush, .. }) | Self::Stroke(StrokeCommand { brush, .. }) | Self::GlyphRun(GlyphRunCommand { brush, .. }) => Some(brush),
            _ => None,
        }
    }

    pub fn brush_mut(&mut self) -> Option<&mut Paint> {
        match self {
            Self::Fill(FillCommand { brush, .. }) | Self::Stroke(StrokeCommand { brush, .. }) | Self::GlyphRun(GlyphRunCommand { brush, .. }) => Some(brush),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerCommand {
    pub fill: Fill,
    pub blend: BlendMode,
    pub alpha: f32,
    pub transform: Affine,
    pub clip: BezPath,
    pub filter: Option<Arc<Filter>>,
    pub backdrop_filter: Option<Arc<Filter>>,
    pub shape: Option<LayerShape>,
}

impl LayerCommand {
    /// Whether a backdrop filter in the layer reads no more than what is in it. A layer that is only there to keep what
    /// blends in it apart, whose alpha is one short of 1, is not one
    pub fn is_backdrop_root(&self) -> bool {
        self.alpha < 1.0 - 2.0 * f32::EPSILON
            || self.blend != BlendMode::default()
            || self.filter.is_some()
            || self.backdrop_filter.is_some()
            || self.shape.is_some_and(|shape| shape.root)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ClipCommand {
    pub fill: Fill,
    pub transform: Affine,
    pub clip: BezPath,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StrokeCommand {
    pub style: Stroke,
    pub transform: Affine,
    pub brush: Paint,
    pub brush_transform: Option<Affine>,
    pub shape: BezPath,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FillCommand {
    pub fill: Fill,
    pub transform: Affine,
    pub brush: Paint,
    pub brush_transform: Option<Affine>,
    pub shape: BezPath,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRunCommand {
    pub font_data: FontData,
    pub font_size: f32,
    pub hint: bool,
    pub normalized_coords: Vec<NormalizedCoord>,
    pub embolden: Vec2,
    pub style: Style,
    pub brush: Paint,
    pub brush_alpha: f32,
    pub transform: Affine,
    pub glyph_transform: Option<Affine>,
    pub glyphs: Vec<Glyph>,
    /// What the glyphs show, when the painter knew it (a printed document's text)
    pub text: Option<Arc<GlyphText>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoxShadowCommand {
    pub transform: Affine,
    pub rect: Rect,
    pub brush: Color,
    pub radius: f64,
    /// The standard deviation of the Gaussian blur (half a CSS blur radius)
    pub std_dev: f64,
}

impl RenderCommand {
    pub fn transformed(mut self, by: Affine) -> Self {
        match &mut self {
            Self::PushLayer(c) => c.transform = by * c.transform,
            Self::PushClipLayer(c) => c.transform = by * c.transform,
            Self::PopLayer => {}
            Self::Stroke(c) => c.transform = by * c.transform,
            Self::Fill(c) => c.transform = by * c.transform,
            Self::GlyphRun(c) => c.transform = by * c.transform,
            Self::BoxShadow(c) => c.transform = by * c.transform,
        }
        self
    }

    pub fn replay<P: PaintScene + ?Sized>(self, to: &mut P, by: Affine) {
        match self {
            Self::PushLayer(c) => match c.shape {
                Some(shape) => to.push_shaped_layer(c.fill, c.blend, c.alpha, by * c.transform, &c.clip, c.filter, c.backdrop_filter, shape),
                None => to.push_layer(c.fill, c.blend, c.alpha, by * c.transform, &c.clip, c.filter, c.backdrop_filter),
            },
            Self::PushClipLayer(c) => to.push_clip_layer(c.fill, by * c.transform, &c.clip),
            Self::PopLayer => to.pop_layer(),
            Self::Stroke(c) => to.stroke(&c.style, by * c.transform, &c.brush, c.brush_transform, &c.shape),
            Self::Fill(c) => to.fill(c.fill, by * c.transform, &c.brush, c.brush_transform, &c.shape),
            Self::GlyphRun(mut c) => {
                c.transform = by * c.transform;
                to.draw_glyph_run(c)
            }
            Self::BoxShadow(c) => to.draw_box_shadow(by * c.transform, c.rect, c.brush, c.radius, c.std_dev),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub tolerance: f64,
    pub commands: Vec<RenderCommand>,
}

impl Scene {
    pub const TOLERANCE: f64 = 0.1;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_tolerance(tolerance: f64) -> Self {
        Self { tolerance, commands: Vec::new() }
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::with_tolerance(Self::TOLERANCE)
    }
}

impl PaintScene for Scene {
    fn reset(&mut self) {
        self.commands.clear();
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        let clip = clip.into_path(self.tolerance);
        let layer = LayerCommand { fill, blend: blend.into(), alpha, transform, clip, filter, backdrop_filter, shape: None };
        self.commands.push(RenderCommand::PushLayer(layer));
    }

    fn push_shaped_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
        shape: LayerShape,
    ) {
        let clip = clip.into_path(self.tolerance);
        let layer = LayerCommand { fill, blend: blend.into(), alpha, transform, clip, filter, backdrop_filter, shape: Some(shape) };
        self.commands.push(RenderCommand::PushLayer(layer));
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        let clip = clip.into_path(self.tolerance);
        self.commands.push(RenderCommand::PushClipLayer(ClipCommand { fill, transform, clip }));
    }

    fn pop_layer(&mut self) {
        self.commands.push(RenderCommand::PopLayer);
    }

    fn stroke<'a>(&mut self, style: &Stroke, transform: Affine, paint: impl Into<PaintRef<'a>>, paint_transform: Option<Affine>, shape: &impl Shape) {
        let shape = shape.into_path(self.tolerance);
        let brush = paint.into().into();
        self.commands.push(RenderCommand::Stroke(StrokeCommand { style: style.clone(), transform, brush, brush_transform: paint_transform, shape }));
    }

    fn fill<'a>(&mut self, fill: Fill, transform: Affine, paint: impl Into<PaintRef<'a>>, paint_transform: Option<Affine>, shape: &impl Shape) {
        let shape = shape.into_path(self.tolerance);
        let brush = paint.into().into();
        self.commands.push(RenderCommand::Fill(FillCommand { fill, transform, brush, brush_transform: paint_transform, shape }));
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        hint: bool,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        paint: impl Into<PaintRef<'a>>,
        paint_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
    ) {
        self.commands.push(RenderCommand::GlyphRun(GlyphRunCommand {
            font_data: font.clone(),
            font_size,
            hint,
            normalized_coords: normalized_coords.to_vec(),
            embolden,
            style: style.into().to_owned(),
            brush: paint.into().into(),
            brush_alpha: paint_alpha,
            transform,
            glyph_transform,
            glyphs: glyphs.collect(),
            text: None,
        }));
    }

    fn draw_glyph_run(&mut self, run: GlyphRunCommand) {
        self.commands.push(RenderCommand::GlyphRun(run));
    }

    fn draw_box_shadow(&mut self, transform: Affine, rect: Rect, color: Color, radius: f64, std_dev: f64) {
        self.commands.push(RenderCommand::BoxShadow(BoxShadowCommand { transform, rect, brush: color, radius, std_dev }));
    }

    fn append_scene(&mut self, scene: Scene, transform: Affine) {
        self.commands.extend(scene.commands.into_iter().map(|c| c.transformed(transform)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: Option<Arc<GlyphText>>) -> GlyphRunCommand {
        GlyphRunCommand {
            font_data: FontData::new(peniko::Blob::new(Arc::new(Vec::<u8>::new())), 0),
            font_size: 10.0,
            hint: false,
            normalized_coords: Vec::new(),
            embolden: Vec2::ZERO,
            style: Fill::NonZero.into(),
            brush: Paint::Solid(Color::BLACK),
            brush_alpha: 1.0,
            transform: Affine::IDENTITY,
            glyph_transform: None,
            glyphs: vec![Glyph { id: 1, x: 0.0, y: 0.0 }, Glyph { id: 2, x: 5.0, y: 0.0 }],
            text,
        }
    }

    fn text() -> Arc<GlyphText> {
        Arc::new(GlyphText::new("ffi!".into(), vec![0..3, 3..4], 2).unwrap())
    }

    #[test]
    fn a_ligature_glyph_shows_all_its_letters() {
        let text = text();
        assert_eq!((text.of(0), text.of(1), text.of(2)), (Some("ffi"), Some("!"), None));
    }

    #[test]
    fn glyph_text_must_fit_the_glyphs_and_the_text() {
        assert!(GlyphText::new("ab".into(), vec![Range { start: 0, end: 1 }], 2).is_none(), "one range per glyph");
        assert!(GlyphText::new("ab".into(), vec![0..1, 1..3], 2).is_none(), "within the text");
        assert!(GlyphText::new("é".into(), vec![Range { start: 0, end: 1 }], 1).is_none(), "on character boundaries");
        assert!(GlyphText::new("ab".into(), vec![Range { start: 1, end: 0 }, 1..2], 2).is_none(), "not reversed");
    }

    #[test]
    fn scenes_keep_the_text_through_append_and_replay() {
        let mut scene = Scene::new();
        scene.draw_glyph_run(run(Some(text())));
        let mut appended = Scene::new();
        appended.append_scene(scene.clone(), Affine::translate((3.0, 0.0)));
        let mut replayed = Scene::new();
        for command in scene.commands {
            command.replay(&mut replayed, Affine::scale(2.0));
        }
        for (scene, transform) in [(appended, Affine::translate((3.0, 0.0))), (replayed, Affine::scale(2.0))] {
            let [RenderCommand::GlyphRun(run)] = &scene.commands[..] else { panic!("{:?}", scene.commands) };
            assert_eq!((run.text.as_deref(), run.transform), (Some(&*text()), transform));
        }
    }

    #[test]
    fn a_scene_that_keeps_no_text_still_draws_the_glyphs() {
        struct Glyphs(Vec<u32>);
        impl PaintScene for Glyphs {
            fn reset(&mut self) {}
            fn push_layer(&mut self, _: Fill, _: impl Into<BlendMode>, _: f32, _: Affine, _: &impl Shape, _: Option<Arc<Filter>>, _: Option<Arc<Filter>>) {}
            fn push_clip_layer(&mut self, _: Fill, _: Affine, _: &impl Shape) {}
            fn pop_layer(&mut self) {}
            fn stroke<'a>(&mut self, _: &Stroke, _: Affine, _: impl Into<PaintRef<'a>>, _: Option<Affine>, _: &impl Shape) {}
            fn fill<'a>(&mut self, _: Fill, _: Affine, _: impl Into<PaintRef<'a>>, _: Option<Affine>, _: &impl Shape) {}
            fn draw_glyphs<'a, 's: 'a>(
                &'s mut self,
                _: &'a FontData,
                _: f32,
                _: bool,
                _: &'a [NormalizedCoord],
                _: Vec2,
                _: impl Into<StyleRef<'a>>,
                _: impl Into<PaintRef<'a>>,
                _: f32,
                _: Affine,
                _: Option<Affine>,
                glyphs: impl Iterator<Item = Glyph> + Clone,
            ) {
                self.0.extend(glyphs.map(|g| g.id));
            }
            fn draw_box_shadow(&mut self, _: Affine, _: Rect, _: Color, _: f64, _: f64) {}
        }
        let mut glyphs = Glyphs(Vec::new());
        glyphs.draw_glyph_run(run(Some(text())));
        assert_eq!(glyphs.0, [1, 2]);
    }
}
