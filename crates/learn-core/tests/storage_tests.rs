//! M3 storage tests — in-memory database round-trips, migration
//! idempotency on a file, and the staleness helper.

use chrono::{TimeZone, Utc};
use rusqlite::Connection;
use std::io::Write;

use learn_core::model::course::CourseMeta;
use learn_core::model::progress::{Attempt, LessonState, Rating, Session, SrsState};
use learn_core::storage::db::{self, StorageError};
use learn_core::storage::repo::{
    AttemptRepository, CourseMetaRepository, ExclusionRepository, LessonRepository,
    PrefsRepository, SessionRepository, SqliteAttempts, SqliteCourseMeta, SqliteExclusions,
    SqliteLessons, SqlitePrefs, SqliteSessions, SqliteSrs, SrsRepository, is_stale,
};

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

fn ts(day: u32, hour: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, day, hour, 0, 0).unwrap()
}

/// Migrated in-memory DB with a `demo` course_meta row pre-inserted (the
/// `srs_state` FK requires it).
fn db_with_course() -> Connection {
    let conn = db::open_in_memory().unwrap();
    SqliteCourseMeta::new(&conn)
        .upsert(
            &CourseMeta {
                id: "demo".into(),
                title: "Demo course".into(),
                version: 1,
                tags: vec!["starter".into(), "math".into()],
            },
            "hash-a",
        )
        .unwrap();
    conn
}

fn sample_state(key: &str, course: &str) -> SrsState {
    SrsState {
        exercise_key: key.into(),
        course_id: course.into(),
        content_hash: "hash-a".into(),
        stability: 4.36,
        difficulty: 5.2,
        stability_fast: 3.9,
        last_review: Some(ts(19, 12)),
        interval_days: 4.5,
        reps: 7,
        lapses: 2,
        due: ts(20, 9),
        consecutive_correct: 3,
        introduced: true,
    }
}

fn sample_attempt(id: &str, key: &str, when: chrono::DateTime<Utc>) -> Attempt {
    Attempt {
        id: id.into(),
        exercise_key: key.into(),
        session_id: None,
        ts: when,
        answer: r#"{"Choice":["b"]}"#.into(),
        correct: true,
        quality: 4.0,
        rating: Rating::Good,
        hinted: false,
        seed: 42,
    }
}

fn sample_session(id: &str, started: chrono::DateTime<Utc>) -> Session {
    Session {
        id: id.into(),
        started_at: started,
        ended_at: None,
        course_ids: vec!["demo".into()],
    }
}

// ---------------------------------------------------------------------------
// srs_state
// ---------------------------------------------------------------------------

#[test]
fn srs_state_round_trips_all_fields() {
    let conn = db_with_course();
    let repo = SqliteSrs::new(&conn);
    let state = sample_state("demo:demo-001", "demo");

    repo.upsert(&state).unwrap();
    let loaded = repo.get("demo:demo-001").unwrap().expect("row");

    assert_eq!(loaded.exercise_key, state.exercise_key);
    assert_eq!(loaded.course_id, state.course_id);
    assert_eq!(loaded.content_hash, state.content_hash);
    assert!((loaded.stability - state.stability).abs() < f32::EPSILON);
    assert!((loaded.difficulty - state.difficulty).abs() < f32::EPSILON);
    assert!((loaded.stability_fast - state.stability_fast).abs() < f32::EPSILON);
    assert_eq!(loaded.last_review, state.last_review);
    assert!((loaded.interval_days - state.interval_days).abs() < f64::EPSILON);
    assert_eq!(loaded.reps, state.reps);
    assert_eq!(loaded.lapses, state.lapses);
    assert_eq!(loaded.due, state.due);
    // consecutive_correct / introduced are the mastery-gate fields.
    assert_eq!(loaded.consecutive_correct, state.consecutive_correct);
    assert_eq!(loaded.introduced, state.introduced);
    assert!(repo.get("demo:missing").unwrap().is_none());
}

#[test]
fn srs_upsert_overwrites_existing_row() {
    let conn = db_with_course();
    let repo = SqliteSrs::new(&conn);

    let mut first = sample_state("demo:demo-002", "demo");
    repo.upsert(&first).unwrap();

    first.reps = 99;
    first.consecutive_correct = 5;
    first.introduced = false;
    first.content_hash = "hash-b".into();
    repo.upsert(&first).unwrap();

    let all = repo.all().unwrap();
    assert_eq!(all.len(), 1, "upsert must not duplicate the row");
    let loaded = all.into_iter().next().unwrap();
    assert_eq!(loaded.reps, 99);
    assert_eq!(loaded.consecutive_correct, 5);
    assert!(!loaded.introduced);
    assert_eq!(loaded.content_hash, "hash-b");
}

