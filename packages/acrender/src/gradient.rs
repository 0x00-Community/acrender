//! acrender: CSS gradients as they are painted
mod tile;
pub(crate) use acdom::gradient::{to_peniko_gradient, uniform};
pub(crate) use tile::{ends_between_pixels, repeated};
