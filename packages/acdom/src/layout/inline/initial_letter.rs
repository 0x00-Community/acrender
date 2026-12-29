//! acrender: `initial-letter` (css-inline-3 §3) of a `::first-letter`: a letter as high as some lines
//! of the text it starts, and sunk into it.
//!
//! The letter is a box beside the lines, so its style is that of a float (what the page is told is
//! kept, [`InitialLetter::asked`]), in the size its capitals take in the lines. The box holds what
//! the letter shows and no more, neither side bearings nor a line height. It is placed at the first
//! line of the root it is in, at the height the lines give it, and lines beside it are shorter as they
//! are beside a float. What is taken from where is as in Chrome 159.

use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::{Clear, Float};
use acss::values::inline::{InitialLetterOf, InitialLetterSinkOf};
use parley::{Layout, PositionedLayoutItem};
use skrifa::MetadataProvider as _;
use skrifa::instance::Size as FontSize;
use skrifa::metrics::GlyphMetrics;
use taffy::Rect;

use crate::font_metrics::{TextLine, text_line};
use crate::layout::LayoutPassState;
use crate::node::TextBrush;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, acss_to_parley};

#[cfg(feature = "floats")]
mod lines;

#[cfg(feature = "floats")]
pub(super) use lines::aligned;

/// The initial letter of a block, what its lines make of it in CSS pixels
#[derive(Clone)]
pub(crate) struct InitialLetter {
    /// The style acss gives it, which it is not laid out with
    pub asked: Arc<ComputedStyle>,
    /// Whether it goes with the first line; a floated one goes where floats go
    pub in_line: bool,
    /// How many lines high it is, and how many it sinks
    size: f32,
    sink: f32,
    pub line: TextLine,
    /// How far the middle of its font is over the baseline, if it stands on that (see `Middles`)
    middle: f32,
    /// How far down its box takes room from the lines, from where that starts
    extent: f32,
    /// How far it shows out of where it starts
    pub out: f32,
    /// Where it is, once the lines were broken for the first time in a layout
    #[cfg(feature = "floats")]
    pub place: Option<lines::Place>,
}

