//! acrender: the display vocabulary box construction and layout use.
//!
//! It keeps the shape the layout code was written against (an outer and an inner display), derived
//! from acss's computed `display`
//! ([`Display::from_acss`]). acss's richer values map to what layout supports: `run-in` boxes are
//! block boxes (css-display-3: a run-in that does not merge into a following block is a block box,
//! and blitz does not merge them), `ruby`, `math` and the ruby-internal boxes but annotations lay out as flow, and `-webkit-box` as flex
//! (the legacy flexbox; a vertical one that clamps lines acss already computes as `flow-root`).

use acss::values::display::{Display as AcssDisplay, Inside, Internal, Outside};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum DisplayOutside {
    None,
    Inline,
    Block,
    TableCaption,
    InternalTable,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum DisplayInside {
    None,
    Contents,
    Flow,
    FlowRoot,
    Flex,
    Grid,
    GridLanes,
    /// The boxes of a formula (`layout::math`)
    Math,
    Table,
    TableRowGroup,
    TableColumn,
    TableColumnGroup,
    TableHeaderGroup,
    TableFooterGroup,
    TableRow,
    TableCell,
}

impl DisplayInside {
    /// `grid` and `grid-lanes`
    pub fn is_grid(self) -> bool {
        matches!(self, DisplayInside::Grid | DisplayInside::GridLanes)
    }

    /// Whether what is in such a box is a flex or grid item
    pub fn holds_items(self) -> bool {
        self == DisplayInside::Flex || self.is_grid()
    }
}

/// The same of the layout Taffy knows a box to have
pub(crate) trait LaysOut {
    fn is_grid(&self) -> bool;
    fn holds_items(&self) -> bool;
}

impl LaysOut for taffy::Display {
    fn is_grid(&self) -> bool {
        matches!(self, taffy::Display::Grid | taffy::Display::GridLanes)
    }

    fn holds_items(&self) -> bool {
        *self == taffy::Display::Flex || self.is_grid()
    }
}

impl DisplayInside {
    /// Whether it is a row, a row group, a column, a column group or a cell
    pub fn is_table_part(self) -> bool {
        matches!(
            self,
            Self::TableRowGroup
                | Self::TableHeaderGroup
                | Self::TableFooterGroup
                | Self::TableColumn
                | Self::TableColumnGroup
                | Self::TableRow
                | Self::TableCell
        )
    }

    /// Whether it is a table or a part of one
    pub fn is_in_a_table(self) -> bool {
        self == Self::Table || self.is_table_part()
    }
}

/// A box's display: its outer and inner display types and whether it is a list item
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Display {
    outside: DisplayOutside,
    inside: DisplayInside,
    list_item: bool,
}

impl Default for Display {
    fn default() -> Self {
        Display::INLINE
    }
}

impl Display {
    pub const NONE: Display = Display::new(DisplayOutside::None, DisplayInside::None);
    pub const CONTENTS: Display = Display::new(DisplayOutside::None, DisplayInside::Contents);
    pub const INLINE: Display = Display::new(DisplayOutside::Inline, DisplayInside::Flow);
    pub const INLINE_BLOCK: Display = Display::new(DisplayOutside::Inline, DisplayInside::FlowRoot);
    pub const BLOCK: Display = Display::new(DisplayOutside::Block, DisplayInside::Flow);
    pub const FLOW_ROOT: Display = Display::new(DisplayOutside::Block, DisplayInside::FlowRoot);
    pub const FLEX: Display = Display::new(DisplayOutside::Block, DisplayInside::Flex);
    pub const GRID: Display = Display::new(DisplayOutside::Block, DisplayInside::Grid);
    pub const TABLE: Display = Display::new(DisplayOutside::Block, DisplayInside::Table);

    pub const fn new(outside: DisplayOutside, inside: DisplayInside) -> Display {
        Display {
            outside,
            inside,
            list_item: false,
        }
    }

    /// `display: inline`, the display of boxes with no style (text)
    pub const fn inline() -> Display {
        Display::INLINE
    }

    #[inline]
    pub fn outside(self) -> DisplayOutside {
        self.outside
    }

    #[inline]
    pub fn inside(self) -> DisplayInside {
        self.inside
    }

    #[inline]
    pub fn is_none(self) -> bool {
        self.inside == DisplayInside::None
    }

    #[inline]
    pub fn is_contents(self) -> bool {
        self.inside == DisplayInside::Contents
    }

    #[inline]
    pub fn is_list_item(self) -> bool {
        self.list_item
    }

    #[inline]
    pub fn is_inline_flow(self) -> bool {
        self.outside == DisplayOutside::Inline && self.inside == DisplayInside::Flow
    }

    pub fn from_acss(display: AcssDisplay) -> Display {
        match display {
            AcssDisplay::None => Display::NONE,
            AcssDisplay::Contents => Display::CONTENTS,
            AcssDisplay::Pair {
                outside,
                inside,
                list_item,
            } => Display {
                outside: match outside {
                    Outside::Block | Outside::RunIn => DisplayOutside::Block,
                    Outside::Inline => DisplayOutside::Inline,
                },
                inside: match inside {
                    Inside::Flow | Inside::Ruby => DisplayInside::Flow,
                    Inside::Math => DisplayInside::Math,
                    Inside::FlowRoot => DisplayInside::FlowRoot,
                    Inside::Table => DisplayInside::Table,
                    Inside::Flex | Inside::WebkitBox => DisplayInside::Flex,
                    Inside::Grid => DisplayInside::Grid,
                    Inside::GridLanes => DisplayInside::GridLanes,
                },
                list_item,
            },
            AcssDisplay::Internal(internal) => {
                let table = |inside| Display::new(DisplayOutside::InternalTable, inside);
                match internal {
                    Internal::TableRowGroup => table(DisplayInside::TableRowGroup),
                    Internal::TableHeaderGroup => table(DisplayInside::TableHeaderGroup),
                    Internal::TableFooterGroup => table(DisplayInside::TableFooterGroup),
                    Internal::TableRow => table(DisplayInside::TableRow),
                    Internal::TableCell => table(DisplayInside::TableCell),
                    Internal::TableColumnGroup => table(DisplayInside::TableColumnGroup),
                    Internal::TableColumn => table(DisplayInside::TableColumn),
                    Internal::TableCaption => {
                        Display::new(DisplayOutside::TableCaption, DisplayInside::Flow)
                    }
                    // (in the lines as a box, over what is before it: `layout::inline::ruby`)
                    Internal::RubyText => Display::INLINE_BLOCK,
                    Internal::RubyBase
                    | Internal::RubyBaseContainer
                    | Internal::RubyTextContainer => Display::INLINE,
                }
            }
        }
    }

    /// The box of a `<fieldset>` whose content is in a box of its own: what is not flex, grid or a flow
    /// is a flow, and there is no marker
    pub(crate) fn for_fieldset(self) -> Display {
        let is_table = self.is_of_table() || self.inside() == DisplayInside::Table;
        match (is_table, self.outside()) {
            (true, DisplayOutside::Inline) => Display::INLINE_BLOCK,
            _ if self.is_inline_flow() => Display::INLINE_BLOCK,
            (true, _) => Display::BLOCK,
            (false, _) => Display {
                list_item: false,
                ..self
            },
        }
    }

    /// A button-like `<input>` (submit, reset, button, color…) is an atomic box: inline-block
    /// when inline-level, block otherwise
    /// acrender: whether it is one of the parts of a table
    pub fn is_of_table(self) -> bool {
        matches!(
            self.outside(),
            DisplayOutside::InternalTable | DisplayOutside::TableCaption
        )
    }

    pub(crate) fn as_flow_root(self) -> Display {
        Display {
            inside: DisplayInside::FlowRoot,
            ..self
        }
    }

    pub fn for_button_input(self) -> Display {
        match self.outside {
            DisplayOutside::None => self,
            DisplayOutside::Inline => Display::INLINE_BLOCK,
            _ => Display::BLOCK,
        }
    }

    /// The CSS keyword(s) for this display (diagnostics)
    pub fn css(self) -> String {
        use DisplayInside as I;
        use DisplayOutside as O;
        let base = match (self.outside, self.inside) {
            (_, I::None) => "none",
            (_, I::Contents) => "contents",
            (O::Inline, I::Flow) => "inline",
            (O::Inline, I::FlowRoot) => "inline-block",
            (O::Inline, I::Flex) => "inline-flex",
            (O::Inline, I::Grid) => "inline-grid",
            (O::Inline, I::GridLanes) => "inline-grid-lanes",
            (_, I::GridLanes) => "grid-lanes",
            (O::Inline, I::Table) => "inline-table",
            (O::Inline, I::Math) => "math",
            (_, I::Math) => "block math",
            (O::TableCaption, _) => "table-caption",
            (_, I::Flow) => "block",
            (_, I::FlowRoot) => "flow-root",
            (_, I::Flex) => "flex",
            (_, I::Grid) => "grid",
            (_, I::Table) => "table",
            (_, I::TableRowGroup) => "table-row-group",
            (_, I::TableColumn) => "table-column",
            (_, I::TableColumnGroup) => "table-column-group",
            (_, I::TableHeaderGroup) => "table-header-group",
            (_, I::TableFooterGroup) => "table-footer-group",
            (_, I::TableRow) => "table-row",
            (_, I::TableCell) => "table-cell",
        };
        if self.list_item {
            format!("{base} list-item")
        } else {
            base.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(outside: Outside, inside: Inside, list_item: bool) -> Display {
        Display::from_acss(AcssDisplay::Pair {
            outside,
            inside,
            list_item,
        })
    }

    #[test]
    fn acss_display_maps_onto_outer_and_inner_types() {
        assert_eq!(Display::from_acss(AcssDisplay::None), Display::NONE);
        assert_eq!(Display::from_acss(AcssDisplay::Contents), Display::CONTENTS);
        assert_eq!(pair(Outside::Inline, Inside::Flow, false), Display::INLINE);
        assert_eq!(
            pair(Outside::Inline, Inside::FlowRoot, false),
            Display::INLINE_BLOCK
        );
        assert_eq!(pair(Outside::Block, Inside::Flow, false), Display::BLOCK);
        assert_eq!(
            pair(Outside::Block, Inside::FlowRoot, false),
            Display::FLOW_ROOT
        );
        let inline_flex = pair(Outside::Inline, Inside::Flex, false);
        assert_eq!(
            (inline_flex.outside(), inline_flex.inside()),
            (DisplayOutside::Inline, DisplayInside::Flex)
        );
        assert_eq!(pair(Outside::Block, Inside::Grid, false), Display::GRID);
        assert_eq!(pair(Outside::Block, Inside::Table, false), Display::TABLE);
        let row = Display::from_acss(AcssDisplay::Internal(Internal::TableRow));
        assert_eq!(
            (row.outside(), row.inside()),
            (DisplayOutside::InternalTable, DisplayInside::TableRow)
        );
        let caption = Display::from_acss(AcssDisplay::Internal(Internal::TableCaption));
        assert_eq!(caption.outside(), DisplayOutside::TableCaption);
        let list_item = pair(Outside::Block, Inside::Flow, true);
        assert!(list_item.is_list_item());
        assert_eq!(list_item.inside(), DisplayInside::Flow);
        assert_eq!(pair(Outside::Inline, Inside::Ruby, false), Display::INLINE);
        assert_eq!(pair(Outside::RunIn, Inside::Flow, false), Display::BLOCK);
        assert_eq!(
            pair(Outside::Block, Inside::WebkitBox, false),
            Display::FLEX
        );
        assert_eq!(
            pair(Outside::Inline, Inside::FlowRoot, true).css(),
            "inline-block list-item"
        );
        assert_eq!(Display::INLINE.for_button_input(), Display::INLINE_BLOCK);
        assert_eq!(Display::FLEX.for_button_input(), Display::BLOCK);
        assert_eq!(Display::NONE.for_button_input(), Display::NONE);
    }

    /// The legacy `display: -webkit-box` lays out as a flexbox whose direction is its
    /// `-webkit-box-orient` (Chrome 158)
    #[test]
    fn webkit_box_lays_out_along_its_orient() {
        use crate::traits::shell::{ColorScheme, Viewport};
        let html = "<style>body { margin: 0 } .b { display: -webkit-box; width: 300px }
            .b > div { width: 100px; height: 20px } #v { -webkit-box-orient: vertical }</style>
            <div class=b id=h><div id=h1></div><div id=h2></div></div>
            <div class=b id=v><div id=v1></div><div id=v2></div></div>";
        let config = crate::DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..crate::DocumentConfig::default()
        };
        let mut doc: crate::BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let at = |name: &str| {
            let id = doc.get_element_by_id(name).unwrap();
            let layout = doc.nodes[id].final_layout();
            (layout.location.x, layout.location.y)
        };
        assert_eq!(at("h2"), (100.0, 0.0));
        assert_eq!(at("v2"), (0.0, 20.0));
    }

    /// It lays out by the properties it has of its own, not by those of flexbox (Chrome 159)
    #[test]
    fn webkit_box_has_its_own_properties() {
        use crate::traits::shell::{ColorScheme, Viewport};
        let boxes = |css: &str, items: [&str; 2]| {
            let html = format!(
                "<style>body {{ margin: 0 }} #b {{ display: -webkit-box; width: 300px; height: 60px }}
                #b > div {{ width: 40px }}</style>
                <div id=b style='{css}'><div style='{}'></div><div style='{}'></div></div>",
                items[0], items[1]
            );
            let config = crate::DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..crate::DocumentConfig::default()
            };
            let mut doc: crate::BaseDocument = crate::test_html::load(&html, config);
            doc.resolve(0.0);
            let around = doc.get_element_by_id("b").unwrap();
            let children = doc.nodes[around].children.clone();
            let layouts = children.iter().map(|&id| doc.nodes[id].final_layout());
            let rects = layouts.map(|l| [l.location.x, l.location.y, l.size.width, l.size.height]);
            rects.map(|r| r.map(|v| v as i32)).collect::<Vec<_>>()
        };
        let plain = [[0, 0, 40, 60], [40, 0, 40, 60]];
        let flexbox = "align-items: center; justify-content: center; flex-flow: column wrap";
        assert_eq!(boxes(flexbox, ["", ""]), plain);
        assert_eq!(boxes("", ["align-self: center; order: 1", ""]), plain);
        assert_eq!(
            boxes(
                "-webkit-box-pack: end; -webkit-box-align: center",
                ["height: 20px", "height: 10px"]
            ),
            [[220, 20, 40, 20], [260, 25, 40, 10]]
        );
        assert_eq!(
            boxes(
                "-webkit-box-pack: justify; -webkit-box-align: end",
                ["height: 20px", ""]
            ),
            [[0, 40, 40, 20], [260, 60, 40, 0]]
        );
        assert_eq!(
            boxes("-webkit-box-direction: reverse", ["", "width: 20px"]),
            [[260, 0, 40, 60], [240, 0, 20, 60]]
        );
        assert_eq!(
            boxes("", ["-webkit-box-ordinal-group: 2", "width: 20px"]),
            [[20, 0, 40, 60], [0, 0, 20, 60]]
        );
        assert_eq!(
            boxes("", ["-webkit-box-flex: 1; flex: 5", "-webkit-box-flex: 2"]),
            [[0, 0, 87, 60], [87, 0, 213, 60]]
        );
        // they shrink by it too, and below their contents
        let wide = "width: 200px";
        assert_eq!(
            boxes("", [wide, wide]),
            [[0, 0, 200, 60], [200, 0, 200, 60]]
        );
        assert_eq!(
            boxes("", ["width: 200px; -webkit-box-flex: 1", wide]),
            [[0, 0, 100, 60], [100, 0, 200, 60]]
        );
    }
}
