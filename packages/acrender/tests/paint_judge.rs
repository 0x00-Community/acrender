//! acrender: the paint judge (acss stage 6, consumer E): paints pages into an acde-scene `Scene`
//! and writes each scene as text (`support/dump.rs`), so the scenes painted by two builds of
//! blitz-paint can be compared command by command. The pages are this crate's `tests/pages/*.html`
//! and, with `PAINT_JUDGE_PAGES="dir ..."`, frozen page directories (`index.html` with its sheets,
//! as the layout and text judges load them; viewport 1280 x 800). Each page is painted whole (not
//! just its first viewport) at device scale 1 and 2.
//!
//! - `PAINT_JUDGE_OUT=dir` writes `dir/<page>@<scale>.txt`.
//! - `PAINT_JUDGE_BASELINE=dir` compares with the dumps there and prints, per page, the commands
//!   compared, those that match exactly, those that differ only by float noise, and the edits.
//!   `PAINT_JUDGE_SHOW=n` prints up to n differing commands per page (`PAINT_JUDGE_SHOW_KNOWN=1`:
//!   also those that differ by float noise or 8-bit alpha, see `dump::known_cause`).
//!
//! Also checks, per page, that the fragment cache's frame (`paint_scene_cached`, a first frame and a
//! reused one) is the reference paint's, and after a style change on `#mutate` (own pages) too.

mod support;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use acde_scene::{RenderCommand, Scene};
use acdom::BaseDocument;
use acdom::maps::HashSet;
use support::dump::{self, Dumper};

/// Differences below this (relative for numbers above 1) are float noise, not a different paint
const NOISE: f64 = 1e-4;

struct Page {
    name: String,
    index: PathBuf,
    viewport: (u32, u32),
    base_url: Option<String>,
}

fn own_pages() -> Vec<Page> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pages");
    let mut pages: Vec<Page> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let path = e.ok()?.path();
            (path.extension()? == "html").then(|| Page {
                name: path.file_stem().unwrap().to_string_lossy().into_owned(),
                index: path,
                viewport: (800, 600),
                base_url: None,
            })
        })
        .collect();
    pages.sort_by(|a, b| a.name.cmp(&b.name));
    pages
}

fn frozen_pages() -> Vec<Page> {
    let dirs = std::env::var("PAINT_JUDGE_PAGES").unwrap_or_default();
    dirs.split_whitespace()
        .map(|dir| {
            let dir = Path::new(dir);
            let freeze = std::fs::read_to_string(dir.join("freeze.json")).unwrap_or_default();
            let url = freeze
                .split_once("\"url\": \"")
                .and_then(|(_, rest)| rest.split_once('"'))
                .map_or("https://page.invalid/", |(url, _)| url)
                .to_owned();
            let parent = dir
                .parent()
                .and_then(|p| p.file_name())
                .map_or(String::new(), |n| n.to_string_lossy().into_owned());
            Page {
                name: format!("{parent}-{}", dir.file_name().unwrap().to_string_lossy()),
                index: dir.join("index.html"),
                viewport: (1280, 800),
                base_url: Some(url),
            }
        })
        .collect()
}

fn load(page: &Page, scale: f32) -> BaseDocument {
    let (w, h) = page.viewport;
    let config = support::config(w, h, scale, page.base_url.clone());
    let (mut doc, _missing) = support::load_page(&page.index, config);
    doc.resolve(0.0);
    doc
}

/// The size (device px) painted: the viewport's width, and the page's whole height (at least
/// the viewport's), so everything on the page is painted, not just what is in the first view
fn painted_size(doc: &BaseDocument, page: &Page, scale: f32) -> (u32, u32) {
    let root = doc.root_element();
    let height = root
        .final_layout()
        .size
        .height
        .max(root.scrollable_overflow().height() as f32)
        .clamp(page.viewport.1 as f32, 30_000.0);
    (
        (page.viewport.0 as f32 * scale) as u32,
        (height * scale).ceil() as u32,
    )
}

fn paint(doc: &mut BaseDocument, scale: f32, (w, h): (u32, u32)) -> Scene {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, scale as f64, w, h, 0, 0);
    scene
}

/// The commands of a cached frame: the canvas part, then the pieces, placed
fn flatten(scene: &Scene, pieces: &[acrender::Piece]) -> Vec<RenderCommand> {
    let mut out = scene.commands.clone();
    for piece in pieces {
        for command in &piece.commands[piece.range.clone()] {
            out.push(acrender::placed(command.clone(), piece.transform));
        }
    }
    out
}

