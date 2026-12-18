use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{App, Global, Hsla, Pixels, Rems, Window, WindowAppearance, hsla, px, rems, rgb};

pub use crate::theme_palette::ColorScheme;
pub use padu_client::theme::ThemePreference;

/// Scaled pixels: a dimension authored at the default 14px UI font size,
/// expressed in rems so the UI font size setting scales it. The window's rem
/// size *is* the UI font size, so at the default setting this resolves to
/// exactly the authored pixel value.
///
/// Chrome text sizes and their line heights go through here. Content surfaces
/// that already derive from a font-size setting — markdown metrics, the file
/// editor, diff rows, tool-output mono — stay in `px` so they never scale
/// twice.
pub fn sp(value: f32) -> Rems {
    rems(value / padu_client::persistence::DEFAULT_UI_FONT_SIZE)
}

static UI_SCALE_BITS: AtomicU32 = AtomicU32::new(1.0_f32.to_bits());

/// Publish the active UI font size so layout geometry that must be computed in
/// pixels (virtualized row heights, popover offsets, hit regions) scales in
/// lockstep with `sp()`.
pub fn set_ui_font_size(ui_font_size: f32) {
    let scale = padu_client::persistence::sanitized_ui_font_size(ui_font_size)
        / padu_client::persistence::DEFAULT_UI_FONT_SIZE;
    UI_SCALE_BITS.store(scale.to_bits(), Ordering::Relaxed);
}

/// Current scale relative to the default 14px UI font size.
pub fn ui_scale() -> f32 {
    f32::from_bits(UI_SCALE_BITS.load(Ordering::Relaxed))
}

/// A pixel dimension authored at the default UI font size, scaled to the
/// active UI font size.
pub fn sx(value: f32) -> Pixels {
    px(value * ui_scale())
}

