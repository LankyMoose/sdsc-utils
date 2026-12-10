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
    Shift,
    Esc,
    CaretLeft,
    CaretRight,
}

const ALPHA: &[&[DataInputKey]] = &[
    &[
        DataInputKey::Esc,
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
        DataInputKey::Backspace,
    ],
    &[
        DataInputKey::Shift,
        DataInputKey::Char('a'),
        DataInputKey::Char('s'),
        DataInputKey::Char('d'),
        DataInputKey::Char('f'),
        DataInputKey::Char('g'),
        DataInputKey::Char('h'),
        DataInputKey::Char('j'),
        DataInputKey::Char('k'),
        DataInputKey::Char('l'),
        DataInputKey::Char(','),
        DataInputKey::Enter,
    ],
    &[
        DataInputKey::Char('z'),
        DataInputKey::Char('x'),
        DataInputKey::Char('c'),
        DataInputKey::Char('v'),
        DataInputKey::Char('b'),
        DataInputKey::Char('n'),
        DataInputKey::Char('m'),
        DataInputKey::Char('.'),
        DataInputKey::Char('?'),
        DataInputKey::Char('!'),
    ],
    &[
        DataInputKey::Layer,
        DataInputKey::Space,
        DataInputKey::CaretLeft,
        DataInputKey::CaretRight,
    ],
];

const SYMBOL: &[&[DataInputKey]] = &[
    &[
        DataInputKey::Esc,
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
        DataInputKey::Backspace,
    ],
    &[
        DataInputKey::Char('!'),
        DataInputKey::Char('@'),
        DataInputKey::Char('#'),
        DataInputKey::Char('$'),
        DataInputKey::Char('^'),
        DataInputKey::Char('&'),
        DataInputKey::Char('_'),
        DataInputKey::Char('-'),
        DataInputKey::Char('='),
        DataInputKey::Char('+'),
        DataInputKey::Enter,
    ],
    &[
        DataInputKey::Char(';'),
        DataInputKey::Char(':'),
        DataInputKey::Char('('),
        DataInputKey::Char(')'),
        DataInputKey::Char('\''),
        DataInputKey::Char('"'),
        DataInputKey::Char('<'),
        DataInputKey::Char('>'),
        DataInputKey::Char('*'),
        DataInputKey::Char('/'),
    ],
    &[
        DataInputKey::Layer,
        DataInputKey::Space,
        DataInputKey::CaretLeft,
        DataInputKey::CaretRight,
    ],
];

#[derive(Debug, Clone, Default)]
pub struct QwertyKeyboard {
    pub focus: usize,
    pub layer: Layer,
}

/// Normalized grid width in columns. Rows 0/1 span it exactly with
/// single-wide keys; row 2 (10 keys) is visually centered with a one-column
/// gap on each side; the bottom row is Layer + wide Space + caret pair.
pub const GRID_COLS: usize = 12;

impl QwertyKeyboard {
    pub fn new() -> Self {
        let mut keyboard = Self::default();
        keyboard.reset();
        keyboard
    }

