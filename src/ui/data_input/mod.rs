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

use crate::domain::osk::OskDelivery;
use crate::domain::pad::{NavAction, PadId};
use crate::ui::face::FaceButton;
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
    /// Caret index into `typed_context` (char position, 0..=len). Typing
    /// inserts here; Backspace deletes before it; L1/R1 (and the on-screen
    /// `<` `>` keys) move it.
    pub caret: usize,
    /// Current word completions for the trailing prefix.
    pub suggestions: Vec<String>,
    /// Strip focus index. `None` means the QWERTY grid owns focus.
    pub suggest_focus: Option<usize>,
    /// Parked buffered draft, shown as a pinned suggestion chip. Set when an
    /// R3 flip leaves buffered mode with unsent text; typing anything in
    /// immediate mode discards it; flipping back restores it into the draft.
    pub stashed: Option<String>,
    /// One-shot caps: the next committed letter types uppercase, then this
    /// clears. Toggled from the Shift key; only character commits consume it.
    pub shift_armed: bool,
}

impl KeyboardState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.qwerty.reset();
        self.typed_context.clear();
        self.caret = 0;
        self.suggestions.clear();
        self.suggest_focus = None;
        self.stashed = None;
        self.shift_armed = false;
    }

    /// Byte index of the caret for `String` splicing.
    fn caret_bytes(&self) -> usize {
        self.typed_context
            .char_indices()
            .nth(self.caret)
            .map(|(i, _)| i)
            .unwrap_or(self.typed_context.len())
    }

    /// Clamp a stale caret after external edits.
    fn clamp_caret(&mut self) {
        let len = self.typed_context.chars().count();
        self.caret = self.caret.min(len);
    }

    pub fn move_caret_left(&mut self) {
        self.caret = self.caret.saturating_sub(1);
    }

    pub fn move_caret_right(&mut self) {
        let len = self.typed_context.chars().count();
        self.caret = (self.caret + 1).min(len);
    }

    /// Apply one-shot caps to a typed character, consuming the arm. Only
    /// ASCII lowercase letters are affected, so symbols and spaces never
    /// eat a pending shift.
    pub fn apply_shift(&mut self, ch: char) -> char {
        if self.shift_armed && ch.is_ascii_lowercase() {
            self.shift_armed = false;
            ch.to_ascii_uppercase()
        } else {
            ch
        }
    }

    /// Record committed text for prefix extraction, inserting at the caret.
    pub fn push_typed(&mut self, text: &str) {
        let at = self.caret_bytes();
        self.typed_context.insert_str(at, text);
        self.caret += text.chars().count();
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
            self.caret = self.caret.saturating_sub(excess);
        }
        self.clamp_caret();
    }

    /// Remove the char before the caret (Backspace mirroring).
    pub fn pop_typed(&mut self) {
        if self.caret == 0 {
            return;
        }
        let at = self.caret_bytes();
        // Find the start of the char ending at `at`.
        let prev_start = self.typed_context[..at]
            .char_indices()
            .last()
            .map(|(i, _)| i);
        if let Some(start) = prev_start {
            self.typed_context.drain(start..at);
            self.caret -= 1;
        }
        self.clamp_caret();
    }

    /// Take the display buffer, resetting caret/suggestions/focus (R3 flip
    /// out of buffered mode). The stash is managed separately by the caller.
    pub fn take_typed(&mut self) -> String {
        let taken = std::mem::take(&mut self.typed_context);
        self.caret = 0;
        self.suggestions.clear();
        self.suggest_focus = None;
        taken
    }

    /// Replace the display buffer, moving the caret to the end (R3 flip back
    /// restoring the stash). Suggestions are recomputed by the caller.
    pub fn set_typed(&mut self, text: String) {
        self.typed_context = text;
        self.caret = self.typed_context.chars().count();
        self.suggestions.clear();
        self.suggest_focus = None;
        self.clamp_caret();
    }

    /// Current word prefix: text after the last space/newline before the caret.
    pub fn current_prefix(&self) -> &str {
        let at = self
            .typed_context
            .char_indices()
            .nth(self.caret)
            .map(|(i, _)| i)
            .unwrap_or(self.typed_context.len());
        let s = &self.typed_context[..at];
        let idx = s.rfind([' ', '\n']).map(|i| i + 1).unwrap_or(0);
        &s[idx..]
    }

    /// Recompute completions for the trailing prefix. Drops a stale strip
    /// focus that no longer points at a row. A pinned stash chip occupies
    /// effective index 0, shifting completions by one.
    pub fn refresh_suggestions(&mut self, predictor: &crate::predict::Predictor) {
        let prefix = self.current_prefix();
        self.suggestions = if prefix.is_empty() {
            Vec::new()
        } else {
            predictor.suggest(prefix, SUGGESTION_LIMIT)
        };
        if let Some(i) = self.suggest_focus
            && i >= self.strip_len()
        {
            self.suggest_focus = None;
        }
    }

    /// Effective strip length: pinned stash chip plus completions.
    pub fn strip_len(&self) -> usize {
        self.suggestions.len() + usize::from(self.stashed.is_some())
    }

    /// Enter the strip from the grid, mapping the grid column onto a cell.
    pub fn suggest_enter(&mut self, col: usize, row_len: usize) {
        if self.strip_len() == 0 {
            return;
        }
        let row_len = row_len.max(1);
        let idx = (col * self.strip_len() / row_len).min(self.strip_len() - 1);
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
                if idx + 1 >= self.strip_len() {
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
    /// How committed text reaches its target. Universal sessions resolve it
    /// per app (override else global default); Browser pins Immediate,
    /// Launcher pins Buffered. The keyboard view omits the buffer row in
    /// universal Immediate mode (the game is the display).
    pub delivery: OskDelivery,
    /// Lowercase exe basename the universal delivery was resolved for, if
    /// the pre-shell foreground could be identified. Drives the R3 toggle
    /// (per-app override) and the `osk.open` trace.
    pub delivery_exe: Option<String>,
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
            delivery: OskDelivery::Buffered,
            delivery_exe: None,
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
        self.delivery = OskDelivery::Buffered;
        self.delivery_exe = None;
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
/// Keys are static (non-interactive); the pad session drives state. The
/// keyboard view has no header row — buffer (omitted when universal
/// Immediate: the game is the display), suggestions with a pinned stash
/// chip, grid, then a delivery footer on universal sessions.
pub fn view(state: &DataInputState) -> Element<'static, DataInputMessage> {
    if !state.open {
        return space().into();
    }
    // Keyboard: buffer + suggestions + grid only (no header real estate).
    if state.mode == DataInputMode::Keyboard {
        let card = container(keyboard_body(state))
            .padding(12)
            .width(Fill)
            .max_width(900.0)
            .style(theme::menu_panel);
        let centered = container(card).width(Fill).center_x(Fill);
        return container(column![space().height(Fill), centered])
            .padding([0, 20])
            .width(Fill)
            .height(Fill)
            .into();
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
    // Immediate mode omits the buffer row: the game is the display, and the
    // on-card buffer would be a stale mirror. Field sessions always keep it.
    let live = universal && state.delivery == OskDelivery::Immediate;
    let mut body_col = column![].spacing(8).width(Fill);
    if !live {
        body_col = body_col.push(buffer_field(keyboard));
    }
    if keyboard.stashed.is_some() || !keyboard.suggestions.is_empty() {
        body_col = body_col.push(suggestion_row(keyboard));
    }
    body_col = body_col.push(qwerty_body(keyboard, universal));
    // Universal-only delivery footer: mode chip + R3 flip hint. This row
    // owns the toggle affordance; the grid keeps its pad badges.
    if universal {
        body_col = body_col.push(delivery_footer(state.delivery));
    }
    body_col.into()
}

/// Visible tail of the committed buffer for the text field, with the caret
/// (`|`) at the caret position. Long buffers show a 64-char window around
/// the caret so mid-buffer edits stay visible.
fn buffer_window(buffer: &str, caret: usize) -> (String, String) {
    const SHOWN: usize = 64;
    let chars: Vec<char> = buffer.chars().collect();
    let len = chars.len();
    let caret = caret.min(len);
    if len <= SHOWN {
        return (
            chars[..caret].iter().collect(),
            chars[caret..].iter().collect(),
        );
    }
    let start = (caret.saturating_sub(SHOWN / 2)).min(len - SHOWN);
    let end = start + SHOWN;
    let mut before: String = chars[start..caret].iter().collect();
    let after: String = chars[caret..end].iter().collect();
    if start > 0 {
        before = format!("…{before}");
    }
    // Trailing ellipsis is implied by the field edge; keep the window exact.
    (before, after)
}

/// Confirm key label: universal sessions copy + close + auto-paste ("OK"),
/// field sessions submit to the host ("Enter"). The universal keycap shows
/// the word; the field keycap keeps the menu icon (both keep the Options
/// binding badge).
fn enter_label(universal: bool) -> &'static str {
    if universal { "OK" } else { "Enter" }
}

fn buffer_field(keyboard: &KeyboardState) -> Element<'static, DataInputMessage> {
    if keyboard.typed_context.is_empty() {
        let content: Element<'static, DataInputMessage> = text("Type with the D-pad…")
            .size(16.0)
            .color(theme::DIM)
            .into();
        return container(content)
            .padding([10, 12])
            .width(Fill)
            .style(|_| buffer_field_style())
            .into();
    }
    let (before, after) = buffer_window(keyboard.typed_context.as_str(), keyboard.caret);
    let content: Element<'static, DataInputMessage> = row![
        text(before).size(16.0).color(theme::INK),
        text("|").size(16.0).color(theme::ACCENT),
        text(after).size(16.0).color(theme::INK),
    ]
    .spacing(2)
    .align_y(Alignment::Center)
    .into();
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
    // Normalized 12-column grid: rows 0/1 span it exactly with single-wide
    // keys; short rows are visually centered with gap spacers (focus order
    // stays flat row-major). Bottom row is Layer + wide Space + caret pair.
    const CELL: f32 = 68.0;
    const GAP: f32 = 4.0;
    fn width(cells: usize) -> Length {
        Length::Fixed(CELL * cells as f32 + GAP * (cells as f32 - 1.0).max(0.0))
    }
    let mut rows = column![].spacing(GAP).width(Fill);
    let mut flat = 0;
    for (r, key_row) in keyboard.qwerty.rows().iter().enumerate() {
        let total: usize = (0..key_row.len())
            .map(|i| keyboard.qwerty.key_span(r, i))
            .sum();
        let gap = crate::ui::data_input::qwerty::GRID_COLS.saturating_sub(total);
        let leading = gap.div_ceil(2).min(gap);
        let trailing = gap.saturating_sub(leading);
        let mut line = row![].spacing(GAP).width(Fill);
        if leading > 0 {
            line = line.push(space().width(width(leading)));
        }
        for (i, key) in key_row.iter().enumerate() {
            let focused = flat == keyboard.qwerty.focus;
            let armed_shift = matches!(key, DataInputKey::Shift) && keyboard.shift_armed;
            let label = if *key == DataInputKey::Enter {
                enter_label(universal).to_string()
            } else {
                key.label(keyboard.qwerty.layer)
            };
            // Universal Enter reads "OK" as text; the field Enter keeps the
            // menu icon (a real Enter simulation). Both keep the Options
            // binding badge.
            let icon = if *key == DataInputKey::Enter && universal {
                None
            } else {
                key.icon()
            };
            let badge = match key {
                DataInputKey::Esc => Some(KeyBadge::Face(FaceButton::Circle)),
                DataInputKey::Backspace => Some(KeyBadge::Face(FaceButton::Square)),
                DataInputKey::Shift => Some(KeyBadge::Text("L3")),
                DataInputKey::Enter => Some(KeyBadge::Options),
                DataInputKey::Layer => Some(KeyBadge::Text("L2")),
                DataInputKey::Space => Some(KeyBadge::Face(FaceButton::Triangle)),
                DataInputKey::CaretLeft => Some(KeyBadge::Text("L1")),
                DataInputKey::CaretRight => Some(KeyBadge::Text("R1")),
                _ => None,
            };
            line = line.push(keycap(
                &label,
                icon,
                focused || armed_shift,
                width(keyboard.qwerty.key_span(r, i)),
                badge,
            ));
            flat += 1;
        }
        if trailing > 0 {
            line = line.push(space().width(width(trailing)));
        }
        rows = rows.push(line);
    }
    container(rows).width(Fill).max_width(900.0).into()
}

