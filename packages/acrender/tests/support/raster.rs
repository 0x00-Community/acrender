//! acrender: a scene as pixels, without a GPU: vello_cpu draws the shapes, and what it has no support for (filters
//! as a layer carries them) is done on the pixels of a layer drawn on its own. For the SVG judge, which compares
//! pictures; what the host shows is drawn by libacde.

use acde_scene::Picture as Filtered;
use acde_scene::{Filter, LayerCommand, Paint, PaintScene as _, RenderCommand, Scene};
use glifo::FontEmbolden;
use kurbo::{Affine, Diagonal2, Rect};
use peniko::{BlendMode, Color, Fill, ImageAlphaType, ImageData, ImageFormat, Style};
use vello_cpu::{Glyph, Image, ImageSource, PaintType, Pixmap, RenderContext};
use vello_cpu::{RasterizerSettings, Resources, TargetInit};

/// Straight RGBA8 pixels
#[derive(Clone, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    /// As shown on white
    pub fn on_white(mut self) -> Self {
        for px in self.rgba.as_chunks_mut::<4>().0 {
            let a = u32::from(px[3]);
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * a + 255 * (255 - a) + 127) / 255) as u8;
            }
            px[3] = 255;
        }
        self
    }
}

struct Pushed {
    /// the drawing the layer interrupted, and the layer, when its pixels are needed
    apart: Option<(RenderContext, LayerCommand)>,
}

struct Cpu {
    size: (u16, u16),
    ctx: RenderContext,
    resources: Resources,
    pushed: Vec<Pushed>,
}

pub fn rasterize(scene: &Scene, (width, height): (u32, u32)) -> Picture {
    let size = (width as u16, height as u16);
    let mut cpu = Cpu {
        size,
        ctx: RenderContext::new(size.0, size.1),
        resources: Resources::new(),
        pushed: Vec::new(),
    };
    for command in &scene.commands {
        cpu.draw(command);
    }
    assert!(cpu.pushed.is_empty(), "a layer is left open");
    let pixmap = cpu.pixels();
    Picture {
        width,
        height,
        rgba: pixmap.take_rgba8(ImageAlphaType::Alpha),
    }
}

impl Cpu {
    fn pixels(&mut self) -> Pixmap {
        let mut pixmap = Pixmap::new(self.size.0, self.size.1);
        let settings = RasterizerSettings {
            target_init: TargetInit::Clear(Color::TRANSPARENT),
            ..Default::default()
        };
        self.ctx.flush();
        self.ctx
            .render_with(&mut pixmap, &mut self.resources, settings);
        pixmap
    }

    fn paint(&mut self, brush: &Paint, transform: Option<Affine>, alpha: f32) {
        let paint: PaintType = match brush {
            Paint::Solid(color) => color.multiply_alpha(alpha).into(),
            Paint::Gradient(gradient) => gradient.clone().multiply_alpha(alpha).into(),
            Paint::Image(brush) => Image {
                image: ImageSource::from_peniko_image_data(&brush.image),
                sampler: brush.sampler.multiply_alpha(alpha),
            }
            .into(),
        };
        self.ctx.set_paint(paint);
        self.ctx
            .set_paint_transform(transform.unwrap_or(Affine::IDENTITY));
    }

