//! Repository traits over SQLite plus their `Sqlite*` implementations, so
//! the engine can be driven against mocks (ARCHITECTURE.md §1).
//!
//! Timestamps are stored as RFC 3339 strings (`chrono`, CONVENTIONS "Dates");
//! booleans as INTEGER 0/1; `CourseMeta::tags` as a JSON array string.

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension as _, Row, params};

use crate::model::course::CourseMeta;
use crate::model::progress::{Attempt, LessonState, Rating, Session, SrsState};

use super::db::{Result, StorageError};

/// Content-hash staleness check (FORMAT.md §7 / CONVENTIONS "content hash"):
/// a stored row is stale when its recorded content hash differs from the
/// freshly computed one.
pub fn is_stale(stored_hash: &str, current_hash: &str) -> bool {
    stored_hash != current_hash
}

/// Reads / writes per-lesson read state (`lesson_state`) — the read/unread
/// tracking of a course's lessons (FORMAT.md §3). Unread = no row.
pub trait LessonRepository {
    /// Fetch the read row for `lesson_key`, if any.
    fn get(&self, key: &str) -> Result<Option<LessonState>>;

    /// Insert or overwrite the row keyed by `lesson_key` (marking a lesson
    /// read; re-marking refreshes `read_at`).
    fn upsert(&self, s: &LessonState) -> Result<()>;

    /// Every read row, ordered by lesson key.
    fn all(&self) -> Result<Vec<LessonState>>;

    /// Read rows belonging to one course, ordered by lesson key.
    fn for_course(&self, course_id: &str) -> Result<Vec<LessonState>>;

    /// Delete one read row (marking a lesson unread); returns whether a row
    /// was removed.
    fn delete(&self, key: &str) -> Result<bool>;

    /// Delete every read row of one course; returns the row count. Used when
    /// a course file is removed.
    fn delete_for_course(&self, course_id: &str) -> Result<usize>;

    /// Delete every read row; returns the row count.
    fn delete_all(&self) -> Result<usize>;
}

/// Reads / writes per-exercise FSRS state (`srs_state`).
pub trait SrsRepository {
    /// Fetch the state row for `exercise_key`, if any.
    fn get(&self, key: &str) -> Result<Option<SrsState>>;

    /// Insert or overwrite the row keyed by `exercise_key`.
    fn upsert(&self, s: &SrsState) -> Result<()>;

    /// Every state row, ordered by exercise key.
    fn all(&self) -> Result<Vec<SrsState>>;

    /// State rows belonging to one course, ordered by exercise key.
    fn for_course(&self, course_id: &str) -> Result<Vec<SrsState>>;

    /// Delete one state row; returns whether a row was removed.
    fn delete(&self, key: &str) -> Result<bool>;

    /// Delete every state row of one course; returns the row count.
    fn delete_for_course(&self, course_id: &str) -> Result<usize>;

    /// Delete every state row; returns the row count.
    fn delete_all(&self) -> Result<usize>;
}

/// Reads / writes the excluded-exercise rows (`exercise_exclusion`) — the
/// exercises the user dropped from the feed (the exercise page's Exclude
/// button: an exercise that looks wrong or broken). Excluded = a row
/// exists for the exercise key; the selection (`scheduler::select`, the
/// adaptive feed) skips them.
pub trait ExclusionRepository {
    /// Whether `exercise_key` is excluded.
    fn contains(&self, key: &str) -> Result<bool>;

    /// Mark `exercise_key` excluded (idempotent).
    fn insert(&self, key: &str, course_id: &str) -> Result<()>;

    /// Drop one exclusion; returns whether a row was removed.
    fn delete(&self, key: &str) -> Result<bool>;

    /// Every excluded exercise key, ordered by key.
    fn all_keys(&self) -> Result<Vec<String>>;

    /// Delete every exclusion of one course; returns the row count. Used
    /// when a course file is removed.
    fn delete_for_course(&self, course_id: &str) -> Result<usize>;
}

/// Append-only log of graded answers (`attempts`).
pub trait AttemptRepository {
    /// Append one attempt.
    fn insert(&self, a: &Attempt) -> Result<()>;

    /// All attempts for one exercise, oldest first (by `ts`).
    fn for_exercise(&self, key: &str) -> Result<Vec<Attempt>>;

