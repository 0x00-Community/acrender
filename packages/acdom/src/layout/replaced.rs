use markup5ever::{LocalName, local_name};

use super::LayoutPassState;
use super::ratio::Ratio;
use super::select::parse_non_negative_integer;
use crate::BaseDocument;
use crate::node::{ElementData, ImageData, Marker, MissingImage, Node, SpecialElementData};
use acss::values::length::{ComputedSize, SizeOf};
use std::sync::PoisonError;
use taffy::{
    AvailableSpace, BoxSizing, CoreStyle, LayoutInput, LayoutOutput, MaybeMath, MaybeResolve,
    RequestedAxis, ResolveOrZero as _, RunMode, Size, SizingMode,
};

/// Whether an element is a replaced element laid out as a leaf box with an
/// intrinsic size. acrender: an `<object>` is one only while it shows a document
/// ([`ElementData::shows_document`]); otherwise its fallback children render, and an `<img>` that
/// cannot show its picture is a box with its text ([`ElementData::missing_image`]).
pub(crate) fn is_replaced_element(element: &ElementData) -> bool {
    let tag_name = &element.name.local;
    element.content_image().is_some()
        || (*tag_name == local_name!("object") && (element.shows_document || element.shows_image))
        || (element.is_picture() && !element.is_image_as_box())
        || *tag_name == local_name!("svg")
        || *tag_name == local_name!("canvas")
        || *tag_name == local_name!("video")
        || *tag_name == local_name!("audio") // acrender: the bar of its controls
        || *tag_name == local_name!("embed")
        || *tag_name == local_name!("iframe")
}

/// The intrinsic dimensions of a replaced element per CSS Images 3
/// (https://drafts.csswg.org/css-images/#intrinsic-dimensions): an intrinsic
/// width, an intrinsic height, and an intrinsic aspect ratio, each of which
/// may independently be absent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IntrinsicSizes {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ratio: Option<f32>,
}

