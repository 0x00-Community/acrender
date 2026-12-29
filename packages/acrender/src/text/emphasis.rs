//! acrender: the marks of `text-emphasis`, one at the middle of each character that takes one. They are
//! shaped by acdom (`layout::inline::emphasis`), which also makes the room for them.
use acde_scene::PaintScene;
use acdom::BaseDocument;
use acdom::acss::ComputedStyle;
use acdom::fonts::Synthetic;
use acdom::node::{EmphasisMark, TextLayout, takes_mark};
use kurbo::Affine;
use parley::PositionedLayoutItem;
use peniko::Fill;

use super::line_run::LineRun;
use crate::color::Color;

/// The marks of a run of glyphs
pub(super) struct Marks<'a> {
    mark: &'a EmphasisMark,
    style: Option<&'a ComputedStyle>,
    /// Where the characters begin that have one, and how wide they are
    places: Vec<(f32, f32)>,
    baseline: f32,
}

impl<'a> Marks<'a> {
    /// Those of `run`, in the lines of `text`
    pub(super) fn of(
        doc: &'a BaseDocument,
        run: &LineRun<'a>,
        text: Option<&'a TextLayout>,
    ) -> Option<Self> {
        let text = text.filter(|_| !run.hyphen)?;
        let brush = run.style().brush;
        let mark = text.emphasis.mark(brush)?;
        let whole = run.run();
        let mut x = whole.visual_clusters().next()?.visual_offset()?;
        // (a run of glyphs is the part of the run it is in that has its style)
        let (from, to) = (run.offset(), run.offset() + run.advance());
        let mut places = Vec::new();
        for cluster in whole.visual_clusters() {
            let (start, width) = (x, cluster.advance());
            x += width;
            let middle = start + width / 2.0;
            if width > 0.0
                && (from..to).contains(&middle)
                && (text.text.get(cluster.text_range())).is_some_and(takes_mark)
            {
                places.push((start, width));
            }
        }
        // (what stands in one square has one)
        if let Some(square) = text.in_square(whole) {
            places.clear();
            places.extend((square.top == 0.0).then_some((from, square.em)));
        }
        // (beyond the ruby annotation there, if there is one)
        let middle = (from + to) / 2.0;
        let (baseline, under) = text.emphasis.place(brush, run.baseline(), middle)?;
        let ruby = (text.rubies).beyond(run.baseline(), middle, under);
        Some(Self {
            mark,
            style: doc.text_style(brush).map(|style| &**style),
            places,
            baseline: run.baseline() + baseline + if under { ruby } else { -ruby },
        })
    }

    /// Those of the characters that are `kept`
    pub(super) fn only(mut self, kept: Option<super::Kept>) -> Self {
        self.places
            .retain(|(start, width)| kept.is_none_or(|kept| kept.has(*start, *width)));
        self
    }

    pub(super) fn paint(
        &self,
        scene: &mut impl PaintScene,
        scale: f64,
        color: Color,
        transform: Affine,
    ) {
        let line = self.mark.layout.lines().next();
        for item in line.into_iter().flat_map(|line| line.items()) {
            let PositionedLayoutItem::GlyphRun(glyphs) = item else {
                continue;
            };
            let run = glyphs.run();
            let synthetic = Synthetic::of(run, self.style);
            let glyphs = self.places.iter().flat_map(|(start, width)| {
                let x = start + (width - self.mark.spacing) / 2.0 - self.mark.middle;
                let y = self.baseline - glyphs.baseline();
                glyphs
                    .positioned_glyphs()
                    .map(move |glyph| acde_scene::Glyph {
                        id: glyph.id as _,
                        x: glyph.x + x,
                        y: glyph.y + y,
                    })
            });
            let outlines = super::outlines(run.font_size(), scale, synthetic, color);
            scene.draw_glyphs(
                run.font(),
                run.font_size(),
                outlines.hint,
                bytemuck::cast_slice(run.normalized_coords()),
                outlines.grown,
                Fill::NonZero,
                &acde_scene::Paint::from(color),
                1.0,
                transform,
                outlines.of_glyphs(synthetic.slant),
                glyphs,
            );
        }
    }
}

pub(super) fn color(style: &ComputedStyle) -> Color {
    crate::values::color(style, style.groups.text_emphasis_color())
}
