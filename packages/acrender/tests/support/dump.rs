//! acrender: a scene as text, one line per command, for the paint judge (`paint_judge.rs`) and
//! the tests that look at what was painted. Numbers are written at full precision (Rust's
//! shortest round-trip `Debug`); fonts and images are named by their content (length and a
//! hash), not by blob ids, so a dump is the same from run to run.
#![allow(dead_code)]

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use acde_scene::{Paint, RenderCommand};

/// Content hashes of font and image blobs, by blob id (a font is hashed once, not per run)
#[derive(Default)]
pub struct Dumper {
    blobs: HashMap<u64, String>,
}

impl Dumper {
    fn blob(&mut self, id: u64, data: &[u8]) -> String {
        self.blobs
            .entry(id)
            .or_insert_with(|| {
                let mut hasher = DefaultHasher::new();
                data.hash(&mut hasher);
                format!("{}:{:016x}", data.len(), hasher.finish())
            })
            .clone()
    }

    fn paint(&mut self, paint: &Paint) -> String {
        match paint {
            Paint::Solid(color) => format!("solid{:?}", color.components),
            Paint::Gradient(gradient) => format!("{gradient:?}"),
            Paint::Image(image) => format!(
                "image({}x{} {:?} {:?} {} {:?})",
                image.image.width,
                image.image.height,
                image.image.format,
                image.image.alpha_type,
                self.blob(image.image.data.id(), image.image.data.data()),
                image.sampler,
            ),
        }
    }

    /// One line for `command`
    pub fn command(&mut self, command: &RenderCommand) -> String {
        match command {
            RenderCommand::PushLayer(c) => format!(
                "layer {:?} {:?} alpha={:?} t={:?} clip={:?} filter={:?} backdrop={:?}",
                c.fill, c.blend, c.alpha, c.transform, c.clip, c.filter, c.backdrop_filter
            ),
            RenderCommand::PushClipLayer(c) => {
                format!("clip {:?} t={:?} clip={:?}", c.fill, c.transform, c.clip)
            }
            RenderCommand::PopLayer => "pop".to_owned(),
            RenderCommand::Stroke(c) => format!(
                "stroke {:?} t={:?} brush={} bt={:?} shape={:?}",
                c.style,
                c.transform,
                self.paint(&c.brush),
                c.brush_transform,
                c.shape
            ),
            RenderCommand::Fill(c) => format!(
                "fill {:?} t={:?} brush={} bt={:?} shape={:?}",
                c.fill,
                c.transform,
                self.paint(&c.brush),
                c.brush_transform,
                c.shape
            ),
            RenderCommand::GlyphRun(c) => format!(
                "glyphs font={}#{} size={:?} hint={} coords={:?} embolden={:?} style={:?} brush={} alpha={:?} t={:?} gt={:?} glyphs={:?}",
                self.blob(c.font_data.data.id(), c.font_data.data.data()),
                c.font_data.index,
                c.font_size,
                c.hint,
                c.normalized_coords,
                c.embolden,
                c.style,
                self.paint(&c.brush),
                c.brush_alpha,
                c.transform,
                c.glyph_transform,
                c.glyphs
                    .iter()
                    .map(|g| (g.id, g.x, g.y))
                    .collect::<Vec<_>>(),
            ),
            RenderCommand::BoxShadow(c) => format!(
                "shadow t={:?} rect={:?} color={:?} radius={:?} std_dev={:?}",
                c.transform, c.rect, c.brush.components, c.radius, c.std_dev
            ),
        }
    }

    /// The lines for `commands`
    pub fn commands<'a>(
        &mut self,
        commands: impl IntoIterator<Item = &'a RenderCommand>,
    ) -> Vec<String> {
        commands.into_iter().map(|c| self.command(c)).collect()
    }
}

/// The kind of command a dump line is (its first word, with the brush kind for fills / strokes)
pub fn kind(line: &str) -> &'static str {
    let brush = |line: &str| {
        if line.contains("brush=solid") {
            "solid"
        } else if line.contains("brush=Gradient") {
            "gradient"
        } else {
            "image"
        }
    };
    match line.split(' ').next().unwrap_or("") {
        "layer" if line.contains("compose: DestIn") => "layer/dest-in",
        "layer" => "layer",
        "clip" => "clip",
        "pop" => "pop",
        "stroke" => match brush(line) {
            "solid" => "stroke/solid",
            "gradient" => "stroke/gradient",
            _ => "stroke/image",
        },
        "fill" => match brush(line) {
            "solid" => "fill/solid",
            "gradient" => "fill/gradient",
            _ => "fill/image",
        },
        "glyphs" => match brush(line) {
            "solid" => "glyphs/solid",
            "gradient" => "glyphs/gradient",
            _ => "glyphs/image",
        },
        "shadow" => "shadow",
        _ => "other",
    }
}

