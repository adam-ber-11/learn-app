//! SQLite connection management: opening databases and running schema
//! migrations. See `docs/ARCHITECTURE.md` §3 for the schema.
//!
//! Migrations are ordered `fn up(conn, version)` steps tracked with the
//! built-in `PRAGMA user_version` — no external migration crate (M3).

use std::path::Path;

use rusqlite::Connection;

/// Convenience alias used across the storage layer.
pub type Result<T> = std::result::Result<T, StorageError>;

/// Errors produced by the persistence layer.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// Filesystem error (e.g. creating the data directory or opening a file).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Error raised by SQLite itself.
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// Opening the database file failed (permissions, a missing parent, …).
    #[error("opening database `{path}`: {source}")]
    Open {
        /// The path that could not be opened.
        path: String,
        /// Underlying SQLite failure.
        #[source]
        source: rusqlite::Error,
    },

    /// Reading a data file (snapshot JSON, …) failed.
    #[error("reading `{path}`: {source}")]
    Read {
        /// The path that could not be read.
        path: String,
        /// Underlying I/O failure.
        #[source]
        source: std::io::Error,
    },

    /// A migration step failed.
    #[error("migration to version {version} failed")]
    Migration {
        /// Version the failing step was migrating *to* (1-based step index).
        version: i64,
        /// Underlying SQLite failure.
        #[source]
        source: rusqlite::Error,
    },

    /// The database schema is from a *newer* build of the app.
    #[error(
        "database `{path}` is at schema v{found} — this build knows up to v{known} (update `learn`, or point `--db` at another file)"
    )]
    FutureVersion {
        /// The database file.
        path: String,
        /// `PRAGMA user_version` found in the file.
        found: i64,
        /// The highest version this build ships.
        known: usize,
    },

    /// A stored value did not round-trip (e.g. unknown rating name).
    #[error("invalid stored value: {0}")]
    InvalidValue(String),

    /// A stored row did not convert — the key names the offending row so a
    /// hand-edited database points at the culprit instead of failing bare.
    #[error("row `{key}`: {reason}")]
    BadRow {
        /// The row's primary key (exercise or attempt key).
        key: String,
        /// What failed to convert.
        reason: String,
    },

    /// A timestamp column did not contain a valid RFC 3339 string.
    #[error("invalid RFC 3339 timestamp: {0}")]
    Timestamp(#[from] chrono::ParseError),
}

/// Wait this long on a locked database before failing with `SQLITE_BUSY` —
/// the GUI holds two connections on one file (the shared settings/backup
/// connection plus the session [`Engine`](crate::engine::Engine)'s), and a
/// CLI run can overlap either.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Apply the connection pragmas every open database needs: foreign keys,
/// a busy timeout (see [`BUSY_TIMEOUT`]) and WAL journalling so readers
/// never block the writer (in-memory databases ignore both pragmas).
fn apply_pragmas(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    Ok(())
}

/// Open `path` (creating parent directories if needed), enable foreign keys,
/// set the busy timeout / WAL pragmas and run all pending migrations.
pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        crate::fs::create_dir_all(parent)?;
    }
    let mut conn = Connection::open(path).map_err(|source| StorageError::Open {
        path: path.display().to_string(),
        source,
    })?;
    apply_pragmas(&conn)?;
    migrate(&mut conn, &path.display().to_string())?;
    Ok(conn)
}

/// Open a fresh in-memory database (already migrated) — for tests and
/// throwaway sessions.
pub fn open_in_memory() -> Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    apply_pragmas(&conn)?;
    migrate(&mut conn, ":memory:")?;
    Ok(conn)
}

/// One ordered migration step: takes a connection and upgrades it *to* its
/// version. Steps are applied in array order.
type Migration = fn(&Connection) -> rusqlite::Result<()>;

