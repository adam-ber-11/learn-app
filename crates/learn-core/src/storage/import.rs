//! Import side of the JSON snapshot (M6c): read a snapshot back and merge
//! its `srs_state`, `lesson_state` and `exercise_exclusion` rows into the
//! database.
//!
//! Semantics (DECISIONS: **merge / upsert**): snapshot rows overwrite the
//! matching exercises/lessons; rows absent from the snapshot, and the whole
//! attempt/session history, stay untouched. `course_meta` rows are
//! upserted first so the foreign keys are satisfied even on a fresh
//! database.

use std::path::Path;

use rusqlite::Connection;

use crate::model::course::CourseMeta;
use crate::storage::export::Snapshot;
use crate::storage::repo::{
    CourseMetaRepository as _, ExclusionRepository as _, LessonRepository as _, SqliteCourseMeta,
    SqliteExclusions, SqliteLessons, SqliteSrs, SrsRepository as _,
};

use super::db::Result;

/// What one [`import_snapshot`] run wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportReport {
    /// `course_meta` rows upserted from the snapshot.
    pub courses: usize,
    /// `srs_state` rows upserted (existing keys overwritten).
    pub srs: usize,
    /// `lesson_state` (read) rows upserted.
    pub lessons: usize,
    /// `exercise_exclusion` rows upserted.
    pub excluded: usize,
}

/// Parse a snapshot JSON file written by [`write_json`](super::export::write_json).
pub fn read_json(path: &Path) -> Result<Snapshot> {
    let text = crate::fs::read_to_string(path).map_err(|source| super::db::StorageError::Read {
        path: path.display().to_string(),
        source,
    })?;
    serde_json::from_str(&text)
        .map_err(|e| super::db::StorageError::InvalidValue(format!("snapshot: {e}")))
}

/// Merge `snapshot` into `conn`: upsert its courses, then its `srs_state`
/// and `lesson_state` rows (merge semantics — see the module docs).
pub fn import_snapshot(conn: &Connection, snapshot: &Snapshot) -> Result<ImportReport> {
    let meta = SqliteCourseMeta::new(conn);
    let mut courses = 0;
    for course in &snapshot.courses {
        let hash = course_level_hash(&course.content_hashes, &course.lesson_hashes);
        meta.upsert(
            &CourseMeta {
                id: course.id.clone(),
                title: course.title.clone(),
                version: course.version,
                tags: course.tags.clone(),
            },
            &hash,
        )?;
        courses += 1;
    }

    let srs = SqliteSrs::new(conn);
    let mut rows = 0;
    for state in &snapshot.srs {
        srs.upsert(state)?;
        rows += 1;
    }

    let lessons = SqliteLessons::new(conn);
    let mut lesson_rows = 0;
    for state in &snapshot.lessons {
        lessons.upsert(state)?;
        lesson_rows += 1;
    }

    // Exclusions merge like everything else (upsert): a key absent from
    // the snapshot stays excluded locally. Keys without a `course:` split
    // are skipped — the row needs its course id for the foreign key.
    let exclusions = SqliteExclusions::new(conn);
    let mut excluded = 0;
    for key in &snapshot.excluded {
        if let Some((course_id, _)) = key.split_once(':') {
            exclusions.insert(key, course_id)?;
            excluded += 1;
        }
    }

    Ok(ImportReport {
        courses,
        srs: rows,
        lessons: lesson_rows,
        excluded,
    })
}

