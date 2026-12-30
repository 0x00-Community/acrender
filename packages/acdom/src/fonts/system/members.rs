//! The face a family is drawn with when several of its faces, from different files, have the same
//! width, style and weight: on Apple platforms, the one Core Text lists first among the family's
//! members, the face Chrome and Safari draw.
//!
//! fontique files a family's faces in the order its macOS scan meets their files, and it gathers
//! the files in a hash set, so that order changes from one process to the next. A query that finds
//! several faces matching equally well takes the first that has a glyph. `Hoefler Text Ornaments`
//! (in its own file) is a face of family Hoefler Text with the regular face's attributes, and in
//! every other process `flow` in Hoefler Text was drawn `flo` in ornaments and `w` (which the
//! ornaments lack) in the regular face. Apple Braille's five dot styles and Osaka's monospaced face
//! tie the same way.
//!
//! Each family with such a tie is filed again, its files in Core Text's order for the family's
//! members (those Core Text does not list after the others, by file name). fontique cannot reorder
//! a system family, so the files are loaded as fonts of the collection's own: that makes a family
//! of the same name that a lookup by name finds before the system's, with every face it had. A
//! family is only filed again when its files hold no other family's faces and loading them makes
//! exactly the family it was, so no other family changes.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use objc2_core_foundation::{CFArray, CFDictionary, CFRetained, CFString, CFURL, CFURLPathStyle};
use objc2_core_text::{CTFontDescriptor, kCTFontFamilyNameAttribute, kCTFontURLAttribute};
use parley::fontique::{
    Collection, CollectionOptions, FamilyId, FamilyInfo, FontInfo, GenericFamily, SourceId,
    SourceKind,
};

/// The families filed again: the system's id of each, and the id it has now
static MOVED: OnceLock<Box<[(FamilyId, FamilyId)]>> = OnceLock::new();

/// The changed files of `ascents`
#[cfg(target_os = "macos")]
static TALLER: OnceLock<Box<[SourceId]>> = OnceLock::new();

/// Files again, in Core Text's order, each family of `collection` (which has only the system's
/// fonts) whose faces from different files tie, and points the generic families at the families
/// as they are now. Once per process (the font context template's).
pub(super) fn order_tied_faces(collection: &mut Collection) {
    let mut moved = Vec::new();
    for tied in tied_families(collection) {
        let files = in_member_order(&tied.name, tied.files);
        if !loads_as(&files, &tied.name, tied.faces) {
            log::warn!(
                "fonts: the faces of {} that tie are left in the scan's order",
                tied.name
            );
            continue;
        }
        collection.load_fonts_from_paths(files.iter().rev());
        match collection.family_id(&tied.name) {
            Some(id) if id != tied.id => moved.push((tied.id, id)),
            _ => log::warn!("fonts: {} was not filed again", tied.name),
        }
    }
    #[cfg(target_os = "macos")]
    raise_ascents(collection, &mut moved);
    for &generic in GenericFamily::all() {
        let families: Vec<FamilyId> = collection.generic_families(generic).collect();
        if families.iter().any(|&id| ordered(&moved, id) != id) {
            let families: Vec<FamilyId> = families.iter().map(|&id| ordered(&moved, id)).collect();
            collection.set_generic_families(generic, families.into_iter());
        }
    }
    let _ = MOVED.set(moved.into());
}

/// Files again the families whose ascent a browser raises (see `ascents`)
#[cfg(target_os = "macos")]
fn raise_ascents(collection: &mut Collection, moved: &mut Vec<(FamilyId, FamilyId)>) {
    use super::ascents;
    let mut taller = Vec::new();
    let mut noted = Vec::new();
    for family_of in &ascents::TALLER {
        let name = family_of.name;
        let Some(family) = collection.family_by_name(name) else {
            continue;
        };
        let mut files: Vec<Arc<Path>> = Vec::new();
        for font in family.fonts() {
            if let SourceKind::Path(path) = font.source().kind()
                && !files.contains(path)
            {
                files.push(path.clone());
            }
        }
        if !loads_as(&files, name, family.fonts().len()) {
            log::warn!("fonts: the ascent of {name} is left as it is");
            continue;
        }
        for (source, file) in ascents::register(collection, &files, family_of) {
            taller.push(source);
            noted.push((file, family_of));
        }
        match collection.family_id(name) {
            Some(id) if id != family.id() => moved.push((family.id(), id)),
            _ => log::warn!("fonts: {name} was not filed again"),
        }
    }
    ascents::note(noted);
    let _ = TALLER.set(taller.into());
}

