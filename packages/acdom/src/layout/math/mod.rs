//! acrender: formulas (MathML Core, <https://w3c.github.io/mathml-core/>). An element of MathML with `display:
//! math` is a box that puts the boxes in it where its own rules say: beside each other on one baseline
//! (`row`), one over another with a bar between them (`fraction`), under a radical (`radical`), small beside,
//! under or over a base (`scripts`, `limits`). What has text in it (`<mi>`, `<mn>`, `<mo>`, `<mtext>`,
//! `<ms>`) is a block container as any other, but as high as the ink of its text (`operator`), and an operator
//! may be a larger glyph of its font than its text is.
//!
//! The boxes in a formula are laid out one way only, as wide as they get without breaking lines, whatever the
//! size of the formula is asked for: measuring one leaves everything in it as laying it out does. An operator
//! that stretches is laid out twice, to be as large as what it stands beside.
//!
//! What is drawn that is no text (bars, radicals, larger glyphs) is kept with the box ([`MathData`]), and
//! painted by acrender in place of its lines or over its background.

mod dictionary;
mod font;
mod fraction;
mod length;
mod limits;
mod operator;
mod radical;
mod row;
mod scripts;
#[cfg(test)]
mod tests;

use acss::properties::keywords::{Direction, MathShift, MathStyle};
use acss::values::display::{Display as AcssDisplay, Inside, Internal, Outside};
use markup5ever::{LocalName, ns};
use taffy::{
    AvailableSpace, CoreStyle, Layout, LayoutInput, LayoutOutput, LayoutPartialTree as _, Line,
    MaybeMath as _, MaybeResolve as _, OofCandidates, Point, Rect, RequestedAxis,
    ResolveOrZero as _, RunMode, Size, SizingMode,
};

use self::font::MathFont;
use self::operator::Stretch;
use super::{LayoutPassState, resolve_calc_value};
use crate::node::{ElementData, Node};
use crate::{BaseDocument, NodeId, taffy_node_id};

/// What box a MathML element is
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MathBox {
    /// Text
    Token,
    Operator,
    /// `<mspace>`
    Space,
    /// Boxes beside each other: `<mrow>`, `<math>` and any element that is nothing else
    Row,
    /// The contents of an `<mtd>`, a row in a table cell
    Cell,
    Padded,
    Fraction,
    Radical {
        /// `<mroot>`
        has_degree: bool,
    },
    Scripts(Scripts),
    UnderOver(Limits),
}

/// Which scripts a base has
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Scripts {
    Sub,
    Sup,
    SubSup,
    Multi,
}

/// What a base has under and over it
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Limits {
    Under,
    Over,
    Both,
}

/// What a box of a formula keeps from its layout
#[derive(Clone, Debug, Default)]
pub struct MathData {
    /// How large what is around it said an operator in it is to be
    stretch: Option<Stretch>,
    /// How far the top of its glyph leans to the right
    italic: f32,
    pub(crate) ink: Ink,
}

/// What a box of a formula draws of its own
#[derive(Clone, Debug, Default)]
pub struct Ink {
    /// Lines, from the corner of the border box, in CSS px
    pub bars: Vec<Rect<f32>>,
    pub glyphs: Option<Glyphs>,
    /// Whether its text is not drawn, as the glyphs are what it stands for
    pub covers_text: bool,
}

/// Glyphs of one font, by their numbers and their places from the corner of the border box, in CSS px
#[derive(Clone, Debug)]
pub struct Glyphs {
    pub font: parley::FontData,
    pub size: f32,
    pub coords: Vec<i16>,
    pub glyphs: Vec<(u32, f32, f32)>,
    /// They are drawn the other way round, to the left of their places: a radical from right to left
    pub is_mirrored: bool,
}

fn is_mathml(element: &ElementData) -> bool {
    element.name.ns == ns!(mathml)
}

fn is_token(name: &str) -> bool {
    matches!(
        name,
        "mi" | "mn" | "mo" | "mtext" | "ms" | "annotation" | "annotation-xml"
    )
}

impl Node {
    /// Whether this is an element that `display: math` makes a block container
    pub(crate) fn is_math_token(&self) -> bool {
        self.element_data()
            .is_some_and(|el| is_mathml(el) && is_token(&el.name.local))
    }

