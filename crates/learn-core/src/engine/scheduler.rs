//! FSRS spaced-repetition math and queue selection.
//!
//! Pure functions over [`SrsState`] — no IO, no grading types. The engine's
//! session layer maps a graded answer to a [`Rating`] first (see
//! `ARCHITECTURE.md` §4), then calls [`review`].
//!
//! Queue policy (ARCHITECTURE §4):
//! - **Reviews**: introduced exercises whose `due` is past, overdue-first.
//! - **Introduction**: exercises in *file order* whose prerequisites are all
//!   mastered (≥ `mastery_streak` consecutive correct answers) — a
//!   prerequisite may also reference a *lesson*, satisfied once that lesson
//!   is read ([`next_introducible`]).
//! - **Adaptive feed** (M8): practice mode's fallback stage — introduced
//!   exercises whose *predicted retrievability* ([`retrievability`]) has
//!   decayed below the recall target, weakest first, minus the in-session
//!   seen set ([`adaptive_order`]).

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use fsrs::{FSRS, FSRSError};
use rand::RngExt;
use rand::rngs::StdRng;

use crate::model::course::{Course, Exercise};
use crate::model::progress::{Rating, SrsState, exercise_key};

/// Tunable engine parameters (ARCHITECTURE §4).
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// Maximum *new* exercises introduced per session.
    pub daily_new: u32,
    /// Consecutive-correct streak that marks a prerequisite as mastered.
    pub mastery_streak: u32,
    /// FSRS target recall probability (the scheduler's `desired_retention`).
    pub desired_retention: f32,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            daily_new: 10,
            mastery_streak: 2,
            desired_retention: 0.9,
        }
    }
}

/// What the engine should serve next.
#[derive(Debug, Clone, PartialEq)]
pub enum Selection<'a> {
    /// A new exercise ready for introduction.
    New(&'a Exercise),
    /// A review of an introduced exercise (due ≤ now).
    Review(&'a Exercise),
    /// Nothing left: no due reviews, no eligible new items.
    Done,
}

/// Apply one FSRS review to `state` and return the updated state (caller
/// persists it).
///
/// - The four [`Rating`]s map 1:1 onto FSRS's again/hard/good/easy branches;
///   the chosen branch's memory state and interval are stored, and `due`
///   becomes `now + max(1, round(interval))` days.
/// - The hint penalty is *not* applied here: the engine downgrades the
///   rating before calling (see `engine::session::Engine::submit`,
///   ARCHITECTURE §4), so this function takes the already-effective rating.
/// - The app schedules at day granularity: sub-day FSRS intervals (e.g. the
///   short relearn interval after `again`) round up to one day.
///
/// `now` anchors the new due date and `last_review`; passing it in keeps the
/// function pure and testable.
/// The default FSRS-7 parameter set, built **once per process** — the
/// adaptive feed calls [`retrievability`] per exercise per ranking pass,
/// and the parameters are immutable defaults until per-user fitting lands
/// (ROADMAP backlog).
static DEFAULT_FSRS: std::sync::OnceLock<FSRS> = std::sync::OnceLock::new();

fn default_fsrs() -> &'static FSRS {
    DEFAULT_FSRS.get_or_init(FSRS::default)
}

/// Upper bound for a single interval, in days — chrono's `Duration`
/// overflows past ~106 751 days, and no sane schedule reaches even a
/// fraction of that (FSRS intervals this long only appear with degenerate
/// memory states). Clamped instead of unwrapping a fallible conversion.
const MAX_INTERVAL_DAYS: i64 = 100_000;

