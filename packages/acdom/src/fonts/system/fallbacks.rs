//! The fallbacks fontique only caches under a script's default key, and on Apple platforms the
//! system's cascade list

use icu_properties::props::Script as IcuScript;
use icu_properties::{CodePointMapData, PropertyNamesShort};
use parley::FontContext;
use parley::fontique::{Collection, FallbackKey, Script};

/// Resolves the default fallback (no locale) of every script in `text` that does not have one yet,
/// before the text is laid out (see [`TextScripts`] for text in pieces).
///
/// Parley asks fontique for the fallback of each text segment by (script, locale). fontique only
/// tracks some locales per script (`zh` for Han, `ar` for Arabic ...); an untracked pair, such as
/// Latin under the `zh-Hans` default language, is looked up under the script's default key, but the
/// answer the system gives for it is never stored there, so every segment asked the system again
/// (CoreText `CTFontCreateForString`, fontconfig `FcFontMatch`): ~3 µs per Latin text node on macOS.
/// Once the default key holds an answer (possibly empty: the system has no font for the script),
/// untracked pairs read it. On Apple platforms the answer also ends in the system's cascade list
/// (see `cascade`), so it has to be there before the text is shaped.
pub fn seed_fallbacks(collection: &mut Collection, text: &str) {
    let mut scripts = TextScripts::default();
    scripts.add(text);
    scripts.seed(collection);
}

/// Readies the fallbacks of `text`'s scripts before it is laid out with `font_ctx` (a context of
/// [`system_font_ctx`](super::system_font_ctx)): on macOS a character no font of the text has is then found in the
/// system's cascade list, as in Chrome. For text shaped outside documents (window titles, menus).
pub fn seed_text_fallbacks(font_ctx: &mut FontContext, text: &str) {
    seed_fallbacks(&mut font_ctx.collection, text);
}

/// The scripts (other than Common, Inherited and Latin's ASCII) of text about to be laid out, read
/// piece by piece while the font context is not at hand, then seeded ([`seed_fallbacks`])
#[derive(Default)]
pub struct TextScripts {
    scripts: smallvec::SmallVec<[IcuScript; 4]>,
    /// A character of script Common or Inherited that is not ASCII (a symbol): its run reads the
    /// key of the script around it, or Common's
    symbols: bool,
    /// A character of no script (private use, unassigned): its run reads the key of the script
    /// around it, Common's or Unknown's
    unknown: bool,
}

impl TextScripts {
    pub fn add(&mut self, text: &str) {
        if text.is_ascii() {
            return;
        }
        let scripts = CodePointMapData::<IcuScript>::new();
        let mut last = IcuScript::Common;
        for c in text.chars().filter(|c| !c.is_ascii()) {
            let script = scripts.get(c);
            match script {
                IcuScript::Common | IcuScript::Inherited => {
                    self.symbols = true;
                    continue;
                }
                IcuScript::Unknown => {
                    self.unknown = true;
                    continue;
                }
                _ if script == last || self.scripts.contains(&script) => continue,
                _ => {}
            }
            last = script;
            self.scripts.push(script);
        }
    }

    pub fn seed(&self, collection: &mut Collection) {
        for &script in &self.scripts {
            let Some(name) = PropertyNamesShort::<IcuScript>::new().get(script) else {
                continue;
            };
            let Ok(tag) = <[u8; 4]>::try_from(name.as_bytes()) else {
                continue;
            };
            let script = Script::from_bytes(tag);
            seed_script(collection, script);
            #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
            cascade::seed_key(collection, FallbackKey::new(script, None), None);
        }
        // the keys a run of symbols or of no script reads besides those of the scripts above:
        // Latin's (in ASCII text), Common's, Unknown's
        #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
        {
            let symbols = [*b"Latn", *b"Zyyy"]
                .into_iter()
                .filter(|_| self.symbols || self.unknown);
            let unknown = [*b"Zzzz"].into_iter().filter(|_| self.unknown);
            for tag in symbols.chain(unknown) {
                let key = FallbackKey::new(Script::from_bytes(tag), None);
                cascade::seed_key(collection, key, None);
            }
        }
    }
}

