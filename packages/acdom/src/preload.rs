//! acrender: `<link rel=preload>` (https://html.spec.whatwg.org/#link-type-preload). The link's
//! resource is fetched as its `as` says and the answer only settles the link's fetch, through
//! the same record a stylesheet link's fetch has (`SheetLoad`, `sheet_loads`, `settled_sheets`),
//! so the link fires `load` or `error` as a stylesheet link does. Nothing is kept for the request
//! that later uses the resource; that request fetches it again.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use crate::traits::node_id::NodeId;
use crate::traits::shell::Viewport;
use acss::values::image::{ComputedImage, CrossFadeSource, ImageOf, Url as ImageUrl};
use markup5ever::{LocalName, local_name};
use url::Url;

use crate::BaseDocument;
use crate::net::{PreloadHandler, ResourceHandler, SheetLoad, cors_setting, referrer_policy};

/// The Fetch destination of an `as` value (ASCII case-insensitive) this fork preloads: `fetch` is
/// the empty destination. The others (`audio`, `video`, `document`, workers, …) fetch nothing,
/// as in Chromium.
fn destination(value: &str) -> Option<&'static str> {
    ["fetch", "font", "image", "script", "style", "track"]
        .into_iter()
        .find(|known| value.eq_ignore_ascii_case(known))
        .map(|known| if known == "fetch" { "" } else { known })
}

const JAVASCRIPT: [&str; 16] = [
    "application/ecmascript",
    "application/javascript",
    "application/x-ecmascript",
    "application/x-javascript",
    "text/ecmascript",
    "text/javascript",
    "text/javascript1.0",
    "text/javascript1.1",
    "text/javascript1.2",
    "text/javascript1.3",
    "text/javascript1.4",
    "text/javascript1.5",
    "text/jscript",
    "text/livescript",
    "text/x-ecmascript",
    "text/x-javascript",
];

fn font_type(subtype: &str) -> bool {
    matches!(subtype, "ttf" | "otf" | "sfnt")
        || (matches!(subtype, "woff" | "woff2") && cfg!(feature = "woff"))
}

/// The image that `image` shows on the screen of `viewport` and how many of its px a CSS px has, of an
/// `image-set()` the one that is best for it
pub(crate) fn used_image<'i>(
    viewport: &Viewport,
    image: &'i ComputedImage,
) -> (&'i ComputedImage, f32) {
    image.used(viewport.scale(), |mime| type_supported("image", mime))
}

/// The images from URLs in the `cross-fade()` that `image` is, in the order they are drawn; none when
/// it is another image
pub(crate) fn faded_parts<'i>(viewport: &Viewport, image: &'i ComputedImage) -> Vec<&'i ImageUrl> {
    let image = used_image(viewport, image).0;
    if !matches!(image, ImageOf::CrossFade(_)) {
        return Vec::new();
    }
    let mut open = vec![image];
    let mut parts = Vec::new();
    while let Some(image) = open.pop() {
        match used_image(viewport, image).0 {
            ImageOf::Url(url) | ImageOf::Src(url) => parts.push(url),
            ImageOf::CrossFade(items) => {
                open.extend(items.iter().rev().filter_map(|item| match &item.source {
                    CrossFadeSource::Image(image) => Some(&**image),
                    CrossFadeSource::Color(_) => None,
                }));
            }
            _ => {}
        }
    }
    parts
}

/// Whether a link's `type` names a type the resource of `destination` may have here: a type that
/// is not supported means the resource would not be used, so it is not fetched. A fetch takes any.
pub(crate) fn type_supported(destination: &str, value: &str) -> bool {
    let essence = value
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match destination {
        "" => true,
        "style" => essence == "text/css",
        "script" => JAVASCRIPT.contains(&essence.as_str()),
        "track" => essence == "text/vtt",
        "font" => essence
            .strip_prefix("font/")
            .or_else(|| essence.strip_prefix("application/font-"))
            .is_some_and(font_type),
        "image" => {
            (cfg!(feature = "svg") && essence == "image/svg+xml")
                || image::ImageFormat::from_mime_type(&essence)
                    .is_some_and(|format| format.reading_enabled())
        }
        _ => false,
    }
}

