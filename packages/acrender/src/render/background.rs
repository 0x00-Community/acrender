use super::{ElementCx, to_image_quality, to_peniko_image};
use crate::color::Color;
use crate::gradient::{ends_between_pixels, repeated, to_peniko_gradient};
use crate::kurbo_css::CssBox;
use crate::values::{self, ComputedStyle};
use acde_scene::PaintScene;
use acdom::acss::values::background::{
    Attachment, BlendMode as BackgroundMode, Clip, ComputedPosition, ComputedSize, Repeat,
    RepeatKeyword, SizeLength, SizeOf, VisualBox,
};
use acdom::acss::values::calc::ComputedLp;
use acdom::acss::values::image::{ComputedImage, ImageOf};
use acdom::acss::values::mask::{CoordBox, MaskClip};
use acdom::node::{ImageData, ImageResourceData, RasterImageData};
use acdom::{BaseDocument, IntrinsicSizes};
use kurbo::{self, Affine, BezPath, Insets, Point, Rect, Shape, Size, Vec2};
use peniko::{self, Fill};
use std::ops::Range;

/// acrender: tiles that are painted one by one wherever they are
const MOST_TILES: u64 = 500;

/// acrender: the device px of a tile whose gradient is quickly made a picture of
const MOST_OF_A_SMALL_TILE: f64 = (1 << 16) as f64;

/// acrender: larger tiles that are filled one by one
const MOST_LARGE_TILES: u64 = 1 << 14;

/// A box from the CSS box model: the computed values of `background-clip` / `background-origin`
/// and `mask-clip` / `mask-origin` as the painter uses them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)] // The variants are named after the CSS keywords
pub(super) enum BoxModelBox {
    BorderBox,
    PaddingBox,
    ContentBox,
}

impl BoxModelBox {
    fn of(self, frame: &CssBox) -> Rect {
        match self {
            Self::BorderBox => frame.border_box,
            Self::PaddingBox => frame.padding_box,
            Self::ContentBox => frame.content_box,
        }
    }
}

impl From<VisualBox> for BoxModelBox {
    fn from(value: VisualBox) -> Self {
        match value {
            VisualBox::BorderBox => Self::BorderBox,
            VisualBox::PaddingBox => Self::PaddingBox,
            VisualBox::ContentBox => Self::ContentBox,
        }
    }
}

impl From<Clip> for BoxModelBox {
    fn from(value: Clip) -> Self {
        match value.visual {
            Some(visual) => visual.into(),
            // `text` and `border-area` are the border box too, with the layer masked
            // (`ElementCx::with_masked_clip`)
            None => Self::BorderBox,
        }
    }
}

/// `mask-origin` / `mask-clip`'s SVG boxes on a box with a CSS layout box (CSS Masking 1):
/// `fill-box` is the content box, `stroke-box` and `view-box` the border box
impl From<CoordBox> for BoxModelBox {
    fn from(value: CoordBox) -> Self {
        match value {
            CoordBox::ContentBox | CoordBox::FillBox => Self::ContentBox,
            CoordBox::PaddingBox => Self::PaddingBox,
            CoordBox::BorderBox | CoordBox::StrokeBox | CoordBox::ViewBox => Self::BorderBox,
        }
    }
}

/// As `CoordBox`; `no-clip` is the border box too, as the mask layer is clipped to it anyway
impl From<MaskClip> for BoxModelBox {
    fn from(value: MaskClip) -> Self {
        match value {
            MaskClip::ContentBox | MaskClip::FillBox => Self::ContentBox,
            MaskClip::PaddingBox => Self::PaddingBox,
            MaskClip::BorderBox | MaskClip::StrokeBox | MaskClip::ViewBox | MaskClip::NoClip => {
                Self::BorderBox
            }
        }
    }
}

/// The styles and image data for a single layer of a CSS image layer list
/// (`background-image` or `mask-image`), so that the layer painting code is shared.
pub(super) struct ImageLayerStyles<'a> {
    /// The box's style (lengths are zoomed with its effective zoom, logical positions resolved
    /// against its writing mode)
    pub style: &'a ComputedStyle,
    /// The computed value of the `background-image`/`mask-image` layer, of an `image-set()` the
    /// image for this screen
    pub image: &'a ComputedImage,
    /// acrender: how many px of it a CSS px has
    pub density: f64,
    /// The loaded image resource if `image` is a `url()` image
    pub image_data: &'a Option<ImageResourceData>,
    /// acrender: those of the images in `image` if it is a `cross-fade()`
    pub faded: &'a [Option<ImageResourceData>],
    pub position_x: &'a ComputedPosition,
    pub position_y: &'a ComputedPosition,
    pub repeat: Repeat,
    pub size: &'a ComputedSize,
    pub clip: BoxModelBox,
    pub origin: BoxModelBox,
    pub attachment: Attachment,
    /// acrender: the box that it is on when it goes with what is scrolled
    pub scrolled: Option<ScrolledBox>,
}

/// acrender: the box a background with `background-attachment: local` is on: all that a scroll container scrolls
/// over, where that is now, with the padding and the border of the container around it (device px)
#[derive(Clone, Copy)]
pub(super) struct ScrolledBox {
    border_box: Rect,
    padding_box: Rect,
    content_box: Rect,
}

impl ScrolledBox {
    fn of(self, css_box: BoxModelBox) -> Rect {
        match css_box {
            BoxModelBox::BorderBox => self.border_box,
            BoxModelBox::PaddingBox => self.padding_box,
            BoxModelBox::ContentBox => self.content_box,
        }
    }
}

/// acrender: the pictures in `image`, the layer `idx` of `images`, when it is a `cross-fade()`
fn faded<'a>(
    doc: &BaseDocument,
    image: &ComputedImage,
    (images, idx): (&[ComputedImage], usize),
    data: &'a [Option<ImageResourceData>],
) -> &'a [Option<ImageResourceData>] {
    match image {
        ImageOf::CrossFade(_) => data.get(doc.faded_slots(images, idx)).unwrap_or_default(),
        _ => &[],
    }
}

