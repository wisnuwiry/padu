//! [`BlockTree`] → GPUI elements.
//!
//! Two properties drive every decision here.
//!
//! **One shaped element per block.** A paragraph becomes a single
//! [`StyledText`] over one flat string with `TextRun`s for its inline styles —
//! not one element per line, and not an element per styled span. Layout cost
//! per block is therefore one measured-layout node and one `shape_text` call,
//! which GPUI's line-layout cache reuses verbatim across frames when the text
//! and wrap width are unchanged.
//!
//! **Color is paint, geometry is layout.** Syntax highlighting, inline-code
//! washes and the selection wash are all painted from geometry read back out of
//! the text's own [`TextLayout`], so none of them can change a row's measured
//! height. That is what lets a streaming code block colorize progressively
//! without ever reflowing, and what keeps the transcript's row measurements
//! stable while a selection is dragged across it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::ui::RestrictScrollExt;

use gpui::{
    AnyElement, App, BorderStyle, Bounds, ClipboardItem, CursorStyle, DispatchPhase, Font,
    FontStyle, FontWeight, Hsla, InteractiveText, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollHandle,
    SharedString, StrikethroughStyle, StyledText, TextLayout, TextRun, TransformationMatrix,
    UnderlineStyle, Window, canvas, div, font, img, point, prelude::*, px, quad, relative, size,
};
use regex::Regex;

use super::highlight::{self, Lang, TokenClass};
use super::mend::PENDING_LINK_URL;
use super::parser::{
    Block, IncrementalParser, InlinePiece, InlineRun, InlineStyle, ListItem, TableAlign, TopBlock,
};
use super::rich::{self, RenderTheme, RichKind};
use super::selection::{
    RegisteredText, SelectionRegistry, SelectionState, Span, TextKey, line_range, word_range,
};
use super::veil::{RowVeil, apply_veil};
use crate::theme::Theme;
use crate::ui::contain_horizontal_scroll;
use crate::ui::scrollbar;
use crate::ui::tooltip::Tooltip;

/// Selection geometry: the laid-out text handle for one painted element.
pub type TextGeometry = TextLayout;

/// The transcript's shared selection handles, specialised to real geometry.
pub type TranscriptSelection = SelectionState<TextGeometry>;

/// An optional app-owned override for clicked markdown links.
///
/// The markdown renderer stays unaware of projects and workspace surfaces;
/// callers that do have that context can intercept a link, while every other
/// markdown view continues to use GPUI's ordinary URL opener.
pub type LinkHandler = Rc<dyn Fn(&str, &mut Window, &mut gpui::App)>;

// ── Layout metrics ─────────────────────────────────────────────────────────
//
// Everything in this block participates in measurement, so these are the only
// numbers that can change a transcript row's height.

/// Paragraph and inline metrics for one text scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub text_size: f32,
    pub line_height: f32,
    pub code_text_size: f32,
    pub code_line_height: f32,
    /// Vertical gap between sibling blocks.
    pub block_gap: f32,
    /// Whether fenced code blocks soft-wrap. Off makes them pan horizontally
    /// instead, following the code word-wrap setting. Part of `Metrics` so it
    /// travels with the code scale every markdown surface already threads
    /// through `scaled_markdown_metrics`.
    pub code_wrap: bool,
}

impl Metrics {
    /// Assistant response scale, matching the transcript's body text.
    pub const BODY: Self = Self {
        text_size: 14.0,
        line_height: 21.0,
        code_text_size: 13.0,
        code_line_height: 19.5,
        block_gap: 10.0,
        code_wrap: true,
    };

    /// User-message scale. Markdown blocks keep the bubble's established body
    /// geometry instead of making every existing plain prompt subtly reflow.
    pub const USER_MESSAGE: Self = Self {
        text_size: 14.5,
        line_height: 21.0,
        code_text_size: 13.0,
        code_line_height: 19.5,
        block_gap: 10.0,
        code_wrap: true,
    };

    /// Compact scale for reasoning, tool detail, and other secondary content.
    /// One notch under [`Metrics::BODY`], not a miniature: secondary reading
    /// text stays close to prose size and leans on color for its hierarchy.
    pub const COMPACT: Self = Self {
        text_size: 13.5,
        line_height: 19.5,
        code_text_size: 13.0,
        code_line_height: 19.5,
        block_gap: 7.0,
        code_wrap: true,
    };

    /// The UI and code font sizes the constants above were authored against.
    /// [`Metrics::scaled`] is the identity at these values, so the settings'
    /// defaults reproduce the authored transcript exactly.
    const AUTHORED_UI_FONT_SIZE: f32 = 14.0;
    const AUTHORED_CODE_FONT_SIZE: f32 = 13.0;

    /// These metrics rescaled to the user's font settings: prose follows the
    /// UI font size, code spans and blocks follow the code font size, and each
    /// surface keeps its authored proportions. Values land on half pixels so
    /// scaled text stays as crisp as the authored sizes.
    pub fn scaled(self, ui_font_size: f32, code_font_size: f32) -> Self {
        let ui = ui_font_size / Self::AUTHORED_UI_FONT_SIZE;
        let code = code_font_size / Self::AUTHORED_CODE_FONT_SIZE;
        let half = |value: f32| (value * 2.0).round() / 2.0;
        Self {
            text_size: half(self.text_size * ui),
            line_height: half(self.line_height * ui),
            code_text_size: half(self.code_text_size * code),
            code_line_height: half(self.code_line_height * code),
            block_gap: half(self.block_gap * ui),
            code_wrap: self.code_wrap,
        }
    }

    /// Document scale for a full-page reading surface: prose at the user's UI
    /// font size and code at the code font size, keeping [`Metrics::BODY`]'s
    /// proportions.
    pub fn document(text_size: f32, code_text_size: f32) -> Self {
        Self {
            text_size,
            line_height: (text_size * 1.55).round(),
            code_text_size,
            code_line_height: (code_text_size * 1.5).round(),
            block_gap: (text_size * 0.72).round(),
            code_wrap: true,
        }
    }

    /// Set whether fenced code blocks wrap. Callers apply the user's code
    /// word-wrap setting after [`Metrics::scaled`] or [`Metrics::document`].
    pub fn with_code_wrap(mut self, wrap: bool) -> Self {
        self.code_wrap = wrap;
        self
    }

    /// Apply the chat typography settings: `line_height` is a multiple of the
    /// message text size, `paragraph_spacing` scales the default gap between
    /// blocks. Both are applied after font scaling so the preference stays
    /// consistent at every UI font size.
    pub fn with_chat_typography(mut self, line_height: f32, paragraph_spacing: f32) -> Self {
        let half = |value: f32| (value * 2.0).round() / 2.0;
        self.line_height = half((self.text_size * line_height).max(self.text_size));
        self.block_gap = half((self.block_gap * paragraph_spacing).max(0.0));
        self
    }
}

pub const SANS_FAMILY: &str = ".SystemUIFont";
/// The bundled mono face. "SF Mono" only exists on machines that installed it
/// with Xcode or Terminal, and silently falls back to the sans face when it
/// does not — which reads as proportional code.
pub const MONO_FAMILY: &str = "JetBrains Mono";

/// Paint-only chip geometry is expressed in ems of the rendered text size so
/// inline code, mentions and file-link chips stay proportional at every font
/// size. They never participate in shaping, so they cannot alter measurement.
const CODE_WASH_RADIUS_EM: f32 = 0.30;
/// The wash hugs the glyphs: ~2.5px at the default body size, the value it
/// had before it was mistakenly widened. A wider inner pad pushes the pill
/// into the neighbouring prose on both sides, so the separation belongs
/// *outside* the wash (the web client's `mx-0.5` margin).
const CODE_WASH_PAD_X_EM: f32 = 0.18;
const CODE_WASH_INSET_Y_EM: f32 = 0.10;
const MENTION_CHIP_RADIUS_EM: f32 = 0.30;
const MENTION_CHIP_PAD_X_EM: f32 = 0.45;
const MENTION_CHIP_INSET_Y_EM: f32 = 0.10;
const MENTION_ICON_SIZE_EM: f32 = 0.90;
const MENTION_ICON_LEFT_EM: f32 = 0.22;
/// File chips reserve two em spaces before the filename (pill inset + icon +
/// gap) and 0.7em after it in `flatten`, then paint the pill and icon inside
/// that reserved space with matching proportions.
const FILE_CHIP_PAD_LEFT_EM: f32 = 1.68;
const FILE_CHIP_PAD_RIGHT_EM: f32 = 0.40;
const FILE_CHIP_INSET_Y_EM: f32 = 0.10;
const FILE_CHIP_ICON_SIZE_EM: f32 = 0.95;
const FILE_CHIP_ICON_LEFT_EM: f32 = 0.36;

/// Heading scale relative to body text, by level.
fn heading_metrics(level: u8, metrics: &Metrics) -> (f32, f32, FontWeight) {
    let (scale, weight) = match level {
        1 => (1.45, FontWeight::BOLD),
        2 => (1.28, FontWeight::BOLD),
        3 => (1.14, FontWeight::SEMIBOLD),
        4 => (1.05, FontWeight::SEMIBOLD),
        _ => (1.0, FontWeight::SEMIBOLD),
    };
    let size = (metrics.text_size * scale).round();
    let body_ratio = if metrics.text_size > 0.0 {
        metrics.line_height / metrics.text_size
    } else {
        1.5
    };
    (size, (size * body_ratio * (1.42 / 1.5)).round(), weight)
}

// ── Palette ────────────────────────────────────────────────────────────────

/// Colors for markdown paint, resolved once per render from the theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub text: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub ghost: Hsla,
    pub border: Hsla,
    pub inset: Hsla,
    pub overlay: Hsla,
    /// Opaque app canvas. Translucent washes like [`Palette::overlay`] carry an
    /// RGB that reads light in dark mode and dark in light mode, so they must
    /// never back opaque math (tint blending, contrast) — use this instead.
    pub canvas: Hsla,
    pub code_text: Hsla,
    pub code_wash: Hsla,
    pub selection: Hsla,
    pub search_match: Hsla,
    pub active_search_match: Hsla,
    pub accent: Hsla,
    pub mention_wash: Hsla,
    pub mention_border: Hsla,
    pub added: Hsla,
    pub removed: Hsla,
    pub warning: Hsla,
    is_dark: bool,
}

impl Palette {
    pub fn from_theme(theme: &Theme) -> Self {
        let search_yellow = gpui::hsla(
            48.0 / 360.0,
            0.95,
            if theme.is_dark { 0.48 } else { 0.55 },
            1.0,
        );
        let active_search_orange = gpui::hsla(
            30.0 / 360.0,
            1.0,
            if theme.is_dark { 0.50 } else { 0.54 },
            1.0,
        );
        Self {
            text: theme.text,
            secondary: theme.text_secondary,
            tertiary: theme.text_tertiary,
            ghost: theme.text_ghost,
            border: theme.border,
            inset: theme.inset,
            overlay: theme.overlay,
            canvas: theme.canvas,
            code_text: theme.code_text,
            code_wash: theme.code_wash,
            selection: theme.selection,
            search_match: search_yellow.opacity(if theme.is_dark { 0.18 } else { 0.20 }),
            active_search_match: active_search_orange.opacity(if theme.is_dark {
                0.78
            } else {
                0.70
            }),
            accent: theme.accent,
            mention_wash: theme.inset,
            mention_border: theme.border,
            added: theme.success,
            removed: theme.danger,
            warning: theme.warning,
            is_dark: theme.is_dark,
        }
    }

    /// Theme colors for the rich renderer, as the hex strings MathJax
    /// consumes. The font size drives the SVG's em/ex resolution so rendered
    /// math scales with the transcript text. The same value also keys the
    /// Mermaid disk/memory cache (see [`Palette::mermaid_theme`]).
    pub fn rich_theme(&self, font_px: f32) -> RenderTheme {
        RenderTheme {
            is_dark: self.is_dark,
            font_px,
            text: hsla_hex(self.text),
            secondary: hsla_hex(self.secondary),
            tertiary: hsla_hex(self.tertiary),
            border: hsla_hex(self.border),
            card: hsla_hex(self.inset),
            surface: hsla_hex(self.overlay),
            accent: hsla_hex(self.accent),
            success: hsla_hex(self.added),
            warning: hsla_hex(self.warning),
            danger: hsla_hex(self.removed),
            font_family: "system-ui".into(),
        }
    }

    /// Native Mermaid theme for `padu-mermaid`, derived from the same palette
    /// as [`Palette::rich_theme`] so diagrams always match the active theme.
    /// Nodes use `inset` fills; node accents rotate through the status hues so
    /// adjacent nodes stay distinguishable in both appearances. Diagram labels
    /// use the transcript prose face ([`SANS_FAMILY`]), never a generic stack.
    ///
    /// Opaque roles (canvas, strokes) deliberately avoid the translucent
    /// washes: `overlay`/`border` carry an RGB that reads light in dark mode
    /// and dark in light mode, so blending or stroking with them raw inverts
    /// the appearances. They are composited over [`Palette::canvas`] first.
    pub fn mermaid_theme(&self) -> bezel_mermaid::Options {
        bezel_mermaid::Options {
            font_family: Some(SANS_FAMILY.into()),
            ..Default::default()
        }
    }

    /// Token colors. Deliberately restrained: three hues plus muted comments,
    /// so a code block still reads as part of a graphite transcript. Shared with
    /// the code editor, so both surfaces colour code identically.
    pub fn token(&self, class: TokenClass) -> Hsla {
        let dark = self.is_dark;
        match class {
            TokenClass::Keyword => hue(dark, 0xC98BC0, 0x9A4B92),
            TokenClass::Literal => hue(dark, 0xD9A05B, 0x9A6019),
            TokenClass::String => hue(dark, 0x94C08A, 0x3F7A36),
            TokenClass::Comment => self.ghost,
            TokenClass::Number => hue(dark, 0xD9A05B, 0x9A6019),
            TokenClass::Type => hue(dark, 0x8FB8D9, 0x2F6690),
            TokenClass::Function => hue(dark, 0x8FB8D9, 0x2F6690),
            TokenClass::Meta => self.tertiary,
            TokenClass::Mention => self.accent,
            TokenClass::Added => self.added,
            TokenClass::Removed => self.removed,
        }
    }
}

fn hue(is_dark: bool, dark: u32, light: u32) -> Hsla {
    gpui::rgb(if is_dark { dark } else { light }).into()
}

