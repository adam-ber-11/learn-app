//! `learn stats` — per-course progress table (M5) + due horizon and recent
//! activity (M5.5).
//!
//! Pure snapshot building and the table read live in
//! [`learn_core::storage::export`] (`gather` / [`build_snapshot`](learn_core::storage::export::build_snapshot));
//! this module adds the path-resolution glue and the plain-ASCII table
//! formatting. All rendering goes through pure functions
//! ([`format_stats_table`], [`format_activity`]) so the output is
//! unit-testable without a DB.

use chrono::{DateTime, Utc};

use learn_core::config::Config;
use learn_core::loader;
use learn_core::model::progress::{Attempt, Session, format_pct};
use learn_core::storage::{Gathered, gather};
use learn_core::storage::export::CourseStats;

/// Window of the recent-activity summary.
pub const ACTIVITY_WINDOW_DAYS: i64 = 7;

/// Load courses from the configured directory and all progress rows from the
/// configured DB, then build a [`Snapshot`](learn_core::storage::export::Snapshot)
/// relative to `Utc::now()`.
///
/// Shared by `learn stats` and `crate::cli::export`.
pub fn gather_paths(paths: &Config) -> anyhow::Result<Gathered> {
    let courses = loader::load_dir(&paths.courses_dir)?;
    let conn = learn_core::storage::open(&paths.db)?;
    Ok(gather(&conn, &courses, Utc::now())?)
}

/// A `█`/`░` progress bar: `done` of `total`, in `width` cells.
///
/// `total == 0` renders all-empty (nothing to introduce yet).
fn progress_bar(done: usize, total: usize, width: usize) -> String {
    let filled = done.min(total) * width / total.max(1);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(width - filled))
}

/// The per-course stats table: header plus one aligned row per course.
///
/// Progress-bar columns show *introduced* items; `Mastered` counts the
/// mastery streak separately. `Due` = overdue/now, `Due 7d` = next week,
/// `Stab` = mean FSRS stability (days), `Lessons` = read/total lessons
/// (FORMAT.md §3).
pub fn format_stats_table(all: &[&CourseStats]) -> String {
    if all.is_empty() {
        return "no courses loaded — add one to the courses directory.".to_string();
    }
    let bar_width = 14;
    let name_width = all
        .iter()
        .map(|s| s.course_id.len())
        .max()
        .unwrap_or(4)
        .max(6);
    let header = format!(
        "{:<name_w$}  {:<bar_w$}  {:>10}  {:>8}  {:>3}  {:>6}  {:>4}  {:>9}  {:>8}  {:>8}",
        "COURSE",
        "PROGRESS",
        "INTRO",
        "MASTERED",
        "DUE",
        "DUE 7D",
        "STAB",
        "ACCURACY",
        "ATTMPTS",
        "LESSONS",
        name_w = name_width,
        bar_w = bar_width,
    );
    let mut out = header.clone();
    out.push('\n');
    out.push_str(&"-".repeat(header.chars().count()));
    out.push('\n');

    for s in all {
        let stab = match s.avg_stability {
            Some(v) => format!("{v:.1}"),
            None => "—".to_string(),
        };
        let accuracy = format_pct(s.accuracy);
        let bar = progress_bar(s.introduced, s.exercise_count, bar_width);
        let lessons = format!("{}/{}", s.lessons_read, s.lesson_count);
        out.push_str(&format!(
            "{:<name_w$}  {bar}  {:>6}/{:<3}  {:>8}  {:>3}  {:>6}  {:>4}  {:>9}  {:>8}  {:>8}\n",
            s.course_id,
            s.introduced,
            s.exercise_count,
            s.mastered,
            s.due_count,
            s.due_next_7d,
            stab,
            accuracy,
            s.attempts,
            lessons,
            name_w = name_width,
        ));
    }
    out.trim_end().to_string()
}

