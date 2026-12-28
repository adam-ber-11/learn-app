//! Session engine — the UI-agnostic driver around [`scheduler`](super::scheduler).
//!
//! [`Engine`] owns the loaded courses, the SQLite connection and the FSRS
//! configuration, and exposes two calls a UI (CLI today, GUI later) drives a
//! study session with:
//!
//! - [`Engine::next`] — pick the next exercise (due reviews overdue-first,
//!   then prerequisite-gated new items; in practice mode the adaptive
//!   weak-spot feed slots between those two stages), ensure a fresh
//!   [`SrsState`] exists for it, shuffle its presentation with a seeded
//!   [`StdRng`], and return a plain [`NextUp`] view.
//! - [`Engine::submit`] — grade the answer with [`grading::grade`], map the
//!   [`Grade`] to a [`Rating`] (ARCHITECTURE §4), apply [`scheduler::review`],
//!   append an [`Attempt`], and return a [`Feedback`] view.
//!
//! Rating mapping (ARCHITECTURE §4): `Correct` ⇒ `Good`, `NearMiss` ⇒ `Hard`,
//! `Partial{score ≥ 0.5}` ⇒ `Hard`, `Partial{< 0.5}` ⇒ `Again`, `Wrong` ⇒
//! `Again` while `lapses == 0` else `Hard`. Flashcards carry the rating
//! directly ([`UserAnswer::SelfGrade`]). A used hint downgrades the rating one
//! step before FSRS sees it.
//!
//! Staleness (FORMAT.md §7): exercises are hashed **once at construction**
//! (`Engine::new` builds an `exercise_key → content hash` cache); a stored
//! row whose content hash differs from the current one keeps its attempt
//! history but gets a brand-new schedule (a simple reset — a pure text tweak
//! therefore also resets the schedule; the docs keep the check coarse on
//! purpose). Course files are not re-read mid-session, so a *fresh* engine
//! is what picks up edits.
//!
//! Determinism (CONVENTIONS): all display shuffling goes through
//! `StdRng::seed_from_u64(seed)`; the seed is handed back in [`NextUp::seed`]
//! and stored on the [`Attempt`], so a session replays exactly.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Context;
use chrono::{DateTime, Utc};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{RngExt, SeedableRng};
use rusqlite::Connection;
use uuid::Uuid;

use crate::grading::{Grade, UserAnswer, grade};
use crate::hash::{content_hash, course_hash, course_hash_of_content, lesson_content_hash};
use crate::model::course::{Course, Exercise, ExerciseKind, Lesson};
use crate::model::progress::{
    Attempt, LessonState, Rating, Session, SrsState, exercise_key, lesson_key,
};
use crate::storage::db;
use crate::storage::orphan::prune_orphans;
use crate::storage::repo::{
    AttemptRepository, CourseMetaRepository, ExclusionRepository, LessonRepository,
    PrefsRepository, SessionRepository, SqliteAttempts, SqliteCourseMeta, SqliteExclusions,
    SqliteLessons, SqlitePrefs, SqliteSessions, SqliteSrs, SrsRepository, is_stale,
};

use super::scheduler::{self, SchedulerConfig, Selection};

/// Everything a UI needs to present one exercise.
///
/// The shuffles are *presentation* only: `display_options` / `display_items`
/// / `display_lefts` / `display_rights` hold **original indices in display
/// order** (position 0 in the vector = first shown, value = index into the
/// exercise's own `options` / `items` / `pairs`). Grading always consumes
/// original indices, so a UI maps display position → original index itself.
#[derive(Debug, Clone)]
pub struct NextUp {
    /// Id of the course the exercise belongs to.
    pub course_id: String,
    /// `"<course_id>:<exercise_id>"` storage key.
    pub exercise_key: String,
    /// True when this is the exercise's first introduction (not a review).
    pub is_new: bool,
    /// The full exercise content (clone — the engine keeps no borrow alive).
    pub exercise: Exercise,
    /// `multiple_choice` / `multi_select`: original option indices in display
    /// order.
    pub display_options: Option<Vec<usize>>,
    /// `order`: original item indices in display order.
    pub display_items: Option<Vec<usize>>,
    /// `match`: original left indices (rows) in display order.
    pub display_lefts: Option<Vec<usize>>,
    /// `match`: original right indices (options) in display order.
    pub display_rights: Option<Vec<usize>>,
    /// The `StdRng` seed the display shuffles were generated from; stored on
    /// the [`Attempt`] for reproducibility.
    pub seed: u64,
    /// True when the exercise was served by the adaptive feed (practice
    /// mode): it is not due yet, but its predicted retrievability has
    /// already decayed below the recall target — a "weak spot" reviewed
    /// early. The GUI badges these; `is_new` and `early` are exclusive.
    pub early: bool,
    /// True when [`NextUp::early`] was earned by the *weak-spot rule*
    /// (below the recall threshold, or failed at least once) rather than
    /// by the filler stage (resolved exercises fed at high
    /// retrievability). Presentation only.
    pub weak: bool,
}

/// One graded attempt's outcome, ready to render.
///
/// `rating` is the rating *applied* to FSRS — i.e. after the one-step hint
/// downgrade, if a hint was used.
#[derive(Debug, Clone)]
pub struct Feedback<'a> {
    /// Only [`Grade::Correct`] counts as correct (flashcards: always true —
    /// they are self-graded).
    pub correct: bool,
    /// The grader's raw verdict.
    pub grade: Grade,
    /// The rating applied to FSRS (post hint-downgrade).
    pub rating: Rating,
    /// Whether a hint was used for this attempt.
    pub hinted: bool,
    /// The exercise's explanation, borrowed from the engine's course content.
    pub explanation: Option<&'a str>,
    /// New inter-review interval in days after this attempt.
    pub interval_days: f64,
    /// New due timestamp after this attempt.
    pub due: DateTime<Utc>,
    /// Human-readable correct answer for the kinds that have one
    /// (choice / order / match / numeric / fill_blank / free_text);
    /// `None` for `flashcard`. For `free_text` this is the *primary*
    /// candidate — the full list rides in [`Feedback::correct_answer_parts`].
    pub correct_answer: Option<String>,
    /// Every accepted answer candidate for display (the
    /// [`correct_answer_parts`] twin of `correct_answer`): `free_text`
    /// carries all variants — the UIs show the first and fold the rest;
    /// the other kinds carry their single canonical answer. `None` for
    /// `flashcard`.
    pub correct_answer_parts: Option<Vec<String>>,
    /// Human-readable rendering of what the *user* answered (the twin of
    /// [`correct_answer`]); `None` for `flashcard` (self-graded) and when
    /// the answer shape carries no displayable text.
    pub user_answer: Option<String>,
}

/// The session state machine: courses + storage + FSRS config + seed source.
///
/// Construct with [`Engine::new`] (`db_path = None` ⇒ in-memory database,
/// for tests and throwaway GUI sessions). Drive it with [`Engine::next`] /
/// [`Engine::submit`]; it never touches stdin/stdout.
pub struct Engine {
    courses: Vec<Course>,
    conn: Connection,
    config: SchedulerConfig,
    /// `exercise_key` → content hash, computed **once** at construction
    /// ([`build_hash_cache`](Self::build_hash_cache)). `content_hash`
    /// serializes the exercise to TOML, so recomputing it per `next()`
    /// made a full session O(n²).
    hashes: HashMap<String, String>,
    /// `lesson_key` → content hash, computed once at construction like
    /// [`Engine::hashes`] — powers the "updated since you read this" badge
    /// (FORMAT.md §3) and the `lesson_state` rows.
    lesson_hashes: HashMap<String, String>,
    /// Anchor for `due` computation and attempt timestamps — `Utc::now()`
    /// unless [`Engine::set_now`] overrides it (tests, replays).
    now: DateTime<Utc>,
    /// `Some(ts)` once [`Engine::set_now`] pinned the clock; while pinned,
    /// [`Engine::tick`](Self::tick) leaves `now` alone so test fast-forwards
    /// stay deterministic.
    now_override: Option<DateTime<Utc>>,
    /// Seed source for presentation shuffles (CONVENTIONS "determinism").
    rng: StdRng,
    /// Introductions served this session — caps at `config.daily_new`.
    new_served: u32,
    /// Attempts graded this session. [`Engine::end_session`] drops the
    /// session record when it is zero (a session that served nothing —
    /// e.g. "Exercise" on an already finished course — leaves no empty row
    /// in the history).
    submits: usize,
    /// The exercise [`Engine::submit`] grades against; set by [`Engine::next`],
    /// replaced by the next [`Engine::next`]. Kept alive so [`Feedback`] can
    /// borrow the explanation from it.
    current: Option<Current>,
    /// Whether the [`Current`] exercise was already graded — a second
    /// [`Engine::submit`] without an intervening [`Engine::next`] would
    /// otherwise re-apply an FSRS review *and* insert a second attempt
    /// (double-counting the rep).
    graded: bool,
    /// Id of the recorded [`Session`](crate::model::progress::Session) this
    /// engine stamps its attempts with; set by [`Engine::begin_session`].
    session_id: Option<String>,
    /// Whether the session stamped by `session_id` was already closed by
    /// [`Engine::end_session`] — `end_session` is then a no-op instead of
    /// re-stamping (or, for a zero-attempt session, deleting an already
    /// ended record). [`Engine::begin_session`] relies on this so a
    /// *previous, properly ended* session survives the new begin.
    session_closed: bool,
    /// Practice (adaptive-feed) configuration; `None` = a plain session
    /// where [`Engine::next`] follows the regular queue policy only.
    practice: Option<PracticeConfig>,
    /// In-session seen set for the adaptive feed (loop prevention): keys
    /// the feed already served. Cleared by [`Engine::start_practice`].
    seen: HashSet<String>,
    /// Repeat-until-correct: the pending exercise was answered *not
    /// quite* correct, so the next [`Engine::next`] re-serves the same
    /// exercise (fresh presentation seed) before any queue selection.
    /// Set by a non-correct [`Engine::submit`], consumed by `next`.
    repeat_pending: bool,
}

