//! System data-input session: dictation-only window/state management.
//!
//! Data input runs one flow — one-shot STT dictation with explicit candidate
//! review. There is no controller keyboard, no chooser, and no per-app
//! delivery: every session commits through
//! [`DataInputSession::commit_candidate`], the overlay always shows
//! no-activate over the host app, and universal (Home) commits copy to the
//! clipboard for focus-restore auto-paste. Field sessions (Browser page)
//! insert the candidate into the live host instead.
//!
//! Trace note: `osk.*` event names are wire-stable (speech QA scripts assert
//! them). New events use the `data_input.*` prefix.

#[cfg(debug_assertions)]
use crate::domain::pad::PadSample;
use crate::domain::pad::{DataInputSlot, NavAction, PadAction, PadButton, PadButtonAction};
use crate::platform::ui_sound::UiSoundKind;
use crate::ui::data_input::{DataInputMessage, DataInputState, DictationPhase, Dir};
use iced::{Point, Size, Task, window};
use std::sync::Arc;

use super::{App, Message};

/// Consumer-provided dictation session. Data input owns the overlay and the
/// STT flow; the session applies the committed candidate. Implementations
/// live with the consumer, not here.
pub(crate) trait DataInputSession {
    fn label(&self) -> &'static str;
    /// Input-method context: field kind plus STT hotwords. Defaults to a
    /// plain text field with no hotwords; sessions with richer context
    /// (URL bar history) override this.
    fn context(&self) -> DataInputContext {
        DataInputContext::plain()
    }
    /// Final dictation result. Field sessions insert it into the live host;
    /// the universal session copies it to the clipboard for auto-paste.
    fn commit_candidate(&mut self, app: &mut App, text: &str) -> Task<Message>;
    /// Close side effects/policy. Called after overlay state is cleared, before
    /// the overlay window is hidden. Return a task chained after hide.
    fn on_close(&mut self, app: &mut App, reason: &str) -> Task<Message> {
        let _ = (app, reason);
        Task::none()
    }
}

/// Input-method context supplied when data input opens. Carries the field kind
/// for future per-kind behavior plus STT hotwords (contextual bias phrases
/// like history domains). Hotwords are advisory only: the backend degrades to
/// plain recognition when the list is empty.
#[derive(Debug, Clone, Default)]
pub(crate) struct DataInputContext {
    pub kind: DataInputKind,
    pub hotwords: Vec<String>,
}

impl DataInputContext {
    pub fn plain() -> Self {
        Self::default()
    }
}

/// What kind of text the host field expects. Drives future per-kind behavior;
/// today it is recorded on open and traced for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DataInputKind {
    #[default]
    Text,
}

impl DataInputKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
        }
    }
}

/// Universal session for Home dictation: no in-app field exists, so the
/// committed candidate is copied to the clipboard for pasting into whichever
/// app (usually a game) holds focus. The overlay never activates, so focus
/// never leaves that app.
pub(crate) struct UniversalDataInputSession {
    // Retained for the keyboard branch's return; dictation-only main leaves
    // it untouched (commit goes straight to the clipboard).
    #[allow(dead_code)]
    draft: String,
}

impl UniversalDataInputSession {
    pub(crate) fn new() -> Self {
        Self {
            draft: String::new(),
        }
    }
}

impl DataInputSession for UniversalDataInputSession {
    fn label(&self) -> &'static str {
        crate::ui::data_input::LABEL_UNIVERSAL
    }

    fn commit_candidate(&mut self, app: &mut App, text: &str) -> Task<Message> {
        copy_universal_draft(app, text.to_string())
    }
}

