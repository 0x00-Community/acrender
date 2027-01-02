use std::ops::Deref;
#[cfg(feature = "grid")]
use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords;
use acss::values::align::AlignValue;
use acss::values::display::{Display, Inside, Internal};
use bitflags::bitflags;

use crate::convert::{self, CalcHandles, Ident, Used};
use crate::frame::Frame;
#[cfg(feature = "grid")]
use crate::subgrid::{BorrowedTracks, GridPart};
#[cfg(feature = "grid")]
use crate::turned::TurnedTracks;
use taffy::{MaybeResolve as _, ResolveOrZero};

#[cfg(feature = "grid")]
use acss::values::grid::{
    ComputedTrackSize, GridLineOf, GridTemplateAreas, RepeatCount, TrackItem,
};

bitflags! {
    /// Style information Taffy needs that is not part of the acss [`ComputedStyle`]
    #[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
    pub struct StyleFlags: u32 {
        /// The node is a replaced element (an image or a form control)
        const IS_REPLACED = 1 << 0;
        /// The node (an SVG foreignObject) is a containing block for `position: absolute` boxes
        /// (an inline span lays out the boxes it holds itself, in its inline root)
        const SPAN_ABSOLUTE_CB = 1 << 1;
        /// The node (an SVG foreignObject) is a containing block for `position: fixed` boxes
        const SPAN_FIXED_CB = 1 << 2;
        /// The node is a button element
        const IS_BUTTON = 1 << 3;
        /// The node is a button-type input whose label always uses block layout
        const IS_BUTTON_INPUT = 1 << 4;
        /// The node (a fieldset, a multi-column container) establishes a new block formatting
        /// context whatever its `display`
        const IS_FLOW_ROOT = 1 << 5;
        /// The node is a table cell in the collapsed borders model: its border is not its own
        /// `border-*` but half of the borders around it (`collapsed_border`; none without it)
        const COLLAPSED_BORDERS = 1 << 6;
        /// The node is a table cell: its `height` is a minimum, `min-height` and `max-height` do
        /// not apply to it, and its `width` is its table's to use (it sizes the columns). In a
        /// vertical table (`IN_VERTICAL_TABLE`) the two are the other way round
        const IS_TABLE_CELL = 1 << 7;
        /// The node has no padding or border whatever its style says: a checkbox or radio button
        /// drawn as a native widget, whose padding and border Chrome's theme resets
        const NO_PADDING_OR_BORDER = 1 << 8;
        /// The node is the element whose `overflow` the viewport takes (CSS Overflow 3 §3.3: the
        /// root element, or the HTML body element when the root's is `visible`): its box lays out
        /// as `overflow: visible` (see [`convert::used_overflow`] and [`convert::used_min_size`])
        const VIEWPORT_OVERFLOW = 1 << 9;
        /// The node is as large as its contents whatever `width`, `height` and their limits and
        /// `aspect-ratio` say, for as long as those are measured
        const SIZED_BY_CONTENTS = 1 << 10;
        /// The node is a form control: as a block in a block container its `width: auto` is
        /// `fit-content`, as in Chrome (`AutoWidthShouldFitContent`)
        const IS_CONTROL = 1 << 11;
        /// acrender: set for a box after one that spans all columns: no float before that is beside it
        const CLEARS_FLOATS = 1 << 12;
        /// The node is the root element, which is a block in the page whatever it lays out its
        /// children as: it fills it, unless it is a table
        const IS_ROOT = 1 << 13;
        /// The node is an inline that blocks in it split, laid out as a block around them: its
        /// `width` and `height`, their limits, its `overflow` and its margins above and below are not
        /// for it (CSS2 §10.2, §8.3)
        const IS_SPLIT_INLINE = 1 << 14;
        /// The node is an item of a legacy flex container (`display: -webkit-box`):
        /// `-webkit-box-flex` is how it grows and shrinks, and it has no automatic minimum size
        const IN_LEGACY_BOX = 1 << 15;
        /// That container lays its items out in a row
        const IN_LEGACY_ROW = 1 << 16;
        /// The contents of the node are measured: how wide (in the axes of its layout) they are does
        /// not depend on its `min-width` and `max-width`
        const NO_WIDTH_LIMITS = 1 << 17;
        /// The same for how high they are
        const NO_HEIGHT_LIMITS = 1 << 18;
        /// The height of the flex container the node is depends on its contents: percentages in its
        /// `row-gap` are zero, and stay so once it is known (css-align-3 §8.3)
        const HEIGHT_OF_CONTENTS = 1 << 19;
        /// The width the percentages of the node are of depends on its contents and is not known yet:
        /// those of its margins and padding are zero (css-sizing-3 §5.2.1)
        const OF_NO_WIDTH = 1 << 20;
        /// The same for what the node lays out, while its own width is found
        const FINDS_WIDTH = 1 << 21;
        /// The node is as large across its flex container as a keyword (`fit-content`) says: it is at
        /// the start of its line where it would be stretched, were that size `auto`
        const SIZED_ACROSS = 1 << 22;
        /// The node is a replaced element with a `max-width` that is a percentage of a width not known
        /// yet, which it may be smaller for than its `width`: it is measured rather than as wide as that
        /// (https://drafts.csswg.org/css-sizing-3/#replaced-percentage-min-contribution)
        const IS_COMPRESSIBLE = 1 << 23;
        /// The node is as large as its contents whatever `width`, `height` and `aspect-ratio` say, but
        /// keeps to its limits: an `<img>` in a line that has no picture to show, which is as text
        const HAS_NO_SIZE = 1 << 24;
        /// The node is a control that has what is in it halfway down (a date or a time)
        const CENTERS_CONTENTS = 1 << 25;
        /// The node is a cell of a table whose rows are beside each other
        const IN_VERTICAL_TABLE = 1 << 26;
        /// The node is an item of a column whose height is being found, in which nothing grows yet
        const GROWS_NOT = 1 << 27;
        /// The node is a block that is not aligned in its container: one around inline content, or one
        /// in an inline element
        const KEEPS_PLACE = 1 << 28;
    }
}

/// A fieldset with a rendered legend while the fieldset lays out its content (the same as
/// `stylo_taffy::LegendBand`)
#[derive(Copy, Clone, Debug, PartialEq, Default)]
pub struct LegendBand {
    /// The space allocated for the block-start border
    pub border: f32,
    /// How much of it lies beyond the border's own width
    pub spill: f32,
}

impl LegendBand {
    fn shrink_dimension(self, value: taffy::Dimension) -> taffy::Dimension {
        match value.tag() == taffy::CompactLength::LENGTH_TAG {
            true => taffy::Dimension::length((value.value() - self.spill).max(0.0)),
            false => value,
        }
    }

    fn shrink_limit(self, value: taffy::LengthPercentageAuto) -> taffy::LengthPercentageAuto {
        let raw = value.into_raw();
        match raw.tag() == taffy::CompactLength::LENGTH_TAG {
            true => taffy::LengthPercentageAuto::length((raw.value() - self.spill).max(0.0)),
            false => value,
        }
    }
}

/// What `min-width`, `min-height`, `max-width` and `max-height` (physical, in the terms of the box's
/// `box-sizing`) come to where they are `min-content`, `max-content` or `fit-content`, which Taffy
/// takes no such limit for: the host measures the contents before the box is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContentLimits {
    pub min: taffy::Size<Option<f32>>,
    pub max: taffy::Size<Option<f32>>,
    /// For limits of `stretch` in a grid area: how much less than that they are
    pub min_of_area: taffy::Size<Option<f32>>,
    pub max_of_area: taffy::Size<Option<f32>>,
    /// What an `auto` `width` or `height` comes to by `aspect-ratio`
    pub size: taffy::Size<Option<f32>>,
    /// Which of `size` were found by the contents, so that percentages of them are of nothing
    pub found: taffy::Size<bool>,
    /// What `flex-basis` comes to by `aspect-ratio`, where it is of the contents
    pub basis: Option<f32>,
    /// Whether the host sizes the box by its `aspect-ratio`, so that Taffy does not
    pub by_ratio: bool,
    /// Whether `align-self: normal` in a grid area is `start`, as it is for a box whose height
    /// comes of its ratio
    pub at_start: bool,
}

impl ContentLimits {
    /// Leaves out the sizes found by the contents, as the box is laid out itself
    pub fn forget_found(&mut self) {
        self.size.width = self.size.width.filter(|_| !self.found.width);
        self.size.height = self.size.height.filter(|_| !self.found.height);
    }

    fn over(
        measured: taffy::Size<Option<f32>>,
        styled: taffy::Size<taffy::LengthPercentageAuto>,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        measured.zip_map(styled, |measured, styled| {
            measured.map_or(styled, taffy::LengthPercentageAuto::length)
        })
    }
}

