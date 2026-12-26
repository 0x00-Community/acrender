//! acrender: what is painted in a box, as it is seen when the box is turned in space (see acdom
//! `layout::space`)
//!
//! A scene knows parallelograms, not perspective. Outlines are put where they are seen point by
//! point; what fills them, and the glyphs of text, are drawn in pieces so small that a
//! parallelogram is as good.

use acde_scene::{
    BoxShadowCommand, ClipCommand, FillCommand, Glyph, GlyphRunCommand, GlyphText, LayerCommand,
    Paint, RenderCommand, StrokeCommand,
};
use acdom::{Homography, clip_polygon};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, StrokeOpts};
use peniko::Fill;

/// How far (device px) a line may be from the curve it stands for
const FLAT: f64 = 0.1;
/// How far (device px) a point of a piece may be from where it is seen
const CLOSE: f64 = 0.35;
/// The same for a glyph, against the ones around it
const CLOSE_GLYPHS: f64 = 0.1;
/// How far (device px) around the area that shows is drawn too
pub(crate) const AROUND: f64 = 512.0;
/// What the renderers can tell apart
const LARGEST: Rect = Rect::new(-32000.0, -32000.0, 32000.0, 32000.0);
/// A piece this small (device px) is not cut up any further
const SMALLEST: f64 = 4.0;
/// Nor are they when there are so many
const MOST_TILES: usize = 4096;

/// `commands` as they are seen through `seen`; what is out of `area` is left out
pub(crate) fn project(
    commands: &[RenderCommand],
    seen: &Homography,
    area: Rect,
) -> Vec<RenderCommand> {
    // (a blur spreads what is around it, and the outlines of what is close to the eye go on and
    // on)
    let area = area.inflate(AROUND, AROUND).intersect(LARGEST);
    let mut out = Vec::with_capacity(commands.len());
    for command in commands {
        match command {
            RenderCommand::PopLayer => out.push(RenderCommand::PopLayer),
            RenderCommand::PushLayer(layer) => {
                out.push(RenderCommand::PushLayer(push(layer, seen, area)))
            }
            RenderCommand::PushClipLayer(clip) => {
                out.push(RenderCommand::PushClipLayer(ClipCommand {
                    fill: clip.fill,
                    transform: Affine::IDENTITY,
                    clip: seen_lines(&clip.clip, &(*seen * clip.transform), area).path(),
                }));
            }
            RenderCommand::Fill(command) => fill(command, seen, area, &mut out),
            RenderCommand::Stroke(command) => stroke(command, seen, area, &mut out),
            RenderCommand::GlyphRun(run) => glyphs(run, seen, &mut out),
            RenderCommand::BoxShadow(shadow) => box_shadow(shadow, seen, area, &mut out),
        }
    }
    out
}

/// A path as the lines of its closed outlines, in its own space
struct Lines(Vec<Vec<Point>>);

impl Lines {
    /// Fine enough for where `seen` puts them
    fn of(path: &BezPath, seen: &Homography) -> Self {
        let tolerance = FLAT / magnification(seen, path.bounding_box()).max(1e-6);
        let mut outlines = Vec::new();
        let mut outline: Vec<Point> = Vec::new();
        let mut end = |outline: &mut Vec<Point>| {
            let outline = std::mem::take(outline);
            if outline.len() > 2 {
                outlines.push(outline);
            }
        };
        kurbo::flatten(path, tolerance, |element| match element {
            PathEl::MoveTo(p) => {
                end(&mut outline);
                outline.push(p);
            }
            PathEl::LineTo(p) => outline.push(p),
            PathEl::ClosePath => {
                // what comes next without a move starts where this one did
                let start = outline.first().copied();
                end(&mut outline);
                outline.extend(start);
            }
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
        });
        end(&mut outline);
        Self(outlines)
    }

    /// What of them is in `area`
    fn within(&self, area: Rect) -> Self {
        let sides: [&dyn Fn(&Point) -> f64; 4] = [
            &|p| p.x - area.x0,
            &|p| area.x1 - p.x,
            &|p| p.y - area.y0,
            &|p| area.y1 - p.y,
        ];
        let cut = |outline: &Vec<Point>| {
            let mut points = outline.clone();
            for side in sides {
                points = clip_polygon(&points, side, |a, b, t| a.lerp(*b, t));
            }
            points
        };
        Self(
            self.0
                .iter()
                .map(cut)
                .filter(|points| points.len() > 2)
                .collect(),
        )
    }

    fn bounds(&self) -> Option<Rect> {
        let mut points = self.0.iter().flatten();
        let first = points.next()?;
        Some(points.fold(Rect::from_points(*first, *first), |all, p| all.union_pt(*p)))
    }