    /// What it is of a formula, when it is a box of one
    pub(crate) fn math_box(&self) -> Option<MathBox> {
        let element = self.element_data().filter(|el| is_mathml(el))?;
        let name = &*element.name.local;
        match self.style()?.groups.display() {
            AcssDisplay::Pair {
                inside: Inside::Math,
                ..
            } => {}
            AcssDisplay::Internal(Internal::TableCell) if name == "mtd" => {
                return Some(MathBox::Cell);
            }
            _ => return None,
        }
        Some(match name {
            "mo" => MathBox::Operator,
            _ if is_token(name) => MathBox::Token,
            "mspace" => MathBox::Space,
            "mpadded" => MathBox::Padded,
            "mfrac" => MathBox::Fraction,
            "msqrt" => MathBox::Radical { has_degree: false },
            "mroot" => MathBox::Radical { has_degree: true },
            "msub" => MathBox::Scripts(Scripts::Sub),
            "msup" => MathBox::Scripts(Scripts::Sup),
            "msubsup" => MathBox::Scripts(Scripts::SubSup),
            "mmultiscripts" => MathBox::Scripts(Scripts::Multi),
            "munder" => MathBox::UnderOver(Limits::Under),
            "mover" => MathBox::UnderOver(Limits::Over),
            "munderover" => MathBox::UnderOver(Limits::Both),
            _ => MathBox::Row,
        })
    }

    /// Whether this is an `<mtable>` that is a table
    fn is_math_table(&self) -> bool {
        let is_table = |style: &acss::ComputedStyle| {
            matches!(
                style.groups.display(),
                AcssDisplay::Pair {
                    inside: Inside::Table,
                    ..
                }
            )
        };
        self.element_data().is_some_and(is_mathml)
            && self.style().is_some_and(|style| is_table(style))
    }

    /// Whether this is an `<mspace>`, which has no boxes in it whatever it holds
    pub fn is_math_space(&self) -> bool {
        self.math_box() == Some(MathBox::Space)
    }

    /// Whether what it holds is laid out as text, in a box as high as the text
    pub(crate) fn is_math_text(&self) -> bool {
        matches!(self.math_box(), Some(MathBox::Token | MathBox::Operator))
    }

    /// Whether it is laid out as the box of a formula it is (`kind`), and not as a block container
    /// with something else in it than that has
    pub(super) fn is_laid_out_as(&self, kind: MathBox) -> bool {
        match kind {
            MathBox::Token | MathBox::Operator => self.flags.is_inline_root(),
            MathBox::Cell => {
                let children = self.layout_children.borrow();
                let mut children = children.iter().flatten();
                !self.flags.is_inline_root()
                    && children.all(|&child| {
                        let child = self.with(child);
                        child.is_element()
                            || matches!(child.data, crate::node::NodeData::AnonymousBlock(_))
                    })
            }
            _ => true,
        }
    }

    fn math_data(&self) -> Option<&MathData> {
        self.try_layout_data()?.math.as_deref()
    }

    /// Drops what it was laid out with as the box of a formula, for one that is a block container now
    pub(super) fn forget_math(&mut self) {
        if self.math_data().is_some() {
            let data = self.layout_data_mut();
            data.math = None;
            data.baseline_shift = Rect::ZERO;
        }
    }

    fn math_data_mut(&mut self) -> &mut MathData {
        self.layout_data_mut().math.get_or_insert_default()
    }

    /// What it draws of its own as a part of a formula
    pub fn math_ink(&self) -> Option<&Ink> {
        let ink = &self.math_data()?.ink;
        (!ink.bars.is_empty() || ink.glyphs.is_some())
            .then_some(ink)
            .filter(|_| self.math_box().is_some())
    }

    fn math_is_display(&self) -> bool {
        self.style()
            .is_some_and(|style| *style.groups.math_style() == MathStyle::Normal)
    }

    fn math_is_cramped(&self) -> bool {
        self.style()
            .is_some_and(|style| *style.groups.math_shift() == MathShift::Compact)
    }
}

/// A box in a formula, laid out
pub(super) struct Item {
    id: NodeId,
    size: Size<f32>,
    /// How far down its border box its baseline is
    baseline: f32,
    margin: Rect<f32>,
    moved: Point<f32>,
    /// What it scrolls over, from its padding box, and how far that is in what it is in
    own_overflow: taffy::ScrollableOverflow,
    overflow: Rect<f32>,
    italic: f32,
    candidates: OofCandidates,
}

impl Item {
    fn width(&self) -> f32 {
        self.size.width + self.margin.left + self.margin.right
    }

