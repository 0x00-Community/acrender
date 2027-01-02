//! The core DOM abstraction in Blitz
//!
//! This crate implements a flexible headless DOM ([`BaseDocument`]), which is designed to emebedded in and "driven" by external code. Most users will want
//! to use a wrapper:
//!
//!  - [`HtmlDocument`](https://docs.rs/blitz-html/latest/blitz_html/struct.HtmlDocument.html) from the [blitz-html](https://docs.rs/blitz-html) crate.
//!    Allows you to parse HTML (or XHTML) into a Blitz [`BaseDocument`], and can be combined with a markdown-to-html converter like [comrak](https://docs.rs/comrak)
//!    or [pulldown-cmark](https://docs.rs/pulldown-cmark) to render/process markdown.
//!  - [`DioxusDocument`](https://docs.rs/dioxus-native/latest/dioxus_native/struct.DioxusDocument.html) from the [dioxus-native](https://docs.rs/dioxus-native) crate.
//!    Combines a [`BaseDocument`] with a Dioxus `VirtualDom` to enable dynamic rendering and event handling.
//!
//! It includes: A DOM tree respresentation, CSS parsing and resolution, layout and event handling. Additional functionality is available in
//! separate crates, including html parsing ([blitz-html](https://docs.rs/blitz-html)), networking ([blitz-net](https://docs.rs/blitz-html)),
//! rendering ([blitz-paint](https://docs.rs/blitz-paint)) and windowing ([blitz-shell](https://docs.rs/blitz-shell)).
//!
//! Most of the functionality in this crates is provided through the  struct.
//!
//! `blitz-dom` has a native Rust API that is designed for higher-level abstractions to be built on top (although it can also be used directly).
//!
//! The goal behind this crate is that any implementor can interact with the DOM and render it out using any renderer
//! they want.
//!

#![allow(clippy::collapsible_if)]

// TODO: Document features
// ## Feature flags
//  - `default`: Enables the features listed below.
//  - `tracing`: Enables tracing support.

pub const DEFAULT_CSS: &str = include_str!("../assets/default.css");

/// The DOM implementation.
///
/// This is the primary entry point for this crate.
mod document;

/// The nodes themsleves, and their data.
pub mod node;

/// acrender: calls `f`, on more stack when the thread has little left. For the walks that go a call
/// deep for each element: a page can nest elements deeper than a thread's stack holds frames.
#[inline]
pub fn with_stack<R>(f: impl FnOnce() -> R) -> R {
    /// More than one element takes, with the text it shapes
    const LEAST: usize = 256 << 10;
    const MORE: usize = 4 << 20;
    stacker::maybe_grow(LEAST, MORE, f)
}

mod acss_sync; // acrender
mod adopted; // acrender
mod animation_events; // acrender
mod base;
mod base_select; // acrender
mod canvas_text; // acrender
mod config;
mod content_visibility; // acrender
mod control_parts; // acrender
/// CSSOM stylesheet access (`document.styleSheets`, `CSSStyleSheet`, `CSSRule`)
mod cssom;
mod details; // acrender
mod device; // acrender
mod font_file;
mod font_matching;
mod font_metrics;
mod font_palette;
pub mod fonts;
mod generated; // acrender
pub mod image_request;
mod srcset; // acrender
pub mod traits; // acrender // acrender
pub use web_fonts::{DeclaredFontFace, FaceState, font_face_descriptor};
mod acss_to_kurbo; // acrender
mod acss_to_parley; // acrender
mod along; // acrender
pub mod blend; // acrender
pub mod css_paths; // acrender
pub mod css_values; // acrender
mod framed; // acrender
pub mod gradient; // acrender
mod highlights; // acrender
mod hints; // acrender
mod html;
/// Loading of `<iframe>` elements into sub-documents.
mod iframe;
mod image_color; // acrender
mod image_file; // acrender
mod image_map; // acrender
/// Integration of taffy and the DOM.
mod layout;
pub mod maps; // acrender
mod moving; // acrender
mod mutator;
pub mod object_fit; // acrender
mod page_language; // acrender
mod page_referrer; // acrender
mod page_schemes; // acrender
mod preload; // acrender
mod query_selector;
mod quotes; // acrender
pub mod ramp; // acrender
mod resolve;
/// Computation of resolved CSS property values (`getComputedStyle()`)
mod resolved_style;
mod script_animations; // acrender
/// Scrolling of nodes and the viewport, and scroll animations.
mod scrolling;
mod selection;
mod shadow; // acrender
mod sheets; // acrender
mod small_caps; // acrender
mod styled_bars; // acrender
#[cfg(feature = "svg")]
pub mod svg; // acrender
#[cfg(test)]
mod test_html; // acrender
pub mod traversal;
/// Versioned storage for the nodes of the DOM tree.
mod tree;

mod url;

pub mod view_transition; // acrender

pub use cssom::{CssRuleInfo, CssomError, RuleField};
pub use query_selector::InvalidSelector; // acrender
pub use resolved_style::{css_property_is_supported, resolved_style_property_names};

pub mod net;
pub use image_color::{WideRaster, decode_raster, take_wide_rasters}; // acrender
pub use image_file::{BrokenImage, ImageFacts, ImageFile}; // acrender
mod text_fonts;
pub mod util;
mod web_fonts;

