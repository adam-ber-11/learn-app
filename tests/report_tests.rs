//! M5 tests: pure snapshot building, formatting, and JSON round-trip.
//!
//! All fixtures are hand-made — `build_snapshot` is pure, so these tests
//! need no DB or courses directory.

use chrono::{DateTime, Utc};
use learn_core::model::course::{Course, CourseMeta, Exercise, ExerciseKind, Lesson};
use learn_core::model::progress::{Attempt, LessonState, Rating, SrsState};
use learn_core::storage::export::{CourseStats, Snapshot, build_snapshot, write_json};

fn at(iso: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(iso)
        .unwrap()
        .with_timezone(&Utc)
}

fn exercise(id: &str) -> Exercise {
    Exercise {
        id: id.to_string(),
        kind: ExerciseKind::TrueFalse { answer: true },
        prompt: Some(format!("prompt {id}")),
        explanation: None,
        hints: Vec::new(),
        difficulty: 3,
        prerequisites: Vec::new(),
        tags: Vec::new(),
    }
}

fn course(id: &str, exercise_ids: &[&str]) -> Course {
    Course {
        meta: CourseMeta {
            id: id.to_string(),
            title: format!("Title {id}"),
            version: 1,
            tags: vec!["t".to_string()],
        },
        lessons: vec![],
        exercises: exercise_ids.iter().map(|e| exercise(e)).collect(),
        source: None,
    }
}

fn lesson(id: &str) -> Lesson {
    Lesson {
        id: id.to_string(),
        title: format!("Lesson {id}"),
        body: format!("Body of {id}"),
        tags: vec![],
    }
}

fn lesson_read(course_id: &str, lesson_id: &str) -> LessonState {
    LessonState {
        lesson_key: format!("{course_id}:{lesson_id}"),
        course_id: course_id.to_string(),
        content_hash: "lesson-hash".to_string(),
        read_at: at(NOW),
    }
}

fn srs(
    course_id: &str,
    ex_id: &str,
    stability: f32,
    consecutive: u32,
    introduced: bool,
    due: DateTime<Utc>,
) -> SrsState {
    SrsState {
        exercise_key: format!("{course_id}:{ex_id}"),
        course_id: course_id.to_string(),
        content_hash: "h".to_string(),
        stability,
        difficulty: 5.0,
        stability_fast: stability,
        last_review: None,
        interval_days: 1.0,
        reps: consecutive,
        lapses: 0,
        due,
        consecutive_correct: consecutive,
        introduced,
    }
}

fn attempt(course_id: &str, ex_id: &str, correct: bool) -> Attempt {
    Attempt {
        id: format!("{course_id}:{ex_id}:{}", uuid::Uuid::new_v4()),
        exercise_key: format!("{course_id}:{ex_id}"),
        session_id: None,
        ts: at("2026-06-01T00:00:00Z"),
        answer: "{}".to_string(),
        correct,
        quality: if correct { 4.0 } else { 1.0 },
        rating: if correct { Rating::Good } else { Rating::Again },
        hinted: false,
        seed: 0,
    }
}

const NOW: &str = "2026-06-15T00:00:00Z";

