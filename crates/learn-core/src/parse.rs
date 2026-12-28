//! Typed-line → [`UserAnswer`] parsing — the CLI's input grammar, pure.
//!
//! Split out of `cli::session` because the mapping is UI-agnostic: numbers
//! refer to the exercise's **own** (canonical) `options` / `items` / `pairs`
//! order, and [`parse_with_display`] first remaps *display* numbers (what a
//! UI shows after a seeded shuffle) through a [`NextUp`]'s shuffles.
//!
//! | kind              | line                                          |
//! |-------------------|-----------------------------------------------|
//! | `multiple_choice` | option number                               |
//! | `multi_select`   | comma-separated option numbers                |
//! | `true_false`     | `t` / `f` (also `true` / `false` / `yes` / `no`) |
//! | `numeric`        | a float                                       |
//! | `fill_blank`     | one line per blank, or comma-separated        |
//! | `free_text`      | the line verbatim                            |
//! | `order`          | item numbers separated by spaces              |
//! | `match`          | comma-separated right numbers, one per pair   |
//! | `flashcard`      | `a` / `h` / `g` / `e`                         |

use anyhow::{Context, Result, bail};

use crate::engine::session::NextUp;
use crate::grading::UserAnswer;
use crate::model::course::ExerciseKind;
use crate::model::progress::Rating;

/// Parse one typed line against an exercise's kind, mapping *display* numbers
/// (what the CLI session driver renders) through [`NextUp`]'s shuffles to the
/// original indices the graders consume, then delegating to [`parse_answer`].
pub fn parse_with_display(next: &NextUp, line: &str) -> Result<UserAnswer> {
    let exercise = &next.exercise;
    match &exercise.kind {
        ExerciseKind::MultipleChoice { .. } | ExerciseKind::MultiSelect { .. } => {
            let display = next
                .display_options
                .as_ref()
                .context("choice exercise without a display order")?;
            let canonical = remap_numbers(line, display, "option")?;
            parse_answer(&exercise.kind, &join_numbers(&canonical))
        }
        ExerciseKind::Order { .. } => {
            let display = next
                .display_items
                .as_ref()
                .context("order exercise without a display order")?;
            let canonical = remap_numbers(line, display, "position")?;
            parse_answer(&exercise.kind, &join_numbers(&canonical))
        }
        ExerciseKind::Match { pairs } => {
            // The line carries one right display-number per displayed left,
            // in display-left order; map each through the shuffles and place
            // the chosen right *string* at its canonical pair position.
            let lefts = next.display_lefts.as_ref().context("match without lefts")?;
            let rights = next
                .display_rights
                .as_ref()
                .context("match without rights")?;
            let tokens: Vec<&str> = line
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .collect();
            if tokens.len() != lefts.len() {
                bail!(
                    "expected {} answers (one per left), got {}",
                    lefts.len(),
                    tokens.len()
                );
            }
            // chosen[i] = right string for canonical pair i.
            let mut chosen: Vec<Option<String>> = vec![None; lefts.len()];
            for (display_pos, token) in tokens.iter().enumerate() {
                let right_display: usize = token
                    .parse::<usize>()
                    .with_context(|| format!("right number `{token}`"))?;
                if right_display < 1 || right_display > rights.len() {
                    bail!(
                        "right number {right_display} out of range 1..={}",
                        rights.len()
                    );
                }
                let canonical_left = lefts[display_pos];
                let canonical_right = rights[right_display - 1];
                chosen[canonical_left] = Some(pairs[canonical_right].right.clone());
            }
            let mut strings = Vec::with_capacity(chosen.len());
            for (i, c) in chosen.into_iter().enumerate() {
                match c {
                    Some(s) => strings.push(s),
                    None => bail!("left position {} unanswered", i + 1),
                }
            }
            Ok(UserAnswer::Match(strings))
        }
        _ => parse_answer(&exercise.kind, line),
    }
}

/// Map 1-based display numbers in `line` (comma- or whitespace-separated)
/// through `display` (original index per display position) to **1-based**
/// canonical numbers (what [`parse_answer`] consumes).
fn remap_numbers(line: &str, display: &[usize], what: &str) -> Result<Vec<usize>> {
    let tokens: Vec<&str> = line
        .split([' ', ','])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        bail!("expected {what} number(s), got an empty line");
    }
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let n: usize = token
            .parse::<usize>()
            .with_context(|| format!("{what} number `{token}`"))?;
        if n < 1 || n > display.len() {
            bail!("{what} number {n} out of range 1..={}", display.len());
        }
        out.push(display[n - 1] + 1); // display position → 0-based original index → 1-based number
    }
    Ok(out)
}

