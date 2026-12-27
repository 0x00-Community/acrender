//! The ascents of Times, Helvetica and Courier: macOS gives them the line height of their size,
//! which is less than the fonts web pages are written for have. Safari and Chrome add 15% to it
//! above the text (Chrome's `FontMetrics::AscentDescentWithHacks`), so that text in the default
//! font of a page has lines 18px high at 16px, and not 16px.
//!
//! The fonts' files are changed, so that whatever measures or draws with them agrees: the few bytes
//! of the ascent, in private mappings whose other pages stay the file's.
//!
//! Chrome rounds the ascent and the descent of a size before it adds to them, which no ascent in a
//! file does: with the ones here the ascent is 1px off in some sizes, never more.

use std::path::Path;
use std::sync::Arc;

use parley::fontique::{Blob, Collection, SourceId};
use skrifa::Tag;
use skrifa::raw::{FileRef, FontRef, TableProvider as _};

/// The families, and the ascents nearest to Chrome's at the sizes from 8 to 96, those pages mostly
/// use before others, in shares of the size
pub(super) const TALLER: [(&str, f32); 3] = [
    ("Times", 1843.0 / 2048.0),
    ("Helvetica", 1891.0 / 2048.0),
    ("Courier", 1848.0 / 2048.0),
];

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
        let ascent = (ascent * f32::from(units)).round() as i16;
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

/// Files the fonts at `paths` again with that ascent, as fonts of the collection's own
pub(super) fn register(
    collection: &mut Collection,
    paths: &[Arc<Path>],
    ascent: f32,
) -> Vec<SourceId> {
    let files: Option<Vec<_>> = paths.iter().map(|path| taller(path, ascent)).collect();
    let files = files.unwrap_or_default().into_iter();
    let families = files.flat_map(|file| collection.register_fonts(file, None));
    let sources = families
        .flat_map(|(_, fonts)| fonts)
        .map(|font| font.source().id());
    sources.collect()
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
