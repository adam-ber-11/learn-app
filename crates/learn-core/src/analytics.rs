//! Progress analytics (M6c) — pure derivations over the append-only
//! [`Attempt`] log and the [`SrsState`] rows, for the GUI dashboard.
//!
//! Everything here is UI-agnostic and clock-parameterised (like
//! [`scheduler::review`](crate::engine::scheduler::review)): callers pass
//! `now`, so tests fix the clock. Dates bucket in the caller-supplied
//! **local offset** (attempt timestamps are stored UTC; a user studying at
//! 11pm local must not have their streak flip at 4pm because UTC says
//! tomorrow) — the GUI passes the machine's current offset, tests pass UTC.

use std::collections::BTreeSet;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};

use crate::model::progress::{Attempt, Session, SrsState};

/// One recorded session joined with its attempt stats — the row shape both
/// `learn sessions` and the GUI History screen render. Built from the
/// sessions repository plus [`counts_by_session`](crate::storage::AttemptRepository::counts_by_session).
#[derive(Debug, Clone)]
pub struct SessionRow {
    /// The recorded session.
    pub session: Session,
    /// Attempts stamped with this session's id.
    pub attempts: usize,
    /// Of those, how many the grader marked correct.
    pub correct: usize,
}

impl SessionRow {
    /// Join a session with its counts (a missing entry means zero attempts —
    /// e.g. an empty session whose record somehow survived).
    pub fn new(
        session: Session,
        counts: &std::collections::HashMap<String, (usize, usize)>,
    ) -> Self {
        let (attempts, correct) = counts.get(&session.id).copied().unwrap_or((0, 0));
        Self {
            session,
            attempts,
            correct,
        }
    }

    /// `correct / attempts`; `None` when the session logged no attempts.
    pub fn accuracy(&self) -> Option<f64> {
        (self.attempts > 0).then_some(self.correct as f64 / self.attempts as f64)
    }
}

/// One day of the activity heatmap: how much was attempted, and how much
/// of it was correct.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayActivity {
    /// The calendar day (at the caller's local offset).
    pub date: NaiveDate,
    /// Attempts logged that day.
    pub attempts: usize,
    /// Of those, how many the grader marked correct.
    pub correct: usize,
}

/// Bucket `attempts` into the last `days` calendar days, oldest first —
/// the last entry is always `now`'s day. Days without attempts are
/// zero-filled so the grid is dense (heatmap-ready). Days are the
/// *local* calendar days at `offset`.
pub fn activity_grid(
    attempts: &[Attempt],
    now: DateTime<Utc>,
    offset: FixedOffset,
    days: usize,
) -> Vec<DayActivity> {
    let today = now.with_timezone(&offset).date_naive();
    let mut by_day: std::collections::BTreeMap<NaiveDate, (usize, usize)> = Default::default();
    for a in attempts {
        let entry = by_day
            .entry(a.ts.with_timezone(&offset).date_naive())
            .or_default();
        entry.0 += 1;
        if a.correct {
            entry.1 += 1;
        }
    }
    (0..days)
        .rev()
        .map(|back| {
            let date = today - chrono::Duration::days(back as i64);
            let (attempts, correct) = by_day.get(&date).copied().unwrap_or((0, 0));
            DayActivity {
                date,
                attempts,
                correct,
            }
        })
        .collect()
}

/// Study streaks over the attempt log: consecutive days with ≥ 1 attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Streaks {
    /// The run touching today (or, if today is still empty, yesterday) —
    /// 0 when the last activity is older.
    pub current: u32,
    /// The longest run of consecutive active days, ever.
    pub longest: u32,
}