pub(crate) fn seed_script(collection: &mut Collection, script: Script) {
    let key = FallbackKey::new(script, None);
    if collection.fallback_families(key).next().is_none() {
        collection.set_fallbacks(key, std::iter::empty());
    }
}

/// Gives the fallback keys `language` has of its own (Japanese or Korean Han, Persian Arabic …: the
/// ones that are not a script's default key) the system's cascade list for the language. A
/// document calls it for its default language and each `lang` attribute it meets, and canvas text
/// for its language, before text in the language is laid out. A language that only reads the
/// scripts' default keys (`en`, `zh-Hans` …) has nothing to give. Only on Apple platforms.
pub fn seed_language(collection: &mut Collection, language: &str) {
    #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
    cascade::seed_language(collection, language);
    #[cfg(not(all(target_vendor = "apple", feature = "system-fonts")))]
    let _ = (collection, language);
}

/// The font of the system whose emoji are larger than its size says ([`emoji_size`])
pub(crate) const EMOJI: Option<&str> =
    match cfg!(all(target_vendor = "apple", feature = "system-fonts")) {
        true => Some("Apple Color Emoji"),
        false => None,
    };

/// The size (device px) Core Text has [`EMOJI`] in for text of `size`: small ones are a quarter larger, down
/// to as large as the text from 24px on. Each is a whole number of pixels wide
pub(crate) const fn emoji_size(size: f32) -> f32 {
    if size <= 16.0 {
        size * 1.25
    } else if size < 24.0 {
        size / 2.0 + 12.0
    } else {
        size
    }
}

/// Whether [`symbol_families`] knows better than the cascade list which font the symbols of `text` are drawn with
pub(crate) fn has_symbols(text: &str) -> bool {
    cfg!(all(target_vendor = "apple", feature = "system-fonts"))
        && !text.is_ascii()
        && text.contains(is_symbol)
}

/// The sign of a currency, a letterlike symbol, an arrow, a mathematical or technical sign, a shape, a dingbat …
pub(crate) const fn is_symbol(c: char) -> bool {
    matches!(c, '\u{20a0}'..='\u{20cf}' | '\u{2100}'..='\u{2bff}')
}

/// The families the characters `missing` of a run of text are drawn with, which its fonts, of which the
/// first is `base`, do not have. As in Chrome: Core Text picks a font for the first of them, which draws
/// all it has, then one for the first of those left. (One order of the cascade list does not do for
/// symbols: many are in a number of its fonts, and Core Text picks another one for each)
#[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
use picked::ems_of;
#[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
pub(crate) use picked::symbol_families;

/// The ascent and descent of a font of one of [`symbol_families`] at `size`, in whole pixels
pub(crate) fn height_of(family: &str, size: f32) -> Option<(f32, f32)> {
    let (ascent, descent) = ems_of(family)?;
    let ascent = super::whole_ascent_of(family, size).unwrap_or_else(|| (ascent * size).round());
    Some((ascent, (descent * size).round()))
}

/// The same in ems, as the font has them
#[cfg(not(all(target_vendor = "apple", feature = "system-fonts")))]
fn ems_of(_family: &str) -> Option<(f32, f32)> {
    None
}

#[cfg(not(all(target_vendor = "apple", feature = "system-fonts")))]
pub(crate) fn symbol_families(
    _base: &str,
    _language: Option<&str>,
    missing: &[char],
) -> std::sync::Arc<[Option<&'static str>]> {
    missing.iter().map(|_| None).collect()
}

#[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
mod picked {
    use crate::maps::HashMap;
    use std::ptr::null;
    use std::sync::{Arc, LazyLock, Mutex, PoisonError};

    use objc2_core_foundation::{CFRange, CFRetained, CFString};
    use objc2_core_text::{CTFont, CTFontUIFontType};

    type Families = Arc<[Option<&'static str>]>;
    type Known = HashMap<(Box<str>, String), Families>;

    /// By the family, the language and the characters
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);
    /// More than are kept
    const MOST_KNOWN: usize = 512;

    /// The names of families met with what [`ems_of`] tells: there are no more than there are fonts
    static NAMES: LazyLock<Mutex<HashMap<&'static str, (f32, f32)>>> =
        LazyLock::new(Mutex::default);