/// What the width and the margins of the root element come to in the page, in the axes of its own
/// writing mode, where the host found them: Taffy fills the page with it whatever limits and `auto`
/// margins it has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RootBox {
    /// In the terms of its `box-sizing`; None where its own layout finds it, as a table's does
    pub width: Option<f32>,
    pub margin: taffy::Line<f32>,
}

/// How lanes are turned over (`grid-lanes-direction` with `track-reverse` or `fill-reverse`): Taffy lays
/// them out from the other side, with what it knows of their sides and alignments turned over too,
/// and where everything is is turned back then
#[cfg(feature = "grid")]
#[derive(Clone, Debug)]
pub struct Mirror {
    pub across: bool,
    pub down: bool,
    /// Whether the tracks are columns
    pub columns: bool,
    /// The `justify-items` and the `align-items` of the lanes
    pub items: taffy::Size<AlignValue>,
    /// The tracks, where they are what goes the other way
    pub tracks: Option<Arc<TurnedTracks>>,
}

#[cfg(feature = "grid")]
impl Mirror {
    fn is_turned(&self, block_axis: bool) -> bool {
        match block_axis {
            true => self.down,
            false => self.across,
        }
    }

    pub fn turned<U>(&self, sides: taffy::Rect<U>) -> taffy::Rect<U> {
        let taffy::Rect {
            left,
            right,
            top,
            bottom,
        } = sides;
        let (left, right) = if self.across {
            (right, left)
        } else {
            (left, right)
        };
        let (top, bottom) = if self.down {
            (bottom, top)
        } else {
            (top, bottom)
        };
        taffy::Rect {
            left,
            right,
            top,
            bottom,
        }
    }
}

#[cfg(feature = "grid")]
fn is_span_of(place: &taffy::GridPlacement<Ident>) -> bool {
    matches!(
        place,
        taffy::GridPlacement::Span(_) | taffy::GridPlacement::NamedSpan(_, _)
    )
}

/// `value` as it is said from the other side; `flow-start` and `flow-end` are said of the way the
/// items go, which is turned over with them
#[cfg(feature = "grid")]
fn opposite(input: AlignValue) -> AlignValue {
    let value = match input.value {
        "start" => "end",
        "end" => "start",
        "self-start" => "self-end",
        "self-end" => "self-start",
        "left" => "right",
        "right" => "left",
        "legacy left" => "legacy right",
        "legacy right" => "legacy left",
        value => value,
    };
    AlignValue { value, ..input }
}

/// Anything that derefs to an acss [`ComputedStyle`], wrapped to implement Taffy's style traits.
///
/// The getters are expressed in the axes of the algorithm laying the box out (its [`Frame`]),
/// like `stylo_taffy::TaffyStyloStyle`. Without the `writing-mode` feature every frame is
/// horizontal and the getters return physical values.
pub struct TaffyAcssStyle<'z, T: Deref<Target = ComputedStyle>> {
    /// The acss style
    pub style: T,
    /// Where zoomed `calc()` values live while Taffy holds their handles (see [`Used`])
    pub calcs: &'z CalcHandles,
    /// Extra node-derived flags that are not part of the style
    pub flags: StyleFlags,
    /// Set while the node is a fieldset laying out its content around a rendered legend
    pub legend_band: Option<LegendBand>,
    /// The used border (physical, px) of a table with collapsed borders or one of its cells: half
    /// of the collapsed borders around it, not its own `border-*` widths
    pub collapsed_border: Option<taffy::Rect<f32>>,
    /// What a table cell has before its contents (physical, px) besides its padding: it aligns their
    /// baseline with those of the other cells in its row
    pub baseline_shift: taffy::Rect<f32>,
    /// What percentages of the padding of a table cell are of, across (`width`) and down (in
    /// `layout_wm`): the table, not the cell
    pub cell_basis: Option<taffy::Size<f32>>,
    /// The cross axis (in `layout_wm`) of the single line of a flex container this item is too large
    /// for: its `auto` margins are zero there and it is at the start of the line (css-flexbox-1
    /// §9.6), where Taffy would make them negative
    pub too_large_across: Option<taffy::AbsoluteAxis>,
    /// The limits on its size that are of its contents, measured
    pub content_limits: ContentLimits,
    /// Set for the root element once it is sized
    pub root_box: Option<RootBox>,
    /// The height that percentages of `height` and its limits are of, where that is not of the box that
    /// lays this one out: an anonymous block box, whose children's containing block is around it
    /// (CSS2 §9.2.1.1)
    pub basis_of_height: Option<f32>,
    /// Whether its margins at its top and its bottom are ignored, as some are in quirks mode
    pub without_margin: taffy::Line<bool>,
    /// Set while the block container it is in is measured, where it goes beside floats: it counts as
    /// one more of them, with these margins at its left and its right
    pub beside_floats: Option<taffy::Line<f32>>,
    /// How high it is at least, whatever `min-height` says
    pub least_height: Option<f32>,
    /// The room its scrollbars take of its padding box (physical): the vertical one of the width, the
    /// horizontal one of the height; `None` when they are over it
    pub bars: Option<taffy::Size<f32>>,
    /// The room it leaves at the other side too (`scrollbar-gutter: stable both-edges`)
    pub other_edge: taffy::Size<f32>,
    /// Lanes that are laid out turned over, this or those it is an item of
    #[cfg(feature = "grid")]
    pub mirror: Option<Mirror>,
    /// The columns and rows this grid is laid out with instead of its own
    #[cfg(feature = "grid")]
    pub borrowed: [Option<Arc<BorrowedTracks>>; 2],
    /// How it is laid out in a grid that shares its tracks
    #[cfg(feature = "grid")]
    pub part: GridPart,
    /// Which side of its line or its area it is at, across and down, to be level with others by its baseline
    pub level: [Option<crate::LevelSide>; 2],
    /// The writing mode of the algorithm laying this box out
    #[cfg(feature = "writing-mode")]
    pub layout_wm: Frame,
    /// Whether `align-self` of this node is applied in the layout writing mode's inline axis (the
    /// node is an item or out-of-flow child of a column flex container) rather than its block axis
    #[cfg(feature = "writing-mode")]
    pub align_axis_is_inline: bool,
    /// When set, percentages in `padding` resolve against this length instead of being passed to
    /// Taffy (a box in an orthogonal flow)
    #[cfg(feature = "writing-mode")]
    pub percent_basis: Option<f32>,
}

impl<'z, T: Deref<Target = ComputedStyle>> TaffyAcssStyle<'z, T> {
    pub fn new(style: T, flags: StyleFlags, calcs: &'z CalcHandles) -> Self {
        let frame = Frame(style.axes);
        Self::new_in(style, flags, calcs, frame)
    }

    /// A style expressed in the axes of `layout_wm`, the writing mode of the algorithm laying this
    /// box out. Without the `writing-mode` feature it is ignored.
    #[cfg_attr(not(feature = "writing-mode"), allow(unused_variables))]
    pub fn new_in(style: T, flags: StyleFlags, calcs: &'z CalcHandles, layout_wm: Frame) -> Self {
        Self {
            style,
            calcs,
            flags,
            legend_band: None,
            collapsed_border: None,
            baseline_shift: taffy::Rect::ZERO,
            cell_basis: None,
            too_large_across: None,
            content_limits: ContentLimits::default(),
            root_box: None,
            basis_of_height: None,
            without_margin: taffy::Line {
                start: false,
                end: false,
            },
            beside_floats: None,
            least_height: None,
            bars: None,
            other_edge: taffy::Size::ZERO,
            #[cfg(feature = "grid")]
            mirror: None,
            #[cfg(feature = "grid")]
            borrowed: [None, None],
            #[cfg(feature = "grid")]
            part: GridPart::default(),
            level: [None; 2],
            #[cfg(feature = "writing-mode")]
            layout_wm,
            #[cfg(feature = "writing-mode")]
            align_axis_is_inline: false,
            #[cfg(feature = "writing-mode")]
            percent_basis: None,
        }
    }

    /// `height` or a limit on it, against [`Self::basis_of_height`]
    fn of_basis(&self, height: impl taffy::MaybeResolve<Option<f32>, Option<f32>>) -> Option<f32> {
        let basis = self.basis_of_height?;
        height.maybe_resolve(Some(basis), crate::resolve_calc_value)
    }

    fn with_limit_of_basis(
        &self,
        limit: taffy::Size<taffy::LengthPercentageAuto>,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        let height = match limit.height.is_auto() {
            true => None,
            false => self.of_basis(limit.height),
        };
        taffy::Size {
            width: limit.width,
            height: height.map_or(limit.height, taffy::LengthPercentageAuto::length),
        }
    }

