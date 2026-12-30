//! `filter`: the CSS functions and `<filter>`s, as steps the compositor can do: pictures painted again
//! elsewhere, put through effects and laid over one another

use std::sync::Arc;

use acde_scene::peniko::Color;
use acde_scene::peniko::{BlendMode, Compose, Mix};
use acde_scene::{
    Arithmetic, AxisBlur, ColorMatrix, Convolution, Displacement, DropShadow, FilterEffect,
    GaussianBlur, LightSource, Lighting, Morphology, PastEdges, Scene, Transfer, Turbulence,
};
use acde_scene::{light, of_light};
use acss::ComputedStyle;
use acss::properties::keywords::ColorInterpolationFilters;
use acss::values::ComputedColor;
use acss::values::display::Display;
use acss::values::effects::{AmountKind, ComputedFilter, ComputedFilterFunction};
use kurbo::{Affine, Rect, Vec2};
use markup5ever::LocalName;

use super::Item;
use super::build::{Builder, Cx, svg_element};
use super::paint::box_units;
use super::style;
use super::units::{Along, Length, number, only_numbers};
use crate::NodeId;
use crate::node::ElementData;

/// Where a picture is that may be anywhere, as that of a CSS box
pub(super) const ANYWHERE: Rect = Rect::new(-1e9, -1e9, 1e9, 1e9);

/// How many steps painting a filter may take, one whose result is used twice counted twice
const MOST_STEPS: u64 = 256;

/// The opacity of a picture in black
const ALPHA: ColorMatrix = ColorMatrix([
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, 0.0,
]);

const LUMINANCE_TO_ALPHA: ColorMatrix = ColorMatrix([
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, 0.0, //
    0.2125, 0.7154, 0.0721, 0.0, 0.0,
]);

const OVER: BlendMode = BlendMode::new(Mix::Normal, Compose::SrcOver);

/// All in the element's user space
#[derive(Debug)]
pub struct Filter {
    /// each made of earlier ones; the last is what shows
    pub steps: Vec<Step>,
    /// nothing shows outside
    pub region: Rect,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub op: Op,
    /// it is transparent, or what is there does not matter, outside
    pub reach: Rect,
}

/// What a step is, of the steps with these indices
#[derive(Clone, Debug)]
pub enum Op {
    /// the element's own picture
    Source,
    Nothing,
    /// a colour all over its reach
    Flood(Color),
    Effects(usize, Arc<acde_scene::Filter>),
    /// an effect of the first and, besides, of the second: see [`FilterEffect::with_other`]
    Paired(usize, usize, FilterEffect),
    Moved(usize, Vec2),
    /// what of it is within its reach
    Cut(usize),
    /// each over those before it
    Stack(Vec<usize>),
    Blend {
        top: usize,
        bottom: usize,
        blend: BlendMode,
    },
    /// what is in the rectangle, side by side all over its reach
    Tile(usize, Rect),
    /// an `<feImage>`, from its items' coordinates
    Picture(Arc<[Item]>, Affine),
}

impl Op {
    fn inputs(&self) -> impl Iterator<Item = usize> + '_ {
        let (one, more): ([Option<usize>; 2], &[usize]) = match self {
            Op::Source | Op::Nothing | Op::Flood(_) | Op::Picture(..) => ([None, None], &[]),
            Op::Effects(of, _) | Op::Moved(of, _) | Op::Cut(of) | Op::Tile(of, _) => {
                ([Some(*of), None], &[])
            }
            Op::Stack(of) => ([None, None], of),
            Op::Blend { top, bottom, .. } => ([Some(*bottom), Some(*top)], &[]),
            Op::Paired(of, other, _) => ([Some(*of), Some(*other)], &[]),
        };
        one.into_iter().flatten().chain(more.iter().copied())
    }

    fn renumber(&mut self, to: &[usize]) {
        match self {
            Op::Source | Op::Nothing | Op::Flood(_) | Op::Picture(..) => {}
            Op::Effects(of, _) | Op::Moved(of, _) | Op::Cut(of) | Op::Tile(of, _) => *of = to[*of],
            Op::Stack(of) => of.iter_mut().for_each(|of| *of = to[*of]),
            Op::Blend { top, bottom, .. } => (*top, *bottom) = (to[*top], to[*bottom]),
            Op::Paired(of, other, _) => (*of, *other) = (to[*of], to[*other]),
        }
    }
}

impl Filter {
    /// Whether the element's picture is painted once and where it is
    pub fn paints_source_in_place(&self) -> bool {
        self.paints_source(1)
    }

    /// Whether the element's picture is painted only where it is, however often
    pub fn keeps_source_in_place(&self) -> bool {
        self.paints_source(u64::MAX)
    }

    /// The effects one after another that the step `last` is, in the element's user space, when it
    /// is no more than those of the element's picture, for `area`. `other` is what a step shows
    /// that is not of that picture
    pub fn chain_to(
        steps: &[Step],
        last: usize,
        area: Rect,
        mut other: impl FnMut(usize) -> Option<Scene>,
    ) -> Option<acde_scene::Filter> {
        let mut effects: Vec<Arc<acde_scene::Filter>> = Vec::new();
        let mut at = last;
        loop {
            let Step { op, reach } = steps.get(at)?;
            match op {
                Op::Source => break,
                _ if reach.union(area) != *reach => return None,
                Op::Effects(of, more) => {
                    effects.push(more.clone());
                    at = *of;
                }
                Op::Paired(of, with, effect) => {
                    if !Self::shows_source(steps, *with) {
                        let with = Arc::new(other(*with)?);
                        let effect = effect.clone().with_other(with);
                        effects.push(Arc::new([effect].into_iter().collect()));
                    }
                    at = *of;
                }
                Op::Cut(of) => at = *of,
                _ => return None,
            }
        }
        let effects = effects.iter().rev().flat_map(|more| more.effects());
        Some(effects.cloned().collect())
    }

    /// Whether there is anything of the element's picture in the step at `last`
    pub fn shows_source(steps: &[Step], last: usize) -> bool {
        let mut used = vec![false; last + 1];
        used[last] = true;
        for index in (0..=last).rev().filter(|index| *index < steps.len()) {
            if used[index] {
                if matches!(steps[index].op, Op::Source) {
                    return true;
                }
                steps[index].op.inputs().for_each(|of| used[of] = true);
            }
        }
        false
    }

