//! acrender: one recorded picture replayed as many tiles (SVG background and mask layers, SVG patterns). There is no
//! raster to repeat with an image brush, so every tile is replayed as vector commands; a [`Budget`] bounds the work of
//! all replays it pays for, whatever the tile size and the picture's complexity.

use acde_scene::peniko::{Color, Fill};
use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape as _, Size, StrokeOpts};

/// acrender: the most work (see [`weight`]) one budget pays for
pub(crate) const MAX_TILED_WORK: u64 = 1 << 18;

/// acrender: the farthest tile index a tiled area may reach from the origin of its tiling; past it the offsets lose
/// precision and the tiles are not drawn
const MAX_TILE_INDEX: f64 = 1e9;

/// acrender: how much of a tile is as good as none of it
const NOTHING: f64 = 1e-7;

/// acrender: what replaying `scene` once costs: the path elements of its shapes and clips, its glyphs, and one for
/// every command
pub(crate) fn weight(scene: &Scene) -> u64 {
    let commands = scene.commands.iter().map(|command| match command {
        RenderCommand::PushLayer(c) => c.clip.elements().len(),
        RenderCommand::PushClipLayer(c) => c.clip.elements().len(),
        RenderCommand::Stroke(c) => c.shape.elements().len(),
        RenderCommand::Fill(c) => c.shape.elements().len(),
        RenderCommand::GlyphRun(c) => c.glyphs.len(),
        RenderCommand::PopLayer | RenderCommand::BoxShadow(_) => 0,
    });
    commands.map(|n| n as u64 + 1).sum()
}

/// acrender: the tiles of length `size` from `origin` that meet `from..to`: the first one's index and how many.
/// `None` when the numbers are not finite or the indices are past [`MAX_TILE_INDEX`]. A tile is not met by less than
/// [`NOTHING`] of it: an area that ends where a tile does would have another row by a rounding error, twice the work
/// and a trace of it in the pixels of the edge
pub(crate) fn span(origin: f64, size: f64, from: f64, to: f64) -> Option<(i64, u64)> {
    let first = ((from - origin) / size + NOTHING).floor();
    let end = ((to - origin) / size - NOTHING).ceil();
    let near = |i: f64| i.is_finite() && i.abs() <= MAX_TILE_INDEX;
    (near(first) && near(end)).then(|| (first as i64, (end - first).max(0.0) as u64))
}

/// acrender: the work left to replay tiles with: [`MAX_TILED_WORK`] for one background layer, or for one SVG tree
/// with every pattern in it, nested pattern tiles included
#[derive(Debug)]
pub(crate) struct Budget(u64);

impl Budget {
    pub(crate) fn new() -> Self {
        Self(MAX_TILED_WORK)
    }

    /// acrender: pays for `tiles` replays of `tile` and says yes, or says no (logging `what`) when the work left
    /// does not cover them
    pub(crate) fn spend(&mut self, what: &str, tiles: u64, tile: &Scene) -> bool {
        let work = tiles.saturating_mul(weight(tile));
        if work > self.0 {
            log::warn!(
                "{what} not painted: {tiles} tiles of {} commands (work {work}, {} left of {MAX_TILED_WORK})",
                tile.commands.len(),
                self.0
            );
            return false;
        }
        self.0 -= work;
        true
    }
}

/// acrender: one colour of a tile, cut to it
pub(crate) struct Thread {
    rule: Fill,
    color: Color,
    path: BezPath,
}

impl Thread {
    /// acrender: it in every one of `columns` x `rows` tiles as one shape. Tiles painted one after another show the
    /// ground in the pixels where two of them meet, when that is not between pixels: each covers a part of the pixel,
    /// over the other. In one shape the parts add up.
    pub(crate) fn over(&self, (columns, rows): (u64, u64), size: Size) -> (Fill, Color, BezPath) {
        let mut all = BezPath::new();
        for row in 0..rows {
            for column in 0..columns {
                let to = Affine::translate((column as f64 * size.width, row as f64 * size.height));
                all.extend(self.path.iter().map(|el| to * el));
            }
        }
        (self.rule, self.color, all)
    }
}

/// acrender: the colours of `tile`, a scene cut to `size` from the origin, in the order they are painted; none when
/// there is more in it than shapes of one colour. Curves that are cut are lines no farther than `tolerance` from them
pub(crate) fn threads(tile: &Scene, size: Size, tolerance: f64) -> Option<Vec<Thread>> {
    let [
        RenderCommand::PushClipLayer(_),
        painted @ ..,
        RenderCommand::PopLayer,
    ] = tile.commands.as_slice()
    else {
        return None;
    };
    let within = size.to_rect();
    let thread = |command: &RenderCommand| {
        let (rule, brush, path) = match command {
            RenderCommand::Fill(c) => (c.fill, &c.brush, c.transform * c.shape.clone()),
            RenderCommand::Stroke(c) => {
                let [a, b, ..] = c.transform.as_coeffs();
                let own = tolerance / a.hypot(b).max(f64::MIN_POSITIVE);
                let outline = kurbo::stroke(&c.shape, &c.style, &StrokeOpts::default(), own);
                (Fill::NonZero, &c.brush, c.transform * outline)
            }
            _ => return None,
        };
        let Paint::Solid(color) = brush else {
            return None;
        };
        let bounds = path.bounding_box();
        let path = match within.contains_rect(bounds) {
            true => path,
            false if bounds.is_finite() => cut(&path, within, tolerance),
            false => return None,
        };
        Some(Thread {
            rule,
            color: *color,
            path,
        })
    };
    painted.iter().map(thread).collect()
}