    /// `max` where a `border-box` is not held smaller than its padding and borders, which no box is:
    /// taffy adds what is in a flexbox up without that
    fn no_less_than_edges(
        &self,
        max: taffy::Size<taffy::LengthPercentageAuto>,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        let limits = |limit: taffy::LengthPercentageAuto| !limit.is_auto();
        if !(limits(max.width) || limits(max.height))
            || taffy::CoreStyle::box_sizing(self) == taffy::BoxSizing::ContentBox
        {
            return max;
        }
        let px = |side: taffy::LengthPercentage| {
            side.maybe_resolve(None, crate::resolve_calc_value)
                .unwrap_or(0.0)
        };
        let padding = taffy::CoreStyle::padding(self).map(px).sum_axes();
        let edges = padding + taffy::CoreStyle::border(self).map(px).sum_axes();
        let held = |limit: taffy::LengthPercentageAuto, least: f32| {
            let own = limit.maybe_resolve(None, crate::resolve_calc_value);
            match own.is_some_and(|own| own < least) {
                true => taffy::LengthPercentageAuto::length(least),
                false => limit,
            }
        };
        taffy::Size {
            width: held(max.width, edges.width),
            height: held(max.height, edges.height),
        }
    }

    /// The writing mode of the algorithm laying this box out (the style's own without the
    /// `writing-mode` feature)
    #[inline(always)]
    pub fn layout_wm(&self) -> Frame {
        #[cfg(feature = "writing-mode")]
        {
            self.layout_wm
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            Frame(self.style.axes)
        }
    }

    #[inline(always)]
    fn is_sized_by_contents(&self) -> bool {
        let flags =
            StyleFlags::SIZED_BY_CONTENTS | StyleFlags::IS_SPLIT_INLINE | StyleFlags::HAS_NO_SIZE;
        self.flags.intersects(flags)
    }

    /// The room of its scrollbars that Taffy takes for one: it has the same for both, at the end of the
    /// lines and below them
    fn width_of_bars(&self, bars: taffy::Size<f32>) -> f32 {
        if Frame(self.style.axes).is_vertical() {
            return 0.0;
        }
        match bars.width > 0.0 && bars.height > 0.0 {
            true => bars.width.min(bars.height),
            false => bars.width.max(bars.height),
        }
    }

    /// The rest of that room (physical), which is laid out as if its borders were wider
    fn rest_of_bars(&self) -> taffy::Rect<f32> {
        let Some(bars) = self.bars else {
            return taffy::Rect::ZERO;
        };
        let own = self.width_of_bars(bars);
        let across = (bars.width - own).max(0.0);
        let at_left = !Frame(self.style.axes).is_vertical()
            && *self.style.groups.direction() == keywords::Direction::Rtl;
        let other = self.other_edge;
        taffy::Rect {
            left: if at_left { across } else { other.width },
            right: if at_left { other.width } else { across },
            top: other.height,
            bottom: (bars.height - own).max(0.0),
        }
    }

    /// What of its scrollbars is in the borders it is laid out with (in the axes of its layout), which
    /// is to be taken off them again
    pub fn border_for_bars(&self) -> taffy::Rect<f32> {
        self.layout_wm().logical_rect(self.rest_of_bars())
    }

    /// The room of its scrollbars in the axes of its layout
    pub fn room_of_bars(&self) -> taffy::Size<f32> {
        let bars = self.bars.unwrap_or(taffy::Size::ZERO);
        self.size_in(bars + self.other_edge)
    }

    /// By how much its `content-box` size is laid out smaller, as the borders are that much wider
    fn bars_in_size(&self) -> Option<taffy::Size<f32>> {
        self.bars?;
        let rest = self.rest_of_bars().sum_axes();
        let counts = taffy::CoreStyle::box_sizing(self) == taffy::BoxSizing::ContentBox;
        (counts && rest != taffy::Size::ZERO).then_some(rest)
    }

    /// `limits` (in the axes of its layout) without those of an axis its contents are measured in
    fn unless_measured(
        &self,
        limits: taffy::Size<taffy::LengthPercentageAuto>,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        let limit = |flag, limit| match self.flags.contains(flag) {
            true => taffy::LengthPercentageAuto::auto(),
            false => limit,
        };
        taffy::Size {
            width: limit(StyleFlags::NO_WIDTH_LIMITS, limits.width),
            height: limit(StyleFlags::NO_HEIGHT_LIMITS, limits.height),
        }
    }

    /// `size`, or `nothing` along the axes in which it is as large as its area
    #[inline]
    fn unless_filling<U>(&self, size: taffy::Size<U>, nothing: U) -> taffy::Size<U>
    where
        U: Copy,
    {
        let fills = self.fills();
        taffy::Size {
            width: if fills.width { nothing } else { size.width },
            height: if fills.height { nothing } else { size.height },
        }
    }

    fn limit_less_bars(
        &self,
        limit: taffy::Size<taffy::LengthPercentageAuto>,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        match self.bars_in_size() {
            Some(rest) => limit.zip_map(rest, |limit, rest| {
                convert::limit_less(limit, rest, self.calcs)
            }),
            None => limit,
        }
    }

    /// Limits as large as the grid area but for `less`
    fn or_of_area(
        &self,
        less: taffy::Size<Option<f32>>,
        limits: taffy::Size<taffy::LengthPercentageAuto>,
    ) -> taffy::Size<taffy::LengthPercentageAuto> {
        less.zip_map(limits, |less, limit| {
            let area = taffy::LengthPercentageAuto::percent(1.0);
            less.map_or(limit, |less| convert::limit_less(area, less, self.calcs))
        })
    }

    #[inline(always)]
    fn align_axis_is_inline(&self) -> bool {
        #[cfg(feature = "writing-mode")]
        {
            self.align_axis_is_inline
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            false
        }
    }

    #[inline(always)]
    fn percent_basis(&self) -> Option<f32> {
        #[cfg(feature = "writing-mode")]
        {
            self.percent_basis
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            None
        }
    }

    /// Resolve percentage padding against `basis` instead of the parent's inline size (a box laid
    /// out in an orthogonal flow). No-op without the `writing-mode` feature.
    #[inline]
    #[cfg_attr(not(feature = "writing-mode"), allow(unused_variables))]
    pub fn set_percent_basis(&mut self, basis: Option<f32>) {
        #[cfg(feature = "writing-mode")]
        {
            self.percent_basis = basis;
        }
    }

    #[inline(always)]
    fn rect<U>(&self, physical: taffy::Rect<U>) -> taffy::Rect<U> {
        self.layout_wm().logical_rect(physical)
    }

    #[inline(always)]
    fn size_in<U>(&self, physical: taffy::Size<U>) -> taffy::Size<U> {
        self.layout_wm().logical_size(physical)
    }

