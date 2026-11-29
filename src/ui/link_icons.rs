//! Shared USB / Bluetooth link badges for controller rows.
//!
//! Only the links currently proven for the pad are drawn, in stable
//! USB-then-Bluetooth order. A Bluetooth-only pad shows one glyph; a dual-link
//! pad shows both. A remembered disconnected row keeps its last-known link(s)
//! in a muted color.

use crate::controller::model::Links;
use crate::ui::svg_icon;
use iced::widget::{row, svg};
use iced::{Color, Element, Length};

/// Render the active link badges (no messages; safe to embed in any surface).
pub fn link_icons<'a, Message: 'a>(links: Links, size: f32, color: Color) -> Element<'a, Message> {
    let mut icons = row![].spacing(4).align_y(iced::Alignment::Center);
    for (source, on) in [
        (svg_icon::USB_SVG, links.has_usb()),
        (svg_icon::BLUETOOTH_SVG, links.has_bluetooth()),
    ] {
        if !on {
            continue;
        }
        icons = icons.push(
            svg(svg::Handle::from_memory(source.as_bytes()))
                .width(Length::Fixed(size))
                .height(Length::Fixed(size))
                .style(move |_theme, _status| svg::Style { color: Some(color) }),
        );
    }
    icons.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_link_sets_compose() {
        for links in [Links::NONE, Links::USB, Links::BLUETOOTH, Links::BOTH] {
            let _: Element<'_, ()> = link_icons(links, 13.0, Color::WHITE);
        }
    }
}
