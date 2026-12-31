//! Conversion functions from acss computed values to Taffy equivalents.
//!
//! Every function here mirrors the function of the same name in `stylo_taffy::convert`, so that
//! the two engines feed Taffy the same values for the same style (acss `docs/host-interface.md`,
//! 「阶段 6」). Where acss keeps a value in a different shape than Stylo (alignment keywords as
//! words, `will-change` as property names, grid templates with interleaved line names, grid areas
//! as rows of cells), the conversion derives what Stylo precomputes.

use acss::ComputedStyle;
use acss::properties::keywords;
use acss::properties::{LonghandId, PropertyId};
use acss::values::align::AlignValue;
use acss::values::calc::ComputedLp;
use acss::values::calc_size::{Basis, CalcSize, SizeKeyword};
use acss::values::display::{Display, Inside, Internal, Outside};
use acss::values::effects::ContainFlags;
use acss::values::flex::{FlexBasisOf, FlexWrap, GapOf};
use acss::values::length::{ComputedMargin, Range, SizeOf};
use acss::values::svg::BaselineShiftOf;
use acss::values::ui::WillChange;

use crate::StyleFlags;
use taffy::style_helpers::*;

#[cfg(feature = "grid")]
use acss::values::grid::{
    BreadthOf, ComputedTrackSize, GridLanesDirection, GridLineOf, GridTemplateAreas,
    GridTemplateOf, RepeatCount, TrackItem, TrackSizeOf,
};
#[cfg(feature = "grid")]
use acss::values::misc::FitToleranceOf;

/// The type of `<custom-ident>`s (grid line and area names) handed to Taffy. acss keeps names as
/// `String`, so line names can be lent to Taffy without copying.
pub type Ident = String;

/// The computed size type shared by `width`/`height`, `min-*`, `max-*` and `flex-basis`.
pub type Size = SizeOf<ComputedLp>;

#[inline]
#[cfg(any(feature = "flexbox", feature = "grid"))]
pub(crate) fn saturating_i16(input: i32) -> i16 {
    input.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
#[cfg(any(feature = "flexbox", feature = "grid"))]
pub(crate) fn saturating_u16(input: i64) -> u16 {
    input.clamp(0, i16::MAX as i64) as u16
}

const _CALC_HANDLE_ALIGNMENT: () = assert!(core::mem::align_of::<ComputedLp>() >= 8);

#[inline]
fn calc_handle(val: &ComputedLp) -> taffy::style::CalcHandle {
    taffy::style::CalcHandle::from_ptr(std::ptr::from_ref(val).cast())
}

/// How lengths are used. css-viewport-1 `zoom`: computed lengths are unzoomed (what
/// `getComputedStyle` shows), and their used values are multiplied by the element's effective zoom
/// ([`ComputedStyle::effective_zoom`]) before anything else. A `calc()` is handed to Taffy as a
/// (zoomed) copy kept in [`CalcHandles`], since Taffy's handle has no room for the zoom.
#[derive(Clone, Copy)]
pub struct Used<'z> {
    pub zoom: f32,
    calcs: &'z CalcHandles,
    /// Whether lengths are of a layout already, and not in layout units
    is_exact: bool,
}

impl<'z> Used<'z> {
    pub fn new(style: &ComputedStyle, calcs: &'z CalcHandles) -> Self {
        Used {
            zoom: style.effective_zoom(),
            calcs,
            is_exact: false,
        }
    }

    /// For lengths a layout found
    pub(crate) fn exact(self) -> Self {
        Used {
            zoom: 1.0,
            is_exact: true,
            ..self
        }
    }

    #[inline]
    fn px(self, v: f32) -> f32 {
        if self.is_exact {
            return v;
        }
        in_layout_units(v * self.zoom)
    }

    #[inline]
    fn calc(self, val: &ComputedLp) -> taffy::style::CalcHandle {
        self.calcs.handle(val, self.zoom)
    }
}

/// Every acss `calc()` handle given to Taffy: a copy of the value (zoomed by the element's
/// effective zoom) kept for one layout pass. The owner keeps it alive until the pass is done and
/// clears it before the next one. While blitz still lays out with Stylo too, Taffy's handles are
/// untyped and both kinds can meet in one tree (boxes acss has no style for keep Stylo's), so the
/// addresses of the live copies are registered process-wide and [`is_acss_calc`] tells a resolver
/// which kind a handle is. One copy per source value and zoom.
#[derive(Default)]
pub struct CalcHandles(
    std::cell::RefCell<std::collections::HashMap<(usize, u32), Box<ComputedLp>>>,
);

