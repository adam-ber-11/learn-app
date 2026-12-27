//! Orphan-row pruning — one write path shared by every "clean up rows the
//! course files no longer explain" caller.
//!
//! An *orphan* is a `srs_state`, `lesson_state` or `exercise_exclusion`
//! row whose `<course_id>` (or the exercise/lesson id inside it) is absent
//! from the loaded course files: the exercise was deleted, renamed by a
//! merge, or its whole course file went away. Attempts and session history
//! never orphan (the log is append-only), so pruning only drops
//! schedule/read/exclusion state.
//!
//! Callers: [`Engine::new`](crate::engine::Engine::new) (startup),
//! `learn reset` (scoped), and the GUI's Settings reset / course removal.
//! Because the check runs against the *loaded* courses, every caller must
//! pass the full course set of the database — the CLI and the GUI both
//! load the whole courses dir, so an unloaded course reads as "gone".

use rusqlite::Connection;

use crate::model::course::Course;

use super::db::Result;
use super::repo::{
    ExclusionRepository as _, LessonRepository as _, SqliteExclusions, SqliteLessons, SqliteSrs,
    SrsRepository as _,
};

/// How many rows [`prune_orphans`] deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pruned {
    /// `srs_state` rows dropped (exercise no longer in its course file).
    pub srs: usize,
    /// `lesson_state` rows dropped (lesson no longer in its course file).
    pub lessons: usize,
    /// `exercise_exclusion` rows dropped (exercise no longer in its course
    /// file).
    pub exclusions: usize,
}

/// Delete every `srs_state` / `lesson_state` / `exercise_exclusion` row
/// whose course, exercise or lesson is missing from `courses`. Idempotent:
/// a second run prunes nothing. Attempt history and session records are
/// untouched.
pub fn prune_orphans(courses: &[Course], conn: &Connection) -> Result<Pruned> {
    let mut out = Pruned::default();

    let srs = SqliteSrs::new(conn);
    for state in srs.all()? {
        let Some((course_id, ex_id)) = state.exercise_key.split_once(':') else {
            continue;
        };
        let exists = courses
            .iter()
            .find(|c| c.meta.id == course_id)
            .and_then(|c| c.exercise(ex_id))
            .is_some();
        if !exists && srs.delete(&state.exercise_key)? {
            out.srs += 1;
        }
    }

    let lessons = SqliteLessons::new(conn);
    for state in lessons.all()? {
        let Some((course_id, lesson_id)) = state.lesson_key.split_once(':') else {
            continue;
        };
        let exists = courses
            .iter()
            .find(|c| c.meta.id == course_id)
            .and_then(|c| c.lesson(lesson_id))
            .is_some();
        if !exists && lessons.delete(&state.lesson_key)? {
            out.lessons += 1;
        }
    }

    let exclusions = SqliteExclusions::new(conn);
    for key in exclusions.all_keys()? {
        let Some((course_id, ex_id)) = key.split_once(':') else {
            continue;
        };
        let exists = courses
            .iter()
            .find(|c| c.meta.id == course_id)
            .and_then(|c| c.exercise(ex_id))
            .is_some();
        if !exists && exclusions.delete(&key)? {
            out.exclusions += 1;
        }
    }

    Ok(out)
}

/// Total deleted rows — convenience for `println!`-style summaries.
impl Pruned {
    /// `srs + lessons + exclusions`.
    pub fn total(&self) -> usize {
        self.srs + self.lessons + self.exclusions
    }
}