/// Copy a universal result to the clipboard and buffer it for focus restore +
/// auto-paste. The overlay dismisses on commit; `Message::UniversalPaste`
/// (150 ms later) restores the pre-shell app and sends Ctrl+V. The clipboard
/// always carries the text, so a failed restore still allows manual paste.
fn copy_universal_draft(app: &mut App, text: String) -> Task<Message> {
    if text.trim().is_empty() {
        return Task::none();
    }
    match crate::platform::clipboard::copy_text(&text) {
        Ok(()) => {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "data_input.universal.copy",
            )
            .field("len", text.chars().count() as i64)
            .emit();
            crate::platform::app_log::info(format!(
                "data_input universal buffered len={} (paste on focus restore)",
                text.chars().count()
            ));
            app.universal_return = Some(super::UniversalReturn {
                hwnd: app.pre_shell_foreground,
                text,
            });
        }
        Err(err) => {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "data_input.universal.copy_error",
            )
            .field("error", err.clone())
            .emit();
            crate::platform::app_log::warn(format!("data_input universal copy failed: {err}"));
        }
    }
    let _ = app;
    Task::none()
}

/// System-owned data-input session. `state` is pure UI state; the overlay
/// widget owns analog polling via the shared slot. Consumer behavior is
/// delegated through `session`.
pub struct SystemDataInput {
    pub window: Option<window::Id>,
    pub state: DataInputState,
    session: Option<Box<dyn DataInputSession>>,
    pub pending_show: bool,
    pub cover: Option<crate::ui::layout::MonitorCover>,
    pub slot: Arc<DataInputSlot>,
    /// Incremented on open/close so the pull-model widget drops arming and
    /// latch state even if its hidden window missed the transition redraw.
    pub nav_epoch: u64,
    /// Active dictation worker handle. Dropping/stopping it ends recognition.
    pub speech: Option<crate::speech::SpeechHandle>,
    /// Input-method context of the open session (field kind + STT hotwords).
    pub context: DataInputContext,
    /// True for universal Home sessions (suspend-vs-close and Circle→Home
    /// routing); false for Browser page field entry. Mirrors
    /// `state.universal` while a session is live.
    pub(crate) universal: bool,
    /// A universal session dismissed by PS with its UI state intact. The next
    /// PS press restores it verbatim instead of opening a shell screen.
    /// Fresh `request_data_input` or `open_home` calls drop it.
    suspended: Option<SuspendedDataInput>,
}

/// A universal session parked by PS: full UI + consumer state, moved out of
/// the live slot so pad routing treats input as closed while the overlay
/// window stays warm-but-hidden.
struct SuspendedDataInput {
    state: DataInputState,
    session: Box<dyn DataInputSession>,
    context: DataInputContext,
    universal: bool,
}

impl SystemDataInput {
    pub fn new(slot: Arc<DataInputSlot>) -> Self {
        Self {
            window: None,
            state: DataInputState::new(),
            session: None,
            pending_show: false,
            cover: None,
            slot,
            nav_epoch: 0,
            speech: None,
            context: DataInputContext::plain(),
            universal: false,
            suspended: None,
        }
    }

    /// A parked universal session is waiting on PS resume.
    pub(crate) fn has_suspended_input(&self) -> bool {
        self.suspended.is_some()
    }

    /// Drop a parked PS suspension (fresh Home/session supersedes it).
    pub(crate) fn drop_suspended_input(&mut self) {
        self.suspended = None;
    }
}

