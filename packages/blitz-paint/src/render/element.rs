//! acrender: the painter split by job (moved out of render.rs unchanged): `tree` walks the elements,
//! `content` draws what is inside a box, `svg_image` draws SVG images, `glass`
//! reads the system glass a backdrop layer carries
mod content;
mod glass;
#[cfg(feature = "svg")]
pub(super) mod svg_image;
mod tree;