/// Course-level content hash — the shared recipe from [`crate::hash`]
/// (sorted by id, SHA-256 over the joined per-item hashes), so the engine
/// and the import compute the same value for the same content. Exercise
/// and lesson ids are disjoint within a course, so their hash maps simply
/// join (FORMAT.md §7).
fn course_level_hash(
    content_hashes: &std::collections::BTreeMap<String, String>,
    lesson_hashes: &std::collections::BTreeMap<String, String>,
) -> String {
    crate::hash::course_hash(
        content_hashes
            .iter()
            .map(|(id, hash)| (id.clone(), hash.clone()))
            .chain(
                lesson_hashes
                    .iter()
                    .map(|(id, hash)| (id.clone(), hash.clone())),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::progress::SrsState;
    use crate::storage::db::open_in_memory;
    use chrono::DateTime;

    fn snapshot() -> Snapshot {
        let json = r#"{
          "exported_at": "2026-12-19T00:00:00Z",
          "courses": [{
            "id": "demo", "title": "Demo", "version": 1, "tags": [],
            "content_hashes": {"e1": "aaa", "e2": "bbb"}
          }],
          "srs": [{
            "exercise_key": "demo:e1", "course_id": "demo", "content_hash": "aaa",
            "stability": 4.2, "difficulty": 5.1, "stability_fast": 3.8,
            "last_review": "2026-12-17T00:00:00Z",
            "interval_days": 3.0, "reps": 2, "lapses": 0,
            "due": "2026-12-20T00:00:00Z", "consecutive_correct": 2, "introduced": true
          }],
          "stats": []
        }"#;
        serde_json::from_str(json).expect("snapshot json")
    }

    #[test]
    fn import_writes_courses_and_srs_rows() {
        let conn = open_in_memory().unwrap();
        let report = import_snapshot(&conn, &snapshot()).unwrap();
        assert_eq!(report.courses, 1);
        assert_eq!(report.srs, 1);

        let srs = SqliteSrs::new(&conn);
        let state = srs.get("demo:e1").unwrap().expect("row");
        assert_eq!(state.interval_days, 3.0);
        assert!(state.introduced);
        let (meta, _) = SqliteCourseMeta::new(&conn)
            .get("demo")
            .unwrap()
            .expect("meta");
        assert_eq!(meta.title, "Demo");
    }

    #[test]
    fn import_merge_keeps_existing_rows_and_history() {
        let conn = open_in_memory().unwrap();
        // A pre-existing row for a *different* exercise must survive.
        let srs = SqliteSrs::new(&conn);
        let other = SrsState {
            exercise_key: "demo:e9".into(),
            course_id: "demo".into(),
            content_hash: "zzz".into(),
            stability: 2.3,
            difficulty: 5.0,
            stability_fast: 2.3,
            last_review: None,
            interval_days: 6.0,
            reps: 1,
            lapses: 0,
            due: DateTime::UNIX_EPOCH,
            consecutive_correct: 1,
            introduced: true,
        };
        SqliteCourseMeta::new(&conn)
            .upsert(
                &CourseMeta {
                    id: "demo".into(),
                    title: "Demo".into(),
                    version: 1,
                    tags: vec![],
                },
                "old",
            )
            .unwrap();
        srs.upsert(&other).unwrap();

        import_snapshot(&conn, &snapshot()).unwrap();
        let all = srs.all().unwrap();
        assert_eq!(
            all.len(),
            2,
            "snapshot row merged alongside the existing one"
        );
        assert!(all.iter().any(|s| s.exercise_key == "demo:e9"), "untouched");

        // Re-importing the same snapshot is idempotent.
        import_snapshot(&conn, &snapshot()).unwrap();
        assert_eq!(SqliteSrs::new(&conn).all().unwrap().len(), 2);
    }

    #[test]
    fn read_json_rejects_garbage() {
        let dir = std::env::temp_dir().join(format!("learn_import_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.json");
        crate::fs::write(&path, "{ not json").unwrap();
        assert!(read_json(&path).is_err());
        crate::fs::remove_dir_all(&dir).unwrap();
    }

    /// Snapshot import carries `lesson_state` rows and per-lesson hashes:
    /// read lessons merge in, and a snapshot without them (the pre-lessons
    /// shape) imports cleanly.
    #[test]
    fn import_writes_lesson_read_rows() {
        let conn = open_in_memory().unwrap();
        let json = r#"{
          "exported_at": "2026-12-19T00:00:00Z",
          "courses": [{
            "id": "demo", "title": "Demo", "version": 1, "tags": [],
            "content_hashes": {"e1": "aaa"},
            "lesson_hashes": {"l1": "lll"}
          }],
          "srs": [],
          "lessons": [{
            "lesson_key": "demo:l1", "course_id": "demo",
            "content_hash": "lll",
            "read_at": "2026-12-18T00:00:00Z"
          }],
          "stats": []
        }"#;
        let snapshot: Snapshot = serde_json::from_str(json).unwrap();
        let report = import_snapshot(&conn, &snapshot).unwrap();
        assert_eq!(report.lessons, 1);

        let lessons = SqliteLessons::new(&conn);
        let row = lessons.get("demo:l1").unwrap().expect("read row");
        assert_eq!(row.content_hash, "lll");

        // Re-import is idempotent (merge semantics: one row).
        import_snapshot(&conn, &snapshot).unwrap();
        assert_eq!(lessons.all().unwrap().len(), 1);

        // A pre-lessons snapshot (no `lesson_hashes` / `lessons` keys)
        // still imports — the fields default to empty.
        let old: Snapshot = serde_json::from_str(
            r#"{
              "exported_at": "2026-12-19T00:00:00Z",
              "courses": [{
                "id": "old", "title": "Old", "version": 1, "tags": [],
                "content_hashes": {"e1": "aaa"}
              }],
              "srs": [],
              "stats": []
            }"#,
        )
        .unwrap();
        let conn2 = open_in_memory().unwrap();
        let report = import_snapshot(&conn2, &old).unwrap();
        assert_eq!(report.lessons, 0);
        assert!(SqliteLessons::new(&conn2).all().unwrap().is_empty());
    }

    /// Snapshot import carries `exercise_exclusion` rows: excluded
    /// exercises merge in, and a snapshot without them (the pre-exclusion
    /// shape) imports cleanly.
    #[test]
    fn import_writes_exclusion_rows() {
        let conn = open_in_memory().unwrap();
        let json = r#"{
          "exported_at": "2026-12-19T00:00:00Z",
          "courses": [{
            "id": "demo", "title": "Demo", "version": 1, "tags": [],
            "content_hashes": {"e1": "aaa"}
          }],
          "srs": [],
          "excluded": ["demo:e1"],
          "stats": []
        }"#;
        let snapshot: Snapshot = serde_json::from_str(json).unwrap();
        let report = import_snapshot(&conn, &snapshot).unwrap();
        assert_eq!(report.excluded, 1);
        assert!(SqliteExclusions::new(&conn).contains("demo:e1").unwrap());

        // Re-import is idempotent (merge semantics: one row).
        import_snapshot(&conn, &snapshot).unwrap();
        assert_eq!(SqliteExclusions::new(&conn).all_keys().unwrap().len(), 1);

        // A pre-exclusion snapshot (no `excluded` key) still imports.
        let old: Snapshot = serde_json::from_str(
            r#"{
              "exported_at": "2026-12-19T00:00:00Z",
              "courses": [{
                "id": "old", "title": "Old", "version": 1, "tags": [],
                "content_hashes": {"e1": "aaa"}
              }],
              "srs": [],
              "stats": []
            }"#,
        )
        .unwrap();
        let conn2 = open_in_memory().unwrap();
        let report = import_snapshot(&conn2, &old).unwrap();
        assert_eq!(report.excluded, 0);
        assert!(SqliteExclusions::new(&conn2).all_keys().unwrap().is_empty());
    }
}