fn hsla_hex(color: Hsla) -> String {
    let rgba = gpui::Rgba::from(color);
    format!(
        "#{:02x}{:02x}{:02x}",
        (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

/// Composite a translucent wash over the opaque canvas for roles that need
/// solid paint. Padu's `overlay`/`border` tones are alpha washes whose RGB is
/// inverted across appearances (light in dark mode, dark in light mode), so
/// using them raw as strokes — or as the base of tint math that ignores
/// alpha — flips dark and light rendering.
#[allow(dead_code)]
fn opaque_over_canvas(wash: Hsla, canvas: Hsla) -> Hsla {
    let fg = gpui::Rgba::from(wash);
    let bg = gpui::Rgba::from(canvas);
    gpui::Hsla::from(gpui::Rgba {
        r: fg.r * fg.a + bg.r * (1.0 - fg.a),
        g: fg.g * fg.a + bg.g * (1.0 - fg.a),
        b: fg.b * fg.a + bg.b * (1.0 - fg.a),
        a: 1.0,
    })
}

// ── Flattened inline text ──────────────────────────────────────────────────

/// One block's inline content, ready to shape: a flat string, the `TextRun`s
/// that tile it exactly, plus the byte ranges that need paint-only decoration.
#[derive(Clone, Debug)]
pub struct FileLinkRange {
    /// Whole reserved chip range (left icon space + label + right padding).
    /// Used for click hit-testing, tooltips and copy-as-markdown replacement.
    pub chip: Range<usize>,
    /// The filename glyph range inside `chip`, used to paint the pill and icon.
    pub label: Range<usize>,
    pub target: String,
}

#[derive(Clone)]
pub struct FlatText {
    pub text: SharedString,
    /// Shared copy of `text` for selection registration so painting never
    /// reallocates and copies every visible text block each frame.
    pub selection_text: Rc<str>,
    pub runs: Vec<TextRun>,
    pub links: Vec<(Range<usize>, String)>,
    pub code_ranges: Vec<Range<usize>>,
    pub mention_ranges: Vec<Range<usize>>,
    pub file_link_ranges: Vec<FileLinkRange>,
}

/// One literal find-in-page hit inside a shaped markdown text element.
///
/// `ordinal` is the same stable per-row element ordinal used by [`TextKey`],
/// so a search performed before an off-screen row is mounted can still point
/// at the exact range the renderer will paint after navigation reveals it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TextSearchMatch {
    pub ordinal: usize,
    pub range: Range<usize>,
}

/// Paint-only search state for one markdown row. The match list is prepared
/// when the query changes; rendering only indexes the ranges for each visible
/// text element and never scans the message again on a frame.
#[derive(Clone)]
pub struct SearchHighlights {
    pub matches: Rc<Vec<TextSearchMatch>>,
    pub active: Option<TextSearchMatch>,
}

/// Flatten inline runs for shaping. Pure given the palette and base weight.
pub fn flatten(
    runs: &[InlineRun],
    palette: &Palette,
    base_weight: FontWeight,
    base_color: Hsla,
) -> FlatText {
    let mut text = String::new();
    let mut out: Vec<TextRun> = Vec::with_capacity(runs.len());
    let mut links: Vec<(Range<usize>, String)> = Vec::new();
    let mut code_ranges: Vec<Range<usize>> = Vec::new();
    let mut mention_ranges: Vec<Range<usize>> = Vec::new();
    let mut file_link_ranges: Vec<FileLinkRange> = Vec::new();

    for run in runs {
        if run.text.is_empty() {
            continue;
        }

        if run.style.code && is_inline_code_file_path(&run.text) {
            let target = run.text.trim();
            let chip_start = text.len();
            // Two em spaces reserve the pill's left inset, file icon and the
            // gap before the filename; 0.7em on the right reserves the trailing
            // inset plus separation from following prose.
            text.push('\u{2003}');
            text.push('\u{2003}');
            let label_start = text.len();
            text.push_str(target);
            let label_end = text.len();
            text.push('\u{2002}');
            text.push('\u{2009}');
            let chip_end = text.len();

            let mut chip_font = font(SANS_FAMILY);
            chip_font.weight = FontWeight::MEDIUM;
            out.push(TextRun {
                len: label_start - chip_start,
                font: chip_font.clone(),
                color: gpui::transparent_black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            out.push(TextRun {
                len: label_end - label_start,
                font: chip_font.clone(),
                color: base_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            out.push(TextRun {
                len: chip_end - label_end,
                font: chip_font,
                color: gpui::transparent_black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            file_link_ranges.push(FileLinkRange {
                chip: chip_start..chip_end,
                label: label_start..label_end,
                target: target.to_owned(),
            });
            continue;
        }

        if let Some(target) = run
            .style
            .link
            .as_deref()
            .filter(|target| is_local_file_link(target))
        {
            let basename = crate::inline_file::target_basename(target);
            let chip_start = text.len();
            text.push('\u{2003}');
            text.push('\u{2003}');
            let label_start = text.len();
            text.push_str(&basename);
            let label_end = text.len();
            text.push('\u{2002}');
            text.push('\u{2009}');
            let chip_end = text.len();

            let mut chip_font = font(SANS_FAMILY);
            chip_font.weight = FontWeight::MEDIUM;
            out.push(TextRun {
                len: label_start - chip_start,
                font: chip_font.clone(),
                color: gpui::transparent_black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            out.push(TextRun {
                len: label_end - label_start,
                font: chip_font.clone(),
                color: base_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            out.push(TextRun {
                len: chip_end - label_end,
                font: chip_font,
                color: gpui::transparent_black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            links.push((chip_start..chip_end, target.to_owned()));
            file_link_ranges.push(FileLinkRange {
                chip: chip_start..chip_end,
                label: label_start..label_end,
                target: target.to_owned(),
            });
            continue;
        }

        let start = text.len();
        text.push_str(&run.text);
        let end = text.len();

        let mut run_font = font(if run.style.code {
            MONO_FAMILY
        } else {
            SANS_FAMILY
        });
        run_font.weight = if run.style.bold && base_weight < FontWeight::SEMIBOLD {
            FontWeight::SEMIBOLD
        } else {
            base_weight
        };
        run_font.style = if run.style.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };

        if run.style.code {
            // Merge neighbouring code runs so their washes form one box.
            match code_ranges.last_mut() {
                Some(range) if range.end == start => range.end = end,
                _ => code_ranges.push(start..end),
            }
        }
        if run.style.mention {
            mention_ranges.push(start..end);
            if run.text.starts_with('@') && run.text.len() > 1 {
                out.push(TextRun {
                    len: 1,
                    font: run_font.clone(),
                    color: gpui::transparent_black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                let folder_suffix = run.text.ends_with('/');
                let mut filename_font = run_font.clone();
                filename_font.weight = FontWeight::MEDIUM;
                out.push(TextRun {
                    len: run.text.len() - 1 - usize::from(folder_suffix),
                    font: filename_font,
                    color: palette.text,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                if folder_suffix {
                    out.push(TextRun {
                        len: 1,
                        font: run_font,
                        color: gpui::transparent_black(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    });
                }
                continue;
            }
        }
        if let Some(url) = &run.style.link {
            // A still-streaming link keeps link styling — so the URL settling
            // changes nothing visually — but must not become clickable.
            if url != PENDING_LINK_URL {
                match links.last_mut() {
                    Some((range, last)) if range.end == start && last == url => range.end = end,
                    _ => links.push((start..end, url.clone())),
                }
            }
        }

        out.push(TextRun {
            len: run.text.len(),
            font: run_font,
            color: if run.style.mention {
                palette.accent
            } else if run.style.code {
                palette.code_text
            } else {
                base_color
            },
            // Inline code's wash is painted as *rounded* quads by the canvas
            // underlay; a run background could only ever be a square box.
            background_color: None,
            underline: if run.style.underline {
                Some(UnderlineStyle {
                    color: None,
                    thickness: px(1.0),
                    wavy: false,
                })
            } else {
                run.style
                    .link
                    .as_deref()
                    .filter(|url| !is_local_file_link(url))
                    .map(|_| UnderlineStyle {
                        color: Some(palette.tertiary),
                        thickness: px(1.0),
                        wavy: false,
                    })
            },
            strikethrough: run.style.strikethrough.then_some(StrikethroughStyle {
                thickness: px(1.0),
                color: Some(palette.tertiary),
            }),
        });
    }

    let selection_text: Rc<str> = Rc::from(text.as_str());
    FlatText {
        text: text.into(),
        selection_text,
        runs: out,
        links,
        code_ranges,
        mention_ranges,
        file_link_ranges,
    }
}

fn is_local_file_link(url: &str) -> bool {
    crate::inline_file::is_local_file_target(url)
}

/// Inline code commonly carries a file path from a tool result. Keep ordinary
/// identifiers in the normal code wash, but give path-like values the same
/// full-label chip treatment as an explicit local-file markdown link.
fn is_inline_code_file_path(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || !is_local_file_link(value) {
        return false;
    }
    let basename = crate::inline_file::target_basename(value);
    value.starts_with(['/', '~'])
        || value.starts_with("./")
        || value.starts_with("../")
        || value.contains(['/', '\\'])
        || Path::new(value).extension().is_some()
        || crate::app::right_panel::file_icon_for_path(&basename) != "icons/file-types/file.svg"
}

/// A flat string with uniform styling, for non-markdown transcript text.
pub fn flatten_plain(
    text: impl Into<SharedString>,
    family: &'static str,
    weight: FontWeight,
    color: Hsla,
) -> FlatText {
    let text: SharedString = text.into();
    let mut run_font = font(family);
    run_font.weight = weight;
    let runs = if text.is_empty() {
        Vec::new()
    } else {
        vec![TextRun {
            len: text.len(),
            font: run_font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }]
    };
    let selection_text: Rc<str> = Rc::from(text.as_ref());
    FlatText {
        text,
        selection_text,
        runs,
        links: Vec::new(),
        code_ranges: Vec::new(),
        mention_ranges: Vec::new(),
        file_link_ranges: Vec::new(),
    }
}

// ── Per-message state ──────────────────────────────────────────────────────

/// Everything the renderer keeps between frames for one markdown body.
///
/// The flatten cache is keyed by element ordinal and pruned only back to the
/// parser's stable prefix, so a streamed delta rebuilds the final block's
/// elements and reuses every settled one.
pub struct MarkdownView {
    parser: IncrementalParser,
    /// Mended replacement for the final block while streaming.
    tail: Vec<TopBlock>,
    flats: RefCell<HashMap<usize, Rc<FlatText>>>,
    /// First element ordinal belonging to the final block — the only block an
    /// append can change. Recorded during render, because only the renderer
    /// knows how many text elements each block expands into.
    volatile_from: Cell<usize>,
    /// Style the cached flats were built for. Colors live inside `TextRun`s, so
    /// a theme switch has to drop them or the transcript keeps painting the old
    /// palette.
    style: Cell<Option<(Palette, Metrics)>>,
    /// Per-element opacity spans for the live response. Text is committed to
    /// layout immediately; only these paint colors animate.
    veil: RefCell<RowVeil>,
    /// Code-block ordinals currently showing successful copy feedback. Kept
    /// outside the parsed/flattened caches so a three-second icon change never
    /// invalidates text shaping.
    copied_code_blocks: Rc<RefCell<HashMap<usize, u64>>>,
    /// Horizontal pan state for unwrapped code blocks, one per element
    /// ordinal. Keyed and pruned with `flats`, so a re-parse cannot leave a
    /// stale handle pointing at a block that moved.
    code_pan: RefCell<HashMap<usize, CodePan>>,
    streaming: Cell<bool>,
}

/// Horizontal scroll state for one unwrapped code block: where it is panned
/// to, and the overlay scrollbar drawn along its bottom edge.
#[derive(Clone)]
struct CodePan {
    handle: ScrollHandle,
    scrollbar: Rc<scrollbar::ScrollbarState>,
}

impl Default for MarkdownView {
    fn default() -> Self {
        Self::new()
    }
}

impl MarkdownView {
    pub fn new() -> Self {
        Self {
            parser: IncrementalParser::new(),
            tail: Vec::new(),
            flats: RefCell::new(HashMap::new()),
            volatile_from: Cell::new(0),
            style: Cell::new(None),
            veil: RefCell::new(RowVeil::default()),
            copied_code_blocks: Rc::new(RefCell::new(HashMap::new())),
            code_pan: RefCell::new(HashMap::new()),
            streaming: Cell::new(false),
        }
    }

    /// The horizontal pan state for the element at `ordinal`, created on first
    /// use. Code blocks keep their scroll position across frames this way, and
    /// the handle is what lets a wheel gesture be held in the block instead of
    /// scrolling the transcript behind it.
    fn code_pan(&self, ordinal: usize) -> CodePan {
        self.code_pan
            .borrow_mut()
            .entry(ordinal)
            .or_insert_with(|| CodePan {
                handle: ScrollHandle::new(),
                scrollbar: scrollbar::ScrollbarState::new(),
            })
            .clone()
    }

    /// A view attached to an already-streaming body. Its first rendered text
    /// becomes the full-opacity baseline; later appends fade normally.
    pub fn seeded() -> Self {
        let view = Self::new();
        *view.veil.borrow_mut() = RowVeil::seeded();
        view
    }

    /// Reattach an existing parsed view without animating text that arrived
    /// while its session was off screen.
    pub fn seed_streaming_baseline(&self) {
        *self.veil.borrow_mut() = RowVeil::seeded();
    }

    /// Point the view at `text`. `mend` closes hanging inline markers, which is
    /// wanted while a response streams and not once it has settled.
    /// Bytes of source this view retains. Parsed structures run to roughly
    /// seventeen times this, so it is the honest unit for bounding a cache.
    pub fn source_len(&self) -> usize {
        self.parser.text().len()
    }

    pub fn set_text(&mut self, text: &str, mend: bool) {
        let was_streaming = self.streaming.replace(mend);
        if !mend && was_streaming {
            *self.veil.borrow_mut() = RowVeil::default();
        } else if mend && !was_streaming && !self.parser.text().is_empty() {
            // A completed body that starts streaming again already has a
            // rendered baseline. Do not make that history dissolve again.
            *self.veil.borrow_mut() = RowVeil::seeded();
        }
        let changed = self.parser.text() != text;
        if changed {
            // The append path reuses the settled prefix, so its cached flats
            // stay valid. A full reparse can change any block, so the flats
            // built for the previous text are stale wholesale — an edit that
            // lands mid-document must not keep rendering the old text.
            let prefix_stable = self.parser.set_text(text);
            if !prefix_stable {
                self.flats.borrow_mut().clear();
                self.code_pan.borrow_mut().clear();
                self.volatile_from.set(0);
            }
        }
        // The mended display tail depends only on the source and the
        // streaming flag. Deriving it re-mends — and, with a hanging marker,
        // re-parses — the final block, and `set_text` runs for every visible
        // row on every frame, so a frame that changed neither input must not
        // pay for it.
        if changed || mend != was_streaming {
            let tail = if mend {
                self.parser.display_tail().unwrap_or_default()
            } else {
                Vec::new()
            };
            if changed || tail != self.tail {
                self.tail = tail;
                // Markdown block structure only ever extends the final block,
                // so every element before it is still valid. A streamed delta
                // thus re-flattens one block instead of the whole response.
                let boundary = self.volatile_from.get();
                self.flats
                    .borrow_mut()
                    .retain(|ordinal, _| *ordinal < boundary);
                self.code_pan
                    .borrow_mut()
                    .retain(|ordinal, _| *ordinal < boundary);
            }
        }
    }

    /// Drop cached flats if the style they were built for no longer applies.
    fn sync_style(&self, palette: &Palette, metrics: &Metrics) {
        let current = (*palette, *metrics);
        if self.style.get() != Some(current) {
            self.style.set(Some(current));
            self.flats.borrow_mut().clear();
            self.code_pan.borrow_mut().clear();
        }
    }

    /// Flattened inline content for the element at `ordinal`, built on miss.
    fn flat(&self, ordinal: usize, build: impl FnOnce() -> FlatText) -> Rc<FlatText> {
        self.flats
            .borrow_mut()
            .entry(ordinal)
            .or_insert_with(|| Rc::new(build()))
            .clone()
    }

    /// Display blocks in document order: the settled prefix, then the mended
    /// tail when one is active.
    fn blocks(&self) -> impl Iterator<Item = &Block> + '_ {
        let all = &self.parser.tree().blocks;
        let settled = if self.tail.is_empty() {
            all.len()
        } else {
            all.len().saturating_sub(1)
        };
        all[..settled]
            .iter()
            .chain(self.tail.iter())
            .map(|top| &top.block)
    }
}

// ── Render context ─────────────────────────────────────────────────────────

/// Everything a render pass needs, plus the element counter that assigns
/// document-ordered keys. Keys stay stable frame to frame as long as the block
/// structure does, which is what lets a selection survive scrolling.
pub struct Ctx<'a> {
    row: Rc<str>,
    palette: &'a Palette,
    metrics: Metrics,
    selection: TranscriptSelection,
    search: Option<SearchHighlights>,
    link_handler: Option<LinkHandler>,
    /// Cross-frame flatten cache, when this render has one to consult.
    cache: Option<&'a MarkdownView>,
    next_ordinal: Cell<usize>,
    /// Set while rendering the first element of a block, for copy spacing.
    starts_block: Cell<bool>,
    animate_streaming: bool,
    now: Instant,
}

impl<'a> Ctx<'a> {
    pub fn new(
        row: impl Into<Rc<str>>,
        palette: &'a Palette,
        metrics: Metrics,
        selection: TranscriptSelection,
    ) -> Self {
        Self {
            row: row.into(),
            palette,
            metrics,
            selection,
            search: None,
            link_handler: None,
            cache: None,
            next_ordinal: Cell::new(0),
            starts_block: Cell::new(true),
            animate_streaming: true,
            now: Instant::now(),
        }
    }

    #[allow(dead_code)]
    pub fn selection(&self) -> &TranscriptSelection {
        &self.selection
    }

    pub fn with_link_handler(mut self, handler: LinkHandler) -> Self {
        self.link_handler = Some(handler);
        self
    }

    pub fn with_search_highlights(mut self, highlights: SearchHighlights) -> Self {
        self.search = Some(highlights);
        self
    }

    pub fn with_streaming_animation(mut self, animate: bool) -> Self {
        self.animate_streaming = animate;
        self
    }

    fn with_cache(&self, view: &'a MarkdownView) -> Self {
        Self {
            row: self.row.clone(),
            palette: self.palette,
            metrics: self.metrics,
            selection: self.selection.clone(),
            search: self.search.clone(),
            link_handler: self.link_handler.clone(),
            cache: Some(view),
            next_ordinal: Cell::new(self.next_ordinal.get()),
            starts_block: Cell::new(self.starts_block.get()),
            animate_streaming: self.animate_streaming,
            now: Instant::now(),
        }
    }

    fn next_key(&self) -> TextKey {
        let ordinal = self.next_ordinal.get();
        self.next_ordinal.set(ordinal + 1);
        TextKey::new(self.row.clone(), ordinal)
    }

    fn take_block_break(&self) -> bool {
        self.starts_block.replace(false)
    }

    /// Flatten through the cache when one is wired: a settled block reuses its
    /// string and `TextRun`s untouched, so an unchanged paragraph costs one
    /// `Rc` clone per frame instead of a fresh allocation.
    fn flat(&self, ordinal: usize, build: impl FnOnce() -> FlatText) -> Rc<FlatText> {
        match self.cache {
            Some(view) => view.flat(ordinal, build),
            None => Rc::new(build()),
        }
    }

    /// [`MarkdownView::code_pan`] through this render's cache. `None` for a
    /// render with no cache to keep the state in; such a block falls back to
    /// GPUI's own element-state scrolling and gives up the wheel hold and
    /// scrollbar.
    fn code_pan_handle(&self, ordinal: usize) -> Option<CodePan> {
        self.cache.map(|view| view.code_pan(ordinal))
    }
}

// ── The shared text primitive ──────────────────────────────────────────────

/// One selectable, decorated text element.
///
/// The `canvas` underlay is an *earlier sibling* than the text, so GPUI paints
/// it first — underneath the glyphs — while the text's prepaint has already
/// filled in the shared [`TextLayout`]. That ordering is what lets a pure-paint
/// pass read real glyph geometry without a second layout pass.
fn text_element_with_selection(
    flat: Rc<FlatText>,
    runs: Vec<TextRun>,
    key: TextKey,
    selection: TranscriptSelection,
    search: Option<SearchHighlights>,
    link_handler: Option<LinkHandler>,
    code_wash: Hsla,
    mention_wash: Hsla,
    mention_border: Hsla,
    _mention_icon: Hsla,
    selection_wash: Hsla,
    search_match_wash: Hsla,
    active_search_match_wash: Hsla,
    text_size: f32,
    block_break: bool,
) -> AnyElement {
    let styled = StyledText::new(flat.text.clone()).with_runs(runs);
    let layout = styled.layout().clone();

    let body: AnyElement = if flat.links.is_empty() {
        styled.into_any_element()
    } else {
        let ranges: Vec<_> = flat.links.iter().map(|(range, _)| range.clone()).collect();
        let link_flat = Rc::clone(&flat);
        let id = SharedString::from(format!("{}-t{}", key.row, key.index));
        InteractiveText::new(id, styled)
            .on_click(ranges, move |clicked, window, cx| {
                if let Some((_, url)) = link_flat.links.get(clicked) {
                    if let Some(handler) = &link_handler {
                        handler(url, window, cx);
                    } else {
                        cx.open_url(url);
                    }
                }
            })
            .into_any_element()
    };

    let underlay = canvas(|_, _, _| (), {
        let flat = Rc::clone(&flat);
        let layout = layout.clone();
        let key = key.clone();
        move |_, _, window, cx| {
            let em = text_size.max(1.0);
            for range in &flat.code_ranges {
                for rect in range_rects(
                    &layout,
                    range,
                    em * CODE_WASH_PAD_X_EM,
                    em * CODE_WASH_INSET_Y_EM,
                ) {
                    window.paint_quad(quad(
                        rect,
                        px(em * CODE_WASH_RADIUS_EM),
                        code_wash,
                        px(0.0),
                        gpui::transparent_black(),
                        BorderStyle::default(),
                    ));
                }
            }
            for chip in &flat.file_link_ranges {
                let glyph_rects = range_rects(&layout, &chip.label, 0.0, 0.0);
                let Some(first) = glyph_rects.first() else {
                    continue;
                };
                let pad_left = em * FILE_CHIP_PAD_LEFT_EM;
                let pad_right = em * FILE_CHIP_PAD_RIGHT_EM;
                let inset_y = em * FILE_CHIP_INSET_Y_EM;
                let radius = em * MENTION_CHIP_RADIUS_EM;
                let pill_left = first.left() - px(pad_left);
                for (index, glyph) in glyph_rects.iter().enumerate() {
                    let left = if index == 0 {
                        pill_left
                    } else {
                        glyph.left() - px(em * 0.30)
                    };
                    let right = glyph.right() + px(pad_right);
                    let top = glyph.top() + px(inset_y);
                    let height = glyph.size.height - px(2.0 * inset_y);
                    window.paint_quad(quad(
                        Bounds::new(point(left, top), size((right - left).max(px(1.0)), height)),
                        px(radius),
                        mention_wash,
                        px(1.0),
                        mention_border,
                        BorderStyle::default(),
                    ));
                }
                let icon_path = if chip.target.ends_with(['/', '\\']) {
                    "icons/folder.svg"
                } else {
                    crate::app::right_panel::file_icon_for_path(
                        &crate::inline_file::target_basename(&chip.target),
                    )
                };
                let icon_size = (em * FILE_CHIP_ICON_SIZE_EM).max(10.0);
                let icon_bounds = Bounds::new(
                    point(
                        pill_left + px(em * FILE_CHIP_ICON_LEFT_EM),
                        first.top() + (first.size.height - px(icon_size)) / 2.0,
                    ),
                    size(px(icon_size), px(icon_size)),
                );
                let _ = window.paint_svg(
                    icon_bounds,
                    icon_path.into(),
                    None,
                    TransformationMatrix::unit(),
                    crate::app::right_panel::file_icon_color(icon_path),
                    cx,
                );
            }
            let mention_pad_x = em * MENTION_CHIP_PAD_X_EM;
            let mention_inset_y = em * MENTION_CHIP_INSET_Y_EM;
            let mention_radius = em * MENTION_CHIP_RADIUS_EM;
            for range in &flat.mention_ranges {
                let glyph_rects = range_rects(&layout, range, 0.0, 0.0);
                for rect in range_rects(&layout, range, mention_pad_x, mention_inset_y) {
                    window.paint_quad(quad(
                        rect,
                        px(mention_radius),
                        mention_wash,
                        px(1.0),
                        mention_border,
                        BorderStyle::default(),
                    ));
                }
                if let Some(first) = glyph_rects.first() {
                    let mention_str = &flat.text[range.clone()];
                    let is_folder = mention_str.ends_with('/');
                    let file_name = mention_str.trim_start_matches('@').trim_end_matches('/');
                    let icon_path = if is_folder {
                        "icons/folder.svg"
                    } else {
                        crate::app::right_panel::file_icon_for_path(file_name)
                    };
                    let icon_size = (em * MENTION_ICON_SIZE_EM).max(10.0);
                    let pill_left = first.left() - px(mention_pad_x);
                    let icon_bounds = Bounds::new(
                        point(
                            pill_left + px(em * MENTION_ICON_LEFT_EM),
                            first.top() + (first.size.height - px(icon_size)) / 2.0,
                        ),
                        size(px(icon_size), px(icon_size)),
                    );
                    let _ = window.paint_svg(
                        icon_bounds,
                        icon_path.into(),
                        None,
                        TransformationMatrix::unit(),
                        crate::app::right_panel::file_icon_color(icon_path),
                        cx,
                    );
                }
            }
            if let Some(search) = &search {
                let first = search
                    .matches
                    .partition_point(|found| found.ordinal < key.index);
                for found in search.matches[first..]
                    .iter()
                    .take_while(|found| found.ordinal == key.index)
                {
                    let color = if search.active.as_ref() == Some(found) {
                        active_search_match_wash
                    } else {
                        search_match_wash
                    };
                    for rect in range_rects(&layout, &found.range, 1.0, 1.0) {
                        window.paint_quad(quad(
                            rect,
                            px(2.0),
                            color,
                            px(0.0),
                            gpui::transparent_black(),
                            BorderStyle::default(),
                        ));
                    }
                }
            }
            if let Some(range) = selection.selection.borrow().wash_range(&key) {
                for rect in range_rects(&layout, &range, 0.0, 0.0) {
                    window.paint_quad(quad(
                        rect,
                        px(0.0),
                        selection_wash,
                        px(0.0),
                        gpui::transparent_black(),
                        BorderStyle::default(),
                    ));
                }
            }
            // Paint order is document order, so simply appending here
            // rebuilds the frame's selection continuity.
            let file_links = if flat.file_link_ranges.is_empty() {
                Vec::new()
            } else {
                flat.file_link_ranges
                    .iter()
                    .map(|chip| {
                        (
                            chip.chip.clone(),
                            crate::inline_file::markdown_file_reference(&chip.target),
                        )
                    })
                    .collect()
            };
            selection.registry.borrow_mut().push(RegisteredText {
                key: key.clone(),
                text: Rc::clone(&flat.selection_text),
                file_links,
                block_break,
                geometry: layout.clone(),
            });
        }
    })
    .absolute()
    .size_full();

    // Avoid allocating a stateful element ID and tooltip wrapper for the vast
    // majority of text blocks that contain no file link chips.
    if flat.file_link_ranges.is_empty() {
        return div()
            .relative()
            .w_full()
            .min_w_0()
            .cursor(CursorStyle::IBeam)
            .child(underlay)
            .child(body)
            .into_any_element();
    }

    let tooltip_layout = layout;
    let tooltip_flat = flat;
    let tooltip_id = SharedString::from(format!("{}-t{}-file-tooltip", key.row, key.index));
    div()
        .id(tooltip_id)
        .relative()
        .w_full()
        .min_w_0()
        .cursor(CursorStyle::IBeam)
        .tooltip(move |window, cx| {
            let target = tooltip_layout
                .index_for_position(window.mouse_position())
                .ok()
                .and_then(|offset| {
                    tooltip_flat
                        .file_link_ranges
                        .iter()
                        .find(|chip| chip.chip.contains(&offset))
                })
                .map(|chip| crate::inline_file::display_target(&chip.target))
                .unwrap_or_default();
            Tooltip::new(target).build(window, cx)
        })
        .child(underlay)
        .child(body)
        .into_any_element()
}

fn text_element(flat: &Rc<FlatText>, key: TextKey, ctx: &Ctx) -> AnyElement {
    let runs = match ctx
        .cache
        .filter(|view| ctx.animate_streaming && view.streaming.get())
    {
        Some(view) => {
            let spans = view
                .veil
                .borrow_mut()
                .advance(key.index, flat.text.as_ref(), ctx.now);
            apply_veil(flat.runs.clone(), &spans)
        }
        None => flat.runs.clone(),
    };
    text_element_with_selection(
        Rc::clone(flat),
        runs,
        key,
        ctx.selection.clone(),
        ctx.search.clone(),
        ctx.link_handler.clone(),
        ctx.palette.code_wash,
        ctx.palette.mention_wash,
        ctx.palette.mention_border,
        ctx.palette.accent,
        ctx.palette.selection,
        ctx.palette.search_match,
        ctx.palette.active_search_match,
        ctx.metrics.text_size,
        ctx.take_block_break(),
    )
}

/// A selectable styled line outside the markdown block renderer.
///
/// Diff viewers and other virtualized code surfaces can share the transcript's
/// cross-element selection behavior without manufacturing a markdown tree.
/// The caller supplies a stable key in paint order and decides whether copying
/// across this element should insert a paragraph break or a single newline.
#[allow(clippy::too_many_arguments)]
pub fn selectable_flat_text(
    flat: &FlatText,
    key: TextKey,
    selection: TranscriptSelection,
    code_wash: Hsla,
    selection_wash: Hsla,
    text_size: f32,
    block_break: bool,
) -> AnyElement {
    text_element_with_selection(
        Rc::new(flat.clone()),
        flat.runs.clone(),
        key,
        selection,
        None,
        None,
        code_wash,
        gpui::transparent_black(),
        gpui::transparent_black(),
        gpui::transparent_black(),
        selection_wash,
        gpui::transparent_black(),
        gpui::transparent_black(),
        text_size,
        block_break,
    )
}

/// A selectable plain-text element: user messages, tool output, anything that
/// is not markdown but still takes part in transcript-wide selection.
pub fn plain_text(
    text: impl Into<SharedString>,
    family: &'static str,
    weight: FontWeight,
    color: Hsla,
    ctx: &Ctx,
) -> AnyElement {
    let key = ctx.next_key();
    let flat = ctx.flat(key.index, || flatten_plain(text, family, weight, color));
    text_element(&flat, key, ctx)
}

/// Flattened, syntax-highlighted code for one element. Exposed beside the
/// per-frame cache so an owning view can hold the shaped runs across frames
/// instead of re-lexing unchanged content on every render.
pub fn highlight_flat(
    code: impl Into<SharedString>,
    lang: Option<Lang>,
    palette: &Palette,
) -> FlatText {
    let code: SharedString = code.into();
    let mut code_font = font(MONO_FAMILY);
    code_font.weight = FontWeight::NORMAL;
    let selection_text: Rc<str> = Rc::from(code.as_ref());
    FlatText {
        runs: code_runs(&code, lang, &code_font, palette),
        text: code,
        selection_text,
        links: Vec::new(),
        code_ranges: Vec::new(),
        mention_ranges: Vec::new(),
        file_link_ranges: Vec::new(),
    }
}

/// Paint a [`FlatText`] the caller built earlier — a cached [`highlight_flat`]
/// result — as a selectable element. The caller owns invalidation.
pub fn flat_text(flat: &Rc<FlatText>, ctx: &Ctx) -> AnyElement {
    let key = ctx.next_key();
    text_element(flat, key, ctx)
}

/// A zero-size canvas that clears the frame's registry. Paint it *before* any
/// transcript text so the registry holds exactly this frame's visible elements.
pub fn frame_reset(selection: TranscriptSelection) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, _, _| selection.registry.borrow_mut().clear(),
    )
    .absolute()
    .w(px(0.0))
    .h(px(0.0))
}

// ── Selection geometry and input ───────────────────────────────────────────

/// Wash boxes for one byte range: one box per visual row the range covers, in
/// window coordinates, from the laid-out text's own geometry. `pad_x` overhangs
/// horizontally (inline code) and `inset_y` shrinks vertically; a selection
/// wash passes zero for both so its boxes tile seamlessly across wrapped rows.
pub(crate) fn range_rects(
    layout: &TextLayout,
    range: &Range<usize>,
    pad_x: f32,
    inset_y: f32,
) -> Vec<Bounds<Pixels>> {
    let mut rects = Vec::new();
    if range.is_empty() || layout_missing(layout) {
        return rects;
    }

    let bounds = layout.bounds();
    let line_height = layout.line_height();
    let mut row_top = bounds.top();
    let mut line_start = 0;

    // A soft-wrap boundary belongs to both adjacent rows, but GPUI's generic
    // `position_for_index` gives it the preceding row's caret affinity. Walking
    // with that API therefore has to jump beyond the boundary to make progress,
    // dropping the first glyph of every continuation row. Use the shaped wrap
    // boundaries directly, as Zed's Markdown renderer does, so adjacent visual
    // rows share the exact same byte boundary without a gap.
    for line in layout.line_layouts() {
        let line_end = line_start + line.len();
        let unwrapped = &line.unwrapped_layout;
        let row_ends = line
            .wrap_boundaries()
            .iter()
            .map(|boundary| {
                let glyph = &unwrapped.runs[boundary.run_ix].glyphs[boundary.glyph_ix];
                (line_start + glyph.index, glyph.position.x)
            })
            .chain([(line_end, unwrapped.width)]);
        let mut row_start = line_start;
        let mut row_start_x = Pixels::ZERO;

        for (row_end, row_end_x) in row_ends {
            let selected_start = range.start.max(row_start);
            let selected_end = range.end.min(row_end);
            if selected_start < selected_end {
                let x_for_index =
                    |index| bounds.left() + unwrapped.x_for_index(index - line_start) - row_start_x;
                let start_x = x_for_index(selected_start);
                let end_x = x_for_index(selected_end);
                if end_x > start_x {
                    rects.push(Bounds::new(
                        point(start_x - px(pad_x), row_top + px(inset_y)),
                        size(
                            end_x - start_x + px(2.0 * pad_x),
                            line_height - px(2.0 * inset_y),
                        ),
                    ));
                }
            }

            row_start = row_end;
            row_start_x = row_end_x;
            row_top += line_height;
        }

        // `TextLayout` separates hard lines with one newline byte, which has
        // no glyph box of its own.
        line_start = line_end + 1;
        if line_start > range.end {
            break;
        }
    }
    rects
}

/// Painted glyph boxes for a byte range in a registered text element.
/// Find-in-page uses this after a virtualized row mounts to reveal the exact
/// wrapped line rather than stopping at the top of a long message.
pub fn text_range_bounds(layout: &TextLayout, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
    range_rects(layout, range, 0.0, 0.0)
}

/// `TextLayout::bounds` panics before prepaint has run. A row that was spliced
/// this frame can reach paint with a fresh layout, so probe first.
fn layout_missing(layout: &TextLayout) -> bool {
    layout.line_layouts().is_empty()
}

/// Byte offset of the caret boundary *closest* to `position`, i.e. the 50%
/// rule for selecting a character.
///
/// `TextLayout::index_for_position` floors to the start of the glyph under the
/// pointer (`index_for_x`), so a drag only includes that glyph after the mouse
/// has crossed almost its entire width. Selection must instead snap to the
/// nearest boundary — the shaped line's `closest_index_for_position` does
/// exactly that, including across soft-wrap rows.
fn closest_index_for_position(layout: &TextLayout, position: Point<Pixels>) -> usize {
    let end = layout.len();
    if layout_missing(layout) {
        return 0;
    }
    let bounds = layout.bounds();
    let line_height = layout.line_height();
    let mut line_origin = bounds.origin;
    let mut line_start_ix = 0;
    for line in layout.line_layouts() {
        let line_bottom = line_origin.y + line.size(line_height).height;
        if position.y > line_bottom {
            line_origin.y = line_bottom;
            line_start_ix += line.len() + 1;
            continue;
        }
        let index = match line.closest_index_for_position(position - line_origin, line_height) {
            Ok(index) | Err(index) => index,
        };
        return (line_start_ix + index).min(end);
    }
    line_start_ix.saturating_sub(1).min(end)
}

/// The registry entry containing `position`, else the nearest by vertical
/// distance so a drag through a gutter or between blocks clamps sensibly.
fn registry_point(
    registry: &SelectionRegistry<TextGeometry>,
    position: Point<Pixels>,
) -> Option<(usize, usize)> {
    let mut best: Option<(usize, f32)> = None;
    for (index, entry) in registry.entries().iter().enumerate() {
        if layout_missing(&entry.geometry) {
            continue;
        }
        let bounds = entry.geometry.bounds();
        let distance = if position.y < bounds.top() {
            f32::from(bounds.top() - position.y)
        } else if position.y > bounds.bottom() {
            f32::from(position.y - bounds.bottom())
        } else {
            0.0
        };
        if best.is_none_or(|(_, best)| distance < best) {
            best = Some((index, distance));
        }
        if distance == 0.0 {
            break;
        }
    }
    let (index, _) = best?;
    let offset = closest_index_for_position(&registry.entries()[index].geometry, position);
    Some((index, offset))
}

/// Install the frame's selection mouse listeners.
///
/// These live once per frame at the transcript root rather than once per
/// painted text element: the registry already holds every element's geometry,
/// so three closures replace three-per-element and a mouse move costs one
/// registry scan instead of one dispatch per visible paragraph.
pub fn install_selection_input(window: &mut Window, state: &TranscriptSelection) {
    window.on_key_event({
        let state = state.clone();
        move |event: &KeyDownEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble
                || event.keystroke.key != "c"
                || !(event.keystroke.modifiers.platform || event.keystroke.modifiers.control)
            {
                return;
            }
            if let Some(selected) = state.selection.borrow().selected_text() {
                cx.write_to_clipboard(ClipboardItem::new_string(selected));
            }
        }
    });

    window.on_mouse_event({
        let state = state.clone();
        move |event: &MouseDownEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            let registry = state.registry.borrow();
            let hit = registry.entries().iter().enumerate().find(|(_, entry)| {
                !layout_missing(&entry.geometry)
                    && entry.geometry.bounds().contains(&event.position)
            });
            let mut selection = state.selection.borrow_mut();
            match hit {
                Some((_, entry)) => {
                    let offset = closest_index_for_position(&entry.geometry, event.position);
                    match event.click_count {
                        2 => selection.begin_with_span(
                            entry.key.clone(),
                            entry.text.clone(),
                            word_range(&entry.text, offset),
                        ),
                        count if count >= 3 => selection.begin_with_span(
                            entry.key.clone(),
                            entry.text.clone(),
                            line_range(&entry.text, offset),
                        ),
                        _ => selection.begin(entry.key.clone(), offset),
                    }
                    drop(selection);
                    drop(registry);
                    window.refresh();
                }
                None => {
                    let had_selection = !selection.is_empty();
                    selection.clear();
                    drop(selection);
                    drop(registry);
                    if had_selection {
                        window.refresh();
                    }
                }
            }
        }
    });

    window.on_mouse_event({
        let state = state.clone();
        move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble || !event.dragging() {
                return;
            }
            let registry = state.registry.borrow();
            let anchor = {
                let selection = state.selection.borrow();
                selection
                    .anchor()
                    .cloned()
                    .and_then(|key| selection.drag_anchor(&key).map(|offset| (key, offset)))
                    .and_then(|(key, offset)| registry.position(&key).map(|index| (index, offset)))
            };
            // The anchor scrolling out of the frame keeps the existing spans
            // rather than collapsing the selection.
            let Some((anchor_index, anchor_offset)) = anchor else {
                return;
            };
            let Some(head) = registry_point(&registry, event.position) else {
                return;
            };
            let spans = registry.resolve((anchor_index, anchor_offset), head);
            drop(registry);
            if state.selection.borrow_mut().set_spans(spans) {
                window.refresh();
            }
        }
    });

    window.on_mouse_event({
        let state = state.clone();
        move |_: &MouseUpEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let key = state.selection.borrow().anchor().cloned();
            let settled = key
                .map(|key| state.selection.borrow_mut().end_drag(&key).is_some())
                .unwrap_or(false);
            // A finished drag may reveal the floating selection actions; the
            // drag itself only refreshed while spans were still changing.
            if settled {
                window.refresh();
            }
        }
    });
}

/// Select every text element currently registered by the markdown frame.
///
/// The preview renders its document in one surface, so this produces the same
/// document-order copy behavior as a drag selection without manufacturing a
/// second text model.
pub fn select_all(selection: &TranscriptSelection) {
    let spans = selection
        .registry
        .borrow()
        .entries()
        .iter()
        .map(|entry| Span {
            key: entry.key.clone(),
            range: 0..entry.text.len(),
            text: entry.text.clone(),
            file_links: entry.file_links.clone(),
            block_break: entry.block_break,
        })
        .collect();
    selection.selection.borrow_mut().set_spans(spans);
}

// ── Blocks ─────────────────────────────────────────────────────────────────

/// Per-top-level-block ordinal stride: an element's ordinal is
/// `block_index << 16 | position_within_block`. Deriving keys from the
/// block's document index rather than a running document counter means a
/// walk that skips leading blocks ([`markdown_tail`]) hands every rendered
/// block exactly the flatten-cache and veil keys a full walk would, so the
/// two can alternate without thrashing either.
const BLOCK_ORDINAL_STRIDE_BITS: u32 = 16;

fn block_ordinal_base(block_ix: usize) -> usize {
    block_ix << BLOCK_ORDINAL_STRIDE_BITS
}

/// Find every non-empty regex match in the text elements produced by the
/// markdown renderer, in paint order. This deliberately walks the same block
/// shapes and advances the same element ordinals as [`render_block`], keeping
/// off-screen search results aligned with the exact glyph ranges that appear
/// once their virtualized transcript row mounts.
pub fn markdown_search_matches(
    source: &str,
    regex: &Regex,
    cap: usize,
) -> (Vec<TextSearchMatch>, bool) {
    let tree = super::parser::parse(source);
    let mut matches = Vec::new();
    for (block_ix, top) in tree.blocks.iter().enumerate() {
        let mut ordinal = block_ordinal_base(block_ix);
        if search_block(&top.block, &mut ordinal, regex, cap, &mut matches) {
            return (matches, true);
        }
    }
    (matches, false)
}

/// Find matches in one non-markdown text element.
pub fn plain_search_matches(
    text: &str,
    ordinal: usize,
    regex: &Regex,
    cap: usize,
) -> (Vec<TextSearchMatch>, bool) {
    let mut matches = Vec::new();
    let limited = search_text(text, ordinal, regex, cap, &mut matches);
    (matches, limited)
}

fn search_block(
    block: &Block,
    ordinal: &mut usize,
    regex: &Regex,
    cap: usize,
    matches: &mut Vec<TextSearchMatch>,
) -> bool {
    match block {
        Block::Paragraph { runs } | Block::Heading { runs, .. } => {
            let text = runs.iter().map(|run| run.text.as_str()).collect::<String>();
            let current = *ordinal;
            *ordinal += 1;
            search_text(&text, current, regex, cap, matches)
        }
        Block::InlineRich { pieces } => pieces.iter().any(|piece| match piece {
            InlinePiece::Run(run) => {
                let current = *ordinal;
                *ordinal += 1;
                search_text(&run.text, current, regex, cap, matches)
            }
            InlinePiece::Math { .. } | InlinePiece::Image { .. } => {
                // An image consumes an ordinal for its id; its caption is not a
                // shaped text element, so there is no geometry to highlight.
                *ordinal += 1;
                false
            }
            InlinePiece::SubSup { text, .. } => {
                let current = *ordinal;
                *ordinal += 1;
                search_text(text, current, regex, cap, matches)
            }
        }),
        Block::CodeBlock { code, .. } => {
            let current = *ordinal;
            *ordinal += 1;
            search_text(code, current, regex, cap, matches)
        }
        Block::Math { .. } | Block::Mermaid { .. } => {
            // Rendered as images, not shaped text.
            *ordinal += 1;
            false
        }
        Block::Image { .. } => {
            // The renderer consumes an ordinal for the image id, but its alt
            // caption is not a selectable/shaped text element and therefore
            // has no glyph geometry for a find highlight.
            *ordinal += 1;
            false
        }
        Block::BlockQuote { children } => children
            .iter()
            .any(|child| search_block(child, ordinal, regex, cap, matches)),
        Block::List { items, .. } => items.iter().any(|item| {
            item.blocks
                .iter()
                .any(|child| search_block(child, ordinal, regex, cap, matches))
        }),
        Block::Table { header, rows, .. } => header
            .iter()
            .chain(rows.iter().flat_map(|row| row.iter()))
            .any(|cell| {
                let text = cell.iter().map(|run| run.text.as_str()).collect::<String>();
                let current = *ordinal;
                *ordinal += 1;
                search_text(&text, current, regex, cap, matches)
            }),
        Block::Rule => false,
    }
}

fn search_text(
    text: &str,
    ordinal: usize,
    regex: &Regex,
    cap: usize,
    matches: &mut Vec<TextSearchMatch>,
) -> bool {
    for found in regex.find_iter(text).filter(|found| !found.is_empty()) {
        if matches.len() >= cap {
            return true;
        }
        matches.push(TextSearchMatch {
            ordinal,
            range: found.range(),
        });
    }
    false
}

/// Render a markdown body. Returns `None` when it has no content.
pub fn markdown<'a>(view: &'a MarkdownView, ctx: &Ctx<'a>) -> Option<AnyElement> {
    markdown_capped(view, ctx, usize::MAX)
}

/// Like [`markdown`], but builds only the trailing `max_blocks` top-level
/// blocks. The live reasoning peek shows a tail-pinned viewport while a
/// thought streams, and building the whole growing document every pulse tick
/// made a long think O(document) per frame; the cap makes it O(window).
pub fn markdown_tail<'a>(
    view: &'a MarkdownView,
    ctx: &Ctx<'a>,
    max_blocks: usize,
) -> Option<AnyElement> {
    markdown_capped(view, ctx, max_blocks.max(1))
}

fn markdown_capped<'a>(
    view: &'a MarkdownView,
    ctx: &Ctx<'a>,
    max_blocks: usize,
) -> Option<AnyElement> {
    let blocks = view.blocks().collect::<Vec<_>>();
    let Some((&last, leading)) = blocks.split_last() else {
        if ctx.animate_streaming && view.streaming.get() {
            let mut veil = view.veil.borrow_mut();
            veil.begin_frame();
            veil.finish_frame();
        }
        return None;
    };

    view.sync_style(ctx.palette, &ctx.metrics);
    let ctx = ctx.with_cache(view);
    if ctx.animate_streaming && view.streaming.get() {
        view.veil.borrow_mut().begin_frame();
    }
    let first = blocks.len().saturating_sub(max_blocks);
    let mut children = Vec::with_capacity(blocks.len() - first);
    for (block_ix, block) in leading.iter().enumerate().skip(first) {
        ctx.next_ordinal.set(block_ordinal_base(block_ix));
        children.push(render_block(block, &ctx));
        debug_assert!(
            ctx.next_ordinal.get() - block_ordinal_base(block_ix) < 1 << BLOCK_ORDINAL_STRIDE_BITS,
            "a single block overflowed its ordinal stride"
        );
    }
    // Everything before the final block is settled, so its flattened elements
    // stay cacheable across appends.
    let last_base = block_ordinal_base(blocks.len() - 1);
    ctx.next_ordinal.set(last_base);
    view.volatile_from.set(last_base);
    children.push(render_block(last, &ctx));
    if ctx.animate_streaming && view.streaming.get() {
        // Every element visible on the attach pass has synchronously adopted
        // its baseline. Elements introduced by later appends should now fade.
        view.veil.borrow_mut().finish_frame();
    }

    Some(
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(ctx.metrics.block_gap))
            .children(children)
            .into_any_element(),
    )
}

fn render_block(block: &Block, ctx: &Ctx) -> AnyElement {
    ctx.starts_block.set(true);
    match block {
        Block::Paragraph { runs } => {
            let key = ctx.next_key();
            let flat = ctx.flat(key.index, || {
                flatten(runs, ctx.palette, FontWeight::NORMAL, ctx.palette.text)
            });
            div()
                .w_full()
                .min_w_0()
                .text_size(px(ctx.metrics.text_size))
                .line_height(px(ctx.metrics.line_height))
                .child(text_element(&flat, key, ctx))
                .into_any_element()
        }
        Block::InlineRich { pieces } => render_inline_rich(pieces, ctx),
        Block::Math { source, display } => render_math_block(source, *display, ctx),
        Block::Mermaid { source } => render_mermaid_block(source, ctx),
        Block::Heading { level, runs } => {
            let (size, line_height, weight) = heading_metrics(*level, &ctx.metrics);
            let key = ctx.next_key();
            let flat = ctx.flat(key.index, || {
                flatten(runs, ctx.palette, weight, ctx.palette.text)
            });
            div()
                .w_full()
                .min_w_0()
                .when(*level <= 2, |element| element.pt(px(4.0)))
                .text_size(px(size))
                .line_height(px(line_height))
                .child(text_element(&flat, key, ctx))
                .into_any_element()
        }
        Block::Image { url, alt } => render_image(url, alt, ctx),
        Block::CodeBlock { language, code } => render_code_block(language.as_deref(), code, ctx),
        Block::BlockQuote { children } => {
            let rendered = children
                .iter()
                .map(|child| render_block(child, ctx))
                .collect::<Vec<_>>();
            div()
                .w_full()
                .min_w_0()
                .flex()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(2.0))
                        .flex_none()
                        .rounded_full()
                        .bg(ctx.palette.border),
                )
                .child(
                    div()
                        // flex_auto, not flex_1: a zero flex-basis erases the
                        // content's intrinsic width, collapsing shrink-wrapped
                        // user bubbles to the quote bar.
                        .flex_auto()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(ctx.metrics.block_gap))
                        .children(rendered),
                )
                .into_any_element()
        }
        Block::List {
            ordered_start,
            items,
        } => render_list(*ordered_start, items, ctx),
        Block::Table {
            header,
            rows,
            align,
        } => render_table(header, rows, align, ctx),
        Block::Rule => div()
            .w_full()
            .h(px(1.0))
            .my(px(4.0))
            .bg(ctx.palette.border)
            .into_any_element(),
    }
}

fn render_list(ordered_start: Option<u64>, items: &[ListItem], ctx: &Ctx) -> AnyElement {
    let text_size = ctx.metrics.text_size;
    let marker_width = if ordered_start.is_some() {
        let widest_number = ordered_start
            .map(|start| start + items.len().saturating_sub(1) as u64)
            .unwrap_or(1);
        let label_chars = format!("{widest_number}.").len() as f32;
        (label_chars * text_size * 0.62 + text_size * 0.30).round()
    } else {
        (text_size * 1.20).round()
    };
    let rendered = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let marker = match (ordered_start, item.task) {
                (_, Some(checked)) => div()
                    .w(px(marker_width))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(checkbox(checked, ctx))
                    .into_any_element(),
                (Some(start), None) => marker_text(
                    format!("{}.", start + index as u64),
                    marker_width,
                    true,
                    ctx,
                ),
                (None, None) => marker_text("•".to_owned(), marker_width, false, ctx),
            };
            let blocks = item
                .blocks
                .iter()
                .map(|block| render_block(block, ctx))
                .collect::<Vec<_>>();
            div()
                .w_full()
                .min_w_0()
                .flex()
                .items_start()
                .child(marker)
                .child(
                    div()
                        // flex_auto, not flex_1: a zero flex-basis erases the
                        // content's intrinsic width, collapsing shrink-wrapped
                        // user bubbles to the marker column.
                        .flex_auto()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(ctx.metrics.block_gap * 0.6))
                        .children(blocks),
                )
                .into_any_element()
        })
        .collect::<Vec<_>>();

    // Mainstream Markdown keeps a clear vertical rhythm around every list,
    // ordered or unordered, so the list reads as its own block instead of
    // clinging to the paragraph above or below it.
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(ctx.metrics.block_gap * 0.5))
        .my(px(ctx.metrics.block_gap * 0.45))
        .children(rendered)
        .into_any_element()
}

