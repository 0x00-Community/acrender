//! acrender: a scene as pixels, without a GPU: vello_cpu draws the shapes, and what it has no support for (filters
//! as a layer carries them) is done here on the pixels of a layer drawn on its own. For the SVG judge, which compares
//! pictures; what the host shows is drawn by libacde.

use acde_scene::{Filter, FilterEffect, LayerCommand, Paint, RenderCommand, Scene};
use acde_scene::{light, of_light};
use glifo::FontEmbolden;
use kurbo::{Affine, Diagonal2, Rect, Vec2};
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

/// `source` blurred along the line `along`, whose length is the deviation
fn spread(source: &Plane, (w, h): (usize, usize), along: Vec2) -> Plane {
    let sigma = along.hypot();
    if sigma < 1e-3 {
        return source.clone();
    }
    // a px at a time along the axis it is nearer to, so that a line on the axis is of whole ones
    let step = along / along.x.abs().max(along.y.abs());
    let sigma = sigma / step.hypot();
    let reach = (sigma * 3.0).ceil() as i32;
    let raw = (-reach..=reach).map(|i| (-f64::from(i * i) / (2.0 * sigma * sigma)).exp());
    let raw: Vec<f64> = raw.collect();
    let sum: f64 = raw.iter().sum();
    let at = |x: i64, y: i64| match x >= 0 && y >= 0 && x < w as i64 && y < h as i64 {
        true => source[y as usize * w + x as usize],
        false => [0.0; 4],
    };
    let mut out = vec![[0.0; 4]; w * h];
    for (k, weight) in raw.iter().enumerate() {
        let to = step * (k as f64 - f64::from(reach));
        let (left, top) = (to.x.floor(), to.y.floor());
        let (fx, fy) = (to.x - left, to.y - top);
        let near = [
            (0, 0, (1.0 - fx) * (1.0 - fy)),
            (1, 0, fx * (1.0 - fy)),
            (0, 1, (1.0 - fx) * fy),
            (1, 1, fx * fy),
        ];
        for (dx, dy, share) in near.into_iter().filter(|(.., share)| *share > 0.0) {
            let weight = (weight / sum * share) as f32;
            for y in 0..h {
                for x in 0..w {
                    let px = at(x as i64 + left as i64 + dx, y as i64 + top as i64 + dy);
                    let sum = &mut out[y * w + x];
                    (0..4).for_each(|c| sum[c] += px[c] * weight);
                }
            }
        }
    }
    out
}

/// `source` blurred by `sigma` along the axes of `transform`
fn blurred(source: &Plane, size: (usize, usize), transform: Affine, sigma: (f64, f64)) -> Plane {
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let (mut x, mut y) = (Vec2::new(a, b) * sigma.0, Vec2::new(c, d) * sigma.1);
    // the same along any two lines at right angles
    if (x.hypot() - y.hypot()).abs() < 1e-6 && x.dot(y).abs() < 1e-6 {
        (x, y) = (Vec2::new(x.hypot(), 0.0), Vec2::new(0.0, y.hypot()));
    }
    spread(&spread(source, size, x), size, y)
}

/// The colour components of premultiplied pixels made something else of
fn recolored(plane: &mut Plane, of: impl Fn([f32; 4]) -> [f32; 4]) {
    for px in plane {
        let a = px[3];
        let straight = match a > 0.0 {
            true => [px[0] / a, px[1] / a, px[2] / a, a],
            false => [0.0; 4],
        };
        let [r, g, b, a] = of(straight);
        *px = [r * a, g * a, b * a, a];
    }
}

fn each(of: fn(f32) -> f32) -> impl Fn([f32; 4]) -> [f32; 4] {
    move |[r, g, b, a]| [of(r), of(g), of(b), a]
}

fn multiplied(m: &[f32; 20], c: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|r| {
        let m = &m[r * 5..r * 5 + 5];
        let sum: f32 = (0..4).map(|i| m[i] * c[i]).sum();
        (sum + m[4]).clamp(0.0, 1.0)
    })
}

/// The effects of a layer on its pixels, in turn
fn apply(pixels: &mut Pixmap, filter: &Filter, transform: Affine) {
    let size = (pixels.width() as usize, pixels.height() as usize);
    let [a, b, c, d, _, _] = transform.as_coeffs();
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
                plane = blurred(&plane, size, transform, (s, s));
            }
            FilterEffect::DropShadow(shadow) => {
                let s = f64::from(shadow.std_deviation);
                let soft = blurred(&plane, size, transform, (s, s));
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
            FilterEffect::ColorMatrix(m) => recolored(&mut plane, |c| multiplied(&m.0, c)),
            FilterEffect::LinearColorMatrix(m) => recolored(&mut plane, |c| {
                each(of_light)(multiplied(&m.0, each(light)(c)))
            }),
            FilterEffect::AxisBlur(blur) => {
                let sigma = (f64::from(blur.x), f64::from(blur.y));
                if blur.linear {
                    recolored(&mut plane, each(light));
                }
                plane = blurred(&plane, size, transform, sigma);
                if blur.linear {
                    recolored(&mut plane, each(of_light));
                }
            }
            FilterEffect::Transfer(transfer) => recolored(&mut plane, |c| {
                std::array::from_fn(|i| {
                    let at = c[i].clamp(0.0, 1.0) * 255.0;
                    let table = &transfer.tables[i];
                    let [a, b] = [at.floor(), at.ceil()].map(|at| f32::from(table[at as usize]));
                    (a + (b - a) * at.fract()) / 255.0
                })
            }),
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
