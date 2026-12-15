//! acrender: a usvg tree painted into acde-scene's [`PaintScene`]. This was anyrender_svg 0.15 (Apache-2.0 OR MIT, the Vello
//! authors); it moved here with the scene type when anyrender went (acde-scene owns the scene now).
//!
//! Missing, as before: masks, filter effects, group backgrounds; clip paths with more than one path. An unsupported node
//! is drawn as a half-transparent red box.

use std::sync::{Arc, Mutex, Weak};

use acde_scene::{Paint, PaintScene};
use kurbo::{Affine, BezPath, Cap, Join, Point, Rect, Shape, Stroke};
use peniko::color::{DynamicColor, palette};
use peniko::{
    BlendMode, Color, ColorStop, Compose, Extend, Fill, Gradient, ImageAlphaType, ImageBrush,
    ImageData, ImageFormat, ImageQuality, Mix,
};

/// Paints one tree.
pub(crate) struct SvgPainter<'s, S: PaintScene> {
    scene: &'s mut S,
    /// acrender: shared with the painters of pattern tiles in the tree
    patterns: &'s mut Patterns,
    /// acrender: how many pattern tiles this painter is inside (see [`MAX_PATTERN_DEPTH`])
    depth: u8,
}

/// acrender: patterns painted inside pattern tiles at most this deep (usvg drops self-references, not long chains)
const MAX_PATTERN_DEPTH: u8 = 8;

/// acrender: what painting the patterns of one tree shares: each pattern's tile, recorded at its first use and keyed by
/// the pattern's address in the tree, and the work tiles may still be replayed with
struct Patterns {
    tiles: std::collections::HashMap<usize, std::rc::Rc<acde_scene::Scene>>,
    budget: crate::tiles::Budget,
}

/// usvg's values as kurbo / peniko ones (both sides are foreign types, so not `From`).
struct Usvg;

impl Usvg {
    fn affine(t: &usvg::Transform) -> Affine {
        Affine::new([t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f64::from))
    }

    fn fill(rule: usvg::FillRule) -> Fill {
        match rule {
            usvg::FillRule::NonZero => Fill::NonZero,
            usvg::FillRule::EvenOdd => Fill::EvenOdd,
        }
    }

    /// acrender: `plus-lighter` (usvg 0.50) is a compositing operator, the rest are mix modes
    fn blend(mode: usvg::BlendMode) -> BlendMode {
        let mix = match mode {
            usvg::BlendMode::PlusLighter => {
                return BlendMode {
                    mix: Mix::Normal,
                    compose: Compose::PlusLighter,
                };
            }
            other => Self::mix(other),
        };
        BlendMode {
            mix,
            compose: Compose::SrcOver,
        }
    }

    fn mix(mode: usvg::BlendMode) -> Mix {
        use usvg::BlendMode as B;
        match mode {
            B::Normal | B::PlusLighter => Mix::Normal,
            B::Multiply => Mix::Multiply,
            B::Screen => Mix::Screen,
            B::Overlay => Mix::Overlay,
            B::Darken => Mix::Darken,
            B::Lighten => Mix::Lighten,
            B::ColorDodge => Mix::ColorDodge,
            B::ColorBurn => Mix::ColorBurn,
            B::HardLight => Mix::HardLight,
            B::SoftLight => Mix::SoftLight,
            B::Difference => Mix::Difference,
            B::Exclusion => Mix::Exclusion,
            B::Hue => Mix::Hue,
            B::Saturation => Mix::Saturation,
            B::Color => Mix::Color,
            B::Luminosity => Mix::Luminosity,
        }
    }

    fn extend(spread: usvg::SpreadMethod) -> Extend {
        match spread {
            usvg::SpreadMethod::Pad => Extend::Pad,
            usvg::SpreadMethod::Reflect => Extend::Reflect,
            usvg::SpreadMethod::Repeat => Extend::Repeat,
        }
    }

    fn stroke(stroke: &usvg::Stroke) -> Stroke {
        let cap = match stroke.linecap() {
            usvg::LineCap::Butt => Cap::Butt,
            usvg::LineCap::Round => Cap::Round,
            usvg::LineCap::Square => Cap::Square,
        };
        let join = match stroke.linejoin() {
            usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => Join::Miter,
            usvg::LineJoin::Round => Join::Round,
            usvg::LineJoin::Bevel => Join::Bevel,
        };
        let out = Stroke::new(f64::from(stroke.width().get()))
            .with_caps(cap)
            .with_join(join)
            .with_miter_limit(f64::from(stroke.miterlimit().get()));
        match stroke.dasharray() {
            Some(dashes) => out.with_dashes(
                f64::from(stroke.dashoffset()),
                dashes.iter().map(|d| f64::from(*d)),
            ),
            None => out,
        }
    }

