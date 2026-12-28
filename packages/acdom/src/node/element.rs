use super::ElementState;
use crate::traits::node_id::NodeId;
use kurbo::{Affine, Rect as KurboRect};
use linebender_resource_handle::Blob;
use markup5ever::{LocalName, QualName, local_name, ns};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use taffy::{Cache, prelude::Layout};
use thin_vec::ThinVec;
use url::Url;

#[cfg(feature = "svg")]
use super::svg::SvgImageData;
use super::{Attribute, Attributes};
use crate::Document;
use crate::layout::table::TableContext;
use crate::node::{SelectData, TextBrush, TextInputData, TextLayout};

macro_rules! local_names {
    ($($name:tt),+) => {
        [$(local_name!($name),)+]
    };
}

pub struct ElementData {
    /// The elements tag name, namespace and prefix
    pub name: QualName,

    /// The element's attributes
    pub attrs: Attributes,

    /// Whether the element is focussable
    pub is_focussable: bool,

    /// Heterogeneous data that depends on the element's type.
    /// For example:
    ///   - The image data for \<img\> elements.
    ///   - The parley Layout for inline roots.
    ///   - The text editor for input/textarea elements
    pub special_data: SpecialElementData,

    pub background_images: ThinVec<Option<ImageResourceData>>,

    pub mask_images: ThinVec<Option<ImageResourceData>>,

    /// acrender: the image of `border-image-source`, when that is a `url()`
    pub border_images: ThinVec<Option<ImageResourceData>>,
    /// acrender: those of the background of its first line (`::first-line`)
    pub first_line_images: ThinVec<Option<ImageResourceData>>,
    /// acrender: the image of `content`, which is all that is in the element then
    pub(crate) content_image: Option<Box<ContentImage>>,

    /// Parley text layout (elements with inline inner display mode only)
    pub inline_layout_data: Option<Box<TextLayout>>,

    /// Data associated with display: list-item. Note that this display mode
    /// does not exclude inline_layout_data
    pub list_item_data: Option<Box<ListItemLayout>>,

    /// The element's template contents (\<template\> elements only)
    pub template_contents: Option<NodeId>,

    /// acrender: what an \<img\> was last asked to show (see `image_request.rs`)
    pub image_request: Option<Box<crate::image_request::ImageRequest>>,

    /// acrender: the picture it shows, or could not show; the one before while another is fetched
    pub image_shown: Option<Box<crate::image_request::ShownImage>>,

    /// acrender: the `<source>` whose `width` and `height` an \<img\> has instead of its own
    pub(crate) image_dimensions: Option<NodeId>,

    /// acrender: how many times it asked for a picture
    pub image_asks: u32,

    /// acrender: how many times it was given another picture to show than it had, or asked again
    /// for one that was not here
    pub image_changes: u32,

    /// acrender: how wide an \<img\> with `sizes=auto` was last laid out
    pub(crate) image_width: Option<f32>,

    /// acrender: how many load attempts of this \<img\> have ended (loaded, failed or taken
    /// from the cache), so each one can fire its own load / error event
    pub image_loads: u32,

    /// acrender: the states a custom element has given itself (`ElementInternals.states`), which
    /// `:state()` matches. Set with [`DocumentMutator::set_custom_state`](crate::DocumentMutator::set_custom_state)
    pub custom_states: ThinVec<LocalName>,

    /// acrender: the direction of the first strong character of a field's value, once that is not its
    /// `value` attribute's or its text's. Set with
    /// [`BaseDocument::set_field_direction`](crate::BaseDocument::set_field_direction)
    pub(crate) value_direction: Option<Option<acss::properties::keywords::Direction>>,

    /// acrender: an \<object\> that shows a document (a nested frame the host draws as its canvas
    /// picture) rather than its fallback content: it is then a replaced box whose children are not
    /// laid out or drawn. Set with [`BaseDocument::set_object_shows_document`](crate::BaseDocument::set_object_shows_document)
    pub shows_document: bool,
    /// acrender: whether an `<object>` or an `<embed>` is a picture, which is loaded and laid out as an `<img>`'s.
    /// Set with [`BaseDocument::set_shows_image`](crate::BaseDocument::set_shows_image)
    pub shows_image: bool,
    /// acrender: whether a `<video>` shows its frames once it has some, no longer its `poster`. Set with
    /// [`BaseDocument::set_past_poster`](crate::BaseDocument::set_past_poster)
    pub is_past_poster: bool,

    /// acrender: byte offsets into this inline root's text at which a line must start, as when the
    /// text before one was laid out at another width (a page of another size in print). Set with
    /// [`BaseDocument::set_line_starts`](crate::BaseDocument::set_line_starts)
    pub line_starts: Vec<usize>,

    /// acrender: the baseline an outside marker of the element sits on, from the top of its content
    /// box (CSS px; see `layout::list`); set by the item's layout
    pub marker_baseline: Option<f32>,

    /// acrender: the strut that line was worked out with (its baseline and height) and what it
    /// depends on: the style, the scale and the font generation
    pub(crate) marker_strut: Option<MarkerStrut>,
    // /// Whether the node is a [HTML integration point] (https://html.spec.whatwg.org/multipage/#html-integration-point)
    // pub mathml_annotation_xml_integration_point: bool,

    // ---------------------------------------------------------------------
    // Fields moved from `Node`. These live on the element data so that the
    // `Node` struct itself only carries tree-structure information.
    // ---------------------------------------------------------------------
    /// acrender: the values SVG animations give attributes, which the attributes themselves keep to
    /// themselves; see [`Self::shown`]
    pub animated: Option<Box<[(LocalName, String)]>>,
    /// acrender: the computed style acss gave this box (the element's own, its `::before` /
    /// `::after`'s, or the inherit-only style of an anonymous block); `None` while unstyled
    /// (not yet restyled, or in a `display: none` subtree). See [`Node::style`](super::Node::style).
    pub style: Option<std::sync::Arc<acss::ComputedStyle>>,
    /// acrender: what acss's restyle or a DOM change requires of this box (see layout/damage.rs)
    pub damage: crate::layout::damage::RestyleDamage,
    /// acrender: bumped whenever paint-relevant element data (special data, loaded images) is
    /// replaced, so cached paint fragments can tell (see blitz-paint `PaintCache`)
    pub paint_epoch: u64,
    /// The element's state (hover, focus, checked…), the facts acss matches state pseudo-classes
    /// against
    pub element_state: ElementState,
    /// Whether this node or any of its descendants may carry `RestyleDamage`.
    /// Used by the damage propagation pass to skip unchanged subtrees.
    pub damaged_descendants: AtomicBool,

    // Pseudo element nodes
    pub before: Option<NodeId>,
    /// acrender: its `::backdrop` box while it is in the top layer
    pub backdrop: Option<NodeId>,

    /// acrender: the box of its `::marker`, see `Node::marker`
    pub marker: Option<NodeId>,
    pub after: Option<NodeId>,

    /// Detailed layout information from the most recent layout (currently
    /// grid track sizing information for grid containers only). Used by
    /// devtools grid inspection and out-of-flow grid-area positioning.
    pub detailed_layout_info: taffy::DetailedLayoutInfo<String>,

    // Taffy layout data:
    pub display_constructed_as: crate::layout::display::Display,
    /// Layout output state (`None` until layout first writes to this node).
    pub layout_data: Option<Box<LayoutData>>,
    pub transform: Option<Box<Affine>>,
}

