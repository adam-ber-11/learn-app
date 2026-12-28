//! Settings screen (M6c items 4–5): the FSRS knobs (persisted in `prefs`,
//! shared with the CLI), backup export/import — a database-only copy, a
//! full-backup zip (database + course files + manifest) or the JSON
//! snapshot — and the schedule reset.

use std::path::{Path, PathBuf};

use chrono::Utc;
use eframe::egui;
use egui::{RichText, vec2};

use learn_core::engine::session::{PREF_DAILY_NEW, PREF_DESIRED_RETENTION, PREF_MASTERY_STREAK};
use learn_core::storage::{
    PrefsRepository as _, SqlitePrefs, SqliteSrs, SrsRepository as _,
    backup::{restore_bundle, restore_database, write_bundle, write_database_copy},
    export::{gather, write_json},
    import::{import_snapshot, read_json},
};

use super::super::app::{CycleFeedback, LearnApp, PickSubmit};
use super::super::dialogs;
use super::super::theme;
use super::super::widgets;

/// What a Settings export button writes — the three share the
/// path-or-download plumbing in [`LearnApp::apply_export`].
enum ExportKind {
    Db,
    Snapshot,
    Zip,
}

impl LearnApp {
    pub(crate) fn settings_screen(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        self.ensure_settings_loaded();

        theme::title_ui(ui, "Settings");
        ui.add_space(8.0);

        let mut save = false;
        let mut save_flow = false;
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
                    // [`knob_row`] rows: the label sits in its fixed left
                    // column beside the knobs while the row is wide; below
                    // the threshold the entry boxes keep the knob at the end
                    // of the label's line ([`KnobNarrow::EndOfLine`]).
                    knob_row(
                        ui,
                        "New exercises per session",
                        Some("daily_new"),
                        KnobNarrow::EndOfLine,
                        |ui| {
                            // Explicit scope id: the banner above consumes
                            // auto ids, and its removal would otherwise
                            // shift this widget's auto id mid-edit and
                            // drop focus.
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .scope_id(egui::Id::unique("settings_daily_new")),
                                |ui| {
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut self.daily_new).range(1..=50),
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
                        },
                    );
                    knob_row(
                        ui,
                        "Mastery streak",
                        Some("consecutive correct answers mark an exercise mastered"),
                        KnobNarrow::EndOfLine,
                        |ui| {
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
                        },
                    );
                    knob_row(
                        ui,
                        "Desired retention",
                        Some("target recall probability — higher means more frequent reviews"),
                        KnobNarrow::EndOfLine,
                        |ui| {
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
                        },
                    );
                    ui.add_space(10.0);
                    if widgets::primary_button(ui, &p, "Save settings", vec2(150.0, 32.0), true) {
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
                    // The radio groups stay wrapped inside their row, so
                    // narrow windows fold the options onto more lines —
                    // and [`knob_row`] stacks the label above them there
                    // ([`KnobNarrow::Stacked`]) instead of squeezing the
                    // group into a sliver or stair-stepping it.
                    knob_row(ui, "Feedback on correct answers", None, KnobNarrow::Stacked, |ui| {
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
                    ui.weak("Skip — go straight to the next exercise; a toast shows the verdict and the next review date. “Skip without explanation” keeps the feedback card when the exercise carries an explanation.");
                    ui.add_space(8.0);
                    knob_row(ui, "Submit single-choice on pick", None, KnobNarrow::Stacked, |ui| {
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
                        // The buttons open file dialogs and apply the result
                        // in place: native resolves synchronously; on wasm
                        // the save resolves immediately and the written bytes
                        // render a download link (see `dialogs` /
                        // `apply_export`). The last used path seeds the
                        // dialog's start directory and file name.
                        if ui
                            .button(format!(
                                "{} Export database…",
                                egui_phosphor::regular::DATABASE
                            ))
                            .on_hover_text("Save a copy of the database (.db) — progress, history and settings")
                            .clicked()
                        {
                            let (dir, name) = self.dialog_defaults("db");
                            if let dialogs::Outcome::Ready(Some(target)) =
                                dialogs::save_file(dir.as_deref(), &name, "Database", &["db"])
                            {
                                self.apply_export(ExportKind::Db, target);
                            }
                        }
                        ui.add_space(6.0);
                        if ui
                            .button(format!(
                                "{} Export snapshot…",
                                egui_phosphor::regular::FILE_CODE
                            ))
                            .on_hover_text("Save a JSON snapshot of progress — learn export / learn stats --json read the same format")
                            .clicked()
                        {
                            let (dir, name) = self.dialog_defaults("json");
                            if let dialogs::Outcome::Ready(Some(target)) = dialogs::save_file(
                                dir.as_deref(),
                                &name,
                                "JSON",
                                &["json"],
                            ) {
                                self.apply_export(ExportKind::Snapshot, target);
                            }
                        }
                        ui.add_space(6.0);
                        if ui
                            .button(format!(
                                "{} Export everything…",
                                egui_phosphor::regular::ARCHIVE
                            ))
                            .on_hover_text("Save a zip with the database, every course file and a manifest")
                            .clicked()
                        {
                            let (dir, name) = self.dialog_defaults("zip");
                            if let dialogs::Outcome::Ready(Some(target)) =
                                dialogs::save_file(dir.as_deref(), &name, "Zip archive", &["zip"])
                            {
                                self.apply_export(ExportKind::Zip, target);
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(format!("{} Import…", egui_phosphor::regular::DOWNLOAD_SIMPLE))
                            .on_hover_text("Restore a database (.db) or full-backup (.zip) export — or merge a JSON snapshot")
                            .clicked()
                        {
                            let (dir, _) = self.dialog_defaults("");
                            let scratch = self.scratch_dir();
                            match dialogs::pick_file(dir.as_deref(), &scratch) {
                                dialogs::Outcome::Ready(Some(path)) => self.apply_import(path),
                                dialogs::Outcome::Ready(None) => {}
                                dialogs::Outcome::Pending(rx) => self.pending_import = Some(rx),
                            }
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
                        // Web build only: the database and the uploaded
                        // course files live in browser storage — offer a
                        // way back to a clean slate.
                        #[cfg(target_arch = "wasm32")]
                        {
                            ui.add_space(6.0);
                            if self.confirm_web_reset {
                                if ui
                                    .button(format!(
                                        "{} Clear data & reload",
                                        egui_phosphor::regular::TRASH
                                    ))
                                    .clicked()
                                    && let Some(reset) = &self.web_data_reset
                                {
                                    reset();
                                }
                                if ui.button("Cancel").clicked() {
                                    self.confirm_web_reset = false;
                                }
                                ui.weak("Removes the stored database and the uploaded course files.");
                            } else if ui.button("Reset web data…").clicked() {
                                self.confirm_web_reset = true;
                            }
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

/// Where a narrow row's controls sit relative to their label.
///
/// [`KnobNarrow::Stacked`] puts the label on its own line **above** the
/// controls (radio groups: several options flow and wrap beneath it);
/// [`KnobNarrow::EndOfLine`] keeps the controls at the **end of the
/// label's line**, right-aligned (single-value entry boxes: one value
/// never wraps, and the label wraps beside it). The hint text drops to
/// its own full-width line below either way.
#[derive(Clone, Copy)]
enum KnobNarrow {
    Stacked,
    EndOfLine,
}

/// One settings row: the label in its fixed left column with the controls
/// beside it while the row is wide enough for both; below the threshold
/// [`narrow`](KnobNarrow) decides where the controls go (the label keeps
/// its own line either way) and the hint text drops to its own full-width
/// line. On a phone the side-by-side layout squeezed the hint text into
/// a one-word column and left the knobs floating in a sea of whitespace —
/// both narrow layouts read like a native settings list instead.
fn knob_row(
    ui: &mut egui::Ui,
    label: &str,
    hint: Option<&str>,
    narrow: KnobNarrow,
    controls: impl FnOnce(&mut egui::Ui),
) {
    const SIDE_BY_SIDE_MIN: f32 = 560.0;
    // The wrapped control group's natural width (the widest radio label),
    // reserved so the label wraps instead of sliding under the controls.
    const CONTROL_RESERVE: f32 = 170.0;
    if ui.available_width() < SIDE_BY_SIDE_MIN {
        ui.add_space(4.0);
        match narrow {
            KnobNarrow::Stacked => {
                ui.add(egui::Label::new(RichText::new(label)).wrap());
                ui.horizontal_wrapped(controls);
            }
            KnobNarrow::EndOfLine => {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width((ui.available_width() - CONTROL_RESERVE).max(120.0));
                        ui.add(egui::Label::new(RichText::new(label)).wrap());
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                        controls(ui);
                    });
                });
            }
        }
        if let Some(hint) = hint {
            ui.weak(hint);
        }
        ui.add_space(6.0);
    } else {
        ui.horizontal(|ui| {
            knob_label(ui, label);
            ui.horizontal_wrapped(|ui| {
                controls(ui);
                if let Some(hint) = hint {
                    ui.weak(hint);
                }
            });
        });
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
        ui.add_sized(
            vec2(width, 0.0),
            egui::Label::new(RichText::new(text)).wrap(),
        );
        ui.add_space(bot);
    });
}

impl LearnApp {
    /// The prefs key holding the file dialogs' start directory — the
    /// folder the user last resolved a dialog in (persisted per database,
    /// like the theme preference).
    const LAST_DIALOG_DIR_KEY: &'static str = "last_dialog_dir";

    /// The start directory for every file dialog: the persisted last-used
    /// folder when it still exists, else the **home** directory (never the
    /// app-data directory — the dialogs used to open in the data storage,
    /// which is where the database happens to live, not where courses do).
    pub(crate) fn dialog_dir(&self) -> PathBuf {
        // Best-effort read on a throwaway connection — the same shape as
        // `load_theme_pref`; a broken database simply falls back to home.
        let saved = learn_core::storage::open(&self.db_path)
            .ok()
            .and_then(|conn| {
                SqlitePrefs::new(&conn)
                    .get(Self::LAST_DIALOG_DIR_KEY)
                    .ok()
                    .flatten()
            })
            .map(PathBuf::from)
            .filter(|p| p.is_dir());
        saved.unwrap_or_else(learn_core::config::home_dir)
    }

    /// Remember the folder a resolved dialog handed back — the picked /
    /// saved file's directory, when it exists on disk (a wasm scratch path
    /// passes through harmlessly; the browser ignores start directories).
    /// Persisted per database for the next launch. Best-effort: a broken
    /// database just skips the save.
    pub(crate) fn remember_dialog_dir(&mut self, file: &Path) {
        let Some(dir) = file.parent().filter(|p| p.is_dir()) else {
            return;
        };
        let value = dir.to_string_lossy().into_owned();
        let _: Result<(), _> = self.with_conn(move |conn| {
            Ok(SqlitePrefs::new(conn).set(LearnApp::LAST_DIALOG_DIR_KEY, &value)?)
        });
    }

    /// Start directory + file name for the settings dialogs: the remembered
    /// dialog folder ([`LearnApp::dialog_dir`]) seeds the directory; the
    /// file name is the last used one when it carries `ext`, else the
    /// database's stem (`<db-stem>.<ext>`). `ext` may be empty for pick-only
    /// dialogs (only the directory is used then).
    pub(crate) fn dialog_defaults(&self, ext: &str) -> (Option<PathBuf>, String) {
        let dir = Some(self.dialog_dir());
        let last = PathBuf::from(self.snapshot_path.trim());
        let name = last
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .filter(|n| {
                ext.is_empty() || Path::new(n.as_str()).extension().is_some_and(|e| e == ext)
            })
            .unwrap_or_else(|| {
                self.db_path
                    .file_stem()
                    .map(|s| format!("{}.{}", s.to_string_lossy(), ext))
                    .unwrap_or_else(|| format!("learn.{ext}"))
            });
        (dir, name)
    }

    /// Apply a pressed export button: write the bytes to the dialog's
    /// target — the chosen path on native, or (wasm) a scratch file whose
    /// bytes are then handed to rfd's writable handle, which renders the
    /// browser's download link.
    fn apply_export(&mut self, kind: ExportKind, target: dialogs::SaveTarget) {
        let dest = match target.path() {
            Some(p) => p.to_path_buf(),
            // Wasm: the handle only carries a file name — the bytes land
            // in the scratch dir first, and the download reads them back.
            None => self.scratch_dir().join(target.file_name()),
        };
        // The save dialog's folder is the next dialog's start folder.
        self.remember_dialog_dir(&dest);
        let path_display = dest.display().to_string();
        let result = match kind {
            ExportKind::Db => write_database_copy(&self.db_path, &dest)
                .map(|()| format!("Exported database to `{path_display}`.")),
            ExportKind::Snapshot => {
                let dest = dest.clone();
                let courses = self.courses.clone();
                self.with_conn(move |conn| {
                    let gathered = gather(conn, &courses, Utc::now())?;
                    write_json(&gathered.snapshot, &dest)?;
                    Ok::<_, anyhow::Error>(())
                })
                .map(|()| format!("Exported snapshot to `{path_display}`."))
            }
            ExportKind::Zip => write_bundle(&dest, &self.db_path, &self.courses_dir, Utc::now())
                .map(|report| {
                    format!(
                        "Exported database + {} course file(s) to `{path_display}`.",
                        report.courses.len()
                    )
                }),
        };
        match result {
            Ok(message) => {
                self.snapshot_path = path_display;
                self.set_message(true, message);
                // Wasm: push the written bytes to the download handle —
                // rfd shows its "click here to download" link (the handle
                // resolves once the link is clicked or dismissed).
                #[cfg(target_arch = "wasm32")]
                if let Some(handle) = target.handle().cloned() {
                    match learn_core::fs::read(&dest) {
                        Ok(bytes) => {
                            wasm_bindgen_futures::spawn_local(async move {
                                let _ = handle.write(&bytes).await;
                            });
                        }
                        Err(e) => self.set_message(false, format!("Export failed: {e:#}")),
                    }
                }
            }
            Err(e) => self.set_message(false, format!("Export failed: {e:#}")),
        }
    }

    /// Apply a pressed import (Settings → Data): dispatch on the file's
    /// extension — `.db` / `.zip` restore (the app re-reads everything
    /// from disk), a JSON snapshot merges. On wasm the dialogs layer has
    /// already materialized the picked blob at `path`. Also called from
    /// the `ui()` drain when the wasm import dialog resolves.
    pub(crate) fn apply_import(&mut self, path: PathBuf) {
        // The import dialog's folder is the next dialog's start folder.
        self.remember_dialog_dir(&path);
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
                            Err(e) => self.set_message(false, format!("Import failed: {e:#}")),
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
                            Ok(()) => self.set_message(
                                true,
                                format!("Restored database from `{path_display}`."),
                            ),
                            Err(e) => self.set_message(false, format!("Import failed: {e:#}")),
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
                        let excluded = if report.excluded > 0 {
                            format!(", {} exclusion(s)", report.excluded)
                        } else {
                            String::new()
                        };
                        self.set_message(
                            true,
                            format!(
                                "Imported {} course(s), {} schedule row(s), \
                                 {} lesson read(s){excluded} (merged).",
                                report.courses, report.srs, report.lessons
                            ),
                        );
                    }
                    Err(e) => self.set_message(false, format!("Import failed: {e:#}")),
                }
            }
        }
    }
}
