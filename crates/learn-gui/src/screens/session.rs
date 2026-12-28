//! The Study screen's session flow (M6c): the phase machine that walks a
//! session from the course picker through exercises, feedback and the
//! completion summary.
//!
//! ```text
//! Picking ──start / adaptive practice──▶ Exercising ──submit──▶ Reviewing
//!   ▲                                      │    ▲                   │
//!   └──────────── New session ────────────┴────┴── exhausted ────▶ Done
//! ```
//!
//! Each screen method *returns* the next [`Phase`] — the shell assigns it
//! over `self.phase` (see [`LearnApp::exercise_screen`]), so no screen
//! holds a borrow of `self.phase` across a call into the engine. The
//! vocabulary types ([`Phase`], the prefs enums) and the app shell live
//! in [`crate::app`]; the shared chrome in [`crate::widgets`].

use web_time::Instant;

use anyhow::Context;
use eframe::egui;
use egui::{RichText, Stroke, vec2};

use learn_core::engine::session::{Engine, Feedback, NextUp, PracticeGoal};
use learn_core::grading::Grade;
use learn_core::model::course::{Course, Exercise, ExerciseKind};
use learn_core::model::progress::{Rating, format_duration, format_interval};

use crate::answer::{AnswerInputs, DisplayOrder, answer_for};
use crate::app::{CycleFeedback, LearnApp, Phase, PickSubmit, PracticeTarget, Screen};
use crate::charts;
use crate::theme;
use crate::widgets;

/// An owned snapshot of [`Feedback`] — the engine's `Feedback` borrows the
/// engine, but feedback stays on screen across frames.
#[derive(Debug)]
pub(crate) struct FeedbackView {
    pub(crate) grade: Grade,
    pub(crate) rating: Rating,
    pub(crate) hinted: bool,
    pub(crate) explanation: Option<String>,
    pub(crate) correct_answer: Option<String>,
    /// Every accepted answer candidate (the fold's content for
    /// `free_text`); [`FeedbackView::correct_answer`] is its first entry.
    pub(crate) correct_answer_parts: Option<Vec<String>>,
    pub(crate) user_answer: Option<String>,
    pub(crate) interval_days: f64,
    pub(crate) due: String,
}

impl FeedbackView {
    fn from_feedback(fb: &Feedback<'_>) -> Self {
        Self {
            grade: fb.grade,
            rating: fb.rating,
            hinted: fb.hinted,
            explanation: fb.explanation.map(str::to_owned),
            correct_answer: fb.correct_answer.clone(),
            correct_answer_parts: fb.correct_answer_parts.clone(),
            user_answer: fb.user_answer.clone(),
            interval_days: fb.interval_days,
            due: fb.due.format("%Y-%m-%d %H:%M UTC").to_string(),
        }
    }
}

/// The submit-key label of a multi-line free text: plain Enter types
/// newlines there, so the submitting key is the command modifier — Cmd on
/// macOS, Ctrl elsewhere (mirrors [`egui::Modifiers::command`], which the
/// session's submit check reads). A single-line free text (`multiline =
/// false`) submits on plain Enter like every other text kind.
#[cfg(target_os = "macos")]
const FREE_TEXT_SUBMIT_HINT: &str = "Cmd+Enter";
#[cfg(not(target_os = "macos"))]
const FREE_TEXT_SUBMIT_HINT: &str = "Ctrl+Enter";

