//! Progress screen (M6c item 1): per-course progress cards, the
//! width-scaled activity heatmap, streak counters and the upcoming-review
//! forecast.
//!
//! All data comes from existing core derivations — [`build_snapshot`]
//! (`CourseStats`), [`analytics`] (grid / streaks / forecast) — so the
//! screen itself holds no scheduling logic.

use std::collections::HashMap;

use chrono::Utc;
use eframe::egui;
use egui::{Color32, RichText, vec2};

use learn_core::analytics::{self, DayActivity, Streaks};
use learn_core::model::progress::format_pct;
use learn_core::storage::export::CourseStats;

use super::super::app::LearnApp;
use super::super::charts::{self, Bar};
use super::super::theme::{self, Palette};

/// Heatmap window bounds live in [`charts`] (`heatmap_weeks`); the window
/// itself is derived from the available width at render time so wide
/// windows show more history instead of stranding a 12-week grid in a
/// full-width card.
/// Accuracy-trend window: weekly buckets per course.
const TREND_WEEKS: usize = 12;
/// Forecast horizon in days.
const FORECAST_DAYS: usize = 14;
/// Chrome the heatmap pays inside its card before any grid column: the
/// card's inner margins (2×14) plus its 1px borders.
const CARD_CHROME_W: f32 = 30.0;
/// Below this row width the Streaks + Upcoming-reviews cards stack
/// vertically instead of squeezing side by side.
const STACK_BELOW: f32 = 640.0;
/// The streaks card's share of a side-by-side row (the forecast card
/// takes the rest), clamped to [280, 420] so the counters always fit
/// and the forecast keeps the majority of the row.
const STREAKS_SHARE: f32 = 0.38;

/// One course's dashboard card data.
pub struct CourseCard {
    pub course_id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub stats: CourseStats,
    /// Weekly accuracy over the last [`TREND_WEEKS`] weeks (oldest →
    /// newest); `None` = no attempts that week.
    pub trend: Vec<Option<f32>>,
}

/// Everything the Progress screen renders — gathered once per frame.
pub struct ProgressData {
    pub cards: Vec<CourseCard>,
    pub grid: Vec<DayActivity>,
    pub streaks: Streaks,
    pub forecast: analytics::DueForecast,
    pub total_attempts: usize,
    pub total_correct: usize,
}

impl LearnApp {
    /// Derive everything the Progress screen shows from the cached
    /// [`gather`](learn_core::storage::gather) snapshot (rebuilt only when
    /// a write invalidated it — no per-frame table re-reads).
    ///
    /// `heat_days` is the activity-heatmap window: whole days back from
    /// today, sized by the caller from the available width (see
    /// [`charts::heatmap_weeks`]).
    pub(crate) fn load_progress(&mut self, heat_days: usize) -> anyhow::Result<ProgressData> {
        let now = Utc::now();
        let gathered = self.gathered()?;
        let attempts = &gathered.attempts;
        let srs = &gathered.snapshot.srs;

        // Weekly accuracy trend per course: bucket = floor(age_days / 7),
        // bucket 0 = the current week. One pass over the attempt log.
        let mut trends: HashMap<String, Vec<(usize, usize)>> = self
            .courses
            .iter()
            .map(|c| (c.meta.id.clone(), vec![(0, 0); TREND_WEEKS]))
            .collect();
        for a in attempts {
            let course_id = a.exercise_key.split_once(':').map_or("", |(c, _)| c);
            let age = (now - a.ts).num_days();
            if !(0..TREND_WEEKS as i64).contains(&age.div_euclid(7)) {
                continue;
            }
            let slot = age.div_euclid(7) as usize; // 0 = newest
            if let Some(week) = trends
                .get_mut(course_id)
                .map(|v| &mut v[TREND_WEEKS - 1 - slot])
            {
                week.0 += 1;
                if a.correct {
                    week.1 += 1;
                }
            }
        }

        let cards: Vec<CourseCard> = gathered
            .snapshot
            .stats
            .iter()
            .map(|s| {
                let course = self.courses.iter().find(|c| c.meta.id == s.course_id);
                CourseCard {
                    course_id: s.course_id.clone(),
                    title: course
                        .map(|c| c.meta.title.clone())
                        .unwrap_or_else(|| s.course_id.clone()),
                    tags: course.map(|c| c.meta.tags.clone()).unwrap_or_default(),
                    stats: s.clone(),
                    trend: trends
                        .get(&s.course_id)
                        .map(|weeks| {
                            weeks
                                .iter()
                                .map(|&(total, correct)| {
                                    (total > 0).then(|| correct as f32 / total as f32)
                                })
                                .collect()
                        })
                        .unwrap_or_else(|| vec![None; TREND_WEEKS]),
                }
            })
            .collect();

        // Bucket by the machine's *local* calendar day — attempt timestamps
        // are stored UTC, but "today" (heatmap, streaks, forecast) is the
        // user's day, not UTC's.
        let offset = *chrono::Local::now().offset();

        Ok(ProgressData {
            cards,
            grid: analytics::activity_grid(attempts, now, offset, heat_days),
            streaks: analytics::streaks(attempts, now, offset),
            forecast: analytics::due_forecast(srs, now, offset, FORECAST_DAYS),
            total_attempts: attempts.len(),
            total_correct: attempts.iter().filter(|a| a.correct).count(),
        })
    }

