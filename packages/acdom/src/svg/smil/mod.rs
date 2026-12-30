//! acrender: the animation elements of SVG (SVG animations level 2, SMIL 3.0): `<animate>`, `<set>`,
//! `<animateTransform>` and `<animateMotion>`.
//!
//! Every outermost `<svg>` has a clock of its own ([`Clock`]) and the animations in it are one
//! [`Timeline`], which says which of them have an effect and where in it they are. What an effect comes to
//! ([`effect`]) is put beside the target, not into it: a property goes to acss as an effect over the
//! element's own style, the value of any other attribute is kept with the element
//! ([`ElementData::shown`]), where the drawing and the presentation attributes read it and
//! `getAttribute` does not.

mod clock;
mod effect;
mod motion;
mod pace;
#[cfg(test)]
mod tests;
mod timing;
mod value;

use crate::maps::{HashMap, HashSet};

use markup5ever::{LocalName, ns};

use self::clock::{INDEFINITE, Moment, Time, after, from_seconds, seconds};
use self::effect::{Effect, Shown};
pub(crate) use self::motion::{Motion, transform as motion_transform};
pub use self::timing::Phase;
use self::timing::{Entry, Spec, Timeline};
use super::external::element_near;
use crate::node::ElementData;
use crate::{BaseDocument, NodeId};

/// Something that happened to an animation element: `beginEvent`, `endEvent` or `repeatEvent`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgAnimationEvent {
    pub node: NodeId,
    pub phase: Phase,
}

/// An event that begins or ends an animation when it comes to an element
#[derive(Clone, Debug, PartialEq)]
pub struct SvgAwaited {
    pub animation: NodeId,
    /// The element, or none for a key that is pressed anywhere
    pub at: Option<NodeId>,
    /// The name of the event or the key
    pub name: String,
}

/// The time of one document fragment, whose zero is when the document was there
#[derive(Clone, Copy, Debug)]
enum Clock {
    /// It starts at `at` with the document
    Waiting {
        at: Time,
        paused: bool,
    },
    /// Its zero was at this many seconds of the clock of the document
    Running {
        zero: f64,
    },
    Paused {
        at: Time,
    },
}

impl Clock {
    fn time(self, now: f64) -> Time {
        match self {
            Self::Running { zero } => from_seconds(now - zero),
            Self::Waiting { at, .. } | Self::Paused { at } => at,
        }
    }
}

/// When the clocks start
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Start {
    /// As soon as there is something to animate
    #[default]
    AtOnce,
    /// Once the embedder says that the document is there
    Held,
}

struct Fragment {
    clock: Clock,
    timeline: Timeline,
}

/// The SVG animations of a document
#[derive(Default)]
pub(crate) struct Smil {
    /// the animation elements in the document
    elements: HashSet<NodeId>,
    effects: HashMap<NodeId, Effect>,
    fragments: HashMap<NodeId, Fragment>,
    /// whether an element, an attribute or an id changed that says what animates what
    unread: bool,
    /// whether the values have to be found again though no time passed
    stale: bool,
    /// whether the elements were read again since the embedder asked what they wait for
    untold: bool,
    start: Start,
    shown: HashMap<NodeId, Shown>,
    events: Vec<SvgAnimationEvent>,
}

/// How many events are kept for an embedder that does not take them
const EVENTS: usize = 10_000;

fn is_animation(element: &ElementData) -> bool {
    element.name.ns == ns!(svg)
        && matches!(
            &*element.name.local,
            "animate" | "set" | "animateTransform" | "animateMotion"
        )
}

fn is_named_path(element: &ElementData) -> bool {
    element.name.ns == ns!(svg) && &*element.name.local == "mpath"
}

impl BaseDocument {
    /// The element `node` came into the document or left it
    pub(crate) fn svg_animation_moved(&mut self, node: NodeId, is_there: bool) {
        let Some(element) = self.nodes.get(node).and_then(|n| n.element_data()) else {
            return;
        };
        if is_animation(element) {
            match is_there {
                true => self.smil.elements.insert(node),
                false => self.smil.elements.remove(&node),
            };
            self.smil.unread = true;
        } else if !self.smil.elements.is_empty() {
            let is_choice = element.name.ns == ns!(svg)
                && self.nodes[node]
                    .dom_parent()
                    .is_some_and(|p| super::build::is_switch(self, p));
            self.smil.unread |= is_choice || is_named_path(element);
        }
    }

