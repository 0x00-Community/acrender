//! Computation of *resolved* CSS property values, as exposed to JavaScript by
//! `getComputedStyle()`.
//!
//! For most properties the resolved value is acss's computed value. For
//! layout-dependent properties (`width`/`height`, margins, padding, insets,
//! `transform-origin`, grid track sizes) it is the *used* value, computed from
//! the most recent layout.

use crate::traits::node_id::NodeId;
use acss::properties::registry::RegisterError;
use acss::properties::{LonghandId, PropertyId};

use crate::acss_sync::AcssInputs;
use crate::layout::replaced::is_replaced_element;
use crate::local_name;
use crate::{BaseDocument, Node};

/// Serialize a used length (in CSS pixels) the way computed lengths are serialized
fn format_px(px: f32) -> String {
    format!("{}px", acss::values::number_css(px))
}

/// A length measured in the layout, in the steps the geometry of the boxes is told in
fn in_layout_units(px: f32) -> f32 {
    crate::document::snap_to_layout_unit(f64::from(px)) as f32
}

/// Check whether `name` names a CSS property supported by the style engine.
/// Custom properties (`--*`) are not considered "supported" here, matching the
/// behaviour of the `in` operator on `CSSStyleDeclaration` objects in browsers.
pub fn css_property_is_supported(name: &str) -> bool {
    matches!(
        PropertyId::parse(name),
        Some(PropertyId::Longhand(_) | PropertyId::Shorthand(_))
    )
}

/// The names of the properties exposed by the `CSSStyleDeclaration` returned
/// from `getComputedStyle()` (its indexed properties): every longhand,
/// sorted alphabetically, those of a vendor (`-webkit-…`) after the others.
pub fn resolved_style_property_names() -> &'static [&'static str] {
    static NAMES: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: Vec<&'static str> = LonghandId::ALL.iter().map(|id| id.name()).collect();
        names.sort_unstable_by_key(|name| (name.starts_with('-'), *name));
        names.dedup();
        names
    })
}

/// The side that the name of a margin or a padding ends with
fn side_of(property_name: &str) -> InsetSide {
    match property_name.rsplit('-').next() {
        Some("top") => InsetSide::Top,
        Some("right") => InsetSide::Right,
        Some("bottom") => InsetSide::Bottom,
        _ => InsetSide::Left,
    }
}

impl BaseDocument {
    /// Evaluate a `@supports` condition (e.g. `(display: grid)`,
    /// `selector(:hover)`) or a bare declaration (e.g. `display: grid`), as
    /// used by the CSSOM `CSS.supports(conditionText)` API. Returns `false`
    /// for unparseable conditions.
    pub fn css_supports_condition(&self, condition: &str) -> bool {
        // css-conditional-3: a condition that does not parse is tried again wrapped in
        // parentheses (so a bare declaration is a condition)
        let mut engine = self.acss.engine.borrow_mut();
        engine.supports(condition) || engine.supports(&format!("({condition})"))
    }

    /// acrender: whether `property: value` parses as a declaration, as used by the CSSOM
    /// `CSS.supports(property, value)` API
    pub fn css_supports_declaration(&self, property: &str, value: &str) -> bool {
        acss::css_supports_declaration(property, value)
    }

    /// The syntax the custom property `name` is registered with, by a script or an `@property` rule
    pub fn registered_syntax(&self, name: &str) -> Option<String> {
        let mut engine = self.acss.engine.borrow_mut();
        engine
            .registered_syntax(name)
            .map(|syntax| syntax.to_string())
    }

    /// Register a custom property via script (`CSS.registerProperty()`). acss restyles what
    /// uses it.
    pub fn register_custom_property(
        &mut self,
        name: &str,
        syntax: &str,
        inherits: bool,
        initial_value: Option<&str>,
    ) -> Result<(), RegisterError> {
        self.acss
            .engine
            .get_mut()
            .register_property(name, syntax, inherits, initial_value)
    }

