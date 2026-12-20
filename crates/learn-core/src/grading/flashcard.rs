//! [`FlashcardGrader`] — passthrough grading for `flashcard`
//! (FORMAT.md §4).

use crate::model::course::Exercise;

use super::{Grade, Grader, UserAnswer};

/// Passthrough grader for flashcards.
///
/// A flashcard is *self-graded*: the user's [`Rating`](crate::model::progress::Rating)
/// (`again`/`hard`/`good`/`easy`) carries the scheduling signal directly and maps
/// straight to the scheduler (ARCHITECTURE.md §4). There is no correctness to
/// judge, so any [`UserAnswer::SelfGrade`] is [`Grade::Correct`]; any other
/// answer variant is [`Grade::Wrong`] (defensive — the UI should never send
/// one).
#[derive(Debug, Clone, Copy, Default)]
pub struct FlashcardGrader;

impl Grader for FlashcardGrader {
    fn grade(&self, _exercise: &Exercise, answer: &UserAnswer) -> Grade {
        match answer {
            UserAnswer::SelfGrade(_) => Grade::Correct,
            _ => Grade::Wrong,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::ExerciseKind;
    use crate::model::progress::Rating;

    fn flashcard() -> Exercise {
        Exercise {
            id: "t".into(),
            kind: ExerciseKind::Flashcard {
                front: "Q".into(),
                back: "A".into(),
            },
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 3,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    #[test]
    fn every_rating_passes_through_as_correct() {
        let ex = flashcard();
        for rating in [Rating::Again, Rating::Hard, Rating::Good, Rating::Easy] {
            assert_eq!(
                FlashcardGrader.grade(&ex, &UserAnswer::SelfGrade(rating)),
                Grade::Correct,
                "{rating:?}"
            );
        }
    }

    #[test]
    fn non_self_grade_answers_are_wrong() {
        let ex = flashcard();
        assert_eq!(
            FlashcardGrader.grade(&ex, &UserAnswer::Bool(true)),
            Grade::Wrong
        );
        assert_eq!(
            FlashcardGrader.grade(&ex, &UserAnswer::Texts(vec![])),
            Grade::Wrong
        );
    }
}
