//! System data-input overlay: controller keyboard + dictation.
//!
//! Owned by the main app/OS, not by the Browser. The overlay renders as a
//! topmost no-activate overlay and receives pad input from the main HID path.
//! One entry chooser ([`DataInputMode::ModeSelect`]), one QWERTY keyboard, and
//! one one-shot dictation flow. Keyboard and dictation share the overlay
//! window but no state: each half owns its sub-state below.

pub mod dictation;
pub mod qwerty;
pub mod surface;

pub use dictation::{DictationPhase, DictationState, DictationStatus};
pub use qwerty::{DataInputKey, QwertyKeyboard};
pub use surface::surface;

/// Display labels for data-input hosts (consumers provide these when opening).
pub const LABEL_BROWSER_PAGE: &str = "Browser page";
pub const LABEL_BROWSER_URL: &str = "Browser URL";
pub const LABEL_LAUNCHER_MANUAL_TITLE: &str = "Shortcut title";
pub const LABEL_LAUNCHER_MANUAL_ARGS: &str = "Shortcut arguments";
pub const LABEL_UNIVERSAL: &str = "System input";

use crate::domain::pad::{NavAction, PadId};
use crate::ui::{svg_icon, theme};
use iced::widget::{button, column, container, row, space, svg, text};
use iced::{Alignment, Element, Fill, Length};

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

/// Which data-input method to run. Callers may preset one to skip the chooser;
/// `None` at open means the ModeSelect chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataInputMethod {
    Keyboard,
    Dictation,
}

/// Which surface the overlay shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataInputMode {
    #[default]
    ModeSelect,
    Keyboard,
    Dictation,
}

impl From<DataInputMethod> for DataInputMode {
    fn from(method: DataInputMethod) -> Self {
        match method {
            DataInputMethod::Keyboard => DataInputMode::Keyboard,
            DataInputMethod::Dictation => DataInputMode::Dictation,
        }
    }
}

/// Maximum completions shown in the suggestion strip.
pub const SUGGESTION_LIMIT: usize = 3;
/// Rolling typed-text window kept for prefix extraction (chars).
pub const MAX_CONTEXT_CHARS: usize = 128;

/// Text/control output from the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    Text(char),
    Space,
    Backspace,
    Enter,
}

/// Discrete movement from the pull-model overlay surface. The app changes focus
/// only on these messages; analog samples stay in the shared input slot.
#[derive(Debug, Clone)]
pub enum DataInputMessage {
    Move { pad: PadId, direction: NavAction },
}

/// The ModeSelect chooser: Keyboard first, Dictation second. Fixed initial
/// focus; no memory of the last choice.
#[derive(Debug, Clone, Default)]
pub struct ModeSelectState {
    /// 0 = Keyboard, 1 = Dictation.
    pub focus: usize,
}

impl ModeSelectState {
    pub const COUNT: usize = 2;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.focus = 0;
    }

    pub fn focused(&self) -> DataInputMethod {
        if self.focus == 1 {
            DataInputMethod::Dictation
        } else {
            DataInputMethod::Keyboard
        }
    }

    /// Move within the chooser. Returns true when the move was accepted
    /// (owns one Nav cue); clamped/no-op moves return false (stay silent).
    pub fn move_selection(&mut self, direction: Dir) -> bool {
        match direction {
            Dir::Up => {
                if self.focus == 0 {
                    return false;
                }
                self.focus -= 1;
                true
            }
            Dir::Down => {
                if self.focus + 1 >= Self::COUNT {
                    return false;
                }
                self.focus += 1;
                true
            }
            Dir::Left | Dir::Right => false,
        }
    }
}

/// Keyboard-only UI state. No dictation internals.
#[derive(Debug, Clone, Default)]
pub struct KeyboardState {
    pub qwerty: QwertyKeyboard,
    /// Rolling buffer of committed text for prefix extraction.
    /// Approximate: host edits outside the overlay are not tracked.
    pub typed_context: String,
    /// Current word completions for the trailing prefix.
    pub suggestions: Vec<String>,
    /// Strip focus index. `None` means the QWERTY grid owns focus.
    pub suggest_focus: Option<usize>,
}

