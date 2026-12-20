//! [`OrderGrader`] — Kendall-tau partial credit for `order`
//! (FORMAT.md §4–5, ARCHITECTURE.md §4).

use std::collections::{BTreeMap, BTreeSet};

use crate::model::course::{Exercise, ExerciseKind};

use super::{Grade, Grader, UserAnswer};

/// Grader for `order` exercises.
///
/// Exact agreement with the canonical answer ⇒ [`Grade::Correct`]. Otherwise
/// the score is the normalized Kendall tau
/// `1 − 2K / (n(n−1))`, where `K` counts inversions between the user's order
/// and the canonical one; `score ≥ 0.5` ⇒ [`Grade::Partial`], else
/// [`Grade::Wrong`].
///
/// The user's list must be a permutation of the canonical answer for tau to
/// be defined (unknown items, duplicates, or a wrong count are
/// [`Grade::Wrong`]); the canonical list has ≥ 1 item by loader validation,
/// and a single-item exercise is always correct when answered.
#[derive(Debug, Clone, Copy, Default)]
pub struct OrderGrader;

impl Grader for OrderGrader {
    fn grade(&self, exercise: &Exercise, answer: &UserAnswer) -> Grade {
        let ExerciseKind::Order {
            answer: correct, ..
        } = &exercise.kind
        else {
            return Grade::Wrong;
        };
        let UserAnswer::Order(given) = answer else {
            return Grade::Wrong;
        };

        let n = correct.len();
        if given.len() != n {
            return Grade::Wrong;
        }

        // Map each user item to its canonical rank; unknown items ⇒ Wrong.
        let rank_of: BTreeMap<&str, usize> = correct
            .iter()
            .enumerate()
            .map(|(i, s)| (s.as_str(), i))
            .collect();
        let mut ranks = Vec::with_capacity(n);
        for item in given {
            let Some(&r) = rank_of.get(item.as_str()) else {
                return Grade::Wrong;
            };
            ranks.push(r);
        }
        // Duplicates would mean a non-permutation.
        if ranks.iter().copied().collect::<BTreeSet<_>>().len() != n {
            return Grade::Wrong;
        }

        if ranks.iter().enumerate().all(|(i, &r)| r == i) {
            return Grade::Correct;
        }

        // K = number of inversions in the rank sequence.
        // `n(n−1)` can only be 0 for n = 1, which the identity fast-path
        // above already returned (a 1-item permutation is always correct).
        let k: usize = ranks
            .iter()
            .enumerate()
            .map(|(i, &a)| ranks[i + 1..].iter().filter(|&&b| a > b).count())
            .sum();
        let score = 1.0 - 2.0 * k as f64 / (n as f64 * (n as f64 - 1.0));
        if score >= 0.5 {
            Grade::Partial { score }
        } else {
            Grade::Wrong
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::ExerciseKind;

    fn order(items: &[&str]) -> Exercise {
        let canonical: Vec<String> = items.iter().map(|s| (*s).to_string()).collect();
        Exercise {
            id: "t".into(),
            kind: ExerciseKind::Order {
                items: canonical.clone(),
                answer: canonical,
            },
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 3,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    fn uorder(items: &[&str]) -> UserAnswer {
        UserAnswer::Order(items.iter().map(|s| (*s).to_string()).collect())
    }

    #[test]
    fn perfect_order_is_correct() {
        let ex = order(&["a", "b", "c", "d"]);
        assert_eq!(
            OrderGrader.grade(&ex, &uorder(&["a", "b", "c", "d"])),
            Grade::Correct
        );
    }

    #[test]
    fn single_adjacent_swap_is_partial() {
        let ex = order(&["a", "b", "c", "d"]);
        // K = 1 ⇒ score = 1 − 2/12 = 5/6.
        let g = OrderGrader.grade(&ex, &uorder(&["b", "a", "c", "d"]));
        assert!(
            matches!(g, Grade::Partial { score } if (score - 5.0 / 6.0).abs() < 1e-9),
            "{g:?}"
        );
    }

    #[test]
    fn tau_boundary_exactly_half_is_partial() {
        let ex = order(&["a", "b", "c", "d"]);
        // User ranks = [1, 2, 3, 0] ⇒ K = 3 = n(n−1)/4 ⇒ score exactly 0.5.
        let g = OrderGrader.grade(&ex, &uorder(&["b", "c", "d", "a"]));
        assert!(
            matches!(g, Grade::Partial { score } if (score - 0.5).abs() < 1e-9),
            "{g:?}"
        );
    }

    #[test]
    fn reversal_is_wrong() {
        let ex = order(&["a", "b", "c", "d"]);
        // K = 6 ⇒ score = 0.
        assert_eq!(
            OrderGrader.grade(&ex, &uorder(&["d", "c", "b", "a"])),
            Grade::Wrong
        );
        // Two-pair swap: K = 4 ⇒ score = 1/3 < 0.5.
        assert_eq!(
            OrderGrader.grade(&ex, &uorder(&["c", "d", "a", "b"])),
            Grade::Wrong
        );
    }

    #[test]
    fn two_item_exercise_is_all_or_nothing() {
        let ex = order(&["a", "b"]);
        assert_eq!(OrderGrader.grade(&ex, &uorder(&["a", "b"])), Grade::Correct);
        // K = 1, n(n−1) = 2 ⇒ score = 0 ⇒ Wrong.
        assert_eq!(OrderGrader.grade(&ex, &uorder(&["b", "a"])), Grade::Wrong);
    }

    #[test]
    fn single_item_exercise_is_correct() {
        let ex = order(&["only"]);
        assert_eq!(OrderGrader.grade(&ex, &uorder(&["only"])), Grade::Correct);
        assert_eq!(OrderGrader.grade(&ex, &uorder(&["other"])), Grade::Wrong);
    }

    #[test]
    fn non_permutations_are_wrong() {
        let ex = order(&["a", "b", "c"]);
        // Unknown item.
        assert_eq!(
            OrderGrader.grade(&ex, &uorder(&["a", "b", "z"])),
            Grade::Wrong
        );
        // Duplicate.
        assert_eq!(
            OrderGrader.grade(&ex, &uorder(&["a", "a", "b"])),
            Grade::Wrong
        );
        // Missing item.
        assert_eq!(OrderGrader.grade(&ex, &uorder(&["a", "b"])), Grade::Wrong);
        // Empty.
        assert_eq!(OrderGrader.grade(&ex, &uorder(&[])), Grade::Wrong);
    }

    #[test]
    fn mismatched_answer_variant_is_wrong() {
        let ex = order(&["a", "b"]);
        assert_eq!(
            OrderGrader.grade(&ex, &UserAnswer::Choices(vec![0])),
            Grade::Wrong
        );
        assert_eq!(
            OrderGrader.grade(&ex, &UserAnswer::Texts(vec![])),
            Grade::Wrong
        );
    }
}