/// Current + longest streaks. A day counts when it has at least one
/// attempt; "current" follows the GitHub convention (today or yesterday).
/// Days are the *local* calendar days at `offset`.
pub fn streaks(attempts: &[Attempt], now: DateTime<Utc>, offset: FixedOffset) -> Streaks {
    let days: BTreeSet<NaiveDate> = attempts
        .iter()
        .map(|a| a.ts.with_timezone(&offset).date_naive())
        .collect();
    if days.is_empty() {
        return Streaks {
            current: 0,
            longest: 0,
        };
    }

    // Longest: walk the sorted dates, counting consecutive runs.
    let mut longest = 0u32;
    let mut run = 0u32;
    let mut prev: Option<NaiveDate> = None;
    for &date in &days {
        run = match prev {
            Some(p) if p.succ_opt() == Some(date) => run + 1,
            _ => 1,
        };
        longest = longest.max(run);
        prev = Some(date);
    }

    // Current: the run containing today, else the run containing yesterday
    // (today may simply not have started yet).
    let today = now.with_timezone(&offset).date_naive();
    let anchor = if days.contains(&today) {
        Some(today)
    } else {
        days.contains(&(today - chrono::Duration::days(1)))
            .then_some(today - chrono::Duration::days(1))
    };
    let current = match anchor {
        Some(start) => {
            let mut count = 0u32;
            let mut cursor = start;
            while days.contains(&cursor) {
                count += 1;
                match cursor.pred_opt() {
                    Some(prev) => cursor = prev,
                    None => break,
                }
            }
            count
        }
        None => 0,
    };

    Streaks { current, longest }
}

/// Upcoming review load: introduced exercises whose `due` falls in the
/// window, bucketed per calendar day (at the caller's local offset).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DueForecast {
    /// Introduced exercises due *before* today (the overdue backlog).
    pub overdue: usize,
    /// `(date, due-count)` for each day of the window, starting today —
    /// includes exercises due later today. Days without reviews are
    /// included with count 0 (chart-ready).
    pub days: Vec<(NaiveDate, usize)>,
}

