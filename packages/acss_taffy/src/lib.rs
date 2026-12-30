//! Conversion of ACSS computed styles to Taffy layout styles.
//!
//! [`TaffyAcssStyle`] implements Taffy's lazy style traits over an acss
//! [`ComputedStyle`](acss::ComputedStyle); [`to_taffy_style`] builds an eager [`taffy::Style`].
//! `calc()` lengths are handed to Taffy as handles to the acss value and resolved by
//! [`resolve_calc_value`] when resolving lengths during layout.

mod frame;
mod level;
#[cfg(feature = "grid")]
mod subgrid;
#[cfg(feature = "grid")]
mod turned;
mod wrapper;
pub use frame::Frame;
pub use level::{LevelSide, level_by_last};
#[cfg(feature = "grid")]
pub use subgrid::{BorrowedTracks, GridPart, add_names, is_subgrid, span_of_names};
#[cfg(feature = "grid")]
pub use turned::{TurnedTracks, turned_name};
#[cfg(feature = "grid")]
pub use wrapper::Mirror;
#[cfg(feature = "grid")]
pub use wrapper::{AutoTracks, LineNames, Repetition, TemplateTracks, Tracks};
pub use wrapper::{ContentLimits, LegendBand, RootBox, StyleFlags, TaffyAcssStyle};

pub mod convert;
#[doc(inline)]
pub use convert::{
    CalcHandles, Ident, Used, in_layout_units, is_acss_calc, percent_of, resolve_calc_value,
    to_taffy_style, to_taffy_style_in,
};