/// Bookkeeping for the pending [`Engine::submit`].
struct Current {
    course_id: String,
    exercise_key: String,
    exercise: Exercise,
    seed: u64,
    /// The presentation flags of the last serve — a repeat-until-correct
    /// re-serve keeps them, so a weak-spot exercise still wears its badge
    /// on the repeat.
    early: bool,
    weak: bool,
}

/// How a practice (adaptive-feed) session ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PracticeGoal {
    /// Stop after this many graded attempts.
    Attempts(usize),
    /// Stop on natural exhaustion: the weak-spot pool is empty (every
    /// introduced exercise's predicted retrievability is at/above the
    /// recall target, or was already served this round).
    ClearWeak,
    /// Never stop on its own: the weak-spot feed (then the filler) keeps
    /// serving the most-likely-to-be-forgotten exercises until the user
    /// ends the session.
    Infinite,
}

/// One practice session's adaptive-feed configuration
/// ([`Engine::start_practice`]).
#[derive(Debug, Clone, Copy)]
pub struct PracticeConfig {
    /// When the feed stops.
    pub goal: PracticeGoal,
    /// Interleave eligible *new* exercises after the weak-spot feed
    /// (prerequisite gate + `daily_new` cap still apply).
    pub include_new: bool,
}

impl Engine {
    /// Build an engine over `courses`, backed by the SQLite file at `db_path`
    /// (parent directories created) or an in-memory database when `None`.
    ///
    /// Upserts `course_meta` rows for every course so the `srs_state`
    /// foreign key is satisfied.
    pub fn new(courses: Vec<Course>, db_path: Option<&Path>) -> anyhow::Result<Self> {
        let conn = match db_path {
            Some(path) => db::open(path).context("opening database")?,
            None => db::open_in_memory()?,
        };
        let mut engine = Self {
            courses,
            conn,
            config: SchedulerConfig::default(),
            now: Utc::now(),
            now_override: None,
            rng: StdRng::from_rng(&mut rand::rng()),
            new_served: 0,
            submits: 0,
            current: None,
            graded: false,
            session_id: None,
            session_closed: true,
            practice: None,
            seen: HashSet::new(),
            repeat_pending: false,
            hashes: HashMap::new(),
            lesson_hashes: HashMap::new(),
        };
        // One hashing pass for the whole engine lifetime: the cache feeds
        // `sync_course_meta`, the staleness reset and every served exercise.
        engine.build_hash_cache();
        engine.build_lesson_hash_cache();
        engine.sync_course_meta()?;
        engine.refresh_staleness()?;
        // Drop schedule/read rows the course files no longer explain (a
        // deleted exercise, a merge rename, a removed course file) — the
        // same cleanup `learn reset` prunes, run once at startup so the
        // selection never trips over an orphan row. Attempts and session
        // history are append-only and never pruned here.
        prune_orphans(&engine.courses, &engine.conn)?;
        Ok(engine)
    }

    /// Record a new session row (started now, covering every loaded course)
    /// and stamp it onto every subsequent [`Engine::submit`] attempt.
    ///
    /// Returns the session id (UUID v4). Calling this while a previous
    /// session is still open on this engine ends that one first (stamped,
    /// or deleted when it recorded no attempts) — earlier attempts keep
    /// the first session's id.
    pub fn begin_session(&mut self) -> anyhow::Result<String> {
        self.tick();
        // Close a session left *open* on this engine (a GUI jump-to-review
        // after an unfinished session) so it cannot linger with
        // `ended_at = NULL` forever. A session this engine already closed
        // is untouched — `end_session` is idempotent.
        self.end_session()?;
        let id = Uuid::new_v4().to_string();
        self.submits = 0;
        self.repeat_pending = false;
        self.session_closed = false;
        let course_ids: Vec<String> = self.courses.iter().map(|c| c.meta.id.clone()).collect();
        SqliteSessions::new(&self.conn).insert(&Session {
            id: id.clone(),
            started_at: self.now,
            ended_at: None,
            course_ids,
        })?;
        self.session_id = Some(id.clone());
        Ok(id)
    }

    /// Stamp `ended_at` (now) on the session [`Engine::begin_session`]
    /// started. No-op when no session was begun **or when this engine
    /// already closed it** — a second `end_session` must not re-stamp (and
    /// must not delete) the record.
    ///
    /// A session with **zero attempts** is *deleted* instead of stamped —
    /// opening a course that has nothing due/new leaves no empty row in
    /// the history.
    pub fn end_session(&mut self) -> anyhow::Result<()> {
        self.tick();
        let Some(id) = self.session_id.clone() else {
            return Ok(());
        };
        if self.session_closed {
            return Ok(());
        }
        let sessions = SqliteSessions::new(&self.conn);
        if self.submits == 0 {
            sessions.delete(&id)?;
        } else {
            sessions.end(&id, self.now)?;
        }
        self.session_closed = true;
        self.submits = 0;
        Ok(())
    }

    /// The id of the session currently being recorded, if any.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// Load the persisted FSRS knobs from the `prefs` table (the GUI's
    /// Settings screen), falling back to defaults for missing keys.
    ///
    /// Call once after [`Engine::new`]; the knobs then apply to every
    /// selection/review of this engine. The CLI does the same, so CLI and
    /// GUI sessions schedule identically.
    pub fn apply_stored_config(&mut self) -> anyhow::Result<()> {
        self.config = stored_config(&self.conn);
        Ok(())
    }

    /// Serve one *specific* exercise (the GUI course browser's "Review"
    /// button): same [`serve`] machinery as [`Engine::next`], but skipping
    /// queue selection. Staleness was already refreshed at construction;
    /// `is_new` reflects whether the exercise was already introduced.
    ///
    /// Errors when the course or exercise id is not among the loaded ones.
    pub fn study(&mut self, course_id: &str, exercise_id: &str) -> anyhow::Result<NextUp> {
        let course = self
            .courses
            .iter()
            .find(|c| c.meta.id == course_id)
            .with_context(|| format!("course `{course_id}` is not loaded"))?;
        let exercise = course
            .exercise(exercise_id)
            .cloned()
            .with_context(|| format!("exercise `{course_id}:{exercise_id}` not found"))?;
        let key = exercise_key(course_id, exercise_id);
        let introduced = SqliteSrs::new(&self.conn)
            .get(&key)?
            .is_some_and(|s| s.introduced);
        self.serve(course_id, &exercise, !introduced, false, false)
    }

    /// Switch the engine into practice (adaptive-feed) mode (M8): from now
    /// on, [`Engine::next`] serves due reviews first, then the *weak-spot
    /// feed* — introduced exercises ordered by ascending predicted
    /// retrievability (the loop-prevention seen set makes each exercise
    /// appear at most once per round) — then eligible new introductions
    /// when `include_new`.
    ///
    /// Call after [`Engine::begin_session`] (the `Attempts` goal counts
    /// attempts graded in the recorded session). The seen set is cleared,
    /// so each practice run starts from a full pool.
    pub fn start_practice(&mut self, goal: PracticeGoal, include_new: bool) {
        self.practice = Some(PracticeConfig { goal, include_new });
        self.seen.clear();
        self.repeat_pending = false;
    }

    /// The practice configuration in effect, if this engine runs practice
    /// mode.
    pub fn practice(&self) -> Option<&PracticeConfig> {
        self.practice.as_ref()
    }

    /// `(attempts graded, target)` when an [`PracticeGoal::Attempts`] goal
    /// is active — the GUI's progress readout. `None` for plain sessions
    /// and for [`PracticeGoal::ClearWeak`] (no fixed target).
    pub fn practice_progress(&self) -> Option<(usize, usize)> {
        match self.practice.as_ref()?.goal {
            PracticeGoal::Attempts(n) => Some((self.submits, n)),
            PracticeGoal::ClearWeak | PracticeGoal::Infinite => None,
        }
    }

