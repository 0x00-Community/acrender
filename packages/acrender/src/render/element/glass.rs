use crate::render::ElementCx;
use acde_scene::corner::{Corners, LayerShape, exponent};
use acde_scene::glass::{Glass, Level, Membership};
use acdom::acss::ComputedStyle;
use acdom::acss::properties::custom::Name;

impl ElementCx<'_, '_> {
    /// acrender: the shape a backdrop filter's layer carries to the compositor: the element's corners
    /// (`corner-shape`) and its system glass (`--acde-glass*` custom properties, CSS px scaled here)
    pub(in crate::render) fn layer_shape(&self) -> LayerShape {
        let (radius, k) = self.frame.average_corner();
        let property = |name: &str| custom_property(&self.style, name);
        let warn = |line: String| log::warn!("{line}");
        // acrender: the preset follows the system glass level, glass merges with its container's
        let glass = Glass::from_properties_at(Level::preferred(), property, warn)
            .map(|g| g.scaled(self.scale));
        let container = self.glass_container();
        let container = container
            .as_ref()
            .map(|(id, spacing)| (*id, spacing.as_str()));
        let group = glass
            .and_then(|_| {
                Membership::from_properties(self.glass_layer(), container, property, warn)
            })
            .map(|m| m.scaled(self.scale));
        LayerShape {
            corners: Corners {
                radius,
                exponent: exponent(k),
            },
            glass,
            group,
        }
    }

    /// acrender: the glass merge container: `--acde-glass-merge` is inherited like every custom
    /// property, so it is the outermost ancestor of the unbroken run that carries the parent's value
    fn glass_container(&self) -> Option<(u64, String)> {
        let tree = self.context.dom.as_ref().tree();
        let merge = |id| custom_property(tree.get(id)?.style()?, "acde-glass-merge");
        let mut at = self.node.parent?;
        let value = merge(at)?;
        while let Some(up) = tree[at]
            .parent
            .filter(|&up| merge(up).as_ref() == Some(&value))
        {
            at = up;
        }
        Some((at.as_u64(), value))
    }

    /// acrender: the glass layer: the nearest ancestor that is glass itself (a backdrop filter and
    /// system glass), 0 at the top; wrappers that are not glass make no layer
    fn glass_layer(&self) -> u64 {
        let tree = self.context.dom.as_ref().tree();
        let is_glass = |id| {
            let Some(style) = tree.get(id).and_then(|n| n.style()) else {
                return false;
            };
            let filtered = !style.groups.backdrop_filter().0.is_empty();
            let property = |name: &str| custom_property(style, name);
            filtered && Glass::from_properties_at(Level::preferred(), property, |_| {}).is_some()
        };
        let mut at = self.node.parent;
        while let Some(id) = at {
            if is_glass(id) {
                return id.as_u64();
            }
            at = tree[id].parent;
        }
        0
    }
}

/// acrender: the text of a custom property (named without its leading `--`) in acss's computed style
fn custom_property(style: &ComputedStyle, name: &str) -> Option<String> {
    style
        .custom_value(&Name::new(&format!("--{name}")))
        .map(|value| value.to_string())
}