    /// Whether the element's picture is painted `most` times at most, where it is
    fn paints_source(&self, most: u64) -> bool {
        let mut uses = vec![0_u64; self.steps.len()];
        if let Some(last) = uses.last_mut() {
            *last = 1;
        }
        let mut once = true;
        for (index, step) in self.steps.iter().enumerate().rev() {
            for of in step.op.inputs() {
                uses[of] = uses[of].saturating_add(uses[index]);
            }
            once &= match step.op {
                Op::Source => uses[index] <= most,
                Op::Moved(..) | Op::Tile(..) => uses[index] == 0,
                _ => true,
            };
        }
        once
    }
}

/// Steps while they are added
#[derive(Default)]
struct Steps {
    all: Vec<Step>,
    /// for each, whether it has one colour, more or less of it
    plain: Vec<bool>,
    /// for each, whether a page could learn from it what it may not know (Filter Effects 1 §16)
    tainted: Vec<bool>,
}

impl Steps {
    fn add(&mut self, op: Op, reach: Rect) -> usize {
        self.plain.push(self.is_plain(&op));
        let tainted = op.inputs().any(|of| self.tainted[of]);
        self.tainted.push(tainted);
        self.all.push(Step { op, reach });
        self.all.len() - 1
    }

    /// `of`, that has the colour of the text in it if `color` is of that
    fn colored(&mut self, of: usize, color: &ComputedColor) -> usize {
        self.tainted[of] |= is_of_text(color);
        of
    }

    fn reach(&self, of: usize) -> Rect {
        self.all[of].reach
    }

    fn is_plain(&self, op: &Op) -> bool {
        match op {
            Op::Nothing | Op::Flood(_) => true,
            Op::Source | Op::Stack(_) | Op::Picture(..) => false,
            Op::Paired(of, _, effect) => {
                matches!(effect, FilterEffect::Displacement(_)) && self.plain[*of]
            }
            Op::Moved(of, _) | Op::Cut(of) | Op::Tile(of, _) => self.plain[*of],
            Op::Blend { top, blend, .. } => {
                let inside = matches!(blend.compose, Compose::SrcIn | Compose::SrcOut);
                inside && blend.mix == Mix::Normal && self.plain[*top]
            }
            Op::Effects(of, effects) => match effects.effects() {
                [FilterEffect::ColorMatrix(m) | FilterEffect::LinearColorMatrix(m)] => {
                    self.plain[*of] || is_one_color(m)
                }
                [
                    FilterEffect::DropShadow(_)
                    | FilterEffect::Convolution(_)
                    | FilterEffect::Turbulence(_)
                    | FilterEffect::Lighting(_),
                ] => false,
                _ => self.plain[*of],
            },
        }
    }

    fn nothing(&mut self) -> usize {
        self.add(Op::Nothing, Rect::ZERO)
    }

    fn effect(&mut self, of: usize, effect: FilterEffect) -> usize {
        let reach = grown(self.reach(of), effect.expansion());
        self.effect_over(of, effect, reach)
    }

    fn effect_over(&mut self, of: usize, effect: FilterEffect, reach: Rect) -> usize {
        let filter = [effect].into_iter().collect();
        self.add(Op::Effects(of, Arc::new(filter)), reach)
    }

    /// `effect`, when it paints where there was nothing, all over `area`
    fn recolor(&mut self, of: usize, effect: FilterEffect, area: Rect) -> usize {
        match effect.fills() {
            true => self.effect_over(of, effect, area),
            false => self.effect(of, effect),
        }
    }

    /// `of` with each pixel read from where the colours of `map` say
    fn displaced(&mut self, of: usize, map: usize, displacement: Displacement) -> usize {
        if displacement.scale == 0.0 || self.tainted[map] {
            return of;
        }
        let effect = FilterEffect::Displacement(displacement);
        let reach = grown(self.reach(of), effect.expansion());
        self.add(Op::Paired(of, map, effect), reach)
    }

    /// `k1 * a * b + k2 * a + k3 * b + k4`, of premultiplied colours
    fn arithmetic(&mut self, a: usize, b: usize, k: [f64; 4], linear: bool, area: Rect) -> usize {
        match k {
            [0.0, 1.0, 0.0, 0.0] => return a,
            [0.0, 0.0, 1.0, 0.0] => return b,
            [0.0, k, 0.0, 0.0] if k > 0.0 && k < 1.0 => {
                return self.effect(a, ColorMatrix::opacity(k as f32).into());
            }
            _ => {}
        }
        // where a term that is of one more than the other can make something
        let both = self.reach(a).intersect(self.reach(b));
        let shows = [
            (k[0], Some(both).filter(|both| !both.is_zero_area())),
            (k[1], Some(self.reach(a))),
            (k[2], Some(self.reach(b))),
            (k[3], Some(area)),
        ];
        let shows = shows.into_iter().filter(|(k, _)| *k > 0.0);
        let Some(reach) = shows.filter_map(|(_, at)| at).reduce(|a, b| a.union(b)) else {
            return self.nothing();
        };
        let effect = FilterEffect::Arithmetic(Arithmetic {
            with: Arc::default(),
            k: k.map(|k| k as f32),
            linear,
        });
        self.add(Op::Paired(a, b, effect), reach)
    }

    /// `blur` user units along each axis, of `linear` light
    fn blur(&mut self, of: usize, (x, y): (f64, f64), linear: bool) -> usize {
        // of one colour there is nothing to mix
        let linear = linear && !self.plain[of];
        let even = (x - y).abs() <= 1e-3 * x.max(y);
        let (x, y) = (x as f32, y as f32);
        match (x > 0.0 || y > 0.0, even && !linear) {
            (false, _) => of,
            (true, true) => self.effect(of, GaussianBlur { std_deviation: x }.into()),
            (true, false) => self.effect(of, AxisBlur { x, y, linear }.into()),
        }
    }

    /// The components of `of` as light
    fn decoded(&mut self, of: usize) -> usize {
        let to = Transfer::new(|c, v| if c == 3 { v } else { light(v) });
        self.effect(of, to.into())
    }

    fn encoded(&mut self, of: usize) -> usize {
        let from = Transfer::new(|c, v| if c == 3 { v } else { of_light(v) });
        self.effect(of, from.into())
    }

