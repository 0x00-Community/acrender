//! acrender: one recorded picture replayed as many tiles (SVG background and mask layers, SVG patterns). There is no
//! raster to repeat with an image brush, so every tile is replayed as vector commands; a [`Budget`] bounds the work of
//! all replays it pays for, whatever the tile size and the picture's complexity.

#[cfg(test)]
use acde_scene::PaintScene as _;
use acde_scene::peniko::{Color, Fill, Style};
use acde_scene::{GlyphRunCommand, Paint, RenderCommand, Scene};
use std::cell::Cell;
use std::rc::Rc;

use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape as _, Size, Stroke, StrokeOpts};

/// acrender: the most work (see [`weight`]) one budget pays for
pub(crate) const MAX_TILED_WORK: u64 = 1 << 18;

/// acrender: the most work (see [`weight`]) one paint of a document takes for what it paints more than once
const MOST_AGAIN: u64 = 1 << 21;

/// acrender: what is left of [`MOST_AGAIN`] in one paint of a document, the SVG images in it included. Whatever is
/// painted for something that refers to it (patterns, masks, markers, images, copies of boxes) is paid from this:
/// references in what is referred to multiply, so a few lines can ask for billions of commands
#[derive(Clone, Debug)]
pub(crate) struct Allowance(Rc<Left>);

#[derive(Debug)]
struct Left {
    work: Cell<u64>,
    told: Cell<bool>,
    /// where the documents of the SVG images shown so far are
    #[cfg(feature = "svg")]
    shown: std::cell::RefCell<std::collections::HashSet<usize>>,
}

impl Allowance {
    pub(crate) fn new() -> Self {
        Self(Rc::new(Left {
            work: Cell::new(MOST_AGAIN),
            told: Cell::new(false),
            #[cfg(feature = "svg")]
            shown: Default::default(),
        }))
    }

    /// acrender: pays for `work`, what showing `image` takes. The first time is free: it is as much as there is in the
    /// page, however many images that is
    #[cfg(feature = "svg")]
    pub(crate) fn show(&self, image: &acdom::svg::SvgDocument, work: u64) -> bool {
        let first = (self.0.shown.borrow_mut()).insert(std::ptr::from_ref(image) as usize);
        first || self.may(work)
    }

    /// acrender: whether [`show`](Self::show) refuses `image` whatever it takes, so that it need not be painted to
    /// know
    #[cfg(feature = "svg")]
    pub(crate) fn is_over_for(&self, image: &acdom::svg::SvgDocument) -> bool {
        self.left() == 0
            && self
                .0
                .shown
                .borrow()
                .contains(&(std::ptr::from_ref(image) as usize))
    }

    /// acrender: how much is left
    pub(crate) fn left(&self) -> u64 {
        self.0.work.get()
    }

    /// acrender: pays for `work`, or says that there is not as much left. Then there is nothing left: what is not
    /// painted may still take long to find out about, over and over
    pub(crate) fn pay(&self, work: u64) -> bool {
        let may = self.may(work);
        if !may {
            self.0.work.set(0);
        }
        may
    }

    /// acrender: pays for `work`, or says that there is not as much left, for what is no work when it is left out
    pub(crate) fn may(&self, work: u64) -> bool {
        let left = self.left().checked_sub(work);
        if let Some(left) = left {
            self.0.work.set(left);
        } else if !self.0.told.replace(true) {
            log::warn!("SVG content is used too many times over: some of it is not painted");
        }
        left.is_some()
    }

    /// acrender: pays for `work` that was done, with what is left when that is less
    pub(crate) fn settle(&self, work: u64) {
        self.0.work.set(self.left().saturating_sub(work));
    }
}

/// acrender: the farthest tile index a tiled area may reach from the origin of its tiling; past it the offsets lose
/// precision and the tiles are not drawn
const MAX_TILE_INDEX: f64 = 1e9;

/// acrender: how much of a tile is as good as none of it
const NOTHING: f64 = 1e-7;

/// acrender: how many dashes and gaps `stroke` cuts what is `length` long into
fn dashes(stroke: &Stroke, length: impl FnOnce() -> f64) -> usize {
    let period: f64 = stroke.dash_pattern.iter().sum();
    match stroke.dash_pattern.len() {
        0 => 0,
        n => (length() / period * n as f64) as usize,
    }
}

/// acrender: the elements of `path` and the dashes and gaps `stroke` cuts it into
fn elements(path: &BezPath, stroke: &Stroke) -> usize {
    (path.elements().len()).saturating_add(dashes(stroke, || path.perimeter(1.0)))
}