/// Taffy layout output state (cache, layouts, scroll offset and overflow).
///
/// Lazily boxed on [`ElementData`] / [`DocumentData`]: inline-level elements
/// are positioned by the inline (parley) layout rather than by taffy, so most
/// nodes on text-heavy pages never allocate one.
#[derive(Debug, Clone)]
pub struct LayoutData {
    pub cache: Cache,
    /// acrender: the baselines of the sizes measured for it, which `cache` does not keep
    pub measured_baselines: MeasuredBaselines,
    /// acrender: the baselines of the last layout
    pub baselines: taffy::Baselines,
    /// acrender: the sizes of its contents alone (`layout::limits`), which `cache` has no place for:
    /// its entries are all of one sizing mode
    pub content_cache: Option<Box<Cache>>,
    /// acrender: the sizes measured with nothing for its percentages to be of, when it has some:
    /// `cache` does not tell them from those with a containing block
    pub no_width_cache: Option<Box<Cache>>,
    /// The height that percentages in its style were of in what the caches hold, where that was known
    pub(crate) height_around: Option<f32>,
    /// The place of the baseline of a table cell's contents, in the width it was last looked for in
    pub cell_baseline: Option<(f32, f32)>,
    /// What moves the contents of a table cell down to the baseline of its row (physical, px)
    pub baseline_shift: taffy::Rect<f32>,
    pub unrounded_layout: Layout,
    pub final_layout: Layout,
    /// acrender: how far right of the content edge of `final_layout` its text is, in CSS px: what
    /// rounding took from its place across. Blink paints text there and every box on whole pixels;
    /// the lines themselves are on whole pixels too (their baselines are rounded)
    pub text_shift: f32,
    pub scroll_offset: crate::Point<f64>,
    /// acrender: the area the box and what it holds take: its border box, its lines (an inline
    /// root's text past its box included) and its children's, in its own space and device pixels
    /// (worked out in `resolve_transforms`)
    pub scrollable_overflow: KurboRect,
    /// acrender: the area the box and what it holds may paint (see `layout::ink`), in the same
    /// space and device pixels as `scrollable_overflow`, which it contains
    pub ink_overflow: KurboRect,
    /// `ink_overflow` as the box's own `filter` spreads it, when it does
    pub filtered_ink: Option<Box<KurboRect>>,
    /// acrender: the box (`final_layout` but its location) and the scale its transform,
    /// `scrollable_overflow` and `ink_overflow` were worked out for: a box laid out again without
    /// damage of its own (its container narrower, the viewport smaller) works them out again when
    /// it changed
    pub overflow_of: (Layout, f64),
    /// acrender: whether the box was laid out (not taken from its layout cache) since its
    /// transform, `scrollable_overflow` and `ink_overflow` were worked out: its lines may have
    /// moved in the same box (a container a fraction of a pixel wider)
    pub laid_out: bool,
    /// acrender: whether measuring the box since its last layout changed what that layout left in
    /// it: its lines, or the boxes in it, laid out at the measured size (for the baselines of a
    /// flex container's items). The cached layout still says the right size, but taking it would
    /// leave them so: the box is laid out again instead. The same after a layout that is not kept:
    /// beside the floats before the box, or with floats that go on after it
    pub disturbed: bool,
    /// acrender: where the box is seen, when it is in space (see `layout::space`)
    pub space: Option<Box<crate::layout::space::Space>>,
    /// acrender: what it scrolls over, when transforms change that (see `layout::reach`)
    pub moved: Option<Box<crate::layout::reach::Moved>>,
    /// acrender: the layout of a box in the columns of a multi-column container as it was in the one
    /// column its content was laid out in (see `layout::multicol`)
    pub strip: Option<Box<Layout>>,
    /// acrender: the parts of a box that is in more than one column
    pub fragments: Option<Box<[crate::layout::multicol::Fragment]>>,
    /// acrender: those as painted and hit, on whole pixels
    pub parts: Option<Box<[crate::layout::multicol::Part]>>,
    /// acrender: whether the lines of an inline root were moved to their columns
    pub lines_moved: bool,
    /// acrender: the rows of columns of a multi-column container
    pub columns: Option<Box<crate::layout::multicol::Columns>>,
    /// acrender: the box that cuts this one off (see `layout::clamp`)
    pub suppressed_by: Option<NodeId>,
    /// acrender: the boxes this one cuts off
    pub suppresses: Option<Box<[NodeId]>>,
    /// acrender: what of a float shows in a box that can be cut off (CSS px from the border box of
    /// the float, before its own transform)
    pub cut_to: Option<Box<KurboRect>>,
    /// acrender: how far `position: sticky` moves the box from its place in the flow, in physical
    /// CSS pixels; included in `final_layout`'s location, not in `unrounded_layout`'s
    pub sticky_offset: taffy::Point<f32>,
    /// The writing mode this node's layout algorithm ran in (the root takes it from `<body>`),
    /// recorded by the layout pass for CSSOM geometry lookups.
    #[cfg(feature = "writing-mode")]
    pub writing_mode: acss_taffy::Frame,
}

/// acrender: the baselines a box was measured with, by its size. An empty list is that of a box
/// without any
#[derive(Debug, Clone, Default)]
pub struct MeasuredBaselines(Vec<MeasuredBaseline>);

#[derive(Debug, Clone)]
struct MeasuredBaseline {
    size: taffy::Size<f32>,
    baselines: taffy::Baselines,
    /// The box was laid out for them: they are all it has
    laid_out: bool,
}

impl MeasuredBaselines {
    /// No more than the sizes [`Cache`] keeps
    const MOST: usize = 9;

    pub(crate) fn store(&mut self, output: &taffy::LayoutOutput) {
        // (none are known of a box taffy sized without looking at its lines: see `store_laid_out`)
        let known = self.0.iter().find(|kept| kept.size == output.size);
        if known.is_some_and(|kept| kept.laid_out)
            || output.baselines == taffy::Baselines::NONE && (self.0.is_empty() || known.is_some())
        {
            return;
        }
        self.keep(output, false);
    }

    /// Keeps the baselines of a box that was laid out for them, also that it has none
    pub(crate) fn store_laid_out(&mut self, output: &taffy::LayoutOutput) {
        self.keep(output, true);
    }

    fn keep(&mut self, output: &taffy::LayoutOutput, laid_out: bool) {
        self.0.retain(|kept| kept.size != output.size);
        if self.0.len() == Self::MOST {
            self.0.remove(0);
        }
        self.0.push(MeasuredBaseline {
            size: output.size,
            baselines: output.baselines,
            laid_out,
        });
    }

    /// The baselines at `size` of a box that was laid out for them
    pub(crate) fn laid_out_at(&self, size: taffy::Size<f32>) -> Option<taffy::Baselines> {
        let known = self.0.iter().find(|kept| kept.size == size);
        known
            .filter(|kept| kept.laid_out)
            .map(|kept| kept.baselines)
    }

    /// The baselines at `size`; `None` when they are not known
    pub(crate) fn at(&self, size: taffy::Size<f32>) -> Option<taffy::Baselines> {
        if self.0.is_empty() {
            return Some(taffy::Baselines::NONE);
        }
        let known = self.0.iter().find(|kept| kept.size == size);
        known.map(|kept| kept.baselines)
    }
}

impl LayoutData {
    pub(crate) fn clear_caches(&mut self) {
        self.cache.clear();
        self.measured_baselines.0.clear();
        self.content_cache = None;
        self.no_width_cache = None;
        self.height_around = None;
    }

