//! `text-decoration` in a `<text>`: lines painted as the element that has them is

use std::ops::Range;
use std::sync::Arc;

use acde_scene::peniko::Fill;
use acss::ComputedStyle;
use acss::properties::keywords::TextDecorationStyle;
use acss::values::decoration::{DecorationLine, ThicknessOf};
use acss::values::length::ComputedMargin;
use kurbo::{Affine, BezPath, Rect, Shape as _};

use super::super::Shape;
use super::super::build::{Builder, Cx};
use super::super::shape::order;
use super::{Laid, Paints};
use crate::layout::decoration::decorates;

/// acss's `text-decoration-line` bits
const UNDERLINE: u8 = 1;
const OVERLINE: u8 = 2;
const LINE_THROUGH: u8 = 4;

/// How many dashes, dots and waves the lines of one tree may have; the lines past it are solid
pub(in super::super) const MAX_MARKS: usize = 1 << 16;

/// How many stretches the lines of one tree may have; those past it are left out. A text in n elements
/// with lines has n of them, so they grow with the square of what is written
pub(in super::super) const MAX_STRETCHES: usize = 1 << 16;

/// A stretch of a line: from its coordinates to the user space, and from where to where along it
struct Stretch {
    frame: Affine,
    from: f64,
    to: f64,
    alone: bool,
}

/// An element whose `text-decoration` the text in it has, and those around it
pub(in super::super) struct Decorating<'a> {
    style: Arc<ComputedStyle>,
    around: Option<&'a Decorating<'a>>,
}