    /// SVG paths reopen at the last move-to after a close; `BezPath` needs that move-to spelled out.
    fn path(path: &usvg::Path) -> BezPath {
        use usvg::tiny_skia_path::PathSegment as Seg;
        let point = |p: usvg::tiny_skia_path::Point| Point::new(f64::from(p.x), f64::from(p.y));
        let mut out = BezPath::new();
        let (mut closed, mut start) = (false, Point::ZERO);
        for segment in path.data().segments() {
            if !matches!(segment, Seg::Close) && std::mem::take(&mut closed) {
                out.move_to(start);
            }
            match segment {
                Seg::MoveTo(p) => {
                    start = point(p);
                    out.move_to(start);
                }
                Seg::LineTo(p) => out.line_to(point(p)),
                Seg::QuadTo(p1, p2) => out.quad_to(point(p1), point(p2)),
                Seg::CubicTo(p1, p2, p3) => out.curve_to(point(p1), point(p2), point(p3)),
                Seg::Close => {
                    closed = true;
                    out.close_path();
                }
            }
        }
        out
    }

    fn stops(stops: &[usvg::Stop], opacity: usvg::Opacity) -> Vec<ColorStop> {
        let color = |s: &usvg::Stop| {
            Color::from_rgba8(
                s.color().red,
                s.color().green,
                s.color().blue,
                (s.opacity() * opacity).to_u8(),
            )
        };
        stops
            .iter()
            .map(|s| ColorStop {
                offset: s.offset().get(),
                color: DynamicColor::from_alpha_color(color(s)),
            })
            .collect()
    }

    /// The paint and its transform; `None` for patterns.
    fn paint(paint: &usvg::Paint, opacity: usvg::Opacity) -> Option<(Paint, Affine)> {
        Some(match paint {
            usvg::Paint::Color(c) => (
                Paint::Solid(Color::from_rgba8(c.red, c.green, c.blue, opacity.to_u8())),
                Affine::IDENTITY,
            ),
            usvg::Paint::LinearGradient(g) => {
                let (start, end) = (
                    Point::new(f64::from(g.x1()), f64::from(g.y1())),
                    Point::new(f64::from(g.x2()), f64::from(g.y2())),
                );
                let gradient = Gradient::new_linear(start, end)
                    .with_stops(Self::stops(g.stops(), opacity).as_slice())
                    .with_extend(Self::extend(g.spread_method()));
                (Paint::Gradient(gradient), Self::affine(&g.transform()))
            }
            usvg::Paint::RadialGradient(g) => {
                let (focus, center) = (
                    Point::new(f64::from(g.fx()), f64::from(g.fy())),
                    Point::new(f64::from(g.cx()), f64::from(g.cy())),
                );
                let gradient =
                    Gradient::new_two_point_radial(focus, g.fr().get(), center, g.r().get())
                        .with_stops(Self::stops(g.stops(), opacity).as_slice())
                        .with_extend(Self::extend(g.spread_method()));
                (Paint::Gradient(gradient), Self::affine(&g.transform()))
            }
            usvg::Paint::Pattern(_) => return None,
        })
    }

    /// A raster image embedded in the SVG, decoded to RGBA8.
    /// acrender: drawn by its colour profile, through the decode `<img>` uses (see [`decoded`]).
    fn image(kind: &usvg::ImageKind, rendering: usvg::ImageRendering) -> Option<ImageBrush> {
        let raster = decoded(kind)?;
        let quality = match rendering {
            usvg::ImageRendering::HighQuality => ImageQuality::High,
            usvg::ImageRendering::OptimizeQuality | usvg::ImageRendering::Smooth => {
                ImageQuality::Medium
            }
            usvg::ImageRendering::OptimizeSpeed
            | usvg::ImageRendering::CrispEdges
            | usvg::ImageRendering::Pixelated => ImageQuality::Low,
        };
        Some(
            ImageBrush::new(ImageData {
                data: raster.data,
                format: ImageFormat::Rgba8,
                alpha_type: ImageAlphaType::Alpha,
                width: raster.width,
                height: raster.height,
            })
            .with_quality(quality),
        )
    }
}

