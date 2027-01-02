#![allow(clippy::module_inception)]

mod attributes;
mod baseline; // acrender
mod directions; // acrender
mod element;
mod field_line; // acrender
#[cfg(feature = "file-input")]
mod file_input; // acrender
mod gauge; // acrender
mod hanging; // acrender
mod hit; // acrender
mod inline_edge; // acrender
mod line_space; // acrender
mod node;
mod overflow_clip; // acrender
mod resizer; // acrender
pub(crate) mod scrollbar;
mod select; // acrender
mod serialize;
mod shape; // acrender
mod state; // acrender
#[cfg(feature = "svg")]
mod svg;
mod text;
mod text_range; // acrender

// acrender
pub use crate::layout::inline::{
    CloneSide, Clones, CutLine, Emphasis, EmphasisMark, InSquare, Kept, Rubies, SoftHyphens,
    Upright, repeats_edges, stands_on_middles, takes_mark,
};
pub use attributes::{Attribute, Attributes};
pub(crate) use baseline::shifts_off_baseline; // acrender
pub use baseline::{BaselineChains, BaselinePlace}; // acrender
pub use directions::{caret_by_paragraph, is_between_directions, sides_of_characters}; // acrender
pub(crate) use element::{ContentImage, InputPart, MarkerStrut}; // acrender
pub use element::{
    DocumentData, ElementData, ImageData, ImageKey, ImageResourceData, LayoutData, ListItemLayout,
    ListItemLayoutPosition, Marker, MarkerShape, MarkerSymbol, MissingImage, Pointing,
    RasterImageData, SpecialElementData, SpecialElementType, Status,
};
pub use field_line::InField; // acrender
pub(crate) use gauge::parse_float; // acrender
pub use gauge::{Gauge, GaugeRegion}; // acrender
pub(crate) use hanging::white_space_before_edges; // acrender
pub use hanging::{character_at, hanging_white_space, is_taken_out, outside_hanging}; // acrender
pub(crate) use hit::{HitWalk, OverContent, pointer_events}; // acrender
pub use inline_edge::InlineEdge;
pub use line_space::{LineSpace, shift_in_lines}; // acrender
pub(crate) use line_space::{flow_shift, line_shift, line_sides, page_sides}; // acrender
pub use node::*;
pub use overflow_clip::{OverflowClip, grown_radii}; // acrender
pub use resizer::ResizableAxes; // acrender
pub(crate) use resizer::ResizerHit; // acrender
pub use scrollbar::{ScrollbarColor, ScrollbarRef, ScrollbarWidth};
pub use select::{SelectData, SelectInset, SelectItem, SelectItemKind, SelectPicker, SelectRows};
pub use shape::ClipFrame; // acrender
pub use state::ElementState; // acrender
#[cfg(feature = "svg")]
pub(crate) use svg::content_size; // acrender
#[cfg(feature = "svg")]
pub use svg::{InlineSvg, SvgContent, SvgHits, SvgImageData, SvgIntrinsicDimensions};
pub(crate) use text::is_right_side;
#[cfg(test)]
pub(crate) use text::shift_work;
pub use text::{EllipsisMark, SpanLayers, TextBrush, TextInputData, TextLayout};
pub(crate) use text::{LinePiece, NOWHERE, SpanStart};
pub use text_range::{caret_beside, line_break_place, space_advance, text_range_geometry}; // acrender
