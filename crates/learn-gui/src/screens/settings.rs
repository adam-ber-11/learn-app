//! Settings screen (M6c items 4–5): the FSRS knobs (persisted in `prefs`,
//! shared with the CLI), backup export/import — a database-only copy, a
//! full-backup zip (database + course files + manifest) or the JSON
//! snapshot — and the schedule reset.

use std::path::{Path, PathBuf};

use chrono::Utc;
use eframe::egui;
use egui::{RichText, vec2};

use learn_core::engine::session::{
    PREF_DAILY_NEW, PREF_DESIRED_RETENTION, PREF_MASTERY_STREAK,
};
use learn_core::storage::{
    PrefsRepository as _, SqlitePrefs, SqliteSrs, SrsRepository as _,
    backup::{restore_bundle, restore_database, write_bundle, write_database_copy},
    export::{gather, write_json},
    import::{import_snapshot, read_json},
};

use super::super::app::{CycleFeedback, LearnApp, PickSubmit};
use super::super::theme;

impl LearnApp {
    pub(crate) fn settings_screen(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        self.ensure_settings_loaded();

        theme::title_ui(ui, "Settings");
        ui.add_space(8.0);

        let mut save = false;
        let mut save_flow = false;
        let mut export_db_path: Option<PathBuf> = None;
        let mut export_snapshot_path: Option<PathBuf> = None;
        let mut export_zip_path: Option<PathBuf> = None;
        let mut import_path: Option<PathBuf> = None;
        let mut do_reset = false;
        let mut cancel_reset = false;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // ---- scheduling
                LearnApp::card(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                    ui.label(RichText::new("Scheduling").strong().color(p.text).size(15.0));
                    ui.weak("FSRS knobs — persisted per database; the CLI and the next session you start use them.");
                    ui.add_space(10.0);
                    // Plain `horizontal` rows + a wrapped knob group: see the
                    // Session flow card — a wrapping label in a wrapped row
                    // paints off the row's centreline, so the knob and the
                    // label never share a baseline.
                    ui.horizontal(|ui| {
                        knob_label(ui, "New exercises per session");
                        ui.horizontal_wrapped(|ui| {
                            // Explicit scope id: the banner above consumes
                            // auto ids, and its removal would otherwise shift
                            // this widget's auto id mid-edit and drop focus.
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .scope_id(egui::Id::unique("settings_daily_new")),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut self.daily_new)
                                                .range(1..=50),
                                        )
                                        .changed()
                                    {
                                        // Edits make the settings unsaved ⇒
                                        // the banner ("Saved — …") is stale;
                                        // drop it.
                                        self.dismiss_message();
                                    }
                                },
                            );
                            ui.weak("daily_new");
                        });
                    });
                    ui.horizontal(|ui| {
                        knob_label(ui, "Mastery streak");
                        ui.horizontal_wrapped(|ui| {
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .scope_id(egui::Id::unique("settings_streak")),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut self.mastery_streak)
                                                .range(1..=10),
                                        )
                                        .changed()
                                    {
                                        self.dismiss_message();
                                    }
                                },
                            );
                            ui.weak("consecutive correct answers mark an exercise mastered");
                        });
                    });
                    ui.horizontal(|ui| {
                        knob_label(ui, "Desired retention");
                        ui.horizontal_wrapped(|ui| {
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .scope_id(egui::Id::unique("settings_retention")),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut self.desired_retention)
                                                .range(0.70..=0.95)
                                                .speed(0.01)
                                                .fixed_decimals(2),
                                        )
                                        .changed()
                                    {
                                        self.dismiss_message();
                                    }
                                },
                            );
                            ui.weak("target recall probability — higher means more frequent reviews");
                        });
                    });
                    ui.add_space(10.0);
                    let resp = ui.add(Self::primary_button(&p, "Save settings"));
                    Self::paint_button_tint(ui, &resp);
                    if resp.clicked() {
                        save = true;
                    }
                });
                ui.add_space(8.0);

                // ---- session flow (the fast cycle)
                LearnApp::card(&p).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new("Session flow").strong().color(p.text).size(15.0));
                    ui.weak("How fast the exercise cycle runs — saved per change. Wrong and partial answers always get the full feedback screen.");
                    ui.add_space(10.0);
                    // Plain `horizontal` (not `…_wrapped`) for the row: a
                    // wrapping label in a wrapped row paints its galley off
                    // the row's centreline and the options float above it.
                    // The radio group stays wrapped inside, so narrow windows
                    // still fold the options onto more lines.
                    ui.horizontal(|ui| {
                        knob_label(ui, "Feedback on correct answers");
                        ui.horizontal_wrapped(|ui| {
                            for (mode, label) in [
                                (CycleFeedback::Skip, "Skip"),
                                (
                                    CycleFeedback::SkipWithoutExplanation,
                                    "Skip without explanation",
                                ),
                                (CycleFeedback::Show, "Always show"),
                            ] {
                                if ui
                                    .radio_value(&mut self.cycle_feedback, mode, label)
                                    .changed()
                                {
                                    save_flow = true;
                                }
                            }
                        });
                    });
                    ui.weak("Skip — go straight to the next exercise; a toast shows the verdict and the next review date. “Skip without explanation” keeps the feedback card when the exercise carries an explanation.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        knob_label(ui, "Submit single-choice on pick");
                        ui.horizontal_wrapped(|ui| {
                            for (mode, label) in [
                                (PickSubmit::ClicksAndKeys, "Click or key"),
                                (PickSubmit::KeysOnly, "Keys only"),
                                (PickSubmit::Off, "Off"),
                            ] {
                                if ui
                                    .radio_value(&mut self.cycle_pick_submit, mode, label)
                                    .changed()
                                {
                                    save_flow = true;
                                }
                            }
                        });
                    });
                    ui.weak("Multiple-choice and true/false submit the instant you pick — a click, a digit, or T/F. “Keys only” still requires the Submit button after a mouse pick.");
                    ui.add_space(8.0);
                    if ui
                        .checkbox(
                            &mut self.cycle_focus,
                            "Focus the answer field when an exercise appears",
                        )
                        .changed()
                    {
                        save_flow = true;
                    }
                });
                ui.add_space(8.0);

                // ---- data
                LearnApp::card(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                    ui.label(RichText::new("Data").strong().color(p.text).size(15.0));
                    ui.weak("Back up the database alone, a JSON snapshot of progress, or everything — database, course files and a manifest.");
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        // The buttons open native file dialogs; the chosen
                        // paths are applied after the render (below). The
                        // last used path seeds the dialog's start directory
                        // and file name.
                        let (dir, name) = self.dialog_defaults("db");
                        if ui
                            .button(format!(
                                "{} Export database…",
                                egui_phosphor::regular::DATABASE
                            ))
                            .on_hover_text("Save a copy of the database (.db) — progress, history and settings")
                            .clicked()
                        {
                            export_db_path = rfd::FileDialog::new()
                                .set_directory(dir.as_deref().unwrap_or(Path::new(".")))
                                .set_file_name(&name)
                                .add_filter("Database", &["db"])
                                .save_file();
                        }
                        ui.add_space(6.0);
                        let (dir, name) = self.dialog_defaults("json");
                        if ui
                            .button(format!(
                                "{} Export snapshot…",
                                egui_phosphor::regular::FILE_CODE
                            ))
                            .on_hover_text("Save a JSON snapshot of progress — learn export / learn stats --json read the same format")
                            .clicked()
                        {
                            export_snapshot_path = rfd::FileDialog::new()
                                .set_directory(dir.as_deref().unwrap_or(Path::new(".")))
                                .set_file_name(&name)
                                .add_filter("JSON", &["json"])
                                .save_file();
                        }
                        ui.add_space(6.0);
                        let (dir, name) = self.dialog_defaults("zip");
                        if ui
                            .button(format!(
                                "{} Export everything…",
                                egui_phosphor::regular::ARCHIVE
                            ))
                            .on_hover_text("Save a zip with the database, every course file and a manifest")
                            .clicked()
                        {
                            export_zip_path = rfd::FileDialog::new()
                                .set_directory(dir.as_deref().unwrap_or(Path::new(".")))
                                .set_file_name(&name)
                                .add_filter("Zip archive", &["zip"])
                                .save_file();
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let (dir, _) = self.dialog_defaults("");
                        if ui
                            .button(format!("{} Import…", egui_phosphor::regular::DOWNLOAD_SIMPLE))
                            .on_hover_text("Restore a database (.db) or full-backup (.zip) export — or merge a JSON snapshot")
                            .clicked()
                        {
                            import_path = rfd::FileDialog::new()
                                .set_directory(dir.as_deref().unwrap_or(Path::new(".")))
                                .add_filter("Learn exports", &["db", "zip", "json"])
                                .pick_file();
                        }
                        ui.add_space(6.0);
                        // Moves to the next line beside the button on
                        // narrow windows (wrapping row).
                        ui.add(
                            egui::Label::new(
                                RichText::new(".db / .zip import restores the database (a zip also restores course files); .json merges schedule rows only.")
                                    .weak(),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        if self.confirm_reset {
                            if ui
                                .button(format!("{} Reset schedules", egui_phosphor::regular::BROOM))
                                .clicked()
                            {
                                do_reset = true;
                            }
                            if ui.button("Cancel").clicked() {
                                cancel_reset = true;
                            }
                            ui.weak("srs_state rows go; the attempt log and session history stay.");
                        } else if ui.button("Reset progress…").clicked() {
                            self.confirm_reset = true;
                        }
                    });
                });
                ui.add_space(8.0);

                // ---- about
                LearnApp::card(&p).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                    ui.label(RichText::new("About").strong().color(p.text).size(15.0));
                    ui.add_space(4.0);
                    ui.weak(format!("database: {}", self.db_path.display()));
                    ui.weak(format!(
                        "{} course(s) loaded · learn-gui v{}",
                        self.courses.len(),
                        env!("CARGO_PKG_VERSION")
                    ));
                    if let Some(err) = self.math_cache.borrow().error() {
                        ui.weak(format!("math font unavailable — LaTeX renders verbatim: {err}"));
                    }
                });
            });

        // ---- apply the pressed buttons (after the render, so borrows end).
        if save {
            let (daily_new, mastery_streak, desired_retention) =
                (self.daily_new, self.mastery_streak, self.desired_retention);
            let result = self.with_conn(move |conn| {
                let prefs = SqlitePrefs::new(conn);
                prefs.set(PREF_DAILY_NEW, &daily_new.to_string())?;
                prefs.set(PREF_MASTERY_STREAK, &mastery_streak.to_string())?;
                prefs.set(PREF_DESIRED_RETENTION, &desired_retention.to_string())?;
                Ok(())
            });
            if let Err(e) = result {
                self.set_message(false, format!("{e:#}"));
            } else {
                // Keep a running session in sync too.
                if let Some(engine) = &mut self.engine {
                    let cfg = engine.config_mut();
                    cfg.daily_new = daily_new;
                    cfg.mastery_streak = mastery_streak;
                    cfg.desired_retention = desired_retention;
                }
                // The mastery streak feeds the snapshot's `mastered` counts.
                self.invalidate_gathered();
                self.set_message(true, "Saved — applies to the next session you start.");
            }
        }
        if save_flow {
            // Fast-cycle prefs save per change (like the theme switcher).
            if let Err(e) = self.persist_cycle_prefs() {
                self.set_message(false, format!("{e:#}"));
            }
        }
        if let Some(path) = export_db_path {
            let path_display = path.display().to_string();
            let result = write_database_copy(&self.db_path, &path);
            match result {
                Ok(()) => {
                    self.snapshot_path = path_display.clone();
                    self.set_message(true, format!("Exported database to `{path_display}`."));
                }
                Err(e) => self.set_message(false, format!("Export failed: {e:#}")),
            }
        }
        if let Some(path) = export_snapshot_path {
            let path_display = path.display().to_string();
            let courses = self.courses.clone();
            let result = self.with_conn(move |conn| {
                let gathered = gather(conn, &courses, Utc::now())?;
                write_json(&gathered.snapshot, &path)?;
                Ok::<_, anyhow::Error>(())
            });
            match result {
                Ok(()) => {
                    self.snapshot_path = path_display.clone();
                    self.set_message(true, format!("Exported snapshot to `{path_display}`."));
                }
                Err(e) => self.set_message(false, format!("Export failed: {e:#}")),
            }
        }
        if let Some(path) = export_zip_path {
            let path_display = path.display().to_string();
            let result = write_bundle(&path, &self.db_path, &self.courses_dir, Utc::now());
            match result {
                Ok(report) => {
                    self.snapshot_path = path_display.clone();
                    self.set_message(
                        true,
                        format!(
                            "Exported database + {} course file(s) to `{path_display}`.",
                            report.courses.len()
                        ),
                    );
                }
                Err(e) => self.set_message(false, format!("Export failed: {e:#}")),
            }
        }
        if let Some(path) = import_path {
            // Dispatch on the picked file: `.db` / `.zip` restore (the app
            // re-reads everything from disk), a JSON snapshot merges.
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_default();
            match ext.as_str() {
                "zip" => {
                    let path_display = path.display().to_string();
                    let result = restore_bundle(&path, &self.db_path, &self.courses_dir);
                    match result {
                        Ok(report) => {
                            self.snapshot_path = path_display.clone();
                            match self.reload_after_restore() {
                                Ok(()) => self.set_message(
                                    true,
                                    format!(
                                        "Restored database + {} course file(s) from `{path_display}`.",
                                        report.courses.len()
                                    ),
                                ),
                                Err(e) => {
                                    self.set_message(false, format!("Import failed: {e:#}"))
                                }
                            }
                        }
                        Err(e) => self.set_message(false, format!("Import failed: {e:#}")),
                    }
                }
                "db" => {
                    let path_display = path.display().to_string();
                    let result = restore_database(&path, &self.db_path);
                    match result {
                        Ok(()) => {
                            self.snapshot_path = path_display.clone();
                            match self.reload_after_restore() {
                                Ok(()) => {
                                    self.set_message(true, format!("Restored database from `{path_display}`."))
                                }
                                Err(e) => {
                                    self.set_message(false, format!("Import failed: {e:#}"))
                                }
                            }
                        }
                        Err(e) => self.set_message(false, format!("Import failed: {e:#}")),
                    }
                }
                _ => {
                    let result = self.with_conn(|conn| {
                        let snapshot = read_json(&path)?;
                        Ok(import_snapshot(conn, &snapshot)?)
                    });
                    match result {
                        Ok(report) => {
                            self.snapshot_path = path.display().to_string();
                            self.invalidate_gathered(); // merged srs/course/lesson rows
                            self.set_message(
                                true,
                                format!(
                                    "Imported {} course(s), {} schedule row(s), \
                                     {} lesson read(s) (merged).",
                                    report.courses, report.srs, report.lessons
                                ),
                            );
                        }
                        Err(e) => self.set_message(false, format!("Import failed: {e:#}")),
                    }
                }
            }
        }
        if do_reset {
            // Delete every schedule row, then prune the orphan lesson/read
            // rows the CLI's `learn reset` also prunes — one helper, both
            // paths. Attempt history and session records are kept.
            let all_courses = self.courses.clone();
            let result = self.with_conn(move |conn| {
                let n = SqliteSrs::new(conn).delete_all()?;
                let pruned = learn_core::storage::prune_orphans(&all_courses, conn)?;
                Ok((n, pruned))
            });
            self.confirm_reset = false;
            match result {
                Ok((n, pruned)) => {
                    self.invalidate_gathered(); // every schedule row went
                    let extra = if pruned.total() > 0 {
                        format!(" Pruned {} orphan row(s).", pruned.total())
                    } else {
                        String::new()
                    };
                    self.set_message(
                        true,
                        format!("Reset {n} schedule row(s) — attempt history kept.{extra}"),
                    );
                }
                Err(e) => self.set_message(false, format!("Reset failed: {e:#}")),
            }
        }
        if cancel_reset {
            self.confirm_reset = false;
        }
    }
}

