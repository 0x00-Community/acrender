//! The system fonts text is laid out with, away from any document: the font context documents
//! and other text (window titles, menus, an input method's panels) start from, made once per
//! process, the script fallbacks fontique only caches under a script's default key, the system's
//! cascade list a character no other font has falls back through, and font bytes decoding.

use std::borrow::Cow;
use std::sync::{Arc, LazyLock, Mutex};

use parley::FontContext;
use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, Script, SourceCache};

#[cfg(all(target_os = "macos", feature = "system-fonts"))]
mod ascents;
mod fallbacks;
#[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
mod members;

use fallbacks::seed_script;
pub(crate) use fallbacks::{EMOJI, emoji_size, has_symbols, height_of, is_symbol, symbol_families};
pub use fallbacks::{TextScripts, seed_fallbacks, seed_language, seed_text_fallbacks};
#[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
pub(crate) use members::{is_installed, make_way_for_page_faces};

#[cfg(all(target_os = "macos", feature = "system-fonts"))]
pub(crate) use ascents::{sized, whole_ascent, whole_ascent_of};

/// The font list markers are drawn with, registered in every context
pub const BULLET_FONT: &[u8] = include_bytes!("../../assets/Mozilla_Bullet.ttf");

/// The font context every document clones: the system fonts are scanned once (a `Collection` with
/// system fonts scans them when it is made, ~25 ms and a few MB on macOS; its clones share the scan
/// and the font data loaded through the shared `SourceCache`), on Apple platforms a family's faces
/// that tie are filed in Core Text's order (see `members`), the list bullet font is registered,
/// and Latin's default fallback is resolved.
static TEMPLATE: LazyLock<Mutex<FontContext>> = LazyLock::new(|| {
    let mut font_ctx = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: cfg!(all(feature = "system-fonts", not(target_arch = "wasm32"))),
        }),
    };
    #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
    members::order_tied_faces(&mut font_ctx.collection);
    font_ctx
        .collection
        .register_fonts(Blob::new(Arc::new(BULLET_FONT) as _), None);
    seed_script(&mut font_ctx.collection, Script::from_bytes(*b"Latn"));
    prefer_browser_generics(&mut font_ctx.collection);
    Mutex::new(font_ctx)
});

/// The families a browser on this system draws a generic family with, where fontique's own
/// defaults differ: on macOS Chrome draws `monospace` with Menlo, fontique with Courier.
/// The browser's family goes first, fontique's stay behind it as fallbacks.
const BROWSER_GENERICS: &[(GenericFamily, &str)] = if cfg!(target_os = "macos") {
    &[(GenericFamily::Monospace, "Menlo")]
} else {
    &[]
};

fn prefer_browser_generics(collection: &mut Collection) {
    for &(generic, name) in BROWSER_GENERICS {
        let Some(preferred) = collection.family_id(name) else {
            continue;
        };
        let rest: Vec<_> = collection
            .generic_families(generic)
            .filter(|&id| id != preferred)
            .collect();
        collection.set_generic_families(generic, std::iter::once(preferred).chain(rest));
    }
}

/// Makes way in `collection` for a page's faces of `family`: only the faces of families filed
/// again on Apple platforms (see `members`) need it
#[cfg(not(all(target_vendor = "apple", feature = "system-fonts")))]
pub(crate) fn make_way_for_page_faces(_collection: &mut Collection, _family: &str) {}

/// The families for text whose font is `size` device pixels large: on macOS some have other
/// ascents for some sizes (see `ascents`)
#[cfg(not(all(target_os = "macos", feature = "system-fonts")))]
pub(crate) fn sized(
    families: Vec<parley::FontFamilyName<'static>>,
    _size: f32,
) -> Vec<parley::FontFamilyName<'static>> {
    families
}

/// The ascent of a font whose ascent depends on its size in this way
#[cfg(not(all(target_os = "macos", feature = "system-fonts")))]
pub(crate) fn whole_ascent(_file: u64, _size: f32) -> Option<f32> {
    None
}

/// The same by the name of the family
#[cfg(not(all(target_os = "macos", feature = "system-fonts")))]
pub(crate) fn whole_ascent_of(_family: &str, _size: f32) -> Option<f32> {
    None
}

/// Whether `font` is an installed one, and none a page brought
#[cfg(not(all(target_vendor = "apple", feature = "system-fonts")))]
pub(crate) fn is_installed(font: &parley::fontique::FontInfo) -> bool {
    matches!(font.source().kind(), parley::fontique::SourceKind::Path(_))
}

/// A font context with the system fonts, cheap to make: a clone of one made once per process.
/// Fonts registered on it (`@font-face`) stay in it.
pub fn system_font_ctx() -> FontContext {
    match TEMPLATE.lock() {
        Ok(template) => template.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

/// Decode raw font bytes, decompressing WOFF/WOFF2 if the `woff` feature is enabled.
/// Returns the original slice unchanged for TTF/OTF input, and also on decompression
/// failure. With the `woff` feature disabled, all input passes through unchanged.
pub fn decode_font_bytes(bytes: &[u8]) -> Cow<'_, [u8]> {
    if bytes.len() < 4 {
        return Cow::Borrowed(bytes);
    }
    match &bytes[0..4] {
        #[cfg(feature = "woff")]
        b"wOFF" => wuff::decompress_woff1(bytes)
            .map(Cow::Owned)
            .unwrap_or_else(|_| {
                #[cfg(feature = "tracing")]
                tracing::warn!("Failed to decompress woff1 font");
                Cow::Borrowed(bytes)
            }),
        #[cfg(feature = "woff")]
        b"wOF2" => wuff::decompress_woff2(bytes)
            .map(Cow::Owned)
            .unwrap_or_else(|_| {
                #[cfg(feature = "tracing")]
                tracing::warn!("Failed to decompress woff2 font");
                Cow::Borrowed(bytes)
            }),
        _ => Cow::Borrowed(bytes),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn monospace_is_menlo_on_macos_as_in_chrome() {
        let mut ctx = system_font_ctx();
        let first = ctx
            .collection
            .generic_families(GenericFamily::Monospace)
            .next();
        let name = first.and_then(|id| ctx.collection.family_name(id).map(str::to_owned));
        assert_eq!(name.as_deref(), Some("Menlo"));
        assert!(
            ctx.collection
                .generic_families(GenericFamily::Monospace)
                .count()
                > 1
        );
    }
}
