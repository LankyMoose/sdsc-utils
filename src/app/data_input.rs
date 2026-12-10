//! System data-input session: window/state management and semantic dispatch.
//!
//! Data input owns two entry methods — controller keyboard and dictation —
//! behind one chooser. The overlay emits semantic output only. Text routing,
//! close policy, and the clipboard copy for the universal session are
//! delegated to a [`DataInputSession`] provided by the consumer at open time;
//! data input and shell orchestration do not know which consumer owns it.
//!
//! Trace note: `osk.*` event names are wire-stable for the existing QA
//! scripts (`qa_browser_osk.py`, `qa_launcher_osk.py`, `qa_osk_visual.py`)
//! and replay plans. New events use the `data_input.*` prefix.

use crate::domain::osk::OskDelivery;
#[cfg(debug_assertions)]
use crate::domain::pad::PadSample;
use crate::domain::pad::{DataInputSlot, NavAction, PadAction, PadButton, PadButtonAction};
use crate::platform::ui_sound::UiSoundKind;
use crate::ui::data_input::qwerty::DataInputKey;
use crate::ui::data_input::{
    DataInputMessage, DataInputMethod, DataInputMode, DataInputState, DictationPhase, Dir, Output,
};
use iced::{Point, Size, Task, window};
use std::sync::Arc;

use super::{App, Message};

/// Consumer-provided text session. Data input emits semantic output; the
/// session applies it. Implementations live with the consumer, not here.
pub(crate) trait DataInputSession {
    fn label(&self) -> &'static str;
    /// Input-method context: field kind plus STT hotwords. Defaults to a
    /// plain text field with no hotwords; sessions with richer context
    /// (URL bar history, game titles) override this.
    fn context(&self) -> DataInputContext {
        DataInputContext::plain()
    }
    fn insert_text(&mut self, app: &mut App, text: &str) -> Task<Message>;
    fn backspace(&mut self, app: &mut App) -> Task<Message>;
    fn enter(&mut self, app: &mut App) -> Task<Message>;
    /// Final dictation result. Defaults to plain insertion; the universal
    /// session overrides this with a clipboard copy.
    fn commit_candidate(&mut self, app: &mut App, text: &str) -> Task<Message> {
        self.insert_text(app, text)
    }
    /// Close side effects/policy. Called after overlay state is cleared, before
    /// the overlay window is hidden. Return a task chained after hide.
    fn on_close(&mut self, app: &mut App, reason: &str) -> Task<Message> {
        let _ = (app, reason);
        Task::none()
    }
    /// Pinned delivery for field hosts. Browser sessions stay Immediate
    /// (live host updates); Launcher stays Buffered. Universal sessions
    /// ignore this and resolve per app at open.
    fn delivery(&self) -> OskDelivery {
        OskDelivery::Buffered
    }
    /// Take any buffered text out of the session (R3 flip to immediate
    /// stashes it as a suggestion). Default: sessions without a buffer.
    fn take_buffered_text(&mut self, _app: &mut App) -> Option<String> {
        None
    }
    /// Replace the session buffer (R3 flip back restores the stash).
    fn set_buffered_text(&mut self, _app: &mut App, _text: String) {}
    /// Escape-key close reason. URL editing uses cancel semantics.
    fn keyboard_close_reason(&self, _app: &App, _escape: bool) -> &'static str {
        "keyboard"
    }
}

/// Input-method context supplied when data input opens. Carries the field kind
/// for future per-kind behavior plus STT hotwords (contextual bias phrases
/// like history domains or game titles). Hotwords are advisory only: the
/// backend degrades to plain recognition when the list is empty.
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
    Url,
}

impl DataInputKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Url => "url",
        }
    }
}

