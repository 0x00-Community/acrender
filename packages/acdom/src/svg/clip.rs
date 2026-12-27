//! `clip-path` and `mask`

use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::{ClipRule, MaskType, TransformBox, Visibility};
use acss::values::image::{ComputedImage, ImageOf};
use acss::values::mask::{Composite, CoordBox, MaskClip, MaskMode};
use acss::values::shape::{ClipPathOf, GeometryBox};
use kurbo::{Affine, Rect, Shape as _};
use markup5ever::LocalName;

use acde_scene::peniko::{Compose, Fill};

use super::build::{Builder, Cx, Link, Target, invertible, refers, svg_element};
use super::paint::box_units;
use super::units::{Along, Length};
use super::{Clip, ClipShape, Mask, MaskContent, MaskSource, PictureMask};
use crate::NodeId;
use crate::acss_to_kurbo::transform_about;
use crate::node::Status;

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
                    None => (reference.to_path(0.1), Fill::NonZero),
                    Some(shape) => (
                        crate::css_paths::basic_shape(style, shape, reference, 1.0),
                        crate::css_paths::fill_rule(shape),
                    ),
                };
                Some(Clip {
                    shapes: vec![ClipShape {
                        path,
                        rule,
                        clips: Vec::new(),
                    }],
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
        let cx = &self.cx_of_definition(target, cx);
        let style = self.own_style(target)?;
        let of_box = element.shown(LocalName::from("clipPathUnits")) == Some("objectBoundingBox");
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
            if !this.pay(children.len()) {
                return Some(clip);
            }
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
                let outline = self.outline(element, &style, &cx.metrics).map(|o| o.path);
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

    /// The layers of the mask of an element styled `style`, in its user space, the topmost first. Of a
    /// CSS box only the `<mask>`s: the painter has its pictures. A reference to no `<mask>` lets
    /// nothing show, but is as if it were not there when it is all there is on an SVG element (as in
    /// Chrome; css-masking-1 §7.1 has the former for both)
    pub(super) fn masks_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
        on: MaskOn<'_>,
    ) -> Vec<Mask> {
        let groups = &style.groups;
        let images = &groups.mask_image().0;
        if images.iter().all(|image| matches!(image, ImageOf::None)) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (layer, image) in images.iter().enumerate() {
            let image = self.page.used_image(image).0;
            let source = match (image, on) {
                (ImageOf::None, MaskOn::Element(..)) => MaskSource::Nothing,
                (ImageOf::Url(url), _)
                    if self.is_mask(&url.href)
                        || !matches!(on, MaskOn::Box) && refers(&url.href) =>
                {
                    let mode = cyclic(&groups.mask_mode().0, layer).copied();
                    let mode = mode.unwrap_or(MaskMode::MatchSource);
                    let mask = self.target(&url.href).and_then(|target| {
                        self.within(target.doc, |this| this.mask(target.node, mode, cx, bounds))
                    });
                    match mask {
                        Some(mask) => mask,
                        None if images.len() == 1 && !matches!(on, MaskOn::Box) => continue,
                        None => MaskSource::Nothing,
                    }
                }
                (_, MaskOn::Box) => continue,
                (_, MaskOn::Element(node, stroke_box)) => {
                    // what is in a file has no pictures loaded for it, and a mask of one picture
                    // that cannot be had is as if it were not there
                    if self.is_abroad() || images.len() == 1 && self.has_failed(node, image) {
                        continue;
                    }
                    match picture_mask(node, style, layer, cx, bounds, stroke_box) {
                        Some(picture) => MaskSource::Picture(Box::new(picture)),
                        None => MaskSource::Nothing,
                    }
                }
            };
            let compose = match cyclic(&groups.mask_composite().0, layer) {
                None | Some(Composite::Add) => Compose::SrcOver,
                Some(Composite::Subtract) => Compose::SrcOut,
                Some(Composite::Intersect) => Compose::SrcIn,
                Some(Composite::Exclude) => Compose::Xor,
            };
            out.push(Mask {
                layer,
                compose,
                source,
            });
        }
        out
    }

    /// Whether the picture `image`, the first of the mask of `node`, could not be loaded
    fn has_failed(&self, node: NodeId, image: &ComputedImage) -> bool {
        let ImageOf::Url(url) = image else {
            return false;
        };
        let Ok(url) = url::Url::parse(&url.href) else {
            return true;
        };
        let element = self.doc.nodes[node].element_data();
        let picture = element.and_then(|e| e.mask_images.first()?.as_ref());
        picture.is_some_and(|p| *p.url == url && matches!(p.status, Status::Error))
    }

    fn mask(
        &mut self,
        target: NodeId,
        mode: MaskMode,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<MaskSource> {
        let element = self.svg_element(target)?;
        if &*element.name.local != "mask" || self.comes_round(Link::Resource, target) {
            return None;
        }
        let cx = &self.cx_of_definition(target, cx);
        let style = self.own_style(target)?;
        let luminance = match mode {
            MaskMode::MatchSource => *style.groups.mask_type() == MaskType::Luminance,
            MaskMode::Luminance => true,
            MaskMode::Alpha => false,
        };
        let metrics = &cx.metrics;
        let side = |name: &str, along, default| {
            let length = element.shown(LocalName::from(name)).and_then(Length::parse);
            let length = length.unwrap_or(Length::percent(default));
            match element.shown(LocalName::from("maskUnits")) {
                Some("userSpaceOnUse") => length.resolve(metrics.basis(along), metrics, &style),
                _ => length.fraction(metrics, &style),
            }
        };
        let (x, y) = (side("x", Along::X, -10.0), side("y", Along::Y, -10.0));
        let w = side("width", Along::X, 120.0);
        let h = side("height", Along::Y, 120.0);
        let region = Rect::new(x, y, x + w, y + h);
        let units = bounds.and_then(box_units);
        let region = match element.shown(LocalName::from("maskUnits")) {
            Some("userSpaceOnUse") => Some(region),
            _ => units.map(|units| units.transform_rect_bbox(region)),
        };
        let transform = match element.shown(LocalName::from("maskContentUnits")) {
            Some("objectBoundingBox") => units,
            _ => Some(Affine::IDENTITY),
        };
        let (Some(region), Some(transform)) = (region, transform) else {
            return Some(MaskSource::Nothing);
        };
        if !(w > 0.0 && h > 0.0) {
            return Some(MaskSource::Nothing);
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
            return Some(MaskSource::Nothing);
        };
        let (clips, masks) = self
            .following(Link::Resource, target, |this| {
                let clip = this.clip_of(&style, cx, bounds, &|| bounds);
                let on = MaskOn::Element(target, &|| bounds);
                let masks = this.masks_of(&style, cx, bounds, on);
                Some((clip.into_iter().collect(), masks))
            })
            .unwrap_or_default();
        Some(MaskSource::Element(Box::new(MaskContent {
            region,
            luminance,
            transform,
            items,
            clips,
            masks,
        })))
    }
}

/// What a mask is on
#[derive(Clone, Copy)]
pub(super) enum MaskOn<'a> {
    Box,
    /// an SVG element, and its stroke bounding box
    Element(NodeId, &'a dyn Fn() -> Option<Rect>),
}

/// The value for the layer `index`: the list over and over
fn cyclic<T>(list: &[T], index: usize) -> Option<&T> {
    list.get(index.checked_rem(list.len())?)
}

/// The picture in the `layer` of the mask of the SVG element `node`; none when it has no geometry to
/// place one by. Without a box of CSS, `content-box` and `padding-box` are the `fill-box` and
/// `border-box` is the `stroke-box` (CSS Masking 1)
fn picture_mask(
    node: NodeId,
    style: &Arc<ComputedStyle>,
    layer: usize,
    cx: &Cx<'_>,
    bounds: Option<Rect>,
    stroke_box: &dyn Fn() -> Option<Rect>,
) -> Option<PictureMask> {
    let (w, h) = cx.metrics.viewport;
    let rect = |of: CoordBox| match of {
        CoordBox::ContentBox | CoordBox::PaddingBox | CoordBox::FillBox => bounds,
        CoordBox::BorderBox | CoordBox::StrokeBox => stroke_box().or(bounds),
        CoordBox::ViewBox => Some(Rect::new(0.0, 0.0, w, h)),
    };
    let groups = &style.groups;
    // (from Chrome: css-masking-1 §4.6 has the stroke box)
    let origin = match *cyclic(&groups.mask_origin().0, layer)? {
        CoordBox::BorderBox => CoordBox::FillBox,
        origin => origin,
    };
    let clip = match *cyclic(&groups.mask_clip().0, layer)? {
        MaskClip::ContentBox => CoordBox::ContentBox,
        MaskClip::PaddingBox => CoordBox::PaddingBox,
        MaskClip::BorderBox => CoordBox::BorderBox,
        MaskClip::FillBox => CoordBox::FillBox,
        MaskClip::StrokeBox => CoordBox::StrokeBox,
        MaskClip::ViewBox => CoordBox::ViewBox,
        MaskClip::NoClip => {
            return Some(PictureMask {
                node,
                style: style.clone(),
                origin: rect(origin)?,
                clip: None,
            });
        }
    };
    Some(PictureMask {
        node,
        style: style.clone(),
        origin: rect(origin)?,
        clip: Some(rect(clip)?),
    })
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
