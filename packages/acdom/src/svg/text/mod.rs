//! `<text>`: its characters are shaped by Parley as one line and positioned one by one

mod chars;
mod decoration;
mod place;
mod shape;

use std::sync::Arc;

use acde_scene::peniko::{Color, Fill};
use acss::ComputedStyle;
use acss::properties::keywords::{AlignmentBaseline, DominantBaseline, PointerEvents, Visibility};
use acss::values::svg::BaselineShiftOf;
use kurbo::{Affine, BezPath, Point, Rect, Shape as _};
use markup5ever::LocalName;
use parley::FontData;
use skrifa::MetadataProvider as _;

use self::chars::{Content, Part};
pub(super) use self::decoration::{Decorating, MAX_MARKS, MAX_STRETCHES, with_lines};
use self::place::Place;
pub use self::shape::Face;
use self::shape::{ByChar, Cell, Flow};
use super::build::{Builder, Cx, Drawn};
use super::shape::{order, reach, written_length};
use super::units::Length;
use super::{Item, Kind, Layer, Paint, Pen, Shape, union};
use crate::NodeId;
use crate::acss_to_kurbo::transform_about;
use crate::along::Along;
use crate::font_metrics::LineMetrics;
use crate::node::ElementData;

/// Characters that follow each other in one element
#[derive(Debug)]
pub struct Text {
    pub glyphs: Vec<Glyphs>,
    pub fill: Option<Paint>,
    pub stroke: Option<Paint>,
    pub pen: Option<Pen>,
    pub order: [Layer; 3],
    /// lines under the glyphs, and through them
    pub under: Vec<Shape>,
    pub over: Vec<Shape>,
    /// the undermost last
    pub shadows: Vec<Shadow>,
    pub visible: bool,
    pub pointer_events: PointerEvents,
    /// the boxes of the characters, from the coordinates of each to the user space
    pub cells: Vec<(Rect, Affine)>,
}

/// A character of a `<text>` as scripts see it, in the user space
#[derive(Debug, Clone, Copy, Default)]
pub struct Character {
    /// where it starts and ends on its baseline
    pub start: Point,
    pub end: Point,
    pub extent: Rect,
    /// how far it is turned, in degrees
    pub angle: f64,
    pub advance: f64,
}

/// One of `text-shadow`
#[derive(Debug, Clone, Copy)]
pub struct Shadow {
    pub color: Color,
    /// in the user space of the text
    pub offset: kurbo::Vec2,
    pub std_deviation: f64,
}

/// Glyphs of one font at one size
#[derive(Debug, Clone)]
pub struct Glyphs {
    pub face: Arc<Face>,
    /// from their coordinates to the user space
    pub transform: Affine,
    /// each with its origin
    pub glyphs: Vec<acde_scene::Glyph>,
}

impl Glyphs {
    /// Their outlines in the user space
    pub fn outline(&self) -> BezPath {
        let mut out = BezPath::new();
        self.add_outlines(&mut out, |_| true);
        out
    }

    /// Adds their outlines in the user space to `out`, as long as there `may` be as many elements more as each has;
    /// whether it did
    fn add_outlines(&self, out: &mut BezPath, mut may: impl FnMut(usize) -> bool) -> bool {
        let FontData { data, index } = &self.face.font;
        let Ok(font) = skrifa::FontRef::from_index(data.as_ref(), *index) else {
            return true;
        };
        let outlines = font.outline_glyphs();
        let coords: Vec<skrifa::raw::types::F2Dot14> = (self.face.coords.iter())
            .map(|c| skrifa::raw::types::F2Dot14::from_bits(*c))
            .collect();
        for glyph in &self.glyphs {
            let Some(outline) = outlines.get(skrifa::GlyphId::new(glyph.id)) else {
                continue;
            };
            let settings = skrifa::outline::DrawSettings::unhinted(
                skrifa::instance::Size::new(self.face.size),
                skrifa::instance::LocationRef::new(&coords),
            );
            let mut pen = Outline(BezPath::new());
            if outline.draw(settings, &mut pen).is_err() {
                continue;
            }
            let mut path = pen.0;
            if self.face.embolden {
                let width = synthetic_bold(f64::from(self.face.size));
                let options = kurbo::StrokeOpts::default();
                let grown = kurbo::stroke(&path, &kurbo::Stroke::new(width), &options, 0.01);
                path.extend(grown);
            }
            let place = Affine::translate((f64::from(glyph.x), f64::from(glyph.y)));
            // the skew is one of the font's coordinates, whose y axis points up
            let skew = self.face.skew.unwrap_or_default();
            if !may(path.elements().len()) {
                return false;
            }
            path.apply_affine(self.transform * place * Affine::FLIP_Y * skew * Affine::FLIP_Y);
            out.extend(path);
        }
        true
    }

