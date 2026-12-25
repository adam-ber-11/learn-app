//! The [`eframe::App`] shell: navigation + screens driven by the engine's
//! state machine (M6c).
//!
//! ```text
//! SidePanel nav ──▶ Exercise ───── Picking ──start──▶ Exercising ──submit──▶ Reviewing
//!               │               ▲    │                                          │
//!               ├─▶ Read         └────┴────────────── new session ──┐              │
//!               ├─▶ Progress       read ──▶ lesson reader (Read tab)│              │
//!               ├─▶ Courses ──review──▶ (jump straight into one)   │              │
//!               ├─▶ History                                          ▼              │
//!               └─▶ Settings                                          Done ◀─────────┘
//! ```
//!
//! The Study screen keeps the original phase machine — each screen method
//! *returns* the next [`Phase`], so no screen holds a borrow of
//! `self.phase` across a call into the engine. The other screens live in
//! [`screens`](super::screens) as `impl LearnApp` blocks with their own
//! data structs.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Duration;
// Monotonic clock: `std::time::Instant` panics on wasm32-unknown-
// unknown; web-time is std on native and performance.now on wasm.
use web_time::Instant;

use anyhow::Context;
use eframe::egui;
use egui::{Color32, CornerRadius, Margin, RichText, Stroke, vec2};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use rusqlite::Connection;

use learn_core::engine::session::{
    Engine, Feedback, NextUp, PREF_CYCLE_FEEDBACK, PREF_CYCLE_FOCUS, PREF_CYCLE_PICK_SUBMIT,
    PREF_THEME, PracticeGoal, stored_config,
};
use learn_core::grading::Grade;
use learn_core::hash::{content_hash, lesson_content_hash};
use learn_core::model::course::{Course, Exercise, ExerciseKind};
use learn_core::model::progress::{Rating, exercise_key, format_interval, lesson_key};
use learn_core::storage::{Gathered, PrefsRepository as _, SqlitePrefs, gather};

use super::answer::{AnswerInputs, DisplayOrder, answer_for};
use super::charts;
use super::dialogs;
use super::math::{MathCache, MathImage};
use super::screens::courses::{MergeDialog, RemoveDialog, RenameDialog};
use super::theme::{self, Palette, ThemeId};
use super::widgets;

/// The left-nav destinations (M6c; the Read tab arrived with M9's lessons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Screen {
    /// The session flow (picker → exercise → feedback → summary).
    #[default]
    Exercise,
    /// Lesson reading: the grouped lesson list + the reader (FORMAT.md §3).
    Read,
    /// Dashboard: course progress, activity heatmap, streaks, forecast.
    Progress,
    /// Course browser: search, per-exercise status, jump-to-review.
    Courses,
    /// Session history (mirrors `learn sessions`).
    History,
    /// FSRS settings, import/export, reset.
    Settings,
}

impl Screen {
    /// `(icon, label)` for the nav.
    fn nav_item(self) -> (&'static str, &'static str) {
        match self {
            Screen::Exercise => (egui_phosphor::regular::PLAY, "Exercise"),
            Screen::Read => (egui_phosphor::regular::BOOK_OPEN, "Read"),
            Screen::Progress => (egui_phosphor::regular::CHART_LINE, "Progress"),
            Screen::Courses => (egui_phosphor::regular::BOOK_OPEN_TEXT, "Courses"),
            Screen::History => (egui_phosphor::regular::TIMER, "History"),
            Screen::Settings => (egui_phosphor::regular::GEAR_SIX, "Settings"),
        }
    }
}

/// What a screen render asks the app shell to do afterwards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScreenAction {
    None,
    /// Start a session restricted to one course id.
    ExerciseCourse(String),
    /// Serve one exercise directly (`course_id`, `exercise_id`).
    ReviewExercise(String, String),
    /// Open a lesson in the Read tab (`course_id`, `lesson_id`).
    ReadLesson(String, String),
}

/// How long the status banner stays up before auto-hiding (a tab switch
/// dismisses it immediately — see the nav in [`LearnApp::ui`]).
const MESSAGE_TTL: Duration = Duration::from_secs(5);

/// Pref key: the picker's checked courses, comma-joined by id (`""` =
/// none). Missing ⇒ every course selected (the pre-persistence default).
const PREF_SELECTED_COURSES: &str = "selected_courses";

/// The status banner drawn at the top of the central panel.
///
/// `sticky` banners — the fast cycle's result toast — survive the TTL and
/// tab switches and stay until the graded exercise is *submitted* (the new
/// result replaces them in place, or the feedback card takes over): a
/// timer-driven disappearance would shift the whole page mid-exercise,
/// exactly when the reader does not want it. But only mid-session —
/// [`LearnApp::banner_sticky_now`] demotes them to plain TTL banners once
/// the session ends or the picker is back. Non-sticky banners (action
/// results like "Saved — …") keep the TTL.
#[derive(Debug, Clone)]
pub(crate) struct Banner {
    pub(crate) ok: bool,
    pub(crate) text: String,
    pub(crate) shown_at: Instant,
    pub(crate) sticky: bool,
}

/// An owned snapshot of [`Feedback`] — the engine's `Feedback` borrows the
/// engine, but feedback stays on screen across frames.
#[derive(Debug)]
pub(crate) struct FeedbackView {
    grade: Grade,
    rating: Rating,
    hinted: bool,
    explanation: Option<String>,
    correct_answer: Option<String>,
    interval_days: f64,
    due: String,
}

impl FeedbackView {
    fn from_feedback(fb: &Feedback<'_>) -> Self {
        Self {
            grade: fb.grade,
            rating: fb.rating,
            hinted: fb.hinted,
            explanation: fb.explanation.map(str::to_owned),
            correct_answer: fb.correct_answer.clone(),
            interval_days: fb.interval_days,
            due: fb.due.format("%Y-%m-%d %H:%M UTC").to_string(),
        }
    }
}

/// One exercise on screen: the engine's [`NextUp`] plus the per-kind widget
/// state (only the fields the kind reads are ever touched).
#[derive(Debug)]
pub(crate) struct ExerciseUi {
    next: NextUp,
    pub(crate) inputs: AnswerInputs,
    hints_used: usize,
    pub(crate) flashcard_revealed: bool,
    /// The "Show answer" aid was used: the canonical answer is displayed
    /// on the exercise card (grading unchanged — it is not a hint).
    pub(crate) answer_revealed: bool,
    /// Fast cycle: the next rendered frame requests focus on the exercise's
    /// first answer field (the text kinds), so typing can start without a
    /// click. Consumed by the widgets on first use.
    pub(crate) focus_pending: bool,
}

impl ExerciseUi {
    pub(crate) fn new(next: NextUp) -> Self {
        let mut ui = Self {
            next,
            inputs: AnswerInputs::default(),
            hints_used: 0,
            flashcard_revealed: false,
            answer_revealed: false,
            focus_pending: true,
        };
        // Seed per-kind widget state from the exercise/presentation shapes.
        if let ExerciseKind::FillBlank { slots } = &ui.next.exercise.kind {
            ui.inputs.fill_blanks = vec![String::new(); slots.len()];
        }
        if let Some(items) = &ui.next.display_items {
            ui.inputs.order_current = items.clone();
        }
        if let Some(lefts) = &ui.next.display_lefts {
            ui.inputs.match_choices = vec![None; lefts.len()];
        }
        ui
    }
}

/// Which Study screen is on stage.
#[derive(Debug)]
pub(crate) enum Phase {
    /// Course picker (no engine yet).
    Picking,
    /// One exercise, awaiting an answer.
    ///
    /// Boxed: `ExerciseUi` (a full [`NextUp`]) dwarfs the other variants.
    Exercising(Box<ExerciseUi>),
    /// Feedback for the submitted attempt.
    Reviewing(FeedbackView),
    /// Session finished — summary screen.
    Done { attempts: usize, correct: usize },
}

/// Keyboard intents captured from one frame's input events (M6c item 6:
/// Enter = submit/next, digits pick options, `h` = hint, `t`/`f` = boolean,
/// flashcard digits 1–4 self-grade).
#[derive(Default)]
struct Want {
    submit: bool,
    hint: bool,
    digit: Option<usize>,
    boolean: Option<bool>,
}

/// What the exercise cycle does after a **correct** answer — the fast cycle
/// (DECISIONS.md "Exercise cycle"). Wrong / near-miss / partial answers
/// always get the full feedback screen, whatever this says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CycleFeedback {
    /// Auto-advance straight to the next exercise; a transient toast
    /// carries the verdict and the next-review date.
    #[default]
    Skip,
    /// Auto-advance only when the exercise has **no** explanation —
    /// authored teaching content is never silently dropped.
    SkipWithoutExplanation,
    /// Always show the full feedback screen (the pre-fast-cycle behavior).
    Show,
}

impl CycleFeedback {
    /// The persisted `prefs` value.
    fn value(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::SkipWithoutExplanation => "skip_without_explanation",
            Self::Show => "show",
        }
    }

    /// Parse a persisted value; unknown strings keep the caller's default.
    fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "skip" => Some(Self::Skip),
            "skip_without_explanation" => Some(Self::SkipWithoutExplanation),
            "show" => Some(Self::Show),
            _ => None,
        }
    }
}

/// When single-choice kinds (`multiple_choice`, `true_false`) submit — the
/// fast cycle's pick setting (DECISIONS.md "Exercise cycle").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PickSubmit {
    /// A pick — mouse click or digit/T/F key — submits immediately.
    #[default]
    ClicksAndKeys,
    /// Only key picks submit; mouse picks still need the Submit button
    /// (stray-click protection).
    KeysOnly,
    /// Never — the Submit button/Enter is always the confirmation.
    Off,
}

impl PickSubmit {
    /// The persisted `prefs` value.
    fn value(self) -> &'static str {
        match self {
            Self::ClicksAndKeys => "clicks_and_keys",
            Self::KeysOnly => "keys_only",
            Self::Off => "off",
        }
    }

    /// Parse a persisted value; unknown strings keep the caller's default.
    fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "clicks_and_keys" => Some(Self::ClicksAndKeys),
            "keys_only" => Some(Self::KeysOnly),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// Which practice goal the picker's options row selects — the GUI-side
/// mirror of the core's [`PracticeGoal`] (the N of [`Attempts`] lives in
/// [`LearnApp::practice_n`](PracticeTarget::Attempts)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PracticeTarget {
    /// Feed weak spots until they're cleared (natural exhaustion).
    #[default]
    ClearWeak,
    /// Keep feeding the most-likely-to-be-forgotten exercises until the
    /// user ends the session.
    Infinite,
    /// A fixed number of graded attempts.
    Attempts,
}

/// The `learn-gui` application: loaded courses + the session engine + nav.
pub struct LearnApp {
    // ---- shared state
    pub(crate) courses: Vec<Course>,
    pub(crate) db_path: PathBuf,
    /// The directory course files live in — the Courses tab's add/remove
    /// flow copies into / deletes from it (the `Config`-resolved
    /// `courses_dir`).
    pub(crate) courses_dir: PathBuf,
    /// Lazy read/write connection for the non-session screens (dashboard,
    /// history, settings). The session [`Engine`] keeps its own.
    conn: Option<Connection>,
    /// `"<course_id>:<exercise_id|lesson_id>"` → content hash, computed
    /// **once** — courses are immutable while the app runs. The Courses
    /// screen used to re-hash every exercise on every frame. Exercises and
    /// lessons share the map (their ids are disjoint per course, FORMAT.md
    /// §5); lesson hashes feed the "updated since you read this" badge.
    pub(crate) content_hashes: HashMap<String, String>,
    /// Cached [`gather`] output shared by the Progress/Courses/Settings
    /// screens (one grouped DB read instead of a per-frame re-query).
    /// [`invalidate_gathered`] flags it stale after any write. `Rc` so
    /// screens can hold it while also reading `self.courses`.
    gathered: Option<Rc<Gathered>>,
    gathered_dirty: bool,
    pub(crate) screen: Screen,
    pub(crate) error: Option<String>,
    /// Markdown parse cache (prompts, explanations, hints).
    md_cache: CommonMarkCache,
    /// LaTeX texture cache, shared with the commonmark math callback
    /// (interior mutability: the callback is `Fn`, not `FnMut`).
    pub(crate) math_cache: Rc<RefCell<MathCache>>,
    pub(crate) palette: Palette,
    pub(crate) theme_pref: String,
    pub(crate) theme: ThemeId,
    pub(crate) theme_applied: bool,
    /// The app icon uploaded once as the header mark (top-left).
    icon_tex: Option<egui::TextureHandle>,

