//! acrender: the runs of glyphs on a line. The hyphen of a soft hyphen that a line ends with is
//! shaped by itself and has the room of an inline box there (acdom's `layout::inline::hyphens`);
//! here it is a run like the others, in the place of that box.
use super::TextBrush;
use acdom::node::SoftHyphens;
use parley::{Glyph, GlyphRun, PositionedLayoutItem};
use std::ops::Deref;

#[derive(Clone)]
pub(super) struct LineRun<'a> {
    run: GlyphRun<'a, TextBrush>,
    /// How far it is from where its own layout has it
    by: (f32, f32),
    /// Whether it is no text of the line's layout
    pub hyphen: bool,
    /// Whether that stands upright in a vertical line
    pub upright: bool,
}

impl<'a> LineRun<'a> {
    /// The runs of `item` on a line of an inline root with `hyphens`
    pub fn of(
        item: PositionedLayoutItem<'a, TextBrush>,
        hyphens: Option<&'a SoftHyphens>,
    ) -> impl Iterator<Item = Self> {
        let (own, mark) = match item {
            PositionedLayoutItem::GlyphRun(run) => (Some(run), None),
            PositionedLayoutItem::InlineBox(ibox) if ibox.width > 0.0 => {
                let mark = hyphens.and_then(|hyphens| hyphens.mark(ibox.id));
                (None, mark.map(|(mark, upright)| (mark, upright, ibox)))
            }
            PositionedLayoutItem::InlineBox(_) => (None, None),
        };
        let own = own.map(|run| Self {
            run,
            by: (0.0, 0.0),
            hyphen: false,
            upright: false,
        });
        let mark = mark.into_iter().flat_map(|(mark, upright, ibox)| {
            let line = mark.lines().next();
            let runs = line.into_iter().flat_map(|line| line.items());
            runs.filter_map(move |item| match item {
                PositionedLayoutItem::GlyphRun(run) => Some(Self {
                    by: (ibox.x, ibox.y - run.baseline()),
                    upright: upright.has_run(run.run()),
                    run,
                    hyphen: true,
                }),
                PositionedLayoutItem::InlineBox(_) => None,
            })
        });
        own.into_iter().chain(mark)
    }

    pub fn offset(&self) -> f32 {
        self.run.offset() + self.by.0
    }

    pub fn baseline(&self) -> f32 {
        self.run.baseline() + self.by.1
    }

    pub fn positioned_glyphs(&self) -> impl Iterator<Item = Glyph> + 'a + Clone + use<'a> {
        let (dx, dy) = self.by;
        self.run.positioned_glyphs().map(move |glyph| Glyph {
            x: glyph.x + dx,
            y: glyph.y + dy,
            ..glyph
        })
    }
}

/// What does not depend on where the run is
impl<'a> Deref for LineRun<'a> {
    type Target = GlyphRun<'a, TextBrush>;

    fn deref(&self) -> &Self::Target {
        &self.run
    }
}