    pub(crate) fn progress_screen(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        // Heatmap window: as many whole weeks as fit the card's inner
        // width (12 weeks at least, three years at most — see
        // `heatmap_weeks`), so wide windows show more history instead of
        // stranding the grid in a corner.
        let card_inner = (ui.available_width() - CARD_CHROME_W).max(0.0);
        let heat_days = charts::heatmap_weeks(card_inner) * 7;
        let data = match self.load_progress(heat_days) {
            Ok(data) => data,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        render_progress(ui, &data, &p);
    }
}

/// Pure render half — the Progress screen draws the data and nothing else
/// (starting a course happens from the Courses tab).
fn render_progress(ui: &mut egui::Ui, data: &ProgressData, p: &Palette) {
    theme::title_ui(ui, "Progress");
    ui.add_space(2.0);
    let accuracy = format_pct(
        (data.total_attempts > 0)
            .then(|| data.total_correct as f64 / data.total_attempts as f64),
    );
    ui.weak(format!(
        "{} attempt(s) recorded · {accuracy} correct overall",
        data.total_attempts
    ));
    ui.add_space(10.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The content row's width, read *before* any card can widen
            // it: a row whose intrinsic width exceeds the viewport
            // inflates the scroll content, and every later
            // `available_width()` would inherit that inflation.
            let row_room = ui.available_width();

            // ---- course cards
            for card in &data.cards {
                let s = &card.stats;
                LearnApp::card(p).show(ui, |ui| {
                    // `set_width` on the frame's child sizes the card's
                    // *inner* width — the frame adds its margins/stroke
                    // on top, so subtract the chrome for a full-width card.
                    ui.set_width(row_room - CARD_CHROME_W);
                    // Wrapped, not `horizontal_top`: on narrow windows the
                    // forecast column drops below the meta column instead
                    // of widening the whole scroll content (which would
                    // inflate every later `available_width()`).
                    ui.horizontal_wrapped(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&card.title).strong().color(p.text).size(15.0),
                                );
                                ui.label(
                                    RichText::new(format!("· {}", card.course_id))
                                        .weak()
                                        .size(15.0),
                                );
                            });
                            ui.add_space(4.0);
                            let fraction = if s.exercise_count > 0 {
                                s.introduced as f32 / s.exercise_count as f32
                            } else {
                                0.0
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.add(
                                    egui::ProgressBar::new(fraction)
                                        .fill(p.accent)
                                        .desired_width(
                                            (ui.available_width() * 0.35).clamp(60.0, 200.0),
                                        ),
                                );
                                ui.add_space(6.0);
                                ui.weak(format!(
                                    "{}/{} introduced",
                                    s.introduced, s.exercise_count
                                ));
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                if s.lesson_count > 0 {
                                    charts::badge(
                                        ui,
                                        &format!("{}/{} lessons", s.lessons_read, s.lesson_count),
                                        p.accent,
                                        p,
                                    );
                                    ui.add_space(4.0);
                                }
                                if s.mastered > 0 {
                                    charts::badge(
                                        ui,
                                        &format!("{} mastered", s.mastered),
                                        p.correct,
                                        p,
                                    );
                                    ui.add_space(4.0);
                                }
                                if s.due_count > 0 {
                                    charts::badge(
                                        ui,
                                        &format!("{} due now", s.due_count),
                                        p.accent,
                                        p,
                                    );
                                    ui.add_space(4.0);
                                }
                                if s.due_next_7d > 0 {
                                    charts::badge(
                                        ui,
                                        &format!("{} due 7d", s.due_next_7d),
                                        p.near,
                                        p,
                                    );
                                    ui.add_space(4.0);
                                }
                                if let Some(acc) = s.accuracy {
                                    ui.weak(format!("accuracy {:.0}%", acc * 100.0));
                                    ui.add_space(6.0);
                                }
                                if let Some(stab) = s.avg_stability {
                                    ui.weak(format!("stability {stab:.1} d"));
                                }
                            });
                        });
                        // The trend column needs ~240pt of its own; on
                        // narrow windows the card drops it instead of
                        // widening the scroll content (accuracy/stability
                        // still read from the stats line).
                        let show_trend =
                            card.trend.iter().any(|t| t.is_some()) && row_room > 480.0;
                        if show_trend {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                                ui.weak("accuracy, 12 weeks");
                                charts::sparkline(ui, &card.trend, p, vec2(140.0, 26.0));
                            });
                        }
                    });
                });
                ui.add_space(8.0);
            }

            // ---- activity heatmap (own full-width row)
            LearnApp::card(p).show(ui, |ui| {
                ui.set_width(row_room - CARD_CHROME_W);
                ui.vertical(|ui| {
                    section_title(ui, egui_phosphor::regular::CHART_BAR, "Activity", p);
                    ui.add_space(8.0);
                    charts::heatmap(ui, &data.grid, p);
                });
            });
            ui.add_space(8.0);

            // ---- streaks + upcoming reviews
            // Side by side while the row is wide enough to keep both
            // readable; stacked below that, so neither card gets squeezed
            // into the other's overflow on narrow windows.
            let row_gap = 8.0;
            let streaks_card = |ui: &mut egui::Ui| {
                section_title(ui, egui_phosphor::regular::FIRE, "Streaks", p);
                ui.add_space(8.0);
                // Two counters side by side while the card can hold both;
                // stacked below that (a squeezed row wraps label text
                // mid-word, which reads worse than a second line).
                if row_room < 260.0 {
                    stat_block(
                        ui,
                        &data.streaks.current.to_string(),
                        "day streak",
                        if data.streaks.current > 0 {
                            p.accent
                        } else {
                            p.weak_text
                        },
                    );
                    ui.add_space(8.0);
                    stat_block(ui, &data.streaks.longest.to_string(), "longest", p.text);
                } else {
                    ui.horizontal(|ui| {
                        stat_block(
                            ui,
                            &data.streaks.current.to_string(),
                            "day streak",
                            if data.streaks.current > 0 {
                                p.accent
                            } else {
                                p.weak_text
                            },
                        );
                        ui.add_space(32.0);
                        stat_block(ui, &data.streaks.longest.to_string(), "longest", p.text);
                    });
                }
            };
            let forecast_card = |ui: &mut egui::Ui| {
                section_title(ui, egui_phosphor::regular::TIMER, "Upcoming reviews", p);
                // Wraps instead of truncating on very narrow cards.
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} overdue · items due per day for the next {FORECAST_DAYS} days",
                            data.forecast.overdue
                        ))
                        .weak(),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
                let mut bars = vec![Bar {
                    label: "overdue".to_string(),
                    value: data.forecast.overdue,
                    color: p.wrong,
                }];
                bars.extend(data.forecast.days.iter().map(|(date, count)| Bar {
                    label: date.format("%d/%m").to_string(),
                    value: *count,
                    color: p.accent,
                }));
                charts::bar_chart(ui, &bars, p, 90.0);
            };

            let row_w = row_room;
            if row_w < STACK_BELOW {
                LearnApp::card(p).show(ui, |ui| {
                    ui.set_width(row_room - CARD_CHROME_W);
                    ui.vertical(|ui| streaks_card(ui));
                });
                ui.add_space(row_gap);
                LearnApp::card(p).show(ui, |ui| {
                    ui.set_width(row_room - CARD_CHROME_W);
                    ui.vertical(|ui| forecast_card(ui));
                });
            } else {
                // The streaks card claims a clamped *share* of the row
                // (not a fixed width — a fixed 300px stranded the forecast
                // card in a tiny sliver's worth of remainder on wide
                // windows); the forecast card takes exactly what's left,
                // and the bar chart fits itself to that. The `vertical`
                // wrappers are load-bearing: a Frame's child ui inherits
                // the *horizontal* layout of this row.
                let streaks_w =
                    (((row_w - row_gap) * STREAKS_SHARE).clamp(310.0, 450.0)) - CARD_CHROME_W;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = row_gap; // the row budgets exactly one gap
                    LearnApp::card(p).show(ui, |ui| {
                        ui.set_width(streaks_w);
                        ui.vertical(|ui| streaks_card(ui));
                    });
                    LearnApp::card(p).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical(|ui| forecast_card(ui));
                    });
                });
            }
        });
}

/// Icon + label section heading (used by the dashboard cards).
///
/// Ends by consuming the rest of the row, so whatever the caller draws
/// next starts on a fresh line (horizontal rows otherwise continue inline).
fn section_title(ui: &mut egui::Ui, icon: &str, text: &str, p: &Palette) {
    ui.horizontal(|ui| {
        ui.colored_label(p.accent, RichText::new(icon).size(15.0));
        ui.label(RichText::new(text).strong().color(p.text).size(15.0));
    });
    ui.horizontal(|ui| {
        ui.add_space(ui.available_width());
    });
}

/// Big number + caption (streak counters).
fn stat_block(ui: &mut egui::Ui, value: &str, label: &str, color: Color32) {
    ui.vertical(|ui| {
        ui.label(RichText::new(value).size(26.0).strong().color(color));
        ui.weak(label);
    });
}