pub use crate::framed::FrameOwner; // acrender
pub use crate::layout::collapsed_borders::{CollapsedBorders, CollapsedEdge, CollapsedRun}; // acrender
pub use crate::layout::display::{Display as BoxDisplay, DisplayInside, DisplayOutside}; // acrender
pub use crate::layout::gaps::{GapRule, draws_gap_rules, value_of_gap}; // acrender
pub use crate::layout::ink::{draws_outline, text_outsets}; // acrender
pub use crate::layout::math::{Glyphs as MathGlyphs, Ink as MathInk}; // acrender
pub use crate::layout::multicol::{Columns, Part}; // acrender
pub use crate::layout::paint_tree::{
    HoistedPaintChild, LayerClip, StackingContext, hoisted_child_position,
};
pub use crate::layout::replaced::IntrinsicSizes;
pub use crate::layout::select::{parse_non_negative_integer, select_mode}; // acrender
pub use crate::layout::table::{TableCell, TableContext}; // acrender
pub use crate::layout::taffy_style::has_both_sides; // acrender
pub use crate::layout::text_transform::{full_size_kana, full_width, security_mask};
#[cfg(feature = "writing-mode")]
pub use crate::layout::writing_mode::physical_overflow;
pub use crate::page_language::content_language; // acrender // acrender

pub use crate::traits::node_id::NodeId;
// Re-export taffy: it is part of blitz-dom's public API (e.g. `Node::style`,
// `Node::final_layout`)
pub use ::acss::{container_conditions, media_queries, property_names}; // acrender
pub use acss_sync::InlineEdit; // acrender
pub use acss_sync::StandaloneStyle; // acrender
pub use acss_sync::acss_audit_totals; // acrender
pub use animation_events::{AnimationEvent, AnimationEventKind}; // acrender
pub use canvas_text::{CanvasFont, CanvasLine, CanvasTextShaper, FilterValue, FontValue}; // acrender
pub use config::{DocumentConfig, MediaType, Printing};
pub use control_parts::{FieldButton, Slider}; // acrender
pub use document::{
    BaseDocument, BoundingRect, DocGuard, DocGuardMut, Document, MemoryStats, PlainDocument,
};
pub use fonts::{BULLET_FONT, decode_font_bytes, seed_text_fallbacks, system_font_ctx}; // acrender
pub use highlights::{TextCaret, TextHighlight}; // acrender
pub use markup5ever::{
    LocalName, Namespace, NamespaceStaticSet, Prefix, PrefixStaticSet, QualName, local_name,
    namespace_prefix, namespace_url, ns,
};
pub use mutator::DocumentMutator;
pub use node::{Attribute, DocumentData, ElementData, Node, NodeData, TextNodeData};
pub use parley::FontContext;
pub use script_animations::{
    AnimationInfo, AnimationKind, AnimationTarget, Composite, EffectTiming, KeyframeValues,
    Playback, ScrollDrive, ScrollProgress, ScrollTimeline, TimelineName, TimingChange, ease,
    parse_easing,
}; // acrender
pub use scrolling::{
    MarkerGroup, ScrollBehavior, ScrollContainer, ScrollLogicalPosition, ScrollStep, SnapChange,
};
pub use sheets::{UserAgentStyles, UserAgentStylesheet}; // acrender
pub use styled_bars::{BarPart, ResizerLook, StyledBars}; // acrender
pub use tree::NodeTree;

/// Convert a Blitz [`NodeId`] into a [`taffy::NodeId`] (which wraps a `u64`).
#[inline]
pub fn taffy_node_id(id: NodeId) -> taffy::NodeId {
    taffy::NodeId::from(id.as_u64())
}

/// Convert a [`taffy::NodeId`] produced by [`taffy_node_id`] back into a Blitz [`NodeId`].
#[inline]
pub fn dom_node_id(id: taffy::NodeId) -> NodeId {
    NodeId::from_u64(u64::from(id))
}
pub use html::{DummyHtmlParserProvider, HtmlParserProvider};
pub use layout::space::{Homography, Plane, Space, clip_polygon};
pub use node::ElementState; // acrender
pub use util::Point;

// acrender: embedders read layout types (e.g. `taffy::Position`) from the same taffy as the document
pub use taffy;

// acrender: embedders take acss and Parley from here, not by naming their versions, so the types are the document's
pub use {acss, parley};

/// Convenience builder for the one-font case: produces a [`FontContext`] with
/// system-font discovery disabled and the supplied font registered as the
/// fallback for every generic family. The standard setup for WASM, where
/// browsers don't expose system fonts. WOFF/WOFF2 inputs are decoded
/// automatically.
pub fn build_single_font_ctx(font_data: &[u8]) -> FontContext {
    use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};
    use std::sync::Arc;

    let mut ctx = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        }),
    };
    let decoded = decode_font_bytes(font_data).into_owned();
    let registered = ctx
        .collection
        .register_fonts(Blob::new(Arc::new(decoded) as _), None);
    let family_ids: Vec<_> = registered.iter().map(|(id, _)| *id).collect();
    for generic in [
        GenericFamily::SansSerif,
        GenericFamily::Serif,
        GenericFamily::Monospace,
        GenericFamily::SystemUi,
    ] {
        ctx.collection
            .append_generic_families(generic, family_ids.iter().copied());
    }
    ctx
}
