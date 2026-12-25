//! Courses screen (M6c items 2–3 + course-file management): search/filter
//! the course files, inspect per-exercise progress (status badges, due
//! dates, recent attempts), jump straight into one exercise
//! ([`Engine::study`](learn_core::engine::session::Engine::study)) and
//! manage the course files themselves — add (file picker, with
//! name/id conflict resolution and merge preview), remove (confirmation
//! dialog, optional database-record cleanup).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::Utc;
use eframe::egui;
use egui::{RichText, vec2};

use learn_core::hash::{content_hash, lesson_content_hash};
use learn_core::loader::{self, validate};
use learn_core::merge::{self, MergeStrategy};
use learn_core::model::course::Course;
use learn_core::model::progress::{Attempt, SrsState, exercise_key, lesson_key};
use learn_core::storage::export::CourseStats;
use learn_core::storage::is_stale;
use learn_core::storage::{
    AttemptRepository as _, CourseMetaRepository as _, LessonRepository as _,
    SessionRepository as _, SqliteAttempts, SqliteCourseMeta, SqliteLessons, SqliteSessions,
    SqliteSrs, SrsRepository as _,
};

use super::super::app::{LearnApp, Screen, ScreenAction};
use super::super::charts::{attempt_strip, badge};
use super::super::dialogs;
use super::super::theme;
use super::super::widgets::{self, table_header};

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
            // glance (the two share the muted colour).
            ExStatus::Locked => "\u{E2FA} locked",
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

// ---------------------------------------------------------------------------
// Add-course dialogs
// ---------------------------------------------------------------------------

/// Filename-conflict branch of the add flow: the picked file's name is
/// taken in `courses_dir` — the user renames the copy (entry box with a
/// live validity check) or overwrites the existing file.
#[derive(Debug)]
pub(crate) struct RenameDialog {
    /// The picked file (source of the copy).
    pub picked: PathBuf,
    /// Name entry buffer (pre-filled with a free suggestion).
    pub target: String,
}

/// Course-id-conflict branch of the add flow: merge the picked course into
/// the loaded one that shares its id, choosing a per-collision strategy.
#[derive(Debug, Clone)]
pub(crate) struct MergeDialog {
    /// The picked file (source of the copy/merge).
    pub picked: PathBuf,
    /// The picked course, loaded + validated.
    pub course: Course,
    /// The loaded course's id being merged into (== the picked id).
    pub target_id: String,
    /// Per-collision strategies (ids missing ⇒ Overwrite).
    pub strategies: HashMap<String, MergeStrategy>,
    /// Validation failure of the last merge attempt (shown in the dialog).
    pub error: Option<String>,
}

/// Remove-course confirmation: delete the file + optionally the course's
/// database records.
#[derive(Debug)]
pub(crate) struct RemoveDialog {
    pub course_id: String,
    /// "Also remove its progress, attempts and history from the database"
    /// (default: yes).
    pub remove_records: bool,
}

// ---------------------------------------------------------------------------
// Add-course name handling (pure — unit-tested at the bottom)
// ---------------------------------------------------------------------------

/// The file name a copy should get when `name` is taken in `dir`:
/// `<stem>-2.toml`, `-3`, … until free.
pub(crate) fn suggest_name(dir: &Path, name: &str) -> String {
    let stem = name.strip_suffix(".toml").unwrap_or(name);
    let mut n = 2;
    loop {
        let candidate = format!("{stem}-{n}.toml");
        if !learn_core::fs::exists(&dir.join(&candidate)) {
            return candidate;
        }
        n += 1;
    }
}

/// Why a typed file name isn't (yet) usable in the courses directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NameIssue {
    /// Empty (or whitespace only).
    Empty,
    /// Contains a path separator — a bare file name is expected.
    Separator,
    /// Already taken in the directory.
    Taken,
}

/// Live validity check for the rename dialog's entry box.
pub(crate) fn validate_new_name(dir: &Path, name: &str) -> Result<(), NameIssue> {
    let name = name.trim();
    if name.is_empty() {
        return Err(NameIssue::Empty);
    }
    if name.contains('/') || name.contains('\\') {
        return Err(NameIssue::Separator);
    }
    if learn_core::fs::exists(&dir.join(name)) {
        return Err(NameIssue::Taken);
    }
    Ok(())
}

/// The name the copy lands under: `.toml` is appended when missing.
pub(crate) fn final_name(name: &str) -> String {
    let name = name.trim();
    if name.ends_with(".toml") {
        name.to_string()
    } else {
        format!("{name}.toml")
    }
}