/// Spike gate for the single-window migration (`notes/work/universal-input-shell-window.md`
/// slice 1): when `SDSC_DEBUG_UNIVERSAL_IN_SHELL=1`, universal sessions
/// (`entry_preset.is_some()`) render in the shell HWND instead of the overlay
/// HWND. Field sessions always stay on the overlay. Default off: no behavior
/// change unless the flag is set.
pub(crate) fn universal_in_shell_enabled() -> bool {
    std::env::var("SDSC_DEBUG_UNIVERSAL_IN_SHELL")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Effective universal delivery for the live session (resolved at open from
/// the per-app override or the global default; quiet/non-Windows always
/// buffer so automation never injects OS input).
pub(crate) fn universal_live(app: &App) -> bool {
    app.data_input.state.delivery == OskDelivery::Immediate
}

/// Universal session for Home Apps: no in-app field exists, so committed text
/// is copied to the clipboard for pasting into whichever app (usually a game)
/// holds focus. The overlay never activates, so focus never leaves that app.
pub(crate) struct UniversalDataInputSession {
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

    fn insert_text(&mut self, app: &mut App, text: &str) -> Task<Message> {
        // Mirror the overlay caret so mid-buffer edits paste in order.
        let caret = app.data_input.state.keyboard.caret;
        let at = self
            .draft
            .char_indices()
            .nth(caret)
            .map(|(i, _)| i)
            .unwrap_or(self.draft.len());
        self.draft.insert_str(at, text);
        if universal_live(app) {
            // Immediate: the key is already in the game like a real
            // keypress; the draft stays as the on-card display mirror.
            send_immediate_keystrokes(app, text, "text");
        }
        Task::none()
    }

    fn backspace(&mut self, app: &mut App) -> Task<Message> {
        let caret = app.data_input.state.keyboard.caret;
        if caret == 0 {
            return Task::none();
        }
        let at = self
            .draft
            .char_indices()
            .nth(caret)
            .map(|(i, _)| i)
            .unwrap_or(self.draft.len());
        if let Some(start) = self.draft[..at].char_indices().last().map(|(i, _)| i) {
            self.draft.drain(start..at);
        }
        if universal_live(app) {
            send_immediate_key(app, crate::platform::focus::VK_BACK, "backspace");
        }
        let _ = app;
        Task::none()
    }

    fn enter(&mut self, app: &mut App) -> Task<Message> {
        if universal_live(app) {
            // Immediate: submit in the game like a real Enter key. The full
            // draft is still copied as a manual-paste fallback (no auto-paste:
            // the game already received every key).
            send_immediate_key(app, crate::platform::focus::VK_RETURN, "enter");
        }
        copy_universal_draft(app, std::mem::take(&mut self.draft))
    }

    fn commit_candidate(&mut self, app: &mut App, text: &str) -> Task<Message> {
        if universal_live(app) {
            send_immediate_keystrokes(app, text, "dictation");
        }
        copy_universal_draft(app, text.to_string())
    }

    fn take_buffered_text(&mut self, _app: &mut App) -> Option<String> {
        let taken = std::mem::take(&mut self.draft);
        (!taken.is_empty()).then_some(taken)
    }

    fn set_buffered_text(&mut self, _app: &mut App, text: String) {
        self.draft = text;
    }
}

/// Best-effort real keystroke delivery for immediate universal input: restore
/// the pre-shell game to the foreground (the first key moves focus off the
/// shell; later keys find it already there), then inject the text. The shell
/// stays visible topmost throughout; pad routing is HID-based and unaffected
/// by focus. Traced as `data_input.universal.send` (additive; the legacy
/// `universal.copy` trace is kept as the manual-paste fallback witness).
fn send_immediate_keystrokes(app: &App, text: &str, kind: &'static str) {
    if text.is_empty() {
        return;
    }
    if let Some(hwnd) = app.pre_shell_foreground {
        let _ = crate::platform::focus::restore_foreground(hwnd);
    }
    let accepted = crate::platform::focus::send_text(text);
    crate::platform::trace::event(
        crate::platform::trace::Lane::Platform,
        "data_input.universal.send",
    )
    .field("kind", kind)
    .field("len", text.chars().count() as i64)
    .field("accepted", accepted as i64)
    .emit();
}

/// Same delivery for a single virtual key (Backspace/Enter/caret arrows).
fn send_immediate_key(app: &App, vk: u8, kind: &'static str) {
    if let Some(hwnd) = app.pre_shell_foreground {
        let _ = crate::platform::focus::restore_foreground(hwnd);
    }
    crate::platform::focus::send_virtual_key(vk);
    crate::platform::trace::event(
        crate::platform::trace::Lane::Platform,
        "data_input.universal.send",
    )
    .field("kind", kind)
    .field("len", 1)
    .emit();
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
    /// Incremented on open/mode change/close so the pull-model widget drops
    /// arming and latch state even if its hidden window missed the transition
    /// redraw.
    pub nav_epoch: u64,
    /// Active dictation worker handle. Dropping/stopping it ends recognition.
    pub speech: Option<crate::speech::SpeechHandle>,
    /// Offline completion lexicon for the suggestion strip. No mic, no model.
    pub predictor: crate::predict::Predictor,
    /// Input-method context of the open session (field kind + STT hotwords).
    pub context: DataInputContext,
    /// How this invocation entered: `None` means the ModeSelect chooser owns
    /// Circle/back behavior; `Some` is a direct preset (universal tiles) that
    /// dismisses instead of stepping back.
    pub(crate) entry_preset: Option<DataInputMethod>,
    /// A universal session dismissed by PS with its draft intact. The next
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
    entry_preset: Option<DataInputMethod>,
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
            predictor: crate::predict::Predictor::new(),
            context: DataInputContext::plain(),
            entry_preset: None,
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
    /// True while a universal session is live in the shell window (spike
    /// path). Field sessions and overlay universal sessions return false.
    pub(crate) fn universal_in_shell_session(&self) -> bool {
        universal_in_shell_enabled()
            && self.data_input.state.open
            && self.data_input.entry_preset.is_some()
    }

    /// Foreground-HWND witness for the no-activate proof: the game must never
    /// lose the foreground while the shell shows input without activation.
    /// Traced (wire-stable `data_input.shell_foreground`) plus debug log.
    /// `shell` is the iced window id (not the HWND); compare `hwnd` across
    /// stages — it must stay the game, never the shell/overlay.
    pub(crate) fn log_universal_foreground(&self, stage: &'static str) {
        let hwnd = crate::platform::focus::foreground_window();
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "data_input.shell_foreground",
        )
        .field("stage", stage)
        .field("hwnd", hwnd.unwrap_or(0) as i64)
        .field("shell_visible", self.shell_visible())
        .field("input_open", self.data_input.state.open)
        .field("shell", format!("{:?}", self.shell_window))
        .emit();
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: universal shell foreground stage={stage} hwnd={hwnd:?} shell={:?} home={} browser={} launcher={} input_open={}",
            self.shell_window,
            self.home_visible,
            self.browser_visible,
            self.launcher_visible,
            self.data_input.state.open,
        ));
    }

    /// Resolve the universal delivery for this session and record it (plus
    /// the identified exe) on state for the view, session routing, and
    /// trace. Quiet/automated runs and non-Windows always buffer so
    /// automation never injects OS input.
    fn resolve_universal_delivery(&mut self) {
        #[cfg(not(windows))]
        {
            self.data_input.state.delivery = OskDelivery::Buffered;
            self.data_input.state.delivery_exe = None;
            return;
        }
        #[cfg(windows)]
        {
            if crate::platform::debug_quiet::enabled() {
                self.data_input.state.delivery = OskDelivery::Buffered;
                self.data_input.state.delivery_exe = None;
                return;
            }
            let exe = self
                .pre_shell_foreground
                .and_then(crate::platform::focus::exe_basename_for_hwnd);
            let mode = self.session.prefs.resolve_osk_delivery(exe.as_deref());
            self.data_input.state.delivery = mode;
            self.data_input.state.delivery_exe = exe;
        }
    }

    /// Open system data input for a text session. `preset` skips the chooser
    /// (`Some(Keyboard/Dictation)` runs that method directly); `None` shows
    /// the ModeSelect chooser first. The session owns routing and close
    /// policy; the overlay only renders and emits semantic output.
    pub(crate) fn request_data_input(
        &mut self,
        session: Box<dyn DataInputSession>,
        preset: Option<DataInputMethod>,
    ) -> Task<Message> {
        let label = session.label();
        // Library words change with scans, edits, and launches; refresh the
        // predictor overlay on every open so completions track the catalog.
        self.refresh_predict_overlay();
        // A fresh input session owns the screen now; a stale buffered paste
        // from an earlier commit must not fire into it. A parked PS
        // suspension is superseded as well.
        self.universal_return.take();
        self.data_input.suspended = None;
        self.data_input.context = session.context();
        // Delivery resolves before open so `osk.open` carries it. Universal:
        // per-app override (exe from the pre-shell foreground) else the
        // global default, forced Buffered in quiet/non-Windows. Field
        // sessions pin theirs (Browser Immediate, Launcher Buffered).
        let field_delivery = session.delivery();
        if preset.is_some() {
            self.resolve_universal_delivery();
        } else {
            self.data_input.state.delivery = field_delivery;
            self.data_input.state.delivery_exe = None;
        }
        // Warm the recognizer pool while the user chooses/types; the first
        // dictation then starts without the full model-load cost.
        crate::speech::prewarm_current_model();
        let fresh = !self.data_input.state.open;
        if !fresh && self.data_input.state.host_label != label {
            let _ = self.stop_data_input_dictation("target_change");
        }
        if fresh {
            self.data_input.state.open(label, preset);
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
            crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.open")
                .field("target", label)
                .field(
                    "mode",
                    match preset {
                        Some(DataInputMethod::Keyboard) => "keyboard",
                        Some(DataInputMethod::Dictation) => "dictation",
                        None => "mode_select",
                    },
                )
                .field("kind", self.data_input.context.kind.as_str())
                .field("hotwords", self.data_input.context.hotwords.len() as i64)
                .field("delivery", self.data_input.state.delivery.label())
                .field(
                    "exe",
                    self.data_input
                        .state
                        .delivery_exe
                        .clone()
                        .unwrap_or_default(),
                )
                .emit();
        } else {
            self.data_input.state.host_label = label;
            self.data_input.state.mode = preset
                .map(DataInputMode::from)
                .unwrap_or(DataInputMode::ModeSelect);
            self.data_input.state.select.reset();
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        }
        self.data_input.session = Some(session);
        self.data_input.entry_preset = preset;
        // Spike: universal presets render in the shell window when the flag
        // is set. Field flows (`None`) always stay on the overlay HWND.
        if universal_in_shell_enabled() && preset.is_some() {
            return self.open_universal_in_shell();
        }
        if self.data_input.state.mode == DataInputMode::Dictation {
            self.data_input.state.dictation.reset();
            let show = if self.data_input.window.is_some() {
                self.show_data_input_window()
            } else {
                self.create_data_input_window()
            };
            return show.chain(self.start_data_input_dictation());
        }
        if self.data_input.window.is_some() {
            return self.show_data_input_window();
        }
        self.create_data_input_window()
    }

    /// Shell-window presentation for universal sessions (spike slice 1).
    /// The overlay HWND is never allocated on this path (asserted); the
    /// shared shell HWND shows no-activate over its own darkened scrim.
    /// Pre-shell foreground is captured when nothing is visible (usually the
    /// game), exactly like `open_home_inner`, so the later auto-paste still
    /// targets the game and never the shell itself.
    fn open_universal_in_shell(&mut self) -> Task<Message> {
        debug_assert!(
            self.data_input.window.is_none(),
            "universal in-shell must never allocate the overlay window"
        );
        // Keep the earlier pre-shell capture from `open_home_inner` (the
        // game): at this point Home has closed its flags but the window is
        // still fading, so the foreground is still the shell — capturing
        // now would store the shell instead of the game. Only capture when
        // the shell is truly hidden (game in the foreground).
        if self.shell_hidden
            && !self.home_visible
            && !self.browser_visible
            && !self.launcher_visible
        {
            self.pre_shell_foreground = crate::platform::focus::foreground_window();
        }
        self.log_universal_foreground("open");
        let cover =
            crate::ui::layout::primary_monitor_cover().unwrap_or(crate::ui::layout::MonitorCover {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            });
        // In-place swap keeps the window visible and the shared backdrop
        // raised (the tile arms `shell_opening` so `close_home` raises
        // instead of exiting). No hide/show, no foreground steal on the
        // swap itself, no backdrop dip — `switch_shell_mode` re-claims
        // Full from Full. Buffered keeps the shell foreground; immediate
        // restores the game on the first keystroke (`send_immediate_*`
        // paths). The present/focus fallbacks still skip the steal while an
        // immediate session is live (see `shell.rs`).
        let show = self.activate_shell_mode(crate::app::shell::ShellScreen::Home, cover);
        if self.data_input.state.mode == DataInputMode::Dictation {
            self.data_input.state.dictation.reset();
            return show.chain(self.start_data_input_dictation());
        }
        show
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
        // Buffered universal steals focus (the game pauses); immediate keeps
        // the no-activate presentation so the game keeps it. Field sessions
        // always keep the no-activate path.
        let show = if self.universal_buffered_overlay() {
            crate::ui::layout::show_overlay_activating(id)
        } else {
            crate::ui::layout::show_overlay_without_activate(id)
        };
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
        // Same buffered/immediate split as the initial open.
        let show = if self.universal_buffered_overlay() {
            crate::ui::layout::show_overlay_activating(id)
        } else {
            crate::ui::layout::show_overlay_without_activate(id)
        };
        window::set_level(id, window::Level::AlwaysOnTop)
            .chain(show)
            .chain(crate::ui::layout::invalidate_window(id))
    }

    /// True while a buffered universal session owns the overlay: it shows
    /// activating (steals focus) instead of no-activate.
    fn universal_buffered_overlay(&self) -> bool {
        self.data_input.entry_preset.is_some()
            && self.data_input.state.open
            && self.data_input.state.delivery == OskDelivery::Buffered
    }

    pub(crate) fn close_data_input(&mut self, reason: &'static str) -> Task<Message> {
        if !self.data_input.state.open {
            return Task::none();
        }
        // Spike: capture the shell path before the preset is cleared.
        let was_universal_shell =
            universal_in_shell_enabled() && self.data_input.entry_preset.is_some();
        let target = self.data_input.state.host_label;
        let _ = self.stop_data_input_dictation("data_input_close");
        self.data_input.state.close();
        self.data_input.context = DataInputContext::plain();
        self.data_input.entry_preset = None;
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
        if was_universal_shell {
            // In-shell universal owns no overlay window; hide the shared
            // shell back to the desktop so the game regains the screen.
            // The buffered paste (if any) fires 150 ms later via
            // `on_universal_paste`, which no-ops while a shell owns it.
            self.log_universal_foreground("close");
            return self.hide_shell_window().chain(post_hide);
        }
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

    /// PS-dismiss a universal session, keeping its draft for resume. The
    /// overlay window hides but stays warm; UI state, consumer session,
    /// context, and preset move to the stash, so pad routing treats input
    /// as closed while the next PS press restores everything verbatim.
    /// Field sessions never suspend: their hosts already hold committed
    /// text, so plain close is lossless there. The shell spike path hides
    /// the shared shell HWND instead of the overlay.
    pub(crate) fn suspend_universal_data_input(&mut self) -> Task<Message> {
        if !self.data_input.state.open {
            return Task::none();
        }
        let _ = self.stop_data_input_dictation("ps_suspend");
        let state = std::mem::take(&mut self.data_input.state);
        let session = self.data_input.session.take();
        let context = std::mem::take(&mut self.data_input.context);
        let entry_preset = self.data_input.entry_preset.take();
        let is_shell = universal_in_shell_enabled() && entry_preset.is_some();
        let Some(session) = session else {
            return self.close_data_input("home");
        };
        self.data_input.suspended = Some(SuspendedDataInput {
            state,
            session,
            context,
            entry_preset,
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
        if is_shell {
            self.log_universal_foreground("suspend");
            return self.hide_shell_window();
        }
        match self.data_input.window {
            Some(id) => crate::ui::layout::hide_overlay_without_activate(id),
            None => Task::none(),
        }
    }

    /// Resume a PS-suspended universal session verbatim. Re-asserts topmost
    /// on the overlay window; restarts dictation capture only when it was
    /// mid-listen (review/error phases persist as-is). The shell spike path
    /// re-shows the shared shell no-activate instead.
    pub(crate) fn resume_suspended_data_input(&mut self) -> Task<Message> {
        let Some(suspended) = self.data_input.suspended.take() else {
            return Task::none();
        };
        self.data_input.state = suspended.state;
        self.data_input.session = Some(suspended.session);
        self.data_input.context = suspended.context;
        self.data_input.entry_preset = suspended.entry_preset;
        self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "data_input.resume")
            .field("target", self.data_input.state.host_label)
            .emit();
        if universal_in_shell_enabled() && self.data_input.entry_preset.is_some() {
            self.log_universal_foreground("resume");
            let cover = crate::ui::layout::primary_monitor_cover().unwrap_or(
                crate::ui::layout::MonitorCover {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                },
            );
            let show = self.activate_shell_mode(crate::app::shell::ShellScreen::Home, cover);
            if self.data_input.state.mode == DataInputMode::Dictation
                && matches!(
                    self.data_input.state.dictation.phase,
                    DictationPhase::Loading | DictationPhase::Listening
                )
            {
                return show.chain(self.start_data_input_dictation());
            }
            return show;
        }
        let show = self.show_data_input_window();
        if self.data_input.state.mode == DataInputMode::Dictation
            && matches!(
                self.data_input.state.dictation.phase,
                DictationPhase::Loading | DictationPhase::Listening
            )
        {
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
            self.data_input.entry_preset = None;
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        }
        Task::none()
    }

    /// Debug-only: capture the overlay window exactly as rendered. The
    /// screenshot carries the window alpha, so QA can prove both halves exist
    /// instead of trusting behavioural state alone. The shell spike path
    /// captures the shared shell window instead (same `osk-shot-` prefix).
    #[cfg(debug_assertions)]
    pub(crate) fn capture_data_input_window(&mut self) -> Task<Message> {
        if self.universal_in_shell_session() {
            if let Some(win) = self.shell_window {
                return iced::window::screenshot(win).map(Message::DataInputShot);
            }
            return Task::none();
        }
        let Some(win) = self.data_input.window else {
            return Task::none();
        };
        iced::window::screenshot(win).map(Message::DataInputShot)
    }

    /// Debug-only: persist an overlay shot to the replay sandbox's
    /// `shots/` directory and log its size for QA. The `osk-shot-` filename
    /// prefix is wire-stable for `qa_osk_visual.py`.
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

    /// Keyboard while the overlay is open: close first, consume Escape, then
    /// hand the event to the focused host/app normally. Session owns
    /// close/handoff policy.
    pub(crate) fn on_data_input_key(
        &mut self,
        id: window::Id,
        raw: crate::browser::keys::RawKey,
    ) -> Task<Message> {
        let escape = matches!(
            raw.key,
            iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape)
        );
        let reason = self
            .data_input
            .session
            .as_ref()
            .map(|session| session.keyboard_close_reason(self, escape))
            .unwrap_or("keyboard");
        // Universal buffers its draft and commits only via OK; every other
        // exit (including physical keys) drops it, mirroring field flows
        // (which never synthesize text on exit either).
        let close = self.close_data_input(reason);
        if escape {
            return close;
        }
        close.chain(self.on_shell_raw_key(id, raw))
    }

    /// Discrete move from the pull-model overlay surface.
    pub(crate) fn on_data_input_message(&mut self, message: DataInputMessage) -> Task<Message> {
        let DataInputMessage::Move { pad, direction } = message;
        let previous_haptic = self.haptic_pad_serial.take();
        let Some(direction) = nav_dir(direction) else {
            self.haptic_pad_serial = previous_haptic;
            return Task::none();
        };
        self.set_haptic_pad_from_id(Some(&pad));
        match self.data_input.state.mode {
            DataInputMode::ModeSelect => {
                if self.data_input.state.select.move_selection(direction) {
                    self.play_ui_cue(UiSoundKind::Nav);
                }
            }
            DataInputMode::Dictation => {
                let before = self.data_input.state.dictation.selected;
                self.data_input.state.dictation.move_selection(direction);
                if self.data_input.state.dictation.selected != before {
                    self.play_ui_cue(UiSoundKind::Nav);
                }
            }
            DataInputMode::Keyboard => {
                let keyboard = &mut self.data_input.state.keyboard;
                if keyboard.suggest_focus.is_some() {
                    if keyboard.suggest_move(direction) {
                        self.play_ui_cue(UiSoundKind::Nav);
                    }
                } else if direction == Dir::Up && keyboard.strip_len() != 0 {
                    let (row, col) = keyboard.qwerty.focus_pos();
                    if row == 0 {
                        let row_len = keyboard.qwerty.rows()[0].len();
                        keyboard.suggest_enter(col, row_len);
                        self.play_ui_cue(UiSoundKind::Nav);
                    } else {
                        keyboard.move_focus(direction);
                        self.play_ui_cue(UiSoundKind::Nav);
                    }
                } else {
                    keyboard.move_focus(direction);
                    self.play_ui_cue(UiSoundKind::Nav);
                }
            }
        }
        self.haptic_pad_serial = previous_haptic;
        Task::none()
    }

    /// Source-side taps while data input owns the pad. Analog movement is
    /// handled by the pull-model surface; taps publish immediately on the edge
    /// stream.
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

        let task = match self.data_input.state.mode {
            DataInputMode::ModeSelect => self.on_mode_select_tap(action.button),
            DataInputMode::Dictation => self.on_dictation_tap(action.button),
            DataInputMode::Keyboard => self.on_keyboard_tap(action.button),
        };
        self.haptic_pad_serial = previous_haptic;
        task
    }

    /// Circle steps back to the chooser on field flows (preset `None`),
    /// keeping typed context. Direct preset flows (universal tiles) have no
    /// chooser to return to, so the overlay dismisses and Home reopens.
    /// Buffered exits drop the draft; immediate exits leave already-typed
    /// text in the game.
    fn back_from_method(&mut self, reason: &'static str) -> Task<Message> {
        if self.data_input.entry_preset.is_none() {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "data_input.mode.back",
            )
            .field("reason", reason)
            .emit();
            let _ = self.stop_data_input_dictation(reason);
            self.data_input.state.back_to_select();
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
            Task::none()
        } else {
            self.close_data_input(reason).chain(self.open_home())
        }
    }

    /// R3 flips the universal delivery mode in place and persists it for
    /// the current app (or the global default when the app is unknown).
    /// Buffered → immediate parks the draft as a suggestion chip (typing
    /// discards it; flipping back restores it). Immediate → buffered
    /// restores a parked draft, else clears the live mirror (already
    /// delivered — keeping it would duplicate on OK). Buffered re-asserts
    /// focus ownership (the game may hold it after immediate typing).
    fn flip_universal_delivery(&mut self) -> Task<Message> {
        if self.data_input.entry_preset.is_none() || !self.data_input.state.open {
            return Task::none();
        }
        #[cfg(not(windows))]
        {
            return Task::none();
        }
        #[cfg(windows)]
        {
            if crate::platform::debug_quiet::enabled() {
                return Task::none();
            }
        }
        let new_mode = self.data_input.state.delivery.flip();
        if new_mode == OskDelivery::Immediate {
            let mut stashed: Option<String> = None;
            if let Some(mut session) = self.data_input.session.take() {
                stashed = session.take_buffered_text(self);
                self.data_input.session = Some(session);
            }
            let display = self.data_input.state.keyboard.take_typed();
            if stashed.is_none() && !display.is_empty() {
                stashed = Some(display);
            }
            self.data_input.state.keyboard.stashed = stashed.filter(|s| !s.is_empty());
            self.refresh_suggestions();
        } else if let Some(parked) = self.data_input.state.keyboard.stashed.take() {
            self.data_input.state.keyboard.set_typed(parked.clone());
            if let Some(mut session) = self.data_input.session.take() {
                session.set_buffered_text(self, parked);
                self.data_input.session = Some(session);
            }
            self.refresh_suggestions();
        } else {
            self.data_input.state.keyboard.take_typed();
            if let Some(mut session) = self.data_input.session.take() {
                let _ = session.take_buffered_text(self);
                self.data_input.session = Some(session);
            }
        }
        self.data_input.state.delivery = new_mode;
        self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        if let Some(exe) = self.data_input.state.delivery_exe.clone() {
            self.session.prefs.set_app_osk_delivery(&exe, new_mode);
        } else {
            self.session.prefs.universal_input_default = new_mode;
        }
        self.save_prefs();
        crate::platform::trace::event(
            crate::platform::trace::Lane::Platform,
            "data_input.delivery.flip",
        )
        .field("mode", new_mode.label())
        .field(
            "exe",
            self.data_input
                .state
                .delivery_exe
                .clone()
                .unwrap_or_default(),
        )
        .emit();
        crate::controller::hid::diag::diag_info(format!(
            "ui-diag: universal delivery flip mode={new_mode} exe={:?}",
            self.data_input.state.delivery_exe,
        ));
        if new_mode == OskDelivery::Buffered {
            return self.reassert_shell_focus_for_buffered();
        }
        Task::none()
    }

    /// Re-assert focus ownership after flipping (back) to buffered: the game
    /// may hold the foreground after immediate typing. No-op in quiet runs.
    fn reassert_shell_focus_for_buffered(&mut self) -> Task<Message> {
        if universal_in_shell_enabled() && self.data_input.state.open {
            if let Some(id) = self.shell_window {
                return crate::ui::layout::force_shell_foreground(id);
            }
            return Task::none();
        }
        if let Some(id) = self.data_input.window {
            return crate::ui::layout::show_overlay_activating(id)
                .chain(crate::ui::layout::invalidate_window(id));
        }
        Task::none()
    }

    /// Universal OK path. Buffered: commit the draft (copy + auto-paste).
    /// Immediate: submit in the game (Return already sent) and close with
    /// no paste. Used only by the confirm key (Enter/OK).
    pub(crate) fn commit_universal_and_close(&mut self) -> Task<Message> {
        if universal_in_shell_enabled() && self.data_input.entry_preset.is_some() {
            self.log_universal_foreground("commit");
        }
        self.apply_data_input_enter()
            .chain(self.close_data_input("preset_enter"))
            .chain(self.schedule_universal_paste())
    }

    fn on_mode_select_tap(&mut self, button: PadButton) -> Task<Message> {
        match button {
            PadButton::Cross => {
                let method = self.data_input.state.select.focused();
                crate::platform::trace::event(
                    crate::platform::trace::Lane::Platform,
                    "data_input.mode.select",
                )
                .field(
                    "method",
                    match method {
                        DataInputMethod::Keyboard => "keyboard",
                        DataInputMethod::Dictation => "dictation",
                    },
                )
                .emit();
                self.data_input.state.activate(method);
                self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
                if method == DataInputMethod::Dictation {
                    return self.start_data_input_dictation();
                }
                Task::none()
            }
            PadButton::Circle => self.close_data_input("mode_cancel"),
            _ => Task::none(),
        }
    }

    fn on_keyboard_tap(&mut self, button: PadButton) -> Task<Message> {
        let mut outputs: Vec<Output> = Vec::new();
        let mut task = Task::none();
        match button {
            PadButton::Cross => match self.commit_suggestion_if_focused() {
                Some(commit) => task = task.chain(commit),
                None => match self.data_input.state.keyboard.key() {
                    DataInputKey::Char(ch) => {
                        let ch = self.data_input.state.keyboard.apply_shift(ch);
                        outputs.push(Output::Text(ch))
                    }
                    DataInputKey::Space => outputs.push(Output::Space),
                    DataInputKey::Backspace => outputs.push(Output::Backspace),
                    DataInputKey::Enter => {
                        if self.data_input.entry_preset.is_some() {
                            task = task.chain(self.commit_universal_and_close());
                        } else {
                            task = task.chain(self.apply_data_input_enter());
                        }
                    }
                    DataInputKey::Layer => self.data_input.state.keyboard.toggle_layer(),
                    DataInputKey::Shift => {
                        let keyboard = &mut self.data_input.state.keyboard;
                        keyboard.shift_armed = !keyboard.shift_armed;
                    }
                    DataInputKey::Esc => {
                        task = task.chain(self.back_from_method("esc_key"));
                    }
                    DataInputKey::CaretLeft => {
                        task = task.chain(self.apply_caret_left());
                    }
                    DataInputKey::CaretRight => {
                        task = task.chain(self.apply_caret_right());
                    }
                },
            },
            // Direct bindings (badges): Square = Bksp, Triangle = Space,
            // L3 = Shift, L2 = layer, L1/R1 = caret, Options = Enter,
            // R3 = delivery flip (universal only), Circle = back.
            PadButton::Square => outputs.push(Output::Backspace),
            PadButton::Triangle => outputs.push(Output::Space),
            PadButton::L3 => {
                let keyboard = &mut self.data_input.state.keyboard;
                keyboard.shift_armed = !keyboard.shift_armed;
            }
            PadButton::L2 => self.data_input.state.keyboard.toggle_layer(),
            PadButton::L1 => {
                task = task.chain(self.apply_caret_left());
            }
            PadButton::R1 => {
                task = task.chain(self.apply_caret_right());
            }
            PadButton::Options => {
                if self.data_input.entry_preset.is_some() {
                    task = task.chain(self.commit_universal_and_close());
                } else {
                    task = task.chain(self.apply_data_input_enter());
                }
            }
            PadButton::R3 => {
                // Delivery flip is universal-only: field hosts have no
                // per-app identity to persist it under.
                if self.data_input.entry_preset.is_some() {
                    task = task.chain(self.flip_universal_delivery());
                }
            }
            // A finished keyboard commit dismisses the session; pre-commit
            // Circle steps back to the chooser on field flows.
            PadButton::Circle => return self.back_from_method("pad"),
            _ => {}
        }
        for output in outputs {
            task = task.chain(self.apply_data_input_output(output));
        }
        task
    }

    /// Move the overlay caret left and mirror it into the host field.
    /// CEF page fields own their caret, so nudge them with ArrowLeft;
    /// string drafts (URL, launcher, universal) already read the overlay
    /// caret on edit.
    fn apply_caret_left(&mut self) -> Task<Message> {
        self.data_input.state.keyboard.move_caret_left();
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.caret")
            .field("dir", "left")
            .field("caret", self.data_input.state.keyboard.caret as i64)
            .emit();
        if self.data_input.state.host_label == crate::ui::data_input::LABEL_BROWSER_PAGE {
            self.browser_text_caret("ArrowLeft");
        }
        // Immediate universal: move the game's caret too, so the on-card
        // mirror and the game stay in step.
        if self.data_input.entry_preset.is_some() && universal_live(self) {
            send_immediate_key(self, crate::platform::focus::VK_LEFT, "caret");
        }
        Task::none()
    }

    fn apply_caret_right(&mut self) -> Task<Message> {
        self.data_input.state.keyboard.move_caret_right();
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.caret")
            .field("dir", "right")
            .field("caret", self.data_input.state.keyboard.caret as i64)
            .emit();
        if self.data_input.state.host_label == crate::ui::data_input::LABEL_BROWSER_PAGE {
            self.browser_text_caret("ArrowRight");
        }
        if self.data_input.entry_preset.is_some() && universal_live(self) {
            send_immediate_key(self, crate::platform::focus::VK_RIGHT, "caret");
        }
        Task::none()
    }

    fn on_dictation_tap(&mut self, button: PadButton) -> Task<Message> {
        match button {
            PadButton::Cross => self.confirm_dictation_selection(),
            PadButton::Circle => self.cancel_dictation_layer("pad_cancel"),
            _ => Task::none(),
        }
    }

    /// Commit the focused suggestion's remainder, if the strip owns focus.
    /// Returns None when the grid owns focus (normal key path applies).
    /// A pinned stash chip at effective index 0 re-sends the full parked
    /// text instead of a completion remainder.
    fn commit_suggestion_if_focused(&mut self) -> Option<Task<Message>> {
        let idx = self.data_input.state.keyboard.suggest_focus?;
        if self.data_input.state.keyboard.stashed.is_some() && idx == 0 {
            let text = self
                .data_input
                .state
                .keyboard
                .stashed
                .take()
                .unwrap_or_default();
            if text.is_empty() {
                return None;
            }
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "osk.predict.commit",
            )
            .field("index", 0)
            .field("len", text.chars().count() as i64)
            .field("stashed", true)
            .emit();
            return Some(self.apply_data_input_text(&text));
        }
        let offset = usize::from(self.data_input.state.keyboard.stashed.is_some());
        let word = self
            .data_input
            .state
            .keyboard
            .suggestions
            .get(idx.saturating_sub(offset))
            .cloned()?;
        let prefix = self
            .data_input
            .state
            .keyboard
            .current_prefix()
            .to_lowercase();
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
        Some(self.apply_data_input_text(&suffix))
    }

    fn apply_data_input_output(&mut self, output: Output) -> Task<Message> {
        match output {
            Output::Text(ch) => self.apply_data_input_text(&ch.to_string()),
            Output::Space => self.apply_data_input_text(" "),
            Output::Backspace => self.apply_data_input_backspace(),
            Output::Enter => self.apply_data_input_enter(),
        }
    }

    fn apply_data_input_text(&mut self, text: &str) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.text")
            .field("target", self.data_input.state.host_label)
            .field("text", text)
            .emit();
        // Typing anything new in immediate mode discards the parked stash
        // (the user moved on). The stash commit path takes it first, so this
        // no-ops there.
        if self.data_input.entry_preset.is_some() && universal_live(self) {
            self.data_input.state.keyboard.stashed = None;
        }
        let Some(mut session) = self.data_input.session.take() else {
            return Task::none();
        };
        let task = session.insert_text(self, text);
        self.data_input.session = Some(session);
        self.data_input.state.keyboard.push_typed(text);
        self.refresh_suggestions();
        task
    }

    fn apply_data_input_backspace(&mut self) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.backspace")
            .field("target", self.data_input.state.host_label)
            .emit();
        // Same parked-stash rule as typing: editing discards it.
        if self.data_input.entry_preset.is_some() && universal_live(self) {
            self.data_input.state.keyboard.stashed = None;
        }
        let Some(mut session) = self.data_input.session.take() else {
            return Task::none();
        };
        let task = session.backspace(self);
        self.data_input.session = Some(session);
        self.data_input.state.keyboard.pop_typed();
        self.refresh_suggestions();
        task
    }

    /// Recompute strip completions from the tracked context. Emits a trace
    /// event only when suggestions exist, to keep the lane quiet.
    fn refresh_suggestions(&mut self) {
        self.data_input
            .state
            .keyboard
            .refresh_suggestions(&self.data_input.predictor);
        let count = self.data_input.state.keyboard.suggestions.len();
        if count > 0 {
            crate::platform::trace::event(
                crate::platform::trace::Lane::Platform,
                "osk.predict.suggest",
            )
            .field("count", count as i64)
            .emit();
        }
    }

    fn apply_data_input_enter(&mut self) -> Task<Message> {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "osk.enter")
            .field("target", self.data_input.state.host_label)
            .emit();
        let Some(mut session) = self.data_input.session.take() else {
            return Task::none();
        };
        let task = session.enter(self);
        self.data_input.session = Some(session);
        task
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
        // Spike witness: log the foreground around the restore attempt.
        if universal_in_shell_enabled() {
            self.log_universal_foreground("paste");
        }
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
    /// nothing was buffered (field flows never buffer). Immediate delivery
    /// skips this entirely: every key already reached the game, so an
    /// auto-paste would duplicate the text (the OK copy stays as a manual
    /// fallback).
    fn schedule_universal_paste(&self) -> Task<Message> {
        if universal_live(self) {
            return Task::none();
        }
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
                self.data_input.state.keyboard.push_typed(&candidate.text);
                self.refresh_suggestions();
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

    /// Circle in dictation steps back to the chooser on field flows and
    /// dismisses on direct preset flows.
    fn cancel_dictation_layer(&mut self, reason: &'static str) -> Task<Message> {
        if self.data_input.state.mode != DataInputMode::Dictation {
            return Task::none();
        }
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
        self.data_input.state.mode = DataInputMode::Dictation;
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
                if self.data_input.state.mode == DataInputMode::Dictation {
                    self.data_input.state.dictation.phase = DictationPhase::Loading;
                    self.data_input.state.dictation.status =
                        crate::ui::data_input::DictationStatus::Idle;
                    self.data_input.state.dictation.hypothesis.clear();
                    self.data_input.state.dictation.level = 0.0;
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
                self.data_input.state.dictation.status =
                    crate::ui::data_input::DictationStatus::Listening;
                self.data_input.state.dictation.hypothesis.clear();
                self.data_input.state.dictation.level = 0.0;
                if self.data_input.state.mode == DataInputMode::Dictation {
                    self.data_input.state.dictation.phase = DictationPhase::Listening;
                }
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
                if self.data_input.state.mode == DataInputMode::Dictation {
                    self.data_input.state.dictation.status =
                        crate::ui::data_input::DictationStatus::Idle;
                    self.data_input.state.dictation.phase = DictationPhase::Error(err);
                    self.data_input.state.dictation.candidates.clear();
                    self.data_input.state.dictation.selected = 0;
                } else {
                    self.data_input.state.dictation.status =
                        crate::ui::data_input::DictationStatus::Error(err);
                }
                Task::none()
            }
            SpeechEvent::Stopped => {
                self.data_input.speech = None;
                self.data_input.state.dictation.hypothesis.clear();
                self.data_input.state.dictation.level = 0.0;
                if self.data_input.state.mode == DataInputMode::Dictation
                    && matches!(
                        self.data_input.state.dictation.phase,
                        DictationPhase::Loading | DictationPhase::Listening
                    )
                {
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

        // A final result while the keyboard/chooser owns the pad still needs
        // explicit review: enter dictation to present it for choice.
        if self.data_input.state.mode != DataInputMode::Dictation {
            if candidates.is_empty() {
                return Task::none();
            }
            self.data_input.state.mode = DataInputMode::Dictation;
            self.data_input.state.dictation.reset();
            self.data_input.nav_epoch = self.data_input.nav_epoch.wrapping_add(1);
        }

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