/// acrender: the part of what `path` fills that is in `within`
fn cut(path: &BezPath, within: Rect, tolerance: f64) -> BezPath {
    let mut out = BezPath::new();
    let mut corners: Vec<Point> = Vec::new();
    let mut close = |corners: &mut Vec<Point>| {
        let cut = cut_polygon(std::mem::take(corners), within);
        if cut.len() > 2 {
            out.extend(cut.iter().enumerate().map(|(i, &p)| match i {
                0 => PathEl::MoveTo(p),
                _ => PathEl::LineTo(p),
            }));
            out.push(PathEl::ClosePath);
        }
    };
    kurbo::flatten(path, tolerance, |el| match el {
        PathEl::MoveTo(p) => {
            close(&mut corners);
            corners.push(p);
        }
        PathEl::LineTo(p) => corners.push(p),
        _ => {
            let start = corners.first().copied();
            close(&mut corners);
            corners.extend(start);
        }
    });
    close(&mut corners);
    out
}

/// acrender: a polygon cut by the four sides of `within` in turn (Sutherland-Hodgman): what it had outside runs along
/// the sides, where it encloses nothing
fn cut_polygon(mut corners: Vec<Point>, within: Rect) -> Vec<Point> {
    // how far inside a side a point is, and the point put on that side
    type Side = (fn(Point, Rect) -> f64, fn(Point, Rect) -> Point);
    let sides: [Side; 4] = [
        (|p, r| p.x - r.x0, |p, r| Point::new(r.x0, p.y)),
        (|p, r| r.x1 - p.x, |p, r| Point::new(r.x1, p.y)),
        (|p, r| p.y - r.y0, |p, r| Point::new(p.x, r.y0)),
        (|p, r| r.y1 - p.y, |p, r| Point::new(p.x, r.y1)),
    ];
    for (depth, onto) in sides {
        let Some(&last) = corners.last() else {
            break;
        };
        let mut from = last;
        let mut kept = Vec::with_capacity(corners.len() + 4);
        for to in corners {
            let (a, b) = (depth(from, within), depth(to, within));
            if (a < 0.0) != (b < 0.0) {
                kept.push(onto(from.lerp(to, a / (a - b)), within));
            }
            if b >= 0.0 {
                kept.push(to);
            }
            from = to;
        }
        corners = kept;
    }
    corners
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_cut_of_a_shape_fills_what_was_of_it_in_the_tile() {
        let within = Rect::new(0.0, 0.0, 10.0, 10.0);
        let area = |path: &str| {
            let path = BezPath::from_svg(path).unwrap();
            cut(&path, within, 0.01).area().abs()
        };
        assert_eq!(area("M-5 2H15V8H-5z"), 60.0);
        assert_eq!(area("M-5 -5H15V15H-5z"), 100.0);
        assert_eq!(area("M20 0H30V10H20z"), 0.0);
        // out of it and in again: two teeth of a comb
        assert_eq!(area("M12 0V10H8V6H11V4H8V0z"), 16.0);
        // two shapes, not closed
        assert_eq!(area("M-1 -1H2V2H-1M8 8H12V12H8"), 8.0);
        // a quarter of a circle
        let circle = area("M5 0A5 5 0 0 1 -5 0A5 5 0 0 1 5 0z");
        assert!(
            (circle - 25.0 * std::f64::consts::FRAC_PI_4).abs() < 0.1,
            "{circle}"
        );
    }

    #[test]
    fn an_area_that_ends_where_a_tile_does_has_no_more_of_them() {
        assert_eq!(span(0.0, 8.0, 0.0, 32.0), Some((0, 4)));
        assert_eq!(span(0.0, 8.0, -1e-12, 32.0 + 1e-12), Some((0, 4)));
        assert_eq!(span(18.0, 8.0, 10.0, 33.0), Some((-1, 3)));
        assert_eq!(span(0.0, 8.0, 3.0, 4.0), Some((0, 1)));
        assert_eq!(span(0.0, 8.0, 3.0, 3.0), Some((0, 1)));
        assert_eq!(span(0.0, 1e-9, 0.0, 32.0), None);
        assert_eq!(span(0.0, 0.0, 0.0, 32.0), None);
    }
}
