//! Per-kind input widgets — the GUI's side of [`ExerciseKind`].
//!
//! One function per kind family; each captures the user's picks into the
//! shared [`AnswerInputs`] (display positions included), which
//! [`answer_for`](super::answer::answer_for) turns into a canonical
//! [`UserAnswer`](learn_core::grading::UserAnswer) on submit.
//!
//! Borrow discipline: `exercise` borrows the exercise (immutable), `inputs`
//! the widget state (mutable) — disjoint fields of `ExerciseUi`, so both can
//! be alive in the same call. `app` is only used for markdown rendering.

use eframe::egui;

use super::answer::{AnswerInputs, DisplayOrder};
use super::app::LearnApp;
use learn_core::model::course::{Exercise, ExerciseKind};
use learn_core::model::progress::Rating;

/// Grid spacing shared by the data tables (History, Courses exercise table)
/// — one constant so both tables stay visually consistent.
pub const TABLE_SPACING: [f32; 2] = [16.0, 8.0];

/// Inset at the *start* and *end* of every table row, so row content (and
/// the shared header) sits clear of the striped row's edge instead of
/// running flush against it. The start inset is smaller: the stripe's left
/// edge already reads tighter than the right.
pub const TABLE_ROW_START_EDGE: f32 = 4.0;
pub const TABLE_ROW_END_EDGE: f32 = 8.0;

/// Leading spacer cell for a table row: call before the row's first widget
/// (in [`table_header`] and each data row). The caller's `num_columns`
/// must count it.
pub fn table_row_start(ui: &mut egui::Ui) {
    row_edge_cell(ui, TABLE_ROW_START_EDGE);
}

/// Trailing spacer cell for a row's right-aligned last cell: call as the
/// first widget of that cell's `right_to_left` layout (the rightmost one),
/// keeping row content clear of the stripe's right edge.
pub fn table_row_end(ui: &mut egui::Ui) {
    row_edge_cell(ui, TABLE_ROW_END_EDGE);
}

fn row_edge_cell(ui: &mut egui::Ui, width: f32) {
    // A sized empty label, not `add_space`: egui 0.38 rejects spaces in a
    // grid layout ("add_space makes no sense in a grid layout").
    ui.add_sized([width, 0.0], egui::Label::new("").selectable(false));
}

/// Render one shared table header row: a leading [`table_row_start`] spacer
/// cell, then each header as small weak text, followed by `end_row`. Pass a
/// trailing `""` for a spare header column.
pub fn table_header(ui: &mut egui::Ui, headers: &[&str]) {
    table_row_start(ui);
    for header in headers {
        ui.label(egui::RichText::new(*header).small().weak());
    }
    ui.end_row();
}

// ---------------------------------------------------------------------------
// shared chrome (buttons, toolbars)
// ---------------------------------------------------------------------------

/// The app's primary (accent) button — accent fill, strong `on_accent`
/// label, and the hover/press tint painted over the response (see
/// [`paint_button_tint`]). `enabled = false` renders the disabled visual
/// (the Add button's live validity check). Returns whether it was clicked.
pub fn primary_button(
    ui: &mut egui::Ui,
    p: &super::theme::Palette,
    text: &str,
    min_size: impl Into<egui::Vec2>,
    enabled: bool,
) -> bool {
    primary_button_resp(ui, p, text, min_size, enabled).clicked()
}

/// [`primary_button`] without the click report — for the rare caller that
/// needs the response itself (the picker's Enter-to-focus shortcut).
pub fn primary_button_resp(
    ui: &mut egui::Ui,
    p: &super::theme::Palette,
    text: &str,
    min_size: impl Into<egui::Vec2>,
    enabled: bool,
) -> egui::Response {
    let button = egui::Button::new(egui::RichText::new(text).strong().color(p.on_accent))
        .fill(p.accent)
        .stroke(egui::Stroke::NONE)
        .min_size(min_size.into());
    let resp = if enabled {
        ui.add(button)
    } else {
        ui.add_enabled(false, button)
    };
    paint_button_tint(ui, &resp);
    resp
}