/// The style the letter styled `asked` is laid out with, in lines of text styled `paragraph`; `None`
/// if it is no initial letter
pub(crate) fn initial_letter(
    doc: &BaseDocument,
    asked: &Arc<ComputedStyle>,
    paragraph: &ComputedStyle,
) -> Option<(InitialLetter, Arc<ComputedStyle>)> {
    if cfg!(not(feature = "floats")) {
        return None;
    }
    let InitialLetterOf::Letter(size, sink) = asked.groups.initial_letter() else {
        return None;
    };
    let size = *size;
    let sink = match sink {
        InitialLetterSinkOf::Auto | InitialLetterSinkOf::Drop => size.floor(),
        InitialLetterSinkOf::Raise => 1.0,
        InitialLetterSinkOf::Rows(rows) => *rows as f32,
    };
    let scale = doc.viewport.scale();
    let mut fonts = (doc.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
    let line = text_line(&mut fonts, paragraph, scale);
    let own = text_line(&mut fonts, asked, scale);
    let own_middle = super::vertical::middle(&mut fonts, asked, scale) / scale;
    drop(fonts);
    let height = line.height * (size - 1.0) + line.cap_height;
    let ratio = height / own.cap_height;
    if !(ratio.is_finite() && ratio > 0.0) {
        return None;
    }

    let mut style = ComputedStyle::clone(asked);
    let in_line = *style.groups.float() == Float::None;
    let flow = Arc::make_mut(&mut style.groups.flow);
    flow.display = flow.display.blockified(false);
    if in_line {
        let rtl = acss_to_parley::base_direction(paragraph) == parley::BaseDirection::Rtl;
        flow.float = if rtl { Float::Right } else { Float::Left };
        flow.clear = Clear::None;
    }
    Arc::make_mut(&mut style.groups.font).font_size.px *= ratio;
    let letter = InitialLetter {
        asked: asked.clone(),
        in_line,
        size,
        sink,
        line,
        middle: own_middle * ratio,
        extent: 0.0,
        out: 0.0,
        #[cfg(feature = "floats")]
        place: None,
    };
    Some((letter, Arc::new(style)))
}

/// What the glyphs of `layout`, a letter in one line, show: a rect in its coordinates. A glyph without
/// an outline shows its place in the line. And how far the line is indented, and where it ends. Those that
/// are `upright` are turned back in the line, in the middle of it.
pub(super) fn ink(
    layout: &mut Layout<TextBrush>,
    upright: &super::Upright,
) -> (Rect<f32>, f32, f32) {
    layout.break_all_lines(None);
    let mut ink: Option<Rect<f32>> = None;
    for item in layout.lines().flat_map(|line| line.items()) {
        let PositionedLayoutItem::GlyphRun(glyphs) = item else {
            continue;
        };
        let run = glyphs.run();
        let data = run.font();
        let Ok(font) = skrifa::FontRef::from_index(data.data.as_ref(), data.index) else {
            continue;
        };
        let coords = run.normalized_coords().iter().map(|coord| coord.to_bits());
        let coords: Vec<_> = coords
            .map(skrifa::instance::NormalizedCoord::from_bits)
            .collect();
        let location = skrifa::instance::LocationRef::new(&coords);
        let metrics: GlyphMetrics<'_> =
            font.glyph_metrics(FontSize::new(run.font_size()), location);
        let skew = match run.synthesis().skew() {
            Some(_) => crate::fonts::synthetic::SLOPE as f32,
            None => 0.0,
        };
        let standing = (upright.has_run(run)).then(|| crate::fonts::UprightFont::of(run));
        let standing = standing.flatten();
        for glyph in glyphs.positioned_glyphs() {
            let bounds = (metrics.bounds(glyph.id.into()))
                .filter(|bounds| bounds.x_max > bounds.x_min && bounds.y_max > bounds.y_min);
            let shown = match bounds {
                Some(bounds) if let Some(font) = &standing => {
                    let start = glyph.x + font.origin(glyph.id);
                    let middle = glyph.y - font.middle() + font.width(glyph.id) / 2.0;
                    Rect {
                        left: start - bounds.y_max,
                        right: start - bounds.y_min,
                        top: middle - bounds.x_max,
                        bottom: middle - bounds.x_min,
                    }
                }
                Some(bounds) => Rect {
                    left: glyph.x + bounds.x_min + (bounds.y_min * skew).min(bounds.y_max * skew),
                    right: glyph.x + bounds.x_max + (bounds.y_min * skew).max(bounds.y_max * skew),
                    top: glyph.y - bounds.y_max,
                    bottom: glyph.y - bounds.y_min,
                },
                None if glyph.advance > 0.0
                    && font.outline_glyphs().get(glyph.id.into()).is_none() =>
                {
                    Rect {
                        left: glyph.x,
                        right: glyph.x + glyph.advance,
                        top: glyph.y - run.font_metrics().ascent,
                        bottom: glyph.y + run.font_metrics().descent,
                    }
                }
                None => continue,
            };
            ink = Some(ink.map_or(shown, |ink| Rect {
                left: ink.left.min(shown.left),
                right: ink.right.max(shown.right),
                top: ink.top.min(shown.top),
                bottom: ink.bottom.max(shown.bottom),
            }));
        }
    }
    let line = (layout.get(0)).map(|line| *line.metrics());
    let (indent, advance) = line.map_or((0.0, 0.0), |line| (line.indent, line.advance));
    (ink.unwrap_or(Rect::zero()), indent, indent + advance)
}

impl LayoutPassState<'_> {
    /// The initial letter `node` is, if it goes with the first line of its text
    pub(super) fn initial_letter_in_line(&self, node: NodeId) -> Option<InitialLetter> {
        (self.nodes.initial_letter(node))
            .filter(|letter| letter.in_line)
            .cloned()
    }

    /// The initial letter that goes with the first line of the text `layout`
    pub(super) fn initial_letter_of(
        &self,
        layout: &Layout<TextBrush>,
    ) -> Option<(NodeId, InitialLetter)> {
        if !self.nodes.has_initial_letters() {
            return None;
        }
        let mut boxes = layout.floated_boxes().map(|ibox| NodeId::from_u64(ibox.id));
        boxes.find_map(|node| Some((node, self.initial_letter_in_line(node)?)))
    }
}