/// acrender: the glyphs of `run` and the dashes and gaps of their outlines, each about eight times as long as it is
/// high
fn glyphs(run: &GlyphRunCommand) -> usize {
    let count = run.glyphs.len();
    match &run.style {
        Style::Fill(_) => count,
        Style::Stroke(stroke) => {
            let length = || 8.0 * f64::from(run.font_size) * count as f64;
            count.saturating_add(dashes(stroke, length))
        }
    }
}

/// acrender: what replaying `scene` once costs: the path elements of its shapes and clips, its dashes and glyphs, and
/// one for every command
pub(crate) fn weight(scene: &Scene) -> u64 {
    weight_of(&scene.commands)
}

pub(crate) fn weight_of(commands: &[RenderCommand]) -> u64 {
    let commands = commands.iter().map(|command| match command {
        RenderCommand::PushLayer(c) => c.clip.elements().len(),
        RenderCommand::PushClipLayer(c) => c.clip.elements().len(),
        RenderCommand::Stroke(c) => elements(&c.shape, &c.style),
        RenderCommand::Fill(c) => c.shape.elements().len(),
        RenderCommand::GlyphRun(c) => glyphs(c),
        RenderCommand::PopLayer | RenderCommand::BoxShadow(_) => 0,
    });
    commands.fold(0, |all, n| all.saturating_add(n as u64 + 1))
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
pub(crate) struct Budget {
    replays: u64,
    /// as much again to make one shape of many tiles with. It is apart, so that tiles which are too much for that are
    /// still replayed, and so are the ones after them
    shapes: u64,
    /// what the paint has left, which pays for all of it too
    allowance: Allowance,
}

impl Budget {
    pub(crate) fn new(allowance: Allowance) -> Self {
        Self {
            replays: MAX_TILED_WORK,
            shapes: MAX_TILED_WORK,
            allowance,
        }
    }

    /// acrender: pays for `tiles` replays of `tile` and says yes, or says no (logging `what`) when the work left
    /// does not cover them
    pub(crate) fn spend(&mut self, what: &str, tiles: u64, tile: &Scene) -> bool {
        // (a tile is work even with nothing in it)
        let work = tiles.saturating_mul(weight(tile).max(1));
        if work > self.replays {
            log::warn!(
                "{what} not painted: {tiles} tiles of {} commands (work {work}, {} left of {MAX_TILED_WORK})",
                tile.commands.len(),
                self.replays
            );
            return false;
        }
        self.replays -= work;
        self.allowance.pay(work)
    }

    /// acrender: the colours of `tile` (see [`threads`]) to paint over `tiles` tiles, paid for by the work of making
    /// them, whether that comes to something or not, and by what they are as shapes over all the tiles: outlines and
    /// cut curves have more elements than what was recorded. None when that is too much
    pub(crate) fn threads(
        &mut self,
        tile: &Scene,
        size: Size,
        tolerance: f64,
        tiles: u64,
    ) -> Option<Vec<Thread>> {
        let most = self.shapes / tiles.max(1);
        let mut left = most;
        let threads = threads(tile, size, tolerance, &mut left);
        self.shapes -= most - left;
        let threads = threads?;
        let elements = threads.iter().map(|t| t.path.elements().len() as u64);
        let work = elements.sum::<u64>().saturating_mul(tiles);
        self.shapes = self.shapes.checked_sub(work)?;
        self.allowance.pay(work).then_some(threads)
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
/// there is more in it than shapes of one colour, or making them all takes more elements than there are `left`, which
/// pays for each before it is made. Curves that are cut are lines no farther than `tolerance` from them
fn threads(tile: &Scene, size: Size, tolerance: f64, left: &mut u64) -> Option<Vec<Thread>> {
    let [
        RenderCommand::PushClipLayer(_),
        painted @ ..,
        RenderCommand::PopLayer,
    ] = tile.commands.as_slice()
    else {
        return None;
    };
    // a dash pattern makes as many shapes as it likes
    let plain = painted.iter().all(|command| match command {
        RenderCommand::Fill(c) => matches!(c.brush, Paint::Solid(_)),
        RenderCommand::Stroke(c) => {
            matches!(c.brush, Paint::Solid(_)) && c.style.dash_pattern.is_empty()
        }
        _ => false,
    });
    if !plain {
        return None;
    }
    let within = size.to_rect();
    // pays for about as many lines as the curves of a path of so many, `reach` across, take
    let mut pay = |elements: usize, reach: f64| {
        let lines = elements as f64 * (reach / tolerance).sqrt().max(1.0);
        let paid = reach.is_finite() && lines <= *left as f64;
        if paid {
            *left = left.saturating_sub(lines.ceil() as u64);
        }
        paid
    };
    let thread = |command: &RenderCommand| {
        let (rule, brush, path) = match command {
            RenderCommand::Fill(c) => (c.fill, &c.brush, c.transform * c.shape.clone()),
            RenderCommand::Stroke(c) => {
                let [a, b, ..] = c.transform.as_coeffs();
                let scale = a.hypot(b);
                let own = tolerance / scale.max(f64::MIN_POSITIVE);
                let bounds = c.shape.bounding_box();
                let reach = (bounds.width().max(bounds.height()) + c.style.width) * scale;
                if !pay(elements(&c.shape, &c.style), reach) {
                    return None;
                }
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
            false if pay(path.elements().len(), bounds.width().max(bounds.height())) => {
                cut(&path, within, tolerance)
            }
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
    fn the_budget_pays_for_what_a_tile_becomes() {
        let size = Size::new(10.0, 10.0);
        let tile = |stroke: &kurbo::Stroke, path: &str, times: usize| {
            let mut scene = Scene::new();
            scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &size.to_rect());
            let path = BezPath::from_svg(path).unwrap();
            for _ in 0..times {
                scene.stroke(stroke, Affine::IDENTITY, Color::BLACK, None, &path);
            }
            scene.pop_layer();
            scene
        };
        let solid = kurbo::Stroke::new(1.0);
        let line = tile(&solid, "M0 5H10", 1);
        let mut budget = Budget::new(Allowance::new());
        let threads = budget.threads(&line, size, 0.1, 100).unwrap();
        let elements = threads[0].path.elements().len() as u64;
        assert!(budget.shapes < MAX_TILED_WORK - 100 * elements);
        assert!(budget.threads(&line, size, 0.1, MAX_TILED_WORK).is_none());

        // one is little enough, and all of them are paid for together
        let far = "M-1e6 0C1e6 0 0 1e6 5 5";
        assert!(
            Budget::new(Allowance::new())
                .threads(&tile(&solid, far, 1), size, 0.1, 1)
                .is_some()
        );
        let mut budget = Budget::new(Allowance::new());
        let many = tile(&solid, far, 1000);
        assert!(budget.threads(&many, size, 0.1, 1).is_none());
        let each = MAX_TILED_WORK / 1000;
        assert!(budget.shapes < 100 * each, "{}", budget.shapes);
        // and the tiles are still replayed
        assert!(budget.spend("tiles", 1, &many));

        // what cannot be made is found out before anything is
        let dashed = kurbo::Stroke::new(1.0).with_dashes(0.0, [1e-5]);
        let mut mixed = tile(&solid, far, 1000);
        mixed.append_scene(tile(&dashed, "M0 5H10", 1), Affine::IDENTITY);
        for tile in [mixed, tile(&dashed, "M0 5H10", 1)] {
            let mut budget = Budget::new(Allowance::new());
            assert!(budget.threads(&tile, size, 0.1, 1).is_none());
            assert_eq!(budget.shapes, MAX_TILED_WORK);
        }
        for (stroke, path) in [
            (solid, "M-1e30 0C1e30 0 0 1e30 5 5"),
            (kurbo::Stroke::new(f64::INFINITY), "M0 5H10"),
            (kurbo::Stroke::new(f64::NAN), "M0 5H10"),
        ] {
            let tile = tile(&stroke, path, 1);
            assert!(
                Budget::new(Allowance::new())
                    .threads(&tile, size, 0.1, 1)
                    .is_none(),
                "{path}"
            );
        }
    }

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

    #[test]
    fn dashes_are_work() {
        let line = BezPath::from_svg("M0 0H1000").unwrap();
        let work = |stroke: &Stroke| {
            let mut scene = Scene::new();
            scene.stroke(stroke, Affine::IDENTITY, Color::BLACK, None, &line);
            weight(&scene)
        };
        assert!(work(&Stroke::new(1.0)) < 10);
        assert!(work(&Stroke::new(1.0).with_dashes(0.0, [0.5, 0.5])) >= 2000);
    }

    #[test]
    fn nothing_is_left_when_something_was_too_much() {
        let again = Allowance::new();
        assert!(!again.may(MOST_AGAIN + 1), "it is no work to leave it out");
        assert!(again.pay(1));
        assert!(!again.pay(MOST_AGAIN));
        assert!(!again.pay(1));
    }
}
