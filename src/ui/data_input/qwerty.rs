//! Controller keyboard: D-pad focus + Cross activate.
//!
//! One half of the system data-input overlay (the other half is dictation).
//! Keys emit semantic output; routing and close policy live with the caller.

use super::{Dir, Layer};

/// One keyboard key. Character keys commit text; the rest are control actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataInputKey {
    Char(char),
    Space,
    Backspace,
    Enter,
    Layer,
    Close,
}

const ALPHA: &[&[DataInputKey]] = &[
    &[
        DataInputKey::Char('q'),
        DataInputKey::Char('w'),
        DataInputKey::Char('e'),
        DataInputKey::Char('r'),
        DataInputKey::Char('t'),
        DataInputKey::Char('y'),
        DataInputKey::Char('u'),
        DataInputKey::Char('i'),
        DataInputKey::Char('o'),
        DataInputKey::Char('p'),
    ],
    &[
        DataInputKey::Char('a'),
        DataInputKey::Char('s'),
        DataInputKey::Char('d'),
        DataInputKey::Char('f'),
        DataInputKey::Char('g'),
        DataInputKey::Char('h'),
        DataInputKey::Char('j'),
        DataInputKey::Char('k'),
        DataInputKey::Char('l'),
    ],
    &[
        DataInputKey::Char('z'),
        DataInputKey::Char('x'),
        DataInputKey::Char('c'),
        DataInputKey::Char('v'),
        DataInputKey::Char('b'),
        DataInputKey::Char('n'),
        DataInputKey::Char('m'),
    ],
    &[
        DataInputKey::Layer,
        DataInputKey::Space,
        DataInputKey::Backspace,
        DataInputKey::Enter,
        DataInputKey::Close,
    ],
];

const SYMBOL: &[&[DataInputKey]] = &[
    &[
        DataInputKey::Char('1'),
        DataInputKey::Char('2'),
        DataInputKey::Char('3'),
        DataInputKey::Char('4'),
        DataInputKey::Char('5'),
        DataInputKey::Char('6'),
        DataInputKey::Char('7'),
        DataInputKey::Char('8'),
        DataInputKey::Char('9'),
        DataInputKey::Char('0'),
    ],
    &[
        DataInputKey::Char('-'),
        DataInputKey::Char('/'),
        DataInputKey::Char(':'),
        DataInputKey::Char(';'),
        DataInputKey::Char('('),
        DataInputKey::Char(')'),
        DataInputKey::Char('$'),
        DataInputKey::Char('&'),
        DataInputKey::Char('@'),
        DataInputKey::Char('"'),
    ],
    &[
        DataInputKey::Char('.'),
        DataInputKey::Char(','),
        DataInputKey::Char('?'),
        DataInputKey::Char('!'),
        DataInputKey::Char('\''),
        DataInputKey::Char('#'),
        DataInputKey::Char('%'),
        DataInputKey::Char('+'),
        DataInputKey::Char('='),
    ],
    &[
        DataInputKey::Layer,
        DataInputKey::Space,
        DataInputKey::Backspace,
        DataInputKey::Enter,
        DataInputKey::Close,
    ],
];

#[derive(Debug, Clone, Default)]
pub struct QwertyKeyboard {
    pub focus: usize,
    pub layer: Layer,
}

impl QwertyKeyboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.focus = 0;
    }

    pub fn rows(&self) -> &'static [&'static [DataInputKey]] {
        match self.layer {
            Layer::Alpha => ALPHA,
            Layer::Symbol => SYMBOL,
        }
    }

    pub fn key_count(&self) -> usize {
        self.rows().iter().map(|row| row.len()).sum()
    }

    pub fn focus_key(&self) -> DataInputKey {
        self.rows()
            .iter()
            .flat_map(|row| row.iter().copied())
            .nth(self.focus)
            .unwrap_or(DataInputKey::Close)
    }

    /// Grid position of the focus cursor as (row, col).
    pub fn focus_pos(&self) -> (usize, usize) {
        let mut start = 0;
        for (r, row) in self.rows().iter().enumerate() {
            if self.focus < start + row.len() {
                return (r, self.focus - start);
            }
            start += row.len();
        }
        (0, 0)
    }

    pub fn move_focus(&mut self, direction: Dir) {
        let rows = self.rows();
        let mut start = 0;
        let mut position = (0usize, 0usize);
        for (r, row) in rows.iter().enumerate() {
            if self.focus < start + row.len() {
                position = (r, self.focus - start);
                break;
            }
            start += row.len();
        }
        let (mut row, mut col) = position;
        match direction {
            Dir::Left => {
                let len = rows[row].len();
                col = if col == 0 { len - 1 } else { col - 1 };
            }
            Dir::Right => {
                let len = rows[row].len();
                col = (col + 1) % len;
            }
            Dir::Up => {
                row = row.saturating_sub(1);
                col = col.min(rows[row].len() - 1);
            }
            Dir::Down => {
                row = (row + 1).min(rows.len() - 1);
                col = col.min(rows[row].len() - 1);
            }
        }
        self.focus = rows.iter().take(row).map(|r| r.len()).sum::<usize>() + col;
    }

    pub fn toggle_layer(&mut self) {
        self.layer = match self.layer {
            Layer::Alpha => Layer::Symbol,
            Layer::Symbol => Layer::Alpha,
        };
        self.focus = self.focus.min(self.key_count().saturating_sub(1));
    }
}

impl DataInputKey {
    pub fn label(self, layer: Layer) -> String {
        match self {
            DataInputKey::Char(ch) => ch.to_string(),
            DataInputKey::Space => "Space".to_string(),
            DataInputKey::Backspace => "Bksp".to_string(),
            DataInputKey::Enter => "Enter".to_string(),
            DataInputKey::Layer => match layer {
                Layer::Alpha => "123".to_string(),
                Layer::Symbol => "abc".to_string(),
            },
            DataInputKey::Close => "Close".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_wraps_rows_and_layers_stay_in_range() {
        let mut qwerty = QwertyKeyboard::new();
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('q'));
        qwerty.move_focus(Dir::Left);
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('p'));
        qwerty.move_focus(Dir::Down);
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('l'));
        qwerty.move_focus(Dir::Down);
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('m'));
        qwerty.move_focus(Dir::Down);
        assert_eq!(qwerty.focus_key(), DataInputKey::Close);
        qwerty.move_focus(Dir::Up);
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('b'));
        qwerty.toggle_layer();
        assert_eq!(qwerty.layer, Layer::Symbol);
        assert!(qwerty.focus < qwerty.key_count());
        assert_eq!(DataInputKey::Layer.label(qwerty.layer), "abc");
    }

    #[test]
    fn reset_returns_to_the_first_key() {
        let mut qwerty = QwertyKeyboard::new();
        qwerty.move_focus(Dir::Down);
        qwerty.move_focus(Dir::Right);
        assert_ne!(qwerty.focus_key(), DataInputKey::Char('q'));
        qwerty.reset();
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('q'));
    }

    #[test]
    fn focus_pos_tracks_rows_and_cols() {
        let mut qwerty = QwertyKeyboard::new();
        assert_eq!(qwerty.focus_pos(), (0, 0));
        qwerty.move_focus(Dir::Down);
        qwerty.move_focus(Dir::Right);
        qwerty.move_focus(Dir::Right);
        assert_eq!(qwerty.focus_pos(), (1, 2));
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('d'));
    }
}
