//! The boxes of multi-column containers, as Chrome 159 has them

use crate::traits::node_id::NodeId;
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig};

/// What it is, its HTML, and the client rectangles of the elements with an `id`: `x y width height`
/// of each part
type Case = (&'static str, &'static str, &'static [&'static str]);

const CASES: &[Case] = &[
    (
        "cnt3",
        r#"<div id=m style="columns:3;width:320px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 320 80"],
    ),
    (
        "width100",
        r#"<div id=m style="column-width:100px;width:350px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 350 60"],
    ),
    (
        "both",
        r#"<div id=m style="columns:4 100px;width:350px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 350 60"],
    ),
    (
        "narrow",
        r#"<div id=m style="column-width:500px;width:350px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 350 60"],
    ),
    (
        "fillauto",
        r#"<div id=m style="columns:3;column-fill:auto;height:100px;width:320px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 320 100"],
    ),
    (
        "fillautoh",
        r#"<div id=m style="columns:3;column-fill:auto;width:320px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 320 160"],
    ),
    (
        "fillmax",
        r#"<div id=m style="columns:3;column-fill:auto;max-height:60px;width:320px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 320 60"],
    ),
    (
        "balh",
        r#"<div id=m style="columns:3;height:300px;width:320px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 320 300"],
    ),
    (
        "balsmall",
        r#"<div id=m style="columns:3;height:40px;width:320px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 320 40"],
    ),
    (
        "pad",
        r#"<div id=m style="columns:2;width:300px;padding:7px 11px;border:3px solid;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 328 80"],
    ),
    (
        "blocks",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="height:50px"></div><div id=b style="height:50px"></div><div id=c style="height:50px"></div></div>"#,
        &[
            "m: 0 0 210 75",
            "a: 0 0 100 50",
            "b: 0 50 100 25 | 110 0 100 25",
            "c: 110 25 100 50",
        ],
    ),
    (
        "tall",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="height:150px;margin:0 5px"></div></div>"#,
        &["m: 0 0 210 75", "a: 5 0 90 75 | 115 0 90 75"],
    ),
    (
        "an empty table",
        r#"<div id=m style="columns:2;width:200px;column-gap:0;column-fill:auto;height:100px"><div id=a style="display:table;border:10px solid;height:180px;width:50px"></div></div>"#,
        &["m: 0 0 200 100", "a: 0 0 70 100 | 100 0 70 100"],
    ),
    (
        "margins",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><p id=a style="margin:10px 0;height:50px"></p><p id=b style="margin:10px 0;height:50px"></p><p id=c style="margin:10px 0;height:50px"></p></div>"#,
        &[
            "m: 0 0 210 95",
            "a: 0 10 100 50",
            "b: 0 70 100 25 | 110 0 100 25",
            "c: 110 35 100 50",
        ],
    ),
    (
        "ps",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px"><p id=a style="margin:10px 0"><span>l</span><br><span>l</span><br><span>l</span><br></p><p id=b style="margin:10px 0"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></p><p id=c style="margin:10px 0"><span>l</span><br><span>l</span><br><span>l</span><br></p></div>"#,
        &[
            "m: 0 0 210 130",
            "a: 0 10 100 60",
            "b: 0 80 100 50 | 110 0 100 60",
            "c: 110 70 100 60",
        ],
    ),
    (
        "avoid",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px"><p id=a style="margin:0"><span>l</span><br><span>l</span><br><span>l</span><br></p><p id=b style="margin:0;break-inside:avoid"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></p><p id=c style="margin:0"><span>l</span><br><span>l</span><br><span>l</span><br></p></div>"#,
        &[
            "m: 0 0 210 160",
            "a: 0 0 100 60",
            "b: 0 60 100 100",
            "c: 110 0 100 60",
        ],
    ),
    (
        "forced",
        r#"<div id=m style="columns:3;width:320px;column-gap:10px;line-height:20px"><p id=a style="margin:10px 0"><span>l</span><br><span>l</span><br></p><p id=b style="margin:10px 0;break-before:column"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></p><p id=c style="margin:0"><span>l</span><br><span>l</span><br><span>l</span><br></p></div>"#,
        &[
            "m: 0 0 320 110",
            "a: 0 10 100 40",
            "b: 110 10 100 100",
            "c: 220 0 100 60",
        ],
    ),
    (
        "clearance",
        r#"<div id=m style="columns:3;width:320px;column-gap:10px;column-fill:auto;height:100px"><div><div id=f style="float:left;width:15px;height:250px"></div></div><div id=a style="clear:left;height:10px"></div></div>"#,
        &[
            "m: 0 0 320 100",
            "f: 0 0 15 100 | 110 0 15 100 | 220 0 15 50",
            "a: 220 50 100 10",
        ],
    ),
    (
        "forcedlast",
        r#"<div id=m style="columns:3;width:320px;column-gap:10px;line-height:20px"><p id=a style="margin:0;break-after:column"><span>l</span><br></p><p id=b style="margin:0;break-after:column"><span>l</span><br></p><p id=c style="margin:0;break-after:column"><span>l</span><br></p><p id=d style="margin:0"><span>l</span><br></p></div>"#,
        &[
            "m: 0 0 320 20",
            "a: 0 0 100 20",
            "b: 110 0 100 20",
            "c: 220 0 100 20",
            "d: 330 0 100 20",
        ],
    ),
    (
        "avoidafter",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px;column-fill:auto;height:100px"><div id=a style="height:60px"></div><div id=b style="height:20px;break-after:avoid"></div><div id=c style="height:50px;contain:size"></div></div>"#,
        &[
            "m: 0 0 210 100",
            "a: 0 0 100 60",
            "b: 110 0 100 20",
            "c: 110 20 100 50",
        ],
    ),
    (
        "ib",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px;column-fill:auto;height:100px"><div id=a style="height:60px"></div><div><span id=b style="display:inline-block;width:20px;height:60px"></span></div></div>"#,
        &["m: 0 0 210 100", "a: 0 0 100 60", "b: 110 0 20 60"],
    ),
    (
        "img",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><img id=a style="display:block;width:50px;height:120px"><img id=b style="display:block;width:50px;height:20px"></div>"#,
        &["m: 0 0 210 120", "a: 0 0 50 120", "b: 110 0 50 20"],
    ),
    (
        "hid",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="overflow:hidden"><div id=b style="height:150px"></div></div></div>"#,
        &["m: 0 0 210 150", "a: 0 0 100 150", "b: 0 0 100 150"],
    ),
    (
        "hidfix",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="overflow:hidden;height:150px"></div></div>"#,
        &["m: 0 0 210 150", "a: 0 0 100 150"],
    ),
    (
        "aut",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="overflow:auto;height:150px"></div></div>"#,
        &["m: 0 0 210 150", "a: 0 0 100 150"],
    ),
    (
        "clip",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="overflow:clip;height:150px"></div></div>"#,
        &["m: 0 0 210 75", "a: 0 0 100 75 | 110 0 100 75"],
    ),
    (
        "flex",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="display:flex"><div id=b style="width:20px;height:150px"></div><div id=c style="width:20px;height:50px"></div></div></div>"#,
        &[
            "m: 0 0 210 75",
            "a: 0 0 100 75 | 110 0 100 75",
            "b: 0 0 20 75 | 110 0 20 75",
            "c: 20 0 20 50",
        ],
    ),
    (
        "flexcol",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="display:flex;flex-direction:column"><div id=b style="height:50px"></div><div id=c style="height:50px"></div><div id=d style="height:50px"></div></div></div>"#,
        &[
            "m: 0 0 210 75",
            "a: 0 0 100 75 | 110 0 100 75",
            "b: 0 0 100 50",
            "c: 0 50 100 25 | 110 0 100 25",
            "d: 110 25 100 50",
        ],
    ),
    (
        "grid",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="display:grid"><div id=b style="height:50px"></div><div id=c style="height:50px"></div><div id=d style="height:50px"></div></div></div>"#,
        &[
            "m: 0 0 210 75",
            "a: 0 0 100 75 | 110 0 100 75",
            "b: 0 0 100 50",
            "c: 0 50 100 25 | 110 0 100 25",
            "d: 110 25 100 50",
        ],
    ),
    (
        "flt",
        r#"<div id=m style="columns:2;width:310px;column-gap:10px;line-height:20px"><div id=f style="float:left;width:50px;height:70px"></div><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 310 80", "f: 0 0 50 70"],
    ),
    (
        "rel",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="height:50px;position:relative;top:30px;left:5px"></div><div id=b style="height:50px;position:relative"><div id=x style="position:absolute;top:5px;left:5px;width:10px;height:10px"></div></div></div>"#,
        &[
            "m: 0 0 210 50",
            "a: 5 30 100 50",
            "b: 110 0 100 50",
            "x: 115 5 10 10",
        ],
    ),
    (
        "absstat",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;position:relative"><div id=a style="height:50px"></div><div id=b style="height:50px"><div id=x style="position:absolute;width:10px;height:10px"></div></div></div>"#,
        &[
            "m: 0 0 210 50",
            "a: 0 0 100 50",
            "b: 110 0 100 50",
            "x: 110 0 10 10",
        ],
    ),
    (
        "abscb",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;position:relative"><div id=a style="height:50px"></div><div id=b style="height:50px"><div id=x style="position:absolute;top:0;right:0;width:10px;height:10px"></div></div></div>"#,
        &[
            "m: 0 0 210 50",
            "a: 0 0 100 50",
            "b: 110 0 100 50",
            "x: 200 0 10 10",
        ],
    ),
    (
        "span",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px"><div id=a style="height:50px"></div><div id=s style="column-span:all;height:20px;margin:5px 0"></div><div id=b style="height:70px"></div></div>"#,
        &[
            "m: 0 0 210 90",
            "a: 0 0 100 25 | 110 0 100 25",
            "s: 0 30 210 20",
            "b: 0 55 100 35 | 110 55 100 35",
        ],
    ),
    (
        "spanhigh",
        r#"<div id=m style="columns:3;width:320px;column-gap:10px;line-height:20px"><div id=a style="height:60px"></div><div id=s style="column-span:all;height:10px"></div><div id=b style="height:200px;break-inside:avoid"></div></div>"#,
        &[
            "m: 0 0 320 230",
            "a: 0 0 100 20 | 110 0 100 20 | 220 0 100 20",
            "s: 0 20 320 10",
            "b: 0 30 100 200",
        ],
    ),
    (
        "spanhighin",
        r#"<div id=m style="columns:3;width:320px;column-gap:10px;line-height:20px"><div><div id=a style="height:60px"></div><div id=s style="column-span:all;height:10px"></div><div id=b><img style="width:10px;height:200px;vertical-align:top"></div></div><div id=e style="height:30px"></div></div>"#,
        &[
            "m: 0 0 320 230",
            "a: 0 0 100 20 | 110 0 100 20 | 220 0 100 20",
            "s: 0 20 320 10",
            "b: 0 30 100 200",
            "e: 110 30 100 30",
        ],
    ),
    (
        "span2",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px"><span>l</span><br><span>l</span><br><span>l</span><br><h2 id=s style="column-span:all;margin:5px 0">x</h2><h2 id=s2 style="column-span:all;margin:15px 0">x</h2><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 210 155", "s: 0 45 210 20", "s2: 0 80 210 20"],
    ),
    (
        "spanh",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;height:100px;column-fill:auto"><div id=a style="height:50px"></div><div id=s style="column-span:all;height:20px"></div><div id=b style="height:70px"></div></div>"#,
        &[
            "m: 0 0 210 100",
            "a: 0 0 100 25 | 110 0 100 25",
            "s: 0 25 210 20",
            "b: 0 45 100 55 | 110 45 100 15",
        ],
    ),
    (
        "rtl",
        r#"<div id=m style="columns:3;width:320px;column-gap:10px;line-height:20px;direction:rtl"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div>"#,
        &["m: 0 0 320 60"],
    ),
    (
        "mincn",
        r#"<div style="width:0"><div id=m style="columns:3;float:left;column-gap:10px;line-height:20px"><div id=a style="width:40px;height:90px"></div></div></div>"#,
        &["m: 0 0 140 30", "a: 0 0 40 30 | 50 0 40 30 | 100 0 40 30"],
    ),
    (
        "mincw",
        r#"<div style="width:0"><div id=m style="column-width:30px;float:left;column-gap:10px;line-height:20px"><div id=a style="width:40px;height:90px"></div></div></div>"#,
        &["m: 0 0 30 90", "a: 0 0 40 90"],
    ),
    (
        "mincwc",
        r#"<div style="width:0"><div id=m style="columns:3 60px;float:left;column-gap:10px;line-height:20px"><div id=a style="width:40px;height:90px"></div></div></div>"#,
        &["m: 0 0 40 90", "a: 0 0 40 90"],
    ),
    (
        "orph",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px;column-fill:auto;height:100px"><div style="height:80px"></div><p id=p style="margin:0"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></p></div>"#,
        &["m: 0 0 210 100", "p: 110 0 100 80"],
    ),
    (
        "wid",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px;column-fill:auto;height:100px"><div style="height:20px"></div><p id=p style="margin:0"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></p></div>"#,
        &["m: 0 0 210 100", "p: 0 20 100 80 | 110 0 100 40"],
    ),
    (
        "pct",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;height:100px"><div id=a style="height:50%;width:50%"></div></div>"#,
        &["m: 0 0 210 100", "a: 0 0 50 25 | 110 0 50 25"],
    ),
    (
        "ovf",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;height:50px;column-fill:auto;overflow:auto"><div id=a style="height:220px"></div></div>"#,
        &[
            "m: 0 0 210 50",
            "a: 0 0 100 50 | 110 0 100 50 | 220 0 100 50 | 330 0 100 50 | 440 0 100 20",
        ],
    ),
    (
        "vert",
        r#"<div id=m style="columns:2;height:210px;column-gap:10px;writing-mode:vertical-rl;line-height:20px"><div id=a style="width:50px"></div><div id=b style="width:50px"></div><div id=c style="width:50px"></div></div>"#,
        &[
            "m: 0 0 75 210",
            "a: 25 0 50 100",
            "b: 0 0 25 100 | 50 110 25 100",
            "c: 0 110 50 100",
        ],
    ),
    (
        "padsplit",
        r#"<div id=m style="columns:2;width:210px;column-gap:10px;line-height:20px"><div id=a style="padding:15px;border:5px solid"><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br><span>l</span><br></div></div>"#,
        &["m: 0 0 210 80", "a: 0 0 100 80 | 110 0 100 60"],
    ),
    (
        "lines",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;"><div id=a style="height:60px"></div></div>"#,
        &[
            "m: 0 0 110 60",
            "a: 0 0 50 25 | 60 0 50 25 | 0 35 50 5 | 60 35 50 5",
        ],
    ),
    (
        "linesfill",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;column-fill:auto"><div id=a style="height:60px"></div></div>"#,
        &["m: 0 0 110 60", "a: 0 0 50 25 | 60 0 50 25 | 0 35 50 10"],
    ),
    (
        "linelow",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;"><div id=a style="height:12px"></div></div>"#,
        &["m: 0 0 110 25", "a: 0 0 50 6 | 60 0 50 6"],
    ),
    (
        "linenowrap",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;column-wrap:nowrap"><div id=a style="height:60px"></div></div>"#,
        &["m: 0 0 110 25", "a: 0 0 50 25 | 60 0 50 25 | 120 0 50 10"],
    ),
    (
        "linespan",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;"><div id=a style="height:30px"></div><div id=b style="column-span:all;height:8px"></div><div id=c style="height:12px"></div></div>"#,
        &[
            "m: 0 0 110 60",
            "a: 0 0 50 15 | 60 0 50 15",
            "b: 0 15 110 8",
            "c: 0 23 50 2 | 60 23 50 2 | 0 35 50 4 | 60 35 50 4",
        ],
    ),
    (
        "linespanmoves",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;"><div id=a style="height:30px"></div><div id=b style="column-span:all;height:22px"></div><div id=c style="height:12px"></div></div>"#,
        &[
            "m: 0 0 110 95",
            "a: 0 0 50 15 | 60 0 50 15",
            "b: 0 35 110 22",
            "c: 0 57 50 3 | 60 57 50 3 | 0 70 50 3 | 60 70 50 3",
        ],
    ),
    (
        "linespanhigh",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;"><div id=a style="column-span:all;height:90px"></div><div id=b style="height:12px"></div></div>"#,
        &[
            "m: 0 0 110 130",
            "a: 0 0 110 90",
            "b: 0 90 50 5 | 60 90 50 5 | 0 105 50 1 | 60 105 50 1",
        ],
    ),
    (
        "linesheight",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-wrap:wrap;height:40px"><div id=a style="height:120px"></div></div>"#,
        &[
            "m: 0 0 110 40",
            "a: 0 0 50 40 | 60 0 50 40 | 0 50 50 20 | 60 50 50 20",
        ],
    ),
    (
        "linesmax",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-wrap:wrap;max-height:40px"><div id=a style="height:120px"></div></div>"#,
        &[
            "m: 0 0 110 40",
            "a: 0 0 50 40 | 60 0 50 40 | 0 50 50 20 | 60 50 50 20",
        ],
    ),
    (
        "linesmin",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-wrap:wrap;min-height:60px"><div id=a style="height:60px"></div></div>"#,
        &["m: 0 0 110 60", "a: 0 0 50 30 | 60 0 50 30"],
    ),
    (
        "linesalone",
        r#"<div id=m style="width:110px;column-height:20px;row-gap:5px"><div id=a style="height:50px"></div></div>"#,
        &["m: 0 0 110 70", "a: 0 0 110 20 | 0 25 110 20 | 0 50 110 10"],
    ),
    (
        "linesgap",
        r#"<div id=m style="columns:2;width:110px;column-height:30px;gap:10px;row-gap:30%;height:90px"><div id=a style="height:90px"></div></div>"#,
        &[
            "m: 0 0 110 90",
            "a: 0 0 50 30 | 60 0 50 30 | 0 57 50 15 | 60 57 50 15",
        ],
    ),
    (
        "lineskept",
        r#"<div id=m style="columns:3;width:110px;gap:10px;column-height:20px"><div id=a style="break-inside:avoid;height:30px"></div><div id=b style="break-inside:avoid;height:10px"></div><div id=c style="break-inside:avoid;height:30px"></div><div id=d style="break-inside:avoid;height:8px"></div></div>"#,
        &[
            "m: 0 0 110 50",
            "a: 0 0 30 20 | 40 0 30 10",
            "b: 40 10 30 10",
            "c: 80 0 30 20 | 0 30 30 10",
            "d: 40 30 30 8",
        ],
    ),
    (
        "linesbroken",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;"><div id=a style="break-after:column;height:20px"></div><div id=b style="break-after:column;height:20px"></div><div id=c style="break-after:column;height:20px"></div><div id=d style="height:5px"></div></div>"#,
        &[
            "m: 0 0 110 60",
            "a: 0 0 50 20",
            "b: 60 0 50 20",
            "c: 0 35 50 20",
            "d: 60 35 50 5",
        ],
    ),
    (
        "linesrtl",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;direction:rtl"><div id=a style="height:60px"></div><div id=b style="column-span:all;height:5px"></div></div>"#,
        &[
            "m: 0 0 110 60",
            "a: 60 0 50 25 | 0 0 50 25 | 60 35 50 5 | 0 35 50 5",
            "b: 0 40 110 5",
        ],
    ),
    (
        "linesedges",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;padding:5px;border:2px solid"><div id=a style="height:65px"></div></div>"#,
        &[
            "m: 0 0 124 74",
            "a: 7 7 50 25 | 67 7 50 25 | 7 42 50 7.5 | 67 42 50 7.5",
        ],
    ),
    (
        "columnsmiddle",
        r#"<div id=m style="columns:2;width:110px;gap:10px;height:60px;align-content:center"><div id=a style="height:40px"></div></div>"#,
        &["m: 0 0 110 60", "a: 0 20 50 20 | 60 20 50 20"],
    ),
    (
        "columnsend",
        r#"<div id=m style="columns:2;width:110px;gap:10px;column-height:25px;height:80px;align-content:end"><div id=a style="height:40px"></div></div>"#,
        &["m: 0 0 110 80", "a: 0 55 50 20 | 60 55 50 20"],
    ),
    (
        "afterthem",
        r#"<div id=m style="columns:2;width:110px;gap:10px;height:20px;column-fill:auto"><div id=a style="height:20px"></div><div id=b style="position:absolute;width:9px;height:6px"></div></div>"#,
        &["m: 0 0 110 20", "a: 0 0 50 20", "b: 0 20 9 6"],
    ),
];

