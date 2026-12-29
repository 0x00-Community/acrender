//! acrender: the fonts of the system and those of pages

pub(crate) mod synthetic;
mod system;
mod upright;

pub use synthetic::Synthetic;
pub use upright::UprightFont;

pub use system::{
    BULLET_FONT, TextScripts, decode_font_bytes, seed_fallbacks, seed_language,
    seed_text_fallbacks, system_font_ctx,
};
pub(crate) use system::{is_installed, make_way_for_page_faces};
