//! `learn sessions` — browse and manage recorded play sessions (M5.5).
//!
//! Every `learn session` run records a `sessions` row (start/end times,
//! courses covered); attempts are stamped with the session id. This command
//! lists them with per-session stats and removes them (`delete`, optionally
//! `--purge` for the attempts too).
//!
//! Rendering is pure: [`format_session_table`] takes plain data, so the
//! output is unit-testable without a DB.

use anyhow::{Result, bail};

use crate::cli::SessionsCommand;
use learn_core::analytics::SessionRow;
use learn_core::config::Config;
use learn_core::model::progress::{Session, format_duration, format_pct};
use learn_core::storage::{
    AttemptRepository as _, SessionRepository as _, SqliteAttempts, SqliteSessions,
};

/// Short display id: the first 8 *characters* (never byte-slices, so a
/// non-ASCII id could not panic).
fn short_id_of(id: &str) -> String {
    id.chars().take(8).collect()
}

/// One aligned line of the sessions table (no header).
pub fn format_session_row(row: &SessionRow) -> String {
    let s = &row.session;
    let duration = match s.ended_at {
        Some(end) => format_duration((end - s.started_at).num_seconds()),
        None => "open".to_string(),
    };
    let accuracy = format_pct(row.accuracy());
    let started = s.started_at.format("%Y-%m-%d %H:%M");
    let short_id = short_id_of(&s.id);
    format!(
        "{started}  {duration:>7}  {courses:<24} {attempts:>8}  {correct:>7}  {accuracy:>7}  {short_id}",
        courses = s.course_ids.join(","),
        attempts = row.attempts,
        correct = row.correct,
    )
}

/// The full sessions table: header row plus one line per session, newest
/// first (the repository already orders them). Empty input ⇒ hint line.
pub fn format_session_table(rows: &[SessionRow]) -> String {
    if rows.is_empty() {
        return "no sessions recorded yet — run `learn session` first.".to_string();
    }
    let mut out = String::from(
        "STARTED             DURATION  COURSES                    ATTEMPTS  CORRECT  ACCURACY  ID\n",
    );
    for row in rows {
        out.push_str(&format_session_row(row));
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// `learn sessions` — list recorded sessions with per-session stats.
pub fn run(paths: &Config, command: SessionsCommand) -> Result<()> {
    let conn = learn_core::storage::open(&paths.db)?;
    let sessions = SqliteSessions::new(&conn);
    let attempts = SqliteAttempts::new(&conn);

    match command {
        SessionsCommand::List => {
            let counts = attempts.counts_by_session()?;
            let rows: Vec<SessionRow> = sessions
                .all()?
                .into_iter()
                .map(|session| SessionRow::new(session, &counts))
                .collect();
            println!("{}", format_session_table(&rows));
            Ok(())
        }
        SessionsCommand::Delete { id, purge } => {
            // Exact id first, else a unique id prefix.
            let all = sessions.all()?;
            let matches: Vec<&Session> = all
                .iter()
                .filter(|s| s.id == id || s.id.starts_with(id.as_str()))
                .collect();
            let session = match matches.len() {
                0 => bail!("no session matching `{id}` — see `learn sessions`"),
                1 => matches[0].clone(),
                _ => bail!(
                    "`{id}` matches {} sessions — use a longer id prefix",
                    matches.len()
                ),
            };
            if purge {
                sessions.delete_purge(&session.id)?;
                println!(
                    "deleted session {} ({}) with its attempts.",
                    short_id_of(&session.id),
                    session.started_at.format("%Y-%m-%d %H:%M")
                );
            } else {
                sessions.delete(&session.id)?;
                println!(
                    "deleted session {} — its attempts stay in the stats.",
                    short_id_of(&session.id)
                );
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};

    fn at(day: u32, hour: u32, min: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, hour, min, 0).unwrap()
    }

    fn row(started: chrono::DateTime<Utc>, ended: Option<chrono::DateTime<Utc>>) -> SessionRow {
        SessionRow {
            session: Session {
                id: "abcdef01-2345-6789-abcd-ef0123456789".into(),
                started_at: started,
                ended_at: ended,
                course_ids: vec!["demo".into(), "french".into()],
            },
            attempts: 10,
            correct: 7,
        }
    }

    #[test]
    fn duration_formatting_steps() {
        assert_eq!(format_duration(45), "45s");
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(-5), "0s");
        assert_eq!(format_duration(192), "3m 12s");
        assert_eq!(format_duration(3600 + 60), "1h 01m");
    }

    #[test]
    fn table_header_and_rows_line_up() {
        let rows = vec![row(at(19, 14, 3), Some(at(19, 14, 6)))];
        let table = format_session_table(&rows);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 2, "header + one row");
        assert!(lines[0].contains("STARTED") && lines[0].contains("ACCURACY"));
        let line = lines[1];
        assert!(line.contains("2026-12-19 14:03"), "{line}");
        assert!(line.contains("3m 00s"), "{line}");
        assert!(line.contains("demo,french"), "{line}");
        assert!(line.contains("70%"), "{line}");
        assert!(line.contains("abcdef01"), "short id shown");
    }

    #[test]
    fn empty_table_suggests_running_a_session() {
        let table = format_session_table(&[]);
        assert!(table.contains("learn session"), "{table}");
    }

    #[test]
    fn open_sessions_show_no_duration() {
        let rows = vec![row(at(19, 14, 3), None)];
        assert!(format_session_table(&rows).contains("open"));
    }
}