    /// Those of them that are pictures or have colours of their own, which no outline shows
    pub fn coloured(&self) -> Option<Self> {
        let FontData { data, index } = &self.face.font;
        let font = skrifa::FontRef::from_index(data.as_ref(), *index).ok()?;
        let (colours, bitmaps) = (font.color_glyphs(), font.bitmap_strikes());
        let size = skrifa::instance::Size::new(self.face.size);
        let is_coloured = |glyph: &&acde_scene::Glyph| {
            let id = skrifa::GlyphId::new(glyph.id);
            colours.get(id).is_some() || bitmaps.glyph_for_size(size, id).is_some()
        };
        let glyphs: Vec<_> = self.glyphs.iter().filter(is_coloured).copied().collect();
        (!glyphs.is_empty()).then(|| Self {
            glyphs,
            ..self.clone()
        })
    }
}

/// How much wider the strokes of a font of `size` px are made when it has no bold face, as Skia does
/// it: 1/24 of the size at 9 px or less, 1/32 at 36 px or more, linearly in between
pub fn synthetic_bold(size: f64) -> f64 {
    size * (1.0 / 24.0 + (size.clamp(9.0, 36.0) - 9.0) / 27.0 * (1.0 / 32.0 - 1.0 / 24.0))
}

/// Draws a glyph's outline, whose y axis points up, into a path
struct Outline(BezPath);

impl skrifa::outline::OutlinePen for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to((f64::from(x), f64::from(-y)));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to((f64::from(x), f64::from(-y)));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(
            (f64::from(x1), f64::from(-y1)),
            (f64::from(x), f64::from(-y)),
        );
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.curve_to(
            (f64::from(x1), f64::from(-y1)),
            (f64::from(x2), f64::from(-y2)),
            (f64::from(x), f64::from(-y)),
        );
    }

    fn close(&mut self) {
        self.0.close_path();
    }
}

/// A `<text>` laid out
struct Laid<'d> {
    content: Content<'d>,
    cells: Vec<Cell>,
    /// where each of the cells is
    places: Vec<Option<Place>>,
    index: ByChar,
    /// of each span: the metrics of its font, and how far its baseline is below the line's
    lines: Vec<(LineMetrics, f64, f64)>,
    centered: bool,
    bounds: Option<Rect>,
}

