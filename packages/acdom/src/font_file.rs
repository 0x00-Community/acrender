//! acrender: font files as web fonts need them: a font of a collection on its own, and a font with
//! the metrics its `@font-face` rule gives it (<https://drafts.csswg.org/css-fonts-5/#font-metrics-override-desc>).
//! The file itself is changed, so that everything that measures or draws with the font agrees.

use std::borrow::Cow;
use std::sync::Arc;

use linebender_resource_handle::Blob;
use parley::FontContext;
use parley::fontique::{FamilyId, FontInfo};
use skrifa::raw::TableProvider as _;
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider as _, Tag};

/// Metrics to give a font, as shares of the font size
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MetricsOverride {
    pub ascent: Option<f32>,
    pub descent: Option<f32>,
    pub line_gap: Option<f32>,
    /// `size-adjust`: what the glyphs and the font's own metrics are scaled by
    pub size: Option<f32>,
}

/// `value` of the em of `units`, in a field of 16 bits
fn in_units(value: f32, units: f32) -> i16 {
    (value * units).round() as i16
}

/// The tables of a font, as they are written into a file of its own
struct Tables<'a>(Vec<(Tag, Cow<'a, [u8]>)>);

impl<'a> Tables<'a> {
    /// `None` when they are larger than the file they are in: a font whose tables lie over one another
    /// would grow by every one of them
    fn of(font: &FontRef<'a>, file_size: usize) -> Option<Self> {
        let mut tables = Vec::new();
        let mut size = 0_usize;
        for record in font.table_directory().table_records() {
            let Some(data) = font.table_data(record.tag()) else {
                continue;
            };
            size = size.checked_add(data.len())?;
            if size > file_size {
                return None;
            }
            tables.push((record.tag(), Cow::Borrowed(data.as_bytes())));
        }
        Some(Self(tables))
    }

    fn set(&mut self, tag: &[u8; 4], at: usize, value: i16) {
        let table = self.0.iter_mut().find(|(known, _)| *known == Tag::new(tag));
        if let Some((_, data)) = table
            && at + 2 <= data.len()
        {
            data.to_mut()[at..at + 2].copy_from_slice(&value.to_be_bytes());
        }
    }

    fn override_metrics(&mut self, metrics: &MetricsOverride, units: u16) {
        let units = f32::from(units);
        if let Some(size) = metrics.size {
            // fewer units to the em are larger glyphs; the overrides are scaled with them
            let units = (units / size.max(f32::EPSILON)).round();
            self.set(
                b"head",
                18,
                units.clamp(1.0, f32::from(u16::MAX)) as u16 as i16,
            );
        }
        // `hhea`, then the two pairs of `OS/2`
        if let Some(ascent) = metrics.ascent {
            self.set(b"hhea", 4, in_units(ascent, units));
            self.set(b"OS/2", 68, in_units(ascent, units));
            self.set(b"OS/2", 74, in_units(ascent, units));
        }
        if let Some(descent) = metrics.descent {
            self.set(b"hhea", 6, in_units(-descent, units));
            self.set(b"OS/2", 70, in_units(-descent, units));
            self.set(b"OS/2", 76, in_units(descent, units));
        }
        if let Some(gap) = metrics.line_gap {
            self.set(b"hhea", 8, in_units(gap, units));
            self.set(b"OS/2", 72, in_units(gap, units));
        }
        if metrics
            .ascent
            .or(metrics.descent)
            .or(metrics.line_gap)
            .is_some()
        {
            // what a variable font adds to them
            self.0.retain(|(tag, _)| *tag != Tag::new(b"MVAR"));
        }
    }

    /// Gives the font `colors`, blue, green, red and alpha each, as its one palette
    /// (<https://learn.microsoft.com/en-us/typography/opentype/spec/cpal>)
    fn set_palette(&mut self, colors: &[[u8; 4]]) -> Option<()> {
        let count = u16::try_from(colors.len()).ok()?;
        let mut tables = self.0.iter_mut();
        let (_, data) = tables.find(|(tag, _)| *tag == Tag::new(b"CPAL"))?;
        // the version, the colours of a palette, the palettes, the colours of all
        let mut palette: Vec<u8> = [0, count, 1, count]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect();
        // where those are, and the first of the palette
        palette.extend(14_u32.to_be_bytes());
        palette.extend(0_u16.to_be_bytes());
        palette.extend(colors.as_flattened());
        *data = Cow::Owned(palette);
        Some(())
    }