impl<'a> ImageLayerStyles<'a> {
    pub(super) fn from_background(
        style: &'a ComputedStyle,
        image_data: &'a [Option<ImageResourceData>],
        idx: usize,
        doc: &BaseDocument,
    ) -> Self {
        let g = &style.groups;
        let images = &g.background_image().0;
        let (image, density) = doc.used_image(&images[idx]);
        Self {
            style,
            image,
            density: density.into(),
            image_data: image_data.get(idx).unwrap_or(&None),
            faded: faded(doc, image, (images, idx), image_data),
            position_x: get_cyclic(&g.background_position_x().0, idx),
            position_y: get_cyclic(&g.background_position_y().0, idx),
            repeat: *get_cyclic(&g.background_repeat().0, idx),
            size: get_cyclic(&g.background_size().0, idx),
            clip: (*get_cyclic(&g.background_clip().0, idx)).into(),
            origin: (*get_cyclic(&g.background_origin().0, idx)).into(),
            attachment: *get_cyclic(&g.background_attachment().0, idx),
            scrolled: None,
        }
    }

    pub(super) fn from_mask(
        style: &'a ComputedStyle,
        image_data: &'a [Option<ImageResourceData>],
        idx: usize,
        doc: &BaseDocument,
    ) -> Self {
        let g = &style.groups;
        let images = &g.mask_image().0;
        let (image, density) = doc.used_image(&images[idx]);
        Self {
            style,
            image,
            density: density.into(),
            image_data: image_data.get(idx).unwrap_or(&None),
            faded: faded(doc, image, (images, idx), image_data),
            position_x: get_cyclic(&g._webkit_mask_position_x().0, idx),
            position_y: get_cyclic(&g._webkit_mask_position_y().0, idx),
            repeat: *get_cyclic(&g.mask_repeat().0, idx),
            size: get_cyclic(&g.mask_size().0, idx),
            clip: (*get_cyclic(&g.mask_clip().0, idx)).into(),
            origin: (*get_cyclic(&g.mask_origin().0, idx)).into(),
            // There is no `mask-attachment` property
            attachment: Attachment::Scroll,
            scrolled: None,
        }
    }
}

impl ElementCx<'_, '_> {
    pub(super) fn draw_background(&self, scene: &mut impl PaintScene) {
        // acrender: the images blend with those under them and the color, and with nothing behind
        // the box (Compositing 1 §4)
        let groups = &self.style.groups;
        let images = groups.background_image().0.iter();
        let modes = &groups.background_blend_mode().0;
        let blends = images.enumerate().any(|(idx, image)| {
            !matches!(image, ImageOf::None) && *get_cyclic(modes, idx) != BackgroundMode::Normal
        });
        if !blends {
            return self.draw_background_layers(scene);
        }
        let area = self.canvas.unwrap_or_else(|| self.bounds());
        let (rule, almost) = (Fill::NonZero, super::mask::ALMOST_OPAQUE);
        scene.push_layer(
            rule,
            peniko::Mix::Normal,
            almost,
            self.transform,
            &area,
            None,
            None,
        );
        self.draw_background_layers(scene);
        scene.pop_layer();
    }

    fn draw_background_layers<S: PaintScene>(&self, scene: &mut S) {
        let style = &*self.style;
        // (the pieces of inline elements have a text clip, and so has the first line of a block)
        let image_data = match &self.text_clip {
            Some(clip) if clip.node == clip.inline_root => &self.element.first_line_images,
            _ => &self.element.background_images,
        };
        let layer_count = style.groups.background_image().0.len();

        // The background color is clipped by the clip of the last layer in the list
        let clips = &style.groups.background_clip().0;
        let background_clip = self.cell_clip((*get_cyclic(clips, layer_count - 1)).into());

        // acrender: printing economically, a box with a background color or image prints a white
        // background instead (Blink's `ShouldForceWhiteBackgroundForPrintEconomy`)
        let mut color = values::color(style, style.groups.background_color());
        let economy = values::prints_economy(self.context.dom, style);
        if economy {
            let images = (0..layer_count).any(|idx| {
                !layer_paints_nothing(&ImageLayerStyles::from_background(
                    style,
                    image_data,
                    idx,
                    self.context.dom,
                ))
            });
            if color != Color::TRANSPARENT || images {
                color = Color::WHITE;
            }
        }

        // Draw background color (if any)
        // acrender: the clip path only when there is a color to fill
        if color != Color::TRANSPARENT {
            let attachments = &style.groups.background_attachment().0;
            let scrolled = self.scrolled_box(*get_cyclic(attachments, layer_count - 1));
            let paint = |scene: &mut S| {
                self.in_scrolled_box(scene, background_clip, scrolled, |scene, path| {
                    scene.fill(Fill::NonZero, self.transform, color, None, path);
                });
            };
            let clip = get_cyclic(clips, layer_count - 1);
            match self.has_masked_clip(clip) {
                true => self.with_masked_clip(scene, clip, paint),
                false => paint(scene),
            }
        }

        if economy {
            return;
        }

        let modes = &style.groups.background_blend_mode().0;
        for idx in (0..layer_count).rev() {
            let mut layer =
                ImageLayerStyles::from_background(style, image_data, idx, self.context.dom);
            if layer_paints_nothing(&layer) {
                continue;
            }
            layer.clip = self.cell_clip(layer.clip);
            layer.scrolled = self.scrolled_box(layer.attachment);
            let layer = layer;

            let transform = self.transform;
            let paint_in = |scene: &mut S, clip: &BezPath| {
                match *get_cyclic(modes, idx) {
                    BackgroundMode::Normal => {
                        crate::layers::push_layer(scene, clip, 1.0, transform, None, None);
                    }
                    mode => {
                        let (rule, blend) = (Fill::NonZero, acdom::blend::background_blend(mode));
                        scene.push_layer(rule, blend, 1.0, transform, clip, None, None);
                    }
                }
                self.draw_image_layer(scene, &layer);
                scene.pop_layer();
            };
            let paint = |scene: &mut S| {
                self.in_scrolled_box(scene, layer.clip, layer.scrolled, paint_in);
            };
            let clip = get_cyclic(clips, idx);
            match self.has_masked_clip(clip) {
                true => self.with_masked_clip(scene, clip, paint),
                false => paint(scene),
            }
        }
    }