pub fn review(
    state: &SrsState,
    rating: Rating,
    now: DateTime<Utc>,
    cfg: &SchedulerConfig,
) -> Result<SrsState, FSRSError> {
    let fsrs = default_fsrs();
    let elapsed = state
        .last_review
        .map(|ts| (now - ts).num_hours().max(0) as f32 / 24.0)
        .unwrap_or(0.0);
    let next =
        fsrs.next_states_with_elapsed_days(state.memory_state(), cfg.desired_retention, elapsed)?;
    let item = match rating {
        Rating::Again => &next.again,
        Rating::Hard => &next.hard,
        Rating::Good => &next.good,
        Rating::Easy => &next.easy,
    };

    let mut next_state = state.clone();
    next_state.introduced = true;
    next_state.stability = item.memory.stability;
    next_state.difficulty = item.memory.difficulty;
    next_state.stability_fast = item.memory.stability_fast;
    next_state.last_review = Some(now);
    next_state.reps = next_state.reps.saturating_add(1);
    if rating == Rating::Again {
        // Lapse: FSRS handles relearning through the memory state itself.
        next_state.lapses = next_state.lapses.saturating_add(1);
        next_state.consecutive_correct = 0;
    } else {
        next_state.consecutive_correct = next_state.consecutive_correct.saturating_add(1);
    }

    // Display value: the *raw* FSRS interval (sub-day included), while
    // `due` below rounds up to whole days — the two can disagree for
    // short intervals (a 0.2-day interval displays as hours but due is
    // tomorrow). Deliberate: the UI shows the model's own number.
    next_state.interval_days = f64::from(item.interval);
    let days = item.interval.round().max(1.0) as i64;
    let days = days.clamp(1, MAX_INTERVAL_DAYS);
    next_state.due = now + chrono::Duration::days(days);

    Ok(next_state)
}

/// Introduced exercise keys whose `due` has passed, **overdue-first**
/// (ascending due date). Returns exercise keys (`"course:exercise"`).
pub fn due_reviews(states: &[SrsState], now: DateTime<Utc>) -> Vec<String> {
    let mut due: Vec<&SrsState> = states
        .iter()
        .filter(|s| s.introduced && s.due <= now)
        .collect();
    due.sort_by_key(|s| s.due);
    due.into_iter().map(|s| s.exercise_key.clone()).collect()
}

/// First exercise (in file order) that is not yet introduced and whose
/// prerequisites are all mastered per `cfg.mastery_streak`.
///
/// `states` maps exercise key → state; missing entries count as unmastered.
/// A prerequisite may reference a **lesson** id instead of an exercise
/// (FORMAT.md §3): lesson prereqs are satisfied once the lesson is *read*,
/// i.e. its id appears in `read_lessons` (the per-course read set).
/// Exercises in `excluded` (the user dropped them from the feed) are
/// never introduced.
pub fn next_introducible<'a>(
    course: &'a Course,
    states: &HashMap<&str, &SrsState>,
    read_lessons: &HashSet<String>,
    excluded: &HashSet<String>,
    cfg: &SchedulerConfig,
) -> Option<&'a Exercise> {
    course.exercises.iter().find(|ex| {
        let key = exercise_key(&course.meta.id, &ex.id);
        if excluded.contains(&key) {
            return false;
        }
        let seen = states.get(key.as_str()).is_some_and(|s| s.introduced);
        if seen {
            return false;
        }
        ex.prerequisites
            .iter()
            .all(|p| prereq_met(course, states, read_lessons, p, cfg))
    })
}

/// One prerequisite is met when it is a read lesson, or a mastered exercise
/// (≥ `cfg.mastery_streak` consecutive correct answers).
fn prereq_met(
    course: &Course,
    states: &HashMap<&str, &SrsState>,
    read_lessons: &HashSet<String>,
    prereq: &str,
    cfg: &SchedulerConfig,
) -> bool {
    if course.lesson(prereq).is_some() {
        return read_lessons.contains(prereq);
    }
    let pkey = exercise_key(&course.meta.id, prereq);
    states
        .get(pkey.as_str())
        .is_some_and(|s| s.consecutive_correct >= cfg.mastery_streak)
}

