//! acrender: the faces of the document's font set: those of `@font-face` rules, and those a script
//! made (`FontFace`) and put into `document.fonts` (<https://drafts.csswg.org/css-font-loading/>). A
//! face loads when text is laid out that it would show
//! (<https://drafts.csswg.org/css-fonts-4/#font-face-loading>) or when a script asks for it; then it is
//! registered with the document's font collection under its family and descriptors, and what was laid
//! out with other fonts is laid out again.

use crate::maps::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use acss::FontFaceStyle;
use linebender_resource_handle::Blob;
use parley::FontContext;
use parley::fontique::{
    Collection, CollectionOptions, FamilyId, FontInfoOverride, FontStyle, FontWeight, FontWidth,
    QueryFamily, QueryFont, UnicodeRangeSet,
};
use parley::{FontFeature, FontVariation};
use skrifa::Tag;
use skrifa::charmap::Charmap;
use url::Url;

use crate::BaseDocument;
use crate::font_file::{MetricsOverride, font_with, local_font};
use crate::font_matching::Axes;
pub(crate) use crate::font_matching::FaceQuery;
use crate::net::FontFormat;
use crate::traits::net::Bytes;

/// The descriptors of a face that choose among a family's faces
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FaceDescriptors {
    /// `font-weight`: a range, of one weight alone for a font that does not vary
    pub weight: Option<(f32, f32)>,
    pub style: Option<FontFaceStyle>,
    /// `font-stretch`, as percentages of the normal width
    pub width: Option<(f32, f32)>,
    /// `unicode-range`; empty for every character
    pub unicode_range: Vec<(u32, u32)>,
    pub metrics: MetricsOverride,
    /// `font-variation-settings`: where the font's axes are unless the text says otherwise
    pub variations: Vec<(String, f32)>,
    /// OpenType features, by tag
    pub features: Vec<(String, i32)>,
}

/// A face of the font set that an `@font-face` rule in effect declares
#[derive(Clone, Debug)]
pub struct DeclaredFontFace {
    pub id: u32,
    pub family: String,
    /// The other descriptors the rule has, by name
    pub descriptors: Vec<(&'static str, String)>,
}

const DESCRIPTORS: [&str; 12] = [
    "font-style",
    "font-weight",
    "font-stretch",
    "unicode-range",
    "font-feature-settings",
    "font-variation-settings",
    "font-display",
    "font-variant",
    "ascent-override",
    "descent-override",
    "line-gap-override",
    "size-adjust",
];

/// Something `src` names
#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// In a format fonts are read in
    Url(Url, FontFormat),
    /// An installed font, by its full name or its PostScript name
    Local(String),
}

/// How far a face is with its font
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaceState {
    Unloaded,
    Loading,
    Loaded,
    Failed,
}

/// Fonts are not made with other metrics once those made take this many bytes
const MADE_FONTS_LIMIT: usize = 256 << 20;

struct Face {
    id: u32,
    /// Whether a script made it, which keeps it, in the font set or not, until it is dropped
    is_scripts: bool,
    family: String,
    /// The family's name as names are compared
    name: String,
    descriptors: FaceDescriptors,
    sources: Vec<Source>,
    /// The one being tried
    source: usize,
    state: FaceState,
    /// Text asked for it, and the load has not begun
    is_wanted: bool,
    /// Its place in the font set, later ones going first where two show a character; `None` for one
    /// that is not in it: a script's, or a loaded one no rule in effect declares, which is kept for
    /// when one does again (a web app opened again brings its sheets again)
    order: Option<usize>,
    /// The font as its source has it, with its place in its file
    font: Option<(Blob<u8>, u32)>,
    /// The font with the metrics the descriptors give it, which faces of one file share
    made: Option<Blob<u8>>,
    /// The same as it is registered, by which text in it is known to be in this face
    shown: Option<Blob<u8>>,
    axes: Axes,
}

#[derive(Default)]
struct Faces {
    list: Vec<Face>,
    next_id: u32,
    /// The face of each rule in effect, by its sheet and its place there
    rules: Vec<(acss::SheetId, Vec<usize>, u32)>,
    /// The fonts being fetched, by URL, and the faces that wait for them
    fetches: HashMap<String, Vec<u32>>,
    /// The families whose faces differ in what text they are for, by name, and what text asked of them, the
    /// last at the end
    asked: HashMap<String, Vec<FaceQuery>>,
    /// The fonts of the faces that fontique has, by the name of the family
    filed: HashMap<String, Vec<Filed>>,
}

/// A font of a face with fontique: what it is there for, and what it is filed under
#[derive(Clone, Copy)]
struct Filed {
    face: u32,
    asked: Option<FaceQuery>,
    under: (FamilyId, FontWidth, FontStyle, FontWeight),
}

/// More things asked of one family than fonts are filed for: a weight that is animated asks for a new one
/// each frame
const MOST_ASKED: usize = 64;

/// The faces of a document, as text layout asks for them while it has the tree
#[derive(Default)]
pub(crate) struct WebFonts {
    faces: Mutex<Faces>,
    /// Whether a face in the set is not loaded: text has nothing to ask for otherwise
    any_unloaded: AtomicBool,
    any_wanted: AtomicBool,
    /// Whether a face in the set is registered
    any_shown: AtomicBool,
    /// Whether such a one shows text other than the text's style says
    has_settings: AtomicBool,
    /// Whether what text asks for has to be known for one (see [`Faces::asked`])
    any_apart: AtomicBool,
    /// The rules of the page about fonts, which text layout asks for as well
    rules: Mutex<Arc<acss::FontRules>>,
    pub(crate) palettes: crate::font_palette::Copies,
}

impl Face {
    fn covers(&self, c: char) -> bool {
        let ranges = &self.descriptors.unicode_range;
        let c = u32::from(c);
        ranges.is_empty() || ranges.iter().any(|&(first, last)| first <= c && c <= last)
    }

    fn shares_characters_with(&self, other: &Self) -> bool {
        let (mine, theirs) = (
            &self.descriptors.unicode_range,
            &other.descriptors.unicode_range,
        );
        let meet = |a: &(u32, u32), b: &(u32, u32)| a.0 <= b.1 && b.0 <= a.1;
        mine.is_empty()
            || theirs.is_empty()
            || mine.iter().any(|a| theirs.iter().any(|b| meet(a, b)))
    }

    /// Whether it shows text other than the text's style says
    fn has_settings(&self) -> bool {
        let own = &self.descriptors;
        self.shown.is_some()
            && !(own.features.is_empty()
                && own.variations.is_empty()
                && !self.axes.are_kept_by(own))
    }

    /// Files its font with fontique, for text that asks for `asked` where that has to be known. (What the font
    /// is said to be is then what is asked for: fontique knows one weight of a font, and takes it.)
    fn register(&self, fonts: &mut Collection, asked: Option<FaceQuery>) -> Vec<Filed> {
        let Some(font) = &self.shown else {
            return Vec::new();
        };
        let ranges = &self.descriptors.unicode_range;
        let ranges = (!ranges.is_empty())
            .then(|| UnicodeRangeSet::new(ranges.iter().map(|&(first, last)| first..=last)));
        let descriptors = FontInfoOverride {
            family_name: Some(&self.family),
            weight: Some(asked.map_or_else(
                || FontWeight::new(self.descriptors.weight.map_or(400.0, |(low, _)| low)),
                |asked| asked.weight,
            )),
            style: Some(asked.map_or_else(
                || match self.descriptors.style {
                    None | Some(FontFaceStyle::Normal) => FontStyle::Normal,
                    Some(FontFaceStyle::Italic) => FontStyle::Italic,
                    Some(FontFaceStyle::Oblique(low, _)) => FontStyle::Oblique(Some(low)),
                },
                |asked| asked.style,
            )),
            width: Some(asked.map_or_else(
                || FontWidth::from_percentage(self.descriptors.width.map_or(100.0, |(low, _)| low)),
                |asked| asked.width,
            )),
            unicode_range: ranges.as_ref(),
            axes: None,
        };
        crate::fonts::make_way_for_page_faces(fonts, &self.family);
        let families = fonts.register_fonts(font.clone(), Some(descriptors));
        let filed = families.into_iter().flat_map(|(family, infos)| {
            infos.into_iter().map(move |info| Filed {
                face: self.id,
                asked,
                under: (family, info.width(), info.style(), info.weight()),
            })
        });
        filed.collect()
    }
}

/// How a face shows text in its font
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FaceSettings {
    pub features: Vec<FontFeature>,
    /// Where the axes are that its other descriptors have to do with
    pub axes: Vec<FontVariation>,
    /// Those of `font-variation-settings`
    pub variations: Vec<FontVariation>,
    /// `size-adjust`
    pub size: Option<f32>,
}

impl Faces {
    /// The face whose font has the number `font`
    fn shows(&self, font: u64) -> Option<&Face> {
        let is_it = |face: &&Face| face.shown.as_ref().is_some_and(|shown| shown.id() == font);
        self.list.iter().find(is_it)
    }