    /// acrender: the box a background with this `background-attachment` is on when that goes with what this one
    /// scrolls over
    fn scrolled_box(&self, attachment: Attachment) -> Option<ScrolledBox> {
        let is_box = self.canvas.is_none() && self.text_clip.is_none() && self.strip.is_none();
        if attachment != Attachment::Local || !is_box || !self.node.is_scroll_container() {
            return None;
        }
        let frame = &self.frame;
        let (area, offset) = (self.node.scrolled_area(), self.node.scroll_offset());
        // (what overflows the padding box, on each side)
        let client = (self.node.client_width(), self.node.client_height());
        let over = Insets::new(
            -f64::from(area.left),
            -f64::from(area.top),
            f64::from(area.right - client.0),
            f64::from(area.bottom - client.1),
        );
        let scale = |over: f64| over.max(0.0) * self.scale;
        let over = Insets::new(
            scale(over.x0),
            scale(over.y0),
            scale(over.x1),
            scale(over.y1),
        );
        let by = Vec2::new(-offset.x * self.scale, -offset.y * self.scale);
        Some(ScrolledBox {
            border_box: frame.border_box + over + by,
            padding_box: frame.padding_box + over + by,
            content_box: frame.content_box + over + by,
        })
    }

    /// acrender: paints `paint` with what a background clipped to `clip` is painted in; one that is on `scrolled`
    /// shows in the padding box
    fn in_scrolled_box<S: PaintScene>(
        &self,
        scene: &mut S,
        clip: BoxModelBox,
        scrolled: Option<ScrolledBox>,
        paint: impl FnOnce(&mut S, &BezPath),
    ) {
        let Some(scrolled) = scrolled else {
            return paint(scene, &self.background_path(clip));
        };
        let shown = scrolled.of(clip).intersect(self.frame.padding_box);
        if shown == self.frame.padding_box {
            return paint(scene, &self.frame.padding_box_path());
        }
        if shown.is_zero_area() {
            return;
        }
        if !self.frame.has_border_radius() {
            return paint(scene, &shown.to_path(0.1));
        }
        let corners = self.frame.padding_box_path();
        crate::layers::push_layer(scene, &corners, 1.0, self.transform, None, None);
        paint(scene, &shown.to_path(0.1));
        scene.pop_layer();
    }

    /// acrender: `clip` for a background of this box, but the padding box for the border box of a
    /// cell with collapsed borders: its table paints the borders before the cells, so a cell's
    /// background over its halves of them would hide them (Chrome paints them over the cells)
    fn cell_clip(&self, clip: BoxModelBox) -> BoxModelBox {
        match clip {
            BoxModelBox::BorderBox if self.node.is_collapsed_table_cell() => {
                BoxModelBox::PaddingBox
            }
            clip => clip,
        }
    }

    /// acrender: whether a background layer with this `background-clip` is clipped to the text or to what the
    /// border covers (`text`, `border-area`). Not on the canvas background (the root's layers, propagated)
    fn has_masked_clip(&self, clip: &Clip) -> bool {
        (clip.text || clip.border_area) && self.canvas.is_none()
    }

    /// acrender: paints `paint` (background layers) masked as `clip` says: into an isolated layer (clipped to the
    /// border box) where a `DestIn` layer then draws what the background is clipped to (css-backgrounds-4): the
    /// lines of the border, whatever their colors (`border-area`), and the glyphs (`text`) of the text of the
    /// box and its in-flow descendants; for an inline element's piece of a line, of its runs there
    fn with_masked_clip<S: PaintScene>(
        &self,
        scene: &mut S,
        clip: &Clip,
        paint: impl FnOnce(&mut S),
    ) {
        use peniko::{BlendMode, Compose, Mix};
        let border_box = self.frame.border_box_path();
        scene.push_layer(
            Fill::NonZero,
            Mix::Normal,
            super::mask::ALMOST_OPAQUE,
            self.transform,
            &border_box,
            None,
            None,
        );
        paint(scene);
        scene.push_layer(
            Fill::NonZero,
            BlendMode::new(Mix::Normal, Compose::DestIn),
            1.0,
            self.transform,
            &border_box,
            None,
            None,
        );
        if clip.border_area {
            let g = &self.style.groups;
            let lines = [
                *g.border_top_style(),
                *g.border_right_style(),
                *g.border_bottom_style(),
                *g.border_left_style(),
            ];
            self.draw_sides(scene, lines.map(|line| (line, Color::BLACK)));
        }
        match self.text_clip.as_ref().filter(|_| clip.text) {
            Some(clip) => clip.draw(scene, self.context.dom, self.scale, &self.screen()),
            None if clip.text => self.draw_box_text_mask(scene, self.node, self.transform),
            None => {}
        }
        scene.pop_layer(); // DestIn layer
        scene.pop_layer(); // isolation layer
    }

    /// acrender: the glyphs of `node`'s text and its in-flow descendants' (not absolutely or
    /// fixed positioned, not display: none), `transform` placing `node`'s border box, as the
    /// painter places them (scroll offsets and transforms of the descendants included)
    fn draw_box_text_mask(
        &self,
        scene: &mut impl PaintScene,
        node: &acdom::Node,
        transform: Affine,
    ) {
        use acdom::acss::properties::keywords::Position;
        use acdom::acss::values::display::Display;
        let doc = self.context.dom;
        let scale = self.scale;
        // the mask paints these nodes' text: a cached fragment depends on them too
        if node.id != self.node.id {
            if let Some(builder) = self.context.recording.borrow_mut().last_mut() {
                builder.visit(doc, node, None);
            }
        }
        let scroll = node.scroll_offset();
        if let Some(text) = node
            .element_data()
            .and_then(|e| e.inline_layout_data.as_ref())
        {
            if node.flags.is_inline_root() {
                let origin = node.text_origin();
                let x = origin.x - scroll.x;
                let y = origin.y - scroll.y;
                let at = transform * Affine::translate((x * scale, y * scale));
                let at = at * text.line_space().transform(scale);
                crate::text::draw_text_mask(
                    scene,
                    text.layout.lines(),
                    doc,
                    at,
                    scale,
                    node.id,
                    &self.screen(),
                );
            }
        }
        let inner = transform.pre_translate(Vec2::new(-scroll.x * scale, -scroll.y * scale));
        let in_flow = |child: &acdom::Node| {
            child.style().is_some_and(|s| {
                !matches!(s.groups.display(), Display::None | Display::Contents)
                    && !matches!(s.position(), Position::Absolute | Position::Fixed)
            })
        };
        let place = |child: &acdom::Node, parent: Affine| {
            let location = child.final_layout().location;
            parent
                * Affine::translate((location.x as f64 * scale, location.y as f64 * scale))
                * child.transform().as_deref().copied().unwrap_or_default()
        };
        // acrender: the layout children, not the paint children: in-flow positioned descendants
        // paint as layers of their stacking context, wherever that is, but their text is still
        // part of this element's
        if let Some(children) = &*node.layout_children.borrow() {
            for child in children.iter().filter_map(|&id| doc.get_node(id)) {
                if in_flow(child) {
                    self.draw_box_text_mask(scene, child, place(child, inner));
                }
            }
        }
    }

