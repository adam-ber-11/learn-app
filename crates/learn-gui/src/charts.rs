//! Hand-drawn charts (M6c) — activity heatmap, due-forecast bars, accuracy
//! sparkline, attempt strip and status badges. Everything is egui-painter
//! primitives: no chart dependency, full palette control (ROADMAP M6c item
//! 1: "charts hand-drawn with the egui painter").

use chrono::Datelike as _;
use eframe::egui;
use egui::{Color32, CornerRadius, Rect, RichText, Sense, Stroke, Vec2, vec2};

use learn_core::analytics::DayActivity;

use super::theme::Palette;

/// Per-channel linear blend — the one shared copy; lives in [`charts`]
/// because that is where most callers draw.
pub(crate) fn mix(a: Color32, b: Color32, f: f32) -> Color32 {
    let l = |x: u8, y: u8| {
        (x as f32 + (y as f32 - x as f32) * f)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Cells shrink to this (never smaller) when the card is too narrow for
/// the full heatmap window — the grid overflows its card instead only
/// below this size.
const CELL_MIN: f32 = 5.0;
/// Cells stretch (and shrink) to absorb the width remainder so the grid
/// always reaches the card's right edge; the caps keep them sane.
const CELL_MAX: f32 = 18.0;
const GAP: f32 = 3.0;
const WEEKDAY_LABEL_W: f32 = 30.0;
const MONTH_LABEL_H: f32 = 14.0;
const LEGEND_H: f32 = 18.0;

/// Nominal cell size — what a week column occupies at the design's cell
/// size (the dashboard sizes the heatmap window with this; actual cells
/// stretch/shrink between [`CELL_MIN`] and [`CELL_MAX`] to fit).
const CELL_NOMINAL: f32 = 13.0;

/// Width one heatmap week-column occupies at nominal cell size (cell +
/// gap). The dashboard sizes the heatmap window to the available width
/// with this.
pub(crate) const HEATMAP_COL_W: f32 = CELL_NOMINAL + GAP;
/// Heatmap window bounds in whole weeks: a year at least (the product's
/// stated window), and no hard ceiling below what the card can show —
/// wide windows get a longer history instead of dead margin, capped at
/// three years so an absurd window never renders.
pub(crate) const HEATMAP_MIN_WEEKS: usize = 12;
pub(crate) const HEATMAP_MAX_WEEKS: usize = 156;

/// The card frame's inner margin (14pt per side) — `heatmap_weeks` takes
/// the card's *inner* width and pays this plus the label gutter itself.
const CARD_MARGIN_W: f32 = 28.0;

/// Whole weeks of heatmap that fit `avail_width` points — the width the
/// heatmap gets *inside its card*. One column per week at
/// [`HEATMAP_COL_W`], minus the frame margin and the weekday-label
/// gutter, clamped to [`HEATMAP_MIN_WEEKS`]..=[`HEATMAP_MAX_WEEKS`].
/// Rounded (not floored): the cells stretch/shrink to absorb whatever
/// remainder is left, so the grid always reaches the card's right edge.
pub(crate) fn heatmap_weeks(avail_width: f32) -> usize {
    let usable = avail_width - CARD_MARGIN_W - WEEKDAY_LABEL_W;
    let weeks = (usable / HEATMAP_COL_W).round().max(0.0) as usize;
    weeks.clamp(HEATMAP_MIN_WEEKS, HEATMAP_MAX_WEEKS)
}

/// Heatmap ramp step by attempt count (0 / 1 / 2–3 / 4+).
fn heat_step(count: usize) -> usize {
    match count {
        0 => 0,
        1 => 1,
        2..=3 => 2,
        _ => 3,
    }
}

/// GitHub-style activity heatmap: one row per weekday (Monday first), one
/// column per week, colored by attempt count. `grid` is [`DayActivity`]
/// per day, oldest first ([`activity_grid`](learn_core::analytics::activity_grid)).
pub fn heatmap(ui: &mut egui::Ui, grid: &[DayActivity], p: &Palette) {
    if grid.is_empty() {
        ui.weak("no activity yet");
        return;
    }

    // Leading blanks so each day lands on its weekday row (Monday-first).
    let offset = grid
        .first()
        .map(|d| d.date.weekday().num_days_from_monday() as usize)
        .unwrap_or(0);
    let cols = (offset + grid.len()).div_ceil(7);
    // Cells stretch/shrink to absorb the width remainder (caps keep
    // them sane) so the grid always reaches the card's right edge.
    let avail = ui.available_width();
    let cell = ((avail - WEEKDAY_LABEL_W + GAP) / cols as f32 - GAP).clamp(CELL_MIN, CELL_MAX);
    let grid_w = cols as f32 * (cell + GAP) - GAP;
    let grid_h = 7.0 * (cell + GAP) - GAP;

    let (outer, outer_resp) = ui.allocate_exact_size(
        vec2(WEEKDAY_LABEL_W + grid_w, MONTH_LABEL_H + grid_h + LEGEND_H),
        Sense::hover(),
    );
    let _ = outer_resp;
    let origin = outer.min + vec2(WEEKDAY_LABEL_W, MONTH_LABEL_H);
    let painter = ui.painter();

    // Weekday guides (Mon / Wed / Fri).
    for (row, label) in [(0, "Mon"), (2, "Wed"), (4, "Fri")] {
        let y = origin.y + row as f32 * (cell + GAP) + cell / 2.0;
        painter.text(
            egui::pos2(outer.min.x, y),
            egui::Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(10.0),
            p.weak_text,
        );
    }

    // Month ticks above columns whose first day starts a new month.
    let mut last_month: Option<u32> = None;
    for col in 0..cols {
        // Columns before the grid's weekday offset have no day yet.
        let Some(day_idx) = (col * 7).checked_sub(offset) else {
            continue;
        };
        let Some(day) = grid.get(day_idx) else {
            continue;
        };
        let month = day.date.month();
        if last_month.is_some_and(|m| m != month) && day.date.day() <= 7 {
            painter.text(
                egui::pos2(origin.x + col as f32 * (cell + GAP), origin.y - 3.0),
                egui::Align2::LEFT_BOTTOM,
                day.date.format("%b").to_string(),
                egui::FontId::proportional(10.0),
                p.weak_text,
            );
        }
        last_month = Some(month);
    }

    // Cells.
    for (i, day) in grid.iter().enumerate() {
        let cell_pos = i + offset;
        let row = cell_pos % 7;
        let col = cell_pos / 7;
        let min = origin + vec2(col as f32 * (cell + GAP), row as f32 * (cell + GAP));
        let rect = Rect::from_min_size(min, vec2(cell, cell));
        let color = p.heatmap[heat_step(day.attempts)];
        painter.rect_filled(rect, CornerRadius::same(3), color);
        let tip = format!(
            "{}: {} attempt(s), {} correct",
            day.date.format("%a %Y-%m-%d"),
            day.attempts,
            day.correct
        );
        ui.interact(rect, egui::Id::unique(("heat", i)), Sense::hover())
            .on_hover_text(tip);
    }

    // Legend.
    let legend_y = origin.y + grid_h + 6.0;
    painter.text(
        egui::pos2(origin.x - WEEKDAY_LABEL_W, legend_y + cell / 2.0),
        egui::Align2::LEFT_CENTER,
        "Less",
        egui::FontId::proportional(10.0),
        p.weak_text,
    );
    for (step, color) in p.heatmap.iter().enumerate() {
        let x = origin.x + 2.0 * cell + step as f32 * (cell + GAP);
        let rect = Rect::from_min_size(egui::pos2(x, legend_y), vec2(cell, cell));
        painter.rect_filled(rect, CornerRadius::same(3), *color);
    }
    painter.text(
        egui::pos2(
            origin.x + 2.0 * cell + 4.0 * (cell + GAP) + 4.0,
            legend_y + cell / 2.0,
        ),
        egui::Align2::LEFT_CENTER,
        "More",
        egui::FontId::proportional(10.0),
        p.weak_text,
    );
}

/// One bar of [`bar_chart`].
pub struct Bar {
    /// X-axis label (tooltip carries the full text).
    pub label: String,
    /// Bar height (scaled to the maximum).
    pub value: usize,
    /// Fill color.
    pub color: Color32,
}

/// Bar-chart width bounds. Each bar claims one slot of the card's width
/// (so the chart always fills it — no dead margin), but the *bar* inside
/// the slot is capped: wide cards get airier gaps instead of fatter bars.
/// The floor keeps bars visible on narrow cards.
const BAR_MAX_W: f32 = 36.0;
const BAR_MIN_W: f32 = 6.0;

/// Vertical bar chart with hover tooltips, fitted to the card's width:
/// every bar claims one slot of the *full* width (so the chart always
/// fills its card), the bar inside a slot is centred and capped so wide
/// cards get airier gaps rather than fatter bars, and a label is drawn
/// every `stride` slots where the stride comes from the widest measured
/// label — labels never overlap. Each drawn label's centre is clamped
/// into the allocated rect so wide labels ("overdue") don't bleed past
/// the edges. When every bar is zero (fresh database) the plot is
/// skipped in favour of a weak placeholder line; an empty `bars` slice
/// shows "nothing to chart".
pub fn bar_chart(ui: &mut egui::Ui, bars: &[Bar], p: &Palette, plot_h: f32) {
    if bars.is_empty() {
        ui.weak("nothing to chart");
        return;
    }
    let max = bars.iter().map(|b| b.value).max().unwrap_or(0).max(1) as f32;
    if bars.iter().all(|b| b.value == 0) {
        ui.weak("nothing due yet — reviews will appear here");
        return;
    }
    let gap = 6.0;
    let label_h = 16.0;
    let n = bars.len();
    // Fit to the available width: one slot per bar across the *full*
    // width, so the chart always fills its card (no dead margin on the
    // right); the bar itself is centred in its slot and capped, so wide
    // cards get airier gaps rather than fatter bars.
    let avail = ui.available_width();
    let pitch = avail / n as f32;
    let bar_w = (pitch - gap).clamp(BAR_MIN_W, BAR_MAX_W);
    let width = pitch * n as f32;

    // X labels: measure every label first, then draw one every `stride`
    // slots so neighbouring labels never overlap (stride 1 — every bar —
    // once the slots are wider than the widest label). Measured before
    // the painter is taken (it borrows `ui`).
    let label_widths: Vec<f32> = bars
        .iter()
        .map(|b| {
            ui.fonts_mut(|f| {
                f.layout_no_wrap(
                    b.label.clone(),
                    egui::FontId::proportional(10.0),
                    Color32::WHITE,
                )
                .size()
                .x
            })
        })
        .collect();
    let widest = label_widths.iter().copied().fold(0.0_f32, f32::max);
    // Stride so neighbouring *drawn* labels clear each other: slots are
    // `pitch` apart, and the widest label plus a padding must fit in that
    // span (the edge clamp also shifts first/last labels inwards).
    let stride = (((widest + 8.0) / pitch).ceil() as usize).max(1);
    // The last slot always gets a label when it is at least `stride` away
    // from the last drawn one — otherwise a thinned-out tail would leave
    // the chart's right edge blank.
    let last = n - 1;
    let last_drawn = (last / stride) * stride;
    let tail_drawn = last - last_drawn >= stride;

    let (outer, _) = ui.allocate_exact_size(vec2(width, plot_h + label_h), Sense::hover());
    let painter = ui.painter();

    // Baseline.
    painter.line_segment(
        [outer.min, outer.min + vec2(width, 0.0)],
        Stroke::new(1.0, p.separator),
    );

    for (i, bar) in bars.iter().enumerate() {
        let slot = outer.min.x + i as f32 * pitch;
        let x = slot + (pitch - bar_w) / 2.0;
        let h = plot_h * (bar.value as f32 / max);
        let rect = Rect::from_min_size(
            egui::pos2(x, outer.max.y - label_h - h),
            vec2(bar_w, h.max(if bar.value > 0 { 2.0 } else { 0.0 })),
        );
        if bar.value > 0 {
            painter.rect_filled(rect, CornerRadius::same(3), bar.color);
        }
        ui.interact(
            Rect::from_min_size(egui::pos2(slot, outer.min.y), vec2(pitch, plot_h)),
            egui::Id::unique(("bar", i)),
            Sense::hover(),
        )
        .on_hover_text(format!("{}: {}", bar.label, bar.value));
    }

    for (i, bar) in bars.iter().enumerate() {
        if i % stride != 0 && !(tail_drawn && i == last) {
            continue;
        }
        let slot = outer.min.x + i as f32 * pitch;
        // `Galley::size()` in this egui version, not `visible_width()`;
        // for a single-line label they agree. Clamp the centre so edge
        // labels stay inside the allocation (a label wider than the whole
        // chart is capped to fit, keeping the clamp range valid).
        let half_w = (label_widths[i] / 2.0).min(width / 2.0);
        let cx = (slot + pitch / 2.0).clamp(outer.min.x + half_w, outer.max.x - half_w);
        painter.text(
            egui::pos2(cx, outer.max.y - label_h / 2.0),
            egui::Align2::CENTER_CENTER,
            &bar.label,
            egui::FontId::proportional(10.0),
            p.weak_text,
        );
    }
}

/// Accuracy sparkline: `points[i]` is the accuracy (0..=1) of bucket `i`;
/// `None` buckets (no attempts) leave gaps in the line.
pub fn sparkline(ui: &mut egui::Ui, points: &[Option<f32>], p: &Palette, size: Vec2) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if points.len() < 2 {
        return;
    }
    let painter = ui.painter();
    let step = rect.width() / (points.len().saturating_sub(1)).max(1) as f32;

    // Zero baseline (accuracy 0 = bottom).
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, p.separator),
    );

    let mut line: Vec<egui::Pos2> = Vec::new();
    let flush = |painter: &egui::Painter, line: &mut Vec<egui::Pos2>| {
        if line.len() >= 2 {
            painter.add(egui::Shape::line(line.clone(), Stroke::new(1.6, p.accent)));
        }
        line.clear();
    };
    for (i, point) in points.iter().enumerate() {
        match point {
            Some(v) => {
                let y = rect.min.y + rect.height() * (1.0 - v.clamp(0.0, 1.0));
                line.push(egui::pos2(rect.min.x + i as f32 * step, y));
            }
            None => flush(painter, &mut line),
        }
    }
    flush(painter, &mut line);
}

