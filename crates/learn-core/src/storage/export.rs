//! JSON snapshot of all progress (M5) — pure data assembly plus a writer.
//!
//! [`build_snapshot`] is pure (no DB access): callers fetch [`SrsState`] /
//! [`Attempt`] rows and pass them in. [`gather`] is the one IO entry point:
//! it reads every table once and builds the [`Snapshot`] (plus the raw logs
//! the analytics views need). [`write_json`] writes pretty JSON, creating
//! parent directories as needed.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::engine::session::stored_config;
use crate::hash::{content_hash, lesson_content_hash};
use crate::model::course::Course;
use crate::model::progress::{Attempt, LessonState, Session, SrsState};
use crate::storage::db::Result;
use crate::storage::repo::{
    AttemptRepository as _, ExclusionRepository as _, LessonRepository as _,
    SessionRepository as _, SqliteAttempts, SqliteExclusions, SqliteLessons, SqliteSessions,
    SqliteSrs, SrsRepository as _,
};

/// The "due this week" horizon (days) behind [`CourseStats::due_next_7d`].
pub const DUE_WEEK_DAYS: i64 = 7;

/// Per-course progress summary printed by `learn stats` and embedded in the
/// export snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CourseStats {
    pub course_id: String,
    /// Exercises defined in the course file.
    pub exercise_count: usize,
    /// Exercises with an introduced `srs_state` row.
    pub introduced: usize,
    /// Introduced exercises with `consecutive_correct >= cfg.mastery_streak`.
    pub mastered: usize,
    /// Introduced exercises whose `due` is at or before the snapshot time.
    pub due_count: usize,
    /// Introduced exercises due *after* `now` but within the next 7 days.
    pub due_next_7d: usize,
    /// Mean FSRS stability (days) over introduced exercises; `None` when
    /// none. Stability is the memory half-life the scheduler works with —
    /// higher means longer-lasting recall.
    pub avg_stability: Option<f64>,
    /// Attempts logged against this course's exercises.
    pub attempts: usize,
    /// `correct / attempts` over this course's attempts; `None` when zero.
    pub accuracy: Option<f64>,
    /// Lessons defined in the course file (FORMAT.md §3).
    pub lesson_count: usize,
    /// Lessons with a `lesson_state` row (read).
    pub lessons_read: usize,
}

/// A course as recorded in the snapshot: metadata plus the current content
/// hash of every exercise and lesson (staleness detection, FORMAT.md §7).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotCourse {
    pub id: String,
    pub title: String,
    pub version: u32,
    pub tags: Vec<String>,
    /// Exercise id → content hash (recomputed from current course content).
    pub content_hashes: BTreeMap<String, String>,
    /// Lesson id → content hash (recomputed from current course content);
    /// empty for snapshots written before lessons existed.
    #[serde(default)]
    pub lesson_hashes: BTreeMap<String, String>,
}

/// Full export of progress: everything `learn export` writes to JSON.
#[derive(Debug, Serialize, Deserialize)]
pub struct Snapshot {
    /// Snapshot creation time (RFC 3339 when serialized).
    pub exported_at: DateTime<Utc>,
    pub courses: Vec<SnapshotCourse>,
    /// Every `srs_state` row.
    pub srs: Vec<SrsState>,
    /// Every `lesson_state` row (read lessons); empty for snapshots written
    /// before lessons existed.
    #[serde(default)]
    pub lessons: Vec<LessonState>,
    /// Every excluded exercise key (`"<course_id>:<exercise_id>"`); empty
    /// for snapshots written before exclusions existed.
    #[serde(default)]
    pub excluded: Vec<String>,
    pub stats: Vec<CourseStats>,
}

/// Does `exercise_key` (`"<course_id>:<exercise_id>"`) belong to `course_id`?
///
/// Splits on the *first* colon, matching the scheduler's key convention.
fn belongs(course_id: &str, exercise_key: &str) -> bool {
    exercise_key
        .split_once(':')
        .is_some_and(|(course, _)| course == course_id)
}

