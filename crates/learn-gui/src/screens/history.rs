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
use super::super::widgets;

/// Fixed width of the Id column (header *and* data cells). The grid seeds
/// each column's width for a row from the *previous* row's cell rects, so
/// a column whose header is narrower than its data (a tiny "Id" label vs
/// an 8-char uuid) collapses under the data on the first data row — the
/// action buttons used to paint over the id there. A sized id cell (both
/// rows) keeps the column honest; the label truncates as a safety net.
const ID_COL_W: f32 = 68.0;

/// The card frame's inner margins (14 pt per side) — the history card
/// is stretched to the window's remaining height (see
/// [`LearnApp::history_screen`]), so its inner content height is the
/// frame height minus this chrome.
const CARD_CHROME_H: f32 = 28.0;

/// Minimum width the table's content reserves before it scrolls sideways.
/// The Courses column truncates at 32 chars (+ "+N") and the id at 8, so
/// this is the columns' natural width plus the action cluster's: below
/// it the right-to-left button cluster (which needs ~110pt) would
/// overflow leftwards over the id column instead of scrolling into view.
const MIN_TABLE_WIDTH: f32 = 800.0;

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
        // The card border frames the table *and spans the window's
        // remaining height* (the 2026-12-28 field-report bonus): a short
        // session list must not strand dead page below the frame. The
        // table's scroll area still shrinks to the rows inside the
        // stretched card, and its horizontal scrollbar sits at the
        // card's bottom edge — on screen even on narrow windows.
        let card_h = ui.available_height();
        Self::card(&p).show(ui, |ui| {
            ui.set_height((card_h - CARD_CHROME_H).max(64.0));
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
    ///   scrolled to instead of clipping or overlapping; the content
    ///   reserves [`MIN_TABLE_WIDTH`] so the action cluster never
    ///   overflows leftwards over the id column.
    ///
    /// The enclosing card is stretched to the window height (see
    /// [`LearnApp::history_screen`]), so the scroll area's cap is the
    /// card's inner height: long lists scroll inside the stretched card
    /// and the horizontal scrollbar stays at its bottom edge.
    ///
    /// `del` collects the row action; the caller applies it after the
    /// render so the repository borrow doesn't overlap the table's.
    fn history_table(ui: &mut egui::Ui, rows: &[SessionRow], del: &mut Option<(String, bool)>) {
        let cap = ui.available_height().max(96.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(cap)
            .hscroll(true)
            .show(ui, |ui| {
                // Reserve the table's natural width: on narrow windows the
                // content scrolls sideways instead of the right-to-left
                // action cluster overflowing leftwards over the id column
                // (see `MIN_TABLE_WIDTH`). Wide windows keep stretching the
                // table to the panel (`available_width` wins when larger).
                ui.set_width(MIN_TABLE_WIDTH.max(ui.available_width()));
                egui::Grid::new("sessions-table")
                    .num_columns(9) // 7 data columns + the button column + the leading row-edge spacer
                    .spacing(widgets::TABLE_SPACING)
                    // Zero minimum column width: the default (40pt) would
                    // swamp the spacer column and every narrow data column.
                    .min_col_width(0.0)
                    .striped(true)
                    .show(ui, |ui| {
                        // Hand-rolled header: the Id cell is sized like the
                        // data cells (see `ID_COL_W`) so the first data row's
                        // buttons clear the id column.
                        widgets::table_row_start(ui);
                        for header in [
                            "Started", "Duration", "Courses", "Attempts", "Correct", "Accuracy",
                        ] {
                            ui.label(egui::RichText::new(header).small().weak());
                        }
                        // Id header cell: an empty frame of [`ID_COL_W`]
                        // (margins around the label) so the grid seeds the
                        // column at the data rows' id width — a bare label
                        // would seed it at ~13pt and the first data row's
                        // button cluster would land on top of the id.
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(27, 0))
                            .show(ui, |ui| {
                                ui.label(egui::RichText::new("Id").small().weak());
                            });
                        // The action column's header cell: an *invisible
                        // replica* of the data rows' button cluster (the
                        // edge spacer + the two icon buttons at their real
                        // width). The grid seeds a row's column widths from
                        // the previous row's cell rects, so an empty cell —
                        // narrower than the buttons — left the first data
                        // row's cluster short of the final column width and
                        // its buttons misaligned against every later row.
                        // Right-to-left, like the data cell: a grid cell's
                        // content hugs the column edge its layout aligns to,
                        // so an LTR replica would sit at the column's left
                        // edge instead of its right.
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_sized(
                                [widgets::TABLE_ROW_END_EDGE, 0.0],
                                egui::Label::new("").selectable(false),
                            );
                            for glyph in
                                [egui_phosphor::regular::BROOM, egui_phosphor::regular::TRASH]
                            {
                                ui.add(
                                    egui::Button::new(
                                        egui::RichText::new(glyph)
                                            .color(egui::Color32::TRANSPARENT),
                                    )
                                    .small()
                                    // Transparent fill *and* stroke, not
                                    // `frame(false)`: the data cells'
                                    // buttons carry a 1pt stroke whose
                                    // width the allocation counts, and a
                                    // frameless replica would seed the
                                    // column a couple of pt narrow.
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(egui::Stroke::new(1.0, egui::Color32::TRANSPARENT))
                                    .sense(egui::Sense::hover()),
                                );
                            }
                        });
                        ui.end_row();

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
                            // The id cell reserves [`ID_COL_W`] in the grid
                            // (a bare label reports only its galley, and the
                            // grid seeds a row's cursor from the previous
                            // row's cell rects), at the label's *natural*
                            // height so its baseline matches the row's: the
                            // measured remainder is allocated as slack next
                            // to it, inside one cell-wide horizontal scope.
                            let galley = ui.painter().layout_no_wrap(
                                short.clone(),
                                ui.style().text_styles[&egui::TextStyle::Small].clone(),
                                // The galley's width is color-independent.
                                egui::Color32::GRAY,
                            );
                            let slack = (ID_COL_W - galley.rect.width()).max(0.0);
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(short).weak()).truncate(),
                                );
                                ui.allocate_space(egui::vec2(slack, 0.0));
                            });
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