    /// <https://learn.microsoft.com/en-us/typography/opentype/spec/otff#organization-of-an-opentype-font>;
    /// nothing here reads the checksums, which stay 0
    fn file(&self, version: u32) -> Option<Vec<u8>> {
        let count = u16::try_from(self.0.len()).ok()?;
        let entry_selector = count.max(1).ilog2() as u16;
        let search_range = 16_u16.checked_shl(entry_selector.into())?;
        let range_shift = count.checked_mul(16)?.saturating_sub(search_range);
        let mut file = Vec::new();
        file.extend(version.to_be_bytes());
        for field in [count, search_range, entry_selector, range_shift] {
            file.extend(field.to_be_bytes());
        }
        let mut at = 12 + 16 * self.0.len();
        for (tag, data) in &self.0 {
            file.extend(tag.to_be_bytes());
            file.extend(0_u32.to_be_bytes());
            file.extend(u32::try_from(at).ok()?.to_be_bytes());
            file.extend(u32::try_from(data.len()).ok()?.to_be_bytes());
            at = (at + data.len()).next_multiple_of(4);
        }
        for (_, data) in &self.0 {
            file.extend_from_slice(data);
            file.resize(file.len().next_multiple_of(4), 0);
        }
        Some(file)
    }
}

/// The font at `index` of `file` with `metrics`: `file` itself where it holds that font alone, as it is
pub(crate) fn font_with(
    file: &Blob<u8>,
    index: u32,
    metrics: &MetricsOverride,
) -> Option<Blob<u8>> {
    let is_alone = !file.as_ref().starts_with(b"ttcf");
    if is_alone && *metrics == MetricsOverride::default() {
        return Some(file.clone());
    }
    let changed = || {
        let font = FontRef::from_index(file.as_ref(), index).ok()?;
        let units = font.head().ok()?.units_per_em();
        let mut tables = Tables::of(&font, file.len())?;
        tables.override_metrics(metrics, units);
        let file = tables.file(font.table_directory().sfnt_version())?;
        Some(Blob::new(Arc::new(file) as _))
    };
    changed().or_else(|| is_alone.then(|| file.clone()))
}

/// The font at `index` of `file` with `colors` as its palette
pub(crate) fn font_with_palette(
    file: &Blob<u8>,
    index: u32,
    colors: &[[u8; 4]],
) -> Option<Blob<u8>> {
    let font = FontRef::from_index(file.as_ref(), index).ok()?;
    let mut tables = Tables::of(&font, file.len())?;
    tables.set_palette(colors)?;
    let file = tables.file(font.table_directory().sfnt_version())?;
    Some(Blob::new(Arc::new(file) as _))
}

/// A name without what a family's name and a PostScript name write differently
fn condensed(name: &str) -> String {
    let kept = name.chars().filter(|c| c.is_alphanumeric());
    kept.flat_map(char::to_lowercase).collect()
}