/// Decide what to serve next: due reviews first (overdue-first), then new
/// introductions while `new_served < cfg.daily_new`.
///
/// `read_lessons` holds the course's read lesson ids (the gating half of
/// the prerequisite rule — see [`next_introducible`]). Exercises in
/// `excluded` (the user dropped them from the feed) are skipped in both
/// stages — a due review that is excluded falls through to the next due
/// one, an excluded exercise is never introduced.
pub fn select<'a>(
    course: &'a Course,
    states: &[SrsState],
    read_lessons: &HashSet<String>,
    excluded: &HashSet<String>,
    now: DateTime<Utc>,
    new_served: u32,
    cfg: &SchedulerConfig,
) -> Selection<'a> {
    // Borrowed key index — no per-call cloning of the state rows.
    let by_key: HashMap<&str, &SrsState> = states
        .iter()
        .map(|s| (s.exercise_key.as_str(), s))
        .collect();

    // key = "course:exercise"; find the exercise inside this course.
    if let Some(ex) = due_reviews(states, now)
        .into_iter()
        .find(|key| !excluded.contains(key))
        .and_then(|key| {
            let ex_id = key.split_once(':').map(|(_, e)| e).unwrap_or(key.as_str());
            course.exercise(ex_id)
        })
    {
        return Selection::Review(ex);
    }

    if new_served < cfg.daily_new
        && let Some(ex) = next_introducible(course, &by_key, read_lessons, excluded, cfg)
    {
        return Selection::New(ex);
    }

    Selection::Done
}

/// Predicted recall probability for `state` **right now** — the FSRS
/// forgetting curve evaluated at the time since the last review (M8).
///
/// `1.0` immediately after a review, decaying towards 0; the scheduled
/// `due` date is (day-rounded) where the curve crosses
/// [`SchedulerConfig::desired_retention`]. Returns `0.0` for an exercise
/// that was never reviewed (no memory state yet) — callers filter on
/// [`SrsState::introduced`] before asking.
pub fn retrievability(state: &SrsState, now: DateTime<Utc>) -> f32 {
    let Some(memory) = state.memory_state() else {
        return 0.0;
    };
    let Some(last) = state.last_review else {
        return 0.0;
    };
    let elapsed = ((now - last).num_hours().max(0) as f32) / 24.0;
    default_fsrs().current_retrievability(memory, elapsed)
}

/// Failure pull: each failed attempt (up to [`WRONGS_CAP`]) makes an
/// exercise rank as this much *more* forgotten — the frequency boost
/// "fed more often the more times you failed it" (M8).
const FAILURE_PULL: f32 = 0.1;
/// [`FAILURE_PULL`] saturates here: a repeatedly failed exercise is a
/// frequent candidate, never the only one.
const WRONGS_CAP: u32 = 2;
/// Per-call jitter on the ranking key (±): neighbouring exercises swap
/// places now and then, so a stubborn failure does not monopolise the
/// feed. Same order of magnitude as the maximum failure pull, so even a
/// heavily failed exercise shares the feed.
const FEED_NOISE: f32 = 0.1;

/// One exercise in the adaptive feed's pool.
#[derive(Debug, Clone, PartialEq)]
pub struct WeakItem {
    /// `"<course_id>:<exercise_id>"`.
    pub exercise_key: String,
    /// Owning course id.
    pub course_id: String,
    /// Predicted recall probability right now (0.0..=1.0).
    pub retrievability: f32,
    /// Ranking key (lower = served first): retrievability minus the
    /// failure pull, plus per-call noise.
    pub rank: f32,
    /// True when the exercise is a weak spot: below the recall threshold
    /// or failed at least once. Drives the GUI's badge.
    pub weak: bool,
}

