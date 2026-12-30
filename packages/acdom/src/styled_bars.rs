//! acrender: the scrollbars that a page styles with `::-webkit-scrollbar` and its parts. They take
//! their thickness from what they scroll, as Chrome's do, where the ones of the platform are drawn over
//! it and fade out.
//!
//! acss gives the style of a part for the state it is in ([`acss::Engine::scrollbar_style`]). A part
//! that has one is an anonymous box of the scroller, in none of its children: layout only leaves room
//! for the bars ([`Room`]), and the parts are placed after it, wherever it is scrolled to
//! ([`BaseDocument::place_styled_bars`]).

use crate::maps::{HashMap, HashSet};
use std::sync::Arc;

use acss::properties::keywords::{BorderStyle, Overflow, Resize};
use acss::values::ScrollbarGutter;
use acss::values::display::Display;
use acss::values::length::{ComputedMargin, ComputedSize, SizeOf};
use acss::{ComputedStyle, Pseudo, Restyled, ScrollbarState};
use kurbo::Rect;
use taffy::AbsoluteAxis;

use crate::layout::construct::create_anonymous_box_node;
use crate::layout::damage::{ALL_DAMAGE, ONLY_RELAYOUT};
use crate::node::{Node, NodeFlags, ScrollbarColor, ScrollbarRef, ScrollbarWidth};
use crate::query_selector::document_id;
use crate::scrolling::geometry::along;
use crate::scrolling::{ScrollStep, ScrollTarget};
use crate::{BaseDocument, NodeId};

/// How thick a bar is and how long a button where nothing says it: a scrollbar of Chrome's theme
const THICKNESS: f64 = if cfg!(target_os = "macos") {
    16.0
} else {
    15.0
};

/// The least length of a thumb with no height of its own (Chrome's theme)
const LEAST_THUMB: f64 = 26.0;

/// Whether the theme has a button at either end, which one that is not `display: block` follows
const HAS_BUTTONS: bool = !cfg!(target_os = "macos");

/// How often layout runs again in a frame for the bars that come and go
pub(crate) const ROUNDS: usize = 4;

/// What a styled scrollbar is made of, from the lowest
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BarPart {
    Bar,
    /// The buttons before the track: towards its start, and towards its end
    BackAtStart,
    ForwardAtStart,
    /// The same after the track
    BackAtEnd,
    ForwardAtEnd,
    Track,
    /// The track up to the middle of the thumb, and from there
    TrackBefore,
    TrackAfter,
    Thumb,
}

impl BarPart {
    const ALL: [BarPart; 9] = [
        Self::Bar,
        Self::BackAtStart,
        Self::ForwardAtStart,
        Self::BackAtEnd,
        Self::ForwardAtEnd,
        Self::Track,
        Self::TrackBefore,
        Self::TrackAfter,
        Self::Thumb,
    ];

    fn pseudo(self) -> Pseudo {
        match self {
            Self::Bar => Pseudo::Scrollbar,
            Self::Track => Pseudo::ScrollbarTrack,
            Self::TrackBefore | Self::TrackAfter => Pseudo::ScrollbarTrackPiece,
            Self::Thumb => Pseudo::ScrollbarThumb,
            _ => Pseudo::ScrollbarButton,
        }
    }

    fn is_button(self) -> bool {
        self.pseudo() == Pseudo::ScrollbarButton
    }

    /// Whether the pointer on `other` is on this part too
    fn holds(self, other: BarPart) -> bool {
        match self {
            Self::Bar => true,
            Self::Track => matches!(other, Self::TrackBefore | Self::TrackAfter | Self::Thumb),
            part => part == other,
        }
    }

    /// What of the selectors of scrollbars is so of the part whatever state its bar is in
    fn state(self) -> ScrollbarState {
        type S = ScrollbarState;
        let none = S::default();
        let direction = match self {
            Self::BackAtStart | Self::BackAtEnd | Self::TrackBefore => S::DECREMENT,
            Self::ForwardAtStart | Self::ForwardAtEnd | Self::TrackAfter => S::INCREMENT,
            _ => none,
        };
        let end = match self {
            Self::BackAtStart | Self::ForwardAtStart | Self::TrackBefore => S::START,
            Self::BackAtEnd | Self::ForwardAtEnd | Self::TrackAfter => S::END,
            _ => none,
        };
        let beside = match self {
            Self::BackAtStart | Self::ForwardAtEnd if HAS_BUTTONS => S::SINGLE_BUTTON,
            Self::TrackBefore | Self::TrackAfter if HAS_BUTTONS => S::SINGLE_BUTTON,
            Self::TrackBefore | Self::TrackAfter => S::NO_BUTTON,
            _ => none,
        };
        direction.with(end).with(beside)
    }

    /// Whether a part with `style` is there: a button only as a block where the theme has none
    fn is_shown(self, style: &ComputedStyle) -> bool {
        let themed = HAS_BUTTONS && matches!(self, Self::BackAtStart | Self::ForwardAtEnd);
        let shown = !self.is_button() || themed || *style.groups.display() == Display::BLOCK;
        shown && !style.is_display_none()
    }
}

/// What the parts of a bar are styled by besides the rules
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct State {
    enabled: bool,
    hovered: Option<BarPart>,
    pressed: Option<BarPart>,
    corner: bool,
}

#[derive(Debug, Default)]
struct Bar {
    /// Whether it is there however little there is to scroll, only when there is something, or never
    when: When,
    /// Zero where it is not to be seen
    thickness: f32,
    shown: bool,
    /// It came in this frame, and stays: without it there would be too much again
    came: bool,
    state: State,
    /// What its parts were last styled for
    styled_for: Option<State>,
    parts: Vec<(BarPart, NodeId)>,
    /// The parts and where they are, from the border box of the scroller
    places: Vec<(BarPart, Rect)>,
    /// How far it scrolls
    extent: f64,
    /// Its room is there without it (`scrollbar-gutter`), and at the other side too
    gutter: bool,
    gutter_at_both: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum When {
    #[default]
    Never,
    Overflowing,
    Always,
}

impl Bar {
    fn is_there(&self) -> bool {
        self.shown && self.thickness > 0.0
    }