impl Laid<'_> {
    fn style(&self, span: usize) -> &Arc<ComputedStyle> {
        &self.content.spans[span].style
    }

    /// The cells that start in `chars`, in the order they are on the line, those that are shown
    fn cells(
        &self,
        chars: &std::ops::Range<usize>,
    ) -> impl Iterator<Item = (&Cell, &Place, usize)> + '_ {
        let inside = self.index.cells(&self.cells, chars);
        inside.into_iter().filter_map(|index| {
            let cell = &self.cells[index];
            let place = self.places[index].as_ref()?;
            Some((cell, place, self.content.chars[cell.first].span))
        })
    }

    /// About how long the outlines of the characters are that are span `index`'s own
    fn outlined(&self, index: usize) -> f64 {
        // that of a character is about this many times as long as it is high
        const OUTLINE: f64 = 8.0;
        let parts = self.content.spans[index].parts.iter();
        let chars = parts.filter_map(|part| match part {
            Part::Chars(chars) => Some(chars),
            Part::Span(_) => None,
        });
        let wide = chars.flat_map(|chars| self.cells(chars).map(|(_, place, _)| place.stretch));
        OUTLINE * f64::from(self.style(index).font_size()) * wide.map(|w| w.max(1.0)).sum::<f64>()
    }

    /// From the coordinates of a cell of `span` (its origin at its start, on its baseline) to the
    /// user space
    fn frame(&self, place: &Place, span: usize) -> Affine {
        self.frame_at(place, self.lines[span].1)
    }

    /// From the coordinates of a cell whose origin is `down` below the line to the user space
    fn frame_at(&self, place: &Place, down: f64) -> Affine {
        place.line
            * Affine::translate((place.x, down))
            * Affine::rotate(place.rotate)
            * Affine::scale_non_uniform(place.stretch, 1.0)
    }

    /// The box of a cell in its coordinates
    fn cell_box(&self, cell: &Cell, span: usize) -> Rect {
        let line = &self.lines[span].0;
        let advance = cell.advance;
        match cell.upright {
            Some(_) => {
                let middle = -self.central(span);
                let half = (line.ascent + line.descent) / 2.0;
                Rect::new(0.0, middle - half, advance, middle + half).abs()
            }
            None => Rect::new(0.0, -line.ascent, advance, line.descent).abs(),
        }
    }

    /// How far the central baseline of `span` is above its alphabetic one
    fn central(&self, span: usize) -> f64 {
        let line = &self.lines[span].0;
        (line.ascent - line.descent) / 2.0
    }

    /// The glyphs of the cells in `chars`
    fn glyphs(&self, chars: &std::ops::Range<usize>) -> Vec<Glyphs> {
        let mut out: Vec<Glyphs> = Vec::new();
        for (cell, place, span) in self.cells(chars) {
            if cell.glyphs.is_empty() {
                continue;
            }
            let plain = !place.alone
                && place.rotate == 0.0
                && place.stretch == 1.0
                && cell.upright.is_none();
            let (transform, x) = match plain {
                true => {
                    let down = Affine::translate((0.0, self.lines[span].1));
                    (place.line * down, place.x as f32)
                }
                false => {
                    let upright = cell
                        .upright
                        .map(|upright| Affine::translate((0.0, -self.central(span))) * upright);
                    (self.frame(place, span) * upright.unwrap_or_default(), 0.0)
                }
            };
            let glyphs = cell.glyphs.iter().map(|glyph| acde_scene::Glyph {
                id: glyph.id,
                x: x + glyph.x,
                y: glyph.y,
            });
            match out.last_mut() {
                Some(last)
                    if plain
                        && Arc::ptr_eq(&last.face, &cell.face)
                        && last.transform == transform =>
                {
                    last.glyphs.extend(glyphs);
                }
                _ => out.push(Glyphs {
                    face: cell.face.clone(),
                    transform,
                    glyphs: glyphs.collect(),
                }),
            }
        }
        out
    }
}

/// Where the baseline that `alignment-baseline` or `dominant-baseline` names is above the alphabetic
/// one
fn above(name: DominantBaseline, line: &LineMetrics) -> f64 {
    use DominantBaseline as B;
    match name {
        B::Auto | B::Alphabetic => 0.0,
        B::TextTop => line.ascent,
        B::TextBottom | B::Ideographic => -line.descent,
        B::Middle => line.x_height / 2.0,
        B::Central => (line.ascent - line.descent) / 2.0,
        B::Hanging => line.ascent * 0.8,
        B::Mathematical => line.ascent / 2.0,
    }
}

