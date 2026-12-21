//! `learn lessons` / `learn lesson` — the CLI surface of the lesson model
//! (FORMAT.md §3): list a course's lessons with their read state, print one
//! lesson's Markdown body, and mark lessons read/unread.
//!
//! Reading happens in the GUI (the Read tab's reader); the CLI exposes
//! the same data for scripting and quick marking. Read state lives in the
//! `lesson_state` table — unread lessons simply have no row.

use anyhow::{Context as _, Result, bail};
use serde::Serialize;

use learn_core::config::Config;
use learn_core::engine::session::Engine;
use learn_core::loader;
use learn_core::storage::{LessonRepository as _, SqliteLessons};

/// One lesson as rendered by `learn lessons [--json]`.
#[derive(Debug, Serialize)]
struct LessonEntry {
    course_id: String,
    lesson_id: String,
    title: String,
    /// Whether the lesson carries a `lesson_state` row.
    read: bool,
    /// RFC 3339 read timestamp, `None` while unread.
    read_at: Option<String>,
}

/// The read rows of the database, keyed `<course>:<lesson>` for lookups.
fn read_rows(conn: &rusqlite::Connection) -> Result<Vec<LearnedRow>> {
    let rows = SqliteLessons::new(conn).all()?;
    Ok(rows
        .into_iter()
        .map(|s| LearnedRow {
            course_id: s.course_id,
            lesson_id: s
                .lesson_key
                .split_once(':')
                .map(|(_, l)| l.to_string())
                .unwrap_or_default(),
            read_at: s.read_at.to_rfc3339(),
        })
        .collect())
}

struct LearnedRow {
    course_id: String,
    lesson_id: String,
    read_at: String,
}

/// `learn lessons [--course ID] [--json]` — the lesson list with read
/// state: one row per lesson, unread lessons last within their course.
pub fn list(paths: &Config, course_filter: Option<&str>, json: bool) -> Result<()> {
    let courses = loader::load_dir(&paths.courses_dir)?;
    let conn = learn_core::storage::open(&paths.db)?;
    let reads = read_rows(&conn)?;

    let entries: Vec<LessonEntry> = courses
        .iter()
        .filter(|c| course_filter.is_none_or(|id| c.meta.id == id))
        .flat_map(|c| {
            c.lessons.iter().map(|l| LessonEntry {
                course_id: c.meta.id.clone(),
                lesson_id: l.id.clone(),
                title: l.title.clone(),
                read: reads
                    .iter()
                    .any(|r| r.course_id == c.meta.id && r.lesson_id == l.id),
                read_at: reads
                    .iter()
                    .find(|r| r.course_id == c.meta.id && r.lesson_id == l.id)
                    .map(|r| r.read_at.clone()),
            })
        })
        .collect();

    if let Some(id) = course_filter {
        let known: Vec<&str> = courses.iter().map(|c| c.meta.id.as_str()).collect();
        if !known.contains(&id) {
            bail!("unknown course `{id}` (available: {})", known.join(", "));
        }
        if entries.is_empty() && json {
            println!("[]");
            return Ok(());
        }
        if entries.is_empty() {
            println!("course `{id}` has no lessons.");
            return Ok(());
        }
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&entries)?);
        return Ok(());
    }

    if entries.is_empty() {
        println!("no lessons loaded — course files carry none.");
        return Ok(());
    }

    let id_width = entries
        .iter()
        .map(|e| e.lesson_id.len())
        .max()
        .unwrap_or(6)
        .max(6);
    let course_width = entries
        .iter()
        .map(|e| e.course_id.len())
        .max()
        .unwrap_or(6)
        .max(6);
    println!(
        "{:<course_w$}  {:<id_w$}  {:<width$}  STATE",
        "COURSE",
        "LESSON",
        "TITLE",
        width = entries.iter().map(|e| e.title.len()).max().unwrap_or(5),
        course_w = course_width,
        id_w = id_width,
    );
    for e in &entries {
        let state = match &e.read_at {
            Some(ts) => format!("read {ts}"),
            None => "unread".to_string(),
        };
        println!(
            "{:<course_w$}  {:<id_w$}  {:<width$}  {state}",
            e.course_id,
            e.lesson_id,
            e.title,
            width = entries.iter().map(|x| x.title.len()).max().unwrap_or(5),
            course_w = course_width,
            id_w = id_width,
        );
    }
    let unread = entries.iter().filter(|e| !e.read).count();
    println!("\n{} lesson(s), {unread} unread.", entries.len());
    Ok(())
}

/// `learn lesson <COURSE> <LESSON> [--mark-read | --mark-unread]` — print
/// the lesson's title + Markdown body, and act on its read state. The
/// marking goes through the [`Engine`] (the same API the GUI drives), so
/// `lesson_state` records the current content hash and the app clock.
pub fn show(
    paths: &Config,
    course_id: &str,
    lesson_id: &str,
    mark_read: bool,
    mark_unread: bool,
) -> Result<()> {
    if mark_read && mark_unread {
        bail!("pass either --mark-read or --mark-unread, not both");
    }
    let courses = loader::load_dir(&paths.courses_dir)?;
    let course = courses
        .iter()
        .find(|c| c.meta.id == course_id)
        .with_context(|| {
            format!("unknown course `{course_id}` (available: {})", {
                let ids: Vec<&str> = courses.iter().map(|c| c.meta.id.as_str()).collect();
                if ids.is_empty() {
                    "<none>".to_string()
                } else {
                    ids.join(", ")
                }
            })
        })?;
    let lesson = course
        .lesson(lesson_id)
        .with_context(|| format!("lesson `{course_id}:{lesson_id}` not found"))?;
    // Owned snapshot of what we print — `courses` moves into the engine
    // below when marking.
    let course_title = course.meta.title.clone();
    let lesson_title = lesson.title.clone();
    let tags = lesson.tags.clone();
    let body = lesson.body.clone();

    if mark_read || mark_unread {
        let mut engine =
            Engine::new(courses, Some(&paths.db)).context("opening the lesson database")?;
        if mark_read {
            engine.mark_read(course_id, lesson_id)?;
        } else {
            engine.mark_unread(course_id, lesson_id)?;
        }
    }

    println!("{course_title} — {lesson_title}");
    if !tags.is_empty() {
        println!("tags: {}", tags.join(", "));
    }
    println!();
    println!("{body}");
    Ok(())
}
