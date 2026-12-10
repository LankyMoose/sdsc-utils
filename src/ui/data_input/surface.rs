//! Pull-model wrapper for the system data-input overlay.
//!
//! The input card is built by [`super::view`]; this widget owns the
//! per-window analog poll. It reads the shared [`DataInputSlot`] at redraw
//! time, runs the shared [`NavDispatcher`], and publishes only discrete move
//! messages. No app message is produced per pad sample.

use super::{DataInputMessage, DataInputState, view};
use crate::domain::pad::{DataInputSlot, NavAction, NavReading, dpad_only};
use iced::advanced::Shell;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{self, Tree, Widget, tree};
use iced::{Element, Event, Rectangle, Size, mouse};
use std::sync::Arc;
use std::time::Instant;

/// Wrap the data-input view in the pull-model analog widget.
pub fn surface<'a>(
    state: &'a DataInputState,
    slot: Arc<DataInputSlot>,
    epoch: u64,
) -> Element<'a, DataInputMessage> {
    DataInputSurface {
        content: view(state),
        slot,
        open: state.open,
        epoch,
    }
    .into()
}

pub struct DataInputSurface<'a> {
    content: Element<'a, DataInputMessage>,
    slot: Arc<DataInputSlot>,
    open: bool,
    epoch: u64,
}

#[derive(Default)]
pub struct SurfaceState {
    last_seq: u64,
    was_open: bool,
    nav: crate::domain::navigation::NavDispatcher,
    /// Last poll saw a non-neutral pad; keep polling even if the slot seq
    /// stalls so repeat cadence still fires from the widget clock.
    last_active: bool,
    epoch: Option<u64>,
}

impl SurfaceState {
    fn reset(&mut self) {
        self.nav.prepare_on_open(false);
        self.last_seq = 0;
        self.last_active = false;
        self.epoch = None;
    }
}

impl Widget<DataInputMessage, iced::Theme, iced::Renderer> for DataInputSurface<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SurfaceState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SurfaceState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<iced::Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut Shell<'_, DataInputMessage>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<SurfaceState>();
        if self.open {
            if !state.was_open || state.epoch != Some(self.epoch) {
                state.reset();
                state.epoch = Some(self.epoch);
            }
            state.was_open = true;
            let (seq, readings) = self.slot.read();
            let changed = seq != state.last_seq;
            if changed {
                state.last_seq = seq;
            }
            if changed || state.last_active {
                state.last_active = readings
                    .iter()
                    .any(|reading| !crate::domain::pad::sample_nav_resting(&reading.sample));
                self.poll(state, &readings, shell);
            }
        } else if state.was_open {
            state.was_open = false;
            state.reset();
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }
}

impl DataInputSurface<'_> {
    fn poll(
        &self,
        state: &mut SurfaceState,
        readings: &[NavReading],
        shell: &mut Shell<'_, DataInputMessage>,
    ) {
        if readings.is_empty() {
            return;
        }
        let now = Instant::now();
        let masked: Vec<NavReading> = readings
            .iter()
            .cloned()
            .map(|mut reading| {
                reading.sample = dpad_only(&reading.sample);
                reading
            })
            .collect();
        let mut emitted = false;
        let tick = state.nav.tick(&masked, now, true, true);
        if let Some(action) = tick.action
            && let Some(pad) = tick.action_pad
            && matches!(
                action,
                NavAction::Up | NavAction::Down | NavAction::Left | NavAction::Right
            )
        {
            emitted = true;
            shell.publish(DataInputMessage::Move {
                pad,
                direction: action,
            });
        }
        // Own the poll cadence while a D-pad direction is held; stop at rest
        // so a static overlay never repaints. The pad edge stream is
        // change-gated, so this keeps repeat cadence alive without per-sample
        // app messages.
        if emitted
            || readings
                .iter()
                .any(|reading| !crate::domain::pad::sample_nav_resting(&reading.sample))
        {
            crate::ui::pull::FrameDemand::next(Instant::now()).request(shell);
        }
    }
}

impl<'a> From<DataInputSurface<'a>> for Element<'a, DataInputMessage> {
    fn from(value: DataInputSurface<'a>) -> Self {
        Element::new(value)
    }
}