    fn place_of(&self, part: BarPart) -> Option<Rect> {
        let place = self.places.iter().find(|(other, _)| *other == part)?;
        Some(place.1)
    }
}

/// The styled scrollbars of one scroller
#[derive(Debug, Default)]
pub struct StyledBars {
    /// The element whose rules they have: the scroller, the body or the root element for the viewport
    source: NodeId,
    horizontal: Bar,
    vertical: Bar,
    corner: Option<NodeId>,
    corner_place: Option<Rect>,
}

impl StyledBars {
    fn bar(&self, axis: AbsoluteAxis) -> &Bar {
        match axis {
            AbsoluteAxis::Horizontal => &self.horizontal,
            AbsoluteAxis::Vertical => &self.vertical,
        }
    }

    fn bar_mut(&mut self, axis: AbsoluteAxis) -> &mut Bar {
        match axis {
            AbsoluteAxis::Horizontal => &mut self.horizontal,
            AbsoluteAxis::Vertical => &mut self.vertical,
        }
    }

    /// The thickness of the vertical one where it `counts`, and that of the horizontal one
    fn thickness(&self, counts: impl Fn(&Bar) -> bool) -> taffy::Size<f32> {
        let of = |bar: &Bar| if counts(bar) { bar.thickness } else { 0.0 };
        taffy::Size {
            width: of(&self.vertical),
            height: of(&self.horizontal),
        }
    }

    /// The room that is left for them at their sides: the vertical one of the width, the horizontal
    /// one of the height
    fn room(&self) -> taffy::Size<f32> {
        self.thickness(|bar| bar.is_there() || bar.gutter)
    }

    /// The room that is left at the sides across from them
    fn other_edge(&self) -> taffy::Size<f32> {
        self.thickness(|bar| bar.gutter_at_both)
    }

    /// The boxes of their parts, from the lowest; each is laid out from the border box of the
    /// scroller, and only its box is drawn (Chrome 159: no opacity, no transform)
    pub fn boxes(&self) -> impl Iterator<Item = NodeId> + '_ {
        let bars = [&self.vertical, &self.horizontal].into_iter();
        bars.flat_map(|bar| bar.parts.iter().map(|part| part.1))
            .chain(self.corner)
    }

    /// Where the two meet, when nothing styles that: it is white then
    pub fn bare_corner(&self) -> Option<Rect> {
        self.corner_place.filter(|_| self.corner.is_none())
    }

    /// Where the two meet, or one of them the corner by which the scroller is resized
    pub(crate) fn corner_place(&self) -> Option<Rect> {
        self.corner_place
    }

    /// Where they are, from the border box of the scroller
    pub fn places(&self) -> impl Iterator<Item = Rect> + '_ {
        let bars = [&self.vertical, &self.horizontal].into_iter();
        bars.filter_map(|bar| bar.place_of(BarPart::Bar))
            .chain(self.corner_place)
    }

    fn part_at(&self, x: f64, y: f64) -> Option<(AbsoluteAxis, BarPart)> {
        [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal]
            .into_iter()
            .find_map(|axis| {
                let places = self.bar(axis).places.iter().rev();
                let mut under = places.filter(|(_, place)| place.contains((x, y)));
                under.next().map(|(part, _)| (axis, *part))
            })
    }
}

/// The styled scrollbars of a document, and the corners that a page styles with `::-webkit-resizer`
#[derive(Default)]
pub(crate) struct AllStyledBars {
    /// The elements whose overflow is other than visible
    scrollers: HashSet<NodeId>,
    /// By scroller; those of the viewport are the root element's
    bars: HashMap<NodeId, StyledBars>,
    /// Whose part a box is
    owners: HashMap<NodeId, (NodeId, Owned)>,
    page: Option<NodeId>,
    /// Those that acss may have other styles for
    behind: HashSet<NodeId>,
    /// The scale of the viewport that they are for
    scale: f64,
    pressed: Option<ScrollbarRef>,
    /// The elements with a `resize`
    resized: HashSet<NodeId>,
    /// The boxes of their corners, of those that something styles; none is drawn without one
    resizers: HashMap<NodeId, Option<NodeId>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Owned {
    Part(AbsoluteAxis, BarPart),
    Corner,
    Resizer,
}

/// How the corner by which a box is resized is drawn
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResizerLook {
    /// With the lines that Chrome has there
    Plain,
    /// As the box of `::-webkit-resizer`, if there is one
    Styled(Option<NodeId>),
}

impl AllStyledBars {
    /// The element `id` has another style
    pub(crate) fn styled(&mut self, id: NodeId, style: Option<&ComputedStyle>) {
        let scrolls = style.is_some_and(|style| {
            let gutter = *style.groups.scrollbar_gutter() != ScrollbarGutter::Auto;
            let may = |overflow: Overflow| match overflow {
                Overflow::Scroll | Overflow::Auto => true,
                Overflow::Hidden => gutter,
                _ => false,
            };
            may(*style.groups.overflow_x()) || may(*style.groups.overflow_y())
        });
        let changed = match scrolls {
            true => self.scrollers.insert(id),
            false => self.scrollers.remove(&id),
        };
        let resized = style.is_some_and(|style| *style.groups.resize() != Resize::None);
        let changed = changed
            | match resized {
                true => self.resized.insert(id),
                false => self.resized.remove(&id),
            };
        if changed || resized || self.bars.contains_key(&id) {
            self.behind.insert(id);
        }
    }

    pub(crate) fn is_part(&self, id: NodeId) -> bool {
        self.owners.contains_key(&id)
    }

    pub(crate) fn of(&self, scroller: NodeId) -> Option<&StyledBars> {
        self.bars.get(&scroller)
    }

    /// What the bars of the viewport take from the page
    pub(crate) fn room_in_viewport(&self) -> taffy::Size<f32> {
        let bars = self.page.and_then(|root| self.bars.get(&root));
        bars.map_or(taffy::Size::ZERO, StyledBars::room)
    }
}

impl Node {
    /// acrender: the scrollbars that the page styled for it; for the root element those of the
    /// viewport
    pub fn styled_bars(&self) -> Option<&StyledBars> {
        self.tree().styled_bars.of(self.id)
    }