    /// The path of the given CSS box model box for this element
    pub(super) fn box_path(&self, css_box: BoxModelBox) -> BezPath {
        // acrender: the canvas background is clipped to the whole canvas
        if let Some(canvas) = self.canvas {
            return canvas.to_path(0.1);
        }
        match css_box {
            BoxModelBox::BorderBox => self.frame.border_box_path(),
            BoxModelBox::PaddingBox => self.frame.padding_box_path(),
            BoxModelBox::ContentBox => self.frame.content_box_path(),
        }
    }

    /// acrender: what a background clipped to `css_box` is painted in: that box, but the middle of
    /// the border when there are rounded corners under an opaque one, along whose antialiased
    /// edge the background would show, as in Blink
    fn background_path(&self, css_box: BoxModelBox) -> BezPath {
        let under_border = matches!(css_box, BoxModelBox::BorderBox)
            && self.canvas.is_none()
            && self.frame.has_border_radius()
            && self.frame.has_round_corners()
            && matches!(self.style.groups.border_image_source(), ImageOf::None);
        let covered = under_border.then(|| self.box_border().covered()).flatten();
        match covered {
            Some(covered) => self.frame.grown_path(Insets::ZERO - covered),
            None => self.box_path(css_box),
        }
    }

    /// The rect of the given CSS box model box for this element
    fn box_rect(&self, css_box: BoxModelBox) -> Rect {
        css_box.of(&self.frame)
    }

    /// acrender: the area a layer is placed in: the box `origin`, or for a row or column of a table,
    /// which paints on its cells, its own
    fn origin_rect(&self, layer: &ImageLayerStyles) -> Rect {
        let origin = layer.origin;
        if let Some(scrolled) = layer.scrolled {
            return scrolled.of(origin);
        }
        self.positioning_area
            .unwrap_or_else(|| origin.of(self.strip.as_ref().unwrap_or(&self.frame)))
    }

    /// acrender: the area a layer paints (its clip box); the whole canvas for the canvas background
    fn clip_rect(&self, layer: &ImageLayerStyles) -> Rect {
        if layer.scrolled.is_some() {
            return self.frame.padding_box;
        }
        self.canvas.unwrap_or_else(|| self.box_rect(layer.clip))
    }

    /// Draw a single layer of a CSS image layer list (`background-image` or `mask-image`)
    /// acrender: the gradient or the colour that `content` or `list-style-image` puts in the box, all over its
    /// content box
    pub(in crate::render) fn draw_drawn_image(&self, scene: &mut impl PaintScene) {
        let Some(image) = self.element.drawn_image() else {
            return;
        };
        if self.frame.content_box.is_zero_area() {
            return;
        }
        let whole = SizeOf::Explicit(SizeLength::Auto, SizeLength::Auto);
        let start = ComputedPosition::Lp(ComputedLp::Percent(0.0));
        let layer = ImageLayerStyles {
            style: &self.style,
            image,
            density: 1.0,
            image_data: &None,
            faded: &[],
            position_x: &start,
            position_y: &start,
            repeat: Repeat {
                x: RepeatKeyword::NoRepeat,
                y: RepeatKeyword::NoRepeat,
            },
            size: &whole,
            clip: BoxModelBox::ContentBox,
            origin: BoxModelBox::ContentBox,
            attachment: Attachment::Scroll,
            scrolled: None,
        };
        self.draw_image_layer(scene, &layer);
    }

    pub(super) fn draw_image_layer(&self, scene: &mut impl PaintScene, layer: &ImageLayerStyles) {
        match layer.image {
            ImageOf::None => {
                // Do nothing
            }
            ImageOf::Gradient(gradient) => self.draw_gradient_layer(scene, layer, |rect| {
                to_peniko_gradient(&self.style, gradient, rect, self.scale)
            }),
            ImageOf::Solid(color) => {
                let color = values::color(&self.style, color);
                self.draw_gradient_layer(scene, layer, |_| (crate::gradient::uniform(color), None));
            }
            ImageOf::Url(_) | ImageOf::Src(_) => match layer.image_data {
                Some(ImageResourceData {
                    image: ImageData::Raster(raster),
                    ..
                }) => self.draw_raster_image_layer(scene, layer, raster),
                _ => self.draw_picture_layer(scene, layer),
            },
            ImageOf::CrossFade(_) => self.draw_picture_layer(scene, layer),
            // (`BaseDocument::used_image` gives what is in an `image-set()`, and the computed value
            // what is in a `light-dark()`)
            ImageOf::Set(_) | ImageOf::LightDark(..) => {}
        }
    }

    /// Whether the layer is positioned against the viewport
    /// (`background-attachment: fixed`) rather than the element's origin box.
    /// `fixed` behaves as `scroll` on elements affected by a CSS transform
    /// (the transformed element acts as the layer's containing block).
    fn layer_is_fixed(&self, layer: &ImageLayerStyles) -> bool {
        layer.attachment == Attachment::Fixed && !self.is_transformed()
    }

