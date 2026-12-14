//! acrender: the device media queries see (viewport, resolution, colour scheme, reduced
//! transparency, media type) and
//! the coalescing of its changes, so acss's device is set at most once per
//! [`resolve`](crate::BaseDocument::resolve), however many changes came since the last one;
//! and the environment variables `env()` reads that the embedder gives.

use crate::traits::shell::{ColorScheme, Viewport};
use bitflags::bitflags;

use crate::{BaseDocument, MediaType};

bitflags! {
    /// The set of changes to the device that have accumulated since acss's
    /// device was last set. Only the *latest* values matter (they
    /// live on [`BaseDocument`](crate::BaseDocument)); these flags record
    /// which kinds of change occurred so that the flush can do the right
    /// amount of invalidation work.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub(crate) struct DeviceChanges: u8 {
        /// The CSS pixel viewport size changed (window resize, zoom, or hidpi
        /// scale change).
        const VIEWPORT_SIZE = 0b0000_0001;
        /// The total scale factor (hidpi scale * zoom) changed. Requires
        /// invalidating cached inline layouts (text is shaped at a specific
        /// scale) and a redraw.
        const SCALE = 0b0000_0010;
        /// The preferred color scheme changed.
        const COLOR_SCHEME = 0b0000_0100;
        /// The media type (e.g. screen/print) changed.
        const MEDIA_TYPE = 0b0000_1000;
        /// acrender: the system's reduced transparency preference changed.
        const REDUCED_TRANSPARENCY = 0b0001_0000;
        const ACCENT = 0b0010_0000;
    }
}

impl DeviceChanges {
    /// Compute the [`DeviceChanges`] implied by moving from viewport `old` to
    /// viewport `new`.
    pub(crate) fn from_viewports(old: &Viewport, new: &Viewport) -> Self {
        let mut changes = Self::empty();
        if old.logical_size() != new.logical_size() {
            changes |= Self::VIEWPORT_SIZE;
        }
        if old.scale_f64() != new.scale_f64() {
            changes |= Self::SCALE;
        }
        if old.color_scheme != new.color_scheme {
            changes |= Self::COLOR_SCHEME;
        }
        if old.reduced_transparency != new.reduced_transparency {
            changes |= Self::REDUCED_TRANSPARENCY;
        }
        if old.accent != new.accent {
            changes |= Self::ACCENT;
        }
        changes
    }
}

/// The acss device for a viewport and media type
pub(crate) fn acss_device(viewport: &Viewport, media_type: MediaType) -> acss::Device {
    let (width, height) = viewport.logical_size();
    acss::Device {
        width,
        height,
        dppx: viewport.scale(),
        dark: viewport.color_scheme == ColorScheme::Dark,
        print: media_type == MediaType::Print,
        reduced_transparency: viewport.reduced_transparency,
        accent: viewport.accent,
        ..acss::Device::default()
    }
}

impl BaseDocument {
    /// acrender: set (`Some`) or take back (`None`) a value `env(name)` reads in place of the
    /// built-in one (such as `titlebar-area-height` under a window controls overlay). The
    /// elements that use `env()` restyle on the next resolve; returns whether the value changed
    pub fn set_environment(&mut self, name: &str, value: Option<&str>) -> bool {
        let changed = self.acss.engine.get_mut().set_environment(name, value);
        if changed {
            self.shell_provider.request_redraw();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_transparency_is_a_device_change_acss_sees() {
        let old = Viewport::new(800, 600, 1.0, ColorScheme::Light);
        let new = Viewport {
            reduced_transparency: true,
            ..old.clone()
        };
        assert_eq!(
            DeviceChanges::from_viewports(&old, &new),
            DeviceChanges::REDUCED_TRANSPARENCY
        );
        assert!(!acss_device(&old, MediaType::Screen).reduced_transparency);
        assert!(acss_device(&new, MediaType::Screen).reduced_transparency);
    }

    #[test]
    fn the_accent_is_a_device_change_acss_sees() {
        let old = Viewport::new(800, 600, 1.0, ColorScheme::Light);
        let new = Viewport {
            accent: Some([255, 214, 10]),
            ..old.clone()
        };
        assert_eq!(
            DeviceChanges::from_viewports(&old, &new),
            DeviceChanges::ACCENT
        );
        assert_eq!(acss_device(&old, MediaType::Screen).accent, None);
        assert_eq!(
            acss_device(&new, MediaType::Screen).accent,
            Some([255, 214, 10])
        );
    }
}
