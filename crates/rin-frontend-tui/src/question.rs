//! Blocking question state, option selection and answer text construction.
//!
//! The backend sends a question element and waits for one answer body. The
//! terminal modal mirrors the GUI text format so persisted answers stay equal.

use std::collections::BTreeSet;

use crate::content::{self, Question};
use crate::input::TextInput;

/// One selectable row in a blocking question modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionRow {
    /// One option of one question.
    Option {
        /// Question index.
        question: usize,
        /// Option index inside the question.
        option: usize,
    },
    /// Free-text answer row of one question.
    Other {
        /// Question index.
        question: usize,
    },
}

/// Mutable state of the active blocking question modal.
#[derive(Debug)]
pub struct QuestionState {
    element: usize,
    questions: Vec<Question>,
    raw_body: String,
    selected: BTreeSet<(usize, usize)>,
    other: Vec<TextInput>,
    cursor: usize,
    editing_other: Option<usize>,
}

impl QuestionState {
    /// Builds modal state from the pending question element body.
    #[must_use]
    pub fn new(element: usize, body: &str) -> Self {
        let questions = content::parse_questions(body);
        let other = questions
            .iter()
            .map(|question| {
                let mut input = TextInput::new(false);
                if let Some(initial) = question.other.as_deref() {
                    input.set_text(initial);
                }
                input
            })
            .collect();
        Self {
            element,
            questions,
            raw_body: body.to_string(),
            selected: BTreeSet::new(),
            other,
            cursor: 0,
            editing_other: None,
        }
    }

    /// Returns the element index this question belongs to.
    #[must_use]
    pub const fn element(&self) -> usize {
        self.element
    }

    /// Returns the parsed questions.
    #[must_use]
    pub fn questions(&self) -> &[Question] {
        &self.questions
    }

    /// Returns the original question body when parsing produced no questions.
    #[must_use]
    pub fn raw_body(&self) -> &str {
        &self.raw_body
    }

    /// Returns selectable rows in display order.
    #[must_use]
    pub fn rows(&self) -> Vec<QuestionRow> {
        let mut rows = Vec::new();
        for (question_index, question) in self.questions.iter().enumerate() {
            for option_index in 0..question.options.len() {
                rows.push(QuestionRow::Option {
                    question: question_index,
                    option: option_index,
                });
            }
            if question.other.is_some() {
                rows.push(QuestionRow::Other {
                    question: question_index,
                });
            }
        }
        rows
    }

    /// Returns the current row index.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the current selectable row.
    #[must_use]
    pub fn current_row(&self) -> Option<QuestionRow> {
        self.rows().get(self.cursor).copied()
    }

    /// Moves the cursor up by one selectable row, clamping at the top.
    pub const fn move_up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// Moves the cursor down by one selectable row, clamping at the bottom.
    pub fn move_down(&mut self) {
        let last = self.rows().len().saturating_sub(1);
        self.cursor = self.cursor.saturating_add(1).min(last);
    }

    /// Returns whether an option is selected.
    #[must_use]
    pub fn is_selected(&self, question: usize, option: usize) -> bool {
        self.selected.contains(&(question, option))
    }

    /// Toggles the current option or enters editing on an Other row.
    pub fn activate_current(&mut self) {
        match self.current_row() {
            Some(QuestionRow::Option { question, option }) => {
                self.toggle_option(question, option);
            }
            Some(QuestionRow::Other { question }) => {
                self.editing_other = Some(question);
            }
            None => {}
        }
    }

    /// Toggles one option using single-choice replacement or multi-choice toggling.
    fn toggle_option(&mut self, question: usize, option: usize) {
        let multiple = self
            .questions
            .get(question)
            .is_some_and(|entry| entry.multiple);
        if multiple {
            if !self.selected.remove(&(question, option)) {
                self.selected.insert((question, option));
            }
            return;
        }
        let was_selected = self.selected.contains(&(question, option));
        self.selected
            .retain(|&(row_question, _)| row_question != question);
        if !was_selected {
            self.selected.insert((question, option));
        }
    }

    /// Returns the question index whose Other field is being edited.
    #[must_use]
    pub const fn editing_other(&self) -> Option<usize> {
        self.editing_other
    }