    pub(crate) fn svg_animated_attribute_changed(&mut self, node: NodeId, name: &LocalName) {
        let smil = &mut self.smil;
        if smil.elements.is_empty() {
            return;
        }
        smil.stale |= smil.shown.contains_key(&node);
        let is_condition = matches!(&**name, "systemLanguage" | "requiredExtensions");
        let is_ours = is_condition
            || smil.elements.contains(&node)
            || (self.nodes.get(node).and_then(|n| n.element_data())).is_some_and(is_named_path);
        self.smil.unread |= is_ours;
    }

    /// Another element may have some id
    pub(crate) fn svg_animation_ids_changed(&mut self) {
        self.smil.unread |= !self.smil.elements.is_empty();
    }

    /// When they change the picture next though nothing else does, in seconds of the clock of the document: a time
    /// that is past while one runs
    pub(crate) fn svg_animations_wake_at(&self) -> Option<f64> {
        if self.smil.unread || self.smil.stale {
            return Some(self.animation_clock);
        }
        let wakes = |fragment: &Fragment| {
            let Clock::Running { zero } = fragment.clock else {
                return None;
            };
            let effects = &self.smil.effects;
            let at = (fragment.timeline).wakes(|node, part| effects.get(&node)?.next_step(part))?;
            Some(zero + seconds(at))
        };
        let times = self.smil.fragments.values().filter_map(wakes);
        times.reduce(f64::min)
    }

    /// Brings the animations to `now`, in seconds of the clock of the document, and what they animate
    /// to the values it has then
    pub(crate) fn sample_svg_animations(&mut self, now: f64) {
        if self.smil.elements.is_empty() && self.smil.shown.is_empty() {
            return;
        }
        let mut smil = std::mem::take(&mut self.smil);
        smil.read(self, now);
        let moved = smil.advance(now);
        if moved || std::mem::take(&mut smil.stale) {
            let shown = smil.values(self);
            let old = std::mem::replace(&mut smil.shown, shown);
            for (&node, new) in &smil.shown {
                let old = old.get(&node);
                if old != Some(new) {
                    self.show_animated(node, old, Some(new));
                }
            }
            for (&node, old) in &old {
                if !smil.shown.contains_key(&node) {
                    self.show_animated(node, Some(old), None);
                }
            }
        }
        self.smil = smil;
    }

    fn show_animated(&mut self, node: NodeId, old: Option<&Shown>, new: Option<&Shown>) {
        let nothing = Shown::default();
        let (old, new) = (old.unwrap_or(&nothing), new.unwrap_or(&nothing));
        if self.nodes.get(node).is_none() {
            return;
        }
        if old.styles != new.styles {
            self.acss_svg_effects_changed(node, new.styles.clone());
        }
        let attributes = old.attributes != new.attributes;
        if attributes {
            let list = new.attributes.iter();
            let list: Vec<_> = list
                .map(|(name, value)| (LocalName::from(&**name), value.clone()))
                .collect();
            let class = |of: &Shown| {
                let mut attributes = of.attributes.iter();
                attributes.find(|(n, _)| &**n == "class").cloned()
            };
            if let Some(element) = self.nodes[node].element_data_mut() {
                element.animated = (!list.is_empty()).then(|| list.into());
            }
            self.acss_animated_attributes_changed(node, class(old) != class(new));
        }
        // nobody sees that the style of what is not displayed is another one; it may be drawn by a <use>
        let unseen = old.styles != new.styles && self.nodes[node].style().is_none();
        if attributes || unseen || old.motions != new.motions {
            self.svg_drawn_anew(node);
        }
    }

    /// The transform that `<animateMotion>` gives the element `node`
    pub(crate) fn svg_motions(&self, node: NodeId) -> &[Motion] {
        self.smil
            .shown
            .get(&node)
            .map_or(&[], |shown| &shown.motions)
    }

    /// Lets the clocks of SVG animations wait for [`Self::start_svg_animations`]
    pub fn hold_svg_animations(&mut self) {
        self.smil.start = Start::Held;
    }