/// Hover/press tint for buttons whose fill is set explicitly —
/// `Button::fill` overrides the per-state visuals, so the feedback is
/// painted over the response instead. Shared by [`primary_button_resp`]
/// and the picker's selection-dependent Start/Adaptive buttons.
pub fn paint_button_tint(ui: &egui::Ui, resp: &egui::Response) {
    if resp.hovered() {
        let tint = if resp.is_pointer_button_down_on() {
            egui::Color32::from_black_alpha(30)
        } else {
            egui::Color32::from_white_alpha(26)
        };
        ui.painter()
            .rect_filled(resp.rect, egui::CornerRadius::same(8), tint);
    }
}

/// Which button of the Expand/Collapse-all toolbar fired.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExpandCollapse {
    /// "Collapse all" fired.
    pub collapse: bool,
    /// "Expand all" fired.
    pub expand: bool,
}

/// The Expand/Collapse-all toolbar group shared by the Courses and Read
/// tabs: two caret buttons, right-to-left (Collapse ends
/// up rightmost), both disabled while `enabled` is false. Only the
/// tooltips and the click effects differ per tab — the caller inspects
/// the returned flags.
///
/// Regular buttons, not small ones: they share their row with the
/// search field and the Add button, whose chips are `interact_size.y`
/// tall — small ones read as slivers beside them.
pub fn expand_collapse_buttons(
    ui: &mut egui::Ui,
    enabled: bool,
    collapse_tooltip: &str,
    expand_tooltip: &str,
) -> ExpandCollapse {
    let mut clicks = ExpandCollapse::default();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let collapse = egui::Button::new(format!(
            "{} Collapse all",
            egui_phosphor::regular::CARET_DOUBLE_UP
        ));
        if ui
            .add_enabled(enabled, collapse)
            .on_hover_text(collapse_tooltip)
            .clicked()
        {
            clicks.collapse = true;
        }
        let expand = egui::Button::new(format!(
            "{} Expand all",
            egui_phosphor::regular::CARET_DOUBLE_DOWN
        ));
        if ui
            .add_enabled(enabled, expand)
            .on_hover_text(expand_tooltip)
            .clicked()
        {
            clicks.expand = true;
        }
    });
    clicks
}

/// The narrow-window toolbar threshold pattern (shared by the Courses
/// search toolbar, the Read tab's shortcut row and the Exercise picker's
/// selection cluster): a row's right-hand toolbar group joins the lead
/// control's row only when the combined width fits — below it the group
/// drops onto its own row instead of overlapping or clipping (the
/// Courses/Read group itself is [`expand_collapse_buttons`]).
pub fn toolbar_fits(ui: &egui::Ui, combined_width: f32) -> bool {
    ui.available_width() >= combined_width
}

/// The fold toggle of a screen header (the Exercise picker, the Read tab's
/// list, the Courses browser): a caret button beside the page title
/// that collapses the header block — title, description, toolbar — so the
/// content below gets the whole viewport. Unfolded (the default) it offers
/// to fold; folded, it is the only header left: a lone caret-down row that
/// brings the rest back. Returns whether it was clicked.
///
/// A **regular** button, not a small one: the header's chrome chips
/// (the theme selector, the nav toggle, the fullscreen toggle) are all
/// `interact_size.y` tall, and a `.small()` caret beside them reads as
/// a short sliver.
pub fn header_fold_button(
    ui: &mut egui::Ui,
    folded: bool,
    fold_tooltip: &str,
    unfold_tooltip: &str,
) -> bool {
    let (glyph, tooltip) = if folded {
        (egui_phosphor::regular::CARET_DOWN, unfold_tooltip)
    } else {
        (egui_phosphor::regular::CARET_UP, fold_tooltip)
    };
    ui.add(
        egui::Button::new(egui::RichText::new(glyph).size(15.0))
            .min_size(egui::vec2(0.0, ui.spacing().interact_size.y)),
    )
    .on_hover_text(tooltip)
    .clicked()
}

