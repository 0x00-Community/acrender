//! acrender: a scene as pixels, without a GPU: vello_cpu draws the shapes, and what it has no support for (filters
//! as a layer carries them) is done here on the pixels of a layer drawn on its own. For the SVG judge, which compares
//! pictures; what the host shows is drawn by libacde.

use acde_scene::{Filter, FilterEffect, LayerCommand, Paint, RenderCommand, Scene};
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

type Plane = Vec<[f32; 4]>;

fn blurred(source: &Plane, (w, h): (usize, usize), sigma: (f64, f64)) -> Plane {
    let kernel = |sigma: f64| -> Vec<f32> {
        if sigma <= 0.0 {
            return vec![1.0];
        }
        let reach = (sigma * 3.0).ceil() as i32;
        let raw: Vec<f64> = (-reach..=reach)
            .map(|x| (-f64::from(x * x) / (2.0 * sigma * sigma)).exp())
            .collect();
        let sum: f64 = raw.iter().sum();
        raw.iter().map(|v| (v / sum) as f32).collect()
    };
    let pass = |source: &Plane, kernel: &[f32], across: bool| -> Plane {
        let reach = (kernel.len() / 2) as i64;
        let mut out = vec![[0.0; 4]; w * h];
        for y in 0..h {
            for x in 0..w {
                let sum = &mut out[y * w + x];
                for (k, weight) in kernel.iter().enumerate() {
                    let d = k as i64 - reach;
                    let (sx, sy) = match across {
                        true => (x as i64 + d, y as i64),
                        false => (x as i64, y as i64 + d),
                    };
                    if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                        continue;
                    }
                    let px = source[sy as usize * w + sx as usize];
                    for c in 0..4 {
                        sum[c] += px[c] * weight;
                    }
                }
            }
        }
        out
    };
    let across = pass(source, &kernel(sigma.0), true);
    pass(&across, &kernel(sigma.1), false)
}

/// The effects of a layer on its pixels, in turn
fn apply(pixels: &mut Pixmap, filter: &Filter, transform: Affine) {
    let size = (pixels.width() as usize, pixels.height() as usize);
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let scale = (a.hypot(b), c.hypot(d));
    let mut plane: Plane = pixels
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px.map(|c| f32::from(c) / 255.0))
        .collect();
    for effect in filter.effects() {
        match effect {
            FilterEffect::GaussianBlur(blur) => {
                let s = f64::from(blur.std_deviation);
                plane = blurred(&plane, size, (s * scale.0, s * scale.1));
            }
            FilterEffect::DropShadow(shadow) => {
                let s = f64::from(shadow.std_deviation);
                let soft = blurred(&plane, size, (s * scale.0, s * scale.1));
                let (dx, dy) = (f64::from(shadow.dx), f64::from(shadow.dy));
                let (ox, oy) = (
                    (a * dx + c * dy).round() as i64,
                    (b * dx + d * dy).round() as i64,
                );
                let [r, g, bl, alpha] = shadow.color.components;
                let under = |x: usize, y: usize| {
                    let (sx, sy) = (x as i64 - ox, y as i64 - oy);
                    let inside = sx >= 0 && sy >= 0 && sx < size.0 as i64 && sy < size.1 as i64;
                    match inside {
                        true => soft[sy as usize * size.0 + sx as usize][3] * alpha,
                        false => 0.0,
                    }
                };
                for y in 0..size.1 {
                    for x in 0..size.0 {
                        let k = under(x, y);
                        let px = &mut plane[y * size.0 + x];
                        let keep = 1.0 - px[3];
                        for (c, s) in px.iter_mut().zip([r * k, g * k, bl * k, k]) {
                            *c += s * keep;
                        }
                    }
                }
            }
            FilterEffect::ColorMatrix(m) => {
                for px in &mut plane {
                    let a = px[3];
                    let straight = match a > 0.0 {
                        true => [px[0] / a, px[1] / a, px[2] / a, a],
                        false => [0.0; 4],
                    };
                    let row = |r: usize| {
                        let m = &m.0[r * 5..r * 5 + 5];
                        let sum: f32 = (0..4).map(|c| m[c] * straight[c]).sum();
                        (sum + m[4]).clamp(0.0, 1.0)
                    };
                    let a = row(3);
                    *px = [row(0) * a, row(1) * a, row(2) * a, a];
                }
            }
        }
    }
    for (out, px) in pixels
        .data_as_u8_slice_mut()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(&plane)
    {
        *out = px.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    }
    pixels.set_may_have_transparency(true);
}