impl IntrinsicSizes {
    /// acrender: `side` wide and high, and without a ratio
    fn square(side: f32) -> Self {
        IntrinsicSizes {
            width: Some(side),
            height: Some(side),
            ratio: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ReplacedContext {
    /// The element's intrinsic dimensions, each possibly absent.
    pub intrinsic_sizes: IntrinsicSizes,
    /// The default object size (https://drafts.csswg.org/css-images/#default-object-size)
    /// used to fill in dimensions the intrinsic sizes leave unresolved. 300x150
    /// for most replaced elements; zero for an image with no loaded resource.
    pub default_object_size: Size<f32>,
    /// acrender: whether the element is an image without a picture, whose sizes are those of what is there
    /// instead: a ratio finds none of them for the other
    pub is_without_picture: bool,
    /// acrender: the ratio of `aspect-ratio`, and that of the content where the property leaves it
    /// to that (css-sizing-4 §5.1)
    pub ratio: Option<Ratio>,
    /// acrender: whether the least width of the box around the element is being found, in which
    /// a percentage of that width is zero (https://drafts.csswg.org/css-sizing-3/#min-content-zero)
    pub in_least_width: bool,
    /// acrender: the width of the flex container around the element, which Taffy does not give while it finds
    /// the main size of an item
    pub flex_room: Option<f32>,
    /// acrender: whether the element is measured for the content size that a limit on that side is of,
    /// which the style's sizes of the side have no say in (`layout::limits`)
    pub for_limit: bool,
}

/// acrender: what the style of a replaced element says of its border box
struct Styled {
    ratio: Option<Ratio>,
    around: Size<f32>,
    size: Size<Option<f32>>,
    min: Size<Option<f32>>,
    max: Size<Option<f32>>,
}

impl Styled {
    fn clamp(&self, size: Size<f32>) -> Size<f32> {
        size.maybe_clamp(self.min, self.max)
            .maybe_max(self.around.map(Some))
    }

    /// The sides that `given` lacks: those the ratio makes of the given one, or else the
    /// `natural` ones
    fn complete(&self, given: Size<Option<f32>>, natural: Size<f32>) -> Size<f32> {
        let clamped = self.clamp(given.unwrap_or(natural));
        let of_ratio = match (self.ratio, given.width, given.height) {
            (Some(ratio), Some(_), None) => Size {
                width: clamped.width,
                height: ratio.height_of(clamped.width, self.around),
            },
            (Some(ratio), None, Some(_)) => Size {
                width: ratio.width_of(clamped.height, self.around),
                height: clamped.height,
            },
            _ => return clamped,
        };
        self.clamp(of_ratio)
    }

    /// `size`, which is as the ratio says, within the limits: the table of
    /// https://www.w3.org/TR/CSS22/visudet.html#min-max-widths
    fn limit(&self, size: Size<f32>) -> Size<f32> {
        let clamped = self.clamp(size);
        let Some(ratio) = self.ratio else {
            return clamped;
        };
        let by_width = Size {
            width: clamped.width,
            height: ratio.height_of(clamped.width, self.around),
        };
        let by_height = Size {
            width: ratio.width_of(clamped.height, self.around),
            height: clamped.height,
        };
        let less = |clamped: f32, size: f32| clamped < size;
        let more = |clamped: f32, size: f32| clamped > size;
        let across = (
            less(clamped.width, size.width),
            more(clamped.width, size.width),
        );
        let down = (
            less(clamped.height, size.height),
            more(clamped.height, size.height),
        );
        let limited = match (across, down) {
            ((false, false), (false, false)) => size,
            (_, (false, false)) => by_width,
            ((false, false), _) => by_height,
            ((true, _), (true, _)) => match by_width.height <= clamped.height {
                true => by_width,
                false => by_height,
            },
            ((_, true), (_, true)) => match by_width.height >= clamped.height {
                true => by_width,
                false => by_height,
            },
            _ => clamped,
        };
        self.clamp(limited)
    }
}

pub(super) fn compute_replaced_layout(
    inputs: LayoutInput,
    style: &impl CoreStyle,
    resolve_calc_value: impl Fn(taffy::style::CalcHandle, f32) -> f32,
    context: &ReplacedContext,
) -> LayoutOutput {
    let LayoutInput {
        known_dimensions,
        parent_size,
        available_space,
        sizing_mode,
        run_mode,
        axis: requested_axis,
        ..
    } = inputs;

    let padding = style
        .padding()
        .resolve_or_zero(parent_size.width, &resolve_calc_value);
    let border = style
        .border()
        .resolve_or_zero(parent_size.width, &resolve_calc_value);
    let around = (padding + border).sum_axes();
    let adjustment = match style.box_sizing() {
        BoxSizing::ContentBox => around,
        BoxSizing::BorderBox => Size::ZERO,
    };

    // Return early if both width and height are known
    if run_mode == RunMode::ComputeSize {
        if let Size {
            width: Some(width),
            height: Some(height),
        } = known_dimensions
        {
            return LayoutOutput::from_outer_size(Size {
                width: width.max(around.width),
                height: height.max(around.height),
            });
        }
    }

    // acrender
    let percentage = |width: taffy::Dimension| {
        !width.is_auto()
            && !width.is_sizing_keyword()
            && width.maybe_resolve(None, &resolve_calc_value).is_none()
    };
    if context.in_least_width
        && known_dimensions.width.is_none()
        && requested_axis == RequestedAxis::Horizontal
        && percentage(style.size().width)
    {
        return LayoutOutput::from_outer_size(around);
    }

    // Percentages are only resolved against zero in the inline axis.
    // See https://www.w3.org/TR/css-sizing-3/#replaced-percentage-min-contribution
    let basis_for_max_and_preferred = Size {
        width: if available_space.width == AvailableSpace::MinContent {
            Some(0.0)
        } else {
            parent_size.width
        },
        height: parent_size.height,
    };

    // acrender: what an item of a flex container is no smaller than (its automatic minimum) is not that
    let basis_of_max = match sizing_mode == SizingMode::ContentSize && !context.in_least_width {
        true => parent_size,
        false => basis_for_max_and_preferred,
    };

    // `stretch` fills the containing block (less margins) when its size is definite, and
    // behaves as `auto` otherwise.
    // See https://drafts.csswg.org/css-sizing-4/#stretch-fit-sizing
    let margin = style
        .margin()
        .resolve_or_zero(parent_size.width, &resolve_calc_value);
    let stretch_size = Size {
        width: parent_size
            .width
            .filter(|_| available_space.width.is_definite())
            .map(|width| width - margin.horizontal_axis_sum()),
        height: parent_size
            .height
            .map(|height| height - margin.vertical_axis_sum()),
    };
    let size_style = style.size();
    let size = size_style
        .maybe_resolve(basis_for_max_and_preferred, &resolve_calc_value)
        .maybe_add(adjustment);
    let mut styled = Styled {
        ratio: context.ratio,
        around,
        size: Size {
            width: match size_style.width.is_stretch() {
                true => stretch_size.width,
                false => size.width,
            },
            height: match size_style.height.is_stretch() {
                true => stretch_size.height,
                false => size.height,
            },
        },
        min: style
            .min_size()
            .maybe_resolve(parent_size, &resolve_calc_value)
            .maybe_add(adjustment),
        max: style
            .max_size()
            .maybe_resolve(basis_of_max, &resolve_calc_value)
            .maybe_add(adjustment),
    };

    // For ContentSize mode, ignore preferred/min/max size styles in the axis being measured: the
    // parent layout algorithm applies them itself, and content-based measurement should return
    // the content size (the intrinsic size for replaced elements). Constraints in the opposite
    // axis are retained as they transfer through the aspect ratio (transferred size suggestion).
    if sizing_mode == SizingMode::ContentSize {
        match requested_axis {
            RequestedAxis::Horizontal => {
                styled.size.width = None;
                styled.min.width = None;
                let is_least = available_space.width == AvailableSpace::MinContent;
                styled.max.width = (styled.max.width).filter(|_| is_least && !context.for_limit);
            }
            RequestedAxis::Vertical => {
                styled.size.height = None;
                styled.min.height = None;
                let is_least = available_space.height == AvailableSpace::MinContent;
                styled.max.height = (styled.max.height).filter(|_| is_least && !context.for_limit);
            }
            RequestedAxis::Both => {}
        }
    }

    // The size of the element by its content: a side that is missing is that of the ratio, and an
    // element with no more than a ratio is as wide as there is room for (CSS2 §10.3.2), its
    // content has no width of its own
    let intrinsic = context.intrinsic_sizes;
    let default_size = context.default_object_size;
    let outer = |width: f32, height: f32| Size {
        width: width + around.width,
        height: height + around.height,
    };
    let own_ratio = context.ratio == intrinsic.ratio.map(Ratio::of_content);
    let natural = match (styled.ratio, intrinsic.width, intrinsic.height) {
        (Some(_), Some(width), Some(height)) if own_ratio || context.is_without_picture => {
            outer(width, height)
        }
        (Some(ratio), Some(width), _) => {
            let width = width + around.width;
            Size {
                width,
                height: ratio.height_of(width, around),
            }
        }
        (Some(ratio), None, Some(height)) => {
            let height = height + around.height;
            Size {
                width: ratio.width_of(height, around),
                height,
            }
        }
        (Some(ratio), None, None) => {
            // A box that is as wide as its contents does not know its width while it measures them
            let inside = |width: f32| width - margin.horizontal_axis_sum();
            let containing = parent_size.width.map(inside);
            let in_flex = context.flex_room.map(inside);
            let room = match available_space.width {
                AvailableSpace::Definite(width) => containing.or(in_flex).map(|_| width),
                AvailableSpace::MaxContent => containing.or(in_flex),
                // The keywords of `width` are as `auto`
                AvailableSpace::MinContent => containing
                    .or(in_flex)
                    .filter(|_| !context.for_limit && size_style.width.is_sizing_keyword()),
            };
            let none = match percentage(size_style.width) && !context.for_limit {
                true => default_size.width + around.width,
                false => around.width,
            };
            let width = room.unwrap_or(none).max(around.width);
            Size {
                width,
                height: ratio.height_of(width, around),
            }
        }
        (None, width, height) => outer(
            width.unwrap_or(default_size.width),
            height.unwrap_or(default_size.height),
        ),
    };

    // Known dimensions are the parent's and hold as they are; what comes of them is limited
    let given = known_dimensions.or(styled.size);
    let size = match given {
        Size {
            width: None,
            height: None,
        } => styled.limit(natural),
        given => known_dimensions.unwrap_or(styled.complete(given, natural)),
    };
    // acrender: percentages of a width that is not known yet let the element be smaller, to nothing where
    // there is no room: the box around it is no wider for it than there is
    let least_is_zero = parent_size.width.is_none()
        && known_dimensions.width.is_none()
        && run_mode == RunMode::ComputeSize
        && (percentage(size_style.width) || percentage(style.max_size().width.into()));
    let room = available_space.width.into_option();
    let size = Size {
        width: size.width.maybe_min(room.filter(|_| least_is_zero)),
        height: size.height,
    };
    let size = size.maybe_max(around.map(Some));

    // The scrollable overflow rect is measured from the scroll origin at the
    // padding-box corner: the content-box size offset by the start padding. A
    // scroll container's own padding at the end of the content is part of its
    // scrollable overflow region, so it is included. Boxes that are not scroll
    // containers do not extend their overflow region by their own padding.
    let is_scroll_container = {
        let overflow = style.overflow();
        overflow.x.is_scroll_container() || overflow.y.is_scroll_container()
    };
    let is_rtl = style.direction() == taffy::Direction::Rtl;
    let content = size - around;
    let of_scroller = |padding: f32| if is_scroll_container { padding } else { 0.0 };
    let (start, end) = match is_rtl {
        true => (padding.right, padding.left),
        false => (padding.left, padding.right),
    };
    let overflow = taffy::ScrollableOverflow::new(
        taffy::Rect {
            left: 0.0,
            right: match is_rtl {
                true => content.width + padding.left + padding.right,
                false => start + content.width + of_scroller(end),
            },
            top: 0.0,
            bottom: padding.top + content.height + of_scroller(padding.bottom),
        },
        taffy::Point {
            x: is_scroll_container && is_rtl,
            y: false,
        },
    );
    LayoutOutput::from_sizes(size, overflow)
}

/// The default object size for replaced elements
/// (https://drafts.csswg.org/css-images/#default-object-size).
const DEFAULT_OBJECT_SIZE: taffy::Size<f32> = taffy::Size {
    width: 300.0,
    height: 150.0,
};

/// The intrinsic dimensions and default object size for a replaced element
/// whose intrinsic dimensions are determined by its tag: an image with no
/// loaded resource is of no size, as in browsers;
/// a canvas has an intrinsic size and aspect ratio given by its width/height
/// attributes (defaulting to 300x150); other replaced elements (video, iframe,
/// embed) have no intrinsic dimensions and the 300x150 default object size.
fn tag_intrinsic_sizes(
    tag_name: &LocalName,
    attr_size: taffy::Size<Option<f32>>,
) -> (IntrinsicSizes, taffy::Size<f32>) {
    if *tag_name == local_name!("svg") {
        return (IntrinsicSizes::default(), taffy::Size::ZERO);
    }
    if matches!(*tag_name, local_name!("img") | local_name!("input")) {
        return (IntrinsicSizes::square(0.0), taffy::Size::ZERO);
    }
    if *tag_name == local_name!("canvas") {
        let width = attr_size.width.unwrap_or(300.0);
        let height = attr_size.height.unwrap_or(150.0);
        return (
            IntrinsicSizes {
                width: Some(width),
                height: Some(height),
                ratio: Some(width / height),
            },
            DEFAULT_OBJECT_SIZE,
        );
    }
    (IntrinsicSizes::default(), DEFAULT_OBJECT_SIZE)
}

impl BaseDocument {
    /// The intrinsic dimensions of a replaced element, and its default object size: as large
    /// as its zoom makes them
    pub(crate) fn natural_sizes_of(&self, node: &Node) -> (IntrinsicSizes, Size<f32>) {
        let Some(element_data) = node.element_data() else {
            return (IntrinsicSizes::default(), Size::ZERO);
        };
        // acrender: a <video> is as big as its frames, unless it shows its poster
        let content_sizes = self
            .content_sizes
            .get(&node.id)
            .copied()
            .filter(|_| !self.shows_poster(node.id));
        // Width/height attributes are presentational hints mapped to the CSS
        // width/height properties by
        // `synthesize_presentational_hints_for_legacy_attributes`, so they
        // are already part of the style. They are only read here for the
        // elements whose attributes determine their *intrinsic* size
        // (canvas, and custom widgets on canvas tags).
        let attr_size = taffy::Size {
            width: element_data
                .attr(local_name!("width"))
                .and_then(parse_non_negative_integer)
                .map(|width| width as f32),
            height: element_data
                .attr(local_name!("height"))
                .and_then(parse_non_negative_integer)
                .map(|height| height as f32),
        };

        // Get the element's intrinsic dimensions and default object size
        let shown = element_data.shown_image();
        let density = shown.map_or(1.0, |(_, density)| density as f32);
        let (intrinsic_sizes, default_object_size) = match shown.map(|(image, _)| image) {
            _ if content_sizes.is_some() => {
                (content_sizes.unwrap_or_default(), DEFAULT_OBJECT_SIZE)
            }
            // acrender: an <object> or an <embed> has no size until its picture is here
            None if element_data.shows_image
                && matches!(element_data.special_data, SpecialElementData::None) =>
            {
                (IntrinsicSizes::default(), taffy::Size::ZERO)
            }
            Some(ImageData::Raster(image)) => {
                let image = node.style().map_or(image, |style| image.oriented(style));
                let (width, height) = (image.width as f32, image.height as f32);
                (
                    IntrinsicSizes {
                        width: Some(width / density),
                        height: Some(height / density),
                        ratio: Some(width / height),
                    },
                    DEFAULT_OBJECT_SIZE,
                )
            }
            // acrender: only what CSS gives an <svg>: a ratio when it has a viewBox or both sizes
            #[cfg(feature = "svg")]
            Some(ImageData::Svg(svg)) => {
                let (width, height) = (
                    svg.intrinsic_width().map(|width| width / density),
                    svg.intrinsic_height().map(|height| height / density),
                );
                let of_sides = width.zip(height).filter(|(w, h)| *w > 0.0 && *h > 0.0);
                let ratio = of_sides.map(|(w, h)| w / h);
                (
                    IntrinsicSizes {
                        width,
                        height,
                        ratio: ratio.or_else(|| svg.viewbox_aspect_ratio()),
                    },
                    DEFAULT_OBJECT_SIZE,
                )
            }
            Some(ImageData::None) => (IntrinsicSizes::square(0.0), taffy::Size::ZERO),
            _ if element_data.drawn_image().is_some() => {
                (IntrinsicSizes::default(), taffy::Size::ZERO)
            }
            _ if element_data.missing_image() == Some(MissingImage::Icon) => {
                let icon = IntrinsicSizes::square(MissingImage::ICON as f32);
                (icon, taffy::Size::ZERO)
            }
            // acrender: an <img> or a <video> may also hold what it was laid out with before it was replaced
            // (a table context)
            _ => tag_intrinsic_sizes(&element_data.name.local, attr_size),
        };

        // acrender: of a picture with a size, the part that `object-view-box` shows
        let sides = intrinsic_sizes.width.zip(intrinsic_sizes.height);
        let shown = sides
            .zip(node.style())
            .and_then(|((width, height), style)| {
                crate::css_paths::object_view_box(style, width.into(), height.into())
            });
        let intrinsic_sizes = match shown {
            Some(part) => IntrinsicSizes {
                width: Some(part.width() as f32),
                height: Some(part.height() as f32),
                ratio: Some((part.width() / part.height()) as f32),
            },
            None => intrinsic_sizes,
        };
        let zoom = node.style().map_or(1.0, |style| style.effective_zoom());
        (
            intrinsic_sizes.zoomed(zoom),
            default_object_size.map(|side| side * zoom),
        )
    }
}

impl LayoutPassState<'_> {
    /// acrender: whether the replaced element `node` has no more than a ratio, so that it is as wide as
    /// there is room for
    pub(super) fn is_without_natural_width(&self, node: &Node) -> bool {
        let sizes = self.natural_sizes(node).0;
        sizes.width.is_none()
            && sizes.height.is_none()
            && self.ratio_of_replaced(node, sizes.ratio).is_some()
    }

    /// The `sizes` ([`Self::natural_sizes`]) of `node`, where it is an image that CSS puts in the page. What has
    /// no size of its own is, as in Chrome, half as large as the ascent of the font where it marks a list item, and
    /// where a gradient is in the `content` of a pseudo-element, as large as that is said to be, of whose content
    /// box `within` is the size.
    pub(super) fn sizes_of_generated(
        &self,
        node: &Node,
        within: Size<Option<f32>>,
    ) -> (IntrinsicSizes, Size<f32>) {
        let (sizes, default) = self.natural_sizes(node);
        let around = node.parent.and_then(|parent| self.doc.nodes.get(parent));
        let Some(around) = around.filter(|_| node.is_generated_image()) else {
            return (sizes, default);
        };
        let Some(style) = node.style() else {
            return (sizes, default);
        };
        let item = around.element_data().filter(|e| e.marker == Some(node.id));
        let item = item.and_then(|element| element.list_item_data.as_deref());
        if item.is_some_and(|item| matches!(item.marker, Marker::Image { gap } if gap > 0.0)) {
            let scale = self.doc.viewport.scale();
            let mut fonts = (self.doc.font_ctx.lock()).unwrap_or_else(PoisonError::into_inner);
            let side = crate::font_metrics::text_line(&mut fonts, style, scale).ascent / 2.0;
            let sized = sizes.width.is_some() || sizes.height.is_some();
            let ratio = sizes.ratio.filter(|_| sized);
            let sizes = IntrinsicSizes { ratio, ..sizes };
            let square = Size {
                width: side,
                height: side,
            };
            return (sizes, square);
        }
        let drawn = (node.element_data()).is_some_and(|element| element.drawn_image().is_some());
        let of_pseudo = around.style().filter(|_| drawn);
        let default = of_pseudo.map_or(default, |style| {
            let is_said = |size: &ComputedSize| !matches!(size, SizeOf::Auto);
            let said = Size {
                width: is_said(style.groups.width()),
                height: is_said(style.groups.height()),
            };
            Size {
                width: within.width.filter(|_| said.width).unwrap_or(0.0),
                height: within.height.filter(|_| said.height).unwrap_or(0.0),
            }
        });
        (sizes, default)
    }

    /// The [`natural_sizes_of`](BaseDocument::natural_sizes_of) of a replaced element, in the axes of the
    /// running algorithm
    pub(super) fn natural_sizes(&self, node: &Node) -> (IntrinsicSizes, Size<f32>) {
        let (intrinsic_sizes, default_object_size) = self.natural_sizes_of(node);

        #[cfg(feature = "writing-mode")]
        let (intrinsic_sizes, default_object_size) = if node.writing_mode().is_vertical() {
            // Intrinsic sizes are physical; the element's algorithm runs in its own writing mode
            (
                crate::layout::replaced::IntrinsicSizes {
                    width: intrinsic_sizes.height,
                    height: intrinsic_sizes.width,
                    ratio: intrinsic_sizes.ratio.map(|ratio| 1.0 / ratio),
                },
                default_object_size.transpose(),
            )
        } else {
            (intrinsic_sizes, default_object_size)
        };

        match self.contained_size(node) {
            Some((of_width, contents)) => (
                IntrinsicSizes {
                    width: contents.width.or(Some(0.0)),
                    height: match of_width {
                        true => intrinsic_sizes.height,
                        false => contents.height.or(Some(0.0)),
                    },
                    ratio: None,
                },
                default_object_size,
            ),
            None => (intrinsic_sizes, default_object_size),
        }
    }
}

/// Inline-level elements that are laid out as atomic inline boxes (with their own
/// layout box) rather than being flattened into the surrounding text layout.
pub(crate) fn is_inline_box_element(element: &ElementData) -> bool {
    let tag_name = &element.name.local;
    is_replaced_element(element)
        // acrender: an image that is laid out as its text is one box all the same
        || *tag_name == local_name!("img")
        || *tag_name == local_name!("input")
        || *tag_name == local_name!("textarea")
        || *tag_name == local_name!("button")
        // acrender: a gauge is an atomic inline even with display: inline, as in browsers
        || *tag_name == local_name!("progress")
        || *tag_name == local_name!("meter")
}