    /// Compute the resolved value of a CSS property for the given node, as exposed
    /// by `getComputedStyle()`. Returns an empty string for unknown properties and
    /// for nodes without styles.
    ///
    /// Layout-dependent properties (`width`/`height`, margins, padding, insets,
    /// `transform-origin`, `grid-template-rows`/`columns`) resolve to *used* values, so [`resolve`](Self::resolve) should be called
    /// before this method to ensure layout is up to date.
    ///
    /// acrender: the computed values come from acss: the stored style of an element or a
    /// `::before` / `::after` box, or one computed on demand for an element in a
    /// `display: none` subtree.
    pub fn resolved_style_value(&self, node_id: NodeId, property_name: &str) -> String {
        let Some(node) = self.get_node(node_id) else {
            return String::new();
        };
        // The computed style of an element that is not in the document is empty, but for an
        // element of a standalone document, which has styles of its own
        if !node.flags.is_in_document() {
            return match self.standalone_style(node_id) {
                Some(style) => self.resolve_used(
                    node_id,
                    node,
                    &AcssInputs::of(self, style),
                    false,
                    property_name,
                ),
                None => String::new(),
            };
        }
        match self.acss_answer_inputs(node) {
            Some((inputs, stored)) => {
                self.resolve_used(node_id, node, &inputs, stored, property_name)
            }
            None => String::new(),
        }
    }

    /// The computed value of a CSS property for the given node, as `computedStyleMap()` exposes it:
    /// as [`resolved_style_value`](Self::resolved_style_value), but never the used value of a layout.
    pub fn computed_style_value(&self, node_id: NodeId, property_name: &str) -> String {
        let Some(node) = self.get_node(node_id) else {
            return String::new();
        };
        if !node.flags.is_in_document() {
            return (self.standalone_style(node_id))
                .map(|style| AcssInputs::of(self, style).computed_text(property_name))
                .unwrap_or_default();
        }
        self.acss_answer_inputs(node)
            .map(|(inputs, _)| inputs.computed_text(property_name))
            .unwrap_or_default()
    }

    /// The resolved values of `names` for the pseudo-element `pseudo` (`"::before"`) of the element
    /// `node_id` that has no box of it, such as a `::before` without `content`, as
    /// `getComputedStyle` answers them all the same; empty for what is no pseudo-element
    pub fn resolved_ungenerated_values(
        &self,
        node_id: NodeId,
        pseudo: &str,
        names: &[&str],
    ) -> Vec<String> {
        let node = self.get_node(node_id).filter(|n| n.flags.is_in_document());
        let named = acss::Pseudo::highlight_name(pseudo);
        let highlight = named.as_deref().map(acss::HighlightOf::Custom);
        let pseudo = match highlight {
            Some(of) => Some(of.pseudo()),
            None => self.pseudo_named(node_id, pseudo),
        };
        // a marker is there for the group it is in
        let pseudo = pseudo.filter(|&pseudo| {
            pseudo != acss::Pseudo::ScrollMarker || self.may_have_marker(node_id)
        });
        let highlight = highlight.or_else(|| {
            (pseudo == Some(acss::Pseudo::Selection)).then_some(acss::HighlightOf::Selection)
        });
        let answer = node.zip(pseudo).and_then(|(node, pseudo)| {
            let style = (highlight.and_then(|of| self.whole_highlight_style(node_id, of)))
                .or_else(|| self.acss_ungenerated_style(node_id, pseudo))?;
            let inputs = AcssInputs::of(self, style);
            let value = |name: &&str| {
                let value = self.resolve_used(node_id, node, &inputs, false, name);
                match pseudo.generated() && *name == "content" && value == "normal" {
                    true => "none".to_owned(),
                    false => value,
                }
            };
            Some(names.iter().map(value).collect())
        });
        answer.unwrap_or_else(|| vec![String::new(); names.len()])
    }

