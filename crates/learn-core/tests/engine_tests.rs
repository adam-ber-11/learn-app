//! M4 engine tests — scripted sessions over the session engine: intro
//! gating, full correct runs, lapse→relearn, hint penalty, staleness reset
//! across two engines on one db file, and the `daily_new` cap. All against
//! in-memory (or temp-file) databases with fixed seeds and a settable clock.

use std::path::PathBuf;

use chrono::{DateTime, Duration, Utc};

use learn_core::engine::session::{Engine, PracticeGoal};
use learn_core::grading::UserAnswer;
use learn_core::loader::{content_hash, load_file, load_str};
use learn_core::model::course::{Course, Exercise, ExerciseKind};
use learn_core::model::progress::Rating;
use learn_core::parse::parse_with_display;

/// A course file from the workspace fixture directory (`courses/`).
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../courses")
        .join(name)
}

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

/// Two true_false exercises: `e2` gated behind `e1` (mastery streak 2).
const MINI: &str = r#"
    [course]
    id = "mini"
    title = "Mini"
    [[exercise]]
    id = "e1"
    kind = "true_false"
    prompt = "q1"
    explanation = "x"
    answer = true
    difficulty = 1
    [[exercise]]
    id = "e2"
    kind = "true_false"
    prompt = "q2"
    explanation = "x"
    answer = false
    difficulty = 1
    prerequisites = ["e1"]
"#;

/// One numeric exercise (60 ± 0.5), no prerequisites.
const NUMERIC: &str = r#"
    [course]
    id = "num"
    title = "Numeric"
    [[exercise]]
    id = "n1"
    kind = "numeric"
    prompt = "q"
    explanation = "e"
    answer = 60.0
    tolerance = 0.5
    difficulty = 2
"#;

fn mini_engine() -> Engine {
    let course = load_str(&PathBuf::from("mini.toml"), MINI).expect("mini course");
    Engine::new(vec![course], None).expect("engine")
}

fn numeric_engine() -> Engine {
    let course = load_str(&PathBuf::from("num.toml"), NUMERIC).expect("numeric course");
    Engine::new(vec![course], None).expect("engine")
}

/// Three independent true_false exercises (no prerequisites) — the
/// adaptive feed's playground. Identical difficulties keep the seeded FSRS
/// stabilities equal, so the weak-spot order is fully deterministic (the
/// scheduler unit tests cover the ordering across *different* stabilities).
const PRACTICE: &str = r#"
    [course]
    id = "prac"
    title = "Practice"
    [[exercise]]
    id = "p1"
    kind = "true_false"
    prompt = "q1"
    answer = true
    difficulty = 1
    [[exercise]]
    id = "p2"
    kind = "true_false"
    prompt = "q2"
    answer = false
    difficulty = 1
    [[exercise]]
    id = "p3"
    kind = "true_false"
    prompt = "q3"
    answer = true
    difficulty = 1
"#;

fn practice_engine() -> Engine {
    let course = load_str(&PathBuf::from("prac.toml"), PRACTICE).expect("practice course");
    Engine::new(vec![course], None).expect("engine")
}

fn math_engine() -> Engine {
    let course = load_file(&fixture("math.toml")).expect("math course");
    Engine::new(vec![course], None)
        .expect("engine")
        .with_seed(1234)
}

fn at(iso: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(iso)
        .expect("rfc3339")
        .with_timezone(&Utc)
}

/// The fully-correct [`UserAnswer`] for any exercise kind.
fn answer_for(exercise: &Exercise) -> UserAnswer {
    match &exercise.kind {
        ExerciseKind::MultipleChoice { options, answer } => {
            let idx = options
                .iter()
                .position(|o| o == answer)
                .expect("answer is one of the options");
            UserAnswer::Choice(idx)
        }
        ExerciseKind::MultiSelect { options, answers } => UserAnswer::Choices(
            answers
                .iter()
                .map(|a| {
                    options
                        .iter()
                        .position(|o| o == a)
                        .expect("answer is one of the options")
                })
                .collect(),
        ),
        ExerciseKind::TrueFalse { answer } => UserAnswer::Bool(*answer),
        ExerciseKind::Numeric { answer, .. } => UserAnswer::Number(*answer),
        ExerciseKind::FillBlank { slots, .. } => {
            UserAnswer::Texts(slots.iter().map(|s| s.answers[0].clone()).collect())
        }
        ExerciseKind::FreeText { answers, .. } => {
            // The last candidate: a literal that regex-matches itself, so
            // submitting it verbatim always grades correct.
            UserAnswer::Texts(vec![answers.last().expect("non-empty answers").clone()])
        }
        ExerciseKind::Order { answer, .. } => UserAnswer::Order(answer.clone()),
        ExerciseKind::Match { pairs } => {
            UserAnswer::Match(pairs.iter().map(|p| p.right.clone()).collect())
        }
        ExerciseKind::Flashcard { .. } => UserAnswer::SelfGrade(Rating::Good),
    }
}

