//! Dark palette and shared widget styling for the iced windows.
//!
//! Surface colors derive from a few seeds at the top of this file — tweak
//! [`BASE_BG`] and the darken/lift amounts to retheme all windows.

use crate::ui::color::Rgb;
use iced::theme::Palette;
use iced::widget::{button, container, text_input};
use iced::{Background, Border, Color, Element, Fill, Theme};
use std::sync::LazyLock;

// ---------------------------------------------------------------------------
// Surface seeds — change these to retheme chrome / panels / borders
// ---------------------------------------------------------------------------

/// Window chrome fill (Settings, Launcher, popup roots; toast card).
pub const BASE_BG: Color = rgb(20, 22, 28);
/// Mix toward black for inset content panels (start list, configure body, popup rows).
const CONTENT_DARKEN: f32 = 0.20;
/// Sidebar is between chrome and content (lighter than [`CONTENT`]).
const SIDEBAR_DARKEN: f32 = 0.05;
/// Mix toward white for raised panels / hover / hairlines.
const PANEL_LIFT: f32 = 0.055;
const PANEL_HOVER_LIFT: f32 = 0.10;
/// Hairlines / window frame: opaque stand-in for white @ 15% over [`BASE_BG`].
const LINE_LIFT: f32 = 0.15;

/// Inset content panels (configure body, popup rows, start body).
pub const CONTENT: Color = darken(BASE_BG, CONTENT_DARKEN);
/// Configure tabs rail — slightly lighter than [`CONTENT`].
pub const SIDEBAR: Color = darken(BASE_BG, SIDEBAR_DARKEN);
/// Raised interactive surfaces (chips, list surfaces, buttons).
pub const PANEL: Color = lighten(BASE_BG, PANEL_LIFT);
pub const PANEL_HOVER: Color = lighten(BASE_BG, PANEL_HOVER_LIFT);
/// Opaque shell card fill shared by the Home panel/settings and the Browser
/// card. Never translucent: the desktop must not tint the card.
pub const SHELL_PANEL: Color = darken(lighten(BASE_BG, 0.04), 0.30);
/// Window and widget hairlines.
pub const LINE: Color = lighten(BASE_BG, LINE_LIFT);

// Ink / accent seeds (not surface levels)
pub const INK: Color = rgb(241, 243, 245);
pub const MUTED: Color = rgb(186, 193, 202);
pub const DIM: Color = rgb(128, 136, 148);

pub const ACCENT: Color = rgb(0x41, 0x41, 0xFB);
pub const DANGER: Color = rgb(0xBE, 0x00, 0x00);
pub const WARNING: Color = rgb(0xFF, 0x64, 0x00);
/// Bookmark/star gold, distinct from warning orange.
pub const GOLD: Color = rgb(0xF2, 0xC1, 0x4E);
pub const SUCCESS: Color = rgb(0x35, 0xA0, 0x6B);

/// Legacy hairline-era corner radius (pre-1.7.0 chrome). Prefer [`radius`].
pub const RADIUS: f32 = 2.0;
/// Legacy small corner radius (pre-1.7.0 chrome). Prefer [`radius`].
pub const RADIUS_SM: f32 = 1.0;

/// Corner radius scale for the immersive language (`notes/work/ui-refresh.md`).
///
/// Nest concentric corners as `inner = outer − padding`, never the same value
/// for a panel and its children.
pub mod radius {
    /// Small controls: chips, inputs, swatches.
    pub const SM: f32 = 4.0;
    /// Rows and inner cards (immersive dock rows).
    pub const MD: f32 = 6.0;
    /// Cards and grouped panels.
    pub const LG: f32 = 8.0;
    /// Floating islands (immersive footer capsule).
    pub const XL: f32 = 10.0;
    /// Fully round ends — iced clamps to half the shorter side.
    pub const PILL: f32 = 999.0;
}

/// Text size scale. Hierarchy comes from size, weight, and ink only (default font).
pub mod type_scale {
    /// Fine print: timeline ticks, tertiary labels.
    pub const CAPTION: f32 = 11.0;
    /// Meta lines under titles (link icons · state).
    pub const META: f32 = 13.0;
    /// Default body / labels / footer hints.
    pub const BODY: f32 = 14.0;
    /// Row titles (immersive dock controller name).
    pub const TITLE: f32 = 18.0;
    /// Section / window headings.
    pub const HEADING: f32 = 24.0;
    /// Hero text (immersive selected game title).
    pub const DISPLAY: f32 = 32.0;
}

