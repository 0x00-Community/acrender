//! acrender: the SVG judge: paints SVG files and pages, draws the scenes on the CPU (`support/raster.rs`) and compares
//! pictures. It takes what to judge from the environment, and does nothing without it:
//!
//! - `SVG_JUDGE_WPT=dir` (a WPT checkout): the reference tests under `svg/`, or under the directories
//!   in `SVG_JUDGE_WPT_DIRS`, that need no script. A test passes when
//!   it looks like its references say, within its `fuzzy` allowance.
//! - `SVG_JUDGE_PICTURES=dir`: every `*.svg` under `dir` with a `*.png` beside it (resvg's test suite) passes when it
//!   looks like that picture (and `*.html`, at one px per CSS px, `*@2x.html` at two). `SVG_JUDGE_FONTS=dir`: the only fonts there are for those.
//!   `SVG_JUDGE_BROWSER=dir`: the same pictures as a browser shows them, `<name>.png` for `<name>.svg` under
//!   `SVG_JUDGE_PICTURES`, judged on their own (`browser.tsv`): where the two disagree, the browser is right.
//! - `SVG_JUDGE_ENGINE=native`: draws with `acdom::svg` (`DocumentConfig::svg_native`), not usvg.
//! - `SVG_JUDGE_ONLY=text`: only the tests whose name contains it.
//! - `SVG_JUDGE_OUT=dir`: writes `<which>.tsv` (name, result, differing pixels, largest difference) there, and with
//!   `SVG_JUDGE_SHOTS=1` the pictures of each failure.
//! - `SVG_JUDGE_BASELINE=dir`: an earlier `SVG_JUDGE_OUT`; prints what changed.
#![cfg(feature = "svg")]

#[path = "support/raster.rs"]
mod raster;
mod support;
#[path = "support/xml.rs"]
mod xml;

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use acdom::{BaseDocument, UserAgentStyles, UserAgentStylesheet};
use parley::FontContext;
use parley::fontique::{Collection, CollectionOptions, FallbackKey, GenericFamily, Script};
use raster::{Picture, rasterize};

const STACK: usize = 256 << 20;

/// A document of its own fills the window when its `<svg>` says no size (SVG 2 §8.2, `width` and `height` `auto`)
const STANDALONE: &str = "@namespace svg url(http://www.w3.org/2000/svg);
    svg|svg:root { display: block; width: 100%; height: 100%; }";

fn env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        match path.is_dir() {
            true => files(&path, out),
            false => out.push(path),
        }
    }
}

fn styles() -> UserAgentStyles {
    UserAgentStyles::new(vec![
        UserAgentStylesheet::default_sheet(),
        UserAgentStylesheet::parse(STANDALONE),
    ])
}

struct Window {
    size: (u32, u32),
    scale: f32,
}

fn open(root: &Path, file: &Path, window: &Window, fonts: Option<&Path>) -> Option<BaseDocument> {
    let text = String::from_utf8_lossy(&std::fs::read(file).ok()?).into_owned();
    let mut config = support::config(
        window.size.0,
        window.size.1,
        window.scale,
        Some(xml::url_of(root, file)),
    );
    config.default_lang = Some("en".into());
    config.svg_native = std::env::var("SVG_JUDGE_ENGINE").is_ok_and(|engine| engine == "native");
    config.net_provider = Some(xml::provider(root));
    config.ua_styles = Some(styles());
    config.font_ctx = fonts.map(own_fonts);
    let html = file.extension().is_some_and(|e| e == "html" || e == "htm");
    let mut doc = match html {
        true => support::load(&text, config),
        false => xml::load(&text, config)?,
    };
    for _ in 0..4 {
        doc.resolve(0.0);
    }
    Some(doc)
}