    /// The background positioning area and the transform from its coordinate
    /// space to the scene for a fixed layer: the viewport, unaffected by any
    /// scrolling.
    ///
    /// acrender: while recording a cached fragment the commands are in the fragment's local
    /// space, which its placement maps to the scene: the layer's transform goes through the
    /// inverse of that placement, and the fragment is marked as only right where it is placed now
    fn fixed_positioning_area(&self) -> (Rect, Affine) {
        let viewport_rect = Rect::new(
            0.0,
            0.0,
            self.context.width as f64,
            self.context.height as f64,
        );
        let to_scene = Affine::translate((self.context.initial_x, self.context.initial_y));
        let placement = self.context.recording.borrow_mut().last_mut().map(|b| {
            b.fixed = true;
            b.placement
        });
        let transform = match placement {
            Some(placement) => placement.inverse() * to_scene,
            None => to_scene,
        };
        (viewport_rect, transform)
    }

    /// Whether this element or any of its ancestors has a CSS transform (acrender: one that leaves
    /// it where it is and `will-change: transform` count)
    fn is_transformed(&self) -> bool {
        let mut current = Some(self.node.id);
        while let Some(node) = current.and_then(|id| self.context.dom.get_node(id)) {
            if node.has_transform() {
                return true;
            }
            current = node.parent;
        }
        false
    }

    /// acrender: an image drawn from others (an SVG one, a `cross-fade()`) is tiled like a gradient
    /// (explicit tiles over the clip box, see `gradient_axis_tiling`): it has no raster to repeat
    /// with the image brush. The picture is recorded once, each tile clipped to its own rectangle
    /// (an image paints nothing outside its concrete object size), and replayed per tile, within
    /// the work bound of `crate::tiles`.
    fn draw_picture_layer(&self, scene: &mut impl PaintScene, layer: &ImageLayerStyles) {
        let mut parts = match layer.image {
            ImageOf::CrossFade(_) => layer.faded.iter(),
            _ => std::slice::from_ref(layer.image_data).iter(),
        };
        let image = (layer.image, layer.density as f32);
        let Some(picture) = self.picture(image, &mut parts) else {
            return;
        };

        let (origin_rect, base_transform, clip_rect) = if self.layer_is_fixed(layer) {
            let (viewport_rect, transform) = self.fixed_positioning_area();
            (viewport_rect, transform, viewport_rect)
        } else {
            (
                self.origin_rect(layer),
                self.transform,
                self.clip_rect(layer),
            )
        };

        // Size the picture per the CSS default sizing algorithm
        // (https://drafts.csswg.org/css-images/#default-sizing). It may lack an
        // intrinsic width, height, and/or aspect ratio, so each is passed separately.
        let natural = picture.natural().zoomed(self.style.effective_zoom());

        let (bg_pos, bg_size) = compute_layer_position_and_size(
            layer,
            origin_rect.width() / self.scale,
            origin_rect.height() / self.scale,
            BackgroundSizeComputeMode::Intrinsic {
                width: natural.width,
                height: natural.height,
                ratio: natural.ratio,
            },
        );
        if !(bg_size.width > 0.0 && bg_size.height > 0.0) {
            return;
        }
        let bg_pos = (bg_pos.to_vec2() * self.scale).to_point();
        let bg_size = bg_size * self.scale;

        let Repeat {
            x: repeat_x,
            y: repeat_y,
        } = layer.repeat;
        let x = gradient_axis_tiling(
            repeat_x,
            origin_rect.x0,
            origin_rect.width(),
            clip_rect.x0,
            clip_rect.width(),
            bg_pos.x,
            bg_size.width,
        );
        let y = gradient_axis_tiling(
            repeat_y,
            origin_rect.y0,
            origin_rect.height(),
            clip_rect.y0,
            clip_rect.height(),
            bg_pos.y,
            bg_size.height,
        );
        let mut tile = acde_scene::Scene::new();
        self.draw_picture(&mut tile, &picture, bg_size);
        if tile.commands.is_empty() {
            return;
        }
        let transform = base_transform.pre_translate(Vec2 {
            x: x.translate,
            y: y.translate,
        });
        let (columns, rows) = self.showing(&x, &y, transform);
        let tiles = columns.len() as u64 * rows.len() as u64;
        if !crate::tiles::Budget::new(self.context.again.clone()).spend("image layer", tiles, &tile)
        {
            return;
        }

        for hc in rows {
            for wc in columns.clone() {
                let at = transform.pre_translate(Vec2 {
                    x: wc as f64 * x.stride,
                    y: hc as f64 * y.stride,
                });
                scene.append_scene(tile.clone(), at);
            }
        }
    }

    fn draw_raster_image_layer(
        &self,
        scene: &mut impl PaintScene,
        layer: &ImageLayerStyles,
        image_data: &RasterImageData,
    ) {
        let image_data = image_data.oriented(&self.style);

        let quality = to_image_quality(*self.style.groups.image_rendering());

        let (origin_rect, base_transform) = if self.layer_is_fixed(layer) {
            self.fixed_positioning_area()
        } else {
            (self.origin_rect(layer), self.transform)
        };

        let density = layer.density / f64::from(self.style.effective_zoom());
        let image_width = image_data.width as f64;
        let image_height = image_data.height as f64;

        let (bg_pos, bg_size) = compute_layer_position_and_size(
            layer,
            origin_rect.width() / self.scale,
            origin_rect.height() / self.scale,
            BackgroundSizeComputeMode::Size(
                (image_width / density) as f32,
                (image_height / density) as f32,
            ),
        );

        let bg_pos = (bg_pos.to_vec2() * self.scale).to_point();
        let bg_size = bg_size * self.scale;

        let x_ratio = bg_size.width / image_width;
        let y_ratio = bg_size.height / image_height;

        let Repeat {
            x: repeat_x,
            y: repeat_y,
        } = layer.repeat;

        let clip_rect = self.clip_rect(layer);
        let x = raster_axis_tiling(
            repeat_x,
            origin_rect.x0,
            origin_rect.width(),
            (clip_rect.x0, clip_rect.width()),
            bg_pos.x,
            bg_size.width,
            image_width,
            x_ratio,
        );
        let y = raster_axis_tiling(
            repeat_y,
            origin_rect.y0,
            origin_rect.height(),
            (clip_rect.y0, clip_rect.height()),
            bg_pos.y,
            bg_size.height,
            image_height,
            y_ratio,
        );

        // acrender: tile offsets in the element's space (upstream added them in screen space, so an
        // ancestor's scale / rotation didn't apply to them)
        let transform = base_transform.pre_translate(Vec2 {
            x: x.translate,
            y: y.translate,
        });
        let tile_rect = Rect::new(0.0, 0.0, x.rect_len, y.rect_len);
        // acrender: an axis that shows no more than one image is drawn as one, its edges not mixed
        // with those across (as in Chrome)
        let extend = |filled: f64, image: f64| match filled > image + 1e-6 {
            true => peniko::Extend::Repeat,
            false => peniko::Extend::Pad,
        };
        let mut brush = to_peniko_image(image_data, quality);
        brush.sampler.x_extend = extend(x.rect_len, image_width);
        brush.sampler.y_extend = extend(y.rect_len, image_height);

        let (columns, rows) = self.showing(&x, &y, transform);
        for hc in rows {
            for wc in columns.clone() {
                let transform = transform
                    .pre_translate(Vec2 {
                        x: wc as f64 * x.stride,
                        y: hc as f64 * y.stride,
                    })
                    .pre_scale_non_uniform(x_ratio, y_ratio);

                scene.fill(
                    peniko::Fill::NonZero,
                    transform,
                    brush.as_ref(),
                    None,
                    &tile_rect,
                );
            }
        }
    }