impl BaseDocument {
    /// What the `<link>` `node_id` preloads: the URL and the destination, or None when it is not
    /// a preload link in the document, its `href` (or what its `imagesrcset` gives) is empty or not a URL, its `as` is not one
    /// preloaded here, its `type` is not supported for that destination or its `media` does not
    /// match
    fn preload_request(&mut self, node_id: NodeId) -> Option<(Url, &'static str)> {
        let node = &self.nodes[node_id];
        if !node.flags.is_in_document()
            || !node.attr(local_name!("rel")).is_some_and(|rels| {
                rels.split_ascii_whitespace()
                    .any(|rel| rel.eq_ignore_ascii_case("preload"))
            })
        {
            return None;
        }
        let destination = destination(node.attr(local_name!("as"))?)?;
        let attr = |name: &str| node.attr(LocalName::from(name)).map(str::to_owned);
        let href = attr("href").filter(|href| !href.is_empty());
        let set = attr("imagesrcset").filter(|_| destination == "image");
        let sizes = attr("imagesizes");
        if node
            .attr(local_name!("type"))
            .is_some_and(|value| !type_supported(destination, value))
        {
            return None;
        }
        let media = attr("media").filter(|media| !media.trim().is_empty());
        let href = match set {
            Some(set) => {
                self.pick_source(&set, sizes.as_deref(), href.as_deref(), None)?
                    .0
            }
            None => href.filter(|href| !href.is_empty())?,
        };
        let url = self.url.resolve_relative(&href)?;
        if media.is_some_and(|media| !self.media_matches_now(&media)) {
            return None;
        }
        Some((url, destination))
    }

    /// Fetch what the `<link>` `node_id` preloads, if anything (`preload_request`). The fetch is
    /// recorded as the link's current one, as a stylesheet link's is; unlike that, it holds back
    /// nothing (the first paint does not wait for it).
    pub(crate) fn preload_link(&mut self, node_id: NodeId) {
        let Some((url, destination)) = self.preload_request(node_id) else {
            return;
        };
        let node = &self.nodes[node_id];
        let cors = cors_setting(node.attr(local_name!("crossorigin")));
        let integrity = node.attr(local_name!("integrity")).unwrap_or_default();
        let mut handler = ResourceHandler::new(
            self.tx.clone(),
            Some(node_id),
            self.shell_provider.clone(),
            PreloadHandler {
                destination,
                cors,
                referrer_policy: referrer_policy(node.attr(local_name!("referrerpolicy"))),
                integrity: integrity.into(),
                load: None,
            },
        );
        let load = Arc::new(SheetLoad {
            node: node_id,
            request: handler.request_id(),
            pending: AtomicUsize::new(1),
            failed: AtomicBool::new(false),
            opaque: AtomicBool::new(false),
            url: String::new(),
        });
        handler.data.load = Some(load.clone());
        self.sheet_loads.insert(node_id, load);
        self.settled_sheets.retain(|&id| id != node_id);
        self.net_provider
            .fetch(self.id(), self.build_request(url), Box::new(handler));
    }

    /// The `as`, `type` or `media` of the `<link>` `node_id` changed: these choose what a preload
    /// link fetches, so it is fetched again (or no longer); a stylesheet link has a sheet while its `type` is CSS
    pub(crate) fn link_preload_changed(&mut self, node_id: NodeId) {
        if !self.links_stylesheet(node_id) || !self.sheet_loads.contains_key(&node_id) {
            self.fetch_link(node_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{destination, type_supported};

    #[test]
    fn as_values_and_types() {
        assert_eq!(destination("STYLE"), Some("style"));
        assert_eq!(destination("fetch"), Some(""));
        assert_eq!(destination("audio"), None);
        assert_eq!(destination(""), None);
        assert!(type_supported("style", "text/css; charset=utf-8"));
        assert!(!type_supported("style", "text/plain"));
        assert!(type_supported("script", "Text/JavaScript"));
        assert!(!type_supported("script", "application/foobar"));
        assert!(type_supported("image", "image/png"));
        assert!(!type_supported("image", "image/foobar"));
        assert!(type_supported("font", "font/ttf"));
        assert!(!type_supported("font", "font/foobar"));
        assert!(type_supported("track", "text/vtt"));
        assert!(type_supported("", "anything/at-all"));
    }
}