    /// The document is loaded: its SVG animations begin at `now`, in the seconds [`Self::resolve`] takes
    pub fn start_svg_animations(&mut self, now: f64) {
        self.smil.start = Start::AtOnce;
        for fragment in self.smil.fragments.values_mut() {
            fragment.start(now);
        }
        self.smil.stale = true;
    }

    /// The events of SVG animations since the last call, in the order they happened
    pub fn take_svg_animation_events(&mut self) -> Vec<SvgAnimationEvent> {
        std::mem::take(&mut self.smil.events)
    }

    /// Whether there are SVG animation elements in the document, or were until now
    pub fn has_svg_animations(&self) -> bool {
        let smil = &self.smil;
        !smil.elements.is_empty() || smil.unread || smil.untold
    }

    /// Whether [`Self::take_svg_animation_events`] or [`Self::take_svg_awaited`] has something new
    pub fn has_svg_animation_news(&self) -> bool {
        let smil = &self.smil;
        smil.unread || smil.untold || !smil.events.is_empty()
    }

    /// What the attribute `name` of `node` is while SVG animations change it. What they do to a property
    /// is in the computed style
    pub fn svg_animated_attribute(&self, node: NodeId, name: &str) -> Option<&str> {
        let element = self.nodes.get(node)?.element_data()?;
        let mut animated = element.animated.iter().flatten();
        let found = animated.find(|(n, _)| &**n == name);
        found.map(|(_, value)| value.as_str())
    }

    /// The events that SVG animations wait for, if that may have changed since the last call
    pub fn take_svg_awaited(&mut self, now: f64) -> Option<Vec<SvgAwaited>> {
        self.with_svg_animations(now, |smil, _| std::mem::take(&mut smil.untold))
            .then(|| self.svg_animations_await(now))
    }

    /// The events that SVG animations wait for
    pub fn svg_animations_await(&mut self, now: f64) -> Vec<SvgAwaited> {
        let mut out = Vec::new();
        self.with_svg_animations(now, |smil, _| {
            for fragment in smil.fragments.values() {
                let awaited = fragment.timeline.awaited();
                out.extend(awaited.map(|(animation, at, moment)| SvgAwaited {
                    animation,
                    at,
                    name: match moment {
                        Moment::Event { name, .. } => name.clone(),
                        Moment::Key(key) => key.to_string(),
                        _ => String::new(),
                    },
                }));
            }
        });
        out
    }

    /// An event `animation` waits for, as [`Self::svg_animations_await`] told, came
    pub fn svg_animation_event(&mut self, awaited: &SvgAwaited, now: f64) {
        let moment = match (awaited.at, awaited.name.chars().next()) {
            (None, Some(key)) => Moment::Key(key),
            _ => Moment::Event {
                id: None,
                name: awaited.name.clone(),
            },
        };
        self.with_svg_animations(now, |smil, _| {
            if let Some((timeline, time)) = smil.of(awaited.animation, now) {
                timeline.happened(awaited.animation, awaited.at, &moment, time);
                smil.stale = true;
            }
        });
    }

    /// `beginElementAt()` and `endElementAt()`: `offset` is in seconds
    pub fn give_svg_animation(&mut self, animation: NodeId, begin: bool, offset: f64, now: f64) {
        self.with_svg_animations(now, |smil, _| {
            if let Some((timeline, time)) = smil.of(animation, now) {
                timeline.give(animation, begin, after(time, from_seconds(offset)));
                smil.stale = true;
            }
        });
    }

    /// The seconds since the start of the document fragment of the outermost `<svg>` `svg`
    pub fn svg_time(&mut self, svg: NodeId, now: f64) -> f64 {
        let time = self.with_svg_animations(now, |smil, _| smil.fragment(svg, now).clock.time(now));
        seconds(time)
    }

    pub fn svg_is_paused(&mut self, svg: NodeId, now: f64) -> bool {
        self.with_svg_animations(now, |smil, _| {
            let clock = smil.fragment(svg, now).clock;
            matches!(
                clock,
                Clock::Paused { .. } | Clock::Waiting { paused: true, .. }
            )
        })
    }