/// Ordered migration steps; the array index is the pre-migration
/// `user_version`. Append new steps — never reorder.
const MIGRATIONS: &[Migration] = &[
    m1_initial,
    m2_sessions,
    m3_prefs,
    m4_fsrs,
    m5_lessons,
    m6_indexes,
    m7_exclusions,
];

/// Run every migration whose step index is ahead of the current
/// `PRAGMA user_version`, bumping the version after each step. Idempotent:
/// running it twice on the same database is a no-op.
///
/// Each step runs inside its own transaction — a step that fails halfway
/// (e.g. after `ADD COLUMN` but before `DROP COLUMN`) rolls back whole, so
/// the retry does not trip over partially applied statements. A database
/// from a *newer* build (`user_version` ahead of every known step) is
/// refused with [`StorageError::FutureVersion`] instead of silently
/// misreading columns this build does not know.
pub(crate) fn migrate(conn: &mut Connection, path: &str) -> Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let current = current.max(0) as usize;
    if current > MIGRATIONS.len() {
        return Err(StorageError::FutureVersion {
            path: path.to_string(),
            found: current as i64,
            known: MIGRATIONS.len(),
        });
    }
    for (step, up) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.transaction()?;
        up(&tx).map_err(|source| StorageError::Migration {
            version: step as i64 + 1,
            source,
        })?;
        tx.pragma_update(None, "user_version", step as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}

/// v1 — initial schema per ARCHITECTURE.md §3, plus the `consecutive_correct`
/// column on `srs_state` (mastery gate, CONVENTIONS "content hash" +
/// DECISIONS adaptation row) and a `tags` column on `course_meta` (JSON
/// array of the course's tags).
fn m1_initial(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS course_meta (
           id           TEXT PRIMARY KEY,
           title        TEXT,
           version      INTEGER,
           content_hash TEXT,
           tags         TEXT
         );
         CREATE TABLE IF NOT EXISTS srs_state (
           exercise_key        TEXT PRIMARY KEY,
           course_id           TEXT NOT NULL,
           content_hash        TEXT NOT NULL,
           ease                REAL    NOT NULL DEFAULT 2.5,
           interval            REAL    NOT NULL DEFAULT 0,
           reps                INTEGER NOT NULL DEFAULT 0,
           lapses              INTEGER NOT NULL DEFAULT 0,
           due                 TEXT    NOT NULL,
           consecutive_correct INTEGER NOT NULL DEFAULT 0,
           introduced          INTEGER NOT NULL DEFAULT 0,
           FOREIGN KEY (course_id) REFERENCES course_meta(id)
         );
         CREATE TABLE IF NOT EXISTS attempts (
           id           TEXT PRIMARY KEY,
           exercise_key TEXT NOT NULL,
           ts          TEXT NOT NULL,
           answer      TEXT,
           correct     INTEGER,
           grade       REAL,
           rating      TEXT,
           hinted      INTEGER NOT NULL DEFAULT 0,
           seed        INTEGER
         );
         CREATE INDEX IF NOT EXISTS idx_attempts_exercise
           ON attempts(exercise_key, ts);",
    )
}

/// v2 — session records (M5.5): a `sessions` table plus the `session_id`
/// link on `attempts`. Pre-existing attempts keep `session_id = NULL`.
fn m2_sessions(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions (
           id         TEXT PRIMARY KEY,
           started_at TEXT NOT NULL,
           ended_at   TEXT,
           course_ids TEXT NOT NULL
         );
         ALTER TABLE attempts ADD COLUMN session_id TEXT
           REFERENCES sessions(id);
         CREATE INDEX IF NOT EXISTS idx_attempts_session
           ON attempts(session_id);",
    )
}

/// v3 — GUI settings persistence (M6b): a `prefs(key, value)` table. Each
/// `--db` instance keeps its own preferences (theme, scheduler knobs).
fn m3_prefs(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS prefs (
           key   TEXT PRIMARY KEY,
           value TEXT NOT NULL
         );",
    )
}

