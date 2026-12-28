//! The Courses screen (M6c items 2–3): search/filter the course files,
//! inspect per-exercise progress (status badges, due dates, recent
//! attempts) and jump straight into one exercise
//! ([`Engine::study`](learn_core::engine::session::Engine::study)). The
//! course-file management lives in submodules: [`flow`] (the add queue +
//! the file copy/reload/remove primitives) and [`dialogs`] (the rename /
//! merge / remove dialogs).

use std::collections::HashMap;

use chrono::Utc;
use eframe::egui;
use egui::RichText;

use learn_core::hash::{content_hash, lesson_content_hash};
use learn_core::model::course::Course;
use learn_core::model::progress::{Attempt, SrsState, exercise_key, lesson_key};
use learn_core::storage::export::CourseStats;
use learn_core::storage::is_stale;

use crate::app::{LearnApp, Screen, ScreenAction};
use crate::charts::{attempt_strip, badge, badge_wrapped};
use crate::theme;
use crate::widgets::{self, table_header};

mod dialogs;
mod flow;

pub(crate) use dialogs::{MergeDialog, RemoveDialog, RenameDialog};

/// Where one exercise stands (rendered as a badge).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExStatus {
    /// Never served.
    NotStarted,
    /// Introduced, due later, not yet mastered.
    Learning,
    /// Introduced and due for review.
    Due,
    /// `consecutive_correct >= mastery_streak`.
    Mastered,
    /// Stored content hash ≠ the course file's current hash.
    Stale,
    /// Never served, gated behind a lesson that is still unread
    /// (a lesson prerequisite — FORMAT.md §3.3).
    Locked,
    /// Dropped from the feed by the user (the exercise page's Exclude
    /// button — an exercise that looks wrong or broken); the row's
    /// **include** button brings it back.
    Excluded,
}

impl ExStatus {
    fn label(self) -> &'static str {
        match self {
            ExStatus::NotStarted => "new",
            ExStatus::Learning => "learning",
            ExStatus::Due => "due",
            ExStatus::Mastered => "mastered",
            ExStatus::Stale => "stale",
            // The phosphor lock glyph sets the chip apart from "new" at a
            // glance; the badge's colour carries the status (the table's
            // colour match mixes locked/excluded toward distinct hues).
            ExStatus::Locked => "\u{E2FA} locked",
            // The funnel-x glyph marks "filtered out of the feed".
            ExStatus::Excluded => "\u{E26C} excluded",
        }
    }
}

/// One exercise row of the browser table.
pub struct ExRow {
    pub exercise_id: String,
    pub status: ExStatus,
    /// The unread lesson gating [`ExRow::status`] =
    /// [`ExStatus::Locked`] — the prerequisite that blocks introduction.
    pub locked_by: Option<String>,
    /// The user dropped this exercise from the feed (the `exercise_exclusion`
    /// row exists) — the row's action column offers **include**.
    pub excluded: bool,
    /// Due date (`%Y-%m-%d`) once introduced.
    pub due: Option<String>,
    /// Current interval in days, once introduced.
    pub interval: Option<f64>,
    /// The ≤5 most recent attempts, oldest first.
    pub recent: Vec<bool>,
    pub accuracy: Option<f64>,
}

/// One course with its lesson and exercise rows.
pub struct CourseInfo {
    pub id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub stats: CourseStats,
    pub lessons: Vec<widgets::LessonRow>,
    pub rows: Vec<ExRow>,
}

/// Everything the Courses screen renders.
pub struct BrowserData {
    pub courses: Vec<CourseInfo>,
}

