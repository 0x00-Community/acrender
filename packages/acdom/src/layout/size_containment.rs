//! acrender: css-contain-2 size containment (§3.1, `contain: size` and what includes it): how large a box is as if
//! nothing were in it
use markup5ever::local_name;
use taffy::{
    AvailableSpace, CoreStyle as _, MaybeMath as _, MaybeResolve as _, NodeId, ResolveOrZero as _,
    RunMode, Size,
};

use super::construct::is_text_field_type;
use super::replaced::is_replaced_element;
use super::{LayoutPassState, dom_node_id, resolve_calc_value, sized_by_content};
use crate::Node;

/// What containment leaves of the size of a control without its contents, as in Chrome 159
#[derive(Clone, Copy, Default)]
struct ControlSize {
    /// It is as wide and as high as without containment
    kept: [bool; 2],
    /// How wide and high it is without anything in it
    empty: Size<f32>,
}

impl Node {
    fn contained_control(&self, inline_only: bool) -> ControlSize {
        let kept = |kept| ControlSize {
            kept,
            empty: Size::ZERO,
        };
        let Some(element) = self.element_data() else {
            return ControlSize::default();
        };
        if let Some(select) = element.select_data().filter(|select| select.drawn) {
            let rows = select.size as f32 * select.empty_row;
            return match select.list_box {
                true => ControlSize {
                    kept: [false; 2],
                    empty: Size {
                        width: 0.0,
                        height: rows,
                    },
                },
                false => ControlSize {
                    kept: [inline_only, self.has_native_appearance()],
                    empty: Size {
                        width: select.inset.start + select.inset.end,
                        height: 0.0,
                    },
                },
            };
        }
        let is_sized_by_content = sized_by_content(self);
        match &*element.name.local {
            "textarea" => kept([!is_sized_by_content; 2]),
            "input" => match element.attr(local_name!("type")) {
                kind if is_text_field_type(kind) => kept([!is_sized_by_content; 2]),
                Some(kind)
                    if ["range", "file"]
                        .iter()
                        .any(|k| kind.eq_ignore_ascii_case(k)) =>
                {
                    kept([true, false])
                }
                _ => kept([self.is_native_checkbox_or_radio(); 2]),
            },
            _ => ControlSize::default(),
        }
    }

    /// Whether the box has no baseline, though something in it may (css-contain-2 §3.2). In Chrome 159, those that
    /// the theme draws keep theirs
    pub(crate) fn suppresses_baseline(&self) -> bool {
        let is_drawn = self.is_native_checkbox_or_radio()
            || self.element_data().is_some_and(|element| {
                let kind = element.attr(local_name!("type"));
                match &*element.name.local {
                    "progress" | "meter" => true,
                    "input" => kind.is_some_and(|kind| kind.eq_ignore_ascii_case("range")),
                    _ => false,
                }
            });
        self.style().is_some_and(|style| style.containment().layout)
            && !self.is_non_atomic_inline()
            && !is_drawn
    }
}