/// Canonicalize, falling back to the path itself (missing files).
fn canon(p: &Path) -> PathBuf {
    learn_core::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// "N exercises · M lessons" — the content summary of a merged/replaced
/// course (the lessons half drops out when the file carries none).
fn content_summary(course: &Course) -> String {
    if course.lessons.is_empty() {
        format!("{} exercises now", course.exercises.len())
    } else {
        format!(
            "{} exercises · {} lessons now",
            course.exercises.len(),
            course.lessons.len()
        )
    }
}

/// The error-level issues of one course, as display strings.
fn validation_errors(course: &Course) -> Vec<String> {
    validate::validate_course(course)
        .into_iter()
        .filter(|i| i.level == validate::Level::Error)
        .map(|i| match &i.exercise_id {
            Some(id) => format!("exercise `{id}`: {}", i.message),
            None => i.message,
        })
        .collect()
}

/// Screen-centered position for a fixed-size dialog window.
fn dialog_pos(ctx: &egui::Context, w: f32, h: f32) -> egui::Pos2 {
    let screen = ctx.viewport_rect();
    egui::pos2(
        (screen.center().x - w / 2.0).max(8.0),
        (screen.center().y - h / 2.0).max(8.0),
    )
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

                    let status = if state.is_some_and(|s| is_stale(&s.content_hash, &hash)) {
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
                    let accuracy = (!log.is_empty()).then(|| {
                        log.iter().filter(|a| a.correct).count() as f64 / log.len() as f64
                    });

                    ExRow {
                        exercise_id: ex.id.clone(),
                        status,
                        locked_by,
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

        theme::title_ui(ui, "Courses");
        ui.add_space(6.0);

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

        // ---- search + expand controls. The Expand/Collapse group is a
        // right-to-left sub-layout, which reports no width of its own —
        // a wrapping layout can't place it, so an explicit width
        // threshold decides: below it the group drops to its own row
        // instead of overlapping the search field (the Read tab's
        // toolbar uses the same pattern).
        const TOOLBAR_SINGLE_ROW_MIN: f32 = 760.0;
        let single_row = ui.available_width() >= TOOLBAR_SINGLE_ROW_MIN;
        let mut add_clicked = false;
        let mut expand_clicked = false;
        let mut collapse_clicked = false;
        let mut expand_collapse = |ui: &mut egui::Ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Right-to-left: "Collapse all" ends up rightmost.
                if ui
                    .add_enabled(
                        !matches.is_empty(),
                        egui::Button::new(format!(
                            "{} Collapse all",
                            egui_phosphor::regular::CARET_DOUBLE_UP
                        ))
                        .small(),
                    )
                    .on_hover_text("Collapse every expanded course")
                    .clicked()
                {
                    collapse_clicked = true;
                }
                if ui
                    .add_enabled(
                        !matches.is_empty(),
                        egui::Button::new(format!(
                            "{} Expand all",
                            egui_phosphor::regular::CARET_DOUBLE_DOWN
                        ))
                        .small(),
                    )
                    .on_hover_text("Expand every matching course")
                    .clicked()
                {
                    expand_clicked = true;
                }
            });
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
                    .desired_width(320.0),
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
        if add_clicked {
            self.pick_and_add();
        }
        if collapse_clicked {
            self.expanded_courses.clear();
        }
        if expand_clicked {
            self.expanded_courses = matches.iter().map(|c| c.id.clone()).collect();
        }
        ui.add_space(8.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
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
                    LearnApp::card(&p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_top(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&info.title)
                                            .strong()
                                            .color(p.text)
                                            .size(15.0),
                                    );
                                    ui.label(
                                        RichText::new(format!("· {}", info.id)).weak().size(15.0),
                                    );
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.weak(format!("{} exercises", s.exercise_count));
                                    if s.lesson_count > 0 {
                                        ui.add_space(4.0);
                                        badge(
                                            ui,
                                            &format!(
                                                "{}/{} lessons",
                                                s.lessons_read, s.lesson_count
                                            ),
                                            p.accent,
                                            &p,
                                        );
                                    }
                                    for tag in &info.tags {
                                        ui.add_space(4.0);
                                        badge(ui, tag, p.weak_text, &p);
                                    }
                                    if s.mastered > 0 {
                                        ui.add_space(4.0);
                                        badge(
                                            ui,
                                            &format!("{} mastered", s.mastered),
                                            p.correct,
                                            &p,
                                        );
                                    }
                                    if s.due_count > 0 {
                                        ui.add_space(4.0);
                                        badge(ui, &format!("{} due", s.due_count), p.accent, &p);
                                    }
                                });
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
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
                                        .add(
                                            egui::Button::new("Exercise")
                                                .frame_when_inactive(false),
                                        )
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
                                    .add(
                                        egui::Button::new(caret).small().frame_when_inactive(false),
                                    )
                                    .clicked()
                                {
                                    if expanded {
                                        self.expanded_courses.retain(|id| id != &info.id);
                                    } else if !self.expanded_courses.iter().any(|id| id == &info.id)
                                    {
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
                            });
                        });

                        if expanded {
                            ui.add_space(8.0);
                            ui.separator();
                            // Lessons first (reading order), then the
                            // exercise table — a lessons-only course skips
                            // the table entirely.
                            self.lessons_section(ui, info, &mut action);
                            if !info.rows.is_empty() {
                                ui.add_space(6.0);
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
                                });
                                ui.add_space(4.0);
                                exercise_table(ui, info, &mut action, &p);
                            }
                        }
                    });
                    ui.add_space(8.0);
                }
            });

        match action {
            ScreenAction::ExerciseCourse(id) => self.exercise_course(&id),
            ScreenAction::ReviewExercise(course, ex) => self.review_exercise(&course, &ex),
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
}

// ---------------------------------------------------------------------------
// Add / remove course actions
// ---------------------------------------------------------------------------

impl LearnApp {
    /// Toolbar "Add course": file picker (multi-select) → each picked
    /// file goes through [`process_picked`], one at a time — a conflict
    /// dialog pauses the queue until the user resolves it. Native blocks
    /// the frame until the dialog closes; wasm delivers the picks through
    /// [`pending_add_courses`](LearnApp::pending_add_courses), drained by
    /// `ui()`.
    pub(crate) fn pick_and_add(&mut self) {
        let scratch = self.scratch_dir();
        match dialogs::pick_files(&self.courses_dir, &scratch) {
            dialogs::Outcome::Ready(picked) => {
                self.add_queue.extend(picked);
                self.process_queue();
            }
            dialogs::Outcome::Pending(rx) => {
                self.pending_add_courses = Some(rx);
            }
        }
    }

    /// The scratch directory picked web files are materialized into
    /// (outside `courses_dir`, so the browser-storage sync layer never
    /// sees them). Created on demand.
    pub(crate) fn scratch_dir(&self) -> PathBuf {
        let scratch = self
            .courses_dir
            .parent()
            .unwrap_or(Path::new("."))
            .join("scratch");
        learn_core::fs::create_dir_all(&scratch).ok();
        scratch
    }