impl LearnApp {
    /// Derive the browser table for every loaded course from the cached
    /// [`gather`](learn_core::storage::gather) snapshot and the app's
    /// one-shot content-hash cache — no per-frame table re-reads or
    /// re-hashing.
    pub(crate) fn load_browser(&mut self) -> anyhow::Result<BrowserData> {
        let now = self.now_utc();
        let gathered = self.gathered()?;
        let mastery_streak = gathered.config.mastery_streak;
        let srs_all = &gathered.snapshot.srs;
        let attempts = &gathered.attempts;
        let lessons_read = &gathered.snapshot.lessons;

        // Attempts grouped per exercise key, oldest first.
        let mut attempts_by_ex: HashMap<String, Vec<&Attempt>> = HashMap::new();
        for a in attempts {
            attempts_by_ex
                .entry(a.exercise_key.clone())
                .or_default()
                .push(a);
        }
        let states_by_key: HashMap<&str, &SrsState> = srs_all
            .iter()
            .map(|s| (s.exercise_key.as_str(), s))
            .collect();
        // The exercises the user excluded from the feed (the snapshot's
        // `exercise_exclusion` rows) — their status badge and the row's
        // include button derive from this.
        let excluded: std::collections::HashSet<&str> = gathered
            .snapshot
            .excluded
            .iter()
            .map(|k| k.as_str())
            .collect();

        let mut courses = Vec::with_capacity(self.courses.len());
        for course in &self.courses {
            let stats = gathered
                .snapshot
                .stats
                .iter()
                .find(|s| s.course_id == course.meta.id)
                .cloned()
                .unwrap_or_else(|| empty_stats(&course.meta.id, course));

            // Lesson rows: read state from the gathered `lesson_state`
            // rows; the "updated" badge compares the row's content hash
            // with the one-shot hash cache (FORMAT.md §3).
            let lesson_rows: Vec<widgets::LessonRow> = course
                .lessons
                .iter()
                .map(|lesson| {
                    let key = lesson_key(&course.meta.id, &lesson.id);
                    let row = lessons_read.iter().find(|l| l.lesson_key == key);
                    let current_hash = self
                        .content_hashes
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| lesson_content_hash(lesson));
                    widgets::LessonRow {
                        lesson_id: lesson.id.clone(),
                        title: lesson.title.clone(),
                        tags: lesson.tags.clone(),
                        read: row.is_some(),
                        read_at: row.map(|l| l.read_at.format("%Y-%m-%d").to_string()),
                        updated: row.is_some_and(|l| l.content_hash != current_hash),
                    }
                })
                .collect();

            // The read lesson ids of this course — an exercise gated on an
            // unread lesson renders as "locked" instead of "new" (the
            // scheduler's lesson-prerequisite gate, FORMAT.md §3.3).
            let read_lessons: std::collections::HashSet<&str> = lessons_read
                .iter()
                .filter(|l| l.course_id == course.meta.id)
                .filter_map(|l| l.lesson_key.split_once(':').map(|(_, id)| id))
                .collect();

            let rows = course
                .exercises
                .iter()
                .map(|ex| {
                    let key = exercise_key(&course.meta.id, &ex.id);
                    // The app hashed every exercise once at startup
                    // (`LearnApp::content_hashes`); the defensive recompute
                    // keeps this total for hypothetical late arrivals.
                    let hash = self
                        .content_hashes
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| content_hash(ex));
                    let state = states_by_key.get(key.as_str()).copied();
                    let introduced = state.filter(|s| s.introduced);

                    // The unread lesson blocking this exercise's introduction
                    // (only meaningful while it is still unreached — an
                    // introduced exercise keeps its learning status even
                    // if its lesson was unmarked again).
                    let locked_by = if introduced.is_none() {
                        ex.prerequisites
                            .iter()
                            .find(|p| {
                                course.lesson(p).is_some() && !read_lessons.contains(p.as_str())
                            })
                            .cloned()
                    } else {
                        None
                    };

                    let status = if excluded.contains(key.as_str()) {
                        // Excluded outranks every schedule status — the
                        // actionable fact is "the user dropped it", and
                        // the row's include button is how it comes back.
                        ExStatus::Excluded
                    } else if state.is_some_and(|s| is_stale(&s.content_hash, &hash)) {
                        ExStatus::Stale
                    } else if let Some(s) = introduced {
                        if s.due <= now {
                            ExStatus::Due
                        } else if s.consecutive_correct >= mastery_streak {
                            ExStatus::Mastered
                        } else {
                            ExStatus::Learning
                        }
                    } else if locked_by.is_some() {
                        ExStatus::Locked
                    } else {
                        ExStatus::NotStarted
                    };

                    let log = attempts_by_ex.get(&key).map(Vec::as_slice).unwrap_or(&[]);
                    let recent: Vec<bool> =
                        log.iter().rev().take(5).map(|a| a.correct).rev().collect();
                    let accuracy = (!log.is_empty()).then_some(
                        log.iter().filter(|a| a.correct).count() as f64 / log.len() as f64,
                    );

                    ExRow {
                        exercise_id: ex.id.clone(),
                        status,
                        locked_by,
                        excluded: excluded.contains(key.as_str()),
                        due: introduced.map(|s| s.due.format("%Y-%m-%d").to_string()),
                        interval: introduced.map(|s| s.interval_days),
                        recent,
                        accuracy,
                    }
                })
                .collect();

