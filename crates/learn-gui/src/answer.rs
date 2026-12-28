//! Pure answer construction: *display* positions → canonical [`UserAnswer`].
//!
//! The engine shuffles presentation ([`NextUp::display_options`] /
//! `display_items` / `display_lefts` / `display_rights` hold **original
//! indices in display order**); grading always consumes original indices
//! (ARCHITECTURE §1). These fns are that mapping for the GUI, mirroring the
//! CLI's `parse_with_display` — but without any egui types, so they are
//! table-testable without a window.

use learn_core::grading::UserAnswer;
use learn_core::model::course::{Exercise, ExerciseKind};

/// `multiple_choice`: a display position → the canonical option index.
///
/// `None` when nothing is selected or the position is out of range.
pub fn choice(display: &[usize], selected_display_pos: usize) -> Option<UserAnswer> {
    display
        .get(selected_display_pos)
        .copied()
        .map(UserAnswer::Choice)
}

/// `multi_select`: display positions → canonical option indices (sorted —
/// the grader compares sets). `None` when empty or any position is invalid.
pub fn choices(display: &[usize], selected: &[usize]) -> Option<UserAnswer> {
    if selected.is_empty() {
        return None;
    }
    let mut idxs: Vec<usize> = Vec::with_capacity(selected.len());
    for &p in selected {
        idxs.push(*display.get(p)?);
    }
    idxs.sort_unstable();
    Some(UserAnswer::Choices(idxs))
}

/// `order`: the current arrangement (canonical item indices, permuting
/// `items`) → the item strings in the user's order. `None` when the
/// arrangement references an item out of range.
pub fn order(items: &[String], current: &[usize]) -> Option<UserAnswer> {
    let strings: Option<Vec<String>> = current.iter().map(|&i| items.get(i).cloned()).collect();
    strings.map(UserAnswer::Order)
}

/// `match`: for each displayed left (in `lefts` order), the chosen *display*
/// right position → `UserAnswer::Match` with one right string per **canonical**
/// pair, in `pairs` order (what the grader consumes).
///
/// `selected[display_left_pos]` is the chosen display-right position. `None`
/// when any left is unanswered or a position is out of range.
pub fn match_pairs(
    pairs: &[learn_core::model::course::MatchPair],
    lefts: &[usize],
    rights: &[usize],
    selected: &[Option<usize>],
) -> Option<UserAnswer> {
    if selected.len() != lefts.len() {
        return None;
    }
    // chosen[i] = right string for canonical pair i.
    let mut chosen: Vec<Option<String>> = vec![None; pairs.len()];
    for (display_pos, sel) in selected.iter().enumerate() {
        let Some(sel) = sel else { return None };
        let canonical_left = *lefts.get(display_pos)?;
        let canonical_right = *rights.get(*sel)?;
        let pair = pairs.get(canonical_right)?;
        let slot = chosen.get_mut(canonical_left)?;
        *slot = Some(pair.right.clone());
    }
    let strings: Vec<String> = chosen.into_iter().collect::<Option<Vec<_>>>()?;
    Some(UserAnswer::Match(strings))
}