    pub fn pause_svg(&mut self, svg: NodeId, pause: bool, now: f64) {
        self.with_svg_animations(now, |smil, _| {
            let fragment = smil.fragment(svg, now);
            fragment.clock = match (fragment.clock, pause) {
                (Clock::Waiting { at, .. }, paused) => Clock::Waiting { at, paused },
                (clock @ Clock::Running { .. }, true) => Clock::Paused {
                    at: clock.time(now),
                },
                (Clock::Paused { at }, false) => Clock::Running {
                    zero: now - seconds(at),
                },
                (clock, _) => clock,
            };
            smil.stale = true;
        });
    }

    /// `setCurrentTime()`: what is skipped does not happen
    pub fn seek_svg(&mut self, svg: NodeId, time: f64, now: f64) {
        let to = from_seconds(time.max(0.0));
        self.with_svg_animations(now, |smil, _| {
            let fragment = smil.fragment(svg, now);
            fragment.clock = match fragment.clock {
                Clock::Waiting { paused, .. } => Clock::Waiting { at: to, paused },
                Clock::Paused { .. } => Clock::Paused { at: to },
                Clock::Running { .. } => Clock::Running {
                    zero: now - seconds(to),
                },
            };
            fragment.timeline.seek(to);
            smil.stale = true;
        });
    }

    /// When the interval that `animation` is in or waits for begins
    pub fn svg_animation_start(&mut self, animation: NodeId, now: f64) -> Option<f64> {
        self.with_svg_animations(now, |smil, _| {
            smil.advance(now);
            smil.stale = true;
            let (timeline, _) = smil.of(animation, now)?;
            timeline.start_time(animation).map(seconds)
        })
    }

    /// The simple duration of `animation` in seconds, if it is not indefinite
    pub fn svg_animation_duration(&self, animation: NodeId) -> Option<f64> {
        let element = self.nodes.get(animation)?.element_data()?;
        let spec = Spec::read(|name| element.attr(LocalName::from(name)));
        let simple = spec.simple_duration();
        (simple != INDEFINITE).then(|| seconds(simple))
    }

    /// The element `animation` animates, whether that has the attribute or not
    pub fn svg_animation_target(&self, animation: NodeId) -> Option<NodeId> {
        let element = self.nodes.get(animation)?.element_data()?;
        let target = match super::href(element) {
            Some(link) => element_near(self, animation, link.trim().strip_prefix('#')?),
            None => self.nodes[animation].dom_parent(),
        }?;
        super::build::svg_element(self, target).map(|_| target)
    }

    fn with_svg_animations<T>(&mut self, now: f64, run: impl FnOnce(&mut Smil, &Self) -> T) -> T {
        let mut smil = std::mem::take(&mut self.smil);
        smil.read(self, now);
        let out = run(&mut smil, self);
        self.smil = smil;
        out
    }
}

impl Fragment {
    fn start(&mut self, now: f64) {
        if let Clock::Waiting { at, paused } = self.clock {
            self.clock = match paused {
                true => Clock::Paused { at },
                false => Clock::Running {
                    zero: now - seconds(at),
                },
            };
            self.timeline.start(at, !paused);
        }
    }
}

impl Smil {
    /// The fragment of the outermost `<svg>` `svg`
    fn fragment(&mut self, svg: NodeId, now: f64) -> &mut Fragment {
        let start = self.start;
        self.fragments.entry(svg).or_insert_with(|| {
            let mut fragment = Fragment {
                clock: Clock::Waiting {
                    at: 0,
                    paused: false,
                },
                timeline: Timeline::default(),
            };
            if start == Start::AtOnce {
                fragment.start(now);
            }
            fragment
        })
    }

    /// The timeline that has `animation`, and the time there
    fn of(&mut self, animation: NodeId, now: f64) -> Option<(&mut Timeline, Time)> {
        let mut fragments = self.fragments.values_mut();
        let fragment = fragments.find(|f| f.timeline.spec(animation).is_some())?;
        Some((&mut fragment.timeline, fragment.clock.time(now)))
    }