    /// How this style's lengths are used (its effective zoom)
    #[inline]
    pub fn used(&self) -> Used<'z> {
        Used::new(&self.style, self.calcs)
    }

    /// The display used for contents layout, including the button-input fixup
    #[inline]
    pub fn effective_display(&self) -> Display {
        let display = *self.style.groups.display();
        if self.flags.contains(StyleFlags::IS_BUTTON_INPUT) {
            convert::button_input_display(display)
        } else {
            display
        }
    }

    /// The physical axes in which the size of a table cell is not its own. Along the rows the table
    /// layout sizes the columns from it, and the cell is as wide as its columns (its content sizes
    /// are measured without it)
    fn sizes_of_table(&self) -> taffy::Size<bool> {
        let is_cell = self.flags.contains(StyleFlags::IS_TABLE_CELL);
        let across = self.limits_of_table();
        match self.flags.contains(StyleFlags::IN_VERTICAL_TABLE) {
            true => taffy::Size {
                height: is_cell,
                ..across
            },
            false => taffy::Size {
                width: is_cell,
                ..across
            },
        }
    }

    /// The physical axes in which a table cell has no limits. Across the rows it is as high as they
    /// are and its size only a minimum for them, unless its lines go that way (a cell with a writing
    /// mode orthogonal to that of its table), which are as long as it says
    fn limits_of_table(&self) -> taffy::Size<bool> {
        let is_vertical = self.flags.contains(StyleFlags::IN_VERTICAL_TABLE);
        let across = self.flags.contains(StyleFlags::IS_TABLE_CELL)
            && Frame(self.style.axes).swaps_axes() == is_vertical;
        taffy::Size {
            width: across && is_vertical,
            height: across && !is_vertical,
        }
    }

    #[inline(always)]
    fn content_box_band(&self) -> Option<LegendBand> {
        self.legend_band
            .filter(|_| *self.style.groups.box_sizing() == keywords::BoxSizing::ContentBox)
    }

    #[inline]
    fn inline_item_alignment(&self, input: AlignValue) -> Option<taffy::AlignItems> {
        convert::item_alignment(input, self.layout_wm().inline_left_is_end())
    }

    /// Item alignment in the layout writing mode's block axis; `self-start`/`self-end` resolve
    /// against the node's own writing mode because Taffy treats its block axis as having no
    /// direction
    #[inline]
    fn block_item_alignment(&self, input: AlignValue) -> Option<taffy::AlignItems> {
        let frame = self.layout_wm();
        let mut align = if frame.swaps_axes() {
            convert::item_alignment(input, frame.block_left_is_end())?
        } else {
            convert::oof_item_alignment(input, false, false)?
        };
        if cfg!(feature = "writing-mode") {
            let reversed = frame.block_start_is_reversed(self.style.axes);
            align.keyword = match align.keyword {
                taffy::AlignItemsKeyword::SelfStart if reversed => taffy::AlignItemsKeyword::End,
                taffy::AlignItemsKeyword::SelfStart => taffy::AlignItemsKeyword::Start,
                taffy::AlignItemsKeyword::SelfEnd if reversed => taffy::AlignItemsKeyword::Start,
                taffy::AlignItemsKeyword::SelfEnd => taffy::AlignItemsKeyword::End,
                keyword => keyword,
            };
        }
        Some(align)
    }

    /// How `left` resolves for content distributed along the layout writing mode's inline or
    /// block axis (`None`: the block axis of a horizontal writing mode, where `left`/`right`
    /// behave as `start`)
    #[inline]
    fn content_left_is_end(&self, main_is_inline: bool) -> Option<bool> {
        let frame = self.layout_wm();
        if main_is_inline {
            Some(frame.inline_left_is_end())
        } else if frame.swaps_axes() {
            Some(frame.block_left_is_end())
        } else {
            None
        }
    }

    /// The sides of an item of lanes that are laid out turned over
    #[inline]
    fn turned<U>(&self, sides: taffy::Rect<U>) -> taffy::Rect<U> {
        #[cfg(feature = "grid")]
        if let Some(mirror) = &self.mirror {
            return mirror.turned(sides);
        }
        sides
    }

    /// An alignment of the content of lanes along one axis, where they are laid out turned over
    #[cfg(feature = "grid")]
    fn content_of_lanes(&self, input: AlignValue, block_axis: bool) -> AlignValue {
        match &self.mirror {
            Some(mirror) if mirror.is_turned(block_axis) => opposite(input),
            _ => input,
        }
    }

    /// The alignment of an item of lanes along one axis, where they are laid out turned over: what
    /// fills no track starts where it would in others
    #[cfg(feature = "grid")]
    fn alignment_in_lanes(&self, own: AlignValue, block_axis: bool) -> AlignValue {
        let Some(mirror) = &self.mirror else {
            return own;
        };
        let value = match (own.value, block_axis) {
            ("auto", true) => mirror.items.height,
            ("auto", false) => mirror.items.width,
            _ => own,
        };
        if !mirror.is_turned(block_axis) {
            return value;
        }
        if self.is_out_of_flow() {
            let word = match value.value {
                "normal" | "legacy" | "stretch" | "flex-start" => "end",
                "flex-end" => "start",
                word => word,
            };
            return AlignValue {
                value: word,
                ..value
            };
        }
        let along_tracks = mirror.columns != block_axis;
        let size = taffy::CoreStyle::size(self);
        let fills = || match block_axis {
            true => size.height.is_auto(),
            false => size.width.is_auto(),
        };
        let word = match value.value {
            "normal" if !along_tracks => "normal",
            "normal" | "legacy" if fills() && !taffy::CoreStyle::is_replaced(self) => "normal",
            "stretch" if fills() => "stretch",
            "normal" | "legacy" | "stretch" | "baseline" => "end",
            "last baseline" => "start",
            _ => return opposite(value),
        };
        AlignValue {
            value: word,
            ..value
        }
    }

    #[cfg(feature = "grid")]
    fn is_out_of_flow(&self) -> bool {
        convert::position(*self.style.groups.position()).is_out_of_flow()
    }

    /// The tracks of lanes whose tracks go the other way, along the axis asked for
    #[cfg(feature = "grid")]
    fn turned_tracks(&self, columns: bool) -> Option<&TurnedTracks> {
        let mirror = self.mirror.as_ref()?;
        mirror
            .tracks
            .as_deref()
            .filter(|_| mirror.columns == columns)
    }

    /// The tracks laid out instead of its own along the axis asked for
    #[cfg(feature = "grid")]
    fn borrowed_in(&self, columns: bool) -> Option<&BorrowedTracks> {
        let [of_columns, of_rows] = &self.borrowed;
        match columns {
            true => of_columns.as_deref(),
            false => of_rows.as_deref(),
        }
    }

    /// What the lengths of its tracks are of
    #[cfg(feature = "grid")]
    fn used_in(&self, columns: bool) -> Used<'z> {
        match self.borrowed_in(columns) {
            Some(_) => self.used().exact(),
            None => self.used(),
        }
    }

    /// Whether it is as wide and as high as the area it is in, as a subgrid along the tracks it has not
    /// of its own
    #[inline]
    fn fills(&self) -> taffy::Size<bool> {
        #[cfg(feature = "grid")]
        return taffy::Size {
            width: self.part.fills[0],
            height: self.part.fills[1],
        };
        #[cfg(not(feature = "grid"))]
        taffy::Size {
            width: false,
            height: false,
        }
    }

    #[cfg(feature = "grid")]
    fn template(&self, columns: bool) -> Option<&[TrackItem<ComputedTrackSize>]> {
        if let Some(tracks) = self.borrowed_in(columns) {
            return Some(&tracks.template);
        }
        let g = &self.style.groups;
        convert::template_items(match (self.turned_tracks(columns), columns) {
            (Some(turned), _) => &turned.template,
            (None, true) => g.grid_template_columns(),
            (None, false) => g.grid_template_rows(),
        })
    }

    #[cfg(feature = "grid")]
    fn auto_tracks(&self, columns: bool) -> AutoTracks<'_> {
        let g = &self.style.groups;
        let tracks = match (self.turned_tracks(columns), columns) {
            (Some(turned), _) => &turned.auto,
            (None, true) => &g.grid_auto_columns().0,
            (None, false) => &g.grid_auto_rows().0,
        };
        AutoTracks {
            tracks: convert::auto_tracks(tracks).iter(),
            used: self.used(),
        }
    }

    #[cfg(feature = "grid")]
    fn template_areas(&self) -> &GridTemplateAreas {
        let turned = self
            .turned_tracks(true)
            .or_else(|| self.turned_tracks(false));
        turned.map_or_else(
            || self.style.groups.grid_template_areas(),
            |turned| &turned.areas,
        )
    }

    #[inline]
    fn self_alignment(&self, input: AlignValue, block_axis: bool) -> Option<taffy::AlignItems> {
        if block_axis {
            self.block_item_alignment(input)
        } else {
            self.inline_item_alignment(input)
        }
    }

    #[inline]
    fn oof_self_alignment(&self, input: AlignValue, block_axis: bool) -> Option<taffy::AlignItems> {
        if block_axis {
            self.block_item_alignment(input)
        } else {
            let frame = self.layout_wm();
            let own_is_rtl = frame.direction_of(self.style.axes) == taffy::Direction::Rtl;
            convert::oof_item_alignment(input, true, own_is_rtl != frame.line_left_is_bottom())
        }
    }

    /// How much the item flexes, which by the properties of flexbox is `own`
    #[inline]
    #[cfg(feature = "flexbox")]
    fn flexes(&self, own: f32) -> f32 {
        match self.flags.contains(StyleFlags::IN_LEGACY_BOX) {
            true => self.style.groups._webkit_box_flex().0,
            false => own,
        }
    }

    #[inline]
    fn justify_content_value(&self) -> taffy::AlignContent {
        self.justify_content_of(convert::used_justify_content(&self.style))
    }

    fn justify_content_of(&self, value: AlignValue) -> taffy::AlignContent {
        let g = &self.style.groups;
        let main_is_inline = matches!(
            convert::used_flex_direction(&self.style),
            keywords::FlexDirection::Row | keywords::FlexDirection::RowReverse
        );
        convert::justify_content_in(
            value,
            self.content_left_is_end(main_is_inline),
            *g.display(),
        )
    }

    #[cfg(feature = "grid")]
    #[inline]
    fn placement_in(&self, columns: bool) -> taffy::Line<taffy::GridPlacement<Ident>> {
        let g = &self.style.groups;
        let (start, end) = match columns {
            true => (g.grid_column_start(), g.grid_column_end()),
            false => (g.grid_row_start(), g.grid_row_end()),
        };
        let turned = self
            .turned_tracks(columns)
            .filter(|_| !self.is_out_of_flow());
        let Some(turned) = turned else {
            let (lines, span) = (
                self.part.lines[usize::from(!columns)],
                self.part.spans[usize::from(!columns)],
            );
            if let Some(lines) = lines {
                return taffy::Line {
                    start: taffy::style_helpers::line(lines.start),
                    end: taffy::style_helpers::line(lines.end),
                };
            }
            let own = Self::placement(start, end);
            let Some(span) = span else {
                return own;
            };
            let span = taffy::GridPlacement::Span(span);
            return match (&own.start, &own.end) {
                (_, taffy::GridPlacement::Auto) if !is_span_of(&own.start) => taffy::Line {
                    start: own.start,
                    end: span,
                },
                (taffy::GridPlacement::Auto, _) if !is_span_of(&own.end) => taffy::Line {
                    start: span,
                    end: own.end,
                },
                _ => own,
            };
        };
        // (of two spans the second one is not used)
        let is_span = |line: &GridLineOf<i32>| matches!(line, GridLineOf::Line { span: true, .. });
        let end = if is_span(start) && is_span(end) {
            &GridLineOf::Auto
        } else {
            end
        };
        Self::placement(&turned.line(end, true), &turned.line(start, false))
    }

    #[cfg(feature = "grid")]
    #[inline]
    fn placement(
        start: &GridLineOf<i32>,
        end: &GridLineOf<i32>,
    ) -> taffy::Line<taffy::GridPlacement<Ident>> {
        taffy::Line {
            start: convert::grid_line(start),
            end: convert::grid_line(end),
        }
    }
}