/// The fold toggle of a course card's **section** header (the lessons
/// list, the exercises table): a small caret right after the section
/// title, in the course card's own vocabulary — unfolded reads
/// `CARET_DOWN`, folded `CARET_RIGHT` (the card's expand caret). Sections
/// start folded. Returns whether it was clicked.
pub fn section_fold_button(
    ui: &mut egui::Ui,
    open: bool,
    fold_tooltip: &str,
    unfold_tooltip: &str,
) -> bool {
    let (glyph, tooltip) = if open {
        (egui_phosphor::regular::CARET_DOWN, fold_tooltip)
    } else {
        (egui_phosphor::regular::CARET_RIGHT, unfold_tooltip)
    };
    ui.add(egui::Button::new(glyph).small().frame_when_inactive(false))
        .on_hover_text(tooltip)
        .clicked()
}

/// The course-card header shared by the Courses and Read tabs: a text
/// column (wrapping title + chip rows, supplied by `text`) beside a
/// trailing action group (`actions`, drawn right-to-left) while the row
/// fits both; below `side_by_side_min` the actions drop onto their own
/// right-aligned row and the text column takes the full width — the
/// shared drop-down pattern ([`lesson_row`]). Without it a long title
/// inflated the row's intrinsic width and the card spilled past the
/// panel edge on a phone.
///
/// `actions_reserve` is the width the action group needs when drawn
/// beside the text column (its buttons' natural widths + the item gap).
pub fn course_header(
    ui: &mut egui::Ui,
    actions_reserve: f32,
    side_by_side_min: f32,
    text: impl FnOnce(&mut egui::Ui),
    actions: impl FnOnce(&mut egui::Ui),
) {
    if ui.available_width() < side_by_side_min {
        text(ui);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                actions(ui);
            });
        });
    } else {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_max_width((ui.available_width() - actions_reserve).max(120.0));
                text(ui);
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                actions(ui);
            });
        });
    }
}

// ---------------------------------------------------------------------------
// lesson row (shared by the Read tab and the Courses tab's lesson list)
// ---------------------------------------------------------------------------

/// One lesson row as the GUI renders it: the read/unread state derived
/// from the gathered `lesson_state` rows plus the "updated since you read
/// this" flag (FORMAT.md §3).
pub struct LessonRow {
    pub lesson_id: String,
    pub title: String,
    pub tags: Vec<String>,
    pub read: bool,
    /// Read date (`%Y-%m-%d`) once read.
    pub read_at: Option<String>,
    /// Read *before* the last content edit.
    pub updated: bool,
}

/// The trailing action button of a lesson row: `(icon, label)` — the Read
/// tab renders "Read" / "Close", the Courses tab a plain "Read" jump to the
/// Read tab.
pub type LessonAction = (&'static str, &'static str);

/// The status badge of one lesson row: `read` / `unread` / `updated`.
pub fn lesson_status_badge(ui: &mut egui::Ui, p: &super::theme::Palette, lesson: &LessonRow) {
    let (label, color) = if !lesson.read {
        ("unread", p.near)
    } else if lesson.updated {
        ("updated", p.near)
    } else {
        ("read", p.correct)
    };
    super::charts::badge(ui, label, color, p);
}

/// The status badge **plus** the read date, inline. Shared by the reading
/// view's header (a wide row) so the status vocabulary stays in one
/// place; [`lesson_row`] splits them on narrow windows instead.
pub fn lesson_badges(ui: &mut egui::Ui, p: &super::theme::Palette, lesson: &LessonRow) {
    lesson_status_badge(ui, p, lesson);
    if let Some(date) = &lesson.read_at {
        ui.weak(format!("read {date}"));
    }
}

