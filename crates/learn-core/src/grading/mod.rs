//! Graders — one [`Grader`] impl per exercise-kind family.
//!
//! Depends on `model` only; deterministic and rule-based (see
//! `docs/DECISIONS.md`). The public entry point is [`grade`], which dispatches
//! to the per-kind impls:
//!
//! | module        | kinds                                              |
//! |---------------|----------------------------------------------------|
//! | [`choice`]    | `multiple_choice`, `multi_select`, `true_false`    |
//! | [`numeric`]   | `numeric`                                         |
//! | [`text`]      | `fill_blank`, `free_text`                         |
//! | [`order`]     | `order` (Kendall-tau partial credit)               |
//! | [`pair_match`] | `match` (per-pair fraction)                       |
//! | [`flashcard`] | `flashcard` (self-grade passthrough)               |
//!
//! Semantics: FORMAT.md §4–5, ARCHITECTURE.md §4.

use serde::{Deserialize, Serialize};

use crate::model::course::{Exercise, ExerciseKind};
use crate::model::progress::Rating;

pub mod choice;
pub mod flashcard;
pub mod numeric;
pub mod order;
pub mod pair_match;
pub mod text;

use choice::ChoiceGrader;
use flashcard::FlashcardGrader;
use numeric::NumericGrader;
use order::OrderGrader;
use pair_match::MatchGrader;
use text::TextGrader;

/// The user's answer to an exercise, in the shape the grader consumes it.
///
/// Serialized as JSON in the `attempts` table (ARCHITECTURE.md §3), so every
/// variant must round-trip through serde.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UserAnswer {
    /// Index into the exercise's options — *canonical*, not display: the
    /// display-number → original-index remap happens before the engine
    /// sees the answer (`multiple_choice`).
    Choice(usize),
    /// Indices into the exercise's options, canonical like [`Choice`];
    /// compared as a set (`multi_select`).
    Choices(Vec<usize>),
    /// The boolean picked (`true_false`).
    Bool(bool),
    /// The number typed (`numeric`), unit-free.
    Number(f64),
    /// One entry per blank, in slot order (`fill_blank`), or a single entry
    /// (`free_text`).
    Texts(Vec<String>),
    /// The item strings in the user's order (`order`).
    Order(Vec<String>),
    /// For each canonical pair (in `pairs` order), the right-hand string the
    /// user chose (`match`).
    Match(Vec<String>),
    /// The user's own rating for a flashcard; the rating itself carries the
    /// scheduling signal (see [`flashcard`]).
    SelfGrade(Rating),
}

/// Grading outcome for one attempt.
///
/// The engine maps these to FSRS ratings (ARCHITECTURE.md §4):
/// `Correct` ⇒ `good`, `NearMiss` ⇒ `hard`, `Wrong` ⇒ `again` (or `hard`
/// after a lapse); partial grades feed the order/match "hard" path.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Grade {
    /// Fully correct.
    Correct,
    /// Numeric answer within 2× the active tolerance — close, not there.
    NearMiss,
    /// Partially correct with score in `0.0..=1.0` (order/match partials).
    Partial {
        /// Fraction of the exercise satisfied.
        score: f64,
    },
    /// Everything else.
    Wrong,
}

impl Grade {
    /// True only for [`Grade::Correct`].
    pub fn is_correct(self) -> bool {
        matches!(self, Grade::Correct)
    }
}

/// Grades one user answer against one exercise.
///
/// One impl per kind family (see the module table above); the engine drives
/// them through [`grade`], never touching IO.
pub trait Grader {
    /// Grade `answer` against `exercise`. A mismatched [`UserAnswer`] variant
    /// yields [`Grade::Wrong`] — defensive, never panics.
    fn grade(&self, exercise: &Exercise, answer: &UserAnswer) -> Grade;
}

/// Dispatch: grade `answer` with the grader matching `exercise`'s kind.
///
/// This is the only grading entry point the engine should need.
pub fn grade(exercise: &Exercise, answer: &UserAnswer) -> Grade {
    match &exercise.kind {
        ExerciseKind::MultipleChoice { .. }
        | ExerciseKind::MultiSelect { .. }
        | ExerciseKind::TrueFalse { .. } => ChoiceGrader.grade(exercise, answer),
        ExerciseKind::Numeric { .. } => NumericGrader.grade(exercise, answer),
        ExerciseKind::FillBlank { .. } | ExerciseKind::FreeText { .. } => {
            TextGrader.grade(exercise, answer)
        }
        ExerciseKind::Order { .. } => OrderGrader.grade(exercise, answer),
        ExerciseKind::Match { .. } => MatchGrader.grade(exercise, answer),
        ExerciseKind::Flashcard { .. } => FlashcardGrader.grade(exercise, answer),
    }
}