    fn cut(&mut self, of: usize, to: Rect) -> usize {
        let reach = self.reach(of);
        // what fills does so on all pixels there are, which end elsewhere when they are turned
        let fills = match &self.all[of].op {
            Op::Effects(_, effects) => effects.fills(),
            Op::Paired(_, _, effect) => effect.fills(),
            _ => false,
        };
        if to.contains_rect(reach) && !fills {
            return of;
        }
        if !to.overlaps(reach) {
            return self.nothing();
        }
        self.add(Op::Cut(of), reach.intersect(to))
    }

    fn stack(&mut self, of: Vec<usize>) -> usize {
        let reach = of.iter().map(|&of| self.reach(of));
        match reach.reduce(|a, b| a.union(b)) {
            Some(reach) => self.add(Op::Stack(of), reach),
            None => self.nothing(),
        }
    }

    fn blend(&mut self, top: usize, bottom: usize, blend: BlendMode) -> usize {
        if blend == OVER {
            return self.stack(vec![bottom, top]);
        }
        let (a, b) = (self.reach(top), self.reach(bottom));
        let reach = match blend.compose {
            Compose::SrcIn if !a.overlaps(b) => return self.nothing(),
            Compose::SrcIn => a.intersect(b),
            Compose::SrcOut => a,
            Compose::SrcAtop => b,
            _ => a.union(b),
        };
        self.add(Op::Blend { top, bottom, blend }, reach)
    }

    /// Only the steps that `last` is made of, a chain of effects as one; none when there are too
    /// many
    fn made_of(mut self, last: usize) -> Option<Vec<Step>> {
        let mut steps = std::mem::take(&mut self.all);
        steps.truncate(last + 1);
        let mut uses = vec![0_u32; steps.len()];
        uses[last] = 1;
        for index in (0..steps.len()).rev() {
            if uses[index] == 0 {
                continue;
            }
            let of: Vec<usize> = steps[index].op.inputs().collect();
            of.into_iter().for_each(|of| uses[of] += 1);
        }
        let mut out: Vec<Step> = Vec::new();
        let mut work: Vec<u64> = Vec::new();
        let mut to = vec![0; steps.len()];
        for (index, mut step) in steps.into_iter().enumerate() {
            if uses[index] == 0 {
                continue;
            }
            if let Op::Effects(of, more) = &step.op
                && uses[*of] == 1
                && let Some(before) = out.get_mut(to[*of])
                && let Op::Effects(_, effects) = &mut before.op
                // one that fills does so as far as there are pixels, which is past its reach
                // where the next one reads there
                && (!effects.fills()
                    || (more.expansion() == Rect::ZERO && !more.is_placed()))
            {
                let all = effects.effects().iter().chain(more.effects()).cloned();
                *effects = Arc::new(all.collect());
                before.reach = step.reach;
                to[index] = to[*of];
                continue;
            }
            step.op.renumber(&to);
            let inputs = step.op.inputs().map(|of| work[of]);
            let own = inputs.fold(1_u64, u64::saturating_add);
            if own > MOST_STEPS {
                return None;
            }
            to[index] = out.len();
            work.push(own);
            out.push(step);
        }
        bounded(&mut out);
        Some(out)
    }
}

/// Leaves of the steps' reaches what is needed for the last one
fn bounded(steps: &mut [Step]) {
    let mut needed: Vec<Option<Rect>> = steps.iter().map(|_| None).collect();
    if let (Some(needed), Some(last)) = (needed.last_mut(), steps.last()) {
        *needed = Some(last.reach);
    }
    for index in (0..steps.len()).rev() {
        let Some(own) = needed[index] else {
            continue;
        };
        let Step { op, reach } = &mut steps[index];
        let read = |e: Rect| Rect::new(own.x0 - e.x1, own.y0 - e.y1, own.x1 - e.x0, own.y1 - e.y0);
        let of_inputs = match op {
            Op::Moved(_, by) => own - *by,
            Op::Tile(_, tile) => *tile,
            Op::Effects(_, effects) => read(effects.expansion()),
            Op::Paired(_, _, effect) => read(effect.expansion()),
            _ => own,
        };
        // the effects are of what their layer holds, which is cut to this
        let shown = match op {
            Op::Effects(..) | Op::Paired(..) => of_inputs,
            _ => own,
        };
        *reach = match shown.overlaps(*reach) {
            true => reach.intersect(shown),
            false => Rect::ZERO,
        };
        for of in op.inputs() {
            let all = needed[of].map_or(of_inputs, |other| other.union(of_inputs));
            needed[of] = Some(all);
        }
    }
}

/// `area` with as much more on each side
fn grown(area: Rect, by: Rect) -> Rect {
    Rect::new(
        area.x0 + by.x0,
        area.y0 + by.y0,
        area.x1 + by.x1,
        area.y1 + by.y1,
    )
}

/// Whether `color` is made of the colour of the text
fn is_of_text(color: &ComputedColor) -> bool {
    match color {
        ComputedColor::Absolute(_) => false,
        ComputedColor::CurrentColor => true,
        ComputedColor::Mix(mix) => mix.items.iter().any(|(color, _)| is_of_text(color)),
        ComputedColor::Relative(relative) => is_of_text(&relative.origin),
        ComputedColor::Contrast(of) => is_of_text(of),
        ComputedColor::Interpolated(between) => {
            is_of_text(&between.from) || is_of_text(&between.to)
        }
    }
}

/// The result of a primitive: its step, and the subregion it is in
#[derive(Clone, Copy)]
struct Slot {
    step: usize,
    subregion: Rect,
}

/// The primitives of a `<filter>`
struct Graph<'s, 'd> {
    steps: &'s mut Steps,
    source: Slot,
    named: Vec<(&'d str, Slot)>,
    /// the subregions of what the primitive being added is made of
    used: Option<Rect>,
    last: Slot,
    region: Rect,
    /// what a primitive's numbers are of: those of a box, or user units
    units: Option<Rect>,
    /// user units per unit of a primitive's numbers
    scale: (f64, f64),
    /// the primitive being added is worked out with the light of its colours
    linear: bool,
}

impl<'d> Builder<'d> {
    /// The `functions` of a `filter` or `backdrop-filter` of an element styled `style`. A chain with a reference that is not a `<filter>` is
    /// ignored as a whole (Filter Effects 1 §7), and so is one with something no step can do
    pub(super) fn filter_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        functions: &ComputedFilter,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
        ink: Option<Rect>,
    ) -> Option<Filter> {
        let functions = &functions.0;
        if functions.is_empty() {
            return None;
        }
        let mut steps = Steps::default();
        let mut last = steps.add(Op::Source, ink.unwrap_or(Rect::ZERO));
        for function in functions {
            let ComputedFilterFunction::Url(url) = function else {
                last = steps.effect(last, css_function(style, function)?);
                if let ComputedFilterFunction::DropShadow(shadow) = function {
                    last = steps.colored(last, &shadow.color);
                }
                continue;
            };
            let target = self.target(&url.href)?;
            let element = svg_element(target.doc, target.node)?;
            if &*element.name.local != "filter" {
                return None;
            }
            last = self.within(target.doc, |this| {
                this.graph(target.node, element, cx, bounds, last, &mut steps)
            })?;
        }
        let steps = steps.made_of(last)?;
        let region = steps.last()?.reach;
        Some(Filter { steps, region })
    }