            courses.push(CourseInfo {
                id: course.meta.id.clone(),
                title: course.meta.title.clone(),
                tags: course.meta.tags.clone(),
                stats,
                lessons: lesson_rows,
                rows,
            });
        }

        Ok(BrowserData { courses })
    }

    pub(crate) fn courses_screen(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        let data = match self.load_browser() {
            Ok(data) => data,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        let mut action = ScreenAction::None;

        // The header (title + search toolbar + the Expand/Collapse-all row)
        // folds to a lone caret row so the course list keeps the whole
        // viewport; unfolded by default.
        let folded = self.courses_header_folded;
        let mut fold_toggle = false;
        ui.horizontal(|ui| {
            theme::title_ui(ui, "Courses");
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
            self.courses_header_folded = !folded;
        }

        let query = self.courses_query.trim().to_lowercase();
        let matches: Vec<&CourseInfo> = data
            .courses
            .iter()
            .filter(|c| {
                query.is_empty()
                    || c.title.to_lowercase().contains(&query)
                    || c.id.to_lowercase().contains(&query)
                    || c.tags.iter().any(|t| t.to_lowercase().contains(&query))
            })
            .collect();

        let mut add_clicked = false;
        let mut expand_clicked = false;
        let mut collapse_clicked = false;

        if !folded {
            ui.add_space(6.0);

            // ---- search + expand controls. The Expand/Collapse group is a
            // right-to-left sub-layout, which reports no width of its own —
            // a wrapping layout can't place it, so an explicit width
            // threshold decides: below it the group drops to its own row
            // instead of overlapping the search field (the shared pattern —
            // the Read tab's toolbar uses it too; the group itself is
            // [`widgets::expand_collapse_buttons`]).
            const TOOLBAR_SINGLE_ROW_MIN: f32 = 760.0;
            let single_row = widgets::toolbar_fits(ui, TOOLBAR_SINGLE_ROW_MIN);
            // The search field shrinks with the window: a fixed 320pt desired
            // width inflated the central panel's *minimum* on narrow windows
            // and pushed the Add button (and everything right of it) off the
            // canvas. The reserve is the magnifier + the gaps + the Add
            // button; below the clamp the field stays readable and the row
            // still fits.
            const SEARCH_RESERVE: f32 = 152.0;
            let search_width = (ui.available_width() - SEARCH_RESERVE).clamp(110.0, 320.0);
            let mut expand_collapse = |ui: &mut egui::Ui| {
                let clicks = widgets::expand_collapse_buttons(
                    ui,
                    !matches.is_empty(),
                    "Collapse every expanded course",
                    "Expand every matching course — sections included",
                );
                collapse_clicked |= clicks.collapse;
                expand_clicked |= clicks.expand;
            };

            ui.horizontal(|ui| {
                ui.add_space(2.0);
                ui.colored_label(
                    p.weak_text,
                    RichText::new(egui_phosphor::regular::MAGNIFYING_GLASS).size(15.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.courses_query)
                        .hint_text("Search titles, ids, tags\u{2026}")
                        .desired_width(search_width),
                );
                if !self.courses_query.is_empty()
                    && ui
                        .small_button(format!("{} clear", egui_phosphor::regular::X))
                        .clicked()
                {
                    self.courses_query.clear();
                }
                if ui
                    .button(format!("{} Add course", egui_phosphor::regular::PLUS))
                    .on_hover_text("Copy course file(s) into the courses directory \u{2014} the picker accepts several at once")
                    .clicked()
                {
                    add_clicked = true;
                }
                if single_row {
                    expand_collapse(ui);
                }
            });
            if !single_row {
                // The group's own row — right-aligned by the RTL layout.
                ui.horizontal(|ui| {
                    ui.add_space(2.0);
                    expand_collapse(ui);
                });
            }
        }
        if add_clicked {
            self.pick_and_add();
        }
        if collapse_clicked {
            self.expanded_courses.clear();
            // …sections fold back with their course (they start folded).
            self.course_sections_open.clear();
        }
        if expand_clicked {
            self.expanded_courses = matches.iter().map(|c| c.id.clone()).collect();
            // Expanding a course opens its sections too — "expand all"
            // means the whole card, carets and all.
            let mut open = Vec::new();
            for course in matches.iter() {
                open.push((course.id.clone(), "lessons".to_owned()));
                open.push((course.id.clone(), "exercises".to_owned()));
            }
            self.course_sections_open = open;
        }
        ui.add_space(8.0);

        // The gutter the vertical scrollbar reserves used to inset every
        // course card ~14pt right of the toolbar above it (the phone report
        // read as "the card spills past the window's left edge": its right
        // edge stopped short while the left stayed at the margin). Hidden,
        // the wheel / touch / drag still scroll, and the cards keep the
        // full content width.
        // The cards' pinned inner width, measured here (above the scroll
        // area) — inside it, `available_width()` is the content rect's,
        // which runs past the panel's right inset. 30 = the card frame's
        // chrome (28 margin + 2 stroke).
        let card_inner_w = (ui.available_width() - 30.0).max(80.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::containers::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                // Cap the list's content width at the viewport: the
                // vertical area's content rect can run wider than the
                // panel (its intrinsic width wins over `set_width` on
                // the cards), and the cards' frames — sized to that
                // content — spilled past the panel's right inset on
                // phones (the 2026-12-28 field report's "cropped" right
                // border).
                ui.set_max_width(ui.available_width());
                if matches.is_empty() {
                    ui.weak(if data.courses.is_empty() {
                        "No courses loaded — add one to the courses directory."
                    } else {
                        "No courses match your search."
                    });
                    return;
                }
                for info in matches {
                    let expanded = self.expanded_courses.iter().any(|id| id == &info.id);
                    let s = &info.stats;
                    LearnApp::pinned_card(&p, card_inner_w, ui, |ui| {
                        // The Exercise button, caret and trash share the
                        // row with the text column while the row fits
                        // both; below the threshold they drop onto their
                        // own right-aligned row and the wrapped text rows
                        // take the full card width (`widgets::course_header`).
                        const ACTIONS_RESERVE: f32 = 160.0;
                        const SIDE_BY_SIDE_MIN: f32 = 520.0;
                        let text_rows = |ui: &mut egui::Ui| {
                            // Wrapped, not `horizontal`: a long title or a
                            // tag row must fold inside the card instead of
                            // inflating the row's intrinsic width (which
                            // spilled the card past the panel edge on a
                            // phone).
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&info.title).strong().color(p.text).size(15.0),
                                );
                                ui.label(RichText::new(format!("· {}", info.id)).weak().size(15.0));
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.weak(format!("{} exercises", s.exercise_count));
                                if s.lesson_count > 0 {
                                    ui.add_space(4.0);
                                    badge_wrapped(
                                        ui,
                                        &format!("{}/{} lessons", s.lessons_read, s.lesson_count),
                                        p.accent,
                                        &p,
                                    );
                                }
                                for tag in &info.tags {
                                    ui.add_space(4.0);
                                    badge_wrapped(ui, tag, p.weak_text, &p);
                                }
                                if s.mastered > 0 {
                                    ui.add_space(4.0);
                                    badge_wrapped(
                                        ui,
                                        &format!("{} mastered", s.mastered),
                                        p.correct,
                                        &p,
                                    );
                                }
                                if s.due_count > 0 {
                                    ui.add_space(4.0);
                                    badge_wrapped(
                                        ui,
                                        &format!("{} due", s.due_count),
                                        p.accent,
                                        &p,
                                    );
                                }
                            });
                        };
                        let actions = |ui: &mut egui::Ui| {
                            // Right-to-left: Study rightmost, then the
                            // expand caret, then the remove (trash)
                            // button farthest from the primary action.
                            // `frame_when_inactive(false)` keeps the row
                            // quiet: bare icons/text at rest, the chip
                            // (hover fill) and accent (press) appear only
                            // while the pointer is on the button.
                            // A lessons-only course has nothing to serve
                            // — no Exercise button (reading lives in the
                            // Read tab).
                            if !info.rows.is_empty()
                                && ui
                                    .add(egui::Button::new("Exercise").frame_when_inactive(false))
                                    .clicked()
                            {
                                action = ScreenAction::ExerciseCourse(info.id.clone());
                            }
                            let caret = if expanded {
                                egui_phosphor::regular::CARET_DOWN
                            } else {
                                egui_phosphor::regular::CARET_RIGHT
                            };
                            if ui
                                .add(egui::Button::new(caret).small().frame_when_inactive(false))
                                .clicked()
                            {
                                if expanded {
                                    self.expanded_courses.retain(|id| id != &info.id);
                                } else if !self.expanded_courses.iter().any(|id| id == &info.id) {
                                    self.expanded_courses.push(info.id.clone());
                                }
                            }
                            if ui
                                .add(
                                    egui::Button::new(egui_phosphor::regular::TRASH)
                                        .small()
                                        .frame_when_inactive(false),
                                )
                                .on_hover_text("Remove course…")
                                .clicked()
                            {
                                self.remove_dialog = Some(RemoveDialog {
                                    course_id: info.id.clone(),
                                    remove_records: true,
                                });
                            }
                        };
                        widgets::course_header(
                            ui,
                            ACTIONS_RESERVE,
                            SIDE_BY_SIDE_MIN,
                            text_rows,
                            actions,
                        );

                        if expanded {
                            ui.add_space(8.0);
                            ui.separator();
                            // Lessons first (reading order), then the
                            // exercise table — a lessons-only course skips
                            // the table entirely. Each section folds under
                            // its own caret (folded by default).
                            self.lessons_section(ui, info, &mut action);
                            if !info.rows.is_empty() {
                                ui.add_space(6.0);
                                let open = self.section_open(&info.id, "exercises");
                                let mut toggle = false;
                                ui.horizontal(|ui| {
                                    ui.colored_label(
                                        p.accent,
                                        RichText::new(egui_phosphor::regular::LIST_BULLETS)
                                            .size(14.0),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "Exercises ({}/{} introduced)",
                                            s.introduced, s.exercise_count
                                        ))
                                        .strong()
                                        .color(p.text),
                                    );
                                    if widgets::section_fold_button(
                                        ui,
                                        open,
                                        "Fold the exercises table",
                                        "Unfold the exercises table",
                                    ) {
                                        toggle = true;
                                    }
                                });
                                if toggle {
                                    self.toggle_section(&info.id, "exercises");
                                }
                                if self.section_open(&info.id, "exercises") {
                                    ui.add_space(4.0);
                                    exercise_table(ui, info, &mut action, &p);
                                }
                            }
                        }
                    });
                    ui.add_space(8.0);
                }
            });

        match action {
            ScreenAction::ExerciseCourse(id) => self.exercise_course(&id),
            ScreenAction::ReviewExercise(course, ex) => self.review_exercise(&course, &ex),
            ScreenAction::IncludeExercise(course, ex) => self.set_excluded(&course, &ex, false),
            ScreenAction::ReadLesson(course, lesson) => {
                self.open_lesson(Some((course, lesson)));
                self.screen = Screen::Read;
            }
            ScreenAction::None => {}
        }

        // ---- add/remove dialogs (float above everything)
        let ctx = ui.ctx().clone();
        self.render_rename_dialog(&ctx);
        self.render_merge_dialog(&ctx);
        self.render_remove_dialog(&ctx);
    }

    // ------------------------------------------------------- lessons section

    /// The lessons section of one expanded course: a row per lesson with
    /// its read / unread / updated badge; the trailing **Read** button
    /// opens the lesson in the Read tab. A course without lessons renders
    /// nothing.
    pub(crate) fn lessons_section(
        &mut self,
        ui: &mut egui::Ui,
        info: &CourseInfo,
        action: &mut ScreenAction,
    ) {
        if info.lessons.is_empty() {
            return;
        }
        let p = self.palette;
        let read_count = info.lessons.iter().filter(|l| l.read).count();
        ui.add_space(6.0);
        // The section folds under its own caret (folded by default —
        // see [`LearnApp::course_sections_open`]).
        let open = self.section_open(&info.id, "lessons");
        let mut toggle = false;
        ui.horizontal(|ui| {
            ui.colored_label(
                p.accent,
                RichText::new(egui_phosphor::regular::BOOK_OPEN).size(14.0),
            );
            ui.label(
                RichText::new(format!(
                    "Lessons ({read_count}/{} read)",
                    info.lessons.len()
                ))
                .strong()
                .color(p.text),
            );
            if widgets::section_fold_button(
                ui,
                open,
                "Fold the lessons list",
                "Unfold the lessons list",
            ) {
                toggle = true;
            }
        });
        if toggle {
            self.toggle_section(&info.id, "lessons");
        }
        if !self.section_open(&info.id, "lessons") {
            ui.add_space(6.0);
            return;
        }
        ui.add_space(4.0);

        for lesson in &info.lessons {
            let clicks = widgets::lesson_row(
                ui,
                &p,
                lesson,
                Some((egui_phosphor::regular::BOOK_OPEN_TEXT, "Read")),
            );
            if clicks.action {
                *action = ScreenAction::ReadLesson(info.id.clone(), lesson.lesson_id.clone());
            }
            if clicks.unread {
                self.set_lesson_read(&info.id, &lesson.lesson_id, false);
            }
        }
        ui.add_space(4.0);
    }

    /// Write side of the read/unread tracking — the GUI entry point into
    /// [`write_lesson_read`](learn_core::engine::session::write_lesson_read),
    /// the same helper [`Engine::mark_read`](learn_core::engine::session::Engine::mark_read)
    /// drives, so the two paths can never disagree on the `course_meta` /
    /// `lesson_state` writes. `true` stamps (or refreshes) the lesson's
    /// `lesson_state` row with the *current* content hash; `false` drops
    /// it. The gathered snapshot is invalidated so every screen picks the
    /// new state up.
    pub(crate) fn set_lesson_read(&mut self, course_id: &str, lesson_id: &str, read: bool) {
        let courses = self.courses.clone();
        let outcome = self.with_conn(move |conn| {
            learn_core::engine::session::write_lesson_read(
                &courses,
                conn,
                course_id,
                lesson_id,
                read,
                Utc::now(),
            )
        });
        match outcome {
            Ok(()) => {
                self.invalidate_gathered();
                self.set_message(
                    true,
                    if read {
                        format!("Marked “{lesson_id}” as read.")
                    } else {
                        format!("Marked “{lesson_id}” as unread.")
                    },
                );
            }
            Err(e) => self.error = Some(format!("lesson state: {e:#}")),
        }
    }
}