/// Whether `font` is an installed one, and none a page brought
pub(crate) fn is_installed(font: &FontInfo) -> bool {
    #[cfg(target_os = "macos")]
    if (TALLER.get()).is_some_and(|taller| taller.contains(&font.source().id())) {
        return true;
    }
    matches!(font.source().kind(), SourceKind::Path(_))
}

/// The id family `id` (one of the system's) has in the font context template's collection: its
/// own, unless its faces were filed again
pub(crate) fn installed(id: FamilyId) -> FamilyId {
    ordered(MOVED.get().map_or(&[], |moved| moved), id)
}

fn ordered(moved: &[(FamilyId, FamilyId)], id: FamilyId) -> FamilyId {
    moved
        .iter()
        .find(|(system, _)| *system == id)
        .map_or(id, |&(_, now)| now)
}

/// Makes way in `collection` for a page's faces of `family` (`@font-face`, `FontFace`): a family a
/// page names hides the installed family of the name, and the faces of one filed again would
/// otherwise stay in it beside the page's
pub(crate) fn make_way_for_page_faces(collection: &mut Collection, family: &str) {
    let Some(id) = collection.family_id(family) else {
        return;
    };
    let filed_again = MOVED
        .get()
        .is_some_and(|moved| moved.iter().any(|&(_, now)| now == id));
    if !filed_again {
        return;
    }
    take_out_installed(collection, id);
    // (those of other ascents)
    #[cfg(target_os = "macos")]
    for taller in &super::ascents::TALLER {
        if taller.name.eq_ignore_ascii_case(family) {
            for name in taller.names().skip(1) {
                if let Some(id) = collection.family_id(&name) {
                    take_out_installed(collection, id);
                }
            }
        }
    }
}

fn take_out_installed(collection: &mut Collection, id: FamilyId) {
    let Some(info) = collection.family(id) else {
        return;
    };
    let installed: Vec<_> = info
        .fonts()
        .iter()
        .filter(|font| is_installed(font))
        .map(|font| (font.width(), font.style(), font.weight()))
        .collect();
    for (width, style, weight) in installed {
        collection.unregister_font(id, width, style, weight);
    }
}

/// A family whose faces from different files tie
struct Tied {
    id: FamilyId,
    name: String,
    files: Vec<Arc<Path>>,
    faces: usize,
}

/// The families of `collection` whose faces from different files tie and whose files hold no
/// other family's faces
fn tied_families(collection: &Collection) -> Vec<Tied> {
    let mut probe = collection.clone();
    let ids: Vec<FamilyId> = probe.family_ids().collect();
    let mut faces_in_file: HashMap<SourceId, usize> = HashMap::new();
    let mut tied = Vec::new();
    for id in ids {
        let Some(family) = probe.family(id) else {
            continue;
        };
        for font in family.fonts() {
            *faces_in_file.entry(font.source().id()).or_default() += 1;
        }
        if ties_across_files(family.fonts()) {
            tied.push(family);
        }
    }
    tied.into_iter()
        .filter_map(|family| {
            let mut files: Vec<(SourceId, Arc<Path>, usize)> = Vec::new();
            for font in family.fonts() {
                let SourceKind::Path(path) = font.source().kind() else {
                    return None;
                };
                match files.iter_mut().find(|(id, ..)| *id == font.source().id()) {
                    Some((.., faces)) => *faces += 1,
                    None => files.push((font.source().id(), path.clone(), 1)),
                }
            }
            let alone = files
                .iter()
                .all(|(id, _, faces)| faces_in_file.get(id) == Some(faces));
            alone.then(|| Tied {
                id: family.id(),
                name: family.name().to_owned(),
                faces: family.fonts().len(),
                files: files.into_iter().map(|(_, path, _)| path).collect(),
            })
        })
        .collect()
}

fn ties_across_files(fonts: &[FontInfo]) -> bool {
    fonts.iter().enumerate().any(|(i, a)| {
        fonts[i + 1..].iter().any(|b| {
            a.source().id() != b.source().id()
                && (a.width(), a.style(), a.weight()) == (b.width(), b.style(), b.weight())
        })
    })
}

/// `files` in the order Core Text lists the members of `family` (by each file's first member),
/// those it does not list after the others, by file name, then by path (copies of one file)
fn in_member_order(family: &str, mut files: Vec<Arc<Path>>) -> Vec<Arc<Path>> {
    let members = member_files(family);
    files.sort_by(|a, b| {
        let rank = |file: &Path| {
            members
                .iter()
                .position(|member| **member == *file)
                .unwrap_or(usize::MAX)
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.file_name().cmp(&b.file_name()))
            .then_with(|| a.cmp(b))
    });
    files
}