    // ---- Study screen (session flow)
    pub(crate) selected: Vec<bool>,
    pub(crate) engine: Option<Engine>,
    pub(crate) phase: Phase,
    /// Pins the session RNG (`Engine::with_seed`) when set — render tests
    /// use it so the presentation shuffles (order/match/choice display)
    /// are reproducible across runs.
    pub(crate) session_seed: Option<u64>,
    /// Pins the wall clock the date-dependent screens render against —
    /// render tests use it, same idea as [`session_seed`](Self::session_seed):
    /// Progress/Courses bucket attempts by *local* calendar day and count
    /// due rows against `now`, so an unpinned clock makes every committed
    /// PNG baseline match only on the day it was captured. The tuple is
    /// `(instant, local-day offset)`; `None` = the real clock.
    pub(crate) test_clock: Option<(chrono::DateTime<chrono::Utc>, chrono::FixedOffset)>,
    pub(crate) attempts: usize,
    pub(crate) correct: usize,

    // ---- Per-session summary stats (completion page)
    /// Wall-clock anchor for the session-duration stat, stamped when a
    /// session opens (reset by [`reset_session_stats`](Self::reset_session_stats)).
    session_started: Option<Instant>,
    /// Wall-clock stamp of when the session closed — frozen so the summary's
    /// duration stops ticking. Set by [`stamp_session_end`](Self::stamp_session_end)
    /// at every transition into `Phase::Done`.
    session_ended: Option<Instant>,
    /// `NearMiss` / `Partial` verdicts (grade breakdown).
    near_miss: usize,
    /// `Wrong` verdicts (grade breakdown).
    wrong: usize,
    /// Attempts that used at least one hint.
    hints_used: usize,
    /// Exercises introduced for the first time vs reviewed ("new /
    /// reviewed" stat).
    intros: usize,
    reviews: usize,
    /// Current and best consecutive-correct run.
    streak: u32,
    best_streak: u32,
    /// `exercise_key` → (misses, prompt snippet) for the "most missed
    /// exercise" stat. Only exercises with at least one non-correct
    /// attempt appear.
    misses: HashMap<String, (usize, String)>,

    // ---- Practice (adaptive feed) options — Study picker (M8)
    /// The picker shows the practice options row.
    pub(crate) practice_open: bool,
    /// Goal choice — clear weak spots / infinite / N exercises.
    pub(crate) practice_target: PracticeTarget,
    /// The N of the "N exercises" goal.
    pub(crate) practice_n: usize,
    /// Interleave eligible new exercises into the practice feed.
    pub(crate) practice_include_new: bool,

    // ---- Courses screen
    pub(crate) courses_query: String,
    /// Ids of the courses whose exercise table is expanded (multi-expand).
    pub(crate) expanded_courses: Vec<String>,
    /// The lesson the Read tab's reader has open: `(course_id,
    /// lesson_id)`. `None` = no reader panel.
    pub(crate) read_open: Option<(String, String)>,
    /// Courses whose lesson list is collapsed on the Read tab
    /// (empty = all expanded). The Courses tab keeps its own
    /// `expanded_courses` for the opposite polarity.
    pub(crate) read_collapsed: Vec<String>,
    /// Edge-trigger for the reader's auto-mark: set when the bottom has
    /// been reached once for the open lesson, cleared when the reader
    /// scrolls back off it — so "Mark as unread" at the bottom does not
    /// re-mark on the next frame (FORMAT.md §3).
    pub(crate) read_auto_marked: bool,
    /// Add-course flow: the picked file collides with an existing file
    /// name → the rename dialog (entry box + live validity check).
    pub(crate) rename_dialog: Option<RenameDialog>,
    /// Add-course flow: the picked file's course id collides with a loaded
    /// course → the merge preview (per-collision strategies).
    pub(crate) merge_dialog: Option<MergeDialog>,
    /// Remove-course confirmation dialog (file + optional DB records).
    pub(crate) remove_dialog: Option<RemoveDialog>,
    /// Files picked for adding but not processed yet (the picker accepts
    /// several at once; [`LearnApp::process_queue`] works through them one
    /// at a time — a conflict dialog pauses the queue until it resolves).
    pub(crate) add_queue: VecDeque<PathBuf>,
    /// In-flight wasm file dialogs (native resolves synchronously — see
    /// [`dialogs`]): the Courses tab's multi-pick and the Settings import
    /// pick. `ui()` drains both every frame.
    pub(crate) pending_add_courses: Option<Receiver<Vec<PathBuf>>>,
    pub(crate) pending_import: Option<Receiver<Option<PathBuf>>>,

    // ---- Settings screen
    pub(crate) daily_new: u32,
    pub(crate) mastery_streak: u32,
    pub(crate) desired_retention: f32,
    /// Fast cycle (DECISIONS "Exercise cycle") — the three persisted
    /// settings that govern the exercise loop: feedback-on-correct policy,
    /// submit-on-pick for single-choice kinds, and input auto-focus.
    /// Edited in Settings → Session flow (saved per change), read by the
    /// Study screen's `exercise`/`submit_exercise`.
    pub(crate) cycle_feedback: CycleFeedback,
    pub(crate) cycle_pick_submit: PickSubmit,
    pub(crate) cycle_focus: bool,
    /// Last used export/import path — seeds the dialogs' start
    /// directory and file name (there is no on-screen path entry any
    /// more; the native file dialogs replace it).
    pub(crate) snapshot_path: String,
    settings_loaded: bool,
    pub(crate) confirm_reset: bool,
    /// Two-step confirm for the web build's "Reset web data" (Settings →
    /// Data); wasm-only UI — the field exists only there.
    #[cfg(target_arch = "wasm32")]
    pub(crate) confirm_web_reset: bool,
    /// Web-build storage seam (set by `crates/learn-web`): clears the
    /// browser storage and reloads the page. `None` on native, where the
    /// button is not rendered.
    pub web_data_reset: Option<Rc<dyn Fn()>>,
    /// Status banner (top of the central panel, every screen). Shown via
    /// [`LearnApp::set_message`] / [`LearnApp::set_result`]; non-sticky
    /// banners auto-hide after `MESSAGE_TTL` and are dismissed by a tab
    /// switch, sticky ones until the next result.
    pub(crate) banner: Option<Banner>,
}

impl LearnApp {
    /// Build the app over already-loaded courses, the database path and the
    /// courses directory (all `Config`-resolved by the binary; same
    /// precedence as the CLI).
    pub fn new(courses: Vec<Course>, db_path: PathBuf, courses_dir: PathBuf) -> Self {
        let selected = vec![true; courses.len()];
        // One hashing pass up front (courses never change while running).
        let content_hashes = Self::hash_courses(&courses);
        // Seed the dialogs' last-used path with `snapshot.json` next to the
        // database (the app-data directory the CLI defaults to too).
        let default_snapshot = db_path
            .with_file_name("snapshot.json")
            .display()
            .to_string();
        let mut app = Self {
            courses,
            db_path,
            courses_dir,
            conn: None,
            content_hashes,
            gathered: None,
            gathered_dirty: true,
            screen: Screen::default(),
            error: None,
            md_cache: CommonMarkCache::default(),
            math_cache: Rc::new(RefCell::new(MathCache::new())),
            palette: ThemeId::default().palette(),
            theme_pref: theme::SYSTEM.to_string(),
            theme: ThemeId::default(),
            theme_applied: false,
            icon_tex: None,
            selected,
            engine: None,
            phase: Phase::Picking,
            session_seed: None,
            test_clock: None,
            attempts: 0,
            correct: 0,
            session_started: None,
            session_ended: None,
            near_miss: 0,
            wrong: 0,
            hints_used: 0,
            intros: 0,
            reviews: 0,
            streak: 0,
            best_streak: 0,
            misses: HashMap::new(),
            practice_open: false,
            practice_target: PracticeTarget::ClearWeak,
            practice_n: 20,
            practice_include_new: true,
            courses_query: String::new(),
            expanded_courses: Vec::new(),
            read_open: None,
            read_auto_marked: false,
            read_collapsed: Vec::new(),
            rename_dialog: None,
            merge_dialog: None,
            remove_dialog: None,
            add_queue: VecDeque::new(),
            pending_add_courses: None,
            pending_import: None,
            daily_new: 10,
            mastery_streak: 2,
            desired_retention: 0.9,
            cycle_feedback: CycleFeedback::default(),
            cycle_pick_submit: PickSubmit::default(),
            cycle_focus: true,
            snapshot_path: default_snapshot,
            settings_loaded: false,
            confirm_reset: false,
            #[cfg(target_arch = "wasm32")]
            confirm_web_reset: false,
            web_data_reset: None,
            banner: None,
        };
        app.load_theme_pref();
        app.load_cycle_prefs();
        app.load_selected_courses();
        app
    }

    /// Best-effort: read the persisted theme preference (a broken/missing
    /// database simply keeps the default).
    fn load_theme_pref(&mut self) {
        let Ok(conn) = learn_core::storage::open(&self.db_path) else {
            return;
        };
        if let Ok(Some(value)) = SqlitePrefs::new(&conn).get(PREF_THEME) {
            self.theme_pref = value;
        }
    }

    /// Best-effort: read the persisted fast-cycle preferences (a
    /// broken/missing database or an unparseable value simply keeps the
    /// default — see [`CycleFeedback`] / [`PickSubmit`]).
    fn load_cycle_prefs(&mut self) {
        let Ok(conn) = learn_core::storage::open(&self.db_path) else {
            return;
        };
        let prefs = SqlitePrefs::new(&conn);
        if let Ok(Some(v)) = prefs.get(PREF_CYCLE_FEEDBACK)
            && let Some(mode) = CycleFeedback::parse(&v)
        {
            self.cycle_feedback = mode;
        }
        if let Ok(Some(v)) = prefs.get(PREF_CYCLE_PICK_SUBMIT)
            && let Some(mode) = PickSubmit::parse(&v)
        {
            self.cycle_pick_submit = mode;
        }
        if let Ok(Some(v)) = prefs.get(PREF_CYCLE_FOCUS) {
            self.cycle_focus = matches!(v.trim(), "1" | "true");
        }
    }

    /// Best-effort: restore the remembered picker selection (a
    /// broken/missing database or a missing pref simply keeps the default —
    /// every course selected). A stored value is the comma-joined ids of
    /// the checked courses; ids that no longer load as courses are ignored.
    fn load_selected_courses(&mut self) {
        let Ok(conn) = learn_core::storage::open(&self.db_path) else {
            return;
        };
        let Ok(Some(value)) = SqlitePrefs::new(&conn).get(PREF_SELECTED_COURSES) else {
            return;
        };
        let saved: Vec<&str> = value
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        for (i, course) in self.courses.iter().enumerate() {
            self.selected[i] = saved.contains(&course.meta.id.as_str());
        }
    }

