//! acrender: animations of scripts (Web Animations): those they make, and the CSS animations and transitions they ask for.
//! acss runs both kinds; the page keeps what only scripts see of them (promises, events, pending states).
use crate::BaseDocument;
use crate::acss_sync::Facts;
use crate::traits::node_id::NodeId;
use acss::AnimationId;

pub use acss::{
    AnimationKind, Composite, EffectTiming, KeyframeValues, Playback, ScrollProgress, TimelineName,
    TimingChange, ease, parse_easing,
};

/// The element an animation is of, or its pseudo-element (`::before`, as a selector has it)
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationTarget {
    pub node: NodeId,
    pub pseudo: String,
}

/// How far a scroller has scrolled, or (`view`) a box has gone through the scroller it is in
#[derive(Clone, Debug, PartialEq)]
pub struct ScrollTimeline {
    pub node: NodeId,
    pub view: bool,
    /// `block`, `inline`, `x` or `y`
    pub axis: String,
    /// As `view-timeline-inset` takes it, of a view timeline
    pub inset: String,
}

/// What an animation that goes by scrolling goes by. The times of its [`Playback`] are percentages of the timeline
#[derive(Clone, Debug, PartialEq)]
pub struct ScrollDrive {
    /// `None` for a CSS animation while there is no such timeline
    pub timeline: Option<ScrollTimeline>,
    /// As `animation-range-start` and `animation-range-end` take them
    pub range: [String; 2],
    /// Whether the style sheets have a name for it, by which other animations may go by it too
    pub name: TimelineName,
    /// Its duration is `auto`: the range
    pub auto_duration: bool,
    /// It starts where the range does, wherever the layout has that
    pub aligned: bool,
    /// A frame has begun since it goes by its timeline, and has found where that is; of what is
    /// read only
    pub placed: bool,
}

impl ScrollTimeline {
    fn acss(&self) -> acss::ScrollTimeline {
        acss::ScrollTimeline {
            node: acss::NodeId::from_u64(self.node.as_u64()),
            view: self.view,
            axis: self.axis.clone(),
            inset: self.inset.clone(),
        }
    }
}

impl ScrollDrive {
    fn acss(&self) -> acss::ScrollDrive {
        acss::ScrollDrive {
            timeline: self.timeline.as_ref().map(ScrollTimeline::acss),
            range: self.range.clone(),
            name: self.name,
            auto_duration: self.auto_duration,
            aligned: self.aligned,
            placed: false,
        }
    }
}

fn drive(found: acss::ScrollDrive) -> ScrollDrive {
    ScrollDrive {
        timeline: found.timeline.map(|t| ScrollTimeline {
            node: NodeId::from_u64(t.node.as_u64()),
            view: t.view,
            axis: t.axis,
            inset: t.inset,
        }),
        range: found.range,
        name: found.name,
        auto_duration: found.auto_duration,
        aligned: found.aligned,
        placed: found.placed,
    }
}

/// A CSS animation or transition that runs, is to run, or is held at its end
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationInfo {
    pub id: u64,
    /// The restyle it came of
    pub generation: u64,
    pub target: AnimationTarget,
    pub kind: AnimationKind,
    /// In milliseconds of the time given to [`BaseDocument::resolve`]
    pub playback: Playback,
    pub timing: EffectTiming,
    /// Of one that goes by scrolling
    pub scroll: Option<ScrollDrive>,
}

type Target = (acss::NodeId, Option<acss::Pseudo>);

impl AnimationTarget {
    fn acss(&self) -> Option<Target> {
        let pseudo = match self.pseudo.as_str() {
            "" => None,
            text => Some(acss::Pseudo::parse(text)?),
        };
        Some((acss::NodeId::from_u64(self.node.as_u64()), pseudo))
    }
}

fn info(found: acss::AnimationInfo) -> AnimationInfo {
    AnimationInfo {
        id: found.id.0,
        generation: found.generation,
        target: AnimationTarget {
            node: NodeId::from_u64(found.node.as_u64()),
            pseudo: (found.pseudo).map_or_else(String::new, |p| p.selector().to_owned()),
        },
        kind: found.kind,
        playback: found.playback,
        timing: found.timing,
        scroll: found.scroll.map(drive),
    }
}