    pub const fn new() -> Self {
        Self {
            cache: Cache::new(),
            measured_baselines: MeasuredBaselines(Vec::new()),
            baselines: taffy::Baselines::NONE,
            content_cache: None,
            no_width_cache: None,
            height_around: None,
            cell_baseline: None,
            baseline_shift: taffy::Rect::ZERO,
            unrounded_layout: Layout::new(),
            final_layout: Layout::new(),
            text_shift: 0.0,
            scroll_offset: crate::Point::ZERO,
            scrollable_overflow: KurboRect::ZERO,
            ink_overflow: KurboRect::ZERO,
            filtered_ink: None,
            overflow_of: (Layout::new(), 0.0),
            laid_out: false,
            disturbed: false,
            space: None,
            moved: None,
            strip: None,
            fragments: None,
            parts: None,
            lines_moved: false,
            columns: None,
            suppressed_by: None,
            suppresses: None,
            cut_to: None,
            sticky_offset: taffy::Point { x: 0.0, y: 0.0 },
            #[cfg(feature = "writing-mode")]
            writing_mode: acss_taffy::Frame(acss::properties::WritingAxes {
                vertical: false,
                vertical_lr: false,
                sideways_lr: false,
                rtl: false,
            }),
        }
    }
}

impl Default for LayoutData {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared read-only default returned by accessors for nodes whose
/// [`LayoutData`] has never been allocated.
pub(crate) static DEFAULT_LAYOUT_DATA: LayoutData = LayoutData::new();

impl ElementData {
    /// This element's layout output state, or a shared default if layout has
    /// never written to this element.
    #[inline]
    pub fn layout_data(&self) -> &LayoutData {
        self.layout_data.as_deref().unwrap_or(&DEFAULT_LAYOUT_DATA)
    }

    /// Mutable access to this element's layout output state, allocating it if
    /// it does not yet exist.
    #[inline]
    pub fn layout_data_mut(&mut self) -> &mut LayoutData {
        self.layout_data.get_or_insert_default()
    }
}

impl DocumentData {
    /// The document node's layout output state, or a shared default if layout
    /// has never written to it.
    #[inline]
    pub fn layout_data(&self) -> &LayoutData {
        self.layout_data.as_deref().unwrap_or(&DEFAULT_LAYOUT_DATA)
    }

    /// Mutable access to the document node's layout output state, allocating
    /// it if it does not yet exist.
    #[inline]
    pub fn layout_data_mut(&mut self) -> &mut LayoutData {
        self.layout_data.get_or_insert_default()
    }
}

/// Data specific to the [`Document`](super::super::Document) root node.
///
/// The document node participates in layout and styling like an element, so it
/// carries the same style/layout fields that were previously stored directly on
/// [`Node`](super::Node).
pub struct DocumentData {
    /// acrender: damage on the document node (see layout/damage.rs)
    pub damage: crate::layout::damage::RestyleDamage,
    pub damaged_descendants: AtomicBool,
    pub display_constructed_as: crate::layout::display::Display,
    /// Layout output state (`None` until layout first writes to this node).
    pub layout_data: Option<Box<LayoutData>>,
    pub transform: Option<Box<Affine>>,
}

impl std::fmt::Debug for DocumentData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentData")
            .field("damaged_descendants", &self.damaged_descendants)
            .field("display_constructed_as", &self.display_constructed_as)
            .field("layout_data", &self.layout_data)
            .field("transform", &self.transform)
            .finish_non_exhaustive()
    }
}

impl DocumentData {
    pub fn new() -> Self {
        Self {
            damage: crate::layout::damage::ALL_DAMAGE,
            damaged_descendants: AtomicBool::new(true),
            display_constructed_as: crate::layout::display::Display::BLOCK,
            layout_data: None,
            transform: None,
        }
    }
}

impl Default for DocumentData {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for DocumentData {
    fn clone(&self) -> Self {
        // Runtime style/layout state is reset (the document node is not
        // meaningfully cloneable), matching `ElementData`'s clone semantics.
        Self::new()
    }
}

impl ElementData {
    /// acrender: the language this element declares itself: the xml:lang attribute, else lang in
    /// no namespace on HTML and SVG elements (HTML "the language of a node")
    pub fn own_lang(&self) -> Option<&str> {
        let accepts_lang = self.name.ns == ns!(html) || self.name.ns == ns!(svg);
        let mut lang = None;
        for attr in self.attrs() {
            if attr.name.local == local_name!("lang") {
                if attr.name.ns == ns!(xml) {
                    return Some(attr.value.as_str());
                } else if attr.name.ns == ns!() && accepts_lang {
                    lang = lang.or(Some(attr.value.as_str()));
                }
            }
        }
        lang
    }
}

impl std::fmt::Debug for ElementData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElementData")
            .field("name", &self.name)
            .field("attrs", &self.attrs)
            .field("is_focussable", &self.is_focussable)
            .field("special_data", &self.special_data)
            .field("background_images", &self.background_images)
            .field("mask_images", &self.mask_images)
            .field("border_images", &self.border_images)
            .field("first_line_images", &self.first_line_images)
            .field("inline_layout_data", &self.inline_layout_data)
            .field("list_item_data", &self.list_item_data)
            .field("template_contents", &self.template_contents)
            .field("element_state", &self.element_state)
            .field("display_constructed_as", &self.display_constructed_as)
            .finish_non_exhaustive()
    }
}

impl Clone for ElementData {
    /// Clones the *content* of the element (name, attributes, style attribute,
    /// special data, etc.). Runtime style/layout state (computed style, taffy
    /// layout, caches, pseudo-element ids, ...) is reset to its default so that
    /// the clone behaves like a freshly-created element that has not yet been
    /// styled or laid out.
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            attrs: self.attrs.clone(),
            is_focussable: self.is_focussable,
            special_data: self.special_data.clone(),
            background_images: self.background_images.clone(),
            mask_images: self.mask_images.clone(),
            border_images: self.border_images.clone(),
            first_line_images: self.first_line_images.clone(),
            content_image: None,
            inline_layout_data: self.inline_layout_data.clone(),
            list_item_data: self.list_item_data.clone(),
            template_contents: self.template_contents,
            image_request: None,
            image_shown: self.image_shown.clone(),
            image_asks: 0,
            value_direction: None,
            image_changes: 0,
            image_width: None,
            image_dimensions: None,
            image_loads: 0,
            custom_states: ThinVec::new(),
            shows_document: false,
            shows_image: false,
            is_past_poster: false,
            line_starts: Vec::new(),
            marker_baseline: None,
            marker_strut: None,

            // Runtime state: reset to defaults.
            animated: None,
            style: None,
            damage: crate::layout::damage::ALL_DAMAGE,
            paint_epoch: self.paint_epoch,
            // (a copy is not shown in the top layer)
            element_state: self.element_state.difference(ElementState::TOP_LAYER),
            damaged_descendants: AtomicBool::new(true),
            before: None,
            backdrop: None,
            marker: None,
            after: None,
            detailed_layout_info: taffy::DetailedLayoutInfo::None,
            display_constructed_as: crate::layout::display::Display::BLOCK,
            layout_data: None,
            transform: None,
        }
    }
}

#[derive(Copy, Clone, Default)]
#[non_exhaustive]
pub enum SpecialElementType {
    Stylesheet,
    Image,
    Canvas,
    TableRoot,
    TextInput,
    CheckboxInput,
    #[cfg(feature = "file-input")]
    FileInput,
    #[default]
    None,
}