    /// Stops editing the Other field.
    pub const fn stop_editing_other(&mut self) {
        self.editing_other = None;
    }

    /// Returns one Other input buffer.
    #[must_use]
    pub fn other_input(&self, question: usize) -> Option<&TextInput> {
        self.other.get(question)
    }

    /// Returns one Other input buffer mutably.
    pub fn other_input_mut(&mut self, question: usize) -> Option<&mut TextInput> {
        self.other.get_mut(question)
    }

    /// Builds the answer body in the same format as the GUI.
    ///
    /// Returns `None` until at least one option or Other field has non-empty text.
    #[must_use]
    pub fn answer_text(&self) -> Option<String> {
        let mut answered = false;
        let mut lines = Vec::with_capacity(self.questions.len());
        for (question_index, question) in self.questions.iter().enumerate() {
            let mut letters = Vec::new();
            for (option_index, option) in question.options.iter().enumerate() {
                if self.selected.contains(&(question_index, option_index)) {
                    let letter = option.text.chars().next().unwrap_or('?');
                    letters.push(letter.to_string());
                }
            }
            let other = self
                .other
                .get(question_index)
                .map_or_else(String::new, |input| input.value().trim().to_string());
            let mut answer = letters.join(" ");
            if !other.is_empty() {
                if !answer.is_empty() {
                    answer.push_str("; ");
                }
                answer.push_str(&other);
            }
            if answer.is_empty() {
                answer = "(no answer)".to_string();
            } else {
                answered = true;
            }
            lines.push(format!("Question {}: {answer}", question_index + 1));
        }
        answered.then(|| lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::{QuestionRow, QuestionState};
    use crate::input::TextInput;

    const BODY: &str = "Question 1: Pick one\nA. first\nB. second\nOther: custom\nQuestion 2: Pick many (multiple)\nA. one\nB. two";

    #[test]
    fn selects_single_and_multiple_options() {
        let mut state = QuestionState::new(3, BODY);
        assert_eq!(state.rows().len(), 5);
        state.activate_current();
        assert!(state.is_selected(0, 0));
        state.move_down();
        state.activate_current();
        assert!(!state.is_selected(0, 0));
        assert!(state.is_selected(0, 1));
        state.move_up();
        state.activate_current();
        assert!(state.is_selected(0, 0));
        assert!(!state.is_selected(0, 1));
        for _ in 0..3 {
            state.move_down();
        }
        assert_eq!(
            state.current_row(),
            Some(QuestionRow::Option {
                question: 1,
                option: 0
            })
        );
        state.activate_current();
        state.move_down();
        state.activate_current();
        assert!(state.is_selected(1, 0));
        assert!(state.is_selected(1, 1));
        assert_eq!(state.element(), 3);
    }

    #[test]
    fn builds_answer_text_like_gui() {
        let mut state = QuestionState::new(0, BODY);
        assert_eq!(
            state.answer_text().as_deref(),
            Some("Question 1: custom\nQuestion 2: (no answer)")
        );
        state.move_down();
        state.activate_current();
        assert_eq!(
            state.answer_text().as_deref(),
            Some("Question 1: B; custom\nQuestion 2: (no answer)")
        );
        state.move_down();
        state.move_down();
        state.activate_current();
        let answer = state.answer_text().expect("answer exists");
        assert!(answer.contains("Question 2: A"));
        assert!(state.other_input(0).is_some());
    }

    #[test]
    fn requires_a_non_empty_answer() {
        let mut state = QuestionState::new(0, "Question 1: Empty\nA. first");
        state.activate_current();
        state.activate_current();
        assert!(state.answer_text().is_none());
    }

    #[test]
    fn enters_and_stops_editing_other() {
        let mut state = QuestionState::new(0, BODY);
        for _ in 0..2 {
            state.move_down();
        }
        assert_eq!(
            state.current_row(),
            Some(QuestionRow::Other { question: 0 })
        );
        state.activate_current();
        assert_eq!(state.editing_other(), Some(0));
        assert_eq!(
            state.other_input(0).map(TextInput::value),
            Some("custom".to_string())
        );
        state.stop_editing_other();
        assert_eq!(state.editing_other(), None);
    }
}