    /// What a `<filter>` makes of the step `source`
    fn graph(
        &mut self,
        node: NodeId,
        element: &ElementData,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
        source: usize,
        steps: &mut Steps,
    ) -> Option<usize> {
        let style = self.own_style(node)?;
        let metrics = &cx.metrics;
        let attr = |name: &str| element.shown(LocalName::from(name));
        let user_space = attr("filterUnits") == Some("userSpaceOnUse");
        let side = |name: &str, along, default| {
            let length = attr(name).and_then(Length::parse);
            let length = length.unwrap_or(Length::percent(default));
            match user_space {
                true => length.resolve(metrics.basis(along), metrics, &style),
                false => length.fraction(metrics, &style),
            }
        };
        let (x, y) = (side("x", Along::X, -10.0), side("y", Along::Y, -10.0));
        let w = side("width", Along::X, 120.0);
        let h = side("height", Along::Y, 120.0);
        let region = Rect::new(x, y, x + w, y + h);
        let units = bounds.and_then(box_units);
        let region = match (user_space, units) {
            (true, _) => region,
            (false, Some(units)) => units.transform_rect_bbox(region),
            (false, None) => return Some(steps.nothing()),
        };
        if !(w > 0.0 && h > 0.0) {
            return Some(steps.nothing());
        }
        let of_box = bounds.filter(|_| attr("primitiveUnits") == Some("objectBoundingBox"));
        let source = Slot {
            step: source,
            subregion: region,
        };
        let mut graph = Graph {
            steps,
            source,
            named: Vec::new(),
            used: None,
            last: source,
            region,
            units: of_box,
            scale: of_box.map_or((1.0, 1.0), |b| (b.width(), b.height())),
            linear: true,
        };
        let mut any = false;
        // it is worked out for each element that has it
        let children = &self.doc.nodes[node].children;
        if !self.pay(children.len()) {
            return Some(graph.steps.nothing());
        }
        for &child in children {
            let Some(primitive) = self.svg_element(child) else {
                continue;
            };
            if !primitive.name.local.starts_with("fe") {
                continue;
            }
            any = true;
            if !self.pay(self.doc.nodes[child].children.len()) {
                return Some(graph.steps.nothing());
            }
            graph.used = None;
            let own = self.own_style(child)?;
            let side = |name: &str, along| {
                let length = primitive
                    .shown(LocalName::from(name))
                    .and_then(Length::parse)?;
                let basis = metrics.basis(along);
                Some(match (of_box, along) {
                    (None, _) => length.resolve(basis, metrics, &own),
                    (Some(b), Along::Y) => length.fraction(metrics, &own) * b.height(),
                    (Some(b), _) => length.fraction(metrics, &own) * b.width(),
                })
            };
            let origin = of_box.map_or(Vec2::ZERO, |b| b.origin().to_vec2());
            let sides = [
                side("x", Along::X).map(|x| x + origin.x),
                side("y", Along::Y).map(|y| y + origin.y),
                side("width", Along::X),
                side("height", Along::Y),
            ];
            if &*primitive.name.local == "feImage" {
                let area = graph.subregion(sides);
                let picture = self.picture_in(child, primitive, &own, area, cx);
                graph.add_picture(primitive, picture, sides);
                continue;
            }
            graph.linear = self.works_with_light(node, child, &own);
            let functions = self.children_of(child);
            graph.add(primitive, &own, sides, &functions)?;
        }
        if !any {
            return Some(graph.steps.nothing());
        }
        Some(graph.last.step)
    }

    /// Whether the `primitive` of a `filter` is worked out with the light of the colours
    /// (`color-interpolation-filters`). Of one that is not displayed only the attributes count,
    /// and it is not when there are none, as in Chrome 159: a page keeps its filters in an `<svg>`
    /// with `display: none`
    fn works_with_light(&self, filter: NodeId, primitive: NodeId, style: &ComputedStyle) -> bool {
        if self.is_displayed(primitive) {
            let interpolation = *style.groups.color_interpolation_filters();
            return interpolation == ColorInterpolationFilters::Linearrgb;
        }
        let said = [primitive, filter].into_iter().find_map(|node| {
            let element = self.svg_element(node)?;
            let value = element.shown(LocalName::from("color-interpolation-filters"))?;
            let value = value.trim();
            ["auto", "sRGB", "linearRGB"]
                .into_iter()
                .find(|known| known.eq_ignore_ascii_case(value))
        });
        said == Some("linearRGB")
    }

    /// Whether neither the element `node` nor one it is in has `display: none`, but for a `<g>`, which hides
    /// no filter
    fn is_displayed(&self, node: NodeId) -> bool {
        let mut at = Some(node);
        while let Some(id) = at {
            let node = &self.doc.nodes[id];
            let hides = |style: Arc<ComputedStyle>| *style.groups.display() == Display::None;
            let is_group = svg_element(self.doc, id).is_some_and(|e| &*e.name.local == "g");
            if !is_group && self.doc.svg_style(id).is_some_and(hides) {
                return false;
            }
            if node.style().is_some() {
                break;
            }
            at = node.parent;
        }
        true
    }

