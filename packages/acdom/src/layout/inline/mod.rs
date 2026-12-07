mod boxes;
mod build;
mod layout;

pub(crate) use build::build_inline_layout_into;

/// acrender: the line count after which the inline content of `id` is clamped (css-overflow-4
/// `max-lines` with `continue: collapse` / `discard` / `-webkit-legacy`, which `line-clamp` and
/// `-webkit-line-clamp` set)
pub(crate) fn line_clamp(
    nodes: &crate::NodeTree,
    id: crate::traits::node_id::NodeId,
) -> Option<usize> {
    use acss::properties::keywords::Continue;
    let style = nodes.get(id)?.style()?;
    if !matches!(
        style.groups.r#continue(),
        Continue::Collapse | Continue::WebkitLegacy | Continue::Discard
    ) {
        return None;
    }
    let count = style.groups.max_lines().count?;
    usize::try_from(count).ok().filter(|&n| n > 0)
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn heights(css: &str) -> (f32, f32) {
        let html = format!(
            "<style>body {{ margin: 0 }} p {{ margin: 0; width: 40px; font: 10px/10px monospace }} {css}</style>\
             <p id=free>aaaa bbbb cccc dddd eeee</p><p id=clamped>aaaa bbbb cccc dddd eeee</p>"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        let height = |name: &str| {
            let id: NodeId = doc
                .nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap();
            doc.nodes[id].final_layout().size.height
        };
        (height("free"), height("clamped"))
    }

    #[test]
    fn line_clamp_ends_the_box_after_its_lines() {
        let (free, clamped) = heights(
            "#clamped { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden }",
        );
        assert_eq!(free, 50.0);
        assert_eq!(clamped, 20.0);
        let (_, clamped) = heights("#clamped { line-clamp: 3 }");
        assert_eq!(clamped, 30.0);
        // `max-lines` alone (`continue: normal`) does not clamp
        let (_, clamped) = heights("#clamped { max-lines: 1 }");
        assert_eq!(clamped, 50.0);
    }

    #[test]
    fn an_inline_block_narrower_than_its_only_box_keeps_that_box_baseline() {
        let html = "<style>body { margin: 0 } p { margin: 0; width: 200px; font: 10px/10px monospace } \
                    .o { display: inline-block; width: 16px } \
                    .i { display: inline-block; width: 24px; height: 24px }</style>\
                    <p id=direct>ab <span class=i>1</span> cd</p>\
                    <p id=nested>ab <span class=o id=outer><span class=i>1</span></span> cd</p>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let size = |name: &str| {
            let id: NodeId = doc
                .nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap();
            doc.nodes[id].final_layout().size
        };
        assert_eq!(size("outer").height, 24.0);
        assert_eq!(size("nested").height, size("direct").height);
    }
}
