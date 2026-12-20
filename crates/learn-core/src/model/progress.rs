//! Progress model: FSRS memory state, attempt log, rating vocabulary.
//! See `docs/ARCHITECTURE.md` §3–4.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Unified rating vocabulary (FORMAT/ARCHITECTURE §4). Auto-graders map their
/// [`Grade`](crate::grading::Grade) to a `Rating` in the engine; flashcards
/// receive it directly from the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rating {
    Again,
    Hard,
    Good,
    Easy,
}

impl Rating {
    /// Legacy SM-2-style quality value (0..5) for this rating — recorded on
    /// attempts for analytics; scheduling itself is FSRS now.
    pub fn quality(self) -> f64 {
        match self {
            Rating::Again => 1.0,
            Rating::Hard => 3.0,
            Rating::Good => 4.0,
            Rating::Easy => 5.0,
        }
    }

    /// One step down the vocabulary (hint penalty, ARCHITECTURE §4).
    pub fn downgrade(self) -> Rating {
        match self {
            Rating::Easy => Rating::Good,
            Rating::Good => Rating::Hard,
            Rating::Hard | Rating::Again => Rating::Again,
        }
    }

    pub fn from_name(s: &str) -> Option<Rating> {
        match s.trim().to_ascii_lowercase().as_str() {
            "a" | "again" => Some(Rating::Again),
            "h" | "hard" => Some(Rating::Hard),
            "g" | "good" => Some(Rating::Good),
            "e" | "easy" => Some(Rating::Easy),
            _ => None,
        }
    }
}

/// Composite key identifying one exercise across courses:
/// `"<course_id>:<exercise_id>"`.
pub fn exercise_key(course_id: &str, exercise_id: &str) -> String {
    format!("{course_id}:{exercise_id}")
}

/// Composite key identifying one lesson across courses:
/// `"<course_id>:<lesson_id>"` (the [`exercise_key`] twin).
pub fn lesson_key(course_id: &str, lesson_id: &str) -> String {
    format!("{course_id}:{lesson_id}")
}

/// Per-exercise spaced-repetition state (one row in `srs_state`).
///
/// The scheduler fields mirror FSRS: [`MemoryState`](fsrs::MemoryState) is
/// the model's per-item memory (stability/difficulty), and `last_review`
/// anchors the elapsed-days input the scheduler needs. `interval_days` is
/// the interval the last review scheduled (days).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SrsState {
    /// [`exercise_key`] — primary key in storage.
    pub exercise_key: String,
    pub course_id: String,
    /// Content hash at last sync; mismatch ⇒ stale row (FORMAT.md §7).
    pub content_hash: String,
    /// FSRS memory stability (days until ~90% recall), 0 when never reviewed.
    pub stability: f32,
    /// FSRS memory difficulty (1..10), 0 when never reviewed.
    pub difficulty: f32,
    /// FSRS-7 fast stability trace (equals `stability` under FSRS-6).
    pub stability_fast: f32,
    /// When the last review happened; `None` until the first review.
    pub last_review: Option<DateTime<Utc>>,
    /// Scheduled inter-review interval in days (FSRS output of the last review).
    pub interval_days: f64,
    /// Number of reviews applied.
    pub reps: u32,
    /// Times the item lapsed (graded `again`).
    pub lapses: u32,
    /// RFC 3339 due timestamp.
    pub due: DateTime<Utc>,
    /// Consecutive correct answers since last lapse — drives the
    /// "2 consecutive correct" mastery gate for prerequisites.
    pub consecutive_correct: u32,
    /// Whether the item has been introduced at least once.
    pub introduced: bool,
}

impl SrsState {
    /// Fresh state for a not-yet-seen exercise. FSRS derives stability and
    /// difficulty from the first review itself (ARCHITECTURE §4).
    pub fn new(exercise_key: String, course_id: &str, content_hash: &str) -> Self {
        Self {
            exercise_key,
            course_id: course_id.to_string(),
            content_hash: content_hash.to_string(),
            stability: 0.0,
            difficulty: 0.0,
            stability_fast: 0.0,
            last_review: None,
            interval_days: 0.0,
            reps: 0,
            lapses: 0,
            due: DateTime::<Utc>::UNIX_EPOCH, // overdue ⇒ ready to review/introduce
            consecutive_correct: 0,
            introduced: false,
        }
    }