/// Panics when the cached frame isn't the reference paint (to float noise)
fn check_cache(
    name: &str,
    frame: &str,
    doc: &mut BaseDocument,
    cache: &mut acrender::PaintCache,
    scale: f32,
    size: (u32, u32),
) {
    let none = HashSet::default();
    let mut reference = Scene::new();
    acrender::paint_scene_reference(
        &mut reference,
        doc,
        (scale as f64, size.0, size.1),
        true,
        &none,
    );
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    acrender::paint_scene_cached(
        &mut scene,
        &mut pieces,
        doc,
        (scale as f64, size.0, size.1),
        cache,
        true,
        &none,
    );
    let mut dumper = Dumper::default();
    let want = dumper.commands(&reference.commands);
    let got = dumper.commands(&flatten(&scene, &pieces));
    assert_eq!(
        want.len(),
        got.len(),
        "{name}: cached {frame} frame has {} commands, the reference {}",
        got.len(),
        want.len()
    );
    for (i, (w, g)) in want.iter().zip(&got).enumerate() {
        assert!(
            dump::same_within(w, g, 1e-6),
            "{name}: cached {frame} frame differs at {i}:\n  reference {w}\n  cached    {g}"
        );
    }
}

#[derive(Default)]
struct Totals {
    pages: usize,
    compared: usize,
    exact: usize,
    noise: usize,
    removed: usize,
    added: usize,
    changed: usize,
    /// Changed commands whose difference is of a known harmless kind (see `dump::known_cause`)
    known: BTreeMap<&'static str, usize>,
}

/// Compares `lines` with the baseline's: (exact, noise, changed, removed, added) and the
/// differing lines (baseline line or "", new line or "")
#[allow(clippy::type_complexity)]
fn compare(
    old: &[String],
    new: &[String],
) -> (
    (usize, usize, usize, usize, usize),
    BTreeMap<&'static str, usize>,
    Vec<(String, String)>,
) {
    // paired on keys (numbers rounded), so commands that differ by noise still pair up
    let keys = |lines: &[String]| lines.iter().map(|l| dump::key(l)).collect::<Vec<_>>();
    let pairs = dump::matches(&keys(old), &keys(new));
    // the runs of lines between matches: (old range, new range)
    let mut gaps = Vec::new();
    let (mut i, mut j) = (0, 0);
    for &(pi, pj) in &pairs {
        gaps.push((i..pi, j..pj));
        i = pi + 1;
        j = pj + 1;
    }
    gaps.push((i..old.len(), j..new.len()));
    let (mut exact, mut noise, mut changed, mut removed, mut added) = (0, 0, 0, 0, 0);
    let mut known = BTreeMap::new();
    let mut shown = Vec::new();
    // `PAINT_JUDGE_SHOW_KNOWN=1`: show the differences of known kinds too
    let show_known = std::env::var_os("PAINT_JUDGE_SHOW_KNOWN").is_some();
    let mut classify = |a: &String, b: &String, shown: &mut Vec<(String, String)>| {
        if a == b {
            exact += 1;
            return;
        }
        let cause = dump::known_cause(a, b, NOISE);
        if cause.is_some() && show_known {
            shown.push((a.clone(), b.clone()));
        }
        match cause {
            Some("noise") => noise += 1,
            Some(cause) => *known.entry(cause).or_default() += 1,
            None => {
                changed += 1;
                shown.push((a.clone(), b.clone()));
            }
        }
    };
    for &(i, j) in &pairs {
        classify(&old[i], &new[j], &mut shown);
    }
    for (o, n) in gaps {
        // lines replaced in place pair up (a changed command); the rest were removed / added
        let paired = o.len().min(n.len());
        for k in 0..paired {
            classify(&old[o.start + k], &new[n.start + k], &mut shown);
        }
        for line in &old[o.start + paired..o.end] {
            removed += 1;
            shown.push((line.clone(), String::new()));
        }
        for line in &new[n.start + paired..n.end] {
            added += 1;
            shown.push((String::new(), line.clone()));
        }
    }
    ((exact, noise, changed, removed, added), known, shown)
}

