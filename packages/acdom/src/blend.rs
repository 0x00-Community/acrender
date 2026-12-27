//! `mix-blend-mode` and `background-blend-mode`

use acde_scene::peniko::{BlendMode, Compose, Mix};
use acss::properties::keywords::MixBlendMode;
use acss::values::background::BlendMode as BackgroundMode;

use crate::Node;

macro_rules! mix {
    ($mode:expr, $of:ident $(, $other:pat => $blend:expr)?) => {
        match $mode {
            $of::Normal => Mix::Normal.into(),
            $of::Multiply => Mix::Multiply.into(),
            $of::Screen => Mix::Screen.into(),
            $of::Overlay => Mix::Overlay.into(),
            $of::Darken => Mix::Darken.into(),
            $of::Lighten => Mix::Lighten.into(),
            $of::ColorDodge => Mix::ColorDodge.into(),
            $of::ColorBurn => Mix::ColorBurn.into(),
            $of::HardLight => Mix::HardLight.into(),
            $of::SoftLight => Mix::SoftLight.into(),
            $of::Difference => Mix::Difference.into(),
            $of::Exclusion => Mix::Exclusion.into(),
            $of::Hue => Mix::Hue.into(),
            $of::Saturation => Mix::Saturation.into(),
            $of::Color => Mix::Color.into(),
            $of::Luminosity => Mix::Luminosity.into(),
            $($other => $blend,)?
        }
    };
}

/// How `mix-blend-mode` paints over what is behind
pub fn blend(mode: MixBlendMode) -> BlendMode {
    mix!(mode, MixBlendMode, MixBlendMode::PlusLighter => BlendMode::new(Mix::Normal, Compose::PlusLighter))
}

/// How an image of a background paints over those under it and the color
pub fn background_blend(mode: BackgroundMode) -> BlendMode {
    mix!(mode, BackgroundMode)
}

impl Node {
    /// The `mix-blend-mode` of the element, `None` when it is `normal`
    pub fn blend_mode(&self) -> Option<BlendMode> {
        let mode = *self.style()?.groups.mix_blend_mode();
        (mode != MixBlendMode::Normal).then(|| blend(mode))
    }

    /// Whether something painted among the layers of this stacking context blends with what is under
    /// it there: the element is then painted as a picture of its own, for that to blend with no more
    /// than is in it (Compositing 1 §2.1)
    pub fn has_blended_layers(&self) -> bool {
        let layers = self.stacking_context.iter().flat_map(|sc| &sc.children);
        layers
            .filter_map(|layer| self.tree().get(layer.node_id))
            .any(|node| node.blend_mode().is_some())
    }
}