/// A settings row's label, fixed-width so the knobs line up — clamped to
/// the row's width so narrow windows don't push the knob off-screen.
///
/// The leading space balances the radio/knob widgets' button padding:
/// their response rect is taller than the ink (padding above *and* below
/// the galley), and a bare label rect is galley-height, so without the
/// compensation the row's cross-axis centering leaves the label hanging
/// below the options' centreline.
fn knob_label(ui: &mut egui::Ui, text: &str) {
    let width = 220.0f32.min(ui.available_width());
    // Balance the row: (radio/knob rect − label galley) / 2 above *and*
    // below, so the label's centreline lands on the row's centreline.
    // The radio/knob widgets' response rect carries button padding the
    // bare label galley lacks, and their glyph metrics sit a few points
    // off the label's — measured (probe test) zero-centreline delta at
    // this top/bottom split.
    let (top, bot) = (12.5, 5.5);
    ui.vertical(|ui| {
        ui.add_space(top);
        ui.add_sized(vec2(width, 0.0), egui::Label::new(RichText::new(text)).wrap());
        ui.add_space(bot);
    });
}

impl LearnApp {
    /// Start directory + file name for the settings dialogs: the last used
    /// path's directory when it points somewhere real; the file name is the
    /// last used one when it carries `ext`, else the database's stem
    /// (`<db-stem>.<ext>`) in the current directory. `ext` may be empty for
    /// pick-only dialogs (only the directory is used then).
    pub(crate) fn dialog_defaults(&self, ext: &str) -> (Option<PathBuf>, String) {
        let last = PathBuf::from(self.snapshot_path.trim());
        let dir = last
            .parent()
            .filter(|p| !p.as_os_str().is_empty() && p.is_dir())
            .map(Path::to_path_buf);
        let name = last
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .filter(|n| {
                ext.is_empty()
                    || Path::new(n.as_str())
                        .extension()
                        .is_some_and(|e| e == ext)
            })
            .unwrap_or_else(|| {
                self.db_path
                    .file_stem()
                    .map(|s| format!("{}.{}", s.to_string_lossy(), ext))
                    .unwrap_or_else(|| format!("learn.{ext}"))
            });
        (dir, name)
    }
}