/// A line split into its text and its numbers, for comparing with a tolerance
fn tokens(line: &str) -> (String, Vec<f64>) {
    let mut text = String::new();
    let mut numbers = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        let starts_number = c.is_ascii_digit()
            || (c == '-' && bytes.get(i + 1).is_some_and(|b| b.is_ascii_digit()));
        let in_word = i > 0 && (bytes[i - 1] as char).is_ascii_alphanumeric();
        if starts_number && !in_word {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let d = bytes[i] as char;
                let exponent_sign = (d == '-' || d == '+') && matches!(bytes[i - 1], b'e' | b'E');
                if d.is_ascii_digit() || d == '.' || d == 'e' || d == 'E' || exponent_sign {
                    i += 1;
                } else {
                    break;
                }
            }
            match line[start..i].parse::<f64>() {
                Ok(n) => {
                    numbers.push(n);
                    text.push('#');
                }
                Err(_) => text.push_str(&line[start..i]),
            }
            continue;
        }
        text.push(c);
        i += 1;
    }
    (text, numbers)
}

/// Whether two lines differ only by numbers within `tolerance` of each other (absolute, or
/// relative for large numbers)
pub fn same_within(a: &str, b: &str, tolerance: f64) -> bool {
    if a == b {
        return true;
    }
    let ((ta, na), (tb, nb)) = (tokens(a), tokens(b));
    ta == tb
        && na.len() == nb.len()
        && na
            .iter()
            .zip(&nb)
            .all(|(x, y)| (x - y).abs() <= tolerance * x.abs().max(y.abs()).max(1.0))
}

/// `line` with its numbers rounded to 3 decimals: lines that differ by float noise usually get
/// the same key, so a diff of keys pairs them (see [`matches`])
pub fn key(line: &str) -> String {
    let (text, numbers) = tokens(line);
    let mut numbers = numbers.into_iter();
    let mut out = String::with_capacity(line.len());
    for c in text.chars() {
        match c {
            '#' => out.push_str(&format!("{:.3}", numbers.next().unwrap_or(0.0) + 0.0)),
            c => out.push(c),
        }
    }
    out
}

/// Why two lines that differ (as paired by [`matches`]) differ, when it is one of the known
/// harmless kinds: "noise" (numbers within `tolerance`), "alpha-8bit" (and some colour alpha in
/// the new line is the old one rounded to 8 bits, as acss stores `rgb()` / hex alpha like Chrome).
/// `None` when the text differs or a number differs otherwise.
pub fn known_cause(old: &str, new: &str, tolerance: f64) -> Option<&'static str> {
    let ((to, no), (tn, nn)) = (tokens(old), tokens(new));
    if to != tn || no.len() != nn.len() {
        return None;
    }
    let close = |x: f64, y: f64| (x - y).abs() <= tolerance * x.abs().max(y.abs()).max(1.0);
    let alpha8 =
        |x: f64, y: f64| (0.0..=1.0).contains(&x) && (x as f32 * 255.0).round() / 255.0 == y as f32;
    let mut cause = "noise";
    for (&x, &y) in no.iter().zip(&nn) {
        if close(x, y) {
            continue;
        }
        if alpha8(x, y) {
            cause = "alpha-8bit";
            continue;
        }
        return None;
    }
    Some(cause)
}

/// An edit script between two dumps (Myers' O(ND) diff): the pairs of lines that match, in
/// order. Lines between matches are removed (from `a`) or added (from `b`).
pub fn matches(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    // common prefix and suffix first: most of a page is unchanged
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    let mut out: Vec<(usize, usize)> = (0..prefix).map(|i| (i, i)).collect();
    out.extend(
        myers(am, bm)
            .into_iter()
            .map(|(i, j)| (i + prefix, j + prefix)),
    );
    out.extend((0..suffix).map(|k| (a.len() - suffix + k, b.len() - suffix + k)));
    out
}

fn myers(a: &[String], b: &[String]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    if max == 0 {
        return Vec::new();
    }
    let offset = max as isize;
    let mut v = vec![0isize; 2 * max + 2];
    // trace[d]: v[-d..=d] before step d (what step d read)
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut done = false;
    for d in 0..=max as isize {
        trace.push(v[(offset - d) as usize..=(offset + d) as usize].to_vec());
        let mut k = -d;
        while k <= d {
            let idx = (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[idx] = x;
            if x >= n && y >= m {
                done = true;
                break;
            }
            k += 2;
        }
        if done {
            break;
        }
    }
    // walk the trace back from (n, m)
    let mut out = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..trace.len() as isize).rev() {
        let v = &trace[d as usize];
        let at = |k: isize| v[(k + d) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = at(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            out.push((x as usize, y as usize));
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        out.push((x as usize, y as usize));
    }
    out.reverse();
    out
}
