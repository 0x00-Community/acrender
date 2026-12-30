//! When the animations of one SVG document fragment begin, repeat and end (SMIL 3.0 § 5.4 and 5.6).
//!
//! An animation has one interval at a time: the one it is in or waits for. Intervals are looked for
//! in the instance times of the `begin` and `end` lists, which the times written there give, and
//! events, scripts and the intervals of other animations. [`Timeline::advance`] goes from one change
//! to the next in the order of time, so the changes that follow from one another are seen whatever
//! the time between two frames is.

use crate::maps::{HashMap, HashSet};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, VecDeque};

use super::clock::{Condition, INDEFINITE, Moment, Time, after, clock_value, conditions, is_space};
use crate::traits::node_id::NodeId;

/// How much is looked at in one step of the clock, about; animations that begin one another without
/// time passing would have no last change
const WORK: usize = 400_000;
/// How many times events and scripts give one list, and how many other animations do
const GIVEN: usize = 1_000;
/// So many instance times are gone through while one animation is looked at
const TIMES_AT_ONCE: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Restart {
    #[default]
    Always,
    WhenNotActive,
    Never,
}

/// The timing attributes of an animation
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spec {
    pub(crate) begin: Vec<Condition>,
    pub(crate) end: Vec<Condition>,
    /// The simple duration; [`INDEFINITE`] if there is none
    pub(crate) dur: Option<Time>,
    /// `f64::INFINITY` is `indefinite`
    pub(crate) repeat_count: Option<f64>,
    pub(crate) repeat_dur: Option<Time>,
    pub(crate) min: Time,
    pub(crate) max: Time,
    pub(crate) restart: Restart,
    pub(crate) freezes: bool,
}

impl Default for Spec {
    fn default() -> Self {
        let start = Condition {
            moment: Moment::Start,
            offset: 0,
        };
        Self {
            begin: vec![start],
            end: Vec::new(),
            dur: None,
            repeat_count: None,
            repeat_dur: None,
            min: 0,
            max: INDEFINITE,
            restart: Restart::Always,
            freezes: false,
        }
    }
}