/// A list marker. Markers are not selectable: they are generated ornament, not
/// content the user typed, so they stay out of the selection registry.
fn marker_text(label: String, width: f32, align_end: bool, ctx: &Ctx) -> AnyElement {
    let marker = div()
        .w(px(width))
        .flex_none()
        .flex()
        .text_size(px(ctx.metrics.text_size))
        .line_height(px(ctx.metrics.line_height))
        .text_color(ctx.palette.tertiary);
    let marker = if align_end {
        marker.justify_end().pr(px(ctx.metrics.text_size * 0.32))
    } else {
        marker.justify_center()
    };
    marker.child(SharedString::from(label)).into_any_element()
}

fn checkbox(checked: bool, ctx: &Ctx) -> AnyElement {
    let box_size = (ctx.metrics.text_size * 0.92).round();
    div()
        .size(px(box_size))
        .my(px(((ctx.metrics.line_height - box_size) / 2.0).max(0.0)))
        .flex_none()
        .rounded(px(3.0))
        .border_1()
        .border_color(if checked {
            ctx.palette.accent
        } else {
            ctx.palette.border
        })
        .when(checked, |element| element.bg(ctx.palette.accent))
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |element| {
            element.child(crate::ui::icon(
                "icons/check.svg",
                box_size - 4.0,
                ctx.palette.inset,
            ))
        })
        .into_any_element()
}