// ---------------------------------------------------------------------------
// Glass — the immersive island material
// ---------------------------------------------------------------------------

/// Island fill: darker than chrome and see-through so the backdrop reads through.
pub const GLASS_FILL: Color = alpha(darken(BASE_BG, 0.55), 0.58);
/// Island hairline: a whisper of [`LINE`], not a frame.
pub const GLASS_HAIRLINE: Color = alpha(LINE, 0.28);
/// Neutral selection wash for rows on glass (paired with bold title text).
pub const SELECT_WASH: Color = alpha(INK, 0.05);

/// Build a [`Color`] from 8-bit channels at compile time.
pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

/// Re-tint an existing color with a new alpha.
pub const fn alpha(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

/// Scale an existing color's alpha by `factor` (e.g. toast card opacity).
pub const fn scale_alpha(color: Color, factor: f32) -> Color {
    Color {
        a: color.a * factor,
        ..color
    }
}

/// Linear blend of two colors (`t` = 0 keeps `a`, 1 keeps `b`).
pub const fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Mix toward black.
pub const fn darken(color: Color, amount: f32) -> Color {
    mix(color, Color::BLACK, amount)
}

/// Mix toward white.
pub const fn lighten(color: Color, amount: f32) -> Color {
    mix(color, Color::WHITE, amount)
}

/// Convert a lightbar [`Rgb`] into an iced [`Color`].
pub const fn from_rgb(value: Rgb) -> Color {
    rgb(value.r, value.g, value.b)
}

fn base_palette() -> Palette {
    Palette {
        background: BASE_BG,
        text: INK,
        primary: ACCENT,
        success: SUCCESS,
        warning: WARNING,
        danger: DANGER,
    }
}

static APP_THEME: LazyLock<Theme> =
    LazyLock::new(|| Theme::custom("DualSense Dark", base_palette()));

static TOAST_THEME: LazyLock<Theme> = LazyLock::new(|| {
    Theme::custom(
        "DualSense Toast",
        Palette {
            background: Color::TRANSPARENT,
            ..base_palette()
        },
    )
});

/// The dark theme used by the popup and configure windows.
pub fn app_theme() -> Theme {
    APP_THEME.clone()
}

/// A theme whose base background is fully transparent, for the overlay toast window.
pub fn toast_theme() -> Theme {
    TOAST_THEME.clone()
}

// ---------------------------------------------------------------------------
// Containers
// ---------------------------------------------------------------------------

/// Free virtual-cursor dot: transparent fill, accent ring.
pub fn cursor_dot(_theme: &Theme) -> container::Style {
    container::Style {
        border: Border {
            color: ACCENT,
            width: 2.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    }
}

/// Docked virtual-cursor wrap: transparent fill, accent outline hugging the
/// attached element's box.
pub fn cursor_wrap(_theme: &Theme) -> container::Style {
    container::Style {
        border: Border {
            color: ACCENT,
            width: 2.0,
            radius: radius::SM.into(),
        },
        ..container::Style::default()
    }
}

/// Morphing virtual-cursor ring: transparent fill, accent outline with an
/// interpolated corner radius. The overlay lerps dot ↔ wrap every tick, so
/// docking never pops a frame.
pub fn cursor_morph(_theme: &Theme, radius: f32) -> container::Style {
    container::Style {
        border: Border {
            color: ACCENT,
            width: 2.0,
            radius: radius.into(),
        },
        ..container::Style::default()
    }
}

/// Page scrollbar track: a barely-there rail over arbitrary page pixels.
pub fn page_scrollbar_track(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.07))),
        border: Border {
            radius: 3.0.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// Page scrollbar thumb: readable over both dark and light pages.
pub fn page_scrollbar_thumb(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.42))),
        border: Border {
            radius: 3.0.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// Debug-only snap-target outline (F10 browser overlay): thin 1px ring per
/// focusable, colored by kind so coverage gaps are visible at a glance.
pub fn debug_target(_theme: &Theme, kind: crate::browser::cursor::FocusKind) -> container::Style {
    use crate::browser::cursor::FocusKind;
    container::Style {
        border: Border {
            color: match kind {
                FocusKind::Link => SUCCESS,
                FocusKind::Button => WARNING,
                FocusKind::Field => DANGER,
                FocusKind::Other => MUTED,
            },
            width: 1.0,
            radius: 2.0.into(),
        },
        ..container::Style::default()
    }
}

/// Opaque chrome fill (transition veils, fallback view).
pub fn root(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BASE_BG)),
        text_color: Some(INK),
        ..container::Style::default()
    }
}