impl Spec {
    /// From the attributes of an element
    pub(crate) fn read<'a>(attr: impl Fn(&str) -> Option<&'a str>) -> Self {
        let duration = |name| match attr(name)?.trim_matches(is_space) {
            "indefinite" => Some(INDEFINITE),
            text => clock_value(text).filter(|&time| time > 0),
        };
        let list = |name| attr(name).map(conditions);
        Self {
            begin: list("begin").unwrap_or_else(|| Self::default().begin),
            end: list("end").unwrap_or_default(),
            dur: duration("dur"),
            repeat_count: attr("repeatCount").and_then(|text| {
                let text = text.trim_matches(is_space);
                match text {
                    "indefinite" => Some(f64::INFINITY),
                    _ => super::super::units::number(text).filter(|&count| count > 0.0),
                }
            }),
            repeat_dur: duration("repeatDur"),
            min: attr("min").and_then(clock_value).unwrap_or(0),
            max: duration("max").unwrap_or(INDEFINITE),
            restart: match attr("restart") {
                Some("never") => Restart::Never,
                Some("whenNotActive") => Restart::WhenNotActive,
                _ => Restart::Always,
            },
            freezes: attr("fill") == Some("freeze"),
        }
    }

    pub(crate) fn simple_duration(&self) -> Time {
        self.dur.unwrap_or(INDEFINITE)
    }

    /// How long it lasts with its repetitions
    fn repeating_duration(&self) -> Time {
        let simple = self.simple_duration();
        if self.repeat_count.is_none() && self.repeat_dur.is_none() {
            return simple;
        }
        let counted = match self.repeat_count {
            Some(count) if count.is_finite() && simple != INDEFINITE => {
                super::clock::from_seconds(super::clock::seconds(simple) * count)
            }
            _ => INDEFINITE,
        };
        counted.min(self.repeat_dur.unwrap_or(INDEFINITE))
    }

    /// The end of an active duration from `begin` that is told to end at `end`
    fn active_end(&self, begin: Time, end: Time) -> Time {
        let until = match end {
            INDEFINITE => INDEFINITE,
            end => end.saturating_sub(begin),
        };
        let only_end =
            self.dur.is_none() && self.repeat_count.is_none() && self.repeat_dur.is_none();
        let duration = match only_end {
            true => until,
            false => until.min(self.repeating_duration()),
        };
        let (min, max) = match self.min > self.max {
            true => (0, INDEFINITE),
            false => (self.min, self.max),
        };
        after(begin, duration.max(min).min(max))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Origin {
    /// The attribute
    Written,
    /// An event, a key or a script
    Given,
    /// The interval `serial` of `base`, by the condition `at` of the list
    Sync {
        base: NodeId,
        serial: u64,
        at: usize,
    },
    /// A repetition of `base`
    Repeat { base: NodeId, at: usize },
}

#[derive(Clone, Copy, Debug)]
struct Instance {
    time: Time,
    origin: Origin,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Interval {
    begin: Time,
    end: Time,
    serial: u64,
}

/// The instance times of a `begin` or `end` list, in the order of time
#[derive(Clone, Debug, Default)]
struct Instances(Vec<Instance>);

impl Instances {
    fn written(conditions: &[Condition]) -> Self {
        let mut out = Self::default();
        for condition in conditions {
            if condition.moment == Moment::Start {
                out.0.push(Instance {
                    time: condition.offset,
                    origin: Origin::Written,
                });
            }
        }
        out.0.sort_by_key(|i| i.time);
        out
    }

    fn insert(&mut self, time: Time, origin: Origin) {
        let at = self.0.partition_point(|i| i.time <= time);
        self.0.insert(at, Instance { time, origin });
        if origin == Origin::Written {
            return;
        }
        let is_given = origin == Origin::Given;
        let is_like =
            |i: &Instance| i.origin != Origin::Written && (i.origin == Origin::Given) == is_given;
        if self.0.iter().filter(|i| is_like(i)).count() > GIVEN {
            let first = self.0.iter().position(is_like);
            first.map(|first| self.0.remove(first));
        }
    }

    /// The first time that is not before `time`
    fn from(&self, time: Time) -> Option<Time> {
        let at = self.0.partition_point(|i| i.time < time);
        self.0.get(at).map(|i| i.time)
    }

    /// The first time after `time`
    fn after(&self, time: Time) -> Option<Time> {
        let at = self.0.partition_point(|i| i.time <= time);
        self.0.get(at).map(|i| i.time)
    }

    fn keep(&mut self, keeps: impl Fn(&Instance) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(keeps);
        before != self.0.len()
    }

    /// Whether the time that `origin` gives is not `time` already; it is then
    fn put(&mut self, origin: Origin, time: Option<Time>) -> bool {
        let present = self.0.iter().find(|i| i.origin == origin).map(|i| i.time);
        if present == time {
            return false;
        }
        self.0.retain(|i| i.origin != origin);
        if let Some(time) = time {
            self.insert(time, origin);
        }
        true
    }
}

/// Another animation that takes times from one
#[derive(Clone, Copy, Debug)]
struct Dependent {
    index: usize,
    /// Whether it is the `begin` list that has it
    begin: bool,
    at: usize,
}

struct Animation {
    node: NodeId,
    spec: Spec,
    /// The animations its `begin` and `end` conditions name, by their place in the list
    bases: [Vec<Option<NodeId>>; 2],
    begins: Instances,
    ends: Instances,
    /// The interval it is in or waits for
    current: Option<Interval>,
    /// The last interval that ended
    previous: Option<Interval>,
    active: bool,
    /// The repetition the last `repeat` was told for
    told: u32,
    /// The last repetition others took a time from
    counted: u32,
    dependents: Vec<Dependent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Begin,
    End,
    /// The number of the repetition that starts
    Repeat(u32),
}

/// Where an animation that has an effect is
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Progress {
    /// The begin of the interval, which decides whose effect is over whose
    pub(crate) since: Time,
    /// How much of the simple duration has passed
    pub(crate) part: f64,
    pub(crate) repetition: u32,
}

/// An animation as [`Timeline::set`] takes it: what `begin` and `end` name, by the place in the list
pub(crate) struct Entry {
    pub(crate) node: NodeId,
    pub(crate) spec: Spec,
    pub(crate) bases: [Vec<Option<NodeId>>; 2],
}

#[derive(Default)]
pub(crate) struct Timeline {
    animations: Vec<Animation>,
    index: HashMap<NodeId, usize>,
    /// The time everything was brought to; there is none before the clock starts
    now: Option<Time>,
    serial: u64,
    fired: Vec<(NodeId, Phase)>,
    /// Those that were looked at again since [`Self::catch_up`] last asked when they change next
    touched: Vec<usize>,
    warned: bool,
}

impl Animation {
    fn new(entry: Entry) -> Self {
        Self {
            node: entry.node,
            begins: Instances::written(&entry.spec.begin),
            ends: Instances::written(&entry.spec.end),
            spec: entry.spec,
            bases: entry.bases,
            current: None,
            previous: None,
            active: false,
            told: 0,
            counted: 0,
            dependents: Vec::new(),
        }
    }

    /// The end of an interval from `begin`, if one can begin there
    fn end_of(&self, begin: Time) -> Option<Time> {
        let end = match self.ends.from(begin) {
            Some(end) => end,
            None => {
                let open = |c: &Condition| {
                    !matches!(
                        c.moment,
                        Moment::Start | Moment::Indefinite | Moment::Sync { .. }
                    )
                };
                if !self.ends.0.is_empty() && !self.spec.end.iter().any(open) {
                    return None;
                }
                INDEFINITE
            }
        };
        Some(self.spec.active_end(begin, end))
    }

    /// The interval after the one before, or the first one, which ends after the start
    fn next_interval(&self) -> Option<(Time, Time)> {
        let mut begins = match self.previous {
            Some(_) if self.spec.restart == Restart::Never => return None,
            Some(last) if last.end == last.begin => self.begins.after(last.end),
            Some(last) => self.begins.from(last.end),
            None => self.begins.0.first().map(|i| i.time),
        };
        while let Some(begin) = begins {
            let end = self.end_of(begin)?;
            if self.previous.is_some() || end > 0 {
                return Some((begin, end));
            }
            begins = match end == begin {
                true => self.begins.after(end),
                false => self.begins.from(end),
            };
        }
        None
    }

    /// When a begin cuts the interval it is in short
    fn restarts(&self, current: Interval) -> Option<Time> {
        if self.spec.restart != Restart::Always {
            return None;
        }
        self.begins.after(current.begin)
    }

    /// The time of the repetition `count` of `current`, if it comes to it
    fn repeats_at(&self, current: Interval, count: u32) -> Option<Time> {
        let simple = self.spec.simple_duration();
        if simple == INDEFINITE || simple == 0 {
            return None;
        }
        let time = current
            .begin
            .checked_add(simple.checked_mul(i64::from(count))?)?;
        let last = after(current.begin, self.spec.repeating_duration()).min(current.end);
        (time < last).then_some(time)
    }

    /// The repetition others wait for next
    fn counts(&self, current: Interval, waited: &[u32]) -> Option<(u32, Time)> {
        let count = *waited.iter().filter(|&&n| n > self.counted).min()?;
        Some((count, self.repeats_at(current, count)?))
    }

    fn waited(&self, all: &[Animation]) -> Vec<u32> {
        let counts = self.dependents.iter().filter_map(|d| {
            let of = &all[d.index].spec;
            let list = if d.begin { &of.begin } else { &of.end };
            match list[d.at].moment {
                Moment::Repeat { count, .. } => Some(count),
                _ => None,
            }
        });
        counts.collect()
    }

    fn progress(&self, now: Time) -> Option<Progress> {
        let repeating = self.spec.repeating_duration();
        let (interval, passed) = match (self.current, self.previous) {
            (Some(current), _) if self.active => (current, now.saturating_sub(current.begin)),
            (_, Some(last)) if self.spec.freezes => (last, last.end.saturating_sub(last.begin)),
            _ => return None,
        };
        // the time `min` adds is not filled
        if self.active && passed >= repeating && !self.spec.freezes {
            return None;
        }
        let ended = !self.active || passed >= repeating;
        let passed = passed.min(repeating).max(0);
        let simple = self.spec.simple_duration();
        let (part, repetition) = match simple {
            INDEFINITE => (0.0, 0),
            0 => (1.0, 0),
            _ => {
                let (count, rest) = (passed / simple, passed % simple);
                match ended && rest == 0 && count > 0 {
                    true => (1.0, count - 1),
                    false => (rest as f64 / simple as f64, count),
                }
            }
        };
        Some(Progress {
            since: interval.begin,
            part,
            repetition: u32::try_from(repetition).unwrap_or(u32::MAX),
        })
    }

    fn repetition(&self, now: Time) -> u32 {
        match (self.current, self.spec.simple_duration()) {
            (Some(current), simple) if self.active && simple != INDEFINITE && simple > 0 => {
                let last = self.spec.repeating_duration();
                let passed = now
                    .saturating_sub(current.begin)
                    .min(last.saturating_sub(1));
                u32::try_from(passed.max(0) / simple).unwrap_or(u32::MAX)
            }
            _ => 0,
        }
    }
}

impl Timeline {
    pub(crate) fn is_empty(&self) -> bool {
        self.animations.is_empty()
    }

    pub(crate) fn has_started(&self) -> bool {
        self.now.is_some()
    }

    pub(crate) fn now(&self) -> Time {
        self.now.unwrap_or(0)
    }

    /// Takes the animations there are now, in the order of the document. One that was there goes on;
    /// a new one is where it would be if it had been there from the start
    pub(crate) fn set(&mut self, entries: Vec<Entry>) {
        let mut old: HashMap<NodeId, Animation> = std::mem::take(&mut self.animations)
            .into_iter()
            .map(|a| (a.node, a))
            .collect();
        let mut work = VecDeque::new();
        let mut fresh = Vec::new();
        for (index, entry) in entries.into_iter().enumerate() {
            let animation = match old.remove(&entry.node) {
                None => {
                    fresh.push(index);
                    Animation::new(entry)
                }
                Some(mut kept) => {
                    kept.dependents.clear();
                    if kept.spec != entry.spec || kept.bases != entry.bases {
                        work.push_back(index);
                        kept.take(entry);
                    }
                    kept
                }
            };
            self.animations.push(animation);
        }
        self.index = (self.animations.iter().enumerate())
            .map(|(index, a)| (a.node, index))
            .collect();
        self.connect();
        let mut left = WORK;
        for index in 0..self.animations.len() {
            work.extend(self.publish(index, &mut left));
        }
        work.extend(&fresh);
        self.settle(work, &mut left);
        if let Some(now) = self.now {
            let before = self.states(&fresh);
            self.catch_up(now, &mut left);
            // what the new ones went through before now happened to nobody
            let is_new: HashSet<usize> = fresh.into_iter().collect();
            self.fired.retain(|(node, _)| {
                let index = self.index.get(node);
                index.is_none_or(|index| !is_new.contains(index))
            });
            self.tell_difference(&before);
        }
    }

    /// Finds whose times each takes
    fn connect(&mut self) {
        for index in 0..self.animations.len() {
            let animation = &self.animations[index];
            let mut links = Vec::new();
            for (begin, bases) in [(true, &animation.bases[0]), (false, &animation.bases[1])] {
                for (at, base) in bases.iter().enumerate() {
                    if let Some(&base) = base.as_ref().and_then(|base| self.index.get(base)) {
                        links.push((base, Dependent { index, begin, at }));
                    }
                }
            }
            for (base, dependent) in links {
                self.animations[base].dependents.push(dependent);
            }
        }
    }

    /// Gives `dependent` the time of the interval that `base` has; whether that changed something
    fn follow(&mut self, base: usize, dependent: Dependent) -> bool {
        let of = &self.animations[base];
        let (node, interval) = (of.node, of.current.or(of.previous));
        let to = &mut self.animations[dependent.index];
        let (conditions, instances) = match dependent.begin {
            true => (&to.spec.begin, &mut to.begins),
            false => (&to.spec.end, &mut to.ends),
        };
        let condition = &conditions[dependent.at];
        let Moment::Sync { begin, .. } = condition.moment else {
            return false;
        };
        let Some(interval) = interval else {
            return false;
        };
        let origin = Origin::Sync {
            base: node,
            serial: interval.serial,
            at: dependent.at,
        };
        let time = if begin { interval.begin } else { interval.end };
        let time = (time != INDEFINITE).then(|| after(time, condition.offset));
        instances.put(origin, time)
    }

    /// Takes the times an interval that is not to come gave
    fn withdraw(&mut self, base: usize, serial: u64) -> Vec<usize> {
        let node = self.animations[base].node;
        let mut changed = Vec::new();
        for dependent in self.animations[base].dependents.clone() {
            let to = &mut self.animations[dependent.index];
            let instances = if dependent.begin {
                &mut to.begins
            } else {
                &mut to.ends
            };
            let gone = |i: &Instance| matches!(i.origin, Origin::Sync { base, serial: s, .. } if base == node && s == serial);
            if instances.keep(|i| !gone(i)) {
                changed.push(dependent.index);
            }
        }
        changed
    }

    /// Tells the dependents of `base` about its interval
    fn publish(&mut self, base: usize, left: &mut usize) -> Vec<usize> {
        let mut changed = Vec::new();
        for dependent in self.animations[base].dependents.clone() {
            if *left == 0 {
                break;
            }
            self.pay_for(dependent.index, left);
            if self.follow(base, dependent) {
                changed.push(dependent.index);
            }
        }
        changed
    }

    /// Takes off `left` what looking at the animation `index` once costs
    fn pay_for(&self, index: usize, left: &mut usize) {
        let animation = &self.animations[index];
        let times = animation.begins.0.len() + animation.ends.0.len();
        let cost = 1 + animation.dependents.len() + times / TIMES_AT_ONCE;
        *left = left.saturating_sub(cost);
    }

    /// Looks for the intervals of the animations in `work`, whose instance times changed, and of
    /// those that depend on them
    fn settle(&mut self, work: VecDeque<usize>, left: &mut usize) {
        let mut waiting = HashSet::default();
        let mut work: VecDeque<usize> = work.into_iter().filter(|i| waiting.insert(*i)).collect();
        while let Some(index) = work.pop_front() {
            if *left == 0 {
                return;
            }
            waiting.remove(&index);
            self.pay_for(index, left);
            self.touched.push(index);
            let changed = self.revise(index, left);
            work.extend(changed.into_iter().filter(|i| waiting.insert(*i)));
        }
    }

    fn revise(&mut self, index: usize, left: &mut usize) -> Vec<usize> {
        let now = self.now();
        let animation = &mut self.animations[index];
        if animation.active {
            let Some(current) = animation.current else {
                return Vec::new();
            };
            let end = animation.end_of(current.begin).unwrap_or(now);
            // what is over cannot end earlier than now
            let end = if end < now { now.min(current.end) } else { end };
            if end == current.end {
                return Vec::new();
            }
            animation.current = Some(Interval { end, ..current });
            return self.publish(index, left);
        }
        let next = animation.next_interval();
        let old = animation.current;
        if old.map(|i| (i.begin, i.end)) == next {
            return Vec::new();
        }
        animation.current = None;
        let mut changed = match old {
            Some(old) => self.withdraw(index, old.serial),
            None => Vec::new(),
        };
        if let Some((begin, end)) = next {
            self.serial += 1;
            self.animations[index].current = Some(Interval {
                begin,
                end,
                serial: self.serial,
            });
            changed.extend(self.publish(index, left));
        }
        changed
    }

    /// When something happens to the animation next
    fn next_change(&self, index: usize) -> Option<Time> {
        let animation = &self.animations[index];
        let current = animation.current?;
        if !animation.active {
            return Some(current.begin);
        }
        let waited = match animation.dependents.is_empty() {
            true => Vec::new(),
            false => animation.waited(&self.animations),
        };
        let counted = animation.counts(current, &waited).map(|(_, time)| time);
        let ends = [animation.restarts(current), counted];
        let first = ends.into_iter().flatten().fold(current.end, Time::min);
        (first != INDEFINITE).then_some(first)
    }

    /// Goes through the changes up to `to`
    fn catch_up(&mut self, to: Time, left: &mut usize) {
        // what ends at a time does before others begin at it
        let due = |all: &Self, index: usize| {
            let time = all.next_change(index).filter(|&time| time <= to)?;
            Some(Reverse((time, !all.animations[index].active, index)))
        };
        let all = 0..self.animations.len();
        let mut changes: BinaryHeap<_> = all.filter_map(|index| due(self, index)).collect();
        self.touched.clear();
        let mut time = Time::MIN;
        while let Some(change) = changes.pop() {
            if *left == 0 {
                return;
            }
            let Reverse((at, _, index)) = change;
            // it changed since, and is there again with what it is now
            if due(self, index) != Some(change) {
                continue;
            }
            time = time.max(at);
            self.pay_for(index, left);
            self.step(index, time, left);
            changes.extend(due(self, index));
            for other in std::mem::take(&mut self.touched) {
                changes.extend(due(self, other).filter(|_| other != index));
            }
        }
    }

    fn step(&mut self, index: usize, time: Time, left: &mut usize) {
        let animation = &mut self.animations[index];
        let Some(mut current) = animation.current else {
            return;
        };
        let node = animation.node;
        if !animation.active {
            animation.active = true;
            (animation.told, animation.counted) = (0, 0);
            self.fired.push((node, Phase::Begin));
            return;
        }
        let mut work = VecDeque::new();
        let restart = animation.restarts(current);
        if let Some(restart) = restart.filter(|&at| at <= time && at < current.end) {
            current.end = restart;
            animation.current = Some(current);
            work.extend(self.publish(index, left));
        }
        let animation = &mut self.animations[index];
        if current.end <= time {
            animation.active = false;
            animation.previous = Some(current);
            animation.current = None;
            // the times that are over; a script or an event is remembered for going back
            let past = |i: &Instance| {
                i.time < current.begin && !matches!(i.origin, Origin::Written | Origin::Given)
            };
            animation.begins.keep(|i| !past(i));
            animation.ends.keep(|i| !past(i));
            self.fired.push((node, Phase::End));
            work.push_back(index);
        } else {
            let waited = self.animations[index].waited(&self.animations);
            let animation = &mut self.animations[index];
            if let Some((count, at)) = animation.counts(current, &waited) {
                animation.counted = count;
                work.extend(self.repeated(index, count, at));
            }
        }
        self.settle(work, left);
    }

    /// Gives the time of the repetition `count` of `base` to those that wait for it
    fn repeated(&mut self, base: usize, count: u32, time: Time) -> Vec<usize> {
        let node = self.animations[base].node;
        let mut changed = Vec::new();
        for dependent in self.animations[base].dependents.clone() {
            let to = &mut self.animations[dependent.index];
            let (conditions, instances) = match dependent.begin {
                true => (&to.spec.begin, &mut to.begins),
                false => (&to.spec.end, &mut to.ends),
            };
            let condition = &conditions[dependent.at];
            if matches!(condition.moment, Moment::Repeat { count: of, .. } if of == count) {
                let origin = Origin::Repeat {
                    base: node,
                    at: dependent.at,
                };
                instances.insert(after(time, condition.offset), origin);
                changed.push(dependent.index);
            }
        }
        changed
    }

    /// Starts the clock at `at`; what is over by then is over. What repeated before is one repetition
    /// on a clock that runs, and none on one that was paused there
    pub(crate) fn start(&mut self, at: Time, runs: bool) {
        if self.now.is_some() {
            return;
        }
        self.now = Some(at);
        self.seek(at);
        if !runs {
            return;
        }
        for (node, phase) in std::mem::take(&mut self.fired) {
            self.fired.push((node, phase));
            let begun = self.index.get(&node).filter(|_| phase == Phase::Begin);
            let repeated = begun.map_or(0, |&index| self.animations[index].told);
            if repeated > 0 {
                self.fired.push((node, Phase::Repeat(repeated)));
            }
        }
    }

    /// Lets time pass up to `to`
    pub(crate) fn advance(&mut self, to: Time) {
        let Some(now) = self.now else { return };
        if to < now {
            return self.seek(to);
        }
        let mut left = WORK;
        self.catch_up(to, &mut left);
        if left == 0 && !std::mem::replace(&mut self.warned, true) {
            log::warn!(
                "acdom: SVG animations begin one another without end; some of it is left out"
            );
        }
        self.now = Some(to);
        for animation in &mut self.animations {
            let repetition = animation.repetition(to);
            if repetition != animation.told {
                animation.told = repetition;
                if repetition > 0 {
                    let phase = Phase::Repeat(repetition);
                    self.fired.push((animation.node, phase));
                }
            }
        }
    }

    /// Goes to `to` at once: only what is different there is told
    pub(crate) fn seek(&mut self, to: Time) {
        let Some(now) = self.now else { return };
        let all: Vec<usize> = (0..self.animations.len()).collect();
        let before = self.states(&all);
        let fired = std::mem::take(&mut self.fired);
        let mut left = WORK;
        if to < now {
            self.reset(&mut left);
        }
        self.catch_up(to, &mut left);
        self.now = Some(to);
        self.fired = fired;
        self.tell_difference(&before);
    }

    /// Everything is as it was before the start, but for the times scripts and events gave
    fn reset(&mut self, left: &mut usize) {
        self.now = Some(0);
        for animation in &mut self.animations {
            let stays = |i: &Instance| matches!(i.origin, Origin::Written | Origin::Given);
            animation.begins.keep(stays);
            animation.ends.keep(stays);
            (animation.current, animation.previous) = (None, None);
            animation.active = false;
        }
        self.settle((0..self.animations.len()).collect(), left);
    }

    /// When the interval each of `of` is in began
    fn states(&self, of: &[usize]) -> Vec<(usize, Option<Time>)> {
        let state = |&index: &usize| {
            let animation = &self.animations[index];
            let current = animation.current.filter(|_| animation.active);
            (index, current.map(|i| i.begin))
        };
        of.iter().map(state).collect()
    }

    /// Tells what began and what ended; a repetition that was gone to is none that came (Chrome 159)
    fn tell_difference(&mut self, before: &[(usize, Option<Time>)]) {
        let now = self.now();
        for &(index, was) in before {
            let animation = &mut self.animations[index];
            let is = animation.current.filter(|_| animation.active);
            animation.told = animation.repetition(now);
            let node = animation.node;
            let mut tell = |phase| self.fired.push((node, phase));
            match (was, is) {
                (Some(begin), Some(is)) if begin == is.begin => {}
                (was, is) => {
                    if was.is_some() {
                        tell(Phase::End);
                    }
                    if is.is_some() {
                        tell(Phase::Begin);
                    }
                }
            }
        }
    }

    /// A script begins the animation at `time`, or ends it if it is active
    pub(crate) fn give(&mut self, node: NodeId, begin: bool, time: Time) {
        let Some(&index) = self.index.get(&node) else {
            return;
        };
        let animation = &mut self.animations[index];
        match begin {
            true => animation.begins.insert(time, Origin::Given),
            false if animation.active => animation.ends.insert(time, Origin::Given),
            false => return,
        }
        let mut left = WORK;
        self.settle(VecDeque::from([index]), &mut left);
    }

    /// Something that the lists of `node` may wait for happened at `time`: an event at `base`, or a key.
    /// It begins an animation or ends it, not both (SMIL 3.0 § 5.4.5, "Event sensitivity")
    pub(crate) fn happened(
        &mut self,
        node: NodeId,
        base: Option<NodeId>,
        what: &Moment,
        time: Time,
    ) {
        let Some(&index) = self.index.get(&node) else {
            return;
        };
        let animation = &mut self.animations[index];
        let is_it = |moment: &Moment, of: Option<NodeId>| match (moment, what) {
            (Moment::Event { name, .. }, Moment::Event { name: other, .. }) => {
                name == other && of == base
            }
            (Moment::Key(key), Moment::Key(other)) => key == other,
            _ => false,
        };
        let times = |list: &[Condition], bases: &[Option<NodeId>]| {
            let of = list.iter().zip(bases);
            let matching = of.filter(|(c, of)| is_it(&c.moment, **of));
            matching
                .map(|(c, _)| after(time, c.offset))
                .collect::<Vec<_>>()
        };
        let begins = times(&animation.spec.begin, &animation.bases[0]);
        let ends = times(&animation.spec.end, &animation.bases[1]);
        let restarts = !animation.active || animation.spec.restart == Restart::Always;
        if restarts && !begins.is_empty() {
            for begin in begins {
                animation.begins.insert(begin, Origin::Given);
            }
        } else if animation.active {
            for end in ends {
                animation.ends.insert(end, Origin::Given);
            }
        }
        let mut left = WORK;
        self.settle(VecDeque::from([index]), &mut left);
    }

    /// The events and keys the animations wait for: the animation, whose event it is, and which
    pub(crate) fn awaited(&self) -> impl Iterator<Item = (NodeId, Option<NodeId>, &Moment)> {
        self.animations.iter().flat_map(|a| {
            let lists = [(&a.spec.begin, &a.bases[0]), (&a.spec.end, &a.bases[1])];
            let conditions = lists
                .into_iter()
                .flat_map(|(list, bases)| list.iter().zip(bases));
            conditions
                .filter(|(c, base)| match c.moment {
                    Moment::Event { .. } => base.is_some(),
                    Moment::Key(_) => true,
                    _ => false,
                })
                .map(|(c, base)| (a.node, *base, &c.moment))
        })
    }

    pub(crate) fn spec(&self, node: NodeId) -> Option<&Spec> {
        Some(&self.animations[*self.index.get(&node)?].spec)
    }

    pub(crate) fn take_fired(&mut self) -> Vec<(NodeId, Phase)> {
        std::mem::take(&mut self.fired)
    }

    /// The animations that have an effect now, the ones over others last
    pub(crate) fn sandwich(&self) -> Vec<(NodeId, Progress)> {
        let Some(now) = self.now else {
            return Vec::new();
        };
        let having = |a: &Animation| Some((a.node, a.progress(now)?));
        let mut out: Vec<_> = self.animations.iter().filter_map(having).collect();
        out.sort_by_key(|(_, progress)| progress.since);
        out
    }

    /// When something changes next: now, or before, if it does all the time. `step` says at which part of its simple
    /// duration an animation changes something next, from the part it is at; the end of that is known here
    pub(crate) fn wakes(&self, step: impl Fn(NodeId, f64) -> Option<f64>) -> Option<Time> {
        let now = self.now?;
        let within = |animation: &Animation| {
            let (simple, begin) = (animation.spec.simple_duration(), animation.current?.begin);
            let passed = now.saturating_sub(begin);
            let runs = animation.active && passed < animation.spec.repeating_duration();
            if !runs || simple == INDEFINITE || simple <= 0 {
                return None;
            }
            let part = (passed % simple) as f64 / simple as f64;
            let next = step(animation.node, part).map_or(1.0, |next| next.min(1.0));
            let next = (next * simple as f64).ceil() as Time;
            Some(
                begin
                    .saturating_add(passed - passed % simple)
                    .saturating_add(next),
            )
        };
        let next = |index: usize| {
            let times = [within(&self.animations[index]), self.next_change(index)];
            times.into_iter().flatten().min()
        };
        (0..self.animations.len()).filter_map(next).min()
    }

    /// The begin of the interval the animation is in or waits for
    pub(crate) fn start_time(&self, node: NodeId) -> Option<Time> {
        let animation = &self.animations[*self.index.get(&node)?];
        animation.current.map(|current| current.begin)
    }
}

impl Animation {
    /// Its attributes, or whom they name, changed
    fn take(&mut self, entry: Entry) {
        for (list, instances, now, then, bases) in [
            (
                0,
                &mut self.begins,
                &entry.spec.begin,
                &self.spec.begin,
                &entry.bases,
            ),
            (
                1,
                &mut self.ends,
                &entry.spec.end,
                &self.spec.end,
                &entry.bases,
            ),
        ] {
            if now != then {
                instances.keep(|i| i.origin == Origin::Given);
                for instance in Instances::written(now).0 {
                    instances.insert(instance.time, instance.origin);
                }
            } else if bases[list] != self.bases[list] {
                let stays = |i: &Instance| match i.origin {
                    Origin::Sync { base, at, .. } | Origin::Repeat { base, at } => {
                        bases[list].get(at) == Some(&Some(base))
                    }
                    _ => true,
                };
                instances.keep(stays);
            }
        }
        self.spec = entry.spec;
        self.bases = entry.bases;
    }
}

#[cfg(test)]
#[path = "timing_tests.rs"]
mod tests;