/// An inline image. Data URLs decode in place; anything else is handed to GPUI
/// to load. The alt text renders beneath as a caption when there is one, so a
/// failed or slow load still says what it was.
fn render_image(url: &str, alt: &str, ctx: &Ctx) -> AnyElement {
    const MAX_HEIGHT: f32 = 320.0;

    let key = ctx.next_key();
    let id = SharedString::from(format!("image-{}-{}", key.row, key.index));
    let image = match decode_data_url(url) {
        Some(decoded) => img(decoded).id(id),
        None => img(url.to_owned()).id(id),
    };
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            image
                .max_w(relative(1.0))
                .max_h(px(MAX_HEIGHT))
                .rounded(px(6.0))
                .object_fit(gpui::ObjectFit::ScaleDown),
        )
        .when(!alt.trim().is_empty(), |element| {
            element.child(
                div()
                    .text_size(px((ctx.metrics.text_size - 2.0).max(12.5)))
                    .line_height(px(ctx.metrics.line_height - 4.0))
                    .text_color(ctx.palette.ghost)
                    .child(SharedString::from(alt.to_owned())),
            )
        })
        .into_any_element()
}

// ── Rich content (LaTeX, Mermaid) ──────────────────────────────────────────

/// A paragraph that mixes text with inline math or sup/sub. Rendered as a
/// wrapping row of shrink-wrapped text elements and inline images: each text
/// chunk wraps at the container width, and the math sits inline between them.
fn render_inline_rich(pieces: &[InlinePiece], ctx: &Ctx) -> AnyElement {
    let mut children = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            InlinePiece::Run(run) => {
                let key = ctx.next_key();
                let flat = ctx.flat(key.index, || {
                    flatten(
                        std::slice::from_ref(run),
                        ctx.palette,
                        FontWeight::NORMAL,
                        ctx.palette.text,
                    )
                });
                children.push(
                    div()
                        .min_w_0()
                        .child(text_element(&flat, key, ctx))
                        .into_any_element(),
                );
            }
            InlinePiece::Math { source, .. } => {
                children.push(render_inline_math(source, ctx));
            }
            InlinePiece::SubSup { text, sup } => {
                children.push(render_sub_sup(text, *sup, ctx));
            }
            InlinePiece::Image { url, alt } => {
                // Images are split to their own blocks before this point;
                // render defensively rather than dropping content.
                children.push(render_image(url, alt, ctx));
            }
        }
    }
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .text_size(px(ctx.metrics.text_size))
        .line_height(px(ctx.metrics.line_height))
        .children(children)
        .into_any_element()
}