    /// acrender: how the corner by which the user resizes it is drawn
    pub fn resizer_look(&self) -> ResizerLook {
        let styled = self.tree().styled_bars.resizers.get(&self.id);
        styled.map_or(ResizerLook::Plain, |id| ResizerLook::Styled(*id))
    }

    /// acrender: the room that its styled scrollbars take of its padding box, unless they are the
    /// viewport's: at the sides they are at, and at the ones across
    pub(crate) fn room_of_bars(&self) -> Option<(taffy::Size<f32>, taffy::Size<f32>)> {
        let bars = &self.tree().styled_bars;
        match bars.page == Some(self.id) {
            true => None,
            false => (bars.of(self.id)).map(|bars| (bars.room(), bars.other_edge())),
        }
    }

    /// acrender: whether its vertical scrollbar is at the left: Chrome puts it at the end of the
    /// lines
    pub fn has_bar_at_left(&self) -> bool {
        self.style().is_some_and(|style| {
            *style.groups.direction() == acss::properties::keywords::Direction::Rtl
                && !self.writing_mode().is_vertical()
        })
    }

    /// acrender: the room that scrollbars take at each side of its padding box
    pub fn scrollbar_insets(&self) -> taffy::Rect<f32> {
        self.insets_of_bars(self.final_layout())
    }

    /// The same as `layout` (physical) has them
    pub(crate) fn insets_of_bars(&self, layout: &taffy::Layout) -> taffy::Rect<f32> {
        let all = layout.scrollbar_size;
        if all == taffy::Size::ZERO {
            return taffy::Rect::ZERO;
        }
        let other = (self.room_of_bars()).map_or(taffy::Size::ZERO, |(_, other)| other);
        let bar = all.zip_map(other, |all, other| (all - other).max(0.0));
        let (left, right) = match self.has_bar_at_left() {
            true => (bar.width, all.width - bar.width),
            false => (all.width - bar.width, bar.width),
        };
        taffy::Rect {
            left,
            right,
            top: all.height - bar.height,
            bottom: bar.height,
        }
    }

    /// acrender: the part of its styled scrollbars at a point from its border box
    pub(crate) fn styled_bar_at(&self, x: f64, y: f64) -> Option<ScrollbarRef> {
        let (axis, part) = self.styled_bars()?.part_at(x, y)?;
        Some(ScrollbarRef {
            node_id: self.id,
            axis,
            part: Some(part),
        })
    }

    /// acrender: the thumb of its styled scrollbar and what it moves along
    pub(crate) fn styled_thumb(&self, axis: AbsoluteAxis) -> Option<Rect> {
        self.styled_bars()?.bar(axis).place_of(BarPart::Thumb)
    }

    /// acrender: how much is scrolled for a pixel that the thumb of its styled scrollbar is dragged
    pub(crate) fn styled_drag_ratio(&self, axis: AbsoluteAxis) -> Option<f64> {
        let bar = self.styled_bars()?.bar(axis);
        let track = bar.place_of(BarPart::Track)?;
        let thumb = bar.place_of(BarPart::Thumb)?;
        let play = match axis {
            AbsoluteAxis::Horizontal => track.width() - thumb.width(),
            AbsoluteAxis::Vertical => track.height() - thumb.height(),
        };
        (play > 0.0).then(|| bar.extent / play)
    }
}

const AXES: [AbsoluteAxis; 2] = [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal];

fn length(size: &ComputedSize, zoom: f32) -> Option<f64> {
    match size {
        SizeOf::Lp(value) => Some(f64::from(value.resolve(0.0) * zoom)),
        _ => None,
    }
}

/// The size of a part in `axis`, in whole device pixels
fn size_of(style: Option<&ComputedStyle>, axis: AbsoluteAxis, (auto, scale): (f64, f64)) -> f64 {
    let Some(style) = style else {
        return (auto * scale).floor() / scale;
    };
    let (g, zoom) = (&style.groups, style.effective_zoom());
    let (size, least, most) = match axis {
        AbsoluteAxis::Horizontal => (g.width(), g.min_width(), g.max_width()),
        AbsoluteAxis::Vertical => (g.height(), g.min_height(), g.max_height()),
    };
    let size = length(size, zoom).unwrap_or(auto * f64::from(zoom));
    let size = size.min(length(most, zoom).unwrap_or(f64::INFINITY));
    let size = size.max(length(least, zoom).unwrap_or(0.0));
    (size * scale).floor() / scale
}

fn across(axis: AbsoluteAxis) -> AbsoluteAxis {
    axis.other_axis()
}

/// The parts of `bar` along `axis`, cut from it: `from..to` of its length
fn cut(bar: Rect, axis: AbsoluteAxis, from: f64, to: f64) -> Rect {
    let to = to.max(from);
    match axis {
        AbsoluteAxis::Horizontal => Rect::new(bar.x0 + from, bar.y0, bar.x0 + to, bar.y1),
        AbsoluteAxis::Vertical => Rect::new(bar.x0, bar.y0 + from, bar.x1, bar.y0 + to),
    }
}

/// How a scroller is scrolled in an axis
#[derive(Clone, Copy, Debug, Default)]
struct Scrolled {
    /// From the start of what there is
    at: f64,
    extent: f64,
    port: f64,
}

/// Where the parts of a scrollbar at `bar` are, whose buttons are as long as `button` says, whose track
/// has the margins `margins`, and whose thumb is no shorter than `least`
fn places(
    bar: Rect,
    axis: AbsoluteAxis,
    button: impl Fn(BarPart) -> f64,
    (margins, least): ((f64, f64), f64),
    (scrolled, scale): (Scrolled, f64),
) -> Vec<(BarPart, Rect)> {
    let whole = match axis {
        AbsoluteAxis::Horizontal => bar.width(),
        AbsoluteAxis::Vertical => bar.height(),
    };
    let mut places = vec![(BarPart::Bar, bar)];
    let mut put = |part, from: f64, to: f64| {
        if to > from {
            places.push((part, cut(bar, axis, from, to)));
        }
    };
    let back = button(BarPart::BackAtStart);
    let start = back + button(BarPart::ForwardAtStart);
    put(BarPart::BackAtStart, 0.0, back);
    put(BarPart::ForwardAtStart, back, start);
    let forward = whole - button(BarPart::ForwardAtEnd);
    let end = forward - button(BarPart::BackAtEnd);
    put(BarPart::BackAtEnd, end, forward);
    put(BarPart::ForwardAtEnd, forward, whole);
    let (start, end) = (start + margins.0, end - margins.1);
    let track = (end - start).max(0.0);
    put(BarPart::Track, start, end);
    if scrolled.extent <= 0.0 || track <= 0.0 {
        return places;
    }
    let whole_pixels = |length: f64| (length * scale).round() / scale;
    let share = scrolled.port / (scrolled.port + scrolled.extent);
    let thumb = whole_pixels(track * share).max(least).min(track);
    let progress = (scrolled.at / scrolled.extent).clamp(0.0, 1.0);
    let at = match progress * (track - thumb) * scale {
        at if at > 0.0 && at < 1.0 => 1.0,
        at => at.floor(),
    };
    let from = start + (at / scale).min(track - thumb);
    let middle = from + ((thumb * scale / 2.0).floor() / scale);
    put(BarPart::TrackBefore, start, middle);
    put(BarPart::TrackAfter, middle, end);
    put(BarPart::Thumb, from, from + thumb);
    places
}

impl BaseDocument {
    /// The size of the initial containing block: the viewport less its styled scrollbars
    pub(crate) fn page_size(&self) -> (f32, f32) {
        let (width, height) = self.css_viewport_size();
        let room = self.nodes.styled_bars.room_in_viewport();
        (
            (width - room.width).max(0.0),
            (height - room.height).max(0.0),
        )
    }

