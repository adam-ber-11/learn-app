//! `learn reset` — wipe schedules (`srs_state` rows), keep the append-only
//! attempt log so stats and history survive (M5.5 decision). Lesson reads
//! survive too: reading is a user fact, not a schedule.
//!
//! Also prunes *orphaned* rows: schedules and read rows for exercises /
//! lessons that no longer exist in the course files (they can never be
//! served/read again).
//!
//! Confirmation prompt unless `--yes`; the prompt reads stdin, so piped runs
//! must pass `--yes` (or `q` to bail).

use std::io::{BufRead, Write};

use anyhow::{Result, bail};

use learn_core::config::Config;
use learn_core::loader;
use learn_core::storage::{
    ExclusionRepository as _, LessonRepository as _, SqliteExclusions, SqliteLessons, SqliteSrs,
    SrsRepository as _,
};

/// `learn reset [--course ID | --all] [--yes]`.
pub fn run(paths: &Config, course: Option<&str>, all: bool, yes: bool) -> Result<()> {
    match (course, all) {
        (Some(_), true) => bail!("pass either --course or --all, not both"),
        (None, false) => bail!("nothing to reset — pass --course ID or --all"),
        _ => {}
    }

    let courses = loader::load_dir(&paths.courses_dir)?;

    // Scope: which courses are in play.
    let scope: Vec<&str> = if all {
        courses.iter().map(|c| c.meta.id.as_str()).collect()
    } else {
        let id = course.expect("checked above");
        if !courses.iter().any(|c| c.meta.id == id) {
            let known: Vec<&str> = courses.iter().map(|c| c.meta.id.as_str()).collect();
            bail!("unknown course `{id}` (available: {})", known.join(", "));
        }
        vec![id]
    };

    if !yes {
        let label = if all { "EVERY course" } else { scope[0] };
        print!(
            "Reset the schedule of {label}? Attempts, session history and \
             lesson reads stay. [y/N] "
        );
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        if !line.trim().eq_ignore_ascii_case("y") && !line.trim().eq_ignore_ascii_case("yes") {
            println!("kept.");
            return Ok(());
        }
    }

    let conn = learn_core::storage::open(&paths.db)?;
    let srs = SqliteSrs::new(&conn);

    let mut deleted = 0usize;
    for id in &scope {
        deleted += srs.delete_for_course(id)?;
    }
    println!(
        "reset {deleted} schedule row(s) in {} course(s).",
        scope.len()
    );

    // Prune rows whose exercise/lesson vanished from its course file.
    let mut pruned = 0usize;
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
            pruned += 1;
        }
    }
    let lessons = SqliteLessons::new(&conn);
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
            pruned += 1;
        }
    }
    // Exclusions prune like the rest — but only *orphans*: a reset keeps
    // the exclusions themselves (like lesson reads, a user fact, not a
    // schedule).
    let exclusions = SqliteExclusions::new(&conn);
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
            pruned += 1;
        }
    }
    if pruned > 0 {
        println!("pruned {pruned} orphaned row(s) (exercise/lesson no longer in the course file).");
    }

    Ok(())
}