/// v4 — FSRS replaces SM-2 (DECISIONS "Adaptation"): `srs_state` gains the
/// FSRS memory columns (`stability` / `difficulty` / `stability_fast`,
/// `last_review`) and loses `ease`. Existing schedules are dropped — the
/// attempt log and session history survive (same semantics as `learn
/// reset`), so every exercise re-enters under FSRS defaults.
fn m4_fsrs(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "ALTER TABLE srs_state ADD COLUMN stability      REAL NOT NULL DEFAULT 0;
         ALTER TABLE srs_state ADD COLUMN difficulty     REAL NOT NULL DEFAULT 0;
         ALTER TABLE srs_state ADD COLUMN stability_fast REAL NOT NULL DEFAULT 0;
         ALTER TABLE srs_state ADD COLUMN last_review    TEXT;
         ALTER TABLE srs_state DROP COLUMN ease;
         DELETE FROM srs_state;",
    )
}

/// v5 — lessons (FORMAT.md §3): the `lesson_state` table tracking read
/// state per lesson. A lesson is unread while no row exists for its key
/// (`"<course_id>:<lesson_id>"`); `content_hash` records the lesson's
/// content at read time and only feeds the "updated since you read this"
/// badge — read state survives content edits.
fn m5_lessons(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS lesson_state (
           lesson_key   TEXT PRIMARY KEY,
           course_id    TEXT NOT NULL,
           content_hash TEXT NOT NULL,
           read_at      TEXT NOT NULL,
           FOREIGN KEY (course_id) REFERENCES course_meta(id)
         );
         CREATE INDEX IF NOT EXISTS idx_lesson_state_course
           ON lesson_state(course_id);",
    )
}

/// v6 — query indexes for the two hot access patterns that had none:
/// `srs_state` rows per course (`for_course` scans — the reset prune and
/// the engine's staleness pass) and `attempts` by timestamp (the activity
/// window in stats). Pure query plans: no data changes.
fn m6_indexes(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_srs_state_course
           ON srs_state(course_id);
         CREATE INDEX IF NOT EXISTS idx_attempts_ts
           ON attempts(ts);",
    )
}