    fn face(&mut self, id: u32) -> Option<&mut Face> {
        self.list.iter_mut().find(|face| face.id == id)
    }

    fn add(&mut self, face: Face) -> u32 {
        self.next_id += 1;
        self.list.push(Face {
            id: self.next_id,
            ..face
        });
        self.next_id
    }

    /// Makes the fonts of a family's loaded faces with their metrics; faces of the same file and metrics
    /// share one
    fn show_family(&mut self, name: &str) {
        for at in 0..self.list.len() {
            let face = &self.list[at];
            let (None, Some((file, index)), true) = (&face.made, &face.font, face.name == name)
            else {
                continue;
            };
            let metrics = &face.descriptors.metrics;
            let same = self.list.iter().find(|other| {
                other.made.is_some()
                    && other.descriptors.metrics == *metrics
                    && (other.font.as_ref())
                        .is_some_and(|(its, at)| its.id() == file.id() && at == index)
            });
            let made = match same {
                Some(other) => other.made.clone(),
                None if self.made() + file.len() > MADE_FONTS_LIMIT => {
                    font_with(file, *index, &MetricsOverride::default())
                }
                None => font_with(file, *index, metrics),
            };
            let font = made.as_ref();
            let font = font.and_then(|made| skrifa::FontRef::new(made.as_ref()).ok());
            let axes = font.map(|font| Axes::of(&font)).unwrap_or_default();
            let face = &mut self.list[at];
            face.axes = axes;
            face.shown = made.clone().map(|made| Blob::new(Arc::new(made)));
            face.made = made;
        }
    }

    /// How many bytes the fonts take that are not as their files have them
    fn made(&self) -> usize {
        let made = self.list.iter().filter_map(|face| {
            let (shown, (file, _)) = (face.made.as_ref()?, face.font.as_ref()?);
            (shown.id() != file.id()).then_some((shown.id(), shown.len()))
        });
        made.collect::<HashMap<u64, usize>>().values().sum()
    }

    /// Registers what is loaded of a family's faces in the set, and nothing else. fontique takes the first
    /// registered of two fonts that show a character, and takes out a font by what it is filed under, with
    /// any other filed the same: so all of them, unless one is only added that shares no character with the
    /// others
    fn register_family(&mut self, fonts: &mut Collection, name: &str) {
        self.show_family(name);
        self.note_apart(name);
        let is_shown = |i: &usize| self.list[*i].order.is_some() && self.list[*i].shown.is_some();
        // the faces to file, and for what
        let mut wanted: Vec<(usize, Option<FaceQuery>)> = Vec::new();
        for asked in self.asked.get(name).into_iter().flatten() {
            let faces = self.composite(name, asked, false).into_iter();
            wanted.extend(faces.filter(is_shown).map(|i| (i, Some(*asked))));
        }
        if self.asked.get(name).is_none_or(Vec::is_empty) {
            let mut faces: Vec<usize> = (0..self.list.len())
                .filter(|i| self.list[*i].name == name && is_shown(i))
                .collect();
            faces.sort_by_key(|&i| std::cmp::Reverse(self.list[i].order));
            wanted.extend(faces.into_iter().map(|i| (i, None)));
        }
        let mut filed = self.filed.remove(name).unwrap_or_default();
        let is_filed = |filed: &[Filed], (i, asked): &(usize, Option<FaceQuery>)| {
            let face = self.list[*i].id;
            (filed.iter()).any(|font| font.face == face && font.asked == *asked)
        };
        let is_wanted = |font: &Filed| {
            let is_it =
                |(i, asked): &(usize, _)| self.list[*i].id == font.face && *asked == font.asked;
            wanted.iter().any(is_it)
        };
        let new: Vec<_> = wanted
            .iter()
            .filter(|face| !is_filed(&filed, face))
            .collect();
        let is_alone = |(i, asked): &(usize, Option<FaceQuery>)| {
            let mut others = wanted.iter().filter(|(j, of)| j != i && of == asked);
            others.all(|(j, _)| !self.list[*i].shares_characters_with(&self.list[*j]))
        };
        let new = match filed.iter().all(is_wanted) && new.iter().all(|face| is_alone(face)) {
            true => new,
            false => {
                for (family, width, style, weight) in filed.drain(..).map(|font| font.under) {
                    fonts.unregister_font(family, width, style, weight);
                }
                wanted.iter().collect()
            }
        };
        for (i, asked) in new {
            filed.extend(self.list[*i].register(fonts, *asked));
        }
        if !filed.is_empty() {
            self.filed.insert(name.to_owned(), filed);
        }
    }

    /// Notes whether the faces of a family differ in what text they are for
    fn note_apart(&mut self, name: &str) {
        let mut faces = (self.list.iter()).filter(|face| face.name == name && face.order.is_some());
        let first = faces.next();
        let differs = first.is_some_and(|first| {
            faces.any(|face| face.descriptors.is_matched_apart(&first.descriptors))
        });
        match differs {
            true => _ = self.asked.entry(name.to_owned()).or_default(),
            false => _ = self.asked.remove(name),
        }
    }

    /// Text asks for `asked` of the family `name`
    fn ask(&mut self, fonts: &mut Collection, name: &str, asked: FaceQuery) {
        let Some(known) = self.asked.get_mut(name) else {
            return;
        };
        if known.contains(&asked) {
            return;
        }
        if known.len() >= MOST_ASKED {
            known.remove(0);
        }
        known.push(asked);
        self.register_family(fonts, name);
    }

    /// The faces of a family that text styled so is shown in, as one: a character is in the last
    /// declared of them that has it. A face that failed to load is not in the family
    fn composite(&self, name: &str, asked: &FaceQuery, with_failed: bool) -> Vec<usize> {
        let family = self.list.iter().enumerate().filter(|(_, face)| {
            face.order.is_some()
                && (with_failed || face.state != FaceState::Failed)
                && face.name == name
        });
        let mut best = Vec::new();
        let mut least = None;
        for (i, face) in family {
            let distance = face.descriptors.distance(asked);
            if least.is_some_and(|least| distance > least) {
                continue;
            }
            if least != Some(distance) {
                best.clear();
                least = Some(distance);
            }
            best.push(i);
        }
        best.sort_by_key(|&i| std::cmp::Reverse(self.list[i].order));
        best
    }
}

/// A family of a list, for the characters of one text
enum Candidate {
    Faces(Vec<usize>),
    /// The characters of an installed font
    Font(Option<(Blob<u8>, u32)>),
}

fn installed(
    fonts: &mut FontContext,
    family: &QueryFamily<'_>,
    asked: &FaceQuery,
) -> Option<(Blob<u8>, u32)> {
    let id = match family {
        QueryFamily::Named(name) => fonts.collection.family_id(name)?,
        QueryFamily::Id(id) => *id,
        QueryFamily::Generic(generic) => fonts.collection.generic_families(*generic).next()?,
    };
    let family = fonts.collection.family(id)?;
    let font = family.match_font(asked.width, asked.style, asked.weight, true)?;
    Some((font.load(Some(&mut fonts.source_cache))?, font.index()))
}

fn has_character((font, index): &(Blob<u8>, u32), c: char) -> bool {
    skrifa::FontRef::from_index(font.as_ref(), *index)
        .is_ok_and(|font| Charmap::new(&font).map(c).is_some())
}