/// acrender: the raster an SVG `<image>` holds, decoded by [`acdom::decode_raster`] (its colour profile: sRGB pixels, and
/// Display P3 ones noted for a wide host when some lie outside sRGB). Decoded once while the tree holding its bytes
/// lives, so every paint draws the same pixels.
fn decoded(kind: &usvg::ImageKind) -> Option<acdom::node::RasterImageData> {
    type Kept = Vec<(Weak<Vec<u8>>, acdom::node::RasterImageData)>;
    static DECODED: Mutex<Kept> = Mutex::new(Vec::new());
    let bytes = match kind {
        usvg::ImageKind::JPEG(d)
        | usvg::ImageKind::PNG(d)
        | usvg::ImageKind::GIF(d)
        | usvg::ImageKind::WEBP(d) => d,
        usvg::ImageKind::SVG(_) => return None,
    };
    let mut kept = DECODED.lock().unwrap_or_else(|e| e.into_inner());
    kept.retain(|(held, _)| held.strong_count() > 0);
    if let Some((_, raster)) = kept
        .iter()
        .find(|(held, _)| std::ptr::eq(held.as_ptr(), Arc::as_ptr(bytes)))
    {
        return Some(raster.clone());
    }
    let raster = acdom::decode_raster(bytes).ok()?;
    kept.push((Arc::downgrade(bytes), raster.clone()));
    Some(raster)
}

/// acrender: whether some raster `<image>` in `tree` (nested SVG images included) holds colours outside sRGB.
pub fn svg_is_wide(tree: &usvg::Tree) -> bool {
    fn group(g: &usvg::Group) -> bool {
        g.children().iter().any(|node| match node {
            usvg::Node::Group(g) => group(g),
            usvg::Node::Image(image) => match image.kind() {
                usvg::ImageKind::SVG(tree) => group(tree.root()),
                kind => decoded(kind).is_some_and(|raster| raster.display_p3.is_some()),
            },
            _ => false,
        })
    }
    group(tree.root())
}

impl<'s, S: PaintScene> SvgPainter<'s, S> {
    /// Paints `tree` into `scene` under `transform`.
    /// acrender: every node is placed by its transform relative to its parent group, as resvg does: usvg leaves the
    /// `abs_transform` of nodes under the groups it adds afterwards (pattern units and viewBox, COLR glyphs) without
    /// those groups' transforms, and the content of a pattern, mask or clip path is relative to its own root.
    pub(crate) fn draw(scene: &'s mut S, tree: &usvg::Tree, transform: Affine) {
        let root = tree.root();
        let mut patterns = Patterns {
            tiles: Default::default(),
            budget: crate::tiles::Budget::new(),
        };
        SvgPainter {
            scene,
            patterns: &mut patterns,
            depth: 0,
        }
        .group(root, transform * Usvg::affine(&root.transform()));
    }

    /// Paints the children of `group`; `at` maps the group's user space (its own transform included) to the canvas.
    fn group(&mut self, group: &usvg::Group, at: Affine) {
        for node in group.children() {
            match node {
                usvg::Node::Group(g) => self.layered(g, at * Usvg::affine(&g.transform())),
                usvg::Node::Path(path) if path.is_visible() => {
                    let shape = Usvg::path(path);
                    match path.paint_order() {
                        usvg::PaintOrder::FillAndStroke => {
                            self.fill(path, at, &shape, node);
                            self.stroke(path, at, &shape, node);
                        }
                        usvg::PaintOrder::StrokeAndFill => {
                            self.stroke(path, at, &shape, node);
                            self.fill(path, at, &shape, node);
                        }
                    }
                }
                usvg::Node::Image(img) if img.is_visible() => match img.kind() {
                    usvg::ImageKind::SVG(svg) => {
                        self.group(svg.root(), at * Usvg::affine(&svg.root().transform()))
                    }
                    kind => match Usvg::image(kind, img.rendering_mode()) {
                        Some(image) => self.scene.draw_image(image.as_ref(), at),
                        None => self.unsupported(node, at),
                    },
                },
                usvg::Node::Text(text) => {
                    let flat = text.flattened();
                    self.group(flat, at * Usvg::affine(&flat.transform()));
                }
                usvg::Node::Path(_) | usvg::Node::Image(_) => {}
            }
        }
    }