    /// Persist the picker's checked courses (comma-joined ids; `""` =
    /// none). Called wherever `selected` changes so the next launch
    /// restores it. Best-effort — a broken database just skips the save.
    pub(crate) fn persist_selected(&mut self) {
        let value = self
            .courses
            .iter()
            .enumerate()
            .filter(|(i, _)| self.selected[*i])
            .map(|(_, c)| c.meta.id.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let _ =
            self.with_conn(|conn| Ok(SqlitePrefs::new(conn).set(PREF_SELECTED_COURSES, &value)?));
    }

    /// Persist the fast-cycle preferences (Settings → Session flow saves
    /// per change). Values are copied out so the connection closure owns
    /// them — the same shape as the scheduling knobs' save path.
    pub(crate) fn persist_cycle_prefs(&mut self) -> anyhow::Result<()> {
        let (feedback, pick, focus) = (
            self.cycle_feedback,
            self.cycle_pick_submit,
            self.cycle_focus,
        );
        self.with_conn(move |conn| {
            let prefs = SqlitePrefs::new(conn);
            prefs.set(PREF_CYCLE_FEEDBACK, feedback.value())?;
            prefs.set(PREF_CYCLE_PICK_SUBMIT, pick.value())?;
            prefs.set(PREF_CYCLE_FOCUS, if focus { "1" } else { "0" })?;
            Ok(())
        })
    }

    /// `"<course_id>:<exercise_id|lesson_id>"` → content hash for every
    /// exercise **and** lesson of `courses` (the Courses screen's status
    /// badges and the lesson reader's "updated" badge read this cache).
    fn hash_courses(courses: &[Course]) -> HashMap<String, String> {
        let mut hashes = HashMap::new();
        for course in courses {
            for ex in &course.exercises {
                hashes.insert(exercise_key(&course.meta.id, &ex.id), content_hash(ex));
            }
            for lesson in &course.lessons {
                hashes.insert(
                    lesson_key(&course.meta.id, &lesson.id),
                    lesson_content_hash(lesson),
                );
            }
        }
        hashes
    }

    /// Re-read everything from disk after an import replaced the database /
    /// course files (Settings → Import, `.db` / `.zip`): reload the course
    /// list, drop the cached connection and engine, and reset the session
    /// screens so the restored state takes effect.
    pub(crate) fn reload_after_restore(&mut self) -> anyhow::Result<()> {
        self.courses = if learn_core::fs::is_dir(&self.courses_dir) {
            learn_core::loader::load_dir(&self.courses_dir)
                .with_context(|| format!("loading courses from `{}`", self.courses_dir.display()))?
        } else {
            Vec::new()
        };
        self.content_hashes = Self::hash_courses(&self.courses);
        self.selected = vec![true; self.courses.len()];
        self.load_selected_courses(); // the restored database's remembered picker state
        self.conn = None; // reopened lazily against the restored database
        self.engine = None;
        self.phase = Phase::Picking;
        self.settings_loaded = false; // re-read the restored prefs
        self.load_theme_pref();
        self.load_cycle_prefs();
        self.theme_applied = false; // re-apply the restored theme preference
        self.banner = None; // a restored database starts banner-free
        self.invalidate_gathered();
        Ok(())
    }

    /// The lazy shared connection for dashboard/history/settings queries.
    /// The session [`Engine`] keeps its own.
    ///
    /// Prefer [`LearnApp::with_conn`] for anything that also reads
    /// `self.courses` — the returned reference pins the borrow, owned
    /// results do not.
    pub(crate) fn conn(&mut self) -> anyhow::Result<&Connection> {
        if self.conn.is_none() {
            self.conn = Some(learn_core::storage::open(&self.db_path)?);
        }
        Ok(self.conn.as_ref().expect("just opened"))
    }

    /// Run `f` against the shared connection and hand back its (owned)
    /// result — the borrow ends with the call, so the result composes with
    /// reads of `self` afterwards.
    ///
    /// `pub` as the web build's storage seam: `crates/learn-web`'s
    /// persistence layer checkpoints through it before exporting the
    /// database image from the in-memory VFS.
    pub fn with_conn<T>(
        &mut self,
        f: impl FnOnce(&Connection) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let conn = self.conn()?;
        f(conn)
    }

    /// Is the banner sticky *right now*? The result toast is sticky only
    /// while a session is running (it is replaced by the next result); on
    /// the summary ("Practice complete") or the picker it is stale
    /// information and times out like any other banner — a hanging toast
    /// there is noise, not context.
    fn banner_sticky_now(&self) -> bool {
        self.banner.as_ref().is_some_and(|b| {
            b.sticky && matches!(self.phase, Phase::Exercising(_) | Phase::Reviewing(_))
        })
    }

    /// Show the status banner (result of the last action); auto-hides after
    /// `MESSAGE_TTL`.
    pub(crate) fn set_message(&mut self, ok: bool, text: impl Into<String>) {
        self.banner = Some(Banner {
            ok,
            text: text.into(),
            shown_at: Instant::now(),
            sticky: false,
        });
    }

    /// The fast cycle's result toast: **sticky** — it stays up (top of the
    /// panel) until the next result replaces it, so the page never shifts
    /// mid-exercise.
    pub(crate) fn set_result(&mut self, text: impl Into<String>) {
        self.banner = Some(Banner {
            ok: true,
            text: text.into(),
            shown_at: Instant::now(),
            sticky: true,
        });
    }

    /// Tab switches / knob edits drop the banner — unless it is the sticky
    /// result toast mid-session, which survives until the next result.
    pub(crate) fn dismiss_message(&mut self) {
        if !self.banner_sticky_now() {
            self.banner = None;
        }
    }

    /// The status banner (result of the last action), drawn at the top of
    /// the central panel on **whichever screen set it**. Non-sticky banners
    /// auto-hide after [`MESSAGE_TTL`] — dropping it on the frame it drew
    /// made it a one-frame flash, keeping it forever made it hang. Sticky
    /// ones (the fast cycle's result toast) stay until the next result
    /// replaces them so the page never shifts mid-exercise — but only
    /// *mid-session*: on the summary or the picker they time out like any
    /// other banner (see [`banner_sticky_now`]).
    fn message_banner(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        let sticky = self.banner_sticky_now();
        if !sticky
            && self
                .banner
                .as_ref()
                .is_some_and(|b| b.shown_at.elapsed() >= MESSAGE_TTL)
        {
            self.banner = None;
        }
        let Some(banner) = self.banner.as_ref() else {
            return;
        };
        let (ok, text, shown_at) = (banner.ok, banner.text.clone(), banner.shown_at);
        let color = if ok { p.correct } else { p.wrong };
        egui::Frame::new()
            .fill(charts::mix(p.card_fill, color, 0.10))
            .stroke(Stroke::new(1.0, charts::mix(p.card_border, color, 0.45)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        color,
                        RichText::new(if ok {
                            egui_phosphor::regular::CHECK
                        } else {
                            egui_phosphor::regular::WARNING
                        }),
                    );
                    ui.label(theme::message_with_code(
                        &text,
                        &p,
                        ui.style(),
                        ui.text_valign(),
                    ));
                });
            });
        // Wake up exactly when a non-sticky banner expires, so it
        // disappears without any further input.
        if !sticky {
            ui.ctx()
                .request_repaint_after(MESSAGE_TTL.saturating_sub(shown_at.elapsed()));
        }
        ui.add_space(8.0);
    }

    /// The instant the date-dependent screens (Progress, Courses, the
    /// cached [`gather`] snapshot) render against: the pinned
    /// [`test_clock`](Self::test_clock) when set, the real clock
    /// otherwise.
    pub(crate) fn now_utc(&self) -> chrono::DateTime<chrono::Utc> {
        self.test_clock
            .map_or_else(chrono::Utc::now, |(now, _)| now)
    }

    /// The local-day offset the analytics bucket attempts by: the pinned
    /// offset when [`test_clock`](Self::test_clock) is set, else the
    /// machine's current one.
    pub(crate) fn local_offset(&self) -> chrono::FixedOffset {
        self.test_clock
            .map_or_else(|| *chrono::Local::now().offset(), |(_, off)| off)
    }

    /// The cached [`gather`] snapshot shared by the non-study screens —
    /// rebuilt only when [`invalidate_gathered`] flagged it stale (any
    /// write to attempts/sessions/srs/prefs). `Rc`-cloned so callers can
    /// hold it while reading other `self` fields.
    pub(crate) fn gathered(&mut self) -> anyhow::Result<Rc<Gathered>> {
        if self.gathered.is_none() || self.gathered_dirty {
            let now = self.now_utc();
            let courses = self.courses.clone();
            let g = self.with_conn(move |conn| Ok(gather(conn, &courses, now)?))?;
            self.gathered = Some(Rc::new(g));
            self.gathered_dirty = false;
        }
        Ok(Rc::clone(self.gathered.as_ref().expect("just gathered")))
    }

    /// Flag the cached snapshot stale (call after any DB write that the
    /// Progress/Courses/History/Settings screens derive from).
    pub(crate) fn invalidate_gathered(&mut self) {
        self.gathered_dirty = true;
    }

    /// First-frame theme setup: bundled fonts + the resolved theme.
    fn ensure_theme(&mut self, ctx: &egui::Context) {
        if self.theme_applied {
            return;
        }
        self.theme = theme::resolve(ctx, &self.theme_pref);
        self.palette = self.theme.palette();
        theme::apply(ctx, self.theme);
        self.theme_applied = true;
        if std::env::var_os("LEARN_THEME_DEBUG").is_some() {
            let s = ctx.global_style();
            eprintln!(
                "ensure_theme: {:?} → panel_fill {:?} dark_mode {}",
                self.theme, s.visuals.panel_fill, s.visuals.dark_mode
            );
        }
    }

    /// The app icon (packaging/learn.png) as the header mark: uploaded
    /// once on first use, reused from the cache afterwards. Box-filtered
    /// down on the CPU first (see [`crate::header_icon_rgba`]) — the GPU
    /// back end has no texture mipmaps, and minifying the 512px master
    /// straight to ~26pt aliases into speckle.
    fn header_icon(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        if self.icon_tex.is_none() {
            let (rgba, width, height) = crate::header_icon_rgba()?;
            let image =
                egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba);
            self.icon_tex =
                Some(ctx.load_texture("learn-icon", image, egui::TextureOptions::LINEAR));
        }
        self.icon_tex.as_ref()
    }

    /// The header's theme switcher: persist the choice and re-apply.
    fn theme_switcher(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let current = if self.theme_pref == theme::SYSTEM {
            "Follow system".to_string()
        } else {
            ThemeId::from_name(&self.theme_pref)
                .map_or_else(|| "Follow system".into(), |id| id.label().to_string())
        };
        egui::ComboBox::from_id_salt("theme-switcher")
            .selected_text(RichText::new(format!(
                "{}  {current}",
                egui_phosphor::regular::PALETTE
            )))
            .width(190.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(
                        self.theme_pref == theme::SYSTEM,
                        RichText::new(format!(
                            "{}  Follow system",
                            egui_phosphor::regular::MONITOR
                        )),
                    )
                    .clicked()
                {
                    self.set_theme_pref(ctx, theme::SYSTEM.to_string());
                }
                ui.separator();
                for id in ThemeId::ALL {
                    if ui
                        .selectable_label(
                            self.theme_pref == id.name(),
                            RichText::new(format!(
                                "{}  {}",
                                egui_phosphor::regular::PAINT_BRUSH,
                                id.label()
                            )),
                        )
                        .clicked()
                    {
                        self.set_theme_pref(ctx, id.name().to_string());
                    }
                }
            });
    }

    fn set_theme_pref(&mut self, ctx: &egui::Context, pref: String) {
        self.theme_pref = pref.clone();
        self.theme = theme::resolve(ctx, &pref);
        self.palette = self.theme.palette();
        theme::apply(ctx, self.theme);
        // The math cache keys textures by glyph color — every formula
        // would otherwise re-rasterize on the next frame (and the old
        // palette's textures linger forever).
        self.math_cache.borrow_mut().clear();
        if let Ok(conn) = self.conn() {
            let _ = SqlitePrefs::new(conn).set(PREF_THEME, &pref);
        }
    }

    /// Render one markdown fragment through the shared parse cache, with
    /// `$…$` / `$$…$$` spans rendered as LaTeX textures ([`math`]).
    pub(crate) fn markdown(&mut self, ui: &mut egui::Ui, text: &str) {
        let cache = Rc::clone(&self.math_cache);
        let color = self.palette.text;
        // commonmark renders **bold** with `strong_text_color()` (= the
        // active visual's fg). Override it on a child ui so bold matches the
        // surrounding text instead of the button-on-accent color.
        //
        // No explicit `max_rect`: `new_child` then defaults to the region
        // from the *cursor* to the parent's max_rect. Pinning
        // `ui.max_rect()` instead restarts every fragment at the container's
        // top-left, stacking successive calls on top of each other (prompt +
        // hints, flashcard front + back, feedback header + explanation).
        let mut child = ui.new_child(egui::UiBuilder::new());
        child.visuals_mut().widgets.active.fg_stroke = egui::Stroke::new(1.0, color);
        let render = move |ui: &mut egui::Ui, src: &str, inline: bool| {
            let mut cache = cache.borrow_mut();
            match cache.texture(ui.ctx(), src, inline, color) {
                Ok((handle, size, baseline_from_top)) => {
                    // Baseline-aligned (and centred for `$$…$$`) by the
                    // widget — a plain `egui::Image` would top-align the
                    // tight-cropped PNG and float the glyphs off the text
                    // baseline.
                    ui.add(MathImage {
                        handle,
                        size,
                        baseline_from_top,
                        display: !inline,
                    });
                }
                Err(msg) => {
                    // Unrenderable math: verbatim `$…$` + the reason on hover.
                    ui.weak(format!("${src}$")).on_hover_text(msg);
                }
            }
        };
        let rendered = CommonMarkViewer::new().render_math_fn(Some(&render)).show(
            &mut child,
            &mut self.md_cache,
            text,
        );
        // The child ui drew inside `child`; move the parent's cursor past it.
        ui.advance_cursor_after_rect(rendered.response.rect);
    }

    /// The presentation shuffles of one served exercise, for [`answer_for`].
    fn display_of(next: &NextUp) -> DisplayOrder<'_> {
        DisplayOrder {
            options: next.display_options.as_deref(),
            items: next.display_items.as_deref(),
            lefts: next.display_lefts.as_deref(),
            rights: next.display_rights.as_deref(),
        }
    }

    /// The course title behind a `course_id` (falls back to the id).
    pub(crate) fn course_title(&self, course_id: &str) -> String {
        self.courses
            .iter()
            .find(|c| c.meta.id == course_id)
            .map(|c| c.meta.title.clone())
            .unwrap_or_else(|| course_id.to_string())
    }

    /// Load the checked courses into a fresh engine, begin a session record
    /// and reset the per-session counters.
    fn open_engine(&mut self) -> anyhow::Result<()> {
        let courses: Vec<Course> = self
            .courses
            .iter()
            .enumerate()
            .filter(|(i, _)| self.selected[*i])
            .map(|(_, c)| c.clone())
            .collect();
        let mut engine =
            Engine::new(courses, Some(&self.db_path)).context("opening the session database")?;
        if let Some(seed) = self.session_seed {
            engine = engine.with_seed(seed);
        }
        self.pin_engine_clock(&mut engine);
        engine
            .apply_stored_config()
            .context("loading stored FSRS settings")?;
        engine.begin_session().context("recording the session")?;
        self.engine = Some(engine);
        self.reset_session_stats();
        self.error = None;
        self.banner = None; // a fresh session starts banner-free
        self.invalidate_gathered(); // a new sessions row exists
        Ok(())
    }

    /// Pin a freshly created engine's clock to [`test_clock`](Self::test_clock)
    /// when set (render tests): `begin_session` stamps `started_at` from
    /// the engine's clock, so an unpinned clock leaks wall-clock time into
    /// the History screen's snapshots.
    fn pin_engine_clock(&self, engine: &mut Engine) {
        if let Some((now, _)) = self.test_clock {
            engine.set_now(now);
        }
    }

    /// Zero every per-session counter (attempts and the completion-page
    /// summary stats) and stamp the session's wall-clock start. Called
    /// whenever a fresh engine takes over.
    fn reset_session_stats(&mut self) {
        self.attempts = 0;
        self.correct = 0;
        self.near_miss = 0;
        self.wrong = 0;
        self.hints_used = 0;
        self.intros = 0;
        self.reviews = 0;
        self.streak = 0;
        self.best_streak = 0;
        self.misses.clear();
        self.session_started = Some(Instant::now());
        self.session_ended = None;
    }

    /// Freeze the session-duration stat: called at every transition into
    /// `Phase::Done` (natural exhaustion, "End session", grading error).
    /// Idempotent — the *first* close wins.
    fn stamp_session_end(&mut self) {
        if self.session_ended.is_none() {
            self.session_ended = Some(Instant::now());
        }
    }

    /// Start a regular session over the checked courses.
    pub(crate) fn start_session(&mut self) -> anyhow::Result<Phase> {
        self.open_engine()?;
        self.next_exercise()
    }

    /// Start an adaptive practice session (M8): the engine runs the
    /// weak-spot feed — due reviews first, then exercises ordered by
    /// ascending predicted recall — with the picker's goal and the
    /// include-new choice.
    pub(crate) fn start_practice(&mut self) -> anyhow::Result<Phase> {
        let goal = match self.practice_target {
            PracticeTarget::ClearWeak => PracticeGoal::ClearWeak,
            PracticeTarget::Infinite => PracticeGoal::Infinite,
            PracticeTarget::Attempts => PracticeGoal::Attempts(self.practice_n.max(1)),
        };
        self.open_engine()?;
        if let Some(engine) = &mut self.engine {
            engine.start_practice(goal, self.practice_include_new);
        }
        self.next_exercise()
    }

    /// `engine.next()` → a new exercise screen, or the summary when the
    /// engine is exhausted (closing the session record).
    fn next_exercise(&mut self) -> anyhow::Result<Phase> {
        let engine = self.engine.as_mut().context("no engine")?;
        match engine.next().context("selecting the next exercise")? {
            Some(next) => Ok(Phase::Exercising(Box::new(ExerciseUi::new(next)))),
            None => {
                engine.end_session().context("closing the session record")?;
                self.invalidate_gathered(); // the session record closed
                self.stamp_session_end();
                Ok(Phase::Done {
                    attempts: self.attempts,
                    correct: self.correct,
                })
            }
        }
    }

    /// Submit through the engine: switch to the feedback screen — or, under
    /// the fast cycle, serve the next exercise straight away when the
    /// answer was correct and there is nothing left to read (the toast
    /// carries the verdict; DECISIONS "Exercise cycle").
    fn submit_exercise(
        &mut self,
        ex: ExerciseUi,
        answer: &learn_core::grading::UserAnswer,
    ) -> Phase {
        // A hint *or* a revealed answer marks the attempt as aided — the
        // rating drops one step before FSRS sees it, so peeking never
        // schedules the exercise as fully self-recalled.
        let hinted = ex.hints_used > 0 || ex.answer_revealed;
        let Some(engine) = self.engine.as_mut() else {
            return Phase::Picking;
        };
        let mut graded = false;
        let phase = match engine.submit(answer, hinted) {
            Ok(fb) => {
                self.attempts += 1;
                graded = true;
                // The previous result's banner belongs to the exercise just
                // graded: drop it now — a new result replaces it in place
                // (skip path), the feedback card takes over otherwise.
                self.banner = None;
                if fb.correct {
                    self.correct += 1;
                }
                // Copy the served exercise's stat inputs out and build the
                // feedback view *before* `record_stats`: `record_stats`
                // takes `&mut self`, which would clash with the borrow `fb`
                // holds on `self.engine`.
                let grade = fb.grade; // Copy
                let key = ex.next.exercise_key.clone();
                let snippet = prompt_snippet(&ex.next.exercise);
                let is_new = ex.next.is_new;
                let is_flashcard = matches!(ex.next.exercise.kind, ExerciseKind::Flashcard { .. });
                let explanation = fb.explanation.map(str::to_owned);
                let view = FeedbackView::from_feedback(&fb);
                self.record_stats(grade, hinted, is_new, &key, snippet);
                if self.skips_feedback(&view, explanation.as_deref()) {
                    self.invalidate_gathered(); // a new attempt row exists
                    self.set_result(result_toast(&view, is_flashcard));
                    return match self.next_exercise() {
                        Ok(phase) => phase,
                        Err(e) => {
                            self.error = Some(format!("{e:#}"));
                            self.stamp_session_end();
                            Phase::Done {
                                attempts: self.attempts,
                                correct: self.correct,
                            }
                        }
                    };
                }
                Phase::Reviewing(view)
            }
            Err(e) => {
                self.error = Some(format!("grading failed: {e:#}"));
                Phase::Exercising(Box::new(ex))
            }
        };
        if graded {
            self.invalidate_gathered(); // a new attempt row exists
        }
        phase
    }

    /// Fast cycle: does this graded attempt skip the feedback screen?
    /// Wrong / near-miss / partial always show it; a correct answer
    /// depends on the [`CycleFeedback`] setting.
    fn skips_feedback(&self, view: &FeedbackView, explanation: Option<&str>) -> bool {
        if !matches!(view.grade, Grade::Correct) {
            return false;
        }
        match self.cycle_feedback {
            CycleFeedback::Skip => true,
            CycleFeedback::SkipWithoutExplanation => explanation.is_none(),
            CycleFeedback::Show => false,
        }
    }

    /// Update the per-session summary counters (completion page) after one
    /// graded attempt: grade breakdown, hints, new-vs-reviewed, streak, and
    /// the per-exercise miss tally behind the "most missed" stat.
    /// `snippet` is the precomputed display prompt ([`prompt_snippet`]) —
    /// the caller has already copied it out of the served exercise.
    fn record_stats(
        &mut self,
        grade: Grade,
        hinted: bool,
        is_new: bool,
        exercise_key: &str,
        snippet: String,
    ) {
        match grade {
            Grade::Correct => {
                self.streak += 1;
                self.best_streak = self.best_streak.max(self.streak);
            }
            Grade::NearMiss | Grade::Partial { .. } => self.near_miss += 1,
            Grade::Wrong => self.wrong += 1,
        }
        if !matches!(grade, Grade::Correct) {
            self.streak = 0;
            self.misses
                .entry(exercise_key.to_owned())
                .or_insert((0, snippet))
                .0 += 1;
        }
        if hinted {
            self.hints_used += 1;
        }
        if is_new {
            self.intros += 1;
        } else {
            self.reviews += 1;
        }
    }

    // ------------------------------------------------------- cross-screen nav

    /// "Exercise" from the dashboard/browser: select only it and
    /// start a session immediately.
    pub(crate) fn exercise_course(&mut self, course_id: &str) {
        for (i, course) in self.courses.iter().enumerate() {
            self.selected[i] = course.meta.id == course_id;
        }
        self.persist_selected();
        self.screen = Screen::Exercise;
        self.engine = None;
        self.phase = Phase::Picking;
        match self.start_session() {
            Ok(phase) => self.phase = phase,
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    /// Open (or close) the Read tab's reader on `(course_id, lesson_id)`;
    /// `None` closes it. Every entry point (the Read tab's row buttons,
    /// the Continue-reading shortcut, the Courses tab's Read jump) goes
    /// through here so the auto-mark edge flag re-arms with the open
    /// lesson (FORMAT.md §3).
    pub(crate) fn open_lesson(&mut self, open: Option<(String, String)>) {
        self.read_open = open;
        self.read_auto_marked = false;
    }

    /// "Review" from the course browser: serve one specific exercise
    /// ([`Engine::study`]) inside a recorded session.
    pub(crate) fn review_exercise(&mut self, course_id: &str, exercise_id: &str) {
        match self.try_review_exercise(course_id, exercise_id) {
            Ok(()) => {}
            Err(e) => self.error = Some(format!("{e:#}")),
        }
    }

    fn try_review_exercise(&mut self, course_id: &str, exercise_id: &str) -> anyhow::Result<()> {
        let mut engine = Engine::new(self.courses.clone(), Some(&self.db_path))
            .context("opening the session database")?;
        if let Some(seed) = self.session_seed {
            engine = engine.with_seed(seed);
        }
        self.pin_engine_clock(&mut engine);
        engine
            .apply_stored_config()
            .context("loading stored FSRS settings")?;
        engine.begin_session().context("recording the session")?;
        let next = engine.study(course_id, exercise_id)?;
        let phase = Phase::Exercising(Box::new(ExerciseUi::new(next)));
        self.engine = Some(engine);
        self.reset_session_stats();
        self.phase = phase;
        self.screen = Screen::Exercise;
        self.invalidate_gathered(); // a new sessions row exists
        Ok(())
    }

    // ------------------------------------------------------------- styling

    /// The app's primary (accent) button.
    pub(crate) fn primary_button(p: &Palette, text: &str) -> egui::Button<'static> {
        egui::Button::new(RichText::new(text).strong().color(p.on_accent))
            .fill(p.accent)
            .stroke(Stroke::NONE)
            .min_size(vec2(150.0, 32.0))
    }

    /// Hover/press tint for buttons whose fill is set explicitly —
    /// `Button::fill` overrides the per-state visuals, so the feedback is
    /// painted over the response instead.
    pub(crate) fn paint_button_tint(ui: &egui::Ui, resp: &egui::Response) {
        if resp.hovered() {
            let tint = if resp.is_pointer_button_down_on() {
                Color32::from_black_alpha(30)
            } else {
                Color32::from_white_alpha(26)
            };
            ui.painter()
                .rect_filled(resp.rect, CornerRadius::same(8), tint);
        }
    }

    /// A card: the app's container idiom (fill + border + rounding).
    pub(crate) fn card(p: &Palette) -> egui::Frame {
        egui::Frame::new()
            .fill(p.card_fill)
            .stroke(Stroke::new(1.0, p.card_border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
    }

    /// Per-course due counts (`(due now, due within 7 days)`), best-effort:
    /// an unreadable database yields an empty map (badges just don't show).
    /// Reads the cached snapshot ([`gathered`]) — the horizon lives in
    /// [`learn_core::storage::DUE_WEEK_DAYS`](learn_core::storage::DUE_WEEK_DAYS).
    pub(crate) fn due_counts(&mut self) -> HashMap<String, (usize, usize)> {
        let mut out = HashMap::new();
        let Ok(gathered) = self.gathered() else {
            return out;
        };
        for s in &gathered.snapshot.stats {
            out.insert(s.course_id.clone(), (s.due_count, s.due_next_7d));
        }
        out
    }

    /// Read-lesson count per course, best-effort (an unreadable database
    /// yields an empty map — badges just don't show). Reads the cached
    /// snapshot's `lesson_state` rows; orphan rows (a lesson removed from
    /// its file) don't count.
    pub(crate) fn lesson_read_counts(&mut self) -> HashMap<String, usize> {
        let mut out = HashMap::new();
        let Ok(gathered) = self.gathered() else {
            return out;
        };
        let keys: Vec<(String, String)> = gathered
            .snapshot
            .lessons
            .iter()
            .filter_map(|l| {
                let (_, lesson_id) = l.lesson_key.split_once(':')?;
                Some((l.course_id.clone(), lesson_id.to_string()))
            })
            .collect();
        for course in &self.courses {
            let read = keys
                .iter()
                .filter(|(c, l)| c == &course.meta.id && course.lessons.iter().any(|x| &x.id == l))
                .count();
            if read > 0 {
                out.insert(course.meta.id.clone(), read);
            }
        }
        out
    }

    /// Unread lessons across the courses the *current engine* covers — the
    /// lessons-only "Nothing to study" screen points at them. `None` when
    /// no engine is loaded (best-effort: an unreadable state list counts
    /// nothing).
    pub(crate) fn unread_lesson_count(&self) -> usize {
        let Some(engine) = &self.engine else {
            return 0;
        };
        let read: std::collections::HashSet<String> = engine
            .lesson_states()
            .map(|rows| rows.into_iter().map(|s| s.lesson_key).collect())
            .unwrap_or_default();
        let mut unread = 0;
        for course in engine.courses() {
            for lesson in &course.lessons {
                if !read.contains(&lesson_key(&course.meta.id, &lesson.id)) {
                    unread += 1;
                }
            }
        }
        unread
    }

    /// Load the persisted FSRS knobs into the Settings fields (once).
    pub(crate) fn ensure_settings_loaded(&mut self) {
        if self.settings_loaded {
            return;
        }
        self.settings_loaded = true;
        let Ok(cfg) = self.with_conn(|conn| Ok(stored_config(conn))) else {
            return;
        };
        self.daily_new = cfg.daily_new;
        self.mastery_streak = cfg.mastery_streak;
        self.desired_retention = cfg.desired_retention;
    }

    // ------------------------------------------------------------- screens

    fn exercise_screen(&mut self, ui: &mut egui::Ui) {
        let phase = std::mem::replace(&mut self.phase, Phase::Picking);
        self.phase = match phase {
            Phase::Picking => self.picker(ui),
            Phase::Exercising(ex) => self.exercise(ui, *ex),
            Phase::Reviewing(fb) => self.review(ui, fb),
            Phase::Done { attempts, correct } => self.done(ui, attempts, correct),
        };
    }

    fn picker(&mut self, ui: &mut egui::Ui) -> Phase {
        let p = self.palette;
        theme::title_ui(ui, "Exercise");
        ui.add_space(2.0);
        ui.weak("Pick one or more courses, then start a session — due reviews come first.");
        ui.add_space(10.0);

        if self.courses.is_empty() {
            ui.weak("No courses found — check the courses directory.");
            return Phase::Picking;
        }

        // Selection shortcuts: a count plus right-aligned "Select all" /
        // "Select none" buttons. Each is disabled once it has nothing left
        // to do, so they can never fight the per-course checkboxes.
        let count = self.selected.iter().filter(|&&b| b).count();
        let total = self.courses.len();
        let mut selection_changed = false;
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let all_on = count == total;
                let select_all =
                    egui::Button::new(format!("{}  Select all", egui_phosphor::regular::CHECKS))
                        .small();
                if ui.add_enabled(!all_on, select_all).clicked() {
                    self.selected.fill(true);
                    selection_changed = true;
                }
                let select_none = egui::Button::new(format!(
                    "{}  Select none",
                    egui_phosphor::regular::CHECK_SQUARE_OFFSET
                ))
                .small();
                if ui.add_enabled(count > 0, select_none).clicked() {
                    self.selected.fill(false);
                    selection_changed = true;
                }
                ui.weak(format!("{count} of {total} selected"));
            });
        });
        if selection_changed {
            self.persist_selected();
        }
        ui.add_space(2.0);

        let due = self.due_counts();
        let lesson_reads = self.lesson_read_counts();
        // Reserve the bottom bar (start/practice buttons + the open
        // options row) so it stays inside the viewport: a non-shrinking
        // ScrollArea otherwise eats every pixel and pushes the buttons
        // below the fold, where the mouse can't reach them.
        let options_reserve = if self.practice_open { 190.0 } else { 0.0 };
        let bottom_reserve = 56.0 + options_reserve;
        let available = ui.available_height();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((available - bottom_reserve).max(120.0))
            .show(ui, |ui| {
                for (i, course) in self.courses.iter().enumerate() {
                    let (due_now, due_week) = due.get(&course.meta.id).copied().unwrap_or((0, 0));
                    let reads = lesson_reads.get(&course.meta.id).copied().unwrap_or(0);
                    Self::card(&p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        // `horizontal` (Y-centered), not `horizontal_top`:
                        // the checkbox's rect is `interact_size.y` (30 pt)
                        // tall with the title text centred in it, so a
                        // top-aligned sibling label would sit ~5 pt above
                        // the title. Centring both puts their text on one
                        // axis.
                        ui.horizontal(|ui| {
                            let before = self.selected[i];
                            ui.checkbox(
                                &mut self.selected[i],
                                RichText::new(&course.meta.title)
                                    .strong()
                                    .color(p.text)
                                    .size(15.0),
                            );
                            if self.selected[i] != before {
                                selection_changed = true;
                            }
                            ui.label(
                                RichText::new(format!("· {}", course.meta.id))
                                    .weak()
                                    .size(15.0),
                            );
                        });
                        // The meta row *wraps* inside the card: a card with
                        // enough badges (unread + tags + due counts) would
                        // otherwise overflow the card and clip at the panel
                        // edge — the picker's scroll area is vertical-only.
                        // The indent wrapper keeps every wrapped line aligned
                        // under the checkbox's title. No spacer between title
                        // and row: the wrap scope reserves `interact_size.y`
                        // even for a single line, whose slack supplies the
                        // gap (a few pt of extra card height — the price of
                        // wrapping).
                        ui.horizontal(|ui| {
                            // Align the meta row under the checkbox's title:
                            // the label starts after the checkbox square
                            // (`icon_width`) plus the atom gap
                            // (`icon_spacing`) — egui's CheckboxStyle.
                            ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
                            ui.horizontal_wrapped(|ui| {
                                // The gap between the exercise and lesson
                                // labels is emitted only *between* them, so a
                                // lessons-only card's meta row starts at the
                                // same x as every other card's.
                                let mut first = true;
                                if !course.exercises.is_empty() {
                                    ui.weak(format!("{} exercises", course.exercises.len()));
                                    first = false;
                                }
                                if !course.lessons.is_empty() {
                                    if !first {
                                        ui.add_space(6.0);
                                    }
                                    let unread = course.lessons.len().saturating_sub(reads);
                                    let label = if unread > 0 {
                                        format!(
                                            "{} lessons · {} unread",
                                            course.lessons.len(),
                                            unread
                                        )
                                    } else {
                                        format!("{} lessons", course.lessons.len())
                                    };
                                    ui.weak(label);
                                    if unread > 0 {
                                        ui.add_space(4.0);
                                        charts::badge_wrapped(
                                            ui,
                                            &format!("{unread} unread"),
                                            p.near,
                                            &p,
                                        );
                                    }
                                }
                                for tag in &course.meta.tags {
                                    ui.add_space(4.0);
                                    charts::badge_wrapped(ui, tag, p.weak_text, &p);
                                }
                                if due_now > 0 {
                                    ui.add_space(4.0);
                                    charts::badge_wrapped(
                                        ui,
                                        &format!("{due_now} due now"),
                                        p.accent,
                                        &p,
                                    );
                                }
                                if due_week > 0 {
                                    ui.add_space(4.0);
                                    charts::badge_wrapped(
                                        ui,
                                        &format!("{due_week} due this week"),
                                        p.near,
                                        &p,
                                    );
                                }
                            });
                        });
                    });
                    ui.add_space(8.0);
                }
            });
        if selection_changed {
            self.persist_selected();
        }

        ui.add_space(4.0);
        let mut start = false;
        let mut practice_click = false;
        let mut enter = false;
        ui.horizontal(|ui| {
            let any = self.selected.iter().any(|&b| b);
            let (fill, fg) = if any {
                (p.accent, p.on_accent)
            } else {
                (p.widget_fill, p.weak_text)
            };
            let btn = egui::Button::new(
                RichText::new(format!("{}  Start session", egui_phosphor::regular::PLAY))
                    .color(fg)
                    .strong(),
            )
            .fill(fill)
            .stroke(Stroke::NONE)
            .min_size(vec2(170.0, 34.0));
            let resp = ui.add_enabled(any, btn);
            let clicked = resp.clicked();
            Self::paint_button_tint(ui, &resp);
            ui.input(|i| {
                if i.key_pressed(egui::Key::Enter) {
                    enter = true;
                }
            });
            start = clicked || (enter && any);

            // M8: the adaptive-feed entry point — toggles the options row
            // below (goal + include-new), then starts a practice session.
            ui.add_space(6.0);
            let practice_btn = egui::Button::new(
                RichText::new(format!(
                    "{}  Adaptive practice",
                    egui_phosphor::regular::SHUFFLE
                ))
                .color(p.text)
                .strong(),
            )
            .fill(p.widget_fill)
            .stroke(Stroke::new(1.0, p.card_border))
            .min_size(vec2(180.0, 34.0));
            let resp = ui.add_enabled(any, practice_btn);
            practice_click = resp.clicked();
            Self::paint_button_tint(ui, &resp);
        });
        if practice_click {
            self.practice_open = !self.practice_open;
        }

        if self.practice_open {
            let mut practice_start = false;
            let mut enter_for_practice = false;
            Self::card(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new("Adaptive practice").strong().color(p.text));
                ui.weak(
                    "Feed you the exercises you're about to forget first — \
                     weak spots before their due date.",
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.weak("Goal:");
                    ui.radio_value(
                        &mut self.practice_target,
                        PracticeTarget::ClearWeak,
                        "Clear weak spots",
                    );
                    ui.radio_value(
                        &mut self.practice_target,
                        PracticeTarget::Infinite,
                        "Infinite",
                    );
                    ui.radio_value(
                        &mut self.practice_target,
                        PracticeTarget::Attempts,
                        "N exercises",
                    );
                    if self.practice_target == PracticeTarget::Attempts {
                        // Remember the focus *before* the field renders:
                        // Enter commits the edit and surrenders focus
                        // mid-render, which would hide the very focus this
                        // check needs.
                        let focus_before = ui.memory(|m| m.focused());
                        let resp = ui.add(
                            egui::DragValue::new(&mut self.practice_n)
                                .range(1..=500)
                                .speed(1)
                                .prefix("n = "),
                        );
                        // Enter while the n field holds focus hands the
                        // keyboard to "Start practice" — the next Enter then
                        // starts the practice session — instead of starting
                        // the plain session behind the options card.
                        if enter && focus_before == Some(resp.id) {
                            enter_for_practice = true;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.checkbox(&mut self.practice_include_new, "Include new exercises");
                ui.add_space(8.0);
                let resp =
                    ui.add(Self::primary_button(&p, "Start practice").min_size(vec2(150.0, 30.0)));
                if enter_for_practice {
                    resp.request_focus();
                }
                Self::paint_button_tint(ui, &resp);
                if resp.clicked() {
                    practice_start = true;
                }
            });
            if practice_start {
                return match self.start_practice() {
                    Ok(phase) => phase,
                    Err(e) => {
                        self.error = Some(format!("{e:#}"));
                        Phase::Picking
                    }
                };
            }
            if enter_for_practice {
                // This Enter belonged to the practice flow — it focuses the
                // Start-practice button; it must not start the plain session.
                start = false;
            }
        }

        if start {
            return match self.start_session() {
                Ok(phase) => phase,
                Err(e) => {
                    self.error = Some(format!("{e:#}"));
                    Phase::Picking
                }
            };
        }
        Phase::Picking
    }

    fn exercise(&mut self, ui: &mut egui::Ui, mut ex: ExerciseUi) -> Phase {
        let p = self.palette;

        // ---- header card: badges, course, counters, end session.
        let mut end_clicked = false;
        let course_title = self.course_title(&ex.next.course_id);
        let ex_id = ex.next.exercise.id.clone();
        let is_new = ex.next.is_new;
        Self::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (tag, color) = if ex.next.weak {
                    ("WEAK SPOT", p.wrong)
                } else if ex.next.early {
                    ("PRACTICE", p.accent)
                } else if is_new {
                    ("NEW", p.accent)
                } else {
                    ("REVIEW", p.near)
                };
                charts::badge(ui, tag, color, &p);
                ui.add_space(6.0);
                ui.weak(format!("{course_title} · {ex_id}"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("End session").clicked() {
                        end_clicked = true;
                    }
                    // Practice goal progress ("12 / 20 exercises").
                    if let Some((done, target)) =
                        self.engine.as_ref().and_then(|e| e.practice_progress())
                    {
                        ui.weak(format!("{done} / {target} exercises"));
                        ui.add_space(6.0);
                    }
                    ui.weak(format!("{} done · {} correct", self.attempts, self.correct));
                });
            });
        });
        if end_clicked {
            if let Some(engine) = &mut self.engine {
                let _ = engine.end_session();
            }
            self.invalidate_gathered(); // the session record closed
            self.stamp_session_end();
            return Phase::Done {
                attempts: self.attempts,
                correct: self.correct,
            };
        }
        ui.add_space(8.0);

        // ---- keyboard intents (captured, applied below).
        let mut want = Want::default();
        {
            let kind = &ex.next.exercise.kind;
            let text_kind = matches!(
                kind,
                ExerciseKind::Numeric { .. }
                    | ExerciseKind::FillBlank { .. }
                    | ExerciseKind::FreeText { .. }
            );
            let flashcard = matches!(kind, ExerciseKind::Flashcard { .. });
            let hints_left = ex.hints_used < ex.next.exercise.hints.len();
            ui.input(|i| {
                let press = |k: egui::Key| i.key_pressed(k);
                if press(egui::Key::Enter) && !matches!(kind, ExerciseKind::FreeText { .. }) {
                    want.submit = true;
                }
                // Free text types newlines on plain Enter; Ctrl/Cmd+Enter
                // submits (fast cycle — keeps hands off the mouse).
                if press(egui::Key::Enter)
                    && matches!(kind, ExerciseKind::FreeText { .. })
                    && i.modifiers.command
                {
                    want.submit = true;
                }
                if press(egui::Key::Space) && !flashcard && !text_kind {
                    want.submit = true;
                }
                if !text_kind && hints_left && press(egui::Key::H) {
                    want.hint = true;
                }
                for (n, key) in [
                    (1, egui::Key::Num1),
                    (2, egui::Key::Num2),
                    (3, egui::Key::Num3),
                    (4, egui::Key::Num4),
                    (5, egui::Key::Num5),
                    (6, egui::Key::Num6),
                    (7, egui::Key::Num7),
                    (8, egui::Key::Num8),
                    (9, egui::Key::Num9),
                ] {
                    if press(key) {
                        want.digit = Some(n);
                    }
                }
                if !text_kind {
                    if press(egui::Key::T) {
                        want.boolean = Some(true);
                    }
                    if press(egui::Key::F) {
                        want.boolean = Some(false);
                    }
                }
            });
        }

        // ---- apply key intent to the widget state (before rendering).
        // `key_pick` marks that a *single-choice* kind was just answered by
        // key (digit / T / F) — the fast cycle may submit on it directly.
        let mut key_pick = false;
        if let Some(n) = want.digit {
            match &ex.next.exercise.kind {
                ExerciseKind::MultipleChoice { options, .. } => {
                    let len = ex
                        .next
                        .display_options
                        .as_ref()
                        .map_or(options.len(), Vec::len);
                    if n <= len {
                        ex.inputs.selected_option = Some(n - 1);
                        key_pick = true;
                    }
                }
                ExerciseKind::MultiSelect { options, .. } => {
                    let len = ex
                        .next
                        .display_options
                        .as_ref()
                        .map_or(options.len(), Vec::len);
                    if n <= len {
                        let pos = n - 1;
                        match ex.inputs.selected_options.iter().position(|&q| q == pos) {
                            Some(ix) => {
                                ex.inputs.selected_options.remove(ix);
                            }
                            None => ex.inputs.selected_options.push(pos),
                        }
                    }
                }
                ExerciseKind::Flashcard { .. } if ex.flashcard_revealed => {
                    ex.inputs.self_grade = Some(match n {
                        1 => Rating::Again,
                        2 => Rating::Hard,
                        3 => Rating::Good,
                        _ => Rating::Easy,
                    });
                }
                _ => {}
            }
        }
        if let Some(b) = want.boolean
            && matches!(ex.next.exercise.kind, ExerciseKind::TrueFalse { .. })
        {
            ex.inputs.bool_answer = Some(b);
            key_pick = true;
        }

        // ---- body card: prompt + per-kind widgets + hints.
        let flashcard = matches!(ex.next.exercise.kind, ExerciseKind::Flashcard { .. });
        let mut mouse_pick = false;
        Self::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if ex.next.exercise.prompt.is_some() {
                // `{{slot}}` markers render as blanks, not the raw template.
                let shown = ex.next.exercise.display_prompt();
                self.markdown(ui, &shown);
                ui.add_space(6.0);
            }

            mouse_pick = widgets::exercise_widgets(
                ui,
                self,
                &ex.next.exercise,
                Self::display_of(&ex.next),
                &mut ex.inputs,
                &mut ex.flashcard_revealed,
                &mut ex.focus_pending,
            );

            // Hints: each click reveals the next one; a used hint downgrades
            // the rating (engine-side, ARCHITECTURE §4).
            let hints = &ex.next.exercise.hints;
            if ex.hints_used < hints.len() {
                ui.add_space(8.0);
                let label = format!(
                    "{}  Hint ({}/{})",
                    egui_phosphor::regular::LIGHTNING,
                    ex.hints_used + 1,
                    hints.len()
                );
                if ui.small_button(label).clicked() || want.hint {
                    ex.hints_used += 1;
                }
            }
            for hint in &hints[..ex.hints_used] {
                ui.add_space(6.0);
                self.markdown(ui, hint);
            }

            // Show-answer aid: reveals the canonical answer without
            // grading (kinds without one — free text, flashcards — skip
            // it; flashcards reveal through their own button).
            let canonical = learn_core::engine::session::correct_answer(&ex.next.exercise);
            if let Some(answer) = &canonical {
                ui.add_space(8.0);
                if ex.answer_revealed {
                    ui.horizontal(|ui| {
                        ui.weak("answer:");
                        ui.monospace(answer);
                    });
                } else if ui
                    .small_button(format!("{}  Show answer", egui_phosphor::regular::EYE))
                    .on_hover_text("Reveal the correct answer without grading")
                    .clicked()
                {
                    ex.answer_revealed = true;
                }
            }

            // Flashcards: Enter reveals the back (grade buttons/digits submit).
            if flashcard && want.submit && !ex.flashcard_revealed {
                ex.flashcard_revealed = true;
            }
        });
        ui.add_space(8.0);

        // ---- submit row (flashcards submit through their grade buttons).
        let display = Self::display_of(&ex.next);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs);
        let mut submit = want.submit;
        // Fast cycle: a single-choice pick may submit on its own — which
        // sources count depends on the setting (DECISIONS "Exercise cycle").
        let picked = match self.cycle_pick_submit {
            PickSubmit::Off => false,
            PickSubmit::KeysOnly => key_pick,
            PickSubmit::ClicksAndKeys => key_pick || mouse_pick,
        };
        if !flashcard {
            ui.horizontal(|ui| {
                let btn = Self::primary_button(&p, "Submit");
                let resp = ui.add_enabled(answer.is_some(), btn);
                submit |= resp.clicked();
                Self::paint_button_tint(ui, &resp);
                ui.add_space(6.0);
                ui.weak("Enter");
            });
        } else if let Some(answer) = &answer {
            return self.submit_exercise(ex, answer);
        }
        if (submit || picked)
            && !flashcard
            && let Some(answer) = &answer
        {
            return self.submit_exercise(ex, answer);
        }
        Phase::Exercising(Box::new(ex))
    }

    fn review(&mut self, ui: &mut egui::Ui, fb: FeedbackView) -> Phase {
        let p = self.palette;
        let (mark, icon, color) = match fb.grade {
            Grade::Correct => ("Correct", egui_phosphor::regular::CHECK, p.correct),
            Grade::NearMiss | Grade::Partial { .. } => {
                ("Close", egui_phosphor::regular::EQUALS, p.near)
            }
            Grade::Wrong => ("Wrong", egui_phosphor::regular::X, p.wrong),
        };
        let mut next = false;
        ui.input(|i| {
            if i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space) {
                next = true;
            }
        });

        Self::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.colored_label(color, RichText::new(icon).size(22.0));
                ui.colored_label(color, RichText::new(mark).strong().size(17.0));
                ui.add_space(6.0);
                ui.weak(format!(
                    "rating: {}{}",
                    format!("{:?}", fb.rating).to_lowercase(),
                    if fb.hinted { " (aid used)" } else { "" }
                ));
            });
            if let Some(explanation) = &fb.explanation {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
                self.markdown(ui, explanation);
            }
            if let Some(answer) = &fb.correct_answer {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.weak("correct answer:");
                    ui.monospace(answer);
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.weak(format!(
                    "{}  next review {} — due {}",
                    egui_phosphor::regular::TIMER,
                    format_interval(fb.interval_days),
                    fb.due
                ));
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let resp = ui.add(Self::primary_button(&p, "Next exercise"));
            Self::paint_button_tint(ui, &resp);
            if resp.clicked() {
                next = true;
            }
            ui.add_space(6.0);
            ui.weak("Enter");
        });
        if next {
            return match self.next_exercise() {
                Ok(phase) => phase,
                Err(e) => {
                    self.error = Some(format!("{e:#}"));
                    self.stamp_session_end();
                    Phase::Done {
                        attempts: self.attempts,
                        correct: self.correct,
                    }
                }
            };
        }
        Phase::Reviewing(fb)
    }

    fn done(&mut self, ui: &mut egui::Ui, attempts: usize, correct: usize) -> Phase {
        let p = self.palette;
        let practicing = self.engine.as_ref().and_then(|e| e.practice()).is_some();
        theme::title_ui(
            ui,
            if practicing {
                "Practice complete"
            } else {
                "Session complete"
            },
        );
        ui.add_space(10.0);

        if attempts == 0 {
            // Nothing was served (e.g. "Exercise" on an already finished
            // course): explain instead of showing a row of zeros — the
            // way out is the buttons below.
            let unread = self.unread_lesson_count();
            let lesson_hint = match unread {
                0 => String::new(),
                1 => " There is an unread lesson — open it from the Read tab.".to_string(),
                n => format!(" There are {n} unread lessons — open them from the Read tab."),
            };
            ui.weak(if practicing {
                "Nothing to practice right now — every introduced exercise is \
                 above the recall target and recovered from its last lapse. \
                 Weak spots return to the feed as memories decay or when they \
                 come due; check Progress for what's coming up."
            } else {
                "Nothing to study — every exercise in the selected courses is \
                 mastered or scheduled for a later date. Pick other courses, \
                 or check Progress for what's coming up."
            });
            if !lesson_hint.is_empty() {
                ui.weak(lesson_hint);
            }
            ui.add_space(12.0);
        } else {
            let pct = format!("{:.0}%", 100.0 * correct as f64 / attempts as f64);
            let duration = match (self.session_started, self.session_ended) {
                (Some(start), Some(end)) => format_duration(end - start),
                (Some(start), None) => format_duration(start.elapsed()),
                (None, _) => "—".to_string(),
            };
            let weakest = self
                .misses
                .values()
                .max_by_key(|(count, _)| *count)
                .map(|(_, prompt)| prompt.clone());
            // Equal thirds: each card claims `available_width()` in turn would
            // let the first one eat the whole row and push the others off-screen.
            // The frame adds a 14pt margin on each side, so the *inner* width is
            // the card's third minus 2×14. Card spacing is egui's default
            // item_spacing (8pt) — the row budgets exactly two of those;
            // adding more here overflows the third card past the edge.
            let share = (ui.available_width() - 16.0) / 3.0 - 28.0;
            let stat = |ui: &mut egui::Ui, value: &str, label: &str, color: egui::Color32| {
                Self::card(&p).show(ui, |ui| {
                    ui.set_width(share);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(value).size(26.0).strong().color(color));
                        ui.weak(label);
                    });
                });
            };
            // A text stat (the weakest exercise's prompt): same card chrome,
            // but the value wraps at a readable size instead of 26pt numerals.
            let stat_text = |ui: &mut egui::Ui, value: &str, label: &str, color: egui::Color32| {
                Self::card(&p).show(ui, |ui| {
                    ui.set_width(share);
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Label::new(RichText::new(value).strong().color(color)).wrap());
                        ui.weak(label);
                    });
                });
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0; // the row budgets exactly two 8pt gaps
                stat(ui, &attempts.to_string(), "attempts", p.text);
                stat(ui, &correct.to_string(), "correct", p.correct);
                stat(ui, &pct, "accuracy", p.accent);
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                stat(ui, &duration, "session time", p.text);
                stat(
                    ui,
                    &self.hints_used.to_string(),
                    "aid used (hint / answer)",
                    p.near,
                );
                stat(ui, &self.best_streak.to_string(), "best streak", p.accent);
            });
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                stat_text(
                    ui,
                    &format!("{} / {} / {}", self.correct, self.near_miss, self.wrong),
                    "correct / close / wrong",
                    p.text,
                );
                stat_text(
                    ui,
                    &format!("{} / {}", self.intros, self.reviews),
                    "new / reviewed",
                    p.correct,
                );
                match &weakest {
                    Some(prompt) => stat_text(ui, prompt, "most missed exercise", p.near),
                    None => stat_text(ui, "—", "no missed exercises", p.text),
                }
            });
            ui.add_space(12.0);
        }

        // Collect the requested transition instead of mutating `self.phase`
        // in place: the `Phase::Done` this function *returns* is assigned
        // over `self.phase` by `exercise_screen`, so an in-place reset would be
        // clobbered and the summary would re-assert itself every frame.
        let mut restart = false;
        ui.horizontal(|ui| {
            let resp = ui.add(Self::primary_button(&p, "New session"));
            Self::paint_button_tint(ui, &resp);
            if resp.clicked() {
                restart = true;
            }
            ui.input(|i| {
                if i.key_pressed(egui::Key::Enter) {
                    restart = true;
                }
            });
        });
        if restart {
            self.engine = None;
            self.selected = vec![true; self.courses.len()];
            self.persist_selected();
            return Phase::Picking;
        }
        Phase::Done { attempts, correct }
    }
}

