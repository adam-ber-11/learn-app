//! The add/remove-course dialogs: the filename-conflict rename dialog,
//! the course-id-conflict merge preview and the remove confirmation. The
//! file operations they resolve into live in [`super::flow`]; the
//! queue/flow state machine that opens them lives there too.

use std::collections::HashMap;
use std::path::PathBuf;

use eframe::egui;
use egui::{RichText, vec2};

use learn_core::merge::{self, MergeStrategy};
use learn_core::model::course::Course;

use super::flow::{NameIssue, final_name, validate_new_name};
use crate::app::LearnApp;
use crate::theme;
use crate::widgets;

// ---------------------------------------------------------------------------
// dialog state (held on `LearnApp`; the screens construct them)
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

/// The shared modal scaffold: a non-collapsible, non-resizable window
/// centred on screen. The three course-file dialogs differ only in their
/// bodies.
///
/// On a phone the desired width/height can exceed the viewport — the
/// window then clamps to it (instead of spilling off both edges) and the
/// body receives the same budget to clamp its own fixed widths (entry
/// boxes, `set_width`) and heights (the merge list) to.
fn dialog_window(
    ctx: &egui::Context,
    title: &str,
    w: f32,
    h: f32,
    body: impl FnOnce(&mut egui::Ui, f32, f32),
) {
    let screen = ctx.viewport_rect();
    let max_w = (screen.width() - 16.0).max(200.0);
    let max_h = (screen.height() - 16.0).max(160.0);
    let w = w.min(max_w);
    let pos = egui::pos2(
        (screen.center().x - w / 2.0).max(8.0),
        (screen.center().y - h / 2.0).max(8.0),
    );
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .default_pos(pos)
        .show(ctx, |ui| body(ui, max_w, max_h));
}

impl LearnApp {
    pub(crate) fn render_rename_dialog(&mut self, ctx: &egui::Context) {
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

        dialog_window(
            ctx,
            "File name already taken",
            260.0,
            170.0,
            |ui: &mut egui::Ui, max_w: f32, _max_h: f32| {
                ui.set_width(500.0f32.min(max_w));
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
                        .desired_width((max_w - 40.0).clamp(160.0, 360.0)),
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
                        add = widgets::primary_button(
                            ui,
                            &p,
                            "Add",
                            vec2(100.0, 28.0),
                            issue.is_none(),
                        );
                    });
                });
            },
        );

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

    pub(crate) fn render_merge_dialog(&mut self, ctx: &egui::Context) {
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

        dialog_window(
            ctx,
            "Merge courses",
            310.0,
            210.0,
            |ui: &mut egui::Ui, max_w: f32, max_h: f32| {
                ui.set_width(600.0f32.min(max_w));
                ui.add(
                    egui::Label::new(theme::message_with_code(
                        &format!(
                            "Course id `{}` is already used by “{base_title}” — two files \
                             may not share an id. Replace that course with the picked \
                             file, or merge the exercises:",
                            d.target_id
                        ),
                        &p,
                        ui.style(),
                        ui.text_valign(),
                    ))
                    .wrap(),
                );
                ui.add_space(8.0);
                if conflicts.is_empty() {
                    ui.weak(format!(
                        "No colliding ids — the merge would add {added} exercise(s)/lesson(s)."
                    ));
                } else {
                    // Wrapped like the rows below: a non-wrapping row here
                    // would inflate the scroll content's width on a phone and
                    // push the per-collision radios' wrap point past the
                    // viewport (clipping them at the screen edge).
                    ui.horizontal_wrapped(|ui| {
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
                            if ui.small_button(label).on_hover_text(hint).clicked() {
                                for (id, _) in &conflicts {
                                    d.strategies.insert(id.clone(), strategy);
                                }
                            }
                        }
                    });
                    ui.add_space(4.0);
                    // The list yields height to the dialog's fixed chrome on
                    // short (landscape-phone) viewports instead of spilling
                    // past the window edge.
                    egui::ScrollArea::vertical()
                        .max_height((max_h - 260.0).clamp(80.0, 220.0))
                        .show(ui, |ui| {
                            // Keep the rows clear of the floating vertical
                            // scrollbar at the area's right edge.
                            ui.set_width((ui.available_width() - 14.0).max(80.0));
                            for (id, kind) in &conflicts {
                                // Wrapped: a phone-width dialog folds the
                                // per-collision radios onto more lines.
                                ui.horizontal_wrapped(|ui| {
                                    ui.monospace(id);
                                    ui.weak(format!("({kind})"));
                                    ui.add_space(10.0);
                                    let mut cur = d.strategies.get(id).copied().unwrap_or_default();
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
                    ui.add(egui::Label::new(RichText::new(err).color(p.wrong)).wrap());
                }
                ui.add_space(10.0);
                // The two whole-course paths, separated: *Replace* (the
                // escape hatch — skip merging entirely) on the left, the
                // merge decision on the right, matching the native
                // picker's [primary][cancel] placement.
                ui.horizontal(|ui| {
                    if ui
                        .button("Replace")
                        .on_hover_text(
                            "Replace the existing course with the picked file (no merge)",
                        )
                        .clicked()
                    {
                        do_replace = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        do_merge =
                            widgets::primary_button(ui, &p, "Merge", vec2(110.0, 28.0), true);
                    });
                });
            },
        );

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

    pub(crate) fn render_remove_dialog(&mut self, ctx: &egui::Context) {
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

        dialog_window(
            ctx,
            "Remove course",
            250.0,
            160.0,
            |ui: &mut egui::Ui, max_w: f32, _max_h: f32| {
                ui.set_width(480.0f32.min(max_w));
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
                        do_remove =
                            widgets::primary_button(ui, &p, "Remove", vec2(110.0, 28.0), true);
                    });
                });
            },
        );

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