    /// Work through the add queue: one file per step, stopping while a
    /// conflict dialog is open (the resolution hooks below resume it).
    pub(crate) fn process_queue(&mut self) {
        while !self.add_queue.is_empty()
            && self.rename_dialog.is_none()
            && self.merge_dialog.is_none()
        {
            let Some(next) = self.add_queue.pop_front() else {
                break;
            };
            if let Err(e) = self.process_picked(&next) {
                self.error = Some(format!("adding course: {e:#}"));
            }
        }
    }

    /// Check a picked file against the loaded courses + directory and
    /// either act on it directly or open the matching dialog:
    ///
    /// 1. it *is* a loaded course's file ⇒ reload it in place;
    /// 2. its course id is taken ⇒ merge / replace dialog;
    /// 3. it already sits in the courses dir ⇒ adopt it (no copy);
    /// 4. its file name is taken ⇒ rename dialog (live validity check);
    /// 5. otherwise copy it in.
    fn process_picked(&mut self, picked: &Path) -> anyhow::Result<()> {
        let course = loader::load_file(picked).context("loading the picked file")?;
        let errors = validation_errors(&course);
        if !errors.is_empty() {
            anyhow::bail!("{} — fix the file and pick it again", errors.join("; "));
        }

        // 1. It *is* a loaded course's file ⇒ reload it in place.
        let picked_canon = canon(picked);
        if let Some(i) = self
            .courses
            .iter()
            .position(|c| c.source.as_ref().is_some_and(|s| canon(s) == picked_canon))
        {
            let fresh = loader::load_file(&picked_canon)?;
            let title = fresh.meta.title.clone();
            self.courses[i] = fresh.clone();
            self.refresh_hashes(&fresh);
            self.invalidate_gathered();
            self.set_message(true, format!("Reloaded “{title}”."));
            return Ok(());
        }

        // 2. The course id is taken ⇒ merge / replace dialog.
        if self.courses.iter().any(|c| c.meta.id == course.meta.id) {
            let target_id = course.meta.id.clone();
            self.merge_dialog = Some(MergeDialog {
                picked: picked.to_path_buf(),
                course,
                target_id,
                strategies: HashMap::new(),
                error: None,
            });
            return Ok(());
        }

        // 3. The file already sits directly in the courses dir ⇒ adopt it
        //    (no copy).
        let in_dir = picked
            .parent()
            .map(canon)
            .is_some_and(|p| p == canon(&self.courses_dir));
        if in_dir {
            let title = course.meta.title.clone();
            self.insert_course(course);
            self.invalidate_gathered();
            self.set_message(true, format!("Added “{title}”."));
            return Ok(());
        }

        // 4. The file name is taken ⇒ rename dialog (live validity check).
        let file_name = picked.file_name().and_then(|n| n.to_str());
        if let Some(name) = file_name.filter(|n| learn_core::fs::exists(&self.courses_dir.join(n)))
        {
            let target = suggest_name(&self.courses_dir, name);
            self.rename_dialog = Some(RenameDialog {
                picked: picked.to_path_buf(),
                target,
            });
            return Ok(());
        }

        // 5. Plain copy-in.
        let name = file_name.unwrap_or("course.toml").to_owned();
        self.copy_and_add(picked, &name)
    }

    /// Copy the picked file into the courses dir under `file_name` and
    /// load the copy (its `source` then points inside the dir).
    fn copy_and_add(&mut self, picked: &Path, file_name: &str) -> anyhow::Result<()> {
        learn_core::fs::create_dir_all(&self.courses_dir)
            .with_context(|| format!("creating `{}`", self.courses_dir.display()))?;
        let dest = self.courses_dir.join(file_name);
        learn_core::fs::copy(picked, &dest)
            .with_context(|| format!("copying into `{}`", dest.display()))?;
        let course = loader::load_file(&dest)?;
        let title = course.meta.title.clone();
        self.insert_course(course);
        self.invalidate_gathered();
        self.set_message(true, format!("Added “{title}”."));
        Ok(())
    }

    /// Copy the picked file over `dest` and reload whichever loaded course
    /// owned that file (its id may change — the file's content defines it).
    fn overwrite_and_reload(&mut self, picked: &Path, dest: PathBuf) -> anyhow::Result<()> {
        learn_core::fs::copy(picked, &dest)
            .with_context(|| format!("copying into `{}`", dest.display()))?;
        let fresh = loader::load_file(&dest)?;
        let title = fresh.meta.title.clone();
        let dest_canon = canon(&dest);
        match self
            .courses
            .iter()
            .position(|c| c.source.as_ref().is_some_and(|s| canon(s) == dest_canon))
        {
            Some(i) => {
                // The file's previous course is replaced — drop its hash
                // entries (the id may have changed) and keep the slot.
                let old_id = self.courses[i].meta.id.clone();
                self.courses[i] = fresh.clone();
                self.content_hashes
                    .retain(|k, _| !k.starts_with(&format!("{old_id}:")));
            }
            None => self.insert_course(fresh.clone()),
        }
        self.refresh_hashes(&fresh);
        self.invalidate_gathered();
        self.set_message(true, format!("Replaced the file of “{title}”."));
        Ok(())
    }