// ---------------------------------------------------------------------------
// introduction gating
// ---------------------------------------------------------------------------

#[test]
fn introduction_is_gated_by_prerequisites() {
    let mut e = mini_engine();

    // e1 (no prereqs) is first in file order.
    let nu = e.next().expect("next").expect("e1");
    assert_eq!(nu.exercise.id, "e1");
    assert!(nu.is_new);
    e.submit(&UserAnswer::Bool(true), false).expect("submit");

    // e2's prereq e1 has streak 1 < mastery_streak (2) ⇒ nothing else to do.
    assert!(e.next().expect("next").is_none(), "e2 must stay gated");

    // Fast-forward to e1's scheduled review; a second correct streak-2
    // answer unlocks e2.
    let st = e.state("mini:e1").expect("state").expect("row");
    e.set_now(st.due);
    let nu = e.next().expect("next").expect("e1 review");
    assert_eq!(nu.exercise.id, "e1");
    assert!(!nu.is_new);
    e.submit(&UserAnswer::Bool(true), false).expect("submit");

    let nu = e.next().expect("next").expect("e2");
    assert_eq!(nu.exercise.id, "e2");
    assert!(nu.is_new);
}

// ---------------------------------------------------------------------------
// full correct run through every kind
// ---------------------------------------------------------------------------