    /// All attempts of one session, oldest first (by `ts`).
    fn for_session(&self, session_id: &str) -> Result<Vec<Attempt>>;

    /// Every attempt at or after `since`, oldest first.
    fn since(&self, since: DateTime<Utc>) -> Result<Vec<Attempt>>;

    /// Every attempt, oldest first (by `ts`).
    fn all(&self) -> Result<Vec<Attempt>>;

    /// `(attempts, correct)` per `session_id`, in one grouped query — the
    /// session tables (CLI `learn sessions`, GUI History) render these
    /// counts without fetching the attempt rows themselves. Sessions whose
    /// attempts were detached (`session_id = NULL`) are absent.
    fn counts_by_session(&self) -> Result<std::collections::HashMap<String, (usize, usize)>>;

    /// Failed attempts (`correct = 0`) per `exercise_key`, in one grouped
    /// query — the adaptive feed (M8) weighs repeated failures by this
    /// count, so an exercise you keep missing is re-presented more often.
    fn wrong_counts(&self) -> Result<std::collections::HashMap<String, u32>>;

    /// Delete every attempt of one course (keys are `<course_id>:<exercise>`);
    /// returns the row count. Used when a course file is removed.
    fn delete_for_course(&self, course_id: &str) -> Result<usize>;
}

/// Recorded play sessions (`sessions`) — one row per `learn session` run.
pub trait SessionRepository {
    /// Insert a freshly started session.
    fn insert(&self, s: &Session) -> Result<()>;

    /// Fetch one session by id.
    fn get(&self, id: &str) -> Result<Option<Session>>;

    /// Every session, newest first (by `started_at`).
    fn all(&self) -> Result<Vec<Session>>;

    /// Stamp `ended_at` on a session.
    fn end(&self, id: &str, ended_at: DateTime<Utc>) -> Result<()>;

    /// Delete the session row, detaching its attempts (`session_id` ⇒ NULL;
    /// attempt history survives).
    fn delete(&self, id: &str) -> Result<()>;

    /// Delete the session row *and* every attempt stamped with it.
    fn delete_purge(&self, id: &str) -> Result<()>;

    /// Remove `course_id` from every session's `course_ids` list; sessions
    /// left with no courses at all are deleted (their attempts detach —
    /// they survive with `session_id = NULL`). Returns the deleted-session
    /// count. Used when a course file is removed.
    fn strip_course(&self, course_id: &str) -> Result<usize>;
}

/// Course metadata (`course_meta`), including the content hash used for
/// staleness detection.
pub trait CourseMetaRepository {
    /// Insert or overwrite the metadata row for `meta.id`; `content_hash` is
    /// the hash of the course content at sync time.
    fn upsert(&self, meta: &CourseMeta, content_hash: &str) -> Result<()>;

    /// Fetch `(meta, content_hash)` for a course id, if present.
    fn get(&self, id: &str) -> Result<Option<(CourseMeta, String)>>;

    /// Delete the metadata row for `id`; returns whether a row was removed.
    /// Used when a course file is removed (delete the `srs_state` rows
    /// first — their FK points here).
    fn delete(&self, id: &str) -> Result<bool>;
}

/// Small string-key/string-value settings store (`prefs`, migration 3).
///
/// Keys in use: `theme` (GUI theme name or `"system"`), `daily_new`,
/// `mastery_streak`, `desired_retention` (FSRS knobs — see
/// [`stored_config`](crate::engine::session::stored_config)).
pub trait PrefsRepository {
    /// The stored value for `key`, if any.
    fn get(&self, key: &str) -> Result<Option<String>>;

    /// Insert or overwrite `key`.
    fn set(&self, key: &str, value: &str) -> Result<()>;

    /// Remove `key`; returns whether a row was removed.
    fn delete(&self, key: &str) -> Result<bool>;

    /// Every stored preference, ordered by key (the `learn settings` list).
    fn all(&self) -> Result<Vec<(String, String)>>;
}

// ---------------------------------------------------------------------------
// row ⇄ model helpers
// ---------------------------------------------------------------------------

fn to_ts(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339()
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)?.with_timezone(&Utc))
}

/// Raw `srs_state` row as plain column values.
type SrsTuple = (
    String,
    String,
    String,
    f32,
    f32,
    f32,
    Option<String>,
    f64,
    i64,
    i64,
    String,
    i64,
    i64,
);