impl eframe::App for LearnApp {
    /// eframe's web runner downcasts through this (`WebRunner::app_mut`
    /// panics without it — `learn-web`'s persistence timer calls it);
    /// the native entry never touches it. Copy-paste from epi's docs.
    #[cfg(target_arch = "wasm32")]
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.ensure_theme(&ctx);
        let p = self.palette;

        // ---- file-dialog results (wasm delivers them through channels —
        // see `dialogs`; native dialogs resolve synchronously and never
        // fill these slots). A pending dialog keeps the repaint loop
        // alive so the drain runs the frame the user picks a file.
        if let Some(paths) = dialogs::drain(&mut self.pending_add_courses) {
            self.add_queue.extend(paths);
            self.process_queue();
        }
        if let Some(Some(path)) = dialogs::drain(&mut self.pending_import) {
            self.apply_import(path);
        }
        if self.pending_add_courses.is_some() || self.pending_import.is_some() {
            ctx.request_repaint();
        }

        // ---- header
        egui::Panel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(p.panel_fill)
                    .inner_margin(egui::Margin::symmetric(14, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // The app icon is the top-left mark (replaces the old
                    // graduation-cap glyph); falls back to nothing if the
                    // embedded PNG fails to decode.
                    if let Some(tex) = self.header_icon(&ctx) {
                        ui.add(
                            egui::Image::from_texture(tex)
                                .max_size(egui::Vec2::splat(26.0))
                                .sense(egui::Sense::hover()),
                        );
                    }
                    ui.label(RichText::new("learn").strong().color(p.text).size(19.0));
                    ui.add_space(2.0);
                    // The subtitle yields first when the window is too
                    // narrow — otherwise the right-aligned theme switcher
                    // (190pt wide) overlaps it. 320pt ≈ subtitle + switcher.
                    if ui.available_width() > 320.0 {
                        ui.weak("· study sessions");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.theme_switcher(ui, &ctx);
                    });
                });
            });

        // ---- nav
        egui::Panel::left("nav")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.panel_fill)
                    .inner_margin(egui::Margin::symmetric(10, 10)),
            )
            .show(ui, |ui| {
                ui.add_space(4.0);
                for screen in [
                    Screen::Exercise,
                    Screen::Read,
                    Screen::Progress,
                    Screen::Courses,
                    Screen::History,
                    Screen::Settings,
                ] {
                    let (icon, label) = screen.nav_item();
                    let selected = self.screen == screen;
                    let text = RichText::new(format!("{icon}   {label}"));
                    let text = if selected {
                        text.color(p.accent).strong()
                    } else {
                        text
                    };
                    // Full-width nav rows: same selectable look, but the
                    // click target (and selection background) spans the
                    // whole column via `Button::min_size`.
                    let width = ui.available_width();
                    let button =
                        egui::Button::selectable(selected, text).min_size(egui::vec2(width, 0.0));
                    if ui.add(button).clicked() {
                        self.screen = screen;
                        self.dismiss_message(); // tab switch dismisses the banner
                    }
                    ui.add_space(2.0);
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.weak(format!("v{}", env!("CARGO_PKG_VERSION")));
                });
            });

        // ---- central
        egui::CentralPanel::default().show(ui, |ui| {
            self.message_banner(ui);
            // The error banner carries a close button — without one the
            // message lingered until some unrelated interaction cleared it.
            if let Some(err) = self.error.clone() {
                let tint = charts::mix(p.card_fill, p.wrong, 0.10);
                let mut dismissed = false;
                egui::Frame::new()
                    .fill(tint)
                    .stroke(Stroke::new(1.0, charts::mix(p.card_border, p.wrong, 0.45)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.colored_label(
                                p.wrong,
                                RichText::new(egui_phosphor::regular::WARNING).size(15.0),
                            );
                            // The message column is width-capped to leave
                            // room for the dismiss button: a long error
                            // wraps beside it instead of overflowing the
                            // panel edge and pushing the button out of
                            // sight (same pattern as the reader's header).
                            // Backtick-delimited spans render as code chips
                            // (RichText does no markdown parsing).
                            ui.vertical(|ui| {
                                ui.set_max_width((ui.available_width() - 30.0).max(80.0));
                                ui.add(
                                    egui::Label::new(theme::message_with_code(
                                        &err,
                                        &p,
                                        ui.style(),
                                        ui.text_valign(),
                                    ))
                                    .wrap(),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                                if ui
                                    .small_button(
                                        RichText::new(egui_phosphor::regular::X).size(13.0),
                                    )
                                    .on_hover_text("Dismiss")
                                    .clicked()
                                {
                                    dismissed = true;
                                }
                            });
                        });
                    });
                if dismissed {
                    self.error = None;
                }
                ui.add_space(8.0);
            }
            match self.screen {
                Screen::Exercise => self.exercise_screen(ui),
                Screen::Read => self.read_screen(ui),
                Screen::Progress => self.progress_screen(ui),
                Screen::Courses => self.courses_screen(ui),
                Screen::History => self.history_screen(ui),
                Screen::Settings => self.settings_screen(ui),
            }
        });
    }
}