    /// acrender: the scrollbars that the page styled for the viewport, from its corner
    pub fn styled_bars_of_viewport(&self) -> Option<&StyledBars> {
        let bars = &self.nodes.styled_bars;
        bars.of(bars.page?)
    }

    /// acrender: the room that the styled scrollbars of the viewport take of it
    pub fn room_of_viewport_bars(&self) -> taffy::Size<f32> {
        self.nodes.styled_bars.room_in_viewport()
    }

    /// The style acss has for a box that is a part of a scrollbar
    pub(crate) fn style_of_bar_part(&mut self, id: NodeId) -> Option<Arc<ComputedStyle>> {
        let (scroller, owned) = *self.nodes.styled_bars.owners.get(&id)?;
        self.owned_style(scroller, owned)
    }

    fn owned_style(&mut self, scroller: NodeId, owned: Owned) -> Option<Arc<ComputedStyle>> {
        let bars = self.nodes.styled_bars.bars.get(&scroller);
        match owned {
            Owned::Part(axis, part) => {
                let bars = bars?;
                self.bar_style(bars.source, axis, part, bars.bar(axis).state)
            }
            Owned::Corner => {
                self.scrollbar_style(bars?.source, Pseudo::ScrollbarCorner, Default::default())
            }
            Owned::Resizer => self.scrollbar_style(scroller, Pseudo::Resizer, Default::default()),
        }
    }

    fn scrollbar_style(
        &self,
        source: NodeId,
        pseudo: Pseudo,
        state: ScrollbarState,
    ) -> Option<Arc<ComputedStyle>> {
        let facts = crate::acss_sync::Facts(self);
        let mut engine = self.acss.engine.borrow_mut();
        engine.scrollbar_style(&facts, crate::acss_sync::id(source), pseudo, state)
    }

    fn bar_style(
        &self,
        source: NodeId,
        axis: AbsoluteAxis,
        part: BarPart,
        of: State,
    ) -> Option<Arc<ComputedStyle>> {
        type S = ScrollbarState;
        let when = |is: bool, state: S| if is { state } else { S::default() };
        let state = part
            .state()
            .with(match axis {
                AbsoluteAxis::Horizontal => S::HORIZONTAL,
                AbsoluteAxis::Vertical => S::VERTICAL,
            })
            .with(when(of.enabled, S::ENABLED))
            .with(when(!of.enabled, S::DISABLED))
            .with(when(of.corner, S::CORNER_PRESENT))
            .with(when(of.hovered.is_some_and(|on| part.holds(on)), S::HOVER))
            .with(when(of.pressed.is_some_and(|on| part.holds(on)), S::ACTIVE));
        self.scrollbar_style(source, part.pseudo(), state)
    }

    /// Which scrollers have styled scrollbars and how thick these are, after a restyle. `true` when
    /// layout has other room for them
    pub(crate) fn update_styled_bars(&mut self) {
        let restyled = self.acss.engine.get_mut().take_restyled();
        // (they come with those of the platform)
        if !cfg!(feature = "scrollbars") {
            return;
        }
        let all = &mut self.nodes.styled_bars;
        let mut behind = std::mem::take(&mut all.behind);
        let scale = self.viewport.scale_f64();
        let rescaled = std::mem::replace(&mut all.scale, scale) != scale;
        let everything = match restyled {
            _ if rescaled => true,
            Restyled::All => true,
            Restyled::These(nodes) => {
                behind.extend(nodes.into_iter().map(document_id));
                false
            }
        };
        if !everything && behind.is_empty() {
            return;
        }
        self.update_resizers(everything, &behind);
        if !self.acss.engine.get_mut().has_rules_for(Pseudo::Scrollbar) {
            let scrollers = self.nodes.styled_bars.bars.keys().copied();
            for scroller in scrollers.collect::<Vec<_>>() {
                self.drop_styled_bars(scroller, true);
            }
            return;
        }
        let page = self.try_root_element().map(|root| root.id);
        let page = page.filter(|_| !self.is_svg_image());
        let body = self.nodes.viewport_overflow_element();
        let all = &self.nodes.styled_bars;
        if everything {
            behind.extend(all.scrollers.iter().chain(all.bars.keys()));
            behind.extend(page);
        } else {
            behind.retain(|id| {
                all.scrollers.contains(id)
                    || all.bars.contains_key(id)
                    || Some(*id) == page
                    || Some(*id) == body
            });
            // the page scrolls as its body says, and the body where that is not the page
            if let Some(root) = page
                && (behind.contains(&root) || body.is_some_and(|body| behind.contains(&body)))
            {
                behind.insert(root);
                behind.extend(self.nodes[root].dom_children());
            }
        }
        for scroller in behind {
            let nodes = &self.nodes;
            let is_page = Some(scroller) == page;
            let scrolls = nodes.styled_bars.scrollers.contains(&scroller)
                && nodes.get(scroller).is_some_and(|node| {
                    node.flags.is_in_document() && !node.gives_overflow_to_viewport()
                });
            match is_page || scrolls {
                true => self.update_bars_of(scroller, is_page),
                false => self.drop_styled_bars(scroller, true),
            }
        }
    }

