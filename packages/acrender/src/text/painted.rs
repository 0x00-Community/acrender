//! acrender: the runs of a line as they are painted. Those of a line are gathered first, with the
//! decorations of the line: shadows and the lines under and over the text go under all of it, and a line
//! through it over it (css-text-decor-4 §5).
use std::borrow::Cow;

use acde_scene::PaintScene;
use acdom::acss::ComputedStyle;
use acdom::acss::values::color::AbsoluteColor;
use acdom::acss::values::svg::{PaintLayer, PaintOrder};
use acdom::fonts::{Synthetic, UprightFont};
use acdom::node::InSquare;
use kurbo::{Affine, Cap, Join, Rect, Stroke};
use parley::FontData;
use peniko::{Compose, Fill, Mix, StyleRef};
use skrifa::raw::TableProvider as _;

use super::line_run::LineRun;
use super::shadow::{draw_text_shadows, text_shadows};
use super::smoothing::Outlines;
use super::{decoration, emphasis, highlight_pieces, snap_to_device};
use crate::color::Color;
use crate::selection::{Behind, Look, OnLine};

pub(super) struct PaintedRun<'a> {
    pub(super) run: LineRun<'a>,
    /// Its font, with the colours it has here
    pub(super) font: FontData,
    /// The style of its text; `None` in a layout that is of no element
    pub(super) style: Option<&'a ComputedStyle>,
    pub(super) synthetic: Synthetic,
    pub(super) outlines: Outlines,
    pub(super) color: Color,
    /// The pen its outlines are drawn with and its colour (`-webkit-text-stroke`), and whether that is under the
    /// text (`paint-order`)
    pub(super) stroke: Option<(Stroke, Color)>,
    pub(super) stroke_first: bool,
    /// Whether its text shows (`visibility`)
    pub(super) shown: bool,
    /// Whether its glyphs stand upright in a vertical line
    pub(super) upright: bool,
    /// Where they are if they are beside each other in one square of it
    pub(super) in_square: Option<InSquare>,
    /// How far the spans it is in are moved
    pub(super) moved: kurbo::Vec2,
    /// Which of its glyphs are kept, and where the mark is then (`text-overflow`)
    pub(super) cut: Option<(super::Kept, f32)>,
    /// The glyphs that are not drawn (tabs)
    pub(super) blank: Vec<usize>,
    /// The glyphs of it that are highlighted, by the highlights they are in
    pub(super) parts: Vec<Part<'a>>,
    pub(super) marks: Option<emphasis::Marks<'a>>,
    /// The decorations of the line that go on under it
    pub(super) decorations: Vec<usize>,
    /// From where to where lines and highlights go under it: not under white space that the line ends with
    pub(super) across: (f64, f64),
    /// The ascent and descent of the font of its element
    pub(super) font_height: (f32, f32),
}

/// The glyphs of a run that are in the same highlights
pub(super) struct Part<'a> {
    /// How those highlights look, the first painted first
    looks: Vec<Cow<'a, Look>>,
    has: Vec<bool>,
    /// Whether its outlines are drawn: not where a rule applies
    outlined: bool,
}

impl Part<'_> {
    /// The colour of its text: of the last that gives one
    pub(super) fn color(&self) -> Option<Color> {
        self.looks.iter().rev().find_map(|look| look.color)
    }

    /// The glyphs of a run that are highlighted: `chosen`, which of them each of `looks` is on. `current` is what
    /// `currentcolor` is in the run
    pub(super) fn of<'a>(
        looks: &[&'a Look],
        chosen: &[Vec<bool>],
        current: AbsoluteColor,
    ) -> Vec<Part<'a>> {
        let count = chosen.first().map_or(0, Vec::len);
        let mut parts: Vec<(Vec<usize>, Part<'a>)> = Vec::new();
        for glyph in 0..count {
            let on = (0..looks.len()).filter(|&at| chosen[at][glyph]);
            let on: Vec<usize> = on.collect();
            if on.is_empty() {
                continue;
            }
            let at = parts.iter().position(|(of, _)| *of == on);
            let at = at.unwrap_or_else(|| {
                let mut current = current;
                let looks = on.iter().map(|&at| looks[at].over(&mut current));
                let looks: Vec<_> = looks.collect();
                let part = Part {
                    outlined: looks.iter().all(|look| look.shadows.is_none()),
                    looks,
                    has: vec![false; count],
                };
                parts.push((on, part));
                parts.len() - 1
            });
            parts[at].1.has[glyph] = true;
        }
        parts.into_iter().map(|(_, part)| part).collect()
    }
}

