//! acrender: the size of replaced elements by their content, their ratio and their limits, in every
//! kind of container (`layout::replaced`)
#[path = "support/mod.rs"]
mod support;

/// The border boxes of the elements with the class `box`
fn sizes(body: &str) -> Vec<(f32, f32)> {
    let style = "body { margin: 0; width: 200px; font: 16px/20px sans-serif }";
    let page = format!("<!DOCTYPE html><style>{style}</style>{body}");
    let mut doc = support::load(&page, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    let found = doc.query_selector_all(".box").unwrap();
    let size = |id| doc.get_node(id).unwrap().final_layout().size;
    let sizes = found.iter().map(|&id| size(id));
    sizes.map(|size| (size.width, size.height)).collect()
}

/// What Chrome 159 gives: container | element | style of the element | width height
#[test]
fn replaced_elements_have_the_sizes_of_chrome() {
    let cases = include_str!("pages/replaced_sizes.txt").lines();
    let cases = cases.filter(|case| cfg!(feature = "svg") || !case.contains("| svg"));
    let cases: Vec<Vec<&str>> = cases.map(|case| case.split(" | ").collect()).collect();
    let body = cases.iter().map(|case| {
        let (tag, attributes) = case[1].split_once(' ').unwrap_or((case[1], ""));
        let (outer, style) = (case[0], case[2]);
        format!("<div style='{outer}'><{tag} class=box style='{style}' {attributes}></{tag}></div>")
    });
    let sizes = sizes(&body.collect::<String>());
    assert_eq!(sizes.len(), cases.len());
    let wrong = cases
        .iter()
        .zip(sizes)
        .filter_map(|(case, (width, height))| {
            let size = format!("{width} {height}");
            (size != case[3]).then(|| format!("{}: {size}", case.join(" | ")))
        });
    let wrong: Vec<String> = wrong.collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `max-height` leaves the width that is given alone
#[test]
fn a_limit_on_one_side_keeps_the_other_that_is_given() {
    let picture = |style: &str| {
        format!("<canvas class=box width=400 height=300 style='display:block;{style}'></canvas>")
    };
    let sizes = sizes(
        &[
            picture("width:100%;max-height:50px"),
            picture("height:60px;max-width:20px"),
            picture("max-width:100%"),
            picture("max-width:100%;max-height:30px"),
        ]
        .concat(),
    );
    assert_eq!(
        sizes,
        [(200.0, 50.0), (20.0, 60.0), (200.0, 150.0), (40.0, 30.0)]
    );
}