fn render_inline_math(source: &str, ctx: &Ctx) -> AnyElement {
    let key = ctx.next_key();
    let theme = ctx.palette.rich_theme(ctx.metrics.text_size);
    let kind = RichKind::Math { display: false };
    let hash = rich::hash(kind, source, &theme);
    let source = rich::rich_image_source_value(hash, kind, source.to_string(), theme);
    let loading_height = ctx.metrics.text_size;
    img(source)
        .id(SharedString::from(format!(
            "math-{}-{}",
            key.row, key.index
        )))
        .with_loading(move || div().w(px(14.0)).h(px(loading_height)).into_any_element())
        .into_any_element()
}

fn render_sub_sup(text: &str, sup: bool, ctx: &Ctx) -> AnyElement {
    let key = ctx.next_key();
    let run = InlineRun {
        text: text.to_string(),
        style: InlineStyle::default(),
    };
    let flat = ctx.flat(key.index, || {
        flatten(
            std::slice::from_ref(&run),
            ctx.palette,
            FontWeight::NORMAL,
            ctx.palette.text,
        )
    });
    let size = (ctx.metrics.text_size * 0.74).max(10.0);
    div()
        .min_w_0()
        .text_size(px(size))
        .line_height(px(ctx.metrics.line_height * 0.8))
        // Centered row + margin approximates the baseline shift of a
        // superscript (lifted) or subscript (lowered).
        .when(sup, |element| element.mb(px(4.0)))
        .when(!sup, |element| element.mt(px(4.0)))
        .child(text_element(&flat, key, ctx))
        .into_any_element()
}