fn resolves_to_dark(preference: ThemePreference, system_appearance: WindowAppearance) -> bool {
    match preference {
        ThemePreference::System => matches!(
            system_appearance,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
        ThemePreference::Light => false,
        ThemePreference::Dark => true,
    }
}

fn native_override(preference: ThemePreference) -> Option<bool> {
    match preference {
        ThemePreference::System => None,
        ThemePreference::Light => Some(false),
        ThemePreference::Dark => Some(true),
    }
}

/// Padu's visual language, take two: neutral graphite surfaces in the spirit
/// of Cursor — color is reserved for meaning. On macOS the sidebar's semantic
/// tint is installed as a native layer above Sidebar vibrancy; keeping this
/// GPUI surface clear avoids incorrectly accumulating the alpha of nested Metal
/// backgrounds. Selected, hovered, and pressed rows remain a 6% neutral layer.
#[derive(Clone, Copy)]
pub struct Theme {
    pub is_dark: bool,
    pub canvas: Hsla,
    #[allow(dead_code)]
    pub sidebar: Hsla,
    /// Frosted glass background for sidebars, panels, and material surfaces.
    /// Slightly translucent on macOS (the palette tone at 85% over native
    /// window vibrancy and tint) and opaque on other platforms.
    pub frosted: Hsla,
    pub sidebar_drag_background: Hsla,
    pub sidebar_item_background: Hsla,
    pub surface: Hsla,
    pub raised: Hsla,
    pub composer: Hsla,
    pub inset: Hsla,
    /// Terminal screen surface: matches normal surface background.
    pub terminal: Hsla,
    pub overlay: Hsla,
    pub overlay_strong: Hsla,

    pub border: Hsla,
    pub border_strong: Hsla,
    #[allow(dead_code)]
    pub sidebar_border: Hsla,

    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_ghost: Hsla,

    /// Brand accent. Logo, caret, live-activity pulses — nothing structural.
    pub accent: Hsla,
    pub resize_handle: Hsla,
    /// Meter fills in the usage panel. Quota-meter blue by convention;
    /// warning/danger take over as a lane fills.
    pub gauge: Hsla,

    /// Text-selection wash. Painted *under* the glyphs, so it stays
    /// translucent and deliberately reads as the familiar browser blue rather
    /// than as brand color.
    pub selection: Hsla,
    /// Inline `code` foreground and its rounded wash.
    pub code_text: Hsla,
    pub code_wash: Hsla,

    /// Light fill for primary buttons (send, allow), dark glyph on top.
    pub inverse: Hsla,
    pub on_inverse: Hsla,

    pub warning: Hsla,
    pub success: Hsla,
    /// Sidebar status dots: brighter than the muted success/warning text tones.
    pub session_dot_unread: Hsla,
    pub session_dot_approval: Hsla,
    pub favorite: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
}

/// The frost fill: the palette tone kept translucent on macOS, so the
/// native vibrancy beneath reads clearly through while the surface keeps its
/// color. Opaque where no vibrancy backs it.
fn frost(tone: u32) -> Hsla {
    if cfg!(target_os = "macos") {
        rgb(tone).opacity(0.70).into()
    } else {
        rgb(tone).into()
    }
}

/// A content-surface fill: the same tone, translucent over the native
/// vibrancy on macOS. Content sits above the frost chrome, so it holds more
/// coverage to stay legible. Opaque where no vibrancy backs it.
fn vibrant(tone: u32) -> Hsla {
    if cfg!(target_os = "macos") {
        rgb(tone).opacity(0.85).into()
    } else {
        rgb(tone).into()
    }
}

impl Theme {
    pub fn control_radius() -> f32 {
        bezel::theme::Theme::control_radius()
    }

    pub fn surface_radius() -> f32 {
        bezel::theme::Theme::surface_radius()
    }

    pub fn current(cx: &App) -> Self {
        if cx.has_global::<ActivePaduTheme>() {
            cx.global::<ActivePaduTheme>().theme
        } else {
            Self::dark()
        }
    }

    pub fn dark() -> Self {
        Self::dark_with_scheme(ColorScheme::default())
    }

    #[allow(dead_code)]
    pub fn light() -> Self {
        Self::light_with_scheme(ColorScheme::default())
    }

    pub fn dark_with_scheme(scheme: ColorScheme) -> Self {
        let (accent, code_text) = scheme.dark_tokens();
        Self {
            is_dark: true,
            canvas: vibrant(0x1A1A1A),
            sidebar: frost(0x181818),
            frosted: frost(0x181818),
            sidebar_drag_background: rgb(0x181818).into(),
            sidebar_item_background: hsla(0.0, 0.0, 1.0, 0.08),
            surface: vibrant(0x1A1A1A),
            raised: vibrant(0x232323),
            composer: vibrant(0x212121),
            inset: vibrant(0x151515),
            terminal: vibrant(0x1A1A1A),
            overlay: hsla(220.0 / 360.0, 0.10, 0.90, 0.05),
            overlay_strong: hsla(220.0 / 360.0, 0.10, 0.90, 0.09),

            border: hsla(220.0 / 360.0, 0.10, 0.90, 0.07),
            border_strong: hsla(220.0 / 360.0, 0.10, 0.90, 0.14),
            sidebar_border: hsla(126.93 / 360.0, 0.000_000_1, 0.16077, 1.0),

            text: rgb(0xE2E2E2).into(),
            text_secondary: rgb(0xA3A3A3).into(),
            text_tertiary: rgb(0x7D7D7D).into(),
            text_ghost: rgb(0x575757).into(),

            accent,
            resize_handle: rgb(0x3B82F6).into(),
            gauge: rgb(0x3B82F6).into(),

            selection: hsla(211.0 / 360.0, 1.0, 0.50, 0.55),
            code_text,
            code_wash: hsla(220.0 / 360.0, 0.10, 0.90, 0.08),

            inverse: rgb(0xE7E9EC).into(),
            on_inverse: rgb(0x17181C).into(),

            warning: rgb(0xE0B36A).into(),
            success: rgb(0x62C987).into(),
            session_dot_unread: rgb(0x4ADE80).into(),
            session_dot_approval: rgb(0xFB923C).into(),
            favorite: rgb(0xEAB308).into(),
            danger: rgb(0xE2726A).into(),
            danger_soft: hsla(4.0 / 360.0, 0.55, 0.63, 0.10),
        }
    }

    pub fn light_with_scheme(scheme: ColorScheme) -> Self {
        let (accent, code_text) = scheme.light_tokens();
        Self {
            is_dark: false,
            canvas: vibrant(0xF6F5F6),
            sidebar: frost(0xF3F3F3),
            frosted: frost(0xF3F3F3),
            sidebar_drag_background: rgb(0xF3F3F3).into(),
            sidebar_item_background: hsla(0.0, 0.0, 0.0, 0.04),
            surface: vibrant(0xF6F5F6),
            raised: vibrant(0xECECEC),
            composer: vibrant(0xFFFFFF),
            inset: vibrant(0xE6E6E6),
            terminal: vibrant(0xF6F5F6),
            overlay: hsla(220.0 / 360.0, 0.10, 0.12, 0.05),
            overlay_strong: hsla(220.0 / 360.0, 0.10, 0.12, 0.09),

            border: hsla(220.0 / 360.0, 0.10, 0.12, 0.08),
            border_strong: hsla(220.0 / 360.0, 0.10, 0.12, 0.15),
            sidebar_border: hsla(0.0, 0.0, 0.078, 0.12),

            text: rgb(0x242424).into(),
            text_secondary: rgb(0x666666).into(),
            text_tertiary: rgb(0x858585).into(),
            text_ghost: rgb(0xA4A4A4).into(),

            accent,
            resize_handle: rgb(0x2563EB).into(),
            gauge: rgb(0x2563EB).into(),

            selection: hsla(211.0 / 360.0, 1.0, 0.50, 0.35),
            code_text,
            code_wash: hsla(220.0 / 360.0, 0.10, 0.12, 0.07),

            inverse: rgb(0x202227).into(),
            on_inverse: rgb(0xF8F8F9).into(),

            warning: rgb(0xA66B20).into(),
            success: rgb(0x2F8F52).into(),
            session_dot_unread: rgb(0x16A34A).into(),
            session_dot_approval: rgb(0xEA580C).into(),
            favorite: rgb(0xCA8A04).into(),
            danger: rgb(0xC64A42).into(),
            danger_soft: hsla(4.0 / 360.0, 0.55, 0.52, 0.10),
        }
    }
}

#[derive(Clone, Copy)]
pub struct ActivePaduTheme {
    pub theme: Theme,
    #[allow(dead_code)]
    pub scheme: ColorScheme,
    #[allow(dead_code)]
    pub preference: ThemePreference,
}

impl Global for ActivePaduTheme {}

impl ColorScheme {
    #[allow(dead_code)]
    pub fn current(cx: &App) -> Self {
        if cx.has_global::<ActivePaduTheme>() {
            cx.global::<ActivePaduTheme>().scheme
        } else {
            Self::default()
        }
    }
}

/// Publish the resolved palette. [`Theme::current`] reads it back from the
/// global, which is how every view gets its colors.
fn set_active_theme(theme: Theme, scheme: ColorScheme, preference: ThemePreference, cx: &mut App) {
    cx.set_global(ActivePaduTheme {
        theme,
        scheme,
        preference,
    });
}

use bezel::theme::AppExt as _;
use bezel::theme::Brand;

pub fn sync_bezel_brand(preference: ThemePreference, scheme: ColorScheme, cx: &mut App) {
    let mode = match preference {
        ThemePreference::System => bezel::theme::appearance::AppearanceMode::System,
        ThemePreference::Light => bezel::theme::appearance::AppearanceMode::Light,
        ThemePreference::Dark => bezel::theme::appearance::AppearanceMode::Dark,
    };
    cx.set_appearance_mode(mode);
    let mut brand = Brand::default();
    brand.accent = scheme.tint();
    brand.radius = 8.0;
    cx.set_brand(brand);
}

/// Resolve and publish the startup palette, before any window exists.
pub fn init(cx: &mut App) {
    bezel::theme::appearance::init(bezel::theme::appearance::AppearanceMode::System, cx);
    let scheme = ColorScheme::default();
    let preference = ThemePreference::System;
    sync_bezel_brand(preference, scheme, cx);

    let system_appearance = cx.window_appearance();
    let is_dark = resolves_to_dark(preference, system_appearance);
    let theme = if is_dark {
        Theme::dark_with_scheme(scheme)
    } else {
        Theme::light_with_scheme(scheme)
    };
    set_active_theme(theme, scheme, preference, cx);
}

pub fn apply_theme(
    preference: ThemePreference,
    scheme: ColorScheme,
    window: &mut Window,
    cx: &mut App,
) {
    sync_bezel_brand(preference, scheme, cx);
    crate::platform::set_window_appearance(window, native_override(preference));
    let is_dark = resolves_to_dark(preference, cx.window_appearance());
    set_active_theme(
        if is_dark {
            Theme::dark_with_scheme(scheme)
        } else {
            Theme::light_with_scheme(scheme)
        },
        scheme,
        preference,
        cx,
    );
    crate::platform::configure_sidebar_material(window, is_dark);
    window.refresh();
}

#[allow(dead_code)]
pub fn apply_theme_preference(preference: ThemePreference, window: &mut Window, cx: &mut App) {
    let scheme = ColorScheme::current(cx);
    apply_theme(preference, scheme, window, cx);
}