/// Which glyphs of a run
#[derive(Clone, Copy)]
pub(super) enum Which {
    All,
    /// Those in no highlight
    Rest,
    /// Those of a part, by its place
    Part(usize),
}

impl PaintedRun<'_> {
    fn is(&self, index: usize, which: Which) -> bool {
        match which {
            Which::All => true,
            Which::Rest => !self.parts.iter().any(|part| part.has[index]),
            Which::Part(at) => self.parts[at].has[index],
        }
    }

    /// The glyphs that are drawn, or only some of them
    pub(super) fn glyphs(&self, which: Which) -> impl Iterator<Item = acde_scene::Glyph> + Clone {
        self.run
            .positioned_glyphs()
            .enumerate()
            .filter(|(index, _)| !self.blank.contains(index))
            .filter(move |(index, _)| self.is(*index, which))
            .map(|(_, glyph)| glyph)
            .filter(|glyph| {
                self.cut
                    .is_none_or(|(kept, _)| kept.has(glyph.x, glyph.advance))
            })
            .map(|glyph| acde_scene::Glyph {
                id: glyph.id as _,
                x: glyph.x,
                y: glyph.y,
            })
    }

    /// Those with the look of the text
    pub(super) fn rest(&self) -> Which {
        match self.parts.is_empty() {
            true => Which::All,
            false => Which::Rest,
        }
    }

    /// The glyphs of [`Self::glyphs`] in the space they stand in, and where that is: that of the line, at `at`,
    /// or that of the page where they stand upright in vertical lines, each in the middle of these
    pub(super) fn placed(&self, at: Affine, which: Which) -> (Affine, Vec<acde_scene::Glyph>) {
        if let Some(square) = self.in_square {
            return self.placed_in_square(at, which, square);
        }
        let mut glyphs: Vec<_> = self.glyphs(which).collect();
        let font = (self.upright.then(|| UprightFont::of(self.run.run()))).flatten();
        let Some(font) = font else {
            return (at, glyphs);
        };
        let line = self.run.baseline();
        let middle = line - font.middle();
        // (the glyph that marks are on, with where the pen is for it)
        let mut base: Option<(f32, f32, f32)> = None;
        for glyph in &mut glyphs {
            let width = font.width(glyph.id);
            if width > 0.0 {
                base = None;
            }
            let (x, left, down) = *base.get_or_insert_with(|| {
                (
                    glyph.x,
                    -middle - width / 2.0,
                    glyph.x + font.origin(glyph.id),
                )
            });
            (glyph.x, glyph.y) = (left + glyph.x - x, down + glyph.y - line);
        }
        (at * Affine::new([0.0, -1.0, 1.0, 0.0, 0.0, 0.0]), glyphs)
    }

    /// Those of letters that are beside each other in one square of a vertical line
    fn placed_in_square(
        &self,
        at: Affine,
        which: Which,
        square: InSquare,
    ) -> (Affine, Vec<acde_scene::Glyph>) {
        let Some(font) = UprightFont::of(self.run.run()) else {
            return (at, self.glyphs(which).collect());
        };
        let line = self.run.baseline();
        let down = self.run.offset() + square.top + font.baseline_in_square(square.em);
        let mut left = square.left;
        let glyphs = self.run.positioned_glyphs().enumerate();
        let placed = glyphs.filter_map(|(index, glyph)| {
            let x = left;
            left += font.width(glyph.id);
            let shows = !self.blank.contains(&index) && self.is(index, which);
            shows.then_some(acde_scene::Glyph {
                id: glyph.id as _,
                x,
                y: down + glyph.y - line,
            })
        });
        let glyphs = placed.collect();
        let middle = f64::from(line - font.middle());
        let turned = at * Affine::new([0.0, -1.0, 1.0, 0.0, 0.0, 0.0]);
        let narrower = Affine::scale_non_uniform(f64::from(square.scale), 1.0);
        let at = turned * Affine::translate((-middle, 0.0)) * narrower;
        (at, glyphs)
    }

    /// Paints them in the colour `paint`, with their outlines in `stroke`
    pub(super) fn paint(
        &self,
        scene: &mut impl PaintScene,
        (paint, stroke): (Color, Color),
        at: Affine,
        chosen: Which,
    ) {
        let count = self.parts.first().map_or(0, |part| part.has.len());
        if matches!(chosen, Which::Rest) && (0..count).all(|glyph| !self.is(glyph, chosen)) {
            return;
        }
        let outlined = match chosen {
            Which::Part(at) => self.parts[at].outlined,
            _ => true,
        };
        let pen = self.stroke.as_ref().filter(|_| outlined);
        let outlines = pen.map(|(pen, _)| (stroke, pen.into()));
        let filled = (paint, StyleRef::from(Fill::NonZero));
        let (first, second) = match self.stroke_first {
            true => (outlines, Some(filled)),
            false => (Some(filled), outlines),
        };
        for (color, style) in first.into_iter().chain(second) {
            self.draw(scene, color, style, at, chosen);
        }
    }

    /// The glyphs filled with a colour, or their outlines in it
    fn draw(
        &self,
        scene: &mut impl PaintScene,
        color: Color,
        style: StyleRef<'_>,
        at: Affine,
        chosen: Which,
    ) {
        let run = self.run.run();
        // (glyphs with colours of their own take only its opacity)
        let alpha = color.components[3];
        let own = alpha < 1.0 && has_colors(&self.font);
        if own && alpha == 0.0 {
            return;
        }
        let paint = match own {
            true => color.with_alpha(1.0),
            false => color,
        };
        if own {
            let clip = self.reach();
            scene.push_layer(Fill::NonZero, Mix::Normal, alpha, at, &clip, None, None);
        }
        let outlines = self.outlines.in_style(&style);
        let (at, glyphs) = self.placed(at, chosen);
        scene.draw_glyphs(
            &self.font,
            run.font_size(),
            outlines.hint,
            bytemuck::cast_slice(run.normalized_coords()),
            outlines.grown,
            style,
            &acde_scene::Paint::from(paint),
            1.0, // alpha
            at,
            outlines.of_glyphs(self.synthetic.slant),
            glyphs.into_iter(),
        );
        if own {
            scene.pop_layer();
        }
    }

    /// Paints all of what they cover in `color`, as their shadow is, also where they have colours of their own
    fn paint_shape(&self, scene: &mut impl PaintScene, color: Color, at: Affine, chosen: Which) {
        if !has_colors(&self.font) {
            return self.paint(scene, (color, color), at, chosen);
        }
        let (clip, normal) = (self.reach(), Mix::Normal);
        let opaque = color.with_alpha(1.0);
        scene.push_layer(Fill::NonZero, normal, 1.0, at, &clip, None, None);
        self.paint(scene, (opaque, opaque), at, chosen);
        scene.push_layer(Fill::NonZero, Compose::SrcIn, 1.0, at, &clip, None, None);
        let paint = acde_scene::Paint::from(color);
        scene.fill(Fill::NonZero, at, &paint, None, &clip);
        scene.pop_layer();
        scene.pop_layer();
    }

    /// How the last of `highlights` looks on what is from `x0` to `x1` on the line, over the others
    pub(super) fn looks_on<'a>(
        &self,
        highlights: &[OnLine<'a>],
        across: (f64, f64),
    ) -> Vec<(f64, f64, Cow<'a, Look>)> {
        let node = self.run.style().brush.id;
        let Some((last, below)) = highlights.split_last() else {
            return Vec::new();
        };
        let Some(look) = last.look(node) else {
            return Vec::new();
        };
        let style = self.style.filter(|_| look.is_relative());
        let Some(style) = style else {
            let places = last.within(across);
            return places
                .map(|(x0, x1)| (x0, x1, Cow::Borrowed(look)))
                .collect();
        };
        let pieces = highlight_pieces(highlights, node, across).into_iter();
        let pieces = pieces.filter(|(.., on)| on.last() == Some(&below.len()));
        let look = |(x0, x1, on): (f64, f64, Vec<usize>)| {
            let mut current = *style.color();
            for look in on.iter().filter_map(|&at| below.get(at)?.look(node)) {
                look.over(&mut current);
            }
            (x0, x1, look.over(&mut current))
        };
        pieces.map(look).collect()
    }

    /// A box that the glyphs do not reach out of
    fn reach(&self) -> Rect {
        let size = f64::from(self.run.run().font_size());
        let bounds = self.bounds();
        bounds.inflate(size, size)
    }

    fn bounds(&self) -> Rect {
        let metrics = self.run.run().font_metrics();
        let (x0, baseline) = (self.run.offset() as f64, self.run.baseline() as f64);
        Rect::new(
            x0,
            baseline - metrics.ascent as f64,
            x0 + self.run.advance() as f64,
            baseline + metrics.descent as f64,
        )
    }
}

