//! Semantic action dispatch for hosted apps.
//!
//! Apps declare actions; the OS owns the controller binding table and sends
//! `ActionInvoked { id }`. Central dispatch validates enabled state and routes
//! through a consumer-owned [`HostedApp`] handler — it does not branch on
//! concrete app ids.

use super::{App, Message};
use crate::domain::pad::{PadButton, PadButtonAction};
use crate::hosted::{ActionInvoked, AppSpec};
use iced::Task;

/// One OS-owned controller binding. Apps never see the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionBinding {
    pub button: PadButton,
    pub action: &'static str,
}

/// Consumer-owned hosted action surface.
///
/// Spec building, enabled-state logic, and action dispatch live behind this
/// seam so central dispatch stays app-agnostic.
pub(crate) trait HostedApp {
    fn app_id(&self) -> &'static str;
    fn bindings(&self) -> &'static [ActionBinding];
    fn spec(&self, app: &App) -> AppSpec;
    fn invoke(&self, app: &mut App, action: &str) -> Task<Message>;
}

/// Resolve a source-side tap to a semantic action using the handler's binding
/// table. Returns `None` when the tap is not bound for this app.
pub(crate) fn resolve_tap<H: HostedApp>(
    handler: &H,
    actions: &[crate::domain::pad::PadAction],
) -> Option<ActionInvoked> {
    actions.iter().find_map(|action| {
        if action.action != PadButtonAction::Tap {
            return None;
        }
        handler
            .bindings()
            .iter()
            .find(|binding| binding.button == action.button)
            .map(|binding| ActionInvoked::new(handler.app_id(), binding.action))
    })
}

/// Validate and dispatch a semantic action through the consumer-owned handler.
///
/// The spec is the authority for enabled state; disabled or unknown actions are
/// ignored and traced.
pub(crate) fn invoke<H: HostedApp>(
    handler: &H,
    app: &mut App,
    invoked: ActionInvoked,
) -> Task<Message> {
    if invoked.app.as_str() != handler.app_id() {
        crate::platform::trace::event(crate::platform::trace::Lane::Platform, "app.action")
            .field("app", invoked.app.as_str())
            .field("action", &invoked.action)
            .field("known_app", false)
            .emit();
        return Task::none();
    }
    let spec = handler.spec(app);
    let enabled = spec.action_enabled(&invoked.action);
    crate::platform::trace::event(crate::platform::trace::Lane::Platform, "app.action")
        .field("app", invoked.app.as_str())
        .field("action", &invoked.action)
        .field("known_app", true)
        .field("enabled", enabled)
        .emit();
    if !enabled {
        return Task::none();
    }
    handler.invoke(app, &invoked.action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosted::{
        ActionSpec, AppId, CONTRACT_VERSION, Capabilities, LifecycleSpec, Manifest, SurfaceKind,
        SurfaceSpec, TextSessionState,
    };

    struct TestApp;

    impl HostedApp for TestApp {
        fn app_id(&self) -> &'static str {
            "test"
        }

        fn bindings(&self) -> &'static [ActionBinding] {
            const BINDINGS: [ActionBinding; 2] = [
                ActionBinding {
                    button: PadButton::L1,
                    action: "back",
                },
                ActionBinding {
                    button: PadButton::R1,
                    action: "forward",
                },
            ];
            &BINDINGS
        }

        fn spec(&self, _app: &App) -> AppSpec {
            AppSpec {
                contract: CONTRACT_VERSION,
                manifest: Manifest {
                    id: AppId::new("test"),
                    name: "Test".to_string(),
                    icon: None,
                    version: "0".to_string(),
                    capabilities: Capabilities {
                        native_surface: true,
                        semantic_actions: true,
                        text_session: false,
                    },
                },
                surface: SurfaceSpec {
                    id: "page".to_string(),
                    kind: SurfaceKind::Native,
                    label: "Page".to_string(),
                },
                actions: vec![
                    ActionSpec {
                        id: "back".to_string(),
                        label: "Back".to_string(),
                        enabled: true,
                    },
                    ActionSpec {
                        id: "forward".to_string(),
                        label: "Forward".to_string(),
                        enabled: false,
                    },
                ],
                text_session: TextSessionState::Inactive,
                lifecycle: LifecycleSpec { os_owned: true },
            }
        }

        fn invoke(&self, _app: &mut App, _action: &str) -> Task<Message> {
            Task::none()
        }
    }

    #[test]
    fn resolve_tap_maps_bound_button() {
        let handler = TestApp;
        let taps = [crate::domain::pad::PadAction {
            pad: crate::domain::pad::PadId("p1".into()),
            button: PadButton::L1,
            action: PadButtonAction::Tap,
        }];
        let invoked = resolve_tap(&handler, &taps).expect("bound tap");
        assert_eq!(invoked.app.as_str(), "test");
        assert_eq!(invoked.action, "back");
        assert!(
            resolve_tap(
                &handler,
                &[crate::domain::pad::PadAction {
                    pad: crate::domain::pad::PadId("p1".into()),
                    button: PadButton::Cross,
                    action: PadButtonAction::Tap,
                }]
            )
            .is_none()
        );
    }

    #[test]
    fn resolve_tap_ignores_non_tap_actions() {
        let handler = TestApp;
        let actions = [crate::domain::pad::PadAction {
            pad: crate::domain::pad::PadId("p1".into()),
            button: PadButton::L1,
            action: PadButtonAction::Hold,
        }];
        assert!(resolve_tap(&handler, &actions).is_none());
    }

    #[test]
    fn bound_tap_is_gated_by_spec_enabled_state() {
        let handler = TestApp;
        let taps = [crate::domain::pad::PadAction {
            pad: crate::domain::pad::PadId("p1".into()),
            button: PadButton::R1,
            action: PadButtonAction::Tap,
        }];
        let invoked = resolve_tap(&handler, &taps).expect("bound tap");
        let spec = AppSpec {
            contract: CONTRACT_VERSION,
            manifest: Manifest {
                id: AppId::new("test"),
                name: "Test".to_string(),
                icon: None,
                version: "0".to_string(),
                capabilities: Capabilities {
                    native_surface: true,
                    semantic_actions: true,
                    text_session: false,
                },
            },
            surface: SurfaceSpec {
                id: "page".to_string(),
                kind: SurfaceKind::Native,
                label: "Page".to_string(),
            },
            actions: vec![ActionSpec {
                id: "forward".to_string(),
                label: "Forward".to_string(),
                enabled: false,
            }],
            text_session: TextSessionState::Inactive,
            lifecycle: LifecycleSpec { os_owned: true },
        };
        assert!(!spec.action_enabled(&invoked.action));
    }
}