impl BaseDocument {
    /// The number of a new animation. Those of scripts are stacked in the order of their numbers
    pub fn create_animation(&mut self) -> u64 {
        self.acss.engine.get_mut().create_animation().0
    }

    /// Makes `id` animate `target`, in place of what it did; `false` when it cannot
    pub fn set_animation(
        &mut self,
        id: u64,
        target: &AnimationTarget,
        effect: (&[KeyframeValues], Composite),
        timing: &TimingChange,
        playback: Playback,
        scroll: Option<&ScrollDrive>,
    ) -> bool {
        let scroll = scroll.map(ScrollDrive::acss);
        target.acss().is_some_and(|target| {
            let engine = self.acss.engine.get_mut();
            engine.set_animation(
                AnimationId(id),
                target,
                effect,
                timing,
                playback,
                scroll.as_ref(),
            )
        })
    }

    /// `false` when it has none of this number
    pub fn remove_animation(&mut self, id: u64, target: &AnimationTarget) -> bool {
        (target.acss())
            .is_some_and(|t| (self.acss.engine.get_mut()).remove_animation(AnimationId(id), t))
    }

    /// Any animation; `own_play_state`: `animation-play-state` has no say from now on
    pub fn play_animation(
        &mut self,
        id: u64,
        target: &AnimationTarget,
        playback: Playback,
        own_play_state: bool,
    ) -> bool {
        target.acss().is_some_and(|target| {
            let engine = self.acss.engine.get_mut();
            engine.set_playback(AnimationId(id), target, playback, own_play_state)
        })
    }

    /// Has an animation that goes by scrolling start where its range does (with a negative `rate`, ends), and stay with it
    pub fn align_animation(
        &mut self,
        id: u64,
        target: &AnimationTarget,
        rate: f64,
        own_play_state: bool,
    ) -> bool {
        target.acss().is_some_and(|target| {
            let engine = self.acss.engine.get_mut();
            engine.align_playback(AnimationId(id), target, rate, own_play_state)
        })
    }

    /// Where a timeline is by the last layout, and the ends of a range of it for an animation of `target`; `None` while it is not active
    pub fn scroll_progress(
        &self,
        timeline: &ScrollTimeline,
        range: [&str; 2],
        target: Option<NodeId>,
    ) -> Option<ScrollProgress> {
        let target = target.map(|node| acss::NodeId::from_u64(node.as_u64()));
        let engine = self.acss.engine.borrow();
        engine.scroll_progress(&Facts(self), &timeline.acss(), range, target)
    }

    /// The scroller a view timeline of `subject` goes by along `axis`
    pub fn timeline_source(&self, subject: NodeId, axis: &str) -> Option<NodeId> {
        let timeline = acss::ScrollTimeline {
            node: acss::NodeId::from_u64(subject.as_u64()),
            view: true,
            axis: axis.to_owned(),
            inset: String::new(),
        };
        let found = self.acss.engine.borrow().timeline_source(&timeline)?;
        Some(NodeId::from_u64(found.as_u64()))
    }

    /// A CSS animation; what is changed no longer follows the style
    pub fn change_animation_timing(
        &mut self,
        id: u64,
        target: &AnimationTarget,
        change: &TimingChange,
    ) -> bool {
        (target.acss())
            .is_some_and(|t| (self.acss.engine.get_mut()).change_timing(AnimationId(id), t, change))
    }

    /// A CSS animation, which no longer follows its `@keyframes`
    pub fn change_animation_keyframes(
        &mut self,
        id: u64,
        target: &AnimationTarget,
        effect: (&[KeyframeValues], Composite),
    ) -> bool {
        target.acss().is_some_and(|target| {
            let engine = self.acss.engine.get_mut();
            engine.change_keyframes(AnimationId(id), target, effect)
        })
    }

    /// The start or the end (or both) of the range a CSS animation that goes by scrolling has of its
    /// timeline, which no longer follows `animation-range`
    pub fn change_animation_range(
        &mut self,
        id: u64,
        target: &AnimationTarget,
        range: [Option<&str>; 2],
    ) -> bool {
        (target.acss())
            .is_some_and(|t| (self.acss.engine.get_mut()).change_range(AnimationId(id), t, range))
    }