/// A one-line snippet of an exercise's prompt for the compact summary
/// cards: control characters dropped, trimmed, ellipsized past 48 chars.
fn prompt_snippet(exercise: &Exercise) -> String {
    const MAX: usize = 48;
    let text: String = exercise
        .display_prompt()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let text = text.trim();
    if text.chars().count() <= MAX {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MAX - 1).collect();
    out.push('…');
    out
}

/// Compact session duration for the summary card: "42s", "3m 07s", "1h 02m".
fn format_duration(d: std::time::Duration) -> String {
    let secs = d.as_secs();
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, (secs % 3600) / 60),
    }
}

/// The transient toast standing in for a skipped feedback screen: the
/// verdict plus the next-review date (the feedback card's key payload).
/// Flashcards are always graded "correct" by the engine — surface their
/// self-rating instead, the signal that actually carries.
fn result_toast(view: &FeedbackView, flashcard: bool) -> String {
    let head = if flashcard {
        format!(
            "self-graded {}",
            format!("{:?}", view.rating).to_lowercase()
        )
    } else {
        "correct".to_string()
    };
    format!(
        "{head} · next review in {}",
        format_interval(view.interval_days)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use learn_core::grading::UserAnswer;
    use std::path::PathBuf;

    /// A course file from the workspace fixture directory.
    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../courses")
            .join(name)
    }

    /// A `LearnApp` over the math fixture with a throwaway database.
    fn app() -> LearnApp {
        app_of("math.toml")
    }

    /// A `LearnApp` over a fixture course with a throwaway database.
    fn app_of(name: &str) -> LearnApp {
        let course = learn_core::loader::load_file(&fixture(name)).expect("fixture course");
        let db = std::env::temp_dir().join(format!("learn_gui_{}.db", uuid::Uuid::new_v4()));
        LearnApp::new(vec![course], db, std::env::temp_dir())
    }

    /// Take the exercise on screen out of `app.phase` (the fast-cycle tests
    /// drive `submit_exercise` directly, like the session test below).
    fn take_exercise(app: &mut LearnApp) -> ExerciseUi {
        let phase = std::mem::replace(&mut app.phase, Phase::Picking);
        let Phase::Exercising(ex) = phase else {
            panic!("expected an exercise on screen, got {phase:?}");
        };
        *ex
    }

    /// Drive the engine-facing half of the GUI over a fixture course:
    /// start → serve → answer → feedback → counters. The widget layer is
    /// covered by `answer::tests`; this checks the screen state machine.
    #[test]
    fn gui_session_serves_and_grades_a_fixture_exercise() {
        let mut app = app();
        // This test pins the *feedback screen* path — the fast cycle would
        // auto-advance a correct answer (it has its own tests below).
        app.cycle_feedback = CycleFeedback::Show;
        let phase = app.start_session().expect("start session");
        let Phase::Exercising(ex) = phase else {
            panic!("expected the first exercise, got {phase:?}");
        };
        let ex = *ex;
        assert!(matches!(
            ex.next.exercise.kind,
            ExerciseKind::MultipleChoice { .. }
        ));
        let display = LearnApp::display_of(&ex.next);
        let inputs = AnswerInputs {
            selected_option: Some(0),
            ..Default::default()
        };
        let answer = answer_for(&ex.next.exercise, &display, &inputs).expect("valid answer");
        assert!(matches!(answer, UserAnswer::Choice(_)));

        let phase = app.submit_exercise(ex, &answer);
        assert!(
            matches!(phase, Phase::Reviewing(_)),
            "feedback screen, got {phase:?}"
        );
        assert_eq!(app.attempts, 1);
        // The attempt was recorded against a session row.
        assert!(app.engine.as_ref().unwrap().session_id().is_some());

        // Summary counters: the first served exercise is an introduction,
        // the streak/miss tallies agree with the verdict, and the session
        // start was stamped.
        assert_eq!(app.intros, 1);
        assert_eq!(app.reviews, 0);
        assert!(app.session_started.is_some());
        assert_eq!(app.correct + app.near_miss + app.wrong, app.attempts);
        assert_eq!(
            app.misses.values().map(|(n, _)| *n).sum::<usize>(),
            if app.correct == 1 { 0 } else { 1 }
        );
        assert_eq!(app.best_streak as usize, app.correct);

        learn_core::fs::remove_file(&app.db_path).ok();
    }

    // ------------------------------------------------------- fast cycle

    /// The default setting: a correct answer skips the feedback screen —
    /// the next exercise serves straight away and the toast carries the
    /// verdict + the next-review date.
    #[test]
    fn fast_cycle_auto_advances_on_correct() {
        let mut app = app();
        assert_eq!(app.cycle_feedback, CycleFeedback::Skip, "the default");
        app.review_exercise("math", "math-004"); // numeric: 90 / 1.5 = 60
        let mut ex = take_exercise(&mut app);
        ex.inputs.numeric_input = "60".to_string();
        let display = LearnApp::display_of(&ex.next);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs).expect("valid answer");
        let phase = app.submit_exercise(ex, &answer);
        assert!(
            matches!(phase, Phase::Exercising(_) | Phase::Done { .. }),
            "auto-advance, not the feedback card — got {phase:?}"
        );
        assert_eq!(app.attempts, 1);
        assert_eq!(app.correct, 1);
        let banner = app.banner.as_ref().expect("the result toast");
        assert!(banner.ok, "the toast reads as a success");
        let text = &banner.text;
        assert!(
            text.contains("correct"),
            "toast carries the verdict: {text}"
        );
        assert!(
            text.contains("next review"),
            "toast carries the schedule: {text}"
        );
        learn_core::fs::remove_file(&app.db_path).ok();
    }

    /// `SkipWithoutExplanation`: the feedback card stays when the exercise
    /// carries an explanation — authored content is never silently dropped.
    #[test]
    fn fast_cycle_explanation_mode_keeps_the_feedback_card() {
        let mut app = app();
        app.cycle_feedback = CycleFeedback::SkipWithoutExplanation;
        app.review_exercise("math", "math-004"); // carries an explanation
        let mut ex = take_exercise(&mut app);
        ex.inputs.numeric_input = "60".to_string();
        let display = LearnApp::display_of(&ex.next);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs).expect("valid answer");
        let phase = app.submit_exercise(ex, &answer);
        assert!(
            matches!(phase, Phase::Reviewing(_)),
            "explanation ⇒ feedback screen, got {phase:?}"
        );
        // …while an explanation-less exercise (a flashcard) still advances.
        let db1 = std::mem::take(&mut app.db_path);
        learn_core::fs::remove_file(&db1).ok();
        let mut app = app_of("logic.toml");
        app.cycle_feedback = CycleFeedback::SkipWithoutExplanation;
        app.review_exercise("logic", "lg-006");
        let mut ex = take_exercise(&mut app);
        ex.inputs.self_grade = Some(Rating::Good);
        let display = LearnApp::display_of(&ex.next);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs).expect("valid answer");
        let phase = app.submit_exercise(ex, &answer);
        assert!(
            matches!(phase, Phase::Exercising(_) | Phase::Done { .. }),
            "no explanation ⇒ auto-advance, got {phase:?}"
        );
        learn_core::fs::remove_file(&app.db_path).ok();
    }

    /// Wrong and near-miss answers always get the full feedback screen,
    /// whatever the setting says.
    #[test]
    fn fast_cycle_imperfect_answers_still_show_feedback() {
        let mut wrong = app(); // default Skip
        wrong.review_exercise("math", "math-001"); // multiple_choice, answer "56"
        let mut ex = take_exercise(&mut wrong);
        let display = LearnApp::display_of(&ex.next);
        let options = display.options.as_ref().expect("choice display");
        // The canonical answer is option index 1 ("56"): pick a display
        // position whose canonical option is *not* the answer.
        let wrong_pos = options
            .iter()
            .position(|&idx| idx != 1)
            .expect("a wrong option exists");
        ex.inputs.selected_option = Some(wrong_pos);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs).expect("valid answer");
        let phase = wrong.submit_exercise(ex, &answer);
        assert!(
            matches!(phase, Phase::Reviewing(_)),
            "wrong ⇒ feedback screen, got {phase:?}"
        );
        learn_core::fs::remove_file(&wrong.db_path).ok();
        // A near-miss numeric (within 2× tolerance) behaves the same.
        let mut near = app();
        near.review_exercise("math", "math-004"); // 60 ± 0.5
        let mut ex = take_exercise(&mut near);
        ex.inputs.numeric_input = "59.2".to_string(); // 0.8 off ⇒ NearMiss band
        let display = LearnApp::display_of(&ex.next);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs).expect("valid answer");
        let phase = near.submit_exercise(ex, &answer);
        assert!(
            matches!(phase, Phase::Reviewing(_)),
            "near-miss ⇒ feedback screen, got {phase:?}"
        );
        learn_core::fs::remove_file(&near.db_path).ok();
    }

    /// Submitting the current exercise drops the previous result's banner:
    /// the new result replaces it in place (skip path) or the feedback card
    /// takes over — a stale toast must never outlive its exercise.
    #[test]
    fn submit_drops_the_previous_result_banner() {
        let mut app = app();
        app.banner = Some(Banner {
            ok: true,
            text: "stale result".to_string(),
            shown_at: Instant::now(),
            sticky: true,
        });
        app.review_exercise("math", "math-004");
        let mut ex = take_exercise(&mut app);
        ex.inputs.numeric_input = "59.2".to_string(); // near-miss ⇒ feedback
        let display = LearnApp::display_of(&ex.next);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs).expect("valid answer");
        let phase = app.submit_exercise(ex, &answer);
        assert!(matches!(phase, Phase::Reviewing(_)));
        assert!(
            app.banner.is_none(),
            "the feedback card carries this result"
        );
        learn_core::fs::remove_file(&app.db_path).ok();
    }

    /// The result toast is **sticky**: a tab switch / knob edit drops plain
    /// banners but keeps the result until the next result replaces it — the
    /// page must not shift mid-exercise.
    #[test]
    fn result_toast_is_sticky_until_replaced() {
        let mut app = app();
        app.review_exercise("math", "math-004");
        let mut ex = take_exercise(&mut app);
        ex.inputs.numeric_input = "60".to_string();
        let display = LearnApp::display_of(&ex.next);
        let answer = answer_for(&ex.next.exercise, &display, &ex.inputs).expect("valid answer");
        let phase = app.submit_exercise(ex, &answer);
        assert!(matches!(phase, Phase::Exercising(_)));
        app.phase = phase; // the shell assigns the returned phase
        assert!(app.banner.as_ref().expect("toast").sticky);
        // Tab-switch dismissal keeps the sticky result…
        app.dismiss_message();
        assert!(app.banner.as_ref().expect("toast").sticky);
        // …while a plain banner dies on the same call.
        app.set_message(false, "temporary");
        assert!(!app.banner.as_ref().expect("banner").sticky);
        app.dismiss_message();
        assert!(app.banner.is_none());
        learn_core::fs::remove_file(&app.db_path).ok();
    }

    /// Stickiness follows the session: the result toast survives mid-session,
    /// but on the summary ("Practice complete") or the picker it is stale
    /// information and times out like any other banner.
    #[test]
    fn result_toast_times_out_once_the_session_ends() {
        let toast = || Banner {
            ok: true,
            text: "correct · next review in 1d".to_string(),
            shown_at: Instant::now(),
            sticky: true,
        };
        let mut app = app();
        app.banner = Some(toast());
        assert!(!app.banner_sticky_now(), "picker: toast times out");
        app.dismiss_message();
        assert!(app.banner.is_none(), "and the picker drops it");
        let phase = app.start_session().expect("start session");
        app.phase = phase;
        assert!(matches!(app.phase, Phase::Exercising(_)));
        // (open_engine cleared the banner for the fresh session — the next
        // result sets it again; here we plant one mid-session.)
        app.banner = Some(toast());
        assert!(app.banner_sticky_now(), "mid-session: toast survives");
        app.phase = Phase::Done {
            attempts: 1,
            correct: 1,
        };
        assert!(!app.banner_sticky_now(), "summary: toast times out");
        app.dismiss_message();
        assert!(app.banner.is_none());
        learn_core::fs::remove_file(&app.db_path).ok();
    }

    /// The three settings round-trip through the `prefs` table (a fresh
    /// app over the same database reads them back).
    #[test]
    fn cycle_prefs_round_trip_through_the_database() {
        let mut app = app();
        app.cycle_feedback = CycleFeedback::SkipWithoutExplanation;
        app.cycle_pick_submit = PickSubmit::KeysOnly;
        app.cycle_focus = false;
        app.persist_cycle_prefs().expect("persist");
        let reloaded = LearnApp::new(
            app.courses.clone(),
            app.db_path.clone(),
            app.courses_dir.clone(),
        );
        assert_eq!(
            reloaded.cycle_feedback,
            CycleFeedback::SkipWithoutExplanation
        );
        assert_eq!(reloaded.cycle_pick_submit, PickSubmit::KeysOnly);
        assert!(!reloaded.cycle_focus);
        // A broken/missing value keeps the default rather than panicking.
        assert_eq!(CycleFeedback::parse("nonsense"), None);
        assert_eq!(PickSubmit::parse(""), None);
        assert_eq!(CycleFeedback::parse(" show "), Some(CycleFeedback::Show));
        learn_core::fs::remove_file(&app.db_path).ok();
    }

    #[test]
    fn duration_and_snippet_helpers_format_compactly() {
        assert_eq!(format_duration(std::time::Duration::from_secs(42)), "42s");
        assert_eq!(
            format_duration(std::time::Duration::from_secs(187)),
            "3m 07s"
        );
        assert_eq!(
            format_duration(std::time::Duration::from_secs(3720)),
            "1h 02m"
        );
        let course = learn_core::loader::load_file(&fixture("math.toml")).expect("math");
        let ex = &course.exercises[0];
        let snippet = prompt_snippet(ex);
        assert!(snippet.chars().count() <= 48);
        assert!(!snippet.is_empty());
    }

    #[test]
    fn review_exercise_serves_the_requested_one() {
        let mut app = app();
        // math-003 exists in the fixture; serve it directly, bypassing the queue.
        app.review_exercise("math", "math-003");
        assert_eq!(app.screen, Screen::Exercise);
        let Phase::Exercising(ex) = &app.phase else {
            panic!("expected the served exercise, got {:?}", app.phase);
        };
        assert_eq!(ex.next.exercise.id, "math-003");
        // Unknown exercise ⇒ error banner, no panic.
        app.review_exercise("math", "nope");
        assert!(app.error.as_deref().unwrap_or("").contains("not found"));
        learn_core::fs::remove_file(&app.db_path).ok();
    }

    #[test]
    fn theme_switch_persists_to_prefs() {
        let mut app = app();
        let ctx = egui::Context::default();
        app.set_theme_pref(&ctx, ThemeId::Paper.name().to_string());
        assert_eq!(app.theme, ThemeId::Paper);
        assert_eq!(app.palette, ThemeId::Paper.palette());
        let conn = app.conn().unwrap();
        assert_eq!(
            SqlitePrefs::new(conn).get(PREF_THEME).unwrap().as_deref(),
            Some("paper")
        );
        // Garbage pref resolves to a concrete theme (never panics).
        app.set_theme_pref(&ctx, "nonsense".to_string());
        assert!(ThemeId::ALL.contains(&app.theme));
        learn_core::fs::remove_file(&app.db_path).ok();
    }
}