    /// acrender: the columns and rows of tiles to paint one by one, from `transform`: all of them, or the ones that
    /// show when they are many
    fn showing(
        &self,
        x: &AxisTiling,
        y: &AxisTiling,
        transform: Affine,
    ) -> (Range<u32>, Range<u32>) {
        if u64::from(x.count) * u64::from(y.count) <= MOST_TILES {
            return (0..x.count, 0..y.count);
        }
        let length = |axis: &AxisTiling| f64::from(axis.count) * axis.stride_or_len();
        let all = Rect::new(0.0, 0.0, length(x), length(y));
        let part = self.screen().part(transform, all, 0.0);
        (x.within(part.x0, part.x1), y.within(part.y0, part.y1))
    }

    fn draw_gradient_layer(
        &self,
        scene: &mut impl PaintScene,
        layer: &ImageLayerStyles,
        gradient: impl FnOnce(Rect) -> (peniko::Gradient, Option<Affine>),
    ) {
        // For a fixed layer the positioning area (the viewport) already covers
        // everything visible, so it also serves as the clip rect (no extension
        // towards the clip box is needed).
        let (origin_rect, base_transform, clip_rect) = if self.layer_is_fixed(layer) {
            let (viewport_rect, transform) = self.fixed_positioning_area();
            (viewport_rect, transform, viewport_rect)
        } else {
            (
                self.origin_rect(layer),
                self.transform,
                self.clip_rect(layer),
            )
        };

        let (bg_pos, bg_size) = compute_layer_position_and_size(
            layer,
            origin_rect.width() / self.scale,
            origin_rect.height() / self.scale,
            BackgroundSizeComputeMode::Auto,
        );

        let bg_pos = (bg_pos.to_vec2() * self.scale).to_point();
        let bg_size = bg_size * self.scale;

        let Repeat {
            x: repeat_x,
            y: repeat_y,
        } = layer.repeat;

        let x = gradient_axis_tiling(
            repeat_x,
            origin_rect.x0,
            origin_rect.width(),
            clip_rect.x0,
            clip_rect.width(),
            bg_pos.x,
            bg_size.width,
        );
        let y = gradient_axis_tiling(
            repeat_y,
            origin_rect.y0,
            origin_rect.height(),
            clip_rect.y0,
            clip_rect.height(),
            bg_pos.y,
            bg_size.height,
        );

        let tile_rect = Rect::new(0.0, 0.0, x.rect_len, y.rect_len);

        let (gradient, gradient_transform) = gradient(tile_rect);
        let brush = acde_scene::Paint::Gradient(&gradient);

        // acrender: tile offsets in the element's space, as for raster layers
        let transform = base_transform.pre_translate(Vec2 {
            x: x.translate,
            y: y.translate,
        });

        let stride = Vec2::new(x.stride_or_len(), y.stride_or_len());
        let tiles = u64::from(x.count) * u64::from(y.count);
        let small = stride.x * stride.y * transform.determinant().abs() <= MOST_OF_A_SMALL_TILE;
        let as_picture = match small {
            true => tiles > MOST_TILES || !ends_between_pixels(stride, transform),
            false => tiles > MOST_LARGE_TILES,
        };
        let own = gradient_transform.unwrap_or_default();
        if tiles > 1
            && as_picture
            && let Some((picture, place)) =
                repeated(&gradient, own, tile_rect.size(), stride, transform)
        {
            let all = Rect::new(0.0, 0.0, x.all(), y.all());
            scene.fill(
                Fill::NonZero,
                transform,
                picture.as_ref(),
                Some(place),
                &all,
            );
            return;
        }

        let (columns, rows) = self.showing(&x, &y, transform);
        for hc in rows {
            for wc in columns.clone() {
                let transform = transform.pre_translate(Vec2 {
                    x: wc as f64 * x.stride,
                    y: hc as f64 * y.stride,
                });

                scene.fill(
                    peniko::Fill::NonZero,
                    transform,
                    brush.clone(),
                    gradient_transform,
                    &tile_rect,
                );
            }
        }
    }
}

fn compute_layer_position_and_size(
    layer: &ImageLayerStyles,
    container_w: f64,
    container_h: f64,
    size_mode: BackgroundSizeComputeMode,
) -> (Point, Size) {
    use RepeatKeyword::*;

    let bg_size = compute_layer_size(layer, container_w as f32, container_h as f32, size_mode);

    let bg_pos = compute_layer_position(
        layer,
        (container_w - bg_size.width) as f32,
        (container_h - bg_size.height) as f32,
    );

    let (repeat_x, repeat_y) = (layer.repeat.x, layer.repeat.y);

    // acrender: the other dimension keeps the ratio of the image when it is `auto`, and there is always one
    let rounded = |container: f64, tile: f64| container / (container / tile).round().max(1.0);
    let (auto_w, auto_h) = match layer.size {
        SizeOf::Explicit(width, height) => (
            matches!(width, SizeLength::Auto),
            matches!(height, SizeLength::Auto),
        ),
        SizeOf::Cover | SizeOf::Contain => (false, false),
    };
    let Size { width, height } = bg_size;
    let bg_size = match (matches!(repeat_x, Round), matches!(repeat_y, Round)) {
        (true, true) => Size::new(rounded(container_w, width), rounded(container_h, height)),
        (true, false) => {
            let round = rounded(container_w, width);
            let along = if auto_h { round / width } else { 1.0 };
            Size::new(round, height * along)
        }
        (false, true) => {
            let round = rounded(container_h, height);
            let along = if auto_w { round / height } else { 1.0 };
            Size::new(width * along, round)
        }
        (false, false) => bg_size,
    };

    (bg_pos, bg_size)
}