    fn ascent(&self) -> f32 {
        self.margin.top + self.baseline
    }

    fn descent(&self) -> f32 {
        self.size.height - self.baseline + self.margin.bottom
    }
}

/// The contents of a box of a formula, put together: places are from the left of it and down from its
/// baseline
#[derive(Default)]
pub(super) struct Contents {
    width: f32,
    ascent: f32,
    descent: f32,
    /// The boxes in it, where their margin boxes are and their baselines
    items: Vec<(Item, Point<f32>)>,
    bars: Vec<Rect<f32>>,
    glyphs: Option<Glyphs>,
    italic: f32,
}

impl Contents {
    fn put(&mut self, item: Item, x: f32, y: f32) {
        self.items.push((item, Point { x, y }));
    }
}

/// The widths of the padding and the border of a box together
fn edges_of(style: &impl CoreStyle, basis: Option<f32>) -> Rect<f32> {
    style.padding().resolve_or_zero(basis, resolve_calc_value)
        + style.border().resolve_or_zero(basis, resolve_calc_value)
}

impl BaseDocument {
    fn lock_fonts(&self) -> std::sync::MutexGuard<'_, parley::FontContext> {
        (self.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn math_font(&self, node: NodeId) -> Option<MathFont> {
        let style = self.nodes[node].style()?;
        let mut fonts = self.lock_fonts();
        // (what is in it may have no text)
        (self.nodes.web_fonts).want_styled(&mut fonts, style, " ");
        MathFont::of(&mut fonts, style)
    }

    /// The length in the attribute `name` of `node`, with percentages of `basis`
    fn math_length(&self, node: NodeId, name: &str, basis: Option<f32>) -> Option<f32> {
        let node = &self.nodes[node];
        let text = node.attr(LocalName::from(name))?;
        let (width, height) = self.viewport.window_size;
        let scale = self.viewport.scale();
        let viewport = (width as f32 / scale, height as f32 / scale);
        let root = self.try_root_element();
        length::resolve(
            &mut self.lock_fonts(),
            (node, root),
            text,
            (basis, viewport),
        )
    }
}

impl LayoutPassState<'_> {
    /// Lays out the box `id` in a formula, as large as its contents make it but for an operator in it that
    /// is `stretch` large
    fn lay_out_in_math(&mut self, id: NodeId, stretch: Option<Stretch>) -> Item {
        let node = &mut self.nodes[id];
        if node.math_box().is_some() && node.math_data().map(|data| data.stretch) != Some(stretch) {
            node.math_data_mut().stretch = stretch;
            node.clear_layout_cache();
        }
        let inputs = LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size::NONE,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: AvailableSpace::MaxContent,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let output = self.compute_child_layout(taffy_node_id(id), inputs);
        let (margin, moved, border) = {
            let style = self.child_layout_style(&self.nodes[id]);
            (
                style.margin().resolve_or_zero(None, resolve_calc_value),
                super::overflow::relative_offset(&style),
                style.border().resolve_or_zero(None, resolve_calc_value),
            )
        };
        let node = &self.nodes[id];
        let baseline = match node.is_math_table() {
            // (its middle is on the axis)
            true => {
                let axis = node
                    .layout_parent
                    .get()
                    .and_then(|above| self.math_font(above));
                output.size.height / 2.0 + axis.map_or(0.0, |font| font.axis())
            }
            false => output.baselines.first.unwrap_or(output.size.height),
        };
        let node = &self.nodes[id];
        let own = output.scrollable_overflow_rect.rect();
        let scrolls = node.style().is_some_and(|style| {
            let of = |overflow| overflow != acss::properties::keywords::Overflow::Visible;
            of(*style.groups.overflow_x()) || of(*style.groups.overflow_y())
        });
        let overflow = match scrolls {
            true => Rect::ZERO,
            false => {
                own + Rect {
                    left: border.left,
                    right: border.left,
                    top: border.top,
                    bottom: border.top,
                }
            }
        };
        Item {
            id,
            size: output.size,
            baseline,
            margin,
            moved,
            own_overflow: output.scrollable_overflow_rect,
            overflow,
            italic: node.math_data().map_or(0.0, |data| data.italic),
            candidates: output.oof_candidates,
        }
    }

