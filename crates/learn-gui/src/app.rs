//! The [`eframe::App`] shell: navigation, header and the app-wide state
//! every screen reads (M6c). The Study screen's session flow — the phase
//! machine the [`Phase`] vocabulary names — lives in
//! [`screens::session`](super::screens::session); the vocabulary types it
//! defines ([`ExerciseUi`], [`FeedbackView`]) are re-exported here next to
//! [`Phase`].
//!
//! The other screens live in [`screens`](super::screens) as `impl
//! LearnApp` blocks with their own data structs.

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
use egui::{CornerRadius, Margin, RichText, Stroke};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use rusqlite::Connection;

use learn_core::engine::session::{
    Engine, PREF_CYCLE_FEEDBACK, PREF_CYCLE_FOCUS, PREF_CYCLE_PICK_SUBMIT, PREF_THEME,
    stored_config,
};
use learn_core::hash::{content_hash, lesson_content_hash};
use learn_core::model::course::Course;
use learn_core::model::progress::{exercise_key, lesson_key};
use learn_core::storage::{
    ExclusionRepository as _, Gathered, PrefsRepository as _, SqliteExclusions, SqlitePrefs, gather,
};

use super::charts;
use super::dialogs;
use super::math::{MathCache, MathImage};
use super::screens::courses::{MergeDialog, RemoveDialog, RenameDialog};
use super::theme::{self, Palette, ThemeId};
use super::widgets;

pub(crate) use super::screens::session::{ExerciseUi, FeedbackView};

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

/// The nav destinations in order — the left column (desktop) and the
/// compact bottom tab bar (phones) iterate this same list.
const SCREENS: [Screen; 6] = [
    Screen::Exercise,
    Screen::Read,
    Screen::Progress,
    Screen::Courses,
    Screen::History,
    Screen::Settings,
];

/// Below this window width the shell goes **compact**: the left nav
/// column becomes a bottom tab bar (the mobile convention) and the wide
/// row layouts on the session screens stack. Desktop widths keep the
/// classic shell untouched.
const COMPACT_WIDTH: f32 = 600.0;

/// Below this width the header's theme switcher collapses to an
/// icon-only combo box — the labelled one is 190 pt wide, more than
/// half of a phone header.
const COMPACT_THEME_WIDTH: f32 = 520.0;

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
    /// Include an excluded exercise in the feed again (`course_id`,
    /// `exercise_id`).
    IncludeExercise(String, String),
    /// Open a lesson in the Read tab (`course_id`, `lesson_id`).
    ReadLesson(String, String),
}

/// How long the status banner stays up before auto-hiding (a tab switch
/// dismisses it immediately — see the nav in [`LearnApp::ui`]).
const MESSAGE_TTL: Duration = Duration::from_secs(5);

/// Pref key: the picker's checked courses, comma-joined by id (`""` =
/// none). Missing ⇒ every course selected (the pre-persistence default).
const PREF_SELECTED_COURSES: &str = "selected_courses";