/// Recent-activity summary: attempts and accuracy inside the last
/// [`ACTIVITY_WINDOW_DAYS`] days, plus how many sessions were recorded.
///
/// `now` anchors the window (tests pass a fixed clock). Empty window ⇒ an
/// explicit "no activity" line.
pub fn format_activity(attempts: &[Attempt], sessions: &[Session], now: DateTime<Utc>) -> String {
    let since = now - chrono::Duration::days(ACTIVITY_WINDOW_DAYS);
    let recent: Vec<&Attempt> = attempts.iter().filter(|a| a.ts >= since).collect();
    let recent_sessions = sessions.iter().filter(|s| s.started_at >= since).count();

    if recent.is_empty() && recent_sessions == 0 {
        return format!("Last {ACTIVITY_WINDOW_DAYS} days: no activity.");
    }
    let correct = recent.iter().filter(|a| a.correct).count();
    let accuracy = format_pct(
        (!recent.is_empty()).then(|| correct as f64 / recent.len() as f64),
    );
    format!(
        "Last {ACTIVITY_WINDOW_DAYS} days: {} attempt(s) ({accuracy} correct), \
         {recent_sessions} session(s) recorded.",
        recent.len()
    )
}

/// `learn stats [--course ID] [--json]` — print the progress table.
pub fn run(paths: &Config, course: Option<&str>, json: bool) -> anyhow::Result<()> {
    let gathered = gather_paths(paths)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&gathered.snapshot)?);
        return Ok(());
    }

    let visible: Vec<&CourseStats> = gathered
        .snapshot
        .stats
        .iter()
        .filter(|s| course.is_none_or(|id| s.course_id == id))
        .collect();

    if visible.is_empty() {
        let id = course.unwrap_or("(none loaded)");
        println!("no stats for course `{id}` — nothing recorded yet.");
        return Ok(());
    }

    println!("Progress by course\n");
    println!("{}", format_stats_table(&visible));
    if visible.len() > 1 {
        let attempts: usize = visible.iter().map(|s| s.attempts).sum();
        println!(
            "\n{attempts} attempt(s) total across {} course(s).",
            visible.len()
        );
    }
    println!(
        "\n{}",
        format_activity(
            &gathered.attempts,
            &gathered.sessions,
            gathered.snapshot.exported_at
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(course: &str, total: usize, introduced: usize, mastered: usize) -> CourseStats {
        CourseStats {
            course_id: course.into(),
            exercise_count: total,
            introduced,
            mastered,
            due_count: 2,
            due_next_7d: 3,
            avg_stability: Some(4.8),
            attempts: 10,
            accuracy: Some(0.6),
            lesson_count: 3,
            lessons_read: 1,
        }
    }

    #[test]
    fn progress_bar_bounds() {
        assert_eq!(progress_bar(0, 10, 10), "[░░░░░░░░░░]");
        assert_eq!(progress_bar(10, 10, 10), "[██████████]");
        assert_eq!(progress_bar(5, 10, 10), "[█████░░░░░]");
        assert_eq!(progress_bar(7, 0, 4), "[░░░░]", "no exercises ⇒ empty bar");
        assert_eq!(progress_bar(99, 10, 4), "[████]", "clamped");
    }

    #[test]
    fn table_has_header_rows_and_dashes() {
        let a = stats("demo", 13, 8, 0);
        let b = stats("french", 3, 0, 0);
        let table = format_stats_table(&[&a, &b]);
        let lines: Vec<&str> = table.lines().collect();
        assert!(lines[0].starts_with("COURSE"), "{}", lines[0]);
        assert!(lines[1].starts_with("-----"));
        assert!(
            lines[2].contains("demo") && lines[2].contains("8/13"),
            "{}",
            lines[2]
        );
        assert!(lines[3].contains("french"), "{}", lines[3]);
        assert!(lines[2].contains("60%"), "{}", lines[2]);
        assert!(lines[2].contains("4.8"), "{}", lines[2]);
    }

    #[test]
    fn empty_table_suggests_adding_courses() {
        assert!(format_stats_table(&[]).contains("no courses loaded"));
    }

    #[test]
    fn activity_counts_recent_window_only() {
        let now = DateTime::parse_from_rfc3339("2026-12-19T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let attempt = |days_ago: i64, correct: bool| Attempt {
            id: format!("{days_ago}-{correct}"),
            exercise_key: "demo:e1".into(),
            session_id: None,
            ts: now - chrono::Duration::days(days_ago),
            answer: "{}".into(),
            correct,
            quality: 4.0,
            rating: learn_core::model::progress::Rating::Good,
            hinted: false,
            seed: 0,
        };
        let attempts = vec![attempt(1, true), attempt(2, false), attempt(30, true)];
        let line = format_activity(&attempts, &[], now);
        assert!(line.contains("2 attempt(s)"), "{line}");
        assert!(line.contains("50%"), "{line}");

        let quiet = format_activity(&[attempt(30, true)], &[], now);
        assert!(quiet.contains("no activity"), "{quiet}");
    }
}