    /// Ends a transition without a word, for a script that goes on with it in its own way
    pub fn release_transition(&mut self, id: u64, target: &AnimationTarget) -> bool {
        (target.acss())
            .is_some_and(|t| (self.acss.engine.get_mut()).release_transition(AnimationId(id), t))
    }

    /// A CSS animation or transition, `None` once it is over or gone
    pub fn css_animation(&self, id: u64, target: &AnimationTarget) -> Option<AnimationInfo> {
        let target = target.acss()?;
        (self.acss.engine.borrow().animation(AnimationId(id), target)).map(info)
    }

    /// The CSS transitions and animations of an element with its pseudo-elements, or of all of them
    pub fn css_animations(&self, node: Option<NodeId>) -> Vec<AnimationInfo> {
        let node = node.map(|node| acss::NodeId::from_u64(node.as_u64()));
        let found = self.acss.engine.borrow().animations(node);
        found.into_iter().map(info).collect()
    }

    /// The keyframes of a CSS animation or transition
    pub fn css_animation_keyframes(
        &self,
        id: u64,
        target: &AnimationTarget,
    ) -> Vec<KeyframeValues> {
        let Some(target) = target.acss() else {
            return Vec::new();
        };
        let mut engine = self.acss.engine.borrow_mut();
        engine.animation_keyframes(&Facts(self), AnimationId(id), target)
    }

    /// The longhands and custom properties its keyframes set, logical ones as those they are on the element
    pub fn animated_properties(&self, id: u64, target: &AnimationTarget) -> Vec<String> {
        let Some(target) = target.acss() else {
            return Vec::new();
        };
        self.acss
            .engine
            .borrow()
            .animated_properties(AnimationId(id), target)
    }