/// Which control of a lesson row was clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LessonRowClick {
    /// The trailing action button (Read / Close) fired.
    pub action: bool,
    /// A read row's direct "mark as unread" toggle fired.
    pub unread: bool,
}

/// Render one lesson row: status badge (`read` / `unread` / `updated`),
/// the read date, title, id, tags and — when `action` is `Some` — the
/// trailing button. Read rows additionally carry a direct **mark as
/// unread** toggle (a counter-clockwise arrow), so unmarking never
/// requires opening the reading view. Returns which control was clicked.
pub fn lesson_row(
    ui: &mut egui::Ui,
    p: &super::theme::Palette,
    lesson: &LessonRow,
    action: Option<LessonAction>,
) -> LessonRowClick {
    let mut clicks = LessonRowClick::default();
    // The trailing actions (the Read/Close button plus, on read rows,
    // the unread toggle) keep a width-capped column *beside* them on
    // wide rows — a long title wraps instead of pushing them past the
    // card edge. When that cap would squeeze the title into a sliver
    // the actions drop onto their own right-aligned row instead (the
    // shared drop-down pattern).
    const ACTIONS_ROW_MIN: f32 = 520.0;
    let actions_own_row = ui.available_width() < ACTIONS_ROW_MIN;
    let reserve = if actions_own_row || action.is_none() {
        0.0
    } else {
        130.0 + if lesson.read { 36.0 } else { 0.0 }
    };
    let mut actions = |ui: &mut egui::Ui| {
        // Right-to-left: the action button ends up rightmost, the
        // unread toggle left of it.
        if let Some((icon, label)) = action
            && ui.small_button(format!("{icon}  {label}")).clicked()
        {
            clicks.action = true;
        }
        if lesson.read {
            let resp = ui
                .small_button(egui_phosphor::regular::ARROW_COUNTER_CLOCKWISE)
                .on_hover_text("Mark as unread");
            if resp.clicked() {
                clicks.unread = true;
            }
        }
    };
    // The read date beside the badge eats ~110 pt before the title even
    // starts — on a phone that pushes the title into a sliver and the
    // whole row reads crooked. Below the threshold the date joins the
    // meta row *under* the title (full title width, the date sitting
    // beside the tags) instead.
    const DATE_META_MIN: f32 = 560.0;
    let date_inline = ui.available_width() >= DATE_META_MIN;
    ui.horizontal(|ui| {
        lesson_status_badge(ui, p, lesson);
        if date_inline && let Some(date) = &lesson.read_at {
            ui.weak(format!("read {date}"));
        }
        ui.vertical(|ui| {
            ui.set_max_width((ui.available_width() - reserve).max(80.0));
            // Title + id + tag chips wrap together as the lesson's first
            // line (the read/unread badge sits left of it). The chips go
            // through `badge_wrapped`: a `Frame`-based badge measures its
            // child at the *remaining* line width, so one landing near the
            // line's end would collapse to one character per line instead
            // of wrapping whole.
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(&lesson.title).color(p.text));
                ui.weak(format!("· {}", lesson.lesson_id));
                if !date_inline && let Some(date) = &lesson.read_at {
                    ui.add_space(2.0);
                    ui.weak(format!("read {date}"));
                }
                for tag in &lesson.tags {
                    ui.add_space(2.0);
                    super::charts::badge_wrapped(ui, tag, p.weak_text, p);
                }
            });
        });
        if !actions_own_row {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                actions(ui);
            });
        }
    });
    if actions_own_row {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                actions(ui);
            });
        });
    }
    clicks
}

/// Horizontal breathing room for a table body: wraps the grid (or scroll
/// area) so the striped rows and cell text stop short of the enclosing
/// card's border instead of touching it.
///
/// A margin frame rather than horizontal spacers: a nested `ScrollArea`
/// inside a horizontal layout can't measure its desired height (the row
/// height depends on the child and vice versa), which clamps it to ~one
/// row. A frame keeps the vertical layout intact.
pub fn table_padding(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 0))
        .show(ui, |ui| add(ui));
}