const SRS_COLUMNS: &str = "exercise_key, course_id, content_hash, stability, difficulty, \
     stability_fast, last_review, interval, reps, lapses, due, consecutive_correct, \
     introduced";

fn srs_tuple(row: &Row<'_>) -> rusqlite::Result<SrsTuple> {
    Ok((
        row.get("exercise_key")?,
        row.get("course_id")?,
        row.get("content_hash")?,
        row.get("stability")?,
        row.get("difficulty")?,
        row.get("stability_fast")?,
        row.get("last_review")?,
        row.get("interval")?,
        row.get("reps")?,
        row.get("lapses")?,
        row.get("due")?,
        row.get("consecutive_correct")?,
        row.get("introduced")?,
    ))
}

fn srs_from(
    (
        exercise_key,
        course_id,
        content_hash,
        stability,
        difficulty,
        stability_fast,
        last_review,
        interval,
        reps,
        lapses,
        due,
        consecutive_correct,
        introduced,
    ): SrsTuple,
) -> Result<SrsState> {
    Ok(SrsState {
        exercise_key,
        course_id,
        content_hash,
        stability,
        difficulty,
        stability_fast,
        last_review: last_review.as_deref().map(parse_ts).transpose()?,
        interval_days: interval,
        reps: reps as u32,
        lapses: lapses as u32,
        due: parse_ts(&due)?,
        consecutive_correct: consecutive_correct as u32,
        introduced: introduced != 0,
    })
}

fn srs_query_all(sql: &str, conn: &Connection) -> Result<Vec<SrsState>> {
    conn.prepare(sql)?
        .query_map([], srs_tuple)?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(srs_from_row)
        .collect()
}

/// [`srs_from`] with the exercise key attached to conversion failures —
/// with many rows, a bare "invalid RFC 3339 timestamp" does not say *which*
/// row is corrupt.
fn srs_from_row(tuple: SrsTuple) -> Result<SrsState> {
    let key = tuple.0.clone();
    srs_from(tuple).map_err(|e| StorageError::BadRow {
        key,
        reason: e.to_string(),
    })
}

/// Raw `attempts` row as plain column values.
type AttemptTuple = (
    String,
    String,
    Option<String>,
    String,
    String,
    i64,
    f64,
    String,
    i64,
    i64,
);

const ATTEMPT_COLUMNS: &str =
    "id, exercise_key, session_id, ts, answer, correct, grade, rating, hinted, seed";

fn attempt_tuple(row: &Row<'_>) -> rusqlite::Result<AttemptTuple> {
    Ok((
        row.get("id")?,
        row.get("exercise_key")?,
        row.get("session_id")?,
        row.get("ts")?,
        row.get("answer")?,
        row.get("correct")?,
        row.get("grade")?,
        row.get("rating")?,
        row.get("hinted")?,
        row.get("seed")?,
    ))
}

fn attempt_from(
    (id, exercise_key, session_id, ts, answer, correct, quality, rating, hinted, seed): AttemptTuple,
) -> Result<Attempt> {
    Ok(Attempt {
        id,
        exercise_key,
        session_id,
        ts: parse_ts(&ts)?,
        answer,
        correct: correct != 0,
        quality,
        rating: Rating::from_name(&rating).ok_or_else(|| StorageError::InvalidValue(rating))?,
        hinted: hinted != 0,
        seed: seed as u64,
    })
}

fn attempt_query(sql: &str, conn: &Connection) -> Result<Vec<Attempt>> {
    conn.prepare(sql)?
        .query_map([], attempt_tuple)?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(attempt_from_row)
        .collect()
}

/// [`attempt_from`] with the exercise key attached to conversion failures
/// (the [`srs_from_row`](crate::storage::repo) twin).
fn attempt_from_row(tuple: AttemptTuple) -> Result<Attempt> {
    let key = tuple.1.clone();
    attempt_from(tuple).map_err(|e| StorageError::BadRow {
        key,
        reason: e.to_string(),
    })
}

/// Serialize a [`Rating`] as its lowercase name (storage vocabulary).
fn rating_name(rating: Rating) -> &'static str {
    match rating {
        Rating::Again => "again",
        Rating::Hard => "hard",
        Rating::Good => "good",
        Rating::Easy => "easy",
    }
}