    /// Insert a freshly loaded course at its `load_dir` position (sorted by
    /// file name), selected for the next session.
    fn insert_course(&mut self, course: Course) {
        let file_name = |c: &Course| {
            c.source
                .as_ref()
                .and_then(|s| s.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        };
        let new_name = file_name(&course);
        let pos = match &new_name {
            Some(name) => self
                .courses
                .iter()
                .position(|c| file_name(c).as_deref() >= Some(name.as_str()))
                .unwrap_or(self.courses.len()),
            None => self.courses.len(),
        };
        self.courses.insert(pos, course.clone());
        self.selected.insert(pos, true);
        self.persist_selected();
        self.refresh_hashes(&course);
    }

    /// (Re)populate the one-shot content-hash cache for one course,
    /// dropping its previous entries (a reload may have changed the
    /// content — or even the id). Exercises *and* lessons.
    fn refresh_hashes(&mut self, course: &Course) {
        let prefix = format!("{}:", course.meta.id);
        self.content_hashes.retain(|k, _| !k.starts_with(&prefix));
        for ex in &course.exercises {
            self.content_hashes
                .insert(exercise_key(&course.meta.id, &ex.id), content_hash(ex));
        }
        for lesson in &course.lessons {
            self.content_hashes.insert(
                lesson_key(&course.meta.id, &lesson.id),
                lesson_content_hash(lesson),
            );
        }
    }

    /// Delete the picked file when it sat inside the courses dir and
    /// differs from `dest` — its content now lives in `dest`, and a second
    /// file with the same course id would fail the next `load_dir`.
    fn drop_picked_if_in_dir(&mut self, picked: &Path, dest: &Path) {
        let in_dir = picked
            .parent()
            .map(canon)
            .is_some_and(|p| p == canon(&self.courses_dir));
        if in_dir && canon(picked) != canon(dest) {
            learn_core::fs::remove_file(picked).ok();
        }
    }

    /// Merge dialog → Merge: merge the picked course into the loaded one,
    /// validate the result, write it back to the base course's file and
    /// reload it in place.
    fn apply_merge(&mut self, d: &MergeDialog) -> anyhow::Result<()> {
        let Some(existing) = self.courses.iter().find(|c| c.meta.id == d.target_id) else {
            anyhow::bail!("course `{}` is no longer loaded", d.target_id);
        };
        let merged = merge::merge(existing, &d.course, &d.strategies);

        // The merged course must validate as a course file before we write
        // it (a merge can strand a prerequisite on a skipped exercise).
        let errors = validation_errors(&merged);
        if !errors.is_empty() {
            anyhow::bail!("{}", errors.join("; "));
        }

        let dest = existing
            .source
            .clone()
            .context("the loaded course has no file")?;
        learn_core::fs::write(&dest, loader::dump(&merged))
            .with_context(|| format!("writing `{}`", dest.display()))?;
        let fresh = loader::load_file(&dest)?;
        let title = fresh.meta.title.clone();
        let content = content_summary(&fresh);
        if let Some(i) = self.courses.iter().position(|c| c.meta.id == fresh.meta.id) {
            self.courses[i] = fresh.clone();
        }
        self.refresh_hashes(&fresh);
        self.drop_picked_if_in_dir(&d.picked, &dest);
        self.invalidate_gathered();
        self.set_message(true, format!("Merged into “{title}” — {content}."));
        Ok(())
    }

    /// Merge dialog → Replace: the picked file's content replaces the base
    /// course's file (same course id).
    fn apply_replace(&mut self, d: &MergeDialog) -> anyhow::Result<()> {
        let Some(existing) = self.courses.iter().find(|c| c.meta.id == d.target_id) else {
            anyhow::bail!("course `{}` is no longer loaded", d.target_id);
        };
        let dest = existing
            .source
            .clone()
            .context("the loaded course has no file")?;
        learn_core::fs::copy(&d.picked, &dest)
            .with_context(|| format!("copying into `{}`", dest.display()))?;
        let fresh = loader::load_file(&dest)?;
        let title = fresh.meta.title.clone();
        let content = content_summary(&fresh);
        if let Some(i) = self.courses.iter().position(|c| c.meta.id == fresh.meta.id) {
            self.courses[i] = fresh.clone();
        }
        self.refresh_hashes(&fresh);
        self.drop_picked_if_in_dir(&d.picked, &dest);
        self.invalidate_gathered();
        self.set_message(true, format!("Replaced “{title}” — {content}."));
        Ok(())
    }

    /// Remove dialog → Remove: delete the course file, optionally its
    /// database records, then drop it from memory.
    fn remove_course(&mut self, d: &RemoveDialog) -> anyhow::Result<()> {
        let Some(course) = self.courses.iter().find(|c| c.meta.id == d.course_id) else {
            anyhow::bail!("course `{}` is no longer loaded", d.course_id);
        };
        let title = course.meta.title.clone();

        // The file goes first — a missing file is not fatal (the course
        // still leaves the list).
        if let Some(src) = &course.source {
            match learn_core::fs::remove_file(src) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(
                        anyhow::Error::new(e).context(format!("removing `{}`", src.display()))
                    );
                }
            }
        }

        if d.remove_records {
            // srs/lessons before course_meta — their FKs point at course_meta.
            self.with_conn(|conn| {
                SqliteSrs::new(conn).delete_for_course(&d.course_id)?;
                SqliteLessons::new(conn).delete_for_course(&d.course_id)?;
                SqliteAttempts::new(conn).delete_for_course(&d.course_id)?;
                SqliteCourseMeta::new(conn).delete(&d.course_id)?;
                SqliteSessions::new(conn).strip_course(&d.course_id)?;
                Ok(())
            })?;
        }

        if let Some(i) = self.courses.iter().position(|c| c.meta.id == d.course_id) {
            self.courses.remove(i);
            self.selected.remove(i);
        }
        self.persist_selected();
        self.content_hashes
            .retain(|k, _| !k.starts_with(&format!("{}:", d.course_id)));
        self.expanded_courses.retain(|id| id != &d.course_id);
        if self
            .read_open
            .as_ref()
            .is_some_and(|(c, _)| *c == d.course_id)
        {
            self.read_open = None;
        }
        self.invalidate_gathered();
        self.set_message(true, format!("Removed “{title}”."));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Dialog rendering
// ---------------------------------------------------------------------------

/// The per-collision merge strategies, UI-first: label + hover explainer.
const MERGE_STRATEGIES: [(&str, MergeStrategy, &str); 3] = [
    (
        "use new",
        MergeStrategy::Overwrite,
        "The picked file's exercise replaces this one",
    ),
    (
        "keep existing",
        MergeStrategy::Skip,
        "Drop the picked file's version of this exercise",
    ),
    (
        "keep both",
        MergeStrategy::Rename,
        "Add the picked file's version under a fresh id (…-2)",
    ),
];

impl LearnApp {
    fn render_rename_dialog(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let Some(d) = self.rename_dialog.as_mut() else {
            return;
        };
        let dir = self.courses_dir.clone();
        let file_name = d
            .picked
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "course.toml".into());