/// Solid modal card shown over other content inside a window (manual add,
/// replace confirm, compact Launcher settings). Opaque so text never fights the
/// content behind it; same radius language as glass islands, soft drop shadow.
pub fn modal_card(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(darken(BASE_BG, 0.25))),
        text_color: Some(INK),
        border: Border {
            color: GLASS_HAIRLINE,
            width: 1.0,
            radius: radius::LG.into(),
        },
        shadow: iced::Shadow {
            color: alpha(Color::BLACK, 0.45),
            offset: iced::Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
        ..container::Style::default()
    }
}

/// Floating dropdown panel over the Launcher settings list. Lifted just above
/// the base surface; same radius language and hairline, softer shadow than
/// [`modal_card`].
pub fn menu_panel(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(lighten(BASE_BG, 0.04))),
        text_color: Some(INK),
        border: Border {
            color: GLASS_HAIRLINE,
            width: 1.0,
            radius: radius::LG.into(),
        },
        shadow: iced::Shadow {
            color: alpha(Color::BLACK, 0.35),
            offset: iced::Vector::new(0.0, 6.0),
            blur_radius: 16.0,
        },
        ..container::Style::default()
    }
}

/// [`menu_panel`] with a shell fade applied to every paint layer.
pub fn menu_panel_fade(fade: f32) -> impl Fn(&Theme) -> container::Style {
    let fade = fade.clamp(0.0, 1.0);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(scale_alpha(SHELL_PANEL, fade))),
        text_color: Some(scale_alpha(INK, fade)),
        border: Border {
            color: scale_alpha(GLASS_HAIRLINE, fade),
            width: 1.0,
            radius: radius::LG.into(),
        },
        shadow: iced::Shadow {
            color: scale_alpha(alpha(Color::BLACK, 0.35), fade),
            offset: iced::Vector::new(0.0, 6.0),
            blur_radius: 16.0,
        },
        ..container::Style::default()
    }
}

/// Wrap in-window modal content in a [`modal_card`]. Window roots use
/// [`crate::ui::chrome::window`] instead.
pub fn framed<'a, Message: 'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .width(Fill)
        .height(Fill)
        .style(modal_card)
        .into()
}

/// Raised surface with a hairline border.
pub fn panel(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(PANEL)),
        text_color: Some(INK),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: RADIUS.into(),
        },
        ..container::Style::default()
    }
}

/// Browser status overlay (Chrome-style link hover): near-black translucent
/// chip pinned bottom-left over the page. No border, small radius.
pub fn status_overlay(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(alpha(Color::BLACK, 0.78))),
        text_color: Some(rgb(241, 243, 245)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: radius::SM.into(),
        },
        ..container::Style::default()
    }
}

/// Browser URL well: the single header input surface. Idle keeps a hairline;
/// editing pins the border to the accent.
pub fn browser_url_bar(editing: bool) -> impl Fn(&Theme) -> container::Style {
    browser_url_bar_fade(editing, 1.0)
}

/// [`browser_url_bar`] with a shell fade applied.
pub fn browser_url_bar_fade(editing: bool, fade: f32) -> impl Fn(&Theme) -> container::Style {
    let fade = fade.clamp(0.0, 1.0);
    move |_theme| container::Style {
        background: Some(Background::Color(scale_alpha(alpha(INK, 0.06), fade))),
        text_color: Some(scale_alpha(INK, fade)),
        border: Border {
            color: scale_alpha(if editing { ACCENT } else { LINE }, fade),
            width: 1.0,
            radius: radius::SM.into(),
        },
        ..container::Style::default()
    }
}

/// Raised surface without a border (list rows, headers).
pub fn surface(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(PANEL)),
        text_color: Some(INK),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    }
}

/// Popup controller rows: inset content fill (slightly darker than chrome).
pub fn popup_row(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(CONTENT)),
        text_color: Some(INK),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    }
}

/// Compact hover hint over icon-only buttons.
pub fn tooltip(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(PANEL_HOVER)),
        text_color: Some(INK),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..container::Style::default()
    }
}