    fn path(&self) -> BezPath {
        let mut path = BezPath::new();
        for points in &self.0 {
            path.extend(points.iter().enumerate().map(|(i, p)| match i {
                0 => PathEl::MoveTo(*p),
                _ => PathEl::LineTo(*p),
            }));
            path.close_path();
        }
        path
    }
}

/// How many times as large `seen` shows the largest of what is in `area`
fn magnification(seen: &Homography, area: Rect) -> f64 {
    let corners = [
        area.origin(),
        Point::new(area.x1, area.y0),
        Point::new(area.x0, area.y1),
        Point::new(area.x1, area.y1),
        area.center(),
    ];
    let scale = |at: Point| {
        let [a, b, c, d, ..] = seen.around(at)?.as_coeffs();
        Some(a.hypot(b).max(c.hypot(d)))
    };
    // (what comes closer to the eye than its corners show is cut off soon)
    corners
        .into_iter()
        .filter_map(scale)
        .fold(0.0, f64::max)
        .min(1024.0)
}

/// The outlines of `path` where `seen` puts them, without what is out of `area`
fn seen_lines(path: &BezPath, seen: &Homography, area: Rect) -> Lines {
    let lines = Lines::of(path, seen);
    Lines(lines.0.iter().map(|points| seen.polygon(points)).collect()).within(area)
}

/// The affine map that is close to `seen` all over `area`
fn close(seen: &Homography, area: Rect, tolerance: f64) -> Option<Affine> {
    let affine = seen.around(area.center())?;
    let off = |corner| Some((seen.apply(corner)? - affine * corner).hypot());
    corners(area)
        .into_iter()
        .all(|corner| off(corner).is_some_and(|off| off <= tolerance))
        .then_some(affine)
}

fn corners(area: Rect) -> [Point; 4] {
    [
        area.origin(),
        Point::new(area.x1, area.y0),
        Point::new(area.x0, area.y1),
        Point::new(area.x1, area.y1),
    ]
}

/// A part of what is seen, and the affine map that is close to the way it is seen there
struct Tile {
    affine: Affine,
    seen: Lines,
}

/// The parts of the screen, along whole pixels, that show what is in the outlines `lines` (where
/// they are seen). Each pixel is in one of them only, so that they are drawn next to each other
/// without a seam
fn tiles(seen: &Homography, lines: Lines, tolerance: f64) -> Vec<Tile> {
    let mut tiles = Vec::new();
    let Some(all) = lines.bounds() else {
        return tiles;
    };
    // where the way back leads, against where the affine map would have it
    let fit = |area: Rect| {
        let affine = seen.around(seen.seen_at(area.center())?)?;
        let off = |corner| Some((affine * seen.seen_at(corner)? - corner).hypot());
        let off = corners(area)
            .into_iter()
            .map(|corner| off(corner).unwrap_or(f64::INFINITY))
            .fold(0.0, f64::max);
        Some((affine, off))
    };
    let worst = |halves: &[Rect; 2]| {
        let off = |half: &Rect| fit(*half).map_or(f64::INFINITY, |(_, off)| off);
        off(&halves[0]).max(off(&halves[1]))
    };
    let mut open = vec![(all.expand(), lines)];
    while let Some((area, lines)) = open.pop() {
        let fits = fit(area);
        let small = area.width().max(area.height()) <= SMALLEST;
        let enough = small || tiles.len() + open.len() >= MOST_TILES;
        match fits {
            Some((affine, off)) if off <= tolerance || enough => {
                if affine.determinant().abs() > 1e-9 {
                    tiles.push(Tile {
                        affine,
                        seen: lines,
                    });
                }
                continue;
            }
            None if enough => continue,
            _ => {}
        }
        let middle = area.center().floor();
        let across = [
            Rect {
                x1: middle.x,
                ..area
            },
            Rect {
                x0: middle.x,
                ..area
            },
        ];
        let down = [
            Rect {
                y1: middle.y,
                ..area
            },
            Rect {
                y0: middle.y,
                ..area
            },
        ];
        let halves = match (area.width() > SMALLEST, area.height() > SMALLEST) {
            (true, false) => across,
            (false, _) => down,
            (true, true) => {
                let (wide, tall) = (worst(&across), worst(&down));
                match wide < tall || (wide == tall && area.width() >= area.height()) {
                    true => across,
                    false => down,
                }
            }
        };
        for half in halves.into_iter().rev() {
            let lines = lines.within(half);
            if !lines.0.is_empty() {
                open.push((half, lines));
            }
        }
    }
    tiles
}