/// Bucket introduced `states` by due date over the next `days` days.
pub fn due_forecast(
    states: &[SrsState],
    now: DateTime<Utc>,
    offset: FixedOffset,
    days: usize,
) -> DueForecast {
    let today = now.with_timezone(&offset).date_naive();
    let introduced: Vec<&SrsState> = states.iter().filter(|s| s.introduced).collect();

    let overdue = introduced
        .iter()
        .filter(|s| s.due.with_timezone(&offset).date_naive() < today)
        .count();

    let mut counts: std::collections::BTreeMap<NaiveDate, usize> = (0..days)
        .map(|i| (today + chrono::Duration::days(i as i64), 0))
        .collect();
    for s in introduced {
        // Due today or later (overdue handled above); bucket by date.
        if let Some(slot) = counts.get_mut(&s.due.with_timezone(&offset).date_naive()) {
            *slot += 1;
        }
    }

    DueForecast {
        overdue,
        days: counts.into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::progress::Rating;

    /// UTC offset — the tests fix the clock at noon UTC, so local days
    /// equal UTC days and the expectations stay readable.
    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    fn at(day: u32) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T12:00:00Z"))
            .unwrap()
            .with_timezone(&Utc)
    }

    fn attempt(day: u32, correct: bool) -> Attempt {
        Attempt {
            id: format!("{day}-{correct}"),
            exercise_key: "demo:e1".into(),
            session_id: None,
            ts: at(day),
            answer: "{}".into(),
            correct,
            quality: 4.0,
            rating: Rating::Good,
            hinted: false,
            seed: 0,
        }
    }

    fn state(key: &str, due: DateTime<Utc>, introduced: bool) -> SrsState {
        SrsState {
            exercise_key: key.into(),
            course_id: "demo".into(),
            content_hash: "h".into(),
            stability: 4.0,
            difficulty: 5.0,
            stability_fast: 4.0,
            last_review: None,
            interval_days: 1.0,
            reps: 1,
            lapses: 0,
            due,
            consecutive_correct: 0,
            introduced,
        }
    }

    #[test]
    fn grid_is_dense_oldest_first_and_counts_correct() {
        let now = at(10);
        let attempts = vec![
            attempt(8, true),
            attempt(8, false),
            attempt(10, true),
            attempt(1, true),
        ];
        let grid = activity_grid(&attempts, now, utc(), 10);
        assert_eq!(grid.len(), 10);
        assert_eq!(grid[0].date, at(1).date_naive(), "oldest first");
        assert_eq!(grid[9].date, at(10).date_naive(), "last entry = today");
        assert_eq!(
            grid[7],
            DayActivity {
                date: at(8).date_naive(),
                attempts: 2,
                correct: 1
            }
        );
        assert_eq!(grid[9].attempts, 1);
        assert_eq!(grid[9].correct, 1);
        assert_eq!(grid[3].attempts, 0, "zero-filled");
    }

    #[test]
    fn streaks_current_and_longest() {
        let now = at(10);
        // Run 1..4 (4 days), gap, run 9..10 (2 days, touches today).
        let attempts: Vec<Attempt> = [1u32, 2, 3, 4, 9, 10]
            .iter()
            .map(|&d| attempt(d, true))
            .collect();
        let s = streaks(&attempts, now, utc());
        assert_eq!(s.longest, 4);
        assert_eq!(s.current, 2, "run touching today");

        // Today empty, yesterday active ⇒ current counts yesterday's run.
        let attempts2: Vec<Attempt> = [8u32, 9].iter().map(|&d| attempt(d, true)).collect();
        assert_eq!(streaks(&attempts2, now, utc()).current, 2);

        // Stale activity ⇒ current 0, longest survives.
        let attempts3: Vec<Attempt> = [1u32, 2].iter().map(|&d| attempt(d, true)).collect();
        let s3 = streaks(&attempts3, now, utc());
        assert_eq!((s3.current, s3.longest), (0, 2));

        // Empty log.
        assert_eq!(
            streaks(&[], now, utc()),
            Streaks {
                current: 0,
                longest: 0
            }
        );
    }

    #[test]
    fn forecast_buckets_introduced_rows_only() {
        let now = at(10);
        let states = vec![
            state("demo:a", at(5), true),  // overdue
            state("demo:b", at(9), true),  // overdue
            state("demo:c", at(10), true), // today
            state("demo:d", at(12), true), // +2 days
            state("demo:e", at(30), true), // outside the window
            state("demo:f", at(1), false), // not introduced
        ];
        let f = due_forecast(&states, now, utc(), 5);
        assert_eq!(f.overdue, 2);
        assert_eq!(f.days.len(), 5);
        assert_eq!(f.days[0], (at(10).date_naive(), 1), "today's due");
        assert_eq!(f.days[2], (at(12).date_naive(), 1), "+2 days");
        assert_eq!(
            f.days.iter().map(|(_, c)| c).sum::<usize>(),
            2,
            "outside window excluded"
        );
    }

    /// The day bucket follows the supplied local offset: an attempt at
    /// 17:00 UTC on the 11th is 01:00 *local* on the 12th (UTC+8), so it
    /// counts on the local 12th — not on the UTC 11th.
    #[test]
    fn local_offset_shifts_the_day_bucket() {
        let offset = FixedOffset::east_opt(8 * 3600).unwrap();
        let late = DateTime::parse_from_rfc3339("2026-12-11T17:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let attempt = Attempt {
            id: "late".into(),
            exercise_key: "demo:e1".into(),
            session_id: None,
            ts: late,
            answer: "{}".into(),
            correct: true,
            quality: 4.0,
            rating: Rating::Good,
            hinted: false,
            seed: 0,
        };
        let attempts = vec![attempt];
        let now = at(13); // 2026-12-13T12:00Z = 20:00 local

        // UTC bucketing: the attempt lands on the 11th (two days back).
        let utc_grid = activity_grid(&attempts, now, utc(), 3);
        assert_eq!(utc_grid[0].attempts, 1);
        assert_eq!(utc_grid[2].attempts, 0);

        // Local bucketing: it lands on the local 12th — yesterday local.
        let local_grid = activity_grid(&attempts, now, offset, 3);
        assert_eq!(local_grid[0].attempts, 0);
        assert_eq!(local_grid[1].attempts, 1);

        // Streaks follow the same day: UTC sees no activity for two days
        // (current 0), the local calendar sees yesterday's study day
        // (current 1 via the yesterday anchor).
        assert_eq!(streaks(&attempts, now, utc()).current, 0, "stale in UTC");
        assert_eq!(
            streaks(&attempts, now, offset).current,
            1,
            "yesterday local"
        );
    }
}