#[test]
fn srs_for_course_filters_by_course() {
    let conn = db_with_course();
    SqliteCourseMeta::new(&conn)
        .upsert(
            &CourseMeta {
                id: "other".into(),
                title: "Other".into(),
                version: 1,
                tags: vec![],
            },
            "hash-x",
        )
        .unwrap();
    let repo = SqliteSrs::new(&conn);

    repo.upsert(&sample_state("demo:demo-001", "demo")).unwrap();
    repo.upsert(&sample_state("demo:demo-002", "demo")).unwrap();
    repo.upsert(&sample_state("other:ex-1", "other")).unwrap();

    assert_eq!(repo.all().unwrap().len(), 3);

    let demo = repo.for_course("demo").unwrap();
    assert_eq!(demo.len(), 2);
    assert!(demo.iter().all(|s| s.course_id == "demo"));

    let other = repo.for_course("other").unwrap();
    assert_eq!(other.len(), 1);
    assert_eq!(other[0].exercise_key, "other:ex-1");

    assert!(repo.for_course("nope").unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// attempts
// ---------------------------------------------------------------------------

#[test]
fn attempt_round_trip_and_for_exercise_orders_by_ts() {
    let conn = db_with_course();
    let repo = SqliteSrs::new(&conn);
    repo.upsert(&sample_state("demo:demo-001", "demo")).unwrap();
    let attempts = SqliteAttempts::new(&conn);

    // Insert out of chronological order; `for_exercise` must sort by ts.
    let a = sample_attempt("att-c", "demo:demo-001", ts(19, 12));
    let b = sample_attempt("att-a", "demo:demo-001", ts(17, 8));
    let c = sample_attempt("att-b", "demo:demo-001", ts(18, 23));
    let other = sample_attempt("att-d", "demo:demo-002", ts(18, 0));
    for x in [&a, &b, &c, &other] {
        attempts.insert(x).unwrap();
    }

    let mine = attempts.for_exercise("demo:demo-001").unwrap();
    assert_eq!(mine.len(), 3);
    let ids: Vec<&str> = mine.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, ["att-a", "att-b", "att-c"], "must be ts-ordered");
    // timestamps survive the RFC 3339 round-trip
    assert_eq!(mine[0].ts, ts(17, 8));
    assert_eq!(mine[1].ts, ts(18, 23));
    assert_eq!(mine[2].ts, ts(19, 12));

    assert_eq!(attempts.all().unwrap().len(), 4);
    assert!(attempts.for_exercise("nobody").unwrap().is_empty());
}

#[test]
fn attempt_preserves_all_fields() {
    let conn = db_with_course();
    let attempts = SqliteAttempts::new(&conn);
    let a = Attempt {
        id: "att-x".into(),
        exercise_key: "demo:demo-001".into(),
        session_id: Some("sess-1".into()),
        ts: ts(20, 9),
        answer: r#"{"Text":"paris"}"#.into(),
        correct: false,
        quality: 1.0,
        rating: Rating::Again,
        hinted: true,
        seed: u64::from(u32::MAX),
    };
    SqliteSessions::new(&conn)
        .insert(&sample_session("sess-1", ts(20, 8)))
        .unwrap();
    attempts.insert(&a).unwrap();

    let loaded = attempts.for_exercise("demo:demo-001").unwrap();
    assert_eq!(loaded.len(), 1);
    let got = &loaded[0];
    assert_eq!(got.id, a.id);
    assert_eq!(got.exercise_key, a.exercise_key);
    assert_eq!(got.session_id, a.session_id);
    assert_eq!(got.ts, a.ts);
    assert_eq!(got.answer, a.answer);
    assert_eq!(got.correct, a.correct);
    assert!((got.quality - a.quality).abs() < f64::EPSILON);
    assert_eq!(got.rating, a.rating);
    assert_eq!(got.hinted, a.hinted);
    assert_eq!(got.seed, a.seed);
}

// ---------------------------------------------------------------------------
// course_meta
// ---------------------------------------------------------------------------

#[test]
fn course_meta_round_trips_with_tags_json() {
    let conn = db_with_course();
    let repo = SqliteCourseMeta::new(&conn);

    let (meta, hash) = repo.get("demo").unwrap().expect("demo row");
    assert_eq!(meta.id, "demo");
    assert_eq!(meta.title, "Demo course");
    assert_eq!(meta.version, 1);
    assert_eq!(meta.tags, vec!["starter".to_string(), "math".to_string()]);
    assert_eq!(hash, "hash-a");
    assert!(repo.get("missing").unwrap().is_none());

    // Upsert with new tags/version replaces the row.
    let updated = CourseMeta {
        id: "demo".into(),
        title: "Demo course v2".into(),
        version: 2,
        tags: vec!["advanced".into()],
    };
    repo.upsert(&updated, "hash-b").unwrap();
    let (meta, hash) = repo.get("demo").unwrap().expect("demo row");
    assert_eq!(meta.title, "Demo course v2");
    assert_eq!(meta.version, 2);
    assert_eq!(meta.tags, vec!["advanced".to_string()]);
    assert_eq!(hash, "hash-b");
    assert_eq!(
        repo.get("demo").unwrap().unwrap().0.tags.len(),
        1,
        "no duplicates"
    );
}

// ---------------------------------------------------------------------------
// sessions (M5.5)
// ---------------------------------------------------------------------------

#[test]
fn session_round_trips_and_end_stamps() {
    let conn = db_with_course();
    let repo = SqliteSessions::new(&conn);

    let started = ts(19, 14);
    repo.insert(&sample_session("sess-a", started)).unwrap();

    let loaded = repo.get("sess-a").unwrap().expect("row");
    assert_eq!(loaded.started_at, started);
    assert_eq!(loaded.ended_at, None);
    assert_eq!(loaded.course_ids, vec!["demo".to_string()]);

    let ended = ts(19, 15);
    repo.end("sess-a", ended).unwrap();
    let loaded = repo.get("sess-a").unwrap().expect("row");
    assert_eq!(loaded.ended_at, Some(ended));

    // `all` orders newest-first.
    repo.insert(&sample_session("sess-b", ts(20, 9))).unwrap();
    let all = repo.all().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].id, "sess-b", "newest first");
}