#[test]
fn correct_run_serves_every_kind() {
    // The three fixture courses pruned to one exercise per kind (keeping
    // prerequisite chains intact: lg-005 needs lg-001, which is kept).
    // math.toml covers multiple_choice, multi_select, numeric and order;
    // logic.toml covers true_false, fill_blank, free_text, match and
    // flashcard.
    let keep_math = ["math-001", "math-003", "math-004", "math-006"];
    let keep_logic = ["lg-001", "lg-002", "lg-004", "lg-005", "lg-006"];

    let mut math: Course = load_file(&fixture("math.toml")).expect("math");
    math.exercises
        .retain(|e| keep_math.contains(&e.id.as_str()));
    assert_eq!(math.exercises.len(), keep_math.len());

    let mut logic: Course = load_file(&fixture("logic.toml")).expect("logic");
    logic
        .exercises
        .retain(|e| keep_logic.contains(&e.id.as_str()));
    assert_eq!(logic.exercises.len(), keep_logic.len());

    let keep: Vec<String> = keep_math
        .iter()
        .chain(keep_logic.iter())
        .map(|s| s.to_string())
        .collect();

    let mut e = Engine::new(vec![math, logic], None)
        .expect("engine")
        .with_seed(99);
    let mut served: Vec<String> = Vec::new();

    for _ in 0..60 {
        let Some(nu) = e.next().expect("next") else {
            // Nothing due/eligible right now — advance the clock so reviews
            // (and the gated lg-005's prereq streak) become available.
            e.set_now(e.now() + Duration::days(1));
            continue;
        };
        let fb = e.submit(&answer_for(&nu.exercise), false).expect("submit");
        assert!(fb.correct, "{} should grade correct", nu.exercise.id);
        assert_eq!(fb.rating, Rating::Good, "correct ⇒ Good (no hint)");
        if !served.contains(&nu.exercise.id) {
            served.push(nu.exercise.id.clone());
        }
    }

    for id in keep {
        assert!(
            served.contains(&id.to_string()),
            "never served {id}: {served:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// lapse → relearn
// ---------------------------------------------------------------------------

#[test]
fn lapse_then_good_follows_fsrs_relearning() {
    let mut e = numeric_engine();

    let nu = e.next().expect("next").expect("n1");
    assert!(nu.is_new);
    let fb = e.submit(&UserAnswer::Number(100.0), false).expect("submit");
    assert_eq!(fb.rating, Rating::Again, "first wrong ⇒ Again");
    let st = e.state(&nu.exercise_key).expect("state").expect("row");
    assert_eq!(st.lapses, 1);
    assert_eq!(st.reps, 1, "the attempt still counts as a review");
    assert_eq!(st.consecutive_correct, 0);
    // FSRS relearn is sub-day; the engine rounds the due date up to a day.
    assert!(st.due <= e.now() + Duration::days(1));

    // Due again (next day at the latest); a correct answer is a success.
    e.set_now(st.due);
    let nu = e.next().expect("next").expect("n1 review");
    assert!(!nu.is_new);
    let fb = e.submit(&UserAnswer::Number(60.0), false).expect("submit");
    assert!(fb.correct);
    assert_eq!(fb.rating, Rating::Good);
    assert!(fb.interval_days > 0.0);
    let st = e.state(&nu.exercise_key).expect("state").expect("row");
    assert_eq!(st.reps, 2);
    assert_eq!(st.consecutive_correct, 1);

    // A third wrong answer now grades Hard (lapses ≥ 1 ⇒ no repeat Again).
    let next_due = st.due;
    e.set_now(next_due);
    e.next().expect("next").expect("n1 review");
    let fb = e.submit(&UserAnswer::Number(55.0), false).expect("submit");
    assert_eq!(fb.rating, Rating::Hard);
}

// ---------------------------------------------------------------------------
// hint penalty
// ---------------------------------------------------------------------------

#[test]
fn hint_penalty_is_observable_in_feedback() {
    // Anchor both engines to one clock so `due` is comparable.
    let anchored = |hinted: bool| {
        let mut e = numeric_engine();
        e.set_now(at("2026-01-01T00:00:00Z"));
        e.next().expect("next");
        let fb = e.submit(&UserAnswer::Number(60.0), hinted).expect("submit");
        (fb.rating, fb.due, fb.hinted)
    };
    let (plain_rating, plain_due, plain_flag) = anchored(false);
    assert_eq!(plain_rating, Rating::Good);
    assert!(!plain_flag);

    let (hinted_rating, hinted_due, hinted_flag) = anchored(true);
    assert_eq!(hinted_rating, Rating::Hard, "Good downgraded one step");
    assert!(hinted_flag, "feedback records the hint");
    // Same correctness, smaller scheduling signal: Hard instead of Good, so
    // the hinted item is never due later than the plain one.
    assert!(hinted_due <= plain_due);
}

// ---------------------------------------------------------------------------
// staleness reset across two engines on one db file
// ---------------------------------------------------------------------------

#[test]
fn content_hash_change_resets_the_schedule_but_keeps_history() {
    let dir = std::env::temp_dir().join(format!("learn_app_m4_{}", uuid::Uuid::new_v4()));
    let db = dir.join("data").join("learn_app.db");
    let course = load_file(&fixture("math.toml")).expect("math");

    // Engine 1: introduce math-001 and answer it correctly once.
    {
        let mut e = Engine::new(vec![course.clone()], Some(&db)).expect("engine 1");
        let nu = e.next().expect("next").expect("math-001");
        assert_eq!(nu.exercise.id, "math-001");
        e.submit(&answer_for(&nu.exercise), false).expect("submit");
        let st = e.state("math:math-001").expect("state").expect("row");
        assert_eq!(st.reps, 1);
        assert!(st.introduced);
    }

    // Edit the content ⇒ new hash for math-001.
    let mut edited = course.clone();
    edited.exercises[0].difficulty = 5;
    assert_ne!(
        content_hash(&course.exercises[0]),
        content_hash(&edited.exercises[0])
    );

    // Engine 2 over the same file: its *construction* detects the stale row
    // (content hash changed) and resets the schedule immediately — the
    // attempt history survives, the schedule does not.
    let mut e2 = Engine::new(vec![edited.clone()], Some(&db)).expect("engine 2");
    let before = e2.state("math:math-001").expect("state").expect("row");
    assert_eq!(
        before.reps, 0,
        "the stale row is reset when engine 2 starts (history stays in `attempts`)"
    );
    assert!(
        !before.introduced,
        "reset exercise re-enters the intro queue"
    );

    let nu = e2.next().expect("next").expect("math-001 again");
    assert_eq!(nu.exercise.id, "math-001");
    let after = e2.state("math:math-001").expect("state").expect("row");
    assert_eq!(after.reps, 0, "schedule reset on hash change");
    assert_eq!(after.interval_days, 0.0);
    assert_eq!(after.content_hash, content_hash(&edited.exercises[0]));

    // Attempt history kept (append-only log untouched by the reset).
    assert_eq!(e2.attempts().expect("attempts").len(), 1);

    // The connection outlives the assertions: Windows cannot delete files
    // SQLite still holds open, so drop it before the temp-dir cleanup.
    drop(e2);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

// ---------------------------------------------------------------------------
// daily_new cap
// ---------------------------------------------------------------------------

#[test]
fn daily_new_caps_introductions() {
    let mut e = math_engine();
    e.config_mut().daily_new = 2;

    let a = e.next().expect("next").expect("first new");
    assert!(a.is_new);
    assert_eq!(a.exercise.id, "math-001");
    e.submit(&answer_for(&a.exercise), false).expect("submit");

    // math-002 is still gated (math-001 streak 1), so the next eligible new
    // item is math-003.
    let b = e.next().expect("next").expect("second new");
    assert!(b.is_new);
    assert_eq!(b.exercise.id, "math-003");
    e.submit(&answer_for(&b.exercise), false).expect("submit");

    assert_eq!(e.new_served(), 2);
    // Cap reached ⇒ nothing more this session (math-001/003 due tomorrow).
    assert!(
        e.next().expect("next").is_none(),
        "daily_new cap must stop intros"
    );
}

// ---------------------------------------------------------------------------
// lessons (FORMAT.md §3)
// ---------------------------------------------------------------------------

/// A course whose only exercise gates on a lesson read.
const LESSON_GATE: &str = r#"
    [course]
    id = "lg"
    title = "Lesson gate"
    [[lesson]]
    id = "l1"
    title = "Lesson one"
    body = "Theory."
    [[exercise]]
    id = "e1"
    kind = "true_false"
    prompt = "q"
    explanation = "x"
    answer = true
    prerequisites = ["l1"]
"#;

fn lesson_gate_engine() -> Engine {
    let course = load_str(&PathBuf::from("lg.toml"), LESSON_GATE).expect("lesson course");
    Engine::new(vec![course], None).expect("engine")
}

#[test]
fn lesson_gating_blocks_until_the_lesson_is_read() {
    let mut e = lesson_gate_engine();
    // The lesson is unread ⇒ e1 stays gated ⇒ nothing to serve.
    assert!(
        e.next().expect("next").is_none(),
        "the unread lesson gates e1"
    );
    assert!(!e.lesson_read("lg", "l1").expect("read state"));

    // Marking it read unlocks the exercise.
    e.mark_read("lg", "l1").expect("mark read");
    assert!(e.lesson_read("lg", "l1").expect("read state"));
    let nu = e.next().expect("next").expect("e1");
    assert_eq!(nu.exercise.id, "e1");

    // Marking it unread re-gates (a fresh engine re-reads the state).
    e.mark_unread("lg", "l1").expect("mark unread");
    assert!(!e.lesson_read("lg", "l1").expect("read state"));
}

#[test]
fn mark_read_is_idempotent_and_stamps_the_clock() {
    let mut e = lesson_gate_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.mark_read("lg", "l1").expect("first mark");
    let first = e.lesson_state("lg", "l1").expect("state").expect("row");
    assert_eq!(first.read_at, at("2026-01-01T00:00:00Z"));

    // Re-marking refreshes the row in place (one row, later timestamp).
    e.set_now(at("2026-02-01T00:00:00Z"));
    e.mark_read("lg", "l1").expect("re-mark");
    let second = e.lesson_state("lg", "l1").expect("state").expect("row");
    assert_eq!(second.read_at, at("2026-02-01T00:00:00Z"));
    assert_eq!(e.lesson_states().expect("states").len(), 1);

    // Marking unread drops the row; marking again re-inserts it.
    e.mark_unread("lg", "l1").expect("unread");
    assert!(e.lesson_state("lg", "l1").expect("state").is_none());
}

#[test]
fn orphan_lesson_rows_are_pruned_at_construction() {
    let dir = std::env::temp_dir().join(format!("learn_app_lessons_{}", uuid::Uuid::new_v4()));
    let db = dir.join("lessons.db");
    let course = load_str(&PathBuf::from("lg.toml"), LESSON_GATE).expect("lesson course");

    // Engine 1 marks the lesson read.
    {
        let mut e = Engine::new(vec![course.clone()], Some(&db)).expect("engine 1");
        e.mark_read("lg", "l1").expect("mark read");
        assert_eq!(e.lesson_states().expect("states").len(), 1);
    }

    // Engine 2 over the same file with the lesson *removed* ⇒ the read row
    // is pruned at construction (the lesson can never be read again).
    let mut edited = course;
    edited.lessons.clear();
    let e2 = Engine::new(vec![edited], Some(&db)).expect("engine 2");
    assert!(e2.lesson_states().expect("states").is_empty());

    // Windows cannot delete files SQLite still holds open (see the
    // content-hash test) — drop the engine before the temp-dir cleanup.
    drop(e2);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn a_lessons_only_course_serves_no_exercises() {
    // The lessons-only edge case: the engine runs, serves nothing, and the
    // empty session leaves no history row.
    let course = load_str(
        &PathBuf::from("theory.toml"),
        r#"
        [course]
        id = "th"
        title = "Theory"
        [[lesson]]
        id = "t1"
        title = "One"
        body = "b"
        "#,
    )
    .expect("theory course");
    let mut e = Engine::new(vec![course], None).expect("engine");
    e.begin_session().expect("begin session");
    assert!(e.next().expect("next").is_none(), "no exercises to serve");
    // The lessons are still readable through the read API.
    e.mark_read("th", "t1").expect("mark read");
    assert!(e.lesson_read("th", "t1").expect("read state"));
    e.end_session().expect("end session");
}

// ---------------------------------------------------------------------------
// CLI display-number parsing against engine shuffles
// ---------------------------------------------------------------------------

#[test]
fn typed_display_numbers_map_back_to_canonical_answers() {
    let mut e = math_engine();

    // multiple_choice: find where the correct option is *displayed*.
    let nu = e.next().expect("next").expect("math-001");
    let display = nu.display_options.clone().expect("choice shuffles");
    let options = match &nu.exercise.kind {
        ExerciseKind::MultipleChoice { options, .. } => options,
        other => panic!("expected multiple_choice, got {other}"),
    };
    let correct_display = display
        .iter()
        .position(|&idx| options[idx] == "56")
        .expect("56 is displayed")
        + 1;
    let answer = parse_with_display(&nu, &correct_display.to_string()).expect("parse");
    assert_eq!(
        answer,
        UserAnswer::Choice(1),
        "display number maps to option index 1"
    );
    e.submit(&answer, false).expect("submit");

    // order: type the displayed positions in canonical-answer order.
    let mut order_nu = None;
    let mut guard = 0;
    while guard < 40 {
        guard += 1;
        let Some(nu) = e.next().expect("next") else {
            e.set_now(e.now() + Duration::days(1));
            continue;
        };
        if nu.exercise.id == "math-006" {
            order_nu = Some(nu);
            break;
        }
        e.submit(&answer_for(&nu.exercise), false).expect("submit");
    }
    let nu = order_nu.expect("math-006 served");
    let display = nu.display_items.clone().expect("order shuffles");
    let canonical = match &nu.exercise.kind {
        ExerciseKind::Order { answer, .. } => answer,
        other => panic!("expected order, got {other}"),
    };
    let items = match &nu.exercise.kind {
        ExerciseKind::Order { items, .. } => items,
        other => panic!("expected order, got {other}"),
    };
    let typed: Vec<String> = canonical
        .iter()
        .map(|item| {
            let idx = items
                .iter()
                .position(|i| i == item)
                .expect("item displayed");
            (display.iter().position(|&d| d == idx).expect("displayed") + 1).to_string()
        })
        .collect();
    let line = typed.join(" ");
    let answer = parse_with_display(&nu, &line).expect("parse order");
    assert_eq!(answer, UserAnswer::Order(canonical.clone()));
}

// ---------------------------------------------------------------------------
// adaptive practice feed (M8)
// ---------------------------------------------------------------------------

/// Introduce every exercise of a practice engine (correct answers), so the
/// weak-spot pool has content. Returns nothing — the states persist.
fn introduce_all(e: &mut Engine) {
    for (id, answer) in [("p1", true), ("p2", false), ("p3", true)] {
        let nu = e
            .next()
            .expect("next")
            .unwrap_or_else(|| panic!("{id} never served"));
        assert_eq!(nu.exercise.id, id);
        e.submit(&UserAnswer::Bool(answer), false).expect("submit");
    }
}

#[test]
fn practice_attempts_goal_counts_submits_and_stops() {
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::Attempts(2), true);
    assert_eq!(e.practice_progress(), Some((0, 2)));

    // Nothing due/introduced yet ⇒ the feed falls through to new
    // introductions (include_new = true).
    let a = e.next().expect("next").expect("first new");
    assert!(a.is_new && !a.early);
    e.submit(&UserAnswer::Bool(true), false).expect("submit");
    assert_eq!(e.practice_progress(), Some((1, 2)));

    let b = e.next().expect("next").expect("second new");
    assert!(b.is_new && !b.early);
    e.submit(&UserAnswer::Bool(false), false).expect("submit");
    assert_eq!(e.practice_progress(), Some((2, 2)));

    // Goal met ⇒ Done, even though p3 was never introduced.
    assert!(e.next().expect("next").is_none());
    assert_eq!(e.practice_progress(), Some((2, 2)));
}

#[test]
fn practice_no_new_leaves_a_fresh_engine_done() {
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::ClearWeak, false);
    // No introduced exercises and no new introductions allowed ⇒ nothing.
    assert!(e.next().expect("next").is_none());
}

#[test]
fn practice_feed_orders_weak_spots_weakest_first() {
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::ClearWeak, true);
    introduce_all(&mut e);

    // A moment past the R < 0.99 crossing but still *before* the
    // (day-rounded) due date — the adaptive feed's window: every
    // introduced exercise is weak, none is due. Half the scheduled
    // stability is safely inside it for any FSRS output (0.5·S > 0.087·S
    // crossing, 0.5·S < round(S) due).
    e.config_mut().desired_retention = 0.99;
    let stability = e.state("prac:p1").expect("state").expect("row").stability;
    let hours = (f64::from(stability) * 12.0) as i64;
    e.set_now(at("2026-01-01T00:00:00Z") + Duration::try_hours(hours).expect("hours"));

    // The order among equally weak items is noisy (the per-call jitter),
    // but every serve is a weak spot, each correct answer resolves its
    // exercise, and the feed exhausts once all three are resolved.
    let mut served: Vec<String> = Vec::new();
    for _ in 0..12 {
        let Some(nu) = e.next().expect("next") else {
            break;
        };
        assert!(nu.early, "{} served early", nu.exercise.id);
        assert!(nu.weak, "{} is a weak spot", nu.exercise.id);
        assert!(!nu.is_new);
        served.push(nu.exercise.id.clone());
        e.submit(&answer_for(&nu.exercise), false).expect("submit");
    }
    served.sort();
    assert_eq!(served, vec!["p1", "p2", "p3"], "the weak spots, all served");

    // Loop prevention + natural exhaustion: every exercise was served and
    // resolved this round ⇒ the pool is empty.
    assert!(e.next().expect("next").is_none());
}

#[test]
fn practice_early_good_extends_stability() {
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::ClearWeak, true);
    // Introduce p1 with a correct answer, then early-review it (strict
    // retention, past the recall crossing but before its due date) — the
    // early "Good" must grow the stability (self-limiting feed).
    let nu = e.next().expect("next").expect("p1");
    e.submit(&answer_for(&nu.exercise), false).expect("submit");
    let before = e.state("prac:p1").expect("state").expect("row");
    assert!(before.stability > 0.0);

    e.config_mut().desired_retention = 0.99;
    let hours = (f64::from(before.stability) * 12.0) as i64;
    e.set_now(e.now() + Duration::try_hours(hours).expect("hours"));
    let early = e.next().expect("next").expect("an early review");
    assert_eq!(early.exercise.id, "p1");
    assert!(early.early);
    let fb = e
        .submit(&answer_for(&early.exercise), false)
        .expect("submit");
    assert!(fb.correct);
    let after = e.state("prac:p1").expect("state").expect("row");
    assert!(
        after.stability > before.stability,
        "an early Good extends stability: {} ⇒ {}",
        before.stability,
        after.stability
    );
    // p1 is seen and back above the threshold — the next serve is an
    // unrelated *new* introduction (p2), never another early p1.
    let next = e.next().expect("next").expect("p2");
    assert_eq!(next.exercise.id, "p2");
    assert!(next.is_new && !next.early);
}

#[test]
fn practice_requeues_a_lapse_within_the_session() {
    // Repeat-until-correct: a wrong answer re-serves the exercise
    // immediately (fresh presentation seed) — and once it is recovered,
    // the feed moves on to the next exercise.
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::ClearWeak, true);

    let nu = e.next().expect("next").expect("p1");
    assert_eq!(nu.exercise.id, "p1");
    e.submit(&UserAnswer::Bool(false), false).expect("submit"); // wrong ⇒ Again

    let again = e.next().expect("next").expect("the lapse comes back");
    assert_eq!(again.exercise.id, "p1");
    assert!(
        !again.is_new,
        "the repeat re-serves the introduced exercise"
    );
    e.submit(&answer_for(&again.exercise), false)
        .expect("submit"); // recovered

    // Recovered ⇒ the feed moves on to the next exercise.
    let next = e.next().expect("next").expect("p2");
    assert_eq!(next.exercise.id, "p2");
}