/// The files of the members of `family`, in the order Core Text lists them (the order Chrome
/// matches a family's faces in), one entry per member
fn member_files(family: &str) -> Vec<Box<Path>> {
    let name = CFString::from_str(family);
    // SAFETY: the family name attribute is a CFString
    let attributes = unsafe {
        CFDictionary::<CFString, CFString>::from_slices(&[kCTFontFamilyNameAttribute], &[&*name])
    };
    // SAFETY: the dictionary holds CFString keys and values, as Core Text reads them
    let descriptor = unsafe { CTFontDescriptor::with_attributes(attributes.as_opaque()) };
    // SAFETY: no mandatory attributes
    let Some(members) = (unsafe { descriptor.matching_font_descriptors(None) }) else {
        return Vec::new();
    };
    // SAFETY: the matching descriptors are font descriptors
    let members: CFRetained<CFArray<CTFontDescriptor>> =
        unsafe { CFRetained::cast_unchecked(members) };
    let mut files = Vec::new();
    for index in 0..members.len() {
        let Some(member) = members.get(index) else {
            continue;
        };
        // SAFETY: the URL attribute is a CFURL
        let Some(url) = (unsafe { member.attribute(kCTFontURLAttribute) }) else {
            continue;
        };
        let Ok(url) = url.downcast::<CFURL>() else {
            continue;
        };
        if let Some(path) = url.file_system_path(CFURLPathStyle::CFURLPOSIXPathStyle) {
            files.push(Path::new(&path.to_string()).into());
        }
    }
    files
}