    /// Which boxes with a `resize` have a corner that the page styles, of all or of those in `behind`
    fn update_resizers(&mut self, everything: bool, behind: &HashSet<NodeId>) {
        let all = &self.nodes.styled_bars;
        let styles = self.acss.engine.get_mut().has_rules_for(Pseudo::Resizer);
        if !styles && all.resizers.is_empty() {
            return;
        }
        let known = all.resized.iter().chain(all.resizers.keys()).copied();
        let concerned: HashSet<NodeId> = known
            .filter(|id| everything || !styles || behind.contains(id))
            .collect();
        for id in concerned {
            let is_there = styles
                && self.nodes.styled_bars.resized.contains(&id)
                && (self.nodes.get(id)).is_some_and(|node| node.flags.is_in_document());
            let style = is_there
                .then(|| self.scrollbar_style(id, Pseudo::Resizer, Default::default()))
                .flatten();
            let old = self.nodes.styled_bars.resizers.remove(&id);
            let Some(style) = style else {
                if let Some(old) = old {
                    old.into_iter().for_each(|part| self.drop_bar_box(part));
                    self.repaint_bars(id);
                }
                continue;
            };
            let old_box = old.flatten();
            let new_box = match style.is_display_none() {
                true => {
                    old_box.into_iter().for_each(|part| self.drop_bar_box(part));
                    None
                }
                false => {
                    let part = old_box.unwrap_or_else(|| self.make_bar_box(id, id, Owned::Resizer));
                    self.acss_put_style(part, Some(style));
                    Some(part)
                }
            };
            self.nodes.styled_bars.resizers.insert(id, new_box);
            if old != Some(new_box) {
                self.repaint_bars(id);
            }
        }
    }

    /// Puts the corners that the page styles where layout has them
    fn place_resizers(&mut self) {
        let boxes = &self.nodes.styled_bars.resizers;
        let boxes: Vec<_> = (boxes.iter())
            .filter_map(|(&id, part)| part.map(|part| (id, part)))
            .collect();
        for (id, part) in boxes {
            let place = self.nodes[id].resizer_place().unwrap_or(Rect::ZERO);
            self.lay_out_bar_box(part, place);
        }
    }

    fn update_bars_of(&mut self, scroller: NodeId, is_page: bool) {
        let node = &self.nodes[scroller];
        let overflow = match is_page {
            true => self.viewport_overflow(),
            false => node.used_overflow(),
        };
        let plain = node.scrollbar_width() == ScrollbarWidth::Auto
            && node.scrollbar_color() == ScrollbarColor::Auto;
        let body = self.nodes.viewport_overflow_element();
        let sources = match is_page {
            true => [body, Some(scroller)],
            false => [Some(scroller), None],
        };
        let when = |axis| match (axis, overflow.x, overflow.y) {
            (AbsoluteAxis::Horizontal, Overflow::Scroll, _)
            | (AbsoluteAxis::Vertical, _, Overflow::Scroll) => When::Always,
            (AbsoluteAxis::Horizontal, Overflow::Auto, _)
            | (AbsoluteAxis::Vertical, _, Overflow::Auto) => When::Overflowing,
            _ => When::Never,
        };
        let is_scroller = !matches!(overflow.x, Overflow::Visible | Overflow::Clip);
        let gutter = (node.style()).map_or(ScrollbarGutter::Auto, |style| {
            *style.groups.scrollbar_gutter()
        });
        let gutter = if is_scroller {
            gutter
        } else {
            ScrollbarGutter::Auto
        };
        // it is at the ends of the lines
        let gutter_axis = match node.writing_mode().is_vertical() {
            true => AbsoluteAxis::Horizontal,
            false => AbsoluteAxis::Vertical,
        };
        let scrolls =
            gutter != ScrollbarGutter::Auto || AXES.iter().any(|&axis| when(axis) != When::Never);
        let old = self.nodes.styled_bars.bars.get(&scroller);
        let states = AXES.map(|axis| old.map_or(State::default(), |bars| bars.bar(axis).state));
        let found = sources.into_iter().flatten().find_map(|source| {
            let mut axes = AXES.iter().zip(states);
            let styles = [axes.next(), axes.next()].map(|of| {
                of.and_then(|(&axis, of)| self.bar_style(source, axis, BarPart::Bar, of))
            });
            (styles[0].is_some() || styles[1].is_some()).then_some((source, styles))
        });
        let Some((source, styles)) = found.filter(|_| plain && scrolls) else {
            if old.is_some() {
                self.drop_styled_bars(scroller, true);
            }
            return;
        };
        let scale = self.viewport.scale_f64();
        let mut bars = match self.nodes.styled_bars.bars.remove(&scroller) {
            Some(bars) => bars,
            None => {
                // the scrollbars of the platform are gone
                self.nodes[scroller].insert_damage(ALL_DAMAGE);
                StyledBars::default()
            }
        };
        let room = (bars.room(), bars.other_edge());
        bars.source = source;
        for (axis, style) in AXES.into_iter().zip(&styles) {
            let bar = bars.bar_mut(axis);
            let hidden = style.as_ref().is_some_and(|style| style.is_display_none());
            bar.thickness = match hidden {
                true => 0.0,
                false => size_of(style.as_deref(), across(axis), (THICKNESS, scale)) as f32,
            };
            bar.when = when(axis);
            bar.shown = match bar.when {
                When::Always => true,
                When::Overflowing => bar.shown,
                When::Never => false,
            };
            bar.gutter = gutter != ScrollbarGutter::Auto && axis == gutter_axis;
            // (Chrome moves the page for the viewport's too)
            bar.gutter_at_both =
                bar.gutter && !is_page && gutter == ScrollbarGutter::StableBothEdges;
            bar.styled_for = None;
        }
        let changed = (bars.room(), bars.other_edge()) != room;
        let all = &mut self.nodes.styled_bars;
        all.bars.insert(scroller, bars);
        if is_page {
            all.page = Some(scroller);
        }
        if changed {
            self.nodes[scroller].insert_damage(ONLY_RELAYOUT);
        }
    }