#[test]
fn practice_resurfaces_a_previous_sessions_lapse() {
    // Lapsed in an *earlier* session: R is ~1.0 again (the review just
    // happened) and due is tomorrow, yet the exercise is still an
    // unrecovered weak spot — the feed must offer it, not say "nothing".
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");

    // A plain session introduces p1 and fails it.
    let nu = e.next().expect("next").expect("p1");
    assert_eq!(nu.exercise.id, "p1");
    e.submit(&UserAnswer::Bool(false), false).expect("submit"); // Again

    // Now switch to practice (no new items): the lapse is the pool.
    e.start_practice(PracticeGoal::ClearWeak, false);
    let lapsed = e.next().expect("next").expect("the lapsed p1");
    assert_eq!(lapsed.exercise.id, "p1");
    assert!(lapsed.early);
    assert!(!lapsed.is_new);
}

#[test]
fn practice_repeats_a_lapse_until_recovered() {
    // Every wrong answer re-serves the exercise (repeat-until-correct) —
    // repeats are unlimited within the session until it is recovered.
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::Attempts(10), true);

    let nu = e.next().expect("next").expect("p1");
    assert_eq!(nu.exercise.id, "p1");
    e.submit(&UserAnswer::Bool(false), false).expect("submit"); // wrong ⇒ Again

    for round in 1..=3 {
        let again = e.next().expect("next").expect("re-queued");
        assert_eq!(again.exercise.id, "p1", "lapse #{round} re-queued");
        assert!(!again.is_new, "lapse #{round} re-served, not re-introduced");
        e.submit(&UserAnswer::Bool(false), false).expect("submit");
    }

    // A correct answer recovers it; the feed moves on.
    let again = e.next().expect("next").expect("re-queued");
    assert_eq!(again.exercise.id, "p1");
    e.submit(&answer_for(&again.exercise), false)
        .expect("submit");
    let next = e.next().expect("next").expect("p2");
    assert_eq!(next.exercise.id, "p2");
}