impl<T: Deref<Target = ComputedStyle>> From<TaffyAcssStyle<'_, T>> for taffy::Style<Ident> {
    fn from(value: TaffyAcssStyle<'_, T>) -> Self {
        let mut style =
            convert::to_taffy_style_in(&value.style, value.used(), value.flags, value.layout_wm());
        style.item_is_replaced = value.flags.contains(StyleFlags::IS_REPLACED);
        style
    }
}

impl<T: Deref<Target = ComputedStyle>> taffy::CoreStyle for TaffyAcssStyle<'_, T> {
    type CustomIdent = Ident;

    #[inline]
    fn box_generation_mode(&self) -> taffy::BoxGenerationMode {
        convert::box_generation_mode(*self.style.groups.display())
    }

    #[inline]
    fn is_block(&self) -> bool {
        if self.flags.contains(StyleFlags::IS_ROOT) && !self.is_replaced() {
            return !convert::is_table(self.effective_display());
        }
        !self
            .flags
            .intersects(StyleFlags::IS_BUTTON_INPUT | StyleFlags::IS_FLOW_ROOT)
            && convert::is_block(self.effective_display())
    }

    #[inline]
    fn is_compressible_replaced(&self) -> bool {
        self.flags.contains(StyleFlags::IS_REPLACED)
    }

    #[inline]
    fn is_replaced(&self) -> bool {
        self.flags.contains(StyleFlags::IS_REPLACED)
    }

    #[inline]
    fn box_sizing(&self) -> taffy::BoxSizing {
        convert::box_sizing(*self.style.groups.box_sizing())
    }

    #[inline]
    fn direction(&self) -> taffy::Direction {
        self.layout_wm().direction_of(self.style.axes)
    }

    #[inline]
    fn overflow(&self) -> taffy::Point<taffy::Overflow> {
        let mut overflow = convert::used_overflow(&self.style, self.flags);
        if let Some(bars) = self.bars {
            let with_bar =
                |overflow: taffy::Overflow, bar: f32| match overflow.is_scroll_container() {
                    true if bar > 0.0 => taffy::Overflow::Scroll,
                    true => taffy::Overflow::Hidden,
                    false => overflow,
                };
            overflow = taffy::Point {
                x: with_bar(overflow.x, bars.height),
                y: with_bar(overflow.y, bars.width),
            };
        }
        self.layout_wm().logical_point(overflow)
    }

    #[inline]
    fn scrollbar_width(&self) -> f32 {
        self.bars.map_or(0.0, |bars| self.width_of_bars(bars))
    }

    #[inline]
    fn contain(&self) -> taffy::Contain {
        if self.flags.contains(StyleFlags::IS_SPLIT_INLINE) {
            return taffy::Contain::NONE;
        }
        convert::contain((*self.style).containment(), self.effective_display())
    }

    #[inline]
    fn position(&self) -> taffy::Position {
        convert::position(*self.style.groups.position())
    }

    #[inline]
    fn is_containing_block(&self) -> taffy::ContainingBlockClaims {
        let mut claims = match self.flags.contains(StyleFlags::IS_SPLIT_INLINE) {
            true => convert::inline_containing_block_claims(&self.style),
            false => convert::containing_block_claims(&self.style),
        };
        claims.absolute |= self.flags.contains(StyleFlags::SPAN_ABSOLUTE_CB);
        claims.fixed |= self.flags.contains(StyleFlags::SPAN_FIXED_CB);
        claims
    }

    #[inline]
    fn inset(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        self.turned(self.rect(convert::inset_rect(&self.style, self.used())))
    }

    #[inline]
    fn size(&self) -> taffy::Size<taffy::Dimension> {
        if self.is_sized_by_contents() {
            return taffy::Size::auto();
        }
        let g = &self.style.groups;
        let of_table = self.sizes_of_table();
        let mut height = match of_table.height {
            true => taffy::Dimension::auto(),
            false => convert::dimension(g.height(), self.used()),
        };
        if let Some(band) = self.content_box_band() {
            height = band.shrink_dimension(height);
        }
        let width = match of_table.width {
            true => taffy::Dimension::auto(),
            false => convert::dimension(g.width(), self.used()),
        };
        let (width, height) = match self.bars_in_size() {
            Some(rest) => (
                convert::dimension_less(width, rest.width, self.calcs),
                convert::dimension_less(height, rest.height, self.calcs),
            ),
            None => (width, height),
        };
        let by_ratio = self.content_limits.size;
        let over = |ratio: Option<f32>, styled| ratio.map_or(styled, taffy::Dimension::length);
        let mut size = self.size_in(taffy::Size {
            width: over(by_ratio.width, width),
            height: over(by_ratio.height, height),
        });
        let known = !size.height.is_auto() && !size.height.is_sizing_keyword();
        if let Some(height) = self.of_basis(size.height).filter(|_| known) {
            size.height = taffy::Dimension::length(height);
        }
        if let Some(width) = self.root_box.and_then(|root| root.width) {
            size.width = taffy::Dimension::length(width);
        }
        if self.flags.contains(StyleFlags::IS_COMPRESSIBLE) {
            size.width = taffy::Dimension::auto();
        }
        self.unless_filling(size, taffy::Dimension::auto())
    }

    #[inline]
    fn min_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        if self
            .flags
            .intersects(StyleFlags::SIZED_BY_CONTENTS | StyleFlags::IS_SPLIT_INLINE)
        {
            return taffy::Size::auto();
        }
        let min = convert::used_min_size(&self.style, self.used(), self.flags);
        let min = ContentLimits::over(self.content_limits.min, min);
        let min = self.or_of_area(self.content_limits.min_of_area, min);
        let of_table = self.limits_of_table();
        let mut height = match of_table.height {
            true => taffy::LengthPercentageAuto::auto(),
            false => min.height,
        };
        if let Some(band) = self.content_box_band() {
            height = band.shrink_limit(height);
        }
        let mut min = taffy::Size {
            width: match of_table.width {
                true => taffy::LengthPercentageAuto::auto(),
                false => min.width,
            },
            height,
        };
        if self.flags.contains(StyleFlags::IN_LEGACY_BOX) {
            let zero = taffy::LengthPercentageAuto::length(0.0);
            min = min.map(|min| if min.is_auto() { zero } else { min });
        }
        let min =
            self.unless_measured(self.with_limit_of_basis(self.size_in(self.limit_less_bars(min))));
        let min = match self.least_height {
            Some(least) => {
                let own = min.height.maybe_resolve(None, crate::resolve_calc_value);
                taffy::Size {
                    height: taffy::LengthPercentageAuto::length(own.unwrap_or(0.0).max(least)),
                    ..min
                }
            }
            None => min,
        };
        self.unless_filling(min, taffy::LengthPercentageAuto::auto())
    }

    #[inline]
    fn max_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        if self
            .flags
            .intersects(StyleFlags::SIZED_BY_CONTENTS | StyleFlags::IS_SPLIT_INLINE)
        {
            return taffy::Size::auto();
        }
        let g = &self.style.groups;
        let of_table = self.limits_of_table();
        let mut height = match of_table.height {
            true => taffy::LengthPercentageAuto::auto(),
            false => convert::max_size(g.max_height(), self.used()),
        };
        let max = taffy::Size {
            width: match of_table.width {
                true => taffy::LengthPercentageAuto::auto(),
                false => convert::max_size(g.max_width(), self.used()),
            },
            height,
        };
        let max = ContentLimits::over(self.content_limits.max, max);
        let max = self.or_of_area(self.content_limits.max_of_area, max);
        height = max.height;
        if let Some(band) = self.content_box_band() {
            height = band.shrink_limit(height);
        }
        let max = self.limit_less_bars(taffy::Size {
            width: max.width,
            height,
        });
        let max = self.unless_measured(self.with_limit_of_basis(self.size_in(max)));
        let max = self.no_less_than_edges(max);
        self.unless_filling(max, taffy::LengthPercentageAuto::auto())
    }

    /// None for a replaced element, whose own layout finds both sides from its content's ratio too, and
    /// for a table cell, which is as large as its row and column
    #[inline]
    fn aspect_ratio(&self) -> Option<f32> {
        let ratio = self.style.groups.aspect_ratio();
        if self.is_sized_by_contents()
            || (self.flags).intersects(StyleFlags::IS_REPLACED | StyleFlags::IS_TABLE_CELL)
            || self.content_limits.by_ratio
            || self.fills().width
            || self.fills().height
        {
            return None;
        }
        self.layout_wm()
            .logical_aspect_ratio(convert::aspect_ratio(ratio))
    }

    #[inline]
    fn margin(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        let g = &self.style.groups;
        let side = |value| match self.flags.contains(StyleFlags::OF_NO_WIDTH) {
            true => convert::margin_of_nothing(value, self.used()),
            false => convert::margin(value, self.used()),
        };
        let margin = self.rect(taffy::Rect {
            left: side(g.margin_left()),
            right: side(g.margin_right()),
            top: match self.without_margin.start {
                true => taffy::LengthPercentageAuto::length(0.0),
                false => side(g.margin_top()),
            },
            bottom: match self.without_margin.end {
                true => taffy::LengthPercentageAuto::length(0.0),
                false => side(g.margin_bottom()),
            },
        });
        if self.flags.contains(StyleFlags::IS_SPLIT_INLINE) {
            return taffy::Rect {
                top: taffy::LengthPercentageAuto::length(0.0),
                bottom: taffy::LengthPercentageAuto::length(0.0),
                ..margin
            };
        }
        if let Some(beside) = self.beside_floats {
            return taffy::Rect {
                left: taffy::LengthPercentageAuto::length(beside.start),
                right: taffy::LengthPercentageAuto::length(beside.end),
                ..margin
            };
        }
        if let Some(root) = self.root_box {
            return taffy::Rect {
                left: taffy::LengthPercentageAuto::length(root.margin.start),
                right: taffy::LengthPercentageAuto::length(root.margin.end),
                ..margin
            };
        }
        let side = |across: bool, side: taffy::LengthPercentageAuto| match across && side.is_auto()
        {
            true => taffy::LengthPercentageAuto::length(0.0),
            false => side,
        };
        let horizontal =
            self.too_large_across == Some(taffy::AbsoluteAxis::Horizontal) || self.fills().width;
        let vertical =
            self.too_large_across == Some(taffy::AbsoluteAxis::Vertical) || self.fills().height;
        let margin = self.turned(taffy::Rect {
            left: side(horizontal, margin.left),
            right: side(horizontal, margin.right),
            top: side(vertical, margin.top),
            bottom: side(vertical, margin.bottom),
        });
        #[cfg(feature = "grid")]
        if let Some(more) = self.part.margin {
            // (an `auto` margin or a percentage counts for nothing beside what is around it)
            let side = |own: taffy::LengthPercentageAuto, more: f32| match more == 0.0 {
                true => own,
                false => {
                    let own = own.maybe_resolve(None, crate::resolve_calc_value);
                    taffy::LengthPercentageAuto::length(own.unwrap_or(0.0) + more)
                }
            };
            return self.leveled(taffy::Rect {
                left: side(margin.left, more.left),
                right: side(margin.right, more.right),
                top: side(margin.top, more.top),
                bottom: side(margin.bottom, more.bottom),
            });
        }
        self.leveled(margin)
    }

    #[inline]
    fn padding(&self) -> taffy::Rect<taffy::LengthPercentage> {
        // (a table with collapsed borders has none, CSS 2 §17.6.2)
        let is_cell = self.flags.contains(StyleFlags::COLLAPSED_BORDERS);
        let is_collapsed_table = self.collapsed_border.is_some() && !is_cell;
        if self.flags.contains(StyleFlags::NO_PADDING_OR_BORDER) || is_collapsed_table {
            return taffy::Rect::zero();
        }
        let g = &self.style.groups;
        let used = self.used();
        let side = |value| match self.flags.contains(StyleFlags::OF_NO_WIDTH) {
            true => convert::length_of_nothing(value, used),
            false => convert::length_percentage(value, used),
        };
        let physical = taffy::Rect {
            left: side(g.padding_left()),
            right: side(g.padding_right()),
            top: side(g.padding_top()),
            bottom: side(g.padding_bottom()),
        };
        let physical = match self.baseline_shift == taffy::Rect::ZERO {
            true => physical,
            false => {
                let moved = |side, shift| convert::with_length(side, shift, self.calcs);
                let shift = self.baseline_shift;
                taffy::Rect {
                    left: moved(physical.left, shift.left),
                    right: moved(physical.right, shift.right),
                    top: moved(physical.top, shift.top),
                    bottom: moved(physical.bottom, shift.bottom),
                }
            }
        };
        let of = |value: taffy::LengthPercentage, basis: f32| {
            let length = value.resolve_or_zero(Some(basis), convert::resolve_calc_value);
            taffy::LengthPercentage::length(length)
        };
        match (self.percent_basis(), self.cell_basis) {
            (Some(basis), _) => self.rect(physical.map(|value| of(value, basis))),
            (None, Some(basis)) => {
                let sides = self.rect(physical);
                taffy::Rect {
                    left: of(sides.left, basis.width),
                    right: of(sides.right, basis.width),
                    top: of(sides.top, basis.height),
                    bottom: of(sides.bottom, basis.height),
                }
            }
            (None, None) => self.rect(physical),
        }
    }

    #[inline]
    fn border(&self) -> taffy::Rect<taffy::LengthPercentage> {
        if let Some(border) = self.collapsed_border {
            return self.rect(border.map(taffy::LengthPercentage::length));
        }
        if self
            .flags
            .intersects(StyleFlags::COLLAPSED_BORDERS | StyleFlags::NO_PADDING_OR_BORDER)
        {
            return taffy::Rect::zero();
        }
        let g = &self.style.groups;
        let own = taffy::Rect {
            left: convert::border(g.border_left_width().0, *g.border_left_style(), self.used()),
            right: convert::border(
                g.border_right_width().0,
                *g.border_right_style(),
                self.used(),
            ),
            top: match self.legend_band {
                Some(band) => taffy::LengthPercentage::length(band.border),
                None => convert::border(g.border_top_width().0, *g.border_top_style(), self.used()),
            },
            bottom: convert::border(
                g.border_bottom_width().0,
                *g.border_bottom_style(),
                self.used(),
            ),
        };
        let border = match self.rest_of_bars() {
            taffy::Rect::ZERO => own,
            bars => {
                let with = |side, bar| convert::with_length(side, bar, self.calcs);
                taffy::Rect {
                    left: with(own.left, bars.left),
                    right: with(own.right, bars.right),
                    top: with(own.top, bars.top),
                    bottom: with(own.bottom, bars.bottom),
                }
            }
        };
        self.rect(border)
    }
}

