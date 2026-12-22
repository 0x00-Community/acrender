//! `clip-path` and `mask`

use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::{ClipRule, MaskType, TransformBox, Visibility};
use acss::values::image::ImageOf;
use acss::values::mask::{Composite, MaskMode};
use acss::values::shape::{ClipPathOf, GeometryBox};
use kurbo::{Affine, Rect, Shape as _};
use markup5ever::LocalName;

use acde_scene::peniko::{Compose, Fill};

use super::build::{Builder, Cx, Link, Target, invertible, svg_element};
use super::paint::box_units;
use super::units::{Along, Length};
use super::{Clip, ClipShape, Mask, shape};
use crate::NodeId;
use crate::acss_to_kurbo::transform_about;

impl Builder<'_> {
    /// The `clip-path` of an element styled `style`, in its user space; `None` when nothing is clipped
    pub(super) fn clip_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
        stroke_box: &dyn Fn() -> Option<Rect>,
    ) -> Option<Clip> {
        match style.groups.clip_path() {
            ClipPathOf::None => None,
            ClipPathOf::Url(url) => {
                let target = self.target(&url.href)?;
                self.within(target.doc, |this| this.clip_path(target.node, cx, bounds))
            }
            ClipPathOf::Shape(shape, reference) => {
                let (w, h) = cx.metrics.viewport;
                let reference = match reference.unwrap_or(GeometryBox::BorderBox) {
                    GeometryBox::ViewBox => Rect::new(0.0, 0.0, w, h),
                    GeometryBox::FillBox | GeometryBox::ContentBox | GeometryBox::PaddingBox => {
                        bounds?
                    }
                    GeometryBox::StrokeBox
                    | GeometryBox::BorderBox
                    | GeometryBox::MarginBox
                    | GeometryBox::HalfBorderBox => stroke_box().or(bounds)?,
                };
                let (path, rule) = match shape {
                    None => (Some(reference.to_path(0.1)), Fill::NonZero),
                    Some(shape) => (
                        crate::css_paths::basic_shape(style, shape, reference, 1.0),
                        match crate::css_paths::is_even_odd(shape) {
                            true => Fill::EvenOdd,
                            false => Fill::NonZero,
                        },
                    ),
                };
                let shapes = path.into_iter().map(|path| ClipShape {
                    path,
                    rule,
                    clips: Vec::new(),
                });
                Some(Clip {
                    shapes: shapes.collect(),
                    clips: Vec::new(),
                })
            }
        }
    }

    /// The `<clipPath>` element `target` applied to something with the box `bounds`; `None` when it is not one
    fn clip_path(&mut self, target: NodeId, cx: &Cx<'_>, bounds: Option<Rect>) -> Option<Clip> {
        let element = self.svg_element(target)?;
        if &*element.name.local != "clipPath" || self.comes_round(Link::Resource, target) {
            return None;
        }
        let style = self.own_style(target)?;
        let of_box = element.attr(LocalName::from("clipPathUnits")) == Some("objectBoundingBox");
        let units = match of_box {
            true => bounds.and_then(box_units),
            false => Some(Affine::IDENTITY),
        };
        let (w, h) = cx.metrics.viewport;
        let own = transform_about(&style, Rect::new(0.0, 0.0, w, h)).unwrap_or_default();
        let Some(place) = units.map(|units| own * units).filter(|p| invertible(*p)) else {
            return Some(Clip::default());
        };
        let clip = self.following(Link::Resource, target, |this| {
            let mut clip = Clip::default();
            if let Some(own) = this.clip_of(&style, cx, bounds, &|| bounds) {
                clip.clips.push(own);
            }
            let children = &this.doc.nodes[target].children;
            for &child in children {
                this.clip_shapes(child, &style, cx, place, None, &mut clip.shapes);
            }
            Some(clip)
        });
        Some(clip.unwrap_or_default())
    }

    /// The outline of `node`, a child of a `<clipPath>` or what a `<use>` there shows, added to `out`
    /// under `place`
    fn clip_shapes(
        &mut self,
        node: NodeId,
        parent: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        place: Affine,
        copy: Option<NodeId>,
        out: &mut Vec<ClipShape>,
    ) {
        let Some(element) = self.svg_element(node) else {
            return;
        };
        let Some(style) = self.style(node, parent, copy) else {
            return;
        };
        if style.is_display_none() || !self.passes_conditions(element) || !self.may_copy() {
            return;
        }
        let groups = &style.groups;
        let (w, h) = cx.metrics.viewport;
        let (outline, bounds) = match &*element.name.local {
            "text" => match self.text_outline(node, element, &style, cx) {
                Some((path, bounds)) => (Some(path), bounds),
                None => return,
            },
            _ => {
                let outline = shape::outline(element, &style, &cx.metrics).map(|o| o.path);
                let bounds = outline.as_ref().map(kurbo::Shape::bounding_box);
                (outline, bounds)
            }
        };
        let reference = match groups.transform_box() {
            TransformBox::ViewBox => Rect::new(0.0, 0.0, w, h),
            _ => bounds.unwrap_or(Rect::ZERO),
        };
        let place = place * transform_about(&style, reference).unwrap_or_default();
        if &*element.name.local == "use" {
            let Some(Target { doc, node: target }) =
                super::href(element).and_then(|href| self.shown_by(href))
            else {
                return;
            };
            // only a shape or text may be shown here, not a group or another `<use>`
            let shown = svg_element(doc, target).map(|e| &*e.name.local);
            if copy.is_some()
                || shown.is_none_or(|tag| matches!(tag, "use" | "g" | "svg" | "symbol"))
            {
                return;
            }
            let place = place
                * Affine::translate((
                    f64::from(groups.x().resolve(w as f32)),
                    f64::from(groups.y().resolve(h as f32)),
                ));
            let at = out.len();
            self.within(doc, |this| {
                this.clip_shapes(target, &style, cx, place, Some(target), out);
            });
            // the `<use>`'s own clip-path, about what it shows
            let shown = out[at..]
                .iter()
                .map(|s| (place.inverse() * s.path.clone()).bounding_box())
                .reduce(|a, b| a.union(b));
            if let Some(mut clip) = self.clip_of(&style, cx, shown, &|| shown) {
                clip.transform(place);
                for shape in &mut out[at..] {
                    shape.clips.push(clip.clone());
                }
            }
            return;
        }
        let Some(outline) = outline else { return };
        // what is in text is visible or not by itself
        let is_text = &*element.name.local == "text";
        let hidden = !is_text && *groups.visibility() != Visibility::Visible;
        if hidden || !outline.is_finite() {
            return;
        }
        let clips = self
            .clip_of(&style, cx, bounds, &|| bounds)
            .map(|mut clip| {
                clip.transform(place);
                clip
            });
        out.push(ClipShape {
            path: place * outline,
            rule: match groups.clip_rule() {
                _ if is_text => Fill::NonZero,
                ClipRule::Nonzero => Fill::NonZero,
                ClipRule::Evenodd => Fill::EvenOdd,
            },
            clips: clips.into_iter().collect(),
        });
    }

    /// The `<mask>`s of an element styled `style`, in its user space, the topmost first. A reference
    /// to none is as if it were not there, on a CSS box (`of_box`) it lets nothing show (as Chrome;
    /// css-masking-1 §7.1 has the latter for both)
    pub(super) fn masks_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
        of_box: bool,
    ) -> Vec<Mask> {
        let images = &style.groups.mask_image().0;
        let modes = &style.groups.mask_mode().0;
        let composites = &style.groups.mask_composite().0;
        let mut out = Vec::new();
        for (index, image) in images.iter().enumerate() {
            let ImageOf::Url(url) = image else { continue };
            if of_box && !self.is_mask(&url.href) {
                continue;
            }
            let mode = modes.get(index % modes.len().max(1)).copied();
            let mode = mode.unwrap_or(MaskMode::MatchSource);
            let target = self.target(&url.href);
            let mask = target.and_then(|target| {
                self.within(target.doc, |this| this.mask(target.node, mode, cx, bounds))
            });
            let mask = mask.or_else(|| of_box.then(|| Mask::nothing(false)));
            let compose = match composites.get(index % composites.len().max(1)) {
                None | Some(Composite::Add) => Compose::SrcOver,
                Some(Composite::Subtract) => Compose::SrcOut,
                Some(Composite::Intersect) => Compose::SrcIn,
                Some(Composite::Exclude) => Compose::Xor,
            };
            out.extend(mask.map(|mask| Mask { compose, ..mask }));
        }
        out
    }

    fn mask(
        &mut self,
        target: NodeId,
        mode: MaskMode,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Mask> {
        let element = self.svg_element(target)?;
        if &*element.name.local != "mask" || self.comes_round(Link::Resource, target) {
            return None;
        }
        let style = self.own_style(target)?;
        let luminance = match mode {
            MaskMode::MatchSource => *style.groups.mask_type() == MaskType::Luminance,
            MaskMode::Luminance => true,
            MaskMode::Alpha => false,
        };
        let metrics = &cx.metrics;
        let side = |name: &str, along, default| {
            let length = element.attr(LocalName::from(name)).and_then(Length::parse);
            let length = length.unwrap_or(Length::percent(default));
            match element.attr(LocalName::from("maskUnits")) {
                Some("userSpaceOnUse") => length.resolve(metrics.basis(along), metrics, &style),
                _ => length.fraction(metrics, &style),
            }
        };
        let (x, y) = (side("x", Along::X, -10.0), side("y", Along::Y, -10.0));
        let w = side("width", Along::X, 120.0);
        let h = side("height", Along::Y, 120.0);
        let region = Rect::new(x, y, x + w, y + h);
        let units = bounds.and_then(box_units);
        let region = match element.attr(LocalName::from("maskUnits")) {
            Some("userSpaceOnUse") => Some(region),
            _ => units.map(|units| units.transform_rect_bbox(region)),
        };
        let transform = match element.attr(LocalName::from("maskContentUnits")) {
            Some("objectBoundingBox") => units,
            _ => Some(Affine::IDENTITY),
        };
        let (Some(region), Some(transform)) = (region, transform) else {
            return Some(Mask::nothing(luminance));
        };
        if !(w > 0.0 && h > 0.0) {
            return Some(Mask::nothing(luminance));
        }
        let inner = Cx {
            ctm: cx.ctm * transform,
            owner: None,
            copy: None,
            context: None,
            lines: None,
            ..*cx
        };
        let Some(items) = self.shared_content(target, &style, &inner) else {
            return Some(Mask::nothing(luminance));
        };
        let (clips, masks) = self
            .following(Link::Resource, target, |this| {
                let clip = this.clip_of(&style, cx, bounds, &|| bounds);
                let masks = this.masks_of(&style, cx, bounds, false);
                Some((clip.into_iter().collect(), masks))
            })
            .unwrap_or_default();
        Some(Mask {
            region,
            luminance,
            transform,
            items,
            clips,
            masks,
            compose: Compose::SrcOver,
        })
    }
}

impl Mask {
    /// One that lets nothing show
    fn nothing(luminance: bool) -> Self {
        Self {
            region: Rect::ZERO,
            luminance,
            transform: Affine::IDENTITY,
            items: Arc::new([]),
            clips: Vec::new(),
            masks: Vec::new(),
            compose: Compose::SrcOver,
        }
    }
}

impl Clip {
    /// Moves it to the coordinate system `to` maps its own to
    fn transform(&mut self, to: Affine) {
        for shape in &mut self.shapes {
            shape.path.apply_affine(to);
            shape.clips.iter_mut().for_each(|clip| clip.transform(to));
        }
        self.clips.iter_mut().for_each(|clip| clip.transform(to));
    }
}
