//! [`NumericGrader`] — tolerance-based grading for `numeric` (FORMAT.md §4).
//!
//! `|a − b| ≤ tolerance` (absolute) or `|a − b| / |answer| ≤ pct / 100`
//! (relative) ⇒ [`Grade::Correct`]; within 2× the active tolerance ⇒
//! [`Grade::NearMiss`]; else [`Grade::Wrong`].

use crate::model::course::{Exercise, ExerciseKind};

use super::{Grade, Grader, UserAnswer};

/// Grader for `numeric` exercises.
///
/// The loader guarantees exactly one of `tolerance` / `tolerance_pct`; if
/// both are somehow present, the absolute tolerance wins (defensive). If
/// neither is present, only an exact answer is correct. A relative tolerance
/// is converted to an absolute one against `|answer|`, so an answer of `0`
/// degenerates to exact matching instead of dividing by zero.
#[derive(Debug, Clone, Copy, Default)]
pub struct NumericGrader;

impl Grader for NumericGrader {
    fn grade(&self, exercise: &Exercise, answer: &UserAnswer) -> Grade {
        let ExerciseKind::Numeric {
            answer: expected,
            tolerance,
            tolerance_pct,
            ..
        } = &exercise.kind
        else {
            return Grade::Wrong;
        };
        let UserAnswer::Number(given) = answer else {
            return Grade::Wrong;
        };

        let tol = match (tolerance, tolerance_pct) {
            (Some(t), _) => *t,
            (None, Some(p)) => p / 100.0 * expected.abs(),
            (None, None) => 0.0,
        };

        let diff = (given - expected).abs();
        if diff <= tol {
            Grade::Correct
        } else if diff <= 2.0 * tol {
            Grade::NearMiss
        } else {
            Grade::Wrong
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::{Exercise, ExerciseKind};

    fn numeric(answer: f64, tolerance: Option<f64>, tolerance_pct: Option<f64>) -> Exercise {
        Exercise {
            id: "t".into(),
            kind: ExerciseKind::Numeric {
                answer,
                tolerance,
                tolerance_pct,
                unit: None,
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
    fn absolute_tolerance_table() {
        // expected 60, tolerance 0.5 (like demo-005).
        let ex = numeric(60.0, Some(0.5), None);
        let cases: Vec<(f64, Grade)> = vec![
            (60.0, Grade::Correct),
            (60.4, Grade::Correct),
            (59.5, Grade::Correct),
            (60.5, Grade::Correct), // boundary: diff == tol ⇒ Correct
            (60.9, Grade::NearMiss),
            (59.1, Grade::NearMiss),
            (61.0, Grade::NearMiss), // boundary: diff == 2×tol ⇒ NearMiss
            (61.1, Grade::Wrong),
            (58.0, Grade::Wrong),
        ];
        for (given, expected) in cases {
            assert_eq!(
                NumericGrader.grade(&ex, &UserAnswer::Number(given)),
                expected,
                "given {given}"
            );
        }
    }

    #[test]
    fn relative_tolerance_table() {
        // expected 100, tolerance_pct 10 ⇒ effective tolerance 10.
        let ex = numeric(100.0, None, Some(10.0));
        let cases: Vec<(f64, Grade)> = vec![
            (100.0, Grade::Correct),
            (105.0, Grade::Correct),
            (110.0, Grade::Correct), // boundary
            (115.0, Grade::NearMiss),
            (120.0, Grade::NearMiss), // boundary: exactly 2×
            (125.0, Grade::Wrong),
        ];
        for (given, expected) in cases {
            assert_eq!(
                NumericGrader.grade(&ex, &UserAnswer::Number(given)),
                expected,
                "given {given}"
            );
        }
    }

    #[test]
    fn relative_tolerance_on_zero_answer_is_exact() {
        // |a − b| / |answer| with answer = 0 would divide by zero; the
        // grader converts pct against |answer| = 0 ⇒ exact match only.
        let ex = numeric(0.0, None, Some(10.0));
        assert_eq!(
            NumericGrader.grade(&ex, &UserAnswer::Number(0.0)),
            Grade::Correct
        );
        assert_eq!(
            NumericGrader.grade(&ex, &UserAnswer::Number(0.1)),
            Grade::Wrong
        );
    }

    #[test]
    fn mismatched_answer_variant_is_wrong() {
        let ex = numeric(60.0, Some(0.5), None);
        assert_eq!(
            NumericGrader.grade(&ex, &UserAnswer::Texts(vec!["60".into()])),
            Grade::Wrong
        );
        assert_eq!(
            NumericGrader.grade(&ex, &UserAnswer::Choice(0)),
            Grade::Wrong
        );
    }

    #[test]
    fn nan_answer_is_wrong_not_panic() {
        let ex = numeric(60.0, Some(0.5), None);
        assert_eq!(
            NumericGrader.grade(&ex, &UserAnswer::Number(f64::NAN)),
            Grade::Wrong
        );
    }
}