/// Inset content pane (configure body, start body).
pub fn content(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(CONTENT)),
        text_color: Some(INK),
        ..container::Style::default()
    }
}

/// Immersive stage: no fill/border — atmosphere shows through.
pub fn immersive_stage(_theme: &Theme) -> container::Style {
    container::Style {
        background: None,
        text_color: Some(INK),
        border: Border::default(),
        ..container::Style::default()
    }
}

/// Glass island: [`GLASS_FILL`] with a [`GLASS_HAIRLINE`] at `radius`.
///
/// The shared panel material for every window. Pass the outer radius; nest
/// children at `radius − padding`.
pub fn glass(radius: f32) -> impl Fn(&Theme) -> container::Style {
    let radius = radius.max(0.0);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(GLASS_FILL)),
        text_color: Some(INK),
        border: Border {
            color: GLASS_HAIRLINE,
            width: 1.0,
            radius: radius.into(),
        },
        ..container::Style::default()
    }
}

/// Capsule island shared by footer hints (fixed radius).
pub fn immersive_island(theme: &Theme) -> container::Style {
    glass(radius::XL)(theme)
}

/// [`glass`] with every layer scaled by a shell fade.
pub fn glass_fade(radius: f32, fade: f32) -> impl Fn(&Theme) -> container::Style {
    let radius = radius.max(0.0);
    let fade = fade.clamp(0.0, 1.0);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(scale_alpha(GLASS_FILL, fade))),
        text_color: Some(scale_alpha(INK, fade)),
        border: Border {
            color: scale_alpha(GLASS_HAIRLINE, fade),
            width: 1.0,
            radius: radius.into(),
        },
        ..container::Style::default()
    }
}

/// Fading footer pill (same capsule as the Launcher's hint island).
pub fn immersive_footer_pill_fade(fade: f32) -> impl Fn(&Theme) -> container::Style {
    glass_fade(radius::PILL, fade)
}

/// Controllers dock island — pass `ring_radius + edge_inset` for concentric corners.
pub fn immersive_island_radius(radius: f32) -> impl Fn(&Theme) -> container::Style {
    glass(radius)
}

/// Alpha of the full-screen dim behind Home and Browser popup shells.
pub const BACKDROP_ALPHA: f32 = 0.55;

/// Full-bleed dimming scrim behind a modal/popup shell surface.
pub fn scrim(amount: f32) -> impl Fn(&Theme) -> container::Style {
    immersive_dim(amount)
}

/// Full-bleed darken wash when the controllers drawer is open.
pub fn immersive_dim(amount: f32) -> impl Fn(&Theme) -> container::Style {
    let amount = amount.clamp(0.0, 1.0);
    move |_theme: &Theme| container::Style {
        background: Some(Background::Color(alpha(Color::BLACK, amount))),
        ..container::Style::default()
    }
}

/// Soft top/bottom wash over Steam backdrop art.
pub fn immersive_backdrop_wash(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(alpha(BASE_BG, 0.62))),
        ..container::Style::default()
    }
}

/// Pill behind immersive footer action hints.
pub fn immersive_footer_capsule(theme: &Theme) -> container::Style {
    immersive_island(theme)
}

/// Bottom hints island: full-capsule variant of the footer pill.
pub fn immersive_footer_pill(theme: &Theme) -> container::Style {
    glass(radius::PILL)(theme)
}

/// Configure content area below the title bar.
pub fn configure_body(theme: &Theme) -> container::Style {
    content(theme)
}

/// Configure sidebar: same content tier as the body pane.
pub fn sidebar(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(SIDEBAR)),
        text_color: Some(INK),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    }
}

/// Inset well used for previews and pickers.
pub fn well(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(alpha(Color::BLACK, 0.25))),
        border: Border {
            color: LINE,
            width: 1.0,
            radius: RADIUS_SM.into(),
        },
        ..container::Style::default()
    }
}

/// Dark 16:9 “monitor” backdrop for the toast-position diagram.
pub fn position_stage(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(darken(BASE_BG, 0.30))),
        border: Border {
            color: GLASS_HAIRLINE,
            width: 1.0,
            radius: radius::MD.into(),
        },
        ..container::Style::default()
    }
}

/// Left accent rail inside a selected position marker.
pub fn position_rail(selected: bool) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: selected.then_some(Background::Color(ACCENT)),
        border: Border {
            radius: 1.5.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// Hairline under a window title bar (Settings, Launcher, Controllers popup).
pub fn configure_header_rule(_theme: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(LINE)),
        ..container::Style::default()
    }
}