impl KeyboardState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.qwerty.reset();
        self.typed_context.clear();
        self.suggestions.clear();
        self.suggest_focus = None;
    }

    /// Record committed text for prefix extraction.
    pub fn push_typed(&mut self, text: &str) {
        self.typed_context.push_str(text);
        let excess = self
            .typed_context
            .chars()
            .count()
            .saturating_sub(MAX_CONTEXT_CHARS);
        if excess > 0 {
            let cut = self
                .typed_context
                .char_indices()
                .nth(excess)
                .map(|(i, _)| i)
                .unwrap_or(0);
            self.typed_context.drain(..cut);
        }
    }

    /// Remove the last committed char (Backspace mirroring).
    pub fn pop_typed(&mut self) {
        self.typed_context.pop();
    }

    /// Current word prefix: text after the last space/newline.
    pub fn current_prefix(&self) -> &str {
        let s = self.typed_context.as_str();
        let idx = s.rfind([' ', '\n']).map(|i| i + 1).unwrap_or(0);
        &s[idx..]
    }

    /// Recompute completions for the trailing prefix. Drops a stale strip
    /// focus that no longer points at a row.
    pub fn refresh_suggestions(&mut self, predictor: &crate::predict::Predictor) {
        let prefix = self.current_prefix();
        self.suggestions = if prefix.is_empty() {
            Vec::new()
        } else {
            predictor.suggest(prefix, SUGGESTION_LIMIT)
        };
        if let Some(i) = self.suggest_focus
            && i >= self.suggestions.len()
        {
            self.suggest_focus = None;
        }
    }

    /// Enter the strip from the grid, mapping the grid column onto a cell.
    pub fn suggest_enter(&mut self, col: usize, row_len: usize) {
        if self.suggestions.is_empty() {
            return;
        }
        let row_len = row_len.max(1);
        let idx = (col * self.suggestions.len() / row_len).min(self.suggestions.len() - 1);
        self.suggest_focus = Some(idx);
    }

    /// Move within the strip. Returns true when the move was accepted
    /// (owns one Nav cue); clamped/no-op moves return false (stay silent).
    /// Down exits back to the grid; Up is inert at the top.
    pub fn suggest_move(&mut self, direction: Dir) -> bool {
        let Some(idx) = self.suggest_focus else {
            return false;
        };
        match direction {
            Dir::Left => {
                if idx == 0 {
                    return false;
                }
                self.suggest_focus = Some(idx - 1);
                true
            }
            Dir::Right => {
                if idx + 1 >= self.suggestions.len() {
                    return false;
                }
                self.suggest_focus = Some(idx + 1);
                true
            }
            Dir::Down => {
                self.suggest_focus = None;
                true
            }
            Dir::Up => false,
        }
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

    pub fn key(&self) -> DataInputKey {
        self.qwerty.focus_key()
    }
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
    /// Direct-entry preset from open (`Some` = universal Home tiles, which
    /// skip the chooser). The view uses it for confirm wording.
    pub entry_preset: Option<DataInputMethod>,
    pub mode: DataInputMode,
    pub select: ModeSelectState,
    pub keyboard: KeyboardState,
    pub dictation: DictationState,
}

impl DataInputState {
    pub fn new() -> Self {
        Self {
            open: false,
            host_label: "",
            entry_preset: None,
            mode: DataInputMode::ModeSelect,
            select: ModeSelectState::new(),
            keyboard: KeyboardState::new(),
            dictation: DictationState::new(),
        }
    }

    pub fn open(&mut self, host_label: &'static str, preset: Option<DataInputMethod>) {
        self.open = true;
        self.host_label = host_label;
        self.entry_preset = preset;
        self.reset_substates();
        self.mode = preset
            .map(DataInputMode::from)
            .unwrap_or(DataInputMode::ModeSelect);
    }

