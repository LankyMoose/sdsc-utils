//! Dictation entry: one-shot speech-to-text with explicit candidate choice.
//!
//! One half of the system data-input overlay (the other half is the controller
//! keyboard). Dictation runs until the backend finalizes an utterance, then
//! presents ranked candidates; the user commits one explicitly or discards.
//! There is no auto-commit and no typing while listening.

use super::{Dir, candidate_row_style};
use crate::ui::theme;
use iced::widget::{column, container, row, space, text};
use iced::{Alignment, Element, Fill, Length};

/// Dictation worker state shown in the overlay. Owned by the app/speech
/// worker; this view only renders it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DictationStatus {
    #[default]
    Idle,
    Listening,
    Processing,
    Error(String),
    Unavailable(String),
}

/// Phase of the one-shot dictation flow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DictationPhase {
    #[default]
    Loading,
    Listening,
    Reviewing,
    NoSpeech,
    Error(String),
}

/// UI state for the one-shot dictation flow.
#[derive(Debug, Clone, Default)]
pub struct DictationState {
    pub status: DictationStatus,
    /// Latest interim hypothesis while listening. Cleared on stop/close.
    pub hypothesis: String,
    /// Real mic input level (0.0..=1.0), throttled from the speech backend.
    pub level: f32,
    pub phase: DictationPhase,
    pub candidates: Vec<crate::speech::SpeechCandidate>,
    pub selected: usize,
}

impl DictationState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.status = DictationStatus::Idle;
        self.hypothesis.clear();
        self.level = 0.0;
        self.phase = DictationPhase::Loading;
        self.candidates.clear();
        self.selected = 0;
    }

    /// Rows the D-pad can focus in the current phase: candidates while
    /// reviewing, Retry/Back while empty or failed, none while capturing.
    pub fn row_count(&self) -> usize {
        match self.phase {
            DictationPhase::Reviewing => self.candidates.len(),
            DictationPhase::NoSpeech | DictationPhase::Error(_) => 2, // Retry / Back
            DictationPhase::Loading | DictationPhase::Listening => 0,
        }
    }

    /// Move the selection cursor. Clamped; boundary moves are silent.
    pub fn move_selection(&mut self, direction: Dir) {
        if self.row_count() == 0 {
            return;
        }
        match direction {
            Dir::Up => {
                self.selected = self.selected.saturating_sub(1);
            }
            Dir::Down => {
                if self.selected + 1 < self.row_count() {
                    self.selected += 1;
                }
            }
            Dir::Left | Dir::Right => {}
        }
    }
}

/// Pad hint for the dictation surface.
pub fn hint(phase: &DictationPhase) -> &'static str {
    match phase {
        DictationPhase::Loading => "Loading model... · Circle Back",
        DictationPhase::Listening => "Listening... · Circle Back",
        DictationPhase::Reviewing => "D-pad Select · Cross Insert · Circle Back",
        DictationPhase::NoSpeech => "D-pad Select · Cross Retry · Circle Back",
        DictationPhase::Error(_) => "D-pad Select · Cross Retry · Circle Back",
    }
}

pub fn body(state: &DictationState) -> Element<'static, super::DataInputMessage> {
    let mut col = column![].spacing(8).width(Fill);

    match &state.phase {
        DictationPhase::Loading => {
            col = col.push(text("Loading speech model...").size(14.0).color(theme::INK));
            col = col.push(
                text("Large models can take a moment. The UI stays responsive.")
                    .size(12.0)
                    .color(theme::MUTED),
            );
        }
        DictationPhase::Listening => {
            col = col.push(status_text(&state.status, &state.hypothesis, state.level));
            col = col.push(
                text("Speak now. Dictation will show results when speech is recognized.")
                    .size(12.0)
                    .color(theme::MUTED),
            );
        }
        DictationPhase::Reviewing => {
            col = col.push(
                text("Choose a result to insert:")
                    .size(12.0)
                    .color(theme::MUTED),
            );
            for (idx, candidate) in state.candidates.iter().enumerate() {
                let selected = idx == state.selected;
                let label = candidate.text.clone();
                let mut line = row![
                    text(format!("{}.", idx + 1)).size(12.0).color(theme::DIM),
                    text(label)
                        .size(15.0)
                        .color(if selected { theme::BASE_BG } else { theme::INK })
                        .wrapping(iced::widget::text::Wrapping::Word),
                ]
                .spacing(10)
                .align_y(Alignment::Center)
                .width(Fill);
                if selected {
                    line = line.push(space().width(Fill));
                    line = line.push(text("Selected").size(11.0).color(theme::BASE_BG));
                }
                let row_card = container(line)
                    .padding([10, 12])
                    .width(Fill)
                    .style(move |_| candidate_row_style(selected));
                col = col.push(row_card);
            }
        }
        DictationPhase::NoSpeech => {
            col = col.push(text("No speech recognized.").size(14.0).color(theme::INK));
            col = col.push(action_rows(
                state.selected,
                &["Retry", "Back to input method"],
            ));
        }
        DictationPhase::Error(err) => {
            col = col.push(
                text(format!("Dictation error: {err}"))
                    .size(13.0)
                    .color(theme::DANGER),
            );
            col = col.push(action_rows(
                state.selected,
                &["Retry", "Back to input method"],
            ));
        }
    }

    container(col).width(Fill).max_width(900.0).into()
}