    /// A box of a formula that holds boxes, or nothing
    pub(in crate::layout) fn compute_math_layout(
        &mut self,
        id: NodeId,
        kind: MathBox,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let basis = inputs.parent_size.width;
        let (padding, border, own, limits) = {
            let mut style = self.layout_style_of(&self.nodes[id]);
            style.set_percent_basis(self.orthogonal_percent_basis_of(id));
            let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
            let border = style.border().resolve_or_zero(basis, resolve_calc_value);
            let edges = match style.box_sizing() {
                taffy::BoxSizing::ContentBox => (padding + border).sum_axes(),
                taffy::BoxSizing::BorderBox => Size::ZERO,
            };
            let within = inputs.parent_size;
            let limit = |size: Size<taffy::LengthPercentageAuto>| {
                (size.maybe_resolve(within, resolve_calc_value)).maybe_add(edges)
            };
            match inputs.sizing_mode {
                SizingMode::InherentSize => {
                    let limits = (limit(style.min_size()), limit(style.max_size()));
                    let own = (style.size().maybe_resolve(within, resolve_calc_value))
                        .maybe_add(edges)
                        .maybe_clamp(limits.0, limits.1);
                    (padding, border, own, limits)
                }
                SizingMode::ContentSize => (padding, border, Size::NONE, (Size::NONE, Size::NONE)),
            }
        };
        let edges = padding + border;
        let around = edges.sum_axes();
        let known = inputs.known_dimensions.or(own);
        if let (RunMode::ComputeSize, Some(width), Some(height)) =
            (inputs.run_mode, known.width, known.height)
        {
            return LayoutOutput::from_outer_size(Size { width, height });
        }

        let contents = self.math_contents(id, kind);
        let natural = Size {
            width: contents.width,
            height: contents.ascent + contents.descent,
        };
        let size = known.unwrap_or((natural + around).maybe_clamp(limits.0, limits.1));
        let size = size.maybe_max(around.map(Some));
        let mut output = LayoutOutput::from_outer_size(size);
        output.baselines.first = Some(edges.top + contents.ascent);
        output.baselines.last = output.baselines.first;
        if inputs.run_mode != RunMode::PerformLayout {
            return output;
        }

        let node = &self.nodes[id];
        let is_rtl =
            (node.style()).is_some_and(|style| *style.groups.direction() == Direction::Rtl);
        let room = size.width - around.width - contents.width;
        let is_line = !matches!(kind, MathBox::Fraction | MathBox::UnderOver(_));
        let start = edges.left
            + match (self.is_centred(node, kind), is_rtl) {
                // (what is too wide for these stays in the middle, that of a block is at its start)
                (true, _) if room > 0.0 || !is_line => room / 2.0,
                (_, true) => room,
                _ => 0.0,
            };
        let baseline = edges.top + contents.ascent;
        let mirrored = |x: f32, width: f32| match is_rtl {
            true => contents.width - x - width,
            false => x,
        };
        let mut overflow = Rect::ZERO;
        for (order, (item, at)) in contents.items.into_iter().enumerate() {
            let mut item = item;
            let location = Point {
                x: start + mirrored(at.x, item.width()) + item.margin.left + item.moved.x,
                y: baseline + at.y - item.baseline + item.moved.y,
            };
            let (item_padding, item_border) = {
                let style = self.child_layout_style(&self.nodes[item.id]);
                (
                    style.padding().resolve_or_zero(None, resolve_calc_value),
                    style.border().resolve_or_zero(None, resolve_calc_value),
                )
            };
            let reach = Rect {
                left: location.x + item.overflow.left.min(0.0),
                right: location.x + item.size.width.max(item.overflow.right),
                top: location.y + item.overflow.top.min(0.0),
                bottom: location.y + item.size.height.max(item.overflow.bottom),
            };
            overflow = Rect {
                left: f32::min(overflow.left, reach.left - border.left),
                right: f32::max(overflow.right, reach.right - border.left),
                top: f32::min(overflow.top, reach.top - border.top),
                bottom: f32::max(overflow.bottom, reach.bottom - border.top),
            };
            let layout = Layout {
                order: order as u32,
                location,
                size: item.size,
                scrollable_overflow_rect: item.own_overflow,
                scrollbar_size: Size::ZERO,
                border: item_border,
                padding: item_padding,
                margin: item.margin,
            };
            self.set_unrounded_layout(taffy_node_id(item.id), &layout);
            item.candidates.translate(location);
            output.oof_candidates.append(&mut item.candidates);
        }
        output.scrollable_overflow_rect =
            taffy::ScrollableOverflow::new(overflow, Point { x: false, y: false });
        self.add_positioned(id, edges, &mut output);

        let ink = Ink {
            bars: (contents.bars.iter())
                .map(|bar| {
                    let left = start + mirrored(bar.left, bar.right - bar.left);
                    // (that of a fraction is as long as the box is wide, whatever it holds)
                    let (left, right) = match kind {
                        MathBox::Fraction => (edges.left, size.width - edges.right),
                        _ => (left, left + bar.right - bar.left),
                    };
                    Rect {
                        left,
                        right,
                        top: baseline + bar.top,
                        bottom: baseline + bar.bottom,
                    }
                })
                .collect(),
            glyphs: contents.glyphs.map(|mut glyphs| {
                for (_, x, y) in &mut glyphs.glyphs {
                    (*x, *y) = (start + mirrored(*x, 0.0), baseline + *y);
                }
                glyphs.is_mirrored = is_rtl;
                glyphs
            }),
            covers_text: false,
        };
        let data = self.nodes[id].math_data_mut();
        data.italic = contents.italic;
        data.ink = ink;
        output
    }