static LIVE_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn live() -> std::sync::MutexGuard<'static, std::collections::HashSet<usize>> {
    static LIVE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<usize>>> =
        std::sync::OnceLock::new();
    LIVE.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether `ptr` is a handle made by a live [`CalcHandles`]. Without any live copy (every run
/// that lays out from Stylo) it answers without taking the lock.
pub fn is_acss_calc(ptr: *const ()) -> bool {
    LIVE_COUNT.load(std::sync::atomic::Ordering::Acquire) != 0 && live().contains(&(ptr as usize))
}

impl CalcHandles {
    pub fn new() -> Self {
        Self::default()
    }

    fn handle(&self, val: &ComputedLp, zoom: f32) -> taffy::style::CalcHandle {
        self.handle_at(std::ptr::from_ref(val).addr(), val, zoom)
    }

    /// The handle to `val`, which is known by `place`, that of the value in the style
    fn handle_at(&self, place: usize, val: &ComputedLp, zoom: f32) -> taffy::style::CalcHandle {
        let key = (place, zoom.to_bits());
        let mut map = self.0.borrow_mut();
        if let Some(copy) = map.get(&key) {
            return calc_handle(copy);
        }
        let copy = Box::new(if zoom == 1.0 {
            val.clone()
        } else {
            val.zoomed(zoom)
        });
        let ptr = calc_handle(&copy);
        let mut set = live();
        set.insert(ptr.ptr().addr());
        LIVE_COUNT.store(set.len(), std::sync::atomic::Ordering::Release);
        drop(set);
        map.insert(key, copy);
        ptr
    }

    /// A handle Taffy can hold to a value the caller made (a `calc()` the layout code synthesises,
    /// such as a table column's `calc(<percent> + <length>)`); it stays valid while `self` lives
    pub fn keep(&self, val: ComputedLp) -> taffy::style::CalcHandle {
        let copy = Box::new(val);
        let ptr = calc_handle(&copy);
        let mut set = live();
        set.insert(ptr.ptr().addr());
        LIVE_COUNT.store(set.len(), std::sync::atomic::Ordering::Release);
        drop(set);
        self.0
            .borrow_mut()
            .insert((ptr.ptr().addr(), u32::MAX), copy);
        ptr
    }

    /// Drop the copies; call between layout passes (Taffy holds no handle into it then)
    pub fn clear(&mut self) {
        let map = self.0.get_mut();
        let mut live = live();
        for copy in map.values() {
            live.remove(&calc_handle(copy).ptr().addr());
        }
        LIVE_COUNT.store(live.len(), std::sync::atomic::Ordering::Release);
        drop(live);
        map.clear();
    }

    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for CalcHandles {
    fn drop(&mut self) {
        self.clear();
    }
}

/// `value` cut to a whole number of 1/64 CSS px, as every length used in the layout of a browser is
/// (Blink's `LayoutUnit`). Sums of such lengths are exact, so that three boxes of `33.33333333%`
/// fit in their container: floating point makes each a trace larger than a third.
#[inline]
pub fn in_layout_units(value: f32) -> f32 {
    (value * 64.0).trunc() / 64.0
}

/// Set in a handle that is a percentage and not a pointer; no address has this bit
const IS_PERCENT: u64 = 1 << 55;

/// A percentage as a `calc()` for Taffy, which multiplies its own percentages in floating point
#[inline]
fn percent_handle(percent: f32) -> taffy::style::CalcHandle {
    taffy::style::CalcHandle::from_bits(IS_PERCENT | u64::from(percent.to_bits()) << 3)
}

#[inline]
fn percent_in(calc: taffy::style::CalcHandle) -> Option<f32> {
    let bits = calc.to_bits();
    (bits & IS_PERCENT != 0).then(|| f32::from_bits((bits >> 3) as u32))
}

/// The percentage (as Taffy's fraction) that `length` is, unless it is anything else
pub fn percent_of(length: taffy::CompactLength) -> Option<f32> {
    match length.tag() {
        taffy::CompactLength::PERCENT_TAG => Some(length.value()),
        _ if length.is_plain_calc() => percent_in(length.calc_value()).map(|p| p / 100.0),
        _ => None,
    }
}

/// Resolve a `calc()` length-percentage created by [`length_percentage`] (a percentage, or a handle
/// to an acss [`ComputedLp`] inside a live [`ComputedStyle`] or [`CalcHandles`]) against
/// `parent_size`.
pub fn resolve_calc_value(calc: taffy::style::CalcHandle, parent_size: f32) -> f32 {
    in_layout_units(match percent_in(calc) {
        Some(percent) => parent_size * percent / 100.0,
        None => with_calc(calc, |calc| calc.resolve(parent_size)),
    })
}

fn with_calc<T>(calc: taffy::style::CalcHandle, read: impl FnOnce(&ComputedLp) -> T) -> T {
    if let Some(percent) = percent_in(calc) {
        return read(&ComputedLp::Percent(percent));
    }
    // SAFETY: Taffy only hands back handles made by `calc_handle`, which point to a `ComputedLp`
    // owned by a style or a `CalcHandles` that outlives the layout pass reading it
    let calc = unsafe { &*calc.ptr().cast::<ComputedLp>() };
    read(calc)
}

#[inline]
pub fn length_percentage(val: &ComputedLp, used: Used<'_>) -> taffy::LengthPercentage {
    match val {
        ComputedLp::Px(px) => length(used.px(*px)),
        ComputedLp::Percent(p) => taffy::LengthPercentage::calc(percent_handle(*p)),
        ComputedLp::Mixed { .. } | ComputedLp::Tree(..) => {
            taffy::LengthPercentage::calc(used.calc(val))
        }
    }
}

/// `val`, made of `calc` just now: a handle to it goes by where `calc` is, as another value is soon
/// where this one was
fn length_percentage_of(
    calc: &CalcSize,
    val: &ComputedLp,
    used: Used<'_>,
) -> taffy::LengthPercentage {
    match val {
        ComputedLp::Px(_) | ComputedLp::Percent(_) => length_percentage(val, used),
        ComputedLp::Mixed { .. } | ComputedLp::Tree(..) => {
            let place = std::ptr::from_ref(calc).addr();
            taffy::LengthPercentage::calc(used.calcs.handle_at(place, val, used.zoom))
        }
    }
}

/// What a `calc-size()` stands for in layout: its basis (acss `docs/host-interface.md`,
/// 「计算值的类型归谁」): a keyword basis is that keyword and any other basis is `auto`. Taffy cannot
/// resolve the calculation: the host does once it knows what the basis comes to.
fn calc_size_basis(basis: &Basis) -> Option<SizeKeyword> {
    match basis {
        Basis::Keyword(k) => Some(*k),
        Basis::FitContentFn(_) => Some(SizeKeyword::FitContent),
        Basis::Nested(inner) => calc_size_basis(&inner.basis),
        Basis::Sum(_) | Basis::Any => None,
    }
}

fn keyword_dimension(keyword: Option<SizeKeyword>) -> taffy::Dimension {
    match keyword {
        Some(SizeKeyword::MinContent) => taffy::Dimension::min_content(),
        Some(SizeKeyword::MaxContent) => taffy::Dimension::max_content(),
        Some(SizeKeyword::FitContent) => taffy::Dimension::fit_content(),
        Some(SizeKeyword::Stretch) => taffy::Dimension::stretch(),
        Some(SizeKeyword::Content) => taffy::Dimension::content(),
        Some(SizeKeyword::Auto) | None => taffy::Dimension::AUTO,
    }
}

#[inline]
pub fn dimension(val: &Size, used: Used<'_>) -> taffy::Dimension {
    match val {
        SizeOf::Lp(lp) => length_percentage(lp, used).into(),
        SizeOf::Auto | SizeOf::None => taffy::Dimension::AUTO,
        SizeOf::MaxContent => taffy::Dimension::max_content(),
        SizeOf::MinContent => taffy::Dimension::min_content(),
        SizeOf::FitContent => taffy::Dimension::fit_content(),
        SizeOf::FitContentFn(lp) => match lp {
            ComputedLp::Px(px) => taffy::Dimension::fit_content_px(used.px(*px)),
            ComputedLp::Percent(p) => taffy::Dimension::fit_content_calc(percent_handle(*p)),
            ComputedLp::Mixed { .. } | ComputedLp::Tree(..) => {
                taffy::Dimension::fit_content_calc(used.calc(lp))
            }
        },
        SizeOf::Stretch => taffy::Dimension::stretch(),
        SizeOf::CalcSize(calc) => match size_free(calc) {
            Some(lp) => length_percentage_of(calc, &lp, used).into(),
            None => keyword_dimension(calc_size_basis(&calc.basis)),
        },
    }
}

/// acrender: a `calc-size()` whose calculation does not depend on the basis size (an endpoint of
/// an `interpolate-size` animation, `calc-size(any, …)`, a percentage basis) is that length
fn size_free(calc: &CalcSize) -> Option<ComputedLp> {
    calc.size_free()
        .map(|node| ComputedLp::from_node(node).within(Range::NonNegative))
}

/// `min-width`/`min-height`: Taffy supports no sizing keywords here, so they are `auto`, unless the
/// host measured the contents (`ContentLimits`).
#[inline]
pub fn min_size(val: &Size, used: Used<'_>) -> taffy::LengthPercentageAuto {
    match val {
        SizeOf::Lp(lp) => length_percentage(lp, used).into(),
        SizeOf::CalcSize(calc) => match size_free(calc) {
            Some(lp) => length_percentage_of(calc, &lp, used).into(),
            None => taffy::LengthPercentageAuto::AUTO,
        },
        _ => taffy::LengthPercentageAuto::AUTO,
    }
}

/// acrender: the overflow a box lays out with (physical): its computed `overflow-x` and
/// `overflow-y`, or `visible` in both axes for the element whose values the viewport takes instead
/// (CSS Overflow 3 §3.3, [`StyleFlags::VIEWPORT_OVERFLOW`]): that element is no scroll container,
/// establishes no formatting context for it and passes its content's overflow on
#[inline]
pub fn used_overflow(style: &ComputedStyle, flags: StyleFlags) -> taffy::Point<taffy::Overflow> {
    if flags.intersects(StyleFlags::VIEWPORT_OVERFLOW | StyleFlags::IS_SPLIT_INLINE) {
        return taffy::Point {
            x: taffy::Overflow::Visible,
            y: taffy::Overflow::Visible,
        };
    }
    let g = &style.groups;
    taffy::Point {
        x: self::overflow(*g.overflow_x()),
        y: self::overflow(*g.overflow_y()),
    }
}

/// acrender: `min-width` and `min-height` (physical) as a box lays out with them. The element whose
/// overflow the viewport takes ([`StyleFlags::VIEWPORT_OVERFLOW`]) lays out as `overflow: visible`,
/// but its `auto` minimum in an axis whose computed overflow scrolls stays a scroll container's
/// automatic minimum size, zero: Chrome's flex and grid layout read an item's computed overflow
/// for it (Chrome 159: `html { display: flex; flex-direction: column; height: 100% }
/// body { flex: 1 1 0; overflow-x: hidden }` keeps the body 600px tall in a 600px viewport, with
/// 2090px of content, which the viewport scrolls).
pub fn used_min_size(
    style: &ComputedStyle,
    used: Used<'_>,
    flags: StyleFlags,
) -> taffy::Size<taffy::LengthPercentageAuto> {
    let g = &style.groups;
    let viewport = flags.contains(StyleFlags::VIEWPORT_OVERFLOW);
    let min = |value: &Size, overflow: keywords::Overflow| match value {
        SizeOf::Auto if viewport && self::overflow(overflow).is_scroll_container() => {
            taffy::LengthPercentageAuto::length(0.0)
        }
        _ => self::min_size(value, used),
    };
    taffy::Size {
        width: min(g.min_width(), *g.overflow_x()),
        height: min(g.min_height(), *g.overflow_y()),
    }
}

/// `max-width`/`max-height`: `none` and the sizing keywords are no limit (`auto` in Taffy).
#[inline]
pub fn max_size(val: &Size, used: Used<'_>) -> taffy::LengthPercentageAuto {
    min_size(val, used)
}

#[inline]
pub fn margin(val: &ComputedMargin, used: Used<'_>) -> taffy::LengthPercentageAuto {
    match val {
        ComputedMargin::Auto => taffy::LengthPercentageAuto::AUTO,
        ComputedMargin::Lp(lp) => length_percentage(lp, used).into(),
    }
}

/// `top`/`right`/`bottom`/`left` have the same computed type as margins.
#[inline]
pub fn inset(val: &ComputedMargin, used: Used<'_>) -> taffy::LengthPercentageAuto {
    margin(val, used)
}

#[inline]
pub fn border(width: f32, style: keywords::BorderStyle, used: Used<'_>) -> taffy::LengthPercentage {
    if matches!(
        style,
        keywords::BorderStyle::None | keywords::BorderStyle::Hidden
    ) {
        return zero();
    }
    length(used.px(width))
}

/// Whether the box is a block container laid out by flow layout (Stylo: `display.inside()` is
/// flow, flow-root or table-cell; a table caption's inside is flow).
#[inline]
fn is_block_container(display: Display) -> bool {
    matches!(
        display,
        Display::Pair {
            inside: Inside::Flow | Inside::FlowRoot,
            ..
        } | Display::Internal(Internal::TableCell | Internal::TableCaption)
    )
}

#[inline]
pub fn button_input_display(input: Display) -> Display {
    match input {
        Display::None | Display::Contents => input,
        Display::Pair {
            outside: Outside::Inline,
            ..
        } => Display::Pair {
            outside: Outside::Inline,
            inside: Inside::FlowRoot,
            list_item: false,
        },
        _ => Display::BLOCK,
    }
}

#[inline]
pub fn is_block(input: Display) -> bool {
    self::display(input) == taffy::Display::Block
}

#[inline]
pub fn is_table(input: Display) -> bool {
    matches!(
        input,
        Display::Pair {
            inside: Inside::Table,
            ..
        }
    )
}

#[inline]
pub fn display(input: Display) -> taffy::Display {
    match input {
        Display::None | Display::Contents => taffy::Display::None,
        #[cfg(feature = "flexbox")]
        Display::Pair {
            inside: Inside::Flex,
            ..
        } => taffy::Display::Flex,
        #[cfg(feature = "grid")]
        Display::Pair {
            inside: Inside::Grid,
            ..
        } => taffy::Display::Grid,
        #[cfg(feature = "grid")]
        Display::Pair {
            inside: Inside::GridLanes,
            ..
        } => taffy::Display::GridLanes,
        #[cfg(feature = "flexbox")]
        Display::Pair {
            inside: Inside::WebkitBox,
            ..
        } => taffy::Display::Flex,
        #[cfg(feature = "block")]
        Display::Pair {
            inside: Inside::Flow,
            ..
        } => taffy::Display::Block,
        #[cfg(feature = "block")]
        Display::Pair {
            inside: Inside::FlowRoot | Inside::Math,
            ..
        } => taffy::Display::FlowRoot,
        #[cfg(feature = "block")]
        Display::Internal(Internal::TableCell) => taffy::Display::Block,
        // It is a formatting context of its own, whose margins are too (css-tables-3 §2.1)
        #[cfg(feature = "block")]
        Display::Internal(Internal::TableCaption) => taffy::Display::FlowRoot,
        #[cfg(feature = "grid")]
        Display::Pair {
            inside: Inside::Table,
            ..
        } => taffy::Display::Grid,
        _ => taffy::Display::DEFAULT,
    }
}

#[inline]
pub fn box_generation_mode(input: Display) -> taffy::BoxGenerationMode {
    match input {
        Display::None => taffy::BoxGenerationMode::None,
        _ => taffy::BoxGenerationMode::Normal,
    }
}

#[inline]
pub fn box_sizing(input: keywords::BoxSizing) -> taffy::BoxSizing {
    match input {
        keywords::BoxSizing::BorderBox => taffy::BoxSizing::BorderBox,
        keywords::BoxSizing::ContentBox => taffy::BoxSizing::ContentBox,
    }
}

/// The inset properties as a Taffy `Rect`. Insets have no effect on `position: static` boxes, so
/// they are `auto` in that case.
pub fn inset_rect(
    style: &ComputedStyle,
    used: Used<'_>,
) -> taffy::Rect<taffy::LengthPercentageAuto> {
    let g = &style.groups;
    if *g.position() == keywords::Position::Static {
        return taffy::Rect::auto();
    }
    taffy::Rect {
        left: inset(g.left(), used),
        right: inset(g.right(), used),
        top: inset(g.top(), used),
        bottom: inset(g.bottom(), used),
    }
}

pub fn position(input: keywords::Position) -> taffy::Position {
    match input {
        keywords::Position::Static => taffy::Position::Static,
        keywords::Position::Relative => taffy::Position::Relative,
        keywords::Position::Absolute => taffy::Position::Absolute,
        keywords::Position::Fixed => taffy::Position::Fixed,
        keywords::Position::Sticky => taffy::Position::Sticky,
    }
}

/// Whether a style establishes a containing block for `position: fixed` (and therefore also
/// `position: absolute`) descendants, independently of its `position` value (acss decides:
/// a change of it is also relayout in acss's change list).
pub fn establishes_fixed_containing_block(style: &ComputedStyle) -> bool {
    style.establishes_fixed_containing_block()
}

/// Whether a style establishes a containing block for `position: absolute` descendants even when
/// it is not positioned (`will-change: position`).
pub fn establishes_absolute_containing_block(style: &ComputedStyle) -> bool {
    style.establishes_absolute_containing_block()
}

/// Which out-of-flow positions a style establishes a containing block for.
pub fn containing_block_claims(style: &ComputedStyle) -> taffy::ContainingBlockClaims {
    let is_positioned = *style.groups.position() != keywords::Position::Static;
    let fixed = establishes_fixed_containing_block(style);
    taffy::ContainingBlockClaims {
        absolute: is_positioned || fixed || establishes_absolute_containing_block(style),
        fixed,
    }
}

/// [`containing_block_claims`] for a non-atomic inline box, to which transforms and containment
/// do not apply.
pub fn inline_containing_block_claims(style: &ComputedStyle) -> taffy::ContainingBlockClaims {
    let g = &style.groups;
    let filter_like = names_filter(g.will_change());
    let fixed = !g.filter().0.is_empty() || !g.backdrop_filter().0.is_empty() || filter_like;
    taffy::ContainingBlockClaims {
        absolute: *g.position() != keywords::Position::Static
            || fixed
            || establishes_absolute_containing_block(style),
        fixed,
    }
}

fn names_filter(will_change: &WillChange) -> bool {
    let WillChange::Features(names) = will_change else {
        return false;
    };
    names.iter().any(|name| {
        matches!(
            PropertyId::parse(name),
            Some(PropertyId::Longhand(
                LonghandId::Filter | LonghandId::BackdropFilter
            ))
        )
    })
}

#[inline]
pub fn overflow(input: keywords::Overflow) -> taffy::Overflow {
    match input {
        keywords::Overflow::Visible => taffy::Overflow::Visible,
        keywords::Overflow::Clip => taffy::Overflow::Clip,
        keywords::Overflow::Hidden => taffy::Overflow::Hidden,
        keywords::Overflow::Scroll => taffy::Overflow::Scroll,
        keywords::Overflow::Auto => taffy::Overflow::Scroll,
    }
}

#[inline]
pub fn contain(input: ContainFlags, display: Display) -> taffy::Contain {
    if matches!(
        display,
        Display::Pair {
            outside: Outside::Inline,
            inside: Inside::Flow,
            ..
        }
    ) {
        return taffy::Contain::NONE;
    }
    let mut result = taffy::Contain::NONE;
    if input.layout {
        result |= taffy::Contain::LAYOUT;
    }
    if input.paint {
        result |= taffy::Contain::PAINT;
    }
    result
}

#[inline]
pub fn direction(input: keywords::Direction) -> taffy::Direction {
    match input {
        keywords::Direction::Ltr => taffy::Direction::Ltr,
        keywords::Direction::Rtl => taffy::Direction::Rtl,
    }
}

/// A degenerate ratio (either side zero) behaves as `auto` (css-sizing-4).
#[inline]
pub fn aspect_ratio(input: &acss::values::flex::AspectRatioOf<f32>) -> Option<f32> {
    match input.ratio {
        Some((w, h)) if w != 0.0 && h != 0.0 => Some(w / h),
        _ => None,
    }
}

#[inline]
fn is_safe(value: AlignValue) -> bool {
    value.overflow == Some("safe")
}

#[inline]
fn is_unsafe(value: AlignValue) -> bool {
    value.overflow == Some("unsafe")
}

/// Convert `align-content`/`justify-content` for a container with the given `display`. In a block
/// container positional keywords default to `safe`, opted out of by an explicit `unsafe`.
#[inline]
pub fn content_alignment(input: AlignValue, display: Display) -> taffy::AlignContent {
    // (it applies to block containers, flex and grid containers alone)
    if display == Display::Internal(Internal::RubyText) {
        return taffy::AlignContent::NORMAL;
    }
    let mut align = match input.value {
        "normal" | "auto" => return taffy::AlignContent::NORMAL,
        "start" | "left" => taffy::AlignContent::START,
        "end" | "right" => taffy::AlignContent::END,
        "flow-start" => taffy::AlignContent::FLEX_START,
        "flow-end" => taffy::AlignContent::FLEX_END,
        "stretch" => taffy::AlignContent::STRETCH,
        "center" => taffy::AlignContent::CENTER,
        "space-between" => taffy::AlignContent::SPACE_BETWEEN,
        "space-around" => taffy::AlignContent::SPACE_AROUND,
        "space-evenly" => taffy::AlignContent::SPACE_EVENLY,
        "baseline" => taffy::AlignContent::START,
        "last baseline" => taffy::AlignContent::END,
        _ => return taffy::AlignContent::NORMAL,
    };
    if is_safe(input) || (is_block_container(display) && !is_unsafe(input)) {
        align.safety = taffy::AlignmentSafety::Safe;
    }
    align
}

/// The `align-content` a table cell's `vertical-align` is equivalent to when its own
/// `align-content` is `normal`: `top`, `middle` and `bottom` behave as `safe start`, `safe center`
/// and `safe end`.
#[cfg(feature = "block")]
#[inline]
pub fn table_cell_vertical_align(style: &ComputedStyle) -> Option<taffy::AlignContent> {
    let g = &style.groups;
    let mut align = match (g.alignment_baseline(), g.baseline_shift()) {
        (_, BaselineShiftOf::Top) => taffy::AlignContent::START,
        (_, BaselineShiftOf::Bottom) => taffy::AlignContent::END,
        (keywords::AlignmentBaseline::Middle, _) => taffy::AlignContent::CENTER,
        _ => return None,
    };
    align.safety = taffy::AlignmentSafety::Safe;
    Some(align)
}

/// `side` and `px` more (a `calc()` of more than a length and a percentage stays as it is)
#[cfg(feature = "block")]
pub fn with_length(
    side: taffy::LengthPercentage,
    px: f32,
    calcs: &crate::CalcHandles,
) -> taffy::LengthPercentage {
    let raw = side.into_raw();
    let (own, percent) = match raw.tag() {
        _ if px == 0.0 => return side,
        taffy::CompactLength::LENGTH_TAG => {
            return taffy::LengthPercentage::length(raw.value() + px);
        }
        _ if raw.is_plain_calc() => {
            let parts = with_calc(raw.calc_value(), |calc| match calc {
                ComputedLp::Mixed { px, percent, .. } => Some((*px, *percent)),
                ComputedLp::Percent(percent) => Some((0.0, *percent)),
                _ => None,
            });
            let Some(parts) = parts else {
                return side;
            };
            parts
        }
        _ => return side,
    };
    let value = ComputedLp::Mixed {
        px: own + px,
        percent,
        range: acss::values::length::Range::NonNegative,
    };
    let calc = taffy::CompactLength::calc(calcs.keep(value));
    // SAFETY: the pointer targets the heap allocation owned by `calcs`, which lives as long as the
    // styles handed to Taffy with it
    unsafe { taffy::LengthPercentage::from_raw(calc) }
}

/// `length` with `px` taken off, unless it is a keyword or a `calc()`
fn less(raw: taffy::CompactLength, px: f32, calcs: &crate::CalcHandles) -> taffy::CompactLength {
    match raw.tag() {
        taffy::CompactLength::LENGTH_TAG => {
            taffy::CompactLength::length((raw.value() - px).max(0.0))
        }
        _ => match percent_of(raw) {
            Some(percent) => {
                let value = ComputedLp::Mixed {
                    px: -px,
                    percent: percent * 100.0,
                    range: acss::values::length::Range::NonNegative,
                };
                taffy::CompactLength::calc(calcs.keep(value))
            }
            None => raw,
        },
    }
}

pub(crate) fn dimension_less(
    of: taffy::Dimension,
    px: f32,
    calcs: &crate::CalcHandles,
) -> taffy::Dimension {
    // SAFETY: as in `with_length`; any other value is the one that was there
    unsafe { taffy::Dimension::from_raw(less(of.into_raw(), px, calcs)) }
}

pub(crate) fn limit_less(
    of: taffy::LengthPercentageAuto,
    px: f32,
    calcs: &crate::CalcHandles,
) -> taffy::LengthPercentageAuto {
    // SAFETY: as in `with_length`; any other value is the one that was there
    unsafe { taffy::LengthPercentageAuto::from_raw(less(of.into_raw(), px, calcs)) }
}

/// Convert `justify-content`, resolving `left`/`right` against the flex main axis and the text
/// direction; they behave as `start` when the main axis is not the inline axis.
#[cfg(feature = "flexbox")]
#[inline]
pub fn justify_content(
    input: AlignValue,
    flex_direction: keywords::FlexDirection,
    direction: keywords::Direction,
    display: Display,
) -> taffy::AlignContent {
    let is_row = matches!(
        flex_direction,
        keywords::FlexDirection::Row | keywords::FlexDirection::RowReverse
    );
    let is_rtl = direction == keywords::Direction::Rtl;
    justify_content_in(input, is_row.then_some(is_rtl), display)
}

/// Convert `justify-content`. `left_is_end` is how `left` resolves when the main axis is parallel
/// to the left/right axis; `None` makes `left`/`right` behave as `start`.
#[inline]
pub fn justify_content_in(
    input: AlignValue,
    left_is_end: Option<bool>,
    display: Display,
) -> taffy::AlignContent {
    let is_right = match input.value {
        "left" => false,
        "right" => true,
        _ => return content_alignment(input, display),
    };
    let mut align = match left_is_end {
        Some(left_is_end) if is_right != left_is_end => taffy::AlignContent::END,
        _ => taffy::AlignContent::START,
    };
    if is_safe(input) {
        align.safety = taffy::AlignmentSafety::Safe;
    }
    align
}

#[inline]
fn with_safety(mut align: taffy::AlignItems, input: AlignValue) -> taffy::AlignItems {
    if is_safe(input) {
        align.safety = taffy::AlignmentSafety::Safe;
    } else if is_unsafe(input) {
        align.safety = taffy::AlignmentSafety::Unsafe;
    }
    align
}

/// Convert item alignment (`align-items`/`align-self`/`justify-items`/`justify-self`), resolving
/// `left`/`right` against `is_horiz_rtl`. `auto` is `None`; `legacy` keywords are their side.
#[inline]
pub fn item_alignment(input: AlignValue, is_horiz_rtl: bool) -> Option<taffy::AlignItems> {
    let align = match input.value {
        "auto" => return None,
        "normal" | "legacy" => return Some(taffy::AlignItems::NORMAL),
        "stretch" => taffy::AlignItems::STRETCH,
        "flow-start" => taffy::AlignItems::FLEX_START,
        "flow-end" => taffy::AlignItems::FLEX_END,
        "self-start" => taffy::AlignItems::SELF_START,
        "self-end" => taffy::AlignItems::SELF_END,
        "start" => taffy::AlignItems::START,
        "end" => taffy::AlignItems::END,
        "left" | "legacy left" if is_horiz_rtl => taffy::AlignItems::END,
        "left" | "legacy left" => taffy::AlignItems::START,
        "right" | "legacy right" if is_horiz_rtl => taffy::AlignItems::START,
        "right" | "legacy right" => taffy::AlignItems::END,
        "center" | "legacy center" | "anchor-center" => taffy::AlignItems::CENTER,
        "baseline" => taffy::AlignItems::BASELINE,
        "last baseline" => taffy::AlignItems::END,
        _ => return None,
    };
    Some(with_safety(align, input))
}

/// Convert `align-self`/`justify-self` of an absolutely positioned box: `left`/`right` behave as
/// `start` in the block axis and as the box's own `self-start`/`self-end` in the inline axis.
#[inline]
pub fn oof_item_alignment(
    input: AlignValue,
    is_inline_axis: bool,
    is_item_rtl: bool,
) -> Option<taffy::AlignItems> {
    let align = match input.value {
        "left" | "right" | "legacy left" | "legacy right" if !is_inline_axis => {
            taffy::AlignItems::START
        }
        "left" | "legacy left" if is_item_rtl => taffy::AlignItems::SELF_END,
        "left" | "legacy left" => taffy::AlignItems::SELF_START,
        "right" | "legacy right" if is_item_rtl => taffy::AlignItems::SELF_START,
        "right" | "legacy right" => taffy::AlignItems::SELF_END,
        _ => return item_alignment(input, is_item_rtl),
    };
    Some(with_safety(align, input))
}

/// Convert a container's `align-items`/`justify-items`; `auto` is not valid there and acts as
/// `normal`.
#[inline]
pub fn default_item_alignment(input: AlignValue, is_horiz_rtl: bool) -> taffy::AlignItems {
    item_alignment(input, is_horiz_rtl).unwrap_or(taffy::AlignItems::NORMAL)
}

/// `row-gap`/`column-gap`: `normal` is 0 for flex and grid containers.
#[inline]
pub fn gap(input: &GapOf<ComputedLp>, used: Used<'_>) -> taffy::LengthPercentage {
    match input {
        GapOf::Normal => taffy::LengthPercentage::ZERO,
        GapOf::Lp(lp) => length_percentage(lp, used),
    }
}

/// The same with percentages of zero
#[inline]
pub fn gap_of_nothing(input: &GapOf<ComputedLp>, used: Used<'_>) -> taffy::LengthPercentage {
    match input {
        GapOf::Normal => taffy::LengthPercentage::ZERO,
        GapOf::Lp(lp) => length_of_nothing(lp, used),
    }
}

/// A padding with percentages of zero
#[inline]
pub fn length_of_nothing(lp: &ComputedLp, used: Used<'_>) -> taffy::LengthPercentage {
    length(used.px(lp.resolve(0.0)).max(0.0))
}

/// A margin with percentages of zero
#[inline]
pub fn margin_of_nothing(val: &ComputedMargin, used: Used<'_>) -> taffy::LengthPercentageAuto {
    match val {
        ComputedMargin::Auto => taffy::LengthPercentageAuto::AUTO,
        ComputedMargin::Lp(lp) => taffy::LengthPercentageAuto::length(used.px(lp.resolve(0.0))),
    }
}

#[inline]
#[cfg(feature = "block")]
pub(crate) fn text_align(input: keywords::TextAlign) -> taffy::TextAlign {
    match input {
        keywords::TextAlign::WebkitLeft => taffy::TextAlign::LegacyLeft,
        keywords::TextAlign::WebkitRight => taffy::TextAlign::LegacyRight,
        keywords::TextAlign::WebkitCenter => taffy::TextAlign::LegacyCenter,
        _ => taffy::TextAlign::Auto,
    }
}

#[inline]
#[cfg(feature = "flexbox")]
pub fn flex_basis(input: &FlexBasisOf<Size>, used: Used<'_>) -> taffy::Dimension {
    match input {
        FlexBasisOf::Content => taffy::Dimension::content(),
        FlexBasisOf::Size(size) => dimension(size, used),
    }
}

/// Whether the box is a legacy flex container (`display: -webkit-box`), which Chrome lays out as
/// flexbox, with the `-webkit-box-*` properties for those of flexbox
#[inline]
pub fn is_legacy_box(style: &ComputedStyle) -> bool {
    let display = *style.groups.display();
    matches!(
        display,
        Display::Pair {
            inside: Inside::WebkitBox,
            ..
        }
    )
}

/// The direction a flex container lays its items out in: `flex-direction`, or that of a legacy box
#[inline]
pub fn used_flex_direction(style: &ComputedStyle) -> keywords::FlexDirection {
    use keywords::{WebkitBoxDirection, WebkitBoxOrient};
    let g = &style.groups;
    if !is_legacy_box(style) {
        return *g.flex_direction();
    }
    let is_column = matches!(
        g._webkit_box_orient(),
        WebkitBoxOrient::Vertical | WebkitBoxOrient::BlockAxis
    );
    match (is_column, g._webkit_box_direction()) {
        (true, WebkitBoxDirection::Normal) => keywords::FlexDirection::Column,
        (true, WebkitBoxDirection::Reverse) => keywords::FlexDirection::ColumnReverse,
        (false, WebkitBoxDirection::Normal) => keywords::FlexDirection::Row,
        (false, WebkitBoxDirection::Reverse) => keywords::FlexDirection::RowReverse,
    }
}

/// `justify-content` of a container, or what that of a legacy box is
#[inline]
pub fn used_justify_content(style: &ComputedStyle) -> AlignValue {
    use keywords::WebkitBoxPack;
    let g = &style.groups;
    if !is_legacy_box(style) {
        return *g.justify_content();
    }
    let value = match g._webkit_box_pack() {
        WebkitBoxPack::Start => "flow-start",
        WebkitBoxPack::Center => "center",
        WebkitBoxPack::End => "flow-end",
        WebkitBoxPack::Justify => "space-between",
    };
    AlignValue {
        overflow: None,
        value,
    }
}

/// `align-items` of a container, or what that of a legacy box is
#[inline]
pub fn used_align_items(style: &ComputedStyle) -> AlignValue {
    use keywords::WebkitBoxAlign;
    let g = &style.groups;
    if !is_legacy_box(style) {
        return *g.align_items();
    }
    let value = match g._webkit_box_align() {
        WebkitBoxAlign::Stretch => "stretch",
        WebkitBoxAlign::Start => "flow-start",
        WebkitBoxAlign::Center => "center",
        WebkitBoxAlign::End => "flow-end",
        WebkitBoxAlign::Baseline => "baseline",
    };
    AlignValue {
        overflow: None,
        value,
    }
}

/// `flex-wrap` of a container: a legacy box has one line
#[inline]
#[cfg(feature = "flexbox")]
pub fn used_flex_wrap(style: &ComputedStyle) -> taffy::FlexWrap {
    match is_legacy_box(style) {
        true => taffy::FlexWrap::NoWrap,
        false => flex_wrap(*style.groups.flex_wrap()),
    }
}

#[inline]
#[cfg(feature = "flexbox")]
pub fn flex_direction(input: keywords::FlexDirection) -> taffy::FlexDirection {
    match input {
        keywords::FlexDirection::Row => taffy::FlexDirection::Row,
        keywords::FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
        keywords::FlexDirection::Column => taffy::FlexDirection::Column,
        keywords::FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
    }
}

/// `flex-wrap`: `wrap` is `Some(false)`, `wrap-reverse` is `Some(true)`.
#[inline]
#[cfg(feature = "flexbox")]
pub fn flex_wrap(input: FlexWrap) -> taffy::FlexWrap {
    match (input.balance, input.wrap) {
        (true, Some(true)) => taffy::FlexWrap::BalanceReverse,
        (true, _) => taffy::FlexWrap::Balance,
        (false, Some(true)) => taffy::FlexWrap::WrapReverse,
        (false, Some(false)) => taffy::FlexWrap::Wrap,
        (false, None) => taffy::FlexWrap::NoWrap,
    }
}

#[inline]
#[cfg(feature = "flexbox")]
pub fn flex_line_count(input: i32) -> u16 {
    saturating_u16(input as i64).max(1)
}

/// `float`: `inline-start`/`inline-end` map to left/right like Stylo's conversion does.
#[inline]
#[cfg(feature = "floats")]
pub fn float(input: keywords::Float) -> taffy::Float {
    match input {
        keywords::Float::Left | keywords::Float::InlineStart => taffy::Float::Left,
        keywords::Float::Right | keywords::Float::InlineEnd => taffy::Float::Right,
        keywords::Float::None => taffy::Float::None,
    }
}

#[inline]
#[cfg(feature = "floats")]
pub fn clear(input: keywords::Clear) -> taffy::Clear {
    match input {
        keywords::Clear::Left | keywords::Clear::InlineStart => taffy::Clear::Left,
        keywords::Clear::Right | keywords::Clear::InlineEnd => taffy::Clear::Right,
        keywords::Clear::Both => taffy::Clear::Both,
        keywords::Clear::None => taffy::Clear::None,
    }
}

// CSS Grid styles
// ===============

/// Which way items without a place are placed, and whether they go back to fill holes: that is what
/// `grid-lanes-pack` says in `display: grid-lanes`, and `grid-auto-flow` in a grid
#[inline]
#[cfg(feature = "grid")]
pub fn grid_auto_flow(style: &ComputedStyle) -> taffy::GridAutoFlow {
    let g = &style.groups;
    let flow = *g.grid_auto_flow();
    let is_lanes = matches!(
        g.display(),
        Display::Pair {
            inside: Inside::GridLanes,
            ..
        }
    );
    let dense = match is_lanes {
        true => *g.grid_lanes_pack() == keywords::GridLanesPack::Dense,
        false => flow.dense,
    };
    match (flow.column, dense) {
        (false, false) => taffy::GridAutoFlow::Row,
        (false, true) => taffy::GridAutoFlow::RowDense,
        (true, false) => taffy::GridAutoFlow::Column,
        (true, true) => taffy::GridAutoFlow::ColumnDense,
    }
}

/// Which way the tracks of `display: grid-lanes` run (Taffy has no reversed ones)
#[inline]
#[cfg(feature = "grid")]
pub fn grid_lanes_direction(input: GridLanesDirection) -> taffy::GridLanesDirection {
    match input {
        GridLanesDirection::Normal => taffy::GridLanesDirection::Normal,
        GridLanesDirection::Along { column: false, .. } => taffy::GridLanesDirection::Row,
        GridLanesDirection::Along { column: true, .. } => taffy::GridLanesDirection::Column,
    }
}

/// `fit-tolerance`; `normal` is an em (css-grid-3 §4.3)
#[inline]
#[cfg(feature = "grid")]
pub fn fit_tolerance(style: &ComputedStyle, used: Used<'_>) -> taffy::FitTolerance {
    let g = &style.groups;
    match g.fit_tolerance() {
        FitToleranceOf::Normal => taffy::FitTolerance::length(g.font_size().px * used.zoom),
        FitToleranceOf::Infinite => taffy::FitTolerance::INFINITE,
        FitToleranceOf::Lp(lp) => taffy::FitTolerance(length_percentage(lp, used)),
    }
}

/// A grid line. `span <name>` without a count is `NamedSpan(name, 0)`, Taffy's (and Stylo's) form.
#[inline]
#[cfg(feature = "grid")]
pub fn grid_line(input: &GridLineOf<i32>) -> taffy::GridPlacement<Ident> {
    match input {
        GridLineOf::Auto => taffy::GridPlacement::Auto,
        GridLineOf::Line {
            span: true,
            number,
            name: Some(name),
        } => taffy::GridPlacement::NamedSpan(
            name.clone(),
            saturating_u16(number.unwrap_or(0) as i64),
        ),
        GridLineOf::Line {
            span: true,
            number,
            name: None,
        } => taffy::GridPlacement::Span(saturating_u16(number.unwrap_or(1) as i64)),
        GridLineOf::Line {
            span: false,
            number,
            name: Some(name),
        } => taffy::GridPlacement::NamedLine(name.clone(), saturating_i16(number.unwrap_or(0))),
        GridLineOf::Line {
            span: false,
            number: Some(n),
            name: None,
        } if *n != 0 => line(saturating_i16(*n)),
        GridLineOf::Line { span: false, .. } => taffy::GridPlacement::Auto,
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn track_repeat(input: RepeatCount) -> taffy::RepetitionCount {
    match input {
        RepeatCount::Times(n) => taffy::RepetitionCount::Count(saturating_u16(n as i64)),
        RepeatCount::AutoFill => taffy::RepetitionCount::AutoFill,
        RepeatCount::AutoFit => taffy::RepetitionCount::AutoFit,
    }
}

#[cfg(feature = "grid")]
type Breadth = BreadthOf<ComputedLp, f32>;

#[inline]
#[cfg(feature = "grid")]
pub fn track_size(input: &ComputedTrackSize, used: Used<'_>) -> taffy::TrackSizingFunction {
    match input {
        TrackSizeOf::Breadth(breadth) => taffy::MinMax {
            min: min_track(breadth, used),
            max: max_track(breadth, used),
        },
        TrackSizeOf::MinMax(min, max) => taffy::MinMax {
            min: min_track(min, used),
            max: max_track(max, used),
        },
        TrackSizeOf::FitContent(limit) => taffy::MinMax {
            min: taffy::MinTrackSizingFunction::AUTO,
            max: taffy::MaxTrackSizingFunction::fit_content(length_percentage(limit, used)),
        },
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn min_track(input: &Breadth, used: Used<'_>) -> taffy::MinTrackSizingFunction {
    match input {
        BreadthOf::Length(lp) => taffy::MinTrackSizingFunction::from(length_percentage(lp, used)),
        BreadthOf::Flex(_) | BreadthOf::Auto => taffy::MinTrackSizingFunction::AUTO,
        BreadthOf::MinContent => taffy::MinTrackSizingFunction::MIN_CONTENT,
        BreadthOf::MaxContent => taffy::MinTrackSizingFunction::MAX_CONTENT,
    }
}

#[inline]
#[cfg(feature = "grid")]
pub fn max_track(input: &Breadth, used: Used<'_>) -> taffy::MaxTrackSizingFunction {
    match input {
        BreadthOf::Length(lp) => taffy::MaxTrackSizingFunction::from(length_percentage(lp, used)),
        BreadthOf::Flex(fr) => taffy::MaxTrackSizingFunction::from_fr(*fr),
        BreadthOf::Auto => taffy::MaxTrackSizingFunction::AUTO,
        BreadthOf::MinContent => taffy::MaxTrackSizingFunction::MIN_CONTENT,
        BreadthOf::MaxContent => taffy::MaxTrackSizingFunction::MAX_CONTENT,
    }
}

/// The tracks of `grid-auto-rows`/`grid-auto-columns`. Stylo's initial value is an empty list and
/// acss's is `[auto]`; Taffy treats an empty list as repeating `auto`, so a lone `auto` is handed
/// over as the empty list.
#[inline]
#[cfg(feature = "grid")]
pub fn auto_tracks(input: &[ComputedTrackSize]) -> &[ComputedTrackSize] {
    match input {
        [TrackSizeOf::Breadth(BreadthOf::Auto)] => &[],
        tracks => tracks,
    }
}

/// The track items of a `grid-template-*` value; `none` and `subgrid` (not supported by Taffy)
/// have none.
#[inline]
#[cfg(feature = "grid")]
pub fn template_items(
    input: &GridTemplateOf<ComputedTrackSize>,
) -> Option<&[TrackItem<ComputedTrackSize>]> {
    match input {
        GridTemplateOf::Tracks(items) => Some(items),
        GridTemplateOf::None | GridTemplateOf::Subgrid(_) => None,
    }
}

/// The line names of a track list, one set per line (tracks + 1), like Stylo's `line_names`:
/// acss keeps a `[names]` item only where one was written.
#[cfg(feature = "grid")]
pub fn line_names(items: &[TrackItem<ComputedTrackSize>]) -> Vec<Vec<Ident>> {
    crate::wrapper::LineNames::new(items)
        .map(|set| set.cloned().collect())
        .collect()
}

#[cfg(feature = "grid")]
pub fn grid_template_tracks(
    input: &GridTemplateOf<ComputedTrackSize>,
    used: Used<'_>,
) -> Vec<taffy::GridTemplateComponent<Ident>> {
    let Some(items) = template_items(input) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| match item {
            TrackItem::Names(_) => None,
            TrackItem::Size(size) => {
                Some(taffy::GridTemplateComponent::Single(track_size(size, used)))
            }
            TrackItem::Repeat(count, inner) => Some(taffy::GridTemplateComponent::Repeat(
                taffy::GridTemplateRepetition {
                    count: track_repeat(*count),
                    tracks: crate::wrapper::Tracks::new(inner, used).collect(),
                    line_names: line_names(inner),
                },
            )),
        })
        .collect()
}

/// The named areas of `grid-template-areas` (acss keeps the rows of cells; Stylo precomputes the
/// areas). Lines are 1-based; areas come in order of first appearance, row by row.
#[cfg(feature = "grid")]
pub fn grid_template_areas(input: &GridTemplateAreas) -> Vec<taffy::GridTemplateArea<Ident>> {
    let GridTemplateAreas::Rows(rows) = input else {
        return Vec::new();
    };
    let mut areas: Vec<taffy::GridTemplateArea<Ident>> = Vec::new();
    for (y, row) in rows.iter().enumerate() {
        for (x, cell) in row.iter().enumerate() {
            let Some(name) = cell else { continue };
            let (row_line, column_line) =
                (saturating_u16(y as i64 + 1), saturating_u16(x as i64 + 1));
            match areas.iter_mut().find(|a| &a.name == name) {
                Some(area) => {
                    area.row_start = area.row_start.min(row_line);
                    area.row_end = area.row_end.max(row_line.saturating_add(1));
                    area.column_start = area.column_start.min(column_line);
                    area.column_end = area.column_end.max(column_line.saturating_add(1));
                }
                None => areas.push(taffy::GridTemplateArea {
                    name: name.clone(),
                    row_start: row_line,
                    row_end: row_line.saturating_add(1),
                    column_start: column_line,
                    column_end: column_line.saturating_add(1),
                }),
            }
        }
    }
    areas
}

/// `(rows, columns)` of `grid-template-areas`.
#[cfg(feature = "grid")]
pub fn grid_template_area_counts(input: &GridTemplateAreas) -> (u16, u16) {
    match input {
        GridTemplateAreas::Rows(rows) => (
            saturating_u16(rows.len() as i64),
            saturating_u16(rows.first().map_or(0, Vec::len) as i64),
        ),
        GridTemplateAreas::None => (0, 0),
    }
}

/// Eagerly convert an entire acss style into a [`taffy::Style`] in the style's own axes.
/// [`to_taffy_style`] expressed in the axes of `frame`, the writing mode of the algorithm laying
/// the box out (mirrors `stylo_taffy::convert::to_taffy_style_in`)
pub fn to_taffy_style_in(
    style: &ComputedStyle,
    used: Used<'_>,
    flags: StyleFlags,
    frame: crate::Frame,
) -> taffy::Style<Ident> {
    let mut taffy_style = to_taffy_style(style, used, flags);
    frame.transpose_style(&mut taffy_style);
    taffy_style
}

/// Eagerly convert an entire acss style into a [`taffy::Style`] in physical axes. Of the node's
/// `flags` only [`StyleFlags::VIEWPORT_OVERFLOW`] changes the result (its overflow and minimum
/// size, as [`used_overflow`] and [`used_min_size`] give them).
pub fn to_taffy_style(
    style: &ComputedStyle,
    used: Used<'_>,
    flags: StyleFlags,
) -> taffy::Style<Ident> {
    let g = &style.groups;
    let display = *g.display();
    #[cfg(feature = "grid")]
    let (area_rows, area_columns) = grid_template_area_counts(g.grid_template_areas());

    taffy::Style {
        dummy: core::marker::PhantomData,
        display: self::display(display),
        box_sizing: self::box_sizing(*g.box_sizing()),
        item_is_table: is_table(display),
        item_is_replaced: false,
        item_is_compressible_replaced: false,
        position: self::position(*g.position()),
        overflow: self::used_overflow(style, flags),
        direction: self::direction(*g.direction()),
        scrollbar_width: 0.0,
        contain: self::contain(style.containment(), display),

        #[cfg(feature = "floats")]
        float: self::float(*g.r#float()),
        #[cfg(feature = "floats")]
        clear: self::clear(*g.clear()),

        size: taffy::Size {
            width: self::dimension(g.width(), used),
            height: self::dimension(g.height(), used),
        },
        min_size: self::used_min_size(style, used, flags),
        max_size: taffy::Size {
            width: self::max_size(g.max_width(), used),
            height: self::max_size(g.max_height(), used),
        },
        aspect_ratio: self::aspect_ratio(g.aspect_ratio()),

        inset: self::inset_rect(style, used),
        margin: taffy::Rect {
            left: self::margin(g.margin_left(), used),
            right: self::margin(g.margin_right(), used),
            top: self::margin(g.margin_top(), used),
            bottom: self::margin(g.margin_bottom(), used),
        },
        padding: taffy::Rect {
            left: self::length_percentage(g.padding_left(), used),
            right: self::length_percentage(g.padding_right(), used),
            top: self::length_percentage(g.padding_top(), used),
            bottom: self::length_percentage(g.padding_bottom(), used),
        },
        border: taffy::Rect {
            left: self::border(g.border_left_width().0, *g.border_left_style(), used),
            right: self::border(g.border_right_width().0, *g.border_right_style(), used),
            top: self::border(g.border_top_width().0, *g.border_top_style(), used),
            bottom: self::border(g.border_bottom_width().0, *g.border_bottom_style(), used),
        },

        #[cfg(any(feature = "flexbox", feature = "grid"))]
        gap: taffy::Size {
            width: self::gap(g.column_gap(), used),
            height: self::gap(g.row_gap(), used),
        },

        #[cfg(any(feature = "flexbox", feature = "block", feature = "grid"))]
        align_content: self::content_alignment(*g.align_content(), display),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        justify_content: self::justify_content(
            used_justify_content(style),
            used_flex_direction(style),
            *g.direction(),
            display,
        ),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        align_items: self::default_item_alignment(used_align_items(style), false),
        #[cfg(any(feature = "flexbox", feature = "grid"))]
        align_self: self::item_alignment(*g.align_self(), false),
        #[cfg(feature = "grid")]
        justify_items: self::default_item_alignment(
            *g.justify_items(),
            *g.direction() == keywords::Direction::Rtl,
        ),
        #[cfg(feature = "grid")]
        justify_self: self::item_alignment(
            *g.justify_self(),
            *g.direction() == keywords::Direction::Rtl,
        ),
        #[cfg(feature = "block")]
        text_align: self::text_align(*g.text_align()),

        #[cfg(feature = "flexbox")]
        flex_direction: self::flex_direction(used_flex_direction(style)),
        #[cfg(feature = "flexbox")]
        flex_wrap: used_flex_wrap(style),
        #[cfg(feature = "flexbox")]
        flex_line_count: self::flex_line_count(g.flex_line_count().0),
        #[cfg(feature = "flexbox")]
        flex_grow: g.flex_grow().0,
        #[cfg(feature = "flexbox")]
        flex_shrink: g.flex_shrink().0,
        #[cfg(feature = "flexbox")]
        flex_basis: self::flex_basis(g.flex_basis(), used),

        #[cfg(feature = "grid")]
        grid_auto_flow: self::grid_auto_flow(style),
        #[cfg(feature = "grid")]
        grid_lanes_direction: self::grid_lanes_direction(*g.grid_lanes_direction()),
        #[cfg(feature = "grid")]
        fit_tolerance: self::fit_tolerance(style, used),
        #[cfg(feature = "grid")]
        grid_template_rows: self::grid_template_tracks(g.grid_template_rows(), used),
        #[cfg(feature = "grid")]
        grid_template_columns: self::grid_template_tracks(g.grid_template_columns(), used),
        #[cfg(feature = "grid")]
        grid_template_row_names: template_items(g.grid_template_rows())
            .map(line_names)
            .unwrap_or_default(),
        #[cfg(feature = "grid")]
        grid_template_column_names: template_items(g.grid_template_columns())
            .map(line_names)
            .unwrap_or_default(),
        #[cfg(feature = "grid")]
        grid_template_areas: match g.grid_template_areas() {
            GridTemplateAreas::None => None,
            areas @ GridTemplateAreas::Rows(_) => Some(taffy::GridTemplateAreas {
                areas: grid_template_areas(areas),
                row_count: area_rows,
                column_count: area_columns,
            }),
        },
        #[cfg(feature = "grid")]
        grid_auto_rows: auto_tracks(&g.grid_auto_rows().0)
            .iter()
            .map(|t| track_size(t, used))
            .collect(),
        #[cfg(feature = "grid")]
        grid_auto_columns: auto_tracks(&g.grid_auto_columns().0)
            .iter()
            .map(|t| track_size(t, used))
            .collect(),
        #[cfg(feature = "grid")]
        grid_row: taffy::Line {
            start: self::grid_line(g.grid_row_start()),
            end: self::grid_line(g.grid_row_end()),
        },
        #[cfg(feature = "grid")]
        grid_column: taffy::Line {
            start: self::grid_line(g.grid_column_start()),
            end: self::grid_line(g.grid_column_end()),
        },
    }
}
