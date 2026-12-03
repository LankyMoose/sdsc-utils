//! System controller keyboard (OSK).
//!
//! Owned by the main app/OS, not by the Browser. The OSK renders as a topmost
//! no-activate overlay and receives pad input from the main HID path. One
//! layout: QWERTY, with D-pad focus movement and Cross activation.

pub mod qwerty;
pub mod surface;

pub use qwerty::OskKey;
pub use surface::surface;

/// Display labels for OSK text hosts (consumers provide these when opening).
pub const LABEL_BROWSER_PAGE: &str = "Browser page";
pub const LABEL_BROWSER_URL: &str = "Browser URL";
pub const LABEL_LAUNCHER_MANUAL_TITLE: &str = "Shortcut title";
pub const LABEL_LAUNCHER_MANUAL_ARGS: &str = "Shortcut arguments";

use crate::domain::pad::{NavAction, PadId};
use crate::ui::theme;
use iced::widget::{button, column, container, row, space, text};
use iced::{Alignment, Element, Fill, Length};
use qwerty::QwertyKeyboard;

/// Shared key layer for the QWERTY keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Layer {
    #[default]
    Alpha,
    Symbol,
}

/// Shared directional step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

/// Dictation state shown in the OSK. Owned by the app/speech worker; the OSK
/// view only renders it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DictationStatus {
    #[default]
    Idle,
    Listening,
    Processing,
    Error(String),
    Unavailable(String),
}

/// Text/control output from the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Text(char),
    Space,
    Backspace,
    Enter,
}

/// Discrete movement from the pull-model OSK surface. The app changes focus
/// only on these messages; analog samples stay in the shared input slot.
#[derive(Debug, Clone)]
pub enum OskMessage {
    Move { pad: PadId, direction: NavAction },
}

/// System-owned OSK UI state. No Browser or app dependencies.
///
/// The OSK renders and emits semantic key output; it does not know which host
/// consumes that output. The app owns host routing and close/handoff policy.
#[derive(Debug, Clone)]
pub struct OskState {
    pub open: bool,
    /// Display label for the active text host (e.g. "Browser page"). Empty when
    /// closed.
    pub host_label: &'static str,
    pub qwerty: QwertyKeyboard,
    pub dictation: DictationStatus,
    /// Latest interim hypothesis while listening. Cleared on stop/close.
    pub dictation_hypothesis: String,
    /// Real mic input level (0.0..=1.0), throttled from the speech backend.
    pub dictation_level: f32,
}

impl OskState {
    pub fn new() -> Self {
        Self {
            open: false,
            host_label: "",
            qwerty: QwertyKeyboard::new(),
            dictation: DictationStatus::Idle,
            dictation_hypothesis: String::new(),
            dictation_level: 0.0,
        }
    }

    pub fn open(&mut self, host_label: &'static str) {
        self.open = true;
        self.host_label = host_label;
        self.reset();
    }

    pub fn close(&mut self) {
        self.open = false;
        self.host_label = "";
        self.reset();
    }

    pub fn reset(&mut self) {
        self.qwerty.reset();
        self.dictation = DictationStatus::Idle;
        self.dictation_hypothesis.clear();
        self.dictation_level = 0.0;
    }

    pub fn layer(&self) -> Layer {
        self.qwerty.layer
    }

    pub fn toggle_layer(&mut self) {
        self.qwerty.toggle_layer();
    }

    /// Move the single focus cursor.
    pub fn move_focus(&mut self, direction: Dir) {
        self.qwerty.move_focus(direction);
    }

    pub fn key(&self) -> OskKey {
        self.qwerty.focus_key()
    }
}

impl Default for OskState {
    fn default() -> Self {
        Self::new()
    }
}

/// Full-window overlay root: transparent around a bottom-centered keyboard
/// card. Keys are static (non-interactive); the pad session drives state.
pub fn view(state: &OskState) -> Element<'static, OskMessage> {
    if !state.open {
        return space().into();
    }
    let header = row![
        text("Controller keyboard").size(15.0).color(theme::INK),
        space().width(Fill),
        text(if state.host_label.is_empty() {
            "Text"
        } else {
            state.host_label
        })
        .size(12.0)
        .color(theme::MUTED),
        text(" · ").size(12.0).color(theme::DIM),
        text("QWERTY").size(12.0).color(theme::MUTED),
    ]
    .align_y(Alignment::Center)
    .width(Fill);

    let hint =
        "D-pad Move · Cross Select · Triangle Bksp · Square Symbols · Options Enter · Circle Close";
    let status = dictation_status_text(
        &state.dictation,
        &state.dictation_hypothesis,
        state.dictation_level,
    );
    let card = container(
        column![
            header,
            qwerty_body(state),
            status,
            text(hint).size(11.0).color(theme::DIM)
        ]
        .spacing(8)
        .width(Fill)
        .align_x(Alignment::Center),
    )
    .padding(14)
    .width(Fill)
    .style(theme::menu_panel);

    // The card owns the full overlay width. Do not wrap it in Fill spacers:
    // iced divides Fill width between every Fill child, which made the card a
    // third of the window and clipped the right half of the keyboard.
    container(column![space().height(Fill), card])
        .padding([0, 20])
        .width(Fill)
        .height(Fill)
        .into()
}