/// Display math (`$$…$$`), rendered as an SVG image centered on its own line.
fn render_math_block(source: &str, display: bool, ctx: &Ctx) -> AnyElement {
    let key = ctx.next_key();
    let theme = ctx.palette.rich_theme(ctx.metrics.text_size);
    let kind = RichKind::Math { display };
    let hash = rich::hash(kind, source, &theme);
    let image_source = rich::rich_image_source_value(hash, kind, source.to_string(), theme);
    let palette = *ctx.palette;
    let text_size = ctx.metrics.text_size;
    let line_height = ctx.metrics.line_height;
    let latex = source.to_owned();
    let image = img(image_source)
        .id(SharedString::from(format!(
            "math-{}-{}",
            key.row, key.index
        )))
        .max_w(relative(1.0))
        .object_fit(gpui::ObjectFit::ScaleDown)
        .with_loading(move || div().w_full().h(px(line_height + 6.0)).into_any_element())
        .with_fallback(move || {
            div()
                .w_full()
                .min_w_0()
                .text_size(px(text_size))
                .line_height(px(line_height))
                .text_color(palette.removed)
                .child(SharedString::from(latex.clone()))
                .into_any_element()
        });
    if display {
        div()
            .w_full()
            .min_w_0()
            .flex()
            .justify_center()
            .py(px(6.0))
            .child(image)
            .into_any_element()
    } else {
        div()
            .w_full()
            .min_w_0()
            .py(px(2.0))
            .child(image)
            .into_any_element()
    }
}

/// Custom block renderer for bezel markdown / editor fences.
///
/// Math / LaTeX blocks are rendered using the KaTeX isolate and cached as SVGs.
/// Mermaid diagram blocks return `None` so they fall through to bezel-markdown's
/// built-in interactive mermaid renderer (with pan/zoom controls).
pub fn render_fence_block(
    fence: &bezel_markdown::Fence<'_>,
    _window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let lang = fence.language.trim().to_ascii_lowercase();
    match lang.as_str() {
        "math" | "latex" | "tex" | "katex" => {
            let code = fence.code.trim();
            if code.is_empty() {
                return None;
            }

            let padu_theme = crate::theme::Theme::current(cx);
            let palette = Palette::from_theme(&padu_theme);
            let rich_theme = palette.rich_theme(16.0);
            let kind = RichKind::Math { display: true };
            let hash = rich::hash(kind, code, &rich_theme);
            let image_source =
                rich::rich_image_source_value(hash, kind, code.to_string(), rich_theme);

            let latex_fallback = code.to_string();
            let danger_color = palette.removed;
            let image = img(image_source)
                .max_w(relative(1.0))
                .object_fit(gpui::ObjectFit::ScaleDown)
                .with_loading(|| div().h(px(28.0)).into_any_element())
                .with_fallback(move || {
                    div()
                        .text_size(px(13.0))
                        .text_color(danger_color)
                        .child(latex_fallback.clone())
                        .into_any_element()
                });

            let bezel_theme = bezel::theme::Theme::of(cx);
            let band_label = if lang == "latex" || lang == "tex" {
                "LaTeX"
            } else {
                "Math"
            };

            let copy_code = code.to_string();
            let copy_btn = div()
                .id(SharedString::from(format!("math-copy-{hash:x}")))
                .cursor_pointer()
                .text_size(px(12.0))
                .text_color(bezel_theme.text_muted)
                .hover(|el| el.text_color(bezel_theme.text))
                .child("Copy")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_code.clone()));
                });

            let panel = bezel_markdown::fence::fence_panel(bezel_theme)
                .w_full()
                .flex()
                .flex_col()
                .when_some(fence.height, |el, h| el.h(px(h as f32)))
                .child(
                    bezel_markdown::fence::fence_band(bezel_theme)
                        .flex_none()
                        .justify_between()
                        .text_color(bezel_theme.text_muted)
                        .child(band_label)
                        .child(copy_btn),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .justify_center()
                        .items_center()
                        .py(px(16.0))
                        .px(px(12.0))
                        .child(image),
                );

            Some(panel.into_any_element())
        }
        _ => None,
    }
}

/// A ` ```mermaid ` fenced block, rendered as a bordered diagram card.
fn render_mermaid_block(source: &str, ctx: &Ctx) -> AnyElement {
    let key = ctx.next_key();
    let theme = ctx.palette.rich_theme(ctx.metrics.text_size);
    let hash = rich::hash(RichKind::Mermaid, source, &theme);
    let image_source = rich::mermaid_image_source_value(
        hash,
        source.to_string(),
        theme,
        ctx.palette.mermaid_theme(),
    );
    let palette = *ctx.palette;
    let metrics = ctx.metrics;
    let diagram_source = source.to_owned();
    let image = img(image_source)
        .id(SharedString::from(format!(
            "mermaid-{}-{}",
            key.row, key.index
        )))
        .max_w(relative(1.0))
        .object_fit(gpui::ObjectFit::ScaleDown)
        .with_loading(move || {
            div()
                .w_full()
                .h(px(72.0))
                .flex()
                .items_center()
                .text_size(px(12.5))
                .text_color(palette.ghost)
                .child(SharedString::from("Rendering diagram…"))
                .into_any_element()
        })
        .with_fallback(move || {
            let code_size = (metrics.code_text_size - 1.0).max(11.5);
            let code_line = metrics.code_line_height - 1.0;
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(12.5))
                        .text_color(palette.removed)
                        .child(SharedString::from("Diagram failed to render")),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .font_family(MONO_FAMILY)
                        .text_size(px(code_size))
                        .line_height(px(code_line))
                        .text_color(palette.secondary)
                        .whitespace_normal()
                        .child(SharedString::from(diagram_source.clone())),
                )
                .into_any_element()
        });
    div()
        .w_full()
        .min_w_0()
        .rounded(px(10.0))
        .border_1()
        .border_color(ctx.palette.border)
        .bg(ctx.palette.overlay)
        .p(px(14.0))
        .overflow_hidden()
        .child(image)
        .into_any_element()
}

const CODE_COPY_FEEDBACK_DURATION: Duration = Duration::from_secs(3);
type CodeCopyFeedback = Rc<RefCell<HashMap<usize, u64>>>;

fn begin_code_copy_feedback(feedback: &CodeCopyFeedback, ordinal: usize) -> u64 {
    let mut feedback = feedback.borrow_mut();
    let generation = feedback
        .get(&ordinal)
        .copied()
        .unwrap_or_default()
        .wrapping_add(1);
    feedback.insert(ordinal, generation);
    generation
}

fn clear_code_copy_feedback(feedback: &CodeCopyFeedback, ordinal: usize, generation: u64) -> bool {
    let mut feedback = feedback.borrow_mut();
    if feedback.get(&ordinal) != Some(&generation) {
        return false;
    }
    feedback.remove(&ordinal);
    true
}

fn show_code_copied(feedback: CodeCopyFeedback, ordinal: usize, cx: &mut gpui::App) {
    let generation = begin_code_copy_feedback(&feedback, ordinal);
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(CODE_COPY_FEEDBACK_DURATION)
            .await;
        if clear_code_copy_feedback(&feedback, ordinal, generation) {
            cx.refresh();
        }
    })
    .detach();
}

/// Decode a `data:` image URL. Shared with the transcript's tool-output images.
pub fn decode_data_url(url: &str) -> Option<std::sync::Arc<gpui::Image>> {
    use base64::Engine as _;

    let (header, encoded) = url.split_once(',')?;
    let mime_type = header.strip_prefix("data:")?.split(';').next()?;
    let format = gpui::ImageFormat::from_mime_type(mime_type)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    (!bytes.is_empty()).then(|| std::sync::Arc::new(gpui::Image::from_bytes(format, bytes)))
}

fn code_file_icon(language: Option<&str>) -> &'static str {
    let Some(language) = language else {
        return "icons/file-types/file.svg";
    };
    let normalized = language.trim().to_ascii_lowercase();
    let filename = match normalized.as_str() {
        "dockerfile" | "docker" => "Dockerfile",
        "makefile" | "make" => "Makefile",
        "ex" | "exs" | "elixir" => "snippet.ex",
        "kt" | "kotlin" => "snippet.kt",
        "scala" => "snippet.scala",
        "cs" | "csharp" | "c#" => "snippet.cs",
        "objc" | "objective-c" => "snippet.m",
        "ini" | "cfg" | "conf" | "config" => "snippet.ini",
        _ => match highlight::lang_for_tag(language) {
            Some(Lang::Rust) => "snippet.rs",
            Some(Lang::Script) => "snippet.ts",
            Some(Lang::Python) => "snippet.py",
            Some(Lang::Go) => "snippet.go",
            Some(Lang::C) => "snippet.cpp",
            Some(Lang::Java) => "snippet.java",
            Some(Lang::Ruby) => "snippet.rb",
            Some(Lang::Swift) => "snippet.swift",
            Some(Lang::Json) => "snippet.json",
            Some(Lang::Yaml) => "snippet.yaml",
            Some(Lang::Toml) => "snippet.toml",
            Some(Lang::Shell) => "snippet.sh",
            Some(Lang::Css) => "snippet.css",
            Some(Lang::Html) => "snippet.html",
            Some(Lang::Sql) => "snippet.sql",
            Some(Lang::Markdown) => "snippet.md",
            Some(Lang::Diff) => "snippet.diff",
            None => return "icons/file-types/file.svg",
        },
    };
    crate::app::right_panel::file_icon_for_name(filename)
}

fn render_code_block(language: Option<&str>, code: &str, ctx: &Ctx) -> AnyElement {
    let key = ctx.next_key();
    // Tokenizing is the most expensive flatten in the document, so a settled
    // code block is exactly the case the cache exists for.
    let flat = ctx.flat(key.index, || {
        let lang = language.and_then(highlight::lang_for_tag);
        let mut code_font = font(MONO_FAMILY);
        code_font.weight = FontWeight::NORMAL;
        FlatText {
            text: SharedString::from(code.to_owned()),
            selection_text: Rc::from(code),
            runs: code_runs(code, lang, &code_font, ctx.palette),
            links: Vec::new(),
            code_ranges: Vec::new(),
            mention_ranges: Vec::new(),
            file_link_ranges: Vec::new(),
        }
    });
    let label = language
        .filter(|language| !language.is_empty())
        .map(|language| language.to_ascii_lowercase());
    // Reuse the same file-type catalog as the file preview. Fenced blocks do
    // not have a path, so the info string acts as a synthetic extension.
    let file_icon = code_file_icon(language);
    let file_icon_color = crate::app::right_panel::file_icon_color(file_icon);
    let line_count = code.split('\n').count().max(1);
    let line_height = ctx.metrics.code_line_height;
    let code_text_size = ctx.metrics.code_text_size;
    let gutter_width = 22.0 + (line_count.to_string().len() as f32 * code_text_size * 0.6).ceil();
    let code_height = px(line_height * line_count as f32);
    let number_color = ctx.palette.ghost;
    // Horizontal pan state for this block, kept in the render cache so the
    // scroll position survives frames.
    let pan = (!ctx.metrics.code_wrap)
        .then(|| ctx.code_pan_handle(key.index))
        .flatten();
    let line_numbers = canvas(
        |_, _, _| (),
        move |bounds: gpui::Bounds<Pixels>, _, window: &mut Window, cx: &mut App| {
            let mut y = bounds.origin.y;
            for number in 1..=line_count {
                let text = SharedString::from(number.to_string());
                let run = gpui::TextRun {
                    len: text.len(),
                    font: font(MONO_FAMILY),
                    color: number_color,
                    ..Default::default()
                };
                let line = window
                    .text_system()
                    .shape_line(text, px(code_text_size), &[run], None);
                let _ = line.paint(
                    point(bounds.right() - line.width - px(8.0), y),
                    px(line_height),
                    gpui::TextAlign::Left,
                    None,
                    window,
                    cx,
                );
                y += px(line_height);
            }
        },
    )
    .flex_none()
    .w(px(gutter_width))
    .h(code_height);
    // Reuse the cached shaped string. Settled code blocks render every frame,
    // so cloning the whole source here would turn the copy affordance into a
    // permanent O(code length) render cost; allocate only when it is invoked.
    let copy_content = flat.text.clone();
    let keyboard_copy_content = copy_content.clone();
    let copy_feedback = ctx.cache.map(|view| view.copied_code_blocks.clone());
    let copied = copy_feedback
        .as_ref()
        .is_some_and(|feedback| feedback.borrow().contains_key(&key.index));
    let keyboard_copy_feedback = copy_feedback.clone();
    let ordinal = key.index;
    let copy_button = div()
        .id(SharedString::from(format!(
            "copy-code-{}-{}",
            key.row, key.index
        )))
        .tab_index(0)
        .size(px(24.0))
        .flex_none()
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .focus_visible(|style| style.border_1().border_color(ctx.palette.accent))
        .hover(|style| style.bg(ctx.palette.overlay))
        .child(crate::ui::icon(
            if copied {
                "icons/check.svg"
            } else {
                "icons/copy.svg"
            },
            11.0,
            ctx.palette.ghost,
        ))
        .tooltip(Tooltip::text(if copied {
            tr!("common.copied")
        } else {
            tr!("common.copy_code")
        }))
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy_content.to_string()));
            if let Some(feedback) = copy_feedback.clone() {
                show_code_copied(feedback, ordinal, cx);
            }
        })
        .on_key_down(move |event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.write_to_clipboard(ClipboardItem::new_string(keyboard_copy_content.to_string()));
                if let Some(feedback) = keyboard_copy_feedback.clone() {
                    show_code_copied(feedback, ordinal, cx);
                }
                cx.stop_propagation();
            }
        });

    div()
        .id(SharedString::from(format!(
            "code-block-{}-{}",
            key.row, key.index
        )))
        .tab_group()
        .tab_stop(false)
        .w_full()
        .min_w_0()
        .rounded(px(8.0))
        .border_1()
        .border_color(ctx.palette.border)
        .bg(ctx.palette.code_wash)
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .h(px(28.0))
                .pl(px(10.0))
                .pr(px(2.0))
                .flex()
                .items_center()
                .border_b_1()
                .border_color(ctx.palette.border)
                .gap(px(6.0))
                .child(crate::ui::icon(file_icon, 13.0, file_icon_color))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ctx.palette.ghost)
                        .when_some(label, |element, label| {
                            element.child(SharedString::from(label))
                        }),
                )
                .child(copy_button),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "code-{}-{}",
                    key.row, key.index
                )))
                .w_full()
                .min_w_0()
                .px(px(10.0))
                .py(px(8.0))
                .flex()
                .items_start()
                .child(line_numbers)
                .child(
                    // With word wrap off the code pans sideways. The scroller
                    // is the flex parent so the code can keep its intrinsic
                    // width; the gutter above stays outside it, so line
                    // numbers never slide away. Its handle also holds a wheel
                    // gesture in the block instead of scrolling the transcript
                    // behind it.
                    div()
                        .id(SharedString::from(format!(
                            "code-pan-{}-{}",
                            key.row, key.index
                        )))
                        .flex_1()
                        .min_w_0()
                        .when(!ctx.metrics.code_wrap, |container| {
                            let container = container.flex().overflow_x_scroll();
                            match pan.as_ref() {
                                Some(pan) => {
                                    let handle = pan.handle.clone();
                                    container
                                        .track_scroll(&handle)
                                        // A vertical wheel keeps scrolling the
                                        // transcript; only a horizontal
                                        // gesture pans the block, and it stops
                                        // here rather than moving both.
                                        .restrict_scroll_to_axis()
                                        .on_scroll_wheel(move |event, window, cx| {
                                            contain_horizontal_scroll(&handle, event, window, cx)
                                        })
                                }
                                None => container,
                            }
                        })
                        .child(
                            div()
                                .pl(px(10.0))
                                .when(ctx.metrics.code_wrap, |code| {
                                    code.flex_1().min_w_0().whitespace_normal()
                                })
                                .when(!ctx.metrics.code_wrap, |code| {
                                    code.flex_none().whitespace_nowrap()
                                })
                                .text_size(px(ctx.metrics.code_text_size))
                                .line_height(px(ctx.metrics.code_line_height))
                                .text_color(ctx.palette.secondary)
                                .child(text_element(&flat, key, ctx)),
                        ),
                )
                // The overlay bar sits on the row, not inside the scroller, so
                // panning the code does not drag it along. It draws nothing
                // unless the block actually overflows.
                .when_some(pan.as_ref(), |row, pan| {
                    row.relative()
                        .child(scrollbar::horizontal(&pan.handle, &pan.scrollbar))
                }),
        )
        .into_any_element()
}