    /// Finds what the animation elements say, if that may have changed
    fn read(&mut self, doc: &BaseDocument, now: f64) {
        if !std::mem::take(&mut self.unread) {
            return;
        }
        self.stale = true;
        self.untold = true;
        self.effects.clear();
        let mut elements: Vec<NodeId> = self.elements.iter().copied().collect();
        elements.sort_by(|&a, &b| doc.tree_order(a, b));
        let mut of_svg: HashMap<NodeId, Vec<Entry>> = HashMap::default();
        for node in elements {
            let Some(element) = doc.nodes.get(node).and_then(|n| n.element_data()) else {
                continue;
            };
            let Some(svg) = doc.outermost_svg(node) else {
                continue;
            };
            if !super::build::is_chosen(doc, node) {
                continue;
            }
            let target = doc.svg_animation_target(node);
            let on = target.and_then(|id| Some((id, super::build::svg_element(doc, id)?)));
            if let Some(effect) = on.and_then(|on| Effect::read(element, on, path_of(doc, node))) {
                self.effects.insert(node, effect);
            }
            let spec = Spec::read(|name| element.attr(LocalName::from(name)));
            let named = |id: &str| element_near(doc, node, id);
            let bases = [&spec.begin, &spec.end].map(|list| {
                let base = |c: &clock::Condition| match &c.moment {
                    Moment::Sync { id, .. } => named(id),
                    Moment::Repeat { id: Some(id), .. } | Moment::Event { id: Some(id), .. } => {
                        named(id)
                    }
                    Moment::Repeat { id: None, .. } => Some(node),
                    Moment::Event { id: None, .. } => target,
                    _ => None,
                };
                list.iter().map(base).collect()
            });
            let entry = Entry { node, spec, bases };
            of_svg.entry(svg).or_default().push(entry);
        }
        self.fragments.retain(|svg, _| {
            let node = doc.nodes.get(*svg);
            node.is_some_and(|node| node.flags.is_in_document())
        });
        for svg in of_svg.keys() {
            self.fragment(*svg, now);
        }
        for (svg, fragment) in &mut self.fragments {
            let entries = of_svg.remove(svg).unwrap_or_default();
            if !entries.is_empty() || !fragment.timeline.is_empty() {
                fragment.timeline.set(entries);
            }
        }
    }

    /// Brings every clock to `now`; whether one moved
    fn advance(&mut self, now: f64) -> bool {
        let mut moved = false;
        for fragment in self.fragments.values_mut() {
            if fragment.timeline.is_empty() || !fragment.timeline.has_started() {
                continue;
            }
            let time = fragment.clock.time(now);
            moved |= time != fragment.timeline.now();
            fragment.timeline.advance(time);
            let fired = fragment.timeline.take_fired().into_iter();
            self.events
                .extend(fired.map(|(node, phase)| SvgAnimationEvent { node, phase }));
        }
        let over = self.events.len().saturating_sub(EVENTS);
        self.events.drain(..over);
        moved
    }

    /// What the elements that are animated show now
    fn values(&mut self, doc: &BaseDocument) -> HashMap<NodeId, Shown> {
        let mut out: HashMap<NodeId, Shown> = HashMap::default();
        for fragment in self.fragments.values() {
            for (animation, progress) in fragment.timeline.sandwich() {
                let Some(effect) = self.effects.get(&animation) else {
                    continue;
                };
                let Some(target) = super::build::svg_element(doc, effect.target) else {
                    continue;
                };
                let own = |name: &str| match name {
                    "href" => super::href(target),
                    name => target.attr(LocalName::from(name)),
                };
                let unstyled = std::cell::Cell::new(false);
                let sizes = |along, unit: &str| {
                    if let Some(px) = super::units::Length::parse(&format!("1{unit}"))?.absolute() {
                        return Some(px);
                    }
                    let size = super::measure::unit_size(doc, effect.target, along, unit);
                    unstyled.set(unstyled.get() || size.is_none());
                    size
                };
                let shown = out.entry(effect.target).or_default();
                effect.apply(progress, own, &sizes, shown);
                // before the first layout nothing has a size; the next frame has it
                self.stale |= unstyled.get() && doc.svg_style(effect.target).is_none();
            }
        }
        out.retain(|_, shown| *shown != Shown::default());
        out
    }
}

/// What the `<mpath>` in the animation `node` names, if there is one
fn path_of(doc: &BaseDocument, node: NodeId) -> Option<Option<NodeId>> {
    let mut children = doc.nodes[node].dom_children().iter();
    let path = children.find_map(|&child| {
        let element = doc.nodes.get(child)?.element_data()?;
        is_named_path(element).then_some((child, element))
    });
    let (at, path) = path?;
    let link = super::href(path)?;
    let named = link.trim().strip_prefix('#');
    Some(named.and_then(|id| element_near(doc, at, id)))
}