    pub fn close(&mut self) {
        self.open = false;
        self.host_label = "";
        self.entry_preset = None;
        self.reset_substates();
        self.mode = DataInputMode::ModeSelect;
    }

    fn reset_substates(&mut self) {
        self.select.reset();
        self.keyboard.reset();
        self.dictation.reset();
    }

    /// Enter a method from the chooser. Dictation sub-state is already reset;
    /// the app starts the worker after this.
    pub fn activate(&mut self, method: DataInputMethod) {
        self.mode = DataInputMode::from(method);
    }

    /// Step back to the chooser (field flows only). Keeps typed context so a
    /// return to the keyboard does not lose the suggestion prefix.
    pub fn back_to_select(&mut self) {
        self.select.reset();
        self.dictation.reset();
        self.mode = DataInputMode::ModeSelect;
    }
}

impl Default for DataInputState {
    fn default() -> Self {
        Self::new()
    }
}

/// Full-window overlay root: transparent around a bottom-centered input card.
/// Keys are static (non-interactive); the pad session drives state.
pub fn view(state: &DataInputState) -> Element<'static, DataInputMessage> {
    if !state.open {
        return space().into();
    }
    let mode_label = match state.mode {
        DataInputMode::ModeSelect => "Input method",
        DataInputMode::Keyboard => "Keyboard",
        DataInputMode::Dictation => "Dictation",
    };
    let mode_icon: Element<'static, DataInputMessage> = match state.mode {
        DataInputMode::Keyboard => method_icon(svg_icon::KEYBOARD_SVG, theme::INK),
        DataInputMode::Dictation => method_icon(svg_icon::MIC_SVG, theme::INK),
        DataInputMode::ModeSelect => space().width(Length::Fixed(18.0)).into(),
    };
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
        text(mode_label).size(12.0).color(theme::MUTED),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Fill);

    let body: Element<'static, DataInputMessage> = match state.mode {
        DataInputMode::ModeSelect => mode_select_body(&state.select),
        DataInputMode::Keyboard => keyboard_body(state),
        DataInputMode::Dictation => dictation::body(&state.dictation),
    };

    let hint = match state.mode {
        DataInputMode::ModeSelect => "D-pad Select · Cross Open · Circle Close",
        DataInputMode::Keyboard if state.keyboard.suggest_focus.is_some() => {
            "D-pad Select · Cross Insert · Down Back to keys"
        }
        DataInputMode::Keyboard if state.keyboard.suggestions.is_empty() => {
            if state.entry_preset.is_some() {
                "D-pad Move · Cross Type · Options Done (copy + paste) · Circle Cancel"
            } else {
                "D-pad Move · Cross Select · Triangle Bksp · Square Symbols · Options Enter · Circle Back"
            }
        }
        DataInputMode::Keyboard => {
            if state.entry_preset.is_some() {
                "Up Suggest · D-pad Move · Cross Type · Options Done (copy + paste) · Circle Cancel"
            } else {
                "Up Suggest · D-pad Move · Cross Select · Triangle Bksp · Square Symbols · Options Enter · Circle Back"
            }
        }
        DataInputMode::Dictation => dictation::hint(&state.dictation.phase),
    };

    let card = container(
        column![header, body, text(hint).size(11.0).color(theme::DIM)]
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

/// Small mode/method glyph. Selected rows render it in the accent-ink color.
fn method_icon(svg_data: &'static str, color: iced::Color) -> Element<'static, DataInputMessage> {
    svg(svg::Handle::from_memory(svg_data.as_bytes()))
        .width(Length::Fixed(18.0))
        .height(Length::Fixed(18.0))
        .style(move |_theme, _status| svg::Style { color: Some(color) })
        .into()
}

fn mode_select_body(select: &ModeSelectState) -> Element<'static, DataInputMessage> {
    let mut col = column![].spacing(6).width(Fill);
    col = col.push(
        text("Choose an input method:")
            .size(12.0)
            .color(theme::MUTED),
    );
    for (idx, (icon, title, subtitle)) in [
        (
            svg_icon::KEYBOARD_SVG,
            "Controller keyboard",
            "Type with the controller D-pad",
        ),
        (svg_icon::MIC_SVG, "Dictation", "Speak and pick a result"),
    ]
    .into_iter()
    .enumerate()
    {
        let focused = idx == select.focus;
        let ink = if focused { theme::BASE_BG } else { theme::INK };
        let sub = if focused { theme::BASE_BG } else { theme::DIM };
        let row_card = container(
            row![
                method_icon(icon, ink),
                text(title).size(15.0).color(ink),
                space().width(Fill),
                text(subtitle).size(11.0).color(sub),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .width(Fill),
        )
        .padding([10, 12])
        .width(Fill)
        .style(move |_| candidate_row_style(focused));
        col = col.push(row_card);
    }
    container(col).width(Fill).max_width(900.0).into()
}

fn keyboard_body(state: &DataInputState) -> Element<'static, DataInputMessage> {
    let keyboard = &state.keyboard;
    let universal = state.entry_preset.is_some();
    let mut body_col = column![].spacing(8).width(Fill);
    body_col = body_col.push(buffer_field(keyboard));
    if !keyboard.suggestions.is_empty() {
        body_col = body_col.push(suggestion_row(keyboard));
    }
    body_col = body_col.push(qwerty_body(keyboard, universal));
    body_col.into()
}

/// Visible tail of the committed buffer for the text field: most recent
/// chars only, so the field stays one line. The universal draft and the
/// predictor context are the same buffer.
fn buffer_tail(buffer: &str) -> String {
    const SHOWN: usize = 64;
    let count = buffer.chars().count();
    if count > SHOWN {
        format!(
            "…{}",
            buffer.chars().skip(count - SHOWN).collect::<String>()
        )
    } else {
        buffer.to_string()
    }
}

/// Confirm key label: universal sessions copy + close + auto-paste ("Done"),
/// field sessions submit to the host ("Enter").
fn enter_label(universal: bool) -> &'static str {
    if universal { "Done" } else { "Enter" }
}