impl WebFonts {
    fn faces(&self) -> MutexGuard<'_, Faces> {
        self.faces.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The rules about fonts in effect
    pub(crate) fn rules(&self) -> Arc<acss::FontRules> {
        let rules = self.rules.lock();
        rules.unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Whether the rules in effect are others than before
    fn set_rules(&self, rules: Arc<acss::FontRules>) -> bool {
        let mut own = self.rules.lock().unwrap_or_else(PoisonError::into_inner);
        let is_other = !Arc::ptr_eq(&own, &rules) && *own != rules;
        *own = rules;
        is_other
    }

    /// The family of the face whose font has the number `font`
    pub(crate) fn family_of(&self, font: u64) -> Option<String> {
        let faces = self.faces();
        faces.shows(font).map(|face| face.name.clone())
    }

    pub(crate) fn has_settings(&self) -> bool {
        self.has_settings.load(Ordering::Relaxed)
    }

    /// How the face that text in `font` which asks for `asked` is in shows it, where that is other than the
    /// style of the text says
    pub(crate) fn settings_of(&self, font: &QueryFont, asked: &FaceQuery) -> Option<FaceSettings> {
        if !self.has_settings() {
            return None;
        }
        let faces = self.faces();
        let face = faces
            .shows(font.blob.id())
            .filter(|face| face.has_settings())?;
        let tag = |tag: &str| {
            let tag = Tag::new_checked(tag.as_bytes()).ok()?;
            Some(parley::setting::Tag::from_bytes(tag.to_be_bytes()))
        };
        let own = &face.descriptors;
        let places = face.axes.places(own, asked).into_iter();
        let feature = |(name, value): &(String, i32)| {
            let value = u16::try_from(*value).unwrap_or(u16::MAX);
            Some(FontFeature {
                tag: tag(name)?,
                value,
            })
        };
        let variation = |(name, value): &(String, f32)| {
            let value = *value;
            Some(FontVariation {
                tag: tag(name)?,
                value,
            })
        };
        Some(FaceSettings {
            features: own.features.iter().filter_map(feature).collect(),
            axes: places
                .map(|(tag, value)| {
                    let tag = parley::setting::Tag::from_bytes(tag.to_be_bytes());
                    FontVariation { tag, value }
                })
                .collect(),
            variations: own.variations.iter().filter_map(variation).collect(),
            size: own.metrics.size,
        })
    }

    /// Whether text in the font with the number `font` that asks for `asked` is made bold, and whether it is
    /// slanted, where that is one of a face
    pub(crate) fn lack(&self, font: u64, asked: &FaceQuery) -> Option<(bool, bool)> {
        if !self.any_shown.load(Ordering::Relaxed) {
            return None;
        }
        let faces = self.faces();
        let face = faces.shows(font)?;
        Some(face.axes.lack(&face.descriptors, asked))
    }

    fn note_unloaded(&self, faces: &Faces) {
        let mut in_set = faces.list.iter().filter(|face| face.order.is_some());
        let any_shown = in_set.clone().any(|face| face.shown.is_some());
        self.any_shown.store(any_shown, Ordering::Relaxed);
        let has_settings = in_set.any(Face::has_settings);
        self.has_settings.store(has_settings, Ordering::Relaxed);
        self.any_apart
            .store(!faces.asked.is_empty(), Ordering::Relaxed);
        let any = faces
            .list
            .iter()
            .any(|face| face.order.is_some() && face.state == FaceState::Unloaded);
        self.any_unloaded.store(any, Ordering::Relaxed);
    }

    /// Notes the faces that would show `text`, to be loaded after layout
    pub(crate) fn want<'a>(
        &self,
        fonts: &mut FontContext,
        families: impl IntoIterator<Item = QueryFamily<'a>>,
        asked: FaceQuery,
        text: &str,
    ) {
        let any_unloaded = self.any_unloaded.load(Ordering::Relaxed);
        if !any_unloaded && !self.any_apart.load(Ordering::Relaxed) {
            return;
        }
        let families: Vec<QueryFamily<'a>> = families.into_iter().collect();
        let mut faces = self.faces();
        let name_of = |family: &QueryFamily<'a>| match family {
            QueryFamily::Named(name) => Some(name.to_lowercase()),
            _ => None,
        };
        let names: Vec<Option<String>> = families.iter().map(name_of).collect();
        for name in names.iter().flatten() {
            faces.ask(&mut fonts.collection, name, asked);
        }
        if !any_unloaded {
            return;
        }
        let is_waiting = |name: &String| {
            faces.list.iter().any(|face| {
                face.state == FaceState::Unloaded
                    && !face.is_wanted
                    && face.order.is_some()
                    && face.name == *name
            })
        };
        let Some(last) = names
            .iter()
            .rposition(|name| name.as_ref().is_some_and(is_waiting))
        else {
            return;
        };
        let mut candidates: Vec<Candidate> = Vec::new();
        for (family, name) in families.iter().zip(&names).take(last + 1) {
            let composite = name
                .as_ref()
                .map(|name| faces.composite(name, &asked, false))
                .unwrap_or_default();
            candidates.push(if composite.is_empty() {
                Candidate::Font(installed(fonts, family, &asked))
            } else {
                Candidate::Faces(composite)
            });
        }
        let mut characters: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
        characters.sort_unstable();
        characters.dedup();
        let mut any = false;
        'characters: for c in characters {
            for candidate in &candidates {
                match candidate {
                    Candidate::Font(font)
                        if font.as_ref().is_some_and(|font| has_character(font, c)) =>
                    {
                        continue 'characters;
                    }
                    Candidate::Font(_) => {}
                    Candidate::Faces(composite) => {
                        for &i in composite {
                            let face = &mut faces.list[i];
                            let shows = face.covers(c)
                                && face.font.as_ref().is_none_or(|font| has_character(font, c));
                            if shows {
                                any |= face.state == FaceState::Unloaded;
                                face.is_wanted |= face.state == FaceState::Unloaded;
                                continue 'characters;
                            }
                        }
                    }
                }
            }
        }
        if any {
            self.any_wanted.store(true, Ordering::Relaxed);
        }
    }

    /// [`Self::want`] for the text of an element styled `style`
    pub(crate) fn want_styled(
        &self,
        fonts: &mut FontContext,
        style: &acss::ComputedStyle,
        text: &str,
    ) {
        use crate::acss_to_parley as convert;
        let any = |of: &AtomicBool| of.load(Ordering::Relaxed);
        if !any(&self.any_unloaded) && !any(&self.any_apart) {
            return;
        }
        let asked = FaceQuery::of(style);
        self.want(
            fonts,
            style
                .groups
                .font_family()
                .0
                .iter()
                .map(convert::query_font_family),
            asked,
            text,
        );
    }

    /// How many fonts are registered, and their bytes
    pub(crate) fn memory(&self) -> (usize, usize) {
        let faces = self.faces();
        let mut fonts: Vec<(u64, usize)> = faces
            .list
            .iter()
            .filter_map(|face| face.made.as_ref())
            .map(|font| (font.id(), font.len()))
            .collect();
        let count = fonts.len();
        fonts.sort_unstable();
        fonts.dedup();
        (count, fonts.iter().map(|(_, bytes)| bytes).sum())
    }
}

/// The font file in `bytes` (TrueType, OpenType, a collection, WOFF or WOFF2), decoded; `None` when
/// there is no font in it
fn decoded(bytes: &[u8]) -> Option<Blob<u8>> {
    let blob = Blob::new(Arc::new(crate::decode_font_bytes(bytes).into_owned()));
    is_font(&blob).then_some(blob)
}

fn is_font(blob: &Blob<u8>) -> bool {
    let mut probe = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    !probe.register_fonts(blob.clone(), None).is_empty()
}

/// A rule with nothing but `descriptors`, to have them parsed; those that do not parse are left out
fn rule_of(descriptors: &[(&str, &str)], base: &str) -> Option<(acss::Engine, acss::SheetId)> {
    let mut engine = acss::Engine::new();
    let sheet = engine.add_sheet("@font-face {}", acss::Origin::Author, "", None)?;
    engine.set_sheet_base_url(sheet, Some(base));
    for (name, value) in descriptors {
        let _ = engine.rule_style_set_property(sheet, &[0], name, value, false);
    }
    Some((engine, sheet))
}

/// The value `text` of an `@font-face` descriptor as it is serialized; `None` for one that is not valid
pub fn font_face_descriptor(name: &str, text: &str) -> Option<String> {
    let (engine, sheet) = rule_of(&[(name, text)], "")?;
    let (value, _) = engine.rule_style_get_property(sheet, &[0], name)?;
    (!value.is_empty()).then_some(value)
}

/// The families and the face the `font` shorthand `font` asks for; `None` when it is not valid
fn asked_by(font: &str) -> Option<(Vec<String>, FaceQuery)> {
    const WIDE: [&str; 6] = [
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
        "default",
    ];
    let font = font.trim();
    let is_wide = |word: &str| WIDE.iter().any(|wide| word.eq_ignore_ascii_case(wide));
    if font.is_empty() || font.to_ascii_lowercase().contains("var(") || is_wide(font) {
        return None;
    }
    let style = acss::style_attr_set_property("", "font", font, false)?;
    let value = |name: &str| acss::style_attr_get_property(&style, name);
    let families: Vec<String> = crate::acss_to_parley::canvas_families(&value("font-family"))
        .iter()
        .map(|family| match family {
            parley::FontFamilyName::Named(name) => name.to_string(),
            parley::FontFamilyName::Generic(_) => String::new(),
        })
        .collect();
    let weight = value("font-weight");
    let weight = match weight.as_str() {
        "bolder" => "700",
        "lighter" => "100",
        weight => weight,
    };
    let (style, width) = (value("font-style"), value("font-stretch"));
    let asked = [
        ("font-family", "asked"),
        ("src", "local(asked)"),
        ("font-weight", weight),
        ("font-style", &style),
        ("font-stretch", &width),
    ];
    let (engine, sheet) = rule_of(&asked, "")?;
    let asked = descriptors_of(engine.font_faces(sheet).first()?);
    let query = FaceQuery {
        weight: FontWeight::new(asked.weight.map_or(400.0, |(low, _)| low)),
        style: match asked.style {
            None | Some(FontFaceStyle::Normal) => FontStyle::Normal,
            Some(FontFaceStyle::Italic) => FontStyle::Italic,
            Some(FontFaceStyle::Oblique(angle, _)) => FontStyle::Oblique(Some(angle)),
        },
        width: FontWidth::from_percentage(asked.width.map_or(100.0, |(low, _)| low)),
    };
    (!families.is_empty()).then_some((families, query))
}

/// (a range may be written with its end first)
fn in_order((a, b): (f32, f32)) -> (f32, f32) {
    (a.min(b), a.max(b))
}