/// Render the input widgets for one exercise's kind.
///
/// Returns `true` when a **single-choice** kind (`multiple_choice`,
/// `true_false`) had a pick *change* this frame (mouse) — under the fast
/// cycle the app may submit on it directly. Consumes `focus_pending`: the
/// text kinds request keyboard focus on their first answer field once, so
/// typing can start without a click (DECISIONS "Exercise cycle").
pub fn exercise_widgets(
    ui: &mut egui::Ui,
    app: &mut LearnApp,
    exercise: &Exercise,
    display: DisplayOrder<'_>,
    inputs: &mut AnswerInputs,
    flashcard_revealed: &mut bool,
    focus_pending: &mut bool,
) -> bool {
    let mut pick = false;
    match &exercise.kind {
        ExerciseKind::MultipleChoice { options, .. } => {
            choice_widget(ui, options, display, inputs, &mut pick);
        }
        ExerciseKind::MultiSelect { options, .. } => {
            multi_select_widget(ui, options, display, inputs);
        }
        ExerciseKind::TrueFalse { .. } => {
            ui.horizontal(|ui| {
                let t = ui.radio_value(&mut inputs.bool_answer, Some(true), "True");
                let f = ui.radio_value(&mut inputs.bool_answer, Some(false), "False");
                pick = t.changed() || f.changed();
            });
        }
        ExerciseKind::Numeric { unit, .. } => numeric_widget(ui, unit, inputs, focus_pending),
        ExerciseKind::FillBlank { slots, .. } => {
            fill_blank_widget(ui, slots, inputs, focus_pending)
        }
        ExerciseKind::FreeText { multiline, .. } => {
            free_text_widget(ui, inputs, focus_pending, *multiline)
        }
        ExerciseKind::Order { items, .. } => order_widget(ui, items, inputs),
        ExerciseKind::Match { pairs } => match_widget(ui, pairs, display, inputs),
        ExerciseKind::Flashcard { front, back } => {
            flashcard_widget(ui, app, front, back, inputs, flashcard_revealed);
        }
    }
    pick
}

/// `multiple_choice`: one radio per displayed option (display order).
/// Marks `pick` when a selection changed this frame (fast-cycle submit).
fn choice_widget(
    ui: &mut egui::Ui,
    options: &[String],
    display: DisplayOrder<'_>,
    inputs: &mut AnswerInputs,
    pick: &mut bool,
) {
    let identity: Vec<usize> = (0..options.len()).collect();
    let order: &[usize] = display.options.unwrap_or(&identity);
    for &idx in order {
        // Safety of the index: the engine builds display orders from option counts.
        let Some(option) = options.get(idx) else {
            continue;
        };
        let resp = ui.radio_value(
            &mut inputs.selected_option,
            Some(order.position(idx)),
            option,
        );
        if resp.changed() {
            *pick = true;
        }
    }
}

/// `multi_select`: a checkbox per displayed option.
fn multi_select_widget(
    ui: &mut egui::Ui,
    options: &[String],
    display: DisplayOrder<'_>,
    inputs: &mut AnswerInputs,
) {
    let identity: Vec<usize> = (0..options.len()).collect();
    let order: &[usize] = display.options.unwrap_or(&identity);
    for &idx in order {
        let Some(option) = options.get(idx) else {
            continue;
        };
        let pos = order.position(idx);
        let mut checked = inputs.selected_options.contains(&pos);
        if ui.checkbox(&mut checked, option).changed() {
            if checked {
                inputs.selected_options.push(pos);
            } else {
                inputs.selected_options.retain(|&p| p != pos);
            }
        }
    }
}