fn buffer_field(keyboard: &KeyboardState) -> Element<'static, DataInputMessage> {
    let shown = buffer_tail(keyboard.typed_context.as_str());
    let content: Element<'static, DataInputMessage> = if shown.is_empty() {
        text("Type with the D-pad…")
            .size(16.0)
            .color(theme::DIM)
            .into()
    } else {
        row![
            text(shown).size(16.0).color(theme::INK),
            text("|").size(16.0).color(theme::ACCENT),
        ]
        .spacing(2)
        .align_y(Alignment::Center)
        .into()
    };
    container(content)
        .padding([10, 12])
        .width(Fill)
        .style(|_| buffer_field_style())
        .into()
}

fn buffer_field_style() -> container::Style {
    container::Style {
        background: Some(iced::Background::Color(iced::Color {
            a: 0.35,
            ..theme::BASE_BG
        })),
        border: iced::Border {
            color: theme::GLASS_HAIRLINE,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    }
}

fn qwerty_body(keyboard: &KeyboardState, universal: bool) -> Element<'static, DataInputMessage> {
    let mut rows = column![].spacing(4).width(Fill);
    let mut flat = 0;
    for key_row in keyboard.qwerty.rows() {
        let mut line = row![].spacing(4).width(Fill);
        for key in *key_row {
            let focused = flat == keyboard.qwerty.focus;
            let label = if *key == DataInputKey::Enter {
                enter_label(universal).to_string()
            } else {
                key.label(keyboard.qwerty.layer)
            };
            line = line.push(keycap(&label, focused, Length::Fill));
            flat += 1;
        }
        rows = rows.push(line);
    }
    container(rows).width(Fill).max_width(900.0).into()
}

fn suggestion_row(keyboard: &KeyboardState) -> Element<'static, DataInputMessage> {
    let mut line = row![].spacing(8).width(Fill).align_y(Alignment::Center);
    for (idx, word) in keyboard.suggestions.iter().enumerate() {
        let focused = keyboard.suggest_focus == Some(idx);
        line = line.push(suggestion_cell(word, focused));
    }
    line.into()
}