/// Dispatch: build the [`UserAnswer`] for an exercise from a fully captured
/// [`AnswerInputs`]. Kinds needing no mapping (`true_false`, `numeric`,
/// `fill_blank`, `free_text`, `flashcard`) pass straight through.
pub fn answer_for(
    exercise: &Exercise,
    display: &DisplayOrder,
    inputs: &AnswerInputs,
) -> Option<UserAnswer> {
    let kind = &exercise.kind;
    match kind {
        ExerciseKind::MultipleChoice { .. } => {
            let display = display.options.as_ref()?;
            choice(display, inputs.selected_option?)
        }
        ExerciseKind::MultiSelect { .. } => {
            let display = display.options.as_ref()?;
            choices(display, &inputs.selected_options)
        }
        ExerciseKind::TrueFalse { .. } => inputs.bool_answer.map(UserAnswer::Bool),
        ExerciseKind::Numeric { .. } => inputs
            .numeric_input
            .trim()
            .parse::<f64>()
            .ok()
            .map(UserAnswer::Number),
        ExerciseKind::FillBlank { slots, .. } => {
            if inputs.fill_blanks.len() != slots.len() {
                return None;
            }
            Some(UserAnswer::Texts(inputs.fill_blanks.clone()))
        }
        ExerciseKind::FreeText { .. } => Some(UserAnswer::Texts(vec![inputs.free_text.clone()])),
        ExerciseKind::Order { items, .. } => order(items, &inputs.order_current),
        ExerciseKind::Match { pairs } => match_pairs(
            pairs,
            display.lefts.as_ref()?,
            display.rights.as_ref()?,
            &inputs.match_choices,
        ),
        ExerciseKind::Flashcard { .. } => inputs.self_grade.map(UserAnswer::SelfGrade),
    }
}

/// The presentation shuffles of one [`NextUp`](learn_core::engine::session::NextUp)
/// (original indices in display order), borrowed by [`answer_for`].
#[derive(Default)]
pub struct DisplayOrder<'a> {
    /// `NextUp::display_options` (choice kinds).
    pub options: Option<&'a [usize]>,
    /// `NextUp::display_items` (order).
    pub items: Option<&'a [usize]>,
    /// `NextUp::display_lefts` (match rows).
    pub lefts: Option<&'a [usize]>,
    /// `NextUp::display_rights` (match columns).
    pub rights: Option<&'a [usize]>,
}

/// Everything the widgets capture while one exercise is on screen.
#[derive(Debug, Clone, Default)]
pub struct AnswerInputs {
    /// Selected *display* position (`multiple_choice`).
    pub selected_option: Option<usize>,
    /// Selected *display* positions (`multi_select`).
    pub selected_options: Vec<usize>,
    /// Picked boolean (`true_false`).
    pub bool_answer: Option<bool>,
    /// Raw text (`numeric`); parsed by [`answer_for`].
    pub numeric_input: String,
    /// One entry per slot, in slot order (`fill_blank`).
    pub fill_blanks: Vec<String>,
    /// The typed text (`free_text`).
    pub free_text: String,
    /// Canonical item indices in the user's order (`order`).
    pub order_current: Vec<usize>,
    /// Per displayed left: the chosen *display* right position (`match`).
    pub match_choices: Vec<Option<usize>>,
    /// Self-rating (`flashcard`).
    pub self_grade: Option<learn_core::model::progress::Rating>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use learn_core::model::course::{Exercise, MatchPair};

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

    /// Options ["b","a","c"], display shows them in original order [1,0,2]:
    /// display position 0 = option "a" (index 1), etc.
    #[test]
    fn choice_maps_display_position_to_canonical_index() {
        let display = [1usize, 0, 2];
        assert_eq!(choice(&display, 0), Some(UserAnswer::Choice(1)));
        assert_eq!(choice(&display, 2), Some(UserAnswer::Choice(2)));
        assert_eq!(choice(&display, 3), None, "out of range");
    }

    #[test]
    fn choices_sorts_and_rejects_empty() {
        let display = [1usize, 0, 2];
        assert_eq!(
            choices(&display, &[2, 0]),
            Some(UserAnswer::Choices(vec![1, 2])),
            "canonical indices (display[2]=2, display[0]=1), sorted"
        );
        assert_eq!(choices(&display, &[]), None, "empty selection");
    }

    #[test]
    fn order_emits_item_strings_in_user_order() {
        let items: Vec<String> = ["x", "y", "z"].into_iter().map(String::from).collect();
        // User's arrangement: display rows [2, 0, 1] ⇒ items "z", "x", "y".
        assert_eq!(
            order(&items, &[2, 0, 1]),
            Some(UserAnswer::Order(vec!["z".into(), "x".into(), "y".into()]))
        );
        assert_eq!(order(&items, &[0, 5]), None, "bad index");
    }