    /// The resolved value of `property_name` from `inputs` (whose style has been stored by the
    /// style traversal when `stored`), with layout-dependent properties overlaid by used values.
    fn resolve_used(
        &self,
        node_id: NodeId,
        node: &crate::node::Node,
        inputs: &AcssInputs<'_>,
        stored: bool,
        property_name: &str,
    ) -> String {
        let display = inputs.display();
        // Non-atomic inline elements are laid out as style spans within their
        // inline root's text layout rather than as boxes of their own, so their
        // layout-dependent properties resolve to computed (not used) values.
        let is_non_atomic_inline = display.inline_flow
            && !node.flags.is_inline_root()
            && node.element_data().is_none_or(|data| {
                let tag = &data.name.local;
                !(is_replaced_element(data)
                    || *tag == local_name!("img")
                    || *tag == local_name!("input")
                    || *tag == local_name!("textarea")
                    || *tag == local_name!("fieldset")
                    || *tag == local_name!("button"))
            });
        let generates_box = node.flags.is_in_document() && !display.none && stored;
        let has_layout_box = generates_box && !is_non_atomic_inline && !display.contents;

        let original_name = property_name;
        // Logical longhands resolve as the physical longhand they map to
        let Some(physical) = inputs.physical_name(property_name) else {
            return String::new();
        };
        let property_name = physical.as_str();

        // Used lengths are serialized unzoomed, like computed lengths
        let zoom = inputs.zoom();
        let format_used_px = |px: f32| format_px(px / zoom);

        // Layout-dependent "used value" special cases
        match property_name {
            // Shorthands of longhands that resolve to used values
            "margin" | "margin-block" | "margin-inline" | "padding" | "padding-block"
            | "padding-inline" | "inset" | "inset-block" | "inset-inline"
                if has_layout_box =>
            {
                if let Some(longhands) = inputs.longhands(property_name) {
                    let sides: Vec<String> = longhands
                        .iter()
                        .map(|longhand| self.resolved_style_value(node_id, longhand))
                        .collect();
                    return serialize_sides(&sides);
                }
            }
            "grid-template-columns" | "grid-template-rows" if display.grid => {
                let rows = property_name == "grid-template-rows";
                if let Some(names) = self.names_of_subgrid(node_id, rows) {
                    return names;
                }
                if let Some(tracks) = used_tracks(node, property_name == "grid-template-rows", zoom)
                {
                    return tracks;
                }
            }
            // Browsers serialize the `grid-template` shorthand from the computed
            // track lists, except that a `none` track list on a grid container
            // is replaced by the used (implicit) track sizes.
            "grid-template" if display.grid => {
                let rows_are_none = inputs.grid_template_is_none(true);
                let columns_are_none = inputs.grid_template_is_none(false);
                if (rows_are_none || columns_are_none)
                    && inputs.grid_areas_are_none()
                    && let (Some(used_rows), Some(used_columns)) = (
                        used_tracks(node, true, zoom),
                        used_tracks(node, false, zoom),
                    )
                {
                    let rows = if rows_are_none {
                        used_rows
                    } else {
                        inputs.grid_template_css(true)
                    };
                    let columns = if columns_are_none {
                        used_columns
                    } else {
                        inputs.grid_template_css(false)
                    };
                    return format!("{rows} / {columns}");
                }
            }
            "width" | "height" if has_layout_box => {
                // Used value: the layout size interpreted according to `box-sizing`
                // (border-box size for `border-box`, content-box size for `content-box`)
                let layout = self.physical_unrounded_geometry(node_id).1;
                let border_box = inputs.border_box();
                let size = if property_name == "width" {
                    if border_box {
                        layout.size.width
                    } else {
                        layout.size.width
                            - layout.border.left
                            - layout.border.right
                            - layout.padding.left
                            - layout.padding.right
                            - layout.scrollbar_size.width
                            + node.baseline_shift().horizontal_axis_sum()
                    }
                } else if border_box {
                    layout.size.height
                } else {
                    layout.size.height
                        - layout.border.top
                        - layout.border.bottom
                        - layout.padding.top
                        - layout.padding.bottom
                        - layout.scrollbar_size.height
                        + node.baseline_shift().vertical_axis_sum()
                };
                return format_used_px(in_layout_units(size.max(0.0)));
            }
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left"
                if has_layout_box && !inputs.is_fixed_side(true, side_of(property_name)) =>
            {
                // Used value: the margin resolved by layout (percentages and
                // `auto` margins resolved to lengths; a length is as it was computed, without the
                // rounding of layout, as in Chrome)
                let layout = node.final_layout();
                let margin = match property_name {
                    "margin-top" => layout.margin.top,
                    "margin-right" => layout.margin.right,
                    "margin-bottom" => layout.margin.bottom,
                    "margin-left" => layout.margin.left,
                    _ => unreachable!(),
                };
                return format_used_px(margin);
            }
            "padding-top" | "padding-right" | "padding-bottom" | "padding-left"
                if has_layout_box && !inputs.is_fixed_side(false, side_of(property_name)) =>
            {
                // Used value: the padding resolved by layout (percentages
                // resolved to lengths)
                let layout = self.physical_unrounded_geometry(node_id).1;
                let shift = node.baseline_shift();
                let padding = match property_name {
                    "padding-top" => layout.padding.top - shift.top,
                    "padding-right" => layout.padding.right - shift.right,
                    "padding-bottom" => layout.padding.bottom - shift.bottom,
                    "padding-left" => layout.padding.left - shift.left,
                    _ => unreachable!(),
                };
                return format_used_px(padding);
            }
            "transform-origin" | "perspective-origin" => {
                // Used value: percentages resolved against the reference box
                let perspective = property_name == "perspective-origin";
                let used = self
                    .transformed_size(node, inputs, generates_box, has_layout_box, perspective)
                    .and_then(|(width, height)| inputs.origin(perspective, width, height));
                if let Some((x, y, depth)) = used {
                    let (x, y) = (format_used_px(x), format_used_px(y));
                    return if perspective || depth == 0.0 {
                        format!("{x} {y}")
                    } else {
                        format!("{x} {y} {}", format_used_px(depth))
                    };
                }
            }
            // acrender: an inline element is moved like a block, by percentages of the block
            // that holds its lines
            "top" | "right" | "bottom" | "left" if generates_box && !display.contents => {
                let mut block = node.containing_block().and_then(|id| self.get_node(id));
                let relative = matches!(inputs.position(), UsedPosition::Relative);
                while let Some(inline) = block.filter(|b| relative && b.is_inline_by_style()) {
                    block = inline.containing_block().and_then(|id| self.get_node(id));
                }
                let parent_layout =
                    block.map(|parent| self.physical_unrounded_geometry(parent.id).1);

                match inputs.position() {
                    // Used value: the relative offset. An `auto` side resolves
                    // to the negation of the opposite side. When both sides
                    // are set the axis is overconstrained and each side
                    // resolves to its computed value instead.
                    UsedPosition::Relative => {
                        let (cb_width, cb_height) = parent_layout
                            .map(|pl| {
                                (
                                    pl.size.width
                                        - pl.border.left
                                        - pl.border.right
                                        - pl.padding.left
                                        - pl.padding.right
                                        - pl.scrollbar_size.width,
                                    pl.size.height
                                        - pl.border.top
                                        - pl.border.bottom
                                        - pl.padding.top
                                        - pl.padding.bottom
                                        - pl.scrollbar_size.height,
                                )
                            })
                            .unwrap_or((0.0, 0.0));
                        let is_vertical = matches!(property_name, "top" | "bottom");
                        let basis = if is_vertical { cb_height } else { cb_width };
                        let (start, end) = if is_vertical {
                            (
                                inputs.inset(InsetSide::Top, basis),
                                inputs.inset(InsetSide::Bottom, basis),
                            )
                        } else {
                            (
                                inputs.inset(InsetSide::Left, basis),
                                inputs.inset(InsetSide::Right, basis),
                            )
                        };
                        let is_start = matches!(property_name, "top" | "left");
                        let used = match (start, end) {
                            (Some(start), Some(end)) => {
                                if is_start {
                                    start
                                } else {
                                    end
                                }
                            }
                            (Some(start), None) => {
                                if is_start {
                                    start
                                } else {
                                    -start
                                }
                            }
                            (None, Some(end)) => {
                                if is_start {
                                    -end
                                } else {
                                    end
                                }
                            }
                            (None, None) => 0.0,
                        };
                        return format_used_px(used);
                    }
                    // A specified (non-`auto`) inset resolves as-is (with
                    // percentages resolved against the containing block), even
                    // when overconstrained. An `auto` inset resolves to the
                    // used distance between the box's margin edge and the
                    // corresponding edge of the containing block's padding box.
                    UsedPosition::Absolute | UsedPosition::Fixed => {
                        if let Some(pl) = parent_layout {
                            let cb_width = pl.size.width - pl.border.left - pl.border.right;
                            let cb_height = pl.size.height - pl.border.top - pl.border.bottom;

                            let (side, basis) = match property_name {
                                "top" => (InsetSide::Top, cb_height),
                                "bottom" => (InsetSide::Bottom, cb_height),
                                "left" => (InsetSide::Left, cb_width),
                                "right" => (InsetSide::Right, cb_width),
                                _ => unreachable!(),
                            };
                            if let Some(value) = inputs.inset(side, basis) {
                                return format_used_px(value);
                            }

                            let layout = self.physical_unrounded_geometry(node_id).1;
                            let margin_box_top =
                                layout.location.y - layout.margin.top - pl.border.top;
                            let margin_box_left =
                                layout.location.x - layout.margin.left - pl.border.left;
                            let margin_box_width =
                                layout.margin.left + layout.size.width + layout.margin.right;
                            let margin_box_height =
                                layout.margin.top + layout.size.height + layout.margin.bottom;
                            let used = match property_name {
                                "top" => margin_box_top,
                                "bottom" => cb_height - margin_box_top - margin_box_height,
                                "left" => margin_box_left,
                                "right" => cb_width - margin_box_left - margin_box_width,
                                _ => unreachable!(),
                            };
                            return format_used_px(in_layout_units(used));
                        }
                    }
                    // acrender: percentages are of the box it sticks in; `auto` stays
                    UsedPosition::Sticky => {
                        let axis = match property_name {
                            "top" | "bottom" => taffy::AbsoluteAxis::Vertical,
                            _ => taffy::AbsoluteAxis::Horizontal,
                        };
                        if let Some((_, view)) = self.sticky_view(node, axis) {
                            let (side, basis) = match property_name {
                                "top" => (InsetSide::Top, view.bottom - view.top),
                                "bottom" => (InsetSide::Bottom, view.bottom - view.top),
                                "left" => (InsetSide::Left, view.right - view.left),
                                "right" => (InsetSide::Right, view.right - view.left),
                                _ => unreachable!(),
                            };
                            if let Some(value) = inputs.inset(side, basis) {
                                return format_used_px(value);
                            }
                        }
                    }
                    UsedPosition::Static => {}
                }
            }
            // `min-width: auto` / `min-height: auto` resolve to `auto` only for
            // boxes with a preferred aspect ratio and for flex and grid items;
            // otherwise (including when no box is generated) they resolve to `0px`
            "min-width" | "min-height" => {
                let is_auto = inputs.min_is_auto(property_name == "min-width");
                let preserves_auto = generates_box
                    && (inputs.has_aspect_ratio() || inputs.is_flex_or_grid_item(node_id));
                if is_auto && !preserves_auto {
                    return format_px(0.0);
                }
            }
            "transform" => {
                // Used value: the transform list resolved to a matrix, with
                // percentages resolved against the reference box
                let used = self
                    .transformed_size(node, inputs, generates_box, has_layout_box, false)
                    .and_then(|(width, height)| inputs.transform(width, height));
                return used.unwrap_or_else(|| String::from("none"));
            }
            _ => {}
        }

        // General case: serialize the computed value
        inputs.computed(original_name)
    }