#[test]
fn snapshot_counts_introduced_mastered_and_due() {
    let courses = vec![course("c1", &["e1", "e2", "e3"])];
    let states = vec![
        // introduced, streak 2 (>= default mastery_streak) ⇒ mastered, due yesterday
        srs("c1", "e1", 4.0, 2, true, at("2026-06-14T00:00:00Z")),
        // introduced, streak 1 ⇒ not mastered, due in 5 days ⇒ next-7-days bucket
        srs("c1", "e2", 2.0, 1, true, at("2026-06-20T00:00:00Z")),
        // not introduced ⇒ counts nowhere except nothing
        srs("c1", "e3", 4.0, 0, false, at("2026-06-14T00:00:00Z")),
        // other course — must not leak into c1's stats
        srs("c2", "e1", 4.0, 5, true, at("2026-06-14T00:00:00Z")),
    ];
    let attempts = vec![
        attempt("c1", "e1", true),
        attempt("c1", "e1", false),
        attempt("c2", "e9", true), // different course
    ];

    let snap = build_snapshot(&courses, &states, &attempts, &[], &[], at(NOW), 2);

    assert_eq!(snap.stats.len(), 1, "one stats row per loaded course");
    let s = &snap.stats[0];
    assert_eq!(s.course_id, "c1");
    assert_eq!(s.exercise_count, 3);
    assert_eq!(s.introduced, 2);
    assert_eq!(s.mastered, 1);
    assert_eq!(s.due_count, 1);
    assert_eq!(
        s.due_next_7d, 1,
        "due in 5 days counts in the 7-day bucket only"
    );
    assert_eq!(s.attempts, 2, "c2 attempts excluded");
    // avg stability over *introduced* rows only: (4.0 + 2.0) / 2
    let stab = s.avg_stability.expect("introduced rows exist");
    assert!((stab - 3.0).abs() < 1e-6);
    // 1 correct of 2 attempts
    let acc = s.accuracy.expect("attempts exist");
    assert!((acc - 0.5).abs() < 1e-9);
}

#[test]
fn zero_attempts_and_no_introduction_give_none() {
    let courses = vec![course("c1", &["e1", "e2"])];
    // States exist but nothing introduced; no attempts at all.
    let states = vec![srs("c1", "e1", 2.5, 0, false, at("2026-06-01T00:00:00Z"))];

    let snap = build_snapshot(&courses, &states, &[], &[], &[], at(NOW), 2);
    let s = &snap.stats[0];
    assert_eq!(s.introduced, 0);
    assert_eq!(s.mastered, 0);
    assert_eq!(s.due_count, 0);
    assert_eq!(s.avg_stability, None, "no introduced ⇒ no avg stability");
    assert_eq!(s.attempts, 0);
    assert_eq!(s.accuracy, None, "no attempts ⇒ no accuracy");
}

#[test]
fn snapshot_courses_carry_metadata_and_content_hashes() {
    let courses = vec![course("c1", &["e1", "e2"])];
    let snap = build_snapshot(&courses, &[], &[], &[], &[], at(NOW), 2);

    assert_eq!(snap.exported_at, at(NOW));
    let sc = &snap.courses[0];
    assert_eq!(sc.id, "c1");
    assert_eq!(sc.title, "Title c1");
    assert_eq!(sc.version, 1);
    assert_eq!(sc.tags, vec!["t".to_string()]);
    assert_eq!(
        sc.content_hashes.keys().collect::<Vec<_>>(),
        vec!["e1", "e2"],
        "one hash per exercise, keyed by id"
    );
    assert!(sc.content_hashes["e1"].len() >= 32);
}

#[test]
fn snapshot_json_round_trips() {
    let courses = vec![course("c1", &["e1", "e2"])];
    let states = vec![srs("c1", "e1", 2.5, 2, true, at("2026-06-14T00:00:00Z"))];
    let attempts = vec![attempt("c1", "e1", true)];
    let snap = build_snapshot(&courses, &states, &attempts, &[], &[], at(NOW), 2);

    let json = serde_json::to_string_pretty(&snap).unwrap();
    let back: Snapshot = serde_json::from_str(&json).unwrap();

    assert_eq!(back.exported_at, snap.exported_at);
    assert_eq!(back.srs.len(), 1);
    assert_eq!(back.srs[0].exercise_key, "c1:e1");
    assert_eq!(back.courses.len(), 1);
    assert_eq!(back.courses[0].id, "c1");
    assert_eq!(
        back.courses[0].content_hashes,
        snap.courses[0].content_hashes
    );
    assert_eq!(back.stats, snap.stats);
    // Pretty-printed, not a single line.
    assert!(json.contains('\n'));
}