// ---------------------------------------------------------------------------
// SQLite implementations
// ---------------------------------------------------------------------------

/// [`SrsRepository`] over a SQLite connection.
pub struct SqliteSrs<'a> {
    conn: &'a Connection,
}

impl<'a> SqliteSrs<'a> {
    /// Wrap an existing connection.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

impl SrsRepository for SqliteSrs<'_> {
    fn get(&self, key: &str) -> Result<Option<SrsState>> {
        let tuple: Option<SrsTuple> = self
            .conn
            .query_row(
                &format!("SELECT {SRS_COLUMNS} FROM srs_state WHERE exercise_key = ?1"),
                params![key],
                srs_tuple,
            )
            .optional()?;
        tuple.map(srs_from_row).transpose()
    }

    fn upsert(&self, s: &SrsState) -> Result<()> {
        self.conn.execute(
            "INSERT INTO srs_state
               (exercise_key, course_id, content_hash, stability, difficulty,
                stability_fast, last_review, interval, reps, lapses, due,
                consecutive_correct, introduced)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(exercise_key) DO UPDATE SET
               course_id        = excluded.course_id,
               content_hash     = excluded.content_hash,
               stability        = excluded.stability,
               difficulty       = excluded.difficulty,
               stability_fast   = excluded.stability_fast,
               last_review      = excluded.last_review,
               interval         = excluded.interval,
               reps             = excluded.reps,
               lapses           = excluded.lapses,
               due              = excluded.due,
               consecutive_correct = excluded.consecutive_correct,
               introduced       = excluded.introduced",
            params![
                s.exercise_key,
                s.course_id,
                s.content_hash,
                s.stability,
                s.difficulty,
                s.stability_fast,
                s.last_review.map(to_ts),
                s.interval_days,
                s.reps as i64,
                s.lapses as i64,
                to_ts(s.due),
                s.consecutive_correct as i64,
                i64::from(s.introduced),
            ],
        )?;
        Ok(())
    }

    fn all(&self) -> Result<Vec<SrsState>> {
        srs_query_all(
            &format!("SELECT {SRS_COLUMNS} FROM srs_state ORDER BY exercise_key"),
            self.conn,
        )
    }

    fn for_course(&self, course_id: &str) -> Result<Vec<SrsState>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SRS_COLUMNS} FROM srs_state WHERE course_id = ?1 ORDER BY exercise_key"
        ))?;
        let tuples: Vec<SrsTuple> = stmt
            .query_map(params![course_id], srs_tuple)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tuples.into_iter().map(srs_from_row).collect()
    }

    fn delete(&self, key: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM srs_state WHERE exercise_key = ?1",
            params![key],
        )?;
        Ok(n > 0)
    }

    fn delete_for_course(&self, course_id: &str) -> Result<usize> {
        let n = self.conn.execute(
            "DELETE FROM srs_state WHERE course_id = ?1",
            params![course_id],
        )?;
        Ok(n)
    }

    fn delete_all(&self) -> Result<usize> {
        let n = self.conn.execute("DELETE FROM srs_state", [])?;
        Ok(n)
    }
}

/// [`ExclusionRepository`] over a SQLite connection.
pub struct SqliteExclusions<'a> {
    conn: &'a Connection,
}

impl<'a> SqliteExclusions<'a> {
    /// Wrap an existing connection.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

impl ExclusionRepository for SqliteExclusions<'_> {
    fn contains(&self, key: &str) -> Result<bool> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM exercise_exclusion WHERE exercise_key = ?1",
            params![key],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    fn insert(&self, key: &str, course_id: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO exercise_exclusion (exercise_key, course_id) VALUES (?1, ?2)
             ON CONFLICT(exercise_key) DO UPDATE SET course_id = excluded.course_id",
            params![key, course_id],
        )?;
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM exercise_exclusion WHERE exercise_key = ?1",
            params![key],
        )?;
        Ok(n > 0)
    }

    fn all_keys(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT exercise_key FROM exercise_exclusion ORDER BY exercise_key")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn delete_for_course(&self, course_id: &str) -> Result<usize> {
        let n = self.conn.execute(
            "DELETE FROM exercise_exclusion WHERE course_id = ?1",
            params![course_id],
        )?;
        Ok(n)
    }
}

