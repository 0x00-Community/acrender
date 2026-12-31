//! acrender: animations of scripts (Web Animations): those they make, and the CSS animations and transitions they ask for.
//! acss runs both kinds; the page keeps what only scripts see of them (promises, events, pending states).
use crate::BaseDocument;
use crate::acss_sync::Facts;
use crate::traits::node_id::NodeId;
use acss::AnimationId;

pub use acss::{
    AnimationKind, Composite, EffectTiming, KeyframeValues, Playback, TimingChange, ease,
    parse_easing,
};

/// The element an animation is of, or its pseudo-element (`::before`, as a selector has it)
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationTarget {
    pub node: NodeId,
    pub pseudo: String,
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
    ) -> bool {
        target.acss().is_some_and(|target| {
            let engine = self.acss.engine.get_mut();
            engine.set_animation(AnimationId(id), target, effect, timing, playback)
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
        assert!(doc.set_animation(id, &target, effect, &timing, playback));
        doc.resolve(1.5);
        assert!(doc.is_animating());
        let width = |doc: &BaseDocument| doc.get_node(node).unwrap().final_layout().size.width;
        assert_eq!(width(&doc), 50.0);
        doc.resolve(2.5);
        assert!(!doc.is_animating());
        assert_eq!(width(&doc), 10.0);
        assert!(doc.remove_animation(id, &target));
    }
}