/// "1" = the header toggle hid the left nav column (the bottom tab bar
/// navigates while it is hidden).
const PREF_NAV_HIDDEN: &str = "nav_hidden";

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
    /// The header toggle hid the left nav column (the bottom tab bar
    /// takes over navigation while it is hidden); persisted per database.
    pub(crate) nav_hidden: bool,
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
    pub(crate) session_started: Option<Instant>,
    /// Wall-clock stamp of when the session closed — frozen so the summary's
    /// duration stops ticking. Set by [`stamp_session_end`](Self::stamp_session_end)
    /// at every transition into `Phase::Done`.
    pub(crate) session_ended: Option<Instant>,
    /// `NearMiss` / `Partial` verdicts (grade breakdown).
    pub(crate) near_miss: usize,
    /// `Wrong` verdicts (grade breakdown).
    pub(crate) wrong: usize,
    /// Attempts that used at least one hint.
    pub(crate) hints_used: usize,
    /// Exercises introduced for the first time vs reviewed ("new /
    /// reviewed" stat).
    pub(crate) intros: usize,
    pub(crate) reviews: usize,
    /// Current and best consecutive-correct run.
    pub(crate) streak: u32,
    pub(crate) best_streak: u32,
    /// `exercise_key` → (misses, prompt snippet) for the "most missed
    /// exercise" stat. Only exercises with at least one non-correct
    /// attempt appear.
    pub(crate) misses: HashMap<String, (usize, String)>,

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
    /// The Courses browser's header (title + search toolbar + the
    /// Expand/Collapse-all row) is folded to a lone caret row so the
    /// course list keeps the whole viewport — in-memory, like
    /// [`read_header_folded`](Self::read_header_folded).
    pub(crate) courses_header_folded: bool,
    /// The Exercise picker's header (title + subtitle + selection
    /// cluster) folded — see [`courses_header_folded`](Self::courses_header_folded).
    pub(crate) picker_header_folded: bool,
    /// The Read tab's list header (title + description + the
    /// continue-reading/Expand/Collapse toolbar) folded — see
    /// [`courses_header_folded`](Self::courses_header_folded).
    pub(crate) read_list_header_folded: bool,
    /// Ids of the courses whose exercise table is expanded (multi-expand).
    pub(crate) expanded_courses: Vec<String>,
    /// The **unfolded** sections inside expanded course cards:
    /// `(course_id, section)` with the section `"lessons"` or
    /// `"exercises"`. Sections start **folded** (an empty list folds
    /// every section) — a per-visit affordance like the header folds
    /// above, not a persisted preference. "Expand all" opens every
    /// section of every match; "Collapse all" folds them back.
    pub(crate) course_sections_open: Vec<(String, String)>,
    /// The lesson the Read tab's reader has open: `(course_id,
    /// lesson_id)`. `None` = no reader panel.
    pub(crate) read_open: Option<(String, String)>,
    /// Courses whose lesson list is collapsed on the Read tab
    /// (empty = all expanded). The Courses tab keeps its own
    /// `expanded_courses` for the opposite polarity.
    pub(crate) read_collapsed: Vec<String>,
    /// The reader's header is folded to a one-line strip (title + Close)
    /// so the lesson body gets the whole viewport — toggled by the
    /// header's caret button, in-memory only.
    pub(crate) read_header_folded: bool,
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
    /// Last used export/import path — seeds the save dialogs' file *name*
    /// (the start *directory* comes from the persisted `last_dialog_dir`
    /// pref; there is no on-screen path entry any more — the native file
    /// dialogs replace it).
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
            nav_hidden: false,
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
            courses_header_folded: false,
            picker_header_folded: false,
            read_list_header_folded: false,
            expanded_courses: Vec::new(),
            course_sections_open: Vec::new(),
            read_open: None,
            read_auto_marked: false,
            read_collapsed: Vec::new(),
            read_header_folded: false,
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
        app.load_nav_hidden();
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

    /// Best-effort: read the persisted "nav column hidden" preference (a
    /// broken/missing database simply keeps the column docked).
    fn load_nav_hidden(&mut self) {
        let Ok(conn) = learn_core::storage::open(&self.db_path) else {
            return;
        };
        if let Ok(Some(v)) = SqlitePrefs::new(&conn).get(PREF_NAV_HIDDEN) {
            self.nav_hidden = matches!(v.trim(), "1" | "true");
        }
    }

    /// The header toggle: hide the left nav column (the bottom tab bar
    /// takes over navigation while it is hidden) and show it again.
    /// Persisted per database, like the theme preference.
    fn toggle_nav_hidden(&mut self) {
        self.nav_hidden = !self.nav_hidden;
        let value = if self.nav_hidden { "1" } else { "0" };
        let _: Result<(), _> =
            self.with_conn(|conn| Ok(SqlitePrefs::new(conn).set(PREF_NAV_HIDDEN, value)?));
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

    /// The theme preference in force: the persisted `prefs` row, or the
    /// default before the first read / on a broken database. `pub` as the
    /// web build's seam — its storage layer mirrors the value into a
    /// plain `localStorage` key so the pre-wasm entry dialog (index.html)
    /// can paint itself with it.
    pub fn theme_pref(&self) -> &str {
        &self.theme_pref
    }

    /// Is the banner sticky *right now*? The result toast is sticky only
    /// while a session is running (it is replaced by the next result); on
    /// the summary ("Practice complete") or the picker it is stale
    /// information and times out like any other banner — a hanging toast
    /// there is noise, not context.
    pub(crate) fn banner_sticky_now(&self) -> bool {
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
        // The banner spans the panel's full width — a sticky result toast
        // otherwise reads as a floating chip detached from the page — and
        // carries a dismiss button: the sticky toast has no TTL, so
        // without one it could only be replaced by the next result.
        let mut dismissed = false;
        egui::Frame::new()
            .fill(charts::mix(p.card_fill, color, 0.10))
            .stroke(Stroke::new(1.0, charts::mix(p.card_border, color, 0.45)))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_top(|ui| {
                    ui.colored_label(
                        color,
                        RichText::new(if ok {
                            egui_phosphor::regular::CHECK
                        } else {
                            egui_phosphor::regular::WARNING
                        }),
                    );
                    // The message column is width-capped to leave room for
                    // the dismiss button: a long message (an export path, a
                    // reset count) wraps beside it instead of overflowing
                    // the panel edge and pushing the button out of sight
                    // (same pattern as the error banner below).
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - 30.0).max(80.0));
                        ui.add(
                            egui::Label::new(theme::message_with_code(
                                &text,
                                &p,
                                ui.style(),
                                ui.text_valign(),
                            ))
                            .wrap(),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                        // The dismiss chip carries the banner's own color
                        // family (a soft tint + the verdict-colored glyph),
                        // so it reads as part of the notification instead
                        // of a gray stranger bolted onto it.
                        let chip = egui::Button::new(
                            RichText::new(egui_phosphor::regular::X)
                                .size(13.0)
                                .color(color),
                        )
                        .fill(charts::mix(p.card_fill, color, 0.20))
                        .stroke(Stroke::new(1.0, charts::mix(p.card_border, color, 0.55)));
                        let resp = ui.add(chip);
                        widgets::paint_button_tint(ui, &resp);
                        if resp.clicked() {
                            dismissed = true;
                        }
                    });
                });
            });
        if dismissed {
            self.banner = None;
        }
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
    /// The compact nav (phones): a **bottom tab bar** — one equal cell
    /// per screen, icon over a small label, the selected cell tinted.
    /// Same navigation as the left column, in the mobile convention's
    /// place; the cells are painted (not widgets) so the bar stays a
    /// single flat strip, and each cell's click target spans it whole.
    fn compact_nav(&mut self, ui: &mut egui::Ui) -> Option<Screen> {
        let p = self.palette;
        let mut picked = None;
        // Distinct id salt from the desktop column's `Panel::left("nav")`:
        // a panel's persisted `PanelState` is keyed by id alone (the side
        // is not part of it), so sharing "nav" would let the bottom bar's
        // full-width rect leak into the left column's width on the next
        // wide frame.
        egui::Panel::bottom("nav-compact")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.panel_fill)
                    .inner_margin(egui::Margin::symmetric(6, 5)),
            )
            .show(ui, |ui| {
                let cell = ui.available_width() / SCREENS.len() as f32;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for screen in SCREENS {
                        let (icon, label) = screen.nav_item();
                        let selected = self.screen == screen;
                        let (rect, response) =
                            ui.allocate_exact_size(egui::vec2(cell, 42.0), egui::Sense::click());
                        let fg = if selected { p.accent } else { p.weak_text };
                        if selected {
                            ui.painter().rect_filled(
                                rect.shrink(3.0),
                                CornerRadius::same(8),
                                charts::mix(p.panel_fill, p.accent, 0.16),
                            );
                        }
                        // Icon over label, both centred in the cell
                        // (`Painter::text` takes a FontId, not a RichText).
                        ui.painter().text(
                            egui::pos2(rect.center().x, rect.top() + 14.0),
                            egui::Align2::CENTER_CENTER,
                            icon,
                            egui::FontId::proportional(15.0),
                            fg,
                        );
                        ui.painter().text(
                            egui::pos2(rect.center().x, rect.bottom() - 10.0),
                            egui::Align2::CENTER_CENTER,
                            label,
                            egui::FontId::proportional(10.0),
                            fg,
                        );
                        if response.clicked() {
                            picked = Some(screen);
                        }
                    }
                });
            });
        picked
    }

    /// The header's fullscreen toggle (the window's top-right corner):
    /// `CORNERS_OUT` offers fullscreen, `CORNERS_IN` offers the way
    /// back. The state comes from [`fullscreen_state`](Self::fullscreen_state)
    /// so the icon follows the *platform's* answer (the OS may also
    /// toggle it behind the app's back).
    fn fullscreen_button(&self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let state = self.fullscreen_state(ctx);
        let (glyph, tooltip) = if state == Some(true) {
            (
                egui_phosphor::regular::CORNERS_IN,
                "Leave fullscreen (the window covers the screen)",
            )
        } else {
            (
                egui_phosphor::regular::CORNERS_OUT,
                "Toggle fullscreen (the window covers the screen)",
            )
        };
        if ui
            .add(
                egui::Button::new(RichText::new(glyph).size(15.0))
                    .min_size(egui::vec2(0.0, ui.spacing().interact_size.y)),
            )
            .on_hover_text(tooltip)
            .clicked()
        {
            self.toggle_fullscreen(ctx);
        }
    }

    /// Is the viewport fullscreen right now? `None` = the platform does
    /// not say — the icon keeps its "enter" face rather than guess.
    fn fullscreen_state(&self, ctx: &egui::Context) -> Option<bool> {
        #[cfg(target_arch = "wasm32")]
        {
            // eframe's web backend ignores `ViewportCommand::Fullscreen`,
            // so the state is polled from the Fullscreen API itself (one
            // cheap JS call per frame).
            let _ = ctx;
            let doc = web_sys::window()?.document()?;
            Some(doc.fullscreen_element().is_some())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            ctx.viewport(|v| v.input.viewport().fullscreen)
        }
    }

    /// Flip the viewport's fullscreen state. Native: the viewport
    /// command (egui-winit maps it to a borderless fullscreen window).
    /// Web: the Fullscreen API on the app's canvas — a rejected request
    /// (element fullscreen unsupported, e.g. older iOS Safari) simply
    /// leaves the button a no-op.
    fn toggle_fullscreen(&self, ctx: &egui::Context) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
                return;
            };
            if doc.fullscreen_element().is_some() {
                doc.exit_fullscreen();
            } else if let Ok(Some(canvas)) = doc.query_selector("canvas") {
                let _ = canvas.request_fullscreen();
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            // Unknown state ⇒ enter fullscreen (the only face the icon
            // shows in that case).
            let want = self.fullscreen_state(ctx) != Some(true);
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(want));
        }
    }

    fn theme_switcher(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, compact: bool) {
        let current = if self.theme_pref == theme::SYSTEM {
            "Follow system".to_string()
        } else {
            ThemeId::from_name(&self.theme_pref)
                .map_or_else(|| "Follow system".into(), |id| id.label().to_string())
        };
        let combo = egui::ComboBox::from_id_salt("theme-switcher");
        // Narrow headers: the palette glyph alone — the labelled combo
        // (190 pt) would eat half of a phone's header row.
        let combo = if compact {
            combo.selected_text(egui::RichText::new(egui_phosphor::regular::PALETTE).size(15.0))
        } else {
            combo
                .selected_text(egui::RichText::new(format!(
                    "{}  {current}",
                    egui_phosphor::regular::PALETTE
                )))
                .width(190.0)
        };
        combo.show_ui(ui, |ui| {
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

    /// The course title behind a `course_id` (falls back to the id).
    pub(crate) fn course_title(&self, course_id: &str) -> String {
        self.courses
            .iter()
            .find(|c| c.meta.id == course_id)
            .map(|c| c.meta.title.clone())
            .unwrap_or_else(|| course_id.to_string())
    }

    // ------------------------------------------------------- cross-screen nav

    /// Is one section of a course card unfolded? The sections
    /// ([`course_sections_open`](Self::course_sections_open)) start
    /// folded — an absent entry means folded.
    pub(crate) fn section_open(&self, course_id: &str, section: &str) -> bool {
        self.course_sections_open
            .iter()
            .any(|(id, s)| id == course_id && *s == section)
    }

    /// Flip a course card's section fold (`"lessons"` / `"exercises"`).
    pub(crate) fn toggle_section(&mut self, course_id: &str, section: &str) {
        let key = (course_id.to_owned(), section.to_owned());
        match self.course_sections_open.iter().position(|k| *k == key) {
            Some(pos) => {
                self.course_sections_open.remove(pos);
            }
            None => self.course_sections_open.push(key),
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

    // ------------------------------------------------------- exclusions

    /// The write side of the Exclude/Include toggle (DECISIONS "Excluded
    /// exercises"): the exercise page's button (session screen) and the
    /// Courses table's include button both funnel through here, so the
    /// two paths can never disagree on the `exercise_exclusion` row.
    /// `excluded = true` drops the exercise from every feed (due reviews,
    /// new introductions, the adaptive weak-spot feed); `false` brings it
    /// back. The gathered snapshot is invalidated so the Courses screen's
    /// status badge picks the change up.
    pub(crate) fn set_excluded(&mut self, course_id: &str, exercise_id: &str, excluded: bool) {
        let key = exercise_key(course_id, exercise_id);
        let outcome = self.with_conn(move |conn| {
            let repo = SqliteExclusions::new(conn);
            if excluded {
                repo.insert(&key, course_id)?;
            } else {
                repo.delete(&key)?;
            }
            Ok(())
        });
        match outcome {
            Ok(()) => {
                self.invalidate_gathered();
                self.set_message(
                    true,
                    if excluded {
                        format!(
                            "Excluded “{exercise_id}” from the feed — it looks wrong or broken."
                        )
                    } else {
                        format!("Included “{exercise_id}” in the feed again.")
                    },
                );
            }
            Err(e) => self.error = Some(format!("exclusion: {e:#}")),
        }
    }

    // ------------------------------------------------------------- styling

    /// A card: the app's container idiom (fill + border + rounding).
    pub(crate) fn card(p: &Palette) -> egui::Frame {
        egui::Frame::new()
            .fill(p.card_fill)
            .stroke(Stroke::new(1.0, p.card_border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(14))
    }

    /// A card pinned to `inner_w`: the frame's fill/stroke and the space
    /// reserved for it span `inner_w` plus the card's chrome, **not** the
    /// content's `min_rect`. Exact-size allocations (the wrapping badge
    /// chips) can register a few pt past the inner width; a plain
    /// [`Self::card`] sizes to that and spills past the panel's right
    /// inset on phones — the 2026-12-28 field report's "cropped" right
    /// border. Height still follows the content.
    pub(crate) fn pinned_card(
        p: &Palette,
        inner_w: f32,
        ui: &mut egui::Ui,
        add: impl FnOnce(&mut egui::Ui),
    ) -> egui::Response {
        let frame = Self::card(p);
        // The background slot keeps the frame behind the content.
        let bg = ui.painter().add(egui::Shape::Noop);
        // `total_margin` already counts the stroke on each side.
        let margin = frame.total_margin();
        let chrome_x = margin.left + margin.right;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(inner_w + chrome_x, ui.available_height()),
            egui::Sense::hover(),
        );
        let content_rect = egui::Rect::from_min_size(
            rect.min + egui::vec2(margin.left, margin.top),
            egui::vec2(inner_w, ui.available_height()),
        );
        let mut content = ui.new_child(egui::UiBuilder::new().max_rect(content_rect));
        add(&mut content);
        // Cap the painted frame at the pinned width; the content's own
        // min_rect may run wider (see above).
        let capped = egui::Rect::from_min_size(
            content_rect.min,
            egui::vec2(inner_w, content.min_rect().height().max(0.0)),
        );
        ui.painter().set(bg, frame.paint(capped));
        ui.advance_cursor_after_rect(frame.outer_rect(capped));
        response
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
        // The compact-layout switch (phones / very narrow windows): the
        // nav becomes a bottom tab bar and the header's theme switcher
        // goes icon-only. Desktop widths keep the classic shell — unless
        // the header toggle hid the column (then the bottom bar
        // navigates and the content keeps the full width). The width
        // half is tracked separately: the header's nav toggle only
        // exists while the column could actually appear — in the
        // width-driven compact layout the bottom bar navigates no
        // matter what the pref says.
        let width_compact = ui.available_width() < COMPACT_WIDTH;
        let compact = width_compact || self.nav_hidden;
        let compact_theme = ui.available_width() < COMPACT_THEME_WIDTH;

        // ---- file-dialog results (wasm delivers them through channels —
        // see `dialogs`; native dialogs resolve synchronously and never
        // fill these slots). A pending dialog keeps the repaint loop
        // alive so the drain runs the frame the user picks a file.
        if let Some(paths) = dialogs::drain(&mut self.pending_add_courses) {
            if let Some(first) = paths.first() {
                self.remember_dialog_dir(first);
            }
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
                    // The top-left mark doubles as the home link: icon or
                    // wordmark click navigates to the Exercise screen (the
                    // app's landing page). The icon falls back to nothing if
                    // the embedded PNG fails to decode.
                    let mut go_home = false;
                    if let Some(tex) = self.header_icon(&ctx) {
                        let resp = ui.add(
                            egui::Image::from_texture(tex)
                                .max_size(egui::Vec2::splat(26.0))
                                .sense(egui::Sense::click()),
                        );
                        go_home |= resp.on_hover_text("Go to exercises").clicked();
                    }
                    let label = ui.label(RichText::new("learn").strong().color(p.text).size(19.0));
                    go_home |= ui
                        .interact(
                            label.rect,
                            ui.scope_id().with("logo-home"),
                            egui::Sense::click(),
                        )
                        .on_hover_text("Go to exercises")
                        .clicked();
                    if go_home && self.screen != Screen::Exercise {
                        self.screen = Screen::Exercise;
                        self.dismiss_message();
                    }
                    ui.add_space(2.0);
                    // The subtitle yields first when the window is too
                    // narrow — otherwise the right-aligned theme switcher
                    // (190pt wide) overlaps it. 320pt ≈ subtitle + switcher.
                    if ui.available_width() > 320.0 {
                        ui.weak("· study sessions");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // RTL order: the fullscreen toggle sits
                        // rightmost (the window's top-right corner), the
                        // theme switcher left of it, the nav toggle left
                        // of that. Desktop widths show the nav toggle
                        // whenever the column could exist — including
                        // while it is hidden, which is how it comes back.
                        // In the compact layout the bottom tab bar
                        // navigates, so the toggle is gone: the column
                        // can't appear at that width, and a click on it
                        // would do nothing.
                        self.fullscreen_button(ui, &ctx);
                        self.theme_switcher(ui, &ctx, compact_theme);
                        if !width_compact {
                            let glyph = if self.nav_hidden {
                                egui_phosphor::regular::CARET_RIGHT
                            } else {
                                egui_phosphor::regular::CARET_LEFT
                            };
                            let tooltip = if self.nav_hidden {
                                "Show the navigation column"
                            } else {
                                "Hide the navigation column"
                            };
                            // A regular button: the theme selector beside
                            // it is `interact_size.y` tall, and a small
                            // chip reads as a sliver next to it.
                            let btn = egui::Button::new(RichText::new(glyph).size(15.0));
                            if ui.add(btn).on_hover_text(tooltip).clicked() {
                                self.toggle_nav_hidden();
                            }
                        }
                    });
                });
            });

        // ---- nav
        if compact {
            // Phones: a bottom tab bar instead of the left column.
            if let Some(screen) = self.compact_nav(ui) {
                self.screen = screen;
                self.dismiss_message(); // tab switch dismisses the banner
            }
        } else {
            egui::Panel::left("nav")
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(p.panel_fill)
                        .inner_margin(egui::Margin::symmetric(10, 10)),
                )
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    for screen in SCREENS {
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
                        let button = egui::Button::selectable(selected, text)
                            .min_size(egui::vec2(width, 0.0));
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
        }

        // ---- central
        // egui's default 8 pt inset on every side: the cards' borders
        // reach the same distance from the screen edge on every width
        // (the pin in `pinned_card` keeps them off the edge), and small
        // displays keep the full width for content.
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
                        // Full width like the status banner above — the two
                        // share the panel's top edge and should read as one
                        // vocabulary.
                        ui.set_width(ui.available_width());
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
                                // Same chip vocabulary as the status
                                // banner's dismiss: the banner's color
                                // family, verdict-colored glyph.
                                let chip = egui::Button::new(
                                    RichText::new(egui_phosphor::regular::X)
                                        .size(13.0)
                                        .color(p.wrong),
                                )
                                .fill(charts::mix(p.card_fill, p.wrong, 0.20))
                                .stroke(Stroke::new(
                                    1.0,
                                    charts::mix(p.card_border, p.wrong, 0.55),
                                ));
                                let resp = ui.add(chip);
                                widgets::paint_button_tint(ui, &resp);
                                if resp.clicked() {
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

#[cfg(test)]
mod tests {
    use super::*;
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