/// The installed font whose full name or PostScript name is `name`
/// (<https://drafts.csswg.org/css-fonts-4/#local-font-fallback>), with its place in its file
pub(crate) fn local_font(fonts: &mut FontContext, name: &str) -> Option<(Blob<u8>, u32)> {
    let wanted = condensed(name);
    if wanted.is_empty() {
        return None;
    }
    // both names start with the family's, which is all that is known of a font not loaded yet
    let mut families: Vec<(usize, String)> = Vec::new();
    for family in fonts.collection.family_names() {
        let start = condensed(family);
        if !start.is_empty() && wanted.starts_with(&start) {
            families.push((start.len(), family.to_owned()));
        }
    }
    families.sort_unstable_by(|a, b| b.cmp(a));
    let is_named = |font: &FontRef<'_>| {
        [StringId::FULL_NAME, StringId::POSTSCRIPT_NAME]
            .into_iter()
            .any(|id| {
                let mut names = font.localized_strings(id);
                names.any(|known| {
                    known
                        .chars()
                        .flat_map(char::to_lowercase)
                        .eq(name.chars().flat_map(char::to_lowercase))
                })
            })
    };
    for (_, family) in families {
        let Some(id): Option<FamilyId> = fonts.collection.family_id(&family) else {
            continue;
        };
        let Some(family) = fonts.collection.family(id) else {
            continue;
        };
        let installed = |font: &&FontInfo| crate::fonts::is_installed(font);
        for font in family.fonts().iter().filter(installed) {
            let Some(file) = font.load(Some(&mut fonts.source_cache)) else {
                continue;
            };
            if FontRef::from_index(file.as_ref(), font.index()).is_ok_and(|font| is_named(&font)) {
                return Some((file, font.index()));
            }
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const REGULAR: &[u8] = include_bytes!("../assets/test-fonts/go-regular.ttf");

    fn blob(bytes: Vec<u8>) -> Blob<u8> {
        Blob::new(Arc::new(bytes) as _)
    }

    #[test]
    fn a_font_with_other_metrics_is_the_same_font() {
        let half = MetricsOverride {
            ascent: Some(0.5),
            size: Some(2.0),
            ..MetricsOverride::default()
        };
        let font = font_with(&blob(REGULAR.to_vec()), 0, &half).unwrap();
        let (new, old) = (
            FontRef::new(font.as_ref()).unwrap(),
            FontRef::new(REGULAR).unwrap(),
        );
        assert_eq!(new.head().unwrap().units_per_em(), 1024);
        assert_eq!(new.hhea().unwrap().ascender().to_i16(), 1024);
        assert_eq!(
            new.hhea().unwrap().descender(),
            old.hhea().unwrap().descender()
        );
        for record in old.table_directory().table_records() {
            let tag = record.tag();
            let (was, is) = (old.table_data(tag).unwrap(), new.table_data(tag).unwrap());
            assert_eq!(was.len(), is.len(), "{tag}");
        }
    }

    /// Go Regular with two palettes of two colours
    pub(crate) fn colored() -> Vec<u8> {
        let font = FontRef::new(REGULAR).unwrap();
        let mut tables = Tables::of(&font, REGULAR.len()).unwrap();
        let head = [0_u16, 2, 2, 4, 0, 16, 0, 2].map(u16::to_be_bytes);
        let colors = [
            [0, 0, 255, 255],
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [9, 9, 9, 128],
        ];
        let palettes = [head.as_flattened(), colors.as_flattened()].concat();
        tables.0.push((Tag::new(b"CPAL"), Cow::Owned(palettes)));
        tables.0.sort_by_key(|(tag, _)| *tag);
        tables.file(font.table_directory().sfnt_version()).unwrap()
    }

    #[test]
    fn a_font_is_made_with_other_colors() {
        use skrifa::MetadataProvider as _;
        let colors = |file: &[u8]| {
            let font = FontRef::new(file).unwrap();
            let palettes = font.color_palettes();
            let color = |of: &skrifa::color::Color| [of.red(), of.green(), of.blue(), of.alpha()];
            (0..palettes.len())
                .map(|at| Vec::from_iter(palettes.get(at).unwrap().colors().iter().map(color)))
                .collect::<Vec<_>>()
        };
        let file = blob(colored());
        assert_eq!(
            colors(file.as_ref()),
            [
                [[255, 0, 0, 255], [0, 255, 0, 255]],
                [[0, 0, 255, 255], [9, 9, 9, 128]]
            ]
        );
        let made = font_with_palette(&file, 0, &[[1, 2, 3, 4], [5, 6, 7, 8]]).unwrap();
        assert_eq!(colors(made.as_ref()), [[[3, 2, 1, 4], [7, 6, 5, 8]]]);
        assert!(font_with_palette(&blob(REGULAR.to_vec()), 0, &[[0; 4]]).is_none());
    }

    #[test]
    fn a_font_whose_tables_lie_over_one_another_does_not_grow() {
        let mut file = REGULAR.to_vec();
        let count = usize::from(u16::from_be_bytes([file[4], file[5]]));
        let size = file.len() as u32;
        for record in 0..count {
            let at = 12 + 16 * record + 8;
            file[at..at + 4].copy_from_slice(&4_u32.to_be_bytes());
            file[at + 4..at + 8].copy_from_slice(&(size - 4).to_be_bytes());
        }
        let font = FontRef::new(&file).unwrap();
        assert!(Tables::of(&font, file.len()).is_none());
    }
}