/// `TextRun`s that tile `code` exactly, colored by the lexer. Every run shares
/// one font, so the shaped width of a line is identical with or without
/// highlighting — the property that makes coloring safe to defer.
fn code_runs(code: &str, lang: Option<Lang>, code_font: &Font, palette: &Palette) -> Vec<TextRun> {
    let plain = palette.secondary;
    let mut runs: Vec<TextRun> = Vec::new();
    let push = |runs: &mut Vec<TextRun>, len: usize, color: Hsla| {
        if len == 0 {
            return;
        }
        match runs.last_mut() {
            Some(last) if last.color == color => last.len += len,
            _ => runs.push(TextRun {
                len,
                font: code_font.clone(),
                color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }),
        }
    };

    let tokenized = lang.map(|lang| highlight::tokenize(lang, code));
    let lines = code.split('\n').collect::<Vec<_>>();
    for (index, line) in lines.iter().enumerate() {
        let tokens = tokenized
            .as_ref()
            .and_then(|lines| lines.get(index))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut cursor = 0;
        for token in tokens {
            push(&mut runs, token.range.start.saturating_sub(cursor), plain);
            push(&mut runs, token.range.len(), palette.token(token.class));
            cursor = token.range.end;
        }
        push(&mut runs, line.len().saturating_sub(cursor), plain);
        if index + 1 < lines.len() {
            // The '\n' separator must belong to a run or shaping rejects them.
            push(&mut runs, 1, plain);
        }
    }
    runs
}

fn render_table(
    header: &[Vec<InlineRun>],
    rows: &[Vec<Vec<InlineRun>>],
    align: &[TableAlign],
    ctx: &Ctx,
) -> AnyElement {
    let columns = header
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if columns == 0 {
        return div().into_any_element();
    }
    let widths = column_widths(header, rows, columns);

    let mut table = div()
        .w_full()
        .min_w_0()
        .rounded(px(8.0))
        .border_1()
        .border_color(ctx.palette.border)
        .overflow_hidden()
        .flex()
        .flex_col();

    if !header.is_empty() {
        table = table.child(
            table_row(header, &widths, align, ctx, FontWeight::SEMIBOLD, true)
                .bg(ctx.palette.overlay),
        );
    }
    for (index, row) in rows.iter().enumerate() {
        table = table.child(table_row(
            row,
            &widths,
            align,
            ctx,
            FontWeight::NORMAL,
            index + 1 < rows.len(),
        ));
    }
    table.into_any_element()
}

fn table_row(
    cells: &[Vec<InlineRun>],
    widths: &[f32],
    align: &[TableAlign],
    ctx: &Ctx,
    weight: FontWeight,
    divider: bool,
) -> gpui::Div {
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_start()
        .when(divider, |element| {
            element.border_b_1().border_color(ctx.palette.border)
        });
    for (index, cell) in cells.iter().enumerate() {
        let key = ctx.next_key();
        let flat = ctx.flat(key.index, || {
            flatten(cell, ctx.palette, weight, ctx.palette.text)
        });
        let alignment = align.get(index).copied().unwrap_or_default();
        row = row.child(
            div()
                .w(relative(widths.get(index).copied().unwrap_or(0.0)))
                .min_w_0()
                .px(px(9.0))
                .py(px(6.0))
                .text_size(px((ctx.metrics.text_size - 0.5).max(12.5)))
                .line_height(px(ctx.metrics.line_height - 2.0))
                .map(|element| match alignment {
                    TableAlign::Left => element,
                    TableAlign::Center => element.items_center().text_center(),
                    TableAlign::Right => element.items_end().text_right(),
                })
                .child(text_element(&flat, key, ctx)),
        );
    }
    row
}