fn descriptors_of(rule: &acss::FontFaceRule) -> FaceDescriptors {
    FaceDescriptors {
        weight: rule.weight.map(in_order),
        style: rule.style.map(|style| match style {
            FontFaceStyle::Oblique(low, high) if low == 0.0 && high == 0.0 => FontFaceStyle::Normal,
            FontFaceStyle::Oblique(low, high) => {
                FontFaceStyle::Oblique(low.min(high), low.max(high))
            }
            style => style,
        }),
        width: rule.stretch.map(in_order),
        unicode_range: rule.unicode_range.clone(),
        metrics: MetricsOverride {
            ascent: rule.ascent_override,
            descent: rule.descent_override,
            line_gap: rule.line_gap_override,
            size: (rule.size_adjust != 1.0).then_some(rule.size_adjust),
        },
        variations: rule.variation_settings.clone(),
        features: rule.feature_settings.clone(),
    }
}

/// The sources of a rule that can be tried
fn sources_of(rule: &acss::FontFaceRule) -> Vec<Source> {
    let sources = rule.sources.iter().filter_map(|source| match source {
        acss::FontFaceSource::Url { url, format, .. } => {
            let format = FontFormat::of(url, format.as_deref());
            let source = Source::Url(Url::parse(url).ok()?, format);
            format.is_read().then_some(source)
        }
        acss::FontFaceSource::Local(name) => Some(Source::Local(name.clone())),
    });
    sources.collect()
}

impl Face {
    fn new(family: String, descriptors: FaceDescriptors, sources: Vec<Source>) -> Self {
        Self {
            id: 0,
            is_scripts: false,
            name: family.to_lowercase(),
            family,
            descriptors,
            state: FaceState::Unloaded,
            sources,
            source: 0,
            is_wanted: false,
            order: None,
            font: None,
            made: None,
            shown: None,
            axes: Axes::default(),
        }
    }

    /// The face a rule declares; `None` when it lacks a family or a source that can be tried
    fn declared(rule: &acss::FontFaceRule) -> Option<Self> {
        let sources = sources_of(rule);
        let family = rule.family.clone().filter(|_| !sources.is_empty())?;
        Some(Self::new(family, descriptors_of(rule), sources))
    }

    fn is_the_same_as(&self, other: &Self) -> bool {
        self.is_scripts == other.is_scripts
            && self.name == other.name
            && self.descriptors == other.descriptors
            && self.sources == other.sources
    }
}

impl BaseDocument {
    /// Something changed which `@font-face` rules are in effect
    pub(crate) fn font_faces_changed(&mut self) {
        self.font_faces_dirty = true;
    }

    /// The sheets of the document, in the order of the cascade
    fn sheets_in_order(&self) -> Vec<acss::SheetId> {
        let mut owners: Vec<(crate::NodeId, acss::SheetId)> = self
            .node_sheets
            .iter()
            .map(|(&node, sheet)| (node, sheet.id))
            .collect();
        owners.sort_by(|&(a, _), &(b, _)| self.tree_order(a, b));
        let owned = owners.into_iter().map(|(_, id)| id);
        owned.chain(self.adopted.ids()).collect()
    }

    /// Takes the faces of the `@font-face` rules in effect into the font set
    pub fn update_font_faces(&mut self) {
        if !std::mem::take(&mut self.font_faces_dirty) {
            return;
        }
        let mut rules = Vec::new();
        for sheet in self.sheets_in_order() {
            let faces = self.acss.engine.borrow().font_faces(sheet);
            rules.extend(faces.into_iter().map(|rule| (sheet, rule)));
        }
        let web_fonts = self.nodes.web_fonts.clone();
        let mut faces = web_fonts.faces();
        if rules.is_empty() && faces.list.is_empty() {
            return;
        }
        let was: Vec<(u32, Option<usize>)> = faces
            .list
            .iter()
            .map(|face| (face.id, face.order))
            .collect();
        for face in faces.list.iter_mut().filter(|face| !face.is_scripts) {
            face.order = None;
        }
        faces.rules.clear();
        for (order, (sheet, rule)) in rules.iter().enumerate() {
            let Some(face) = Face::declared(rule) else {
                continue;
            };
            // a rule written twice declares two faces
            let mut known = faces.list.iter().filter(|known| known.order.is_none());
            let id = match known.find(|known| known.is_the_same_as(&face)) {
                Some(known) => known.id,
                None => faces.add(face),
            };
            if let Some(face) = faces.face(id) {
                face.order = Some(order);
            }
            faces.rules.push((*sheet, rule.path.clone(), id));
        }
        let order_of = |id: u32| {
            was.iter()
                .find(|(known, _)| *known == id)
                .and_then(|(_, order)| *order)
        };
        let mut changed: Vec<String> = faces
            .list
            .iter()
            .filter(|face| face.order != order_of(face.id))
            .map(|face| face.name.clone())
            .collect();
        changed.sort_unstable();
        changed.dedup();
        if !changed.is_empty() {
            let mut fonts = lock(&self.font_ctx);
            for name in &changed {
                faces.register_family(&mut fonts.collection, name);
            }
        }
        faces.list.retain(|face| {
            face.is_scripts || face.order.is_some() || face.state != FaceState::Unloaded
        });
        web_fonts.note_unloaded(&faces);
        drop(faces);
        if !changed.is_empty() {
            self.fonts_changed();
        }
    }

    /// Lays text out again where rules about what fonts can do (`@font-feature-values`,
    /// `@font-palette-values`) changed
    pub(crate) fn update_font_rules(&mut self) {
        let rules = self.acss.engine.get_mut().font_rules();
        if self.nodes.web_fonts.set_rules(rules) {
            self.nodes.text_box_trims.changed();
            self.invalidate_inline_contexts();
        }
    }

    /// The fonts text is laid out with, or those it waits for, are others
    fn fonts_changed(&mut self) {
        self.nodes.text_box_trims.changed();
        self.font_generation += 1;
        // The sizes given in units of a font (`ch`, `ex`, `lh`)
        self.acss.engine.get_mut().font_metrics_changed();
        self.invalidate_inline_contexts();
    }

    /// Loads the faces that text or a script asked for. Whether text can be laid out in some already:
    /// those of `data:` URLs and the installed ones
    pub(crate) fn load_wanted_font_faces(&mut self) -> bool {
        let web_fonts = self.nodes.web_fonts.clone();
        if !web_fonts.any_wanted.swap(false, Ordering::Relaxed) {
            return false;
        }
        let mut wanted = Vec::new();
        {
            let mut faces = web_fonts.faces();
            for face in &mut faces.list {
                if std::mem::take(&mut face.is_wanted) && face.state == FaceState::Unloaded {
                    face.state = FaceState::Loading;
                    wanted.push(face.id);
                }
            }
            web_fonts.note_unloaded(&faces);
        }
        self.font_face_changes += u64::from(!wanted.is_empty());
        let mut came = false;
        for id in wanted {
            came |= self.fetch_font_face(id);
        }
        came
    }

    /// Gets the font of a face from the source it is at, or those after it. Whether it is there already
    fn fetch_font_face(&mut self, id: u32) -> bool {
        let web_fonts = self.nodes.web_fonts.clone();
        loop {
            let mut faces = web_fonts.faces();
            let Some(face) = faces.face(id) else {
                return false;
            };
            let Some(source) = face.sources.get(face.source).cloned() else {
                face.state = FaceState::Failed;
                let is_in_set = face.order.is_some();
                self.font_face_changes += 1;
                drop(faces);
                if is_in_set {
                    self.fonts_changed();
                }
                return false;
            };
            // The file of another face
            let there = faces.list.iter().find(|other| {
                other.font.is_some() && other.sources.get(other.source) == Some(&source)
            });
            let font = match (there.and_then(|other| other.font.clone()), &source) {
                (Some(font), _) => {
                    drop(faces);
                    Some(font)
                }
                (None, Source::Local(name)) => {
                    drop(faces);
                    local_font(&mut lock(&self.font_ctx), name)
                }
                (None, Source::Url(url, _)) if url.scheme() == "data" => {
                    drop(faces);
                    crate::net::data_url_bytes(url)
                        .and_then(|bytes| decoded(&bytes))
                        .map(|font| (font, 0))
                }
                (None, Source::Url(url, _)) => {
                    let waiting = faces.fetches.entry(url.to_string()).or_default();
                    waiting.push(id);
                    if waiting.len() == 1 {
                        drop(faces);
                        self.request_font(url.clone());
                    }
                    return false;
                }
            };
            if self.font_came(id, font) {
                return true;
            }
        }
    }

    /// The font of a face's source, or none. Whether the face is loaded; it goes on to its next
    /// source otherwise
    fn font_came(&mut self, id: u32, font: Option<(Blob<u8>, u32)>) -> bool {
        let web_fonts = self.nodes.web_fonts.clone();
        let mut faces = web_fonts.faces();
        let Some(face) = faces
            .face(id)
            .filter(|face| face.state == FaceState::Loading)
        else {
            return true;
        };
        let Some(font) = font else {
            face.source += 1;
            return false;
        };
        face.font = Some(font);
        face.state = FaceState::Loaded;
        self.font_face_changes += 1;
        if face.order.is_some() {
            let name = face.name.clone();
            self.register_faces(&web_fonts, faces, &name);
        }
        true
    }