/// Heterogeneous data that depends on the element's type.
#[derive(Default)]
pub enum SpecialElementData {
    /// A sub-document such an \<iframe\> or \<web-view\> element
    SubDocument(Box<dyn Document>),
    /// A `<style>` / `<link>` that has a sheet (the sheet itself is acss's, see
    /// `BaseDocument::node_sheet`)
    Stylesheet,
    /// An \<img\> element's image data
    Image(Box<ImageData>),
    /// Pre-computed table layout data
    TableRoot(Arc<TableContext>),
    /// Parley text editor (text inputs)
    TextInput(TextInputData),
    /// Checkbox checked state
    CheckboxInput(bool),
    /// acrender: an \<input type=range\>'s value as a fraction of its range (0..=1)
    RangeInput(f64),
    ColorInput([u8; 3]),
    /// acrender: the box in a text field where its text is, beside its button
    FieldText,
    /// acrender: a \<select\>'s rows (see `node::select`)
    Select(Box<SelectData>),
    /// Selected files
    #[cfg(feature = "file-input")]
    FileInput(FileData),
    /// No data (for nodes that don't need any node-specific data)
    #[default]
    None,
}

impl Clone for SpecialElementData {
    fn clone(&self) -> Self {
        match self {
            Self::SubDocument(_) => Self::None, // TODO
            Self::Stylesheet => Self::Stylesheet,
            Self::Image(data) => Self::Image(data.clone()),
            Self::TableRoot(data) => Self::TableRoot(data.clone()),
            Self::TextInput(data) => Self::TextInput(data.clone()),
            Self::CheckboxInput(data) => Self::CheckboxInput(*data),
            Self::RangeInput(data) => Self::RangeInput(*data),
            Self::ColorInput(data) => Self::ColorInput(*data),
            Self::FieldText => Self::FieldText,
            Self::Select(data) => Self::Select(data.clone()),
            #[cfg(feature = "file-input")]
            Self::FileInput(data) => Self::FileInput(data.clone()),
            Self::None => Self::None,
        }
    }
}

impl SpecialElementData {
    pub fn take(&mut self) -> Self {
        std::mem::take(self)
    }
}

impl ElementData {
    /// acrender: paint-relevant data changed (see `paint_epoch`)
    pub fn repaint(&mut self) {
        self.paint_epoch += 1;
    }

    pub fn new(name: QualName, attrs: Vec<Attribute>) -> Self {
        let mut data = ElementData {
            name,
            attrs: Attributes::new(attrs),
            is_focussable: false,
            inline_layout_data: None,
            list_item_data: None,
            special_data: SpecialElementData::None,
            template_contents: None,
            image_request: None,
            image_shown: None,
            image_asks: 0,
            value_direction: None,
            image_changes: 0,
            image_width: None,
            image_dimensions: None,
            image_loads: 0,
            custom_states: ThinVec::new(),
            shows_document: false,
            shows_image: false,
            is_past_poster: false,
            line_starts: Vec::new(),
            marker_baseline: None,
            marker_strut: None,
            background_images: ThinVec::new(),
            mask_images: ThinVec::new(),
            border_images: ThinVec::new(),
            first_line_images: ThinVec::new(),
            content_image: None,

            animated: None,
            style: None,
            damage: crate::layout::damage::ALL_DAMAGE,
            paint_epoch: 0,
            element_state: ElementState::empty(),
            damaged_descendants: AtomicBool::new(true),
            before: None,
            backdrop: None,
            marker: None,
            after: None,
            detailed_layout_info: taffy::DetailedLayoutInfo::None,
            display_constructed_as: crate::layout::display::Display::BLOCK,
            layout_data: None,
            transform: None,
        };
        data.flush_is_focussable();
        data.flush_link_state();

        // Mirror the `checked` attribute into the element state so that `:checked`
        // selectors can be matched (and invalidated) from `ElementState`.
        if data.name.local == local_name!("input")
            && data.attr(local_name!("type")).is_some_and(|t| {
                t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")
            })
            && data.has_attr(local_name!("checked"))
        {
            data.element_state.insert(ElementState::CHECKED);
        }

        // acrender: what is not a custom element is defined from the start; a custom one once its
        // definition is known, which the embedder says
        if !data.has_custom_name() {
            data.element_state.insert(ElementState::DEFINED);
        }

        // The element state needs to be modified if the element can be disabled.
        if data.can_be_disabled() {
            data.element_state
                .insert(match data.has_attr(local_name!("disabled")) {
                    true => ElementState::DISABLED,
                    false => ElementState::ENABLED,
                });
        }

        data
    }

    pub fn attrs(&self) -> &[Attribute] {
        &self.attrs
    }

    pub fn attr(&self, name: impl PartialEq<LocalName>) -> Option<&str> {
        let attr = self.attrs.iter().find(|attr| name == attr.name.local)?;
        Some(&attr.value)
    }

    /// acrender: the attribute `name` as SVG animations leave it, which is what is drawn
    pub fn shown(&self, name: LocalName) -> Option<&str> {
        let animated = self.animated.iter().flatten().find(|(n, _)| *n == name);
        animated
            .map(|(_, value)| value.as_str())
            .or_else(|| self.attr(name))
    }

    pub fn attr_parsed<T: FromStr>(&self, name: impl PartialEq<LocalName>) -> Option<T> {
        let attr = self.attrs.iter().find(|attr| name == attr.name.local)?;
        attr.value.parse::<T>().ok()
    }

    /// Detects the presence of the attribute, treating *any* value as truthy.
    pub fn has_attr(&self, name: impl PartialEq<LocalName>) -> bool {
        self.attrs.iter().any(|attr| name == attr.name.local)
    }

    pub fn can_be_disabled(&self) -> bool {
        local_names!("button", "input", "select", "textarea").contains(&self.name.local)
    }

    /// acrender: whether this is an HTML element with a custom element's name
    /// (https://html.spec.whatwg.org/#valid-custom-element-name)
    pub fn has_custom_name(&self) -> bool {
        let name = &*self.name.local;
        self.name.ns == ns!(html)
            && name.starts_with(|c: char| c.is_ascii_lowercase())
            && name.contains('-')
            && !matches!(
                name,
                "annotation-xml"
                    | "color-profile"
                    | "font-face"
                    | "font-face-src"
                    | "font-face-uri"
                    | "font-face-format"
                    | "font-face-name"
                    | "missing-glyph"
            )
    }

    /// Whether this element is a link (an `<a>` or `<area>` element with an `href` attribute)
    pub fn is_link(&self) -> bool {
        (self.name.local == local_name!("a") || self.name.local == local_name!("area"))
            && self.has_attr(local_name!("href"))
    }

    /// Sync the visitedness bits of `element_state` with the element's link-ness.
    /// Blitz does not track browsing history, so all links are unvisited.
    ///
    /// acss matches `:link` / `:any-link` / `:visited` from these state bits, so they must be
    /// kept accurate. Must be called whenever the `href` attribute is added or removed.
    pub fn flush_link_state(&mut self) {
        self.element_state
            .remove(ElementState::VISITED_OR_UNVISITED);
        if self.is_link() {
            self.element_state.insert(ElementState::UNVISITED);
        }
    }

    fn is_html(&self, tag: LocalName) -> bool {
        self.name.local == tag && self.name.ns == ns!(html)
    }

