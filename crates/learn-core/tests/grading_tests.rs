//! Integration tests for the public grading API: kind dispatch through
//! [`learn_core::grading::grade`] and serde round-trips of [`UserAnswer`] /
//! [`Grade`] (JSON in the `attempts` table, ARCHITECTURE.md §3).

use learn_core::grading::{Grade, Grader, UserAnswer, grade};
use learn_core::model::course::{Exercise, ExerciseKind, GradingOptions, MatchPair};
use learn_core::model::progress::Rating;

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

/// One representative correct answer per kind, routed through the dispatcher.
#[test]
fn dispatcher_routes_every_kind_to_a_correct_grade() {
    let cases: Vec<(ExerciseKind, UserAnswer, Grade)> = vec![
        (
            ExerciseKind::MultipleChoice {
                options: vec!["54".into(), "56".into()],
                answer: "56".into(),
            },
            UserAnswer::Choice(1),
            Grade::Correct,
        ),
        (
            ExerciseKind::MultiSelect {
                options: vec!["0".into(), "7".into(), "14".into()],
                answers: vec!["0".into(), "14".into()],
            },
            UserAnswer::Choices(vec![2, 0]),
            Grade::Correct,
        ),
        (
            ExerciseKind::TrueFalse { answer: true },
            UserAnswer::Bool(true),
            Grade::Correct,
        ),
        (
            ExerciseKind::Numeric {
                answer: 60.0,
                tolerance: Some(0.5),
                tolerance_pct: None,
                unit: None,
            },
            UserAnswer::Number(60.2),
            Grade::Correct,
        ),
        (
            ExerciseKind::FillBlank {
                slots: vec![learn_core::model::course::FillBlankSlot {
                    name: "blank".into(),
                    answers: vec!["tautology".into()],
                }],
                grading: GradingOptions::default(),
            },
            UserAnswer::Texts(vec!["tautology".into()]),
            Grade::Correct,
        ),
        (
            ExerciseKind::FreeText {
                answers: vec!["the domain".into()],
                grading: GradingOptions::default(),
                multiline: true,
            },
            UserAnswer::Texts(vec!["The  DOMAIN".into()]),
            Grade::Correct,
        ),
        (
            ExerciseKind::Order {
                items: vec!["a".into(), "b".into()],
                answer: vec!["a".into(), "b".into()],
            },
            UserAnswer::Order(vec!["a".into(), "b".into()]),
            Grade::Correct,
        ),
        (
            ExerciseKind::Match {
                pairs: vec![MatchPair {
                    left: "l".into(),
                    right: "r".into(),
                }],
            },
            UserAnswer::Match(vec!["r".into()]),
            Grade::Correct,
        ),
        (
            ExerciseKind::Flashcard {
                front: "Q".into(),
                back: "A".into(),
            },
            UserAnswer::SelfGrade(Rating::Good),
            Grade::Correct,
        ),
    ];

    for (kind, answer, expected) in cases {
        let ex = exercise(kind.clone());
        let got = grade(&ex, &answer);
        assert_eq!(got, expected, "kind {kind}");
    }
}

/// Every [`UserAnswer`] variant survives the JSON round-trip that the
/// `attempts.answer` column performs.
#[test]
fn user_answer_json_round_trips() {
    let answers = vec![
        UserAnswer::Choice(3),
        UserAnswer::Choices(vec![0, 2]),
        UserAnswer::Bool(false),
        UserAnswer::Number(2.5),
        UserAnswer::Texts(vec!["a".into(), "b".into()]),
        UserAnswer::Order(vec!["x".into(), "y".into()]),
        UserAnswer::Match(vec!["r1".into()]),
        UserAnswer::SelfGrade(Rating::Again),
    ];
    for answer in answers {
        let json = serde_json::to_string(&answer).expect("serialize");
        let back: UserAnswer = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, answer, "round-trip of {json}");
    }
}