    pub(crate) fn drop_styled_bars(&mut self, scroller: NodeId, stays: bool) {
        let all = &mut self.nodes.styled_bars;
        let Some(bars) = all.bars.remove(&scroller) else {
            return;
        };
        if all.page == Some(scroller) {
            all.page = None;
        }
        if all.pressed.is_some_and(|bar| bar.node_id == scroller) {
            all.pressed = None;
        }
        for part in bars.boxes().collect::<Vec<_>>() {
            self.drop_bar_box(part);
        }
        if stays && let Some(node) = self.nodes.get_mut(scroller) {
            node.insert_damage(ALL_DAMAGE);
        }
    }

    /// `node_id` leaves the document
    pub(crate) fn forget_styled_bars(&mut self, node_id: NodeId) {
        let all = &mut self.nodes.styled_bars;
        all.scrollers.remove(&node_id);
        all.resized.remove(&node_id);
        if let Some(Some(part)) = all.resizers.remove(&node_id) {
            self.drop_bar_box(part);
        }
        self.drop_styled_bars(node_id, false);
    }

    fn drop_bar_box(&mut self, id: NodeId) {
        self.nodes.styled_bars.owners.remove(&id);
        self.remove_and_drop_pe(id);
    }

    /// The bars may come and go again
    pub(crate) fn begin_styled_bars(&mut self) {
        for bars in self.nodes.styled_bars.bars.values_mut() {
            (bars.vertical.came, bars.horizontal.came) = (false, false);
        }
    }

    /// Shows the scrollbars that are only there when there is something to scroll, or takes them
    /// away, after a layout; whether it is to be laid out again with them
    pub(crate) fn settle_styled_bars(&mut self) -> bool {
        let all = &self.nodes.styled_bars;
        let scrollers: Vec<NodeId> = (all.bars.iter())
            .filter(|(_, bars)| {
                [&bars.vertical, &bars.horizontal]
                    .iter()
                    .any(|bar| bar.when == When::Overflowing)
            })
            .map(|(&id, _)| id)
            .collect();
        let mut changed = false;
        for scroller in scrollers {
            changed |= self.settle_bars_of(scroller);
        }
        changed
    }

    fn settle_bars_of(&mut self, scroller: NodeId) -> bool {
        let scrolled = AXES.map(|axis| self.scrolled_in(scroller, axis));
        let Some(bars) = self.nodes.styled_bars.bars.get_mut(&scroller) else {
            return false;
        };
        let before = bars.room();
        // what is there without them, whatever goes
        let freed = bars.thickness(|bar| bar.is_there() && !bar.gutter);
        // none is needed where all fits without them: one may only be there for the other
        let [down, along] = [&bars.vertical, &bars.horizontal];
        let may_go = |bar: &Bar| !bar.is_there() || (bar.when == When::Overflowing && !bar.came);
        let fits = freed != taffy::Size::ZERO
            && may_go(down)
            && may_go(along)
            && scrolled[0].extent <= f64::from(freed.height) + 0.5
            && scrolled[1].extent <= f64::from(freed.width) + 0.5;
        for (axis, scrolled) in AXES.into_iter().zip(scrolled) {
            let bar = bars.bar_mut(axis);
            if bar.when != When::Overflowing {
                continue;
            }
            let wanted = scrolled.extent > 0.5 && !fits;
            if wanted && !bar.shown {
                (bar.shown, bar.came) = (true, true);
            } else if !wanted && !bar.came {
                bar.shown = false;
            }
        }
        if bars.room() == before {
            return false;
        }
        self.nodes[scroller].insert_damage(ONLY_RELAYOUT);
        true
    }

    fn scrolled_in(&self, scroller: NodeId, axis: AbsoluteAxis) -> Scrolled {
        let is_page = self.nodes.styled_bars.page == Some(scroller);
        let target = match is_page {
            true => ScrollTarget::Viewport,
            false => ScrollTarget::Node(scroller),
        };
        let port = self.scroll_port(target);
        let (at, range) = self.scroll_state(target, false);
        let (start, end) = (range.min, range.max);
        match axis {
            AbsoluteAxis::Horizontal => Scrolled {
                at: at.x - start.x,
                extent: end.x - start.x,
                port: port.width,
            },
            AbsoluteAxis::Vertical => Scrolled {
                at: at.y - start.y,
                extent: end.y - start.y,
                port: port.height,
            },
        }
    }

    /// Puts the parts of the styled scrollbars where the scroll offsets of this frame have them, in
    /// the styles of the states they are in
    pub(crate) fn place_styled_bars(&mut self) {
        let all = &self.nodes.styled_bars;
        if all.bars.is_empty() && all.resizers.is_empty() {
            return;
        }
        let scrollers: Vec<NodeId> = all.bars.keys().copied().collect();
        for scroller in scrollers {
            self.place_bars_of(scroller);
        }
        self.place_resizers();
        self.flush_pending_style_images();
    }