#[test]
fn wrong_answers_repeat_until_correct_in_a_plain_session() {
    // Repeat-until-correct outside practice too: a wrong answer keeps the
    // exercise on stage until it is answered correctly, then the queue
    // moves on.
    let mut e = numeric_engine(); // n1: 60 ± 0.5, no prerequisites
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");

    let nu = e.next().expect("next").expect("n1");
    assert_eq!(nu.exercise.id, "n1");
    e.submit(&UserAnswer::Number(10.0), false).expect("submit"); // wrong

    let again = e.next().expect("next").expect("n1 repeats");
    assert_eq!(
        again.exercise.id, "n1",
        "a wrong answer repeats the exercise"
    );
    assert!(!again.is_new, "the repeat re-serves, not re-introduces");
    e.submit(&answer_for(&again.exercise), false)
        .expect("submit");
    assert!(e.next().expect("next").is_none(), "the session is done");
}

#[test]
fn clear_weak_ignores_the_daily_new_cap() {
    // The `ClearWeak` goal keeps introducing new exercises past the
    // `daily_new` pace cap — the session used to end after a few
    // exercises while unintroduced ones remained.
    let mut e = practice_engine();
    e.config_mut().daily_new = 1; // the plain-session cap: one per day
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::ClearWeak, true);

    let mut served: Vec<String> = Vec::new();
    for _ in 0..6 {
        let Some(nu) = e.next().expect("next") else {
            break;
        };
        served.push(nu.exercise.id.clone());
        e.submit(&answer_for(&nu.exercise), false).expect("submit");
    }
    served.sort();
    assert_eq!(served, vec!["p1", "p2", "p3"], "all exercises introduced");
}

