//! System data-input overlay: dictation-only.
//!
//! Owned by the main app/OS, not by the Browser. The overlay renders as a
//! topmost no-activate overlay and receives pad input from the main HID path.
//! One one-shot dictation flow for text entry.

pub mod dictation;
pub mod surface;

pub use dictation::{DictationPhase, DictationState, DictationStatus};
pub use surface::surface;

/// Display labels for data-input hosts (consumers provide these when opening).
pub const LABEL_BROWSER_PAGE: &str = "Browser page";
pub const LABEL_BROWSER_URL: &str = "Browser URL";
pub const LABEL_LAUNCHER_MANUAL_TITLE: &str = "Shortcut title";
pub const LABEL_LAUNCHER_MANUAL_ARGS: &str = "Shortcut arguments";
pub const LABEL_UNIVERSAL: &str = "System input";

use crate::domain::pad::{NavAction, PadId};
use crate::ui::{svg_icon, theme};
use iced::widget::{column, container, row, space, svg, text};
use iced::{Alignment, Element, Fill, Length};

/// Shared directional step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// Discrete movement from the pull-model overlay surface. The app changes focus
/// only on these messages; analog samples stay in the shared input slot.
#[derive(Debug, Clone)]
pub enum DataInputMessage {
    Move { pad: PadId, direction: NavAction },
}

/// System-owned data-input UI state. No Browser or app dependencies.
///
/// The overlay renders and emits semantic output; it does not know which host
/// consumes that output. The app owns host routing and close/handoff policy.
#[derive(Debug, Clone)]
pub struct DataInputState {
    pub open: bool,
    /// Display label for the active text host (e.g. "Browser page"). Empty when
    /// closed.
    pub host_label: &'static str,
    /// True for universal Home sessions (suspend-vs-close and Circle→Home
    /// routing); false for Browser page field entry.
    pub universal: bool,
    pub dictation: DictationState,
}

impl DataInputState {
    pub fn new() -> Self {
        Self {
            open: false,
            host_label: "",
            universal: false,
            dictation: DictationState::new(),
        }
    }

    pub fn open(&mut self, host_label: &'static str, universal: bool) {
        self.open = true;
        self.host_label = host_label;
        self.universal = universal;
        self.dictation.reset();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.host_label = "";
        self.universal = false;
        self.dictation.reset();
    }
}

impl Default for DataInputState {
    fn default() -> Self {
        Self::new()
    }
}

/// Full-window overlay root: transparent around a bottom-centered dictation card.
pub fn view(state: &DataInputState) -> Element<'static, DataInputMessage> {
    if !state.open {
        return space().into();
    }
    let mode_icon: Element<'static, DataInputMessage> = method_icon(svg_icon::MIC_SVG, theme::INK);
    let header = row![
        mode_icon,
        text("Text input").size(14.0).color(theme::INK),
        space().width(Fill),
        text(if state.host_label.is_empty() {
            "Text"
        } else {
            state.host_label
        })
        .size(12.0)
        .color(theme::MUTED),
        text(" · ").size(12.0).color(theme::DIM),
        text("Dictation").size(12.0).color(theme::MUTED),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Fill);

    let body: Element<'static, DataInputMessage> = dictation::body(&state.dictation);

    let card = container(
        column![header, body]
            .spacing(6)
            .width(Fill)
            .align_x(Alignment::Center),
    )
    .padding(12)
    .width(Fill)
    .max_width(900.0)
    .style(theme::menu_panel);

    // Centered compact card (Home-like) over the transparent overlay: the
    // window stays full-width so clicks outside the card still reach the
    // overlay (mouse dismiss), while the card itself stays icon-first.
    let centered = container(card).width(Fill).center_x(Fill);
    container(column![space().height(Fill), centered])
        .padding([0, 20])
        .width(Fill)
        .height(Fill)
        .into()
}

/// Small method glyph. Selected rows render it in the accent-ink color.
fn method_icon(svg_data: &'static str, color: iced::Color) -> Element<'static, DataInputMessage> {
    svg(svg::Handle::from_memory(svg_data.as_bytes()))
        .width(Length::Fixed(18.0))
        .height(Length::Fixed(18.0))
        .style(move |_theme, _status| svg::Style { color: Some(color) })
        .into()
}

pub(crate) fn candidate_row_style(selected: bool) -> container::Style {
    if selected {
        container::Style {
            background: Some(iced::Background::Color(theme::ACCENT)),
            border: iced::Border {
                radius: 10.0.into(),
                ..iced::Border::default()
            },
            text_color: Some(theme::BASE_BG),
            ..container::Style::default()
        }
    } else {
        container::Style {
            background: Some(iced::Background::Color(theme::alpha(theme::INK, 0.06))),
            border: iced::Border {
                radius: 10.0.into(),
                ..iced::Border::default()
            },
            text_color: Some(theme::INK),
            ..container::Style::default()
        }
    }
}

/// Cheap placeholder for the warm-but-closed overlay window.
///
/// The window is kept allocated for fast reopen; without this the full
/// dictation layout would be rebuilt on every app update even while closed.
pub fn empty<'a, Message: 'a>() -> Element<'a, Message> {
    container(space())
        .width(Length::Shrink)
        .height(Length::Shrink)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_close() {
        let mut state = DataInputState::new();
        state.open("Browser page", false);
        assert!(state.open);
        assert_eq!(state.host_label, "Browser page");
        assert!(!state.universal);
        state.close();
        assert!(!state.open);
        assert_eq!(state.host_label, "");
        assert!(!state.universal);
    }

    #[test]
    fn view_composes() {
        let mut state = DataInputState::new();
        state.open("Browser page", false);
        let _ = view(&state);
        state.open(LABEL_UNIVERSAL, true);
        let _ = view(&state);
        state.close();
        let _ = view(&state);
    }
}
