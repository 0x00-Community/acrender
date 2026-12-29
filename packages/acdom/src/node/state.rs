//! acrender: the dynamic state of an element that selectors match (`:hover`, `:checked`,
//! `:disabled` …), kept by the DOM and handed to acss (`acss::State`, see acss_sync.rs).

bitflags::bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct ElementState: u64 {
        const ACTIVE = 1 << 0;
        const FOCUS = 1 << 1;
        const HOVER = 1 << 2;
        const ENABLED = 1 << 3;
        const DISABLED = 1 << 4;
        const CHECKED = 1 << 5;
        const INDETERMINATE = 1 << 6;
        const PLACEHOLDER_SHOWN = 1 << 7;
        const URLTARGET = 1 << 8;
        const FULLSCREEN = 1 << 9;
        const VALID = 1 << 10;
        const INVALID = 1 << 11;
        const USER_VALID = 1 << 12;
        const USER_INVALID = 1 << 13;
        const REQUIRED = 1 << 14;
        const OPTIONAL_ = 1 << 15;
        const DEFINED = 1 << 16;
        const VISITED = 1 << 17;
        const UNVISITED = 1 << 18;
        const VISITED_OR_UNVISITED = Self::VISITED.bits() | Self::UNVISITED.bits();
        const DRAGOVER = 1 << 19;
        const INRANGE = 1 << 20;
        const OUTOFRANGE = 1 << 21;
        // acrender: `:read-only` is every other HTML element (`acss_sync::element_state`)
        const READWRITE = 1 << 23;
        const DEFAULT = 1 << 24;
        const FOCUS_WITHIN = 1 << 25;
        const FOCUSRING = 1 << 26;
        const MODAL = 1 << 27;
        const POPOVER_OPEN = 1 << 28;
        const OPEN = 1 << 29;
        const AUTOFILL = 1 << 30;
        /// What a media element does, as its embedder says; one that is not playing is paused, and one that is
        /// neither MUTED nor AUDIBLE goes by its `muted` attribute
        const PLAYING = 1 << 31;
        const SEEKING = 1 << 32;
        const BUFFERING = 1 << 33;
        const MUTED = 1 << 34;
        const AUDIBLE = 1 << 35;
        /// The root element while a view transition is shown (`view_transition.rs`)
        const VIEW_TRANSITION = 1 << 36;
        const MEDIA = Self::PLAYING.bits() | Self::SEEKING.bits() | Self::BUFFERING.bits() | Self::MUTED.bits() | Self::AUDIBLE.bits();
        /// An element with one of these is in the top layer
        const TOP_LAYER = Self::FULLSCREEN.bits() | Self::MODAL.bits() | Self::POPOVER_OPEN.bits();
    }
}