    #[test]
    fn match_pairs_fills_canonical_pair_positions() {
        let pairs = vec![
            MatchPair {
                left: "L0".into(),
                right: "R0".into(),
            },
            MatchPair {
                left: "L1".into(),
                right: "R1".into(),
            },
            MatchPair {
                left: "L2".into(),
                right: "R2".into(),
            },
        ];
        // Display shows lefts shuffled [2, 0, 1] and rights shuffled [2, 1, 0].
        let lefts = [2usize, 0, 1];
        let rights = [2usize, 1, 0];
        // User's picks per displayed row (display-right positions):
        //   row 0 (left "L2") → right display 0 (right "R2") ✓
        //   row 1 (left "L0") → right display 2 (right "R0") ✓
        //   row 2 (left "L1") → right display 1 (right "R1") ✓
        let selected = [Some(0usize), Some(2), Some(1)];
        assert_eq!(
            match_pairs(&pairs, &lefts, &rights, &selected),
            Some(UserAnswer::Match(vec![
                "R0".into(),
                "R1".into(),
                "R2".into()
            ]))
        );
        // A half-answered board yields None.
        assert_eq!(
            match_pairs(&pairs, &lefts, &rights, &[Some(0), None, Some(1)]),
            None
        );
    }

    #[test]
    fn answer_for_dispatches_every_kind() {
        // Each kind gets its own inputs, grown from the previous snapshot.
        let empty = AnswerInputs::default();
        let inputs = AnswerInputs {
            bool_answer: Some(true),
            ..empty.clone()
        };
        let d = DisplayOrder::default();
        assert_eq!(
            answer_for(
                &exercise(ExerciseKind::TrueFalse { answer: true }),
                &d,
                &inputs
            ),
            Some(UserAnswer::Bool(true))
        );

        let inputs = AnswerInputs {
            numeric_input: " 42.5 ".into(),
            ..inputs.clone()
        };
        assert_eq!(
            answer_for(
                &exercise(ExerciseKind::Numeric {
                    answer: 42.5,
                    tolerance: Some(0.5),
                    tolerance_pct: None,
                    unit: None,
                }),
                &d,
                &inputs
            ),
            Some(UserAnswer::Number(42.5))
        );

        let inputs = AnswerInputs {
            fill_blanks: vec!["a".into(), "b".into()],
            ..inputs.clone()
        };
        assert_eq!(
            answer_for(
                &exercise(ExerciseKind::FillBlank {
                    slots: vec![
                        learn_core::model::course::FillBlankSlot {
                            name: "blank1".into(),
                            answers: vec!["a".into()]
                        },
                        learn_core::model::course::FillBlankSlot {
                            name: "blank2".into(),
                            answers: vec!["b".into()]
                        },
                    ],
                    grading: learn_core::model::course::GradingOptions::default(),
                }),
                &d,
                &inputs
            ),
            Some(UserAnswer::Texts(vec!["a".into(), "b".into()]))
        );

        let inputs = AnswerInputs {
            free_text: "essay".into(),
            ..inputs.clone()
        };
        assert_eq!(
            answer_for(
                &exercise(ExerciseKind::FreeText {
                    answers: vec!["essay".into()],
                    grading: Default::default(),
                    multiline: true,
                }),
                &d,
                &inputs
            ),
            Some(UserAnswer::Texts(vec!["essay".into()]))
        );

        let inputs = AnswerInputs {
            self_grade: Some(learn_core::model::progress::Rating::Good),
            ..inputs.clone()
        };
        assert_eq!(
            answer_for(
                &exercise(ExerciseKind::Flashcard {
                    front: "f".into(),
                    back: "b".into()
                }),
                &d,
                &inputs
            ),
            Some(UserAnswer::SelfGrade(
                learn_core::model::progress::Rating::Good
            ))
        );
    }
}
