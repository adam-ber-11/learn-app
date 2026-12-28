//! [`TextGrader`] — `fill_blank` and `free_text` grading with regex-first,
//! normalized candidate matching (FORMAT.md §5).

use std::borrow::Cow;

use regex::Regex;

use crate::model::course::{Exercise, ExerciseKind, GradingOptions};
use crate::model::text::normalize;

use super::{Grade, Grader, UserAnswer};

/// Grader for the two text kinds.
///
/// The user input is first normalized with [`normalize`] (whitespace
/// collapsing, trimming, case folding per the exercise's [`GradingOptions`];
/// `fill_blank` defaults apply when the exercise carries no `grading`
/// table). Each accepted candidate is then tried, unless the exercise sets
/// `grading.regex = false`: as a regex first (unanchored — authors write
/// `^…$` when they need it), falling back to a normalized literal
/// comparison when the candidate is not a valid regex; with regex matching
/// disabled the candidate is compared as a normalized literal only.
///
/// - `fill_blank`: every slot must match; a wrong entry count is
///   [`Grade::Wrong`].
/// - `free_text`: only the first entry is considered; any candidate matching
///   ⇒ [`Grade::Correct`].
#[derive(Debug, Clone, Copy, Default)]
pub struct TextGrader;

impl Grader for TextGrader {
    fn grade(&self, exercise: &Exercise, answer: &UserAnswer) -> Grade {
        let UserAnswer::Texts(entries) = answer else {
            return Grade::Wrong;
        };
        match &exercise.kind {
            ExerciseKind::FillBlank { slots, grading } => {
                // The exercise's grading options; a file without a
                // `grading` table carries the format defaults (FORMAT.md §4).
                let opts = grading;
                if entries.len() != slots.len() {
                    return Grade::Wrong;
                }
                let all_ok = slots.iter().zip(entries).all(|(slot, given)| {
                    let given = normalize(given, opts);
                    slot.answers
                        .iter()
                        .any(|c| candidate_matches(&given, c, opts))
                });
                if all_ok { Grade::Correct } else { Grade::Wrong }
            }
            ExerciseKind::FreeText {
                answers, grading, ..
            } => {
                let Some(given) = entries.first() else {
                    return Grade::Wrong;
                };
                let given = normalize(given, grading);
                if answers
                    .iter()
                    .any(|c| candidate_matches(&given, c, grading))
                {
                    Grade::Correct
                } else {
                    Grade::Wrong
                }
            }
            // Dispatcher routes these here; a kind mismatch is defensive Wrong.
            _ => Grade::Wrong,
        }
    }
}