/// Solid color chip, e.g. a gradient stop swatch.
pub fn swatch(color: Color) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: Some(Background::Color(color)),
        border: Border {
            color: GLASS_HAIRLINE,
            width: 1.0,
            radius: 3.0.into(),
        },
        ..container::Style::default()
    }
}

/// Toast card: glass over the desktop, rounded, soft shadow.
///
/// `opacity` (0..=1) is the card's true opacity: the fill fades linearly
/// to it (1.0 = fully opaque card), while content layers (text, rail,
/// ring, hairline, shadow) saturate at [`TOAST_CONTENT_FULL`] so the
/// default slider value reproduces the shipped glass look.
pub fn toast_card(opacity: f32) -> impl Fn(&Theme) -> container::Style {
    let opacity = opacity.clamp(0.0, 1.0);
    let content = toast_content_opacity(opacity);
    move |_theme| container::Style {
        background: Some(Background::Color(alpha(darken(BASE_BG, 0.55), opacity))),
        text_color: Some(INK),
        border: Border {
            color: scale_alpha(GLASS_HAIRLINE, content),
            width: 1.0,
            radius: radius::LG.into(),
        },
        shadow: iced::Shadow {
            color: alpha(Color::BLACK, 0.4 * content),
            offset: iced::Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
        ..container::Style::default()
    }
}

/// Slider value (0..=1) at which toast content layers are fully opaque.
/// Matches the shipped glass fill, so the default slider value keeps
/// text/rail/ring at full strength while the fill stays translucent.
pub const TOAST_CONTENT_FULL: f32 = 0.6;

/// Content-layer opacity for a toast card opacity: 1.0 at and above
/// [`TOAST_CONTENT_FULL`], scaling down proportionally below it.
pub fn toast_content_opacity(opacity: f32) -> f32 {
    (opacity / TOAST_CONTENT_FULL).clamp(0.0, 1.0)
}

/// Vertical accent rail drawn down the left edge of a toast.
pub fn rail(accent: Color, opacity: f32) -> impl Fn(&Theme) -> container::Style {
    let accent = scale_alpha(accent, toast_content_opacity(opacity.clamp(0.0, 1.0)));
    move |_theme| container::Style {
        background: Some(Background::Color(accent)),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 2.0.into(),
        },
        ..container::Style::default()
    }
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

fn button_base(background: Option<Color>, text_color: Color, radius: f32) -> button::Style {
    button::Style {
        background: background.map(Background::Color),
        text_color,
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: radius.into(),
        },
        ..button::Style::default()
    }
}

/// Transparent button that only lights up on hover. Used for icon actions.
/// Ink washes (not opaque panels) so it reads on glass and chrome alike.
pub fn ghost(_theme: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => button_base(None, MUTED, radius::SM),
        button::Status::Hovered => button_base(Some(alpha(INK, 0.08)), INK, radius::SM),
        button::Status::Pressed => button_base(Some(alpha(INK, 0.14)), INK, radius::SM),
        button::Status::Disabled => button_base(None, DIM, radius::SM),
    }
}

/// Vertical tab in the configure sidebar.
pub fn tab(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (fill, ink) = match (selected, status) {
            (true, button::Status::Disabled) => (Some(alpha(ACCENT, 0.12)), DIM),
            (true, _) => (Some(alpha(ACCENT, 0.28)), INK),
            (false, button::Status::Hovered) | (false, button::Status::Pressed) => {
                (Some(PANEL_HOVER), INK)
            }
            (false, button::Status::Disabled) => (None, DIM),
            (false, button::Status::Active) => (None, MUTED),
        };
        button_base(fill, ink, 0.0)
    }
}

/// Sidebar nav item: neutral wash when selected/hovered, bold handled by caller.
pub fn nav_item(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (fill, ink) = match (selected, status) {
            (true, button::Status::Disabled) => (Some(alpha(INK, 0.04)), DIM),
            (true, _) => (Some(alpha(INK, 0.07)), INK),
            (false, button::Status::Hovered) | (false, button::Status::Pressed) => {
                (Some(alpha(INK, 0.05)), INK)
            }
            (false, button::Status::Disabled) => (None, DIM),
            (false, button::Status::Active) => (None, MUTED),
        };
        button_base(fill, ink, radius::SM)
    }
}