fn push(layer: &LayerCommand, seen: &Homography, area: Rect) -> LayerCommand {
    let seen = *seen * layer.transform;
    let shape = seen_lines(&layer.clip, &seen, area).path();
    // what the layer's effects are measured by
    let units = seen
        .around(layer.clip.bounding_box().center())
        .filter(|units| units.determinant().abs() > 1e-9)
        .unwrap_or_default();
    LayerCommand {
        transform: units,
        clip: units.inverse() * shape,
        ..layer.clone()
    }
}

fn fill(command: &FillCommand, seen: &Homography, area: Rect, out: &mut Vec<RenderCommand>) {
    let seen = *seen * command.transform;
    let lines = seen_lines(&command.shape, &seen, area);
    let brush = (&command.brush, command.brush_transform);
    paint(lines, command.fill, brush, &seen, out);
}

fn stroke(command: &StrokeCommand, seen: &Homography, area: Rect, out: &mut Vec<RenderCommand>) {
    let seen = *seen * command.transform;
    let reach = command.style.width;
    let bounds = command.shape.bounding_box().inflate(reach, reach);
    let tolerance = FLAT / magnification(&seen, bounds).max(1e-6);
    let shape = kurbo::stroke(
        &command.shape,
        &command.style,
        &StrokeOpts::default(),
        tolerance,
    );
    let lines = seen_lines(&shape, &seen, area);
    let brush = (&command.brush, command.brush_transform);
    paint(lines, Fill::NonZero, brush, &seen, out);
}

/// Fills `lines`, which are where they are seen, with `brush`
fn paint(
    lines: Lines,
    rule: Fill,
    (brush, brush_transform): (&Paint, Option<Affine>),
    seen: &Homography,
    out: &mut Vec<RenderCommand>,
) {
    let mut add = |transform, shape: BezPath| {
        if !shape.is_empty() {
            out.push(RenderCommand::Fill(FillCommand {
                fill: rule,
                transform,
                brush: brush.clone(),
                brush_transform,
                shape,
            }));
        }
    };
    if matches!(brush, Paint::Solid(_)) {
        return add(Affine::IDENTITY, lines.path());
    }
    for tile in tiles(seen, lines, CLOSE) {
        add(tile.affine, tile.affine.inverse() * tile.seen.path());
    }
}

fn box_shadow(
    shadow: &BoxShadowCommand,
    seen: &Homography,
    area: Rect,
    out: &mut Vec<RenderCommand>,
) {
    let seen = *seen * shadow.transform;
    let reach = shadow.std_dev * 3.0;
    let shaded = shadow.rect.inflate(reach, reach);
    let placed = |transform| {
        RenderCommand::BoxShadow(BoxShadowCommand {
            transform,
            ..shadow.clone()
        })
    };
    // a blurred edge hides more
    let tolerance = CLOSE.max(shadow.std_dev * magnification(&seen, shaded) * 0.2);
    if let Some(affine) = close(&seen, shaded, tolerance) {
        return out.push(placed(affine));
    }
    let lines = seen_lines(&shaded.to_path(FLAT), &seen, area);
    for tile in tiles(&seen, lines, tolerance) {
        out.push(RenderCommand::PushClipLayer(ClipCommand {
            fill: Fill::NonZero,
            transform: Affine::IDENTITY,
            clip: tile.seen.path(),
        }));
        out.push(placed(tile.affine));
        out.push(RenderCommand::PopLayer);
    }
}

/// The glyphs of `run`, as many at a time as an affine map puts where they are seen
fn glyphs(run: &GlyphRunCommand, seen: &Homography, out: &mut Vec<RenderCommand>) {
    let seen = *seen * run.transform;
    let size = f64::from(run.font_size);
    // about where a glyph is
    let area = |glyph: &Glyph| {
        let (x, y) = (f64::from(glyph.x), f64::from(glyph.y));
        Rect::new(x, y - size * 0.8, x + size, y + size * 0.2)
    };
    let mut start = 0;
    while let Some(first) = run.glyphs.get(start) {
        let Some(alone) = seen.around(area(first).center()) else {
            start += 1;
            continue;
        };
        let (mut end, mut affine, mut together) = (start + 1, alone, area(first));
        while let Some(next) = run.glyphs.get(end) {
            let all = together.union(area(next));
            let Some(fits) = close(&seen, all, CLOSE_GLYPHS) else {
                break;
            };
            (end, affine, together) = (end + 1, fits, all);
        }
        let text = run.text.as_ref().and_then(|text| {
            let clusters = text.clusters.get(start..end)?.to_vec();
            GlyphText::new(text.text.clone(), clusters, end - start).map(Into::into)
        });
        out.push(RenderCommand::GlyphRun(GlyphRunCommand {
            transform: affine,
            glyphs: run.glyphs[start..end].to_vec(),
            text,
            ..without_glyphs(run)
        }));
        start = end;
    }
}