    /// The size the fonts are looked for in, which makes no difference (from 24px on, see `emoji_size`)
    const SIZE: f64 = 64.0;

    pub(crate) fn symbol_families(
        base: &str,
        language: Option<&str>,
        missing: &[char],
    ) -> Families {
        let asked: String = missing.iter().collect();
        let key = (
            format!("{base}\n{}", language.unwrap_or_default()).into(),
            asked,
        );
        if let Some(known) = lock(&KNOWN).get(&key) {
            return known.clone();
        }
        let found = pick(base, language, missing);
        let mut known = lock(&KNOWN);
        if known.len() >= MOST_KNOWN {
            known.clear();
        }
        known.insert(key, found.clone());
        found
    }

    fn lock<T>(of: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        of.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pick(base: &str, language: Option<&str>, missing: &[char]) -> Families {
        let language = language.filter(|l| !l.is_empty()).map(CFString::from_str);
        let of_system = || {
            // SAFETY: a font of the system's
            unsafe { CTFont::new_ui_font_for_language(CTFontUIFontType::System, SIZE, None) }
        };
        let named = || {
            // SAFETY: a font by name, with no transform
            unsafe { CTFont::with_name(&CFString::from_str(base), SIZE, null()) }
        };
        let base = match base.starts_with('.') {
            true => of_system().unwrap_or_else(named),
            false => named(),
        };
        let substitute = |font: &CTFont, c: char| -> CFRetained<CTFont> {
            let text = CFString::from_str(c.encode_utf8(&mut [0; 4]));
            let range = CFRange::new(0, c.len_utf16() as isize);
            // SAFETY: the range is that of the whole string
            unsafe { font.for_string_with_language(&text, range, language.as_deref()) }
        };
        // SAFETY: a font has a name
        let name = |font: &CTFont| unsafe { font.post_script_name() }.to_string();
        let mut out: Vec<Option<&'static str>> = vec![None; missing.len()];
        let mut left: Vec<usize> = (0..missing.len()).collect();
        while let Some(&first) = left.first() {
            let font = substitute(&base, missing[first]);
            let family = keep(&font);
            let own = name(&font);
            left.retain(|&at| {
                // (a font is its own substitute for what it has)
                let has = at == first || name(&substitute(&font, missing[at])) == own;
                if has {
                    out[at] = Some(family);
                }
                !has
            });
        }
        out.into()
    }

    fn keep(font: &CTFont) -> &'static str {
        // SAFETY: a font has a family
        let name = unsafe { font.family_name() }.to_string();
        let mut names = lock(&NAMES);
        if let Some((known, _)) = names.get_key_value(&*name) {
            return known;
        }
        // SAFETY: a font has metrics
        let height = unsafe { (font.ascent() / SIZE, font.descent() / SIZE) };
        let kept: &'static str = Box::leak(name.into());
        names.insert(kept, (height.0 as f32, height.1 as f32));
        kept
    }

    pub(super) fn ems_of(family: &str) -> Option<(f32, f32)> {
        if let Some(known) = lock(&NAMES).get(family) {
            return Some(*known);
        }
        // SAFETY: a font by name, with no transform
        let font = unsafe { CTFont::with_name(&CFString::from_str(family), SIZE, null()) };
        let family = keep(&font);
        lock(&NAMES).get(family).copied()
    }
}

/// The system's cascade list: the fonts Core Text (and so Chrome and Safari) falls back through,
/// for a language, once the page's fonts and the script's font lack a character.
///
/// Parley looks for a character the page's font stack lacks in the fallback families of the run's
/// (script, language) key, and fontique answers a key with the one font the system picks for the
/// script (`CTFontCreateForString` on a sample of it). A symbol of script Common, such as ⌘ ⌥ ✓ ☀
/// in Latin text, is in neither the stack nor Helvetica, so it was drawn as the missing-glyph box;
/// Chrome draws it with Apple Symbols or Menlo, fonts later in the cascade list.
///
/// A key's families become the system's font for the script followed by the cascade list's
/// families (`CTFontCopyDefaultCascadeListForLanguages` of Helvetica, Chrome's `sans-serif`),
/// without repeats. Parley takes the first font that covers a cluster, so text the stack or the
/// script's font covers keeps its font. A key gets its list before text that reads it is laid out:
/// the default keys of text's scripts, and of Latin and Common (the scripts a run of symbols gets),
/// when text that is not all ASCII is about to be laid out ([`TextScripts`]), and a language's own
/// keys when a document meets the language ([`seed_language`]). Not every script up front: asking
/// the system for a script it has no font for takes ~4.5 ms the first time, ~130 ms for all of
/// them; the cascade list itself ~4 ms, once per process.
#[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
mod cascade {
    use crate::maps::HashMap;
    use std::collections::VecDeque;
    use std::sync::{Arc, LazyLock, Mutex, OnceLock};