#[test]
fn session_delete_detaches_attempts_and_purge_removes_them() {
    let conn = db_with_course();
    SqliteSessions::new(&conn)
        .insert(&sample_session("sess-a", ts(19, 14)))
        .unwrap();
    SqliteSessions::new(&conn)
        .insert(&sample_session("sess-b", ts(19, 16)))
        .unwrap();

    let mut keep = sample_attempt("att-1", "demo:demo-001", ts(19, 14));
    keep.session_id = Some("sess-a".into());
    let mut drop_me = sample_attempt("att-2", "demo:demo-001", ts(19, 15));
    drop_me.session_id = Some("sess-b".into());
    SqliteAttempts::new(&conn).insert(&keep).unwrap();
    SqliteAttempts::new(&conn).insert(&drop_me).unwrap();

    // Soft delete: session gone, its attempts survive with session_id NULL.
    SqliteSessions::new(&conn).delete("sess-a").unwrap();
    let attempts = SqliteAttempts::new(&conn);
    assert_eq!(
        attempts.all().unwrap().len(),
        2,
        "attempts survive a soft delete"
    );
    assert_eq!(
        attempts.for_exercise("demo:demo-001").unwrap()[0].session_id,
        None,
        "detached attempt has no session"
    );
    assert!(SqliteSessions::new(&conn).get("sess-a").unwrap().is_none());

    // Purge: the session's attempts are removed outright.
    SqliteSessions::new(&conn).delete_purge("sess-b").unwrap();
    assert_eq!(attempts.all().unwrap().len(), 1);
    assert_eq!(attempts.all().unwrap()[0].id, "att-1");
}