fn without_glyphs(run: &GlyphRunCommand) -> GlyphRunCommand {
    GlyphRunCommand {
        font_data: run.font_data.clone(),
        font_size: run.font_size,
        hint: run.hint,
        normalized_coords: run.normalized_coords.clone(),
        embolden: run.embolden,
        style: run.style.clone(),
        brush: run.brush.clone(),
        brush_alpha: run.brush_alpha,
        transform: run.transform,
        glyph_transform: run.glyph_transform,
        glyphs: Vec::new(),
        text: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acde_scene::{PaintScene, Scene};
    use peniko::Color;

    /// A plane turned about its left edge, 400 px from the eye
    fn turned() -> Homography {
        let scene = acdom::Homography::IDENTITY;
        let (sin, cos) = 40f64.to_radians().sin_cos();
        scene * Homography::of_rows([[cos, 0.0, 0.0], [0.0, 1.0, 0.0], [sin / 400.0, 0.0, 1.0]])
    }

    fn drawn(draw: impl FnOnce(&mut Scene)) -> Vec<RenderCommand> {
        let mut scene = Scene::new();
        draw(&mut scene);
        project(
            &scene.commands,
            &turned(),
            Rect::new(0.0, 0.0, 800.0, 600.0),
        )
    }

    #[test]
    fn an_outline_is_where_it_is_seen() {
        let area = Rect::new(0.0, 0.0, 200.0, 100.0);
        let out =
            drawn(|scene| scene.fill(Fill::NonZero, Affine::scale(1.0), Color::BLACK, None, &area));
        let [RenderCommand::Fill(fill)] = &out[..] else {
            panic!("{out:?}");
        };
        let far = turned().apply(Point::new(200.0, 100.0)).unwrap();
        assert!(far.x < 120.0 && far.y < 80.0);
        let bounds = fill.shape.bounding_box();
        assert!((bounds.x1 - far.x).abs() < 1e-6 && (bounds.y1 - 100.0).abs() < 1e-6);
        // a trapezium: both of its upright sides are, and nothing else
        assert_eq!(fill.shape.elements().len(), 5);
        assert!((fill.shape.area().abs() - (100.0 + far.y) / 2.0 * far.x).abs() < 1e-6);
    }

    #[test]
    fn a_gradient_is_drawn_in_pieces() {
        let area = Rect::new(0.0, 0.0, 200.0, 100.0);
        let gradient = peniko::Gradient::new_linear((0.0, 0.0), (200.0, 0.0));
        let out =
            drawn(|scene| scene.fill(Fill::NonZero, Affine::IDENTITY, &gradient, None, &area));
        assert!(out.len() > 2 && out.len() <= 64, "{}", out.len());
        let mut covered = 0.0;
        for command in &out {
            let RenderCommand::Fill(fill) = command else {
                panic!("{command:?}");
            };
            // each piece shows the part of the gradient that belongs there
            let middle = fill.shape.bounding_box().center();
            let seen = turned().apply(middle).unwrap();
            assert!((fill.transform * middle - seen).hypot() < CLOSE);
            let shape = fill.transform * fill.shape.clone();
            covered += shape.area().abs();
            // and ends along pixels, but at the edge of what is seen
            let bounds = shape.bounding_box();
            assert!((bounds.x0 - bounds.x0.round()).abs() < 1e-6, "{bounds:?}");
        }
        // all of it, and nothing twice
        let whole = seen_lines(&area.to_path(FLAT), &turned(), LARGEST).path();
        assert!((covered - whole.area().abs()).abs() < 1e-3, "{covered}");
    }

    #[test]
    fn layers_stay_in_pairs() {
        let behind = Rect::new(-9000.0, 0.0, -8000.0, 100.0);
        let out = drawn(|scene| {
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &behind);
            scene.fill(Fill::NonZero, Affine::IDENTITY, Color::BLACK, None, &behind);
            scene.pop_layer();
        });
        assert!(
            matches!(&out[..], [RenderCommand::PushClipLayer(clip), RenderCommand::PopLayer] if clip.clip.is_empty()),
            "{out:?}"
        );
    }

    #[test]
    fn a_shadow_keeps_its_blur() {
        let shadow = Rect::new(0.0, 0.0, 200.0, 100.0);
        let out = drawn(|scene| {
            scene.draw_box_shadow(Affine::IDENTITY, shadow, Color::BLACK, 4.0, 2.0);
        });
        let shadows = out.iter().filter_map(|command| match command {
            RenderCommand::BoxShadow(shadow) => Some(shadow.std_dev),
            _ => None,
        });
        let shadows: Vec<f64> = shadows.collect();
        assert!(shadows.len() > 1 && shadows.iter().all(|blur| *blur == 2.0));
        assert_eq!(out.len(), shadows.len() * 3);
    }
}