/// One exercise on screen: the engine's [`NextUp`] plus the per-kind widget
/// state (only the fields the kind reads are ever touched).
#[derive(Debug)]
pub(crate) struct ExerciseUi {
    pub(crate) next: NextUp,
    pub(crate) inputs: AnswerInputs,
    pub(crate) hints_used: usize,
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
        if let ExerciseKind::FillBlank { slots, .. } = &ui.next.exercise.kind {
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

impl LearnApp {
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

    // ------------------------------------------------------------- screens

    pub(crate) fn exercise_screen(&mut self, ui: &mut egui::Ui) {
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
        // The header (title + subtitle + selection cluster) folds to a
        // lone caret row so the course list keeps the whole viewport;
        // unfolded by default (a per-visit affordance, not a persisted
        // preference — same idiom as the reader's header fold).
        let folded = self.picker_header_folded;
        let mut fold_toggle = false;
        ui.horizontal(|ui| {
            theme::title_ui(ui, "Exercise");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::header_fold_button(
                    ui,
                    folded,
                    "Fold the header — give the course list more room",
                    "Unfold the header",
                ) {
                    fold_toggle = true;
                }
            });
        });
        if fold_toggle {
            self.picker_header_folded = !folded;
        }
        if !folded {
            ui.add_space(2.0);
        }

        // The header row: the subtitle on the left and — when both fit —
        // the selection cluster (count + right-aligned "Select all" /
        // "Select none") on the same row, the Courses toolbar's pattern.
        // Below that threshold the subtitle keeps its row and the cluster
        // drops beneath it; if the cluster itself doesn't fit either, the
        // count keeps row one and the buttons drop onto their own
        // right-aligned row (a right-to-left sub-layout reports no width
        // of its own, so a wrapping layout can't split it —
        // [`widgets::toolbar_fits`]).
        const SUBTITLE: &str =
            "Pick one or more courses, then start a session — due reviews come first.";
        const SUBTITLE_RESERVE: f32 = 490.0;
        const SELECTION_CLUSTER_MIN: f32 = 380.0;

        if self.courses.is_empty() {
            if !folded {
                ui.weak(SUBTITLE);
                ui.add_space(10.0);
            }
            ui.weak("No courses found — check the courses directory.");
            return Phase::Picking;
        }

        // Selection shortcuts: each button is disabled once it has nothing
        // left to do, so the pair can never fight the per-course
        // checkboxes.
        let mut selection_changed = false;
        if !folded {
            let count = self.selected.iter().filter(|&&b| b).count();
            let total = self.courses.len();
            // Which row of the selection cluster to render: `Header` is
            // the subtitle's row (subtitle left, cluster right),
            // `Cluster` a lone cluster row, and the narrow-window
            // fallback splits the cluster into its `Count` and `Buttons`
            // rows.
            #[derive(Clone, Copy, PartialEq)]
            enum Row {
                Header,
                Cluster,
                Count,
                Buttons,
            }
            // The two buttons form one reusable group (every row places
            // them through a right-to-left sub-layout); the count label
            // joins them except on the buttons' own row.
            let selection = &mut self.selected;
            let mut select_buttons = |ui: &mut egui::Ui| {
                let all_on = count == total;
                let select_all =
                    egui::Button::new(format!("{}  Select all", egui_phosphor::regular::CHECKS))
                        .small();
                if ui.add_enabled(!all_on, select_all).clicked() {
                    selection.fill(true);
                    selection_changed = true;
                }
                let select_none = egui::Button::new(format!(
                    "{}  Select none",
                    egui_phosphor::regular::CHECK_SQUARE_OFFSET
                ))
                .small();
                if ui.add_enabled(count > 0, select_none).clicked() {
                    selection.fill(false);
                    selection_changed = true;
                }
            };
            // The horizontal wrapper bounds the row's height — without it
            // the right-to-left child's `Align::Center` would centre its
            // content in the panel's *remaining* height.
            let mut row = |ui: &mut egui::Ui, kind: Row| {
                ui.horizontal(|ui| {
                    if kind == Row::Header {
                        ui.weak(SUBTITLE);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kind != Row::Count {
                            select_buttons(ui);
                        }
                        if kind != Row::Buttons {
                            ui.weak(format!("{count} of {total} selected"));
                        }
                    });
                });
            };
            if widgets::toolbar_fits(ui, SUBTITLE_RESERVE + SELECTION_CLUSTER_MIN) {
                row(ui, Row::Header); // the subtitle's row, cluster right
            } else {
                ui.weak(SUBTITLE);
                ui.add_space(10.0);
                if widgets::toolbar_fits(ui, SELECTION_CLUSTER_MIN) {
                    row(ui, Row::Cluster);
                } else {
                    row(ui, Row::Count); // the count keeps row one…
                    row(ui, Row::Buttons); // …the buttons drop to row two
                }
            }
        }
        if selection_changed {
            self.persist_selected();
        }
        ui.add_space(2.0);