    /// The positioned boxes in the box, which would be at the start of it (§3.1.4)
    fn add_positioned(&self, id: NodeId, edges: Rect<f32>, output: &mut LayoutOutput) {
        let children = self.nodes[id].layout_children.borrow();
        let positioned = children.iter().flatten().copied();
        let positioned = positioned.filter(|&child| self.nodes[child].is_out_of_flow());
        for (order, child) in positioned.enumerate() {
            let place = Point {
                x: edges.left,
                y: edges.top,
            };
            output.oof_candidates.push(taffy::OofCandidate {
                node: taffy_node_id(child),
                order: order as u32,
                position: self.nodes[child].taffy_position(),
                static_position: place.map(|at| {
                    taffy::AxisStaticPosition::from_edge(at, taffy::AxisStaticEdge::Start)
                }),
            });
        }
    }

    /// Whether what is in the box is in the middle of it: a formula of its own, and a table cell whose
    /// text is
    fn is_centred(&self, node: &Node, kind: MathBox) -> bool {
        let Some(style) = node.style() else {
            return false;
        };
        if matches!(kind, MathBox::Fraction | MathBox::UnderOver(_)) {
            return true;
        }
        if kind == MathBox::Cell {
            use acss::properties::keywords::TextAlign;
            return matches!(
                style.groups.text_align(),
                TextAlign::Center | TextAlign::WebkitCenter
            );
        }
        let is_block = matches!(
            style.groups.display(),
            AcssDisplay::Pair {
                outside: Outside::Block,
                ..
            }
        );
        is_block && (node.element_data()).is_some_and(|el| &*el.name.local == "math")
    }

    fn math_contents(&mut self, id: NodeId, kind: MathBox) -> Contents {
        let children = self.math_children(id);
        let contents = match kind {
            MathBox::Space => return self.math_space(id),
            MathBox::Fraction => self.math_fraction(id, &children),
            MathBox::Radical { has_degree } => self.math_radical(id, &children, has_degree),
            MathBox::Scripts(scripts) => self.math_scripts(id, &children, scripts),
            MathBox::UnderOver(limits) => self.math_limits(id, &children, limits),
            MathBox::Padded => return self.math_padded(id, &children),
            MathBox::Row | MathBox::Cell | MathBox::Token | MathBox::Operator => None,
        };
        contents.unwrap_or_else(|| self.math_row(id, &children))
    }

    /// `<mspace>`: `width` and `height` with `depth` are its size (as hints of its style)
    fn math_space(&mut self, id: NodeId) -> Contents {
        let length = |name| self.math_length(id, name, None).unwrap_or(0.0).max(0.0);
        Contents {
            ascent: length("height"),
            descent: length("depth"),
            ..Contents::default()
        }
    }

    /// `<mpadded>`: a row in a box of the size it says (§3.3.6.1)
    fn math_padded(&mut self, id: NodeId, children: &[NodeId]) -> Contents {
        let mut row = self.math_row(id, children);
        let length = |name| self.math_length(id, name, None);
        let (over, under) = (length("height"), length("depth"));
        let start = length("lspace").unwrap_or(0.0).max(0.0);
        let up = length("voffset").unwrap_or(0.0);
        for (_, at) in &mut row.items {
            at.x += start;
            at.y -= up;
        }
        row.ascent = over.map_or(row.ascent, |over| over.max(0.0));
        row.descent = under.map_or(row.descent, |under| under.max(0.0));
        row
    }
}