    /// Replace the seed source with `StdRng::seed_from_u64(seed)` — makes
    /// every presentation shuffle (and therefore [`NextUp::seed`])
    /// deterministic, for tests and replays.
    pub fn with_seed(self, seed: u64) -> Self {
        let mut engine = self;
        engine.rng = StdRng::seed_from_u64(seed);
        engine
    }

    /// The loaded courses, in load order.
    pub fn courses(&self) -> &[Course] {
        &self.courses
    }

    /// The FSRS configuration in effect.
    pub fn config(&self) -> &SchedulerConfig {
        &self.config
    }

    /// Mutable access to the FSRS configuration (e.g. `daily_new` caps in
    /// tests). Callers own the validation — [`stored_config`] enforces the
    /// `desired_retention` range (0.5..=0.99) when loading the prefs, and
    /// the GUI's knob widgets clamp their own ranges.
    pub fn config_mut(&mut self) -> &mut SchedulerConfig {
        &mut self.config
    }

    /// The timestamp `next`/`submit` anchor to.
    pub fn now(&self) -> DateTime<Utc> {
        self.now
    }

    /// Override the clock — tests fast-forward to make reviews due without
    /// sleeping. The override *pins* the clock: [`Engine::tick`] stops
    /// following wall-clock time, so every later anchor stays deterministic.
    pub fn set_now(&mut self, ts: DateTime<Utc>) {
        self.now = ts;
        self.now_override = Some(ts);
    }

    /// Advance the wall-clock anchor behind [`Engine::begin_session`],
    /// [`Engine::next`], [`Engine::submit`] and [`Engine::end_session`].
    ///
    /// Without it the engine would keep stamping the time it was *built*:
    /// a GUI/CLI session that runs for minutes would record every attempt
    /// with one timestamp and `end_session` an `ended_at` equal to
    /// `started_at` — durations collapsing to 0s. A [`Engine::set_now`]
    /// override wins (tests, replays).
    fn tick(&mut self) {
        if self.now_override.is_none() {
            self.now = Utc::now();
        }
    }

    /// New exercises introduced so far this session (feeds the `daily_new`
    /// cap via [`scheduler::select`]).
    pub fn new_served(&self) -> u32 {
        self.new_served
    }

    /// The stored [`SrsState`] row for an exercise key, if any.
    pub fn state(&self, key: &str) -> anyhow::Result<Option<SrsState>> {
        Ok(SqliteSrs::new(&self.conn).get(key)?)
    }

    /// Every stored [`SrsState`] row, ordered by key.
    pub fn states(&self) -> anyhow::Result<Vec<SrsState>> {
        Ok(SqliteSrs::new(&self.conn).all()?)
    }

    /// The full append-only attempt log, oldest first.
    pub fn attempts(&self) -> anyhow::Result<Vec<Attempt>> {
        Ok(SqliteAttempts::new(&self.conn).all()?)
    }

    // ------------------------------------------------------------- lessons

    /// The stored [`LessonState`] row for one lesson (read state), if any —
    /// `None` means the lesson is unread.
    pub fn lesson_state(
        &self,
        course_id: &str,
        lesson_id: &str,
    ) -> anyhow::Result<Option<LessonState>> {
        Ok(SqliteLessons::new(&self.conn).get(&lesson_key(course_id, lesson_id))?)
    }

    /// Whether a lesson is read.
    pub fn lesson_read(&self, course_id: &str, lesson_id: &str) -> anyhow::Result<bool> {
        Ok(SqliteLessons::new(&self.conn)
            .get(&lesson_key(course_id, lesson_id))?
            .is_some())
    }

    /// Mark a lesson read — the engine's entry point into
    /// [`write_lesson_read`], the shared write side of the read/unread
    /// tracking (FORMAT.md §3): idempotent, stamping [`Engine::now`] and
    /// the lesson's *current* content hash (re-reading after an edit
    /// clears the "updated" badge).
    pub fn mark_read(&mut self, course_id: &str, lesson_id: &str) -> anyhow::Result<()> {
        self.tick();
        write_lesson_read(
            &self.courses,
            &self.conn,
            course_id,
            lesson_id,
            true,
            self.now,
        )
    }

    /// Mark a lesson unread again (deletes its read row; a never-read
    /// lesson is a no-op).
    pub fn mark_unread(&mut self, course_id: &str, lesson_id: &str) -> anyhow::Result<()> {
        write_lesson_read(
            &self.courses,
            &self.conn,
            course_id,
            lesson_id,
            false,
            self.now,
        )
    }

    /// Every stored [`LessonState`] row (the read lessons), ordered by key.
    pub fn lesson_states(&self) -> anyhow::Result<Vec<LessonState>> {
        Ok(SqliteLessons::new(&self.conn).all()?)
    }

    // ------------------------------------------------------- exclusions

    /// Whether `exercise_key` is excluded from the feed (the exercise
    /// page's Exclude button — an exercise that looks wrong or broken).
    pub fn is_excluded(&self, exercise_key: &str) -> bool {
        SqliteExclusions::new(&self.conn)
            .contains(exercise_key)
            .unwrap_or(false)
    }

    /// Every excluded exercise key, ordered by key.
    pub fn excluded_keys(&self) -> anyhow::Result<Vec<String>> {
        Ok(SqliteExclusions::new(&self.conn).all_keys()?)
    }

    /// The excluded keys as a lookup set (the selection's filter).
    fn excluded_key_set(&self) -> anyhow::Result<HashSet<String>> {
        Ok(self.excluded_keys()?.into_iter().collect())
    }

    /// Mark one exercise excluded (`true`) or included again (`false`) —
    /// the write side of the Exclude/Include toggle. The selection reads
    /// the row per call, so the change takes effect on the very next
    /// [`Engine::next`].
    pub fn set_excluded(
        &self,
        course_id: &str,
        exercise_id: &str,
        excluded: bool,
    ) -> anyhow::Result<()> {
        let key = exercise_key(course_id, exercise_id);
        let repo = SqliteExclusions::new(&self.conn);
        if excluded {
            repo.insert(&key, course_id)?;
        } else {
            repo.delete(&key)?;
        }
        Ok(())
    }

    /// The read lesson **ids** of one course (the gating half of the
    /// prerequisite rule — [`scheduler::next_introducible`]); keys are
    /// stripped back to the lesson id.
    fn read_lesson_ids(&self, course_id: &str) -> anyhow::Result<HashSet<String>> {
        Ok(SqliteLessons::new(&self.conn)
            .for_course(course_id)?
            .into_iter()
            .filter_map(|s| {
                s.lesson_key
                    .split_once(':')
                    .map(|(_, lesson)| lesson.to_string())
            })
            .collect())
    }

    /// Pick and present the next exercise: due reviews first (overdue-first),
    /// then new introductions while `new_served < config.daily_new`.
    ///
    /// On first sight (or after a content-hash change) the exercise gets a
    /// fresh [`SrsState`] — current content hash, FSRS memory seeded on the
    /// first review — upserted before serving. Courses are scanned in load
    /// order. [`None`] means the session is done: nothing due, nothing
    /// eligible.
    ///
    /// In practice mode ([`Engine::start_practice`]) the selection follows
    /// [`Engine::next_practice`] instead: due reviews → weak-spot feed →
    /// (opt-in) new introductions, with the goal as the stop condition.
    #[allow(clippy::should_implement_trait)] // session vocabulary, not Iterator
    pub fn next(&mut self) -> anyhow::Result<Option<NextUp>> {
        self.tick();
        // Repeat-until-correct: a not-quite-correct answer keeps the
        // exercise on stage — re-serve it (a fresh presentation seed,
        // so the display shuffle differs) before any queue selection.
        if self.repeat_pending && self.current.is_some() {
            self.repeat_pending = false;
            let current = self.current.as_ref().expect("just checked");
            let course_id = current.course_id.clone();
            let exercise = current.exercise.clone();
            let (early, weak) = (current.early, current.weak);
            return self
                .serve(&course_id, &exercise, false, early, weak)
                .map(Some);
        }
        // Staleness was reset once at construction (`Engine::new`); the
        // per-call re-hash it used to do made a session O(n²).
        let excluded = self.excluded_key_set()?;
        if self.practice.is_some() {
            return self.next_practice(&excluded);
        }

        let count = self.courses.len();
        for idx in 0..count {
            let course_id = self.courses[idx].meta.id.clone();
            let states = SqliteSrs::new(&self.conn).for_course(&course_id)?;
            let read_lessons = self.read_lesson_ids(&course_id)?;
            let selection = scheduler::select(
                &self.courses[idx],
                &states,
                &read_lessons,
                &excluded,
                self.now,
                self.new_served,
                &self.config,
            );
            let (exercise, is_new) = match selection {
                Selection::Done => continue,
                Selection::New(ex) => (ex.clone(), true),
                Selection::Review(ex) => (ex.clone(), false),
            };
            return self
                .serve(&course_id, &exercise, is_new, false, false)
                .map(Some);
        }
        Ok(None)
    }