#[cfg(feature = "block")]
impl<T: Deref<Target = ComputedStyle>> taffy::BlockContainerStyle for TaffyAcssStyle<'_, T> {
    #[inline]
    fn text_align(&self) -> taffy::TextAlign {
        self.layout_wm()
            .logical_text_align(convert::text_align(*self.style.groups.text_align()))
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        let display = self.effective_display();
        let align_content = convert::content_alignment(*self.style.groups.align_content(), display);
        let normal = align_content.keyword() == taffy::AlignContentKeyword::Normal;
        // (the contents of a button are in its middle whatever it says, as in Chrome)
        if self
            .flags
            .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT)
            && matches!(
                display,
                Display::Pair {
                    inside: Inside::Flow | Inside::FlowRoot,
                    ..
                }
            )
        {
            taffy::AlignContent::SAFE_CENTER
        } else if normal && self.flags.contains(StyleFlags::CENTERS_CONTENTS) {
            taffy::AlignContent::CENTER
        } else if normal && display == Display::Internal(Internal::TableCell) {
            convert::table_cell_vertical_align(&self.style).unwrap_or(align_content)
        } else {
            align_content
        }
    }

    #[inline]
    fn justify_items(&self) -> taffy::AlignItems {
        self.inline_item_alignment(*self.style.groups.justify_items())
            .unwrap_or(taffy::AlignItems::NORMAL)
    }
}