    /// What the `<feImage>` `node` shows: an element, moved as the origin to that of `area`, or a
    /// picture fitted in `area`; with what they paint, from their own coordinates
    fn picture_in(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        area: Rect,
        cx: &Cx<'_>,
    ) -> Option<(Item, Affine)> {
        if area.is_zero_area() {
            return None;
        }
        let Some(target) = self.target_here(super::href(element)?) else {
            let drawn = self.picture(element, style, area, None)?;
            let item = Item {
                node,
                owner: node,
                transform: Affine::IDENTITY,
                bounds: drawn.bounds,
                ink: drawn.ink,
                effects: None,
                kind: drawn.kind,
            };
            return Some((item, Affine::IDENTITY));
        };
        if self.doc.nodes[target].skips_contents() {
            return None;
        }
        let place = Affine::translate(area.origin().to_vec2());
        let inner = Cx {
            ctm: cx.ctm * place,
            owner: None,
            copy: None,
            context: None,
            lines: None,
            ..*cx
        };
        let around = self.own_style(self.doc.nodes[target].parent?)?;
        Some((self.element(target, &around, &inner)?, place))
    }

    /// The elements in a primitive (`<feMergeNode>`, `<feFuncR>`)
    fn children_of(&self, node: NodeId) -> Vec<&'d ElementData> {
        let children = self.doc.nodes[node].children.iter();
        children
            .filter_map(|&child| self.svg_element(child))
            .collect()
    }
}