impl LayoutPassState<'_> {
    /// acrender: the size `contain-intrinsic-size` gives the contents of a box with size containment, and
    /// whether that is of its width alone. The layout runs in the box's own writing mode, where
    /// its inline size is the width
    pub(super) fn contained_size(&self, node: &crate::Node) -> Option<(bool, Size<Option<f32>>)> {
        let (inline_only, styles) = (node.size_containment()?, node.style()?);
        let zoom = styles.effective_zoom();
        let remembered = match node.skips_contents() {
            true => self.skipped_contents.remembered(node),
            false => Size::NONE,
        };
        let intrinsic = |value: &acss::values::ui::ComputedContainIntrinsic, last: Option<f32>| {
            let last = last.filter(|_| value.auto);
            last.or(value.length.as_ref().map(|px| px.0))
                .map(|px| px * zoom)
        };
        let contents = Size {
            width: intrinsic(styles.groups.contain_intrinsic_width(), remembered.width),
            height: intrinsic(styles.groups.contain_intrinsic_height(), remembered.height),
        };
        Some((inline_only, self.layout_frame().logical_size(contents)))
    }

    /// acrender: the box `node_id` where what is in it is left out, being too far off the screen
    pub(super) fn size_left_out(
        &self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
    ) -> Option<taffy::LayoutOutput> {
        let node = &self.nodes[dom_node_id(node_id)];
        if !node.leaves_contents_out() {
            return None;
        }
        let Size {
            width: Some(width),
            height: Some(height),
        } = inputs.known_dimensions
        else {
            return None;
        };
        Some(taffy::LayoutOutput::from_outer_size(Size { width, height }))
    }

    /// acrender: how large the grid `node_id` is (its border box) with nothing in it but its tracks and gaps
    fn size_of_tracks(&mut self, node_id: NodeId, inputs: taffy::tree::LayoutInput) -> Size<f32> {
        let around = self.emptied.replace(dom_node_id(node_id));
        let measured = taffy::tree::LayoutInput {
            run_mode: RunMode::ComputeSize,
            axis: taffy::RequestedAxis::Both,
            ..inputs
        };
        let size = self.lay_out_tracks(node_id, measured).size;
        self.emptied = around;
        size
    }

    /// acrender: css-contain-2 size containment (`contain: size`, `strict` or `inline-size`, or a
    /// `container-type` of either size): in each contained axis whose size would come from the
    /// contents, the box is as large as if it were empty, its contents `contain-intrinsic-width` /
    /// `-height` large (0 for `none`), clamped by its min and max sizes. Its contents are laid out in
    /// that size and overflow it. Chrome 159 sizes a 2px padded, 1px bordered `contain: size` box
    /// around a 40x30 child 800x6 as a block, 6x6 as an inline-block or absolutely positioned, and
    /// 6x36 as an `inline-size` inline-block
    /// Replaced elements take the size for their natural one ([`ReplacedContext`])
    pub(super) fn size_contained_inputs(
        &mut self,
        node_id: NodeId,
        mut inputs: taffy::tree::LayoutInput,
    ) -> taffy::tree::LayoutInput {
        let node = &self.nodes[dom_node_id(node_id)];
        let element = node.data.downcast_element();
        if element.is_some_and(is_replaced_element) {
            return inputs;
        }
        let Some((inline_only, contents)) = self.contained_size(node) else {
            return inputs;
        };
        let style = self.child_layout_style(node);
        let parent = inputs.parent_size;
        let padding = style
            .padding()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let padding_border = (padding + border).sum_axes();
        let box_sizing = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => padding_border,
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let min = style
            .min_size()
            .maybe_resolve(parent, resolve_calc_value)
            .maybe_add(box_sizing);
        let max = style
            .max_size()
            .maybe_resolve(parent, resolve_calc_value)
            .maybe_add(box_sizing);
        let styled = style.size().maybe_resolve(parent, resolve_calc_value);
        let has_aspect_ratio = style.aspect_ratio().is_some();
        drop(style);
        // (its columns and tracks are there without anything in them)
        let room = match inputs.available_space.width {
            AvailableSpace::Definite(room) => AvailableSpace::Definite(room - padding_border.width),
            room => room,
        };
        let columns = node.width_of_empty_columns(room);
        let mut control = node.contained_control(inline_only);
        // (a size the page says for the contents is the one)
        control.kept[0] &= contents.width.is_none();
        control.kept[1] &= contents.height.is_none();
        let is_grid = matches!(
            node.taffy_display(),
            taffy::Display::Grid | taffy::Display::GridLanes
        );
        let has_open_axis = inputs.known_dimensions.width.is_none() && contents.width.is_none()
            || inputs.known_dimensions.height.is_none() && contents.height.is_none();
        let tracks = (is_grid && has_open_axis).then(|| self.size_of_tracks(node_id, inputs));
        let contents = Size {
            width: (contents.width.or(columns)).or((!is_grid).then_some(control.empty.width)),
            height: contents
                .height
                .or((!is_grid).then_some(control.empty.height)),
        };
        // Taffy sizes the box by its style where it has one, unless it measures the contents alone
        let inherent = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let size = |contents: Option<f32>,
                    tracks: Option<f32>,
                    padding_border: f32,
                    min: Option<f32>,
                    max: Option<f32>| {
            if let (None, Some(tracks)) = (contents, tracks) {
                return tracks;
            }
            let size = contents.unwrap_or(0.0) + padding_border;
            if inherent {
                size.maybe_clamp(min, max)
            } else {
                size
            }
        };
        let known = inputs.known_dimensions;
        if known.width.is_none()
            && !control.kept[0]
            && !(inherent && styled.width.is_some())
            && !(has_aspect_ratio && known.height.is_some())
        {
            inputs.known_dimensions.width = Some(size(
                contents.width,
                tracks.map(|tracks| tracks.width),
                padding_border.width,
                min.width,
                max.width,
            ));
        }
        if !inline_only
            && !control.kept[1]
            && known.height.is_none()
            && !(inherent && styled.height.is_some())
            && !(has_aspect_ratio && known.width.is_some())
        {
            inputs.known_dimensions.height = Some(size(
                contents.height,
                tracks.map(|tracks| tracks.height),
                padding_border.height,
                min.height,
                max.height,
            ));
        }
        inputs
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    fn sizes(html: &str, boxes: &[(&str, f64, f64, bool)]) {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        for &(id, width, height, applies) in boxes {
            if !applies {
                continue;
            }
            let node = doc
                .nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(id))
                .map(|(k, _)| k)
                .unwrap();
            let rect = doc.get_client_bounding_rect(node).unwrap();
            assert_eq!((rect.width, rect.height), (width, height), "{id}");
        }
    }

    /// The size the page says for the contents of a control is the one, though Chrome 159 keeps some
    /// of their sizes without it
    #[test]
    fn a_control_takes_the_size_said_for_its_contents() {
        sizes(
            "<style>.c { contain: size; contain-intrinsic-size: 50px 40px } select { border: 1px solid; padding: 0 }</style>\
             <select class=c id=a><option>abc</select><textarea class=c id=b style='border: 1px solid; padding: 2px'></textarea>\
             <input class=c id=d type=checkbox><select id=e style='appearance: none; contain: size'><option>abc</select>",
            &[
                ("a", 52.0, 42.0, true),
                ("b", 56.0, 46.0, true),
                ("d", 50.0, 40.0, true),
                ("e", 2.0, 2.0, true),
            ],
        );
    }

    /// A size container keeps margins and floats in it and stands beside a float before it, with the
    /// sizes of Chrome 159
    #[test]
    fn a_size_container_has_a_formatting_context_of_its_own() {
        let floats = cfg!(feature = "floats");
        sizes(
            "<style>body { margin: 0 } .w { width: 200px } .c { container-type: inline-size } p { margin: 15px 0; height: 10px } .f { float: left; width: 50px; height: 30px }</style>\
             <div class=w id=w1><div class=c id=c1><p></p></div></div>\
             <div class=w><div class=f></div><div class=c id=c2><p></p></div></div>\
             <div class=w><div class=c id=c3><div class=f></div></div></div>",
            &[
                ("w1", 200.0, 40.0, true),
                ("c1", 200.0, 40.0, true),
                ("c2", 150.0, 40.0, floats),
                ("c3", 200.0, 30.0, floats),
            ],
        );
    }

    /// A 2px padded, 1px bordered box around a 40x30 child, as Chrome 159 sizes it on the same
    /// pages headless: `contain: size` and `strict` (and a size `container-type`) size it as if
    /// empty in both axes, `inline-size` in its inline axis only, `content` not at all; a style
    /// size, min and max sizes, `contain-intrinsic-size`, zoom and stretching still apply. The
    /// float needs the `floats` feature and the vertical boxes `writing-mode`
    #[test]
    fn size_contained_boxes_are_sized_as_if_empty_as_in_chrome() {
        let floats = cfg!(feature = "floats");
        let vertical = cfg!(feature = "writing-mode");
        sizes(
            "<style>body { margin: 0; font: 10px sans-serif } .k { width: 40px; height: 30px; background: #888 } .p { padding: 2px; border: 1px solid }</style><div id=s1 class=p style=\"contain: size\"><div class=k></div></div><div id=s2 class=p style=\"contain: strict\"><div class=k></div></div><div id=s3 class=p style=\"contain: content\"><div class=k></div></div><div id=s4 class=p style=\"contain: size; display: inline-block\"><div class=k></div></div><div id=s5 class=p style=\"contain: inline-size; display: inline-block\"><div class=k></div></div><div id=s6 class=p style=\"contain: size; position: absolute; top: 300px\"><div class=k></div></div><div id=s7 class=p style=\"contain: size; height: 20px\"><div class=k></div></div><div id=s8 class=p style=\"contain: size; contain-intrinsic-size: 33px 22px; display: inline-block\"><div class=k></div></div><div id=s9 class=p style=\"contain: size; display: flex\"><div class=k></div></div><div id=s10 class=p style=\"contain: size; float: left\"><div class=k></div></div><div style=\"clear: both\"></div><div id=s11 class=p style=\"container-type: size\"><div class=k></div></div><div id=s12 class=p style=\"contain: size; display: grid\"><div class=k></div></div><div id=s13 class=p style=\"contain: size; min-height: 10px\"><div class=k></div></div>",
            &[
                ("s1", 800.0, 6.0, true),
                ("s2", 800.0, 6.0, true),
                ("s3", 800.0, 36.0, true),
                ("s4", 6.0, 6.0, true),
                ("s5", 6.0, 36.0, true),
                ("s6", 6.0, 6.0, true),
                ("s7", 800.0, 26.0, true),
                ("s8", 39.0, 28.0, true),
                ("s9", 800.0, 6.0, true),
                ("s10", 6.0, 6.0, floats),
                ("s11", 800.0, 6.0, true),
                ("s12", 800.0, 6.0, true),
                ("s13", 800.0, 16.0, true),
            ],
        );
        sizes(
            "<style>body { margin: 0; font: 10px sans-serif } .k { width: 40px; height: 30px; background: #888 } .p { padding: 2px; border: 1px solid }</style><div id=v1 class=p style=\"writing-mode: vertical-rl; contain: inline-size; display: inline-block\"><div class=k></div></div><div id=v2 class=p style=\"writing-mode: vertical-rl; contain: size; contain-intrinsic-size: 33px 22px; display: inline-block\"><div class=k></div></div><div id=z1 class=p style=\"zoom: 2; contain: size; contain-intrinsic-size: 10px 5px; display: inline-block\"><div class=k></div></div><div style=\"display: flex; align-items: stretch\"><div id=f1 class=p style=\"contain: size\"><div class=k></div></div><div id=f2 style=\"height: 20px; width: 5px\"></div></div><div style=\"position: relative; height: 50px\"><div id=a1 class=p style=\"contain: size; position: absolute; left: 0; right: 100px\"><div class=k></div></div></div><div id=m1 class=p style=\"contain: size; max-height: 3px; min-width: 9px; display: inline-block; box-sizing: border-box\"><div class=k></div></div><div id=g1 style=\"display: grid; grid-template-columns: auto 1fr\"><div id=g1a class=p style=\"contain: inline-size\"><div class=k></div></div><div>x</div></div>",
            &[
                ("v1", 46.0, 6.0, vertical),
                ("v2", 39.0, 28.0, vertical),
                ("z1", 32.0, 22.0, true),
                ("f1", 6.0, 20.0, true),
                ("a1", 700.0, 6.0, true),
                ("m1", 9.0, 6.0, true),
                ("g1a", 6.0, 36.0, true),
            ],
        );
    }

    /// Chrome 159: a percentage of the height of a box that is as high as its contents is `auto`,
    /// however much room there is around that
    #[test]
    fn a_percentage_of_the_height_of_an_inline_block_needs_one() {
        let canvas = |style: &str, size: (f64, f64)| {
            let html = format!(
                "<style>body {{ margin: 0; font-size: 0 }}</style><div style='height: 120px'>
                 <div style='{style}'><canvas id=c width=60 height=30 style='height: 50%'></canvas></div></div>"
            );
            sizes(&html, &[("c", size.0, size.1, true)]);
        };
        for style in [
            "display: inline-block",
            "display: inline-block; min-height: 100px",
            "display: table",
            "display: table; min-height: 100px",
        ] {
            canvas(style, (60.0, 30.0));
        }
        canvas("display: inline-block; height: 100px", (100.0, 50.0));
        canvas("display: table; height: 100px", (100.0, 50.0));
    }

    /// Chrome 159 counts the tracks and columns of an empty box, and keeps what a control is without its contents
    #[test]
    fn a_contained_box_keeps_what_it_is_without_contents() {
        let size = |html: &str, width: f64, height: f64| {
            let html = format!(
                "<style>body {{ margin: 0; font: 10px sans-serif; width: 400px }} #a {{ contain: size }}</style>{html}"
            );
            sizes(&html, &[("a", width, height, true)]);
        };
        let text = "<p>text";
        let grid = "display: inline-grid; gap: 20px; grid-template: 40px 40px / auto 80px";
        size(
            &format!("<div id=a style='{grid}'>{text}</div>"),
            100.0,
            100.0,
        );
        let own = format!("{grid}; contain-intrinsic-size: 30px 10px");
        size(&format!("<div id=a style='{own}'>{text}</div>"), 30.0, 10.0);
        let columns =
            |css: &str| format!("<div id=a style='position: absolute; {css}'>{text}</div>");
        size(&columns("columns: 2 40px; column-gap: 20px"), 100.0, 0.0);
        size(&columns("columns: 3; column-gap: 50px"), 100.0, 0.0);
        let least = "columns: 2 40px; column-gap: 20px; width: min-content";
        size(&columns(least), 0.0, 0.0);
        size("<input id=a style='width: 90px; height: 20px'>", 98.0, 26.0);
        size("<input id=a type=checkbox>", 13.0, 13.0);
        size(
            "<fieldset id=a style='width: 100px; padding: 0; border: 2px solid'><legend>l</legend>t",
            104.0,
            4.0,
        );
        size(
            "<fieldset id=a style='height: 50px; width: 90px; padding: 0; border: 2px solid'><legend>l</legend>t",
            94.0,
            54.0,
        );
    }

    /// Chrome 159: neither the parts of a table but its cells nor ruby annotations have containment
    #[test]
    fn no_row_contains_what_is_out_of_flow() {
        let holder = |css: &str| {
            let html = format!(
                "<style>body {{ margin: 0 }} b {{ position: absolute; width: 100%; height: 5px }}</style>\
                 <div style='position: relative; width: 90px'><div style='{css}; contain: strict'><b id=a></b></div></div>"
            );
            let mut doc: BaseDocument = crate::test_html::load(&html, DocumentConfig::default());
            doc.resolve(0.0);
            let node = doc.query_selector("#a").unwrap().unwrap();
            doc.get_client_bounding_rect(node).unwrap().width
        };
        assert_eq!(holder("display: table-row"), 90.0);
        assert_eq!(holder("display: table-row-group"), 90.0);
        assert_eq!(holder("width: 40px"), 40.0);
    }
}