    pub fn reset(&mut self) {
        // Initial focus is the first character key, not Esc: opening the
        // keyboard must type on first Cross, matching the pre-grid layout.
        // Esc stays one Left step away (with row wrap to Bksp beyond it).
        self.focus = self
            .rows()
            .iter()
            .flat_map(|row| row.iter())
            .position(|key| matches!(key, DataInputKey::Char(_)))
            .unwrap_or(0);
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
            .unwrap_or(DataInputKey::Esc)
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

    /// Column span of a key in the normalized grid. Only Space absorbs its
    /// row's remainder (bottom row); every other key is single-wide.
    pub fn key_span(&self, row: usize, index: usize) -> usize {
        let keys = self.rows()[row];
        match keys[index] {
            DataInputKey::Space => {
                let fixed = keys
                    .iter()
                    .filter(|key| !matches!(key, DataInputKey::Space))
                    .count();
                GRID_COLS.saturating_sub(fixed).max(1)
            }
            _ => 1,
        }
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
        let _ = layer;
        match self {
            DataInputKey::Char(ch) => ch.to_string(),
            DataInputKey::Space => "Space".to_string(),
            DataInputKey::Backspace => "Bksp".to_string(),
            DataInputKey::Enter => "Enter".to_string(),
            DataInputKey::Layer => "&123".to_string(),
            DataInputKey::Shift => "Shift".to_string(),
            DataInputKey::Esc => "Esc".to_string(),
            DataInputKey::CaretLeft => "<".to_string(),
            DataInputKey::CaretRight => ">".to_string(),
        }
    }

    /// Center icon for the special keys (replaces the text indicator; the
    /// pad-binding badge stays in the corner).
    pub fn icon(self) -> Option<&'static str> {
        match self {
            DataInputKey::Backspace => Some(crate::ui::svg_icon::DELETE_SVG),
            DataInputKey::Shift => Some(crate::ui::svg_icon::SHIFT_SVG),
            DataInputKey::Enter => Some(crate::ui::svg_icon::OPTIONS_SVG),
            _ => None,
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
        // Esc sits left of Q; Left wraps past it to Bksp.
        qwerty.move_focus(Dir::Left);
        assert_eq!(qwerty.focus_key(), DataInputKey::Esc);
        qwerty.move_focus(Dir::Left);
        assert_eq!(qwerty.focus_key(), DataInputKey::Backspace);
        // Right column runs Bksp -> Enter -> ! -> caret-right down the grid.
        qwerty.move_focus(Dir::Down);
        assert_eq!(qwerty.focus_key(), DataInputKey::Enter);
        qwerty.move_focus(Dir::Down);
        // Row 2 has 10 keys; column clamps to its last key.
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('!'));
        qwerty.move_focus(Dir::Down);
        assert_eq!(qwerty.focus_key(), DataInputKey::CaretRight);
        qwerty.move_focus(Dir::Up);
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('v'));
        qwerty.toggle_layer();
        assert_eq!(qwerty.layer, Layer::Symbol);
        assert!(qwerty.focus < qwerty.key_count());
        assert_eq!(DataInputKey::Layer.label(qwerty.layer), "&123");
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
        assert_eq!(qwerty.focus_pos(), (0, 1));
        qwerty.move_focus(Dir::Down);
        qwerty.move_focus(Dir::Right);
        qwerty.move_focus(Dir::Right);
        assert_eq!(qwerty.focus_pos(), (1, 3));
        assert_eq!(qwerty.focus_key(), DataInputKey::Char('d'));
    }

    #[test]
    fn grid_rows_span_twelve_columns() {
        fn row_width(qwerty: &QwertyKeyboard, row: usize) -> usize {
            (0..qwerty.rows()[row].len())
                .map(|i| qwerty.key_span(row, i))
                .sum()
        }
        let qwerty = QwertyKeyboard::new();
        // Rows 0/1 are full; row 2 is centered (10 + gaps); bottom is wide Space.
        assert_eq!(row_width(&qwerty, 0), GRID_COLS);
        assert_eq!(row_width(&qwerty, 1), GRID_COLS);
        assert_eq!(qwerty.rows()[2].len(), 10);
        assert_eq!(row_width(&qwerty, 3), GRID_COLS);
        assert_eq!(qwerty.key_span(3, 1), 9);
        let mut symbol = QwertyKeyboard::new();
        symbol.toggle_layer();
        assert_eq!(row_width(&symbol, 0), GRID_COLS);
        // Symbol row 1 is 11 keys + a leading visual gap.
        assert_eq!(symbol.rows()[1].len(), 11);
        assert_eq!(symbol.rows()[2].len(), 10);
        assert_eq!(row_width(&symbol, 3), GRID_COLS);
        assert_eq!(symbol.key_span(3, 1), 9);
    }
}