#[test]
fn attempts_filter_by_session_and_since() {
    let conn = db_with_course();
    let attempts = SqliteAttempts::new(&conn);
    SqliteSessions::new(&conn)
        .insert(&sample_session("sess-a", ts(18, 0)))
        .unwrap();
    SqliteSessions::new(&conn)
        .insert(&sample_session("sess-b", ts(19, 0)))
        .unwrap();

    let mut a = sample_attempt("att-a", "demo:demo-001", ts(18, 8));
    a.session_id = Some("sess-a".into());
    let mut b = sample_attempt("att-b", "demo:demo-001", ts(19, 8));
    b.session_id = Some("sess-b".into());
    attempts.insert(&a).unwrap();
    attempts.insert(&b).unwrap();

    let mine = attempts.for_session("sess-a").unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].id, "att-a");
    assert!(attempts.for_session("nobody").unwrap().is_empty());

    // `since` is inclusive of its bound.
    assert_eq!(attempts.since(ts(19, 0)).unwrap().len(), 1);
    assert_eq!(attempts.since(ts(18, 0)).unwrap().len(), 2);
    assert!(attempts.since(ts(25, 0)).unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// srs deletes (M5.5 reset)
// ---------------------------------------------------------------------------

#[test]
fn srs_delete_targets_one_or_many_rows() {
    let conn = db_with_course();
    SqliteCourseMeta::new(&conn)
        .upsert(
            &CourseMeta {
                id: "other".into(),
                title: "Other".into(),
                version: 1,
                tags: vec![],
            },
            "hash-x",
        )
        .unwrap();
    let repo = SqliteSrs::new(&conn);

    repo.upsert(&sample_state("demo:d1", "demo")).unwrap();
    repo.upsert(&sample_state("demo:d2", "demo")).unwrap();
    repo.upsert(&sample_state("other:o1", "other")).unwrap();

    assert!(repo.delete("demo:d1").unwrap(), "existing key reports true");
    assert!(
        !repo.delete("demo:d1").unwrap(),
        "second delete reports false"
    );

    assert_eq!(repo.delete_for_course("demo").unwrap(), 1);
    assert_eq!(repo.for_course("demo").unwrap().len(), 0);
    assert_eq!(
        repo.for_course("other").unwrap().len(),
        1,
        "other course untouched"
    );

    assert_eq!(repo.delete_all().unwrap(), 1);
    assert!(repo.all().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// course removal (GUI remove-course flow)
// ---------------------------------------------------------------------------

#[test]
fn attempts_delete_for_course_is_scoped() {
    let conn = db::open_in_memory().unwrap();
    let repo = SqliteAttempts::new(&conn);
    let when = ts(19, 12);
    repo.insert(&sample_attempt("a1", "demo:d1", when)).unwrap();
    repo.insert(&sample_attempt("a2", "demo:d2", when)).unwrap();
    repo.insert(&sample_attempt("a3", "other:o1", when))
        .unwrap();

    assert_eq!(repo.delete_for_course("demo").unwrap(), 2);
    let left: Vec<String> = {
        let mut keys: Vec<String> = repo
            .all()
            .unwrap()
            .into_iter()
            .map(|a| a.exercise_key)
            .collect();
        keys.sort();
        keys
    };
    assert_eq!(left, ["other:o1"], "only the course's attempts go");
}

#[test]
fn attempts_delete_for_course_escapes_like_wildcards() {
    let conn = db::open_in_memory().unwrap();
    let repo = SqliteAttempts::new(&conn);
    let when = ts(19, 12);
    // `_` and `%` are LIKE wildcards — the course id must be escaped so
    // `a_b` doesn't eat `axb` and `5%` doesn't eat `5x`.
    repo.insert(&sample_attempt("a1", "a_b:x1", when)).unwrap();
    repo.insert(&sample_attempt("a2", "axb:x1", when)).unwrap();
    repo.insert(&sample_attempt("a3", "5%:x1", when)).unwrap();
    repo.insert(&sample_attempt("a4", "5x:x1", when)).unwrap();

    assert_eq!(repo.delete_for_course("a_b").unwrap(), 1);
    assert_eq!(repo.delete_for_course("5%").unwrap(), 1);
    let mut left: Vec<String> = repo
        .all()
        .unwrap()
        .into_iter()
        .map(|a| a.exercise_key)
        .collect();
    left.sort();
    assert_eq!(left, ["5x:x1", "axb:x1"]);
}

#[test]
fn strip_course_updates_mixed_sessions_and_drops_empty_ones() {
    let conn = db_with_course();
    SqliteCourseMeta::new(&conn)
        .upsert(
            &CourseMeta {
                id: "other".into(),
                title: "Other".into(),
                version: 1,
                tags: vec![],
            },
            "hash-x",
        )
        .unwrap();
    let sessions = SqliteSessions::new(&conn);
    let attempts = SqliteAttempts::new(&conn);

    // s1 covers `demo` alone; s2 mixes `demo` with `other`.
    let mut s1 = sample_session("s1", ts(19, 9));
    s1.course_ids = vec!["demo".into()];
    sessions.insert(&s1).unwrap();
    let mut s2 = sample_session("s2", ts(19, 10));
    s2.course_ids = vec!["demo".into(), "other".into()];
    sessions.insert(&s2).unwrap();

    let att = |id: &str, key: &str, session: &str| Attempt {
        id: id.into(),
        exercise_key: key.into(),
        session_id: Some(session.into()),
        ts: ts(19, 12),
        answer: "{}".into(),
        correct: true,
        quality: 4.0,
        rating: Rating::Good,
        hinted: false,
        seed: 1,
    };
    attempts.insert(&att("att1", "demo:d1", "s1")).unwrap();
    attempts.insert(&att("att2", "other:o1", "s2")).unwrap();

    // Only the demo-only session goes; the mixed one keeps `other`.
    assert_eq!(sessions.strip_course("demo").unwrap(), 1);
    assert_eq!(sessions.all().unwrap().len(), 1);
    assert_eq!(
        sessions.get("s2").unwrap().unwrap().course_ids,
        ["other"],
        "the course id is stripped from mixed sessions"
    );

    // att1 detached (its session went), att2 untouched.
    assert!(
        attempts.for_exercise("demo:d1").unwrap()[0]
            .session_id
            .is_none()
    );
    assert_eq!(attempts.for_session("s2").unwrap().len(), 1);

    // Stripping a course no session references is a no-op.
    assert_eq!(sessions.strip_course("ghost").unwrap(), 0);
}

#[test]
fn course_meta_delete_reports_removal() {
    let conn = db_with_course();
    let meta = SqliteCourseMeta::new(&conn);
    assert!(meta.delete("demo").unwrap());
    assert!(!meta.delete("demo").unwrap(), "second delete is a no-op");
    assert!(meta.get("demo").unwrap().is_none());
}

/// The GUI's remove-course sequence, end to end: schedules, attempts,
/// metadata and session lists all lose the course (FK-safe ordering).
#[test]
fn remove_course_clears_every_record_of_it() {
    let conn = db_with_course();
    SqliteSrs::new(&conn)
        .upsert(&sample_state("demo:d1", "demo"))
        .unwrap();
    SqliteLessons::new(&conn)
        .upsert(&sample_lesson("demo:l1", "demo"))
        .unwrap();
    SqliteExclusions::new(&conn)
        .insert("demo:d1", "demo")
        .unwrap();
    let attempts = SqliteAttempts::new(&conn);
    let mut s1 = sample_session("s1", ts(19, 9));
    s1.course_ids = vec!["demo".into()];
    SqliteSessions::new(&conn).insert(&s1).unwrap();
    attempts
        .insert(&Attempt {
            session_id: Some("s1".into()),
            ..sample_attempt("a1", "demo:d1", ts(19, 12))
        })
        .unwrap();

    SqliteSrs::new(&conn).delete_for_course("demo").unwrap();
    SqliteLessons::new(&conn).delete_for_course("demo").unwrap();
    SqliteExclusions::new(&conn)
        .delete_for_course("demo")
        .unwrap();
    attempts.delete_for_course("demo").unwrap();
    SqliteCourseMeta::new(&conn).delete("demo").unwrap();
    assert_eq!(SqliteSessions::new(&conn).strip_course("demo").unwrap(), 1);

    assert!(SqliteSrs::new(&conn).all().unwrap().is_empty());
    assert!(SqliteLessons::new(&conn).all().unwrap().is_empty());
    assert!(SqliteExclusions::new(&conn).all_keys().unwrap().is_empty());
    assert!(attempts.all().unwrap().is_empty());
    assert!(SqliteCourseMeta::new(&conn).get("demo").unwrap().is_none());
    assert!(SqliteSessions::new(&conn).all().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// lesson_state (migration 5) — the read/unread tracking of lessons
// ---------------------------------------------------------------------------

fn sample_lesson(key: &str, course: &str) -> LessonState {
    LessonState {
        lesson_key: key.into(),
        course_id: course.into(),
        content_hash: "lesson-hash".into(),
        read_at: ts(20, 8),
    }
}

#[test]
fn lesson_state_round_trips_and_tracks_reads() {
    let conn = db_with_course();
    let lessons = SqliteLessons::new(&conn);

    // Unread = no row.
    assert!(lessons.get("demo:l1").unwrap().is_none());

    lessons.upsert(&sample_lesson("demo:l1", "demo")).unwrap();
    let row = lessons.get("demo:l1").unwrap().expect("row");
    assert_eq!(row.course_id, "demo");
    assert_eq!(row.content_hash, "lesson-hash");
    assert_eq!(row.read_at, ts(20, 8));

    // Re-marking read refreshes the row in place (idempotent upsert).
    let later = LessonState {
        read_at: ts(21, 9),
        content_hash: "hash-b".into(),
        ..sample_lesson("demo:l1", "demo")
    };
    lessons.upsert(&later).unwrap();
    assert_eq!(lessons.all().unwrap().len(), 1, "one row, refreshed");
    assert_eq!(lessons.get("demo:l1").unwrap().unwrap().read_at, ts(21, 9));

    // Marking unread deletes the row.
    assert!(lessons.delete("demo:l1").unwrap());
    assert!(
        !lessons.delete("demo:l1").unwrap(),
        "second delete is a no-op"
    );
    assert!(lessons.get("demo:l1").unwrap().is_none());
}

#[test]
fn lesson_for_course_and_delete_all_scope_correctly() {
    let conn = db_with_course();
    let lessons = SqliteLessons::new(&conn);
    lessons.upsert(&sample_lesson("demo:l1", "demo")).unwrap();
    lessons.upsert(&sample_lesson("demo:l2", "demo")).unwrap();
    // A second course needs its own course_meta row (the FK).
    SqliteCourseMeta::new(&conn)
        .upsert(
            &CourseMeta {
                id: "other".into(),
                title: "Other".into(),
                version: 1,
                tags: vec![],
            },
            "hash",
        )
        .unwrap();
    lessons.upsert(&sample_lesson("other:l9", "other")).unwrap();

    assert_eq!(lessons.for_course("demo").unwrap().len(), 2);
    assert_eq!(lessons.for_course("other").unwrap().len(), 1);
    assert_eq!(lessons.all().unwrap().len(), 3);
    assert_eq!(lessons.delete_for_course("demo").unwrap(), 2);
    assert_eq!(lessons.all().unwrap().len(), 1);
    assert_eq!(lessons.delete_all().unwrap(), 1);
    assert!(lessons.all().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// exercise_exclusion (migration 7) — the feed's Exclude/Include toggle
// ---------------------------------------------------------------------------

#[test]
fn exclusion_round_trips_and_is_idempotent() {
    let conn = db_with_course();
    let repo = SqliteExclusions::new(&conn);

    assert!(!repo.contains("demo:d1").unwrap());
    repo.insert("demo:d1", "demo").unwrap();
    // Re-excluding is a no-op, not a duplicate row.
    repo.insert("demo:d1", "demo").unwrap();
    assert!(repo.contains("demo:d1").unwrap());
    assert_eq!(repo.all_keys().unwrap(), vec!["demo:d1".to_string()]);

    assert!(repo.delete("demo:d1").unwrap());
    assert!(!repo.delete("demo:d1").unwrap(), "second delete is a no-op");
    assert!(!repo.contains("demo:d1").unwrap());
    assert!(repo.all_keys().unwrap().is_empty());
}

#[test]
fn exclusion_delete_for_course_is_scoped() {
    let conn = db_with_course();
    let repo = SqliteExclusions::new(&conn);
    repo.insert("demo:d1", "demo").unwrap();
    repo.insert("demo:d2", "demo").unwrap();
    SqliteCourseMeta::new(&conn)
        .upsert(
            &CourseMeta {
                id: "other".into(),
                title: "Other".into(),
                version: 1,
                tags: vec![],
            },
            "hash",
        )
        .unwrap();
    repo.insert("other:o1", "other").unwrap();

    assert_eq!(repo.delete_for_course("demo").unwrap(), 2);
    assert_eq!(repo.all_keys().unwrap(), vec!["other:o1".to_string()]);
}

// ---------------------------------------------------------------------------
// prefs (migration 3)
// ---------------------------------------------------------------------------

#[test]
fn prefs_round_trip_set_delete() {
    let conn = db::open_in_memory().unwrap();
    let prefs = SqlitePrefs::new(&conn);

    assert_eq!(prefs.get("theme").unwrap(), None, "missing key");
    prefs.set("theme", "paper").unwrap();
    assert_eq!(prefs.get("theme").unwrap().as_deref(), Some("paper"));

    // set overwrites.
    prefs.set("theme", "dark").unwrap();
    assert_eq!(prefs.get("theme").unwrap().as_deref(), Some("dark"));

    assert!(prefs.delete("theme").unwrap());
    assert!(!prefs.delete("theme").unwrap(), "second delete is a no-op");
    assert_eq!(prefs.get("theme").unwrap(), None);
}

// ---------------------------------------------------------------------------
// migrations & staleness
// ---------------------------------------------------------------------------

#[test]
fn open_is_idempotent_on_the_same_file() {
    let dir = std::env::temp_dir().join(format!("learn_app_m3_{}", uuid::Uuid::new_v4()));
    let path = dir.join("data").join("learn_app.db"); // `data/` must be created

    // First open: migrate + write a row.
    {
        let conn = db::open(&path).unwrap();
        let meta = SqliteCourseMeta::new(&conn);
        meta.upsert(
            &CourseMeta {
                id: "demo".into(),
                title: "Demo".into(),
                version: 1,
                tags: vec![],
            },
            "hash-a",
        )
        .unwrap();
        SqliteSrs::new(&conn)
            .upsert(&sample_state("demo:demo-001", "demo"))
            .unwrap();
    } // connection dropped ⇒ file flushed

    // Second open: migrations are no-ops, data survives.
    {
        let conn = db::open(&path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 7, "migration 7 (exclusions) is the latest");
        let state = SqliteSrs::new(&conn).get("demo:demo-001").unwrap();
        assert!(state.is_some());
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn is_stale_detects_content_changes() {
    assert!(!is_stale("abc", "abc"));
    assert!(is_stale("abc", "abd"));
    assert!(is_stale("", "abc"));
    assert!(is_stale("abc", ""));
}

#[test]
fn storage_errors_are_typed() {
    // A bogus rating name in the DB surfaces as InvalidValue, not a panic.
    let conn = db::open_in_memory().unwrap();
    rusqlite::Connection::execute(
        &conn,
        "INSERT INTO attempts (id, exercise_key, ts, answer, correct, grade, \
         rating, hinted, seed) \
         VALUES ('x', 'k', '2026-12-19T00:00:00Z', 'a', 1, 4.0, 'weird', 0, 7)",
        [],
    )
    .unwrap();
    let err = SqliteAttempts::new(&conn).all().unwrap_err();
    // Row conversion failures name the offending row (BadRow) and carry the
    // typed cause's text.
    assert!(matches!(err, StorageError::BadRow { key, reason }
        if key == "k" && reason.contains("weird")));
}

// ---------------------------------------------------------------------------
// counts_by_session + gather (M6c shared data helpers)
// ---------------------------------------------------------------------------

#[test]
fn counts_by_session_groups_attempts_per_session() {
    let conn = db_with_course();
    let attempts = SqliteAttempts::new(&conn);
    let sessions = SqliteSessions::new(&conn);

    sessions
        .insert(&sample_session("s-one", ts(19, 10)))
        .unwrap();
    sessions
        .insert(&sample_session("s-two", ts(19, 11)))
        .unwrap();

    let mut a1 = sample_attempt("a1", "demo:e1", ts(19, 10));
    a1.session_id = Some("s-one".into());
    let mut a2 = sample_attempt("a2", "demo:e1", ts(19, 10));
    a2.session_id = Some("s-one".into());
    a2.correct = false;
    let mut a3 = sample_attempt("a3", "demo:e2", ts(19, 11));
    a3.session_id = Some("s-two".into());
    let detached = sample_attempt("a4", "demo:e2", ts(19, 12)); // session_id = None
    for a in [&a1, &a2, &a3, &detached] {
        attempts.insert(a).unwrap();
    }

    let counts = attempts.counts_by_session().unwrap();
    assert_eq!(counts.get("s-one"), Some(&(2, 1)), "2 attempts, 1 correct");
    assert_eq!(counts.get("s-two"), Some(&(1, 1)));
    assert!(!counts.contains_key("NULL"), "detached attempts are absent");
    assert_eq!(counts.len(), 2);
}

#[test]
fn gather_builds_snapshot_and_exposes_logs_and_config() {
    let course = learn_core::loader::load_str(
        &std::path::PathBuf::from("gather.toml"),
        r#"
        [course]
        id = "demo"
        title = "Demo"
        [[exercise]]
        id = "e1"
        kind = "true_false"
        prompt = "q"
        explanation = "x"
        answer = true
        difficulty = 1
        "#,
    )
    .unwrap();

    let conn = db_with_course();
    SqliteSrs::new(&conn)
        .upsert(&sample_state("demo:e1", "demo"))
        .unwrap();
    SqliteSessions::new(&conn)
        .insert(&sample_session("s-one", ts(19, 10)))
        .unwrap();
    let mut attempt = sample_attempt("a1", "demo:e1", ts(19, 10));
    attempt.session_id = Some("s-one".into());
    SqliteAttempts::new(&conn).insert(&attempt).unwrap();
    // A non-default mastery streak proves `config` reads the prefs table.
    SqlitePrefs::new(&conn)
        .set(learn_core::engine::session::PREF_MASTERY_STREAK, "3")
        .unwrap();

    let gathered = learn_core::storage::gather(&conn, &[course], ts(19, 12)).unwrap();

    assert_eq!(gathered.snapshot.stats.len(), 1);
    let stats = &gathered.snapshot.stats[0];
    assert_eq!(stats.course_id, "demo");
    assert_eq!(stats.introduced, 1, "the seeded srs row is introduced");
    assert_eq!(stats.attempts, 1);
    assert_eq!(stats.accuracy, Some(1.0));
    assert_eq!(gathered.attempts.len(), 1);
    assert_eq!(gathered.sessions.len(), 1);
    assert_eq!(gathered.config.mastery_streak, 3);
}

// ---------------------------------------------------------------------------
// backup & restore (Settings → Data)
// ---------------------------------------------------------------------------

/// A database file carrying one row per table (course_meta + srs_state +
/// sessions), used as the backup source.
fn seeded_db(path: &std::path::Path) {
    let conn = db::open(path).unwrap();
    SqliteCourseMeta::new(&conn)
        .upsert(
            &CourseMeta {
                id: "demo".into(),
                title: "Demo".into(),
                version: 1,
                tags: vec![],
            },
            "hash-a",
        )
        .unwrap();
    SqliteSrs::new(&conn)
        .upsert(&sample_state("demo:d1", "demo"))
        .unwrap();
    SqliteSessions::new(&conn)
        .insert(&sample_session("s-one", ts(19, 10)))
        .unwrap();
}

#[test]
fn database_copy_and_restore_round_trip() {
    let dir = std::env::temp_dir().join(format!("learn_backup_{}", uuid::Uuid::new_v4()));
    let src = dir.join("src.db");
    let copy = dir.join("out").join("copy.db"); // `out/` must be created

    seeded_db(&src);
    learn_core::storage::backup::write_database_copy(&src, &copy).unwrap();

    // The copy carries every row, and the parent directory was created.
    let conn = db::open(&copy).unwrap();
    assert!(SqliteSrs::new(&conn).get("demo:d1").unwrap().is_some());
    assert!(SqliteSessions::new(&conn).get("s-one").unwrap().is_some());
    drop(conn);

    // Restore over a *different* destination replaces its tables entirely.
    let dest = dir.join("dest.db");
    {
        let conn = db::open(&dest).unwrap();
        SqliteCourseMeta::new(&conn)
            .upsert(
                &CourseMeta {
                    id: "other".into(),
                    title: "Other".into(),
                    version: 1,
                    tags: vec![],
                },
                "hash-x",
            )
            .unwrap();
    }
    learn_core::storage::backup::restore_database(&src, &dest).unwrap();
    let conn = db::open(&dest).unwrap();
    assert!(
        SqliteSrs::new(&conn).get("demo:d1").unwrap().is_some(),
        "the source rows are restored"
    );
    assert!(
        SqliteCourseMeta::new(&conn).get("other").unwrap().is_none(),
        "the destination's own rows are gone"
    );

    // Windows cannot delete files SQLite still holds open.
    drop(conn);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bundle_round_trip_carries_db_courses_and_manifest() {
    let dir = std::env::temp_dir().join(format!("learn_backup_{}", uuid::Uuid::new_v4()));
    let db = dir.join("data").join("learn_app.db");
    let courses_dir = dir.join("courses");
    std::fs::create_dir_all(&courses_dir).unwrap();
    // Valid (if minimal) course files: the bundle restore re-parses every
    // restored course, so the fixtures must actually load.
    std::fs::write(
        courses_dir.join("b.toml"),
        "[course]\nid = \"b\"\ntitle = \"B\"\nversion = 1\n",
    )
    .unwrap();
    std::fs::write(
        courses_dir.join("a.toml"),
        "[course]\nid = \"a\"\ntitle = \"A\"\nversion = 1\n",
    )
    .unwrap();
    std::fs::write(courses_dir.join("notes.txt"), "not a course").unwrap();
    seeded_db(&db);

    let zip = dir.join("backup.zip");
    let report =
        learn_core::storage::backup::write_bundle(&zip, &db, &courses_dir, ts(20, 9)).unwrap();
    assert_eq!(
        report.courses,
        vec!["a.toml".to_string(), "b.toml".to_string()],
        "sorted, non-toml ignored"
    );

    // Restore into fresh locations.
    let dest_db = dir.join("restored").join("learn.db"); // parent created
    let dest_courses = dir.join("restored_courses");
    let restored =
        learn_core::storage::backup::restore_bundle(&zip, &dest_db, &dest_courses).unwrap();
    assert_eq!(restored.courses, report.courses);

    assert!(dest_db.is_file());
    assert_eq!(
        std::fs::read(courses_dir.join("a.toml")).unwrap(),
        std::fs::read(dest_courses.join("a.toml")).unwrap()
    );
    assert!(
        !dest_courses.join("notes.txt").exists(),
        "non-course files are not copied"
    );

    // The restored database carries the seeded rows.
    let conn = db::open(&dest_db).unwrap();
    assert!(SqliteSrs::new(&conn).get("demo:d1").unwrap().is_some());
    drop(conn);

    // The manifest records provenance.
    let file = std::fs::File::open(&zip).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut archive.by_name("manifest.json").unwrap(), &mut text)
        .unwrap();
    let manifest: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(manifest["format"], 1);
    assert_eq!(manifest["exported_at"], "2026-12-20T09:00:00Z");
    assert_eq!(manifest["database"], "database.db");
    assert_eq!(manifest["courses"], serde_json::json!(["a.toml", "b.toml"]));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bundle_without_a_database_entry_fails() {
    let dir = std::env::temp_dir().join(format!("learn_backup_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let zip = dir.join("course-only.zip");
    let file = std::fs::File::create(&zip).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    writer
        .start_file("courses/a.toml", zip::write::SimpleFileOptions::default())
        .unwrap();
    std::io::Write::write_all(&mut writer, b"[course]").unwrap();
    writer.finish().unwrap();

    let err = learn_core::storage::backup::restore_bundle(&zip, &dir.join("db.sqlite"), &dir)
        .unwrap_err();
    assert!(err.to_string().contains("database.db"), "{err}");

    // A missing database source is an error too (not an empty copy).
    let err =
        learn_core::storage::backup::write_database_copy(&dir.join("gone.db"), &zip).unwrap_err();
    assert!(err.to_string().contains("does not exist"), "{err}");

    std::fs::remove_dir_all(&dir).unwrap();
}

/// A bundle whose manifest declares a format this build does not know is
/// refused with the version numbers in the message (the only untested
/// error branch of `restore_bundle`).
#[test]
fn bundle_format_mismatch_is_refused() {
    let dir = std::env::temp_dir().join(format!("learn_backup_fmt_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let zip = dir.join("future.zip");
    {
        let file = std::fs::File::create(&zip).unwrap();
        let mut w = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file(learn_core::storage::BUNDLE_MANIFEST, opts)
            .unwrap();
        w.write_all(
            br#"{"format": 99, "exported_at": "2026-12-20T00:00:00Z",
                "app_version": "99", "database": "database.db", "courses": []}"#,
        )
        .unwrap();
        w.start_file(learn_core::storage::BUNDLE_DB, opts).unwrap();
        // A valid (empty, migrated) SQLite database.
        let seed = dir.join("seed.db");
        db::open(&seed).unwrap();
        w.write_all(&std::fs::read(&seed).unwrap()).unwrap();
        w.finish().unwrap();
    }

    let err = learn_core::storage::backup::restore_bundle(
        &zip,
        &dir.join("restored").join("learn.db"),
        &dir.join("courses"),
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("format 99"),
        "the error names the bundle format: {err}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}