/// `numeric`: a text field; a non-numeric entry keeps Submit disabled.
/// Takes keyboard focus once when `focus_pending` (fast cycle).
fn numeric_widget(
    ui: &mut egui::Ui,
    unit: &Option<String>,
    inputs: &mut AnswerInputs,
    focus_pending: &mut bool,
) {
    let hint = unit.as_deref().unwrap_or("number");
    let parsed = inputs.numeric_input.trim().parse::<f64>().ok();
    let resp = ui.add(
        egui::TextEdit::singleline(&mut inputs.numeric_input)
            .hint_text(format!("number{hint}"))
            .desired_width(220.0),
    );
    if *focus_pending {
        resp.request_focus();
        *focus_pending = false;
    }
    if !inputs.numeric_input.trim().is_empty() && parsed.is_none() {
        ui.weak("→ a number, e.g. 42.5");
    }
}

/// `fill_blank`: one text field per slot. The prompt shows `___` blanks
/// ([`Exercise::display_prompt`](learn_core::model::course::Exercise::display_prompt));
/// the fields are labelled "Answer" (single) / "Answer 1…N" (multiple) in
/// the order their blanks appear in the prompt. The **first** slot takes
/// keyboard focus once when `focus_pending` (fast cycle).
fn fill_blank_widget(
    ui: &mut egui::Ui,
    slots: &[learn_core::model::course::FillBlankSlot],
    inputs: &mut AnswerInputs,
    focus_pending: &mut bool,
) {
    for i in 0..slots.len() {
        // ExerciseUi::new seeds one entry per slot; a mismatch means stale
        // state — re-pad defensively.
        if inputs.fill_blanks.len() <= i {
            inputs.fill_blanks.push(String::new());
        }
        let label = if slots.len() > 1 {
            format!("Answer {}", i + 1)
        } else {
            "Answer".to_string()
        };
        ui.horizontal(|ui| {
            ui.label(format!("{label}:"));
            let resp = ui.add(
                egui::TextEdit::singleline(&mut inputs.fill_blanks[i])
                    .hint_text(&label)
                    .desired_width(240.0),
            );
            if *focus_pending {
                resp.request_focus();
                *focus_pending = false;
            }
        });
    }
}

/// `free_text`: the author-chosen input shape (FORMAT.md §4).
/// `multiline = true` (the default) renders a multi-line field — plain
/// Enter types newlines, Ctrl/Cmd+Enter submits (wired by the session
/// screen). `multiline = false` renders a single-line field — plain Enter
/// submits, like every other text kind. Takes keyboard focus once when
/// `focus_pending` (fast cycle).
fn free_text_widget(
    ui: &mut egui::Ui,
    inputs: &mut AnswerInputs,
    focus_pending: &mut bool,
    multiline: bool,
) {
    let resp = if multiline {
        ui.add(
            egui::TextEdit::multiline(&mut inputs.free_text)
                .hint_text("Your answer")
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        )
    } else {
        ui.add(
            egui::TextEdit::singleline(&mut inputs.free_text)
                .hint_text("Your answer")
                .desired_width(f32::INFINITY),
        )
    };
    if *focus_pending {
        resp.request_focus();
        *focus_pending = false;
    }
}

/// The `order` widget's drag-and-drop state — kept in egui's `Data` map
/// (keyed by the widget's id) so it survives across frames: one entry
/// records the row being dragged (by canonical item index, plus where the
/// press landed and the row position the drag started from), the other
/// the per-row handle rects the live reorder measures its pitch against
/// (the previous frame's geometry).
#[derive(Clone, Default)]
struct OrderDnd {
    /// The canonical index of the row being dragged.
    drag_item: Option<usize>,
    /// The row position the drag's press landed on — the target position
    /// is computed as `anchor + round(pointer Δ / row pitch)`.
    drag_anchor: Option<usize>,
    /// Where the drag's press landed.
    drag_origin: Option<egui::Pos2>,
    /// One handle rect per row (row index → rect).
    handles: Vec<egui::Rect>,
}