    pub(crate) fn is_video(&self) -> bool {
        self.is_html(local_name!("video"))
    }

    /// acrender: whether it shows a picture as an `<img>` does that a single attribute links to: an SVG
    /// `<image>` or `<feImage>`, the poster of a `<video>`, an `<object>` or `<embed>` of a picture
    pub(crate) fn has_linked_picture(&self) -> bool {
        #[cfg(feature = "svg")]
        if self.is_svg_picture() {
            return true;
        }
        self.shows_image || (self.is_video() && self.attr(LocalName::from("poster")).is_some())
    }

    /// acrender: the URL of the picture an `<img>`, an SVG `<image>` or an `<feImage>` shows, of the poster of a
    /// `<video>`, and of the picture an `<object>` or an `<embed>` is
    pub(crate) fn image_source(&self) -> Option<&str> {
        #[cfg(feature = "svg")]
        if self.is_svg_picture() {
            // a fragment is no picture
            return crate::svg::href(self).filter(|link| !link.trim_start().starts_with('#'));
        }
        match &*self.name.local {
            "video" => self.attr(LocalName::from("poster")),
            "object" => self.attr(local_name!("data")),
            _ => self.attr(local_name!("src")),
        }
    }

    /// acrender: whether it is an SVG `<image>` or `<feImage>`
    #[cfg(feature = "svg")]
    pub(crate) fn is_svg_picture(&self) -> bool {
        self.name.ns == markup5ever::ns!(svg) && matches!(&*self.name.local, "image" | "feImage")
    }

    /// acrender: whether it is an `<svg>` that is built and has a box
    pub(crate) fn is_inline_svg(&self) -> bool {
        #[cfg(feature = "svg")]
        return matches!(self.image_data(), Some(ImageData::Svg(svg)) if svg.as_inline().is_some());
        #[cfg(not(feature = "svg"))]
        false
    }

    /// acrender: how many pixels of the picture an `<img>` shows go to a CSS px (`srcset`)
    pub fn image_density(&self) -> f64 {
        self.image_shown.as_ref().map_or(1.0, |shown| shown.density)
    }

    /// acrender: the image that `content` puts in place of what is in the element. An `<img>` shows its own
    /// where that one cannot be had, as in Chrome
    pub(crate) fn content_image(&self) -> Option<&ContentImage> {
        let image = self.content_image.as_deref()?;
        let failed = match image {
            ContentImage::Loaded { resource, .. } => matches!(resource.status, Status::Error),
            ContentImage::Drawn(_) => false,
        };
        (!failed || self.name.local != local_name!("img")).then_some(image)
    }

    /// acrender: the picture that is all that is in the box of the element: the one of `content`, or its own
    /// ([`Self::image_data`]), and how many of its pixels go to a CSS px
    pub fn shown_image(&self) -> Option<(&ImageData, f64)> {
        match self.content_image() {
            Some(ContentImage::Loaded { resource, density }) => Some((&resource.image, *density)),
            Some(ContentImage::Drawn(_)) => None,
            None => Some((self.image_data()?, self.image_density())),
        }
    }

    /// acrender: the gradient or the colour that `content` or `list-style-image` puts in its box
    pub fn drawn_image(&self) -> Option<&acss::values::image::ComputedImage> {
        match self.content_image()? {
            ContentImage::Drawn(image) => Some(image),
            ContentImage::Loaded { .. } => None,
        }
    }

    /// acrender: the CSS images of `kind` it has
    pub(crate) fn image_layers_mut(
        &mut self,
        kind: crate::util::ImageLayerKind,
    ) -> &mut ThinVec<Option<ImageResourceData>> {
        use crate::util::ImageLayerKind;
        match kind {
            ImageLayerKind::Background => &mut self.background_images,
            ImageLayerKind::Mask => &mut self.mask_images,
            ImageLayerKind::Border => &mut self.border_images,
            ImageLayerKind::FirstLine => &mut self.first_line_images,
        }
    }

    pub fn image_data(&self) -> Option<&ImageData> {
        match &self.special_data {
            SpecialElementData::Image(data) => Some(&**data),
            _ => None,
        }
    }

    pub fn image_data_mut(&mut self) -> Option<&mut ImageData> {
        match self.special_data {
            SpecialElementData::Image(ref mut data) => Some(&mut **data),
            _ => None,
        }
    }

    pub fn raster_image_data(&self) -> Option<&RasterImageData> {
        match self.image_data()? {
            ImageData::Raster(data) => Some(data),
            _ => None,
        }
    }

    pub fn raster_image_data_mut(&mut self) -> Option<&mut RasterImageData> {
        match self.image_data_mut()? {
            ImageData::Raster(data) => Some(data),
            _ => None,
        }
    }

    pub fn sub_doc_data(&self) -> Option<&dyn Document> {
        match &self.special_data {
            SpecialElementData::SubDocument(data) => Some(data.as_ref()),
            _ => None,
        }
    }

    pub fn sub_doc_data_mut(&mut self) -> Option<&mut dyn Document> {
        match &mut self.special_data {
            SpecialElementData::SubDocument(data) => Some(data.as_mut()),
            _ => None,
        }
    }

    pub fn text_input_data(&self) -> Option<&TextInputData> {
        match &self.special_data {
            SpecialElementData::TextInput(data) => Some(data),
            _ => None,
        }
    }

    pub fn text_input_data_mut(&mut self) -> Option<&mut TextInputData> {
        match &mut self.special_data {
            SpecialElementData::TextInput(data) => Some(data),
            _ => None,
        }
    }

    pub fn checkbox_input_checked(&self) -> Option<bool> {
        match self.special_data {
            SpecialElementData::CheckboxInput(checked) => Some(checked),
            _ => None,
        }
    }

    pub fn range_input_fraction(&self) -> Option<f64> {
        match self.special_data {
            SpecialElementData::RangeInput(fraction) => Some(fraction),
            _ => None,
        }
    }

    pub fn color_input_value(&self) -> Option<[u8; 3]> {
        match self.special_data {
            SpecialElementData::ColorInput(rgb) => Some(rgb),
            _ => None,
        }
    }

    pub fn checkbox_input_checked_mut(&mut self) -> Option<&mut bool> {
        match self.special_data {
            SpecialElementData::CheckboxInput(ref mut checked) => Some(checked),
            _ => None,
        }
    }

    /// Set the checked state of a checkbox/radio input, keeping the
    /// `ElementState::CHECKED` bit (used for `:checked` selector matching and
    /// invalidation) in sync with the special data.
    /// acrender: a \<select\>'s rows
    pub fn select_data(&self) -> Option<&SelectData> {
        match &self.special_data {
            SpecialElementData::Select(data) => Some(data),
            _ => None,
        }
    }

    pub fn set_checkbox_input_checked(&mut self, checked: bool) {
        if let Some(is_checked) = self.checkbox_input_checked_mut() {
            *is_checked = checked;
        }
        self.element_state.set(ElementState::CHECKED, checked);
    }

    #[cfg(feature = "file-input")]
    pub fn file_data(&self) -> Option<&FileData> {
        match &self.special_data {
            SpecialElementData::FileInput(data) => Some(data),
            _ => None,
        }
    }

    #[cfg(feature = "file-input")]
    pub fn file_data_mut(&mut self) -> Option<&mut FileData> {
        match &mut self.special_data {
            SpecialElementData::FileInput(data) => Some(data),
            _ => None,
        }
    }

