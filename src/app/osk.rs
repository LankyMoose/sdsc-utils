//! System OSK session: window/state management and semantic output dispatch.
//!
//! The OSK emits semantic output only. Text routing and close policy are
//! delegated to an [`OskSession`] provided by the consumer at open time; the OSK
//! and shell orchestration do not know which consumer owns the session.

#[cfg(debug_assertions)]
use crate::domain::pad::PadSample;
use crate::domain::pad::{NavAction, OskInputSlot, PadAction, PadButton, PadButtonAction};
use crate::platform::ui_sound::UiSoundKind;
use crate::ui::osk::qwerty::OskKey;
use crate::ui::osk::{Dir, OskMessage, OskState, Output};
use iced::{Point, Size, Task, window};
use std::sync::Arc;

use super::{App, Message};

/// Consumer-provided text session. OSK emits semantic output; the session applies
/// it. Implementations live with the consumer, not in the OSK.
pub(crate) trait OskSession {
    fn label(&self) -> &'static str;
    /// Input-method context: field kind plus STT hotwords. Defaults to a
    /// plain text field with no hotwords; sessions with richer context
    /// (URL bar history, game titles) override this.
    fn context(&self) -> OskContext {
        OskContext::plain()
    }
    fn insert_text(&mut self, app: &mut App, text: &str) -> Task<Message>;
    fn backspace(&mut self, app: &mut App) -> Task<Message>;
    fn enter(&mut self, app: &mut App) -> Task<Message>;
    /// Close side effects/policy. Called after OSK state is cleared, before the
    /// overlay window is hidden. Return a task chained after hide.
    fn on_close(&mut self, app: &mut App, reason: &str) -> Task<Message> {
        let _ = (app, reason);
        Task::none()
    }
    /// Escape-key close reason. URL editing uses cancel semantics.
    fn keyboard_close_reason(&self, _app: &App, _escape: bool) -> &'static str {
        "keyboard"
    }
}

/// Input-method context supplied when the OSK opens. Carries the field kind
/// for future per-kind behavior plus STT hotwords (contextual bias phrases
/// like history domains or game titles). Hotwords are advisory only: the
/// backend degrades to plain recognition when the list is empty.
#[derive(Debug, Clone, Default)]
pub(crate) struct OskContext {
    pub kind: OskFieldKind,
    pub hotwords: Vec<String>,
}

impl OskContext {
    pub fn plain() -> Self {
        Self::default()
    }
}

/// What kind of text the host field expects. Drives future per-kind OSK
/// behavior; today it is recorded on open and traced for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum OskFieldKind {
    #[default]
    Text,
    Url,
}

impl OskFieldKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Url => "url",
        }
    }
}

/// System-owned OSK session. `state` is pure UI state; the overlay widget owns
/// analog polling via the shared slot. Consumer behavior is delegated through
/// `session`.
pub struct SystemOsk {
    pub window: Option<window::Id>,
    pub state: OskState,
    session: Option<Box<dyn OskSession>>,
    pub pending_show: bool,
    pub cover: Option<crate::ui::layout::MonitorCover>,
    pub slot: Arc<OskInputSlot>,
    /// Incremented on open/close so the pull-model widget drops arming and
    /// latch state even if its hidden window missed the transition redraw.
    pub nav_epoch: u64,
    /// Active dictation worker handle. Dropping/stopping it ends recognition.
    pub speech: Option<crate::speech::SpeechHandle>,
    /// Offline completion lexicon for the suggestion strip. No mic, no model.
    pub predictor: crate::predict::Predictor,
    /// Input-method context of the open session (field kind + STT hotwords).
    pub context: OskContext,
}

impl SystemOsk {
    pub fn new(slot: Arc<OskInputSlot>) -> Self {
        Self {
            window: None,
            state: OskState::new(),
            session: None,
            pending_show: false,
            cover: None,
            slot,
            nav_epoch: 0,
            speech: None,
            predictor: crate::predict::Predictor::new(),
            context: OskContext::plain(),
        }
    }
}