    fn place_bars_of(&mut self, scroller: NodeId) {
        let area = self.area_of_bars(scroller);
        let scrolled = AXES.map(|axis| self.scrolled_in(scroller, axis));
        let is_page = self.nodes.styled_bars.page == Some(scroller);
        let at_left = !is_page && self.nodes[scroller].has_bar_at_left();
        let resizes = !is_page && self.nodes[scroller].resizable().is_some();
        let hovered = self.hovered_scrollbar;
        let pressed = self.nodes.styled_bars.pressed;
        let Some(mut bars) = self.nodes.styled_bars.bars.remove(&scroller) else {
            return;
        };
        let room = bars.room().map(f64::from);
        // a bar alone leaves a square of its thickness to the corner by which the box is resized
        let other = bars.other_edge().map(f64::from);
        let corner = match (bars.vertical.is_there(), bars.horizontal.is_there()) {
            (true, true) => Some(room),
            (true, false) if resizes => Some(room.map(|_| room.width)),
            (false, true) if resizes => Some(room.map(|_| room.height)),
            _ => None,
        };
        let taken = corner.unwrap_or(room);
        let down = match at_left {
            true => (area.x0, area.x0 + room.width),
            false => (area.x1 - room.width, area.x1),
        };
        let along = match at_left {
            true => (area.x0 + taken.width, area.x1 - other.width),
            false => (area.x0 + other.width, area.x1 - taken.width),
        };
        let beside = match at_left {
            true => (area.x0, along.0),
            false => (along.1, area.x1),
        };
        let bottom = area.y1 - room.height;
        let mut lost = Vec::new();
        for (axis, scrolled) in AXES.into_iter().zip(scrolled) {
            let place = match axis {
                AbsoluteAxis::Vertical => Rect::new(
                    down.0,
                    area.y0 + other.height,
                    down.1,
                    area.y1 - taken.height,
                ),
                AbsoluteAxis::Horizontal => Rect::new(along.0, bottom, along.1, area.y1),
            };
            let on = |part: Option<ScrollbarRef>| {
                part.filter(|bar| bar.node_id == scroller && bar.axis == axis)
                    .and_then(|bar| bar.part)
            };
            let source = bars.source;
            let bar = bars.bar_mut(axis);
            bar.extent = scrolled.extent;
            bar.state = State {
                enabled: scrolled.extent > 0.5,
                hovered: on(hovered),
                pressed: on(pressed),
                corner: corner.is_some(),
            };
            if !bar.is_there() || place.is_zero_area() {
                bar.places.clear();
                lost.extend(bar.parts.drain(..).map(|part| part.1));
                bar.styled_for = None;
                continue;
            }
            self.place_bar(scroller, source, bar, (axis, place, scrolled), &mut lost);
        }
        let corner =
            corner.map(|size| Rect::new(beside.0, area.y1 - size.height, beside.1, area.y1));
        let styled = corner.is_some()
            && self
                .scrollbar_style(bars.source, Pseudo::ScrollbarCorner, Default::default())
                .is_some_and(|style| !style.is_display_none());
        if !styled {
            lost.extend(bars.corner.take());
        }
        bars.corner_place = corner;
        let source = bars.source;
        let made = (styled && bars.corner.is_none())
            .then(|| self.make_bar_box(scroller, source, Owned::Corner));
        bars.corner = bars.corner.or(made);
        let new_corner = bars.corner.zip(corner);
        let lost_some = !lost.is_empty() || made.is_some();
        self.nodes.styled_bars.bars.insert(scroller, bars);
        for part in lost {
            self.drop_bar_box(part);
        }
        if let Some((corner, place)) = new_corner {
            self.acss_refresh_box(corner);
            self.lay_out_bar_box(corner, place);
        }
        if lost_some {
            self.repaint_bars(scroller);
        }
    }

    /// What the bars are at the edges of: the padding box, from the border box
    fn area_of_bars(&self, scroller: NodeId) -> Rect {
        if self.nodes.styled_bars.page == Some(scroller) {
            let (width, height) = self.css_viewport_size();
            return Rect::new(0.0, 0.0, width.into(), height.into());
        }
        let layout = self.nodes[scroller].final_layout();
        let border = layout.border;
        Rect::new(
            border.left.into(),
            border.top.into(),
            (layout.size.width - border.right).into(),
            (layout.size.height - border.bottom).into(),
        )
    }

    fn place_bar(
        &mut self,
        scroller: NodeId,
        source: NodeId,
        bar: &mut Bar,
        (axis, place, scrolled): (AbsoluteAxis, Rect, Scrolled),
        lost: &mut Vec<NodeId>,
    ) {
        let scale = self.viewport.scale_f64();
        let state = bar.state;
        if bar.styled_for != Some(state) {
            let parts = std::mem::take(&mut bar.parts);
            let mut restyled = Vec::with_capacity(parts.len());
            for part in BarPart::ALL {
                let old = parts.iter().find(|(other, _)| *other == part);
                let style = self.bar_style(source, axis, part, state);
                let Some(style) = style.filter(|style| part.is_shown(style)) else {
                    lost.extend(old.map(|old| old.1));
                    continue;
                };
                let id = match old {
                    Some(old) => old.1,
                    None => self.make_bar_box(scroller, source, Owned::Part(axis, part)),
                };
                self.acss_put_style(id, Some(style));
                restyled.push((part, id));
            }
            if restyled != parts {
                self.repaint_bars(scroller);
            }
            bar.parts = restyled;
            bar.styled_for = Some(state);
        }
        let style_of = |part: BarPart| {
            let found = bar.parts.iter().find(|(other, _)| *other == part)?;
            self.nodes[found.1].style().map(Arc::as_ref)
        };
        let button = |part: BarPart| {
            style_of(part).map_or(0.0, |style| size_of(Some(style), axis, (THICKNESS, scale)))
        };
        let margins = style_of(BarPart::Track).map_or((0.0, 0.0), |style| {
            let (g, zoom) = (&style.groups, f64::from(style.effective_zoom()));
            let sides = match axis {
                AbsoluteAxis::Horizontal => (g.margin_left(), g.margin_right()),
                AbsoluteAxis::Vertical => (g.margin_top(), g.margin_bottom()),
            };
            let px = |side: &ComputedMargin| match side {
                ComputedMargin::Auto => 0.0,
                ComputedMargin::Lp(side) => f64::from(side.resolve(0.0)) * zoom,
            };
            (px(sides.0), px(sides.1))
        });
        let least = size_of(style_of(BarPart::Thumb), axis, (LEAST_THUMB, scale));
        let is_button_shown = |part: BarPart| bar.parts.iter().any(|(other, _)| *other == part);
        let mut placed = places(place, axis, button, (margins, least), (scrolled, scale));
        placed.retain(|(part, _)| !part.is_button() || is_button_shown(*part));
        bar.places = placed;
        for (part, id) in &bar.parts {
            let place = bar.place_of(*part).unwrap_or(Rect::ZERO);
            self.lay_out_bar_box(*id, place);
        }
    }