/// The pen for the outlines of text in `style`, in device pixels, and its colour
pub(super) fn stroke_of(style: &ComputedStyle, scale: f64) -> Option<(Stroke, Color)> {
    let width = style.groups._webkit_text_stroke_width().0;
    let width = f64::from(crate::values::zoomed(style, width)) * scale;
    let color = style.groups._webkit_text_stroke_color();
    let pen = Stroke::new(width)
        .with_join(Join::Miter)
        .with_miter_limit(4.0)
        .with_caps(Cap::Butt);
    (width > 0.0).then(|| (pen, crate::values::color(style, color)))
}

/// Whether the outlines are under the text (`paint-order`)
pub(super) fn is_stroked_first(style: &ComputedStyle) -> bool {
    match style.groups.paint_order() {
        PaintOrder::Normal => false,
        PaintOrder::Order(first, second, _) => {
            let of = |layer| matches!(layer, PaintLayer::Stroke);
            of(*first) || of(*second) && matches!(first, PaintLayer::Markers)
        }
    }
}

/// Whether some of the glyphs of `font` have colours of their own, as those of emoji do
fn has_colors(font: &FontData) -> bool {
    skrifa::FontRef::from_index(font.data.as_ref(), font.index).is_ok_and(|font| {
        font.colr().is_ok() || font.sbix().is_ok() || font.cbdt().is_ok() || font.svg().is_ok()
    })
}