impl<'d> Graph<'_, 'd> {
    /// What `name` (an `in` attribute) is: the previous result when it is missing or unknown, as
    /// Chrome has `FillPaint`, `StrokePaint` and `BackgroundImage`
    fn input(&mut self, name: Option<&str>) -> Slot {
        let slot = self.slot(name);
        let used = self.used.map(|used| used.union(slot.subregion));
        self.used = used.or(Some(slot.subregion));
        slot
    }

    fn slot(&mut self, name: Option<&str>) -> Slot {
        let named = |name: &str| {
            let mut named = self.named.iter().rev();
            named
                .find(|(known, _)| *known == name)
                .map(|(_, slot)| *slot)
        };
        match name.map(str::trim) {
            Some("SourceGraphic") => self.source,
            Some("SourceAlpha") => Slot {
                step: self.steps.effect(self.source.step, ALPHA.into()),
                ..self.source
            },
            name => name.and_then(named).unwrap_or(self.last),
        }
    }

    /// Adds one primitive; `None` when no step can do it
    fn add(
        &mut self,
        primitive: &'d ElementData,
        style: &ComputedStyle,
        sides: [Option<f64>; 4],
        children: &[&'d ElementData],
    ) -> Option<()> {
        let attr = |name: &str| primitive.shown(LocalName::from(name));
        let groups = &style.groups;
        let linear = self.linear;
        let (sx, sy) = self.scale;
        self.used = None;
        let flood = || {
            let opacity = groups.flood_opacity().0.clamp(0.0, 1.0);
            style::color(style, groups.flood_color(), opacity)
        };
        let deviation = |default: f64| {
            let values = (attr("stdDeviation").and_then(only_numbers)).unwrap_or_default();
            let (x, y) = match values[..] {
                [both] => (both, both),
                [x, y] => (x, y),
                _ => (default, default),
            };
            (x.max(0.0) * sx, y.max(0.0) * sy)
        };
        let offset = |default: f64| {
            let one = |name: &str| attr(name).and_then(number).unwrap_or(default);
            Vec2::new(one("dx") * sx, one("dy") * sy)
        };
        let step = match &*primitive.name.local {
            _ if sides[2..].iter().flatten().any(|side| *side <= 0.0) => self.steps.nothing(),
            "feFlood" => match flood() {
                color if color.components[3] > 0.0 => {
                    let all = self.subregion(sides);
                    let step = self.steps.add(Op::Flood(color), all);
                    self.steps.colored(step, groups.flood_color())
                }
                _ => self.steps.nothing(),
            },
            "feGaussianBlur" => {
                let of = self.input(attr("in")).step;
                self.steps.blur(of, deviation(0.0), linear)
            }
            "feDropShadow" => {
                let of = self.input(attr("in")).step;
                let by = offset(2.0);
                let (x, y) = deviation(2.0);
                let color = flood();
                let step = if (x - y).abs() <= 1e-3 * x.max(y) {
                    let shadow = DropShadow {
                        dx: by.x as f32,
                        dy: by.y as f32,
                        std_deviation: x as f32,
                        color,
                    };
                    self.steps.effect(of, shadow.into())
                } else {
                    let [r, g, b, a] = color.components;
                    let mut matrix = ColorMatrix::opacity(a);
                    for (row, value) in [r, g, b].into_iter().enumerate() {
                        matrix.0[row * 6] = 0.0;
                        matrix.0[row * 5 + 4] = value;
                    }
                    let shadow = self.steps.effect(of, matrix.into());
                    let shadow = self.steps.blur(shadow, (x, y), false);
                    let reach = self.steps.reach(shadow) + by;
                    let shadow = self.steps.add(Op::Moved(shadow, by), reach);
                    self.steps.stack(vec![shadow, of])
                };
                self.steps.colored(step, groups.flood_color())
            }
            "feOffset" => {
                let of = self.input(attr("in")).step;
                match offset(0.0) {
                    Vec2::ZERO => of,
                    by => {
                        let reach = self.steps.reach(of) + by;
                        self.steps.add(Op::Moved(of, by), reach)
                    }
                }
            }
            "feColorMatrix" => {
                let of = self.input(attr("in")).step;
                let matrix = color_matrix(attr("type"), attr("values"));
                let area = self.subregion(sides).intersect(self.region);
                self.steps.recolor(of, multiplied(matrix, linear), area)
            }
            "feComponentTransfer" => {
                let of = self.input(attr("in")).step;
                let area = self.subregion(sides).intersect(self.region);
                self.steps.recolor(of, transfer(children, linear), area)
            }
            "feMerge" => {
                let nodes = children.iter().filter(|e| &*e.name.local == "feMergeNode");
                let of = nodes.map(|e| self.input(e.shown(LocalName::from("in"))).step);
                let of = of.collect();
                self.steps.stack(of)
            }
            "feBlend" => {
                let top = self.input(attr("in")).step;
                let bottom = self.input(attr("in2")).step;
                let mode = attr("mode").map_or(Mix::Normal, mix);
                let blend = BlendMode::new(mode, Compose::SrcOver);
                match linear && mode != Mix::Normal {
                    true => self.of_light(top, bottom, |this, a, b| {
                        Some(this.steps.blend(a, b, blend))
                    })?,
                    false => self.steps.blend(top, bottom, blend),
                }
            }
            "feComposite" => {
                let top = self.input(attr("in")).step;
                let bottom = self.input(attr("in2")).step;
                let compose = match attr("operator") {
                    Some("in") => Compose::SrcIn,
                    Some("out") => Compose::SrcOut,
                    Some("atop") => Compose::SrcAtop,
                    Some("xor") => Compose::Xor,
                    Some("lighter") => Compose::Plus,
                    Some("arithmetic") => {
                        let k = ["k1", "k2", "k3", "k4"]
                            .map(|k| attr(k).and_then(number).unwrap_or(0.0));
                        let area = self.subregion(sides).intersect(self.region);
                        let step = self.steps.arithmetic(top, bottom, k, linear, area);
                        self.finish(primitive, step, sides);
                        return Some(());
                    }
                    _ => Compose::SrcOver,
                };
                let blend = BlendMode::new(Mix::Normal, compose);
                match linear && compose == Compose::Plus {
                    true => self.of_light(top, bottom, |this, a, b| {
                        Some(this.steps.blend(a, b, blend))
                    })?,
                    false => self.steps.blend(top, bottom, blend),
                }
            }
            "feTile" => {
                let of = self.input(attr("in"));
                // it fills the whole region, wherever the tile is
                self.used = None;
                let all = self.subregion(sides);
                match of.subregion.is_zero_area() {
                    true => self.steps.nothing(),
                    false => self.steps.add(Op::Tile(of.step, of.subregion), all),
                }
            }
            "feTurbulence" => {
                let all = self.subregion(sides).intersect(self.region);
                let turbulence = turbulence(&attr, linear, all);
                let of = self.steps.nothing();
                self.steps.effect_over(of, turbulence.into(), all)
            }
            "feDisplacementMap" => {
                let of = self.input(attr("in")).step;
                let map = self.input(attr("in2")).step;
                let channel = |name: &str| match attr(name) {
                    Some("R") => 0,
                    Some("G") => 1,
                    Some("B") => 2,
                    _ => 3,
                };
                let displacement = Displacement {
                    map: Arc::default(),
                    scale: attr("scale").and_then(number).unwrap_or(0.0) as f32,
                    channels: [channel("xChannelSelector"), channel("yChannelSelector")],
                    linear,
                };
                self.steps.displaced(of, map, displacement)
            }
            "feMorphology" => {
                let of = self.input(attr("in")).step;
                let radius = attr("radius").and_then(only_numbers).unwrap_or_default();
                let (x, y) = match radius[..] {
                    [both] => (both * sx, both * sy),
                    [x, y] => (x * sx, y * sy),
                    _ => (0.0, 0.0),
                };
                match x >= 0.0 && y >= 0.0 && x + y > 0.0 {
                    true => {
                        let morphology = Morphology {
                            x: x as f32,
                            y: y as f32,
                            dilates: attr("operator") == Some("dilate"),
                            linear: linear && !self.steps.plain[of],
                        };
                        self.steps.effect(of, morphology.into())
                    }
                    false => of,
                }
            }
            "feConvolveMatrix" => {
                let of = self.input(attr("in")).step;
                let within = self.subregion(sides).intersect(self.region);
                match convolution(&attr, linear, within) {
                    Some(convolution) => {
                        let own = self.steps.reach(of);
                        let past = convolution.past != PastEdges::Clear;
                        let bias = convolution.bias > 0.0;
                        let keeps_alpha = convolution.keeps_alpha;
                        let effect = FilterEffect::from(convolution);
                        let reach = match keeps_alpha {
                            true => own,
                            false if past || bias => grown(within, effect.expansion()),
                            false => grown(own, effect.expansion()),
                        };
                        self.steps.effect_over(of, effect, reach)
                    }
                    None => self.steps.nothing(),
                }
            }
            kind @ ("feDiffuseLighting" | "feSpecularLighting") => {
                let of = self.input(attr("in")).step;
                let within = self.subregion(sides).intersect(self.region);
                let value = |name: &str| attr(name).and_then(number).unwrap_or(1.0) as f32;
                let (strength, shine) = match kind {
                    "feDiffuseLighting" => (value("diffuseConstant"), None),
                    _ => {
                        let shine = value("specularExponent").clamp(1.0, 128.0);
                        (value("specularConstant"), Some(shine))
                    }
                };
                let [r, g, b, _] = style::color(style, groups.lighting_color(), 1.0).components;
                match children.iter().find_map(|light| self.light(light)) {
                    Some(from) if !within.is_zero_area() => {
                        let lighting = Lighting {
                            height: value("surfaceScale"),
                            strength: strength.max(0.0),
                            shine,
                            from,
                            color: [r, g, b],
                            linear,
                            within,
                        };
                        let effect = FilterEffect::from(lighting);
                        // it lights all there are pixels of
                        let reach = grown(within, effect.expansion());
                        let step = self.steps.effect_over(of, effect, reach);
                        self.steps.colored(step, groups.lighting_color())
                    }
                    _ => self.steps.nothing(),
                }
            }
            _ => return None,
        };
        self.finish(primitive, step, sides);
        Some(())
    }

    /// What `mix` makes of the light of `a` and `b`. Only done where the values make a difference to
    /// all of the picture: laid over one another they do where both are translucent
    fn of_light(
        &mut self,
        a: usize,
        b: usize,
        mix: impl FnOnce(&mut Self, usize, usize) -> Option<usize>,
    ) -> Option<usize> {
        let (a, b) = (self.steps.decoded(a), self.steps.decoded(b));
        let mixed = mix(self, a, b)?;
        Some(self.steps.encoded(mixed))
    }

    /// The light that `element` is, if it is one
    fn light(&self, element: &ElementData) -> Option<LightSource> {
        let attr = |name: &str| element.shown(LocalName::from(name)).and_then(number);
        let value = |name: &str| attr(name).unwrap_or(0.0);
        let at = |[x, y, z]: [&str; 3]| {
            let (x, y, z) = (value(x), value(y), value(z));
            let (x, y, z) = match self.units {
                None => (x, y, z),
                Some(units) => {
                    let (w, h) = (units.width(), units.height());
                    let diagonal = w.hypot(h) / std::f64::consts::SQRT_2;
                    (units.x0 + x * w, units.y0 + y * h, z * diagonal)
                }
            };
            [x as f32, y as f32, z as f32]
        };
        Some(match &*element.name.local {
            "feDistantLight" => {
                LightSource::distant(value("azimuth") as f32, value("elevation") as f32)
            }
            "fePointLight" => LightSource::Point(at(["x", "y", "z"])),
            "feSpotLight" => LightSource::spot(
                at(["x", "y", "z"]),
                at(["pointsAtX", "pointsAtY", "pointsAtZ"]),
                attr("specularExponent").unwrap_or(1.0) as f32,
                attr("limitingConeAngle").map(|degrees| degrees as f32),
            ),
            _ => return None,
        })
    }

    /// Adds an `<feImage>` that shows `picture`
    fn add_picture(
        &mut self,
        primitive: &'d ElementData,
        picture: Option<(Item, Affine)>,
        sides: [Option<f64>; 4],
    ) {
        let shown = picture.and_then(|(item, at)| {
            let ink = match item.kind.holds_boxes() {
                true => ANYWHERE,
                false => (at * item.transform).transform_rect_bbox(item.ink?),
            };
            Some((Op::Picture([item].into(), at), ink))
        });
        let step = match shown {
            Some((op, reach)) => self.steps.add(op, reach),
            None => self.steps.nothing(),
        };
        self.finish(primitive, step, sides);
    }

    /// What the primitive being added may paint in: the sides it says, and else what its inputs may,
    /// or the whole region when it has none (Filter Effects 1 §9.4)
    fn subregion(&self, [x, y, w, h]: [Option<f64>; 4]) -> Rect {
        let default = self.used.unwrap_or(self.region);
        let (x, y) = (x.unwrap_or(default.x0), y.unwrap_or(default.y0));
        let w = w.unwrap_or(default.width()).max(0.0);
        let h = h.unwrap_or(default.height()).max(0.0);
        Rect::new(x, y, x + w, y + h)
    }

    /// `step` is the result of `primitive`: what of it is in its subregion and the filter's
    fn finish(&mut self, primitive: &'d ElementData, step: usize, sides: [Option<f64>; 4]) {
        let subregion = self.subregion(sides);
        self.last = Slot {
            step: self.steps.cut(step, subregion.intersect(self.region)),
            subregion,
        };
        if let Some(name) = primitive.shown(LocalName::from("result")) {
            self.named.push((name.trim(), self.last));
        }
    }
}