    /// A group, in a layer when it clips (a single-path clip-path) or blends / is translucent; `at` is the group's
    /// transform on the canvas.
    /// acrender: a mask that is one solid, unstroked path is that path as a clip, at the alpha its fill gives the mask
    /// (alpha masks: the fill's opacity; luminance masks: the color's luminance times that): the usual icon export
    /// (`<mask style="mask-type:alpha"><path fill="#000" .../></mask>`). Any other mask clips to its region only;
    /// vello takes no mask layers.
    fn mask_clips(&mut self, g: &usvg::Group, at: Affine) -> usize {
        let Some(mask) = g.mask() else { return 0 };
        let r = mask.rect();
        let region = Rect::new(
            f64::from(r.left()),
            f64::from(r.top()),
            f64::from(r.right()),
            f64::from(r.bottom()),
        );
        self.scene.push_clip_layer(Fill::NonZero, at, &region);
        let [usvg::Node::Path(path)] = mask.root().children() else {
            return 1;
        };
        let alpha = path
            .fill()
            .filter(|_| path.stroke().is_none() && mask.mask().is_none())
            .and_then(|f| {
                let usvg::Paint::Color(c) = f.paint() else {
                    return None;
                };
                let coverage = match mask.kind() {
                    usvg::MaskType::Alpha => 1.0,
                    usvg::MaskType::Luminance => {
                        (0.2125 * f32::from(c.red)
                            + 0.7154 * f32::from(c.green)
                            + 0.0721 * f32::from(c.blue))
                            / 255.0
                    }
                };
                Some(coverage * f.opacity().get())
            });
        let Some(alpha) = alpha else { return 1 };
        let fill = path.fill().map_or(Fill::NonZero, |f| Usvg::fill(f.rule()));
        let at = at * Usvg::affine(&path.abs_transform());
        self.scene.push_layer(
            fill,
            BlendMode::default(),
            alpha,
            at,
            &Usvg::path(path),
            None,
            None,
        );
        2
    }

    /// acrender: a group's filters as the compositor's effects, in its user space (the layer's transform scales them):
    /// Gaussian blur, drop shadow and color matrices chained from SourceGraphic, with Figma's no-op prefix (a
    /// transparent feFlood and SourceGraphic feBlend-ed over it) let through. None for anything else (drawn unfiltered).
    fn filter(g: &usvg::Group) -> Option<(std::sync::Arc<acde_scene::Filter>, Rect)> {
        use acde_scene::{ColorMatrix, DropShadow, FilterEffect, GaussianBlur};
        use usvg::filter::{ColorMatrixKind, Input, Kind};
        let mut effects: Vec<FilterEffect> = Vec::new();
        let mut region: Option<Rect> = None;
        for filter in g.filters() {
            let r = filter.rect();
            let rect = Rect::new(
                f64::from(r.left()),
                f64::from(r.top()),
                f64::from(r.right()),
                f64::from(r.bottom()),
            );
            region = Some(region.map_or(rect, |all| all.union(rect)));
            let mut chain: Option<&str> = None;
            let mut transparent: Vec<&str> = Vec::new();
            let on_chain = |input: &Input, chain: Option<&str>| match input {
                Input::SourceGraphic => chain.is_none(),
                Input::Reference(name) => chain == Some(name.as_str()),
                Input::SourceAlpha => false,
            };
            for primitive in filter.primitives() {
                let effect: Option<FilterEffect> = match primitive.kind() {
                    Kind::Flood(f) if f.opacity().get() <= 0.0 => {
                        transparent.push(primitive.result());
                        continue;
                    }
                    Kind::Blend(b)
                        if b.mode() == usvg::BlendMode::Normal
                            && on_chain(b.input1(), chain)
                            && matches!(b.input2(), Input::Reference(name) if transparent.contains(&name.as_str())) =>
                    {
                        None
                    }
                    Kind::GaussianBlur(b)
                        if on_chain(b.input(), chain) && b.std_dev_x() == b.std_dev_y() =>
                    {
                        Some(
                            GaussianBlur {
                                std_deviation: b.std_dev_x().get(),
                            }
                            .into(),
                        )
                    }
                    Kind::DropShadow(d)
                        if on_chain(d.input(), chain) && d.std_dev_x() == d.std_dev_y() =>
                    {
                        let c = d.color();
                        let color = Color::from_rgba8(
                            c.red,
                            c.green,
                            c.blue,
                            (d.opacity().get() * 255.0).round() as u8,
                        );
                        Some(
                            DropShadow {
                                dx: d.dx(),
                                dy: d.dy(),
                                std_deviation: d.std_dev_x().get(),
                                color,
                            }
                            .into(),
                        )
                    }
                    Kind::ColorMatrix(m) if on_chain(m.input(), chain) => Some(match m.kind() {
                        ColorMatrixKind::Matrix(values) => {
                            ColorMatrix(values.as_slice().try_into().ok()?).into()
                        }
                        ColorMatrixKind::Saturate(amount) => {
                            ColorMatrix::saturate(amount.get()).into()
                        }
                        ColorMatrixKind::HueRotate(degrees) => {
                            ColorMatrix::hue_rotate(degrees.to_radians()).into()
                        }
                        ColorMatrixKind::LuminanceToAlpha => return None,
                    }),
                    _ => return None,
                };
                effects.extend(effect);
                chain = Some(primitive.result());
            }
        }
        let region = region?;
        (!effects.is_empty()).then(|| (std::sync::Arc::new(effects.into_iter().collect()), region))
    }

