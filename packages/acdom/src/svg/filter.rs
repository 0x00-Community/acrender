//! `filter`: the CSS functions and `<filter>`s, as steps the compositor can do: pictures painted again
//! elsewhere, blurred, multiplied by a matrix and laid over one another. What needs the pixels around
//! a pixel (feMorphology, feConvolveMatrix, feDisplacementMap, lighting) or a curve for each
//! component is no such step yet; a filter with one is ignored

use std::sync::Arc;

use acde_scene::peniko::Color;
use acde_scene::peniko::{BlendMode, Compose, Mix};
use acde_scene::{ColorMatrix, DropShadow, FilterEffect, GaussianBlur};
use acss::ComputedStyle;
use acss::properties::keywords::ColorInterpolationFilters;
use acss::values::effects::{AmountKind, ComputedFilterFunction};
use kurbo::{Affine, Rect, Vec2};
use markup5ever::LocalName;

use super::Item;
use super::build::{Builder, Cx, svg_element};
use super::paint::box_units;
use super::style;
use super::units::{Along, Length, number, numbers};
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
        };
        one.into_iter().flatten().chain(more.iter().copied())
    }

    fn renumber(&mut self, to: &[usize]) {
        match self {
            Op::Source | Op::Nothing | Op::Flood(_) | Op::Picture(..) => {}
            Op::Effects(of, _) | Op::Moved(of, _) | Op::Cut(of) | Op::Tile(of, _) => *of = to[*of],
            Op::Stack(of) => of.iter_mut().for_each(|of| *of = to[*of]),
            Op::Blend { top, bottom, .. } => (*top, *bottom) = (to[*top], to[*bottom]),
        }
    }
}

impl Filter {
    /// Whether the element's picture is painted once and where it is
    pub fn paints_source_in_place(&self) -> bool {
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
                Op::Source => uses[index] <= 1,
                Op::Moved(..) | Op::Tile(..) => uses[index] == 0,
                _ => true,
            };
        }
        once
    }
}

/// Steps while they are added
struct Steps(Vec<Step>);

impl Steps {
    fn add(&mut self, op: Op, reach: Rect) -> usize {
        self.0.push(Step { op, reach });
        self.0.len() - 1
    }

    fn reach(&self, of: usize) -> Rect {
        self.0[of].reach
    }

    fn nothing(&mut self) -> usize {
        self.add(Op::Nothing, Rect::ZERO)
    }

    fn effect(&mut self, of: usize, effect: FilterEffect) -> usize {
        let filter: acde_scene::Filter = [effect].into_iter().collect();
        let (r, e) = (self.reach(of), filter.expansion());
        let reach = Rect::new(r.x0 + e.x0, r.y0 + e.y0, r.x1 + e.x1, r.y1 + e.y1);
        self.add(Op::Effects(of, Arc::new(filter)), reach)
    }