#[test]
fn infinite_practice_never_exhausts() {
    // The Infinite goal keeps feeding: new introductions first, then the
    // weak-spot pool, then the filler stage — the session runs until the
    // user ends it (no natural exhaustion, no attempt cap).
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::Infinite, true);

    for round in 0..10 {
        let nu = e.next().expect("next").expect("infinite keeps feeding");
        assert!(
            matches!(nu.exercise.id.as_str(), "p1" | "p2" | "p3"),
            "round {round} served {}",
            nu.exercise.id
        );
        e.submit(&answer_for(&nu.exercise), false).expect("submit");
    }
    // No fixed target for the Infinite goal.
    assert_eq!(e.practice_progress(), None);
}

#[test]
fn practice_attempts_goal_feeds_filler_when_the_pool_is_empty() {
    // The N-exercises goal outranks the pool: once every exercise is
    // introduced with R ≈ 1.0 and nothing lapsed, the filler feed keeps
    // serving — most-likely-to-be-forgotten first (ties → exercise key).
    let mut e = practice_engine();
    e.set_now(at("2026-01-01T00:00:00Z"));
    e.begin_session().expect("begin session");
    e.start_practice(PracticeGoal::Attempts(5), true);

    for (id, answer) in [("p1", true), ("p2", false), ("p3", true)] {
        let nu = e.next().expect("next").expect("new");
        assert_eq!(nu.exercise.id, id);
        e.submit(&UserAnswer::Bool(answer), false).expect("submit");
    }
    assert_eq!(e.practice_progress(), Some((3, 5)));

    // Weak pool empty (all resolved) and no new introductions left ⇒
    // the filler stage: early, *not* weak, any introduced exercise — the
    // N-goal keeps feeding at high retrievability instead of stalling.
    // Which one is noisy by design; repeats are possible and fine.
    for _ in 0..2 {
        e.set_now(e.now() + chrono::Duration::minutes(5));
        let nu = e.next().expect("next").expect("filler");
        assert!(
            matches!(nu.exercise.id.as_str(), "p1" | "p2" | "p3"),
            "filler serves an introduced exercise"
        );
        assert!(nu.early && !nu.weak, "filler, not a weak spot");
        assert!(!nu.is_new);
        e.submit(&answer_for(&nu.exercise), false).expect("submit");
    }
    assert_eq!(e.practice_progress(), Some((5, 5)));
    assert!(e.next().expect("next").is_none(), "goal met");
}