#[inline]
fn compute_layer_position(layer: &ImageLayerStyles, width: f32, height: f32) -> Point {
    let bg_pos_x = values::resolve_position(layer.style, layer.position_x, width) as f64;
    let bg_pos_y = values::resolve_position(layer.style, layer.position_y, height) as f64;

    Point::new(bg_pos_x, bg_pos_y)
}

fn compute_layer_size(
    layer: &ImageLayerStyles,
    container_w: f32,
    container_h: f32,
    mode: BackgroundSizeComputeMode,
) -> kurbo::Size {
    let zoom = layer.style.effective_zoom();
    let (width, height): (f32, f32) = match layer.size {
        SizeOf::Explicit(width, height) => {
            let used = |size: &SizeLength<_>, basis: f32| match size {
                SizeLength::Auto => None,
                SizeLength::Lp(lp) => Some(values::resolve(lp, basis, zoom)),
            };
            match (used(width, container_w), used(height, container_h)) {
                (Some(width), Some(height)) => match mode {
                    BackgroundSizeComputeMode::Auto => (width, height),
                    BackgroundSizeComputeMode::Size(_, _) => (width, height),
                    BackgroundSizeComputeMode::Intrinsic { .. } => (width, height),
                },
                (Some(width), None) => {
                    let height = match mode {
                        BackgroundSizeComputeMode::Auto => container_h,
                        BackgroundSizeComputeMode::Size(bg_w, bg_h) => bg_h / bg_w * width,
                        BackgroundSizeComputeMode::Intrinsic { height, ratio, .. } => ratio
                            .map(|ratio| width / ratio)
                            .or(height)
                            .unwrap_or(container_h),
                    };
                    (width, height)
                }
                (None, Some(height)) => {
                    let width = match mode {
                        BackgroundSizeComputeMode::Auto => container_w,
                        BackgroundSizeComputeMode::Size(bg_w, bg_h) => bg_w / bg_h * height,
                        BackgroundSizeComputeMode::Intrinsic { width, ratio, .. } => ratio
                            .map(|ratio| height * ratio)
                            .or(width)
                            .unwrap_or(container_w),
                    };
                    (width, height)
                }
                (None, None) => match mode {
                    BackgroundSizeComputeMode::Auto => (container_w, container_h),
                    BackgroundSizeComputeMode::Size(bg_w, bg_h) => (bg_w, bg_h),
                    BackgroundSizeComputeMode::Intrinsic {
                        width,
                        height,
                        ratio,
                    } => {
                        let natural = IntrinsicSizes {
                            width,
                            height,
                            ratio,
                        };
                        let size = natural.default_size(taffy::Size {
                            width: container_w,
                            height: container_h,
                        });
                        (size.width, size.height)
                    }
                },
            }
        }
        SizeOf::Cover => match mode {
            BackgroundSizeComputeMode::Auto => (container_w, container_h),
            BackgroundSizeComputeMode::Size(bg_w, bg_h) => {
                // Scale to the smallest size that covers both axes
                let ratio = (container_w / bg_w).max(container_h / bg_h);
                (bg_w * ratio, bg_h * ratio)
            }
            BackgroundSizeComputeMode::Intrinsic { ratio, .. } => match ratio {
                // Scale the aspect ratio to the smallest size that covers both axes
                Some(ratio) => {
                    let scale = (container_w / ratio).max(container_h);
                    (scale * ratio, scale)
                }
                // No intrinsic aspect ratio: fill the positioning area
                None => (container_w, container_h),
            },
        },
        SizeOf::Contain => match mode {
            BackgroundSizeComputeMode::Auto => (container_w, container_h),
            BackgroundSizeComputeMode::Size(bg_w, bg_h) => {
                // Scale to the largest size contained by both axes
                let ratio = (container_w / bg_w).min(container_h / bg_h);
                (bg_w * ratio, bg_h * ratio)
            }
            BackgroundSizeComputeMode::Intrinsic { ratio, .. } => match ratio {
                // Scale the aspect ratio to the largest size contained by both axes
                Some(ratio) => {
                    let scale = (container_w / ratio).min(container_h);
                    (scale * ratio, scale)
                }
                // No intrinsic aspect ratio: fill the positioning area
                None => (container_w, container_h),
            },
        },
    };

    kurbo::Size {
        width: width as f64,
        height: height as f64,
    }
}

enum BackgroundSizeComputeMode {
    Auto,
    Size(f32, f32),
    /// Intrinsic dimensions of an image which may lack an intrinsic width,
    /// height, and/or aspect ratio (e.g. SVG), sized per the CSS default
    /// sizing algorithm (https://drafts.csswg.org/css-images/#default-sizing)
    Intrinsic {
        width: Option<f32>,
        height: Option<f32>,
        ratio: Option<f32>,
    },
}

/// The placement and tiling of a background layer along one axis: a
/// translation applied to the layer as a whole, the length of each filled
/// rect, and the number of explicit tiles with the stride between them.
struct AxisTiling {
    /// Translation (in device pixels) positioning the first tile
    translate: f64,
    /// Length of each filled rect, in the coordinate space of the fill's transform
    rect_len: f64,
    /// Number of explicitly drawn tiles
    count: u32,
    /// Stride (in device pixels) between the starts of consecutive tiles
    stride: f64,
}

impl AxisTiling {
    /// acrender: from the start of a tile to that of the next, also when there is none
    fn stride_or_len(&self) -> f64 {
        if self.count > 1 {
            self.stride
        } else {
            self.rect_len
        }
    }

    /// acrender: the length of all tiles (`rect_len` in device pixels)
    fn all(&self) -> f64 {
        f64::from(self.count.saturating_sub(1)) * self.stride + self.rect_len
    }