#[test]
fn write_json_creates_parent_dirs() {
    let root = std::env::temp_dir().join(format!("report_tests_{}", uuid::Uuid::new_v4()));
    let path = root.join("nested/dir/snapshot.json");
    let snap = build_snapshot(&[course("c1", &["e1"])], &[], &[], &[], &[], at(NOW), 2);

    write_json(&snap, &path).unwrap();
    assert!(path.is_file());
    let text = std::fs::read_to_string(&path).unwrap();
    let back: Snapshot = serde_json::from_str(&text).unwrap();
    assert_eq!(back.stats, snap.stats);

    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn stats_table_renders_bars_and_horizon_columns() {
    use learn_app::cli::stats::format_stats_table;

    let populated = CourseStats {
        course_id: "c1".into(),
        exercise_count: 13,
        introduced: 5,
        mastered: 2,
        due_count: 3,
        due_next_7d: 4,
        avg_stability: Some(4.567),
        attempts: 10,
        accuracy: Some(0.7),
        lesson_count: 2,
        lessons_read: 1,
    };
    let table = format_stats_table(&[&populated]);
    let rows: Vec<&str> = table.lines().collect();
    assert!(rows[0].starts_with("COURSE"), "{}", rows[0]);
    let line = rows[2];
    assert!(line.contains("c1"), "{line}");
    assert!(line.contains("5/13"), "{line}");
    assert!(
        line.contains('█') && line.contains('░'),
        "progress bar drawn: {line}"
    );
    assert!(line.contains("4.6"), "{line}"); // rounded to 1 decimal
    assert!(line.contains("70%"), "{line}");
    assert!(line.contains("10"), "{line}");

    let empty = CourseStats {
        course_id: "c2".into(),
        exercise_count: 3,
        introduced: 0,
        mastered: 0,
        due_count: 0,
        due_next_7d: 0,
        avg_stability: None,
        attempts: 0,
        accuracy: None,
        lesson_count: 0,
        lessons_read: 0,
    };
    let table = format_stats_table(&[&empty]);
    let line = table.lines().nth(2).unwrap();
    assert!(line.contains("0/3"), "{line}");
    assert!(line.contains('—'), "None fields render as em-dash: {line}");
}

#[test]
fn stats_are_built_per_loaded_course_only() {
    let courses = vec![course("c1", &["e1"])];
    let snap = build_snapshot(&courses, &[], &[], &[], &[], at(NOW), 2);
    let ids: Vec<&str> = snap.stats.iter().map(|s| s.course_id.as_str()).collect();
    assert_eq!(ids, vec!["c1"]);
}

/// Lessons: `lesson_count` counts the course's lessons, `lessons_read` the
/// read rows of *that* course (orphan rows of removed lessons don't count),
/// and the snapshot carries per-lesson content hashes.
#[test]
fn snapshot_counts_lessons_and_carry_lesson_hashes() {
    let mut c1 = course("c1", &["e1"]);
    c1.lessons = vec![lesson("l1"), lesson("l2")];
    let courses = vec![c1];
    let lessons = vec![
        lesson_read("c1", "l1"),
        lesson_read("c2", "l9"), // other course — must not leak
        // Orphan row: a lesson no longer in any course file.
        LessonState {
            lesson_key: "c1:l-gone".into(),
            course_id: "c1".into(),
            content_hash: "gone".into(),
            read_at: at(NOW),
        },
    ];

    let snap = build_snapshot(&courses, &[], &[], &lessons, &[], at(NOW), 2);
    let s = &snap.stats[0];
    assert_eq!(s.lesson_count, 2);
    assert_eq!(s.lessons_read, 1, "the read row of this course's lesson");

    // The snapshot carries the lesson hashes + read rows (round-trip).
    let sc = &snap.courses[0];
    assert_eq!(
        sc.lesson_hashes.keys().collect::<Vec<_>>(),
        vec!["l1", "l2"],
        "one hash per lesson, keyed by id"
    );
    let json = serde_json::to_string_pretty(&snap).unwrap();
    let back: Snapshot = serde_json::from_str(&json).unwrap();
    assert_eq!(back.lessons.len(), 3);
    assert_eq!(back.courses[0].lesson_hashes, sc.lesson_hashes);
}