/// Accent marker rail beside the selected sidebar nav item.
pub fn nav_marker(selected: bool) -> impl Fn(&Theme) -> container::Style {
    move |_theme| container::Style {
        background: selected.then_some(Background::Color(ACCENT)),
        text_color: Some(INK),
        border: Border {
            radius: 1.5.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

/// Selectable chip used by stop rows and similar compact toggles.
pub fn chip(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (fill, ink, border) = match (selected, status) {
            (true, button::Status::Disabled) => (alpha(ACCENT, 0.12), DIM, alpha(ACCENT, 0.35)),
            (true, _) => (alpha(ACCENT, 0.28), INK, ACCENT),
            (false, button::Status::Hovered) | (false, button::Status::Pressed) => {
                (alpha(INK, 0.09), INK, alpha(INK, 0.2))
            }
            (false, button::Status::Disabled) => (alpha(INK, 0.03), DIM, alpha(LINE, 0.55)),
            (false, button::Status::Active) => (alpha(INK, 0.05), MUTED, GLASS_HAIRLINE),
        };
        button::Style {
            border: Border {
                color: border,
                width: 1.0,
                radius: radius::SM.into(),
            },
            ..button_base(Some(fill), ink, radius::SM)
        }
    }
}

/// Full-width start-menu row (pad/keyboard select — no mouse hover wash).
pub fn menu_row(selected: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, _status| {
        // Desaturate toward DIM, then a lighter wash so the row stays dark.
        let select = mix(ACCENT, DIM, 0.55);
        let (fill, ink) = if selected {
            (Some(alpha(select, 0.16)), INK)
        } else {
            (None, INK)
        };
        button_base(fill, ink, RADIUS_SM)
    }
}

/// Presentational list-row surface (same wash as [`menu_row`], for non-button hosts).
pub fn menu_row_surface(selected: bool) -> impl Fn(&Theme) -> container::Style {
    move |_theme| {
        let select = mix(ACCENT, DIM, 0.55);
        container::Style {
            background: if selected {
                Some(Background::Color(alpha(select, 0.16)))
            } else {
                None
            },
            text_color: Some(INK),
            border: Border {
                radius: RADIUS_SM.into(),
                ..Default::default()
            },
            ..container::Style::default()
        }
    }
}

/// Row on a [`glass`] island: [`SELECT_WASH`] when selected, transparent otherwise.
pub fn glass_row(selected: bool, radius: f32) -> impl Fn(&Theme) -> container::Style {
    let radius = radius.max(0.0);
    move |_theme| container::Style {
        background: if selected {
            Some(Background::Color(SELECT_WASH))
        } else {
            None
        },
        text_color: Some(INK),
        border: Border {
            radius: radius.into(),
            ..Default::default()
        },
        ..container::Style::default()
    }
}

/// Mini toast card on the toast-position diagram.
pub fn position_marker(
    selected: bool,
    accent: Color,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let (fill, border) = match (selected, status) {
            (true, _) => (accent, INK),
            (false, button::Status::Hovered) | (false, button::Status::Pressed) => {
                (alpha(INK, 0.10), alpha(INK, 0.25))
            }
            (false, _) => (alpha(INK, 0.06), GLASS_HAIRLINE),
        };
        button::Style {
            background: Some(Background::Color(fill)),
            text_color: INK,
            border: Border {
                color: border,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..button::Style::default()
        }
    }
}

/// Filled accent button.
pub fn primary(_theme: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => button_base(Some(ACCENT), INK, RADIUS_SM),
        button::Status::Hovered => button_base(Some(alpha(ACCENT, 0.85)), INK, RADIUS_SM),
        button::Status::Pressed => button_base(Some(alpha(ACCENT, 0.70)), INK, RADIUS_SM),
        button::Status::Disabled => button_base(Some(LINE), DIM, RADIUS_SM),
    }
}

/// Secondary action: neutral fill with a glass hairline.
pub fn secondary(_theme: &Theme, status: button::Status) -> button::Style {
    let (fill, ink, edge) = match status {
        button::Status::Active => (alpha(INK, 0.06), INK, GLASS_HAIRLINE),
        button::Status::Hovered => (alpha(INK, 0.10), INK, alpha(INK, 0.22)),
        button::Status::Pressed => (alpha(INK, 0.16), INK, alpha(INK, 0.30)),
        button::Status::Disabled => (alpha(INK, 0.03), DIM, alpha(LINE, 0.4)),
    };
    button::Style {
        background: Some(Background::Color(fill)),
        text_color: ink,
        border: Border {
            color: edge,
            width: 1.0,
            radius: radius::SM.into(),
        },
        ..button::Style::default()
    }
}

/// Outlined destructive button.
/// Used by configure manual-row dialogs.
pub fn danger(_theme: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Active => button::Style {
            border: Border {
                color: alpha(DANGER, 0.65),
                width: 1.0,
                radius: RADIUS_SM.into(),
            },
            ..button_base(None, INK, RADIUS_SM)
        },
        button::Status::Hovered => button::Style {
            border: Border {
                color: alpha(DANGER, 0.85),
                width: 1.0,
                radius: RADIUS_SM.into(),
            },
            ..button_base(Some(alpha(DANGER, 0.25)), INK, RADIUS_SM)
        },
        button::Status::Pressed => button::Style {
            border: Border {
                color: DANGER,
                width: 1.0,
                radius: RADIUS_SM.into(),
            },
            ..button_base(Some(alpha(DANGER, 0.40)), INK, RADIUS_SM)
        },
        button::Status::Disabled => button::Style {
            border: Border {
                color: alpha(LINE, 0.55),
                width: 1.0,
                radius: RADIUS_SM.into(),
            },
            ..button_base(Some(BASE_BG), DIM, RADIUS_SM)
        },
    }
}