    pub fn flush_is_focussable(&mut self) {
        let disabled: bool = self.attr_parsed(local_name!("disabled")).unwrap_or(false);
        let tabindex: Option<i32> = self.attr_parsed(local_name!("tabindex"));
        let contains_sub_document: bool = self.sub_doc_data().is_some();

        self.is_focussable = contains_sub_document
            || (!disabled
                && match tabindex {
                    Some(index) => index >= 0,
                    None => {
                        // Some focusable HTML elements have a default tabindex value of 0 set under the hood by the user agent.
                        // These elements are:
                        //   - <a> or <area> with href attribute
                        //   - <button>, <frame>, <iframe>, <input>, <object>, <select>, <textarea>, and SVG <a> element
                        //   - <summary> element that provides summary for a <details> element.

                        if [local_name!("a"), local_name!("area")].contains(&self.name.local) {
                            self.attr(local_name!("href")).is_some()
                        } else {
                            const DEFAULT_FOCUSSABLE_ELEMENTS: [LocalName; 7] = [
                                local_name!("button"),
                                local_name!("input"),
                                local_name!("select"),
                                local_name!("textarea"),
                                local_name!("frame"),
                                local_name!("iframe"),
                                local_name!("summary"),
                            ];
                            DEFAULT_FOCUSSABLE_ELEMENTS.contains(&self.name.local)
                        }
                    }
                })
    }

    pub fn set_sub_document(&mut self, sub_document: Box<dyn Document>) {
        self.special_data = SpecialElementData::SubDocument(sub_document);
    }

    pub fn remove_sub_document(&mut self) {
        self.special_data = SpecialElementData::None;
    }

    pub fn take_inline_layout(&mut self) -> Option<Box<TextLayout>> {
        std::mem::take(&mut self.inline_layout_data)
    }

    /// acrender: a replaced element or a form control, which a `display` of a table part makes inline
    pub(crate) fn is_never_of_table(&self) -> bool {
        matches!(
            self.name.local,
            local_name!("img")
                | local_name!("input")
                | local_name!("textarea")
                | local_name!("select")
        ) || crate::layout::replaced::is_replaced_element(self)
    }

    /// acrender: what the element's own `contenteditable` says; `None` when it is as its parent
    pub(crate) fn own_editable(&self) -> Option<bool> {
        let value = self.attr(local_name!("contenteditable"))?;
        let is = |keyword| value.eq_ignore_ascii_case(keyword);
        match value.is_empty() || is("true") || is("plaintext-only") {
            true => Some(true),
            false => is("false").then_some(false),
        }
    }

    pub(crate) fn is_button_input(&self) -> bool {
        self.button_input_label().is_some()
    }

    /// acrender: the label a button input shows: its `value`, else a submit or reset button's
    /// default label, as Chrome does
    /// (https://html.spec.whatwg.org/#submit-button-state-(type=submit)); `None` for an element
    /// that is not a button input. The label is there even when empty: the button keeps a line
    /// for it (inline layout)
    pub(crate) fn button_input_label(&self) -> Option<&str> {
        if self.name.local != local_name!("input") {
            return None;
        }
        let kind = self.attr(local_name!("type")).and_then(|t| {
            ["button", "submit", "reset"]
                .into_iter()
                .find(|kind| t.eq_ignore_ascii_case(kind))
        })?;
        Some(match (self.attr(local_name!("value")), kind) {
            (Some(value), _) => value,
            (None, "submit") => "Submit",
            (None, "reset") => "Reset",
            (None, _) => "",
        })
    }

    /// acrender: whether this is an `<input type=image>`, which shows a picture as an `<img>` does
    pub fn is_image_button(&self) -> bool {
        self.name.local == local_name!("input")
            && self.name.ns == ns!(html)
            && self
                .attr(local_name!("type"))
                .is_some_and(|t| t.eq_ignore_ascii_case("image"))
    }

    /// acrender: whether the element is there to show the picture its `src` names
    pub fn is_picture(&self) -> bool {
        self.name.local == local_name!("img") || self.is_image_button()
    }

    /// acrender: whether the element is there to show a picture and has none
    pub(crate) fn is_without_picture(&self) -> bool {
        self.is_picture() && matches!(self.shown_image(), None | Some((ImageData::None, _)))
    }

    /// acrender: whether this is an `<input type=file>`
    pub(crate) fn is_file_input(&self) -> bool {
        cfg!(feature = "file-input")
            && self.name.local == local_name!("input")
            && self
                .attr(local_name!("type"))
                .is_some_and(|t| t.eq_ignore_ascii_case("file"))
    }

    /// acrender: what stands in for the picture of an `<img>` that has none to show and waits for none
    /// (https://html.spec.whatwg.org/#images-3); `None` for every other element
    pub fn missing_image(&self) -> Option<MissingImage<'_>> {
        if !self.is_picture()
            || self.name.ns != ns!(html)
            || matches!(self.special_data, SpecialElementData::Image(_))
            || self.content_image().is_some()
        {
            return None;
        }
        let src = self.attr(local_name!("src"));
        match &self.image_request {
            Some(request) if !request.failed => return None,
            // it is about to ask
            None if src.is_some() => return None,
            None if self.name.local == local_name!("img")
                && self.has_attr(local_name!("srcset")) =>
            {
                return None;
            }
            _ => {}
        }
        // Chrome says what `title` has when there is no `alt`
        let alt = self.attr(local_name!("alt"));
        let mut text = alt.or_else(|| self.attr(local_name!("title")));
        if text.is_none() && self.is_image_button() {
            text = Some(self.attr(local_name!("value")).unwrap_or("Submit"));
        }
        Some(match text.filter(|text| !text.is_empty()) {
            Some(text) => MissingImage::Text(text),
            None if alt.is_none() && src.is_some_and(|src| !src.is_empty()) => MissingImage::Icon,
            None => MissingImage::Nothing,
        })
    }

    /// acrender: the text an `<img>` without a picture is laid out as
    pub(crate) fn image_text(&self) -> Option<&str> {
        match self.missing_image()? {
            MissingImage::Text(text) => Some(text),
            MissingImage::Icon | MissingImage::Nothing => None,
        }
    }

    /// acrender: what an input or an image draws in the box of its `::before` (`before`) or `::after` slot, and
    /// its text. The parts of a control are boxes of the layout only: no node of the tree, so
    /// scripts do not see them (in browsers they are in a user agent shadow tree). A page's own
    /// `::before` / `::after` rules make nothing in these inputs, as in Chrome
    pub(crate) fn input_part(&self, before: bool) -> Option<(InputPart, &str)> {
        if let Some(label) = self.button_input_label() {
            return before.then_some((InputPart::Label, label));
        }
        if let Some(text) = self.image_text() {
            return before.then_some((InputPart::Label, text));
        }
        if !self.is_file_input() {
            return None;
        }
        #[cfg(feature = "file-input")]
        let label = self.file_data().and_then(FileData::shown);
        #[cfg(not(feature = "file-input"))]
        let label = None;
        Some(match before {
            true if self.has_attr(local_name!("multiple")) => {
                (InputPart::FileButton, "Choose Files")
            }
            true => (InputPart::FileButton, "Choose File"),
            false => (InputPart::Label, label.unwrap_or("No file chosen")),
        })
    }

    /// acrender: the text of the button an input draws in itself: a button input's label, or that of
    /// a file input's button. `None` for an element that draws none
    pub fn input_button_text(&self) -> Option<&str> {
        let input = self.name.local == local_name!("input");
        self.input_part(true)
            .filter(|_| input)
            .map(|(_, text)| text)
    }

    /// acrender: whether the boxes of its `::before` and `::after` are its own (`input_part`), which no
    /// rule of the page reaches
    pub fn draws_parts(&self) -> bool {
        self.input_part(true).is_some()
    }

    pub fn is_submit_button(&self) -> bool {
        if self.name.local != local_name!("button") {
            return false;
        }
        let type_attr = self.attr(local_name!("type"));
        let is_submit = type_attr == Some("submit");
        let is_auto_submit = type_attr.is_none()
            && self.attr(LocalName::from("command")).is_none()
            && self.attr(LocalName::from("commandfor")).is_none();
        is_submit || is_auto_submit
    }
}