/// `order`: one row per item with a **drag handle** at the start of every
/// row — press and drag to reorder (the arrangement is stored as canonical
/// item indices, submitted as item strings). The target row follows the
/// pointer in whole row pitches (rounded), so the dragged row tracks the
/// gesture without ping-ponging between two positions while held.
fn order_widget(ui: &mut egui::Ui, items: &[String], inputs: &mut AnswerInputs) {
    let len = inputs.order_current.len();
    let id = ui.scope_id().with("order-dnd");
    // Clone-in / clone-out: the `Data` map hands out references tied to
    // its own borrow, and the drag spans the whole render below.
    let mut dnd: OrderDnd = ui.ctx().data_mut(|d| d.get_temp(id)).unwrap_or_default();
    if dnd.handles.len() != len {
        dnd.handles.resize(len, egui::Rect::NOTHING);
    }

    for pos in 0..len {
        let label = inputs
            .order_current
            .get(pos)
            .and_then(|&i| items.get(i))
            .map(String::as_str)
            .unwrap_or("?");
        ui.horizontal(|ui| {
            // The handle leads the row: the grab target sits where the
            // gesture starts, not past the item's text.
            let resp = ui
                .add(
                    egui::Button::new(egui_phosphor::regular::HAND_GRABBING)
                        .small()
                        .frame(true),
                )
                .on_hover_text("Drag to reorder");
            dnd.handles[pos] = resp.rect;
            // A *drag-only* widget over the button's rect (a second id):
            // the button's click sense would postpone the drag decision
            // until the pointer moved past the click distance, so the
            // pickup would lag the gesture. Pure drag senses fire on the
            // press frame itself.
            let drag = ui.interact(resp.rect, resp.id.with("dnd-drag"), egui::Sense::drag());
            if drag.drag_started() {
                dnd.drag_item = inputs.order_current.get(pos).copied();
                dnd.drag_anchor = Some(pos);
                dnd.drag_origin = ui.input(|i| i.pointer.latest_pos());
            }
            ui.label(format!("{}.", pos + 1));
            ui.label(label);
        });
    }

    // Release ends the drag.
    if dnd.drag_item.is_some() && !ui.input(|i| i.pointer.button_down(egui::PointerButton::Primary))
    {
        dnd.drag_item = None;
        dnd.drag_anchor = None;
        dnd.drag_origin = None;
    }
    // Live reorder: the dragged row moves to `anchor + round(pointer Δ /
    // pitch)` — the pointer's whole-row displacement from the press point,
    // rounded. Rounding (instead of a nearest-handle search) is what stops
    // the flicker: a nearest-handle target flips back and forth between
    // the two adjacent rows while the pointer rests between them, while a
    // rounded displacement is stable until the gesture travels a whole
    // pitch. Sub-pitch movement rounds to zero, so a bare press never
    // reorders.
    if let (Some(item), Some(anchor), Some(origin)) =
        (dnd.drag_item, dnd.drag_anchor, dnd.drag_origin)
        && let Some(pointer) = ui.input(|i| i.pointer.latest_pos())
    {
        let pitch = dnd
            .handles
            .get(1)
            .zip(dnd.handles.first())
            .map_or(f32::INFINITY, |(b, a)| (b.center().y - a.center().y).abs());
        if pitch.is_finite() && pitch > 0.0 {
            let shift = ((pointer.y - origin.y) / pitch).round() as isize;
            let desired = (anchor as isize + shift).clamp(0, len as isize - 1) as usize;
            let mut pos = inputs
                .order_current
                .iter()
                .position(|&i| i == item)
                .unwrap_or(desired);
            while pos < desired {
                inputs.order_current.swap(pos, pos + 1);
                pos += 1;
            }
            while pos > desired {
                inputs.order_current.swap(pos, pos - 1);
                pos -= 1;
            }
        }
    }
    ui.ctx().data_mut(|d| {
        d.insert_temp(id, dnd.clone());
    });
}