    /// acrender: the size that percentages in the transform and its origin (or in
    /// `perspective-origin`) are of, zoomed: nothing for the box of an inline element, which is not
    /// transformed; `None` without a box
    fn transformed_size(
        &self,
        node: &crate::node::Node,
        inputs: &AcssInputs<'_>,
        generates_box: bool,
        has_layout_box: bool,
        perspective: bool,
    ) -> Option<(f32, f32)> {
        if !generates_box || inputs.display().contents {
            return None;
        }
        #[cfg(feature = "svg")]
        if node.is_svg_content() || self.outermost_svg(node.id).is_some() {
            if perspective {
                return Some((0.0, 0.0));
            }
            let zoom = inputs.zoom();
            let (width, height) = self.svg_transform_box(node.id, inputs.transform_box())?;
            return Some((width * zoom, height * zoom));
        }
        if !has_layout_box {
            return Some((0.0, 0.0));
        }
        let layout = self.physical_unrounded_geometry(node.id).1;
        if perspective {
            return Some((layout.size.width, layout.size.height));
        }
        let size = node.transform_reference_in(&layout).size();
        Some((size.width as f32, size.height as f32))
    }
}

/// acrender: an inset side, for [`AcssInputs::inset`]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum InsetSide {
    Top,
    Right,
    Bottom,
    Left,
}