fn own_fonts(dir: &Path) -> FontContext {
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    let mut paths = Vec::new();
    files(dir, &mut paths);
    paths.retain(|p| p.extension().is_some_and(|e| e == "ttf" || e == "otf"));
    paths.sort();
    collection.load_fonts_from_paths(paths);
    for (generic, family) in [
        (GenericFamily::Serif, "Noto Serif"),
        (GenericFamily::SansSerif, "Noto Sans"),
        (GenericFamily::Cursive, "Yellowtail"),
        (GenericFamily::Fantasy, "Sedgwick Ave Display"),
        (GenericFamily::Monospace, "Noto Mono"),
    ] {
        let id = collection.family_id(family);
        collection.set_generic_families(generic, id.into_iter());
    }
    for (script, families) in [
        (*b"Arab", &["Amiri"][..]),
        (*b"Deva", &["Noto Sans Devanagari"]),
        (*b"Mlym", &["Noto Sans Malayalam"]),
        (*b"Hani", &["Mplus 1p"]),
        (*b"Hira", &["Mplus 1p"]),
        (*b"Kana", &["Mplus 1p"]),
        (*b"Zyyy", &["Noto Sans", "Mplus 1p", "Noto Color Emoji"]),
    ] {
        let ids: Vec<_> = (families.iter())
            .filter_map(|family| collection.family_id(family))
            .collect();
        assert_eq!(ids.len(), families.len(), "{families:?}");
        collection.set_fallbacks(
            FallbackKey::new(Script::from_bytes(script), None),
            ids.into_iter(),
        );
    }
    let emoji = collection.family_id("Noto Color Emoji");
    collection.set_generic_families(GenericFamily::Emoji, emoji.into_iter());
    FontContext {
        collection,
        source_cache: Default::default(),
    }
}

fn shot(doc: &mut BaseDocument, size: (u32, u32), scale: f32) -> Picture {
    let mut scene = acde_scene::Scene::new();
    acrender::paint_scene(&mut scene, doc, f64::from(scale), size.0, size.1, 0, 0);
    rasterize(&scene, size).on_white()
}

/// How many pixels differ by more than `allowed` in a channel, and the largest difference
fn differing(a: &Picture, b: &Picture, allowed: u8) -> (usize, u8) {
    if (a.width, a.height) != (b.width, b.height) {
        return (usize::MAX, 255);
    }
    let far = |(x, y): (&[u8; 4], &[u8; 4])| x.iter().zip(y).map(|(p, q)| p.abs_diff(*q)).max();
    let pairs = a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0);
    pairs.filter_map(far).fold((0, 0), |(n, most), d| {
        (n + usize::from(d > allowed), most.max(d))
    })
}

/// As [`differing`], but a pixel also matches when it lies within what the other picture shows around it (one pixel
/// each way): two rasterizers place an antialiased edge's coverage differently
fn differing_shape(a: &Picture, b: &Picture, allowed: u8) -> (usize, u8) {
    if (a.width, a.height) != (b.width, b.height) {
        return (usize::MAX, 255);
    }
    let (w, h) = (a.width as usize, a.height as usize);
    let (pa, pb) = (a.rgba.as_chunks::<4>().0, b.rgba.as_chunks::<4>().0);
    let off = |px: &[u8; 4], other: &[[u8; 4]], x: usize, y: usize| -> u8 {
        (0..3)
            .map(|c| {
                let around = (y.saturating_sub(1)..=(y + 1).min(h - 1)).flat_map(|y| {
                    (x.saturating_sub(1)..=(x + 1).min(w - 1)).map(move |x| other[y * w + x][c])
                });
                let (low, high) = around.fold((255, 0), |(l, h), v| (v.min(l), v.max(h)));
                low.saturating_sub(px[c]).max(px[c].saturating_sub(high))
            })
            .max()
            .unwrap_or(0)
    };
    let (mut n, mut most) = (0, 0);
    for y in 0..h {
        for x in 0..w {
            let at = y * w + x;
            let d = off(&pa[at], pb, x, y).max(off(&pb[at], pa, x, y));
            n += usize::from(d > allowed);
            most = most.max(d);
        }
    }
    (n, most)
}

