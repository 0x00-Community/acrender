//! acrender: `text-decoration-skip-ink`: where the glyphs of a line cross a band of it, so that a
//! decoration line there is left out around them. A glyph takes one stretch, from the leftmost to
//! the rightmost its outline is in the band, as Skia (Chrome) has it

use std::collections::HashMap;

use acdom::fonts::Synthetic;
use acdom::node::TextBrush;
use kurbo::{Affine, Point, Vec2};
use parley::GlyphRun;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::types::F2Dot14;
use skrifa::{FontRef, GlyphId, MetadataProvider as _};

/// A run whose glyphs lines are left out around
pub(super) struct InkRun<'a> {
    pub(super) run: GlyphRun<'a, TextBrush>,
    pub(super) synthetic: Synthetic,
    /// How much its outlines are grown on each side
    pub(super) embolden: Vec2,
    /// Where the glyphs that are drawn end
    pub(super) limit: Option<f32>,
    /// The glyphs lines go through whatever they look like (`auto`: those of East Asian scripts),
    /// in visual order; empty for none
    pub(super) through: Vec<bool>,
}

/// What each glyph of a font at a size covers of a band about its baseline
#[derive(Default)]
pub(super) struct InkCache(HashMap<Face, HashMap<u32, Option<(f32, f32)>>>);

#[derive(PartialEq, Eq, Hash)]
struct Face {
    font: (u64, u32),
    size: u32,
    coords: Vec<i16>,
    slant: [u64; 6],
    band: [u64; 2],
}

/// Which glyphs of `run` stand for characters `auto` does not skip: ideographs, kana, bopomofo and
/// hangul, whose strokes reach under the baseline everywhere
pub(super) fn east_asian_glyphs(run: &GlyphRun<'_, TextBrush>, source: &str) -> Vec<bool> {
    let any = |text: &str| text.chars().any(is_east_asian);
    let clusters = run.run();
    if !source.get(clusters.text_range()).is_some_and(any) {
        return Vec::new();
    }
    let of_them: Vec<bool> = clusters
        .visual_clusters()
        .flat_map(|cluster| {
            let is = source.get(cluster.text_range()).is_some_and(any);
            cluster.glyphs().map(move |_| is)
        })
        .collect();
    match of_them.len() == run.glyphs().count() {
        true => of_them,
        // one of several runs of a longer shaped run: told together
        false => vec![true; run.glyphs().count()],
    }
}

fn is_east_asian(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x11ff | 0x2e80..=0x31ff | 0x3200..=0x4dbf | 0x4e00..=0x9fff | 0xa960..=0xa97f
        | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x1b000..=0x1b16f
        | 0x20000..=0x3ffff)
}

impl InkRun<'_> {
    /// Adds the stretches of the band from `top` to `bottom` its glyphs are in to `out`, `reach`
    /// wider on each side
    pub(super) fn crossings(
        &self,
        cache: &mut InkCache,
        (top, bottom): (f64, f64),
        reach: f64,
        out: &mut Vec<(f64, f64)>,
    ) {
        let run = self.run.run();
        let font = run.font();
        let Ok(face) = FontRef::from_index(font.data.as_ref(), font.index) else {
            return;
        };
        let outlines = face.outline_glyphs();
        let bits: &[i16] = bytemuck::cast_slice(run.normalized_coords());
        let coords: Vec<F2Dot14> = bits.iter().map(|c| F2Dot14::from_bits(*c)).collect();
        let slant = self.synthetic.slant.unwrap_or(Affine::IDENTITY);
        let size = run.font_size();
        let covered = |glyph: u32, (top, bottom): (f64, f64)| {
            let mut pen = Crossing {
                // the outline's y axis points up
                band: (-bottom - self.embolden.y, self.embolden.y - top),
                slant,
                start: Point::ZERO,
                at: Point::ZERO,
                found: None,
            };
            let settings = DrawSettings::unhinted(Size::new(size), LocationRef::new(&coords));
            let outline = outlines.get(GlyphId::new(glyph))?;
            outline.draw(settings, &mut pen).ok()?;
            let (x0, x1) = pen.found?;
            Some((x0 as f32, x1 as f32))
        };
        let baseline = f64::from(self.run.baseline());
        let about = (top - baseline, bottom - baseline);
        let known = cache.0.entry(Face {
            font: (font.data.id(), font.index),
            size: size.to_bits(),
            coords: bits.to_vec(),
            slant: slant.as_coeffs().map(f64::to_bits),
            band: [about.0.to_bits(), about.1.to_bits()],
        });
        let known = known.or_default();
        for (index, glyph) in self.run.positioned_glyphs().enumerate() {
            if self.limit.is_some_and(|end| glyph.x + glyph.advance > end) {
                break;
            }
            if self.through.get(index) == Some(&true) {
                continue;
            }
            let ink = match glyph.y == self.run.baseline() {
                true => *known
                    .entry(glyph.id)
                    .or_insert_with(|| covered(glyph.id, about)),
                false => covered(
                    glyph.id,
                    (top - f64::from(glyph.y), bottom - f64::from(glyph.y)),
                ),
            };
            if let Some((x0, x1)) = ink {
                let reach = reach + self.embolden.x;
                let at = f64::from(glyph.x);
                out.push((at + f64::from(x0) - reach, at + f64::from(x1) + reach));
            }
        }
    }
}

