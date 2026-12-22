use crate::traits::{
    navigation::NavigationProvider,
    net::{AbortSignal, NetProvider},
    shell::{ShellProvider, Viewport},
};
use crate::{HtmlParserProvider, UserAgentStyles};
use parley::FontContext;
use std::sync::Arc;

/// Options used when constructing a [`BaseDocument`](crate::BaseDocument)
#[derive(Default)]
pub struct DocumentConfig {
    /// The initial `Viewport`
    pub viewport: Option<Viewport>,
    /// The base url which relative URLs are resolved against
    pub base_url: Option<String>,
    /// acrender: the User Agent stylesheets, in cascade order. `None` (the default) is
    /// [`UserAgentStyles::default_styles`] (just the default sheet).
    ///
    /// The set is used as given, so replacing it removes the default sheet unless it is included,
    /// e.g. `UserAgentStyles::new(vec![UserAgentStylesheet::default_sheet(), custom])`. Make each set
    /// once and clone it for every document: making it parses and indexes the sheets.
    pub ua_styles: Option<UserAgentStyles>,
    /// Net provider to handle network requests for resources
    pub net_provider: Option<Arc<dyn NetProvider>>,
    /// Navigation provider to handle link clicks and form submissions
    pub navigation_provider: Option<Arc<dyn NavigationProvider>>,
    /// Shell provider to redraw requests, clipboard, etc
    pub shell_provider: Option<Arc<dyn ShellProvider>>,
    /// HTML parser provider. Used to parse HTML for setInnerHTML
    pub html_parser_provider: Option<Arc<dyn HtmlParserProvider>>,
    /// Parley `FontContext`
    pub font_ctx: Option<FontContext>,
    /// The CSS media type used to evaluate `@media` rules.
    /// Defaults to [`MediaType::Screen`].
    pub media_type: Option<MediaType>,
    /// Whether incremental layout is enabled. Defaults to `true`.
    ///
    /// When disabled, every node is treated as damaged on each `resolve` and the
    /// whole tree is reconstructed and laid out from scratch through the same
    /// damage-driven pipeline used by incremental mode.
    pub incremental: Option<bool>,
    /// If set, every sub-resource `Request` blitz-dom creates for this
    /// document will carry this signal. Aborting it cancels every in-flight
    /// fetch tied to this document.
    pub abort_signal: Option<AbortSignal>,
    /// How deeply this document is nested within other documents
    /// (0 for a root document). Used to limit `<iframe>` nesting depth.
    pub subdocument_depth: usize,
    /// acrender: the language of content without a `lang` attribute (a BCP 47 tag, e.g. "zh-Hans"):
    /// given to the root element when it has none, it picks e.g. the CJK font variant.
    pub default_lang: Option<String>,
    /// acrender: always build inline SVGs from their serialized text (tests compare it with building
    /// simple ones straight from the DOM)
    pub svg_text_only: bool,
    /// acrender: draw inline SVGs from their DOM and acss styles ([`crate::svg`]) instead of through
    /// usvg. Off until every kind of content it draws is at least as good
    pub svg_native: bool,
    /// acrender: never load `<iframe>` content (`src` / `srcdoc`): the embedder shows something else
    /// in the frame's box (acde-base binds a native window there), so a sub-document would only be
    /// fetched, styled, laid out and painted underneath it every frame
    pub skip_iframe_content: bool,
}

/// acrender: the settings a document is printed with ([`crate::BaseDocument::set_printing`])
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Printing {
    /// Chrome's "Background graphics": print every box's backgrounds. When off (Chrome's
    /// default), the backgrounds of `print-color-adjust: economy` boxes print white and their
    /// light text darker
    pub backgrounds: bool,
}

/// acrender: the media type media queries match (`@media print`)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MediaType {
    #[default]
    Screen,
    Print,
}