    fn layered(&mut self, g: &usvg::Group, at: Affine) {
        let masks = self.mask_clips(g, at);
        let filter = Self::filter(g);
        if let Some((filter, region)) = &filter {
            self.scene.push_layer(
                Fill::NonZero,
                BlendMode::default(),
                1.0,
                at,
                region,
                Some(filter.clone()),
                None,
            );
        }
        self.layered_plain(g, at);
        if filter.is_some() {
            self.scene.pop_layer();
        }
        for _ in 0..masks {
            self.scene.pop_layer();
        }
    }

    fn layered_plain(&mut self, g: &usvg::Group, at: Affine) {
        let (alpha, blend) = (g.opacity().get(), Usvg::blend(g.blend_mode()));
        let layer = match g
            .clip_path()
            .and_then(|clip| clip.root().children().first())
        {
            Some(usvg::Node::Path(clip)) => {
                let fill = clip.fill().map_or(Fill::NonZero, |f| Usvg::fill(f.rule()));
                self.scene
                    .push_layer(fill, blend, alpha, at, &Usvg::path(clip), None, None);
                true
            }
            _ if blend.mix != Mix::Normal || blend.compose != Compose::SrcOver || alpha < 1.0 => {
                // the layer's bounding box on the canvas, outset by 2 px like resvg so edge anti-aliasing is not cut
                // acrender: an empty group (usvg 0.50 has no layer box for it) paints nothing
                let Some(b) = g.layer_bounding_box() else {
                    return;
                };
                let rect = Rect::from_origin_size(
                    (f64::from(b.x()), f64::from(b.y())),
                    (f64::from(b.width()), f64::from(b.height())),
                );
                let rect = at.transform_rect_bbox(rect).inflate(2.0, 2.0);
                self.scene.push_layer(
                    Fill::NonZero,
                    blend,
                    alpha,
                    Affine::IDENTITY,
                    &rect,
                    None,
                    None,
                );
                true
            }
            _ => false,
        };
        self.group(g, at);
        if layer {
            self.scene.pop_layer();
        }
    }

    fn fill(&mut self, path: &usvg::Path, at: Affine, shape: &BezPath, node: &usvg::Node) {
        let Some(fill) = path.fill() else { return };
        if let usvg::Paint::Pattern(pattern) = fill.paint() {
            return self.pattern(pattern, fill.opacity(), at, Usvg::fill(fill.rule()), shape);
        }
        match Usvg::paint(fill.paint(), fill.opacity()) {
            Some((paint, paint_at)) => {
                self.scene
                    .fill(Usvg::fill(fill.rule()), at, &paint, Some(paint_at), shape)
            }
            None => self.unsupported(node, at),
        }
    }

    fn stroke(&mut self, path: &usvg::Path, at: Affine, shape: &BezPath, node: &usvg::Node) {
        let Some(stroke) = path.stroke() else { return };
        if let usvg::Paint::Pattern(pattern) = stroke.paint() {
            let outline = kurbo::stroke(
                shape.iter(),
                &Usvg::stroke(stroke),
                &kurbo::StrokeOpts::default(),
                acde_scene::Scene::TOLERANCE,
            );
            return self.pattern(pattern, stroke.opacity(), at, Fill::NonZero, &outline);
        }
        match Usvg::paint(stroke.paint(), stroke.opacity()) {
            Some((paint, paint_at)) => {
                self.scene
                    .stroke(&Usvg::stroke(stroke), at, &paint, Some(paint_at), shape)
            }
            None => self.unsupported(node, at),
        }
    }