    fn cut(&mut self, of: usize, to: Rect) -> usize {
        let reach = self.reach(of);
        if to.contains_rect(reach) {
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
        self.0.truncate(last + 1);
        let mut uses = vec![0_u32; self.0.len()];
        uses[last] = 1;
        for index in (0..self.0.len()).rev() {
            if uses[index] == 0 {
                continue;
            }
            let of: Vec<usize> = self.0[index].op.inputs().collect();
            of.into_iter().for_each(|of| uses[of] += 1);
        }
        let mut out: Vec<Step> = Vec::new();
        let mut work: Vec<u64> = Vec::new();
        let mut to = vec![0; self.0.len()];
        for (index, mut step) in self.0.into_iter().enumerate() {
            if uses[index] == 0 {
                continue;
            }
            if let Op::Effects(of, more) = &step.op
                && uses[*of] == 1
                && let Some(before) = out.get_mut(to[*of])
                && let Op::Effects(_, effects) = &mut before.op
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
        let of_inputs = match op {
            Op::Moved(_, by) => own - *by,
            Op::Tile(_, tile) => *tile,
            Op::Effects(_, effects) => {
                let e = effects.expansion();
                Rect::new(own.x0 - e.x1, own.y0 - e.y1, own.x1 - e.x0, own.y1 - e.y0)
            }
            _ => own,
        };
        // the effects are of what their layer holds, which is cut to this
        let shown = match op {
            Op::Effects(..) => of_inputs,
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
    /// user units per unit of a primitive's numbers
    scale: (f64, f64),
}

impl<'d> Builder<'d> {
    /// The `filter` of an element styled `style`. A chain with a reference that is not a `<filter>` is
    /// ignored as a whole (Filter Effects 1 §7), and so is one with something no step can do
    pub(super) fn filter_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
        ink: Option<Rect>,
    ) -> Option<Filter> {
        let functions = &style.groups.filter().0;
        if functions.is_empty() {
            return None;
        }
        let mut steps = Steps(Vec::new());
        let mut last = steps.add(Op::Source, ink.unwrap_or(Rect::ZERO));
        for function in functions {
            let ComputedFilterFunction::Url(url) = function else {
                last = steps.effect(last, css_function(style, function)?);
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
        let attr = |name: &str| element.attr(LocalName::from(name));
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
            scale: of_box.map_or((1.0, 1.0), |b| (b.width(), b.height())),
        };
        let mut any = false;
        for &child in &self.doc.nodes[node].children {
            let Some(primitive) = self.svg_element(child) else {
                continue;
            };
            if !primitive.name.local.starts_with("fe") {
                continue;
            }
            any = true;
            graph.used = None;
            let own = self.own_style(child)?;
            let side = |name: &str, along| {
                let length = primitive
                    .attr(LocalName::from(name))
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
            let functions = self.children_of(child);
            graph.add(primitive, &own, sides, &functions)?;
        }
        if !any {
            return Some(graph.steps.nothing());
        }
        Some(graph.last.step)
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
        let attr = |name: &str| primitive.attr(LocalName::from(name));
        let groups = &style.groups;
        let linear = *groups.color_interpolation_filters() == ColorInterpolationFilters::Linearrgb;
        let (sx, sy) = self.scale;
        self.used = None;
        let flood = || {
            let opacity = groups.flood_opacity().0.clamp(0.0, 1.0);
            style::color(style, groups.flood_color(), opacity)
        };
        let deviation = |default: f64| {
            let values = attr("stdDeviation").map(numbers).unwrap_or_default();
            let (x, y) = match values[..] {
                [] => (default, default),
                [both] => (both, both),
                [x, y, ..] => (x, y),
            };
            let (x, y) = (x.max(0.0) * sx, y.max(0.0) * sy);
            // the compositor blurs the same both ways
            ((x - y).abs() <= 1e-3 * x.max(y)).then_some(x as f32)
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
                    self.steps.add(Op::Flood(color), all)
                }
                _ => self.steps.nothing(),
            },
            "feGaussianBlur" => {
                let of = self.input(attr("in")).step;
                match deviation(0.0)? {
                    std_deviation if std_deviation > 0.0 => {
                        let blur = GaussianBlur { std_deviation };
                        self.steps.effect(of, blur.into())
                    }
                    _ => of,
                }
            }
            "feDropShadow" => {
                let of = self.input(attr("in")).step;
                let by = offset(2.0);
                let shadow = DropShadow {
                    dx: by.x as f32,
                    dy: by.y as f32,
                    std_deviation: deviation(2.0)?,
                    color: flood(),
                };
                self.steps.effect(of, shadow.into())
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
                let matrix = color_matrix(attr("type"), attr("values"))?;
                self.steps.effect(of, shown(matrix, linear).into())
            }
            "feComponentTransfer" => {
                let of = self.input(attr("in")).step;
                let matrix = transfer(children)?;
                self.steps.effect(of, shown(matrix, linear).into())
            }
            "feMerge" => {
                let nodes = children.iter().filter(|e| &*e.name.local == "feMergeNode");
                let of = nodes.map(|e| self.input(e.attr(LocalName::from("in"))).step);
                let of = of.collect();
                self.steps.stack(of)
            }
            "feBlend" => {
                let top = self.input(attr("in")).step;
                let bottom = self.input(attr("in2")).step;
                let mode = attr("mode").map_or(Mix::Normal, mix);
                let blend = BlendMode::new(mode, Compose::SrcOver);
                self.steps.blend(top, bottom, blend)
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
                        let step = self.arithmetic(top, bottom, k)?;
                        self.finish(primitive, step, sides);
                        return Some(());
                    }
                    _ => Compose::SrcOver,
                };
                let blend = BlendMode::new(Mix::Normal, compose);
                self.steps.blend(top, bottom, blend)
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
            _ => return None,
        };
        self.finish(primitive, step, sides);
        Some(())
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
        if let Some(name) = primitive.attr(LocalName::from("result")) {
            self.named.push((name.trim(), self.last));
        }
    }

    /// `k1 * a * b + k2 * a + k3 * b + k4`, of premultiplied colours
    fn arithmetic(&mut self, a: usize, b: usize, [k1, k2, k3, k4]: [f64; 4]) -> Option<usize> {
        if k4 > 0.0 {
            return None;
        }
        // what of one is outside the other: exact where that one is opaque or transparent, as what
        // an inner shadow is cut out of
        let out = BlendMode::new(Mix::Normal, Compose::SrcOut);
        match (k1, k2, k3) {
            (0.0, -1.0, 1.0) => return Some(self.steps.blend(b, a, out)),
            (0.0, 1.0, -1.0) => return Some(self.steps.blend(a, b, out)),
            _ if k1 < 0.0 || k2 < 0.0 || k3 < 0.0 || k4 < 0.0 => return None,
            _ => {}
        }
        let mut terms = Vec::new();
        let mut term = |steps: &mut Steps, of: usize, k: f64| {
            if k > 0.0 {
                let scaled = ColorMatrix::opacity(k as f32).into();
                terms.push(if k == 1.0 {
                    of
                } else {
                    steps.effect(of, scaled)
                });
            }
        };
        if k1 > 0.0 {
            let product = BlendMode::new(Mix::Multiply, Compose::SrcIn);
            let product = self.steps.blend(a, b, product);
            term(self.steps, product, k1);
        }
        term(self.steps, a, k2);
        term(self.steps, b, k3);
        let plus = BlendMode::new(Mix::Normal, Compose::Plus);
        let sum = terms
            .into_iter()
            .reduce(|sum, of| self.steps.blend(of, sum, plus));
        Some(sum.unwrap_or_else(|| self.steps.nothing()))
    }
}

/// `matrix` for colours in sRGB, when its own are linear: exact for the components that it sets, not
/// for those it mixes
fn shown(mut matrix: ColorMatrix, linear: bool) -> ColorMatrix {
    if linear {
        for row in matrix.0.as_chunks_mut::<5>().0.iter_mut().take(3) {
            if row[..4].iter().all(|k| *k == 0.0) {
                let light = row[4].clamp(0.0, 1.0);
                row[4] = match light <= 0.003_130_8 {
                    true => light * 12.92,
                    false => 1.055 * light.powf(1.0 / 2.4) - 0.055,
                };
            }
        }
    }
    matrix
}

fn color_matrix(kind: Option<&str>, values: Option<&str>) -> Option<ColorMatrix> {
    let values = values.map(numbers);
    let one = |default: f64| {
        let first = values.as_ref().and_then(|v| v.first().copied());
        first.unwrap_or(default) as f32
    };
    Some(match kind.unwrap_or("matrix") {
        "saturate" => ColorMatrix::saturate(one(1.0).max(0.0)),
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
    })
}

/// The functions of a `<feComponentTransfer>`; `None` when one is not a line
fn transfer(functions: &[&ElementData]) -> Option<ColorMatrix> {
    let mut matrix = ColorMatrix::IDENTITY;
    for (row, name) in ["feFuncR", "feFuncG", "feFuncB", "feFuncA"]
        .into_iter()
        .enumerate()
    {
        let Some(function) = functions.iter().rev().find(|e| &*e.name.local == name) else {
            continue;
        };
        let attr = |name: &str| function.attr(LocalName::from(name));
        let value = |name: &str, default: f64| attr(name).and_then(number).unwrap_or(default);
        let (slope, intercept) = match attr("type") {
            Some("linear") => (value("slope", 1.0), value("intercept", 0.0)),
            Some("gamma") => {
                let (amplitude, offset) = (value("amplitude", 1.0), value("offset", 0.0));
                match value("exponent", 1.0) {
                    0.0 => (0.0, amplitude + offset),
                    1.0 => (amplitude, offset),
                    _ if amplitude == 0.0 => (0.0, offset),
                    _ => return None,
                }
            }
            Some(kind @ ("table" | "discrete")) => {
                let values = attr("tableValues").map(numbers).unwrap_or_default();
                match values[..] {
                    [] => (1.0, 0.0),
                    [first, ref rest @ ..] if rest.iter().all(|v| *v == first) => (0.0, first),
                    [first, last] if kind == "table" => (last - first, first),
                    _ => return None,
                }
            }
            _ => continue,
        };
        matrix.0[row * 6] = slope as f32;
        matrix.0[row * 5 + 4] = intercept as f32;
    }
    Some(matrix)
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
