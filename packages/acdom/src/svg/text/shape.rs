//! The glyphs of a `<text>`: shaped as one line by Parley, cut into the units SVG positions

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::{TextOrientation, WritingMode};
use icu_properties::CodePointMapData;
use icu_properties::props::VerticalOrientation;
use kurbo::Affine;
use parley::{FontContext, FontData};
use skrifa::raw::TableProvider as _;
use skrifa::{GlyphId, MetadataProvider as _};

use super::super::build::Builder;
use super::chars::{Content, base_direction};
use crate::acss_to_parley;
use crate::fonts::Synthetic;
use crate::small_caps;
use crate::text_fonts::{Asks, Fonts, Place, Shown};

/// The most styles Parley takes in one text
const MAX_STYLES: usize = 1 << 15;

/// A font as a run of glyphs uses it
#[derive(Debug, Clone)]
pub struct Face {
    pub font: FontData,
    /// in user units
    pub size: f32,
    /// its place in the design space of a variable font
    pub coords: Arc<[i16]>,
    /// it is made bold, having no bold face
    pub embolden: bool,
    /// it is slanted, having no italic face: of the font's coordinates, whose y axis points up
    pub skew: Option<Affine>,
    /// the system may make it bolder
    pub is_smoothed: bool,
    /// what any of its glyphs may cover, from its origin
    pub(super) reach: kurbo::Rect,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Placed {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

/// What is positioned as one: a grapheme or a ligature
pub(super) struct Cell {
    /// the first of its characters
    pub first: usize,
    pub face: Arc<Face>,
    pub glyphs: Vec<Placed>,
    /// where it starts on the line, and how far on the next does
    pub x: f64,
    pub advance: f64,
    /// in vertical text: it stands upright, moved from where it is on a horizontal line by this
    pub upright: Option<Affine>,
}

/// The cells by the character they start with
pub(super) struct ByChar(Vec<usize>);

impl ByChar {
    pub fn new(cells: &[Cell]) -> Self {
        let mut order: Vec<usize> = (0..cells.len()).collect();
        order.sort_by_key(|&index| cells[index].first);
        Self(order)
    }

    /// The cells that start in `chars`, in the order they are on the line
    pub fn cells(&self, cells: &[Cell], chars: &Range<usize>) -> Vec<usize> {
        let before = |char: usize| self.0.partition_point(|&index| cells[index].first < char);
        let (from, to) = (before(chars.start), before(chars.end));
        let mut inside = self.0[from..to.max(from)].to_vec();
        inside.sort_unstable();
        inside
    }
}

/// How the line runs
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Flow {
    Horizontal,
    /// from the top down, the lines' upper side to the right
    Down,
    /// from the bottom up, the lines' upper side to the left
    Up,
}

impl Flow {
    pub fn of(style: &ComputedStyle) -> Self {
        match style.groups.writing_mode() {
            WritingMode::HorizontalTb => Self::Horizontal,
            WritingMode::VerticalRl | WritingMode::VerticalLr | WritingMode::SidewaysRl => {
                Self::Down
            }
            WritingMode::SidewaysLr => Self::Up,
        }
    }

    /// From a line's coordinates (along it, and down from its baseline) to the user space
    pub fn turn(self) -> Affine {
        match self {
            Self::Horizontal => Affine::IDENTITY,
            Self::Down => Affine::new([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]),
            Self::Up => Affine::new([0.0, -1.0, 1.0, 0.0, 0.0, 0.0]),
        }
    }
}

/// Whether some characters of text styled `style` stand upright in vertical lines, and if so all
fn stands(style: &ComputedStyle) -> Option<bool> {
    let typeset = matches!(
        style.groups.writing_mode(),
        WritingMode::VerticalRl | WritingMode::VerticalLr
    );
    match style.groups.text_orientation() {
        TextOrientation::Mixed => typeset.then_some(false),
        TextOrientation::Upright => typeset.then_some(true),
        TextOrientation::Sideways => None,
    }
}

/// Whether the baseline of lines styled `style` is the central one
pub(super) fn is_centered(style: &ComputedStyle) -> bool {
    stands(style).is_some()
}

impl Builder<'_> {
    /// The cells of `content` in the order they are on the line
    pub(super) fn shape_text(&mut self, content: &Content<'_>) -> Vec<Cell> {
        let Content { text, chars, spans } = content;
        let orientation = CodePointMapData::<VerticalOrientation>::new();
        let root = &*spans[0].style;
        let flow = stands(root);
        let upright: Vec<bool> = chars
            .iter()
            .map(|c| {
                let Some(orient) = flow.and_then(|_| stands(&spans[c.span].style)) else {
                    return false;
                };
                let shown = text[c.at..].chars().next();
                orient || shown.is_some_and(|c| orientation.get(c) != VerticalOrientation::Rotated)
            })
            .collect();

        let doc = self.doc;
        let mut fonts =
            (self.page.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
        let fonts: &mut FontContext = &mut fonts;
        for span in spans {
            if let Some(lang) = doc.nodes[span.node].language() {
                crate::fonts::seed_language(&mut fonts.collection, lang);
            }
        }
        // the bidi controls between chunks need no font
        let mut written = std::borrow::Cow::Borrowed(text.as_str());
        if chars.iter().any(|c| !c.counts) {
            let counted = chars.iter().filter(|c| c.counts);
            written = counted
                .filter_map(|c| text[c.at..].chars().next())
                .collect();
        }
        let mut shown = vec![String::new(); spans.len()];
        for c in chars {
            shown[c.span].extend(text[c.at..].chars().next());
        }
        for (span, shown) in spans.iter().zip(&shown) {
            doc.nodes.web_fonts.want_styled(fonts, &span.style, shown);
        }
        crate::fonts::seed_fallbacks(&mut fonts.collection, &written);
        let own_fonts: Vec<Fonts> = (spans.iter().zip(&shown))
            .map(|(span, shown)| {
                let asked = (Asks::of(shown), doc.nodes[span.node].language());
                Fonts::with(fonts, &span.style, &doc.nodes.web_fonts, asked)
            })
            .collect();
        // the font of each character among those of its span
        let mut in_font = Vec::with_capacity(chars.len());
        let mut left: Vec<_> = (own_fonts.iter().zip(&shown))
            .map(|(fonts, shown)| {
                let pieces = fonts.split(shown).into_iter();
                pieces.flat_map(|(text, font)| text.chars().map(move |_| font))
            })
            .collect();
        for c in chars {
            let is_there = text[c.at..].chars().next().is_some();
            let font = is_there.then(|| left[c.span].next()).flatten();
            in_font.push(font.unwrap_or_else(|| own_fonts[c.span].place_of_first()));
        }
        let context = self.text.get_or_insert_with(Default::default);
        let mut builder = context.style_run_builder(fonts, 1.0, false);
        builder.set_base_direction(base_direction(root));
        // the styles of each span in its fonts, and the ones for its upright characters and its smaller
        // capitals
        let mut styles: HashMap<(usize, Place, bool, bool), u16> = HashMap::new();
        let mut push = |builder: &mut parley::StyleRunBuilder<'_, _>, kind| {
            if let Some(known) = styles.get(&kind) {
                return *known;
            }
            if styles.len() >= MAX_STYLES {
                return 0;
            }
            let (span, font, upright, small) = kind;
            let shown = own_fonts[span].shown(font);
            let span = &spans[span];
            let lang = doc.nodes[span.node].language();
            let style = parley_style((&span.style, shown), lang, (upright, small));
            let index = builder.push_style(style, None);
            styles.insert(kind, index);
            index
        };
        let first = own_fonts
            .first()
            .map_or(Place::Font(0), Fonts::place_of_first);
        push(&mut builder, (0, first, false, false));
        let mut at = 0;
        while at < chars.len() {
            let kind_of = |at: usize| {
                let c = &chars[at];
                (c.span, in_font[at], upright[at], c.is_small)
            };
            let kind = kind_of(at);
            let mut end = at + 1;
            while end < chars.len() && kind_of(end) == kind {
                end += 1;
            }
            let style = push(&mut builder, kind);
            let bytes = chars[at].at..chars.get(end).map_or(text.len(), |c| c.at);
            builder.push_style_run(style, bytes);
            at = end;
        }
        let mut layout = builder.build(text);
        layout.break_all_lines(None);

        let mut cells: Vec<Cell> = Vec::with_capacity(chars.len());
        let mut x = 0.0;
        for line in layout.lines() {
            for run in line.runs() {
                let first = chars.partition_point(|c| c.at <= run.text_range().start);
                let style = &spans[chars[first.saturating_sub(1)].span].style;
                let synthetic = Synthetic::in_page(&run, Some(style), doc);
                let coords = run.normalized_coords().iter().map(|c| c.to_bits());
                let size = run.font_size();
                let font = skrifa::FontRef::from_index(run.font().data.as_ref(), run.font().index);
                let vertical = font
                    .as_ref()
                    .ok()
                    .map(|font| Vertical::new(font, size, &run));
                let face = Arc::new(Face {
                    font: doc.font_in_palette(run.font(), Some(style)).into_owned(),
                    size,
                    coords: coords.collect(),
                    embolden: synthetic.bold,
                    skew: synthetic.slant,
                    is_smoothed: synthetic.is_smoothed,
                    reach: font
                        .ok()
                        .map_or(kurbo::Rect::ZERO, |font| reach(&font, size)),
                });
                // of the rest of a ligature that is before its start, in text from the right
                let mut rest = 0.0;
                for cluster in run.visual_clusters() {
                    let advance = f64::from(cluster.advance());
                    if cluster.is_ligature_continuation() {
                        match (cluster.is_rtl(), cells.last_mut()) {
                            (false, Some(cell)) => cell.advance += advance,
                            _ => rest += advance,
                        }
                        x += advance;
                        continue;
                    }
                    let start = cluster.text_range().start;
                    let first = chars.partition_point(|c| c.at < start);
                    let mut across = 0.0;
                    let mut glyphs = Vec::new();
                    for glyph in cluster.glyphs() {
                        glyphs.push(Placed {
                            id: glyph.id,
                            x: across + glyph.x,
                            y: glyph.y,
                        });
                        across += glyph.advance;
                    }
                    let mut cell = Cell {
                        first,
                        face: face.clone(),
                        glyphs,
                        x: x - rest,
                        advance: advance + rest,
                        upright: None,
                    };
                    x += advance;
                    rest = 0.0;
                    if let (true, Some(vertical)) = (upright.get(first) == Some(&true), &vertical) {
                        let style = &spans[chars[first].span].style;
                        let zoom = f64::from(style.effective_zoom());
                        let spacing = f64::from(acss_to_parley::letter_spacing(style)) / zoom;
                        let bare = f64::from(across) - spacing;
                        let (own, origin) = vertical.of(cell.glyphs.first().map(|g| g.id));
                        x += own + spacing - cell.advance;
                        cell.advance = own + spacing;
                        cell.upright = Some(
                            Affine::translate((origin, 0.0))
                                * Flow::Down.turn().inverse()
                                * Affine::translate((-bare / 2.0, 0.0)),
                        );
                    }
                    cells.push(cell);
                }
            }
        }
        cells
    }
}

fn parley_style(
    (style, shown): (&ComputedStyle, Shown<'_>),
    lang: Option<&str>,
    (upright, small): (bool, bool),
) -> parley::TextStyle<'static, 'static, crate::node::TextBrush> {
    // the tree is in unzoomed px, and has the zoom in its transform
    let zoom = style.effective_zoom();
    let own = acss_to_parley::style(crate::NodeId::default(), style, lang, 1.0);
    let mut out = shown.styled(own, style);
    if small {
        out.font_size = small_caps::small((style, shown), 1.0).0;
    }
    out.font_size /= zoom;
    out.letter_spacing /= zoom;
    out.word_spacing /= zoom;
    out.text_wrap_mode = parley::TextWrapMode::NoWrap;
    out.white_space_collapse = parley::WhiteSpaceCollapse::Preserve;
    out.vertical_align = parley::VerticalAlign::BASELINE;
    if upright && let parley::FontFeatures::List(features) = &mut out.font_features {
        features.to_mut().push(parley::FontFeature {
            tag: parley::setting::Tag::from_bytes(*b"vert"),
            value: 1,
        });
    }
    out
}

/// What the glyphs of `font` cover at most, from their origin (down is positive)
fn reach(font: &skrifa::FontRef<'_>, size: f32) -> kurbo::Rect {
    let metrics = font.metrics(
        skrifa::instance::Size::new(size),
        skrifa::instance::LocationRef::default(),
    );
    let em = f64::from(size);
    let least = kurbo::Rect::new(-0.5 * em, -1.25 * em, 1.5 * em, 0.5 * em);
    match metrics.bounds {
        Some(b) => least.union(kurbo::Rect::new(
            f64::from(b.x_min),
            f64::from(-b.y_max),
            f64::from(b.x_max),
            f64::from(-b.y_min),
        )),
        None => least,
    }
}

/// A font's metrics for upright glyphs
struct Vertical<'a> {
    font: skrifa::FontRef<'a>,
    scale: f64,
    /// of the font as a horizontal one, which a font without vertical metrics is measured by
    ascent: f64,
    height: f64,
    size: f32,
}

impl<'a> Vertical<'a> {
    fn new(
        font: &skrifa::FontRef<'a>,
        size: f32,
        run: &parley::Run<'_, crate::node::TextBrush>,
    ) -> Self {
        let metrics = run.font_metrics();
        let units = font.head().map_or(1000, |head| head.units_per_em());
        Self {
            font: font.clone(),
            scale: f64::from(size) / f64::from(units.max(1)),
            ascent: f64::from(metrics.ascent),
            height: f64::from(metrics.ascent + metrics.descent),
            size,
        }
    }

    /// The advance of `glyph`, and how far its baseline is below its start
    fn of(&self, glyph: Option<u32>) -> (f64, f64) {
        let known = glyph.map(GlyphId::new).and_then(|glyph| {
            let table = self.font.vmtx().ok()?;
            let advance = f64::from(table.advance(glyph)?) * self.scale;
            let origin = match self.font.vorg() {
                Ok(origins) => f64::from(origins.vertical_origin_y(glyph)) * self.scale,
                Err(_) => {
                    let top = self
                        .font
                        .glyph_metrics(
                            skrifa::instance::Size::new(self.size),
                            skrifa::instance::LocationRef::default(),
                        )
                        .bounds(glyph)?
                        .y_max;
                    f64::from(top) + f64::from(table.side_bearing(glyph)?) * self.scale
                }
            };
            Some((advance, origin))
        });
        known.unwrap_or((self.height, self.ascent))
    }
}
