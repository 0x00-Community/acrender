//! acrender: vertical text is the horizontal one, turned
#![cfg(feature = "writing-mode")]
#[path = "support/raster.rs"]
mod raster;
mod support;

use raster::{Picture, rasterize};

const SIDE: u32 = 200;

/// A square block with the style `css` in the middle of a square page
fn picture(css: &str, html: &str) -> Picture {
    let html = format!(
        "<meta charset=utf-8><style>body {{ margin: 0; -webkit-font-smoothing: antialiased }} \
         #t {{ display: flow-root; margin: 20px; width: 160px; height: 160px; font: 24px/40px monospace; {css} }}</style>\
         <div id=t>{html}</div>"
    );
    let mut doc = support::load(&html, support::config(SIDE, SIDE, 1.0, None));
    doc.resolve(0.0);
    let mut scene = acde_scene::Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, SIDE, SIDE, 0, 0);
    rasterize(&scene, (SIDE, SIDE)).on_white()
}

/// `picture` turned by a quarter, clockwise or not
fn turned(picture: &Picture, clockwise: bool) -> Picture {
    let mut out = picture.clone();
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (from_x, from_y) = match clockwise {
                true => (y, SIDE - 1 - x),
                false => (SIDE - 1 - y, x),
            };
            let at = |x: u32, y: u32| ((y * SIDE + x) * 4) as usize;
            let (to, from) = (at(x, y), at(from_x, from_y));
            out.rgba[to..to + 4].copy_from_slice(&picture.rgba[from..from + 4]);
        }
    }
    out
}

/// The pixels of `picture` that are not white: where the first is, how many columns and rows they are in,
/// and those
fn ink(picture: &Picture) -> ((usize, usize), (usize, usize), Vec<u8>) {
    let side = SIDE as usize;
    let dark = |x: usize, y: usize| picture.rgba[(y * side + x) * 4 + 1] < 250;
    let columns: Vec<_> = (0..side)
        .filter(|&x| (0..side).any(|y| dark(x, y)))
        .collect();
    let rows: Vec<_> = (0..side)
        .filter(|&y| (0..side).any(|x| dark(x, y)))
        .collect();
    let (left, right) = (columns[0], columns[columns.len() - 1]);
    let (top, bottom) = (rows[0], rows[rows.len() - 1]);
    let pixels = (top..=bottom)
        .flat_map(|y| (left..=right).map(move |x| (x, y)))
        .map(|(x, y)| picture.rgba[(y * side + x) * 4 + 1]);
    let size = (right + 1 - left, bottom + 1 - top);
    ((left, top), size, pixels.collect())
}

#[track_caller]
fn same(a: &[u8], b: &[u8], what: &str) {
    assert_eq!(a.len(), b.len(), "{what}");
    let most = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(most.unwrap_or(0) <= 16, "{what}: {most:?}");
}

const CASES: [(&str, &str); 9] = [
    ("", "abc defg hijk lmnop"),
    ("text-align: center", "abc defg hijk lmnop"),
    ("text-decoration: underline", "abc <b>defg</b>"),
    (
        "text-decoration: underline wavy 2px; text-underline-offset: 5px",
        "abc defg",
    ),
    (
        "text-decoration: overline line-through 3px red",
        "abc defg hijk",
    ),
    (
        "text-decoration: underline double; text-decoration-skip-ink: none",
        "gjpq",
    ),
    ("text-emphasis: 'x' red", "abc defg hijk"),
    (
        "-webkit-text-stroke: 1px blue; color: transparent; letter-spacing: 3px",
        "abc defg",
    ),
    (
        "text-overflow: ellipsis; overflow: hidden; white-space: nowrap",
        "abc defg hijk lmnop",
    ),
];

#[test]
fn sideways_text_is_horizontal_text_turned() {
    for (css, html) in CASES {
        let horizontal = picture(css, html);
        for (mode, clockwise) in [("sideways-rl", true), ("sideways-lr", false)] {
            // (what `right` means is over the lines of the others and under these)
            let side = if clockwise { "right" } else { "left" };
            let css = format!("text-emphasis-position: over {side}; {css}; writing-mode: {mode}");
            let vertical = picture(&css, html);
            let expected = turned(&horizontal, clockwise);
            same(&vertical.rgba, &expected.rgba, &format!("{mode} {css}"));
        }
    }
}

const CONTROLS: [&str; 11] = [
    "<progress value=.3></progress>",
    "<meter value=.3></meter>",
    "<meter value=.9 low=.5 high=.8 optimum=.1 dir=rtl></meter>",
    "<input type=range value=30>",
    "<input type=range value=30 dir=rtl>",
    "<input value='abc defg'>",
    "<input placeholder='abc'>",
    "<textarea>abc defg hijk</textarea>",
    "<select><option>abc</select>",
    "<select size=3><option>abc<option selected>def</select>",
    "<button>abc</button>",
];

#[test]
fn sideways_controls_are_horizontal_ones_turned() {
    let css = "<style>input, select, textarea, button, progress, meter { display: block; margin: 0 }
         :is(input, textarea, select, button) { font: 13px/20px monospace; border: 2px solid; border-radius: 0 }
         [value='abc defg'], textarea { inline-size: 100px; padding: 0; resize: none }</style>";
    for control in CONTROLS {
        let html = format!("{css}{control}");
        let horizontal = picture("", &html);
        for (mode, clockwise) in [("sideways-rl", true), ("sideways-lr", false)] {
            let vertical = picture(&format!("writing-mode: {mode}"), &html);
            let expected = turned(&horizontal, clockwise);
            let what = format!("{mode} {control}");
            same(&vertical.rgba, &expected.rgba, &what);
        }
    }
}