    /// The answer to a fetch of a font
    pub(crate) fn font_file_came(&mut self, url: &str, bytes: Option<Bytes>) {
        let web_fonts = self.nodes.web_fonts.clone();
        let waiting = web_fonts.faces().fetches.remove(url).unwrap_or_default();
        let font = bytes
            .map(|bytes| Blob::new(Arc::new(bytes)))
            .filter(is_font);
        for id in waiting {
            if !self.font_came(id, font.clone().map(|font| (font, 0))) {
                self.fetch_font_face(id);
            }
        }
    }

    /// Goes up whenever the state of a face changes
    pub fn font_face_changes(&self) -> u64 {
        self.font_face_changes
    }

    /// The faces the `@font-face` rules in effect declare, in the order of the rules
    pub fn declared_font_faces(&mut self) -> Vec<DeclaredFontFace> {
        self.update_font_faces();
        let faces = self.nodes.web_fonts.faces();
        let engine = self.acss.engine.borrow();
        let declared = faces.rules.iter().filter_map(|(sheet, path, id)| {
            let value = |name: &'static str| {
                let (value, _) = engine.rule_style_get_property(*sheet, path, name)?;
                (!value.is_empty()).then_some((name, value))
            };
            Some(DeclaredFontFace {
                id: *id,
                family: faces
                    .list
                    .iter()
                    .find(|face| face.id == *id)?
                    .family
                    .clone(),
                descriptors: DESCRIPTORS.into_iter().filter_map(value).collect(),
            })
        });
        declared.collect()
    }

    pub fn font_face_state(&self, id: u32) -> Option<FaceState> {
        let mut faces = self.nodes.web_fonts.faces();
        faces.face(id).map(|face| face.state)
    }

    /// Whether a face in the font set is being loaded, or will be once layout is done
    pub fn is_loading_font_faces(&self) -> bool {
        let faces = self.nodes.web_fonts.faces();
        faces.list.iter().any(|face| {
            face.order.is_some() && (face.is_wanted || face.state == FaceState::Loading)
        })
    }

    /// Loads a face, used or not (`FontFace.load()`)
    pub fn load_font_face(&mut self, id: u32) {
        let web_fonts = self.nodes.web_fonts.clone();
        if let Some(face) = web_fonts
            .faces()
            .face(id)
            .filter(|face| face.state == FaceState::Unloaded)
        {
            face.is_wanted = true;
            web_fonts.any_wanted.store(true, Ordering::Relaxed);
        }
        self.load_wanted_font_faces();
    }

    /// The faces of the font set that the CSS `font` shorthand `font` would show characters of `text`
    /// in, whether they loaded or not
    /// (<https://drafts.csswg.org/css-font-loading/#find-the-matching-font-faces>); `None` when it is not valid
    pub fn font_faces_for(&mut self, font: &str, text: &str) -> Option<Vec<u32>> {
        let (families, asked) = asked_by(font)?;
        self.update_font_faces();
        let faces = self.nodes.web_fonts.faces();
        let mut found = Vec::new();
        for family in families {
            for i in faces.composite(&family.to_lowercase(), &asked, true) {
                let face = &faces.list[i];
                if text.chars().any(|c| face.covers(c)) && !found.contains(&face.id) {
                    found.push(face.id);
                }
            }
        }
        Some(found)
    }

    /// A face a script makes of a `src` descriptor; `None` when `src` has no source that can be tried
    pub fn font_face_from_sources(
        &mut self,
        family: &str,
        src: &str,
        base: &str,
        descriptors: &[(&str, &str)],
    ) -> Option<u32> {
        let mut rule = vec![("src", src)];
        rule.extend(descriptors);
        let (engine, sheet) = rule_of(&rule, base)?;
        let rule = engine.font_faces(sheet).into_iter().next()?;
        let sources = sources_of(&rule);
        let face = Face::new(family.to_owned(), descriptors_of(&rule), sources);
        (!face.sources.is_empty()).then(|| self.add_script_face(face))
    }

    /// A face a script makes of a font file; `None` when there is no font in it
    pub fn font_face_from_bytes(
        &mut self,
        family: &str,
        file: &[u8],
        descriptors: &[(&str, &str)],
    ) -> Option<u32> {
        let font = decoded(file)?;
        let (engine, sheet) = rule_of(descriptors, "")?;
        let rule = engine.font_faces(sheet).into_iter().next()?;
        let face = Face::new(family.to_owned(), descriptors_of(&rule), Vec::new());
        Some(self.add_script_face(Face {
            font: Some((font, 0)),
            state: FaceState::Loaded,
            ..face
        }))
    }

    fn add_script_face(&mut self, face: Face) -> u32 {
        self.nodes.web_fonts.faces().add(Face {
            is_scripts: true,
            ..face
        })
    }

    /// Gives a face of a script another family and other descriptors
    pub fn describe_font_face(&mut self, id: u32, family: &str, descriptors: &[(&str, &str)]) {
        let Some((engine, sheet)) = rule_of(descriptors, "") else {
            return;
        };
        let Some(rule) = engine.font_faces(sheet).into_iter().next() else {
            return;
        };
        let web_fonts = self.nodes.web_fonts.clone();
        let mut faces = web_fonts.faces();
        let Some(face) = faces.face(id).filter(|face| face.is_scripts) else {
            return;
        };
        let old = (face.name.clone(), face.order.take());
        {
            // out of the family it was in, by what it was filed under there
            let mut fonts = lock(&self.font_ctx);
            faces.register_family(&mut fonts.collection, &old.0);
        }
        let Some(face) = faces.face(id) else { return };
        family.clone_into(&mut face.family);
        face.name = family.to_lowercase();
        face.descriptors = descriptors_of(&rule);
        face.made = None;
        face.shown = None;
        face.order = old.1;
        if face.order.is_some() {
            let name = face.name.clone();
            self.register_faces(&web_fonts, faces, &name);
        }
    }

    /// Takes a face of a script into the font set, after those that are there, or out of it
    pub fn put_font_face_in_set(&mut self, id: u32, is_in_set: bool) {
        /// After every `@font-face` rule
        const FIRST: usize = usize::MAX / 2;
        let web_fonts = self.nodes.web_fonts.clone();
        let mut faces = web_fonts.faces();
        let scripts = faces.list.iter().filter(|face| face.is_scripts);
        let last = scripts.filter_map(|face| face.order).max();
        let Some(face) = faces.face(id).filter(|face| face.is_scripts) else {
            return;
        };
        if face.order.is_some() == is_in_set {
            return;
        }
        face.order = is_in_set.then(|| last.map_or(FIRST, |last| last + 1));
        let name = face.name.clone();
        self.register_faces(&web_fonts, faces, &name);
    }

    /// Forgets a face of a script
    pub fn drop_font_face(&mut self, id: u32) {
        self.put_font_face_in_set(id, false);
        let mut faces = self.nodes.web_fonts.faces();
        faces.list.retain(|face| face.id != id || !face.is_scripts);
    }

    fn register_faces(
        &mut self,
        web_fonts: &WebFonts,
        mut faces: MutexGuard<'_, Faces>,
        name: &str,
    ) {
        faces.register_family(&mut lock(&self.font_ctx).collection, name);
        web_fonts.note_unloaded(&faces);
        drop(faces);
        self.fonts_changed();
    }
}