/// What the attributes of an `<feTurbulence>` say, whose subregion is `area`
fn turbulence<'a>(attr: &impl Fn(&str) -> Option<&'a str>, linear: bool, area: Rect) -> Turbulence {
    let frequency = attr("baseFrequency").and_then(only_numbers);
    let frequency = match frequency.unwrap_or_default()[..] {
        [both] if both >= 0.0 => [both as f32; 2],
        [x, y] if x >= 0.0 && y >= 0.0 => [x as f32, y as f32],
        _ => [0.0; 2],
    };
    let octaves = attr("numOctaves").and_then(number).unwrap_or(1.0);
    let size = [area.width() as f32, area.height() as f32];
    Turbulence {
        frequency,
        octaves: octaves.clamp(0.0, f64::from(Turbulence::MOST_OCTAVES)) as u32,
        seed: attr("seed").and_then(number).unwrap_or(0.0) as i32,
        fractal: attr("type") == Some("fractalNoise"),
        stitch: (attr("stitchTiles") == Some("stitch")).then_some(size),
        linear,
    }
}

/// What the attributes of an `<feConvolveMatrix>` say, whose subregion is `within`; none when they
/// contradict one another
fn convolution<'a>(
    attr: &impl Fn(&str) -> Option<&'a str>,
    linear: bool,
    within: Rect,
) -> Option<Convolution> {
    let whole = |value: f64| (value.fract() == 0.0 && value >= 0.0).then_some(value as usize);
    let order = attr("order").map_or(Some(vec![3.0]), only_numbers)?;
    let (columns, rows) = match order[..] {
        [both] => (whole(both)?, whole(both)?),
        [columns, rows] => (whole(columns)?, whole(rows)?),
        _ => return None,
    };
    let mut kernel = attr("kernelMatrix").and_then(only_numbers)?;
    let count = columns.checked_mul(rows)?;
    if count == 0 || count > Convolution::MOST || kernel.len() != count {
        return None;
    }
    let target = |name: &str, count: usize| match attr(name).and_then(number) {
        None => Some(count / 2),
        Some(at) => whole(at).filter(|at| *at < count),
    };
    let target = (target("targetX", columns)?, target("targetY", rows)?);
    let divisor = attr("divisor").and_then(number).filter(|by| *by != 0.0);
    let sum: f64 = kernel.iter().sum();
    let divisor = divisor.unwrap_or(if sum == 0.0 { 1.0 } else { sum });
    kernel.reverse();
    Some(Convolution {
        kernel: kernel.into_iter().map(|k| (k / divisor) as f32).collect(),
        columns: columns as u32,
        target: (target.0 as u32, target.1 as u32),
        bias: attr("bias").and_then(number).unwrap_or(0.0) as f32,
        past: match attr("edgeMode") {
            Some("wrap") => PastEdges::Wrap,
            Some("none") => PastEdges::Clear,
            _ => PastEdges::Duplicate,
        },
        within,
        keeps_alpha: attr("preserveAlpha") == Some("true"),
        linear,
    })
}

/// Whether `matrix` makes one colour of all
fn is_one_color(matrix: &ColorMatrix) -> bool {
    let rows = matrix.0.as_chunks::<5>().0;
    rows[..3].iter().all(|row| row[..4] == [0.0; 4])
}

/// Multiplication by `matrix`, of light when the colours are `linear`: only when that matters
fn multiplied(mut matrix: ColorMatrix, linear: bool) -> FilterEffect {
    let rows = matrix.0.as_chunks_mut::<5>().0;
    let alpha = rows[3];
    let alone = |row: usize| {
        let mut own = [0.0; 5];
        own[row] = 1.0;
        own
    };
    let simple = |(index, row): (usize, &[f32; 5])| row[..4] == [0.0; 4] || *row == alone(index);
    if !linear {
        return matrix.into();
    }
    if alpha[..3] != [0.0; 3] || !rows[..3].iter().enumerate().all(simple) {
        return FilterEffect::LinearColorMatrix(matrix);
    }
    for row in &mut rows[..3] {
        row[4] = of_light(row[4].clamp(0.0, 1.0));
    }
    matrix.into()
}