/// [`LessonRepository`] over a SQLite connection.
pub struct SqliteLessons<'a> {
    conn: &'a Connection,
}

impl<'a> SqliteLessons<'a> {
    /// Wrap an existing connection.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

const LESSON_COLUMNS: &str = "lesson_key, course_id, content_hash, read_at";

fn lesson_tuple(row: &Row<'_>) -> rusqlite::Result<(String, String, String, String)> {
    Ok((
        row.get("lesson_key")?,
        row.get("course_id")?,
        row.get("content_hash")?,
        row.get("read_at")?,
    ))
}

fn lesson_from(
    (lesson_key, course_id, content_hash, read_at): (String, String, String, String),
) -> Result<LessonState> {
    Ok(LessonState {
        lesson_key,
        course_id,
        content_hash,
        read_at: parse_ts(&read_at)?,
    })
}

impl LessonRepository for SqliteLessons<'_> {
    fn get(&self, key: &str) -> Result<Option<LessonState>> {
        let tuple: Option<(String, String, String, String)> = self
            .conn
            .query_row(
                &format!("SELECT {LESSON_COLUMNS} FROM lesson_state WHERE lesson_key = ?1"),
                params![key],
                lesson_tuple,
            )
            .optional()?;
        tuple.map(lesson_from).transpose()
    }

    fn upsert(&self, s: &LessonState) -> Result<()> {
        self.conn.execute(
            "INSERT INTO lesson_state (lesson_key, course_id, content_hash, read_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(lesson_key) DO UPDATE SET
               course_id    = excluded.course_id,
               content_hash = excluded.content_hash,
               read_at      = excluded.read_at",
            params![s.lesson_key, s.course_id, s.content_hash, to_ts(s.read_at)],
        )?;
        Ok(())
    }

    fn all(&self) -> Result<Vec<LessonState>> {
        lesson_query_all(
            &format!("SELECT {LESSON_COLUMNS} FROM lesson_state ORDER BY lesson_key"),
            self.conn,
        )
    }

    fn for_course(&self, course_id: &str) -> Result<Vec<LessonState>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {LESSON_COLUMNS} FROM lesson_state WHERE course_id = ?1 ORDER BY lesson_key"
        ))?;
        let tuples: Vec<(String, String, String, String)> = stmt
            .query_map(params![course_id], lesson_tuple)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tuples.into_iter().map(lesson_from).collect()
    }

    fn delete(&self, key: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM lesson_state WHERE lesson_key = ?1",
            params![key],
        )?;
        Ok(n > 0)
    }

    fn delete_for_course(&self, course_id: &str) -> Result<usize> {
        let n = self.conn.execute(
            "DELETE FROM lesson_state WHERE course_id = ?1",
            params![course_id],
        )?;
        Ok(n)
    }

    fn delete_all(&self) -> Result<usize> {
        let n = self.conn.execute("DELETE FROM lesson_state", [])?;
        Ok(n)
    }
}

fn lesson_query_all(sql: &str, conn: &Connection) -> Result<Vec<LessonState>> {
    conn.prepare(sql)?
        .query_map([], lesson_tuple)?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(lesson_from)
        .collect()
}

/// [`SessionRepository`] over a SQLite connection.
pub struct SqliteSessions<'a> {
    conn: &'a Connection,
}

impl<'a> SqliteSessions<'a> {
    /// Wrap an existing connection.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

/// Raw `sessions` row as plain column values.
type SessionTuple = (String, String, Option<String>, String);

fn session_tuple(row: &Row<'_>) -> rusqlite::Result<SessionTuple> {
    Ok((
        row.get("id")?,
        row.get("started_at")?,
        row.get("ended_at")?,
        row.get("course_ids")?,
    ))
}

fn session_from((id, started_at, ended_at, course_ids_json): SessionTuple) -> Result<Session> {
    let course_ids: Vec<String> = serde_json::from_str(&course_ids_json)
        .map_err(|e| StorageError::InvalidValue(format!("course_ids: {e}")))?;
    Ok(Session {
        id,
        started_at: parse_ts(&started_at)?,
        ended_at: ended_at.as_deref().map(parse_ts).transpose()?,
        course_ids,
    })
}

impl SessionRepository for SqliteSessions<'_> {
    fn insert(&self, s: &Session) -> Result<()> {
        let course_ids = serde_json::to_string(&s.course_ids)
            .map_err(|e| StorageError::InvalidValue(format!("course_ids: {e}")))?;
        self.conn.execute(
            "INSERT INTO sessions (id, started_at, ended_at, course_ids)
             VALUES (?1, ?2, ?3, ?4)",
            params![s.id, to_ts(s.started_at), s.ended_at.map(to_ts), course_ids],
        )?;
        Ok(())
    }

