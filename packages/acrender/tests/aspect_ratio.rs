//! acrender: `aspect-ratio` of boxes with contents in every kind of container (`layout::ratio`)
#[path = "support/mod.rs"]
mod support;

/// The border box of `#box` in the page
fn rect(html: &str) -> [f32; 4] {
    let style = "body { margin: 0; width: 200px; font: 16px/20px sans-serif }";
    let page = format!("<!DOCTYPE html><style>{style}</style>{html}");
    let mut doc = support::load(&page, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    let node = doc.get_node(doc.get_element_by_id("box").unwrap()).unwrap();
    let at = node.absolute_position(0.0, 0.0);
    let size = node.final_layout().size;
    [at.x, at.y, size.width, size.height]
}

const BIG: &str = "<div style='width:150px;height:70px'></div>";

/// What Chrome 159 gives
#[test]
fn a_box_is_sized_by_its_ratio() {
    let cases: &[(&str, &str, &str, [f32; 4])] = &[
        // (in the viewport, which nothing in the page stands between)
        (
            "",
            "aspect-ratio:2/1;position:absolute;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "",
            "aspect-ratio:2/1;position:fixed;width:60px;top:10px",
            BIG,
            [0.0, 10.0, 60.0, 70.0],
        ),
        ("", "aspect-ratio:2/1", BIG, [0.0, 0.0, 200.0, 100.0]),
        ("", "aspect-ratio:auto 1/2", "", [0.0, 0.0, 200.0, 400.0]),
        (
            "",
            "aspect-ratio:2/1;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:60px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "",
            "aspect-ratio:2/1;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "",
            "aspect-ratio:2/1;min-height:80px",
            BIG,
            [0.0, 0.0, 200.0, 100.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;min-height:80px",
            "",
            [0.0, 0.0, 200.0, 400.0],
        ),
        (
            "",
            "aspect-ratio:2/1;max-height:40px",
            BIG,
            [0.0, 0.0, 80.0, 40.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;max-height:40px",
            "",
            [0.0, 0.0, 20.0, 40.0],
        ),
        (
            "",
            "aspect-ratio:2/1;min-width:120px",
            BIG,
            [0.0, 0.0, 200.0, 100.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;min-width:120px",
            "",
            [0.0, 0.0, 200.0, 400.0],
        ),
        (
            "",
            "aspect-ratio:2/1;max-width:50px",
            BIG,
            [0.0, 0.0, 50.0, 70.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;max-width:50px",
            "",
            [0.0, 0.0, 50.0, 100.0],
        ),
        (
            "",
            "aspect-ratio:2/1;max-width:50px;min-height:80px",
            BIG,
            [0.0, 0.0, 50.0, 80.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;max-width:50px;min-height:80px",
            "",
            [0.0, 0.0, 50.0, 100.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:60px;min-height:80px",
            BIG,
            [0.0, 0.0, 60.0, 80.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:60px;min-height:80px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:60px;max-height:10px",
            BIG,
            [0.0, 0.0, 60.0, 10.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:60px;max-height:10px",
            "",
            [0.0, 0.0, 60.0, 10.0],
        ),
        (
            "",
            "aspect-ratio:2/1;height:30px;min-width:100px",
            BIG,
            [0.0, 0.0, 100.0, 30.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;height:30px;min-width:100px",
            "",
            [0.0, 0.0, 100.0, 30.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:60px;padding:5px 10px;border:1px solid",
            BIG,
            [0.0, 0.0, 82.0, 82.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:60px;padding:5px 10px;border:1px solid",
            "",
            [0.0, 0.0, 82.0, 132.0],
        ),
        (
            "",
            "aspect-ratio:2/1;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            BIG,
            [0.0, 0.0, 60.0, 82.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            "",
            [0.0, 0.0, 60.0, 88.0],
        ),
        (
            "",
            "aspect-ratio:2/1;box-sizing:border-box;height:60px;padding:5px 10px",
            BIG,
            [0.0, 0.0, 170.0, 60.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;box-sizing:border-box;height:60px;padding:5px 10px",
            "",
            [0.0, 0.0, 45.0, 60.0],
        ),
        (
            "",
            "aspect-ratio:2/1;padding:5px 10px",
            BIG,
            [0.0, 0.0, 200.0, 100.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;padding:5px 10px",
            "",
            [0.0, 0.0, 200.0, 370.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:60px;overflow:hidden",
            BIG,
            [0.0, 0.0, 60.0, 30.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:60px;overflow:hidden",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "",
            "aspect-ratio:2/1;height:20px;overflow:hidden",
            BIG,
            [0.0, 0.0, 40.0, 20.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;height:20px;overflow:hidden",
            "",
            [0.0, 0.0, 10.0, 20.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:60px;min-height:0",
            BIG,
            [0.0, 0.0, 60.0, 30.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:60px;min-height:0",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "",
            "aspect-ratio:2/1;height:20px;min-width:0",
            BIG,
            [0.0, 0.0, 40.0, 20.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;height:20px;min-width:0",
            "",
            [0.0, 0.0, 10.0, 20.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:min-content",
            BIG,
            [0.0, 0.0, 150.0, 75.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:min-content",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:fit-content;max-height:30px",
            BIG,
            [0.0, 0.0, 60.0, 30.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:fit-content;max-height:30px",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:60px;height:min-content",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:60px;height:min-content",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "",
            "aspect-ratio:2/1;width:stretch;max-height:30px",
            BIG,
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;width:stretch;max-height:30px",
            "",
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "",
            "aspect-ratio:2/1;box-sizing:border-box;width:10px;padding:10px",
            BIG,
            [0.0, 0.0, 20.0, 90.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;box-sizing:border-box;width:10px;padding:10px",
            "",
            [0.0, 0.0, 20.0, 20.0],
        ),
        (
            "height:90px",
            "aspect-ratio:2/1;height:50%",
            BIG,
            [0.0, 0.0, 150.0, 45.0],
        ),
        (
            "height:90px",
            "aspect-ratio:2/1;max-height:50%",
            BIG,
            [0.0, 0.0, 90.0, 45.0],
        ),
        (
            "width:max-content",
            "aspect-ratio:2/1",
            BIG,
            [0.0, 0.0, 150.0, 75.0],
        ),
        (
            "width:max-content",
            "aspect-ratio:auto 1/2",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "width:max-content",
            "aspect-ratio:2/1;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "width:max-content",
            "aspect-ratio:auto 1/2;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "width:max-content",
            "aspect-ratio:2/1;min-height:80px",
            BIG,
            [0.0, 0.0, 160.0, 80.0],
        ),
        (
            "width:max-content",
            "aspect-ratio:auto 1/2;min-height:80px",
            "",
            [0.0, 0.0, 40.0, 80.0],
        ),
        (
            "",
            "aspect-ratio:2/1;display:inline-block;vertical-align:top;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;display:inline-block;vertical-align:top;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "",
            "aspect-ratio:2/1;display:inline-block;vertical-align:top;min-height:80px",
            BIG,
            [0.0, 0.0, 160.0, 80.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;display:inline-block;vertical-align:top;min-height:80px",
            "",
            [0.0, 0.0, 40.0, 80.0],
        ),
        (
            "",
            "aspect-ratio:2/1;display:flex;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;display:flex;width:60px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "",
            "aspect-ratio:2/1;display:flex;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            BIG,
            [0.0, 0.0, 60.0, 82.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;display:flex;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            "",
            [0.0, 0.0, 60.0, 88.0],
        ),
        (
            "",
            "aspect-ratio:2/1;display:grid;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;display:grid;width:60px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "",
            "aspect-ratio:2/1;display:grid;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "",
            "aspect-ratio:auto 1/2;display:grid;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "display:flex",
            "aspect-ratio:2/1;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "display:flex",
            "aspect-ratio:auto 1/2;width:60px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "display:flex",
            "aspect-ratio:2/1;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "display:flex",
            "aspect-ratio:auto 1/2;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "display:flex",
            "aspect-ratio:2/1;min-height:80px",
            BIG,
            [0.0, 0.0, 160.0, 80.0],
        ),
        (
            "display:flex",
            "aspect-ratio:auto 1/2;min-height:80px",
            "",
            [0.0, 0.0, 40.0, 80.0],
        ),
        (
            "display:flex",
            "aspect-ratio:2/1;max-height:40px",
            BIG,
            [0.0, 0.0, 80.0, 40.0],
        ),
        (
            "display:flex",
            "aspect-ratio:auto 1/2;max-height:40px",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "display:flex",
            "aspect-ratio:2/1;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            BIG,
            [0.0, 0.0, 60.0, 82.0],
        ),
        (
            "display:flex",
            "aspect-ratio:auto 1/2;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            "",
            [0.0, 0.0, 60.0, 88.0],
        ),
        (
            "display:flex",
            "aspect-ratio:2/1;height:60px;max-width:50px",
            BIG,
            [0.0, 0.0, 50.0, 60.0],
        ),
        (
            "display:flex",
            "aspect-ratio:auto 1/2;height:60px;max-width:50px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:2/1",
            BIG,
            [0.0, 0.0, 150.0, 75.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:auto 1/2",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:2/1;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:auto 1/2;width:60px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:2/1;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:auto 1/2;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:2/1;max-width:50px",
            BIG,
            [0.0, 0.0, 50.0, 25.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:auto 1/2;max-width:50px",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:2/1;min-height:80px",
            BIG,
            [0.0, 0.0, 160.0, 80.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "aspect-ratio:auto 1/2;min-height:80px",
            "",
            [0.0, 0.0, 40.0, 80.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:2/1",
            BIG,
            [0.0, 0.0, 200.0, 100.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:auto 1/2",
            "",
            [0.0, 0.0, 200.0, 400.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:2/1;height:60px",
            BIG,
            [0.0, 0.0, 200.0, 60.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:auto 1/2;height:60px",
            "",
            [0.0, 0.0, 200.0, 60.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:2/1;max-height:40px",
            BIG,
            [0.0, 0.0, 200.0, 40.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:auto 1/2;max-height:40px",
            "",
            [0.0, 0.0, 200.0, 40.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:2/1;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            BIG,
            [0.0, 0.0, 60.0, 82.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:auto 1/2;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            "",
            [0.0, 0.0, 60.0, 88.0],
        ),
        (
            "display:grid",
            "aspect-ratio:2/1",
            BIG,
            [0.0, 0.0, 200.0, 100.0],
        ),
        (
            "display:grid",
            "aspect-ratio:auto 1/2",
            "",
            [0.0, 0.0, 200.0, 400.0],
        ),
        (
            "display:grid",
            "aspect-ratio:2/1;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "display:grid",
            "aspect-ratio:auto 1/2;width:60px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "display:grid",
            "aspect-ratio:2/1;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "display:grid",
            "aspect-ratio:auto 1/2;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "display:grid",
            "aspect-ratio:2/1;width:60px;padding:5px 10px;border:1px solid",
            BIG,
            [0.0, 0.0, 82.0, 82.0],
        ),
        (
            "display:grid",
            "aspect-ratio:auto 1/2;width:60px;padding:5px 10px;border:1px solid",
            "",
            [0.0, 0.0, 82.0, 132.0],
        ),
        (
            "display:grid",
            "aspect-ratio:2/1;width:stretch;max-height:30px",
            BIG,
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "display:grid",
            "aspect-ratio:auto 1/2;width:stretch;max-height:30px",
            "",
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "display:grid;justify-items:start",
            "aspect-ratio:2/1",
            BIG,
            [0.0, 0.0, 150.0, 75.0],
        ),
        (
            "display:grid;justify-items:start",
            "aspect-ratio:auto 1/2",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "display:grid;justify-items:start",
            "aspect-ratio:2/1;min-height:80px",
            BIG,
            [0.0, 0.0, 160.0, 80.0],
        ),
        (
            "display:grid;justify-items:start",
            "aspect-ratio:auto 1/2;min-height:80px",
            "",
            [0.0, 0.0, 40.0, 80.0],
        ),
        (
            "display:grid;justify-items:start",
            "aspect-ratio:2/1;max-width:50px",
            BIG,
            [0.0, 0.0, 50.0, 70.0],
        ),
        (
            "display:grid;justify-items:start",
            "aspect-ratio:auto 1/2;max-width:50px",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute",
            BIG,
            [0.0, 0.0, 150.0, 75.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute",
            "",
            [0.0, 0.0, 0.0, 0.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;width:60px",
            BIG,
            [0.0, 0.0, 60.0, 70.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;width:60px",
            "",
            [0.0, 0.0, 60.0, 120.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;height:60px",
            BIG,
            [0.0, 0.0, 150.0, 60.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;height:60px",
            "",
            [0.0, 0.0, 30.0, 60.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            BIG,
            [0.0, 0.0, 60.0, 82.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;box-sizing:border-box;width:60px;padding:5px 10px;border:1px solid",
            "",
            [0.0, 0.0, 60.0, 88.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;min-height:80px",
            BIG,
            [0.0, 0.0, 160.0, 80.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;min-height:80px",
            "",
            [0.0, 0.0, 40.0, 80.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;inset:5px",
            BIG,
            [5.0, 5.0, 190.0, 95.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;inset:5px",
            "",
            [5.0, 5.0, 190.0, 380.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;inset:5px;width:60px",
            BIG,
            [5.0, 5.0, 60.0, 70.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;inset:5px;width:60px",
            "",
            [5.0, 5.0, 60.0, 120.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;inset:5px;height:60px",
            BIG,
            [5.0, 5.0, 150.0, 60.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;inset:5px;height:60px",
            "",
            [5.0, 5.0, 30.0, 60.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;inset:5px;max-height:40px",
            BIG,
            [5.0, 5.0, 80.0, 40.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;inset:5px;max-height:40px",
            "",
            [5.0, 5.0, 20.0, 40.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:2/1;position:absolute;inset:5px;width:min-content",
            BIG,
            [5.0, 5.0, 220.0, 110.0],
        ),
        (
            "position:relative;height:120px",
            "aspect-ratio:auto 1/2;position:absolute;inset:5px;width:min-content",
            "",
            [5.0, 5.0, 55.0, 110.0],
        ),
    ];
    for (outer, style, contents, want) in cases {
        let html =
            format!("<div style='{outer}'><div id=box style='{style}'>{contents}</div></div>");
        assert_eq!(rect(&html), *want, "{outer} | {style} | {contents}");
    }
}

/// The contents grow the box, but their percentages are of the height by the ratio
#[test]
fn a_percentage_is_of_the_height_by_the_ratio() {
    let html = "<div style='width:100px;aspect-ratio:2/1'><div style='height:50px'></div><div id=box style='height:100%'></div></div>";
    assert_eq!(rect(html), [0.0, 50.0, 100.0, 50.0]);
}

/// A flex item is not flexed to less than its height makes it, and what its height is limited to
/// does not limit what it flexes to
#[test]
fn an_item_keeps_the_size_of_its_ratio() {
    let cases = [
        (
            "display:flex;width:0;height:100px",
            "aspect-ratio:1",
            [0.0, 0.0, 100.0, 100.0],
        ),
        (
            "display:flex;flex-direction:column;width:100px;height:0",
            "aspect-ratio:1",
            [0.0, 0.0, 100.0, 100.0],
        ),
        (
            "display:flex;width:0;height:100px",
            "aspect-ratio:1;width:100px;height:100px",
            [0.0, 0.0, 100.0, 100.0],
        ),
        (
            "display:flex;width:100px",
            "aspect-ratio:1/2;max-height:100px;flex:1",
            [0.0, 0.0, 100.0, 100.0],
        ),
        (
            "display:flex",
            "aspect-ratio:1/1;flex-basis:content;height:100px;width:20px;min-width:0",
            [0.0, 0.0, 100.0, 100.0],
        ),
        (
            "display:flex;flex-direction:column",
            "aspect-ratio:1/1;flex-basis:content;width:100px;height:20px;min-height:0",
            [0.0, 0.0, 100.0, 100.0],
        ),
    ];
    for (outer, style, want) in cases {
        let html = format!("<div style='{outer}'><div id=box style='{style}'></div></div>");
        assert_eq!(rect(&html), want, "{outer} | {style}");
    }
}

/// A picture as wide as the box around it takes no room in the least width of that box
#[test]
fn a_percentage_wide_picture_does_not_widen_the_box_around_it() {
    let html = "<div style='display:inline-flex'><span id=box style='display:inline-flex;aspect-ratio:1/1;height:20px'><canvas style='width:100%;height:100%'></canvas></span></div>";
    assert_eq!(rect(html), [0.0, 0.0, 20.0, 20.0]);
}

#[test]
fn nested_ratios_take_no_longer_with_each_level() {
    let start = std::time::Instant::now();
    for style in [
        "aspect-ratio:2/1;min-height:5px",
        "display:flex;aspect-ratio:2/1;min-height:5px",
        "display:flex;flex-direction:column;aspect-ratio:2/1",
        "display:inline-block;aspect-ratio:2/1",
        "float:left;aspect-ratio:2/1;max-height:900px",
        "display:grid;aspect-ratio:2/1",
    ] {
        let mut html = String::from("<div id=box style='width:10px;height:10px'></div>");
        for _ in 0..40 {
            html = format!("<div style='{style}'>{html}</div>");
        }
        rect(&html);
    }
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
}
