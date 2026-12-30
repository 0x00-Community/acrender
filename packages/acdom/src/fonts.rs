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
pub(crate) use system::{
    EMOJI, emoji_size, has_symbols, height_of, is_installed, is_symbol, make_way_for_page_faces,
    symbol_families, whole_ascent,
};

/// Names the families of text of that style as they are for its size on a screen of `scale`
pub(crate) fn for_scale<B: parley::Brush>(
    style: &mut parley::TextStyle<'static, 'static, B>,
    scale: f32,
) {
    let none = parley::FontFamily::List(Vec::new().into());
    let families = std::mem::replace(&mut style.font_family, none);
    style.font_family = families_for(families, style.font_size * scale);
}

/// `families` for text whose font is `size` device pixels large
pub(crate) fn families_for(
    families: parley::FontFamily<'static>,
    size: f32,
) -> parley::FontFamily<'static> {
    match families {
        parley::FontFamily::List(families) => {
            parley::FontFamily::List(system::sized(families.into_owned(), size).into())
        }
        families => families,
    }
}
