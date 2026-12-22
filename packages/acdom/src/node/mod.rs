#![allow(clippy::module_inception)]

mod attributes;
mod baseline; // acrender
mod element;
mod gauge; // acrender
mod hanging; // acrender
mod inline_edge; // acrender
mod node;
pub(crate) mod scrollbar;
mod select; // acrender
mod serialize;
#[cfg(feature = "svg")]
mod simple_svg;
mod state; // acrender
#[cfg(feature = "svg")]
mod svg;
#[cfg(feature = "svg")]
pub(crate) mod svg_image_css; // acrender
mod text;

pub use attributes::{Attribute, Attributes};
pub(crate) use baseline::shifts_off_baseline; // acrender
pub use baseline::{BaselineChains, BaselinePlace}; // acrender
pub(crate) use element::MarkerStrut; // acrender
pub use element::{
    DocumentData, ElementData, ImageData, ImageKey, ImageResourceData, LayoutData, ListItemLayout,
    ListItemLayoutPosition, Marker, RasterImageData, SpecialElementData, SpecialElementType,
    Status,
};
pub use gauge::{Gauge, GaugeRegion}; // acrender
pub use hanging::{hanging_white_space, is_taken_out, outside_hanging}; // acrender
pub use inline_edge::InlineEdge;
pub use node::*;
pub use scrollbar::{ScrollbarColor, ScrollbarRef, ScrollbarWidth};
pub use select::{SelectData, SelectInset, SelectItem, SelectItemKind, SelectPicker};
#[cfg(feature = "svg")]
pub(crate) use serialize::{SVG_BOX_ID, SVG_FOREIGN_ID, SVG_HIT_ID, SvgMark}; // acrender
#[cfg(feature = "svg")]
pub use simple_svg::{Rgba, SimpleOp, SimpleSvg};
pub use state::ElementState; // acrender
#[cfg(feature = "svg")]
pub(crate) use svg::content_size; // acrender
#[cfg(feature = "svg")]
pub use svg::{ForeignObject, NativeSvg, SvgFit, SvgHits, SvgImageData, SvgIntrinsicDimensions};
#[cfg(feature = "svg")]
pub(crate) use svg::{
    external_images, external_uses, inline_external_images, inline_external_uses,
    missing_local_refs,
};
pub(crate) use text::LinePiece;
#[cfg(test)]
pub(crate) use text::shift_work;
pub use text::{SpanLayers, TextBrush, TextInputData, TextLayout};