        let mut add = false;
        let mut overwrite = false;
        let mut cancel = false;

        let pos = dialog_pos(ctx, 260.0, 170.0);
        egui::Window::new("File name already taken")
            .collapsible(false)
            .resizable(false)
            .default_pos(pos)
            .show(ctx, |ui| {
                ui.set_width(500.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "`{file_name}` already exists in the courses directory."
                        ))
                        .color(p.text),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                ui.weak(
                    "Copy the picked file under a different name — or overwrite the existing one.",
                );
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut d.target)
                        .hint_text("file name")
                        .desired_width(360.0),
                );
                // Live validity check — also drives the Add button's state.
                let trimmed = d.target.trim().to_string();
                let issue = validate_new_name(&dir, &trimmed).err();
                ui.add_space(4.0);
                match &issue {
                    None => {
                        let saved_as = final_name(&trimmed);
                        if saved_as != trimmed {
                            ui.weak(format!("Saved as `{saved_as}`."));
                        }
                    }
                    Some(NameIssue::Empty) => {
                        ui.colored_label(p.wrong, "The name is empty.");
                    }
                    Some(NameIssue::Separator) => {
                        ui.colored_label(p.wrong, "A file name only — no path separators.");
                    }
                    Some(NameIssue::Taken) => {
                        ui.colored_label(p.wrong, format!("`{trimmed}` is already taken."));
                    }
                }
                ui.add_space(10.0);
                // Same split as the merge dialog: *Overwrite* (the escape
                // hatch) on the left, the rename decision on the right.
                ui.horizontal(|ui| {
                    if ui
                        .button("Overwrite")
                        .on_hover_text(format!("Replace `{file_name}` in the courses directory"))
                        .clicked()
                    {
                        overwrite = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        let resp = ui.add_enabled(
                            issue.is_none(),
                            LearnApp::primary_button(&p, "Add").min_size(vec2(100.0, 28.0)),
                        );
                        add = resp.clicked();
                        LearnApp::paint_button_tint(ui, &resp);
                    });
                });
            });

        if cancel {
            self.rename_dialog = None;
        }
        if add {
            let d = self.rename_dialog.take().expect("dialog was open");
            let name = final_name(d.target.trim());
            match self.copy_and_add(&d.picked, &name) {
                Ok(()) => {}
                Err(e) => {
                    self.error = Some(format!("adding course: {e:#}"));
                    self.rename_dialog = Some(d);
                }
            }
        }
        if overwrite {
            let d = self.rename_dialog.take().expect("dialog was open");
            let dest = self.courses_dir.join(
                d.picked
                    .file_name()
                    .unwrap_or_else(|| std::ffi::OsStr::new("course.toml")),
            );
            match self.overwrite_and_reload(&d.picked, dest) {
                Ok(()) => {}
                Err(e) => {
                    self.error = Some(format!("adding course: {e:#}"));
                    self.rename_dialog = Some(d);
                }
            }
        }
        // This file is resolved (added / overwritten / cancelled) ⇒
        // resume the add queue with the next picked file.
        if self.rename_dialog.is_none() {
            self.process_queue();
        }
    }

    fn render_merge_dialog(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let Some(d) = self.merge_dialog.as_mut() else {
            return;
        };

        // Preview data (owned): the base course's title + the colliding
        // ids — exercises first, then lessons (each row labelled with its
        // kind; a lesson colliding with a base *exercise* id is a
        // cross-kind collision and resolves like Rename — FORMAT.md §3).
        let base = self.courses.iter().find(|c| c.meta.id == d.target_id);
        let base_title = base
            .map(|c| c.meta.title.clone())
            .unwrap_or_else(|| d.target_id.clone());
        let ex_conflicts = base
            .map(|b| merge::conflicts(b, &d.course))
            .unwrap_or_default();
        let ls_conflicts = base
            .map(|b| merge::lesson_conflicts(b, &d.course))
            .unwrap_or_default();
        let conflicts: Vec<(String, &'static str)> = ex_conflicts
            .iter()
            .map(|id| (id.clone(), "exercise"))
            .chain(ls_conflicts.iter().map(|id| (id.clone(), "lesson")))
            .collect();
        let strategy_of = |id: &str| {
            d.strategies
                .get(id)
                .copied()
                .unwrap_or(MergeStrategy::Overwrite)
        };
        // What the merge would add under the *current* choices: the
        // incoming-only exercises/lessons plus every collision resolved as
        // "keep both" (a rename appends). Recomputed per frame so the
        // "set all" prefills and row edits update it live.
        let added = (d.course.exercises.len() - ex_conflicts.len())
            + ex_conflicts
                .iter()
                .filter(|id| strategy_of(id) == MergeStrategy::Rename)
                .count()
            + (d.course.lessons.len() - ls_conflicts.len())
            + ls_conflicts
                .iter()
                .filter(|id| strategy_of(id) == MergeStrategy::Rename)
                .count();

        let mut do_merge = false;
        let mut do_replace = false;
        let mut cancel = false;

        let pos = dialog_pos(ctx, 310.0, 210.0);
        egui::Window::new("Merge courses")
            .collapsible(false)
            .resizable(false)
            .default_pos(pos)
            .show(ctx, |ui| {
                ui.set_width(600.0);
                ui.add(
                    egui::Label::new(
                        theme::message_with_code(
                            &format!(
                                "Course id `{}` is already used by “{base_title}” — two files \
                                 may not share an id. Replace that course with the picked \
                                 file, or merge the exercises:",
                                d.target_id
                            ),
                            &p,
                            ui.style(),
                            ui.text_valign(),
                        ),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                if conflicts.is_empty() {
                    ui.weak(format!(
                        "No colliding ids — the merge would add {added} exercise(s)/lesson(s)."
                    ));
                } else {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{} colliding id(s):", conflicts.len()))
                                .strong()
                                .color(p.text),
                        );
                        ui.add_space(10.0);
                        ui.weak("set all:");
                        // Prefill every collision at once — each row stays
                        // individually adjustable afterwards.
                        for (label, strategy, hint) in MERGE_STRATEGIES {
                            if ui
                                .small_button(label)
                                .on_hover_text(hint)
                                .clicked()
                            {
                                for (id, _) in &conflicts {
                                    d.strategies.insert(id.clone(), strategy);
                                }
                            }
                        }
                    });
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            // Keep the rows clear of the floating vertical
                            // scrollbar at the area's right edge.
                            ui.set_width((ui.available_width() - 14.0).max(80.0));
                            for (id, kind) in &conflicts {
                                ui.horizontal(|ui| {
                                    ui.monospace(id);
                                    ui.weak(format!("({kind})"));
                                    ui.add_space(10.0);
                                    let mut cur =
                                        d.strategies.get(id).copied().unwrap_or_default();
                                    for (label, strategy, hint) in MERGE_STRATEGIES {
                                        ui.radio_value(&mut cur, strategy, label)
                                            .on_hover_text(hint);
                                    }
                                    d.strategies.insert(id.clone(), cur);
                                });
                            }
                        });
                    ui.add_space(4.0);
                    ui.weak(if added == 0 {
                        "These choices add no new exercises or lessons.".to_string()
                    } else {
                        format!(
                            "These choices would add {added} exercise(s)/lesson(s) to the merged course."
                        )
                    });
                }
                if let Some(err) = &d.error {
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(RichText::new(err).color(p.wrong)).wrap(),
                    );
                }
                ui.add_space(10.0);
                // The two whole-course paths, separated: *Replace* (the
                // escape hatch — skip merging entirely) on the left, the
                // merge decision on the right, matching the native
                // picker's [primary][cancel] placement.
                ui.horizontal(|ui| {
                    if ui
                        .button("Replace")
                        .on_hover_text("Replace the existing course with the picked file (no merge)")
                        .clicked()
                    {
                        do_replace = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        let resp = ui.add(
                            LearnApp::primary_button(&p, "Merge").min_size(vec2(110.0, 28.0)),
                        );
                        do_merge = resp.clicked();
                        LearnApp::paint_button_tint(ui, &resp);
                    });
                });
            });

        if cancel {
            self.merge_dialog = None;
        }
        if do_merge || do_replace {
            // Snapshot the dialog (the apply methods need `&mut self`).
            let snapshot = self.merge_dialog.clone();
            let Some(d) = snapshot else {
                return;
            };
            let result = if do_merge {
                self.apply_merge(&d)
            } else {
                self.apply_replace(&d)
            };
            match result {
                Ok(()) => self.merge_dialog = None,
                Err(e) => {
                    let mut d = d;
                    d.error = Some(format!("{e:#}"));
                    self.merge_dialog = Some(d);
                }
            }
        }
        // This file is resolved (merged / replaced / cancelled) ⇒ resume
        // the add queue with the next picked file.
        if self.merge_dialog.is_none() {
            self.process_queue();
        }
    }

    fn render_remove_dialog(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let Some(d) = self.remove_dialog.as_mut() else {
            return;
        };
        // Owned preview data for the window text.
        let course = self.courses.iter().find(|c| c.meta.id == d.course_id);
        let title = course.map(|c| c.meta.title.clone());
        let file_name = course
            .and_then(|c| c.source.as_ref())
            .and_then(|s| s.file_name())
            .map(|n| n.to_string_lossy().into_owned());

        let mut do_remove = false;
        let mut cancel = false;

        let pos = dialog_pos(ctx, 250.0, 160.0);
        egui::Window::new("Remove course")
            .collapsible(false)
            .resizable(false)
            .default_pos(pos)
            .show(ctx, |ui| {
                ui.set_width(480.0);
                let what = match (&title, &file_name) {
                    (Some(t), Some(f)) => format!("“{t}” and its file `{f}`"),
                    (Some(t), None) => format!("“{t}”"),
                    (None, _) => format!("course `{}`", d.course_id),
                };
                ui.add(
                    egui::Label::new(theme::code_spans(
                        &format!("Remove {what}?"),
                        &p,
                        ui.style(),
                        ui.text_valign(),
                        true,
                    ))
                    .wrap(),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut d.remove_records, "");
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "Also remove its progress, attempts and history from the database",
                            )
                            .color(p.text),
                        )
                        .wrap(),
                    );
                });
                ui.add_space(10.0);
                // Bottom-right button row, matching the native file
                // picker's [primary][cancel] placement.
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        let resp = ui.add(
                            LearnApp::primary_button(&p, "Remove").min_size(vec2(110.0, 28.0)),
                        );
                        do_remove = resp.clicked();
                        LearnApp::paint_button_tint(ui, &resp);
                    });
                });
            });

        if cancel {
            self.remove_dialog = None;
        }
        if do_remove {
            let d = self.remove_dialog.take().expect("dialog was open");
            match self.remove_course(&d) {
                Ok(()) => {}
                Err(e) => {
                    self.error = Some(format!("removing course: {e:#}"));
                    self.remove_dialog = Some(d);
                }
            }
        }
    }
}