/// acrender: the computed `position`, for [`AcssInputs::position`]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UsedPosition {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

/// acrender: the facts about `display` the used-value overlay needs
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct DisplayFacts {
    /// `display: none`
    pub none: bool,
    /// `display: contents`
    pub contents: bool,
    /// `display: inline` (outside inline, inside flow)
    pub inline_flow: bool,
    /// a grid container (inside grid)
    pub grid: bool,
}

/// Serialize the values of a two-sided (start, end) or four-sided (top, right,
/// bottom, left) shorthand, omitting sides that repeat the opposite side.
fn serialize_sides(sides: &[String]) -> String {
    let len = match sides {
        [start, end] if start == end => 1,
        [top, right, bottom, left] if right == left => {
            if top != bottom {
                3
            } else if top != right {
                2
            } else {
                1
            }
        }
        _ => sides.len(),
    };
    sides[..len].join(" ")
}

/// The sizes of the rows or the columns of the grid `node`, where it was laid out as one
fn used_tracks(node: &Node, rows: bool, zoom: f32) -> Option<String> {
    Some(match (&node.element_data()?.detailed_layout_info, rows) {
        (taffy::DetailedLayoutInfo::Grid(info), true) => info.grid_template_rows(zoom),
        (taffy::DetailedLayoutInfo::Grid(info), false) => info.grid_template_columns(zoom),
        (taffy::DetailedLayoutInfo::GridLanes(info), true) => info.grid_template_rows(zoom),
        (taffy::DetailedLayoutInfo::GridLanes(info), false) => info.grid_template_columns(zoom),
        _ => return None,
    })
}