/// The exercise table's height cap, as a **fraction of the window**:
/// the table may span ~75% of the viewport and scrolls inside its card
/// beyond that (the 2026-12-28 field report — a fixed row cap stranded
/// the rest of the window). Shorter tables still shrink to their
/// content (`auto_shrink`), and the caller caps the area at the
/// distance to the viewport bottom so the sideways scrollbar stays on
/// screen.
const TABLE_HEIGHT_FRACTION: f32 = 0.75;

/// Estimated header / single-row heights (pt). Only fed to
/// `min_scrolled_height`: inside the course-list scroll area a widget's
/// available height is the distance to the viewport bottom, so tables
/// further down the list would otherwise collapse to the scroll area's
/// 64pt floor. Over-estimating is free — `auto_shrink` still shrinks the
/// area to the *measured* content.
const HEADER_H: f32 = 32.0;
const ROW_H: f32 = 48.0;

/// The exercise table's natural width, in points: the seven columns at
/// their comfortable widths (row-edge spacer, exercise id, status badge,
/// due date, interval, attempt strip, review button — plus the excluded
/// rows' *include* button, which widens the action column) plus the grid
/// spacing — measured ~611pt without the include button, ~700pt with.
/// The grid **squeezes** its columns into whatever width it is given
/// (down to `min_col_width`), which on a narrow window overlaps the
/// right-aligned review button onto the Recent strip; handing the grid
/// this width as a floor instead makes the enclosing scroll area scroll
/// **sideways** (`.hscroll(true)`) — the floor has to reach the grid
/// itself, since the scroll area's own `min_scrolled_width` never
/// propagates into it.
const NATURAL_TABLE_WIDTH: f32 = 700.0;