fn suggestion_cell(word: &str, focused: bool) -> Element<'static, DataInputMessage> {
    let label = if word.chars().count() > 14 {
        format!("{}…", word.chars().take(13).collect::<String>())
    } else {
        word.to_string()
    };
    container(
        text(label)
            .size(15.0)
            .color(if focused { theme::BASE_BG } else { theme::INK }),
    )
    .padding([10, 12])
    .width(Fill)
    .style(move |_| candidate_row_style(focused))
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

fn keycap(
    label: &str,
    active: bool,
    width: impl Into<Length>,
) -> Element<'static, DataInputMessage> {
    // Static key: no on_press handler (keys are not mouse-clickable).
    button(text(label.to_string()).size(15.0).color(if active {
        theme::BASE_BG
    } else {
        theme::INK
    }))
    .padding([7, 10])
    .height(Length::Fixed(40.0))
    .width(width.into())
    .style(theme::chip(active))
    .into()
}

/// Cheap placeholder for the warm-but-closed overlay window.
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
        let mut state = DataInputState::new();
        state.open("Browser page", Some(DataInputMethod::Keyboard));
        assert!(state.open);
        assert_eq!(state.host_label, "Browser page");
        assert_eq!(state.mode, DataInputMode::Keyboard);
        state.keyboard.move_focus(Dir::Right);
        assert_eq!(state.keyboard.key(), DataInputKey::Char('w'));
        state.close();
        assert!(!state.open);
        assert_eq!(state.host_label, "");
        assert_eq!(state.keyboard.key(), DataInputKey::Char('q'));
    }

    #[test]
    fn open_without_preset_lands_on_mode_select() {
        let mut state = DataInputState::new();
        state.open("Browser page", None);
        assert_eq!(state.mode, DataInputMode::ModeSelect);
        assert_eq!(state.select.focus, 0);
        assert_eq!(state.select.focused(), DataInputMethod::Keyboard);
    }

    #[test]
    fn mode_select_moves_and_activates() {
        let mut state = DataInputState::new();
        state.open("Browser page", None);
        assert!(state.select.move_selection(Dir::Down));
        assert_eq!(state.select.focused(), DataInputMethod::Dictation);
        assert!(!state.select.move_selection(Dir::Down));
        assert!(state.select.move_selection(Dir::Up));
        assert!(!state.select.move_selection(Dir::Left));
        state.activate(DataInputMethod::Dictation);
        assert_eq!(state.mode, DataInputMode::Dictation);
        state.back_to_select();
        assert_eq!(state.mode, DataInputMode::ModeSelect);
    }

    #[test]
    fn layer_toggles_and_focus_stays_in_range() {
        let mut state = DataInputState::new();
        state.open("Browser page", Some(DataInputMethod::Keyboard));
        state.keyboard.move_focus(Dir::Down);
        assert_eq!(state.keyboard.key(), DataInputKey::Char('a'));
        state.keyboard.toggle_layer();
        assert_eq!(state.keyboard.layer(), Layer::Symbol);
        assert_eq!(state.keyboard.key(), DataInputKey::Char('-'));
        assert!(state.keyboard.qwerty.focus < state.keyboard.qwerty.key_count());
    }

    #[test]
    fn view_composes() {
        let mut state = DataInputState::new();
        state.open("Browser page", None);
        let _ = view(&state);
        state.activate(DataInputMethod::Keyboard);
        let _ = view(&state);
        state.activate(DataInputMethod::Dictation);
        let _ = view(&state);
    }

    #[test]
    fn entry_preset_tracks_direct_vs_chooser_open() {
        let mut state = DataInputState::new();
        assert_eq!(state.entry_preset, None);
        state.open("System input", Some(DataInputMethod::Keyboard));
        assert_eq!(state.entry_preset, Some(DataInputMethod::Keyboard));
        state.close();
        assert_eq!(state.entry_preset, None);
        state.open("Browser page", None);
        assert_eq!(state.entry_preset, None);
    }

    #[test]
    fn buffer_tail_shows_the_recent_end() {
        assert_eq!(buffer_tail(""), "");
        assert_eq!(buffer_tail("hi"), "hi");
        let long = "x".repeat(100);
        let tail = buffer_tail(&long);
        assert_eq!(tail.chars().count(), 65); // … + 64
        assert!(tail.starts_with('…'));
        assert!(tail.ends_with(&"x".repeat(64)));
    }

    #[test]
    fn enter_key_names_the_confirm_action() {
        assert_eq!(enter_label(true), "Done");
        assert_eq!(enter_label(false), "Enter");
    }

    fn test_predictor() -> crate::predict::Predictor {
        crate::predict::Predictor::with_words(
            ["the", "then", "there", "and", "hello"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        )
    }

    #[test]
    fn typed_context_tracks_prefix() {
        let mut state = DataInputState::new();
        state.open("Browser page", Some(DataInputMethod::Keyboard));
        assert_eq!(state.keyboard.current_prefix(), "");
        state.keyboard.push_typed("hel");
        assert_eq!(state.keyboard.current_prefix(), "hel");
        state.keyboard.push_typed("lo world");
        assert_eq!(state.keyboard.current_prefix(), "world");
        state.keyboard.pop_typed();
        assert_eq!(state.keyboard.current_prefix(), "worl");
        state.close();
        assert_eq!(state.keyboard.current_prefix(), "");
    }

    #[test]
    fn refresh_fills_and_clears_suggestions() {
        let predictor = test_predictor();
        let mut state = DataInputState::new();
        state.open("Browser page", Some(DataInputMethod::Keyboard));
        state.keyboard.push_typed("the");
        state.keyboard.refresh_suggestions(&predictor);
        assert_eq!(state.keyboard.suggestions, vec!["then", "there"]);
        state.keyboard.push_typed(" ");
        state.keyboard.refresh_suggestions(&predictor);
        assert!(state.keyboard.suggestions.is_empty());
        assert_eq!(state.keyboard.suggest_focus, None);
    }

    #[test]
    fn strip_navigation_clamps_silently() {
        let predictor = test_predictor();
        let mut state = DataInputState::new();
        state.open("Browser page", Some(DataInputMethod::Keyboard));
        state.keyboard.push_typed("the");
        state.keyboard.refresh_suggestions(&predictor);
        // No focus yet: moves are rejected.
        assert!(!state.keyboard.suggest_move(Dir::Right));
        state.keyboard.suggest_enter(0, 10);
        assert_eq!(state.keyboard.suggest_focus, Some(0));
        assert!(state.keyboard.suggest_move(Dir::Right));
        assert_eq!(state.keyboard.suggest_focus, Some(1));
        assert!(!state.keyboard.suggest_move(Dir::Right));
        assert_eq!(state.keyboard.suggest_focus, Some(1));
        assert!(!state.keyboard.suggest_move(Dir::Up));
        assert!(state.keyboard.suggest_move(Dir::Down));
        assert_eq!(state.keyboard.suggest_focus, None);
    }

    #[test]
    fn refresh_drops_stale_strip_focus() {
        let predictor = test_predictor();
        let mut state = DataInputState::new();
        state.open("Browser page", Some(DataInputMethod::Keyboard));
        state.keyboard.push_typed("the");
        state.keyboard.refresh_suggestions(&predictor);
        state.keyboard.suggest_enter(9, 10);
        assert_eq!(state.keyboard.suggest_focus, Some(1));
        state.keyboard.push_typed("z");
        state.keyboard.refresh_suggestions(&predictor);
        assert!(state.keyboard.suggestions.is_empty());
        assert_eq!(state.keyboard.suggest_focus, None);
    }

    #[test]
    fn view_composes_with_suggestions() {
        let predictor = test_predictor();
        let mut state = DataInputState::new();
        state.open("Browser page", Some(DataInputMethod::Keyboard));
        state.keyboard.push_typed("the");
        state.keyboard.refresh_suggestions(&predictor);
        state.keyboard.suggest_enter(0, 10);
        let _ = view(&state);
    }
}