/// The adaptive feed's pool (M8): introduced exercises that are either
/// unresolved this session (`seen`) **or** weak again — resolved items
/// re-enter once their retrievability decays below `threshold` (the
/// early-review window). Ranked **weakest first with noise** —
/// retrievability ascending, minus `FAILURE_PULL × min(failures,
/// WRONGS_CAP)` (failed exercises rank as more forgotten, so they are
/// fed more often), plus `± FEED_NOISE` jitter (a stubborn failure does
/// not monopolise the feed).
///
/// `wrongs` maps exercise key → lifetime failed attempts (the attempts
/// log); `noise` draws the per-call jitter — seeded, so sessions stay
/// reproducible. Ties break by exercise key (deterministic). States from
/// several courses may be merged (each carries its own `course_id`).
pub fn adaptive_order(
    states: &[SrsState],
    now: DateTime<Utc>,
    seen: &HashSet<String>,
    threshold: f32,
    wrongs: &HashMap<String, u32>,
    noise: &mut StdRng,
) -> Vec<WeakItem> {
    let mut pool: Vec<WeakItem> = states
        .iter()
        .filter(|s| {
            s.introduced && (!seen.contains(&s.exercise_key) || retrievability(s, now) < threshold)
        })
        .filter_map(|s| {
            let r = retrievability(s, now);
            (r > 0.0).then(|| {
                let failed = wrongs.get(&s.exercise_key).copied().unwrap_or(0);
                let pull = FAILURE_PULL * (failed.min(WRONGS_CAP)) as f32;
                let jitter = noise.random_range(-FEED_NOISE..FEED_NOISE);
                WeakItem {
                    exercise_key: s.exercise_key.clone(),
                    course_id: s.course_id.clone(),
                    retrievability: r,
                    rank: r - pull + jitter,
                    weak: r < threshold || failed > 0,
                }
            })
        })
        .collect();
    pool.sort_by(|a, b| {
        a.rank
            .partial_cmp(&b.rank)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.exercise_key.cmp(&b.exercise_key))
    });
    pool
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::load_file;
    use rand::SeedableRng;
    use std::path::PathBuf;

    fn state() -> SrsState {
        SrsState::new("c:e1".into(), "c", "hash")
    }

    fn at(iso: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(iso)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn first_review_introduces_and_schedules_a_future_due() {
        let now = at("2026-01-01T12:00:00Z");
        let s = review(&state(), Rating::Good, now, &SchedulerConfig::default()).unwrap();
        assert!(s.introduced);
        assert!(
            s.stability > 0.0,
            "FSRS seeds stability on the first review"
        );
        assert_eq!(s.reps, 1);
        assert_eq!(s.last_review, Some(now));
        assert!(s.due > now, "a successful review is never due immediately");
        assert!(s.consecutive_correct == 1);
    }

    #[test]
    fn successful_reviews_grow_the_interval() {
        let now = at("2026-01-01T12:00:00Z");
        let cfg = SchedulerConfig::default();
        let s = review(&state(), Rating::Good, now, &cfg).unwrap();
        let first = s.interval_days;
        // Review again once the item is due (elapsed days feed FSRS).
        let later = s.due;
        let s2 = review(&s, Rating::Good, later, &cfg).unwrap();
        assert!(
            s2.interval_days > first,
            "success compounds: {first} ⇒ {second}",
            second = s2.interval_days
        );
        assert!(s2.stability > s.stability);
    }

    #[test]
    fn rating_ordering_grows_intervals() {
        let now = at("2026-01-01T12:00:00Z");
        let cfg = SchedulerConfig::default();
        // Mature the item a bit so branches differ measurably.
        let s = review(&state(), Rating::Good, now, &cfg).unwrap();
        let s = review(&s, Rating::Good, s.due, &cfg).unwrap();
        let again = review(&s, Rating::Again, s.due, &cfg).unwrap();
        let hard = review(&s, Rating::Hard, s.due, &cfg).unwrap();
        let good = review(&s, Rating::Good, s.due, &cfg).unwrap();
        let easy = review(&s, Rating::Easy, s.due, &cfg).unwrap();
        assert!(again.interval_days < hard.interval_days);
        assert!(hard.interval_days < good.interval_days);
        assert!(good.interval_days < easy.interval_days);
    }

    #[test]
    fn lapse_resets_streak_and_due_comes_soon() {
        let now = at("2026-01-01T12:00:00Z");
        let cfg = SchedulerConfig::default();
        let mut s = state();
        s = review(&s, Rating::Good, now, &cfg).unwrap();
        s = review(&s, Rating::Good, s.due, &cfg).unwrap(); // streak 2
        let mature = s.interval_days;
        let lapsed = review(&s, Rating::Again, s.due, &cfg).unwrap();
        assert_eq!(lapsed.lapses, 1);
        assert_eq!(lapsed.consecutive_correct, 0);
        assert_eq!(lapsed.reps, s.reps + 1, "reviews keep counting");
        // Sub-day relearn interval ⇒ due rounds up to tomorrow, never later
        // than the pre-lapse schedule.
        assert!(lapsed.due <= s.due + chrono::Duration::days(1));
        assert!(
            lapsed.interval_days < mature,
            "a lapse shrinks the interval"
        );
    }

    #[test]
    fn downgraded_rating_schedules_like_the_lower_step() {
        // The engine applies the hint penalty (one-step downgrade) *before*
        // calling `review` (Engine::submit), so `review` must never apply it
        // again. Pinned here: reviewing `X.downgrade()` is exactly reviewing
        // the next-lower rating.
        let now = at("2026-01-01T12:00:00Z");
        let cfg = SchedulerConfig::default();
        let plain = review(&state(), Rating::Good, now, &cfg).unwrap();
        let downgraded_easy = review(&state(), Rating::Easy.downgrade(), now, &cfg).unwrap();
        assert_eq!(
            plain.interval_days, downgraded_easy.interval_days,
            "Easy + hint == Good"
        );
        // Good + hint ⇒ Hard: still a success (reps grow), smaller interval.
        let good = review(&state(), Rating::Good, now, &cfg).unwrap();
        let hinted_good = review(&state(), Rating::Good.downgrade(), now, &cfg).unwrap();
        assert_eq!(hinted_good.reps, 1);
        assert!(hinted_good.interval_days < good.interval_days);
        // Again + hint stays Again (lapse either way).
        let a = review(&state(), Rating::Again.downgrade(), now, &cfg).unwrap();
        assert_eq!(a.lapses, 1);
    }

    #[test]
    fn higher_retention_shortens_intervals() {
        let now = at("2026-01-01T12:00:00Z");
        let s = review(&state(), Rating::Good, now, &SchedulerConfig::default()).unwrap();
        let loose = SchedulerConfig {
            desired_retention: 0.8,
            ..SchedulerConfig::default()
        };
        let strict = SchedulerConfig {
            desired_retention: 0.95,
            ..SchedulerConfig::default()
        };
        let loose_next = review(&s, Rating::Good, s.due, &loose).unwrap();
        let strict_next = review(&s, Rating::Good, s.due, &strict).unwrap();
        assert!(
            strict_next.interval_days <= loose_next.interval_days,
            "stricter retention must not schedule later reviews"
        );
    }

    #[test]
    fn due_reviews_are_overdue_first() {
        let now = at("2026-06-15T00:00:00Z");
        let mut old = state();
        old.exercise_key = "c:old".into();
        old.introduced = true;
        old.due = at("2026-06-01T00:00:00Z");
        let mut recent = state();
        recent.exercise_key = "c:recent".into();
        recent.introduced = true;
        recent.due = at("2026-06-14T00:00:00Z");
        let mut future = state();
        future.exercise_key = "c:future".into();
        future.introduced = true;
        future.due = at("2026-07-01T00:00:00Z");
        let mut unseen = state();
        unseen.exercise_key = "c:unseen".into();
        unseen.introduced = false;

        let keys = due_reviews(&[future, unseen, recent, old], now);
        assert_eq!(keys, vec!["c:old".to_string(), "c:recent".to_string()]);
    }

    fn math_course() -> Course {
        load_file(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../courses/math.toml"))
            .unwrap()
    }

    #[test]
    fn introduction_respects_prerequisites() {
        let course = math_course();
        let cfg = SchedulerConfig::default();
        let no_lessons = HashSet::new();
        let no_excluded = HashSet::new();

        // No states: math-001 (no prereqs) is first in file order.
        let empty: HashMap<&str, &SrsState> = HashMap::new();
        let ex = next_introducible(&course, &empty, &no_lessons, &no_excluded, &cfg).unwrap();
        assert_eq!(ex.id, "math-001");

        // Master math-001 (streak 2) ⇒ math-002 (prereq math-001) unlocks.
        let mut mastered = state();
        mastered.exercise_key = exercise_key("math", "math-001");
        mastered.introduced = true;
        mastered.consecutive_correct = 2;
        let states: HashMap<&str, &SrsState> =
            HashMap::from([(mastered.exercise_key.as_str(), &mastered)]);
        let ex = next_introducible(&course, &states, &no_lessons, &no_excluded, &cfg).unwrap();
        assert_eq!(ex.id, "math-002");

        // Partial streak (1) does not unlock: math-001 stays unmastered and
        // math-002 (its dependent) is skipped; the first prereq-free item
        // that is itself unmastered (math-003) wins.
        let mut partial = state();
        partial.exercise_key = exercise_key("math", "math-001");
        partial.introduced = true;
        partial.consecutive_correct = 1;
        let states: HashMap<&str, &SrsState> =
            HashMap::from([(partial.exercise_key.as_str(), &partial)]);
        let ex = next_introducible(&course, &states, &no_lessons, &no_excluded, &cfg).unwrap();
        assert_eq!(ex.id, "math-003");

        // An excluded exercise is never introduced: with math-001 out, the
        // first eligible item is math-003 (math-002 waits for its prereq).
        let excluded = HashSet::from([exercise_key("math", "math-001")]);
        let empty: HashMap<&str, &SrsState> = HashMap::new();
        let ex = next_introducible(&course, &empty, &no_lessons, &excluded, &cfg).unwrap();
        assert_eq!(ex.id, "math-003");
    }

    /// A lesson prerequisite gates the exercise's introduction on the
    /// lesson being *read* (FORMAT.md §3): math-005 requires math-004's
    /// mastery **and** `math-lesson-2` in the read set.
    #[test]
    fn lesson_prerequisites_gate_on_reads() {
        let course = math_course();
        let cfg = SchedulerConfig::default();

        // math-004 mastered but the lesson unread ⇒ math-005 stays gated.
        // Mark every other exercise introduced too — only math-005's gating
        // remains, so the selection is empty.
        let mut owned = vec![state()];
        owned[0].exercise_key = exercise_key("math", "math-004");
        owned[0].introduced = true;
        owned[0].consecutive_correct = 2;
        for id in ["math-001", "math-002", "math-003", "math-006"] {
            let mut s = state();
            s.exercise_key = exercise_key("math", id);
            s.introduced = true;
            owned.push(s);
        }
        let states: HashMap<&str, &SrsState> =
            owned.iter().map(|s| (s.exercise_key.as_str(), s)).collect();

        let no_lessons = HashSet::new();
        let no_excluded = HashSet::new();
        assert!(
            next_introducible(&course, &states, &no_lessons, &no_excluded, &cfg).is_none(),
            "the unread lesson keeps math-005 gated"
        );

        // The same states with the lesson read ⇒ math-005 unlocks.
        let read = HashSet::from(["math-lesson-2".to_string()]);
        let ex = next_introducible(&course, &states, &read, &no_excluded, &cfg).unwrap();
        assert_eq!(ex.id, "math-005");
    }

    #[test]
    fn select_prefers_reviews_then_new() {
        let course = math_course();
        let cfg = SchedulerConfig::default();
        let no_lessons = HashSet::new();
        let no_excluded = HashSet::new();
        let now = at("2026-06-15T00:00:00Z");

        // No states ⇒ first new exercise.
        assert_eq!(
            select(&course, &[], &no_lessons, &no_excluded, now, 0, &cfg),
            Selection::New(course.exercise("math-001").unwrap())
        );

        // Daily-new cap reached with nothing due ⇒ Done.
        assert_eq!(
            select(
                &course,
                &[],
                &no_lessons,
                &no_excluded,
                now,
                cfg.daily_new,
                &cfg
            ),
            Selection::Done
        );

        // One due review ⇒ Review wins over new.
        let mut s = state();
        s.exercise_key = exercise_key("math", "math-001");
        s.introduced = true;
        s.consecutive_correct = 2;
        s.due = now - chrono::Duration::days(1);
        assert_eq!(
            select(&course, &[s], &no_lessons, &no_excluded, now, 0, &cfg),
            Selection::Review(course.exercise("math-001").unwrap())
        );
    }

    /// Excluded exercises are out of the feed: a due review that is
    /// excluded falls through to the next due one, and an excluded
    /// exercise is never introduced.
    #[test]
    fn select_skips_exercises() {
        let course = math_course();
        let cfg = SchedulerConfig::default();
        let no_lessons = HashSet::new();
        let now = at("2026-06-15T00:00:00Z");

        let mut due1 = state();
        due1.exercise_key = exercise_key("math", "math-001");
        due1.introduced = true;
        due1.due = now - chrono::Duration::days(2);
        let mut due2 = state();
        due2.exercise_key = exercise_key("math", "math-003");
        due2.introduced = true;
        due2.due = now - chrono::Duration::days(1);
        let states = vec![due1, due2];

        // Nothing excluded ⇒ the most overdue review wins.
        let excluded = HashSet::new();
        assert_eq!(
            select(&course, &states, &no_lessons, &excluded, now, 0, &cfg),
            Selection::Review(course.exercise("math-001").unwrap())
        );

        // The most overdue one excluded ⇒ the next due review wins.
        let excluded = HashSet::from([exercise_key("math", "math-001")]);
        assert_eq!(
            select(&course, &states, &no_lessons, &excluded, now, 0, &cfg),
            Selection::Review(course.exercise("math-003").unwrap())
        );

        // Every review excluded and every introduction candidate excluded
        // too ⇒ Done: math-001/math-003 are the due reviews (out), and
        // math-002 waits for its prereq while math-004/math-006 (the
        // remaining eligible ones) are excluded — math-005's lesson
        // prereq is unread, so it stays gated.
        let excluded = HashSet::from([
            exercise_key("math", "math-001"),
            exercise_key("math", "math-003"),
            exercise_key("math", "math-004"),
            exercise_key("math", "math-006"),
        ]);
        assert_eq!(
            select(&course, &states, &no_lessons, &excluded, now, 0, &cfg),
            Selection::Done
        );
    }

    // ------------------------------------------------------------------
    // adaptive feed (M8)
    // ------------------------------------------------------------------

    /// An introduced, reviewed state: `stability` days of memory, last
    /// reviewed `age_days` ago, due in the (irrelevant) future.
    fn weak_state(key: &str, stability: f32, age_days: f64, now: DateTime<Utc>) -> SrsState {
        let mut s = state();
        s.exercise_key = key.into();
        s.introduced = true;
        s.stability = stability;
        s.difficulty = 5.0;
        s.stability_fast = stability;
        s.last_review = Some(now - chrono::Duration::try_hours((age_days * 24.0) as i64).unwrap());
        s
    }

    #[test]
    fn retrievability_decays_and_is_zero_unreviewed() {
        let now = at("2026-06-15T00:00:00Z");
        // Never reviewed ⇒ 0.0 (excluded from the feed).
        assert_eq!(retrievability(&state(), now), 0.0);

        // Fresh review ⇒ ~1.0; old review of weak memory ⇒ clearly lower.
        let fresh = weak_state("c:fresh", 10.0, 0.0, now);
        let old = weak_state("c:old", 2.0, 5.0, now);
        assert!(retrievability(&fresh, now) > 0.99);
        assert!(retrievability(&old, now) < 0.9);
        assert!(retrievability(&fresh, now) > retrievability(&old, now));
    }

    /// A seeded RNG so the per-call jitter is reproducible in tests.
    fn noise() -> StdRng {
        StdRng::seed_from_u64(42)
    }

    #[test]
    fn adaptive_order_ranks_weakness_then_failures_then_fresh() {
        let now = at("2026-06-15T00:00:00Z");
        let mut wrongs = HashMap::new();
        wrongs.insert("c:failed".to_string(), 2u32);

        // Wide gaps keep the ±FEED_NOISE jitter from reordering: the
        // about-to-be-forgotten item first, the failed exercise (pulled
        // down the curve) second, the fresh one last.
        let weak = weak_state("c:weak", 2.0, 20.0, now); // R ≈ 0.55
        let failed = weak_state("c:failed", 10.0, 0.01, now); // R ≈ 1.0 − 0.2
        let fresh = weak_state("c:fresh", 40.0, 0.01, now); // R ≈ 1.0
        let states = vec![fresh.clone(), failed.clone(), weak.clone()];
        let order = adaptive_order(&states, now, &HashSet::new(), 0.9, &wrongs, &mut noise());
        let keys: Vec<&str> = order.iter().map(|w| w.exercise_key.as_str()).collect();
        assert_eq!(keys, vec!["c:weak", "c:failed", "c:fresh"]);
        // A failure marks a weak spot even above the threshold.
        assert!(order[1].weak, "a failure marks a weak spot");
        assert!(!order[2].weak, "fresh and above threshold is not");
    }

    #[test]
    fn adaptive_order_skips_resolved_exercises() {
        let now = at("2026-06-15T00:00:00Z");
        let wrongs = HashMap::new();
        let weak = weak_state("c:weak", 2.0, 15.0, now);
        let fresh = weak_state("c:fresh", 40.0, 0.01, now);
        let states = vec![weak.clone(), fresh.clone()];

        // Unresolved: the weak spot leads.
        let order = adaptive_order(&states, now, &HashSet::new(), 0.9, &wrongs, &mut noise());
        assert_eq!(order[0].exercise_key, "c:weak");

        // Resolved and still strong: out of the pool.
        let seen = HashSet::from(["c:fresh".to_string()]);
        let order = adaptive_order(&states, now, &seen, 0.9, &wrongs, &mut noise());
        assert_eq!(
            order
                .iter()
                .map(|w| w.exercise_key.as_str())
                .collect::<Vec<_>>(),
            vec!["c:weak"]
        );

        // Resolved but decayed below the threshold again: back in the
        // pool (the early-review window).
        let seen = HashSet::from(["c:weak".to_string(), "c:fresh".to_string()]);
        let order = adaptive_order(&states, now, &seen, 0.9, &wrongs, &mut noise());
        assert_eq!(
            order
                .iter()
                .map(|w| w.exercise_key.as_str())
                .collect::<Vec<_>>(),
            vec!["c:weak"]
        );
    }

    #[test]
    fn adaptive_order_failure_pull_saturates() {
        let now = at("2026-06-15T00:00:00Z");
        let mut wrongs = HashMap::new();
        wrongs.insert("c:a".to_string(), 100u32); // caps at WRONGS_CAP
        wrongs.insert("c:b".to_string(), 3u32);
        let a = weak_state("c:a", 10.0, 0.01, now);
        let b = weak_state("c:b", 10.0, 0.01, now);
        let states = vec![a.clone(), b.clone()];
        let order = adaptive_order(&states, now, &HashSet::new(), 0.9, &wrongs, &mut noise());
        let rank = |k: &str| {
            order
                .iter()
                .find(|w| w.exercise_key == k)
                .map(|w| w.rank)
                .expect("in pool")
        };
        // A capped pull ranks like two failures: the two exercises sit
        // within one noise band of each other (the cap saturates).
        assert!(rank("c:a").is_finite() && rank("c:b").is_finite());
        assert!((rank("c:a") - rank("c:b")).abs() < 2.0 * FEED_NOISE + 1e-6);
    }
}
