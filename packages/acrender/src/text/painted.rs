//! acrender: the runs of a line as they are painted. Those of a line are gathered first, with the
//! decorations of the line: shadows and the lines under and over the text go under all of it, and a line
//! through it over it (css-text-decor-4 §5).
use acde_scene::PaintScene;
use acdom::acss::ComputedStyle;
use acdom::acss::values::svg::{PaintLayer, PaintOrder};
use acdom::fonts::Synthetic;
use kurbo::{Affine, Cap, Join, Rect, Stroke};
use parley::FontData;
use peniko::{Compose, Fill, Mix, StyleRef};
use skrifa::raw::TableProvider as _;

use super::line_run::LineRun;
use super::shadow::{draw_text_shadows, text_shadows};
use super::{decoration, emphasis};
use crate::FONT_EMBOLDEN_ENABLED;
use crate::color::Color;
use crate::selection::Look;

pub(super) struct PaintedRun<'a> {
    pub(super) run: LineRun<'a>,
    /// The style of its text; `None` in a layout that is of no element
    pub(super) style: Option<&'a ComputedStyle>,
    pub(super) synthetic: Synthetic,
    pub(super) embolden: kurbo::Vec2,
    pub(super) color: Color,
    /// The pen its outlines are drawn with and its colour (`-webkit-text-stroke`), and whether that is under the
    /// text (`paint-order`)
    pub(super) stroke: Option<(Stroke, Color)>,
    pub(super) stroke_first: bool,
    /// Whether its text shows (`visibility`)
    pub(super) shown: bool,
    /// How far the spans it is in are moved
    pub(super) moved: kurbo::Vec2,
    /// Up to where its glyphs are kept, and where "…" is then
    pub(super) cut: Option<(f32, f32)>,
    /// The glyphs that are not drawn (tabs)
    pub(super) blank: Vec<usize>,
    /// How its selected glyphs look, and which those are
    pub(super) look: Option<(&'a Look, Vec<bool>)>,
    pub(super) marks: Option<emphasis::Marks<'a>>,
    /// The decorations of the line that go on under it, and from where to where
    pub(super) decorations: Vec<usize>,
    pub(super) across: (f64, f64),
}

impl PaintedRun<'_> {
    /// The glyphs that are drawn, or only those that are selected, or the others
    pub(super) fn glyphs(
        &self,
        chosen: Option<bool>,
    ) -> impl Iterator<Item = acde_scene::Glyph> + Clone {
        let is_selected = move |index: usize| {
            let look = self.look.as_ref();
            look.is_some_and(|(_, selected)| selected[index])
        };
        self.run
            .positioned_glyphs()
            .enumerate()
            .filter(|(index, _)| !self.blank.contains(index))
            .filter(move |(index, _)| chosen.is_none_or(|c| is_selected(*index) == c))
            .map(|(_, glyph)| glyph)
            .take_while(|glyph| {
                self.cut
                    .is_none_or(|(limit, _)| glyph.x + glyph.advance <= limit)
            })
            .map(|glyph| acde_scene::Glyph {
                id: glyph.id as _,
                x: glyph.x,
                y: glyph.y,
            })
    }

    /// Those with the look of the text, where some are selected
    pub(super) fn rest(&self) -> Option<bool> {
        self.look.as_ref().map(|_| false)
    }

    /// Paints them in the colour `paint`, with their outlines in `stroke`
    pub(super) fn paint(
        &self,
        scene: &mut impl PaintScene,
        (paint, stroke): (Color, Color),
        at: Affine,
        chosen: Option<bool>,
    ) {
        let some = match (&self.look, chosen) {
            (_, None) => true,
            (Some((_, selected)), Some(of)) => selected.contains(&of),
            (None, Some(of)) => !of,
        };
        if !some {
            return;
        }
        let outlines = self.stroke.as_ref().map(|(pen, _)| (stroke, pen.into()));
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
        chosen: Option<bool>,
    ) {
        let run = self.run.run();
        // (glyphs with colours of their own take only its opacity)
        let alpha = color.components[3];
        let own = alpha < 1.0 && has_colors(run.font());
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
        scene.draw_glyphs(
            run.font(),
            run.font_size(),
            !FONT_EMBOLDEN_ENABLED, // hint
            bytemuck::cast_slice(run.normalized_coords()),
            self.embolden,
            style,
            &acde_scene::Paint::from(paint),
            1.0, // alpha
            at,
            self.synthetic.slant,
            self.glyphs(chosen),
        );
        if own {
            scene.pop_layer();
        }
    }

    /// Paints all of what they cover in `color`, as their shadow is, also where they have colours of their own
    fn paint_shape(
        &self,
        scene: &mut impl PaintScene,
        color: Color,
        at: Affine,
        chosen: Option<bool>,
    ) {
        if !has_colors(self.run.run().font()) {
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
    let color = crate::values::color(style, style.groups._webkit_text_stroke_color());
    let pen = Stroke::new(width)
        .with_join(Join::Miter)
        .with_miter_limit(4.0)
        .with_caps(Cap::Butt);
    (width > 0.0).then_some((pen, color))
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
            text_shadows(style),
            scale,
            transform,
            bounds,
            |scene: &mut _, color, at| {
                for lines in of().rev() {
                    lines.paint(scene, at, None, Some((color, across)));
                }
                for run in group {
                    // the selected glyphs keep the text's own shadows only under the default highlight
                    run.paint_shape(scene, color, at, run.rest());
                    if let Some(marks) = &run.marks {
                        marks.paint(scene, scale, color, at);
                    }
                }
            },
        );
        for run in group {
            let shadows = (run.look.as_ref()).and_then(|(look, _)| look.shadows.as_deref());
            draw_text_shadows(
                scene,
                shadows.unwrap_or_default().iter().copied(),
                scale,
                transform,
                run.bounds(),
                |scene: &mut _, color, at| run.paint_shape(scene, color, at, Some(true)),
            );
        }
    }
}