fn lock(fonts: &Mutex<FontContext>) -> MutexGuard<'_, FontContext> {
    fonts.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DocumentConfig;
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::traits::net::{NetHandler, NetProvider, Request};

    const REGULAR: &[u8] = include_bytes!("../assets/test-fonts/go-regular.ttf");
    const MONO: &[u8] = include_bytes!("../assets/test-fonts/go-mono.ttf");

    /// Answers for the font files of the page at once, and keeps what was asked for
    #[derive(Default)]
    struct Files(Mutex<Vec<String>>);

    impl Files {
        fn asked(&self) -> Vec<String> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    impl NetProvider for Files {
        fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
            let path = request.url.path().trim_start_matches('/').to_owned();
            let url = request.url.to_string();
            match path.split('.').next() {
                Some("regular") => handler.bytes(url, Bytes::from_static(REGULAR)),
                Some("mono") => handler.bytes(url, Bytes::from_static(MONO)),
                Some("tall") => handler.bytes(url, tall()),
                Some("broken") => handler.bytes(url, Bytes::from_static(b"no font at all")),
                _ => handler.failed(url),
            }
            self.0.lock().unwrap().push(path);
        }
    }

    /// Go Regular, whose small letters are said to be as high as its em
    fn tall() -> Bytes {
        let mut font = REGULAR.to_vec();
        let word = |font: &[u8], at: usize| {
            u32::from_be_bytes(font[at..at + 4].try_into().unwrap()) as usize
        };
        let tables = usize::from(u16::from_be_bytes([font[4], font[5]]));
        let table = |tag: &[u8]| {
            let entry = (0..tables).map(|i| 12 + 16 * i);
            let entry = entry.into_iter().find(|at| &font[*at..at + 4] == tag);
            word(&font, entry.unwrap() + 8)
        };
        let (os2, head) = (table(b"OS/2"), table(b"head"));
        font.copy_within(head + 18..head + 20, os2 + 86);
        font.into()
    }

    /// A page of `css` with `body`, whose own fonts are Go Mono as `sans-serif` alone
    fn styled(css: &str, body: &str) -> (BaseDocument, Arc<Files>) {
        let net = Arc::new(Files::default());
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            base_url: Some("http://test.local/".into()),
            net_provider: Some(net.clone()),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let html = format!(
            "<style>span {{ display: inline-block; white-space: nowrap; font-size: 20px }} {css}</style>{body}"
        );
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        settle(&mut doc);
        (doc, net)
    }

    fn settle(doc: &mut BaseDocument) {
        for _ in 0..4 {
            doc.resolve(0.0);
            doc.handle_messages();
        }
        doc.resolve(0.0);
    }

    fn width_of(doc: &BaseDocument, id: &str) -> f32 {
        let node = doc.get_element_by_id(id).unwrap();
        doc.nodes[node].unrounded_layout().size.width
    }

    /// Twenty characters of Go Mono are 240px wide at 20px
    const WIDE: &str = "iiiiiiiiiiiiiiiiiiii";

    #[test]
    fn a_face_loads_when_text_would_be_shown_in_it() {
        let css = "@font-face { font-family: A; src: url(regular.ttf) }
             @font-face { font-family: A; font-weight: 700; src: url(regular.ttf?bold) }
             @font-face { font-family: A; font-style: italic; src: url(regular.italic) }
             @font-face { font-family: Unused; src: url(mono.ttf) }";
        let (mut doc, net) = styled(
            css,
            "<span id=t style='font-family: sans-serif'>text</span>",
        );
        assert_eq!(net.asked(), [""; 0]);
        assert!(!doc.is_loading_font_faces());
        let t = doc.get_element_by_id("t").unwrap();
        doc.set_style_property(t, "font-family", "a, sans-serif");
        settle(&mut doc);
        assert_eq!(net.asked(), ["regular.ttf"]);
        doc.set_style_property(t, "font-style", "italic");
        settle(&mut doc);
        assert_eq!(net.asked(), ["regular.italic"]);
        doc.set_style_property(t, "font-style", "normal");
        settle(&mut doc);
        assert_eq!(net.asked(), [""; 0]);
    }

    #[test]
    fn sizes_in_units_of_a_font_follow_the_face_that_arrives() {
        let css = "@font-face { font-family: A; src: url(tall.ttf) }
             span { font-family: A, sans-serif; width: 10ex }";
        let (mut doc, net) = styled(css, "<span id=t>i</span>");
        assert_eq!(net.asked(), ["tall.ttf"]);
        assert!((width_of(&doc, "t") - 200.0).abs() < 0.1);
        let t = doc.get_element_by_id("t").unwrap();
        doc.set_style_property(t, "font-family", "sans-serif");
        settle(&mut doc);
        let short = width_of(&doc, "t");
        assert!((short - 106.0).abs() < 1.0, "{short}");
    }

    #[test]
    fn fields_take_the_face_declared_after_them() {
        let css = format!(
            "input, select, li {{ font: 20px A, sans-serif; padding: 0; border: 0 }}
             .content {{ field-sizing: content }} li {{ list-style-type: '{WIDE}' }}"
        );
        let body = format!(
            "<style id=s></style><input id=hint class=content placeholder={WIDE}><br>
             <input id=value class=content value={WIDE}><br>
             <select id=choice><option>{WIDE}</select><ul><li id=item></ul>"
        );
        let css = css.as_str();
        let marker = |doc: &BaseDocument| {
            let item = doc.get_node(doc.get_element_by_id("item").unwrap());
            item.unwrap().outside_marker_place().unwrap().width()
        };
        let (mut doc, net) = styled(css, &body);
        let [hint, value, choice] = ["hint", "value", "choice"].map(|field| width_of(&doc, field));
        let item = marker(&doc);
        assert!(net.asked().is_empty());
        let sheet = doc.get_element_by_id("s").unwrap();
        let mut mutator = doc.mutate();
        let face = mutator.create_text_node("@font-face { font-family: A; src: url(regular.ttf) }");
        mutator.append_children(sheet, &[face]);
        drop(mutator);
        settle(&mut doc);
        assert_eq!(net.asked(), ["regular.ttf"]);
        assert!(
            width_of(&doc, "hint") < hint * 0.6,
            "a narrow letter in place of one of 12 px"
        );
        assert!(width_of(&doc, "value") < value * 0.6);
        assert!(width_of(&doc, "choice") < choice * 0.8);
        assert!(marker(&doc) < item * 0.6);
    }

    #[test]
    fn a_font_that_only_measures_is_loaded() {
        let face = "@font-face { font-family: A; src: url(tall.ttf) } ";
        let sized = "span { font-family: A, sans-serif; width: 10ex }";
        let (doc, net) = styled(&format!("{face}{sized}"), "<span id=t></span>");
        assert_eq!(net.asked(), ["tall.ttf"]);
        assert!((width_of(&doc, "t") - 200.0).abs() < 0.1);
        let (_, net) = styled(
            &format!("{face} p {{ font-family: A }}"),
            "<p><span style='font-family: sans-serif'></span></p>",
        );
        assert_eq!(net.asked(), ["tall.ttf"], "the line around a box");
        let (_, net) = styled(
            &format!("{face} p {{ font-family: A; width: 10em }}"),
            "<p></p>",
        );
        assert_eq!(net.asked(), [""; 0]);
    }

    #[test]
    fn a_face_shows_the_characters_of_its_unicode_range() {
        let css = "@font-face { font-family: A; src: url(regular.latin); unicode-range: U+61-7A }
             @font-face { font-family: A; src: url(mono.capitals); unicode-range: U+41-5A }
             @font-face { font-family: A; src: url(regular.greek); unicode-range: U+370-3FF }
             @font-face { font-family: All; src: url(regular.all) }
             #letters, #capitals { font-family: A } #all { font-family: All }";
        let (doc, net) = styled(css, &format!("<span id=letters>{WIDE}</span>"));
        assert_eq!(net.asked(), ["regular.latin"]);
        let narrow = width_of(&doc, "letters");
        assert!(narrow < 120.0, "{narrow}");

        let body = format!(
            "<span id=letters>{WIDE}TT</span><br><span id=capitals>TT</span><br><span id=all>{WIDE}</span>"
        );
        let (doc, net) = styled(css, &body);
        let mut asked = net.asked();
        asked.sort_unstable();
        assert_eq!(asked, ["mono.capitals", "regular.all", "regular.latin"]);
        assert!((width_of(&doc, "capitals") - 24.0).abs() < 0.1);
        let sum = width_of(&doc, "all") + 24.0;
        assert!((width_of(&doc, "letters") - sum).abs() < 0.1);
    }

    #[test]
    fn the_last_declared_face_shows_a_character_two_have() {
        let css = "@font-face { font-family: A; src: url(regular.ttf) } @font-face { font-family: A; src: url(mono.ttf) }
             span { font-family: A }";
        let (doc, net) = styled(css, &format!("<span id=t>{WIDE}</span>"));
        assert_eq!(net.asked(), ["mono.ttf"]);
        assert!((width_of(&doc, "t") - 240.0).abs() < 0.1);
        let css = css
            .replace("regular", "x")
            .replace("mono", "regular")
            .replace('x', "mono");
        let (doc, net) = styled(&css, &format!("<span id=t>{WIDE}</span>"));
        assert_eq!(net.asked(), ["regular.ttf"]);
        assert!(width_of(&doc, "t") < 120.0);
    }

    #[test]
    fn a_source_that_brings_no_font_is_followed_by_the_next() {
        let css = "@font-face { font-family: A; src: url(gone.ttf), url(x.svg) format('svg'), url(broken.ttf), url(regular.ttf), url(mono.ttf) }
             @font-face { font-family: B; src: url(gone.b) } span { font-family: A } #b { font-family: B, A }";
        let (doc, net) = styled(
            css,
            &format!("<span id=t>{WIDE}</span><br><span id=b>{WIDE}</span>"),
        );
        let asked = net.asked();
        assert_eq!(asked, ["gone.ttf", "gone.b", "broken.ttf", "regular.ttf"]);
        let narrow = width_of(&doc, "t");
        assert!(narrow < 120.0, "{narrow}");
        // text whose face failed is in the next family of its list
        assert_eq!(width_of(&doc, "b"), narrow);
        assert!(!doc.is_loading_font_faces());
    }

    #[test]
    fn a_face_leaves_with_its_rule_and_is_not_fetched_again() {
        let css = "span { font-family: A, sans-serif }";
        let (mut doc, net) = styled(
            css,
            &format!("<style id=s></style><span id=t>{WIDE}</span>"),
        );
        let own = doc.get_element_by_id("s").unwrap();
        let url = Url::parse("http://test.local/").unwrap();
        let face = "@font-face { font-family: A; src: url(regular.ttf) }";
        for turn in 0..2 {
            assert!((width_of(&doc, "t") - 240.0).abs() < 0.1);
            doc.set_node_sheet(own, face, url.clone(), None);
            settle(&mut doc);
            assert!(width_of(&doc, "t") < 120.0);
            assert_eq!(net.asked().len(), usize::from(turn == 0));
            doc.set_node_sheet(own, "", url.clone(), None);
            settle(&mut doc);
        }
        // Other descriptors are another face, whose file is there
        let bold = "@font-face { font-family: A; font-weight: 700; src: url(regular.ttf) }";
        doc.set_node_sheet(own, bold, url, None);
        settle(&mut doc);
        assert!(width_of(&doc, "t") < 120.0);
        assert_eq!(net.asked(), [""; 0]);
    }

    #[test]
    fn a_font_in_the_page_is_there_from_the_first_layout() {
        use std::fmt::Write as _;
        let mut url = String::from("data:font/ttf,");
        for byte in REGULAR {
            let _ = write!(url, "%{byte:02x}");
        }
        let net = Arc::new(Files::default());
        let config = DocumentConfig {
            net_provider: Some(net.clone()),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let html = format!(
            "<style>@font-face {{ font-family: A; src: url({url}) }} span {{ display: inline-block; font: 20px A }}</style><span id=t>{WIDE}</span>"
        );
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        assert!(width_of(&doc, "t") < 120.0);
        assert_eq!(net.asked(), [""; 0]);
    }

    #[test]
    fn every_kind_of_text_asks_for_its_face() {
        let bodies = [
            "<input value=text>",
            "<input placeholder=text>",
            "<textarea>text</textarea>",
            "<select><option>text</select>",
            "<ol><li style='font-family: sans-serif'><li></ol><ul style='list-style-type: \"text\"'><li>x</ul>",
            #[cfg(feature = "svg")]
            "<svg width=100 height=50><text y=20>text</text></svg>",
        ];
        for body in bodies {
            let css = "@font-face { font-family: A; src: url(regular.ttf); unicode-range: U+74 }
                 input, textarea, select, ul, svg { font-family: A }";
            let (_, net) = styled(css, body);
            assert_eq!(net.asked(), ["regular.ttf"], "{body}");
        }
        let css = "@font-face { font-family: A; src: url(regular.ttf) } input { font-family: A }";
        let (_, net) = styled(css, "<input>");
        assert_eq!(
            net.asked(),
            ["regular.ttf"],
            "it makes the line of an empty one"
        );
        let css = "@font-face { font-family: A; src: url(regular.ttf); unicode-range: U+78 } input { font-family: A }";
        let (mut doc, net) = styled(css, "<input id=t>");
        assert_eq!(net.asked(), [""; 0]);
        let input = doc.get_element_by_id("t").unwrap();
        doc.with_text_input(input, |mut driver| driver.insert_or_replace_selection("x"));
        settle(&mut doc);
        assert_eq!(net.asked(), ["regular.ttf"]);
        let (mut doc, net) = styled(css, "");
        let font = crate::CanvasFont {
            css: "font: 20px B, A",
            lang: None,
            rtl: false,
        };
        doc.layout_canvas_text("text", &font);
        settle(&mut doc);
        assert_eq!(net.asked(), ["regular.ttf"]);
    }

    #[test]
    fn a_script_sees_the_faces_of_rules_and_loads_them() {
        let css = "@font-face { font-family: A; src: url(regular.ttf); font-weight: bold; font-stretch: 75% }
             @font-face { font-family: 'B b'; src: url(gone.ttf) } @font-face { font-family: 'B b'; src: url(gone.ttf) }
             @font-face { font-family: C } @font-face { src: url(gone.ttf) } @font-face { font-family: D; src: url(x) format(no) }
             @media print { @font-face { font-family: E; src: url(gone.ttf) } }";
        let (mut doc, net) = styled(css, "");
        let faces = doc.declared_font_faces();
        let told: Vec<_> = faces
            .iter()
            .map(|face| (&*face.family, face.descriptors.clone()))
            .collect();
        let first = vec![
            ("font-weight", "bold".to_owned()),
            ("font-stretch", "75%".to_owned()),
        ];
        assert_eq!(told, [("A", first), ("B b", vec![]), ("B b", vec![])]);
        let [a, b, c] = [faces[0].id, faces[1].id, faces[2].id];
        assert_ne!(b, c);
        assert_eq!(doc.font_face_state(a), Some(FaceState::Unloaded));
        let before = doc.font_face_changes();
        doc.load_font_face(a);
        doc.load_font_face(b);
        assert_eq!(doc.font_face_state(a), Some(FaceState::Loading));
        assert!(doc.is_loading_font_faces() && doc.font_face_changes() > before);
        settle(&mut doc);
        assert_eq!(net.asked(), ["regular.ttf", "gone.ttf"]);
        assert_eq!(doc.font_face_state(a), Some(FaceState::Loaded));
        assert_eq!(doc.font_face_state(b), Some(FaceState::Failed));
        assert_eq!(doc.font_face_state(c), Some(FaceState::Unloaded));
    }

    #[test]
    fn a_face_of_a_script_loads_in_the_set_when_text_uses_it() {
        let html = format!("<span id=t style='font-family: Own, sans-serif'>{WIDE}</span>");
        let (mut doc, net) = styled("", &html);
        let base = "http://test.local/";
        assert_eq!(doc.font_face_from_sources("Own", "junk", base, &[]), None);
        assert_eq!(
            doc.font_face_from_sources("Own", "url(x) format(no)", base, &[]),
            None
        );
        let face = doc
            .font_face_from_sources("own", "url(gone.ttf), url(regular.ttf)", base, &[])
            .unwrap();
        settle(&mut doc);
        assert_eq!(net.asked(), [""; 0]);
        doc.put_font_face_in_set(face, true);
        settle(&mut doc);
        assert_eq!(net.asked(), ["gone.ttf", "regular.ttf"]);
        assert!(width_of(&doc, "t") < 120.0);
        doc.describe_font_face(face, "Else", &[]);
        settle(&mut doc);
        assert!(width_of(&doc, "t") > 239.0);
        doc.describe_font_face(face, "Own", &[("unicode-range", "U+6A")]);
        settle(&mut doc);
        assert!(width_of(&doc, "t") > 239.0);
        doc.describe_font_face(face, "Own", &[("unicode-range", "U+69")]);
        settle(&mut doc);
        assert!(width_of(&doc, "t") < 120.0);
        assert_eq!(doc.font_faces_for("16px own", "i"), Some(vec![face]));
        assert_eq!(doc.font_faces_for("16px own", "a"), Some(vec![]));
        doc.drop_font_face(face);
        settle(&mut doc);
        assert!(width_of(&doc, "t") > 239.0);
        assert_eq!(doc.font_face_state(face), None);
    }

    #[test]
    fn the_faces_a_font_shorthand_asks_for() {
        let css = "@font-face { font-family: A; src: url(regular.ttf) } @font-face { font-family: A; font-weight: 700; src: url(regular.ttf) }
             @font-face { font-family: 'B b'; src: url(regular.ttf) }";
        let (mut doc, _) = styled(css, "");
        let ids: Vec<u32> = doc
            .declared_font_faces()
            .iter()
            .map(|face| face.id)
            .collect();
        let mut asked = |font: &str| doc.font_faces_for(font, "x");
        assert_eq!(asked("16px a"), Some(vec![ids[0]]));
        assert_eq!(
            asked("italic 500 16px A, 'b B'"),
            Some(vec![ids[0], ids[2]])
        );
        assert_eq!(asked("bolder 16px serif, A"), Some(vec![ids[1]]));
        assert_eq!(asked("16px nothing"), Some(vec![]));
        for wrong in [
            "16px",
            "A",
            "",
            "inherit",
            "medium inherit",
            "var(--x) serif",
            "revert-layer",
        ] {
            assert_eq!(asked(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn descriptors_are_told_as_they_are_serialized() {
        for (name, value, told) in [
            ("font-weight", "BOLD", Some("bold")),
            ("font-weight", "100 900", Some("100 900")),
            ("font-weight", "bolder", None),
            ("font-style", "oblique 10deg", Some("oblique 10deg")),
            ("font-style", "inherit", None),
            ("font-style", "", None),
            ("font-stretch", "-1%", None),
            (
                "unicode-range",
                "U+0025-00FF, u+4??",
                Some("U+25-FF, U+400-4FF"),
            ),
            ("size-adjust", "90%", Some("90%")),
            ("ascent-override", "10px", None),
            ("font-weight", "400; src: url(x)", None),
        ] {
            assert_eq!(
                font_face_descriptor(name, value).as_deref(),
                told,
                "{name}: {value}"
            );
        }
    }

    #[test]
    fn a_face_has_the_metrics_its_rule_gives_it() {
        let height_and_width = |descriptors: &str| {
            let css = format!(
                "@font-face {{ font-family: A; src: url(mono.ttf); {descriptors} }} span {{ font-family: A; line-height: normal }}"
            );
            let (doc, _) = styled(&css, &format!("<span id=t>{WIDE}</span>"));
            let size = doc.nodes[doc.get_element_by_id("t").unwrap()]
                .unrounded_layout()
                .size;
            (size.height, size.width.round())
        };
        assert_eq!(
            height_and_width("ascent-override: 100%; descent-override: 50%; line-gap-override: 0%"),
            (30.0, 240.0)
        );
        assert_eq!(
            height_and_width(
                "ascent-override: 100%; descent-override: 50%; line-gap-override: 25%"
            ),
            (35.0, 240.0)
        );
        assert_eq!(
            height_and_width(
                "ascent-override: 100%; descent-override: 50%; line-gap-override: 0%; size-adjust: 150%"
            ),
            (45.0, 360.0)
        );
    }

    #[test]
    fn faces_of_one_file_with_the_same_metrics_share_a_font() {
        let faces: String = ["a", "b", "c"]
            .iter()
            .map(|family| {
                let size = if *family == "c" { 90 } else { 80 };
                format!("@font-face {{ font-family: {family}; src: url(regular.ttf); size-adjust: {size}% }}")
            })
            .collect();
        let body = "<p style='font-family: a'>t<b style='font-family: b'>t</b><i style='font-family: c'>t</i>";
        let (doc, _) = styled(&faces, body);
        let faces = doc.nodes.web_fonts.faces();
        let shown = faces
            .list
            .iter()
            .map(|face| face.made.as_ref().unwrap().id());
        assert_eq!(shown.collect::<crate::maps::HashSet<_>>().len(), 2);
    }

    /// Go Mono is 12px a character at 20px, Go Regular less
    #[test]
    fn text_is_in_the_face_nearest_to_what_it_asks_for() {
        let css = "@font-face { font-family: A; src: url(mono.ttf); font-weight: 100 300 }
            @font-face { font-family: A; src: url(regular.ttf); font-weight: 600 400 }
            @font-face { font-family: A; src: url(mono.ttf); font-weight: 400; font-style: italic }
            span { font-family: A }";
        let text = |id: &str, style: &str| format!("<span id={id} style='{style}'>{WIDE}</span>");
        let body = [
            text("light", "font-weight: 200"),
            text("normal", ""),
            text("bold", "font-weight: 900"),
            text("italic", "font-style: italic; font-weight: 900"),
            text("oblique", "font-style: oblique"),
        ];
        let (doc, _) = styled(css, &body.concat());
        let is_wide = |id: &str| width_of(&doc, id).round() == 240.0;
        assert_eq!(
            ["light", "normal", "bold", "italic", "oblique"].map(is_wide),
            [true, false, false, true, false]
        );
    }

    /// The end of a line in the source is a space of the font that has one: there is no glyph for it
    #[test]
    fn a_line_end_in_the_source_is_as_wide_as_a_space() {
        let css = "@font-face { font-family: A; src: url(regular.ttf); font-weight: 400; size-adjust: 200%; font-feature-settings: 'kern' 0 }
            span { font-family: A, sans-serif }";
        let (doc, _) = styled(css, "<span id=a>t t</span><span id=b>t\nt</span>");
        assert_eq!(width_of(&doc, "a"), width_of(&doc, "b"));
    }

    #[test]
    fn a_face_measures_only_the_characters_of_its_range() {
        let css = "@font-face { font-family: A; src: url(regular.ttf); unicode-range: U+69 }
            @font-face { font-family: B; src: url(regular.ttf) }
            span { font-family: A, B }";
        let (doc, _) = styled(css, "<span>it</span>");
        let mut fonts = doc.font_ctx.lock().unwrap();
        let fonts = &mut *fonts;
        let mut found = |families: &[&'static str], c| {
            let mut query = fonts.collection.query(&mut fonts.source_cache);
            query.set_families(families.iter().copied());
            crate::font_metrics::find_font_for(&mut query, c).map(|font| font.family.0)
        };
        let (a, b) = (found(&["A"], 'i'), found(&["B"], 't'));
        assert!(a.is_some() && b.is_some() && a != b);
        assert_eq!(found(&["A"], 't'), None);
        assert_eq!((found(&["A", "B"], 'i'), found(&["A", "B"], 't')), (a, b));
    }

    /// The small letters of `tall.ttf` are as high as its em, those of Go Mono half as high
    #[test]
    fn font_size_adjust_goes_by_the_font_of_each_character() {
        let css = "@font-face { font-family: A; src: url(tall.ttf); unicode-range: U+69 }
            @font-face { font-family: B; src: url(tall.ttf); size-adjust: 50% }
            span { font-family: A, sans-serif }
            .b { font-family: B }";
        let body = format!(
            "<span id=whole>{WIDE}</span><span id=half style='font-size-adjust: 0.5'>{WIDE}</span>\
             <span id=mono>tttt</span><span id=wide style='font-size-adjust: 1.06'>tttt</span>\
             <span id=mixed style='font-size-adjust: 0.5'>{WIDE}tttt</span>\
             <span id=mono_half style='font-size-adjust: 0.5'>tttt</span>\
             <span class=b id=b>{WIDE}</span>\
             <span class=b id=b_half style='font-size-adjust: 0.5'>{WIDE}</span>"
        );
        let (doc, _) = styled(css, &body);
        let width = |id: &str| width_of(&doc, id);
        let is_near = |a: f32, b: f32| (a - b).abs() < 0.1;
        assert!(
            is_near(width("half") * 2.0, width("whole")),
            "{}",
            width("half")
        );
        assert!(width("wide") > width("mono") * 1.8, "{}", width("wide"));
        assert!(is_near(width("mixed"), width("half") + width("mono_half")));
        assert!(is_near(width("b") * 2.0, width("whole")), "{}", width("b"));
        // (what is asked for is the size of its letters, whatever the face makes of its size)
        assert!(
            is_near(width("b_half"), width("half")),
            "{}",
            width("b_half")
        );
    }

    /// A machine without Arial has nothing to test here
    #[cfg(all(target_vendor = "apple", feature = "system-fonts"))]
    #[test]
    fn an_installed_font_is_found_by_its_full_and_its_postscript_name() {
        let mut fonts = crate::system_font_ctx();
        let mut name = |asked: &str| {
            let (file, index) = local_font(&mut fonts, asked)?;
            let alone = font_with(&file, index, &MetricsOverride::default())?;
            let font = skrifa::FontRef::new(alone.as_ref()).ok()?;
            use skrifa::MetadataProvider as _;
            Some(
                font.localized_strings(skrifa::string::StringId::POSTSCRIPT_NAME)
                    .next()?
                    .to_string(),
            )
        };
        assert_eq!(name("Arial").as_deref(), Some("ArialMT"));
        assert_eq!(name("arial bold").as_deref(), Some("Arial-BoldMT"));
        assert_eq!(name("Arial-BoldMT").as_deref(), Some("Arial-BoldMT"));
        assert_eq!(name("Helvetica-Bold").as_deref(), Some("Helvetica-Bold"));
        assert_eq!(
            name("HelveticaNeue-LightItalic").as_deref(),
            Some("HelveticaNeue-LightItalic")
        );
        assert_eq!(name("Arial Nothing"), None);
        assert_eq!(name(""), None);
    }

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
        assert_eq!(
            doc.font_face_from_bytes("Scripted", b"not a font at all", &[]),
            None
        );
        let face = doc
            .font_face_from_bytes("Scripted", crate::BULLET_FONT, &[])
            .unwrap();
        assert_eq!(width(&mut doc), serif);
        doc.put_font_face_in_set(face, true);
        let bullet = width(&mut doc);
        assert_ne!(bullet, serif, "the text takes the registered face");
        doc.put_font_face_in_set(face, false);
        assert_eq!(
            width(&mut doc),
            serif,
            "and the fallback once it is removed"
        );
        doc.put_font_face_in_set(face, true);
        assert_eq!(width(&mut doc), bullet);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn svg_text_follows_every_face_change() {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let html = format!(
            "<svg width=700 height=50><text id=t y=30 font-size=20 font-family='Scripted, serif'>{TEXT}</text></svg>"
        );
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        let face = doc
            .font_face_from_bytes("Scripted", crate::BULLET_FONT, &[])
            .unwrap();
        let add = |doc: &mut BaseDocument| doc.put_font_face_in_set(face, true);
        let mut shown = |change: &dyn Fn(&mut BaseDocument)| {
            change(&mut doc);
            doc.resolve(0.0);
            let text = doc.get_element_by_id("t").unwrap();
            doc.svg_box(text).unwrap().1
        };
        let serif = shown(&|_| ());
        let scripted = shown(&add);
        assert_ne!(scripted, serif, "the text takes the registered face");
        assert_eq!(shown(&|doc| doc.put_font_face_in_set(face, false)), serif);
        assert_eq!(shown(&add), scripted);
    }
}