fn color_matrix(kind: Option<&str>, values: Option<&str>) -> ColorMatrix {
    let values = values.and_then(only_numbers);
    let one = |default: f64| {
        let first = values.as_ref().and_then(|v| v.first().copied());
        first.unwrap_or(default) as f32
    };
    match kind.unwrap_or("matrix") {
        "saturate" => ColorMatrix::saturate(one(1.0)),
        "hueRotate" => ColorMatrix::hue_rotate(one(0.0).to_radians()),
        "luminanceToAlpha" => LUMINANCE_TO_ALPHA,
        _ => match &values {
            None => ColorMatrix::IDENTITY,
            Some(values) => {
                let values: Vec<f32> = values.iter().map(|v| *v as f32).collect();
                // with too few or too many it does nothing
                values.try_into().map_or(ColorMatrix::IDENTITY, ColorMatrix)
            }
        },
    }
}

/// An `<feFuncR>` and its like
enum Function {
    /// slope and intercept
    Line(f64, f64),
    /// amplitude, exponent and offset
    Gamma(f64, f64, f64),
    /// values at even distances, with lines between them
    Table(Vec<f64>),
    /// values that each hold for a part
    Discrete(Vec<f64>),
}

impl Function {
    fn of(element: &ElementData) -> Self {
        let attr = |name: &str| element.shown(LocalName::from(name));
        let value = |name: &str, default: f64| attr(name).and_then(number).unwrap_or(default);
        let values = || (attr("tableValues").and_then(only_numbers)).unwrap_or_default();
        match attr("type") {
            Some("linear") => Self::Line(value("slope", 1.0), value("intercept", 0.0)),
            Some("gamma") => {
                let (amplitude, offset) = (value("amplitude", 1.0), value("offset", 0.0));
                match value("exponent", 1.0) {
                    1.0 => Self::Line(amplitude, offset),
                    exponent => Self::Gamma(amplitude, exponent, offset),
                }
            }
            Some(kind @ ("table" | "discrete")) => match (values(), kind) {
                (values, _) if values.is_empty() => Self::Line(1.0, 0.0),
                (values, _) if values.len() == 1 => Self::Line(0.0, values[0]),
                (values, "table") if values.len() == 2 => {
                    Self::Line(values[1] - values[0], values[0])
                }
                (values, "table") => Self::Table(values),
                (values, _) => Self::Discrete(values),
            },
            _ => Self::Line(1.0, 0.0),
        }
    }

    fn at(&self, value: f64) -> f64 {
        match self {
            Self::Line(slope, intercept) => slope * value + intercept,
            Self::Gamma(amplitude, exponent, offset) => amplitude * value.powf(*exponent) + offset,
            Self::Table(values) => {
                let last = values.len() - 1;
                let at = value * last as f64;
                let from = (at as usize).min(last);
                let to = (from + 1).min(last);
                values[from] + (at - from as f64) * (values[to] - values[from])
            }
            Self::Discrete(values) => {
                let at = (value * values.len() as f64) as usize;
                values[at.min(values.len() - 1)]
            }
        }
    }
}

/// What an `<feComponentTransfer>` with these children does: a matrix when that is enough
fn transfer(functions: &[&ElementData], linear: bool) -> FilterEffect {
    let functions = ["feFuncR", "feFuncG", "feFuncB", "feFuncA"].map(|name| {
        // the last of a kind counts
        let own = functions.iter().rev().find(|e| &*e.name.local == name);
        own.map_or(Function::Line(1.0, 0.0), |e| Function::of(e))
    });
    let mut matrix = ColorMatrix::IDENTITY;
    let lines = functions.iter().enumerate().all(|(row, function)| {
        let Function::Line(slope, intercept) = *function else {
            return false;
        };
        matrix.0[row * 6] = slope as f32;
        matrix.0[row * 5 + 4] = intercept as f32;
        true
    });
    if lines {
        match multiplied(matrix, linear) {
            FilterEffect::LinearColorMatrix(_) => {}
            simple => return simple,
        }
    }
    let table = Transfer::new(|component, value| {
        let function = |value: f32| functions[component].at(value.into()).clamp(0.0, 1.0) as f32;
        match linear && component < 3 {
            true => of_light(function(light(value))),
            false => function(value),
        }
    });
    table.into()
}

fn mix(mode: &str) -> Mix {
    match mode {
        "multiply" => Mix::Multiply,
        "screen" => Mix::Screen,
        "overlay" => Mix::Overlay,
        "darken" => Mix::Darken,
        "lighten" => Mix::Lighten,
        "color-dodge" => Mix::ColorDodge,
        "color-burn" => Mix::ColorBurn,
        "hard-light" => Mix::HardLight,
        "soft-light" => Mix::SoftLight,
        "difference" => Mix::Difference,
        "exclusion" => Mix::Exclusion,
        "hue" => Mix::Hue,
        "saturation" => Mix::Saturation,
        "color" => Mix::Color,
        "luminosity" => Mix::Luminosity,
        _ => Mix::Normal,
    }
}

fn css_function(style: &ComputedStyle, function: &ComputedFilterFunction) -> Option<FilterEffect> {
    Some(match function {
        ComputedFilterFunction::Blur(radius) => GaussianBlur {
            std_deviation: *radius,
        }
        .into(),
        ComputedFilterFunction::Amount(kind, amount) => match kind {
            AmountKind::Brightness => ColorMatrix::brightness(*amount),
            AmountKind::Contrast => ColorMatrix::contrast(*amount),
            AmountKind::Grayscale => ColorMatrix::grayscale(*amount),
            AmountKind::Invert => ColorMatrix::invert(*amount),
            AmountKind::Opacity => ColorMatrix::opacity(*amount),
            AmountKind::Saturate => ColorMatrix::saturate(*amount),
            AmountKind::Sepia => ColorMatrix::sepia(*amount),
        }
        .into(),
        ComputedFilterFunction::HueRotate(angle) => {
            ColorMatrix::hue_rotate(crate::css_values::degrees(angle).to_radians() as f32).into()
        }
        ComputedFilterFunction::DropShadow(shadow) => DropShadow {
            dx: shadow.x,
            dy: shadow.y,
            std_deviation: shadow.blur,
            color: style::color(style, &shadow.color, 1.0),
        }
        .into(),
        ComputedFilterFunction::Url(_) => return None,
    })
}