impl App {
    /// Open the system keyboard for a text session. The session owns routing and
    /// close policy; OSK only renders and emits semantic output.
    pub(crate) fn request_osk_open(&mut self, session: Box<dyn OskSession>) -> Task<Message> {
        let label = session.label();
        // Library words change with scans, edits, and launches; refresh the
        // predictor overlay on every open so completions track the catalog.
        self.refresh_predict_overlay();
        self.osk.context = session.context();
        // Warm the recognizer pool while the user types; the first
        // dictation then starts without the full model-load cost.
        crate::speech::prewarm_current_model();
        if self.osk.state.open {
            if self.osk.state.host_label != label {
                let _ = self.stop_osk_dictation("target_change");
                self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
            }
            self.osk.state.host_label = label;
            self.osk.session = Some(session);
            return self.show_osk_window();
        }
        self.osk.state.open(label);
        self.osk.session = Some(session);
        self.osk.nav_epoch = self.osk.nav_epoch.wrapping_add(1);
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.open")
            .field("target", label)
            .field("mode", "qwerty")
            .field("kind", self.osk.context.kind.as_str())
            .field("hotwords", self.osk.context.hotwords.len() as i64)
            .emit();
        if self.osk.window.is_some() {
            return self.show_osk_window();
        }
        let cover =
            crate::ui::layout::primary_monitor_cover().unwrap_or(crate::ui::layout::MonitorCover {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            });
        self.osk.cover = Some(cover);
        self.osk.pending_show = true;
        let width = 1120.0_f32.min((cover.width - 40.0).max(320.0));
        let height = 400.0_f32.min((cover.height - 40.0).max(240.0));
        let x = cover.x + (cover.width - width) * 0.5;
        let y = cover.y + cover.height - height - 24.0;
        let (id, open) = window::open(window::Settings {
            size: Size::new(width, height),
            position: window::Position::Specific(Point::new(x, y)),
            // Hidden until the no-activate/topmost style is applied, so the
            // overlay never steals focus from the Browser/app underneath.
            visible: false,
            transparent: crate::ui::chrome::transparent_windows(),
            resizable: false,
            decorations: false,
            level: window::Level::AlwaysOnTop,
            exit_on_close_request: true,
            platform_specific: crate::ui::layout::overlay_platform_specific(),
            ..window::Settings::default()
        });
        self.osk.window = Some(id);
        open.map(Message::OskOpened)
    }

    pub(crate) fn on_osk_opened(&mut self, id: window::Id) -> Task<Message> {
        if self.osk.window != Some(id) {
            return Task::none();
        }
        self.osk.pending_show = false;
        crate::controller::hid::diag::diag_info("ui-diag: osk window open");
        crate::ui::layout::disable_window_transitions(id)
            .chain(crate::ui::layout::show_overlay_without_activate(id))
            .chain(window::set_level(id, window::Level::AlwaysOnTop))
            .chain(crate::ui::layout::invalidate_window(id))
    }

    fn show_osk_window(&mut self) -> Task<Message> {
        let Some(id) = self.osk.window else {
            return Task::none();
        };
        if self.osk.pending_show {
            return Task::none();
        }
        window::set_level(id, window::Level::AlwaysOnTop)
            .chain(crate::ui::layout::show_overlay_without_activate(id))
            .chain(crate::ui::layout::invalidate_window(id))
    }

    pub(crate) fn close_osk(&mut self, reason: &'static str) -> Task<Message> {
        if !self.osk.state.open {
            return Task::none();
        }
        let target = self.osk.state.host_label;
        let _ = self.stop_osk_dictation("osk_close");
        self.osk.state.close();
        self.osk.context = OskContext::plain();
        self.osk.nav_epoch = self.osk.nav_epoch.wrapping_add(1);
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.close")
            .field("reason", reason)
            .field("target", target)
            .emit();
        let post_hide = self
            .osk
            .session
            .take()
            .map(|mut session| session.on_close(self, reason))
            .unwrap_or_else(Task::none);
        let Some(id) = self.osk.window else {
            return post_hide;
        };
        // Hide, don't destroy: the overlay stays warm for the next text field,
        // and keyboard focus never left the host app in the first place.
        // Must use the raw hide: the OSK was shown with SW_SHOWNOACTIVATE, so
        // winit thinks it is already hidden and `set_mode(Hidden)` no-ops.
        let hide = crate::ui::layout::hide_overlay_without_activate(id);
        hide.chain(post_hide)
    }