#[cfg(feature = "block")]
impl<T: Deref<Target = ComputedStyle>> taffy::BlockItemStyle for TaffyAcssStyle<'_, T> {
    #[inline]
    fn is_table(&self) -> bool {
        // (a control takes its width from its content as a table does)
        let is_table = convert::is_table(self.effective_display())
            && !self.flags.contains(StyleFlags::IS_FLOW_ROOT);
        is_table || self.flags.contains(StyleFlags::IS_CONTROL)
    }

    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        self.oof_self_alignment(
            *self.style.groups.align_self(),
            !self.align_axis_is_inline(),
        )
    }

    #[inline]
    fn justify_self(&self) -> Option<taffy::AlignSelf> {
        if self.flags.contains(StyleFlags::KEEPS_PLACE) {
            return Some(taffy::AlignItems::NORMAL);
        }
        self.oof_self_alignment(
            *self.style.groups.justify_self(),
            self.align_axis_is_inline(),
        )
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        taffy::BlockContainerStyle::align_content(self)
    }

    #[cfg(feature = "floats")]
    #[inline]
    fn float(&self) -> taffy::Float {
        if self.beside_floats.is_some() {
            return taffy::Float::Left;
        }
        self.layout_wm().float(*self.style.groups.r#float())
    }

    #[cfg(feature = "floats")]
    #[inline]
    fn clear(&self) -> taffy::Clear {
        if self.flags.contains(StyleFlags::CLEARS_FLOATS) {
            return taffy::Clear::Both;
        }
        self.layout_wm().clear(*self.style.groups.clear())
    }
}

#[cfg(feature = "flexbox")]
impl<T: Deref<Target = ComputedStyle>> taffy::FlexboxContainerStyle for TaffyAcssStyle<'_, T> {
    #[inline]
    fn flex_direction(&self) -> taffy::FlexDirection {
        convert::flex_direction(convert::used_flex_direction(&self.style))
    }

    #[inline]
    fn flex_wrap(&self) -> taffy::FlexWrap {
        convert::used_flex_wrap(&self.style)
    }

    #[inline]
    fn flex_line_count(&self) -> u16 {
        convert::flex_line_count(self.style.groups.flex_line_count().0)
    }

    #[inline]
    fn gap(&self) -> taffy::Size<taffy::LengthPercentage> {
        let g = &self.style.groups;
        taffy::Size {
            width: convert::gap(g.column_gap(), self.used()),
            height: match self.flags.contains(StyleFlags::HEIGHT_OF_CONTENTS) {
                true => convert::gap_of_nothing(g.row_gap(), self.used()),
                false => convert::gap(g.row_gap(), self.used()),
            },
        }
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        convert::content_alignment(
            *self.style.groups.align_content(),
            *self.style.groups.display(),
        )
    }

    #[inline]
    fn align_items(&self) -> taffy::AlignItems {
        convert::default_item_alignment(convert::used_align_items(&self.style), false)
    }

    #[inline]
    fn justify_content(&self) -> taffy::JustifyContent {
        self.justify_content_value()
    }
}

#[cfg(feature = "flexbox")]
impl<T: Deref<Target = ComputedStyle>> taffy::FlexboxItemStyle for TaffyAcssStyle<'_, T> {
    #[inline]
    fn flex_basis(&self) -> taffy::Dimension {
        if let Some(basis) = self.content_limits.basis {
            return taffy::Dimension::length(basis);
        }
        let basis = convert::flex_basis(self.style.groups.flex_basis(), self.used());
        // its contents are no wider than the container where they need not be
        let is_as_contents = basis.is_auto()
            && self.flags.contains(StyleFlags::IN_LEGACY_ROW)
            && convert::dimension(self.style.groups.width(), self.used()).is_auto();
        match is_as_contents {
            true => taffy::Dimension::fit_content(),
            false => basis,
        }
    }

    #[inline]
    fn flex_grow(&self) -> f32 {
        if self.flags.contains(StyleFlags::GROWS_NOT) {
            return 0.0;
        }
        self.flexes(self.style.groups.flex_grow().0)
    }

    #[inline]
    fn flex_shrink(&self) -> f32 {
        self.flexes(self.style.groups.flex_shrink().0)
    }

    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        if self.too_large_across.is_some() {
            return Some(taffy::AlignSelf::START);
        }
        if self.flags.contains(StyleFlags::SIZED_ACROSS) {
            return Some(taffy::AlignSelf::FLEX_START);
        }
        if self.flags.contains(StyleFlags::IN_LEGACY_BOX) {
            return None;
        }
        if let Some(side) = self.level[0].or(self.level[1]) {
            return Some(side.alignment);
        }
        self.self_alignment(
            *self.style.groups.align_self(),
            !self.align_axis_is_inline(),
        )
    }
}

/// The track sizes of a track list (or of a `repeat()`), skipping its `[names]` items. Nested
/// `repeat()`s are not valid CSS and are skipped.
#[cfg(feature = "grid")]
#[derive(Clone)]
pub struct Tracks<'a> {
    items: core::slice::Iter<'a, TrackItem<ComputedTrackSize>>,
    left: usize,
    used: Used<'a>,
}

#[cfg(feature = "grid")]
impl<'a> Tracks<'a> {
    pub fn new(items: &'a [TrackItem<ComputedTrackSize>], used: Used<'a>) -> Self {
        let left = items
            .iter()
            .filter(|i| matches!(i, TrackItem::Size(_)))
            .count();
        Self {
            items: items.iter(),
            left,
            used,
        }
    }
}

#[cfg(feature = "grid")]
impl Iterator for Tracks<'_> {
    type Item = taffy::TrackSizingFunction;

    fn next(&mut self) -> Option<Self::Item> {
        for item in self.items.by_ref() {
            if let TrackItem::Size(size) = item {
                self.left = self.left.saturating_sub(1);
                return Some(convert::track_size(size, self.used));
            }
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

#[cfg(feature = "grid")]
impl ExactSizeIterator for Tracks<'_> {}

/// The line names of a track list, one set per line: acss keeps a `[names]` item only where one
/// was written, so lines without one get an empty set.
#[cfg(feature = "grid")]
#[derive(Clone)]
pub struct LineNames<'a> {
    items: &'a [TrackItem<ComputedTrackSize>],
    left: usize,
}

#[cfg(feature = "grid")]
impl<'a> LineNames<'a> {
    pub fn new(items: &'a [TrackItem<ComputedTrackSize>]) -> Self {
        let tracks = items
            .iter()
            .filter(|i| !matches!(i, TrackItem::Names(_)))
            .count();
        Self {
            items,
            left: tracks + 1,
        }
    }
}

#[cfg(feature = "grid")]
impl<'a> Iterator for LineNames<'a> {
    type Item = core::slice::Iter<'a, Ident>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        let names: &'a [Ident] = match self.items.split_first() {
            Some((TrackItem::Names(names), rest)) => {
                self.items = rest;
                names
            }
            _ => &[],
        };
        if let Some((_, rest)) = self.items.split_first() {
            self.items = rest;
        }
        Some(names.iter())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

#[cfg(feature = "grid")]
impl ExactSizeIterator for LineNames<'_> {}

#[cfg(feature = "grid")]
impl<'a> taffy::TemplateLineNames<'a, Ident> for LineNames<'a> {
    type LineNameSet<'b>
        = core::slice::Iter<'b, Ident>
    where
        Self: 'b;
}

/// A `repeat()` in a track list
#[cfg(feature = "grid")]
#[derive(Clone, Copy)]
pub struct Repetition<'a> {
    count: RepeatCount,
    items: &'a [TrackItem<ComputedTrackSize>],
    used: Used<'a>,
}

#[cfg(feature = "grid")]
impl taffy::GenericRepetition for Repetition<'_> {
    type CustomIdent = Ident;

    type RepetitionTrackList<'a>
        = Tracks<'a>
    where
        Self: 'a;

    type TemplateLineNames<'a>
        = LineNames<'a>
    where
        Self: 'a;

    fn count(&self) -> taffy::RepetitionCount {
        convert::track_repeat(self.count)
    }

    fn tracks(&self) -> Self::RepetitionTrackList<'_> {
        Tracks::new(self.items, self.used)
    }

    fn lines_names(&self) -> Self::TemplateLineNames<'_> {
        LineNames::new(self.items)
    }
}

/// The components of a track list: single tracks and `repeat()`s, skipping `[names]` items
#[cfg(feature = "grid")]
#[derive(Clone)]
pub struct TemplateTracks<'a> {
    items: core::slice::Iter<'a, TrackItem<ComputedTrackSize>>,
    left: usize,
    used: Used<'a>,
}

#[cfg(feature = "grid")]
impl<'a> TemplateTracks<'a> {
    fn new(items: &'a [TrackItem<ComputedTrackSize>], used: Used<'a>) -> Self {
        let left = items
            .iter()
            .filter(|i| !matches!(i, TrackItem::Names(_)))
            .count();
        Self {
            items: items.iter(),
            left,
            used,
        }
    }
}