fn join_numbers(numbers: &[usize]) -> String {
    numbers
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse one typed line into a [`UserAnswer`], per exercise kind.
///
/// All numbers are 1-based and refer to the exercise's **own** (canonical)
/// `options` / `items` / `pairs` order — callers presenting a shuffled view
/// remap first (see [`parse_with_display`]). Pure: no IO, safe to test
/// without a TTY.
pub fn parse_answer(kind: &ExerciseKind, line: &str) -> Result<UserAnswer> {
    let line = line.trim();
    match kind {
        ExerciseKind::MultipleChoice { options, .. } => {
            let n = parse_one_index(line, options.len(), "option")?;
            Ok(UserAnswer::Choice(n - 1))
        }
        ExerciseKind::MultiSelect { options, .. } => {
            let idxs = parse_index_list(line, options.len(), "option")?;
            // parse_index_list yields 1-based numbers; the grader consumes
            // 0-based option indices.
            Ok(UserAnswer::Choices(
                idxs.into_iter().map(|i| i - 1).collect(),
            ))
        }
        ExerciseKind::TrueFalse { .. } => match line.to_ascii_lowercase().as_str() {
            "t" | "true" | "y" | "yes" => Ok(UserAnswer::Bool(true)),
            "f" | "false" | "n" | "no" => Ok(UserAnswer::Bool(false)),
            other => bail!("expected t/f, got `{other}`"),
        },
        ExerciseKind::Numeric { .. } => line
            .parse::<f64>()
            .map(UserAnswer::Number)
            .with_context(|| format!("expected a number, got `{line}`")),
        ExerciseKind::FillBlank { slots, .. } => {
            let entries: Vec<String> = if slots.len() == 1 {
                vec![line.to_string()]
            } else {
                line.split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            };
            if entries.len() != slots.len() {
                bail!(
                    "expected {} blank answer(s), got {}",
                    slots.len(),
                    entries.len()
                );
            }
            Ok(UserAnswer::Texts(entries))
        }
        ExerciseKind::FreeText { .. } => Ok(UserAnswer::Texts(vec![line.to_string()])),
        ExerciseKind::Order { items, .. } => {
            let idxs = parse_index_list_ws(line, items.len(), "item")?;
            Ok(UserAnswer::Order(
                idxs.into_iter().map(|i| items[i - 1].clone()).collect(),
            ))
        }
        ExerciseKind::Match { pairs } => {
            let idxs = parse_index_list(line, pairs.len(), "right")?;
            Ok(UserAnswer::Match(
                idxs.into_iter()
                    .map(|i| pairs[i - 1].right.clone())
                    .collect(),
            ))
        }
        ExerciseKind::Flashcard { .. } => Rating::from_name(line)
            .map(UserAnswer::SelfGrade)
            .with_context(|| format!("expected a/h/g/e, got `{line}`")),
    }
}

/// One 1-based index in `1..=len`.
fn parse_one_index(token: &str, len: usize, what: &str) -> Result<usize> {
    let n: usize = token
        .trim()
        .parse::<usize>()
        .with_context(|| format!("{what} number `{}`", token.trim()))?;
    if n < 1 || n > len {
        bail!("{what} number {n} out of range 1..={len}");
    }
    Ok(n)
}

/// Comma-separated 1-based indices in `1..=len` (at least one).
fn parse_index_list(line: &str, len: usize, what: &str) -> Result<Vec<usize>> {
    let tokens: Vec<&str> = line
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        bail!("expected at least one {what} number");
    }
    tokens
        .into_iter()
        .map(|t| parse_one_index(t, len, what))
        .collect()
}