    /// Practice-mode selection (M8): the adaptive feed's stages.
    ///
    /// 1. **Due reviews** — the regular queue (overdue-first), unchanged.
    /// 2. **Weak-spot feed** — [`scheduler::adaptive_order`] over *all*
    ///    loaded courses' states (retrievability is comparable across
    ///    courses): introduced exercises that are unresolved this session
    ///    (or resolved ones whose retrievability has decayed below the
    ///    threshold again), ranked weakest-first with a failure pull and
    ///    per-call noise — a failed exercise is fed more often, but never
    ///    monopolises the session. A failed attempt re-queues the
    ///    exercise (`Engine::submit` drops it from the seen set) until it
    ///    is answered right. Excluded exercises are out of the pool.
    /// 3. **New introductions** — only with `include_new`; the prerequisite
    ///    gate and the `daily_new` cap still apply.
    /// 4. **Filler** (Attempts / Infinite goals) — the same ranking
    ///    without the seen set: when the unresolved pool and new
    ///    introductions run out, a goal without natural exhaustion keeps
    ///    feeding at high retrievability instead of stalling.
    ///
    /// [`ClearWeak`](PracticeGoal::ClearWeak) ends the session on natural
    /// exhaustion (every introduced exercise resolved);
    /// [`Attempts`](PracticeGoal::Attempts)(N) ends after N graded
    /// attempts; [`Infinite`](PracticeGoal::Infinite) never ends on its
    /// own.
    fn next_practice(&mut self, excluded: &HashSet<String>) -> anyhow::Result<Option<NextUp>> {
        // Goal check: an `Attempts(n)` goal ends the session once n
        // attempts are graded (`ClearWeak` ends when the pool empties).
        if let Some(PracticeConfig {
            goal: PracticeGoal::Attempts(n),
            ..
        }) = self.practice
            && self.submits >= n
        {
            return Ok(None);
        }

        // Stage 1: due reviews (courses in load order, overdue-first).
        let count = self.courses.len();
        for idx in 0..count {
            let course_id = self.courses[idx].meta.id.clone();
            let states = SqliteSrs::new(&self.conn).for_course(&course_id)?;
            let read_lessons = self.read_lesson_ids(&course_id)?;
            let selection = scheduler::select(
                &self.courses[idx],
                &states,
                &read_lessons,
                excluded,
                self.now,
                self.new_served,
                &self.config,
            );
            if let Selection::Review(ex) = selection {
                let exercise = ex.clone();
                return self
                    .serve(&course_id, &exercise, false, false, false)
                    .map(Some);
            }
        }

        // Stage 2: the weak-spot feed — unresolved exercises plus any
        // resolved one whose retrievability decayed below the threshold
        // again, ranked weakest-first with noise and a failure pull
        // (M8): a failed exercise is fed more often, but never
        // monopolises the session. Excluded exercises never enter the
        // pool (neither here nor in the stage-4 filler below, which
        // re-ranks the same filtered set).
        let threshold = self.config.desired_retention;
        let mut states = Vec::new();
        for course in &self.courses {
            states.extend(SqliteSrs::new(&self.conn).for_course(&course.meta.id)?);
        }
        states.retain(|s| !excluded.contains(&s.exercise_key));
        let wrongs = SqliteAttempts::new(&self.conn).wrong_counts()?;
        let order = scheduler::adaptive_order(
            &states,
            self.now,
            &self.seen,
            threshold,
            &wrongs,
            &mut self.rng,
        );

        // Natural exhaustion (ClearWeak): nothing left that is weak or
        // unresolved. New introductions and the filler stage may still
        // run.
        let exhausted = self
            .practice
            .is_some_and(|p| p.goal == PracticeGoal::ClearWeak)
            && order.is_empty();

        if !exhausted && let Some(nu) = self.serve_feed_item(order.first())? {
            return Ok(Some(nu));
        }

        // Stage 3: new introductions (opt-in). A `ClearWeak` goal ignores
        // the `daily_new` pace cap — the point of the mode is to keep
        // going through the material, not to spend today's new-exercise
        // budget (the session used to end after a few exercises while
        // unintroduced ones remained).
        if self.practice.is_some_and(|p| p.include_new) {
            let cfg = if matches!(
                self.practice,
                Some(PracticeConfig {
                    goal: PracticeGoal::ClearWeak,
                    ..
                })
            ) {
                let mut cfg = self.config.clone();
                cfg.daily_new = u32::MAX;
                cfg
            } else {
                self.config.clone()
            };
            for idx in 0..count {
                let course_id = self.courses[idx].meta.id.clone();
                let states = SqliteSrs::new(&self.conn).for_course(&course_id)?;
                let read_lessons = self.read_lesson_ids(&course_id)?;
                let selection = scheduler::select(
                    &self.courses[idx],
                    &states,
                    &read_lessons,
                    excluded,
                    self.now,
                    self.new_served,
                    &cfg,
                );
                if let Selection::New(ex) = selection {
                    let exercise = ex.clone();
                    return self
                        .serve(&course_id, &exercise, true, false, false)
                        .map(Some);
                }
            }
        }

        // Stage 4 (filler, Attempts/Infinite goals): when the unresolved
        // pool and new introductions run out, a goal without natural
        // exhaustion keeps feeding at high retrievability instead of
        // stalling. Re-ranked without the seen set, so resolved items
        // become plain candidates.
        if matches!(
            self.practice,
            Some(PracticeConfig {
                goal: PracticeGoal::Attempts(_) | PracticeGoal::Infinite,
                ..
            })
        ) {
            let no_seen = HashSet::new();
            let order = scheduler::adaptive_order(
                &states,
                self.now,
                &no_seen,
                threshold,
                &wrongs,
                &mut self.rng,
            );
            if let Some(nu) = self.serve_feed_item(order.first())? {
                return Ok(Some(nu));
            }
        }

        Ok(None)
    }

    /// Serve one adaptive-feed item: record it as seen (loop prevention /
    /// resolved discount) and hand it to [`Engine::serve`] as an early
    /// (weak-spot or filler) presentation. `None` when the item's exercise
    /// is not among the loaded courses (defensive).
    fn serve_feed_item(
        &mut self,
        item: Option<&scheduler::WeakItem>,
    ) -> anyhow::Result<Option<NextUp>> {
        let Some(item) = item else {
            return Ok(None);
        };
        let course = self
            .courses
            .iter()
            .find(|c| c.meta.id == item.course_id)
            .context("feed item references an unloaded course")?;
        let ex_id = item
            .exercise_key
            .split_once(':')
            .map(|(_, e)| e)
            .unwrap_or(item.exercise_key.as_str());
        let Some(exercise) = course.exercise(ex_id).cloned() else {
            return Ok(None);
        };
        self.serve(&item.course_id, &exercise, false, true, item.weak)
            .map(Some)
    }

    /// Grade the answer to the exercise [`Engine::next`] last returned, apply
    /// the FSRS review, append the [`Attempt`], and describe the outcome.
    ///
    /// `hinted` marks that the user consumed at least one hint for this
    /// attempt; the rating is downgraded one step before FSRS sees it
    /// (ARCHITECTURE §4). Grading a second time without an intervening
    /// `next` re-grades the same pending exercise (harmless, but the UI
    /// should not do it).
    pub fn submit(&mut self, answer: &UserAnswer, hinted: bool) -> anyhow::Result<Feedback<'_>> {
        self.tick();
        let current = self
            .current
            .as_ref()
            .context("submit() called before next()")?;
        if self.graded {
            anyhow::bail!(
                "exercise `{}` was already graded — call next() before submitting again",
                current.exercise_key
            );
        }
        let exercise = &current.exercise;

        let verdict = grade(exercise, answer);
        let srs = SqliteSrs::new(&self.conn);

        // Defensive: a missing row (shouldn't happen — `next` upserts) grades
        // against a fresh state.
        let hash = self.hash_for(&current.course_id, exercise);
        let state = srs.get(&current.exercise_key)?.unwrap_or_else(|| {
            SrsState::new(current.exercise_key.clone(), &current.course_id, &hash)
        });

        let (rating, correct) = match answer {
            UserAnswer::SelfGrade(r) => (*r, true),
            _ => (map_grade(verdict, state.lapses), verdict.is_correct()),
        };
        // Hint penalty: one step down before the FSRS mapping (ARCHITECTURE §4).
        let effective = if hinted { rating.downgrade() } else { rating };

        let next_state = scheduler::review(&state, effective, self.now, &self.config)?;
        srs.upsert(&next_state)?;

        // Anki-style learn-ahead (M8): a *failed* attempt (not graded
        // correct) re-queues the exercise into the practice feed so it
        // comes back before moving on — repeats until the user gets it
        // right. (The state's own lapse signal is too weak: a second
        // wrong maps to `Hard`, which reads as a success.)
        if self.practice.is_some() && !verdict.is_correct() {
            self.seen.remove(&current.exercise_key);
        }
        // Repeat-until-correct: the next `next()` re-serves this very
        // exercise (fresh seed) until the answer is correct — in plain
        // sessions and practice alike.
        self.repeat_pending = !verdict.is_correct();