/// [`Grade`] (including the `Partial` payload) round-trips through JSON.
#[test]
fn grade_json_round_trips() {
    let grades = vec![
        Grade::Correct,
        Grade::NearMiss,
        Grade::Partial { score: 0.75 },
        Grade::Wrong,
    ];
    for g in grades {
        let json = serde_json::to_string(&g).expect("serialize");
        let back: Grade = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, g, "round-trip of {json}");
    }
}

/// `Grade` helper predicate.
#[test]
fn grade_correct_predicate() {
    assert!(Grade::Correct.is_correct());
    assert!(!Grade::NearMiss.is_correct());
    assert!(!Grade::Partial { score: 0.5 }.is_correct());
    assert!(!Grade::Wrong.is_correct());
}

/// Cross-kind defensiveness: a wrong [`UserAnswer`] variant grades Wrong
/// through the dispatcher rather than panicking.
#[test]
fn dispatcher_defends_against_wrong_variants() {
    let ex = exercise(ExerciseKind::Numeric {
        answer: 1.0,
        tolerance: Some(0.1),
        tolerance_pct: None,
        unit: None,
    });
    assert_eq!(grade(&ex, &UserAnswer::Bool(true)), Grade::Wrong);

    let ex = exercise(ExerciseKind::MultipleChoice {
        options: vec!["a".into()],
        answer: "a".into(),
    });
    assert_eq!(grade(&ex, &UserAnswer::Number(0.0)), Grade::Wrong);
}

/// Each per-kind [`Grader`] impl is reachable directly (the engine may call
/// them without the dispatcher).
#[test]
fn per_kind_graders_are_directly_usable() {
    use learn_core::grading::choice::ChoiceGrader;
    use learn_core::grading::flashcard::FlashcardGrader;
    use learn_core::grading::numeric::NumericGrader;
    use learn_core::grading::order::OrderGrader;
    use learn_core::grading::pair_match::MatchGrader;
    use learn_core::grading::text::TextGrader;

    let ex = exercise(ExerciseKind::TrueFalse { answer: false });
    assert_eq!(
        ChoiceGrader.grade(&ex, &UserAnswer::Bool(false)),
        Grade::Correct
    );

    let ex = exercise(ExerciseKind::Numeric {
        answer: 2.0,
        tolerance: Some(0.5),
        tolerance_pct: None,
        unit: None,
    });
    assert_eq!(
        NumericGrader.grade(&ex, &UserAnswer::Number(2.8)),
        Grade::NearMiss
    );

    let ex = exercise(ExerciseKind::FreeText {
        answers: vec!["ok".into()],
        grading: GradingOptions::default(),
        multiline: true,
    });
    assert_eq!(
        TextGrader.grade(&ex, &UserAnswer::Texts(vec!["ok".into()])),
        Grade::Correct
    );

    let ex = exercise(ExerciseKind::Order {
        items: vec!["a".into(), "b".into()],
        answer: vec!["a".into(), "b".into()],
    });
    assert_eq!(
        OrderGrader.grade(&ex, &UserAnswer::Order(vec!["b".into(), "a".into()])),
        Grade::Wrong
    );

    let ex = exercise(ExerciseKind::Match {
        pairs: vec![
            MatchPair {
                left: "l1".into(),
                right: "r1".into(),
            },
            MatchPair {
                left: "l2".into(),
                right: "r2".into(),
            },
        ],
    });
    let g = MatchGrader.grade(&ex, &UserAnswer::Match(vec!["r1".into(), "x".into()]));
    assert!(matches!(g, Grade::Partial { score } if (score - 0.5).abs() < 1e-9));

    let ex = exercise(ExerciseKind::Flashcard {
        front: "Q".into(),
        back: "A".into(),
    });
    assert_eq!(
        FlashcardGrader.grade(&ex, &UserAnswer::SelfGrade(Rating::Easy)),
        Grade::Correct
    );
}