/// One accepted candidate vs. the already-normalized user input.
///
/// `grading.regex = false` ⇒ literal comparison only (both sides
/// normalized). Otherwise regex first; literal (both sides normalized)
/// only when the candidate is not a valid regex (FORMAT.md §5). A *valid*
/// regex that simply does not match does not fall through to literal.
///
/// When `case_sensitive` is false the input has already been lowercased by
/// normalization, so the candidate regex gets a `(?i)` prefix — otherwise an
/// author-written candidate like `not Q` could never match the folded input.
fn candidate_matches(normalized_input: &str, candidate: &str, opts: &GradingOptions) -> bool {
    if !opts.regex {
        return normalize(candidate, opts) == normalized_input;
    }
    let pattern = if opts.case_sensitive {
        Cow::Borrowed(candidate)
    } else {
        Cow::Owned(format!("(?i){candidate}"))
    };
    match Regex::new(&pattern) {
        Ok(re) => re.is_match(normalized_input),
        Err(_) => normalize(candidate, opts) == normalized_input,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::{FillBlankSlot, GradingOptions};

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

    fn free_text(answers: Vec<&str>, grading: GradingOptions) -> Exercise {
        exercise(ExerciseKind::FreeText {
            answers: answers.into_iter().map(str::to_string).collect(),
            grading,
            multiline: true,
        })
    }

    fn fill_blank(slots: Vec<(&str, Vec<&str>)>) -> Exercise {
        fill_blank_with(slots, GradingOptions::default())
    }

    fn fill_blank_with(slots: Vec<(&str, Vec<&str>)>, grading: GradingOptions) -> Exercise {
        exercise(ExerciseKind::FillBlank {
            slots: slots
                .iter()
                .map(|(name, answers)| FillBlankSlot {
                    name: (*name).to_string(),
                    answers: answers.iter().map(|s| (*s).to_string()).collect(),
                })
                .collect(),
            grading,
        })
    }

    fn texts(items: &[&str]) -> UserAnswer {
        UserAnswer::Texts(items.iter().map(|s| (*s).to_string()).collect())
    }

    #[test]
    fn free_text_exact_and_candidates() {
        let ex = free_text(vec!["the domain", "domain"], GradingOptions::default());
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["the domain"])),
            Grade::Correct
        );
        assert_eq!(TextGrader.grade(&ex, &texts(&["domain"])), Grade::Correct);
        // Unanchored regex semantics: a genuinely different word misses, but
        // note "my domain" would match the unanchored "domain" candidate
        // (covered in `regex_is_tried_first_and_unanchored`).
        assert_eq!(TextGrader.grade(&ex, &texts(&["range"])), Grade::Wrong);
    }

    #[test]
    fn free_text_case_and_whitespace_variants() {
        // Default options: trim + whitespace collapsing + case folding.
        let ex = free_text(vec!["the domain"], GradingOptions::default());
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["  The   DOMAIN "])),
            Grade::Correct
        );
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["the\tdomain"])),
            Grade::Correct
        );
    }

    #[test]
    fn free_text_case_sensitive_option() {
        let opts = GradingOptions {
            normalize: true,
            case_sensitive: true,
            trim: true,
            regex: true,
        };
        let ex = free_text(vec!["Domain"], opts);
        assert_eq!(TextGrader.grade(&ex, &texts(&["Domain"])), Grade::Correct);
        assert_eq!(TextGrader.grade(&ex, &texts(&["DOMAIN"])), Grade::Wrong);
        assert_eq!(TextGrader.grade(&ex, &texts(&["domain"])), Grade::Wrong);
    }

    #[test]
    fn free_text_normalize_off_keeps_whitespace_runs() {
        let opts = GradingOptions {
            normalize: false,
            case_sensitive: false,
            trim: true,
            regex: true,
        };
        let ex = free_text(vec!["a b"], opts);
        assert_eq!(TextGrader.grade(&ex, &texts(&["a  b"])), Grade::Wrong);
        assert_eq!(TextGrader.grade(&ex, &texts(&["a b"])), Grade::Correct);
    }

    #[test]
    fn regex_is_tried_first_and_unanchored() {
        // Valid regexes match anywhere in the input unless anchored.
        let ex = free_text(vec!["^domain$"], GradingOptions::default());
        assert_eq!(TextGrader.grade(&ex, &texts(&["domain"])), Grade::Correct);
        assert_eq!(TextGrader.grade(&ex, &texts(&["domains"])), Grade::Wrong); // anchored out
        assert_eq!(TextGrader.grade(&ex, &texts(&["my domain"])), Grade::Wrong);

        let ex2 = free_text(vec!["domain"], GradingOptions::default());
        assert_eq!(
            TextGrader.grade(&ex2, &texts(&["its domain"])),
            Grade::Correct
        );
    }

    #[test]
    fn invalid_regex_falls_back_to_literal() {
        // "[" is not a valid regex ⇒ compared literally (after normalization).
        let ex = free_text(vec!["a+c["], GradingOptions::default());
        assert_eq!(TextGrader.grade(&ex, &texts(&["a+c["])), Grade::Correct);
        assert_eq!(TextGrader.grade(&ex, &texts(&["aac"])), Grade::Wrong); // regex reading would match
    }

    /// `grading.regex = false`: candidates never take their regex reading —
    /// metacharacters match literally, normalization still applies.
    #[test]
    fn regex_disabled_compares_literals_only() {
        let opts = GradingOptions {
            normalize: true,
            case_sensitive: false,
            trim: true,
            regex: false,
        };
        // "int *p" *is* a valid regex ("int", any spaces, "p") — the regex
        // reading would match "intp" and miss the star; literal mode must
        // demand the star itself.
        let ex = free_text(vec!["int *p"], opts.clone());
        assert_eq!(TextGrader.grade(&ex, &texts(&["int *p"])), Grade::Correct);
        assert_eq!(TextGrader.grade(&ex, &texts(&["intp"])), Grade::Wrong);
        // Case folding and whitespace collapsing still apply.
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["  INT   *P "])),
            Grade::Correct
        );
        // The same on a fill_blank slot.
        let fb = fill_blank_with(vec![("blank", vec!["a+c["])], opts);
        assert_eq!(TextGrader.grade(&fb, &texts(&["a+c["])), Grade::Correct);
        assert_eq!(TextGrader.grade(&fb, &texts(&["aac"])), Grade::Wrong);
    }

    #[test]
    fn mixed_case_candidates_match_folded_input() {
        // Input is lowercased by default options; the candidate regex gets
        // `(?i)` so author candidates with capitals still match.
        let ex = free_text(vec!["Not Q"], GradingOptions::default());
        assert_eq!(TextGrader.grade(&ex, &texts(&["NOT q"])), Grade::Correct);
        // A candidate that already carries its own inline flag parses fine
        // alongside the prefix.
        let ex2 = free_text(vec!["(?i)Domain"], GradingOptions::default());
        assert_eq!(TextGrader.grade(&ex2, &texts(&["DOMAIN"])), Grade::Correct);
    }

    #[test]
    fn valid_regex_that_misses_does_not_fall_back_to_literal() {
        // "^abc$" is a valid regex; "xabcx" fails it and no literal retry
        // happens for that candidate.
        let ex = free_text(vec!["^abc$"], GradingOptions::default());
        assert_eq!(TextGrader.grade(&ex, &texts(&["xabcx"])), Grade::Wrong);
    }

    #[test]
    fn any_candidate_matching_is_correct() {
        // First candidate wins in order; a later one may match too.
        let ex = free_text(vec!["^nope$", "second", "third"], GradingOptions::default());
        assert_eq!(TextGrader.grade(&ex, &texts(&["second"])), Grade::Correct);
        assert_eq!(TextGrader.grade(&ex, &texts(&["third"])), Grade::Correct);
    }

    #[test]
    fn fill_blank_single_slot_uses_default_options() {
        let ex = fill_blank(vec![("blank", vec!["tautology", "a tautology"])]);
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["tautology"])),
            Grade::Correct
        );
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["a tautology"])),
            Grade::Correct
        );
        // Default options ⇒ case/whitespace-insensitive.
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["  Tautology "])),
            Grade::Correct
        );
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["contradiction"])),
            Grade::Wrong
        );
    }

    #[test]
    fn fill_blank_multi_slot_all_must_match() {
        let ex = fill_blank(vec![
            ("blank1", vec!["not Q", "¬Q"]),
            ("blank2", vec!["not P", "¬P"]),
        ]);
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["not Q", "not P"])),
            Grade::Correct
        );
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["not Q", "not Q"])),
            Grade::Wrong
        ); // second slot wrong
        assert_eq!(TextGrader.grade(&ex, &texts(&["¬Q", "¬P"])), Grade::Correct);
    }

    #[test]
    fn fill_blank_slot_regex_candidates() {
        let ex = fill_blank(vec![("blank", vec!["\\d{3}-\\d{4}", "unknown"])]);
        assert_eq!(TextGrader.grade(&ex, &texts(&["555-1234"])), Grade::Correct);
        assert_eq!(TextGrader.grade(&ex, &texts(&["55-1234"])), Grade::Wrong);
        assert_eq!(TextGrader.grade(&ex, &texts(&["unknown"])), Grade::Correct);
    }

    #[test]
    fn fill_blank_entry_count_mismatch_is_wrong() {
        let ex = fill_blank(vec![("blank1", vec!["a"]), ("blank2", vec!["b"])]);
        assert_eq!(TextGrader.grade(&ex, &texts(&["a"])), Grade::Wrong);
        assert_eq!(
            TextGrader.grade(&ex, &texts(&["a", "b", "c"])),
            Grade::Wrong
        );
        assert_eq!(TextGrader.grade(&ex, &texts(&[])), Grade::Wrong);
    }

    #[test]
    fn mismatched_answer_variants_and_empty_are_wrong() {
        let ex = fill_blank(vec![("blank", vec!["x"])]);
        assert_eq!(TextGrader.grade(&ex, &UserAnswer::Bool(true)), Grade::Wrong);
        assert_eq!(TextGrader.grade(&ex, &texts(&[])), Grade::Wrong);

        let ft = free_text(vec!["y"], GradingOptions::default());
        assert_eq!(
            TextGrader.grade(&ft, &UserAnswer::Order(vec![])),
            Grade::Wrong
        );
        assert_eq!(TextGrader.grade(&ft, &texts(&[])), Grade::Wrong);
    }
}