        let attempt = Attempt {
            id: Uuid::new_v4().to_string(),
            exercise_key: current.exercise_key.clone(),
            session_id: self.session_id.clone(),
            ts: self.now,
            answer: serde_json::to_string(answer).context("serializing the answer")?,
            correct,
            quality: effective.quality(),
            rating: effective,
            hinted,
            seed: current.seed,
        };
        SqliteAttempts::new(&self.conn).insert(&attempt)?;
        self.submits += 1;
        self.graded = true;

        Ok(Feedback {
            correct,
            grade: verdict,
            rating: effective,
            hinted,
            explanation: exercise.explanation.as_deref(),
            interval_days: next_state.interval_days,
            due: next_state.due,
            correct_answer: correct_answer(exercise),
            correct_answer_parts: correct_answer_parts(exercise),
            user_answer: user_answer(exercise, answer),
        })
    }

    /// Upsert `course_meta` for every course, hashing the concatenation of
    /// the per-exercise **and per-lesson** content hashes as the
    /// course-level hash (the construction-time cache — no re-hashing
    /// here). Lesson ids are disjoint from exercise ids, so the two hash
    /// sets simply join (FORMAT.md §7).
    fn sync_course_meta(&mut self) -> anyhow::Result<()> {
        let repo = SqliteCourseMeta::new(&self.conn);
        for course in &self.courses {
            let hash = course_hash(
                course
                    .exercises
                    .iter()
                    .map(|ex| (ex.id.clone(), self.hash_for(&course.meta.id, ex)))
                    .chain(
                        course
                            .lessons
                            .iter()
                            .map(|l| (l.id.clone(), self.lesson_hash_for(&course.meta.id, l))),
                    ),
            );
            repo.upsert(&course.meta, &hash)
                .with_context(|| format!("syncing course_meta for `{}`", course.meta.id))?;
        }
        Ok(())
    }

    /// Hash every loaded exercise once ([`Engine::hashes`]) — the single
    /// `content_hash` pass a session ever pays for.
    fn build_hash_cache(&mut self) {
        let mut hashes = HashMap::with_capacity(
            self.courses
                .iter()
                .map(|c| c.exercises.len())
                .sum::<usize>(),
        );
        for course in &self.courses {
            for ex in &course.exercises {
                hashes.insert(exercise_key(&course.meta.id, &ex.id), content_hash(ex));
            }
        }
        self.hashes = hashes;
    }

    /// Hash every loaded lesson once ([`Engine::lesson_hashes`]) — the
    /// lesson twin of [`build_hash_cache`](Self::build_hash_cache).
    fn build_lesson_hash_cache(&mut self) {
        let mut hashes =
            HashMap::with_capacity(self.courses.iter().map(|c| c.lessons.len()).sum::<usize>());
        for course in &self.courses {
            for lesson in &course.lessons {
                hashes.insert(
                    lesson_key(&course.meta.id, &lesson.id),
                    lesson_content_hash(lesson),
                );
            }
        }
        self.lesson_hashes = hashes;
    }

    /// The cached content hash for one exercise (defensive: compute on the
    /// spot when the cache lacks the key — it never does for loaded
    /// courses).
    fn hash_for(&self, course_id: &str, exercise: &Exercise) -> String {
        self.hashes
            .get(&exercise_key(course_id, &exercise.id))
            .cloned()
            .unwrap_or_else(|| content_hash(exercise))
    }

    /// The cached content hash for one lesson (defensive fallback like
    /// [`hash_for`](Self::hash_for)).
    fn lesson_hash_for(&self, course_id: &str, lesson: &Lesson) -> String {
        self.lesson_hashes
            .get(&lesson_key(course_id, &lesson.id))
            .cloned()
            .unwrap_or_else(|| lesson_content_hash(lesson))
    }

    /// FORMAT.md §7: replace stale `srs_state` rows (content hash changed)
    /// with fresh ones — attempt history stays, the schedule resets. Runs
    /// once at construction; courses are in-memory from then on, so the
    /// result cannot change mid-session.
    ///
    /// A stale row's *exclusion* is dropped with it: the exercise's
    /// content changed, so the "it looks broken" verdict no longer holds —
    /// a fixed exercise re-enters the feed on its own.
    fn refresh_staleness(&self) -> anyhow::Result<()> {
        let srs = SqliteSrs::new(&self.conn);
        let exclusions = SqliteExclusions::new(&self.conn);
        for course in &self.courses {
            for state in srs.for_course(&course.meta.id)? {
                let ex_id = state
                    .exercise_key
                    .split_once(':')
                    .map(|(_, e)| e)
                    .unwrap_or(state.exercise_key.as_str());
                let Some(exercise) = course.exercise(ex_id) else {
                    continue; // exercise deleted from the course; leave the row.
                };
                let hash = self.hash_for(&course.meta.id, exercise);
                if is_stale(&state.content_hash, &hash) {
                    let fresh = SrsState::new(state.exercise_key.clone(), &course.meta.id, &hash);
                    srs.upsert(&fresh)?;
                    exclusions.delete(&state.exercise_key)?;
                }
            }
        }
        Ok(())
    }

    /// Persist the fresh-or-current state for one served exercise, generate
    /// the presentation seed + shuffles, and record the pending submit.
    /// `early`/`weak` mark an adaptive-feed serving (see [`NextUp`]) —
    /// presentation only; grading and scheduling are identical.
    fn serve(
        &mut self,
        course_id: &str,
        exercise: &Exercise,
        is_new: bool,
        early: bool,
        weak: bool,
    ) -> anyhow::Result<NextUp> {
        let key = exercise_key(course_id, &exercise.id);
        let hash = self.hash_for(course_id, exercise);
        let srs = SqliteSrs::new(&self.conn);

        // First sight ⇒ fresh state (FSRS derives stability/difficulty from
        // the first review). Stale rows were already reset by
        // `refresh_staleness`.
        if srs.get(&key)?.is_none() {
            srs.upsert(&SrsState::new(key.clone(), course_id, &hash))?;
        }

        if is_new {
            self.new_served += 1;
        }
        // Loop prevention: every served exercise enters the in-session
        // seen set; a wrong answer drops it again (`submit`), which is
        // what re-queues failures into the practice feed.
        self.seen.insert(key.clone());

        let seed: u64 = self.rng.random();
        let display_options = match &exercise.kind {
            ExerciseKind::MultipleChoice { options, .. }
            | ExerciseKind::MultiSelect { options, .. } => {
                Some(shuffled_indices(options.len(), seed))
            }
            _ => None,
        };
        let display_items = match &exercise.kind {
            ExerciseKind::Order { items, .. } => Some(shuffled_indices(items.len(), seed)),
            _ => None,
        };
        let (display_lefts, display_rights) = match &exercise.kind {
            ExerciseKind::Match { pairs } => {
                // Two independent permutations from one seed: lefts first,
                // then rights from the same (advanced) rng.
                let mut rng = StdRng::seed_from_u64(seed);
                let mut lefts: Vec<usize> = (0..pairs.len()).collect();
                let mut rights: Vec<usize> = (0..pairs.len()).collect();
                lefts.shuffle(&mut rng);
                rights.shuffle(&mut rng);
                (Some(lefts), Some(rights))
            }
            _ => (None, None),
        };

        self.current = Some(Current {
            course_id: course_id.to_string(),
            exercise_key: key.clone(),
            exercise: exercise.clone(),
            seed,
            early,
            weak,
        });
        self.graded = false;

        Ok(NextUp {
            course_id: course_id.to_string(),
            exercise_key: key,
            is_new,
            early,
            weak,
            exercise: exercise.clone(),
            display_options,
            display_items,
            display_lefts,
            display_rights,
            seed,
        })
    }
}

/// `Correct` ⇒ `Good`, `NearMiss` ⇒ `Hard`, `Partial{≥ 0.5}` ⇒ `Hard`,
/// `Partial{< 0.5}` ⇒ `Again`, `Wrong` ⇒ `Again` before the first lapse else
/// `Hard` (ARCHITECTURE §4).
fn map_grade(verdict: Grade, lapses: u32) -> Rating {
    match verdict {
        Grade::Correct => Rating::Good,
        Grade::NearMiss => Rating::Hard,
        Grade::Partial { score } if score >= 0.5 => Rating::Hard,
        Grade::Partial { .. } => Rating::Again,
        Grade::Wrong => {
            if lapses == 0 {
                Rating::Again
            } else {
                Rating::Hard
            }
        }
    }
}

