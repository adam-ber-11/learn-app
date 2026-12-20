//! [`MatchGrader`] — per-pair fraction grading for `match`
//! (FORMAT.md §4–5).

use crate::model::course::{Exercise, ExerciseKind};

use super::{Grade, Grader, UserAnswer};

/// Grader for `match` exercises.
///
/// The score is the fraction of canonical pairs (in `pairs` order) whose
/// chosen right-hand string equals the canonical right *exactly* (the UI
/// echoes the option strings verbatim, so no normalization is applied).
/// `1.0` ⇒ [`Grade::Correct`]; `≥ 0.5` ⇒ [`Grade::Partial { score }`]; else
/// [`Grade::Wrong`].
///
/// Defensive: a short user list leaves the trailing pairs unclaimed (counted
/// wrong); extra entries are ignored.
#[derive(Debug, Clone, Copy, Default)]
pub struct MatchGrader;

impl Grader for MatchGrader {
    fn grade(&self, exercise: &Exercise, answer: &UserAnswer) -> Grade {
        let ExerciseKind::Match { pairs } = &exercise.kind else {
            return Grade::Wrong;
        };
        let UserAnswer::Match(chosen) = answer else {
            return Grade::Wrong;
        };
        if pairs.is_empty() {
            // Loader rejects empty pairs; defensive if it ever happens.
            return Grade::Wrong;
        }

        let correct = pairs
            .iter()
            .enumerate()
            .filter(|(i, pair)| chosen.get(*i) == Some(&pair.right))
            .count();
        let score = correct as f64 / pairs.len() as f64;

        if score >= 1.0 {
            Grade::Correct
        } else if score >= 0.5 {
            Grade::Partial { score }
        } else {
            Grade::Wrong
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::{ExerciseKind, MatchPair};

    fn pair(left: &str, right: &str) -> MatchPair {
        MatchPair {
            left: left.into(),
            right: right.into(),
        }
    }

    fn match_ex(pairs: Vec<MatchPair>) -> Exercise {
        Exercise {
            id: "t".into(),
            kind: ExerciseKind::Match { pairs },
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 3,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    fn umatch(items: &[&str]) -> UserAnswer {
        UserAnswer::Match(items.iter().map(|s| (*s).to_string()).collect())
    }

    fn demo() -> Exercise {
        // Mirrors demo-011.
        match_ex(vec![
            pair("x ~ x for all x", "reflexivity"),
            pair("x ~ y implies y ~ x", "symmetry"),
            pair("x ~ y and y ~ z imply x ~ z", "transitivity"),
        ])
    }

    #[test]
    fn all_pairs_correct() {
        let ex = demo();
        assert_eq!(
            MatchGrader.grade(&ex, &umatch(&["reflexivity", "symmetry", "transitivity"])),
            Grade::Correct
        );
    }

    #[test]
    fn partial_credit_two_of_three() {
        // Chosen rights are positional: the right string for each canonical
        // pair, in `pairs` order.
        let ex = demo();
        let g = MatchGrader.grade(&ex, &umatch(&["reflexivity", "symmetry", "antonym"]));
        assert!(
            matches!(g, Grade::Partial { score } if (score - 2.0 / 3.0).abs() < 1e-9),
            "{g:?}"
        );
    }

    #[test]
    fn below_half_is_wrong() {
        let ex = demo();
        let g = MatchGrader.grade(&ex, &umatch(&["symmetry", "reflexivity", "transitivity"]));
        // 1/3 < 0.5.
        assert_eq!(g, Grade::Wrong);
    }

    #[test]
    fn exactly_half_is_partial() {
        let ex = match_ex(vec![
            pair("l1", "r1"),
            pair("l2", "r2"),
            pair("l3", "r3"),
            pair("l4", "r4"),
        ]);
        let g = MatchGrader.grade(&ex, &umatch(&["r1", "r2", "r3", "x"]));
        assert!(
            matches!(g, Grade::Partial { score } if (score - 0.75).abs() < 1e-9),
            "{g:?}"
        );
        // 2/4 = 0.5 exactly ⇒ Partial at the boundary.
        let g = MatchGrader.grade(&ex, &umatch(&["r1", "x", "r3", "x"]));
        assert!(
            matches!(g, Grade::Partial { score } if (score - 0.5).abs() < 1e-9),
            "{g:?}"
        );
    }

    #[test]
    fn short_answer_leaves_trailing_pairs_wrong() {
        let ex = demo();
        // Only the first pair answered ⇒ 1/3 ⇒ Wrong.
        assert_eq!(
            MatchGrader.grade(&ex, &umatch(&["reflexivity"])),
            Grade::Wrong
        );
        // First two answered ⇒ 2/3 ⇒ Partial.
        let g = MatchGrader.grade(&ex, &umatch(&["reflexivity", "symmetry"]));
        assert!(
            matches!(g, Grade::Partial { score } if (score - 2.0 / 3.0).abs() < 1e-9),
            "{g:?}"
        );
    }

    #[test]
    fn extra_entries_are_ignored() {
        let ex = match_ex(vec![pair("l1", "r1")]);
        assert_eq!(
            MatchGrader.grade(&ex, &umatch(&["r1", "junk"])),
            Grade::Correct
        );
    }

    #[test]
    fn mismatched_answer_variant_is_wrong() {
        let ex = demo();
        assert_eq!(
            MatchGrader.grade(&ex, &UserAnswer::Choices(vec![0, 1])),
            Grade::Wrong
        );
        assert_eq!(
            MatchGrader.grade(&ex, &UserAnswer::Texts(vec![])),
            Grade::Wrong
        );
    }
}