fn load(html: &str) -> BaseDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        ..DocumentConfig::default()
    };
    let page = format!(
        "<!doctype html><style>body {{ margin: 0; font: 16px sans-serif }}</style>\
         <div style='position: absolute; top: 0; left: 0; width: 600px'>{html}</div>"
    );
    let mut doc: BaseDocument = crate::test_html::load(&page, config);
    doc.resolve(0.0);
    doc
}

fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
    let id = markup5ever::local_name!("id");
    let mut nodes = doc.nodes.iter();
    nodes
        .find(|(_, node)| node.attr(id.clone()) == Some(name))
        .unwrap()
        .0
}

fn rects(doc: &BaseDocument, name: &str) -> String {
    let number = |v: f64| format!("{}", (v * 100.0).round() / 100.0 + 0.0);
    let rects = doc.node_client_rects(by_id(doc, name));
    let rects: Vec<String> = (rects.iter())
        .map(|r| [r.x, r.y, r.width, r.height].map(number).join(" "))
        .collect();
    rects.join(" | ")
}

#[test]
fn boxes_are_in_columns_as_in_chrome() {
    let mut wrong = Vec::new();
    for (what, html, expected) in CASES {
        // (the default features have neither)
        let is_left_out = !cfg!(feature = "floats") && html.contains("float:")
            || !cfg!(feature = "writing-mode") && html.contains("writing-mode:");
        if is_left_out {
            continue;
        }
        let doc = load(html);
        for line in *expected {
            let (name, place) = line.split_once(": ").unwrap();
            let own = rects(&doc, name);
            if own != place {
                wrong.push(format!("{what} {name}\n  ours   {own}\n  chrome {place}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

const TEXT: &str =
    "aaa bbb ccc ddd eee ggg hhh iii lll nnn aaa bbb ccc ddd eee ggg hhh iii lll nnn";

/// What the page is, and which styles then change, one after the other
type Changes = (&'static str, &'static [(&'static str, &'static str)]);

const CHANGES: &[Changes] = &[
    (
        "<div id=m style='columns:3;width:300px;line-height:20px'><p id=a>TEXT</p><p id=b>TEXT</p></div>",
        &[
            ("m", "columns:2;width:300px;line-height:20px"),
            ("m", "width:300px;line-height:20px"),
            ("m", "columns:3;width:300px;line-height:20px"),
            ("a", "padding:10px"),
            ("b", "display:none"),
            ("m", "columns:3;width:240px;line-height:20px"),
            ("m", "columns:3;width:240px;line-height:20px;column-gap:0"),
            ("b", "column-span:all"),
            ("b", ""),
            (
                "m",
                "columns:3;width:240px;line-height:20px;column-gap:0;height:50px",
            ),
            (
                "m",
                "columns:3;width:240px;line-height:20px;column-gap:0;column-fill:auto;height:50px",
            ),
        ],
    ),
    (
        "<div id=m style='columns:2;width:300px'><div id=a>TEXT<div id=b style='height:200px'><div id=c style='height:50px'></div></div></div></div>",
        &[
            ("c", "height:150px"),
            ("c", "height:150px;break-before:column"),
            ("b", "height:200px;overflow:hidden"),
            ("b", "height:200px;display:flex"),
            ("a", "display:grid"),
            ("a", "position:absolute"),
            ("a", ""),
            ("m", "display:none"),
            ("m", "columns:2;width:300px"),
        ],
    ),
    (
        "<div id=m style='columns:2'><div style='display:flex'></div><div style='display:grid'></div><div style='display:table'></div></div><div style='display:table-row-group'></div>",
        &[("m", "display:table-row-group")],
    ),
    (
        "<div id=m><div id=a style='columns:2'><div style='display:flex'></div><div style='display:grid'></div><div style='display:table'></div></div></div>",
        &[
            ("m", "columns:2;display:inline-table"),
            ("a", "display:table-footer-group"),
        ],
    ),
    (
        "<div id=m style='columns:2;width:300px;line-height:20px'><div id=a style='columns:2'><div>a</div><p id=s style='display:none;margin:20px 0'>TEXT</p><div>b</div></div><div style='columns:2'><div id=c>c</div><p id=d style='column-span:all;margin:20px 0'>d</p><div id=e>e</div></div></div>",
        &[
            ("s", "column-span:all;margin:20px 0"),
            ("s", "display:none"),
            ("a", ""),
        ],
    ),
];

/// The elements with an `id`, and where they are
fn places(doc: &BaseDocument) -> Vec<String> {
    let id = markup5ever::local_name!("id");
    let names = doc
        .nodes
        .iter()
        .filter_map(|(_, node)| node.attr(id.clone()));
    let mut names: Vec<String> = names.map(str::to_owned).collect();
    names.sort();
    (names.iter())
        .map(|name| format!("{name}: {}", rects(doc, name)))
        .collect()
}

#[test]
fn a_change_lays_columns_out_as_loading_the_changed_page_does() {
    let style_name =
        || markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("style"));
    let mut wrong = Vec::new();
    for (html, changes) in CHANGES {
        let html = html.replace("TEXT", TEXT);
        let mut doc = load(&html);
        let mut styles = std::collections::BTreeMap::new();
        for (step, (name, style)) in changes.iter().enumerate() {
            let set = |doc: &mut BaseDocument, name: &str, style: &str| {
                let node = by_id(doc, name);
                doc.mutate().set_attribute(node, style_name(), style);
            };
            styles.insert(*name, *style);
            set(&mut doc, name, style);
            doc.resolve(0.0);
            // (what is in a hidden box is where it was)
            if *style == "display:none" && *name == "m" {
                continue;
            }
            let mut fresh = load(&html);
            for (name, style) in &styles {
                set(&mut fresh, name, style);
            }
            fresh.resolve(0.0);
            let mut anew = fresh;
            for node in anew.nodes.iter().map(|(id, _)| id).collect::<Vec<_>>() {
                anew.nodes[node].clear_layout_cache();
            }
            anew.resolve(0.0);
            let (own, anew) = (places(&doc), places(&anew));
            if own != anew {
                wrong.push(format!(
                    "{name} {style:?} (step {step})\n  changed {own:?}\n  anew    {anew:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn columns_with_no_room_end() {
    let boxes = "<div style='height:5000000px'></div>";
    let pages = [
        "<div style='columns:10;column-gap:0;height:0;width:200px'><div style='float:left;height:10px;width:100%'></div></div>",
        "<div style='columns:3;height:0'><div style='border-top:solid'><span style='position:relative'>a</span></div></div>",
        "<div style='columns:2;height:0;column-fill:auto'><div style='display:flex;width:100px'><div style='width:50px;contain:size;height:10px;margin-top:5px'></div><div style='width:50px;contain:size;height:20px'></div></div></div>",
        "<div style='columns:1;max-height:0'><table><tr><td>a</td></tr></table><p>a</p><math><mspace></mspace></math></div>",
        "<div style='columns:2;column-gap:0;height:0'>BOX<p style='column-span:all'>a</p>BOX</div>",
        "<div style='columns:1000000000;width:min-content;padding:4348105909px;border:300000000px solid'>a</div>",
        "<div style='columns:0.001px;height:1px'>BOX BOX</div>",
        "<div style='columns:2'><div style='height:1e20px'></div>a</div>",
        "<div style='columns:2;height:1e30px;column-fill:auto'><div style='margin:1e30px 0 -1e30px;height:1e30px'>a</div><p style='column-span:all'>a</p>a</div>",
        "<div style='columns:3;height:10px'><div style='height:0'>BOXES</div><div style='height:0;break-before:column'>BOXES</div></div>",
        "<div style='columns:2;column-fill:auto;height:100px'><div style='height:20px'></div><div style='break-before:column;margin-top:30px;height:50px;break-after:avoid'></div><div style='height:60px;contain:size'></div><div style='height:60px;contain:size'></div></div>",
        "<div style='columns:2;column-fill:auto;height:100px'><div style='height:20px'></div><div style='break-before:column;margin-top:30px;height:50px;break-after:avoid'></div><p style='orphans:4'>TEXT</p></div>",
    ];
    for page in pages {
        let page = page
            .replace("BOXES", &boxes.repeat(20))
            .replace("BOX", boxes);
        load(&page.replace("TEXT", &"a<br>".repeat(9)));
    }
}

/// Where text is hit and where a stretch of it is, by the lines of its columns: at the points and
/// for the text from 3 to 38 of Chrome 159's `caretRangeFromPoint` and `Range.getClientRects`
#[test]
fn text_is_found_in_its_column() {
    let doc = load(
        "<div style='columns:3;width:320px;column-gap:10px;line-height:20px'><p id=p style='margin:0'>TEXT</p></div>"
            .replace("TEXT", TEXT)
            .as_str(),
    );
    let node = &doc.nodes[by_id(&doc, "p")];
    let lines = &node.element_data().unwrap().inline_layout_data;
    let lines = lines.as_deref().unwrap();
    let mut columns = std::collections::BTreeSet::new();
    for line in lines.layout.lines() {
        let metrics = line.metrics();
        let start = metrics.inline_min_coord;
        let middle = f32::midpoint(metrics.block_min_coord, metrics.block_max_coord);
        columns.insert(start as i32);
        let text = line.text_range();
        assert_eq!(
            node.text_offset_at_point(start + 0.5, middle),
            Some(text.start)
        );
        let mut found = Vec::new();
        crate::node::text_range_geometry(&lines.layout, text, |at, index| found.push((at, index)));
        let [(at, index)] = found[..] else {
            panic!("{found:?}");
        };
        assert!(lines.layout.get(index).unwrap().text_range() == line.text_range());
        assert!(
            (at.x0 as f32 - start).abs() < 0.01 && at.y0 < middle.into() && at.y1 > middle.into()
        );
    }
    assert_eq!(columns.into_iter().collect::<Vec<_>>(), [0, 110, 220]);
}

/// In lines that are one under the other, `text_range_geometry` is Parley's, but for how wide a line
/// break is
#[test]
fn a_range_of_text_is_where_parley_has_it() {
    let doc = load(
        "<div id=p style='width:120px;white-space:pre-wrap'>one two three four\nfive\n\nsix seven eight nine ten eleven twelve\n</div>",
    );
    let node = &doc.nodes[by_id(&doc, "p")];
    let lines = &node.element_data().unwrap().inline_layout_data;
    let layout = &lines.as_deref().unwrap().layout;
    let end = layout.lines().last().unwrap().text_range().end;
    for (from, to) in (0..=end).flat_map(|from| (from + 1..=end).map(move |to| (from, to))) {
        let at =
            |index| parley::Cursor::from_byte_index(layout, index, parley::Affinity::Downstream);
        let mut theirs = parley::Selection::new(at(from), at(to)).geometry(layout);
        for (at, index) in &mut theirs {
            let line = layout.get(*index).unwrap();
            if let Some((end, wide)) = crate::node::line_break_place(layout, &line, &(from..to)) {
                at.x1 = end + wide;
            }
        }
        let mut ours = Vec::new();
        crate::node::text_range_geometry(layout, from..to, |at, line| ours.push((at, line)));
        assert_eq!(ours, theirs, "{from}..{to}");
    }
}

/// Chrome 159
#[test]
fn white_space_at_the_end_of_a_line_is_nothing_to_scroll_to() {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
        font_ctx: Some(crate::test_html::go_mono_font_ctx()),
        ..Default::default()
    };
    let html = "<div id=m style=\"columns:1;width:50px;font:20px 'Go Mono'\"><p id=p>abcd abcd abcd</p></div>";
    let mut doc = crate::test_html::load(html, config);
    doc.resolve(0.0);
    for id in ["m", "p"] {
        let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
        assert_eq!(node.unrounded_layout().scroll_width(), 0.0, "{id}");
    }
}

/// Finding the width of what is around the columns puts their content back in one
#[test]
fn columns_stay_when_only_their_width_was_asked_for() {
    let mut doc = load(
        "<div id=o style='width: 400px'><div style='position: absolute'><div style='columns: 2'>\
         <div style='height: 20px'></div><p id=p style='height: 20px; margin: 0'></p></div>\
         <div style='width: 200px'></div></div></div>",
    );
    assert_eq!(rects(&doc, "p"), "108 0 92 20");
    let o = by_id(&doc, "o");
    doc.mutate().set_style_property(o, "width", "390px");
    doc.resolve(0.0);
    assert_eq!(rects(&doc, "p"), "108 0 92 20");
}

/// The lines are measured from the padding box, whose border the container does not have yet the
/// first time it is laid out
#[test]
fn a_border_is_nothing_to_scroll_to() {
    let doc = load("<div id=m style='columns: 2; border: 3px solid'>a</div>");
    let columns = doc.nodes[by_id(&doc, "m")].unrounded_layout();
    assert_eq!(columns.scroll_height(), 0.0);
}

/// Chrome 159
#[test]
fn a_line_goes_to_the_next_column_and_the_float_beside_it_stays() {
    let html = "<div id=m style=\"columns:2;column-fill:auto;width:190px;height:100px;column-gap:10px;orphans:2;widows:1\">\
        <div style=\"height:20px\"></div>\
        <div id=f style=\"float:left;width:100%;height:80px\"></div>&nbsp;<br></div>";
    let doc = load(html);
    assert_eq!(rects(&doc, "f"), "0 20 90 80");
    let columns = doc.nodes[by_id(&doc, "m")].unrounded_layout();
    assert_eq!(
        (columns.scroll_width(), columns.scroll_height()),
        (0.0, 0.0)
    );
}

#[test]
fn gaps_between_columns_keep_their_fractions() {
    let doc = load(
        "<div style='columns:100;column-fill:auto;gap:1.01px;width:0;height:1px'>\
         <div id=q style='height:3px'></div></div>",
    );
    assert_eq!(rects(&doc, "q"), "0 0 0 1 | 1.02 0 0 1 | 2.02 0 0 1");
}

/// Chrome 159
#[test]
fn no_column_ends_before_the_first_box() {
    let cases = [
        ("height: 10px", "0 0 400 40", "0 30 192 10"),
        ("height: 0", "0 0 400 30", "0 30 192 0"),
        (
            "height: 5px",
            "0 0 400 32.5",
            "0 30 192 2.5 | 208 0 192 2.5",
        ),
        ("height: 40px", "0 0 400 35", "0 30 192 5 | 208 0 192 35"),
    ];
    for (style, columns, first) in cases {
        let doc = load(&format!(
            "<div id=m style='columns: 2; column-gap: 16px; width: 400px'>\
             <div id=b style='margin-top: 30px; {style}'></div></div>"
        ));
        assert_eq!(rects(&doc, "m"), columns, "{style}");
        assert_eq!(rects(&doc, "b"), first, "{style}");
    }
}

/// Chrome 159
#[test]
fn a_table_cell_has_columns() {
    let doc = load(
        "<div id=m style='display: table-cell; columns: 2; column-gap: 10px; width: 100px'>\
         <div id=b style='height: 60px'></div></div>",
    );
    assert_eq!(rects(&doc, "m"), "0 0 100 30");
    assert_eq!(rects(&doc, "b"), "0 0 45 30 | 55 0 45 30");
    let doc = load(
        "<div id=m style='display: table-cell; columns: 3; column-gap: 10px'>\
         <div style='width: 50px; height: 30px'></div></div>",
    );
    assert_eq!(rects(&doc, "m"), "0 0 170 10");
}

/// Chrome 159
#[test]
fn a_box_of_no_height_stays_at_the_end_of_its_column() {
    let doc = load(
        "<div id=m style='columns: 2; column-gap: 16px; width: 400px; line-height: 20px'>\
         <div style='height: 20px; break-inside: avoid'></div><div id=b></div></div>",
    );
    assert_eq!(rects(&doc, "m"), "0 0 400 20");
    assert_eq!(rects(&doc, "b"), "0 20 192 0");
}

/// Chrome 159
#[test]
fn what_follows_a_line_higher_than_its_column_is_in_the_next() {
    let doc = load(
        "<div style='columns: 2; column-gap: 16px; width: 400px; max-height: 20px; line-height: 20px'>\
         <img style='width: 30px; height: 20px'><br><span id=b>x</span></div>",
    );
    assert!(rects(&doc, "b").starts_with("208 "), "{}", rects(&doc, "b"));
}

/// Chrome 159: the margin a column ends with counts for how high all are
#[test]
fn columns_are_as_high_as_their_share() {
    let cases = [
        ("<p></p><p></p>", "0 0 400 44"),
        (
            "<div style='height: 20px; margin-bottom: 30px'></div><div style='height: 20px'></div>",
            "0 0 400 35",
        ),
    ];
    for (html, columns) in cases {
        let doc = load(&format!(
            "<style>p {{ height: 20px; margin: 16px 0 }}</style>\
             <div id=m style='columns: 2; column-gap: 16px; width: 400px'>{html}</div>"
        ));
        assert_eq!(rects(&doc, "m"), columns, "{html}");
    }
}

/// Chrome 159
#[test]
fn the_edges_around_nothing_are_in_one_column() {
    let cases = [
        (
            "<div id=b style='padding-bottom: 50px; border-bottom: 50px solid'></div>",
            "0 0 100 100",
            "0 0 50 100",
        ),
        (
            "<div style='height: 10px'></div><div id=b style='padding-bottom: 70px'></div>",
            "0 0 100 70",
            "50 0 50 70",
        ),
    ];
    for (html, columns, last) in cases {
        let doc = load(&format!(
            "<div id=m style='columns: 2; column-gap: 0; width: 100px'>{html}</div>"
        ));
        assert_eq!(rects(&doc, "m"), columns, "{html}");
        assert_eq!(rects(&doc, "b"), last, "{html}");
    }
}

/// Chrome 159
#[test]
#[cfg(feature = "floats")]
fn a_first_box_below_floats_starts_in_the_column_they_end_in() {
    let forced = "<div style='float: left; width: 100px'><div style='height: 20px'></div>\
                  <div style='break-before: column; height: 50px'></div></div>";
    let long = "<div style='float: left; width: 100px; height: 90px'></div>";
    let cases = [
        (
            forced,
            "<div style='clear: both; height: 150px'></div>",
            "0 0 300 100",
        ),
        (
            long,
            "<div style='clear: both'>x<br>x<br>x<br>x</div>",
            "0 0 300 70",
        ),
    ];
    for (float, html, columns) in cases {
        let doc = load(&format!(
            "<div id=m style='columns: 3; column-gap: 0; width: 300px; line-height: 20px'>{float}{html}</div>"
        ));
        assert_eq!(rects(&doc, "m"), columns, "{html}");
    }
}

/// Chrome 159
#[test]
fn the_edge_under_a_box_is_in_the_column_of_its_end() {
    let cases = [
        ("<p id=b>x", "0 0 400 25", "0 0 192 25"),
        ("<p>x<p>x<p id=b>x", "0 0 400 50", "208 0 192 25"),
        ("<p id=b>x<br>x", "0 0 400 40", "0 0 192 40 | 208 0 192 25"),
        ("<p id=b><img>", "0 0 400 25", "0 0 192 25"),
        (
            "<p id=b><img style='margin-bottom: 9px'>",
            "0 0 400 34",
            "0 0 192 34",
        ),
        (
            "<div style='padding-bottom: 3px'><p>x<p>x<p id=b>x</div>",
            "0 0 400 50",
            "208 0 192 25",
        ),
    ];
    for (html, columns, last) in cases {
        let doc = load(&format!(
            "<style>p {{ margin: 0; border-bottom: 5px solid }} img {{ display: block; height: 20px }}</style>\
             <div id=m style='columns: 2; column-gap: 16px; width: 400px; line-height: 20px'>{html}</div>"
        ));
        assert_eq!(rects(&doc, "m"), columns, "{html}");
        assert_eq!(rects(&doc, "b"), last, "{html}");
    }
}