#[cfg(test)]
mod inset_tests {
    use crate::{BaseDocument, DocumentConfig};

    fn insets(doc: &BaseDocument, id: &str) -> [String; 4] {
        let node = doc.get_element_by_id(id).unwrap();
        ["top", "right", "bottom", "left"].map(|side| doc.resolved_style_value(node, side))
    }

    #[test]
    fn insets_of_inline_and_sticky_boxes_are_used_lengths() {
        let mut doc: BaseDocument = crate::test_html::load(
            r#"<!DOCTYPE html><style>body { margin: 0 } .block { width: 100px; height: 40px }</style>
<div class="block" style="border: solid"><span id="inline" style="position: relative; top: 50%; left: 75%">X</span></div>
<div class="block"><span><div id="inner" style="position: relative; top: 50%; left: 75%">A</div></span></div>
<div style="overflow: auto; width: 200px; height: 100px; padding: 5px">
<div class="block"><div id="sticky" style="position: sticky; top: 10%; left: calc(10% - 1px)">S</div></div></div>
<style>#none::before { content: "x"; display: contents; width: 20px }</style><p id="none"></p>"#,
            DocumentConfig::default(),
        );
        doc.resolve(0.0);
        assert_eq!(insets(&doc, "inline"), ["20px", "-75px", "-20px", "75px"]);
        assert_eq!(insets(&doc, "inner"), ["20px", "-75px", "-20px", "75px"]);
        assert_eq!(insets(&doc, "sticky"), ["10px", "auto", "auto", "19px"]);
        let none = doc.get_element_by_id("none").unwrap();
        let before = doc.get_node(none).unwrap().before().unwrap();
        assert_eq!(doc.resolved_style_value(before, "width"), "20px");
        assert_eq!(doc.resolved_style_value(before, "height"), "auto");
    }

    #[test]
    fn computed_values_know_nothing_of_the_layout() {
        let mut doc: BaseDocument = crate::test_html::load(
            r#"<!DOCTYPE html><style>#a { width: 50%; line-height: 2; border-top-width: 3px; transform: scale(2) }</style>
<div id="a">x</div>"#,
            DocumentConfig::default(),
        );
        doc.resolve(0.0);
        let node = doc.get_element_by_id("a").unwrap();
        let computed = |name| doc.computed_style_value(node, name);
        assert_eq!(computed("width"), "50%");
        assert_eq!(computed("height"), "auto");
        assert_eq!(computed("line-height"), "2");
        assert_eq!(computed("border-top-width"), "3px");
        assert_eq!(computed("transform"), "scale(2)");
        assert_eq!(doc.resolved_style_value(node, "border-top-width"), "0px");
    }
}