/// Upper bound for the exercise table's scroll area: beyond ~8 rows the
/// table scrolls inside its card instead of stretching the page (large
/// courses stay compact). Shorter tables shrink to their content.
const MAX_TABLE_HEIGHT: f32 = 8.0 * 48.0;

// ---------------------------------------------------------------------------
// Lessons section (FORMAT.md §3) — the browser half: badges + a Read
// button that jumps to the Read tab, where the reader lives.
// ---------------------------------------------------------------------------

impl LearnApp {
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
        });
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

/// Estimated header / single-row heights (pt). Only fed to
/// `min_scrolled_height`: inside the course-list scroll area a widget's
/// available height is the distance to the viewport bottom, so tables
/// further down the list would otherwise collapse to the scroll area's
/// 64pt floor. Over-estimating is free — `auto_shrink` still shrinks the
/// area to the *measured* content.
const HEADER_H: f32 = 32.0;
const ROW_H: f32 = 48.0;

/// The per-exercise progress table of one expanded course.
fn exercise_table(
    ui: &mut egui::Ui,
    info: &CourseInfo,
    action: &mut ScreenAction,
    p: &super::super::theme::Palette,
) {
    // Same chrome as the History table: padded off the card border, and a
    // vertical scroll area that shrinks to the rows, caps at
    // [`MAX_TABLE_HEIGHT`], and scrolls sideways on narrow windows.
    // `min_scrolled_height` keeps the area from collapsing when the table
    // sits low inside the course-list scroll area (see the const docs).
    let content_h = (HEADER_H + ROW_H * info.rows.len() as f32).min(MAX_TABLE_HEIGHT);
    widgets::table_padding(ui, move |ui| {
        // Explicit salt: this nested scroll area would otherwise clash with
        // the course-list scroll area enclosing it (egui id-clash panic).
        egui::ScrollArea::vertical()
            .id_salt(format!("ex-scroll-{}", info.id))
            .auto_shrink([false, true])
            .min_scrolled_height(content_h)
            .max_height(MAX_TABLE_HEIGHT)
            .hscroll(true)
            .show(ui, |ui| {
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
                            let color = match row.status {
                                ExStatus::NotStarted => p.weak_text,
                                ExStatus::Learning => p.near,
                                ExStatus::Due => p.accent,
                                ExStatus::Mastered => p.correct,
                                ExStatus::Stale => p.wrong,
                                ExStatus::Locked => p.weak_text,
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A workspace fixture file.
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../courses")
            .join(name)
    }

    /// A fresh temp directory (unique per call).
    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("learn_courses_{tag}_{}", uuid::Uuid::new_v4()));
        learn_core::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn suggest_name_finds_a_free_stem() {
        let dir = temp_dir("suggest");
        learn_core::fs::write(dir.join("course.toml"), "").unwrap();
        learn_core::fs::write(dir.join("course-2.toml"), "").unwrap();
        assert_eq!(suggest_name(&dir, "course.toml"), "course-3.toml");
        learn_core::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_new_name_rejects_empty_separator_and_taken() {
        let dir = temp_dir("validate");
        learn_core::fs::write(dir.join("taken.toml"), "").unwrap();
        assert_eq!(validate_new_name(&dir, "   "), Err(NameIssue::Empty));
        assert_eq!(
            validate_new_name(&dir, "a/b.toml"),
            Err(NameIssue::Separator)
        );
        assert_eq!(
            validate_new_name(&dir, "a\\b.toml"),
            Err(NameIssue::Separator)
        );
        assert_eq!(validate_new_name(&dir, "taken.toml"), Err(NameIssue::Taken));
        assert_eq!(validate_new_name(&dir, "free.toml"), Ok(()));
        learn_core::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn final_name_appends_the_extension() {
        assert_eq!(final_name("course"), "course.toml");
        assert_eq!(final_name("course.toml"), "course.toml");
        assert_eq!(final_name("  spaced  "), "spaced.toml");
    }

    /// Plain copy-in: an external file lands in the courses dir and is
    /// loaded + selected.
    #[test]
    fn process_picked_copies_an_external_file_in() {
        let dir = temp_dir("add");
        let db = temp_dir("add-db").join("learn.db");
        let mut app = LearnApp::new(Vec::new(), db.clone(), dir.clone());
        let external = temp_dir("add-src").join("english.toml");
        learn_core::fs::copy(fixture("english.toml"), &external).unwrap();

        app.process_picked(&external).unwrap();

        assert_eq!(app.courses.len(), 1);
        assert_eq!(app.courses[0].meta.id, "english");
        assert_eq!(app.courses[0].source, Some(dir.join("english.toml")));
        assert_eq!(app.selected, [true]);
        assert!(app.banner.is_some(), "success banner");
        assert!(
            learn_core::fs::exists(&dir.join("english.toml")),
            "the copy landed"
        );

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Name conflict (different id) → the rename dialog opens with a free
    /// suggestion.
    #[test]
    fn process_picked_opens_the_rename_dialog_on_name_conflict() {
        let dir = temp_dir("conflict");
        learn_core::fs::copy(fixture("math.toml"), dir.join("math.toml")).unwrap();
        let math = loader::load_file(&dir.join("math.toml")).unwrap();
        let db = temp_dir("conflict-db").join("learn.db");
        let mut app = LearnApp::new(vec![math], db.clone(), dir.clone());

        // An external file *named* math.toml but with the english id.
        let external = temp_dir("conflict-src").join("math.toml");
        learn_core::fs::copy(fixture("english.toml"), &external).unwrap();

        app.process_picked(&external).unwrap();

        let dialog = app.rename_dialog.expect("rename dialog");
        assert_eq!(dialog.target, "math-2.toml");
        assert!(app.courses.len() == 1, "nothing added yet");

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Id conflict → the merge dialog opens; merging writes the merged
    /// course back to the base file and reloads it in place.
    #[test]
    fn merge_flow_writes_the_merged_course_back() {
        let dir = temp_dir("merge");
        let base_src = dir.join("math.toml");
        learn_core::fs::copy(fixture("math.toml"), &base_src).unwrap();
        let base = loader::load_file(&base_src).unwrap();
        let db = temp_dir("merge-db").join("learn.db");
        let mut app = LearnApp::new(vec![base], db.clone(), dir.clone());

        // Incoming: the english file re-id'd as `math`, sharing math-001.
        let mut incoming = loader::load_file(&fixture("english.toml")).unwrap();
        incoming.meta.id = "math".into();
        incoming.exercises[0].id = "math-001".into();
        let external = temp_dir("merge-src").join("incoming.toml");
        learn_core::fs::copy(fixture("english.toml"), &external).unwrap();

        let dialog = MergeDialog {
            picked: external.clone(),
            course: incoming,
            target_id: "math".into(),
            strategies: HashMap::from([("math-001".to_string(), MergeStrategy::Rename)]),
            error: None,
        };
        app.apply_merge(&dialog).unwrap();

        let merged = loader::load_file(&base_src).unwrap();
        // math (6) + english (7) — the collision renamed to math-001-2.
        assert_eq!(merged.exercises.len(), 13);
        assert!(merged.exercise("math-001-2").is_some());
        assert_eq!(
            merged.exercise("math-001").unwrap().difficulty,
            loader::load_file(&fixture("math.toml"))
                .unwrap()
                .exercise("math-001")
                .unwrap()
                .difficulty,
            "Rename keeps the base exercise"
        );
        // The picked file lived outside the dir ⇒ it survives.
        assert!(learn_core::fs::exists(&external));
        // The app's in-memory course was replaced in place.
        assert_eq!(app.courses.len(), 1);
        assert_eq!(app.courses[0].exercises.len(), 13);

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Multi-select: several picked files all land in the courses dir,
    /// inserted in `load_dir` order (sorted by file name) regardless of
    /// the pick order.
    #[test]
    fn add_queue_adds_several_files_at_once() {
        let dir = temp_dir("queue");
        let db = temp_dir("queue-db").join("learn.db");
        let mut app = LearnApp::new(Vec::new(), db.clone(), dir.clone());
        let src = temp_dir("queue-src");
        let math = src.join("math.toml");
        let english = src.join("english.toml");
        learn_core::fs::copy(fixture("math.toml"), &math).unwrap();
        learn_core::fs::copy(fixture("english.toml"), &english).unwrap();

        // Queue in the *reverse* file-name order on purpose.
        app.add_queue.extend([math, english]);
        app.process_queue();

        let ids: Vec<&str> = app.courses.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["english", "math"], "inserted in load_dir order");
        assert!(learn_core::fs::exists(&dir.join("english.toml")));
        assert!(learn_core::fs::exists(&dir.join("math.toml")));
        assert_eq!(app.selected, [true, true]);
        assert!(app.add_queue.is_empty());

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// A conflict dialog pauses the queue; resolving it resumes with the
    /// next picked file.
    #[test]
    fn add_queue_pauses_on_conflict_and_resumes() {
        let dir = temp_dir("queue2");
        learn_core::fs::copy(fixture("math.toml"), dir.join("math.toml")).unwrap();
        let math = loader::load_file(&dir.join("math.toml")).unwrap();
        let db = temp_dir("queue2-db").join("learn.db");
        let mut app = LearnApp::new(vec![math], db.clone(), dir.clone());
        let src = temp_dir("queue2-src");
        // File 1: named like the loaded course's file (rename dialog).
        let a = src.join("math.toml");
        learn_core::fs::copy(fixture("english.toml"), &a).unwrap();
        // File 2: plain copy-in — waits behind file 1's dialog.
        let b = src.join("logic.toml");
        learn_core::fs::copy(fixture("logic.toml"), &b).unwrap();
        app.add_queue.extend([a.clone(), b.clone()]);
        app.process_queue();

        assert!(app.rename_dialog.is_some(), "file 1 opens the dialog");
        assert_eq!(app.add_queue.len(), 1, "file 2 waits");
        assert_eq!(app.courses.len(), 1);

        // Resolve file 1 the way the dialog's Add button does …
        let d = app.rename_dialog.take().expect("dialog");
        let name = final_name(&d.target);
        app.copy_and_add(&d.picked, &name).unwrap();
        // … then the queue resumes with file 2.
        app.process_queue();

        let ids: Vec<&str> = app.courses.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["logic", "english", "math"], "sorted by file name");
        assert!(app.add_queue.is_empty());

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }

    /// Remove flow: file + records go, the course leaves the list.
    #[test]
    fn remove_flow_deletes_file_and_records() {
        let dir = temp_dir("remove");
        learn_core::fs::copy(fixture("math.toml"), dir.join("math.toml")).unwrap();
        let math = loader::load_file(&dir.join("math.toml")).unwrap();
        let db = temp_dir("remove-db").join("learn.db");
        let mut app = LearnApp::new(vec![math], db.clone(), dir.clone());

        // A course_meta row for the course (the FK target of srs_state).
        let meta = app.courses[0].meta.clone();
        app.with_conn(move |conn| Ok(SqliteCourseMeta::new(conn).upsert(&meta, "hash")?))
            .unwrap();

        let dialog = RemoveDialog {
            course_id: "math".into(),
            remove_records: true,
        };
        app.remove_course(&dialog).unwrap();

        assert!(app.courses.is_empty());
        assert!(
            !learn_core::fs::exists(&dir.join("math.toml")),
            "the file went"
        );
        assert!(
            app.with_conn(|conn| Ok(SqliteCourseMeta::new(conn).get("math")?))
                .unwrap()
                .is_none()
        );

        learn_core::fs::remove_dir_all(&dir).ok();
        learn_core::fs::remove_file(&db).ok();
    }
}