impl App {
    /// Open system data input for dictation. The overlay always renders the
    /// dictation card directly — no chooser, no keyboard. Universal sessions
    /// (label `System input`) suspend on PS and return to Home on Circle;
    /// field sessions close in place.
    pub(crate) fn request_data_input(
        &mut self,
        session: Box<dyn DataInputSession>,
    ) -> Task<Message> {
        let label = session.label();
        let universal = label == crate::ui::data_input::LABEL_UNIVERSAL;
        // A fresh input session owns the screen now; a stale buffered paste
        // from an earlier commit must not fire into it. A parked PS
        // suspension is superseded as well.
        self.universal_return.take();
        self.data_input.suspended = None;
        self.data_input.context = session.context();
        // Warm the recognizer pool while the overlay shows; the first
        // dictation then starts without the full model-load cost.
        crate::speech::prewarm_current_model();
        let fresh = !self.data_input.state.open;
        if !fresh && self.data_input.state.host_label != label {
            let _ = self.stop_data_input_dictation("target_change");
        }
        if fresh {
            self.data_input.state.open(label, universal);
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
            crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.open")
                .field("target", label)
                .field("mode", "dictation")
                .field("kind", self.data_input.context.kind.as_str())
                .field("hotwords", self.data_input.context.hotwords.len() as i64)
                .emit();
        } else {
            self.data_input.state.host_label = label;
            self.data_input.state.universal = universal;
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        }
        self.data_input.session = Some(session);
        self.data_input.universal = universal;
        self.data_input.state.dictation.reset();
        let show = if self.data_input.window.is_some() {
            self.show_data_input_window()
        } else {
            self.create_data_input_window()
        };
        show.chain(self.start_data_input_dictation())
    }

    fn create_data_input_window(&mut self) -> Task<Message> {
        let cover =
            crate::ui::layout::primary_monitor_cover().unwrap_or(crate::ui::layout::MonitorCover {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            });
        self.data_input.cover = Some(cover);
        self.data_input.pending_show = true;
        // Compact Home-like card: the window stays transparent around it, so
        // clicks outside the card still dismiss via the overlay.
        let width = 980.0_f32.min((cover.width - 40.0).max(320.0));
        let height = 360.0_f32.min((cover.height - 40.0).max(240.0));
        let x = cover.x + (cover.width - width) * 0.5;
        let y = cover.y + cover.height - height - 24.0;
        let (id, open) = window::open(window::Settings {
            size: Size::new(width, height),
            position: window::Position::Specific(Point::new(x, y)),
            // Hidden until the no-activate/topmost style is applied, so the
            // overlay never steals focus from the app underneath.
            visible: false,
            transparent: crate::ui::chrome::transparent_windows(),
            resizable: false,
            decorations: false,
            level: window::Level::AlwaysOnTop,
            exit_on_close_request: true,
            platform_specific: crate::ui::layout::overlay_platform_specific(),
            ..window::Settings::default()
        });
        self.data_input.window = Some(id);
        open.map(Message::DataInputOpened)
    }

    pub(crate) fn on_data_input_opened(&mut self, id: window::Id) -> Task<Message> {
        if self.data_input.window != Some(id) {
            return Task::none();
        }
        self.data_input.pending_show = false;
        crate::controller::hid::diag::diag_info("ui-diag: data_input window open");
        // Dictation never takes focus: the game keeps it while the overlay
        // floats no-activate above.
        let show = crate::ui::layout::show_overlay_without_activate(id);
        crate::ui::layout::disable_window_transitions(id)
            .chain(show)
            .chain(window::set_level(id, window::Level::AlwaysOnTop))
            .chain(crate::ui::layout::invalidate_window(id))
    }

    fn show_data_input_window(&mut self) -> Task<Message> {
        let Some(id) = self.data_input.window else {
            return Task::none();
        };
        if self.data_input.pending_show {
            return Task::none();
        }
        let show = crate::ui::layout::show_overlay_without_activate(id);
        window::set_level(id, window::Level::AlwaysOnTop)
            .chain(show)
            .chain(crate::ui::layout::invalidate_window(id))
    }

    pub(crate) fn close_data_input(&mut self, reason: &'static str) -> Task<Message> {
        if !self.data_input.state.open {
            return Task::none();
        }
        let target = self.data_input.state.host_label;
        let _ = self.stop_data_input_dictation("data_input_close");
        self.data_input.state.close();
        self.data_input.context = DataInputContext::plain();
        self.data_input.universal = false;
        self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.close")
            .field("reason", reason)
            .field("target", target)
            .emit();
        let post_hide = self
            .data_input
            .session
            .take()
            .map(|mut session| session.on_close(self, reason))
            .unwrap_or_else(Task::none);
        let Some(id) = self.data_input.window else {
            return post_hide;
        };
        // Hide, don't destroy: the overlay stays warm for the next input, and
        // keyboard focus never left the host app in the first place.
        // Must use the raw hide: the overlay was shown with SW_SHOWNOACTIVATE,
        // so winit thinks it is already hidden and `set_mode(Hidden)` no-ops.
        let hide = crate::ui::layout::hide_overlay_without_activate(id);
        hide.chain(post_hide)
    }