/// The shadows of the text of a line, with those of its decorations, which are in the colours of the shadows
pub(super) fn paint_shadows(
    scene: &mut impl PaintScene,
    runs: &[PaintedRun<'_>],
    lines: &[decoration::Lines<'_>],
    transform: Affine,
    scale: f64,
) {
    // (the runs of one element next to each other have theirs together, or lines would show where those meet)
    let same = |a: &PaintedRun<'_>, b: &PaintedRun<'_>| {
        a.run.style().brush == b.run.style().brush && a.across.1 >= b.across.0 - 0.5
    };
    for group in runs.chunk_by(same) {
        let first = &group[0];
        let Some(style) = first.style.filter(|_| first.shown) else {
            continue;
        };
        let transform = transform * Affine::translate(first.moved);
        let glyphs = group.iter().map(PaintedRun::bounds);
        let glyphs = glyphs.fold(first.bounds(), |all, of| all.union(of));
        // (those of `mask` and of what is moved apart have other decorations)
        let of = || first.decorations.iter().filter_map(|&at| lines.get(at));
        let across = group.iter().fold(first.across, |(x0, x1), run| {
            (x0.min(run.across.0), x1.max(run.across.1))
        });
        let bounds = of().fold(glyphs, |all, lines| all.union(lines.bounds(across)));
        draw_text_shadows(
            scene,
            text_shadows(style, style.color()),
            scale,
            transform,
            bounds,
            |scene: &mut _, color, at| {
                for lines in of() {
                    lines.paint(scene, at, None, Some((color, across)));
                }
                for run in group {
                    run.paint_shape(scene, color, at, Which::All);
                    if let Some(marks) = &run.marks {
                        marks.paint(scene, scale, color, at);
                    }
                }
            },
        );
    }
}

/// The shadows that the highlights of a line give the text they are on
pub(super) fn paint_shadows_of_highlights(
    scene: &mut impl PaintScene,
    runs: &[PaintedRun<'_>],
    transform: Affine,
    scale: f64,
) {
    for run in runs.iter().filter(|run| run.shown) {
        let transform = transform * Affine::translate(run.moved);
        for (at, part) in run.parts.iter().enumerate() {
            let shadows = part.looks.iter().filter_map(|look| look.shadows.as_deref());
            let shape = |scene: &mut _, color, to| {
                run.paint_shape(scene, color, to, Which::Part(at));
            };
            let shadows = shadows.flatten().copied();
            draw_text_shadows(scene, shadows, scale, transform, run.bounds(), shape);
        }
    }
}

/// A piece of what is behind the selection, in the colours that the highlights `below` it, the last of which it is,
/// give the text there
fn paint_behind_selection(
    scene: &mut impl PaintScene,
    runs: &[PaintedRun<'_>],
    below: &[OnLine<'_>],
    piece: &Behind,
    transform: Affine,
) {
    let transform = transform * Affine::translate(piece.shift);
    let mut fill = |x0: f64, x1: f64, color: Color| {
        let [x0, y0, x1, y1] = snap_to_device(transform, piece.part((x0, x1)));
        let rect = Rect::new(x0, y0, x1, y1);
        scene.fill(Fill::NonZero, transform, color, None, &rect);
    };
    let look = below.last().and_then(|own| own.look(piece.node));
    let mut from = piece.rect.x0;
    if below.len() > 1 && look.is_some_and(Look::is_relative) {
        for run in runs {
            let within = (run.across.0.max(from), run.across.1.min(piece.rect.x1));
            if run.run.style().brush.id != piece.node || within.1 <= within.0 {
                continue;
            }
            for (x0, x1, look) in run.looks_on(below, within) {
                if x0 > from {
                    fill(from, x0, piece.color);
                }
                if let Some(color) = look.highlight() {
                    fill(x0, x1, color);
                }
                from = x1;
            }
        }
    }
    if piece.rect.x1 > from {
        fill(from, piece.rect.x1, piece.color);
    }
}

/// What is behind the highlighted text of a line, one highlight over the other, as high as the font of the
/// text has it
pub(super) fn paint_behind(
    scene: &mut impl PaintScene,
    runs: &[PaintedRun<'_>],
    highlights: &[OnLine<'_>],
    transform: Affine,
) {
    for (place, highlight) in highlights.iter().enumerate() {
        let below = &highlights[..=place];
        if let Some(behind) = highlight.behind {
            for piece in behind {
                paint_behind_selection(scene, runs, below, piece, transform);
            }
            continue;
        }
        for run in runs.iter().filter(|run| run.shown) {
            let looks = run.looks_on(below, run.across);
            if looks.is_empty() {
                continue;
            }
            let (ascent, descent) = run.font_height;
            let baseline = f64::from(run.run.baseline());
            let (top, bottom) = (baseline - f64::from(ascent), baseline + f64::from(descent));
            let transform = transform * Affine::translate(run.moved);
            let square = (run.in_square).and_then(|square| {
                let font = UprightFont::of(run.run.run())?;
                Some((square, run.run.baseline() - font.middle()))
            });
            for (x0, x1, look) in looks {
                let Some(color) = look.highlight() else {
                    continue;
                };
                let part = match &square {
                    Some((square, middle)) => square.stretch(run.run.offset(), *middle, (x0, x1)),
                    None => [x0, top, x1, bottom],
                };
                let [x0, y0, x1, y1] = snap_to_device(transform, part);
                let rect = Rect::new(x0, y0, x1, y1);
                scene.fill(Fill::NonZero, transform, color, None, &rect);
            }
        }
    }
}