/// Content-proportional column widths as fractions of the table, floored so a
/// narrow column stays readable.
fn column_widths(
    header: &[Vec<InlineRun>],
    rows: &[Vec<Vec<InlineRun>>],
    columns: usize,
) -> Vec<f32> {
    const MIN_FRACTION_SCALE: f32 = 0.55;

    let mut content = vec![0.0f32; columns];
    let mut note = |index: usize, cell: &Vec<InlineRun>| {
        if let Some(slot) = content.get_mut(index) {
            let length = cell
                .iter()
                .map(|run| run.text.chars().count())
                .sum::<usize>();
            *slot = slot.max(length as f32);
        }
    };
    for (index, cell) in header.iter().enumerate() {
        note(index, cell);
    }
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            note(index, cell);
        }
    }

    let even = 1.0 / columns as f32;
    let floor = even * MIN_FRACTION_SCALE;
    if content.iter().sum::<f32>() <= 0.0 {
        return vec![even; columns];
    }

    // Water-fill rather than clamp-then-renormalise: renormalising after a
    // clamp erodes the very floor it just applied. Each pass pins whatever fell
    // under the floor at exactly the floor and shares the remaining budget
    // among the rest, so the fractions still sum to one and every column clears
    // the floor. Terminates in at most `columns` passes.
    let mut widths = vec![even; columns];
    let mut pinned = vec![false; columns];
    loop {
        let free = (0..columns).filter(|index| !pinned[*index]).count();
        if free == 0 {
            break;
        }
        let budget = 1.0 - floor * (columns - free) as f32;
        let free_content = (0..columns)
            .filter(|index| !pinned[*index])
            .map(|index| content[index])
            .sum::<f32>();
        let mut pinned_any = false;
        for index in 0..columns {
            if pinned[index] {
                continue;
            }
            widths[index] = if free_content > 0.0 {
                budget * content[index] / free_content
            } else {
                budget / free as f32
            };
            if widths[index] < floor {
                widths[index] = floor;
                pinned[index] = true;
                pinned_any = true;
            }
        }
        if !pinned_any {
            break;
        }
    }
    widths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::md::parser;
    use gpui::TestAppContext;

    fn palette() -> Palette {
        Palette::from_theme(&Theme::dark())
    }

    /// The mermaid canvas and strokes must track the appearance instead of
    /// inverting it. Guards the translucent-wash footgun: `overlay`/`border`
    /// carry an RGB that reads light in dark mode and dark in light mode, so
    /// passing them through raw flips the diagram across appearances.
    #[test]
    fn mermaid_labels_use_the_app_prose_face() {
        for theme in [Theme::dark(), Theme::light()] {
            assert_eq!(
                Palette::from_theme(&theme)
                    .mermaid_theme()
                    .font_family
                    .as_deref(),
                Some(SANS_FAMILY),
                "diagram labels must match the transcript prose face"
            );
        }
    }

    fn runs_of(source: &str) -> Vec<InlineRun> {
        match &parser::parse(source).blocks[0].block {
            Block::Paragraph { runs } => runs.clone(),
            other => panic!("expected a paragraph, got {other:?}"),
        }
    }

    /// `StyledText::with_runs` panics unless the runs tile the text exactly.
    fn assert_runs_tile(flat: &FlatText) {
        let total = flat.runs.iter().map(|run| run.len).sum::<usize>();
        assert_eq!(
            total,
            flat.text.len(),
            "runs must tile the text exactly: {:?}",
            flat.text
        );
    }

    #[test]
    fn flattened_runs_tile_the_text_and_carry_styles() {
        let flat = flatten(
            &runs_of("plain **bold** `code` [link](https://example.com) ~~gone~~"),
            &palette(),
            FontWeight::NORMAL,
            palette().text,
        );
        assert_runs_tile(&flat);
        assert_eq!(flat.text.as_ref(), "plain bold code link gone");
        assert_eq!(flat.links.len(), 1);
        assert_eq!(&flat.text[flat.links[0].0.clone()], "link");
        assert_eq!(flat.links[0].1, "https://example.com");
        assert_eq!(flat.code_ranges.len(), 1);
        assert_eq!(&flat.text[flat.code_ranges[0].clone()], "code");
        assert!(
            flat.runs
                .iter()
                .any(|run| run.strikethrough.is_some() && run.len == 4)
        );
        assert!(flat.runs.iter().any(|run| run.underline.is_some()));
    }

    #[test]
    fn inserted_text_flattens_to_a_plain_underline() {
        let flat = flatten(
            &runs_of("plain <ins>lined</ins>"),
            &palette(),
            FontWeight::NORMAL,
            palette().text,
        );
        assert_runs_tile(&flat);
        assert_eq!(flat.text.as_ref(), "plain lined");
        assert_eq!(flat.links.len(), 0);
        let mut offset = 0;
        let mut underlined = Vec::new();
        for run in &flat.runs {
            if run.underline.is_some() {
                underlined.push(&flat.text[offset..offset + run.len]);
            }
            offset += run.len;
        }
        assert_eq!(underlined, vec!["lined"]);
    }

    #[test]
    fn inline_code_file_paths_use_full_path_chip_labels() {
        let flat = flatten(
            &runs_of("inspect `apps/desktop/src/app/right_panel/files.rs` now"),
            &palette(),
            FontWeight::NORMAL,
            palette().text,
        );
        assert_runs_tile(&flat);
        assert!(
            flat.text
                .contains("apps/desktop/src/app/right_panel/files.rs")
        );
        assert_eq!(flat.file_link_ranges.len(), 1);
        assert_eq!(
            flat.file_link_ranges[0].target,
            "apps/desktop/src/app/right_panel/files.rs"
        );
        assert_eq!(
            &flat.text[flat.file_link_ranges[0].label.clone()],
            "apps/desktop/src/app/right_panel/files.rs"
        );
        assert!(
            flat.links.is_empty(),
            "backtick paths are styled, not links"
        );
    }

    #[test]
    fn local_file_links_flatten_to_basename_icon_chips_and_stay_clickable() {
        let flat = flatten(
            &runs_of("open [not-the-label](apps/desktop/src/app/right_panel/files.rs) now"),
            &palette(),
            FontWeight::NORMAL,
            palette().text,
        );
        assert_runs_tile(&flat);
        assert!(flat.text.contains("files.rs"));
        assert!(!flat.text.contains("not-the-label"));
        assert_eq!(flat.file_link_ranges.len(), 1);
        assert_eq!(flat.links.len(), 1);
        assert_eq!(
            flat.file_link_ranges[0].target,
            "apps/desktop/src/app/right_panel/files.rs"
        );
        assert_eq!(
            flat.links[0],
            (
                flat.file_link_ranges[0].chip.clone(),
                flat.file_link_ranges[0].target.clone()
            )
        );
        assert_eq!(
            &flat.text[flat.file_link_ranges[0].label.clone()],
            "files.rs"
        );
        assert_eq!(
            &flat.text[flat.file_link_ranges[0].chip.clone()],
            "\u{2003}\u{2003}files.rs\u{2002}\u{2009}"
        );
    }

    #[test]
    fn local_folder_links_keep_folder_identity_when_flattened() {
        let flat = flatten(
            &runs_of("[anything](apps/desktop/src/app/right_panel/)"),
            &palette(),
            FontWeight::NORMAL,
            palette().text,
        );
        assert_runs_tile(&flat);
        assert!(flat.text.contains("right_panel"));
        assert!(flat.file_link_ranges[0].target.ends_with('/'));
    }

    #[test]
    fn a_streaming_link_is_styled_but_not_clickable() {
        let flat = flatten(
            &runs_of(&format!("see [docs]({PENDING_LINK_URL})")),
            &palette(),
            FontWeight::NORMAL,
            palette().text,
        );
        assert_runs_tile(&flat);
        assert!(
            flat.links.is_empty(),
            "the pending sentinel must not register a clickable range"
        );
        assert!(
            flat.runs.iter().any(|run| run.underline.is_some()),
            "but it should still look like a link"
        );
    }

    #[test]
    fn adjacent_code_and_link_runs_merge_into_one_range() {
        let flat = flatten(
            &runs_of("[**a** `b`](https://x) tail"),
            &palette(),
            FontWeight::NORMAL,
            palette().text,
        );
        assert_runs_tile(&flat);
        assert_eq!(flat.links.len(), 1, "one link, not one per styled run");
        assert_eq!(&flat.text[flat.links[0].0.clone()], "a b");
    }

    #[test]
    fn plain_flatten_tiles_and_handles_empty_text() {
        let flat = flatten_plain("hello", MONO_FAMILY, FontWeight::NORMAL, palette().text);
        assert_runs_tile(&flat);
        assert_eq!(flat.runs.len(), 1);

        let empty = flatten_plain("", SANS_FAMILY, FontWeight::NORMAL, palette().text);
        assert_runs_tile(&empty);
        assert!(empty.runs.is_empty());
    }

    #[test]
    fn code_runs_tile_the_block_including_newlines() {
        let code = "fn main() {\n    let x = 1; // c\n}";
        let mut code_font = font(MONO_FAMILY);
        code_font.weight = FontWeight::NORMAL;
        let runs = code_runs(code, Some(Lang::Rust), &code_font, &palette());
        assert_eq!(
            runs.iter().map(|run| run.len).sum::<usize>(),
            code.len(),
            "code runs must tile the whole block, newlines included"
        );
        assert!(runs.len() > 1, "highlighting should produce several runs");

        // Without a language the block is one plain run of the same length.
        let plain = code_runs(code, None, &code_font, &palette());
        assert_eq!(plain.iter().map(|run| run.len).sum::<usize>(), code.len());
        assert_eq!(plain.len(), 1);
    }

    /// The code block follows the word-wrap setting: wrapping text when on,
    /// and a horizontally scrolling code column when off — never clipped, and
    /// never panning the line-number gutter with it. Copy stays keyboard
    /// reachable either way.
    #[test]
    fn code_block_rendering_wraps_or_pans_and_exposes_a_keyboard_copy_control() {
        let source = include_str!("render.rs");
        let start = source
            .find("\nfn render_code_block(")
            .expect("code block renderer");
        let body = &source[start + 1..];
        let end = body
            .find("\nfn code_runs(")
            .expect("code block renderer end");
        let body = &body[..end];

        // Both branches exist, gated on `Metrics::code_wrap`.
        assert!(body.contains(".whitespace_normal()"));
        assert!(body.contains(".whitespace_nowrap()"));
        assert!(body.contains(".overflow_x_scroll()"));
        assert!(body.contains("ctx.metrics.code_wrap"));
        // An overflowing block advertises the pan with an overlay scrollbar,
        // placed on the row so panning cannot drag it along.
        assert!(body.contains("scrollbar::horizontal"));
        assert!(body.contains(".when_some(pan.as_ref()"));
        assert!(body.contains("\"icons/copy.svg\""));
        assert!(body.contains("\"icons/check.svg\""));
        assert!(body.contains("ClipboardItem::new_string"));
        assert!(body.contains("show_code_copied"));
        assert!(body.contains(".tab_index(0)"));
        assert!(body.contains(".on_key_down"));
    }

    #[test]
    fn copied_code_feedback_resets_after_three_seconds_and_ignores_stale_timers() {
        assert_eq!(CODE_COPY_FEEDBACK_DURATION, Duration::from_secs(3));

        let feedback = Rc::new(RefCell::new(HashMap::new()));
        let first = begin_code_copy_feedback(&feedback, 4);
        let second = begin_code_copy_feedback(&feedback, 4);

        assert!(!clear_code_copy_feedback(&feedback, 4, first));
        assert!(feedback.borrow().contains_key(&4));
        assert!(clear_code_copy_feedback(&feedback, 4, second));
        assert!(!feedback.borrow().contains_key(&4));
    }

    /// A soft-wrap boundary has two caret affinities. GPUI's generic
    /// `position_for_index` resolves it to the preceding row, so selection
    /// geometry must use the wrapped rows themselves or it can skip the first
    /// glyph on every continuation row.
    #[gpui::test]
    fn wrapped_selection_starts_at_each_continuation_row_origin(cx: &mut TestAppContext) {
        struct TestWindow;

        impl gpui::Render for TestWindow {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| TestWindow);
        let text: SharedString =
            "one two three four five six seven eight nine ten eleven twelve".into();
        let styled = StyledText::new(text.clone());
        let layout = styled.layout().clone();

        cx.draw(Point::default(), size(px(96.0), px(400.0)), move |_, _| {
            div()
                .w(px(96.0))
                .text_size(px(14.0))
                .line_height(px(20.0))
                .child(styled)
        });

        let rects = range_rects(&layout, &(0..text.len()), 0.0, 0.0);
        assert!(rects.len() >= 3, "fixture must wrap across several rows");
        let left = layout.bounds().left();
        assert!(
            rects.iter().all(|rect| rect.left() == left),
            "a full selection must include each wrapped row's first glyph: {rects:?}"
        );
    }

    /// Dragging across a character must commit it once the pointer passes the
    /// glyph's midpoint, not ~all of its width. GPUI's `index_for_position`
    /// floors to the glyph start; selection uses the closest boundary instead.
    #[gpui::test]
    fn selection_hit_test_snaps_to_the_nearest_glyph_boundary(cx: &mut TestAppContext) {
        struct TestWindow;

        impl gpui::Render for TestWindow {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let (_, cx) = cx.add_window_view(|_, _| TestWindow);
        let text: SharedString = "abcd".into();
        let styled = StyledText::new(text.clone());
        let layout = styled.layout().clone();

        cx.draw(Point::default(), size(px(200.0), px(40.0)), move |_, _| {
            div()
                .w(px(200.0))
                .text_size(px(14.0))
                .line_height(px(20.0))
                .child(styled)
        });

        let lines = layout.line_layouts();
        let glyphs = &lines[0].unwrapped_layout.runs[0].glyphs;
        let first_x = f32::from(glyphs[0].position.x);
        let second_x = f32::from(glyphs[1].position.x);
        assert!(second_x > first_x);
        let bounds = layout.bounds();
        let at = |fraction: f32| {
            point(
                bounds.left() + px(first_x + (second_x - first_x) * fraction),
                bounds.top() + px(5.0),
            )
        };

        assert_eq!(closest_index_for_position(&layout, at(0.4)), 0);
        assert_eq!(closest_index_for_position(&layout, at(0.6)), 1);
        // The old floor-based lookup still sits before the glyph at 60%.
        assert_eq!(layout.index_for_position(at(0.6)).unwrap_or_else(|i| i), 0);
    }

    /// Highlighting must never change the shaped length of a code block, or a
    /// deferred colorize would reflow the row.
    #[test]
    fn highlighting_never_changes_run_lengths() {
        let code = "const a = `t ${b}`;\n// note\nlet n = 0x1F;";
        let mut code_font = font(MONO_FAMILY);
        code_font.weight = FontWeight::NORMAL;
        let highlighted = code_runs(code, Some(Lang::Script), &code_font, &palette());
        let plain = code_runs(code, None, &code_font, &palette());
        assert_eq!(
            highlighted.iter().map(|run| run.len).sum::<usize>(),
            plain.iter().map(|run| run.len).sum::<usize>()
        );
        assert!(highlighted.iter().all(|run| &run.font == &code_font));
    }

    #[test]
    fn markdown_view_reuses_settled_elements_across_appends() {
        fn stub(label: &str) -> FlatText {
            flatten_plain(
                label.to_owned(),
                SANS_FAMILY,
                FontWeight::NORMAL,
                palette().text,
            )
        }

        let mut view = MarkdownView::new();
        view.set_text("First block.\n\nSecond bl", true);
        // Stand in for a render pass: two blocks, the second still streaming.
        let settled = view.flat(0, || stub("a"));
        let streaming = view.flat(1, || stub("b"));
        view.volatile_from.set(1);

        view.set_text("First block.\n\nSecond block.", true);

        // The settled block is reused by identity — no re-flatten, no alloc.
        let after = view.flat(0, || panic!("a settled block must not be rebuilt"));
        assert!(Rc::ptr_eq(&settled, &after));

        // The block that changed is rebuilt.
        let rebuilt = view.flat(1, || stub("c"));
        assert!(!Rc::ptr_eq(&streaming, &rebuilt));
        assert_eq!(rebuilt.text.as_ref(), "c");
    }

    /// An edit that rewrites the document mid-way (not an append) must drop the
    /// previously settled prefix's flats: the cache is keyed by element
    /// ordinal, and after a full reparse those ordinals describe new text.
    #[test]
    fn a_rewrite_drops_stale_prefix_flats() {
        fn stub(label: &str) -> FlatText {
            flatten_plain(
                label.to_owned(),
                SANS_FAMILY,
                FontWeight::NORMAL,
                palette().text,
            )
        }

        let mut view = MarkdownView::new();
        view.set_text("First block.\n\nSecond block.", false);
        // Stand in for a render pass: two settled blocks, cached by ordinal.
        let settled = view.flat(0, || stub("old first"));
        let _second = view.flat(1, || stub("old second"));
        view.volatile_from.set(1);

        // A mid-document edit rewrites the tree from scratch.
        view.set_text("Edited first.\n\nEdited second.", false);

        // The old prefix must not be handed back out by ordinal.
        let rebuilt = view.flat(0, || stub("new first"));
        assert!(!Rc::ptr_eq(&settled, &rebuilt));
        assert_eq!(rebuilt.text.as_ref(), "new first");
    }

    /// Colors live inside `TextRun`s, so a theme switch has to drop the cache
    /// or the transcript keeps painting the previous palette.
    #[test]
    fn a_style_change_drops_cached_flats() {
        let view = MarkdownView::new();
        let dark = Palette::from_theme(&Theme::dark());
        let light = Palette::from_theme(&Theme::light());

        view.sync_style(&dark, &Metrics::BODY);
        let cached = view.flat(0, || {
            flatten_plain("a", SANS_FAMILY, FontWeight::NORMAL, dark.text)
        });

        view.sync_style(&dark, &Metrics::BODY);
        assert!(
            Rc::ptr_eq(
                &cached,
                &view.flat(0, || panic!("an unchanged style must reuse the cache"))
            ),
            "re-syncing the same style must not invalidate"
        );

        view.sync_style(&light, &Metrics::BODY);
        let relit = view.flat(0, || {
            flatten_plain("a", SANS_FAMILY, FontWeight::NORMAL, light.text)
        });
        assert!(!Rc::ptr_eq(&cached, &relit));
        assert_eq!(relit.runs[0].color, light.text);
    }

    /// Reasoning text goes through the same view as a response, so a plain
    /// prose block must actually produce renderable blocks.
    #[test]
    fn a_view_over_plain_prose_yields_blocks() {
        let mut view = MarkdownView::new();
        view.set_text("Let me check the parser first.", false);
        assert_eq!(view.blocks().count(), 1);

        // Streaming (mended) content too.
        let mut streaming = MarkdownView::new();
        streaming.set_text("Let me check the **parser", true);
        assert_eq!(streaming.blocks().count(), 1);

        // Empty content has nothing to render, which is the only case where
        // the renderer legitimately produces no element.
        let mut empty = MarkdownView::new();
        empty.set_text("", false);
        assert_eq!(empty.blocks().count(), 0);
    }

    #[test]
    fn markdown_view_blocks_swap_in_the_mended_tail() {
        let mut view = MarkdownView::new();
        view.set_text("Settled.\n\nNow **bold", true);
        let bold = view.blocks().any(|block| match block {
            Block::Paragraph { runs } => runs.iter().any(|run| run.style.bold),
            _ => false,
        });
        assert!(bold, "streaming emphasis should be styled");

        // Settled rendering keeps the markers literal.
        view.set_text("Settled.\n\nNow **bold", false);
        let bold = view.blocks().any(|block| match block {
            Block::Paragraph { runs } => runs.iter().any(|run| run.style.bold),
            _ => false,
        });
        assert!(!bold, "a settled response must not invent a closer");
        assert_eq!(view.blocks().count(), 2);
    }

    #[test]
    fn column_widths_are_content_proportional_and_floored() {
        let header = vec![runs_of("id"), runs_of("a much longer description column")];
        let widths = column_widths(&header, &[], 2);
        assert!(widths[1] > widths[0], "wider content gets a wider column");
        // The floor survives the fill, and the fractions still sum to one.
        let floor = 0.55 / 2.0;
        assert!(
            widths.iter().all(|width| *width >= floor - 1e-6),
            "every column keeps its floor: {widths:?}"
        );
        assert!((widths.iter().sum::<f32>() - 1.0).abs() < 1e-4);

        // A column that is merely narrow, not starved, stays proportional.
        let balanced = column_widths(&[runs_of("aaaa"), runs_of("bbbbbb")], &[], 2);
        assert!((balanced[0] - 0.4).abs() < 1e-3, "{balanced:?}");

        // An empty table falls back to even columns.
        let even = column_widths(&[], &[], 3);
        assert!(even.iter().all(|width| (width - 1.0 / 3.0).abs() < 1e-6));
    }

    #[gpui::test]
    fn render_fence_block_handles_math_and_delegates_mermaid(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            bezel::theme::Theme::install(bezel::theme::Appearance::Dark, cx);
        });
        struct WindowHarness;
        impl gpui::Render for WindowHarness {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let (_, visual) = cx.add_window_view(|_, _| WindowHarness);
        visual.update(|window, cx| {
            let math_fence = bezel_markdown::Fence {
                language: "math",
                code: "E = mc^2",
                height: None,
                rewrite: None,
            };
            assert!(render_fence_block(&math_fence, window, cx).is_some());

            let latex_fence = bezel_markdown::Fence {
                language: "latex",
                code: "\\frac{a}{b}",
                height: None,
                rewrite: None,
            };
            assert!(render_fence_block(&latex_fence, window, cx).is_some());

            let empty_math = bezel_markdown::Fence {
                language: "math",
                code: "   ",
                height: None,
                rewrite: None,
            };
            assert!(render_fence_block(&empty_math, window, cx).is_none());

            let mermaid_fence = bezel_markdown::Fence {
                language: "mermaid",
                code: "graph TD\n  A --> B",
                height: None,
                rewrite: None,
            };
            assert!(render_fence_block(&mermaid_fence, window, cx).is_none());

            let rust_fence = bezel_markdown::Fence {
                language: "rust",
                code: "fn main() {}",
                height: None,
                rewrite: None,
            };
            assert!(render_fence_block(&rust_fence, window, cx).is_none());
        });
    }
}