/// Pref keys holding the persisted FSRS knobs (written by the GUI's
/// Settings screen; missing keys fall back to [`SchedulerConfig::default`]).
pub const PREF_DAILY_NEW: &str = "daily_new";
/// See [`PREF_DAILY_NEW`].
pub const PREF_MASTERY_STREAK: &str = "mastery_streak";
/// FSRS target recall probability (0.5..=0.99); see [`SchedulerConfig`].
pub const PREF_DESIRED_RETENTION: &str = "desired_retention";
/// Pref key holding the GUI theme (`"system"` or a [`ThemeId`](crate)
/// name — the GUI resolves it; the core only stores the string).
pub const PREF_THEME: &str = "theme";
/// Pref keys for the exercise cycle ("fast cycle", DECISIONS.md). The
/// core only stores the strings; the GUI parses them into its setting
/// enums and drives the phase machine with them.
///
/// What the cycle does after a **correct** answer: `"skip"` (auto-advance,
/// a toast carries the verdict) · `"skip_without_explanation"` (auto-advance
/// only when the exercise has no explanation) · `"show"` (always the full
/// feedback screen).
pub const PREF_CYCLE_FEEDBACK: &str = "cycle_feedback";
/// When single-choice kinds (`multiple_choice`, `true_false`) submit:
/// `"clicks_and_keys"` (a pick — mouse or key — submits immediately) ·
/// `"keys_only"` (only digit/T/F picks; mouse picks need the Submit
/// button) · `"off"` (never; Submit/Enter confirms).
pub const PREF_CYCLE_PICK_SUBMIT: &str = "cycle_pick_submit";
/// Focus the answer field when an exercise appears (`"1"`/`"0"`), so text
/// kinds need no click before typing.
pub const PREF_CYCLE_FOCUS: &str = "cycle_focus";

/// Build the [`SchedulerConfig`] persisted in `conn`'s `prefs` table, falling back
/// to defaults per key (and to defaults for unparseable values).
///
/// Shared by the CLI (`learn session`, `learn stats`) and the GUI so both
/// schedule with the same knobs.
/// The shared write side of lesson read/unread tracking (FORMAT.md §3):
/// [`Engine::mark_read`] and the GUI's Read tab — which marks lessons
/// without a session engine at hand — both funnel through here, so the
/// two paths can never disagree.
///
/// On `read`: upserts the course's `course_meta` row (the FK target of
/// `lesson_state`; idempotent — the engine syncs it at construction too)
/// and the `lesson_state` row stamped with the lesson's *current* content
/// hash and `now`. On `!read`: drops the row (a never-read lesson is a
/// no-op). `courses` must be the loaded course set of the database.
pub fn write_lesson_read(
    courses: &[Course],
    conn: &Connection,
    course_id: &str,
    lesson_id: &str,
    read: bool,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let key = lesson_key(course_id, lesson_id);
    if !read {
        SqliteLessons::new(conn).delete(&key)?;
        return Ok(());
    }
    let course = courses
        .iter()
        .find(|c| c.meta.id == course_id)
        .with_context(|| format!("course `{course_id}` is not loaded"))?;
    let lesson = course
        .lesson(lesson_id)
        .with_context(|| format!("lesson `{course_id}:{lesson_id}` not found"))?;
    let course_hash = course_hash_of_content(&course.exercises, &course.lessons);
    SqliteCourseMeta::new(conn).upsert(&course.meta, &course_hash)?;
    SqliteLessons::new(conn).upsert(&LessonState {
        lesson_key: key,
        course_id: course_id.to_string(),
        content_hash: lesson_content_hash(lesson),
        read_at: now,
    })?;
    Ok(())
}

pub fn stored_config(conn: &rusqlite::Connection) -> SchedulerConfig {
    let prefs = SqlitePrefs::new(conn);
    let mut cfg = SchedulerConfig::default();
    if let Ok(Some(v)) = prefs.get(PREF_DAILY_NEW)
        && let Ok(n) = v.trim().parse()
    {
        cfg.daily_new = n;
    }
    if let Ok(Some(v)) = prefs.get(PREF_MASTERY_STREAK)
        && let Ok(n) = v.trim().parse()
    {
        cfg.mastery_streak = n;
    }
    if let Ok(Some(v)) = prefs.get(PREF_DESIRED_RETENTION)
        && let Ok(f) = v.trim().parse::<f32>()
        && (0.5..=0.99).contains(&f)
    {
        cfg.desired_retention = f;
    }
    cfg
}