#[cfg(feature = "grid")]
impl<'a> Iterator for TemplateTracks<'a> {
    type Item = taffy::GenericGridTemplateComponent<Ident, Repetition<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        for item in self.items.by_ref() {
            let component = match item {
                TrackItem::Names(_) => continue,
                TrackItem::Size(size) => taffy::GenericGridTemplateComponent::Single(
                    convert::track_size(size, self.used),
                ),
                TrackItem::Repeat(count, items) => {
                    taffy::GenericGridTemplateComponent::Repeat(Repetition {
                        count: *count,
                        items,
                        used: self.used,
                    })
                }
            };
            self.left = self.left.saturating_sub(1);
            return Some(component);
        }
        None
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

#[cfg(feature = "grid")]
impl ExactSizeIterator for TemplateTracks<'_> {}

#[cfg(feature = "grid")]
#[derive(Clone)]
pub struct AutoTracks<'a> {
    tracks: core::slice::Iter<'a, ComputedTrackSize>,
    used: Used<'a>,
}

#[cfg(feature = "grid")]
impl Iterator for AutoTracks<'_> {
    type Item = taffy::TrackSizingFunction;

    fn next(&mut self) -> Option<Self::Item> {
        self.tracks
            .next()
            .map(|t| convert::track_size(t, self.used))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.tracks.size_hint()
    }
}

#[cfg(feature = "grid")]
impl ExactSizeIterator for AutoTracks<'_> {}

#[cfg(feature = "grid")]
impl<T: Deref<Target = ComputedStyle>> taffy::GridContainerStyle for TaffyAcssStyle<'_, T> {
    type Repetition<'a>
        = Repetition<'a>
    where
        Self: 'a;

    type TemplateTrackList<'a>
        = TemplateTracks<'a>
    where
        Self: 'a;

    type AutoTrackList<'a>
        = AutoTracks<'a>
    where
        Self: 'a;

    type TemplateLineNames<'a>
        = LineNames<'a>
    where
        Self: 'a;

    type GridTemplateAreas<'a>
        = Vec<taffy::GridTemplateArea<Ident>>
    where
        Self: 'a;

    #[inline]
    fn grid_template_rows(&self) -> Option<Self::TemplateTrackList<'_>> {
        self.template(false)
            .map(|items| TemplateTracks::new(items, self.used_in(false)))
    }

    #[inline]
    fn grid_template_columns(&self) -> Option<Self::TemplateTrackList<'_>> {
        self.template(true)
            .map(|items| TemplateTracks::new(items, self.used_in(true)))
    }

    #[inline]
    fn grid_auto_rows(&self) -> Self::AutoTrackList<'_> {
        self.auto_tracks(false)
    }

    #[inline]
    fn grid_auto_columns(&self) -> Self::AutoTrackList<'_> {
        self.auto_tracks(true)
    }

    fn grid_template_areas(&self) -> Option<Self::GridTemplateAreas<'_>> {
        match self.template_areas() {
            GridTemplateAreas::None => None,
            areas @ GridTemplateAreas::Rows(_) => {
                let mut areas = convert::grid_template_areas(areas);
                // (what is past a subgrid is at its last line)
                let last = |columns| {
                    let tracks = self.borrowed_in(columns);
                    tracks.map_or(u16::MAX, |tracks| tracks.count.saturating_add(1))
                };
                let (last_column, last_row) = (last(true), last(false));
                for area in &mut areas {
                    area.column_start = area.column_start.min(last_column);
                    area.column_end = area.column_end.min(last_column);
                    area.row_start = area.row_start.min(last_row);
                    area.row_end = area.row_end.min(last_row);
                }
                Some(areas)
            }
        }
    }

    fn grid_template_area_row_count(&self) -> u16 {
        let rows = convert::grid_template_area_counts(self.style.groups.grid_template_areas()).0;
        self.borrowed_in(false)
            .map_or(rows, |tracks| rows.min(tracks.count))
    }

    fn grid_template_area_column_count(&self) -> u16 {
        let columns = convert::grid_template_area_counts(self.style.groups.grid_template_areas()).1;
        self.borrowed_in(true)
            .map_or(columns, |tracks| columns.min(tracks.count))
    }

    fn grid_template_column_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        self.template(true).map(LineNames::new)
    }

    fn grid_template_row_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        self.template(false).map(LineNames::new)
    }

    #[inline]
    fn grid_auto_flow(&self) -> taffy::GridAutoFlow {
        convert::grid_auto_flow(&self.style)
    }

    #[inline]
    fn grid_lanes_direction(&self) -> taffy::GridLanesDirection {
        convert::grid_lanes_direction(*self.style.groups.grid_lanes_direction())
    }

    #[inline]
    fn fit_tolerance(&self) -> taffy::FitTolerance {
        convert::fit_tolerance(&self.style, self.used())
    }

    #[inline]
    fn gap(&self) -> taffy::Size<taffy::LengthPercentage> {
        let g = &self.style.groups;
        taffy::Size {
            width: match self.borrowed_in(true) {
                Some(tracks) => taffy::LengthPercentage::length(tracks.gap),
                None => convert::gap(g.column_gap(), self.used()),
            },
            height: match self.borrowed_in(false) {
                Some(tracks) => taffy::LengthPercentage::length(tracks.gap),
                None => convert::gap(g.row_gap(), self.used()),
            },
        }
    }

    #[inline]
    fn align_content(&self) -> taffy::AlignContent {
        if self.fills().height {
            return taffy::AlignContent::START;
        }
        convert::content_alignment(
            self.content_of_lanes(*self.style.groups.align_content(), true),
            *self.style.groups.display(),
        )
    }

    #[inline]
    fn justify_content(&self) -> taffy::JustifyContent {
        if self.fills().width {
            return taffy::JustifyContent::START;
        }
        match &self.mirror {
            Some(mirror) if mirror.across => {
                let value = convert::used_justify_content(&self.style);
                self.justify_content_of(self.content_of_lanes(value, false))
            }
            _ => self.justify_content_value(),
        }
    }

    #[inline]
    fn align_items(&self) -> taffy::AlignItems {
        convert::default_item_alignment(convert::used_align_items(&self.style), false)
    }

    #[inline]
    fn justify_items(&self) -> taffy::AlignItems {
        self.inline_item_alignment(*self.style.groups.justify_items())
            .unwrap_or(taffy::AlignItems::NORMAL)
    }
}

#[cfg(feature = "grid")]
impl<T: Deref<Target = ComputedStyle>> taffy::GridItemStyle for TaffyAcssStyle<'_, T> {
    #[inline]
    fn grid_row(&self) -> taffy::Line<taffy::GridPlacement<Ident>> {
        self.placement_in(false)
    }

    #[inline]
    fn grid_column(&self) -> taffy::Line<taffy::GridPlacement<Ident>> {
        self.placement_in(true)
    }

    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        if self.content_limits.at_start {
            return Some(taffy::AlignSelf::START);
        }
        if self.part.at[1].is_some() {
            return self.part.at[1];
        }
        if self.part.fills[1] {
            return Some(taffy::AlignSelf::STRETCH);
        }
        if let Some(side) = self.level[1] {
            return Some(side.alignment);
        }
        let block_axis = !self.align_axis_is_inline();
        let value = self.alignment_in_lanes(*self.style.groups.align_self(), block_axis);
        self.self_alignment(value, block_axis)
            .or(self.part.alignment.map(|(_, down)| down))
    }

    #[inline]
    fn justify_self(&self) -> Option<taffy::AlignSelf> {
        if self.part.at[0].is_some() {
            return self.part.at[0];
        }
        if self.part.fills[0] {
            return Some(taffy::AlignSelf::STRETCH);
        }
        if let Some(side) = self.level[0] {
            return Some(side.alignment);
        }
        let block_axis = self.align_axis_is_inline();
        let value = self.alignment_in_lanes(*self.style.groups.justify_self(), block_axis);
        self.self_alignment(value, block_axis)
            .or(self.part.alignment.map(|(across, _)| across))
    }
}

impl<T: Deref<Target = ComputedStyle>> taffy::OofItemStyle for TaffyAcssStyle<'_, T> {
    #[inline]
    fn align_self(&self) -> Option<taffy::AlignSelf> {
        self.oof_self_alignment(
            *self.style.groups.align_self(),
            !self.align_axis_is_inline(),
        )
    }

    #[inline]
    fn justify_self(&self) -> Option<taffy::AlignSelf> {
        self.oof_self_alignment(
            *self.style.groups.justify_self(),
            self.align_axis_is_inline(),
        )
    }

    #[inline]
    fn is_table(&self) -> bool {
        convert::is_table(self.effective_display())
    }

    #[cfg(feature = "grid")]
    #[inline]
    fn grid_row(&self) -> taffy::Line<taffy::GridPlacement<Ident>> {
        self.placement_in(false)
    }

    #[cfg(feature = "grid")]
    #[inline]
    fn grid_column(&self) -> taffy::Line<taffy::GridPlacement<Ident>> {
        self.placement_in(true)
    }
}
