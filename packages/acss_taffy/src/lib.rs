//! acrender: conversion from acss computed styles to Taffy styles, the acss counterpart of
//! `stylo_taffy` (acss `docs/host-interface.md`, 「阶段 6」).
//!
//! [`TaffyAcssStyle`] implements Taffy's lazy style traits over an acss
//! [`ComputedStyle`](acss::ComputedStyle); [`to_taffy_style`] builds an eager [`taffy::Style`].
//! `calc()` lengths are handed to Taffy as handles to the acss value and resolved by
//! [`resolve_calc_value`]. In blitz-dom this is only read by the acss shadow mode's layout judge
//! for now; layout still reads Stylo through `stylo_taffy`.

mod frame;
mod wrapper;
pub use frame::Frame;
#[cfg(feature = "grid")]
pub use wrapper::{AutoTracks, LineNames, Repetition, TemplateTracks, Tracks};
pub use wrapper::{LegendBand, StyleFlags, TaffyAcssStyle};

pub mod convert;
#[doc(inline)]
pub use convert::{CalcHandles, Ident, Used, is_acss_calc, resolve_calc_value, to_taffy_style, to_taffy_style_in};