/// Human-readable correct answer per kind; `None` for `flashcard` (the
/// back is revealed by its own Reveal button). Shared with the GUI's
/// "Show answer" aid.
pub fn correct_answer(exercise: &Exercise) -> Option<String> {
    match &exercise.kind {
        ExerciseKind::MultipleChoice { answer, .. } => Some(answer.clone()),
        ExerciseKind::MultiSelect { answers, .. } => Some(answers.join(", ")),
        ExerciseKind::TrueFalse { answer } => Some(answer.to_string()),
        ExerciseKind::Numeric { answer, unit, .. } => Some(match unit {
            Some(u) => format!("{answer} {u}"),
            None => format!("{answer}"),
        }),
        ExerciseKind::Order { answer, .. } => Some(answer.join(" → ")),
        ExerciseKind::Match { pairs } => Some(
            pairs
                .iter()
                .map(|p| format!("{} = {}", p.left, p.right))
                .collect::<Vec<_>>()
                .join("; "),
        ),
        ExerciseKind::FillBlank { slots, .. } => Some(
            slots
                .iter()
                .map(|s| s.answers.first().map(String::as_str).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        ExerciseKind::FreeText { answers, .. } => answers.first().cloned(),
        ExerciseKind::Flashcard { .. } => None,
    }
}

/// Every accepted answer candidate for display — the [`correct_answer`]
/// twin that keeps the full candidate list instead of collapsing it to
/// one line. `free_text` returns all accepted variants (the first is the
/// primary answer, the rest render under a fold in the UIs); every other
/// kind carries its single canonical answer. `None` for `flashcard`.
pub fn correct_answer_parts(exercise: &Exercise) -> Option<Vec<String>> {
    match &exercise.kind {
        ExerciseKind::FreeText { answers, .. } => Some(answers.clone()),
        _ => correct_answer(exercise).map(|first| vec![first]),
    }
}

/// Human-readable rendering of what the *user* answered — the twin of
/// [`correct_answer`], for the feedback screen's "your answer" line.
/// `None` for `flashcard` (self-graded: the rating carries the signal) and
/// when the answer shape carries no displayable text.
///
/// [`UserAnswer::Choice`] / [`UserAnswer::Choices`] carry **canonical**
/// option indices (the display-number → original-index remap happens in
/// [`parse_with_display`](crate::parse::parse_with_display) and the GUI's
/// `answer_for` before the engine sees the answer), so they index
/// `options` directly.
pub fn user_answer(exercise: &Exercise, answer: &UserAnswer) -> Option<String> {
    // Canonical option index → the option's text (choice kinds only).
    let option_text = |idx: usize| -> Option<String> {
        match &exercise.kind {
            ExerciseKind::MultipleChoice { options, .. }
            | ExerciseKind::MultiSelect { options, .. } => options.get(idx).cloned(),
            _ => None,
        }
    };
    let text = match answer {
        UserAnswer::Choice(idx) => option_text(*idx)?,
        UserAnswer::Choices(idxs) => {
            let parts: Option<Vec<String>> = idxs.iter().map(|i| option_text(*i)).collect();
            parts?.join(", ")
        }
        UserAnswer::Bool(b) => b.to_string(),
        UserAnswer::Number(n) => format!("{n}"),
        // One entry per blank (fill_blank) or a single entry (free_text):
        // the same joined rendering the correct answer uses.
        UserAnswer::Texts(entries) => entries.join(", "),
        UserAnswer::Order(items) => items.join(" → "),
        // The user's right-hand string per canonical pair — render with
        // the pair's left so the line reads like the answer key.
        UserAnswer::Match(rights) => match &exercise.kind {
            ExerciseKind::Match { pairs } => pairs
                .iter()
                .zip(rights.iter())
                .map(|(p, r)| format!("{} = {}", p.left, r))
                .collect::<Vec<_>>()
                .join("; "),
            _ => rights.join("; "),
        },
        UserAnswer::SelfGrade(_) => return None,
    };
    Some(text)
}

/// A seeded permutation of `0..n` (CONVENTIONS: every shuffle through
/// `StdRng::seed_from_u64`).
fn shuffled_indices(n: usize, seed: u64) -> Vec<usize> {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut v: Vec<usize> = (0..n).collect();
    v.shuffle(&mut rng);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::load_str;
    use std::path::PathBuf;

    const MINI: &str = r#"
        [course]
        id = "mini"
        title = "Mini"
        [[exercise]]
        id = "e1"
        kind = "true_false"
        prompt = "q1"
        explanation = "x"
        answer = true
        difficulty = 1
        [[exercise]]
        id = "e2"
        kind = "true_false"
        answer = false
        explanation = "x"
        prompt = "q2"
        difficulty = 1
        prerequisites = ["e1"]
    "#;

    fn mini() -> Course {
        load_str(&PathBuf::from("mini.toml"), MINI).expect("mini course")
    }

    fn engine() -> Engine {
        Engine::new(vec![mini()], None).expect("engine")
    }

    #[test]
    fn first_serve_introduces_and_persists_fresh_state() {
        let mut e = engine();
        let nu = e.next().expect("next").expect("some exercise");
        assert_eq!(nu.exercise.id, "e1");
        assert!(nu.is_new);
        let st = e.state("mini:e1").expect("state").expect("row");
        assert!(!st.introduced, "introduction happens on submit, not serve");
        assert_eq!(st.content_hash, content_hash(&nu.exercise));
        assert_eq!(
            st.stability, 0.0,
            "FSRS memory is seeded on the first review"
        );
        assert_eq!(st.last_review, None);
    }

    #[test]
    fn correct_first_review_introduces_with_good() {
        let mut e = engine();
        e.next().expect("next").expect("some exercise");
        let fb = e.submit(&UserAnswer::Bool(true), false).expect("submit");
        assert!(fb.correct);
        assert_eq!(fb.rating, Rating::Good);
        assert!(fb.interval_days > 0.0);
        assert!(
            fb.due > e.now(),
            "a correct first review schedules the future"
        );
        let st = e.state("mini:e1").expect("state").expect("row");
        assert_eq!(st.reps, 1);
        assert_eq!(st.consecutive_correct, 1);
        assert!(st.introduced);
        assert!(st.stability > 0.0);
    }

    #[test]
    fn wrong_before_first_lapse_is_again_after_lapse_is_hard() {
        let mut e = engine();
        e.next().expect("next");
        let fb = e.submit(&UserAnswer::Bool(false), false).expect("submit");
        assert_eq!(fb.rating, Rating::Again); // lapses == 0
        let st = e.state("mini:e1").expect("state").expect("row");
        assert_eq!(st.lapses, 1);
        // Now due again in a day; wrong a second time ⇒ Hard (lapses ≥ 1).
        e.set_now(e.now() + chrono::Duration::days(1));
        let nu = e.next().expect("next").expect("review");
        assert!(!nu.is_new);
        let fb = e.submit(&UserAnswer::Bool(false), false).expect("submit");
        assert_eq!(fb.rating, Rating::Hard);
    }

    #[test]
    fn hint_downgrades_the_applied_rating() {
        let mut e = engine();
        e.next().expect("next");
        let plain = e.submit(&UserAnswer::Bool(true), false).expect("submit");
        assert_eq!(plain.rating, Rating::Good);

        let mut e2 = engine();
        e2.next().expect("next");
        let hinted = e2.submit(&UserAnswer::Bool(true), true).expect("submit");
        assert_eq!(hinted.rating, Rating::Hard, "Good downgraded by hint");
        assert!(hinted.hinted);
    }

    #[test]
    fn flashcard_self_grade_passes_through() {
        let course = load_str(
            &PathBuf::from("fc.toml"),
            r#"
            [course]
            id = "fc"
            title = "fc"
            [[exercise]]
            id = "f1"
            kind = "flashcard"
            front = "Q"
            back = "A"
            difficulty = 2
            "#,
        )
        .expect("fc course");
        let mut e = Engine::new(vec![course], None).expect("engine");
        e.next().expect("next");
        let fb = e
            .submit(&UserAnswer::SelfGrade(Rating::Easy), false)
            .expect("submit");
        assert!(fb.correct);
        assert_eq!(fb.rating, Rating::Easy);
        assert!(fb.correct_answer.is_none());
        assert!(fb.user_answer.is_none(), "a self-grade has no answer text");
    }

    #[test]
    fn feedback_renders_the_user_answer() {
        // true_false: the picked boolean renders as its text.
        let mut e = engine();
        e.next().expect("next").expect("some exercise");
        let fb = e.submit(&UserAnswer::Bool(false), false).expect("submit");
        assert_eq!(fb.user_answer.as_deref(), Some("false"));
        assert_eq!(fb.correct_answer.as_deref(), Some("true"));

        // multiple_choice: the answer carries *canonical* option indices
        // (the GUI/CLI remap display numbers before submitting), so the
        // rendering indexes `options` directly — the user picking the
        // option shown first submits `Choice(display[0])`.
        let course = crate::loader::load_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../courses/math.toml"),
        )
        .expect("math");
        let mut e = Engine::new(vec![course], None)
            .expect("engine")
            .with_seed(42);
        let nu = e.next().expect("next").expect("some exercise");
        let display = nu.display_options.expect("choice kinds shuffle");
        let options = match &nu.exercise.kind {
            ExerciseKind::MultipleChoice { options, .. } => options,
            other => panic!("expected multiple_choice, got {other:?}"),
        };
        let fb = e
            .submit(&UserAnswer::Choice(display[0]), false)
            .expect("submit");
        assert_eq!(
            fb.user_answer.as_deref(),
            Some(options[display[0]].as_str())
        );

        // multi_select: each canonical index renders as its option text,
        // joined in the order submitted.
        let course = crate::loader::load_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../courses/english.toml"),
        )
        .expect("english");
        let mut e = Engine::new(vec![course], None).expect("engine");
        e.study("english", "en-003").expect("study");
        let fb = e
            .submit(&UserAnswer::Choices(vec![0, 2]), false)
            .expect("submit");
        assert_eq!(fb.user_answer.as_deref(), Some("dog, horse"));

        // fill_blank: the typed entries render joined, like the key.
        let course = crate::loader::load_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../courses/english.toml"),
        )
        .expect("english");
        let mut e = Engine::new(vec![course], None).expect("engine");
        e.study("english", "en-004").expect("study");
        let fb = e
            .submit(&UserAnswer::Texts(vec!["typed".into()]), false)
            .expect("submit");
        assert_eq!(fb.user_answer.as_deref(), Some("typed"));
    }

    /// `correct_answer_parts` keeps every `free_text` candidate for the
    /// UIs' fold; [`correct_answer`] (the CLI's one-liner and the GUI's
    /// primary answer line) shows only the first. Every other kind carries
    /// exactly its single canonical answer in both.
    #[test]
    fn correct_answer_parts_keep_free_text_candidates() {
        let course = crate::loader::load_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../courses/logic.toml"),
        )
        .expect("logic");

        let ex = course.exercise("lg-004").expect("lg-004 (free_text)");
        assert_eq!(
            correct_answer(ex).as_deref(),
            Some("^domain$"),
            "the one-line rendering is the primary candidate"
        );
        assert_eq!(
            correct_answer_parts(ex),
            Some(vec![
                "^domain$".to_string(),
                "its domain".to_string(),
                "the domain".to_string(),
            ]),
            "the parts keep every authored candidate, in order"
        );

        // fill_blank: both renderings agree on the single canonical key.
        let fb = course.exercise("lg-002").expect("lg-002 (fill_blank)");
        assert_eq!(
            correct_answer_parts(fb),
            correct_answer(fb).map(|first| vec![first])
        );
    }

    #[test]
    fn display_shuffles_are_seeded_permutations() {
        // e1 is true_false (unshuffled); use the math course for a choice.
        let course = crate::loader::load_file(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../courses/math.toml"),
        )
        .expect("math");
        let mut e = Engine::new(vec![course], None)
            .expect("engine")
            .with_seed(42);
        let nu = e.next().expect("next").expect("math-001");
        let options = match &nu.exercise.kind {
            ExerciseKind::MultipleChoice { options, .. } => options,
            other => panic!("expected multiple_choice, got {other}"),
        };
        let display = nu.display_options.expect("choice kinds shuffle");
        let mut sorted = display.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..options.len()).collect::<Vec<_>>());
        // Same seed ⇒ the exact same shuffle (reproducible sessions).
        assert_eq!(display, shuffled_indices(options.len(), nu.seed));
    }

    #[test]
    fn submit_before_next_is_an_error() {
        let mut e = engine();
        let err = e.submit(&UserAnswer::Bool(true), false).unwrap_err();
        assert!(err.to_string().contains("before next()"));
    }

    #[test]
    fn attempts_record_seed_and_json_answer() {
        let mut e = engine().with_seed(7);
        let nu = e.next().expect("next").expect("some exercise");
        e.submit(&UserAnswer::Bool(true), false).expect("submit");
        let attempts = e.attempts().expect("attempts");
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].seed, nu.seed);
        assert!(attempts[0].answer.contains("Bool"));
        assert!(!attempts[0].id.is_empty());
        // UUID v4 shape.
        assert_eq!(
            uuid::Uuid::parse_str(&attempts[0].id)
                .expect("uuid")
                .get_version(),
            Some(uuid::Version::Random)
        );
    }

    #[test]
    fn study_serves_one_specific_exercise() {
        let mut e = engine();
        // The mini course has e1 (no prerefs) and e2 (prereq e1): `next`
        // would serve e1; `study` must serve e2 directly.
        let nu = e.study("mini", "e2").expect("study");
        assert_eq!(nu.exercise.id, "e2");
        assert!(nu.is_new, "never introduced ⇒ new");
        // A second study of the same exercise is a review once introduced.
        e.submit(&UserAnswer::Bool(false), false).expect("submit");
        let nu2 = e.study("mini", "e2").expect("study");
        assert!(!nu2.is_new);
        // Unknown ids are errors, not panics.
        assert!(e.study("mini", "nope").is_err());
        assert!(e.study("nope", "e1").is_err());
    }

    #[test]
    fn stored_config_reads_prefs_with_defaults() {
        let e = engine();
        let cfg = stored_config(&e.conn);
        assert_eq!(
            (cfg.daily_new, cfg.mastery_streak, cfg.desired_retention),
            (10, 2, 0.9)
        );

        SqlitePrefs::new(&e.conn).set(PREF_DAILY_NEW, "3").unwrap();
        SqlitePrefs::new(&e.conn)
            .set(PREF_MASTERY_STREAK, "1")
            .unwrap();
        SqlitePrefs::new(&e.conn)
            .set(PREF_DESIRED_RETENTION, "0.85")
            .unwrap();
        let cfg = stored_config(&e.conn);
        assert_eq!((cfg.daily_new, cfg.mastery_streak), (3, 1));
        assert!((cfg.desired_retention - 0.85).abs() < 1e-6);

        // Garbage falls back to the default, key by key.
        SqlitePrefs::new(&e.conn)
            .set(PREF_DAILY_NEW, "lots")
            .unwrap();
        let cfg = stored_config(&e.conn);
        assert_eq!(cfg.daily_new, 10);
        assert_eq!(cfg.mastery_streak, 1, "other keys unaffected");
        // Out-of-range retention falls back to the default too.
        SqlitePrefs::new(&e.conn)
            .set(PREF_DESIRED_RETENTION, "1.5")
            .unwrap();
        assert!((stored_config(&e.conn).desired_retention - 0.9).abs() < 1e-6);

        // The engine picks the knobs up via apply_stored_config.
        let mut e2 = engine();
        SqlitePrefs::new(&e2.conn).set(PREF_DAILY_NEW, "2").unwrap();
        e2.apply_stored_config().unwrap();
        assert_eq!(e2.config().daily_new, 2);
    }

    #[test]
    fn begin_end_session_records_a_run_and_stamps_attempts() {
        let mut e = engine().with_seed(3);
        assert!(e.session_id().is_none());

        let id = e.begin_session().expect("begin_session");
        assert_eq!(e.session_id(), Some(id.as_str()));

        let nu = e.next().expect("next").expect("some exercise");
        e.submit(&UserAnswer::Bool(true), false).expect("submit");
        // Fast-forward to the scheduled review (FSRS decides when).
        let st = e.state("mini:e1").expect("state").expect("row");
        e.set_now(st.due);
        let nu2 = e.next().expect("next").expect("review");
        e.submit(&UserAnswer::Bool(true), false).expect("submit");

        // Every attempt belongs to the recorded session.
        let attempts = e.attempts().expect("attempts");
        assert_eq!(attempts.len(), 2);
        assert!(
            attempts
                .iter()
                .all(|a| a.session_id.as_deref() == Some(id.as_str()))
        );

        // end_session stamps `ended_at` on the sessions row.
        let ended = e.now();
        e.end_session().expect("end_session");
        let row = SqliteSessions::new(&e.conn)
            .get(&id)
            .expect("sessions repo")
            .expect("row");
        assert_eq!(row.ended_at, Some(ended));
        assert_eq!(row.course_ids, vec!["mini".to_string()]);
        assert_eq!(nu.exercise.id, "e1");
        assert_eq!(nu2.exercise.id, "e1");

        // Without begin_session, attempts carry session_id = None.
        let mut plain = engine();
        let _ = plain.next().expect("next");
        plain
            .submit(&UserAnswer::Bool(true), false)
            .expect("submit");
        assert!(plain.attempts().expect("attempts")[0].session_id.is_none());
    }

    #[test]
    fn end_session_drops_an_empty_session_record() {
        // "Exercise" on an already finished course: begin_session inserts a
        // row, but a session that graded nothing must leave no record
        // (regression: history filled up with zero-attempt rows).
        let mut e = engine();
        let id = e.begin_session().expect("begin_session");
        assert!(
            SqliteSessions::new(&e.conn)
                .get(&id)
                .expect("repo")
                .is_some()
        );

        e.end_session().expect("end_session");
        assert!(
            SqliteSessions::new(&e.conn)
                .get(&id)
                .expect("repo")
                .is_none()
        );
    }

    #[test]
    fn session_clock_follows_wall_time_without_set_now() {
        // No `set_now`: begin/submit/end must stamp the *wall clock*, so a
        // session that takes time records a duration > 0 (regression: the
        // engine's build-time clock made every duration 0s).
        let mut e = engine();
        e.begin_session().expect("begin_session");
        let _next = e.next().expect("next").expect("some exercise");
        e.submit(&UserAnswer::Bool(true), false).expect("submit");
        std::thread::sleep(std::time::Duration::from_millis(5));
        e.end_session().expect("end_session");

        let id = e.session_id().expect("session id").to_string();
        let row = SqliteSessions::new(&e.conn)
            .get(&id)
            .expect("sessions repo")
            .expect("row");
        let started = row.started_at;
        let ended = row.ended_at.expect("ended_at");
        assert!(
            ended > started,
            "end_session must stamp a later wall-clock time"
        );
        // The attempt's own timestamp sits between begin and end.
        let attempt = e.attempts().expect("attempts").pop().expect("attempt");
        assert!(attempt.ts >= started && attempt.ts <= ended);
    }

    #[test]
    fn exclusion_skips_and_reinclusion_restores() {
        let mut e = engine();
        let nu = e.next().expect("next").expect("some exercise");
        assert_eq!(nu.exercise.id, "e1");
        e.set_excluded("mini", "e1", true).expect("set_excluded");
        assert!(e.is_excluded("mini:e1"));
        assert_eq!(e.excluded_keys().expect("keys"), vec!["mini:e1"]);

        // e2 waits for e1's mastery, so the feed has nothing else left.
        assert!(
            e.next().expect("next").is_none(),
            "the excluded exercise leaves the queue"
        );

        // Including it again brings it back — still unintroduced.
        e.set_excluded("mini", "e1", false).expect("set_excluded");
        assert!(!e.is_excluded("mini:e1"));
        let nu = e.next().expect("next").expect("some exercise");
        assert_eq!(nu.exercise.id, "e1");
        assert!(nu.is_new);
    }

    #[test]
    fn exclusion_skips_due_reviews_and_the_practice_feed() {
        // Plain session: an excluded exercise is never served as a review.
        let mut e = engine();
        e.next().expect("next").expect("some exercise");
        e.submit(&UserAnswer::Bool(true), false).expect("submit");
        e.set_excluded("mini", "e1", true).expect("set_excluded");
        let st = e.state("mini:e1").expect("state").expect("row");
        e.set_now(st.due); // the review comes due…
        assert!(
            e.next().expect("next").is_none(),
            "…but the exclusion outranks it"
        );

        // Practice feed: the weak-spot pool skips excluded exercises too.
        let mut e2 = engine();
        e2.next().expect("next").expect("some exercise");
        e2.submit(&UserAnswer::Bool(true), false).expect("submit");
        e2.set_excluded("mini", "e1", true).expect("set_excluded");
        let st = e2.state("mini:e1").expect("state").expect("row");
        e2.set_now(st.due);
        e2.start_practice(PracticeGoal::Infinite, true);
        assert!(
            e2.next().expect("next").is_none(),
            "excluded exercises never enter the adaptive feed"
        );
    }

    /// Editing an exercise's content (the staleness reset) re-includes
    /// it: the "it looks broken" verdict belongs to the old content.
    #[test]
    fn content_change_reincludes_an_excluded_exercise() {
        let dir = std::env::temp_dir().join(format!("learn_excl_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("excl.db");
        {
            let mut e = Engine::new(vec![mini()], Some(&db)).expect("engine");
            // Serve first so the exercise has an `srs_state` row (the
            // staleness pass works off those).
            e.next().expect("next").expect("some exercise");
            e.set_excluded("mini", "e1", true).expect("set_excluded");
        }
        // The same course with e1's prompt edited — a new content hash.
        let edited = load_str(
            &PathBuf::from("mini.toml"),
            &MINI.replace("prompt = \"q1\"", "prompt = \"q1 (fixed)\""),
        )
        .expect("edited course");
        let e2 = Engine::new(vec![edited], Some(&db)).expect("engine");
        assert!(
            !e2.is_excluded("mini:e1"),
            "the content change re-includes the exercise"
        );
        drop(e2); // Windows cannot delete files SQLite still holds open.
        // An untouched exercise keeps its exclusion.
        let e3 = Engine::new(vec![mini()], Some(&db)).expect("engine");
        // (rebuild the exclusion on the original content, then re-open
        // with the *same* content — the exclusion survives.)
        e3.set_excluded("mini", "e1", true).expect("set_excluded");
        let e4 = Engine::new(vec![mini()], Some(&db)).expect("engine");
        assert!(e4.is_excluded("mini:e1"), "unchanged content keeps it");
        drop((e3, e4));
        crate::fs::remove_dir_all(&dir).unwrap();
    }
}