    /// PS-dismiss a universal session, keeping its UI state for resume. The
    /// overlay window hides but stays warm; UI state, consumer session,
    /// context, and the universal flag move to the stash, so pad routing
    /// treats input as closed while the next PS press restores everything
    /// verbatim. Field sessions never suspend: their hosts already hold
    /// committed text, so plain close is lossless there.
    pub(crate) fn suspend_universal_data_input(&mut self) -> Task<Message> {
        if !self.data_input.state.open {
            return Task::none();
        }
        if !self.data_input.universal {
            return self.close_data_input("home");
        }
        let _ = self.stop_data_input_dictation("ps_suspend");
        let state = std::mem::take(&mut self.data_input.state);
        let universal = self.data_input.universal;
        self.data_input.universal = false;
        let session = self.data_input.session.take();
        let context = std::mem::take(&mut self.data_input.context);
        let Some(session) = session else {
            return self.close_data_input("home");
        };
        self.data_input.suspended = Some(SuspendedDataInput {
            state,
            session,
            context,
            universal,
        });
        self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "data_input.suspend")
            .field(
                "target",
                self.data_input
                    .suspended
                    .as_ref()
                    .map(|s| s.state.host_label)
                    .unwrap_or(""),
            )
            .emit();
        match self.data_input.window {
            Some(id) => crate::ui::layout::hide_overlay_without_activate(id),
            None => Task::none(),
        }
    }

    /// Resume a PS-suspended universal session verbatim. Re-asserts topmost
    /// on the overlay window; restarts dictation capture only when it was
    /// mid-listen (review/error phases persist as-is).
    pub(crate) fn resume_suspended_data_input(&mut self) -> Task<Message> {
        let Some(suspended) = self.data_input.suspended.take() else {
            return Task::none();
        };
        self.data_input.state = suspended.state;
        self.data_input.session = Some(suspended.session);
        self.data_input.context = suspended.context;
        self.data_input.universal = suspended.universal;
        self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "data_input.resume")
            .field("target", self.data_input.state.host_label)
            .emit();
        let show = self.show_data_input_window();
        if matches!(
            self.data_input.state.dictation.phase,
            DictationPhase::Loading | DictationPhase::Listening
        ) {
            return show.chain(self.start_data_input_dictation());
        }
        show
    }

    pub(crate) fn on_data_input_window_closed(&mut self, id: window::Id) -> Task<Message> {
        if self.data_input.window == Some(id) {
            let _ = self.stop_data_input_dictation("window_closed");
            self.data_input.window = None;
            self.data_input.pending_show = false;
            self.data_input.session = None;
            self.data_input.state.close();
            self.data_input.context = DataInputContext::plain();
            self.data_input.universal = false;
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        }
        Task::none()
    }

    /// Debug-only: capture the overlay window exactly as rendered. The
    /// screenshot carries the window alpha, so QA can prove both halves exist
    /// instead of trusting behavioural state alone.
    #[cfg(debug_assertions)]
    pub(crate) fn capture_data_input_window(&mut self) -> Task<Message> {
        let Some(win) = self.data_input.window else {
            return Task::none();
        };
        iced::window::screenshot(win).map(Message::DataInputShot)
    }

    /// Debug-only: persist an overlay shot to the replay sandbox's
    /// `shots/` directory and log its size for QA.
    #[cfg(debug_assertions)]
    pub(crate) fn save_data_input_shot(&mut self, shot: iced::window::Screenshot) -> Task<Message> {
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

    /// Physical keyboard while the overlay is open (legacy dismiss path):
    /// close first, consume Escape, then hand the event to the focused
    /// host/app normally. URL editing uses cancel semantics on Escape.
    pub(crate) fn on_data_input_key(
        &mut self,
        id: window::Id,
        raw: crate::browser::keys::RawKey,
    ) -> Task<Message> {
        let escape = matches!(
            raw.key,
            iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)
        );
        let reason: &'static str = if escape && self.browser.panel.url_editing {
            "url_cancel"
        } else {
            "keyboard"
        };
        let close = self.close_data_input(reason);
        if escape {
            return close;
        }
        close.chain(self.on_shell_raw_key(id, raw))
    }

    /// Discrete move from the pull-model overlay surface: dictation candidate
    /// selection only. Analog movement is handled by the pull-model surface;
    /// taps publish immediately on the edge stream.
    pub(crate) fn on_data_input_message(&mut self, message: DataInputMessage) -> Task<Message> {
        let DataInputMessage::Move { pad, direction } = message;
        let previous_haptic = self.haptic_pad_serial.take();
        let Some(direction) = nav_dir(direction) else {
            self.haptic_pad_serial = previous_haptic;
            return Task::none();
        };
        self.set_haptic_pad_from_id(Some(&pad));
        let before = self.data_input.state.dictation.selected;
        self.data_input.state.dictation.move_selection(direction);
        if self.data_input.state.dictation.selected != before {
            self.play_ui_cue(UiSoundKind::Nav);
        }
        self.haptic_pad_serial = previous_haptic;
        Task::none()
    }

    /// Source-side taps while data input owns the pad: Cross confirms the
    /// focused candidate, Circle cancels. Analog movement is handled by the
    /// pull-model surface; taps publish immediately on the edge stream.
    pub(crate) fn on_data_input_tap_actions(&mut self, tap_actions: &[PadAction]) -> Task<Message> {
        let Some(action) = tap_actions
            .iter()
            .find(|action| action.action == PadButtonAction::Tap)
        else {
            return Task::none();
        };
        let previous_haptic = self.haptic_pad_serial.take();
        self.set_haptic_pad_from_id(Some(&action.pad));
        self.play_ui_cue(UiSoundKind::Action);

        let task = self.on_dictation_tap(action.button);
        self.haptic_pad_serial = previous_haptic;
        task
    }

    /// Circle in dictation: universal sessions dismiss and reopen Home (there
    /// is no host screen underneath); field sessions just close, staying on
    /// the page.
    fn back_from_method(&mut self, reason: &'static str) -> Task<Message> {
        if self.data_input.universal {
            self.close_data_input(reason).chain(self.open_home())
        } else {
            self.close_data_input(reason)
        }
    }

    fn on_dictation_tap(&mut self, button: PadButton) -> Task<Message> {
        match button {
            PadButton::Cross => self.confirm_dictation_selection(),
            PadButton::Circle => self.cancel_dictation_layer("pad_cancel"),
            _ => Task::none(),
        }
    }

    /// Buffered universal text is ready (150 ms after commit): restore the
    /// pre-shell app and paste. No-ops when nothing is buffered, when a new
    /// shell/overlay owns the screen, or when the restore fails (the clipboard
    /// still carries the text for a manual Ctrl+V).
    pub(crate) fn on_universal_paste(&mut self) -> Task<Message> {
        use crate::platform::focus;
        let Some(pending) = self.universal_return.take() else {
            return Task::none();
        };
        if self.home_visible
            || self.browser_visible
            || self.launcher_visible
            || self.data_input.state.open
        {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "data_input.universal.paste",
            )
            .field("restored", false)
            .field("reason", "screen_active")
            .emit();
            return Task::none();
        }
        let restored = pending.hwnd.is_some_and(focus::restore_foreground);
        if restored {
            focus::send_paste();
        }
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "data_input.universal.paste",
        )
        .field("restored", restored)
        .field("len", pending.text.chars().count() as i64)
        .emit();
        Task::none()
    }

    /// Fire the buffered paste shortly after a universal commit, once focus
    /// has settled on the dismissed overlay. No-ops via the handler when
    /// nothing was buffered (field flows never buffer).
    fn schedule_universal_paste(&self) -> Task<Message> {
        Task::perform(super::delay(std::time::Duration::from_millis(150)), |_| {
            Message::UniversalPaste
        })
    }
    /// else the Browser cursor stepper (one complete press/release).
    /// Debug replay: directional pad press. Routes the manual-shortcut form,
    /// else the Browser cursor stepper (one complete press/release).
    #[cfg(debug_assertions)]
    pub(crate) fn replay_pad_dir(&mut self, action: NavAction) -> Task<Message> {
        if self.data_input.state.open {
            return self.replay_data_input_dir(action);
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

    /// Debug replay: one D-pad press through the live overlay owner.
    ///
    /// Dispatched synchronously like the Browser cursor replay path
    /// (`on_browser_pad`): the pull-model surface only polls on redraws, and
    /// a quiet headless run schedules none, so queueing frames here can stall
    /// the driver until the settle timeout. NavBank arming/repeat semantics
    /// stay covered by unit tests; replay asserts routing + effects.
    #[cfg(debug_assertions)]
    fn replay_data_input_dir(&mut self, action: NavAction) -> Task<Message> {
        if !self.data_input.state.open {
            return Task::none();
        }
        match action {
            NavAction::Up | NavAction::Down | NavAction::Left | NavAction::Right => {}
            _ => return Task::none(),
        }
        let pad = crate::domain::pad::PadId("replay".into());
        self.on_data_input_message(DataInputMessage::Move {
            pad,
            direction: action,
        })
    }

    /// Debug replay: inject one source-side tap through the live owner (data
    /// input first, then Browser). Used to exercise the Cross-opens-input policy.
    #[cfg(debug_assertions)]
    pub(crate) fn replay_pad_tap(&mut self, button: PadButton) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "replay.pad_tap")
            .field("button", format!("{button:?}"))
            .emit();
        if self.data_input.state.open {
            let pad = crate::domain::pad::PadId("replay".into());
            let action = PadAction {
                pad,
                button,
                action: PadButtonAction::Tap,
            };
            return self.on_data_input_tap_actions(&[action]);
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

    /// Debug replay: one PS press/release chord through the live poll path
    /// (arming, release-edge detection, owner routing). Used to exercise PS
    /// suspend/resume of universal input; `screen.ps` bypasses the poll.
    #[cfg(debug_assertions)]
    pub(crate) fn replay_pad_ps(&mut self) -> Task<Message> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1_000_000);
        let pad = crate::domain::pad::PadId("replay".into());
        let edge = |held_ps: bool| {
            let mut sample = crate::domain::pad::PadSample::default();
            if held_ps {
                sample
                    .held
                    .insert(crate::domain::gesture::GestureControl::Ps);
            }
            crate::domain::pad::InputEdge {
                readings: vec![crate::ui::launcher::input::NavReading {
                    id: pad.clone(),
                    sample,
                    source: "replay",
                }],
                actions: Vec::new(),
                seq: SEQ.fetch_add(1, Ordering::Relaxed),
                reason: crate::domain::pad::SnapshotReason::Sample,
                pad_count: 1,
                analog_changed: false,
            }
        };
        let press = self.on_pad_input(edge(true));
        let release = self.on_pad_input(edge(false));
        press.chain(release)
    }

    /// A finished dictation commit dismisses the session; the session applies
    /// the candidate (field insert or universal clipboard copy) first.
    fn confirm_dictation_selection(&mut self) -> Task<Message> {
        match self.data_input.state.dictation.phase.clone() {
            DictationPhase::Reviewing => {
                let idx = self.data_input.state.dictation.selected;
                let Some(candidate) = self.data_input.state.dictation.candidates.get(idx).cloned()
                else {
                    return Task::none();
                };
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.stt.commit",
                )
                .field("index", idx as i64)
                .field("len", candidate.text.chars().count() as i64)
                .emit();
                let _ = self.stop_data_input_dictation("commit");
                let Some(mut session) = self.data_input.session.take() else {
                    return self.close_data_input("dictation_commit");
                };
                let task = session.commit_candidate(self, &candidate.text);
                self.data_input.session = Some(session);
                task.chain(self.close_data_input("dictation_commit"))
                    .chain(self.schedule_universal_paste())
            }
            DictationPhase::NoSpeech | DictationPhase::Error(_) => {
                // 0 = Retry, 1 = Back
                if self.data_input.state.dictation.selected == 0 {
                    crate::platform::trace::event(
                        crate::platform::trace::Lane::Platform,
                        "osk.stt.retry",
                    )
                    .emit();
                    let _ = self.stop_data_input_dictation("retry");
                    return self.start_data_input_dictation();
                }
                self.cancel_dictation_layer("back")
            }
            DictationPhase::Loading | DictationPhase::Listening => Task::none(),
        }
    }

    /// Circle in dictation: universal sessions dismiss back to Home, field
    /// sessions close in place.
    fn cancel_dictation_layer(&mut self, reason: &'static str) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.stt.cancel")
            .field("reason", reason)
            .emit();
        self.back_from_method(reason)
    }

    fn start_data_input_dictation(&mut self) -> Task<Message> {
        if !self.data_input.state.open {
            return Task::none();
        }
        let _ = self.stop_data_input_dictation("restart");
        self.data_input.state.dictation.reset();
        // Real capture starts when backend emits Started; until then show Loading.
        self.data_input.state.dictation.phase = DictationPhase::Loading;
        self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "osk.stt.enter_layer",
        )
        .field("target", self.data_input.state.host_label)
        .emit();

        let hotwords = self.data_input.context.hotwords.clone();
        let (handle, stream) = crate::speech::start(&hotwords);
        self.data_input.speech = Some(handle);
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "osk.dictation.start",
        )
        .field("target", self.data_input.state.host_label)
        .field("hotwords", hotwords.len() as i64)
        .emit();
        Task::run(stream, Message::DataInputSpeech)
    }

    fn stop_data_input_dictation(&mut self, reason: &str) -> Task<Message> {
        let was_active = self.data_input.speech.is_some()
            || matches!(
                self.data_input.state.dictation.status,
                crate::ui::data_input::DictationStatus::Listening
                    | crate::ui::data_input::DictationStatus::Processing
            );
        if let Some(handle) = self.data_input.speech.take() {
            handle.stop();
        }
        if was_active {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "osk.dictation.stop",
            )
            .field("reason", reason)
            .field("target", self.data_input.state.host_label)
            .emit();
        }
        if self.data_input.state.open {
            self.data_input.state.dictation.status = crate::ui::data_input::DictationStatus::Idle;
            self.data_input.state.dictation.hypothesis.clear();
            self.data_input.state.dictation.level = 0.0;
        }
        Task::none()
    }

    pub(crate) fn on_data_input_speech(
        &mut self,
        event: crate::speech::SpeechEvent,
    ) -> Task<Message> {
        use crate::speech::SpeechEvent;
        if !self.data_input.state.open {
            // Overlay closed; ignore late events and ensure worker is gone.
            if matches!(event, SpeechEvent::Stopped | SpeechEvent::Error(_)) {
                self.data_input.speech = None;
            }
            return Task::none();
        }
        match event {
            SpeechEvent::Loading(message) => {
                self.data_input.state.dictation.phase = DictationPhase::Loading;
                self.data_input.state.dictation.status =
                    crate::ui::data_input::DictationStatus::Idle;
                self.data_input.state.dictation.hypothesis.clear();
                self.data_input.state.dictation.level = 0.0;
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.loading",
                )
                .field("message", message.as_str())
                .emit();
                Task::none()
            }
            SpeechEvent::Started => {
                self.data_input.state.dictation.status =
                    crate::ui::data_input::DictationStatus::Listening;
                self.data_input.state.dictation.hypothesis.clear();
                self.data_input.state.dictation.level = 0.0;
                self.data_input.state.dictation.phase = DictationPhase::Listening;
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.started",
                )
                .field("target", self.data_input.state.host_label)
                .emit();
                Task::none()
            }
            SpeechEvent::Hypothesis(text) => {
                self.data_input.state.dictation.status =
                    crate::ui::data_input::DictationStatus::Listening;
                self.data_input.state.dictation.hypothesis = text.clone();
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
                self.on_data_input_speech_candidates(candidates)
            }
            SpeechEvent::ResultCandidates(candidates) => {
                self.on_data_input_speech_candidates(candidates)
            }
            SpeechEvent::Level(level) => {
                self.data_input.state.dictation.level = level.clamp(0.0, 1.0);
                Task::none()
            }
            SpeechEvent::Error(err) => {
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.error",
                )
                .field("error", err.as_str())
                .emit();
                self.data_input.speech = None;
                self.data_input.state.dictation.hypothesis.clear();
                self.data_input.state.dictation.level = 0.0;
                self.data_input.state.dictation.status =
                    crate::ui::data_input::DictationStatus::Idle;
                self.data_input.state.dictation.phase = DictationPhase::Error(err);
                self.data_input.state.dictation.candidates.clear();
                self.data_input.state.dictation.selected = 0;
                Task::none()
            }
            SpeechEvent::Stopped => {
                self.data_input.speech = None;
                self.data_input.state.dictation.hypothesis.clear();
                self.data_input.state.dictation.level = 0.0;
                if matches!(
                    self.data_input.state.dictation.phase,
                    DictationPhase::Loading | DictationPhase::Listening
                ) {
                    self.data_input.state.dictation.status =
                        crate::ui::data_input::DictationStatus::Idle;
                    self.data_input.state.dictation.phase = DictationPhase::NoSpeech;
                    self.data_input.state.dictation.candidates.clear();
                    self.data_input.state.dictation.selected = 0;
                } else if matches!(
                    self.data_input.state.dictation.status,
                    crate::ui::data_input::DictationStatus::Listening
                        | crate::ui::data_input::DictationStatus::Processing
                ) {
                    self.data_input.state.dictation.status =
                        crate::ui::data_input::DictationStatus::Idle;
                }
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "osk.dictation.stopped",
                )
                .field("target", self.data_input.state.host_label)
                .emit();
                Task::none()
            }
        }
    }

    fn on_data_input_speech_candidates(
        &mut self,
        candidates: Vec<crate::speech::SpeechCandidate>,
    ) -> Task<Message> {
        let candidates: Vec<crate::speech::SpeechCandidate> = candidates
            .into_iter()
            .filter(|c| !c.text.trim().is_empty())
            .collect();
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.stt.candidates")
            .field("count", candidates.len() as i64)
            .emit();

        // One-shot: stop active capture once we have a final result to review.
        let _ = self.stop_data_input_dictation("result");

        if candidates.is_empty() {
            self.data_input.state.dictation.phase = DictationPhase::NoSpeech;
            self.data_input.state.dictation.candidates.clear();
            self.data_input.state.dictation.selected = 0;
        } else {
            self.data_input.state.dictation.phase = DictationPhase::Reviewing;
            self.data_input.state.dictation.candidates = candidates;
            self.data_input.state.dictation.selected = 0;
        }
        self.data_input.state.dictation.hypothesis.clear();
        self.data_input.state.dictation.level = 0.0;
        Task::none()
    }
}

/// Map a shared nav action to an overlay direction.
fn nav_dir(action: NavAction) -> Option<Dir> {
    match action {
        NavAction::Up => Some(Dir::Up),
        NavAction::Down => Some(Dir::Down),
        NavAction::Left => Some(Dir::Left),
        NavAction::Right => Some(Dir::Right),
        _ => None,
    }
}