/// v7 — excluded exercises: the `exercise_exclusion` table listing the
/// exercises the user dropped from the feed (the exercise page's Exclude
/// button — an exercise that looks wrong or broken). An exercise is
/// *excluded* while a row exists for its key; the row is independent of
/// `srs_state`, so an exclusion survives a never-introduced exercise and
/// `learn reset` (like lesson reads). Pure addition: no data changes.
fn m7_exclusions(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS exercise_exclusion (
           exercise_key TEXT PRIMARY KEY,
           course_id    TEXT NOT NULL,
           FOREIGN KEY (course_id) REFERENCES course_meta(id)
         );
         CREATE INDEX IF NOT EXISTS idx_exclusion_course
           ON exercise_exclusion(course_id);",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_is_idempotent_and_tracks_version() {
        let mut conn = open_in_memory().unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64);
        // Running again is a no-op.
        migrate(&mut conn, ":memory:").unwrap();
        let v2: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v2, v);
    }

    /// A database left at the v1 schema (pre-sessions, pre-prefs, pre-FSRS,
    /// pre-lessons) upgrades through every later step: the v1 SM-2 `ease`
    /// column is gone, the FSRS memory columns exist, and the v1 schedule
    /// rows were dropped by the FSRS migration — while `attempts` survive.
    #[test]
    fn v1_database_upgrades_through_every_step() {
        let dir = std::env::temp_dir().join(format!("learn_v1_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("old.db");
        {
            // Hand-build a v1-era database: initial schema + one SM-2 row.
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE course_meta (
                   id           TEXT PRIMARY KEY,
                   title        TEXT,
                   version      INTEGER,
                   content_hash TEXT,
                   tags         TEXT
                 );
                 CREATE TABLE srs_state (
                   exercise_key        TEXT PRIMARY KEY,
                   course_id           TEXT NOT NULL,
                   content_hash        TEXT NOT NULL,
                   ease                REAL    NOT NULL DEFAULT 2.5,
                   interval            REAL    NOT NULL DEFAULT 0,
                   reps                INTEGER NOT NULL DEFAULT 0,
                   lapses              INTEGER NOT NULL DEFAULT 0,
                   due                 TEXT    NOT NULL,
                   consecutive_correct INTEGER NOT NULL DEFAULT 0,
                   introduced          INTEGER NOT NULL DEFAULT 0,
                   FOREIGN KEY (course_id) REFERENCES course_meta(id)
                 );
                 CREATE TABLE attempts (
                   id           TEXT PRIMARY KEY,
                   exercise_key TEXT NOT NULL,
                   ts          TEXT NOT NULL,
                   answer      TEXT,
                   correct     INTEGER,
                   grade       REAL,
                   rating      TEXT,
                   hinted      INTEGER NOT NULL DEFAULT 0,
                   seed        INTEGER
                 );
                 CREATE INDEX idx_attempts_exercise ON attempts(exercise_key, ts);
                 INSERT INTO course_meta (id, title, version) VALUES ('c1', 'V1 era', 1);
                 INSERT INTO srs_state (exercise_key, course_id, content_hash, ease, due)
                   VALUES ('c1:e1', 'c1', 'abc', 2.5, '2026-01-01T00:00:00Z');
                 INSERT INTO attempts (id, exercise_key, ts, correct, rating)
                   VALUES ('a1', 'c1:e1', '2026-01-01T00:00:00Z', 1, 'Good');
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }

        // Opening through the public entry point runs the full chain.
        let conn = open(&db).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64, "every step applied");

        // The v1 schedule row was dropped by the FSRS migration (m4), the
        // FSRS columns exist, and the append-only attempt log survived.
        let srs_rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM srs_state", [], |r| r.get(0))
            .unwrap();
        assert_eq!(srs_rows, 0, "m4 cleared the SM-2 schedule");
        let has_stability: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('srs_state') WHERE name = 'stability'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_stability, 1, "FSRS columns present");
        let attempts: i64 = conn
            .query_row("SELECT COUNT(*) FROM attempts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(attempts, 1, "attempt history survives");

        // The v6 indexes exist.
        let idx: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_index_list('srs_state') WHERE name = 'idx_srs_state_course'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1);

        // Windows cannot delete files SQLite still holds open.
        drop(conn);
        crate::fs::remove_dir_all(&dir).unwrap();
    }

    /// A database from a *newer* build (unknown `user_version`) is refused
    /// with a clear error instead of being misread.
    #[test]
    fn future_database_is_refused() {
        let mut conn = open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", (MIGRATIONS.len() + 2) as i64)
            .unwrap();
        let err = migrate(&mut conn, "future.db").unwrap_err();
        match err {
            StorageError::FutureVersion { found, known, .. } => {
                assert_eq!(found, MIGRATIONS.len() as i64 + 2);
                assert_eq!(known, MIGRATIONS.len());
            }
            other => panic!("expected FutureVersion, got {other:?}"),
        }
    }

    /// Two connections on one file: the second sees the first's writes
    /// (and neither trips `SQLITE_BUSY` on a quick sequential write — the
    /// busy timeout covers overlapping ones).
    #[test]
    fn two_connections_on_one_file_see_each_other() {
        let dir = std::env::temp_dir().join(format!("learn_busy_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("shared.db");
        let a = open(&db).unwrap();
        let b = open(&db).unwrap();
        a.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);")
            .unwrap();
        let seen: i64 = b
            .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(seen, 1);
        // Windows cannot delete files SQLite still holds open.
        drop(a);
        drop(b);
        crate::fs::remove_dir_all(&dir).unwrap();
    }
}