    /// What these properties are with the animations up to `id`, of an element with a style
    pub fn animated_values(
        &self,
        id: u64,
        target: &AnimationTarget,
        properties: &[String],
    ) -> Option<Vec<String>> {
        let target = target.acss()?;
        let mut engine = self.acss.engine.borrow_mut();
        engine.animated_values(&Facts(self), AnimationId(id), target, properties)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_html::load;

    #[test]
    fn a_script_animation_moves_its_element_as_the_time_goes_on() {
        let mut doc = load(
            "<style>#a { width: 10px; height: 10px }</style><div id=a></div>",
            crate::DocumentConfig::default(),
        );
        doc.resolve(1.0);
        let node = doc.query_selector("#a").unwrap().unwrap();
        let target = AnimationTarget {
            node,
            pseudo: String::new(),
        };
        let frame = |offset, width: &str| KeyframeValues {
            offset,
            values: vec![("width".into(), width.into())],
            ..Default::default()
        };
        let timing = TimingChange {
            duration: Some(1000.0),
            ..Default::default()
        };
        let id = doc.create_animation();
        let frames = [frame(0.0, "0px"), frame(1.0, "100px")];
        let effect = (&frames[..], Composite::Replace);
        let playback = Playback::started(1000.0);
        assert!(doc.set_animation(id, &target, effect, &timing, playback, None));
        doc.resolve(1.5);
        assert!(doc.is_animating());
        let width = |doc: &BaseDocument| doc.get_node(node).unwrap().final_layout().size.width;
        assert_eq!(width(&doc), 50.0);
        doc.resolve(2.5);
        assert!(!doc.is_animating());
        assert_eq!(width(&doc), 10.0);
        assert!(doc.remove_animation(id, &target));
    }

    #[test]
    fn a_script_animation_goes_by_how_far_a_box_has_scrolled() {
        let html = "<style>#s { width: 100px; height: 100px; overflow: scroll }
            #c { height: 300px } #a { width: 10px; height: 10px; margin-top: 150px }</style>
            <div id=s><div id=a></div><div id=c></div></div>";
        let mut doc = load(html, crate::DocumentConfig::default());
        doc.resolve(1.0);
        let find = |doc: &BaseDocument, name: &str| doc.query_selector(name).unwrap().unwrap();
        let (scroller, node) = (find(&doc, "#s"), find(&doc, "#a"));
        let target = AnimationTarget {
            node,
            pseudo: String::new(),
        };
        let frame = |offset, width: &str| KeyframeValues {
            offset,
            values: vec![("width".into(), width.into())],
            ..Default::default()
        };
        let frames = [frame(0.0, "0px"), frame(1.0, "100px")];
        let of = |node, view| ScrollTimeline {
            node,
            view,
            axis: "block".into(),
            inset: "auto".into(),
        };
        let by = |timeline| ScrollDrive {
            timeline: Some(timeline),
            range: ["normal".into(), "normal".into()],
            name: TimelineName::None,
            auto_duration: true,
            aligned: true,
            placed: false,
        };
        let idle = Playback {
            start: None,
            hold: None,
            rate: 1.0,
        };
        let timing = TimingChange::default();
        let effect = (&frames[..], Composite::Replace);
        let id = doc.create_animation();
        let drive = by(of(scroller, false));
        assert!(doc.set_animation(id, &target, effect, &timing, idle, Some(&drive)));
        doc.scroll_node_by(scroller, 0.0, -90.0, |_| ());
        doc.resolve(1.1);
        let width = |doc: &BaseDocument| doc.get_node(node).unwrap().final_layout().size.width;
        assert_eq!(width(&doc), 25.0);
        assert_eq!(doc.timeline_source(node, "block"), Some(scroller));
        let place = doc.scroll_progress(&of(node, true), ["normal", "contain"], None);
        let place = place.unwrap();
        assert_eq!((place.at, place.start, place.end), (90.0, 50.0, 160.0));
        assert_eq!(place.range.map(f64::round), [0.0, 91.0]);
    }

    /// The place of the view timeline of `#a` in `#s`, and its named ranges, at each scroll offset
    fn places(html: &str, axis: &str, offsets: &[f64]) -> Vec<ScrollProgress> {
        let mut doc = load(html, crate::DocumentConfig::default());
        doc.resolve(1.0);
        let find = |doc: &BaseDocument, name: &str| doc.query_selector(name).unwrap().unwrap();
        let (scroller, node) = (find(&doc, "#s"), find(&doc, "#a"));
        let timeline = ScrollTimeline {
            node,
            view: true,
            axis: axis.into(),
            inset: "auto".into(),
        };
        let mut before = 0.0;
        let mut places = Vec::new();
        for &offset in offsets {
            let by = before - offset;
            match axis {
                "y" => doc.scroll_node_by(scroller, 0.0, by, |_| ()),
                _ => doc.scroll_node_by(scroller, by, 0.0, |_| ()),
            };
            before = offset;
            doc.resolve(1.0 + offset.abs() / 1000.0);
            let place = doc.scroll_progress(&timeline, ["normal", "normal"], None);
            places.push(place.unwrap());
        }
        places
    }

    #[test]
    fn a_view_timeline_starts_where_the_scroller_does() {
        for (style, sign) in [
            ("", 1.0),
            ("direction: rtl", -1.0),
            #[cfg(feature = "writing-mode")]
            ("writing-mode: vertical-rl", -1.0),
        ] {
            let html = format!(
                "<style>#s {{ width: 100px; height: 100px; overflow: scroll; scrollbar-width: none; {style} }}
                #c {{ width: 500px; height: 10px; position: relative }}
                #a {{ position: absolute; top: 0; inset-inline-start: 200px; width: 50px; height: 10px }}
                [style*=vertical] #a {{ inset: 0 200px auto auto }}</style>
                <div id=s style='{style}'><div id=c><div id=a></div></div></div>"
            );
            let axis = if sign < 0.0 && style.contains("vertical") {
                "block"
            } else {
                "inline"
            };
            let found = places(&html, axis, &[0.0, 150.0 * sign]);
            let at = |p: &ScrollProgress| (p.at, p.start, p.end);
            assert_eq!(at(&found[0]), (0.0, 100.0, 250.0), "{style}");
            assert_eq!(at(&found[1]), (150.0, 100.0, 250.0), "{style}");
        }
    }

    #[test]
    fn the_ranges_of_a_sticky_box_take_in_where_it_sticks() {
        let page = |around: &str, own: &str| {
            format!(
                "<style>#s {{ width: 100px; height: 500px; overflow: scroll }} #c {{ height: 1500px }}
                #o {{ height: 550px; padding-top: 200px }} #a {{ height: 100px }}</style>
                <div id=s><div style='height: 500px'></div>
                <div id=o style='{around}'><div id=a style='{own}'></div></div><div id=c></div></div>"
            )
        };
        let offsets = [0.0, 250.0, 400.0, 720.0, 1100.0];
        for (around, own, start, end) in [
            ("", "", 200.0, 800.0),
            ("", "position: sticky; top: 0", 200.0, 1250.0),
            ("", "position: sticky; bottom: 0", 200.0, 800.0),
            ("", "position: sticky; bottom: -150px", 200.0, 800.0),
            ("position: sticky; top: -100px", "", 200.0, 2300.0),
            (
                "position: sticky; top: -100px",
                "position: sticky; top: -50px",
                200.0,
                2750.0,
            ),
        ] {
            let found = places(&page(around, own), "y", &offsets);
            let first = &found[0];
            for (place, at) in found.iter().zip(offsets) {
                assert_eq!(place.at, at, "{around} {own}");
                assert_eq!(place.named, first.named, "{around} {own} at {at}");
                assert_eq!(
                    (place.start, place.end),
                    (start, end),
                    "{around} {own} at {at}"
                );
            }
        }
    }

    #[test]
    fn scroll_driven_animations_wait_for_the_next_frame() {
        let html = "<style>@keyframes w { from { width: 0px } to { width: 100px } }
            #s { width: 100px; height: 100px; overflow: scroll; scroll-timeline: --s }
            #c { height: 300px } #a { height: 10px; animation: w 1s linear; animation-timeline: --s }</style>
            <div id=s><div id=a></div><div id=c></div></div>";
        let mut doc = load(html, crate::DocumentConfig::default());
        doc.resolve(1.0);
        assert!(doc.animates_by_scrolling());
        let find = |doc: &BaseDocument, name: &str| doc.query_selector(name).unwrap().unwrap();
        let (scroller, node) = (find(&doc, "#s"), find(&doc, "#a"));
        let width = |doc: &BaseDocument| doc.get_node(node).unwrap().final_layout().size.width;
        doc.hold_timelines(true);
        doc.scroll_node_by(scroller, 0.0, -105.0, |_| ());
        doc.resolve(1.1);
        assert_eq!(width(&doc), 0.0);
        assert!(doc.sample_timelines());
        doc.resolve(1.2);
        assert_eq!(width(&doc), 50.0);
        assert!(!doc.sample_timelines());
        doc.hold_timelines(false);
        doc.scroll_node_by(scroller, 0.0, -21.0, |_| ());
        doc.resolve(1.3);
        assert_eq!(width(&doc), 60.0);
    }

    #[cfg(feature = "svg")]
    #[test]
    fn what_an_svg_draws_has_a_view_timeline_of_its_own() {
        let html = "<style>#s { width: 200px; height: 100px; overflow: scroll } svg { display: block; border: 5px solid }</style>
            <div id=s><svg width=100 height=1000><g id=a><rect y=300 width=20 height=50 /></g></svg></div>";
        let found = places(html, "y", &[0.0, 40.0]);
        let at = |p: &ScrollProgress| (p.at, p.start, p.end);
        assert_eq!(at(&found[0]), (0.0, 205.0, 355.0));
        assert_eq!(at(&found[1]), (40.0, 205.0, 355.0));
    }

    #[test]
    fn a_word_has_a_view_timeline() {
        let html = "<style>* { margin: 0 } #s { width: 200px; height: 100px; overflow: scroll; line-height: 20px }</style>
            <div id=s><div style='height: 300px'></div>Hello <span id=a>world</span><div style='height: 300px'></div></div>";
        let found = places(html, "y", &[0.0, 240.0]);
        assert_eq!(
            (found[1].at, found[1].start.round()),
            (240.0, found[0].start.round())
        );
        let (start, end) = (found[0].start, found[0].end);
        assert!(
            (200.0..=220.0).contains(&start) && (300.0..=320.0).contains(&end),
            "{start} {end}"
        );
    }
}