/// `whole` without the stretches `gaps` (in any order)
pub(super) fn without(whole: &[(f64, f64)], gaps: &mut [(f64, f64)]) -> Vec<(f64, f64)> {
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut kept = Vec::new();
    for &(x0, x1) in whole {
        let mut from = x0;
        for &(gap0, gap1) in gaps.iter() {
            if gap0 >= x1 {
                break;
            }
            if gap0 > from {
                kept.push((from, gap0));
            }
            from = from.max(gap1);
        }
        if from < x1 {
            kept.push((from, x1));
        }
    }
    kept
}

/// Draws an outline to find how far left and right it is in a band
struct Crossing {
    band: (f64, f64),
    slant: Affine,
    start: Point,
    at: Point,
    found: Option<(f64, f64)>,
}

/// How many straight pieces stand for a curve
const PIECES: usize = 12;

impl Crossing {
    fn place(&self, x: f32, y: f32) -> Point {
        self.slant * Point::new(f64::from(x), f64::from(y))
    }

    fn line(&mut self, to: Point) {
        let from = std::mem::replace(&mut self.at, to);
        let (lo, hi) = self.band;
        // what only touches the band's edge (the foot of a letter on the baseline) is not in it
        if from.y.max(to.y) <= lo || from.y.min(to.y) >= hi {
            return;
        }
        let at = |y: f64| match from.y == to.y {
            true => from.x,
            false => from.x + (to.x - from.x) * ((y - from.y) / (to.y - from.y)),
        };
        let ends = match from.y == to.y {
            true => [from.x, to.x],
            false => [at(from.y.clamp(lo, hi)), at(to.y.clamp(lo, hi))],
        };
        for x in ends {
            let (x0, x1) = self.found.unwrap_or((x, x));
            self.found = Some((x0.min(x), x1.max(x)));
        }
    }

    fn curve(&mut self, points: &[Point], along: impl Fn(f64) -> Point) {
        let (lo, hi) = self.band;
        let ys = || points.iter().map(|p| p.y).chain([self.at.y]);
        let last = points[points.len() - 1];
        if ys().all(|y| y <= lo) || ys().all(|y| y >= hi) {
            self.at = last;
            return;
        }
        for piece in 1..PIECES {
            self.line(along(piece as f64 / PIECES as f64));
        }
        self.line(last);
    }
}

impl OutlinePen for Crossing {
    fn move_to(&mut self, x: f32, y: f32) {
        self.at = self.place(x, y);
        self.start = self.at;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.line(self.place(x, y));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let points = [self.place(x1, y1), self.place(x, y)];
        let curve = kurbo::QuadBez::new(self.at, points[0], points[1]);
        self.curve(&points, |t| kurbo::ParamCurve::eval(&curve, t));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let points = [self.place(x1, y1), self.place(x2, y2), self.place(x, y)];
        let curve = kurbo::CubicBez::new(self.at, points[0], points[1], points[2]);
        self.curve(&points, |t| kurbo::ParamCurve::eval(&curve, t));
    }

    fn close(&mut self) {
        self.line(self.start);
    }
}