    fn get(&self, id: &str) -> Result<Option<Session>> {
        let tuple: Option<SessionTuple> = self
            .conn
            .query_row(
                "SELECT id, started_at, ended_at, course_ids FROM sessions WHERE id = ?1",
                params![id],
                session_tuple,
            )
            .optional()?;
        tuple.map(session_from).transpose()
    }

    fn all(&self) -> Result<Vec<Session>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, started_at, ended_at, course_ids \
             FROM sessions ORDER BY started_at DESC",
        )?;
        let tuples: Vec<SessionTuple> = stmt
            .query_map([], session_tuple)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tuples.into_iter().map(session_from).collect()
    }

    fn end(&self, id: &str, ended_at: DateTime<Utc>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET ended_at = ?2 WHERE id = ?1",
            params![id, to_ts(ended_at)],
        )?;
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE attempts SET session_id = NULL WHERE session_id = ?1",
            params![id],
        )?;
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    fn delete_purge(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM attempts WHERE session_id = ?1", params![id])?;
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    fn strip_course(&self, course_id: &str) -> Result<usize> {
        let mut stmt = self.conn.prepare("SELECT id, course_ids FROM sessions")?;
        let rows: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut removed = 0;
        for (id, json) in rows {
            let ids: Vec<String> = serde_json::from_str(&json)
                .map_err(|e| StorageError::InvalidValue(format!("course_ids: {e}")))?;
            let original = ids.len();
            let kept: Vec<String> = ids.into_iter().filter(|c| c != course_id).collect();
            if kept.is_empty() {
                // Detach the attempts first, then drop the session row.
                self.conn.execute(
                    "UPDATE attempts SET session_id = NULL WHERE session_id = ?1",
                    params![id],
                )?;
                self.conn
                    .execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
                removed += 1;
            } else if kept.len() < original {
                let json = serde_json::to_string(&kept)
                    .map_err(|e| StorageError::InvalidValue(format!("course_ids: {e}")))?;
                self.conn.execute(
                    "UPDATE sessions SET course_ids = ?2 WHERE id = ?1",
                    params![id, json],
                )?;
            }
        }
        Ok(removed)
    }
}

/// [`AttemptRepository`] over a SQLite connection.
pub struct SqliteAttempts<'a> {
    conn: &'a Connection,
}

impl<'a> SqliteAttempts<'a> {
    /// Wrap an existing connection.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

impl AttemptRepository for SqliteAttempts<'_> {
    fn insert(&self, a: &Attempt) -> Result<()> {
        self.conn.execute(
            "INSERT INTO attempts
               (id, exercise_key, session_id, ts, answer, correct, grade, rating, hinted, seed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                a.id,
                a.exercise_key,
                a.session_id,
                to_ts(a.ts),
                a.answer,
                i64::from(a.correct),
                a.quality,
                rating_name(a.rating),
                i64::from(a.hinted),
                a.seed as i64,
            ],
        )?;
        Ok(())
    }