    use icu_properties::props::Script as IcuScript;
    use icu_properties::{CodePointMapData, PropertyNamesShort};
    use objc2_core_foundation::{CFArray, CFRetained, CFString};
    use objc2_core_text::{CTFont, CTFontDescriptor, kCTFontFamilyNameAttribute};
    use parley::fontique::{Collection, FallbackKey, FamilyId, Language, Script};

    /// A cascade list's families: the template's ids for them, with their names
    type List = Arc<[(FamilyId, Box<str>)]>;

    /// The cascade list for a key's locale, as the template's collection names its families (a
    /// page's `@font-face` of the same name cannot take their place). The locale is fontique's
    /// canonical one (`ja`, `zh-TW` …; the default keys' list, for the user's languages, is apart),
    /// so there is at most one list for each locale fontique tracks, whatever `lang` a page uses.
    static LISTS: LazyLock<Mutex<HashMap<Box<str>, List>>> = LazyLock::new(Default::default);

    /// The cascade list of the default keys (for the user's languages)
    static DEFAULT_LIST: OnceLock<List> = OnceLock::new();

    /// A language's fallback keys that are not a script's default key
    type OwnKeys = Arc<[FallbackKey]>;

    /// The own keys of the last few languages met: a page's `lang` values repeat, and the cache
    /// stays small whatever they are
    static RECENT: LazyLock<Mutex<Recent>> = LazyLock::new(Default::default);
    type Recent = VecDeque<(Box<str>, OwnKeys)>;
    const RECENT_LANGUAGES: usize = 16;
    /// The longest language tag kept in [`RECENT`] (RFC 5646 asks for at least 35 characters)
    const LONGEST_TAG: usize = 35;

    pub(super) fn seed_language(collection: &mut Collection, language: &str) {
        for &key in own_keys(language).iter() {
            seed_key(collection, key, key.locale_str());
        }
    }

    fn own_keys(language: &str) -> OwnKeys {
        let keep = language.len() <= LONGEST_TAG;
        if keep
            && let Some((_, keys)) = RECENT
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .find(|(known, _)| **known == *language)
        {
            return keys.clone();
        }
        let keys: OwnKeys = match Language::parse(language) {
            Ok(parsed) => scripts()
                .iter()
                .map(|&script| FallbackKey::new(script, Some(&parsed)))
                .filter(|key| key.is_tracked() && !key.is_default())
                .collect(),
            Err(_) => Arc::new([]),
        };
        if keep {
            let mut recent = RECENT.lock().unwrap_or_else(|p| p.into_inner());
            recent.push_front((language.into(), keys.clone()));
            recent.truncate(RECENT_LANGUAGES);
        }
        keys
    }