#[derive(Clone)]
struct Outcome {
    result: &'static str,
    pixels: usize,
    most: u8,
}

type Shots = Vec<(String, Picture)>;

/// Judges every case on all cores; a case that panics is `PANIC`
fn judge<C: Sync>(
    which: &str,
    cases: &[(String, C)],
    run: impl Fn(&C) -> (Outcome, Shots) + Sync,
) -> BTreeMap<String, Outcome> {
    let only = std::env::var("SVG_JUDGE_ONLY").unwrap_or_default();
    let (next, all) = (AtomicUsize::new(0), Mutex::new(BTreeMap::new()));
    let out = env("SVG_JUDGE_OUT");
    let shots = std::env::var_os("SVG_JUDGE_SHOTS").is_some();
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, usize::from) {
            let work = || {
                while let Some((name, case)) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if !name.contains(&only) {
                        continue;
                    }
                    let ran = std::panic::catch_unwind(AssertUnwindSafe(|| run(case)));
                    let (outcome, pictures) = ran.unwrap_or_else(|_| {
                        let outcome = Outcome {
                            result: "PANIC",
                            pixels: 0,
                            most: 0,
                        };
                        (outcome, Vec::new())
                    });
                    if let (Some(out), true, "FAIL") = (&out, shots, outcome.result) {
                        let dir = out.join(which).join(name.replace('/', "__"));
                        std::fs::create_dir_all(&dir).unwrap();
                        for (label, p) in &pictures {
                            image::save_buffer(
                                dir.join(format!("{label}.png")),
                                &p.rgba,
                                p.width,
                                p.height,
                                image::ExtendedColorType::Rgba8,
                            )
                            .unwrap();
                        }
                    }
                    all.lock().unwrap().insert(name.clone(), outcome);
                }
            };
            std::thread::Builder::new()
                .stack_size(STACK)
                .spawn_scoped(scope, work)
                .unwrap();
        }
    });
    all.into_inner().unwrap()
}

fn report(which: &str, outcomes: &BTreeMap<String, Outcome>) {
    let mut groups: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for (name, outcome) in outcomes {
        let group = name.split('/').next().unwrap_or("");
        for key in [group, "~ all"] {
            *groups
                .entry(key)
                .or_default()
                .entry(outcome.result)
                .or_default() += 1;
        }
    }
    println!("== {which}");
    for (group, results) in groups {
        let total: usize = results.values().sum();
        let passed = results.get("PASS").copied().unwrap_or(0);
        println!("{group:24} {passed:5} / {total:5}  {results:?}");
    }
    if let Some(out) = env("SVG_JUDGE_OUT") {
        std::fs::create_dir_all(&out).unwrap();
        let rows: String = outcomes
            .iter()
            .map(|(name, o)| format!("{name}\t{}\t{}\t{}\n", o.result, o.pixels, o.most))
            .collect();
        std::fs::write(out.join(format!("{which}.tsv")), rows).unwrap();
    }
    if let Some(baseline) = env("SVG_JUDGE_BASELINE") {
        let before = std::fs::read_to_string(baseline.join(format!("{which}.tsv"))).unwrap();
        let (mut better, mut worse) = (0, 0);
        for row in before.lines() {
            let mut cells = row.split('\t');
            let (Some(name), Some(was)) = (cells.next(), cells.next()) else {
                continue;
            };
            let Some(now) = outcomes.get(name) else {
                continue;
            };
            match (was == "PASS", now.result == "PASS") {
                (false, true) => better += 1,
                (true, false) => {
                    worse += 1;
                    println!(
                        "WORSE {name}: {} ({} px, {})",
                        now.result, now.pixels, now.most
                    );
                }
                _ => {}
            }
        }
        println!("against the baseline: {better} more pass, {worse} no longer do");
    }
}

struct RefTest {
    file: PathBuf,
    /// (the reference, whether the test must look like it)
    refs: Vec<(PathBuf, bool)>,
    /// (largest difference, pixels) the test allows
    fuzzy: (u8, usize),
}