/// acrender: what stands in for the picture of an `<img>` ([`ElementData::missing_image`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingImage<'a> {
    /// An icon and this text (`alt`)
    Text(&'a str),
    /// An icon alone: nothing says what the image is
    Icon,
    /// Nothing: `alt=""`, or an image that is not to show any
    Nothing,
}

impl MissingImage<'_> {
    /// The width and the height of the icon in CSS px
    pub const ICON: f64 = 16.0;
}

/// acrender: a box an `<input>` draws in itself (`ElementData::input_part`), or an `<img>` its text
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputPart {
    /// Text in the element's own style: a button's label, the name of a file input's file, what an image says
    Label,
    /// The button of a file input, styled by `::file-selector-button`
    FileButton,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RasterImageData {
    /// The width of the image
    pub width: u32,
    /// The height of the image
    pub height: u32,
    /// The raw image data in RGBA8 format
    pub data: Blob<u8>,
    /// acrender: the page may read these pixels (HTML "origin-clean"): false when they came from an opaque
    /// response (see NetHandler::opaque)
    pub origin_clean: bool,
    /// acrender: the same pixels in Display P3 when the image's colour profile holds colours outside
    /// sRGB (`data` has them clipped into sRGB), for hosts with a wide-gamut output
    pub display_p3: Option<Blob<u8>>,
    /// acrender: how to get the pixels as the file has them, of an image its EXIF orientation turned
    pub(crate) turned: Option<Arc<crate::image_color::Turned>>,
    /// acrender: the frames of an image that moves; `data` is the first
    pub(crate) moving: Option<Arc<crate::moving::Moving>>,
}
impl RasterImageData {
    pub fn new(width: u32, height: u32, data: Arc<Vec<u8>>) -> Self {
        Self {
            width,
            height,
            data: Blob::new(data),
            origin_clean: true,
            display_p3: None,
            turned: None,
            moving: None,
        }
    }

    /// acrender: see `display_p3`
    pub fn with_display_p3(mut self, display_p3: Option<Arc<Vec<u8>>>) -> Self {
        self.display_p3 = display_p3.map(|pixels| Blob::new(pixels));
        self
    }
}

#[derive(Debug, Clone)]
pub enum ImageData {
    Raster(RasterImageData),
    #[cfg(feature = "svg")]
    Svg(SvgImageData),
    None,
}

impl ImageData {
    /// acrender: whether the page may read the image's pixels (see RasterImageData::origin_clean)
    pub fn origin_clean(&self) -> bool {
        match self {
            ImageData::Raster(raster) => raster.origin_clean,
            #[cfg(feature = "svg")]
            ImageData::Svg(svg) => svg.origin_clean,
            ImageData::None => true,
        }
    }

    /// acrender: the same image, from a response that was or was not opaque
    pub(crate) fn with_origin_clean(mut self, clean: bool) -> Self {
        match &mut self {
            ImageData::Raster(raster) => raster.origin_clean = clean,
            #[cfg(feature = "svg")]
            ImageData::Svg(svg) => svg.origin_clean = clean,
            ImageData::None => {}
        }
        self
    }
}

/// acrender: what an image is fetched and cached under: its URL and the CORS mode of the request ("" for
/// no-cors, "anonymous" or "use-credentials"), since the same URL fetched in another mode is another
/// response, one the page may read or not
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ImageKey {
    pub url: String,
    pub cors: &'static str,
}

impl ImageKey {
    pub fn new(url: impl Into<String>, cors: &'static str) -> Self {
        Self {
            url: url.into(),
            cors,
        }
    }

    /// acrender: the CORS mode an element's `crossorigin` attribute asks for
    pub fn cors_of(attribute: Option<&str>) -> &'static str {
        match attribute {
            None => "",
            Some(mode) if mode.eq_ignore_ascii_case("use-credentials") => "use-credentials",
            Some(_) => "anonymous",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Ok,
    Error,
    Loading,
}

#[derive(Debug, Clone)]
pub struct ImageResourceData {
    /// The url of the background image
    pub url: std::sync::Arc<Url>,
    /// The loading status of the background image
    pub status: Status,
    /// The image data
    pub image: ImageData,
}

/// acrender: see [`ElementData::content_image`]
#[derive(Debug, Clone)]
pub(crate) enum ContentImage {
    Loaded {
        resource: ImageResourceData,
        /// how many of its pixels go to a CSS px
        density: f64,
    },
    /// A gradient or a colour, which has no size of its own
    Drawn(acss::values::image::ComputedImage),
}

impl ImageResourceData {
    pub fn new(url: std::sync::Arc<Url>) -> Self {
        Self {
            url,
            status: Status::Loading,
            image: ImageData::None,
        }
    }
}

impl std::fmt::Debug for SpecialElementData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpecialElementData::SubDocument(_) => f.write_str("NodeSpecificData::SubDocument"),
            SpecialElementData::Stylesheet => f.write_str("NodeSpecificData::Stylesheet"),
            SpecialElementData::Image(data) => match **data {
                ImageData::Raster(_) => f.write_str("NodeSpecificData::Image(Raster)"),
                #[cfg(feature = "svg")]
                ImageData::Svg(_) => f.write_str("NodeSpecificData::Image(Svg)"),
                ImageData::None => f.write_str("NodeSpecificData::Image(None)"),
            },
            SpecialElementData::TableRoot(_) => f.write_str("NodeSpecificData::TableRoot"),
            SpecialElementData::TextInput(_) => f.write_str("NodeSpecificData::TextInput"),
            SpecialElementData::CheckboxInput(_) => f.write_str("NodeSpecificData::CheckboxInput"),
            SpecialElementData::RangeInput(_) => f.write_str("NodeSpecificData::RangeInput"),
            SpecialElementData::FieldText => f.write_str("NodeSpecificData::FieldText"),
            SpecialElementData::ColorInput(_) => f.write_str("NodeSpecificData::ColorInput"),
            SpecialElementData::Select(_) => f.write_str("NodeSpecificData::Select"),
            #[cfg(feature = "file-input")]
            SpecialElementData::FileInput(_) => f.write_str("NodeSpecificData::FileInput"),
            SpecialElementData::None => f.write_str("NodeSpecificData::None"),
        }
    }
}

/// acrender: the strut of a list item, worked out for its outside marker (see `layout::list`)
#[derive(Clone, Debug)]
pub(crate) struct MarkerStrut {
    pub style: std::sync::Arc<acss::ComputedStyle>,
    pub scale: f32,
    pub font_generation: u64,
    /// The baseline below the line's top and its height (CSS px)
    pub line: (f32, f32),
}

