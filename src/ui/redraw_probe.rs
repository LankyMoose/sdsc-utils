//! Debug-only actual-redraw probe.
//!
//! iced does not expose per-window paint counts; a thin wrapper widget sees
//! `RedrawRequested` in `Widget::update`, which is exactly one present request
//! per window. Wraps every window root in debug builds only.

use crate::platform::redraw_stats;
use iced::advanced::widget::{self, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, layout, overlay, renderer};
use iced::{Element, Event, Rectangle, Size, Vector, mouse, window};

pub fn probe<'a, Message: 'a>(
    id: window::Id,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    Probe { id, content }.into()
}

struct Probe<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    id: window::Id,
    content: Element<'a, Message, Theme, Renderer>,
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for Probe<'_, Message, Theme, Renderer>
where
    Renderer: iced::advanced::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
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
        renderer: &Renderer,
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
        layout: layout::Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            redraw_stats::note_redraw(self.id);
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
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: layout::Layout<'_>,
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
        layout: layout::Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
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
        layout: layout::Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: layout::Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        // Transparent wrapper: child overlays (`Float` pressed glyphs, strip
        // travel, position-bar exits, tooltips) must reach the renderer.
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<Probe<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
    Theme: 'a,
    Renderer: iced::advanced::Renderer + 'a,
{
    fn from(value: Probe<'a, Message, Theme, Renderer>) -> Self {
        Self::new(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::advanced::widget::Tree;
    use iced::widget::{Float, text};
    use iced::{Element, Size, Vector};

    /// The probe is a transparent window wrapper. If it does not forward
    /// child overlays, every `Float` in the app (pressed hint glyphs, strip
    /// travel, position-bar exits) silently disappears while floating.
    #[test]
    fn probe_forwards_float_overlays() {
        let content: Element<'_, (), iced::Theme, ()> = Float::new(text("x")).scale(1.1).into();
        let mut probe: Element<'_, (), iced::Theme, ()> = Probe {
            id: window::Id::unique(),
            content,
        }
        .into();
        let mut tree = Tree::new(&probe);
        let node = layout::Node::new(Size::new(32.0, 32.0));
        let viewport = Rectangle::with_size(Size::new(200.0, 200.0));
        assert!(
            probe
                .as_widget_mut()
                .overlay(
                    &mut tree,
                    layout::Layout::new(&node),
                    &(),
                    &viewport,
                    Vector::ZERO,
                )
                .is_some(),
            "the window probe must forward child overlays"
        );
    }
}