/// Build a snapshot from already-fetched data — no DB access.
///
/// - `courses`: loaded course files (metadata + lessons + exercises, in file
///   order).
/// - `srs`: every `srs_state` row.
/// - `attempts`: every `attempts` row.
/// - `lessons`: every `lesson_state` row (read lessons).
/// - `excluded`: every excluded exercise key — excluded exercises never
///   count toward the due counts (they are out of the feed).
/// - `now`: anchors `due_count` (due ≤ now) and `exported_at`.
/// - `mastery_streak`: introduced exercises with
///   `consecutive_correct >= mastery_streak` count as mastered.
#[allow(clippy::too_many_arguments)]
pub fn build_snapshot(
    courses: &[Course],
    srs: &[SrsState],
    attempts: &[Attempt],
    lessons: &[LessonState],
    excluded: &[String],
    now: DateTime<Utc>,
    mastery_streak: u32,
) -> Snapshot {
    let snapshot_courses: Vec<SnapshotCourse> = courses
        .iter()
        .map(|c| {
            let content_hashes = c
                .exercises
                .iter()
                .map(|e| (e.id.clone(), content_hash(e)))
                .collect::<BTreeMap<_, _>>();
            let lesson_hashes = c
                .lessons
                .iter()
                .map(|l| (l.id.clone(), lesson_content_hash(l)))
                .collect::<BTreeMap<_, _>>();
            SnapshotCourse {
                id: c.meta.id.clone(),
                title: c.meta.title.clone(),
                version: c.meta.version,
                tags: c.meta.tags.clone(),
                content_hashes,
                lesson_hashes,
            }
        })
        .collect();

    let stats: Vec<CourseStats> = courses
        .iter()
        .map(|c| {
            let id = c.meta.id.as_str();
            // Orphan rows (an exercise deleted from the file after its
            // schedule was built) never count toward the course's stats —
            // the engine's construction pass prunes them, but `gather` can
            // run without one (e.g. `learn stats`).
            let course_states: Vec<&SrsState> = srs
                .iter()
                .filter(|s| s.course_id == id)
                .filter(|s| {
                    let Some((_, ex_id)) = s.exercise_key.split_once(':') else {
                        return false;
                    };
                    c.exercise(ex_id).is_some()
                })
                .collect();
            let introduced_states: Vec<&SrsState> = course_states
                .iter()
                .copied()
                .filter(|s| s.introduced)
                .collect();

            let introduced = introduced_states.len();
            let mastered = introduced_states
                .iter()
                .filter(|s| s.consecutive_correct >= mastery_streak)
                .count();
            // Excluded exercises are out of the feed — their due dates
            // never count toward the course's due counts.
            let feed_states: Vec<&&SrsState> = introduced_states
                .iter()
                .filter(|s| !excluded.contains(&s.exercise_key))
                .collect();
            let due_count = feed_states.iter().filter(|s| s.due <= now).count();
            let week_horizon = now + chrono::Duration::days(DUE_WEEK_DAYS);
            let due_next_7d = feed_states
                .iter()
                .filter(|s| s.due > now && s.due <= week_horizon)
                .count();
            let avg_stability = if introduced == 0 {
                None
            } else {
                Some(
                    introduced_states
                        .iter()
                        .map(|s| f64::from(s.stability))
                        .sum::<f64>()
                        / introduced as f64,
                )
            };

            let course_attempts: Vec<&Attempt> = attempts
                .iter()
                .filter(|a| belongs(id, &a.exercise_key))
                .collect();
            let attempts = course_attempts.len();
            let accuracy = if attempts == 0 {
                None
            } else {
                let correct = course_attempts.iter().filter(|a| a.correct).count();
                Some(correct as f64 / attempts as f64)
            };

            let lesson_count = c.lessons.len();
            // Read rows counting toward the course's lessons — orphan rows
            // (a lesson removed from the file) are skipped; the engine's
            // construction pass prunes them anyway.
            let lessons_read = lessons
                .iter()
                .filter(|l| l.course_id == id)
                .filter(|l| {
                    let Some((_, lesson_id)) = l.lesson_key.split_once(':') else {
                        return false;
                    };
                    c.lessons.iter().any(|x| x.id == lesson_id)
                })
                .count();

            CourseStats {
                course_id: id.to_string(),
                exercise_count: c.exercises.len(),
                introduced,
                mastered,
                due_count,
                due_next_7d,
                avg_stability,
                attempts,
                accuracy,
                lesson_count,
                lessons_read,
            }
        })
        .collect();

    Snapshot {
        exported_at: now,
        courses: snapshot_courses,
        srs: srs.to_vec(),
        lessons: lessons.to_vec(),
        excluded: excluded.to_vec(),
        stats,
    }
}

/// Write `snapshot` as pretty JSON to `path`, creating parent directories.
pub fn write_json(snapshot: &Snapshot, path: &Path) -> anyhow::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        crate::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(snapshot)?;
    crate::fs::write(path, json)?;
    Ok(())
}

/// Everything [`gather`] reads: the built [`Snapshot`] plus the raw logs the
/// analytics views (activity heatmap, streaks, browser tables) derive from.
pub struct Gathered {
    /// Per-course stats + course/srs snapshots.
    pub snapshot: Snapshot,
    /// Every attempt row, oldest first.
    pub attempts: Vec<Attempt>,
    /// Every recorded session, newest first.
    pub sessions: Vec<Session>,
    /// The persisted FSRS knobs (`prefs` table) in effect at gather time —
    /// e.g. the GUI course browser's mastery badge reads `mastery_streak`.
    pub config: crate::engine::scheduler::SchedulerConfig,
}

/// Read every progress table from `conn` once and build a [`Snapshot`]
/// relative to `now` — the single IO point behind `learn stats` /
/// `learn export` and the GUI's dashboard, course browser and settings
/// export.
///
/// `now` is passed in so tests fix the clock (same convention as
/// [`build_snapshot`]); the persisted FSRS knobs are read from `prefs` via
/// [`stored_config`].
pub fn gather(conn: &Connection, courses: &[Course], now: DateTime<Utc>) -> Result<Gathered> {
    let srs = SqliteSrs::new(conn).all()?;
    let attempts = SqliteAttempts::new(conn).all()?;
    let sessions = SqliteSessions::new(conn).all()?;
    let lessons = SqliteLessons::new(conn).all()?;
    let excluded = SqliteExclusions::new(conn).all_keys()?;
    let config = stored_config(conn);
    let snapshot = build_snapshot(
        courses,
        &srs,
        &attempts,
        &lessons,
        &excluded,
        now,
        config.mastery_streak,
    );
    Ok(Gathered {
        snapshot,
        attempts,
        sessions,
        config,
    })
}