/// The per-exercise progress table of one expanded course.
fn exercise_table(
    ui: &mut egui::Ui,
    info: &CourseInfo,
    action: &mut ScreenAction,
    p: &crate::theme::Palette,
) {
    // Same chrome as the History table: padded off the card border, and a
    // vertical scroll area that shrinks to the rows, caps at
    // [`TABLE_HEIGHT_FRACTION`] of the window, and scrolls sideways on
    // narrow windows.
    // `min_scrolled_height` keeps the area from collapsing when the table
    // sits low inside the course-list scroll area (see the const docs).
    // The vertical area's *bottom* is where the horizontal scrollbar
    // lives: cap it at the distance to the viewport bottom so the
    // sideways-scroll affordance stays on screen on phones, where the
    // table's natural width exceeds the card by design (see
    // `NATURAL_TABLE_WIDTH`). Wide windows keep the full cap.
    let window_cap = ui.ctx().content_rect().height() * TABLE_HEIGHT_FRACTION;
    let max_h = window_cap.min((ui.available_height() - 8.0).max(120.0));
    let content_h = (HEADER_H + ROW_H * info.rows.len() as f32).min(max_h);
    widgets::table_padding(ui, move |ui| {
        // Explicit salt: this nested scroll area would otherwise clash with
        // the course-list scroll area enclosing it (egui id-clash panic).
        egui::ScrollArea::vertical()
            .id_salt(format!("ex-scroll-{}", info.id))
            .auto_shrink([false, true])
            .min_scrolled_height(content_h)
            .max_height(max_h)
            .hscroll(true)
            .show(ui, |ui| {
                // The grid measures against the width handed to it, so
                // floor *it* at the table's natural width: narrow windows
                // then scroll the table sideways instead of squeezing the
                // review button onto the Recent strip. Wide windows are
                // unaffected (`available_width()` wins there).
                ui.set_width(ui.available_width().max(NATURAL_TABLE_WIDTH));
                egui::Grid::new(format!("ex-table-{}", info.id))
                    .num_columns(7) // 5 data columns + the action column + the leading row-edge spacer
                    .spacing(widgets::TABLE_SPACING)
                    // Zero minimum column width: the default (40pt) would
                    // swamp the spacer column and every narrow data column.
                    .min_col_width(0.0)
                    .striped(true)
                    .show(ui, |ui| {
                        table_header(ui, &["Exercise", "Status", "Due", "Interval", "Recent", ""]);

                        for row in &info.rows {
                            widgets::table_row_start(ui); // row-start inset (see widgets::table_row_start)
                            ui.label(&row.exercise_id);
                            // Every status carries its own colour — the
                            // two "deliberately off" muted states mix
                            // toward distinct hues (locked → the link
                            // hue, excluded → the wrong hue, "broken"),
                            // so no two chips ever share a colour even
                            // in themes whose hyperlink *is* the accent.
                            let color = match row.status {
                                ExStatus::NotStarted => p.weak_text,
                                ExStatus::Learning => p.near,
                                ExStatus::Due => p.accent,
                                ExStatus::Mastered => p.correct,
                                ExStatus::Stale => p.wrong,
                                ExStatus::Locked => {
                                    crate::charts::mix(p.weak_text, p.hyperlink, 0.5)
                                }
                                ExStatus::Excluded => {
                                    crate::charts::mix(p.weak_text, p.wrong, 0.45)
                                }
                            };
                            let status = badge(ui, row.status.label(), color, p);
                            if let Some(lesson) = &row.locked_by {
                                status.on_hover_text(theme::code_spans(
                                    &format!("Read lesson `{lesson}` to unlock this exercise"),
                                    p,
                                    ui.style(),
                                    ui.text_valign(),
                                    false,
                                ));
                            }
                            ui.label(
                                row.due
                                    .as_deref()
                                    .map(RichText::new)
                                    .unwrap_or_else(|| RichText::new("—").weak()),
                            );
                            ui.label(
                                row.interval
                                    .map(|d| RichText::new(format!("{d:.0} d")))
                                    .unwrap_or_else(|| RichText::new("—").weak()),
                            );
                            if row.recent.is_empty() {
                                ui.weak("—");
                            } else {
                                attempt_strip(ui, &row.recent, p);
                            }
                            // Right-aligned in the stretched last column (the
                            // grid's last column absorbs the leftover width,
                            // so the table spans the card like History's).
                            // The leading edge spacer keeps the button clear
                            // of the stripe's right edge.
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        widgets::table_row_end(ui);
                                        // Right-to-left: the review button
                                        // stays rightmost (the primary
                                        // action); excluded rows add the
                                        // include button to its left — the
                                        // feed's way back in.
                                        if ui
                                            .small_button(format!(
                                                "{} review",
                                                egui_phosphor::regular::PLAY
                                            ))
                                            .on_hover_text("Serve this exercise next")
                                            .clicked()
                                        {
                                            *action = ScreenAction::ReviewExercise(
                                                info.id.clone(),
                                                row.exercise_id.clone(),
                                            );
                                        }
                                        if row.excluded
                                            && ui
                                                .small_button(format!(
                                                    "{} include",
                                                    egui_phosphor::regular::ARROW_COUNTER_CLOCKWISE
                                                ))
                                                .on_hover_text(
                                                    "Include this exercise in the feed again",
                                                )
                                                .clicked()
                                        {
                                            *action = ScreenAction::IncludeExercise(
                                                info.id.clone(),
                                                row.exercise_id.clone(),
                                            );
                                        }
                                    },
                                );
                            });
                            ui.end_row();
                        }
                    });
            });
    });
}

/// Zeroed stats for a course missing from the snapshot (defensive).
fn empty_stats(course_id: &str, course: &Course) -> CourseStats {
    CourseStats {
        course_id: course_id.to_string(),
        exercise_count: course.exercises.len(),
        introduced: 0,
        mastered: 0,
        due_count: 0,
        due_next_7d: 0,
        avg_stability: None,
        attempts: 0,
        accuracy: None,
        lesson_count: course.lessons.len(),
        lessons_read: 0,
    }
}