/// A list item's marker, see `layout::list`
#[derive(Clone)]
pub struct ListItemLayout {
    pub marker: Marker,
    pub position: ListItemLayoutPosition,
    /// acrender: whose style it is drawn in: the box of the item's `::marker` or the item itself
    pub node: NodeId,
}

#[derive(Debug, PartialEq, Clone)]
pub enum Marker {
    /// acrender: a bullet or a triangle, drawn as a shape
    Symbol(MarkerSymbol),
    String(String),
    /// acrender: an image, the item's marker box (`Node::marker`), and the gap (device px) that sets
    /// it off from the item's content
    Image {
        gap: f32,
    },
}

/// acrender: a marker that is a shape, sized by its font as Blink's are: in whole device pixels
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct MarkerSymbol {
    pub shape: MarkerShape,
    /// The ascent of its first font and its font size, in device px
    pub ascent: f32,
    pub em: f32,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum MarkerShape {
    Disc,
    Circle,
    Square,
    /// The triangle of a disclosure, by the side it points to
    Triangle(Pointing),
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Pointing {
    Left,
    Right,
    Up,
    Down,
}

impl MarkerSymbol {
    /// Two thirds of the ascent, which bullets are measured with
    fn offset(&self) -> f32 {
        (self.ascent.round() * 2.0 / 3.0).floor()
    }

    fn is_bullet(&self) -> bool {
        !matches!(self.shape, MarkerShape::Triangle(_))
    }

    /// How wide and high it is (device px)
    pub fn size(&self) -> f32 {
        match self.is_bullet() {
            true => ((self.offset() + 1.0) / 2.0).floor(),
            false => self.em * 0.66,
        }
    }

    /// Where its top is from the baseline (device px)
    pub fn top(&self) -> f32 {
        let ascent = self.ascent.round();
        match self.is_bullet() {
            true => (3.0 * (ascent - self.offset()) / 2.0).floor() - ascent,
            false => -self.size(),
        }
    }

    /// The room an inside marker takes in the line (device px)
    pub(crate) fn advance(&self) -> f32 {
        match self.is_bullet() {
            true => self.size() + 1.0 + self.em,
            false => self.em * 0.86,
        }
    }

    /// How far an outside marker's near side is from the item (device px)
    pub(crate) fn gap(&self) -> f32 {
        match self.is_bullet() {
            true => self.offset() + 7.0 - self.size(),
            false => 8.0,
        }
    }
}

//Value depends on list-style-position, determining whether a seperate layout is created for it
#[derive(Clone)]
pub enum ListItemLayoutPosition {
    Inside,
    /// The marker's line: that of a symbol or an image holds a space
    Outside(Box<parley::Layout<TextBrush>>),
}

impl std::fmt::Debug for ListItemLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ListItemLayout - marker {:?}", self.marker)
    }
}

#[cfg(feature = "file-input")]
pub use crate::node::file_input::FileData;

#[cfg(test)]
mod tests {
    use super::TextInputData;
    use parley::{FontContext, LayoutContext};

    /// Build a [`TextInputData`] with the given text laid out at scale 1.0.
    fn make_input(is_multiline: bool, text: &str) -> TextInputData {
        let mut font_ctx = FontContext::new();
        let mut layout_ctx = LayoutContext::new();
        let mut data = TextInputData::new(is_multiline);
        data.editor.set_scale(1.0);
        data.editor.set_text(text);
        data.editor
            .driver(&mut font_ctx, &mut layout_ctx)
            .refresh_layout();
        data
    }

    #[test]
    fn short_text_does_not_scroll() {
        let mut data = make_input(false, "hi");
        // A wide content box that comfortably fits the text.
        data.clamp_scroll_offset(1000.0, 100.0);
        assert_eq!(data.scroll_offset, 0.0);
    }

    #[test]
    fn single_line_scrolls_to_follow_caret() {
        let text = "the quick brown fox jumps over the lazy dog repeatedly and at length";
        let mut data = make_input(false, text);
        let content_box_width = 40.0;
        let content_box_height = 20.0;

        // Caret at the end of a string that overflows a narrow input should scroll right.
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .move_to_text_end();
        data.clamp_scroll_offset(content_box_width, content_box_height);

        let layout_width = data.editor.try_layout().unwrap().full_width();
        if layout_width > content_box_width {
            assert!(
                data.scroll_offset > 0.0,
                "expected horizontal scroll for overflowing single-line input"
            );
            // The caret must be within the visible region after scrolling.
            let caret = data.editor.cursor_geometry(1.5).unwrap();
            assert!(caret.x1 as f32 <= data.scroll_offset + content_box_width + 0.5);
            assert!(caret.x0 as f32 >= data.scroll_offset - 0.5);
        }

        // Moving the caret back to the start should reset the scroll offset.
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .move_to_text_start();
        data.clamp_scroll_offset(content_box_width, content_box_height);
        assert_eq!(data.scroll_offset, 0.0);
    }

    #[test]
    fn multiline_scrolls_vertically_not_horizontally() {
        let text = (0..40)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut data = make_input(true, &text);
        // Constrain the width so wrapping is well-defined.
        data.editor.set_width(Some(200.0));
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .refresh_layout();

        let content_box_width = 200.0;
        let content_box_height = 30.0;

        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .move_to_text_end();
        data.clamp_scroll_offset(content_box_width, content_box_height);

        let layout_height = data.editor.try_layout().unwrap().height();
        if layout_height > content_box_height {
            assert!(
                data.scroll_offset > 0.0,
                "expected vertical scroll for overflowing multi-line input"
            );
        }
    }

    #[test]
    fn scroll_by_clamps_and_bubbles() {
        let text = (0..40)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut data = make_input(true, &text);
        data.editor.set_width(Some(200.0));
        data.editor
            .driver(&mut FontContext::new(), &mut LayoutContext::new())
            .refresh_layout();

        let content_box_width = 200.0;
        let content_box_height = 30.0;
        let max = data.max_scroll_offset(content_box_width, content_box_height);
        assert!(max > 0.0, "test text should overflow the content box");

        // Scrolling up (positive delta decreases offset) while already at the top is a no-op and
        // the whole delta bubbles.
        assert_eq!(data.scroll_offset, 0.0);
        let bubbled = data.scroll_by(15.0, content_box_width, content_box_height);
        assert_eq!(data.scroll_offset, 0.0);
        assert_eq!(bubbled, 15.0);

        // Scrolling down moves the offset and consumes the delta.
        let bubbled = data.scroll_by(-10.0, content_box_width, content_box_height);
        assert_eq!(data.scroll_offset, 10.0);
        assert_eq!(bubbled, 0.0);

        // Scrolling past the end clamps to the maximum and bubbles the remainder. Starting at
        // offset 10 with max headroom of `max - 10`, a delta of `-(max + 100)` consumes
        // `max - 10` and bubbles the rest (`-110`).
        let bubbled = data.scroll_by(-(max + 100.0), content_box_width, content_box_height);
        assert_eq!(data.scroll_offset, max);
        assert!((bubbled - (-110.0)).abs() < 1e-3);
    }

    #[test]
    fn single_line_does_not_scroll_when_text_fits() {
        let mut data = make_input(false, "hi");
        // Wide content box; nothing to scroll, so all delta bubbles.
        let bubbled = data.scroll_by(-50.0, 1000.0, 100.0);
        assert_eq!(data.scroll_offset, 0.0);
        assert_eq!(bubbled, -50.0);
    }
}
