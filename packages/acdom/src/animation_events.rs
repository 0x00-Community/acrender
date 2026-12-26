//! acrender: the events of CSS animations and transitions (css-animations-1 § 4.2, css-transitions-1 § 6.1), queued by
//! acss while it advances them and taken by the page (`BaseDocument::take_animation_events`).

use crate::traits::node_id::NodeId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationEventKind {
    AnimationStart,
    AnimationIteration,
    AnimationEnd,
    AnimationCancel,
    TransitionRun,
    TransitionStart,
    TransitionEnd,
    TransitionCancel,
}

impl AnimationEventKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::AnimationStart => "animationstart",
            Self::AnimationIteration => "animationiteration",
            Self::AnimationEnd => "animationend",
            Self::AnimationCancel => "animationcancel",
            Self::TransitionRun => "transitionrun",
            Self::TransitionStart => "transitionstart",
            Self::TransitionEnd => "transitionend",
            Self::TransitionCancel => "transitioncancel",
        }
    }

    pub fn is_transition(self) -> bool {
        matches!(
            self,
            Self::TransitionRun
                | Self::TransitionStart
                | Self::TransitionEnd
                | Self::TransitionCancel
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimationEvent {
    pub kind: AnimationEventKind,
    pub node: NodeId,
    /// The id acss has for the animation or transition
    pub animation: u64,
    pub pseudo: String,
    pub name: String,
    pub elapsed: f64,
    /// When it was due, on acss's clock: the order events are fired in
    pub at: f64,
}

impl AnimationEvent {
    /// The order the events of a frame are fired in, whichever restyles they came from
    pub fn sort(events: &mut [Self]) {
        events.sort_by(|a, b| {
            let transitions_first = b.kind.is_transition().cmp(&a.kind.is_transition());
            a.at.total_cmp(&b.at).then(transitions_first)
        });
    }
}