    fn draw(&mut self, command: &RenderCommand) {
        match command {
            RenderCommand::PushLayer(c) => {
                let filtered = c.filter.as_ref().is_some_and(|f| !f.effects().is_empty());
                if filtered {
                    let inner = RenderContext::new(self.size.0, self.size.1);
                    let outer = std::mem::replace(&mut self.ctx, inner);
                    self.pushed.push(Pushed {
                        apart: Some((outer, c.clone())),
                    });
                } else {
                    self.push(c.fill, c.transform, &c.clip, Some(c.blend), c.alpha);
                    self.pushed.push(Pushed { apart: None });
                }
            }
            RenderCommand::PushClipLayer(c) => {
                self.push(c.fill, c.transform, &c.clip, None, 1.0);
                self.pushed.push(Pushed { apart: None });
            }
            RenderCommand::PopLayer => match self.pushed.pop().expect("a layer to pop").apart {
                None => self.ctx.pop_layer(),
                Some((outer, layer)) => {
                    let mut pixels = self.pixels();
                    self.ctx = outer;
                    if let Some(filter) = &layer.filter {
                        apply(&mut pixels, filter, layer.transform);
                    }
                    self.push(
                        layer.fill,
                        layer.transform,
                        &layer.clip,
                        Some(layer.blend),
                        layer.alpha,
                    );
                    self.ctx.set_transform(Affine::IDENTITY);
                    let image = ImageData {
                        data: pixels.data_as_u8_slice().to_vec().into(),
                        format: ImageFormat::Rgba8,
                        alpha_type: ImageAlphaType::AlphaPremultiplied,
                        width: self.size.0.into(),
                        height: self.size.1.into(),
                    };
                    self.paint(&Paint::Image(image.into()), None, 1.0);
                    self.ctx.set_fill_rule(Fill::NonZero);
                    self.ctx.fill_rect(&Rect::new(
                        0.0,
                        0.0,
                        self.size.0.into(),
                        self.size.1.into(),
                    ));
                    self.ctx.pop_layer();
                }
            },
            RenderCommand::Fill(c) => {
                self.ctx.set_transform(c.transform);
                self.ctx.set_fill_rule(c.fill);
                self.paint(&c.brush, c.brush_transform, 1.0);
                self.ctx.fill_path(&c.shape);
            }
            RenderCommand::Stroke(c) => {
                self.ctx.set_transform(c.transform);
                self.ctx.set_stroke(c.style.clone());
                self.paint(&c.brush, c.brush_transform, 1.0);
                self.ctx.stroke_path(&c.shape);
            }
            RenderCommand::GlyphRun(c) => {
                self.ctx.set_transform(c.transform);
                self.paint(&c.brush, None, c.brush_alpha);
                if let Style::Stroke(stroke) = &c.style {
                    self.ctx.set_stroke(stroke.clone());
                }
                let mut run = self
                    .ctx
                    .glyph_run(&mut self.resources, &c.font_data)
                    .font_size(c.font_size)
                    .hint(false)
                    .normalized_coords(bytemuck::cast_slice(&c.normalized_coords));
                if c.embolden != kurbo::Vec2::ZERO {
                    let amount = Diagonal2::new(c.embolden.x, c.embolden.y);
                    run = run.font_embolden(FontEmbolden::new(amount));
                }
                if let Some(t) = c.glyph_transform {
                    // Vello takes one of the font's coordinates, whose y axis points up
                    run = run.glyph_transform(Affine::FLIP_Y * t * Affine::FLIP_Y);
                }
                let glyphs = c.glyphs.iter().map(|g| Glyph {
                    id: g.id,
                    x: g.x,
                    y: g.y,
                });
                let drawn = match &c.style {
                    Style::Fill(_) => run.fill_glyphs(glyphs),
                    Style::Stroke(_) => run.stroke_glyphs(glyphs),
                };
                drawn.expect("the glyphs are drawn");
            }
            RenderCommand::BoxShadow(c) => {
                self.ctx.set_transform(c.transform);
                self.paint(&Paint::Solid(c.brush), None, 1.0);
                self.ctx
                    .fill_blurred_rounded_rect(&c.rect, c.radius as f32, c.std_dev as f32);
            }
        }
    }

    fn push(
        &mut self,
        fill: Fill,
        transform: Affine,
        clip: &kurbo::BezPath,
        blend: Option<BlendMode>,
        alpha: f32,
    ) {
        self.ctx.set_transform(transform);
        self.ctx.set_fill_rule(fill);
        self.ctx
            .push_layer(Some(clip), blend, Some(alpha), None, None);
    }
}

/// The effects of a layer on its pixels, in turn
fn apply(pixels: &mut Pixmap, filter: &Filter, transform: Affine) {
    let size = (pixels.width().into(), pixels.height().into());
    let premultiplied = ImageAlphaType::AlphaPremultiplied;
    let picture = Filtered::from_rgba8(pixels.data_as_u8_slice(), size, premultiplied);
    let mut picture = picture.expect("a pixmap is whole");
    let others = filter.others().map(|other| {
        let mut placed = Scene::new();
        placed.append_scene(Scene::clone(other), transform);
        let other = rasterize(&placed, size);
        Filtered::from_rgba8(&other.rgba, size, ImageAlphaType::Alpha).expect("a whole picture")
    });
    let others: Vec<Filtered> = others.collect();
    picture.apply(filter, transform, &others);
    let bytes = picture.to_premultiplied_rgba8();
    pixels.data_as_u8_slice_mut().copy_from_slice(&bytes);
    pixels.set_may_have_transparency(true);
}