    /// acrender: the tiles that reach into `from..to`, counted from the first one's start
    fn within(&self, from: f64, to: f64) -> Range<u32> {
        if self.count <= 1 {
            return 0..self.count;
        }
        let first = (from / self.stride)
            .floor()
            .clamp(0.0, f64::from(self.count)) as u32;
        let end = (to / self.stride).ceil().clamp(0.0, f64::from(self.count)) as u32;
        first..end.max(first)
    }
}

/// Per-axis placement and tiling for a raster image layer. `Repeat`/`Round`
/// produce a single fill covering the whole positioning area (relying on the
/// image brush repeating), while `Space` produces `count` explicit tiles
/// spaced `stride` apart.
///
/// The fill rect is in image pixel coordinates (the drawing transform is
/// pre-scaled by `ratio`), while translations are in device pixels.
#[allow(clippy::too_many_arguments)]
fn raster_axis_tiling(
    repeat: RepeatKeyword,
    origin_start: f64,
    origin_len: f64,
    (clip_start, clip_len): (f64, f64),
    bg_pos: f64,
    tile_len: f64,
    image_len: f64,
    ratio: f64,
) -> AxisTiling {
    use RepeatKeyword::*;

    match repeat {
        Repeat | Round => {
            // acrender: like gradients, cover the clip box when it extends beyond the origin box
            // (the canvas background is positioned against the root box but paints the canvas)
            let clip_is_outer =
                clip_start < origin_start || clip_start + clip_len > origin_start + origin_len;
            let (area_start, area_len) = if clip_is_outer {
                (clip_start, clip_len)
            } else {
                (origin_start, origin_len)
            };
            let extend_len = extend((origin_start - area_start) + bg_pos, tile_len);
            AxisTiling {
                translate: area_start - extend_len,
                rect_len: (area_len + extend_len) / ratio,
                count: 1,
                stride: 0.0,
            }
        }
        Space => {
            let (count, stride) = compute_space_count_and_stride(origin_len, tile_len);
            // acrender: no space is left between them
            if count > 1 && stride == tile_len {
                let (from, count) =
                    spaced_tiles((origin_start, stride), count, (clip_start, clip_len));
                return AxisTiling {
                    translate: from,
                    rect_len: f64::from(count) * image_len,
                    count: 1,
                    stride: 0.0,
                };
            }
            let (from, count) = match count {
                1 => (origin_start + bg_pos, 1),
                _ => spaced_tiles((origin_start, stride), count, (clip_start, clip_len)),
            };
            AxisTiling {
                translate: from,
                rect_len: image_len,
                count,
                stride,
            }
        }
        NoRepeat => AxisTiling {
            translate: origin_start + bg_pos,
            rect_len: image_len,
            count: 1,
            stride: 0.0,
        },
    }
}

/// Per-axis placement and tiling for a gradient layer. Unlike raster images,
/// gradients cannot rely on brush repetition, so `Repeat`/`Round` also produce
/// explicit tiles. When the clip box extends beyond the origin box, tiling
/// starts from the clip box edge so the pattern covers the whole clipped area.
fn gradient_axis_tiling(
    repeat: RepeatKeyword,
    origin_start: f64,
    origin_len: f64,
    clip_start: f64,
    clip_len: f64,
    bg_pos: f64,
    tile_len: f64,
) -> AxisTiling {
    use RepeatKeyword::*;

    match repeat {
        Repeat | Round => {
            // The clip and origin boxes are nested, so the clip box extends
            // beyond the origin box iff it does so at either end
            let clip_is_outer =
                clip_start < origin_start || clip_start + clip_len > origin_start + origin_len;
            let (area_start, area_len) = if clip_is_outer {
                (clip_start, clip_len)
            } else {
                (origin_start, origin_len)
            };
            let extend_len = extend((origin_start - area_start) + bg_pos, tile_len);
            let count = ((area_len + extend_len) / tile_len).ceil() as u32;
            AxisTiling {
                translate: area_start - extend_len,
                rect_len: tile_len,
                count,
                stride: tile_len,
            }
        }
        Space => {
            let (count, stride) = compute_space_count_and_stride(origin_len, tile_len);
            let (from, count) = match count {
                1 => (origin_start + bg_pos, 1),
                _ => spaced_tiles((origin_start, stride), count, (clip_start, clip_len)),
            };
            AxisTiling {
                translate: from,
                rect_len: tile_len,
                count,
                stride,
            }
        }
        NoRepeat => AxisTiling {
            translate: origin_start + bg_pos,
            rect_len: tile_len,
            count: 1,
            stride: 0.0,
        },
    }
}

/// acrender: where the first of the `count` tiles starts that are spaced along the positioning area from `start`,
/// each `stride` after the one before, and how many there are, with those that show around it
fn spaced_tiles(
    (start, stride): (f64, f64),
    count: u32,
    (clip_start, clip_len): (f64, f64),
) -> (f64, u32) {
    let before = ((start - clip_start) / stride).ceil().max(0.0);
    let end = start + f64::from(count) * stride;
    let after = ((clip_start + clip_len - end) / stride).ceil().max(0.0);
    (
        start - before * stride,
        count + before as u32 + after as u32,
    )
}

fn compute_space_count_and_stride(bg_size: f64, size: f64) -> (u32, f64) {
    let modulo = bg_size % size;
    let count = (((bg_size - modulo) / size) as u32).max(1);
    let stride = if count > 1 {
        modulo / (count - 1) as f64
    } else {
        0.0
    } + size;

    (count, stride)
}

/// Whether drawing the layer is guaranteed to paint nothing, making its clip
/// layer unnecessary
fn layer_paints_nothing(layer: &ImageLayerStyles) -> bool {
    match layer.image {
        ImageOf::None => true,
        ImageOf::Url(_) | ImageOf::Src(_) => layer.image_data.is_none(),
        _ => false,
    }
}

#[inline]
pub(super) fn get_cyclic<T>(values: &[T], layer_index: usize) -> &T {
    &values[layer_index % values.len()]
}

fn extend(offset: f64, length: f64) -> f64 {
    let extend_length = offset % length;
    if extend_length > 0.0 {
        length - extend_length
    } else {
        -extend_length
    }
}