/// Runs `within` with what is in an element styled `style`, which is not of a `<text>`
pub(in super::super) fn with_lines<T>(
    style: &Arc<ComputedStyle>,
    cx: &Cx<'_>,
    within: impl FnOnce(&Cx<'_>) -> T,
) -> T {
    if !decorates(style) {
        return within(cx);
    }
    let own = Decorating {
        style: style.clone(),
        around: cx.lines,
    };
    within(&Cx {
        lines: Some(&own),
        ..*cx
    })
}

impl<'d> Builder<'d> {
    /// The lines under and over the characters `chars` of span `index`
    pub(super) fn text_decorations(
        &mut self,
        laid: &Laid<'d>,
        index: usize,
        chars: &Range<usize>,
        cx: &Cx<'_>,
    ) -> (Vec<Shape>, Vec<Shape>) {
        let (mut under, mut over) = (Vec::new(), Vec::new());
        let inside = laid.content.around(index).map(|span| laid.style(span));
        let outside = std::iter::successors(cx.lines, |lines| lines.around).map(|l| &l.style);
        let decorating: Vec<_> = inside.chain(outside).collect();
        let mut found = None;
        // the outermost first
        for &style in decorating.iter().rev() {
            let groups = &style.groups;
            let DecorationLine::Lines(lines) = groups.text_decoration_line() else {
                continue;
            };
            if !decorates(style) {
                continue;
            }
            // as thick as the text is large, and where its font says, not that of what decorates it
            let size = f64::from(laid.style(index).font_size());
            let metrics = laid.lines[index].0;
            let thickness = match groups.text_decoration_thickness() {
                ThicknessOf::Length(length) => f64::from(length.resolve(size as f32)),
                ThicknessOf::FromFont => metrics.underline.1,
                ThicknessOf::Auto => size / 10.0,
            };
            if thickness.is_nan()
                || thickness <= 0.0
                || lines & (UNDERLINE | OVERLINE | LINE_THROUGH) == 0
            {
                continue;
            }
            let position = groups.text_underline_position();
            let offset = match groups.text_underline_offset() {
                ComputedMargin::Lp(length) => Some(f64::from(length.resolve(size as f32))),
                ComputedMargin::Auto => None,
            };
            let below = if position.line == Some(true) || laid.centered {
                metrics.descent + thickness / 2.0 + offset.unwrap_or(0.0)
            } else if position.line == Some(false) {
                metrics.underline.0 + offset.unwrap_or(0.0)
            } else {
                thickness / 2.0 + offset.unwrap_or_else(|| (thickness / 2.0).max(1.0))
            };
            let kinds = [
                (UNDERLINE, below, 1.0),
                (OVERLINE, -metrics.ascent - thickness / 2.0, -1.0),
                (LINE_THROUGH, -metrics.ascent / 3.0, 1.0),
            ];
            let stretches = &*found.get_or_insert_with(|| stretches(laid, chars));
            let mut paints = None;
            for (kind, y, away) in kinds {
                if lines & kind == 0 {
                    continue;
                }
                let Some(left) = self.stretches.checked_sub(stretches.len().max(1)) else {
                    if self.stretches > 0 {
                        self.stretches = 0;
                        log::warn!("an SVG has more than {MAX_STRETCHES} lines on its texts");
                    }
                    return (under, over);
                };
                self.stretches = left;
                let mut path = BezPath::new();
                for part in stretches {
                    let line = Line {
                        from: part.from,
                        to: part.to,
                        y,
                        thickness,
                        away,
                    };
                    path.extend(
                        part.frame * line.path(*groups.text_decoration_style(), &mut self.marks),
                    );
                }
                if path.is_empty() || !path.is_finite() {
                    continue;
                }
                let pen = self.pen(style, cx, None, || path.perimeter(0.1));
                let Paints { fill, stroke } = paints
                    .get_or_insert_with(|| self.text_paints(style, laid, cx))
                    .clone();
                let shape = Shape {
                    path,
                    rule: Fill::NonZero,
                    fill,
                    stroke: stroke.filter(|_| pen.is_some()),
                    pen,
                    order: order(groups.paint_order()),
                    markers: Vec::new(),
                    visible: true,
                    pointer_events: crate::node::pointer_events(style),
                };
                match kind {
                    LINE_THROUGH => over.push(shape),
                    _ => under.push(shape),
                }
            }
        }
        (under, over)
    }
}

/// The parts of lines the cells in `chars` cover, those that touch as one
fn stretches(laid: &Laid<'_>, chars: &Range<usize>) -> Vec<Stretch> {
    let mut out: Vec<Stretch> = Vec::new();
    for (cell, place, span) in laid.cells(chars) {
        if place.alone || place.rotate != 0.0 {
            out.push(Stretch {
                frame: laid.frame(place, span),
                from: 0.0,
                to: cell.advance
                    / if cell.upright.is_some() {
                        1.0
                    } else {
                        place.stretch
                    },
                alone: true,
            });
            continue;
        }
        let frame = place.line * Affine::translate((0.0, laid.lines[span].1));
        let (from, to) = (place.x, place.x + cell.advance * place.stretch);
        let near = |a: f64, b: f64| (a - b).abs() < 1e-3 * (1.0 + a.abs());
        match out.last_mut() {
            Some(last) if !last.alone && last.frame == frame && near(last.to, from) => last.to = to,
            _ => out.push(Stretch {
                frame,
                from,
                to,
                alone: false,
            }),
        }
    }
    out
}

struct Line {
    from: f64,
    to: f64,
    /// its middle
    y: f64,
    thickness: f64,
    /// which way is away from the text, for the second of two lines
    away: f64,
}

impl Line {
    fn path(&self, style: TextDecorationStyle, marks: &mut usize) -> BezPath {
        let (from, to) = (self.from.min(self.to), self.from.max(self.to));
        let (length, half) = (to - from, self.thickness / 2.0);
        let bar = |x0: f64, x1: f64, y: f64| Rect::new(x0, y - half, x1, y + half).to_path(0.1);
        let solid = bar(from, to, self.y);
        let mut along = |step: f64, mark: &mut dyn FnMut(f64)| {
            let count = (length / step).ceil();
            let few = count <= *marks as f64;
            if few {
                *marks -= count as usize;
                (0..count as usize).for_each(|n| mark(from + n as f64 * step));
            }
            few
        };
        let mut out = BezPath::new();
        match style {
            TextDecorationStyle::Solid => solid,
            TextDecorationStyle::Double => {
                out.extend(solid);
                out.extend(bar(from, to, self.y + self.away * (self.thickness + 1.0)));
                out
            }
            TextDecorationStyle::Dotted => {
                let few = along(2.0 * self.thickness, &mut |x| {
                    if x + self.thickness <= to {
                        let dot = kurbo::Circle::new((x + half, self.y), half);
                        out.extend(dot.to_path(0.01 * self.thickness));
                    }
                });
                if few { out } else { solid }
            }
            TextDecorationStyle::Dashed => {
                let (dash, gap) = match self.thickness >= 3.0 {
                    true => (2.0, 1.0),
                    false => (3.0, 2.0),
                };
                let few = along((dash + gap) * self.thickness, &mut |x| {
                    out.extend(bar(x, (x + dash * self.thickness).min(to), self.y));
                });
                if few { out } else { solid }
            }
            TextDecorationStyle::Wavy => {
                let half_wave = 2.0 * self.thickness;
                let mut wave = BezPath::new();
                wave.move_to((from, self.y));
                let mut up = -1.0;
                let few = along(half_wave, &mut |x| {
                    let end = (x + half_wave).min(to);
                    let peak = (f64::midpoint(x, end), self.y + up * half_wave);
                    wave.quad_to(peak, (end, self.y));
                    up = -up;
                });
                if !few {
                    return solid;
                }
                let stroke = kurbo::Stroke::new(self.thickness);
                kurbo::stroke(&wave, &stroke, &kurbo::StrokeOpts::default(), 0.05)
            }
        }
    }
}