/// Whether loading `files` as fonts of a collection's own makes just one family, `name`, of
/// `faces` faces (what loading them into the template's collection then makes, beside its system
/// families)
fn loads_as(files: &[Arc<Path>], name: &str, faces: usize) -> bool {
    let mut scratch = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    scratch.load_fonts_from_paths(files.iter().rev());
    let ids: Vec<FamilyId> = scratch.family_ids().collect();
    let [id] = ids[..] else {
        return false;
    };
    let family: Option<FamilyInfo> = scratch.family(id);
    family.is_some_and(|family| {
        family.name().eq_ignore_ascii_case(name) && family.fonts().len() == faces
    })
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use parley::fontique::{Blob, FontStyle, FontWeight, FontWidth};

    use super::*;
    use crate::fonts::system::{BULLET_FONT, seed_fallbacks, system_font_ctx};

    fn file_of(font: &FontInfo) -> String {
        match font.source().kind() {
            SourceKind::Path(path) => path.file_name().unwrap().to_string_lossy().into_owned(),
            SourceKind::Memory(_) => "memory".to_owned(),
        }
    }

    /// The file of the face `family` is drawn with in `collection` for its regular attributes
    fn regular_face(collection: &mut Collection, family: &str) -> Option<String> {
        let family = collection.family_by_name(family)?;
        let index = family.match_index(
            FontWidth::NORMAL,
            FontStyle::Normal,
            FontWeight::NORMAL,
            true,
        )?;
        Some(file_of(&family.fonts()[index]))
    }

    /// The file of the first member Core Text lists of `family` that has a face of its regular
    /// attributes, as the fonts are installed (`fresh`: before any is filed again)
    fn first_regular_member(fresh: &mut Collection, family: &str) -> Option<String> {
        let regular: Vec<Arc<Path>> = fresh
            .family_by_name(family)?
            .fonts()
            .iter()
            .filter(|font| {
                (font.width(), font.style(), font.weight())
                    == (FontWidth::NORMAL, FontStyle::Normal, FontWeight::NORMAL)
            })
            .filter_map(|font| match font.source().kind() {
                SourceKind::Path(path) => Some(path.clone()),
                SourceKind::Memory(_) => None,
            })
            .collect();
        let first = member_files(family)
            .into_iter()
            .find(|member| regular.iter().any(|file| **file == **member))?;
        Some(first.file_name()?.to_string_lossy().into_owned())
    }

    /// The order Core Text lists a family's members in differs between Macs (on one, Apple Braille
    /// lists its Outline 6 Dot file first; on the CI's, `Apple Braille.ttf`), so the face drawn
    /// is compared with the member listed first on the Mac the test runs on
    #[test]
    fn a_tie_between_files_draws_the_member_core_text_lists_first() {
        let mut fresh = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: true,
        });
        let mut ctx = system_font_ctx();
        let collection = &mut ctx.collection;
        for family in ["Hoefler Text", "Apple Braille", "Osaka"] {
            if collection.family_id(family).is_some() {
                let first = first_regular_member(&mut fresh, family);
                assert!(
                    first.is_some(),
                    "Core Text lists a regular face of {family}"
                );
                assert_eq!(regular_face(collection, family), first, "{family}");
            }
        }
    }

    #[test]
    fn every_family_whose_files_tie_is_filed_in_member_order() {
        let fresh = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: true,
        });
        let tied = tied_families(&fresh);
        assert!(
            tied.iter().any(|family| family.name == "Hoefler Text"),
            "Hoefler Text Ornaments ties with the regular face"
        );
        let mut ctx = system_font_ctx();
        let moved = MOVED.get().unwrap();
        for family in tied {
            let now = ctx.collection.family_by_name(&family.name).unwrap();
            assert!(
                moved.iter().any(|&(_, id)| id == now.id()),
                "{}",
                family.name
            );
            assert_eq!(now.fonts().len(), family.faces, "{}", family.name);
            let order = in_member_order(&family.name, family.files);
            let first = order[0].file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(file_of(&now.fonts()[0]), first, "{}", family.name);
        }
    }

    #[test]
    fn families_core_text_does_not_list_tie_by_file_name() {
        let mut ctx = system_font_ctx();
        if ctx.collection.family_id(".SF NS Mono").is_some() {
            assert!(member_files(".SF NS Mono").is_empty());
            assert_eq!(
                regular_face(&mut ctx.collection, ".SF NS Mono").as_deref(),
                Some("SFNSMono.ttf"),
                "the upright file before the italic one"
            );
        }
    }

    #[test]
    fn text_in_hoefler_text_is_drawn_in_its_regular_face_alone() {
        let mut font_ctx = system_font_ctx();
        let mut layout_ctx: parley::LayoutContext<()> = parley::LayoutContext::new();
        let mut builder = layout_ctx.ranged_builder(&mut font_ctx, "office flow", 1.0, true);
        builder.push_default(parley::StyleProperty::from(parley::FontFamilyName::named(
            "Hoefler Text",
        )));
        let mut layout: parley::Layout<()> = builder.build("office flow");
        layout.break_all_lines(None);
        let mut fonts = Vec::new();
        for line in layout.lines() {
            for item in line.items() {
                if let parley::PositionedLayoutItem::GlyphRun(run) = item {
                    let font = run.run().font();
                    fonts.push((font.data.id(), font.index));
                }
            }
        }
        let regular = font_ctx
            .collection
            .family_by_name("Hoefler Text")
            .and_then(|family| {
                let index = family.match_index(
                    FontWidth::NORMAL,
                    FontStyle::Normal,
                    FontWeight::NORMAL,
                    true,
                )?;
                Some(file_of(&family.fonts()[index]))
            });
        assert_eq!(regular.as_deref(), Some("Hoefler Text.ttc"));
        assert!(!fonts.is_empty());
        assert!(
            fonts.windows(2).all(|pair| pair[0] == pair[1]),
            "one face draws it all: {fonts:?}"
        );
        let (_, index) = fonts[0];
        assert_eq!(
            index, 0,
            "HoeflerText-Regular is the collection's first face"
        );
    }

    #[test]
    fn a_page_family_of_the_name_hides_the_installed_faces() {
        let mut ctx = system_font_ctx();
        let collection = &mut ctx.collection;
        make_way_for_page_faces(collection, "Hoefler Text");
        let registered = collection.register_fonts(
            Blob::new(Arc::new(BULLET_FONT) as _),
            Some(parley::fontique::FontInfoOverride {
                family_name: Some("Hoefler Text"),
                ..Default::default()
            }),
        );
        assert_eq!(registered.len(), 1);
        let family = collection.family_by_name("Hoefler Text").unwrap();
        let files: Vec<String> = family.fonts().iter().map(file_of).collect();
        assert_eq!(files, ["memory"]);
        assert!(
            system_font_ctx()
                .collection
                .family_by_name("Hoefler Text")
                .is_some_and(|family| family.fonts().len() == 5),
            "only the page's collection changes"
        );
    }

    #[test]
    fn script_fallbacks_name_a_family_as_it_is_filed_now() {
        let mut ctx = system_font_ctx();
        let braille = ctx.collection.family_id("Apple Braille");
        let Some(braille) = braille else {
            return;
        };
        let system = MOVED
            .get()
            .unwrap()
            .iter()
            .find(|&&(_, now)| now == braille)
            .map(|&(system, _)| system)
            .expect("Apple Braille's dot styles tie");
        seed_fallbacks(&mut ctx.collection, "\u{2801}\u{2803}");
        let key = parley::fontique::FallbackKey::new(
            parley::fontique::Script::from_bytes(*b"Brai"),
            None,
        );
        let families: Vec<FamilyId> = ctx.collection.fallback_families(key).collect();
        assert!(families.contains(&braille), "{families:?}");
        assert!(!families.contains(&system), "{families:?}");
    }
}