    pub(crate) fn on_osk_window_closed(&mut self, id: window::Id) -> Task<Message> {
        if self.osk.window == Some(id) {
            let _ = self.stop_osk_dictation("window_closed");
            self.osk.window = None;
            self.osk.pending_show = false;
            self.osk.session = None;
            self.osk.state.close();
            self.osk.context = OskContext::plain();
            self.osk.nav_epoch = self.osk.nav_epoch.wrapping_add(1);
        }
        Task::none()
    }

    /// Debug-only: capture the OSK overlay window exactly as rendered. The
    /// screenshot carries the window alpha, so QA can prove both halves exist
    /// instead of trusting behavioural state alone.
    #[cfg(debug_assertions)]
    pub(crate) fn capture_osk_window(&mut self) -> Task<Message> {
        let Some(win) = self.osk.window else {
            return Task::none();
        };
        iced::window::screenshot(win).map(Message::OskShot)
    }

    /// Debug-only: persist an OSK overlay shot to the replay sandbox's
    /// `shots/` directory and log its size for QA.
    #[cfg(debug_assertions)]
    pub(crate) fn save_osk_shot(&mut self, shot: iced::window::Screenshot) -> Task<Message> {
        let (w, h) = (shot.size.width, shot.size.height);
        let scale = shot.scale_factor;
        let rgba = shot.rgba.to_vec();
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        Task::perform(
            super::spawn_blocking(move || {
                let dir = crate::persist::paths::data_dir().join("shots");
                if let Err(err) = std::fs::create_dir_all(&dir) {
                    crate::platform::app_log::warn(format!(
                        "osk-shot skipped: cannot create {dir:?}: {err}"
                    ));
                    return;
                }
                let path = dir.join(format!("osk-shot-{ms}.png"));
                match image::save_buffer(&path, &rgba, w, h, image::ColorType::Rgba8) {
                    Ok(()) => crate::platform::app_log::info(format!(
                        "osk-shot saved path={} size={w}x{h} scale={scale}",
                        path.display()
                    )),
                    Err(err) => crate::platform::app_log::warn(format!(
                        "osk-shot failed path={}: {err}",
                        path.display()
                    )),
                }
            }),
            |_| Message::ReplayCaptureDone,
        )
    }

