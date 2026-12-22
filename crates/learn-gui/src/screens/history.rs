//! History screen (M6c item 2): the recorded sessions, mirroring
//! `learn sessions` — plus delete / delete-with-attempts from the GUI.

use eframe::egui;

use learn_core::analytics::SessionRow;
use learn_core::model::progress::{format_duration, format_pct};
use learn_core::storage::{
    AttemptRepository as _, SessionRepository as _, SqliteAttempts, SqliteSessions,
};

use super::super::app::LearnApp;
use super::super::theme;
use super::super::widgets::{self, table_header};

impl LearnApp {
    /// Sessions with their attempt counts — one grouped query, no per-session
    /// fetches (same shape as `learn sessions`).
    fn load_history(&mut self) -> anyhow::Result<Vec<SessionRow>> {
        self.with_conn(|conn| {
            let counts = SqliteAttempts::new(conn).counts_by_session()?;
            let rows = SqliteSessions::new(conn)
                .all()?
                .into_iter()
                .map(|session| SessionRow::new(session, &counts))
                .collect();
            Ok(rows)
        })
    }

    pub(crate) fn history_screen(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        theme::title_ui(ui, "History");
        ui.add_space(2.0);
        ui.weak("Recorded study sessions — the same data learn sessions prints.");
        ui.add_space(10.0);

        let rows = match self.load_history() {
            Ok(rows) => rows,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        if rows.is_empty() {
            ui.weak("No sessions recorded yet — run a study session first.");
            return;
        }

        // `del` collects the row action; applied after the render so the
        // repository borrow doesn't overlap the table's.
        let mut del: Option<(String, bool)> = None;
        // The card border frames the table; the scroll area shrinks to the
        // rows and scrolls internally once they overflow the panel.
        Self::card(&p).show(ui, |ui| {
            widgets::table_padding(ui, |ui| Self::history_table(ui, &rows, &mut del));
        });

        if let Some((id, purge)) = del {
            let result = self.with_conn(|conn| {
                let repo = SqliteSessions::new(conn);
                if purge {
                    repo.delete_purge(&id)?;
                } else {
                    repo.delete(&id)?;
                }
                Ok(())
            });
            if let Err(e) = result {
                self.error = Some(format!("{e:#}"));
            } else {
                self.invalidate_gathered(); // sessions/attempts changed
            }
        }
    }

    /// The bordered sessions table: striped grid in a vertical scroll area
    /// that shrinks to the rows (scrolling internally once they overflow).
    ///
    /// - **Wide windows**: the last grid column absorbs the leftover width,
    ///   so the delete buttons right-align and the table spans the window.
    /// - **Narrow windows**: `.hscroll` lets the trailing columns be
    ///   scrolled to instead of clipping or overlapping.
    ///
    /// `del` collects the row action; the caller applies it after the
    /// render so the repository borrow doesn't overlap the table's.
    fn history_table(ui: &mut egui::Ui, rows: &[SessionRow], del: &mut Option<(String, bool)>) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .hscroll(true)
            .show(ui, |ui| {
                egui::Grid::new("sessions-table")
                    .num_columns(9) // 7 data columns + the button column + the leading row-edge spacer
                    .spacing(widgets::TABLE_SPACING)
                    // Zero minimum column width: the default (40pt) would
                    // swamp the spacer column and every narrow data column.
                    .min_col_width(0.0)
                    .striped(true)
                    .show(ui, |ui| {
                        table_header(
                            ui,
                            &[
                                "Started", "Duration", "Courses", "Attempts", "Correct",
                                "Accuracy", "Id", "",
                            ],
                        );

                        for row in rows {
                            let s = &row.session;
                            widgets::table_row_start(ui); // row-start inset (see widgets::table_row_start)
                            ui.label(s.started_at.format("%Y-%m-%d %H:%M").to_string());
                            let duration = s
                                .ended_at
                                .map(|end| format_duration((end - s.started_at).num_seconds()))
                                .unwrap_or_else(|| "open".to_string());
                            ui.label(duration);
                            // Long course lists would stretch the table past
                            // the panel (hiding Accuracy / Id / the buttons):
                            // show the first id + a "+N" overflow marker and
                            // move the full list to the hover text.
                            let full = s.course_ids.join(", ");
                            let shown = if s.course_ids.len() > 1 && full.len() > 32 {
                                format!("{} +{}", s.course_ids[0], s.course_ids.len() - 1)
                            } else {
                                full.clone()
                            };
                            let cell = ui.label(&shown);
                            if shown != full {
                                cell.on_hover_text(&full);
                            }
                            ui.label(row.attempts.to_string());
                            ui.label(row.correct.to_string());
                            ui.label(format_pct(row.accuracy()));
                            let short: String = s.id.chars().take(8).collect();
                            ui.weak(short);
                            ui.horizontal(|ui| {
                                // Right-aligned inside the (stretched) last
                                // column: broom first ⇒ rightmost, then
                                // trash to its left. The leading edge spacer
                                // keeps both buttons clear of the stripe's
                                // right edge.
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        widgets::table_row_end(ui);
                                        if ui
                                            .small_button(egui_phosphor::regular::BROOM)
                                            .on_hover_text("Delete session and its attempts")
                                            .clicked()
                                        {
                                            *del = Some((s.id.clone(), true));
                                        }
                                        if ui
                                            .small_button(egui_phosphor::regular::TRASH)
                                            .on_hover_text(
                                                "Delete session — attempts stay in the stats",
                                            )
                                            .clicked()
                                        {
                                            *del = Some((s.id.clone(), false));
                                        }
                                    },
                                );
                            });
                            ui.end_row();
                        }
                    });
            });
    }
}
