//! acrender: `<mo>` (MathML Core §3.2.4): what an operator is by its attributes, its text and where it stands, the
//! operator at the core of an element, and the glyph it is drawn with.

use acss::properties::keywords::{Direction, MathStyle};
use taffy::{
    CoreStyle as _, LayoutInput, LayoutOutput, MaybeMath as _, MaybeResolve as _, Rect, RunMode,
    Size, SizingMode,
};

use super::font::{Axis, Extent, MathFont, Shape};
use super::{Ink, MathBox, dictionary};
use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::Node;
use crate::{BaseDocument, NodeId};

/// Where an operator stands in its row
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Form {
    Prefix,
    Infix,
    Postfix,
}

bitflags::bitflags! {
    /// What an operator does
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub(super) struct Traits: u8 {
        /// It is as large as what is beside, over or under it
        const STRETCHY = 1;
        /// It stretches as far over the axis as under it
        const SYMMETRIC = 1 << 1;
        /// It is larger in display style
        const LARGE = 1 << 2;
        /// What is under and over it is beside it where there is little room
        const MOVES_LIMITS = 1 << 3;
    }
}

/// How large what an operator is with is
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Stretch {
    /// So far over and under the baseline
    Down(f32, f32),
    /// So wide
    Across(f32),
}

pub(super) struct Operator {
    /// Its character, when it is one
    pub character: Option<char>,
    pub lspace: f32,
    pub rspace: f32,
    pub traits: Traits,
    pub axis: Axis,
}

/// What an `<mo>` is drawn as in place of its text
struct Drawn {
    shape: Shape,
    axis: Axis,
    ascent: f32,
    descent: f32,
    width: f32,
}