/// Whitespace- or comma-separated 1-based indices in `1..=len`.
fn parse_index_list_ws(line: &str, len: usize, what: &str) -> Result<Vec<usize>> {
    let tokens: Vec<&str> = line
        .split([' ', ','])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        bail!("expected at least one {what} number");
    }
    tokens
        .into_iter()
        .map(|t| parse_one_index(t, len, what))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::Exercise;

    fn tf() -> Exercise {
        Exercise {
            id: "t".into(),
            kind: ExerciseKind::TrueFalse { answer: true },
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    #[test]
    fn true_false_parses_all_spellings() {
        let ex = tf();
        for good in ["t", "T", "true", "TRUE", "y", "yes"] {
            assert_eq!(
                parse_answer(&ex.kind, good).unwrap(),
                UserAnswer::Bool(true),
                "{good}"
            );
        }
        for good in ["f", "F", "false", "n", "no"] {
            assert_eq!(
                parse_answer(&ex.kind, good).unwrap(),
                UserAnswer::Bool(false),
                "{good}"
            );
        }
        assert!(parse_answer(&ex.kind, "maybe").is_err());
    }

    #[test]
    fn numeric_parses_floats_and_rejects_words() {
        let ex = Exercise {
            id: "n".into(),
            kind: ExerciseKind::Numeric {
                answer: 60.0,
                tolerance: Some(0.5),
                tolerance_pct: None,
                unit: Some("km/h".into()),
            },
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        };
        assert_eq!(
            parse_answer(&ex.kind, " 60.5 ").unwrap(),
            UserAnswer::Number(60.5)
        );
        assert!(parse_answer(&ex.kind, "fast").is_err());
    }

    #[test]
    fn fill_blank_counts_entries() {
        let single = Exercise {
            id: "fb".into(),
            kind: ExerciseKind::FillBlank {
                slots: vec![crate::model::course::FillBlankSlot {
                    name: "blank".into(),
                    answers: vec!["x".into()],
                }],
                grading: crate::model::course::GradingOptions::default(),
            },
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        };
        // Single blank: the whole line is the answer, commas included.
        assert_eq!(
            parse_answer(&single.kind, "a tautology").unwrap(),
            UserAnswer::Texts(vec!["a tautology".into()])
        );

        let multi = Exercise {
            id: "fb2".into(),
            kind: ExerciseKind::FillBlank {
                slots: vec![
                    crate::model::course::FillBlankSlot {
                        name: "blank1".into(),
                        answers: vec!["x".into()],
                    },
                    crate::model::course::FillBlankSlot {
                        name: "blank2".into(),
                        answers: vec!["y".into()],
                    },
                ],
                grading: crate::model::course::GradingOptions::default(),
            },
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        };
        assert_eq!(
            parse_answer(&multi.kind, "x, y").unwrap(),
            UserAnswer::Texts(vec!["x".into(), "y".into()])
        );
        assert!(parse_answer(&multi.kind, "x").is_err());
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;
    use crate::engine::session::NextUp;
    use crate::model::course::{Exercise, MatchPair};

    fn next_up(
        exercise: Exercise,
        display_options: Option<Vec<usize>>,
        display_items: Option<Vec<usize>>,
        display_lefts: Option<Vec<usize>>,
        display_rights: Option<Vec<usize>>,
    ) -> NextUp {
        NextUp {
            course_id: "c".into(),
            exercise_key: format!("c:{}", exercise.id),
            is_new: true,
            early: false,
            weak: false,
            exercise,
            display_options,
            display_items,
            display_lefts,
            display_rights,
            seed: 0,
        }
    }

    fn exercise(kind: ExerciseKind) -> Exercise {
        Exercise {
            id: "e".into(),
            kind,
            prompt: None,
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    /// Choice numbers are *display* positions: they map through the shuffle
    /// to the canonical option index the grader consumes.
    #[test]
    fn choice_numbers_map_through_the_display_shuffle() {
        let ex = exercise(ExerciseKind::MultipleChoice {
            options: vec!["a".into(), "b".into(), "c".into()],
            answer: "a".into(),
        });
        // Display order: canonical c, a, b.
        let next = next_up(ex, Some(vec![2, 0, 1]), None, None, None);
        // Display position 2 → canonical option 0 ("a"); position 1 → "c".
        assert_eq!(
            parse_with_display(&next, "2").unwrap(),
            UserAnswer::Choice(0)
        );
        assert_eq!(
            parse_with_display(&next, "1").unwrap(),
            UserAnswer::Choice(2)
        );
        assert!(parse_with_display(&next, "4").is_err(), "out of range");
        assert!(parse_with_display(&next, "").is_err(), "empty line");
    }

    /// Order items map the same way (display position → canonical item).
    #[test]
    fn order_items_map_through_the_display_shuffle() {
        let ex = exercise(ExerciseKind::Order {
            items: vec!["a".into(), "b".into(), "c".into()],
            answer: vec!["a".into(), "b".into(), "c".into()],
        });
        // Display order: canonical b, c, a.
        let next = next_up(ex, None, Some(vec![1, 2, 0]), None, None);
        // Typing "1 2 3" (display order) = canonical b, c, a.
        assert_eq!(
            parse_with_display(&next, "1 2 3").unwrap(),
            UserAnswer::Order(vec!["b".into(), "c".into(), "a".into()])
        );
    }

    /// The match grader needs both shuffle axes: lefts (rows) and rights
    /// (columns) are displayed independently; the answer line carries one
    /// right display-number per displayed left.
    #[test]
    fn match_maps_both_display_axes() {
        let pairs = vec![
            MatchPair {
                left: "l1".into(),
                right: "r1".into(),
            },
            MatchPair {
                left: "l2".into(),
                right: "r2".into(),
            },
            MatchPair {
                left: "l3".into(),
                right: "r3".into(),
            },
        ];
        let ex = exercise(ExerciseKind::Match { pairs });
        // Displayed rows: canonical lefts 2, 0, 1. Displayed columns:
        // canonical rights 1, 2, 0.
        let next = next_up(ex, None, None, Some(vec![2, 0, 1]), Some(vec![1, 2, 0]));
        // "3 1 2" per displayed row:
        //   row 0 (canonical l3) picks right display 3 → canonical r1
        //   row 1 (canonical l1) picks right display 1 → canonical r2
        //   row 2 (canonical l2) picks right display 2 → canonical r3
        assert_eq!(
            parse_with_display(&next, "3, 1, 2").unwrap(),
            UserAnswer::Match(vec!["r2".into(), "r3".into(), "r1".into()])
        );
        // One answer per displayed left, or error.
        assert!(parse_with_display(&next, "1, 2").is_err());
        assert!(
            parse_with_display(&next, "9, 1, 2").is_err(),
            "out of range"
        );
    }
}