    /// Keyboard while OSK is open: close first, consume Escape, then hand the
    /// event to the focused host/app normally. Session owns close/handoff policy.
    pub(crate) fn on_osk_key(
        &mut self,
        id: window::Id,
        raw: crate::browser::keys::RawKey,
    ) -> Task<Message> {
        let escape = matches!(
            raw.key,
            iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)
        );
        let reason = self
            .osk
            .session
            .as_ref()
            .map(|session| session.keyboard_close_reason(self, escape))
            .unwrap_or("keyboard");
        let close = self.close_osk(reason);
        if escape {
            return close;
        }
        close.chain(self.on_shell_raw_key(id, raw))
    }

    /// Discrete move from the pull-model OSK surface.
    pub(crate) fn on_osk_message(&mut self, message: OskMessage) -> Task<Message> {
        let OskMessage::Move { pad, direction } = message;
        let previous_haptic = self.haptic_pad_serial.take();
        let Some(direction) = nav_dir(direction) else {
            self.haptic_pad_serial = previous_haptic;
            return Task::none();
        };
        self.set_haptic_pad_from_id(Some(&pad));
        if self.osk.state.view_mode == crate::ui::osk::OskViewMode::SttCandidates {
            self.move_stt_selection(direction);
            self.play_ui_cue(UiSoundKind::Nav);
        } else if self.osk.state.suggest_focus.is_some() {
            if self.osk.state.suggest_move(direction) {
                self.play_ui_cue(UiSoundKind::Nav);
            }
        } else if direction == Dir::Up && !self.osk.state.suggestions.is_empty() {
            let (row, col) = self.osk.state.qwerty.focus_pos();
            if row == 0 {
                let row_len = self.osk.state.qwerty.rows()[0].len();
                self.osk.state.suggest_enter(col, row_len);
                self.play_ui_cue(UiSoundKind::Nav);
            } else {
                self.osk.state.move_focus(direction);
                self.play_ui_cue(UiSoundKind::Nav);
            }
        } else {
            self.osk.state.move_focus(direction);
            self.play_ui_cue(UiSoundKind::Nav);
        }
        self.haptic_pad_serial = previous_haptic;
        Task::none()
    }

    /// Source-side taps while the OSK owns the pad. Analog movement is handled
    /// by the pull-model surface; taps publish immediately on the edge stream.
    pub(crate) fn on_osk_tap_actions(&mut self, tap_actions: &[PadAction]) -> Task<Message> {
        let Some(action) = tap_actions
            .iter()
            .find(|action| action.action == PadButtonAction::Tap)
        else {
            return Task::none();
        };
        let previous_haptic = self.haptic_pad_serial.take();
        self.set_haptic_pad_from_id(Some(&action.pad));
        self.play_ui_cue(UiSoundKind::Action);

        if self.osk.state.view_mode == crate::ui::osk::OskViewMode::SttCandidates {
            let task = match action.button {
                PadButton::Cross => self.confirm_stt_selection(),
                PadButton::Circle => self.cancel_stt_layer("pad_cancel"),
                _ => Task::none(),
            };
            self.haptic_pad_serial = previous_haptic;
            return task;
        }

        let mut outputs: Vec<Output> = Vec::new();
        let mut close = false;
        let mut task = Task::none();
        match action.button {
            PadButton::Cross => match self.commit_suggestion_if_focused() {
                Some(commit) => task = task.chain(commit),
                None => match self.osk.state.key() {
                    OskKey::Char(ch) => outputs.push(Output::Text(ch)),
                    OskKey::Space => outputs.push(Output::Space),
                    OskKey::Backspace => outputs.push(Output::Backspace),
                    OskKey::Enter => outputs.push(Output::Enter),
                    OskKey::Layer => self.osk.state.toggle_layer(),
                    OskKey::Mic => task = task.chain(self.toggle_osk_dictation()),
                    OskKey::Close => close = true,
                },
            },
            PadButton::Triangle => outputs.push(Output::Backspace),
            PadButton::Square => self.osk.state.toggle_layer(),
            PadButton::Options => outputs.push(Output::Enter),
            PadButton::Circle => close = true,
            _ => {}
        }
        for output in outputs {
            task = task.chain(self.apply_osk_output(output));
        }
        if close {
            task = task.chain(self.close_osk("pad"));
        }
        self.haptic_pad_serial = previous_haptic;
        task
    }

    /// Commit the focused suggestion's remainder, if the strip owns focus.
    /// Returns None when the grid owns focus (normal key path applies).
    fn commit_suggestion_if_focused(&mut self) -> Option<Task<Message>> {
        let idx = self.osk.state.suggest_focus?;
        let word = self.osk.state.suggestions.get(idx).cloned()?;
        let prefix = self.osk.state.current_prefix().to_lowercase();
        let suffix = word
            .strip_prefix(prefix.as_str())
            .unwrap_or(word.as_str())
            .to_string();
        if suffix.is_empty() {
            return None;
        }
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.predict.commit")
            .field("index", idx as i64)
            .field("len", suffix.chars().count() as i64)
            .emit();
        Some(self.apply_osk_text(&suffix))
    }

    fn apply_osk_output(&mut self, output: Output) -> Task<Message> {
        match output {
            Output::Text(ch) => self.apply_osk_text(&ch.to_string()),
            Output::Space => self.apply_osk_text(" "),
            Output::Backspace => self.apply_osk_backspace(),
            Output::Enter => self.apply_osk_enter(),
        }
    }

    fn apply_osk_text(&mut self, text: &str) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.text")
            .field("target", self.osk.state.host_label)
            .field("text", text)
            .emit();
        let Some(mut session) = self.osk.session.take() else {
            return Task::none();
        };
        let task = session.insert_text(self, text);
        self.osk.session = Some(session);
        self.osk.state.push_typed(text);
        self.refresh_suggestions();
        task
    }

    fn apply_osk_backspace(&mut self) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.backspace")
            .field("target", self.osk.state.host_label)
            .emit();
        let Some(mut session) = self.osk.session.take() else {
            return Task::none();
        };
        let task = session.backspace(self);
        self.osk.session = Some(session);
        self.osk.state.pop_typed();
        self.refresh_suggestions();
        task
    }

    /// Recompute strip completions from the tracked context. Emits a trace
    /// event only when suggestions exist, to keep the lane quiet.
    fn refresh_suggestions(&mut self) {
        self.osk.state.refresh_suggestions(&self.osk.predictor);
        let count = self.osk.state.suggestions.len();
        if count > 0 {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "osk.predict.suggest",
            )
            .field("count", count as i64)
            .emit();
        }
    }

    fn apply_osk_enter(&mut self) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.enter")
            .field("target", self.osk.state.host_label)
            .emit();
        let Some(mut session) = self.osk.session.take() else {
            return Task::none();
        };
        let task = session.enter(self);
        self.osk.session = Some(session);
        task
    }

    /// Debug replay: directional pad press. Routes the manual-shortcut form,
    /// else the Browser cursor stepper (one complete press/release).
    #[cfg(debug_assertions)]
    pub(crate) fn replay_pad_dir(&mut self, action: NavAction) -> Task<Message> {
        if self.osk.state.open {
            return self.replay_osk_dir(action);
        }
        if self.launcher_modal_owns_text_input() {
            return self.on_manual_add_pad_action(action);
        }
        if self.home_visible || !self.browser_visible {
            return Task::none();
        }
        let (up, down, left, right) = match action {
            NavAction::Up => (true, false, false, false),
            NavAction::Down => (false, true, false, false),
            NavAction::Left => (false, false, true, false),
            NavAction::Right => (false, false, false, true),
            _ => return Task::none(),
        };
        let pad = crate::domain::pad::PadId("replay".into());
        let press = crate::ui::launcher::input::NavReading {
            id: pad.clone(),
            sample: PadSample {
                dpad_up: up,
                dpad_down: down,
                dpad_left: left,
                dpad_right: right,
                ..PadSample::default()
            },
            source: "replay",
        };
        let release = crate::ui::launcher::input::NavReading {
            id: pad,
            sample: PadSample::default(),
            source: "replay",
        };
        // Two real owner ticks: the press fires the jump, the release resets
        // the stepper so the next synthetic press is a fresh First phase.
        let jump = self.on_browser_pad(&[press], &[]);
        let reset = self.on_browser_pad(&[release], &[]);
        jump.chain(reset)
    }

    /// Debug replay: one D-pad press/release through the pull-model OSK slot.
    /// A neutral frame first arms the nav bank, then the press moves focus and
    /// the release resets the stepper for the next step.
    #[cfg(debug_assertions)]
    fn replay_osk_dir(&mut self, action: NavAction) -> Task<Message> {
        if !self.osk.state.open {
            return Task::none();
        }
        let (up, down, left, right) = match action {
            NavAction::Up => (true, false, false, false),
            NavAction::Down => (false, true, false, false),
            NavAction::Left => (false, false, true, false),
            NavAction::Right => (false, false, false, true),
            _ => return Task::none(),
        };
        let pad = crate::domain::pad::PadId("replay".into());
        let neutral = crate::ui::launcher::input::NavReading {
            id: pad.clone(),
            sample: PadSample::default(),
            source: "replay",
        };
        let press = crate::ui::launcher::input::NavReading {
            id: pad.clone(),
            sample: PadSample {
                dpad_up: up,
                dpad_down: down,
                dpad_left: left,
                dpad_right: right,
                ..PadSample::default()
            },
            source: "replay",
        };
        let release = crate::ui::launcher::input::NavReading {
            id: pad,
            sample: PadSample::default(),
            source: "replay",
        };
        self.osk.slot.push_replay(vec![neutral]);
        self.osk.slot.push_replay(vec![press]);
        self.osk.slot.push_replay(vec![release]);
        self.osk
            .window
            .map(crate::ui::layout::invalidate_window)
            .unwrap_or_else(Task::none)
    }

    /// Debug replay: inject one source-side tap through the live owner (OSK
    /// first, then Browser). Used to exercise the Cross-opens-OSK policy.
    #[cfg(debug_assertions)]
    pub(crate) fn replay_pad_tap(&mut self, button: PadButton) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "replay.pad_tap")
            .field("button", format!("{button:?}"))
            .emit();
        if self.osk.state.open {
            let pad = crate::domain::pad::PadId("replay".into());
            let action = PadAction {
                pad,
                button,
                action: PadButtonAction::Tap,
            };
            return self.on_osk_tap_actions(&[action]);
        }
        if self.launcher_modal_owns_text_input() {
            let action = match button {
                PadButton::Cross => Some(NavAction::Confirm),
                PadButton::Circle => Some(NavAction::Cancel),
                _ => None,
            };
            if let Some(action) = action {
                return self.on_manual_add_pad_action(action);
            }
        }
        let pad = crate::domain::pad::PadId("replay".into());
        let reading = crate::ui::launcher::input::NavReading {
            id: pad.clone(),
            sample: crate::domain::pad::PadSample::default(),
            source: "replay",
        };
        let action = PadAction {
            pad,
            button,
            action: PadButtonAction::Tap,
        };
        if self.browser_visible {
            return self.on_browser_pad(&[reading], &[action]);
        }
        Task::none()
    }

    fn move_stt_selection(&mut self, direction: Dir) {
        use crate::ui::osk::SttPhase;
        let stt = &mut self.osk.state.stt;
        let count = match stt.phase {
            SttPhase::Reviewing => stt.candidates.len(),
            SttPhase::NoSpeech | SttPhase::Error(_) => 2, // Retry / Back
            SttPhase::Loading | SttPhase::Listening => 0,
        };
        if count == 0 {
            return;
        }
        match direction {
            Dir::Up => {
                stt.selected = stt.selected.saturating_sub(1);
            }
            Dir::Down => {
                if stt.selected + 1 < count {
                    stt.selected += 1;
                }
            }
            Dir::Left | Dir::Right => {}
        }
    }

    fn confirm_stt_selection(&mut self) -> Task<Message> {
        use crate::ui::osk::SttPhase;
        match self.osk.state.stt.phase.clone() {
            SttPhase::Reviewing => {
                let idx = self.osk.state.stt.selected;
                let Some(candidate) = self.osk.state.stt.candidates.get(idx).cloned() else {
                    return Task::none();
                };
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.stt.commit",
                )
                .field("index", idx as i64)
                .field("len", candidate.text.chars().count() as i64)
                .emit();
                let _ = self.stop_osk_dictation("commit");
                self.osk.state.exit_stt_layer();
                self.apply_osk_text(&candidate.text)
            }
            SttPhase::NoSpeech | SttPhase::Error(_) => {
                // 0 = Retry, 1 = Back
                if self.osk.state.stt.selected == 0 {
                    crate::platform::trace::event(
                        crate::platform::trace::Lane::Platform,
                        "osk.stt.retry",
                    )
                    .emit();
                    let _ = self.stop_osk_dictation("retry");
                    return self.start_osk_dictation_one_shot();
                }
                self.cancel_stt_layer("back")
            }
            SttPhase::Loading | SttPhase::Listening => Task::none(),
        }
    }

    fn cancel_stt_layer(&mut self, reason: &str) -> Task<Message> {
        if self.osk.state.view_mode != crate::ui::osk::OskViewMode::SttCandidates {
            return Task::none();
        }
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.stt.cancel")
            .field("reason", reason)
            .emit();
        let _ = self.stop_osk_dictation(reason);
        self.osk.state.exit_stt_layer();
        Task::none()
    }

    pub(crate) fn toggle_osk_dictation(&mut self) -> Task<Message> {
        if self.osk.state.view_mode == crate::ui::osk::OskViewMode::SttCandidates {
            // One-shot flow: STT layer is already active; ignore Mic toggle.
            return Task::none();
        }
        self.start_osk_dictation_one_shot()
    }

    fn start_osk_dictation_one_shot(&mut self) -> Task<Message> {
        if !self.osk.state.open {
            return Task::none();
        }
        let _ = self.stop_osk_dictation("restart");
        self.osk.state.enter_stt_layer();
        // Real capture starts when backend emits Started; until then show Loading.
        self.osk.state.stt.phase = crate::ui::osk::SttPhase::Loading;
        self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "osk.stt.enter_layer",
        )
        .field("target", self.osk.state.host_label)
        .emit();

        let hotwords = self.osk.context.hotwords.clone();
        let (handle, stream) = crate::speech::start(&hotwords);
        self.osk.speech = Some(handle);
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "osk.dictation.start",
        )
        .field("target", self.osk.state.host_label)
        .field("hotwords", hotwords.len() as i64)
        .emit();
        Task::run(stream, Message::OskSpeech)
    }

    fn stop_osk_dictation(&mut self, reason: &str) -> Task<Message> {
        let was_active = self.osk.speech.is_some()
            || matches!(
                self.osk.state.dictation,
                crate::ui::osk::DictationStatus::Listening
                    | crate::ui::osk::DictationStatus::Processing
            );
        if let Some(handle) = self.osk.speech.take() {
            handle.stop();
        }
        if was_active {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "osk.dictation.stop",
            )
            .field("reason", reason)
            .field("target", self.osk.state.host_label)
            .emit();
        }
        if self.osk.state.open {
            self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
            self.osk.state.dictation_hypothesis.clear();
            self.osk.state.dictation_level = 0.0;
        }
        Task::none()
    }

    pub(crate) fn on_osk_speech(&mut self, event: crate::speech::SpeechEvent) -> Task<Message> {
        use crate::speech::SpeechEvent;
        use crate::ui::osk::{OskViewMode, SttPhase};
        if !self.osk.state.open {
            // OSK closed; ignore late events and ensure worker is gone.
            if matches!(event, SpeechEvent::Stopped | SpeechEvent::Error(_)) {
                self.osk.speech = None;
            }
            return Task::none();
        }
        match event {
            SpeechEvent::Loading(message) => {
                if self.osk.state.view_mode == OskViewMode::SttCandidates {
                    self.osk.state.stt.phase = SttPhase::Loading;
                    self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
                    self.osk.state.dictation_hypothesis.clear();
                    self.osk.state.dictation_level = 0.0;
                }
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.loading",
                )
                .field("message", message.as_str())
                .emit();
                Task::none()
            }
            SpeechEvent::Started => {
                self.osk.state.dictation = crate::ui::osk::DictationStatus::Listening;
                self.osk.state.dictation_hypothesis.clear();
                self.osk.state.dictation_level = 0.0;
                if self.osk.state.view_mode == OskViewMode::SttCandidates {
                    self.osk.state.stt.phase = SttPhase::Listening;
                }
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.started",
                )
                .field("target", self.osk.state.host_label)
                .emit();
                Task::none()
            }
            SpeechEvent::Hypothesis(text) => {
                self.osk.state.dictation = crate::ui::osk::DictationStatus::Listening;
                self.osk.state.dictation_hypothesis = text.clone();
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.hypothesis",
                )
                .field("len", text.chars().count() as i64)
                .emit();
                Task::none()
            }
            SpeechEvent::Result(text) => {
                let candidates = if text.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![crate::speech::SpeechCandidate {
                        text,
                        confidence: None,
                    }]
                };
                self.on_osk_speech_candidates(candidates)
            }
            SpeechEvent::ResultCandidates(candidates) => self.on_osk_speech_candidates(candidates),
            SpeechEvent::Level(level) => {
                self.osk.state.dictation_level = level.clamp(0.0, 1.0);
                Task::none()
            }
            SpeechEvent::Error(err) => {
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.error",
                )
                .field("error", err.as_str())
                .emit();
                self.osk.speech = None;
                self.osk.state.dictation_hypothesis.clear();
                self.osk.state.dictation_level = 0.0;
                if self.osk.state.view_mode == OskViewMode::SttCandidates {
                    self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
                    self.osk.state.stt.phase = SttPhase::Error(err);
                    self.osk.state.stt.candidates.clear();
                    self.osk.state.stt.selected = 0;
                } else {
                    self.osk.state.dictation = crate::ui::osk::DictationStatus::Error(err);
                }
                Task::none()
            }
            SpeechEvent::Stopped => {
                self.osk.speech = None;
                self.osk.state.dictation_hypothesis.clear();
                self.osk.state.dictation_level = 0.0;
                if self.osk.state.view_mode == OskViewMode::SttCandidates
                    && matches!(
                        self.osk.state.stt.phase,
                        SttPhase::Loading | SttPhase::Listening
                    )
                {
                    self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
                    self.osk.state.stt.phase = SttPhase::NoSpeech;
                    self.osk.state.stt.candidates.clear();
                    self.osk.state.stt.selected = 0;
                } else if matches!(
                    self.osk.state.dictation,
                    crate::ui::osk::DictationStatus::Listening
                        | crate::ui::osk::DictationStatus::Processing
                ) {
                    self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
                }
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.stopped",
                )
                .field("target", self.osk.state.host_label)
                .emit();
                Task::none()
            }
        }
    }

    fn on_osk_speech_candidates(
        &mut self,
        candidates: Vec<crate::speech::SpeechCandidate>,
    ) -> Task<Message> {
        use crate::ui::osk::{OskViewMode, SttPhase};
        let candidates: Vec<crate::speech::SpeechCandidate> = candidates
            .into_iter()
            .filter(|c| !c.text.trim().is_empty())
            .collect();
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.stt.candidates")
            .field("count", candidates.len() as i64)
            .emit();

        // One-shot: stop active capture once we have a final result to review.
        let _ = self.stop_osk_dictation("result");

        if self.osk.state.view_mode != OskViewMode::SttCandidates {
            // If a final result arrives while OSK is open (e.g. replay/manual
            // injection), enter the STT layer to present it for explicit choice.
            if candidates.is_empty() {
                return Task::none();
            }
            self.osk.state.enter_stt_layer();
            self.osk.state.dictation = crate::ui::osk::DictationStatus::Idle;
        }

        if candidates.is_empty() {
            self.osk.state.stt.phase = SttPhase::NoSpeech;
            self.osk.state.stt.candidates.clear();
            self.osk.state.stt.selected = 0;
        } else {
            self.osk.state.stt.phase = SttPhase::Reviewing;
            self.osk.state.stt.candidates = candidates;
            self.osk.state.stt.selected = 0;
        }
        self.osk.state.dictation_hypothesis.clear();
        self.osk.state.dictation_level = 0.0;
        Task::none()
    }
}

/// Map a shared nav action to an OSK direction.
fn nav_dir(action: NavAction) -> Option<Dir> {
    match action {
        NavAction::Up => Some(Dir::Up),
        NavAction::Down => Some(Dir::Down),
        NavAction::Left => Some(Dir::Left),
        NavAction::Right => Some(Dir::Right),
        _ => None,
    }
}