/// A row of tiny ✓/✗ squares — one per recent attempt, oldest first.
pub fn attempt_strip(ui: &mut egui::Ui, results: &[bool], p: &Palette) {
    let cell = 9.0;
    let gap = 3.0;
    let width = results.len() as f32 * (cell + gap) - gap;
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(cell), cell), Sense::hover());
    if results.is_empty() {
        return;
    }
    let painter = ui.painter();
    for (i, ok) in results.iter().enumerate() {
        let min = rect.min + vec2(i as f32 * (cell + gap), 0.0);
        let color = if *ok { p.correct } else { p.wrong };
        painter.rect_filled(
            Rect::from_min_size(min, vec2(cell, cell)),
            CornerRadius::same(2),
            color,
        );
    }
}

/// A small rounded chip: tinted background + colored label (tags, badges).
/// Returns the chip's response (the whole chip, margins included) so
/// callers can attach hover text to it.
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32, p: &Palette) -> egui::Response {
    let tint = mix(p.card_fill, color, 0.14);
    egui::Frame::new()
        .fill(tint)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin {
            left: 6,
            right: 6,
            top: 2,
            bottom: 3,
        })
        .show(ui, |ui| {
            ui.label(RichText::new(text).small().strong().color(color));
        })
        .response
}

/// A badge that keeps its natural width inside a **wrapping** row.
///
/// [`badge`]'s `Frame` measures its child at the *remaining* line width,
/// so a badge landing near the line's end collapses to one character per
/// line instead of wrapping whole (see the picker's meta row). Measuring
/// the label first and laying the badge out inside a rect of the measured
/// size makes the wrapping layout see the badge's real width and move it
/// to the next line when it doesn't fit.
pub fn badge_wrapped(ui: &mut egui::Ui, text: &str, color: Color32, p: &Palette) -> egui::Response {
    // The badge label's font: `RichText::small().strong()`.
    let mut font_id = ui.style().text_styles[&egui::TextStyle::Small].clone();
    font_id.family = egui::FontFamily::Name(super::theme::SEMIBOLD_FAMILY.into());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font_id, color);
    // The badge's margins: 6pt left/right, 2/3pt top/bottom (see `badge`).
    let size = vec2(galley.rect.width() + 12.0, galley.rect.height() + 5.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    paint_badge(ui, rect, text, color, p, response)
}

/// Draw the chip inside its reserved rect and hand back the response.
fn paint_badge(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    text: &str,
    color: Color32,
    p: &Palette,
    response: egui::Response,
) -> egui::Response {
    // Draw the badge inside the reserved rect: the child's available
    // width equals the measured width, so the label can't collapse.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    badge(&mut child, text, color, p);
    response
}