fn action_rows(selected: usize, actions: &[&str]) -> Element<'static, super::DataInputMessage> {
    let mut col = column![].spacing(6).width(Fill);
    for (idx, action) in actions.iter().enumerate() {
        let active = idx == selected;
        let row_card = container(text((*action).to_string()).size(14.0).color(if active {
            theme::BASE_BG
        } else {
            theme::INK
        }))
        .padding([10, 12])
        .width(Fill)
        .style(move |_| candidate_row_style(active));
        col = col.push(row_card);
    }
    col.into()
}

fn status_text(
    status: &DictationStatus,
    hypothesis: &str,
    level: f32,
) -> Element<'static, super::DataInputMessage> {
    let (label, color) = match status {
        DictationStatus::Idle => ("Dictation: off".to_string(), theme::DIM),
        DictationStatus::Listening => ("Dictation: listening...".to_string(), theme::INK),
        DictationStatus::Processing => ("Dictation: processing...".to_string(), theme::MUTED),
        DictationStatus::Error(err) => (format!("Dictation error: {err}"), theme::DANGER),
        DictationStatus::Unavailable(reason) => {
            (format!("Dictation unavailable: {reason}"), theme::MUTED)
        }
    };
    let status_line = text(label).size(11.0).color(color);
    let listening = matches!(
        status,
        DictationStatus::Listening | DictationStatus::Processing
    );
    let show_hypothesis = !hypothesis.is_empty() && listening;

    if listening {
        let meter_w = 180.0f32;
        let fill_w = (level.clamp(0.0, 1.0) * meter_w).max(if level > 0.001 { 2.0 } else { 0.0 });
        let meter = container(
            container(space())
                .width(Length::Fixed(fill_w))
                .height(Length::Fixed(4.0))
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::ACCENT)),
                    border: iced::Border {
                        radius: 2.0.into(),
                        ..iced::Border::default()
                    },
                    ..container::Style::default()
                }),
        )
        .width(Length::Fixed(meter_w))
        .height(Length::Fixed(4.0))
        .style(|_| container::Style {
            background: Some(iced::Background::Color(theme::alpha(theme::INK, 0.12))),
            border: iced::Border {
                radius: 2.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        });

        let status_row = row![status_line, meter]
            .spacing(10)
            .align_y(Alignment::Center);

        if show_hypothesis {
            let hyp = container(
                text(format!("Hearing: {hypothesis}"))
                    .size(13.0)
                    .color(theme::INK),
            )
            .padding([6, 10])
            .width(Fill)
            .style(theme::surface);
            column![status_row, hyp].spacing(4).width(Fill).into()
        } else {
            status_row.into()
        }
    } else if show_hypothesis {
        let hyp = container(
            text(format!("Hearing: {hypothesis}"))
                .size(13.0)
                .color(theme::INK),
        )
        .padding([6, 10])
        .width(Fill)
        .style(theme::surface);
        column![status_line, hyp].spacing(4).width(Fill).into()
    } else {
        status_line.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_follow_the_phase() {
        let mut state = DictationState::new();
        assert_eq!(state.row_count(), 0);
        state.phase = DictationPhase::Reviewing;
        state.candidates = vec![crate::speech::SpeechCandidate {
            text: "hello".into(),
            confidence: None,
        }];
        assert_eq!(state.row_count(), 1);
        state.phase = DictationPhase::NoSpeech;
        assert_eq!(state.row_count(), 2);
    }

    #[test]
    fn selection_clamps_silently() {
        let mut state = DictationState::new();
        state.phase = DictationPhase::Reviewing;
        state.candidates = vec![
            crate::speech::SpeechCandidate {
                text: "a".into(),
                confidence: None,
            },
            crate::speech::SpeechCandidate {
                text: "b".into(),
                confidence: None,
            },
        ];
        state.move_selection(Dir::Down);
        assert_eq!(state.selected, 1);
        state.move_selection(Dir::Down);
        assert_eq!(state.selected, 1);
        state.move_selection(Dir::Up);
        assert_eq!(state.selected, 0);
        state.move_selection(Dir::Left);
        assert_eq!(state.selected, 0);
    }
}