    /// Every script a character of Unicode has (Common and Inherited too)
    fn scripts() -> &'static [Script] {
        static SCRIPTS: LazyLock<Vec<Script>> = LazyLock::new(|| {
            let names = PropertyNamesShort::<IcuScript>::new();
            let mut scripts: Vec<Script> = Vec::new();
            for range in CodePointMapData::<IcuScript>::new().iter_ranges() {
                let Some(tag) = names
                    .get(range.value)
                    .and_then(|name| <[u8; 4]>::try_from(name.as_bytes()).ok())
                else {
                    continue;
                };
                let script = Script::from_bytes(tag);
                if !scripts.contains(&script) {
                    scripts.push(script);
                }
            }
            scripts
        });
        &SCRIPTS
    }

    /// The key's families (the system's font for the script, asked now if it was not yet, as the
    /// template files the family now: see `members`) followed by those of the cascade list for
    /// `locale` (the key's), without repeats. Only the list's families that are the template's
    /// are added, so a collection made apart from the template (with no system fonts, or its own
    /// ids) is left as it was. A key that ends in the list's last family has been given it
    /// already.
    pub(super) fn seed_key(collection: &mut Collection, key: FallbackKey, locale: Option<&str>) {
        let list = list(locale);
        let Some((last, _)) = list.last() else {
            return;
        };
        if collection.fallback_families(key).last() == Some(*last) {
            return;
        }
        let fallbacks: Vec<FamilyId> = collection.fallback_families(key).collect();
        let mut families: Vec<FamilyId> = Vec::with_capacity(fallbacks.len());
        for &id in &fallbacks {
            let id = super::super::members::installed(id);
            if !families.contains(&id) {
                families.push(id);
            }
        }
        for (id, name) in list.iter() {
            if !families.contains(id) && collection.family_name(*id) == Some(&**name) {
                families.push(*id);
            }
        }
        if families != fallbacks {
            collection.set_fallbacks(key, families.into_iter());
        }
    }

    /// How many cascade lists the process holds
    #[cfg(test)]
    pub(super) fn lists() -> usize {
        LISTS.lock().unwrap_or_else(|p| p.into_inner()).len() + DEFAULT_LIST.get().map_or(0, |_| 1)
    }

    /// The cascade list for `locale`, read once per process (the default keys' without a lock:
    /// text that is not all ASCII asks for it before every layout)
    fn list(locale: Option<&str>) -> List {
        let Some(locale) = locale else {
            return DEFAULT_LIST.get_or_init(|| read_list(None)).clone();
        };
        if let Some(list) = LISTS.lock().unwrap_or_else(|p| p.into_inner()).get(locale) {
            return list.clone();
        }
        let list = read_list(Some(locale));
        LISTS
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(locale.into())
            .or_insert(list)
            .clone()
    }

    /// The cascade list for `locale`, its family names resolved by the template's collection
    /// (never called while the template is locked: documents only clone it)
    fn read_list(locale: Option<&str>) -> List {
        let names = cascade_names(locale);
        let mut template = crate::fonts::system::TEMPLATE
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let collection = &mut template.collection;
        let mut list: Vec<(FamilyId, Box<str>)> = Vec::new();
        for name in names {
            if let Some(id) = collection.family_id(&name)
                && !list.iter().any(|(known, _)| *known == id)
            {
                let name = collection.family_name(id).unwrap_or(&name).into();
                list.push((id, name));
            }
        }
        list.into()
    }

    /// The family names of Core Text's cascade list for Helvetica in `language`
    fn cascade_names(language: Option<&str>) -> Vec<String> {
        let languages =
            language.map(|l| CFArray::<CFString>::from_retained_objects(&[CFString::from_str(l)]));
        // SAFETY: a font by name, with no transform
        let base =
            unsafe { CTFont::with_name(&CFString::from_str("Helvetica"), 0.0, std::ptr::null()) };
        // SAFETY: the language list holds CFStrings
        let Some(list) = (unsafe {
            base.default_cascade_list_for_languages(languages.as_deref().map(|a| a.as_opaque()))
        }) else {
            return Vec::new();
        };
        // SAFETY: the cascade list holds font descriptors
        let list: CFRetained<CFArray<CTFontDescriptor>> =
            unsafe { CFRetained::cast_unchecked(list) };
        let mut names = Vec::new();
        for index in 0..list.len() {
            let Some(descriptor) = list.get(index) else {
                continue;
            };
            // SAFETY: the family name attribute is a CFString
            let Some(name) = (unsafe { descriptor.attribute(kCTFontFamilyNameAttribute) }) else {
                continue;
            };
            if let Ok(name) = name.downcast::<CFString>() {
                names.push(name.to_string());
            }
        }
        names
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use parley::fontique::{Blob, CollectionOptions};

    use super::*;
    #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
    use crate::fonts::system::system_font_ctx;

    /// Each script's default key ends in the cascade list; a language with keys of its own
    /// (Japanese Han) gets them when a document meets it, and the script's font stays first
    #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
    #[test]
    fn keys_fall_back_through_the_cascade_list() {
        let mut ctx = system_font_ctx();
        let collection = &mut ctx.collection;
        let symbols = collection
            .family_id("Apple Symbols")
            .expect("macOS has Apple Symbols");
        // the system's own answer, from a collection the cascade never touched
        let mut unseeded = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: true,
        });
        // the template has none of it: text that is not all ASCII seeds its scripts' keys, and
        // Latin's and Common's
        let latin = FallbackKey::new(Script::from_bytes(*b"Latn"), None);
        assert!(!collection.fallback_families(latin).any(|id| id == symbols));
        seed_fallbacks(collection, "⌘ 日本 مرحبا Привет สวัสดี");
        for tag in [*b"Latn", *b"Zyyy", *b"Hani", *b"Arab", *b"Cyrl", *b"Thai"] {
            let key = FallbackKey::new(Script::from_bytes(tag), None);
            let families: Vec<_> = collection.fallback_families(key).collect();
            let name = std::str::from_utf8(&tag).unwrap();
            assert!(families.contains(&symbols), "{name}");
            // family ids are per scan: compare names
            let script_font = unseeded.fallback_families(key).next();
            if let Some(script_font) = script_font.and_then(|id| unseeded.family_name(id)) {
                assert_eq!(
                    collection.family_name(families[0]),
                    Some(script_font),
                    "{name}: the script's font stays first"
                );
            }
        }
        let ja = parley::fontique::Language::parse("ja").unwrap();
        let han_ja = FallbackKey::new(Script::from_bytes(*b"Hani"), Some(&ja));
        assert!(han_ja.is_tracked() && !han_ja.is_default());
        let script_font = collection.fallback_families(han_ja).next();
        seed_language(collection, "ja");
        let families: Vec<_> = collection.fallback_families(han_ja).collect();
        assert!(families.contains(&symbols));
        assert_eq!(
            families.first().copied(),
            script_font,
            "the script's font stays first"
        );
        let count = families.len();
        seed_language(collection, "ja");
        assert_eq!(
            collection.fallback_families(han_ja).count(),
            count,
            "seeding twice adds nothing"
        );
    }

    /// `lang` comes from the page: any number of distinct values keeps one cascade list per locale
    /// fontique tracks, and the language cache small
    #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
    #[test]
    fn page_languages_do_not_grow_the_caches() {
        let mut ctx = system_font_ctx();
        // the lists these languages read, and the default keys' (other tests ask for it too)
        seed_fallbacks(&mut ctx.collection, "⌘");
        seed_language(&mut ctx.collection, "ja");
        seed_language(&mut ctx.collection, "ko");
        let lists = cascade::lists();
        for n in 0..2000 {
            seed_language(&mut ctx.collection, &format!("ja-x-p{n}"));
            seed_language(&mut ctx.collection, &format!("ko-KR-x-q{n}"));
            seed_language(&mut ctx.collection, &format!("en-x-r{n}"));
        }
        seed_language(&mut ctx.collection, &"ja-".repeat(10_000));
        // (tests that run beside this one may read a few)
        assert!(
            cascade::lists() < lists + 100,
            "{lists} {}",
            cascade::lists()
        );
    }

    #[test]
    fn untracked_locales_read_the_seeded_default() {
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        let latin = Script::from_bytes(*b"Latn");
        let zh = parley::fontique::Language::parse("zh-Hans").ok();
        assert!(
            collection
                .fallback_families(FallbackKey::new(latin, zh.as_ref()))
                .next()
                .is_none()
        );
        seed_fallbacks(&mut collection, "héllo");
        let key = FallbackKey::new(latin, None);
        assert!(!FallbackKey::new(latin, zh.as_ref()).is_tracked());
        assert_eq!(collection.fallback_families(key).count(), 0);
        let family = collection
            .register_fonts(
                Blob::new(Arc::new(crate::fonts::system::BULLET_FONT) as _),
                None,
            )
            .first()
            .map(|(id, _)| *id)
            .unwrap();
        collection.set_fallbacks(key, std::iter::once(family));
        assert_eq!(
            collection
                .fallback_families(FallbackKey::new(latin, zh.as_ref()))
                .collect::<Vec<_>>(),
            vec![family]
        );
    }
}