fn judge(pages: Vec<Page>) {
    let out = std::env::var("PAINT_JUDGE_OUT").ok().map(PathBuf::from);
    let baseline = std::env::var("PAINT_JUDGE_BASELINE")
        .ok()
        .map(PathBuf::from);
    let show: usize = std::env::var("PAINT_JUDGE_SHOW")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if let Some(out) = &out {
        std::fs::create_dir_all(out).unwrap();
    }
    let mut totals = Totals::default();
    let mut kinds: BTreeMap<&'static str, usize> = BTreeMap::new();
    for page in &pages {
        for scale in [1.0f32, 2.0] {
            let mut doc = load(page, scale);
            let size = painted_size(&doc, page, scale);
            let scene = paint(&mut doc, scale, size);
            let lines = Dumper::default().commands(&scene.commands);
            assert!(!lines.is_empty(), "{}@{scale}: nothing painted", page.name);
            let key = format!("{}@{scale}", page.name);
            let mut page_kinds: BTreeMap<&'static str, usize> = BTreeMap::new();
            for line in &lines {
                *page_kinds.entry(dump::kind(line)).or_default() += 1;
            }
            for (k, n) in &page_kinds {
                *kinds.entry(k).or_default() += n;
            }
            if let Some(out) = &out {
                std::fs::write(out.join(format!("{key}.txt")), lines.join("\n") + "\n").unwrap();
            }
            let mut summary = format!("PAGE {key} commands={}", lines.len());
            if let Some(baseline) = &baseline {
                let old: Vec<String> = std::fs::read_to_string(baseline.join(format!("{key}.txt")))
                    .unwrap_or_else(|e| panic!("{key}: no baseline: {e}"))
                    .lines()
                    .map(str::to_owned)
                    .collect();
                let ((exact, noise, changed, removed, added), known, shown) = compare(&old, &lines);
                for (cause, n) in &known {
                    *totals.known.entry(cause).or_default() += n;
                }
                totals.compared += old.len().max(lines.len());
                totals.exact += exact;
                totals.noise += noise;
                totals.changed += changed;
                totals.removed += removed;
                totals.added += added;
                summary += &format!(
                    " baseline={} exact={exact} noise={noise} known={known:?} changed={changed} removed={removed} added={added}",
                    old.len()
                );
                for (a, b) in shown.iter().take(show) {
                    summary += &format!("\n  - {a}\n  + {b}");
                }
            }
            println!("{summary} kinds={page_kinds:?}");
            totals.pages += 1;

            // the fragment cache paints the same frame, first recorded and then reused
            let mut cache = acrender::PaintCache::default();
            check_cache(&key, "first", &mut doc, &mut cache, scale, size);
            check_cache(&key, "reused", &mut doc, &mut cache, scale, size);
            let target = doc
                .tree()
                .iter()
                .find(|(_, n)| {
                    n.element_data()
                        .is_some_and(|e| e.attr(acdom::local_name!("id")) == Some("mutate"))
                })
                .map(|(id, _)| id);
            // a reused frame re-records only the fragments that change every frame (form
            // controls, iframes, canvases): the styles (acss `Arc`s) are kept between frames
            let volatile = cache.stats.recorded;
            check_cache(&key, "reused again", &mut doc, &mut cache, scale, size);
            assert!(
                cache.stats.recorded <= volatile,
                "{key}: a reused frame re-recorded {} fragments ({} reused), the previous one {volatile}",
                cache.stats.recorded,
                cache.stats.reused
            );
            if let Some(target) = target {
                doc.mutate()
                    .set_style_property(target, "outline", "3px solid rgb(9, 99, 199)");
                doc.resolve(0.0);
                check_cache(&key, "restyled", &mut doc, &mut cache, scale, size);
                // an inherited change on an ancestor: the text of every fragment below it
                let body = doc.try_root_element().and_then(|root| {
                    root.children.iter().copied().find(|&c| {
                        doc.get_node(c).is_some_and(|n| {
                            n.data.is_element_with_tag_name(&acdom::local_name!("body"))
                        })
                    })
                });
                if let Some(body) = body {
                    doc.mutate()
                        .set_style_property(body, "color", "rgb(200, 30, 40)");
                    doc.resolve(0.0);
                    check_cache(
                        &key,
                        "restyled (inherited)",
                        &mut doc,
                        &mut cache,
                        scale,
                        size,
                    );
                }
            }
        }
    }
    println!(
        "TOTAL pages={} compared={} exact={} noise={} known={:?} changed={} removed={} added={} kinds={kinds:?}",
        totals.pages,
        totals.compared,
        totals.exact,
        totals.noise,
        totals.known,
        totals.changed,
        totals.removed,
        totals.added
    );
}

/// The judge on this crate's own pages (always runs; compares when `PAINT_JUDGE_BASELINE` is set)
#[test]
fn paint_judge_own_pages() {
    judge(own_pages());
}

/// The judge on frozen pages: `PAINT_JUDGE_PAGES="dir ..."`
#[test]
#[ignore = "page judge, needs PAINT_JUDGE_PAGES"]
fn paint_judge_frozen_pages() {
    judge(frozen_pages());
}