    fn for_exercise(&self, key: &str) -> Result<Vec<Attempt>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
             WHERE exercise_key = ?1 ORDER BY ts"
        ))?;
        let tuples: Vec<AttemptTuple> = stmt
            .query_map(params![key], attempt_tuple)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tuples.into_iter().map(attempt_from_row).collect()
    }

    fn for_session(&self, session_id: &str) -> Result<Vec<Attempt>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
             WHERE session_id = ?1 ORDER BY ts"
        ))?;
        let tuples: Vec<AttemptTuple> = stmt
            .query_map(params![session_id], attempt_tuple)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tuples.into_iter().map(attempt_from_row).collect()
    }

    fn since(&self, since: DateTime<Utc>) -> Result<Vec<Attempt>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {ATTEMPT_COLUMNS} FROM attempts \
             WHERE ts >= ?1 ORDER BY ts"
        ))?;
        let tuples: Vec<AttemptTuple> = stmt
            .query_map(params![to_ts(since)], attempt_tuple)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tuples.into_iter().map(attempt_from_row).collect()
    }

    fn all(&self) -> Result<Vec<Attempt>> {
        attempt_query(
            &format!("SELECT {ATTEMPT_COLUMNS} FROM attempts ORDER BY ts"),
            self.conn,
        )
    }

    fn counts_by_session(&self) -> Result<std::collections::HashMap<String, (usize, usize)>> {
        let mut stmt = self.conn.prepare(
            "SELECT session_id, COUNT(*), COALESCE(SUM(correct), 0) \
             FROM attempts WHERE session_id IS NOT NULL GROUP BY session_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as usize,
                r.get::<_, i64>(2)? as usize,
            ))
        })?;
        rows.into_iter()
            .map(|r| {
                let (session_id, attempts, correct) = r?;
                Ok((session_id, (attempts, correct)))
            })
            .collect()
    }

    fn wrong_counts(&self) -> Result<std::collections::HashMap<String, u32>> {
        let mut stmt = self.conn.prepare(
            "SELECT exercise_key, COUNT(*) FROM attempts \
             WHERE correct = 0 GROUP BY exercise_key",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32))
        })?;
        rows.into_iter()
            .map(|r| {
                let (key, wrongs) = r?;
                Ok((key, wrongs))
            })
            .collect()
    }

    fn delete_for_course(&self, course_id: &str) -> Result<usize> {
        // Wildcard-proof prefix match: escape the course id's own `\`, `%`
        // and `_` so e.g. course `a_b` doesn't match `axb:ex`.
        let escaped = course_id
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let n = self.conn.execute(
            "DELETE FROM attempts WHERE exercise_key LIKE ?1 ESCAPE '\\'",
            params![format!("{escaped}:%")],
        )?;
        Ok(n)
    }
}

/// [`CourseMetaRepository`] over a SQLite connection.
pub struct SqliteCourseMeta<'a> {
    conn: &'a Connection,
}

impl<'a> SqliteCourseMeta<'a> {
    /// Wrap an existing connection.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

impl CourseMetaRepository for SqliteCourseMeta<'_> {
    fn upsert(&self, meta: &CourseMeta, content_hash: &str) -> Result<()> {
        let tags = serde_json::to_string(&meta.tags)
            .map_err(|e| StorageError::InvalidValue(format!("tags: {e}")))?;
        self.conn.execute(
            "INSERT INTO course_meta (id, title, version, content_hash, tags)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               title        = excluded.title,
               version      = excluded.version,
               content_hash = excluded.content_hash,
               tags         = excluded.tags",
            params![meta.id, meta.title, meta.version as i64, content_hash, tags],
        )?;
        Ok(())
    }

    fn get(&self, id: &str) -> Result<Option<(CourseMeta, String)>> {
        let row: Option<(String, String, i64, String, String)> = self
            .conn
            .query_row(
                "SELECT id, title, version, content_hash, tags \
             FROM course_meta WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get("id")?,
                        r.get("title")?,
                        r.get::<_, i64>("version")?,
                        r.get("content_hash")?,
                        r.get("tags")?,
                    ))
                },
            )
            .optional()?;
        let Some((id, title, version, content_hash, tags_json)) = row else {
            return Ok(None);
        };
        let tags: Vec<String> = serde_json::from_str(&tags_json)
            .map_err(|e| StorageError::InvalidValue(format!("tags: {e}")))?;
        Ok(Some((
            CourseMeta {
                id,
                title,
                version: version as u32,
                tags,
            },
            content_hash,
        )))
    }

    fn delete(&self, id: &str) -> Result<bool> {
        let n = self
            .conn
            .execute("DELETE FROM course_meta WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }
}

/// [`PrefsRepository`] over a SQLite connection.
pub struct SqlitePrefs<'a> {
    conn: &'a Connection,
}

impl<'a> SqlitePrefs<'a> {
    /// Wrap an existing connection.
    pub fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

impl PrefsRepository for SqlitePrefs<'_> {
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM prefs WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?)
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO prefs (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<bool> {
        let n = self
            .conn
            .execute("DELETE FROM prefs WHERE key = ?1", params![key])?;
        Ok(n > 0)
    }

    fn all(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM prefs ORDER BY key")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