// ---------------------------------------------------------------------------
// Form controls — immersive language (toggle, slider, pick list, scrollbar)
// ---------------------------------------------------------------------------

/// Off-state track / slider rest: a faint ink wash that reads on glass and chrome.
const CONTROL_TRACK: Color = alpha(INK, 0.14);
const CONTROL_TRACK_HOVER: Color = alpha(INK, 0.22);

/// Pill toggle: accent track when on, faint ink track when off, ink knob.
pub fn toggle(
    _theme: &Theme,
    status: iced::widget::toggler::Status,
) -> iced::widget::toggler::Style {
    use iced::widget::toggler::Status;
    let (track, knob) = match status {
        Status::Active { is_toggled: true } => (ACCENT, INK),
        Status::Hovered { is_toggled: true } => (lighten(ACCENT, 0.12), INK),
        Status::Active { is_toggled: false } => (CONTROL_TRACK, MUTED),
        Status::Hovered { is_toggled: false } => (CONTROL_TRACK_HOVER, INK),
        Status::Disabled { is_toggled: true } => (alpha(ACCENT, 0.35), DIM),
        Status::Disabled { is_toggled: false } => (alpha(INK, 0.06), DIM),
    };
    iced::widget::toggler::Style {
        background: Background::Color(track),
        background_border_width: 0.0,
        background_border_color: Color::TRANSPARENT,
        foreground: Background::Color(knob),
        foreground_border_width: 0.0,
        foreground_border_color: Color::TRANSPARENT,
        text_color: Some(INK),
        // `None` keeps iced's fully rounded (pill) track.
        border_radius: None,
        padding_ratio: 0.1,
    }
}

/// Slider: accent fill up to the handle over a faint track, round ink handle.
pub fn slider(_theme: &Theme, status: iced::widget::slider::Status) -> iced::widget::slider::Style {
    use iced::widget::slider::{Handle, HandleShape, Rail, Status};
    let (rest, ring, ring_w) = match status {
        Status::Active => (CONTROL_TRACK, Color::TRANSPARENT, 0.0),
        Status::Hovered => (CONTROL_TRACK_HOVER, alpha(ACCENT, 0.45), 3.0),
        Status::Dragged => (CONTROL_TRACK_HOVER, alpha(ACCENT, 0.75), 4.0),
    };
    iced::widget::slider::Style {
        rail: Rail {
            backgrounds: (Background::Color(ACCENT), Background::Color(rest)),
            width: 4.0,
            border: Border {
                radius: radius::PILL.into(),
                ..Border::default()
            },
        },
        handle: Handle {
            shape: HandleShape::Circle { radius: 8.0 },
            background: Background::Color(INK),
            border_width: ring_w,
            border_color: ring,
        },
    }
}