    /// This state as an FSRS [`MemoryState`](fsrs::MemoryState), or `None`
    /// when the item has never been reviewed.
    pub fn memory_state(&self) -> Option<fsrs::MemoryState> {
        if !self.introduced || self.stability <= 0.0 {
            return None;
        }
        Some(fsrs::MemoryState {
            stability: self.stability,
            difficulty: self.difficulty,
            stability_fast: self.stability_fast,
        })
    }
}

/// Per-lesson read state (one row in `lesson_state`): the read/unread
/// tracking of a course's lessons. A lesson is **unread** while no row
/// exists for its key; marking it read inserts the row (stamping `read_at`
/// and the lesson's content hash), marking it unread deletes the row.
///
/// [`LessonState::content_hash`] does *not* drive scheduling: edits keep
/// the read state and only feed the "updated since you read this" badge
/// (FORMAT.md §3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LessonState {
    /// [`lesson_key`] — primary key in storage.
    pub lesson_key: String,
    pub course_id: String,
    /// The lesson's content hash at read time; mismatch ⇒ "updated" badge.
    pub content_hash: String,
    /// When the lesson was last marked read (RFC 3339).
    pub read_at: DateTime<Utc>,
}

/// One recorded play session (one row in the `sessions` table): when a
/// `learn session` run started/ended and which courses it covered.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// UUID v4 string.
    pub id: String,
    pub started_at: DateTime<Utc>,
    /// Set when the session ends (quit/EOF/engine exhausted).
    pub ended_at: Option<DateTime<Utc>>,
    /// Ids of the courses the session played (JSON array in storage).
    pub course_ids: Vec<String>,
}

/// One graded answer (one row in the append-only `attempts` table).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attempt {
    /// UUID v4 string.
    pub id: String,
    /// [`exercise_key`].
    pub exercise_key: String,
    /// [`Session::id`] this attempt belongs to; `None` for attempts recorded
    /// before sessions existed (migration 2).
    pub session_id: Option<String>,
    pub ts: DateTime<Utc>,
    /// JSON-encoded [`UserAnswer`](crate::grading::UserAnswer).
    pub answer: String,
    pub correct: bool,
    /// Legacy SM-2-style quality actually applied (post hint-penalty), 0..5.
    pub quality: f64,
    /// Rating after mapping (and hint penalty).
    pub rating: Rating,
    pub hinted: bool,
    /// `StdRng` seed used to shuffle this exercise's presentation.
    pub seed: u64,
}

/// `"87%"` for a `0.0..=1.0` fraction; the em-dash `"—"` for `None` —
/// the shared accuracy rendering of the CLI tables and GUI screens
/// (stats, sessions, history, dashboard).
pub fn format_pct(value: Option<f64>) -> String {
    match value {
        Some(v) => format!("{:.0}%", v * 100.0),
        None => "—".to_string(),
    }
}

/// Human duration like `45s`, `3m 12s`, `1h 04m` (whole seconds, no panic) —
/// shared by the CLI session table and the GUI history screen.
pub fn format_duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (h, m, s) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