/// Pad-button footer shared by every overlay mode: face-glyph clusters like
/// the Launcher/Home footers instead of a text-only hint string. The
/// Options button has no face glyph; it renders as a ringed "≡".
/// A pinned stash chip leads the strip at effective index 0; completions
/// follow shifted by one (see [`KeyboardState::strip_len`]).
fn suggestion_row(keyboard: &KeyboardState) -> Element<'static, DataInputMessage> {
    let mut line = row![].spacing(8).width(Fill).align_y(Alignment::Center);
    if let Some(stashed) = &keyboard.stashed {
        line = line.push(stash_cell(stashed, keyboard.suggest_focus == Some(0)));
    }
    let offset = usize::from(keyboard.stashed.is_some());
    for (idx, word) in keyboard.suggestions.iter().enumerate() {
        let focused = keyboard.suggest_focus == Some(idx + offset);
        line = line.push(suggestion_cell(word, focused));
    }
    line.into()
}

/// Parked buffered draft, kept visible while immediate. Committing it
/// re-sends the full text; typing anything else discards it.
fn stash_cell(stashed: &str, focused: bool) -> Element<'static, DataInputMessage> {
    let label = if stashed.chars().count() > 12 {
        format!("↩ {}…", stashed.chars().take(11).collect::<String>())
    } else {
        format!("↩ {stashed}")
    };
    container(text(label).size(15.0).color(if focused {
        theme::BASE_BG
    } else {
        theme::ACCENT
    }))
    .padding([10, 12])
    .width(Fill)
    .style(move |_| candidate_row_style(focused))
    .into()
}

