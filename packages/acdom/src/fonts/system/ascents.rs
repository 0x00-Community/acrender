//! The ascents of Times, Helvetica and Courier: macOS gives them the line height of their size,
//! which is less than the fonts web pages are written for have. Safari and Chrome add 15% to it
//! above the text (Chrome's `FontMetrics::AscentDescentWithHacks`), so that text in the default
//! font of a page has lines 18px high at 16px, and not 16px.
//!
//! The fonts' files are changed, so that whatever measures or draws with them agrees: the few bytes
//! of the ascent, in private mappings whose other pages stay the file's.
//!
//! Chrome rounds the ascent and the descent of a size before it adds to them, which no ascent in a
//! file does for all sizes. So a family is there several times, with ascents of which one is right
//! for each size: the ones after the first under names of their own, which go before the family's in
//! the list of text of the sizes they are for ([`sized`]).

use std::borrow::Cow;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use parley::fontique::{Blob, Collection, FontInfoOverride, SourceId, SourceKind};
use parley::{FontFamilyName, GenericFamily as Generic};
use skrifa::Tag;
use skrifa::raw::{FileRef, FontRef, TableProvider as _};

/// The units of an em the lengths of [`Taller`] are in
const EM: f32 = 2048.0;

/// A family that is taller in browsers
pub(super) struct Taller {
    pub name: &'static str,
    /// The generic family it is
    generic: Option<Generic>,
    /// Those of the system
    ascent: f32,
    descent: f32,
    /// One of these is, rounded, Chrome's ascent at each whole size from 8 to 96 and nearly all between them
    ascents: [f32; 6],
}

pub(super) static TALLER: [Taller; 3] = [
    Taller {
        name: "Times",
        generic: Some(Generic::Serif),
        ascent: 1536.0,
        descent: 512.0,
        ascents: [1843.0, 1861.0, 1824.0, 1899.0, 1780.0, 1946.0],
    },
    Taller {
        name: "Helvetica",
        generic: Some(Generic::SansSerif),
        ascent: 1577.0,
        descent: 471.0,
        ascents: [1883.0, 1899.0, 1866.0, 1939.0, 1832.0, 1996.0],
    },
    Taller {
        name: "Courier",
        generic: None,
        ascent: 1544.0,
        descent: 504.0,
        ascents: [1855.0, 1836.0, 1878.0, 1799.0, 1946.0, 1852.0],
    },
];

/// The ids of the files' data, and the families of [`TALLER`] they have
static FILES: OnceLock<Box<[(u64, &Taller)]>> = OnceLock::new();

impl Taller {
    /// Which of the ascents is right at `size`, or else the first
    fn at(&self, size: f32) -> usize {
        let rounded = |units: f32| (units / EM * size).round();
        let ascent = rounded(self.ascent);
        let more = ((ascent + rounded(self.descent)) * 0.15 + 0.5).floor();
        let is_right = |units: &f32| rounded(*units) == ascent + more;
        self.ascents.iter().position(is_right).unwrap_or(0)
    }

    /// The name of the family with the ascent `at`
    pub(super) fn name_of(&self, at: usize) -> Cow<'static, str> {
        match at {
            0 => self.name.into(),
            _ => format!("{}\u{1}{at}", self.name).into(),
        }
    }

    pub(super) fn names(&self) -> impl Iterator<Item = Cow<'static, str>> {
        (0..self.ascents.len()).map(|at| self.name_of(at))
    }
}

/// `families` for text whose font is `size` device pixels large
pub(crate) fn sized(
    families: Vec<FontFamilyName<'static>>,
    size: f32,
) -> Vec<FontFamilyName<'static>> {
    let mut out = Vec::with_capacity(families.len());
    for family in families {
        let taller = TALLER.iter().find(|taller| match &family {
            FontFamilyName::Named(name) => name.eq_ignore_ascii_case(taller.name),
            FontFamilyName::Generic(generic) => Some(*generic) == taller.generic,
        });
        if let Some(taller) = taller {
            let at = taller.at(size);
            if at > 0 {
                out.push(FontFamilyName::Named(taller.name_of(at)));
            }
        }
        out.push(family);
    }
    out
}

/// The ascent of the font in the data `file` at `size`, in whole pixels, if it is one of these
pub(crate) fn whole_ascent(file: u64, size: f32) -> Option<f32> {
    let files = FILES.get()?;
    let (_, taller) = files.iter().find(|(id, _)| *id == file)?;
    let units = taller.ascents[taller.at(size)];
    Some((units / EM * size).round())
}