/// Pick list field: faint ink fill, glass hairline, accent edge while open.
pub fn pick_list(
    _theme: &Theme,
    status: iced::widget::pick_list::Status,
) -> iced::widget::pick_list::Style {
    use iced::widget::pick_list::Status;
    let (fill, edge) = match status {
        Status::Active => (alpha(INK, 0.06), GLASS_HAIRLINE),
        Status::Hovered => (alpha(INK, 0.09), alpha(INK, 0.22)),
        Status::Opened { .. } => (alpha(INK, 0.09), alpha(ACCENT, 0.65)),
    };
    iced::widget::pick_list::Style {
        text_color: INK,
        placeholder_color: DIM,
        handle_color: MUTED,
        background: Background::Color(fill),
        border: Border {
            color: edge,
            width: 1.0,
            radius: radius::SM.into(),
        },
    }
}

/// Pick list dropdown: opaque deep panel (legible over anything), soft shadow,
/// neutral selection wash instead of an accent block.
pub fn pick_list_menu(_theme: &Theme) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(darken(BASE_BG, 0.30)),
        border: Border {
            color: GLASS_HAIRLINE,
            width: 1.0,
            radius: radius::SM.into(),
        },
        text_color: MUTED,
        selected_text_color: INK,
        selected_background: Background::Color(alpha(INK, 0.08)),
        shadow: iced::Shadow {
            color: alpha(Color::BLACK, 0.45),
            offset: iced::Vector::new(0.0, 6.0),
            blur_radius: 18.0,
        },
    }
}

/// Scrollbar: no rail, thin pill thumb that brightens on hover / drag.
pub fn scrollbar(
    _theme: &Theme,
    status: iced::widget::scrollable::Status,
) -> iced::widget::scrollable::Style {
    use iced::widget::scrollable::{AutoScroll, Rail, Scroller, Status};
    let thumb = |strength: f32| Rail {
        background: None,
        border: Border::default(),
        scroller: Scroller {
            background: Background::Color(alpha(INK, strength)),
            border: Border {
                radius: radius::PILL.into(),
                ..Border::default()
            },
        },
    };
    const IDLE: f32 = 0.16;
    const HOVER: f32 = 0.30;
    const DRAG: f32 = 0.45;
    let (vertical, horizontal) = match status {
        Status::Active { .. } => (IDLE, IDLE),
        Status::Hovered {
            is_vertical_scrollbar_hovered,
            is_horizontal_scrollbar_hovered,
            ..
        } => (
            if is_vertical_scrollbar_hovered {
                HOVER
            } else {
                IDLE
            },
            if is_horizontal_scrollbar_hovered {
                HOVER
            } else {
                IDLE
            },
        ),
        Status::Dragged {
            is_vertical_scrollbar_dragged,
            is_horizontal_scrollbar_dragged,
            ..
        } => (
            if is_vertical_scrollbar_dragged {
                DRAG
            } else {
                IDLE
            },
            if is_horizontal_scrollbar_dragged {
                DRAG
            } else {
                IDLE
            },
        ),
    };
    iced::widget::scrollable::Style {
        container: container::Style::default(),
        vertical_rail: thumb(vertical),
        horizontal_rail: thumb(horizontal),
        gap: None,
        auto_scroll: AutoScroll {
            background: Background::Color(GLASS_FILL),
            border: Border {
                color: GLASS_HAIRLINE,
                width: 1.0,
                radius: radius::PILL.into(),
            },
            shadow: iced::Shadow::default(),
            icon: MUTED,
        },
    }
}

// ---------------------------------------------------------------------------
// Text inputs
// ---------------------------------------------------------------------------

/// Omnibox with pad-cursor dock: same as [`input`], pinned to the focused
/// border so the header dock reads on the widget too (pad focus is not
/// iced keyboard focus, which is what [`input`] keys off).
pub fn input_docked(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let mut style = input(_theme, status);
    style.border.color = ACCENT;
    style
}

pub fn input(_theme: &Theme, status: text_input::Status) -> text_input::Style {
    let border_color = match status {
        text_input::Status::Focused { .. } => ACCENT,
        text_input::Status::Hovered => MUTED,
        text_input::Status::Active | text_input::Status::Disabled => LINE,
    };
    text_input::Style {
        background: Background::Color(alpha(INK, 0.06)),
        border: Border {
            color: border_color,
            width: 1.0,
            radius: radius::SM.into(),
        },
        icon: MUTED,
        placeholder: DIM,
        value: if matches!(status, text_input::Status::Disabled) {
            DIM
        } else {
            INK
        },
        selection: alpha(ACCENT, 0.45),
    }
}
