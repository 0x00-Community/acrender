//! acrender: faces added through the CSS Font Loading API (`document.fonts.add(new FontFace(family,
//! bytes))`, <https://drafts.csswg.org/css-font-loading/>). A face in the document's font set is
//! registered with the document's font collection like an `@font-face` face, under the face's family
//! and descriptors, so text and canvas text use it; taking it out of the set unregisters it.

use std::sync::Arc;

use linebender_resource_handle::Blob;
use parley::fontique::{
    Collection, CollectionOptions, FamilyId, FontInfoOverride, FontStyle, FontWeight, FontWidth,
};

use crate::BaseDocument;

/// The descriptors of a `FontFace` that choose among a family's faces, as fontique reads them
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FaceDescriptors {
    /// `weight`: the lower bound of a range (equal to the upper one for a single weight)
    pub weight: Option<f32>,
    pub style: Option<FontStyle>,
    /// `stretch` as a percentage of the normal width
    pub width: Option<f32>,
}

/// A registered face: the fonts fontique made of its bytes, each by the attributes it is filed under
/// (what `Collection::unregister_font` takes)
pub(crate) struct ScriptFace {
    fonts: Vec<(FamilyId, FontWidth, FontStyle, FontWeight)>,
    blob: Blob<u8>,
}

impl ScriptFace {
    /// The decoded font file (also loaded into the SVG `<text>` font database)
    pub(crate) fn blob(&self) -> &Blob<u8> {
        &self.blob
    }
}

/// The font file in `bytes` (TrueType, OpenType, a collection, WOFF or WOFF2), decoded; `None` when
/// there is no font in it
fn decoded(bytes: &[u8]) -> Option<Blob<u8>> {
    let data = crate::decode_font_bytes(bytes).into_owned();
    let blob = Blob::new(Arc::new(data));
    let mut probe = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    (!probe.register_fonts(blob.clone(), None).is_empty()).then_some(blob)
}

/// Whether `bytes` hold a font the document can use (the `FontFace` constructor's parse)
pub fn font_face_bytes_valid(bytes: &[u8]) -> bool {
    decoded(bytes).is_some()
}

impl BaseDocument {
    /// Registers the face `key` (the caller's name for it; a key already registered is replaced) of
    /// `family` from `bytes`. False when `bytes` hold no font.
    pub fn register_font_face(
        &mut self,
        key: u64,
        bytes: &[u8],
        family: &str,
        descriptors: FaceDescriptors,
    ) -> bool {
        self.unregister_font_face(key);
        let Some(blob) = decoded(bytes) else {
            return false;
        };
        let info_override = FontInfoOverride {
            family_name: Some(family),
            weight: descriptors.weight.map(FontWeight::new),
            style: descriptors.style,
            width: descriptors.width.map(FontWidth::from_percentage),
            ..Default::default()
        };
        let size = blob.len();
        let registered = {
            let mut ctx = self.font_ctx.lock().unwrap();
            crate::fonts::make_way_for_page_faces(&mut ctx.collection, family);
            ctx.collection
                .register_fonts(blob.clone(), Some(info_override))
        };
        let fonts = registered
            .into_iter()
            .flat_map(|(family, infos)| {
                infos
                    .into_iter()
                    .map(move |info| (family, info.width(), info.style(), info.weight()))
            })
            .collect();
        self.script_faces.insert(key, ScriptFace { fonts, blob });
        self.fonts_registered.0 += 1;
        self.fonts_registered.1 += size;
        self.font_generation += 1;
        self.invalidate_inline_contexts();
        true
    }

    /// Unregisters the face `key`, if it is registered.
    pub fn unregister_font_face(&mut self, key: u64) {
        let Some(face) = self.script_faces.remove(&key) else {
            return;
        };
        {
            let mut ctx = self.font_ctx.lock().unwrap();
            for (family, width, style, weight) in face.fonts {
                ctx.collection.unregister_font(family, width, style, weight);
            }
        }
        self.fonts_registered.0 = self.fonts_registered.0.saturating_sub(1);
        self.fonts_registered.1 = self.fonts_registered.1.saturating_sub(face.blob.len());
        self.font_generation += 1;
        self.invalidate_inline_contexts();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DocumentConfig;
    use crate::traits::shell::{ColorScheme, Viewport};

    const TEXT: &str = "This is bold, italic, struck, code and highlighted text.";

    fn page() -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let html = format!(
            "<span id=t style='display: inline-block; white-space: nowrap; font: 20px Scripted, serif'>{TEXT}</span>"
        );
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn width(doc: &mut BaseDocument) -> String {
        doc.resolve(0.0);
        doc.resolved_style_value(doc.get_element_by_id("t").unwrap(), "width")
    }

    #[test]
    fn a_registered_face_lays_out_its_family_until_it_is_removed() {
        let mut doc = page();
        let serif = width(&mut doc);
        assert!(!font_face_bytes_valid(b"not a font at all"));
        assert!(!doc.register_font_face(
            1,
            b"not a font at all",
            "Scripted",
            FaceDescriptors::default()
        ));
        assert!(font_face_bytes_valid(crate::BULLET_FONT));
        assert!(doc.register_font_face(
            1,
            crate::BULLET_FONT,
            "Scripted",
            FaceDescriptors::default()
        ));
        let bullet = width(&mut doc);
        assert_ne!(bullet, serif, "the text takes the registered face");
        doc.unregister_font_face(1);
        assert_eq!(
            width(&mut doc),
            serif,
            "and the fallback once it is removed"
        );
        assert!(doc.register_font_face(
            2,
            crate::BULLET_FONT,
            "Scripted",
            FaceDescriptors::default()
        ));
        assert_eq!(width(&mut doc), bullet);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn the_svg_font_database_follows_every_face_change() {
        let mut doc = page();
        let faces = |doc: &mut BaseDocument| doc.svg_fonts().len();
        let before = faces(&mut doc);
        let face = FaceDescriptors::default();
        assert!(doc.register_font_face(1, crate::BULLET_FONT, "Scripted", face));
        let with = faces(&mut doc);
        assert!(with > before, "{with} faces, {before} before");
        doc.unregister_font_face(1);
        assert_eq!(faces(&mut doc), before);
        // the database is keyed by a generation that only grows: a removal and an addition do not
        // bring back a key an older database was made at
        let mut seen = vec![doc.font_generation];
        assert!(doc.register_font_face(2, crate::BULLET_FONT, "Scripted", face));
        seen.push(doc.font_generation);
        doc.unregister_font_face(2);
        seen.push(doc.font_generation);
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "{seen:?}");
        assert_eq!(faces(&mut doc), before);
    }
}
