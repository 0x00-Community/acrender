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
    pub pseudo: String,
    pub name: String,
    pub elapsed: f64,
}
