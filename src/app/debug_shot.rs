//! Debug-only window screenshots for visual QA and replay flows.
//!
//! The replay `screenshot` step can name any shell/utility window
//! (`target`), override its settle delay (`delay_ms`), and tag the file
//! (`label`). Shots land in `<data>/shots/shot-<label>-<ms>.png`, the same
//! directory the Browser and data-input QA shots use.
//!
//! Use `SDSC_DEBUG_SHELL_PROGRESS=0.5` to freeze the Home/Browser shell pose
//! for a deterministic transition frame.

use super::{App, Message};
use iced::Task;
use iced::window;

/// Window a debug screenshot should capture. Parsed from the replay
/// `screenshot` step's `target` param; defaults to the Browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugShotTarget {
    Home,
    Browser,
    Launcher,
    Popup,
    Settings,
    DataInput,
}

impl DebugShotTarget {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "home" => Some(Self::Home),
            "browser" => Some(Self::Browser),
            "launcher" => Some(Self::Launcher),
            "popup" => Some(Self::Popup),
            "settings" | "configure" => Some(Self::Settings),
            "osk" | "data_input" => Some(Self::DataInput),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Browser => "browser",
            Self::Launcher => "launcher",
            Self::Popup => "popup",
            Self::Settings => "settings",
            Self::DataInput => "osk",
        }
    }
}

impl App {
    /// Live window id for `target`, if that window exists right now.
    pub(crate) fn debug_shot_window(&self, target: DebugShotTarget) -> Option<window::Id> {
        match target {
            DebugShotTarget::Home => self.home_window,
            DebugShotTarget::Browser => self.browser_window,
            DebugShotTarget::Launcher => self.launcher_window,
            DebugShotTarget::Popup => self.popup_window,
            DebugShotTarget::Settings => self.configure_window,
            DebugShotTarget::DataInput => self.data_input.window,
        }
    }

    /// Capture `target` exactly as rendered. The screenshot lands back as
    /// [`Message::DebugShot`] and is persisted by [`Self::save_debug_shot`].
    pub(crate) fn capture_debug_window(
        &mut self,
        target: DebugShotTarget,
        label: String,
    ) -> Task<Message> {
        let Some(win) = self.debug_shot_window(target) else {
            crate::platform::app_log::warn(format!(
                "debug-shot skipped target={} (no window)",
                target.label()
            ));
            return Task::done(Message::ReplayCaptureDone);
        };
        iced::window::screenshot(win)
            .map(move |shot| Message::DebugShot(target, label.clone(), shot))
    }

    /// Persist a named-window screenshot to `<data>/shots`.
    pub(crate) fn save_debug_shot(
        &mut self,
        target: DebugShotTarget,
        label: String,
        shot: iced::window::Screenshot,
    ) -> Task<Message> {
        let (w, h) = (shot.size.width, shot.size.height);
        let scale = shot.scale_factor;
        let rgba = shot.rgba.to_vec();
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let label = if label.trim().is_empty() {
            target.label().to_string()
        } else {
            label
        };
        Task::perform(
            super::spawn_blocking(move || {
                let dir = crate::persist::paths::data_dir().join("shots");
                if let Err(err) = std::fs::create_dir_all(&dir) {
                    crate::platform::app_log::warn(format!(
                        "debug-shot skipped: cannot create {dir:?}: {err}"
                    ));
                    return;
                }
                let path = dir.join(format!("shot-{label}-{ms}.png"));
                match image::save_buffer(&path, &rgba, w, h, image::ColorType::Rgba8) {
                    Ok(()) => crate::platform::app_log::info(format!(
                        "debug-shot saved target={} label={} path={} size={w}x{h} scale={scale}",
                        target.label(),
                        label,
                        path.display()
                    )),
                    Err(err) => crate::platform::app_log::warn(format!(
                        "debug-shot failed path={}: {err}",
                        path.display()
                    )),
                }
            }),
            |_| Message::ReplayCaptureDone,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_parse_for_qa_contract() {
        assert_eq!(DebugShotTarget::parse("home"), Some(DebugShotTarget::Home));
        assert_eq!(
            DebugShotTarget::parse("browser"),
            Some(DebugShotTarget::Browser)
        );
        assert_eq!(
            DebugShotTarget::parse("launcher"),
            Some(DebugShotTarget::Launcher)
        );
        assert_eq!(
            DebugShotTarget::parse("popup"),
            Some(DebugShotTarget::Popup)
        );
        assert_eq!(
            DebugShotTarget::parse("settings"),
            Some(DebugShotTarget::Settings)
        );
        assert_eq!(
            DebugShotTarget::parse("configure"),
            Some(DebugShotTarget::Settings)
        );
        assert_eq!(
            DebugShotTarget::parse("osk"),
            Some(DebugShotTarget::DataInput)
        );
        assert_eq!(
            DebugShotTarget::parse("data_input"),
            Some(DebugShotTarget::DataInput)
        );
        assert_eq!(DebugShotTarget::parse("nope"), None);
    }
}