/// `match`: one dropdown per displayed left, offering every displayed right.
fn match_widget(
    ui: &mut egui::Ui,
    pairs: &[learn_core::model::course::MatchPair],
    display: DisplayOrder<'_>,
    inputs: &mut AnswerInputs,
) {
    let (Some(lefts), Some(rights)) = (display.lefts, display.rights) else {
        return; // not served through the engine — nothing to show.
    };
    for (lpos, &lidx) in lefts.iter().enumerate() {
        let Some(left) = pairs.get(lidx) else {
            continue;
        };
        let chosen = inputs.match_choices.get(lpos).copied().flatten();
        let selected_text = chosen
            .and_then(|rpos| rights.get(rpos))
            .and_then(|&ridx| pairs.get(ridx))
            .map(|p| p.right.clone())
            .unwrap_or_else(|| "— choose —".to_string());
        ui.horizontal(|ui| {
            ui.add_sized([240.0, 0.0], egui::Label::new(&left.left));
            egui::ComboBox::from_id_salt(("match-right", lpos))
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    for (rpos, &ridx) in rights.iter().enumerate() {
                        let Some(right) = pairs.get(ridx) else {
                            continue;
                        };
                        if ui
                            .selectable_label(chosen == Some(rpos), &right.right)
                            .clicked()
                            && let Some(slot) = inputs.match_choices.get_mut(lpos)
                        {
                            *slot = Some(rpos);
                        }
                    }
                });
        });
    }
}

/// `flashcard`: front → *Reveal* → back + self-grade buttons (the grade
/// buttons submit directly; no Submit row).
#[allow(clippy::too_many_arguments)]
fn flashcard_widget(
    ui: &mut egui::Ui,
    app: &mut LearnApp,
    front: &str,
    back: &str,
    inputs: &mut AnswerInputs,
    revealed: &mut bool,
) {
    app.markdown(ui, front);
    ui.add_space(6.0);
    if !*revealed {
        if ui.button("Reveal").clicked() {
            *revealed = true;
        }
        return;
    }
    app.markdown(ui, back);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        for (label, rating) in [
            ("Again", Rating::Again),
            ("Hard", Rating::Hard),
            ("Good", Rating::Good),
            ("Easy", Rating::Easy),
        ] {
            if ui.button(label).clicked() {
                inputs.self_grade = Some(rating);
            }
        }
    });
}

/// Position of `idx` in a display order (the engine always builds these from
/// full permutations, so a miss means stale state — treated as "nowhere").
trait PositionOf {
    fn position(&self, idx: usize) -> usize;
}

impl PositionOf for [usize] {
    fn position(&self, idx: usize) -> usize {
        self.iter().position(|&i| i == idx).unwrap_or(usize::MAX)
    }
}

/// The answer-key line with `free_text`'s extra accepted forms under a
/// fold: `parts` (from `correct_answer_parts`) renders its first entry on
/// the labelled line — monospace, wrapping like every answer line — and
/// the remaining candidates collect under a collapsed "N more accepted
/// forms" header, one per line. Shared by the feedback card's "correct
/// answer:" and the exercise's "Show answer" aid so both surfaces render
/// the key identically.
pub(crate) fn answer_line_with_alternates(ui: &mut egui::Ui, label: &str, parts: &[String]) {
    let Some((first, rest)) = parts.split_first() else {
        return;
    };
    ui.horizontal(|ui| {
        ui.weak(label);
        // Wrapping: a long answer (a free-text model answer, a match
        // board) must not run past the card edge on a phone.
        ui.add(egui::Label::new(egui::RichText::new(first.clone()).monospace()).wrap());
    });
    if rest.is_empty() {
        return;
    }
    ui.add_space(2.0);
    egui::collapsing_header::CollapsingHeader::new(format!(
        "{} more accepted form{}",
        rest.len(),
        if rest.len() == 1 { "" } else { "s" }
    ))
    .default_open(false)
    .show(ui, |ui| {
        for part in rest {
            ui.add(egui::Label::new(egui::RichText::new(part.clone()).monospace()).wrap());
            ui.add_space(2.0);
        }
    });
}