/// Slim universal-only footer: delivery mode chip + R3 flip hint.
fn delivery_footer(delivery: OskDelivery) -> Element<'static, DataInputMessage> {
    let chip: Element<'static, DataInputMessage> =
        container(text(delivery.label()).size(12.0).color(theme::INK))
            .padding([4, 10])
            .style(|_| buffer_field_style())
            .into();
    row![
        chip,
        space().width(Fill),
        text("R3 switch input mode").size(12.0).color(theme::MUTED),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .width(Fill)
    .into()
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
    icon: Option<&'static str>,
    active: bool,
    width: impl Into<Length>,
    badge: Option<KeyBadge>,
) -> Element<'static, DataInputMessage> {
    // Static key: no on_press handler (keys are not mouse-clickable). The
    // top strip holds the pad binding badge top-right on its own row, so it
    // never overlaps the centered indicator below it. Special keys show a
    // Lucide icon as the indicator; the rest show text.
    let ink = if active { theme::BASE_BG } else { theme::INK };
    let glyph: Element<'static, DataInputMessage> = match badge {
        None => space().width(Length::Shrink).height(Length::Shrink).into(),
        Some(KeyBadge::Face(face)) => svg(svg::Handle::from_memory(face.svg().as_bytes()))
            .width(Length::Fixed(13.0))
            .height(Length::Fixed(13.0))
            .into(),
        Some(KeyBadge::Options) => svg(svg::Handle::from_memory(svg_icon::OPTIONS_SVG.as_bytes()))
            .width(Length::Fixed(14.0))
            .height(Length::Fixed(14.0))
            .into(),
        Some(KeyBadge::Text(t)) => text(t).size(11.0).color(ink).into(),
    };
    let strip = row![space().width(Fill), glyph]
        .width(Fill)
        .height(Length::Fixed(14.0))
        .align_y(Alignment::Center);
    let face: Element<'static, DataInputMessage> = match icon {
        Some(svg_data) => container(
            svg(svg::Handle::from_memory(svg_data.as_bytes()))
                .width(Length::Fixed(20.0))
                .height(Length::Fixed(20.0))
                .style(move |_theme, _status| svg::Style { color: Some(ink) }),
        )
        .width(Fill)
        .height(Fill)
        .center_x(Fill)
        .center_y(Fill)
        .into(),
        None => container(text(label.to_string()).size(15.0).color(ink))
            .width(Fill)
            .height(Fill)
            .center_x(Fill)
            .center_y(Fill)
            .into(),
    };
    button(column![strip, face].spacing(0))
        .padding([3, 10])
        .height(Length::Fixed(48.0))
        .width(width.into())
        .style(theme::chip(active))
        .into()
}