/// The value of attribute `name` in the text of a tag
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    while let Some(at) = rest.find(name) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + name.len()..].trim_start();
        rest = &rest[at + name.len()..];
        let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        if !before.is_some_and(|c| c.is_ascii_whitespace()) {
            continue;
        }
        return match value.chars().next()? {
            q @ ('"' | '\'') => value[1..].split(q).next(),
            _ => value.split([' ', '>', '/', '\n']).next(),
        };
    }
    None
}

fn upper(range: &str) -> usize {
    range
        .rsplit(['-', '='])
        .next()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

/// The static reference tests among the WPT files under `svg/`, or the directories that are asked for
fn reftests(root: &Path) -> Vec<(String, RefTest)> {
    let mut all = Vec::new();
    let dirs = std::env::var("SVG_JUDGE_WPT_DIRS").unwrap_or("svg".into());
    for dir in dirs.split_ascii_whitespace() {
        files(&root.join(dir), &mut all);
    }
    all.sort();
    let mut tests = Vec::new();
    for file in all {
        let kind = file.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !matches!(kind, "svg" | "html" | "htm" | "xht" | "xhtml") {
            continue;
        }
        let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
        if text.contains("<script") || text.contains(":script") || text.contains("reftest-wait") {
            continue;
        }
        let mut refs = Vec::new();
        let mut fuzzy = (0, 0);
        for tag in text.split('<').filter_map(|rest| rest.split('>').next()) {
            let head = tag.split_ascii_whitespace().next().unwrap_or("");
            if head.ends_with("link") {
                let (Some(rel), Some(href)) = (attribute(tag, "rel"), attribute(tag, "href"))
                else {
                    continue;
                };
                let same = match rel {
                    "match" => true,
                    "mismatch" => false,
                    _ => continue,
                };
                let href = href.split(['#', '?']).next().unwrap_or(href);
                let path = match href.strip_prefix('/') {
                    Some(path) => root.join(path),
                    None => file.parent().unwrap().join(href),
                };
                refs.push((path, same));
            } else if head.ends_with("meta") && attribute(tag, "name") == Some("fuzzy") {
                let content = attribute(tag, "content").unwrap_or("");
                let content = content.rsplit(':').next().unwrap_or("");
                if let Some((most, pixels)) = content.split_once(';') {
                    fuzzy = (upper(most).min(255) as u8, upper(pixels));
                }
            }
        }
        if !refs.is_empty() {
            let name = (file.strip_prefix(root.join("svg"))).or_else(|_| file.strip_prefix(root));
            let name = name.unwrap();
            let name = name.to_string_lossy().into_owned();
            tests.push((name, RefTest { file, refs, fuzzy }));
        }
    }
    tests
}

#[test]
fn wpt_reference_tests() {
    let Some(root) = env("SVG_JUDGE_WPT") else {
        return;
    };
    let root = root.canonicalize().unwrap();
    let window = Window {
        size: (800, 600),
        scale: 1.0,
    };
    let outcomes = judge("wpt", &reftests(&root), |test: &RefTest| {
        let shoot = |file: &Path| {
            open(&root, file, &window, None).map(|mut doc| shot(&mut doc, window.size, 1.0))
        };
        let Some(got) = shoot(&test.file) else {
            let outcome = Outcome {
                result: "UNREADABLE",
                pixels: 0,
                most: 0,
            };
            return (outcome, Vec::new());
        };
        let mut shots = vec![("got".to_owned(), got.clone())];
        // as WPT: any `match` reference may match, no `mismatch` may
        let (mut matched, mut wanted, mut worst) = (false, false, (0, 0));
        for (n, (file, same)) in test.refs.iter().enumerate() {
            let Some(reference) = shoot(file) else {
                continue;
            };
            let (pixels, most) = differing(&got, &reference, 2);
            let alike = pixels == 0 || (pixels <= test.fuzzy.1 && most <= test.fuzzy.0);
            shots.push((format!("ref{n}"), reference));
            match same {
                true => {
                    wanted = true;
                    matched |= alike;
                    worst = (pixels, most);
                }
                false if alike => {
                    wanted = true;
                    worst = (0, 0);
                }
                false => {}
            }
        }
        let outcome = Outcome {
            result: if matched || !wanted { "PASS" } else { "FAIL" },
            pixels: worst.0,
            most: worst.1,
        };
        (outcome, shots)
    });
    report("wpt", &outcomes);
}

#[test]
fn pictures() {
    if let Some(root) = env("SVG_JUDGE_PICTURES") {
        let root = root.canonicalize().unwrap();
        compare_pictures("pictures", &root, &root);
        if let Some(browser) = env("SVG_JUDGE_BROWSER") {
            compare_pictures("browser", &root, &browser);
        }
    }
}

/// Judges the `*.svg` under `root` by the pictures of the same names under `expected`
fn compare_pictures(which: &str, root: &Path, expected: &Path) {
    let picture = |file: &Path| {
        let name = file.strip_prefix(root).unwrap();
        expected.join(name).with_extension("png")
    };
    let fonts = env("SVG_JUDGE_FONTS");
    let mut all = Vec::new();
    files(root, &mut all);
    all.sort();
    let cases: Vec<(String, PathBuf)> = all
        .into_iter()
        .filter(|f| f.extension().is_some_and(|e| e == "svg" || e == "html") && picture(f).exists())
        .map(|f| {
            let name = f.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            (name, f)
        })
        .collect();
    let outcomes = judge(which, &cases, |file: &PathBuf| {
        let want = image::open(picture(file)).unwrap().to_rgba8();
        let (width, height) = want.dimensions();
        let want = Picture {
            width,
            height,
            rgba: want.into_raw(),
        }
        .on_white();
        let scale = scale_of(file, width);
        let window = Window {
            size: (
                (width as f32 / scale).round() as u32,
                (height as f32 / scale).round() as u32,
            ),
            scale,
        };
        // the suite's pictures refer to files beside it (`../../../resources`)
        let served = root.parent().unwrap_or(root);
        let Some(mut doc) = open(served, file, &window, fonts.as_deref()) else {
            let outcome = Outcome {
                result: "UNREADABLE",
                pixels: 0,
                most: 0,
            };
            return (outcome, Vec::new());
        };
        let got = shot(&mut doc, (width, height), scale);
        let (pixels, most) = differing_shape(&got, &want, 24);
        let few = (width * height / 2000) as usize;
        let outcome = Outcome {
            result: if pixels <= few { "PASS" } else { "FAIL" },
            pixels,
            most,
        };
        (outcome, vec![("got".into(), got), ("want".into(), want)])
    });
    report(which, &outcomes);
}

/// Device px per CSS px for a picture `width` px wide of the SVG in `file`: its own width in CSS px is its `width`,
/// or its `viewBox`'s when it has none
fn scale_of(file: &Path, width: u32) -> f32 {
    if file.extension().is_some_and(|e| e == "html") {
        let twice = file.to_string_lossy().ends_with("@2x.html");
        return if twice { 2.0 } else { 1.0 };
    }
    let text = String::from_utf8_lossy(&std::fs::read(file).unwrap()).into_owned();
    let tag = text
        .split_once("<svg")
        .and_then(|(_, rest)| rest.split('>').next())
        .unwrap_or("");
    let own = attribute(tag, "width")
        .and_then(|w| w.trim_end_matches("px").parse::<f32>().ok())
        .or_else(|| {
            let view_box = attribute(tag, "viewBox")?;
            let numbers = view_box.split([' ', ',']).filter(|s| !s.is_empty());
            numbers.filter_map(|n| n.parse().ok()).nth(2)
        })
        .filter(|w| *w > 0.0)
        .unwrap_or(200.0);
    width as f32 / own
}