fn aligned(name: AlignmentBaseline) -> Option<DominantBaseline> {
    use AlignmentBaseline as A;
    Some(match name {
        A::Baseline => return None,
        A::Alphabetic => DominantBaseline::Alphabetic,
        A::TextTop => DominantBaseline::TextTop,
        A::TextBottom => DominantBaseline::TextBottom,
        A::Ideographic => DominantBaseline::Ideographic,
        A::Middle => DominantBaseline::Middle,
        A::Central | A::WebkitBaselineMiddle => DominantBaseline::Central,
        A::Hanging => DominantBaseline::Hanging,
        A::Mathematical => DominantBaseline::Mathematical,
    })
}

impl<'d> Builder<'d> {
    /// The `<text>` element `node`
    #[inline(never)]
    pub(super) fn text(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Drawn> {
        let laid = self.lay_text(node, element, style, cx)?;
        let items = self.text_parts(&laid, 0, cx);
        let ink = items.iter().fold(None, |all, item| union(all, item.ink));
        Some(Drawn {
            bounds: laid.bounds,
            ink,
            ..self.group(None, Affine::IDENTITY, items)
        })
    }

    /// The outlines of the glyphs of the `<text>` element `node` that show, and its bounding box
    pub(super) fn text_outline(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<(BezPath, Option<Rect>)> {
        let laid = self.lay_text(node, element, style, cx)?;
        let mut path = BezPath::new();
        for span in &laid.content.spans {
            if *span.style.groups.visibility() != Visibility::Visible {
                continue;
            }
            for part in &span.parts {
                if let Part::Chars(chars) = part {
                    let glyphs = laid.glyphs(chars);
                    let mut glyphs = glyphs.iter();
                    if !glyphs.all(|g| g.add_outlines(&mut path, |more| self.may_have(more))) {
                        return None;
                    }
                }
            }
        }
        Some((path, laid.bounds))
    }

    /// The characters of `node`, the `<text>` element `whole` or one in it
    pub(in crate::svg) fn text_characters(
        &mut self,
        (whole, element): (NodeId, &'d ElementData),
        style: &Arc<ComputedStyle>,
        node: NodeId,
        cx: &Cx<'_>,
    ) -> Option<Vec<Character>> {
        let laid = self.lay_text(whole, element, style, cx)?;
        let content = &laid.content;
        let Some(index) = content.spans.iter().position(|span| span.node == node) else {
            return Some(Vec::new());
        };
        // the cell of each character: that which starts with it or before it
        let mut cells: Vec<Option<usize>> = vec![None; content.chars.len()];
        for (index, cell) in laid.cells.iter().enumerate() {
            cells[cell.first] = Some(index);
        }
        for at in 1..cells.len() {
            cells[at] = cells[at].or(cells[at - 1]);
        }
        let mut out = Vec::new();
        for at in content.counted(index) {
            let shown = cells[at].and_then(|index| {
                let (cell, place) = (&laid.cells[index], laid.places[index].as_ref()?);
                let span = content.chars[cell.first].span;
                let frame = laid.frame(place, span);
                // where it was put: which of its baselines is there does not count
                let line = &laid.lines[span];
                let put = laid.frame_at(place, line.1 - line.2);
                let [a, b, ..] = frame.as_coeffs();
                let angle = b.atan2(a).to_degrees();
                Some(Character {
                    start: put * Point::ORIGIN,
                    end: put * Point::new(cell.advance, 0.0),
                    extent: frame.transform_rect_bbox(laid.cell_box(cell, span)),
                    angle: if angle.abs() < 1e-9 { 0.0 } else { angle },
                    // of a ligature, the first has all of it
                    advance: if cell.first == at {
                        cell.advance * place.stretch
                    } else {
                        0.0
                    },
                })
            });
            let units = content.text[content.chars[at].at..].chars().next();
            let units = units.map_or(1, char::len_utf16);
            let first = shown.unwrap_or_default();
            out.push(first);
            // the advance is that of the first unit
            let others = Character {
                advance: 0.0,
                ..first
            };
            out.extend(std::iter::repeat_n(others, units - 1));
        }
        Some(out)
    }

    fn lay_text(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Laid<'d>> {
        if !self.may_have_written(node) {
            return None;
        }
        let content = self.characters(node, element, style, cx)?;
        if !self.may_have_chars(content.chars.len()) {
            return None;
        }
        let flow = Flow::of(style);
        let cells = self.shape_text(&content);
        let paths = (0..content.spans.len()).map(|index| self.text_path(&content, index, cx));
        let paths: Vec<Option<Along>> = paths.collect();
        let index = ByChar::new(&cells);
        let places = self.place_text(&content, &cells, &index, &paths, cx, flow);
        let lines = self.baselines(&content);
        let mut laid = Laid {
            content,
            cells,
            places,
            index,
            lines,
            centered: shape::is_centered(style),
            bounds: None,
        };
        let all = 0..laid.content.chars.len();
        laid.bounds = laid.cells(&all).fold(None, |bounds, (cell, place, span)| {
            let own = laid.cell_box(cell, span);
            let own = laid.frame(place, span).transform_rect_bbox(own);
            union(bounds, own.is_finite().then_some(own))
        });
        Some(laid)
    }

    /// The metrics of each span, how far its baseline is below the line's, and how much of that is for
    /// the baseline it is aligned by
    fn baselines(&self, content: &Content<'_>) -> Vec<(LineMetrics, f64, f64)> {
        let fonts = &self.page.font_ctx;
        let mut fonts = fonts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // the shifts of the spans around each, itself included
        let mut shifts: Vec<f64> = Vec::with_capacity(content.spans.len());
        let mut out: Vec<(LineMetrics, f64, f64)> = Vec::with_capacity(content.spans.len());
        let centered = shape::is_centered(&content.spans[0].style);
        for span in &content.spans {
            let groups = &span.style.groups;
            let line =
                crate::font_metrics::line_metrics(&mut fonts, &span.style, span.style.font_size());
            let around = span.parent.map_or(0.0, |parent| shifts[parent]);
            let shift = match groups.baseline_shift() {
                BaselineShiftOf::Sub => (line.ascent + line.descent) / 2.0,
                BaselineShiftOf::Super => -(line.ascent + line.descent) / 2.0,
                BaselineShiftOf::Length(length) => {
                    -f64::from(length.resolve(span.style.font_size()))
                }
                BaselineShiftOf::Top | BaselineShiftOf::Center | BaselineShiftOf::Bottom => 0.0,
            };
            shifts.push(around + shift);
            let name = aligned(*groups.alignment_baseline());
            let name = name.unwrap_or(match groups.dominant_baseline() {
                DominantBaseline::Auto if centered => DominantBaseline::Central,
                other => *other,
            });
            let above = above(name, &line);
            out.push((line, around + shift + above, above));
        }
        out
    }

    /// The path of span `index` of `content`, when it is a `<textPath>` with one
    fn text_path(&mut self, content: &Content<'d>, index: usize, cx: &Cx<'_>) -> Option<Along> {
        let span = &content.spans[index];
        if !span.is_path() {
            return None;
        }
        let attr = |name: &str| span.element.shown(LocalName::from(name));
        let own = attr("path").and_then(|text| {
            let commands = acss::values::svg::path_up_to_an_error(text);
            Some((crate::css_paths::svg_path(&commands)?.path, None))
        });
        let (path, written) = own.or_else(|| {
            let target = self.target_here(super::href(span.element)?)?;
            let element = self.svg_element(target)?;
            let style = self.own_style(target)?;
            let path = self.outline_followed(element, &style, &cx.metrics)?;
            let (w, h) = cx.metrics.viewport;
            let transform = transform_about(&style, Rect::new(0.0, 0.0, w, h));
            let path = transform.unwrap_or_default() * path;
            Some((path, written_length(&style)))
        })?;
        if !path.is_finite() {
            return None;
        }
        let offset = attr("startOffset").and_then(Length::parse);
        Some(Along::new(&path, attr("side") == Some("right"), |length| {
            let Some(offset) = offset else { return 0.0 };
            let along = offset.resolve(length, &cx.metrics, &span.style);
            match written {
                // a percentage is of the path itself
                Some(written) if !offset.is_percent() && along != 0.0 => along * (length / written),
                _ => along,
            }
        }))
    }

    /// What is in span `index` as items, in the user space of the `<text>`
    fn text_parts(&mut self, laid: &Laid<'d>, index: usize, cx: &Cx<'_>) -> Vec<Item> {
        let mut out = Vec::new();
        let style = laid.style(index);
        let paints = self.text_paints(style, laid, cx);
        let pen = self.pen(style, cx, None, || laid.outlined(index));
        for part in &laid.content.spans[index].parts {
            match part {
                Part::Chars(chars) => {
                    out.extend(self.text_piece(laid, index, chars, (&paints, pen.as_ref()), cx));
                }
                Part::Span(inner) => {
                    let items = self.text_parts(laid, *inner, cx);
                    if items.is_empty() {
                        continue;
                    }
                    let span = &laid.content.spans[*inner];
                    let drawn = self.group(None, Affine::IDENTITY, items);
                    // what its effects are in units of is the box of the whole text (SVG 2 §8.10)
                    let (own, bounds) = (drawn.bounds, laid.bounds);
                    let drawn = Drawn { bounds, ..drawn };
                    let effects = self.effects((span.node, &span.style), cx, &drawn, true);
                    let filter = effects.as_ref().and_then(|e| e.filter.as_ref());
                    let ink = filter.map_or(drawn.ink, |filter| Some(filter.region));
                    out.push(Item {
                        node: span.node,
                        owner: cx.owner.unwrap_or(span.node),
                        transform: Affine::IDENTITY,
                        bounds: own,
                        ink,
                        effects,
                        kind: drawn.kind,
                    });
                }
            }
        }
        out
    }

    /// What text in the `<text>` `laid` that is styled `style` is filled and stroked with
    fn text_paints(&mut self, style: &Arc<ComputedStyle>, laid: &Laid<'_>, cx: &Cx<'_>) -> Paints {
        Paints {
            fill: self.fill_of(style, cx, laid.bounds),
            stroke: self.stroke_of(style, cx, laid.bounds),
        }
    }

    /// The characters `chars`, which are span `index`'s own
    fn text_piece(
        &mut self,
        laid: &Laid<'d>,
        index: usize,
        chars: &std::ops::Range<usize>,
        (paints, pen): (&Paints, Option<&Pen>),
        cx: &Cx<'_>,
    ) -> Option<Item> {
        let span = &laid.content.spans[index];
        let groups = &span.style.groups;
        let cells: Vec<(Rect, Affine)> = laid
            .cells(chars)
            .map(|(cell, place, span)| (laid.cell_box(cell, span), laid.frame(place, span)))
            .collect();
        if cells.is_empty() {
            return None;
        }
        let bounds = cells.iter().map(|(rect, to)| to.transform_rect_bbox(*rect));
        let bounds = bounds.filter(|r| r.is_finite()).reduce(|a, b| a.union(b));
        let glyphs = laid.glyphs(chars);
        let visible = *groups.visibility() == Visibility::Visible;
        let (under, over) = match visible {
            true => self.text_decorations(laid, index, chars, cx),
            false => (Vec::new(), Vec::new()),
        };

        let past = match (pen, &paints.stroke) {
            (Some(pen), Some(_)) => {
                let past = reach(&pen.stroke);
                let around = Rect::ZERO.inflate(past, past);
                let space = pen.space.unwrap_or_default().inverse();
                // how far a move does not matter
                let [a, b, c, d, _, _] = space.as_coeffs();
                Affine::new([a, b, c, d, 0.0, 0.0]).transform_rect_bbox(around)
            }
            _ => Rect::ZERO,
        };
        let grown = |r: Rect| {
            let (x, y) = (past.width() / 2.0, past.height() / 2.0);
            r.inflate(x, y)
        };
        let mut ink = None;
        if visible {
            for run in &glyphs {
                let places = run
                    .glyphs
                    .iter()
                    .map(|g| run.face.reach + kurbo::Vec2::new(f64::from(g.x), f64::from(g.y)));
                let area = places.reduce(|a, b| a.union(b));
                let area = area.map(|r| grown(run.transform.transform_rect_bbox(r)));
                ink = union(ink, area.filter(|r| r.is_finite()));
            }
            for shape in under.iter().chain(&over) {
                let area = shape.path.bounding_box();
                let past = match (&shape.pen, &shape.stroke) {
                    (Some(pen), Some(_)) => reach(&pen.stroke),
                    _ => 0.0,
                };
                ink = union(ink, Some(area.inflate(past, past)));
            }
        }
        let shadows = shadows(&span.style);
        let shaded = shadows.iter().filter_map(|shadow| {
            let past = 3.0 * shadow.std_deviation;
            Some((ink? + shadow.offset).inflate(past, past))
        });
        let ink = shaded.fold(ink, |all, area| union(all, Some(area)));
        Some(Item {
            node: span.node,
            owner: cx.owner.unwrap_or(span.node),
            transform: Affine::IDENTITY,
            bounds,
            ink,
            effects: None,
            kind: Kind::Text(Box::new(Text {
                glyphs,
                fill: paints.fill.clone(),
                stroke: paints.stroke.clone().filter(|_| pen.is_some()),
                pen: pen.cloned(),
                order: order(groups.paint_order()),
                under,
                over,
                shadows,
                visible,
                pointer_events: crate::node::pointer_events(&span.style),
                cells,
            })),
        })
    }
}

fn shadows(style: &ComputedStyle) -> Vec<Shadow> {
    let shadows = style.groups.text_shadow().0.iter().map(|shadow| Shadow {
        color: super::style::color(style, &shadow.color, 1.0),
        offset: kurbo::Vec2::new(f64::from(shadow.x), f64::from(shadow.y)),
        std_deviation: f64::from(shadow.blur) / 2.0,
    });
    shadows.filter(|s| s.color.components[3] > 0.0).collect()
}

#[derive(Clone)]
struct Paints {
    fill: Option<Paint>,
    stroke: Option<Paint>,
}

impl Text {
    /// It with `color` as all its paints, as a shadow of it is
    pub fn in_color(&self, color: Color) -> Self {
        let tinted = |paint: &Option<Paint>| {
            let opacity = match paint.as_ref()? {
                Paint::Solid(own) => own.components[3],
                Paint::Gradient(..) => 1.0,
                Paint::Pattern(_, opacity) => *opacity,
            };
            Some(Paint::Solid(color.multiply_alpha(opacity)))
        };
        let lines = |lines: &[Shape]| -> Vec<Shape> {
            let tint = |line: &Shape| Shape {
                path: line.path.clone(),
                rule: line.rule,
                fill: tinted(&line.fill),
                stroke: tinted(&line.stroke),
                pen: line.pen.clone(),
                order: line.order,
                markers: Vec::new(),
                visible: line.visible,
                pointer_events: line.pointer_events,
            };
            lines.iter().map(tint).collect()
        };
        Self {
            fill: tinted(&self.fill),
            stroke: tinted(&self.stroke),
            under: lines(&self.under),
            over: lines(&self.over),
            shadows: Vec::new(),
            glyphs: self.glyphs.clone(),
            pen: self.pen.clone(),
            order: self.order,
            visible: self.visible,
            pointer_events: self.pointer_events,
            cells: self.cells.clone(),
        }
    }

    /// Its stroke bounding box, `bounds` being the one of its fill
    pub(super) fn stroke_box(&self, bounds: Option<Rect>) -> Option<Rect> {
        let mut path = BezPath::new();
        for (cell, to) in &self.cells {
            path.extend(*to * cell.to_path(0.1));
        }
        let shape = Shape {
            path,
            rule: Fill::NonZero,
            fill: None,
            stroke: self.stroke.clone(),
            pen: self.pen.clone(),
            order: self.order,
            markers: Vec::new(),
            visible: self.visible,
            pointer_events: self.pointer_events,
        };
        shape.stroke_box(bounds)
    }
}