/// Pad-button badge drawn on the keycap bound to that button.
#[derive(Clone, Copy)]
enum KeyBadge {
    Face(FaceButton),
    Options,
    Text(&'static str),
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
        // Q is the initial focus; Right steps onto W.
        assert_eq!(state.keyboard.key(), DataInputKey::Char('q'));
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
        assert_eq!(state.keyboard.key(), DataInputKey::Char('@'));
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
    fn shift_arms_once_then_consumes_on_letter() {
        let mut keyboard = KeyboardState::new();
        assert!(!keyboard.shift_armed);
        keyboard.shift_armed = true;
        assert_eq!(keyboard.apply_shift('h'), 'H');
        assert!(!keyboard.shift_armed);
        // Non-letters never consume a pending shift.
        keyboard.shift_armed = true;
        assert_eq!(keyboard.apply_shift(' '), ' ');
        assert!(keyboard.shift_armed);
        keyboard.reset();
        assert!(!keyboard.shift_armed);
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
    fn buffer_window_shows_caret() {
        let (before, after) = buffer_window("", 0);
        assert_eq!((before.as_str(), after.as_str()), ("", ""));
        let (before, after) = buffer_window("hi", 1);
        assert_eq!((before.as_str(), after.as_str()), ("h", "i"));
        let long = "x".repeat(100);
        let (before, after) = buffer_window(&long, 100);
        assert_eq!(before.chars().count() + after.chars().count(), 65); // … + 64
        assert!(before.starts_with('…'));
        // Mid-buffer caret stays visible with context on both sides.
        let (before, after) = buffer_window(&long, 50);
        assert_eq!(before.chars().count() + after.chars().count(), 65);
        assert!(!before.is_empty() && !after.is_empty());
    }

    #[test]
    fn caret_edits_insert_and_delete_at_caret() {
        let mut keyboard = KeyboardState::new();
        keyboard.push_typed("ac");
        keyboard.move_caret_left();
        assert_eq!(keyboard.caret, 1);
        keyboard.push_typed("b");
        assert_eq!(keyboard.typed_context, "abc");
        assert_eq!(keyboard.caret, 2);
        keyboard.move_caret_left();
        keyboard.move_caret_left();
        keyboard.pop_typed();
        assert_eq!(keyboard.typed_context, "abc");
        assert_eq!(keyboard.caret, 0);
        keyboard.move_caret_right();
        keyboard.pop_typed();
        assert_eq!(keyboard.typed_context, "bc");
        // Prefix tracks the word before the caret.
        keyboard.reset();
        keyboard.push_typed("hel lo");
        keyboard.move_caret_left();
        keyboard.move_caret_left();
        keyboard.move_caret_left();
        assert_eq!(keyboard.current_prefix(), "hel");
    }

    #[test]
    fn enter_key_names_the_confirm_action() {
        assert_eq!(enter_label(true), "OK");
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

    #[test]
    fn take_and_set_typed_move_the_display_buffer() {
        let mut keyboard = KeyboardState::new();
        keyboard.push_typed("hi there");
        assert_eq!(keyboard.take_typed(), "hi there");
        assert_eq!(keyboard.typed_context, "");
        assert_eq!(keyboard.caret, 0);
        assert!(keyboard.suggestions.is_empty());
        assert_eq!(keyboard.suggest_focus, None);
        keyboard.set_typed("yo".to_string());
        assert_eq!(keyboard.typed_context, "yo");
        assert_eq!(keyboard.caret, 2);
    }

    #[test]
    fn stashed_chip_shifts_strip_indices() {
        let predictor = test_predictor();
        let mut keyboard = KeyboardState::new();
        keyboard.push_typed("the");
        keyboard.refresh_suggestions(&predictor);
        assert_eq!(keyboard.strip_len(), 2);
        // Park the buffer: strip now leads with the stash chip.
        keyboard.stashed = Some("hello".to_string());
        keyboard.refresh_suggestions(&predictor);
        assert_eq!(keyboard.strip_len(), 3);
        keyboard.suggest_enter(0, 10);
        assert_eq!(keyboard.suggest_focus, Some(0));
        // Right walks the stash then the completions.
        assert!(keyboard.suggest_move(Dir::Right));
        assert_eq!(keyboard.suggest_focus, Some(1));
        assert!(keyboard.suggest_move(Dir::Right));
        assert_eq!(keyboard.suggest_focus, Some(2));
        assert!(!keyboard.suggest_move(Dir::Right));
        // Dropping the stash re-seats a stale focus.
        keyboard.stashed = None;
        keyboard.refresh_suggestions(&predictor);
        assert_eq!(keyboard.suggest_focus, None);
    }

    #[test]
    fn close_clears_delivery_and_stash() {
        let mut state = DataInputState::new();
        state.open("System input", Some(DataInputMethod::Keyboard));
        state.delivery = OskDelivery::Immediate;
        state.delivery_exe = Some("game.exe".to_string());
        state.keyboard.stashed = Some("parked".to_string());
        state.close();
        assert_eq!(state.delivery, OskDelivery::Buffered);
        assert_eq!(state.delivery_exe, None);
        assert_eq!(state.keyboard.stashed, None);
    }

    #[test]
    fn immediate_universal_view_omits_nothing_it_cannot_compose() {
        // Universal Immediate drops the buffer row and shows the mode chip;
        // stash or not, the card must still compose.
        let mut state = DataInputState::new();
        state.open("System input", Some(DataInputMethod::Keyboard));
        state.delivery = OskDelivery::Immediate;
        let _ = view(&state);
        state.keyboard.stashed = Some("hello".to_string());
        let _ = view(&state);
        state.delivery = OskDelivery::Buffered;
        let _ = view(&state);
    }
}