/// The same by the name of the family
pub(crate) fn whole_ascent_of(family: &str, size: f32) -> Option<f32> {
    let taller = TALLER.iter().find(|taller| taller.name == family)?;
    Some((taller.ascents[taller.at(size)] / EM * size).round())
}

/// Where the ascents of the fonts in a file are, and what they are to be
fn changes(file: &[u8], ascent: f32) -> Vec<(usize, i16)> {
    let fonts: Vec<FontRef<'_>> = match FileRef::new(file) {
        Ok(FileRef::Font(font)) => vec![font],
        Ok(FileRef::Collection(fonts)) => fonts.iter().flatten().collect(),
        Err(_) => return Vec::new(),
    };
    let mut changes = Vec::new();
    for font in fonts {
        let Ok(units) = font.head().map(|head| head.units_per_em()) else {
            continue;
        };
        let ascent = (ascent / EM * f32::from(units)).round() as i16;
        // `hhea`, then the two of `OS/2`
        for (table, at) in [(b"hhea", 4), (b"OS/2", 68), (b"OS/2", 74)] {
            let records = font.table_directory().table_records();
            let Some(record) = records.iter().find(|r| r.tag() == Tag::new(table)) else {
                continue;
            };
            if at + 2 <= record.length() as usize {
                changes.push((record.offset() as usize + at, ascent));
            }
        }
    }
    changes
}

/// The file at `path` with fonts of that ascent
fn taller(path: &Path, ascent: f32) -> Option<Blob<u8>> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: a system font, which nothing writes to; the changes stay in this process
    let mut map = unsafe { memmap2::MmapOptions::new().map_copy(&file) }.ok()?;
    let changes = changes(&map, ascent);
    if changes.is_empty() {
        return None;
    }
    for (at, ascent) in changes {
        map.get_mut(at..at + 2)?
            .copy_from_slice(&ascent.to_be_bytes());
    }
    Some(Blob::new(Arc::new(map.make_read_only().ok()?) as _))
}

/// Files the fonts at `paths` again with the ascents of `taller`, as fonts of the collection's own
pub(super) fn register(
    collection: &mut Collection,
    paths: &[Arc<Path>],
    taller: &Taller,
) -> Vec<(SourceId, u64)> {
    let mut sources = Vec::new();
    for (at, ascent) in taller.ascents.into_iter().enumerate() {
        let files: Option<Vec<_>> = paths
            .iter()
            .map(|path| self::taller(path, ascent))
            .collect();
        let name = taller.name_of(at);
        for file in files.unwrap_or_default() {
            let named = FontInfoOverride {
                family_name: Some(&name),
                ..FontInfoOverride::default()
            };
            let families = collection.register_fonts(file, (at > 0).then_some(named));
            for font in families.iter().flat_map(|(_, fonts)| fonts) {
                if let SourceKind::Memory(data) = font.source().kind() {
                    sources.push((font.source().id(), data.id()));
                }
            }
        }
    }
    sources
}

/// Notes the data of the files of each family
pub(super) fn note(files: Vec<(u64, &'static Taller)>) {
    let _ = FILES.set(files.into());
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    fn page(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(&format!("<!DOCTYPE html>{html}"), config);
        doc.resolve(0.0);
        doc
    }

    /// By the rule Chrome has, at a scale of 1, for a line of each: its height and how far down its baseline is
    #[test]
    fn lines_are_as_high_as_in_browsers() {
        let cases = [
            ("16px Times", 18.0, 14.0),
            ("32px Times", 37.0, 29.0),
            ("bold 20px Times", 23.0, 18.0),
            ("14px Helvetica", 16.0, 13.0),
            ("16px Courier", 18.0, 14.0),
            ("16px Arial", 18.0, 14.0),
            // of which no one ascent is right for all
            ("16px Helvetica", 18.0, 14.0),
            ("16px sans-serif", 18.0, 14.0),
            ("18px Helvetica", 21.0, 17.0),
            ("10px Helvetica", 12.0, 10.0),
            ("17px Times", 20.0, 16.0),
            ("17px serif", 20.0, 16.0),
            ("18px Times", 22.0, 17.0),
            ("15px Courier", 17.0, 13.0),
        ];
        for (font, height, baseline) in cases {
            let doc = page(&format!(
                "<div id=a style='font: {font}'>x<i style='display: inline-block'></i></div>"
            ));
            let place = |selector: &str| {
                let id = doc.query_selector(selector).unwrap().unwrap();
                let layout = doc.nodes[id].final_layout();
                (layout.location.y, layout.size.height)
            };
            assert_eq!((place("#a").1, place("i").0), (height, baseline), "{font}");
        }
    }
}