fn flag(node: &Node, name: &str) -> Option<bool> {
    let value = node.attr(markup5ever::LocalName::from(name))?;
    match value {
        value if value.eq_ignore_ascii_case("true") => Some(true),
        value if value.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

impl BaseDocument {
    /// The boxes in the flow of `node`, which is one of math
    pub(super) fn math_children(&self, node: NodeId) -> Vec<NodeId> {
        let children = self.nodes[node].layout_children.borrow();
        let children = children.iter().flatten().copied();
        children
            .filter(|&child| {
                let child = &self.nodes[child];
                !child.is_out_of_flow() && child.taffy_display() != taffy::Display::None
            })
            .collect()
    }

    fn is_space_like(&self, node: NodeId) -> bool {
        match self.nodes[node].math_box() {
            Some(MathBox::Space) => true,
            Some(MathBox::Token) => {
                (self.nodes[node].element_data()).is_some_and(|el| &*el.name.local == "mtext")
            }
            Some(MathBox::Row | MathBox::Padded) => {
                let mut children = self.math_children(node).into_iter();
                children.all(|child| self.is_space_like(child))
            }
            _ => false,
        }
    }

    /// The operator that `node` is, or is one with something about it (§3.2.4.1)
    pub(super) fn embellished_core(&self, node: NodeId) -> Option<NodeId> {
        match self.nodes[node].math_box()? {
            MathBox::Operator => Some(node),
            MathBox::Fraction | MathBox::Scripts(_) | MathBox::UnderOver(_) => {
                let first = self.math_children(node).first().copied()?;
                self.embellished_core(first)
            }
            MathBox::Row | MathBox::Padded => {
                let mut core = None;
                for child in self.math_children(node) {
                    if self.is_space_like(child) {
                        continue;
                    }
                    if core.is_some() {
                        return None;
                    }
                    core = Some(self.embellished_core(child)?);
                }
                core
            }
            _ => None,
        }
    }

    /// The form of `mo`, and whether the page says it
    fn form_of(&self, mo: &Node) -> (Form, bool) {
        let said = mo.attr(markup5ever::LocalName::from("form"));
        let said = said.and_then(|said| {
            let forms = [
                ("prefix", Form::Prefix),
                ("infix", Form::Infix),
                ("postfix", Form::Postfix),
            ];
            let mut forms = forms.into_iter();
            forms.find(|(name, _)| said.eq_ignore_ascii_case(name))
        });
        if let Some((_, form)) = said {
            return (form, true);
        }
        let siblings = mo.parent.map(|parent| &self.nodes[parent].children);
        let elements = siblings.into_iter().flatten().copied();
        let elements: Vec<_> = elements.filter(|&id| self.nodes[id].is_element()).collect();
        let is_first = elements.first() == Some(&mo.id);
        let is_last = elements.last() == Some(&mo.id);
        let form = match (is_first, is_last) {
            (true, false) => Form::Prefix,
            (false, true) => Form::Postfix,
            _ => Form::Infix,
        };
        (form, false)
    }

    pub(super) fn operator(&self, mo: NodeId) -> Operator {
        let node = &self.nodes[mo];
        // (an element in it makes it another thing than an operator of the dictionary)
        let is_text = !node
            .children
            .iter()
            .any(|&child| self.nodes[child].is_element());
        let text = if is_text {
            node.text_content()
        } else {
            String::new()
        };
        let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
        let mut characters = text.chars();
        let first = characters.next();
        let character = first.filter(|_| {
            // (one with a stroke or a line through it is the same operator)
            let rest = characters.as_str();
            rest.is_empty() || matches!(rest, "\u{338}" | "\u{20d2}")
        });
        let (form, is_said) = self.form_of(node);
        let entry = match character {
            Some(character) => dictionary::entry(character.encode_utf8(&mut [0; 4]), form, is_said),
            None => dictionary::entry(text, form, is_said),
        };
        let mut traits = entry.traits;
        for (name, of) in [
            ("stretchy", Traits::STRETCHY),
            ("symmetric", Traits::SYMMETRIC),
            ("largeop", Traits::LARGE),
            ("movablelimits", Traits::MOVES_LIMITS),
        ] {
            if let Some(on) = flag(node, name) {
                traits.set(of, on);
            }
        }
        let em = node
            .style()
            .map_or(0.0, |style| crate::acss_to_parley::font_size(style));
        let space = |name, default: f32| {
            let said = self.math_length(mo, name, Some(default * em));
            said.unwrap_or(default * em).max(0.0)
        };
        let axis = match character.is_some_and(dictionary::stretches_across) {
            true => Axis::Across,
            false => Axis::Down,
        };
        Operator {
            character: character.filter(|_| text.chars().nth(1).is_none()),
            lspace: space("lspace", entry.lspace),
            rspace: space("rspace", entry.rspace),
            traits,
            axis,
        }
    }

    /// The operator at the core of `node`, when it stretches along `axis`
    pub(super) fn math_stretches(&self, node: NodeId, axis: Axis) -> bool {
        self.embellished_core(node).is_some_and(|core| {
            let operator = self.operator(core);
            operator.traits.contains(Traits::STRETCHY) && operator.axis == axis
        })
    }

    /// The glyph `mo` is drawn with, when it is not its text
    fn drawn_operator(&self, mo: NodeId) -> Option<(MathFont, Drawn)> {
        let operator = self.operator(mo);
        let node = &self.nodes[mo];
        let style = node.style()?;
        let font = MathFont::of(&mut self.lock_fonts(), style)?;
        let character = match *style.groups.direction() {
            Direction::Rtl => mirrored(operator.character?),
            Direction::Ltr => operator.character?,
        };
        let glyph = font.glyph(character)?;
        let is_display = *style.groups.math_style() == MathStyle::Normal;
        let stretch = node.math_data().and_then(|data| data.stretch);
        // (one that is to be as wide as something is its text where there is nothing)
        let is_text = operator.axis == Axis::Across && !matches!(stretch, Some(Stretch::Across(_)));
        if operator.traits.contains(Traits::STRETCHY)
            && !is_text
            && font.stretches(glyph, operator.axis)
        {
            let drawn = match operator.axis {
                Axis::Down => {
                    let target = match stretch {
                        Some(Stretch::Down(ascent, descent)) => Some((ascent, descent)),
                        _ => None,
                    };
                    self.stretched_down(mo, (&font, glyph), &operator, target)
                }
                Axis::Across => {
                    let width = match stretch {
                        Some(Stretch::Across(width)) => width,
                        _ => 0.0,
                    };
                    let shape = font.stretched(glyph, Axis::Across, width);
                    Drawn {
                        ascent: shape.extent.ascent,
                        descent: shape.extent.descent,
                        width: shape.width,
                        shape,
                        axis: Axis::Across,
                    }
                }
            };
            return Some((font, drawn));
        }
        if operator.traits.contains(Traits::LARGE) && is_display {
            let shape = font.stretched(glyph, Axis::Down, font.largest_operator_min());
            let Extent { ascent, descent } = match operator.traits.contains(Traits::SYMMETRIC) {
                true => shape.extent.about(font.axis()),
                false => shape.extent,
            };
            let drawn = Drawn {
                ascent,
                descent,
                width: shape.width,
                shape,
                axis: Axis::Down,
            };
            return Some((font, drawn));
        }
        None
    }

    fn stretched_down(
        &self,
        mo: NodeId,
        (font, glyph): (&MathFont, skrifa::GlyphId),
        operator: &Operator,
        target: Option<(f32, f32)>,
    ) -> Drawn {
        let (mut ascent, mut descent) = target.unwrap_or_default();
        let is_about_axis = target.is_some() && operator.traits.contains(Traits::SYMMETRIC);
        if is_about_axis {
            let axis = font.axis();
            let half = (ascent - axis).max(descent + axis);
            (ascent, descent) = (half + axis, half - axis);
        }
        let own = font.extent(glyph);
        let own = own.ascent + own.descent;
        let least = self
            .math_length(mo, "minsize", Some(own))
            .unwrap_or(own)
            .max(0.0);
        let most = self
            .math_length(mo, "maxsize", Some(own))
            .unwrap_or(f32::MAX);
        let most = most.max(least);
        let size = ascent + descent;
        if size <= 0.0 {
            let axis = target.map_or(0.0, |_| font.axis());
            (ascent, descent) = (least / 2.0 + axis, least / 2.0 - axis);
        } else if size < least || size > most {
            let now = size.clamp(least, most);
            let axis = font.axis();
            ascent = (ascent - axis).max(0.0) * now / size + axis;
            descent = now - ascent;
        }
        let shape = font.stretched(glyph, Axis::Down, ascent + descent);
        let over = match is_about_axis {
            true => shape.size / 2.0 + font.axis(),
            false => (shape.size + ascent - descent) / 2.0,
        };
        Drawn {
            ascent: over,
            descent: shape.size - over,
            width: font.widest(glyph),
            shape,
            axis: Axis::Down,
        }
    }
}

impl LayoutPassState<'_> {
    /// A token: a box as high as the ink of its text is, when that is all there is in it and it is
    /// on one line (§3.2.1.1), or as the glyph of an operator
    pub(in crate::layout) fn compute_math_token(
        &mut self,
        token: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let mut output = self.compute_inline_layout(token, inputs, None);
        let drawn = match self.nodes[token].math_box() {
            Some(MathBox::Operator) => self.doc.drawn_operator(token),
            _ => None,
        };
        let shift = self.shift_of_token(token, drawn.as_ref().map(|(_, drawn)| drawn));
        if self.nodes[token].baseline_shift() != shift {
            self.nodes[token].layout_data_mut().baseline_shift = shift;
            output = self.compute_inline_layout(token, inputs, None);
        }
        if let Some(size) = self.said_size(token, inputs, output.size) {
            let inputs = LayoutInput {
                known_dimensions: size.map(Some),
                ..inputs
            };
            output = self.compute_inline_layout(token, inputs, None);
        }
        output.scrollable_overflow_rect = taffy::ScrollableOverflow::ZERO;
        if inputs.run_mode != RunMode::PerformLayout {
            return output;
        }
        let edges = {
            let style = self.layout_style_of(&self.nodes[token]);
            let basis = inputs.parent_size.width;
            super::edges_of(&style, basis)
        };
        let italic = drawn.as_ref().map_or(0.0, |(_, drawn)| drawn.shape.italic);
        let ink = drawn.map(|(font, drawn)| {
            // (its own padding, without what makes the box as large as the glyph)
            let corner = (edges.left - shift.left, edges.top - shift.top);
            let down = match drawn.axis {
                Axis::Across => corner.1 + drawn.ascent,
                Axis::Down => corner.1 + drawn.ascent + drawn.descent,
            };
            Ink {
                bars: Vec::new(),
                glyphs: Some(font.placed(&drawn.shape, drawn.axis, (corner.0, down))),
                covers_text: true,
            }
        });
        let data = self.nodes[token].math_data_mut();
        data.italic = italic;
        data.ink = ink.unwrap_or_default();
        output
    }

    /// The size its style gives a token that is `now` large. (What makes it as large as its ink is
    /// padding, which is no part of the size a style says.)
    fn said_size(&self, token: NodeId, inputs: LayoutInput, now: Size<f32>) -> Option<Size<f32>> {
        if inputs.sizing_mode != SizingMode::InherentSize {
            return None;
        }
        let shift = self.nodes[token].baseline_shift();
        let style = self.layout_style_of(&self.nodes[token]);
        let around = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => {
                let edges = super::edges_of(&style, inputs.parent_size.width).sum_axes();
                edges - shift.sum_axes()
            }
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let within = inputs.parent_size;
        let own = style.size().maybe_resolve(within, resolve_calc_value);
        let limits = (style.min_size(), style.max_size());
        let least = limits.0.maybe_resolve(within, resolve_calc_value);
        let most = limits.1.maybe_resolve(within, resolve_calc_value);
        let size = (inputs.known_dimensions)
            .or(own.maybe_add(around))
            .unwrap_or(now)
            .maybe_clamp(least.maybe_add(around), most.maybe_add(around));
        let size = inputs.known_dimensions.unwrap_or(size);
        (size != now).then_some(size)
    }

    /// What makes the box of a token as large as its ink is in place of its line
    fn shift_of_token(&self, token: NodeId, drawn: Option<&Drawn>) -> Rect<f32> {
        let node = &self.nodes[token];
        let scale = self.doc.viewport.scale();
        let text = node
            .element_data()
            .and_then(|el| el.inline_layout_data.as_deref());
        let Some(text) = text else {
            return Rect::ZERO;
        };
        let mut lines = text.layout.lines();
        let (Some(line), None) = (lines.next(), lines.next()) else {
            return Rect::ZERO;
        };
        let is_text = (node.children.iter()).all(|&child| !self.nodes[child].is_element());
        if !is_text || node.before().is_some() || node.after().is_some() {
            return Rect::ZERO;
        }
        let metrics = line.metrics();
        let over = metrics.baseline - metrics.block_min_coord;
        let under = metrics.block_max_coord - metrics.baseline;
        let width = metrics.advance;
        let (ascent, descent, wider) = match drawn {
            Some(drawn) => (drawn.ascent, drawn.descent, drawn.width - width / scale),
            None => {
                let (ascent, descent) = ink_of(&line);
                (ascent / scale, descent / scale, 0.0)
            }
        };
        Rect {
            left: 0.0,
            right: wider,
            top: ascent - over / scale,
            bottom: descent - under / scale,
        }
    }
}

/// What `character` is in text from right to left
fn mirrored(character: char) -> char {
    use icu_properties::{CodePointMapData, props::BidiMirroringGlyph};
    let of = CodePointMapData::<BidiMirroringGlyph>::new().get(character);
    of.mirroring_glyph.unwrap_or(character)
}

/// How far the glyphs of a line reach over and under its baseline, in device pixels
fn ink_of<B: parley::Brush>(line: &parley::Line<'_, B>) -> (f32, f32) {
    use skrifa::instance::Size;
    let mut ink: Option<(f32, f32)> = None;
    for item in line.items() {
        let parley::PositionedLayoutItem::GlyphRun(run) = item else {
            continue;
        };
        let font = run.run().font();
        let Ok(read) = skrifa::FontRef::from_index(font.data.as_ref(), font.index) else {
            continue;
        };
        let coords: Vec<skrifa::instance::NormalizedCoord> = (run.run().normalized_coords().iter())
            .map(|coord| skrifa::instance::NormalizedCoord::from_bits(coord.to_bits()))
            .collect();
        let location = skrifa::instance::LocationRef::new(&coords);
        let metrics = skrifa::metrics::GlyphMetrics::new(&read, Size::unscaled(), location);
        let units = skrifa::metrics::Metrics::new(&read, Size::unscaled(), location).units_per_em;
        let unit = run.run().font_size() / f32::from(units).max(1.0);
        for glyph in run.glyphs() {
            let Some(bounds) = metrics.bounds(skrifa::GlyphId::new(glyph.id as _)) else {
                continue;
            };
            if bounds.x_max <= bounds.x_min && bounds.y_max <= bounds.y_min {
                continue;
            }
            let (over, under) = (bounds.y_max * unit - glyph.y, glyph.y - bounds.y_min * unit);
            ink = Some(match ink {
                Some((ascent, descent)) => (ascent.max(over), descent.max(under)),
                None => (over, under),
            });
        }
    }
    ink.unwrap_or_default()
}