/// (what is on the lines' left is on the right of vertical-rl lines and of vertical-lr ones)
#[test]
fn lines_from_the_left_look_like_those_from_the_right() {
    for css in [
        "",
        "text-decoration: underline 2px",
        "text-emphasis: 'x' red",
    ] {
        let of_mode = |mode: &str| {
            let css = format!("{css}; writing-mode: {mode}; text-orientation: sideways");
            ink(&picture(&css, "abc defg"))
        };
        let (from_right, from_left) = (of_mode("vertical-rl"), of_mode("vertical-lr"));
        assert_eq!(from_right.1, from_left.1, "{css}");
        same(&from_right.2, &from_left.2, css);
    }
}

#[test]
fn upright_letters_are_not_turned() {
    for letter in ["a", "g", "L", "-"] {
        let (_, size, horizontal) = ink(&picture("", letter));
        for mode in ["vertical-rl", "vertical-lr"] {
            let css = format!("writing-mode: {mode}; text-orientation: upright");
            let upright = ink(&picture(&css, letter));
            let around = (size.0.abs_diff(upright.1.0), size.1.abs_diff(upright.1.1));
            // (a letter may be on other parts of its pixels)
            assert!(around.0 <= 1 && around.1 <= 1, "{letter} {mode} {around:?}");
            let sum = |ink: &[u8]| ink.iter().map(|&v| 255.0 - f64::from(v)).sum::<f64>();
            let (a, b) = (sum(&horizontal), sum(&upright.2));
            assert!((a - b).abs() < 0.02 * a, "{letter} {mode}: {a} {b}");
        }
    }
}

/// Letters stand under each other, in the middle of their line
#[test]
fn upright_letters_are_in_the_middle_of_their_line() {
    let css = "writing-mode: vertical-rl; text-orientation: upright";
    for letter in ["o", "x", "T"] {
        let (at, size, _) = ink(&picture(css, letter));
        let middle = at.0 as f32 + size.0 as f32 / 2.0;
        // (the first line is the 40px on the right of the block, which ends at 180px)
        assert!((middle - 160.0).abs() <= 1.0, "{letter} {middle}");
        let (_, two, _) = ink(&picture(css, &letter.repeat(2)));
        assert!(two.0 == size.0 && two.1 > size.1 + 20, "{letter} {two:?}");
    }
}

/// Letters combined into one square stand beside each other, not turned, and are narrowed when they are
/// wider than it
#[test]
fn combined_letters_are_beside_each_other_in_one_square() {
    let css = "writing-mode: vertical-rl; text-combine-upright: all";
    let (_, one, _) = ink(&picture("", "x"));
    for text in ["xx", "xxxx"] {
        let (at, size, _) = ink(&picture(css, text));
        // (an em is 24px, and at most a tenth more is taken)
        assert!(size.0 > one.0 + 4 && size.0 <= 27, "{text} {size:?}");
        assert!(size.1.abs_diff(one.1) <= 1, "{text} {size:?} {one:?}");
        let middle = at.0 as f32 + size.0 as f32 / 2.0;
        assert!((middle - 160.0).abs() <= 1.0, "{text} {middle}");
    }
}

/// What is behind selected letters in such a square is as wide as they are, and as high as the square
#[test]
fn a_selected_letter_of_a_square_has_its_own_part_behind_it() {
    let html = "<meta charset=utf-8><style>body { margin: 0; -webkit-font-smoothing: antialiased } \
         #t { margin: 20px; width: 160px; height: 160px; font: 24px/40px monospace; writing-mode: vertical-rl; \
         text-combine-upright: all } ::selection { background: rgb(0, 255, 0); color: rgb(0, 255, 0) }</style>\
         <div id=t>xo</div>";
    let green = |from: usize, to: usize| {
        let mut doc = support::load(html, support::config(SIDE, SIDE, 1.0, None));
        doc.resolve(0.0);
        let node = support::by_id(&doc, "t");
        doc.set_text_selection(node, from, node, to);
        let mut scene = acde_scene::Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, SIDE, SIDE, 0, 0);
        let picture = rasterize(&scene, (SIDE, SIDE)).on_white();
        let is_green = |at: usize| picture.rgba[at * 4..at * 4 + 3] == [0, 255, 0];
        let is_black = |at: usize| picture.rgba[at * 4 + 1] < 60;
        let side = SIDE as usize;
        let all: Vec<_> = (0..side * side).filter(|&at| is_green(at)).collect();
        let across: Vec<_> = all.iter().map(|at| at % side).collect();
        let down: Vec<_> = all.iter().map(|at| at / side).collect();
        let of = |v: &[usize]| (*v.iter().min().unwrap(), v.iter().max().unwrap() + 1);
        let others = (0..side * side).filter(|&at| is_black(at)).count();
        (of(&across), of(&down), others)
    };
    let (one, two, both) = (green(0, 1), green(1, 2), green(0, 2));
    // (the first line's middle is at 160px)
    assert!(one.0.0 >= 146 && one.0.1.abs_diff(160) <= 1, "{one:?}");
    assert!(two.0.1 <= 174 && two.0.0.abs_diff(160) <= 1, "{two:?}");
    assert_eq!((both.0.0, both.0.1), (one.0.0, two.0.1));
    for (_, down, _) in [one, two, both] {
        assert_eq!(down, (20, 44));
    }
    // the text in the colour of the selection is the letters that are selected
    assert!(
        one.2 > 0 && two.2 > 0 && both.2 == 0,
        "{one:?} {two:?} {both:?}"
    );
}
