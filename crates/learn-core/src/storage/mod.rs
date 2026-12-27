//! Persistence — SQLite (rusqlite, bundled) behind repository traits, plus
//! JSON snapshot export/import and the backup bundle (Settings → Data).
//! See `docs/ARCHITECTURE.md` §3 for the schema.
//!
//! - [`db`] — connection open + `PRAGMA user_version` migrations.
//! - [`repo`] — repository traits (`SrsRepository`, `AttemptRepository`,
//!   `SessionRepository`, `CourseMetaRepository`, `LessonRepository`,
//!   `ExclusionRepository`, `PrefsRepository`) and their SQLite
//!   implementations.
//! - [`export`] — JSON snapshot writer (M5).
//! - [`import`] — snapshot reader + merge import (M6c).
//! - [`backup`] — database copies + the full-backup zip bundle.
//! - [`orphan`] — shared orphan-row pruning (engine startup, resets).

pub mod backup;
pub mod db;
pub mod export;
pub mod import;
pub mod orphan;
pub mod repo;

pub use backup::{
    BUNDLE_COURSES_DIR, BUNDLE_DB, BUNDLE_MANIFEST, BundleReport, RestoreReport, restore_bundle,
    restore_database, write_bundle, write_database_copy,
};
pub use db::{StorageError, open, open_in_memory};
pub use export::{
    CourseStats, DUE_WEEK_DAYS, Gathered, Snapshot, SnapshotCourse, build_snapshot, gather,
    write_json,
};
pub use import::{ImportReport, import_snapshot, read_json};
pub use orphan::{Pruned, prune_orphans};
pub use repo::{
    AttemptRepository, CourseMetaRepository, ExclusionRepository, LessonRepository,
    PrefsRepository, SessionRepository, SqliteAttempts, SqliteCourseMeta, SqliteExclusions,
    SqliteLessons, SqlitePrefs, SqliteSessions, SqliteSrs, SrsRepository, is_stale,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_in_memory_migrates() {
        let conn = open_in_memory().unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert!(version >= 1);
    }
}