    fn make_bar_box(&mut self, scroller: NodeId, source: NodeId, owned: Owned) -> NodeId {
        let id = create_anonymous_box_node(self, source, NodeFlags::empty());
        self.nodes.styled_bars.owners.insert(id, (scroller, owned));
        id
    }

    fn lay_out_bar_box(&mut self, id: NodeId, place: Rect) {
        let Some(style) = self.nodes[id].style().cloned() else {
            return;
        };
        let (g, zoom) = (&style.groups, style.effective_zoom());
        let basis = place.width() as f32;
        let padding = taffy::Rect {
            left: g.padding_left(),
            right: g.padding_right(),
            top: g.padding_top(),
            bottom: g.padding_bottom(),
        };
        let mut layout = taffy::Layout::new();
        layout.location = taffy::Point {
            x: place.x0 as f32,
            y: place.y0 as f32,
        };
        layout.size = taffy::Size {
            width: place.width() as f32,
            height: place.height() as f32,
        };
        let side = |width: f32, style: BorderStyle| match style {
            BorderStyle::None | BorderStyle::Hidden => 0.0,
            _ => width * zoom,
        };
        layout.border = taffy::Rect {
            left: side(g.border_left_width().0, *g.border_left_style()),
            right: side(g.border_right_width().0, *g.border_right_style()),
            top: side(g.border_top_width().0, *g.border_top_style()),
            bottom: side(g.border_bottom_width().0, *g.border_bottom_style()),
        };
        layout.padding = padding.map(|side| side.resolve(basis) * zoom);
        self.nodes[id].layout_data_mut().final_layout = layout;
    }

    /// Other parts are to be painted
    fn repaint_bars(&mut self, scroller: NodeId) {
        if let Some(element) = self.nodes[scroller].element_data_mut() {
            element.repaint();
        }
    }

    /// acrender: the part of a styled scrollbar that the pointer holds, if any
    pub fn press_styled_bar(&mut self, pressed: Option<ScrollbarRef>) {
        let pressed = pressed.filter(|bar| bar.part.is_some());
        let all = &mut self.nodes.styled_bars;
        if all.pressed != pressed {
            all.pressed = pressed;
            self.shell_provider.request_redraw();
        }
    }

    /// acrender: the part that [`press_styled_bar`](Self::press_styled_bar) told of
    pub fn held_styled_bar(&self) -> Option<ScrollbarRef> {
        self.nodes.styled_bars.pressed
    }

    /// acrender: scrolls as the held part of a styled scrollbar does while the pointer, `x` and `y`
    /// from the border box of the scroller, is on it: a button by a line, the track by a page until
    /// the thumb is under the pointer. Whether it did
    pub fn scroll_by_held_bar(&mut self, x: f64, y: f64) -> bool {
        let Some(held) = self.nodes.styled_bars.pressed else {
            return false;
        };
        let Some(node) = self.nodes.get(held.node_id) else {
            return false;
        };
        if node.styled_bar_at(x, y) != Some(held) {
            return false;
        }
        let vertical = held.axis == AbsoluteAxis::Vertical;
        let (forward, step) = match held.part {
            Some(BarPart::BackAtStart | BarPart::BackAtEnd) => (false, ScrollStep::Line),
            Some(BarPart::ForwardAtStart | BarPart::ForwardAtEnd) => (true, ScrollStep::Line),
            Some(BarPart::TrackBefore) => (false, ScrollStep::Page),
            Some(BarPart::TrackAfter) => (true, ScrollStep::Page),
            _ => return false,
        };
        let target = self.canonical_scroll_target(ScrollTarget::Node(held.node_id));
        if step == ScrollStep::Page {
            let ratio = node.styled_drag_ratio(held.axis);
            let (Some(thumb), Some(ratio)) = (node.styled_thumb(held.axis), ratio) else {
                return false;
            };
            // a smooth scroll that is not over takes it on
            let axis = usize::from(vertical);
            let now = along(self.scroll_state(target, false).0, axis);
            let ahead = (along(self.scroll_ahead(target).0, axis) - now) / ratio;
            let (at, from, to) = match vertical {
                true => (y, thumb.y0, thumb.y1),
                false => (x, thumb.x0, thumb.x1),
            };
            if (forward && at < to + ahead) || (!forward && at >= from + ahead) {
                return false;
            }
        }
        self.step_target(target, vertical, forward, step)
    }

    /// acrender: how far `bar` is to be scrolled on so that the middle of its thumb is at the
    /// pointer, `x` and `y` from the border box of the scroller
    pub fn scroll_to_pointer(&self, bar: ScrollbarRef, x: f64, y: f64) -> Option<f64> {
        let node = self.nodes.get(bar.node_id)?;
        let middle = node.styled_thumb(bar.axis)?.center();
        let away = match bar.axis {
            AbsoluteAxis::Vertical => y - middle.y,
            AbsoluteAxis::Horizontal => x - middle.x,
        };
        Some(away * node.styled_drag_ratio(bar.axis)?)
    }

    /// The part of the styled scrollbars of the viewport at a point of the page
    pub(crate) fn viewport_bar_at(&self, x: f32, y: f32) -> Option<ScrollbarRef> {
        let root = self.nodes.get(self.nodes.styled_bars.page?)?;
        let scroll = self.viewport_scroll();
        root.styled_bar_at(f64::from(x) - scroll.x, f64::from(y) - scroll.y)
    }
}

#[cfg(all(test, feature = "scrollbars"))]
mod tests;