// ---------------------------------------------------------------------------
// orphan rows — exercises/lessons removed from the file after their rows
// existed (a hand edit, a merge rename, a deleted course file)
// ---------------------------------------------------------------------------

/// An `srs_state` row whose exercise vanished from the course file is
/// pruned at engine construction: it must never block the due reviews
/// behind it (the selection used to stop at the most-overdue key, and an
/// orphan key fell straight through to new introductions).
#[test]
fn orphan_srs_rows_are_pruned_and_never_block_reviews() {
    let dir = std::env::temp_dir().join(format!("learn_app_orphan_{}", uuid::Uuid::new_v4()));
    let db = dir.join("data").join("learn_app.db");

    // Engine 1: introduce p1 on the practice course (three exercises).
    {
        let course = load_str(&PathBuf::from("prac.toml"), PRACTICE).expect("practice course");
        let mut e = Engine::new(vec![course], Some(&db)).expect("engine 1");
        let nu = e.next().expect("next").expect("p1");
        assert_eq!(nu.exercise.id, "p1");
        e.submit(&answer_for(&nu.exercise), false).expect("submit");
        assert!(e.state("prac:p1").expect("state").is_some());
    }

    // The course file "loses" p1 — engine 2 loads only p2/p3.
    let course = load_str(&PathBuf::from("prac.toml"), PRACTICE).expect("practice course");
    let trimmed = Course {
        exercises: course
            .exercises
            .iter()
            .filter(|e| e.id != "p1")
            .cloned()
            .collect(),
        ..course
    };
    let mut e2 = Engine::new(vec![trimmed], Some(&db)).expect("engine 2");
    assert!(
        e2.state("prac:p1").expect("state").is_none(),
        "the orphan schedule is pruned at construction"
    );
    // The remaining exercises still serve — no orphan stalls the queue.
    let nu = e2.next().expect("next").expect("p2");
    assert_eq!(nu.exercise.id, "p2");
    // The attempt log survives (append-only — pruning touches schedules only).
    assert_eq!(e2.attempts().expect("attempts").len(), 1);

    // Windows cannot delete files SQLite still holds open — drop first.
    drop(e2);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

// ---------------------------------------------------------------------------
// session bookkeeping edge cases
// ---------------------------------------------------------------------------

/// A second `submit` without an intervening `next` is refused — it would
/// otherwise re-apply an FSRS review *and* insert a second attempt, double-
/// counting the rep.
#[test]
fn double_submit_is_refused() {
    let mut e = mini_engine();
    let nu = e.next().expect("next").expect("e1");
    e.submit(&answer_for(&nu.exercise), false).expect("submit");
    let err = e.submit(&UserAnswer::Bool(true), false).unwrap_err();
    assert!(
        err.to_string().contains("already graded"),
        "clear error, got: {err}"
    );
    assert_eq!(e.attempts().expect("attempts").len(), 1, "one attempt only");
}

/// `begin_session` twice on one engine closes the first record instead of
/// leaving it open with `ended_at = NULL` forever.
#[test]
fn second_begin_session_closes_the_first() {
    let dir = std::env::temp_dir().join(format!("learn_app_begin_{}", uuid::Uuid::new_v4()));
    let db = dir.join("data").join("learn_app.db");
    let course = load_str(&PathBuf::from("mini.toml"), MINI).expect("mini course");
    let mut e = Engine::new(vec![course], Some(&db)).expect("engine");

    let first = e.begin_session().expect("begin 1");
    let nu = e.next().expect("next").expect("e1");
    e.submit(&answer_for(&nu.exercise), false).expect("submit");
    let second = e.begin_session().expect("begin 2");
    assert_ne!(first, second);

    // The first record carries an end stamp now; the zero-attempt cleanup
    // only applies while it is still *this* engine's current session.
    let conn = learn_core::storage::open(&db).expect("open");
    let ended: Option<String> = conn
        .query_row(
            "SELECT ended_at FROM sessions WHERE id = ?1",
            [first.as_str()],
            |r| r.get(0),
        )
        .expect("row");
    assert!(
        ended.is_some(),
        "the first session is stamped, not left open"
    );
    // The second session is the open one (still `NULL`).
    let open: Option<String> = conn
        .query_row(
            "SELECT ended_at FROM sessions WHERE id = ?1",
            [second.as_str()],
            |r| r.get(0),
        )
        .expect("row");
    assert!(open.is_none());

    // Windows cannot delete files SQLite still holds open — drop the extra
    // connection and the engine before the temp-dir cleanup.
    drop(conn);
    drop(e);
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