fn qwerty_body(state: &OskState) -> Element<'static, OskMessage> {
    let mut rows = column![].spacing(4).width(Fill);
    let mut flat = 0;
    for key_row in state.qwerty.rows() {
        let mut line = row![].spacing(4).width(Fill);
        for key in *key_row {
            let focused = flat == state.qwerty.focus;
            let label = match key {
                OskKey::Mic => match &state.dictation {
                    DictationStatus::Listening => "Stop".to_string(),
                    DictationStatus::Processing => "Wait".to_string(),
                    DictationStatus::Error(_) | DictationStatus::Unavailable(_) => {
                        "Mic".to_string()
                    }
                    DictationStatus::Idle => "Mic".to_string(),
                },
                _ => key.label(state.qwerty.layer),
            };
            line = line.push(keycap(&label, focused, Length::Fill));
            flat += 1;
        }
        rows = rows.push(line);
    }
    container(rows).width(Fill).max_width(900.0).into()
}

fn dictation_status_text(
    status: &DictationStatus,
    hypothesis: &str,
    level: f32,
) -> Element<'static, OskMessage> {
    let (label, color) = match status {
        DictationStatus::Idle => ("Dictation: off".to_string(), theme::DIM),
        DictationStatus::Listening => ("Dictation: listening...".to_string(), theme::INK),
        DictationStatus::Processing => ("Dictation: processing...".to_string(), theme::MUTED),
        DictationStatus::Error(err) => (format!("Dictation error: {err}"), theme::DANGER),
        DictationStatus::Unavailable(reason) => {
            (format!("Dictation unavailable: {reason}"), theme::MUTED)
        }
    };
    let status_line = text(label).size(11.0).color(color);
    let listening = matches!(
        status,
        DictationStatus::Listening | DictationStatus::Processing
    );
    let show_hypothesis = !hypothesis.is_empty() && listening;

    if listening {
        let meter_w = 180.0f32;
        let fill_w = (level.clamp(0.0, 1.0) * meter_w).max(if level > 0.001 { 2.0 } else { 0.0 });
        let meter = container(
            container(space())
                .width(Length::Fixed(fill_w))
                .height(Length::Fixed(4.0))
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::ACCENT)),
                    border: iced::Border {
                        radius: 2.0.into(),
                        ..iced::Border::default()
                    },
                    ..container::Style::default()
                }),
        )
        .width(Length::Fixed(meter_w))
        .height(Length::Fixed(4.0))
        .style(|_| container::Style {
            background: Some(iced::Background::Color(theme::alpha(theme::INK, 0.12))),
            border: iced::Border {
                radius: 2.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        });

        let status_row = row![status_line, meter]
            .spacing(10)
            .align_y(Alignment::Center);

        if show_hypothesis {
            let hyp = container(
                text(format!("Hearing: {hypothesis}"))
                    .size(13.0)
                    .color(theme::INK),
            )
            .padding([6, 10])
            .width(Fill)
            .style(theme::surface);
            column![status_row, hyp].spacing(4).width(Fill).into()
        } else {
            status_row.into()
        }
    } else if show_hypothesis {
        let hyp = container(
            text(format!("Hearing: {hypothesis}"))
                .size(13.0)
                .color(theme::INK),
        )
        .padding([6, 10])
        .width(Fill)
        .style(theme::surface);
        column![status_line, hyp].spacing(4).width(Fill).into()
    } else {
        status_line.into()
    }
}

fn keycap(label: &str, active: bool, width: impl Into<Length>) -> Element<'static, OskMessage> {
    // Static key: no on_press handler (OSK keys are not mouse-clickable).
    button(text(label.to_string()).size(15.0).color(if active {
        theme::BASE_BG
    } else {
        theme::INK
    }))
    .padding([8, 10])
    .height(Length::Fixed(44.0))
    .width(width.into())
    .style(theme::chip(active))
    .into()
}

/// Cheap placeholder for the warm-but-closed OSK window.
///
/// The window is kept allocated for fast reopen; without this the full
/// keyboard layout would be rebuilt on every app update even while closed.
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
    fn open_close_resets_focus() {
        let mut state = OskState::new();
        state.open("Browser page");
        assert!(state.open);
        assert_eq!(state.host_label, "Browser page");
        state.move_focus(Dir::Right);
        assert_eq!(state.key(), OskKey::Char('w'));
        state.close();
        assert!(!state.open);
        assert_eq!(state.host_label, "");
        assert_eq!(state.key(), OskKey::Char('q'));
    }

    #[test]
    fn layer_toggles_and_focus_stays_in_range() {
        let mut state = OskState::new();
        state.open("Browser page");
        state.move_focus(Dir::Down);
        assert_eq!(state.key(), OskKey::Char('a'));
        state.toggle_layer();
        assert_eq!(state.layer(), Layer::Symbol);
        assert_eq!(state.key(), OskKey::Char('-'));
        assert!(state.qwerty.focus < state.qwerty.key_count());
    }

    #[test]
    fn view_composes() {
        let mut state = OskState::new();
        state.open("Browser page");
        let _ = view(&state);
    }

    #[test]
    fn dictation_state_resets_on_close() {
        let mut state = OskState::new();
        state.open("Browser page");
        state.dictation = DictationStatus::Listening;
        state.dictation_level = 0.7;
        state.dictation_hypothesis = "hello".to_string();
        state.close();
        assert_eq!(state.dictation, DictationStatus::Idle);
        assert_eq!(state.dictation_level, 0.0);
        assert!(state.dictation_hypothesis.is_empty());
    }

    #[test]
    fn mic_key_is_focusable() {
        let mut state = OskState::new();
        state.open("Browser page");
        // Bottom row: Layer, Mic, Space, Backspace, Enter, Close
        state.qwerty.focus = state.qwerty.key_count() - 5;
        assert_eq!(state.key(), OskKey::Mic);
    }
}