    /// acrender: `area` (a fill, or a stroke's outline, in the space `at` maps to the canvas) painted with a pattern
    /// (SVG 2 §14.3): the tile's content, recorded once per tree and clipped to the tile, is replayed at every tile
    /// position that meets the area, within the area and at the paint's opacity. usvg has resolved the units by now:
    /// `rect` is the tile in the pattern's space (the area's space under `patternTransform`), and the content's own
    /// transforms (`patternContentUnits`, `viewBox`) are groups in its root, the tile's top left corner at the
    /// content's origin. The replays are paid from the tree's budget before they are made.
    fn pattern(
        &mut self,
        pattern: &std::sync::Arc<usvg::Pattern>,
        opacity: usvg::Opacity,
        at: Affine,
        rule: Fill,
        area: &BezPath,
    ) {
        let to_area = Usvg::affine(&pattern.transform());
        if to_area.determinant().abs() < f64::EPSILON {
            return;
        }
        let r = pattern.rect();
        let (x, y, w, h) = (
            f64::from(r.x()),
            f64::from(r.y()),
            f64::from(r.width()),
            f64::from(r.height()),
        );
        let reach = (to_area.inverse() * area.clone()).bounding_box();
        let (Some((column, columns)), Some((row, rows))) = (
            crate::tiles::span(x, w, reach.x0, reach.x1),
            crate::tiles::span(y, h, reach.y0, reach.y1),
        ) else {
            return;
        };
        let Some(tile) = self.pattern_tile(pattern, w, h) else {
            return;
        };
        if !self
            .patterns
            .budget
            .spend("SVG pattern", columns.saturating_mul(rows), &tile)
        {
            return;
        }
        self.scene.push_layer(
            rule,
            BlendMode::default(),
            opacity.get(),
            at,
            area,
            None,
            None,
        );
        let space = at * to_area;
        for j in 0..rows {
            for i in 0..columns {
                let offset = (
                    x + (column + i as i64) as f64 * w,
                    y + (row + j as i64) as f64 * h,
                );
                let placed = space * Affine::translate(offset);
                if !Self::paintable(placed) {
                    continue;
                }
                self.scene
                    .append_scene(acde_scene::Scene::clone(&tile), placed);
            }
        }
        self.scene.pop_layer();
    }

    /// acrender: whether a pattern tile placed by `placed` can be drawn: a tile of extreme geometry (offsets near
    /// f64's range) lands at non-finite or astronomically far coordinates, which overflow in f32 when flattened
    fn paintable(placed: Affine) -> bool {
        const FAR: f64 = 1e12;
        let coeffs = placed.as_coeffs();
        coeffs.iter().all(|c| c.is_finite()) && coeffs[4].abs() < FAR && coeffs[5].abs() < FAR
    }

    /// acrender: the tile of `pattern` (`w` x `h`), recorded at its first use in the tree; none for a pattern deeper
    /// than [`MAX_PATTERN_DEPTH`] in pattern tiles
    fn pattern_tile(
        &mut self,
        pattern: &std::sync::Arc<usvg::Pattern>,
        w: f64,
        h: f64,
    ) -> Option<std::rc::Rc<acde_scene::Scene>> {
        let key = std::sync::Arc::as_ptr(pattern) as usize;
        if let Some(known) = self.patterns.tiles.get(&key) {
            return Some(known.clone());
        }
        if self.depth >= MAX_PATTERN_DEPTH {
            return None;
        }
        let mut tile = acde_scene::Scene::new();
        tile.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &Rect::new(0.0, 0.0, w, h));
        let root = pattern.root();
        let mut painter = SvgPainter {
            scene: &mut tile,
            patterns: &mut *self.patterns,
            depth: self.depth + 1,
        };
        painter.group(root, Usvg::affine(&root.transform()));
        tile.pop_layer();
        let tile = std::rc::Rc::new(tile);
        self.patterns.tiles.insert(key, tile.clone());
        Some(tile)
    }

    fn unsupported(&mut self, node: &usvg::Node, at: Affine) {
        let Some(b) = node.bounding_box() else { return };
        let rect = Rect::new(
            f64::from(b.left()),
            f64::from(b.top()),
            f64::from(b.right()),
            f64::from(b.bottom()),
        );
        self.scene.fill(
            Fill::NonZero,
            at,
            palette::css::RED.multiply_alpha(0.5),
            None,
            &rect,
        );
    }
}