/// Human phrase for a fractional FSRS interval, e.g. `in 20 minutes`,
/// `in 3 hours`, `in 1 day`, `in 4.8 days`, `in 12 days` — shared by the
/// CLI feedback line and any GUI feedback rendering. Numeric phrases carry
/// their own leading "in ", word forms don't, so callers render
/// `next review {…} — due …` verbatim.
///
/// - `days < 1/24` → minutes (rounded, min 1).
/// - `days < 1.0` → hours (rounded, min 1).
/// - `days < 10.0` → days with one decimal place, trailing ".0" trimmed
///   (`1.0` → "in 1 day", `3.04` → "in 3 days").
/// - `days >= 10.0` → whole days (rounded).
/// - `days <= 0` (or NaN) → "today"; defensive, never observed for a
///   scheduled review, and overdue items read better than "in 0 minutes".
///
/// A band of exactly 1.0–2.0 days could say "tomorrow", which reads nicer
/// but is only approximately right: a 1.9-day interval from a late-night
/// review lands on the *day after* tomorrow, contradicting the exact due
/// date the caller prints next to it. The precise days phrasing composes
/// just as well ("next review in 1 day — due 2026-12-20 17:46 UTC"), so
/// the approximation loses.
pub fn format_interval(days: f64) -> String {
    if days <= 0.0 || days.is_nan() {
        // NaN-safe guard — see doc comment.
        return "today".to_string();
    }
    if days < 1.0 / 24.0 {
        let m = ((days * 1440.0).round() as i64).max(1);
        return format!("in {m} {}", if m == 1 { "minute" } else { "minutes" });
    }
    if days < 1.0 {
        let h = ((days * 24.0).round() as i64).max(1);
        return format!("in {h} {}", if h == 1 { "hour" } else { "hours" });
    }
    if days >= 10.0 {
        // Rounded whole days; always plural at this size.
        let d = days.round() as i64;
        return format!("in {d} days");
    }
    let d = format!("{days:.1}");
    let d = d.strip_suffix(".0").unwrap_or(&d);
    format!("in {d} {}", if d == "1" { "day" } else { "days" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rating_downgrade_steps() {
        assert_eq!(Rating::Easy.downgrade(), Rating::Good);
        assert_eq!(Rating::Good.downgrade(), Rating::Hard);
        assert_eq!(Rating::Hard.downgrade(), Rating::Again);
        assert_eq!(Rating::Again.downgrade(), Rating::Again);
    }

    #[test]
    fn quality_values_match_legacy_scale() {
        assert_eq!(Rating::Again.quality(), 1.0);
        assert_eq!(Rating::Hard.quality(), 3.0);
        assert_eq!(Rating::Good.quality(), 4.0);
        assert_eq!(Rating::Easy.quality(), 5.0);
    }

    #[test]
    fn exercise_key_format() {
        assert_eq!(exercise_key("demo", "demo-001"), "demo:demo-001");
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
    fn interval_minutes_and_hours() {
        // Sub-day intervals: minutes below 1/24 day, hours below 1 day.
        assert_eq!(format_interval(1.0 / 1440.0), "in 1 minute");
        assert_eq!(format_interval(30.0 / 1440.0), "in 30 minutes");
        assert_eq!(format_interval(0.1 / 1440.0), "in 1 minute"); // rounds up to 1
        assert_eq!(format_interval(1.0 / 24.0), "in 1 hour");
        assert_eq!(format_interval(2.0 / 24.0), "in 2 hours");
        assert_eq!(format_interval(0.2), "in 5 hours"); // 4.8h rounds to 5
    }

    #[test]
    fn interval_days_and_singular_plural() {
        assert_eq!(format_interval(4.777_772_474_288_94), "in 4.8 days"); // real FSRS interval
        assert_eq!(format_interval(1.0), "in 1 day"); // "1.0" trims; singular
        assert_eq!(format_interval(1.5), "in 1.5 days");
        assert_eq!(format_interval(3.04), "in 3 days"); // "3.0" trims
        assert_eq!(format_interval(9.96), "in 10 days"); // "10.0" trims
        assert_eq!(format_interval(10.4), "in 10 days"); // >= 10 → whole days
        assert_eq!(format_interval(123.0), "in 123 days");
    }

    #[test]
    fn interval_nonpositive_is_today() {
        assert_eq!(format_interval(0.0), "today");
        assert_eq!(format_interval(-3.0), "today");
        assert_eq!(format_interval(f64::NAN), "today");
    }

    #[test]
    fn pct_formats_fractions_and_none() {
        assert_eq!(format_pct(Some(0.87)), "87%");
        assert_eq!(format_pct(Some(1.0)), "100%");
        assert_eq!(format_pct(Some(0.0)), "0%");
        assert_eq!(format_pct(None), "—");
    }
}
