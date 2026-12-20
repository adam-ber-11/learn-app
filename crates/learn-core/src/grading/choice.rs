//! [`ChoiceGrader`] — exact grading for the choice kinds (FORMAT.md §4):
//! `multiple_choice`, `multi_select`, `true_false`.

use std::collections::BTreeSet;

use crate::model::course::{Exercise, ExerciseKind};

use super::{Grade, Grader, UserAnswer};

/// Exact-match grader for the three choice kinds.
///
/// - `multiple_choice`: the chosen option string must equal `answer`.
/// - `multi_select`: the chosen option strings, compared as a *set*
///   (order-insensitive), must equal `answers` exactly.
/// - `true_false`: the boolean must equal `answer`.
///
/// Out-of-range option indices and mismatched [`UserAnswer`] variants are
/// [`Grade::Wrong`], never a panic.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChoiceGrader;

impl Grader for ChoiceGrader {
    fn grade(&self, exercise: &Exercise, answer: &UserAnswer) -> Grade {
        match &exercise.kind {
            ExerciseKind::MultipleChoice {
                options,
                answer: expected,
            } => match answer {
                UserAnswer::Choice(idx) => {
                    if options.get(*idx).is_some_and(|o| o == expected) {
                        Grade::Correct
                    } else {
                        Grade::Wrong
                    }
                }
                _ => Grade::Wrong,
            },
            ExerciseKind::MultiSelect { options, answers } => match answer {
                UserAnswer::Choices(idxs) => {
                    // `None` short-circuits on the first out-of-range index.
                    let chosen: Option<BTreeSet<&str>> = idxs
                        .iter()
                        .map(|i| options.get(*i).map(String::as_str))
                        .collect();
                    let expected: BTreeSet<&str> = answers.iter().map(String::as_str).collect();
                    match chosen {
                        Some(chosen) if chosen == expected => Grade::Correct,
                        _ => Grade::Wrong,
                    }
                }
                _ => Grade::Wrong,
            },
            ExerciseKind::TrueFalse { answer: expected } => match answer {
                UserAnswer::Bool(b) if b == expected => Grade::Correct,
                _ => Grade::Wrong,
            },
            // Dispatcher routes these here; a kind mismatch is defensive Wrong.
            _ => Grade::Wrong,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::{Exercise, ExerciseKind};

    fn exercise(kind: ExerciseKind) -> Exercise {
        Exercise {
            id: "t".into(),
            kind,
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 3,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    fn mc() -> Exercise {
        exercise(ExerciseKind::MultipleChoice {
            options: vec!["54".into(), "56".into(), "64".into()],
            answer: "56".into(),
        })
    }

    fn ms() -> Exercise {
        exercise(ExerciseKind::MultiSelect {
            options: vec!["0".into(), "7".into(), "14".into(), "25".into()],
            answers: vec!["0".into(), "14".into()],
        })
    }

    fn tf() -> Exercise {
        exercise(ExerciseKind::TrueFalse { answer: true })
    }

    #[test]
    fn multiple_choice_table() {
        let ex = mc();
        let cases: Vec<(UserAnswer, Grade)> = vec![
            (UserAnswer::Choice(1), Grade::Correct),
            (UserAnswer::Choice(0), Grade::Wrong),
            (UserAnswer::Choice(2), Grade::Wrong),
            (UserAnswer::Choice(3), Grade::Wrong), // out of range
            // mismatched variant ⇒ defensive Wrong
            (UserAnswer::Choices(vec![1]), Grade::Wrong),
            (UserAnswer::Bool(true), Grade::Wrong),
        ];
        for (answer, expected) in cases {
            assert_eq!(ChoiceGrader.grade(&ex, &answer), expected, "{answer:?}");
        }
    }

    #[test]
    fn multi_select_set_equality_is_order_insensitive() {
        let ex = ms();
        // Same set, different order ⇒ Correct.
        assert_eq!(
            ChoiceGrader.grade(&ex, &UserAnswer::Choices(vec![2, 0])),
            Grade::Correct
        );
    }

    #[test]
    fn multi_select_table() {
        let ex = ms();
        let cases: Vec<(UserAnswer, Grade)> = vec![
            (UserAnswer::Choices(vec![0, 2]), Grade::Correct),
            // missing one answer
            (UserAnswer::Choices(vec![0]), Grade::Wrong),
            // extra selection
            (UserAnswer::Choices(vec![0, 1, 2]), Grade::Wrong),
            (UserAnswer::Choices(vec![]), Grade::Wrong),
            (UserAnswer::Choices(vec![9]), Grade::Wrong), // out of range
            // duplicates collapse to a set — still Correct
            (UserAnswer::Choices(vec![0, 0, 2]), Grade::Correct),
            (UserAnswer::Choice(0), Grade::Wrong), // mismatched variant
        ];
        for (answer, expected) in cases {
            assert_eq!(ChoiceGrader.grade(&ex, &answer), expected, "{answer:?}");
        }
    }

    #[test]
    fn true_false_table() {
        let ex = tf();
        assert_eq!(
            ChoiceGrader.grade(&ex, &UserAnswer::Bool(true)),
            Grade::Correct
        );
        assert_eq!(
            ChoiceGrader.grade(&ex, &UserAnswer::Bool(false)),
            Grade::Wrong
        );
        assert_eq!(
            ChoiceGrader.grade(&ex, &UserAnswer::Choice(0)),
            Grade::Wrong
        );
    }

    #[test]
    fn kind_mismatch_is_wrong_not_panic() {
        // A true_false exercise handed a numeric answer: defensive Wrong.
        assert_eq!(
            ChoiceGrader.grade(&tf(), &UserAnswer::Number(1.0)),
            Grade::Wrong
        );
    }
}
