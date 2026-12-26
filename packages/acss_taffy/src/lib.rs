//! Conversion of ACSS computed styles to Taffy layout styles.
//!
//! [`TaffyAcssStyle`] implements Taffy's lazy style traits over an acss
//! [`ComputedStyle`](acss::ComputedStyle); [`to_taffy_style`] builds an eager [`taffy::Style`].
//! `calc()` lengths are handed to Taffy as handles to the acss value and resolved by
//! [`resolve_calc_value`] when resolving lengths during layout.

mod frame;
mod wrapper;
pub use frame::Frame;
#[cfg(feature = "grid")]
pub use wrapper::{AutoTracks, LineNames, Repetition, TemplateTracks, Tracks};
pub use wrapper::{ContentLimits, LegendBand, RootBox, StyleFlags, TaffyAcssStyle};

pub mod convert;
#[doc(inline)]
pub use convert::{
    CalcHandles, Ident, Used, is_acss_calc, resolve_calc_value, to_taffy_style, to_taffy_style_in,
};