        let due = self.due_counts();
        let lesson_reads = self.lesson_read_counts();
        // Reserve the bottom bar (start/practice buttons + the open
        // options row) so it stays inside the viewport: a non-shrinking
        // ScrollArea otherwise eats every pixel and pushes the buttons
        // below the fold, where the mouse can't reach them. The reserve
        // covers the button row plus the options card's *normal* height;
        // the card caps its own contents at what is actually left (see
        // below), so short windows scroll the card instead of clipping it.
        const BUTTON_ROW_RESERVE: f32 = 56.0;
        const PRACTICE_CARD_RESERVE: f32 = 210.0;
        // The button row needs 356 pt side by side (170 + 6 + 180); below
        // that it wraps onto two rows, and the reserve grows to cover
        // both so the list's scroll area still leaves room for them.
        const BUTTONS_SIDE_BY_SIDE: f32 = 372.0;
        const BUTTON_ROW_RESERVE_WRAPPED: f32 = 100.0;
        // The options card's content wraps onto extra rows at phone
        // widths (the radio group folds), so reserve the taller shape
        // there — otherwise the card's own scroll area clips its title
        // and the user has to scroll before seeing what the card is.
        let practice_reserve = if ui.available_width() < 600.0 {
            PRACTICE_CARD_RESERVE + 60.0
        } else {
            PRACTICE_CARD_RESERVE
        };
        let options_reserve = if self.practice_open {
            practice_reserve
        } else {
            0.0
        };
        let buttons_reserve = if ui.available_width() < BUTTONS_SIDE_BY_SIDE {
            BUTTON_ROW_RESERVE_WRAPPED
        } else {
            BUTTON_ROW_RESERVE
        };
        let bottom_reserve = buttons_reserve + options_reserve;
        let available = ui.available_height();
        // The cards' pinned inner width (see the Courses tab): measured
        // above the scroll area, where it is the panel's content width.
        let card_inner_w = (ui.available_width() - 30.0).max(80.0);
        egui::ScrollArea::vertical()
            // Shrinks to the courses: a one-course list must not reserve
            // the whole cap and strand dead space between the card and
            // the buttons below (the phone field report). Tall lists
            // still cap at `max_height` and scroll.
            .auto_shrink([false, true])
            // See the Courses tab: the scrollbar's gutter used to inset the
            // course cards right of the header above; hidden, they keep the
            // full content width (wheel / touch / drag still scroll).
            .scroll_bar_visibility(egui::containers::scroll_area::ScrollBarVisibility::AlwaysHidden)
            // Low floor on purpose: on short windows with the options
            // open, the card needs the leftover pixels more than the
            // list does — the list scrolls, and the card scrolls inside
            // its own cap.
            .max_height((available - bottom_reserve).max(72.0))
            .show(ui, |ui| {
                for (i, course) in self.courses.iter().enumerate() {
                    let (due_now, due_week) = due.get(&course.meta.id).copied().unwrap_or((0, 0));
                    let reads = lesson_reads.get(&course.meta.id).copied().unwrap_or(0);
                    Self::pinned_card(&p, card_inner_w, ui, |ui| {
                        // `horizontal` (Y-centered), not `horizontal_top`:
                        // the checkbox's rect is `interact_size.y` (30 pt)
                        // tall with the title text centred in it, so a
                        // top-aligned sibling label would sit ~5 pt above
                        // the title. Centring both puts their text on one
                        // axis.
                        // The title is a wrapping column *beside* the
                        // checkbox, not the checkbox's label: on a phone a
                        // long title used to push the id label (and the
                        // label's own overflow) past the panel edge. The
                        // checkbox stays a bare square so the meta row's
                        // indent below still lines up with the title.
                        let mut title_rect: Option<egui::Rect> = None;
                        ui.horizontal(|ui| {
                            let before = self.selected[i];
                            ui.checkbox(&mut self.selected[i], "");
                            if self.selected[i] != before {
                                selection_changed = true;
                            }
                            ui.vertical(|ui| {
                                ui.set_max_width(ui.available_width().max(80.0));
                                ui.horizontal_wrapped(|ui| {
                                    let resp = ui.label(
                                        RichText::new(&course.meta.title)
                                            .strong()
                                            .color(p.text)
                                            .size(15.0),
                                    );
                                    title_rect = Some(resp.rect);
                                    ui.weak(format!("· {}", course.meta.id));
                                });
                            });
                        });
                        // Clicking the title toggles the course too — it
                        // was the checkbox's label before the wrap split,
                        // and picking courses by their title is the
                        // natural gesture on a phone.
                        if let Some(rect) = title_rect
                            && ui
                                .interact(
                                    rect,
                                    egui::Id::unique(("picker-title", i)),
                                    egui::Sense::click(),
                                )
                                .clicked()
                        {
                            self.selected[i] = !self.selected[i];
                            selection_changed = true;
                        }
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
        // Wrapped, not `horizontal`: on narrow windows the practice
        // button drops onto its own row instead of clipping at the
        // panel edge (the reserve above already accounts for it).
        ui.horizontal_wrapped(|ui| {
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
            widgets::paint_button_tint(ui, &resp);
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
            widgets::paint_button_tint(ui, &resp);
        });
        if practice_click {
            self.practice_open = !self.practice_open;
        }

        if self.practice_open {
            // The space left below the button row. On short windows the
            // card's contents scroll inside it instead of letting the
            // card — and its Start-practice button — clip at the panel
            // edge the way a plain card would. `28` is the card frame's
            // inner margin (14 per side).
            let remaining = ui.available_height();
            let mut practice_start = false;
            let mut enter_for_practice = false;
            Self::card(&p).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height((remaining - 28.0).max(80.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new("Adaptive practice").strong().color(p.text));
                        ui.weak(
                            "Feed you the exercises you're about to forget first — \
                             weak spots before their due date.",
                        );
                        ui.add_space(8.0);
                        // Narrow windows: the label sits on its own row so
                        // the three options wrap as a unit — inline, "N
                        // exercises" used to land alone on a second line
                        // with nothing beside it (the phone field report).
                        let radios_narrow = ui.available_width() < 360.0;
                        if radios_narrow {
                            ui.weak("Goal:");
                        }
                        ui.horizontal_wrapped(|ui| {
                            if !radios_narrow {
                                ui.weak("Goal:");
                            }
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
                        let resp = widgets::primary_button_resp(
                            ui,
                            &p,
                            "Start practice",
                            vec2(150.0, 30.0),
                            true,
                        );
                        if enter_for_practice {
                            resp.request_focus();
                        }
                        practice_start = resp.clicked();
                    });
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
            // The course/id label wraps inside a width-capped column
            // instead of running under the cluster; below the threshold
            // the counters drop onto their own right-aligned row (the
            // shared drop-down pattern).
            const HEADER_SINGLE_ROW_MIN: f32 = 480.0;
            const STATS_RESERVE: f32 = 240.0;
            let single_row = ui.available_width() >= HEADER_SINGLE_ROW_MIN;
            let label_reserve = if single_row { STATS_RESERVE } else { 120.0 };
            let stats = |ui: &mut egui::Ui| {
                // Practice goal progress ("12 / 20 exercises").
                if let Some((done, target)) =
                    self.engine.as_ref().and_then(|e| e.practice_progress())
                {
                    ui.weak(format!("{done} / {target} exercises"));
                    ui.add_space(6.0);
                }
                ui.weak(format!("{} done · {} correct", self.attempts, self.correct));
            };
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
                ui.vertical(|ui| {
                    ui.set_max_width((ui.available_width() - label_reserve).max(100.0));
                    ui.add(
                        egui::Label::new(RichText::new(format!("{course_title} · {ex_id}")).weak())
                            .wrap(),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("End session").clicked() {
                        end_clicked = true;
                    }
                    if single_row {
                        stats(ui);
                    }
                });
            });
            if !single_row {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        stats(ui);
                    });
                });
            }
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
        // The `free_text` answer input's shape (FORMAT.md §4) — also drives
        // the submit row's key hint below.
        let free_text_multiline = matches!(
            &ex.next.exercise.kind,
            ExerciseKind::FreeText {
                multiline: true,
                ..
            }
        );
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
                if press(egui::Key::Enter) && !free_text_multiline {
                    want.submit = true;
                }
                // A multi-line free text types newlines on plain Enter;
                // Ctrl/Cmd+Enter submits (fast cycle — keeps hands off the
                // mouse). A single-line one (`multiline = false`) submits on
                // plain Enter via the branch above.
                if press(egui::Key::Enter) && free_text_multiline && i.modifiers.command {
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
        // Short viewports (landscape phones): the body scrolls inside
        // the leftover height instead of pushing the submit row below
        // the fold — the picker's reserve pattern. `auto_shrink([false,
        // true])` keeps the area at content height while it fits, so
        // tall desktop windows are unchanged.
        const BODY_RESERVE: f32 = 56.0;
        let body_room = (ui.available_height() - BODY_RESERVE).max(96.0);
        let flashcard = matches!(ex.next.exercise.kind, ExerciseKind::Flashcard { .. });
        let mut mouse_pick = false;
        // The Exclude/Include toggle's click, acted on after the card
        // (the closure below borrows `self` + `ex`; the phase switch
        // needs both back).
        let mut exclude_clicked = false;
        // An exercise reached through the Courses tab's Review while
        // excluded shows "Include" instead — the toggle flips it back.
        let excluded = self
            .engine
            .as_ref()
            .is_some_and(|e| e.is_excluded(&ex.next.exercise_key));
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(body_room)
            .show(ui, |ui| {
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
                    // the rating (engine-side, ARCHITECTURE §4). The Exclude
                    // toggle sits beside the hint button (same row).
                    let hints = &ex.next.exercise.hints;
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ex.hints_used < hints.len() {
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
                        let (icon, label, hover) = if excluded {
                            (
                                egui_phosphor::regular::ARROW_COUNTER_CLOCKWISE,
                                "Include",
                                "Include this exercise in the feed again",
                            )
                        } else {
                            (
                                egui_phosphor::regular::FUNNEL_X,
                                "Exclude",
                                "Drop this exercise from future sessions — \
                                 it looks wrong or broken",
                            )
                        };
                        if ui
                            .small_button(format!("{icon}  {label}"))
                            .on_hover_text(hover)
                            .clicked()
                        {
                            exclude_clicked = true;
                        }
                    });
                    for hint in &hints[..ex.hints_used] {
                        ui.add_space(6.0);
                        self.markdown(ui, hint);
                    }

                    // Show-answer aid: reveals the canonical answer without
                    // grading (flashcards skip it — they reveal through
                    // their own button; every other kind, free text
                    // included, has a canonical answer to show — with
                    // `free_text`'s extra candidates under a fold).
                    let canonical =
                        learn_core::engine::session::correct_answer_parts(&ex.next.exercise);
                    if let Some(parts) = &canonical {
                        ui.add_space(8.0);
                        if ex.answer_revealed {
                            widgets::answer_line_with_alternates(ui, "answer:", parts);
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
            });

        // ---- the Exclude/Include toggle (acted on here: the body card's
        // closure borrowed `self` + `ex`).
        if exclude_clicked {
            self.set_excluded(&ex.next.course_id, &ex.next.exercise.id, !excluded);
            if excluded {
                // Re-included an exercise served through the Courses
                // tab's Review — keep it on stage.
                return Phase::Exercising(Box::new(ex));
            }
            // Excluded: skip straight to the next exercise — the point
            // of the button is an exercise that looks broken, not one
            // to answer.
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
                submit |=
                    widgets::primary_button(ui, &p, "Submit", vec2(150.0, 32.0), answer.is_some());
                ui.add_space(6.0);
                // The submitting key: plain Enter everywhere except a
                // multi-line free text — Enter types newlines there, the
                // command modifier submits.
                ui.weak(if free_text_multiline {
                    FREE_TEXT_SUBMIT_HINT
                } else {
                    "Enter"
                });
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

        // Short viewports: the feedback card scrolls inside the leftover
        // height so the "Next exercise" row below stays on screen.
        const NEXT_RESERVE: f32 = 56.0;
        let review_room = (ui.available_height() - NEXT_RESERVE).max(96.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(review_room)
            .show(ui, |ui| {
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
                    // The user's own answer above the key: the wrong /
                    // near-miss pairing that makes the verdict readable.
                    // Skipped when it *is* the canonical answer (a correct
                    // attempt would otherwise repeat the same line twice).
                    if let Some(answer) = &fb.user_answer
                        && fb.correct_answer.as_deref() != Some(answer.as_str())
                    {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.weak("your answer:");
                            // Wrapping: a long answer (a free-text entry, a
                            // match board) must not run past the card edge
                            // on a phone — same as the correct-answer line.
                            ui.add(
                                egui::Label::new(egui::RichText::new(answer.clone()).monospace())
                                    .wrap(),
                            );
                        });
                    }
                    if let Some(parts) = &fb.correct_answer_parts {
                        ui.add_space(6.0);
                        widgets::answer_line_with_alternates(ui, "correct answer:", parts);
                    }
                    ui.add_space(6.0);
                    // Wrapping for the same reason: the review-deadline
                    // line ("next review in … — due …") overflowed a
                    // phone's feedback card.
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}  next review {} — due {}",
                                egui_phosphor::regular::TIMER,
                                format_interval(fb.interval_days),
                                fb.due
                            ))
                            .weak(),
                        )
                        .wrap(),
                    );
                });
            });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if widgets::primary_button(ui, &p, "Next exercise", vec2(150.0, 32.0), true) {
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
                (Some(start), Some(end)) => format_duration((end - start).as_secs() as i64),
                (Some(start), None) => format_duration(start.elapsed().as_secs() as i64),
                (None, _) => "—".to_string(),
            };
            let weakest = self
                .misses
                .values()
                .max_by_key(|(count, _)| *count)
                .map(|(_, prompt)| prompt.clone());
            // Wide windows: three equal cards per row — each card claims
            // its share of `available_width()` (the frame adds a 14pt
            // margin per side, so the *inner* width is the third minus
            // 2×14; the row budgets exactly two default 8pt gaps, adding
            // more overflows the third card past the edge). Narrow ones
            // (phones): a third is ~54pt of inner width, too narrow for
            // the numerals — one full-width card per line instead.
            const STACKED_CARDS_WIDTH: f32 = 520.0;
            let stacked = ui.available_width() < STACKED_CARDS_WIDTH;
            let share = if stacked {
                // The card frame adds 14pt of margin per side on top of
                // the inner width `set_width` claims.
                (ui.available_width() - 28.0).max(80.0)
            } else {
                (ui.available_width() - 16.0) / 3.0 - 28.0
            };
            let value_size = if stacked { 20.0 } else { 26.0 };
            let stat = |ui: &mut egui::Ui, value: &str, label: &str, color: egui::Color32| {
                Self::card(&p).show(ui, |ui| {
                    ui.set_width(share);
                    if stacked {
                        // One scannable line per stat: value left, label
                        // right — a stacked card has no room for the
                        // value-over-label centring.
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(value).size(value_size).strong().color(color));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.weak(label);
                                },
                            );
                        });
                    } else {
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(value).size(value_size).strong().color(color));
                            ui.weak(label);
                        });
                    }
                });
            };
            // A text stat (the weakest exercise's prompt): same card
            // chrome, but the value wraps at a readable size instead of
            // the numeral size (full-width when stacked, so the wrap
            // gets the room).
            let stat_text = |ui: &mut egui::Ui, value: &str, label: &str, color: egui::Color32| {
                Self::card(&p).show(ui, |ui| {
                    ui.set_width(share);
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Label::new(RichText::new(value).strong().color(color)).wrap());
                        ui.weak(label);
                    });
                });
            };
            // One row of stat cards: three across on wide windows, one
            // per line when stacked.
            let stat_row = |ui: &mut egui::Ui, cards: &mut dyn FnMut(&mut egui::Ui)| {
                if stacked {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;
                        cards(ui);
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0; // the row budgets exactly two 8pt gaps
                        cards(ui);
                    });
                }
            };

            // Short viewports: the summary scrolls inside the leftover
            // height so the "New session" row below stays on screen.
            const SUMMARY_RESERVE: f32 = 56.0;
            let stats_room = (ui.available_height() - SUMMARY_RESERVE).max(120.0);
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(stats_room)
                .show(ui, |ui| {
                    stat_row(ui, &mut |ui| {
                        stat(ui, &attempts.to_string(), "attempts", p.text);
                        stat(ui, &correct.to_string(), "correct", p.correct);
                        stat(ui, &pct, "accuracy", p.accent);
                    });
                    ui.add_space(8.0);

                    stat_row(ui, &mut |ui| {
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

                    stat_row(ui, &mut |ui| {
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
                });
            ui.add_space(12.0);
        }

        // Collect the requested transition instead of mutating `self.phase`
        // in place: the `Phase::Done` this function *returns* is assigned
        // over `self.phase` by `exercise_screen`, so an in-place reset would be
        // clobbered and the summary would re-assert itself every frame.
        let mut restart = false;
        ui.horizontal(|ui| {
            if widgets::primary_button(ui, &p, "New session", vec2(150.0, 32.0), true) {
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

    /// The presentation shuffles of one served exercise, for [`answer_for`].
    fn display_of(next: &NextUp) -> DisplayOrder<'_> {
        DisplayOrder {
            options: next.display_options.as_deref(),
            items: next.display_items.as_deref(),
            lefts: next.display_lefts.as_deref(),
            rights: next.display_rights.as_deref(),
        }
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
        // `format_interval` already carries the "in …" phrasing ("in 27
        // minutes", "today") — the toast must not double it.
        "{head} · next review {}",
        format_interval(view.interval_days)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Banner;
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
        assert!(
            !text.contains("in in"),
            "the schedule phrasing is not doubled: {text}"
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

    #[test]
    fn prompt_snippet_truncates_long_prompts() {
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
}
