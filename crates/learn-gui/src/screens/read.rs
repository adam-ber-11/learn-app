//! The Read tab (FORMAT.md §3): where lessons are *read*.
//!
//! Two modes:
//!
//! - **List mode** (no lesson open): the continue-reading shortcut (the
//!   first unread lesson) sharing a row with the Expand all / Collapse
//!   all toolbar — the shortcut's column is width-capped (the "next
//!   unread" text truncates), and windows too narrow for both drop the
//!   toolbar onto its own right-aligned row — and one collapsible card
//!   per course with lessons (header + `k/N read` badge, a caret per
//!   card), listing its lessons through the shared row widget (read /
//!   unread / updated badges, read date).
//! - **Reading view** (a lesson open): the lesson spans the whole window —
//!   a header row (title, course, status badges, mark-read/unread, close)
//!   that folds to a one-line strip via its caret button so the body gets
//!   the whole viewport, and a body scroll area filling everything below
//!   it — the same full-panel idiom the Exercise tab's exercise view uses.
//!
//! The row rendering is shared with the Courses tab's lessons section
//! ([`widgets::lesson_row`]); the read state comes from the gathered
//! snapshot, so every screen agrees on what is read.

use eframe::egui;
use egui::{RichText, vec2};

use learn_core::hash::lesson_content_hash;
use learn_core::model::progress::lesson_key;

use super::super::app::LearnApp;
use super::super::charts::badge_wrapped;
use super::super::theme;
use super::super::widgets::{self, LessonRow};
use super::courses::CourseInfo;

impl LearnApp {
    /// The Read tab: the grouped lesson list, or the full-window reading
    /// view of the open lesson.
    pub(crate) fn read_screen(&mut self, ui: &mut egui::Ui) {
        // Esc closes the reader wherever it is open.
        if self.read_open.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.read_open = None;
        }

        // The open lesson wins the whole screen; a lesson that vanished
        // from its course file (removed / renamed by a merge) closes it.
        let open = self.read_open.clone();
        if let Some((course_id, lesson_id)) = &open {
            let known = self
                .courses
                .iter()
                .find(|c| c.meta.id == *course_id)
                .and_then(|c| c.lesson(lesson_id))
                .is_some();
            if known {
                self.read_view(ui, course_id, lesson_id);
                return;
            }
            self.read_open = None;
        }
        self.read_list(ui);
    }

    /// The full-window reading view of one lesson: header row (title,
    /// course, status badges, mark-read/unread, close — foldable to a
    /// one-line strip via the caret button), and a body scroll area
    /// filling everything below it. The auto-mark rule:
    /// *reaching* the bottom marks the lesson read, once per open (a
    /// lesson that fits the viewport without scrolling is already at its
    /// bottom); a manual unmark consumes the edge for this open, so it
    /// sticks — the edge re-arms only when the reader scrolls back off the
    /// bottom or the lesson is reopened (FORMAT.md §3).
    fn read_view(&mut self, ui: &mut egui::Ui, course_id: &str, lesson_id: &str) {
        let p = self.palette;
        let key = lesson_key(course_id, lesson_id);

        // Owned content: the closures below borrow `self` mutably, and a
        // borrow of `self.courses` would clash with that.
        let (course_title, lesson) = {
            let course = self
                .courses
                .iter()
                .find(|c| c.meta.id == course_id)
                .expect("checked in read_screen");
            let lesson = course
                .lesson(lesson_id)
                .expect("checked in read_screen")
                .clone();
            (course.meta.title.clone(), lesson)
        };
        let gathered = match self.gathered() {
            Ok(g) => g,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        let read_row = gathered
            .snapshot
            .lessons
            .iter()
            .find(|l| l.lesson_key == key);
        let read = read_row.is_some();
        let read_at = read_row.map(|l| l.read_at.format("%Y-%m-%d").to_string());
        let current_hash = self
            .content_hashes
            .get(&key)
            .cloned()
            .unwrap_or_else(|| lesson_content_hash(&lesson));
        let updated = read_row.is_some_and(|l| l.content_hash != current_hash);
        let row = LessonRow {
            lesson_id: lesson.id.clone(),
            title: lesson.title.clone(),
            tags: lesson.tags.clone(),
            read,
            read_at: read_at.clone(),
            updated,
        };

        // ---- header: title + course + status badges | actions.
        // The title column is width-capped to leave room for the action
        // buttons (Close + the mark button, plus the secondary "Mark as
        // unread" of a read *and* updated lesson): long titles wrap beside
        // the buttons instead of sliding underneath them. When that cap
        // would squeeze the title into a sliver the buttons drop onto
        // their own right-aligned row instead (the shared drop-down
        // pattern). Folded (`read_header_folded`), the header shrinks to
        // one strip — title + Close — and the fold caret is the group's
        // leftmost button either way.
        let folded = self.read_header_folded;
        let actions_w = if folded {
            140.0
        } else {
            280.0 + if read && updated { 140.0 } else { 0.0 }
        };
        let title_w = (ui.available_width() - actions_w).max(120.0);
        let actions_own_row = !folded && ui.available_width() - actions_w < 240.0;
        let title_column = |ui: &mut egui::Ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(&lesson.title)
                        .strong()
                        .color(p.text)
                        .size(16.0),
                );
                ui.label(RichText::new(format!("· {course_title}")).weak().size(15.0));
            });
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                widgets::lesson_badges(ui, &p, &row);
                ui.add_space(4.0);
                ui.weak(format!("· {course_id} · {lesson_id}"));
            });
        };
        let mut fold_toggle = false;
        let mut actions = |ui: &mut egui::Ui| {
            // Right-to-left: the fold caret lands leftmost, Close left of
            // the mark button (the native picker's [primary][cancel]
            // placement).
            let glyph = if folded {
                egui_phosphor::regular::CARET_DOWN
            } else {
                egui_phosphor::regular::CARET_UP
            };
            let tooltip = if folded {
                "Expand the lesson header"
            } else {
                "Fold the lesson header (give the text more room)"
            };
            if ui.small_button(glyph).on_hover_text(tooltip).clicked() {
                fold_toggle = true;
            }
            if folded {
                // The folded strip's only other control: Close.
                let close = ui.small_button(format!("{}  Close", egui_phosphor::regular::X));
                if close.clicked() {
                    self.open_lesson(None);
                }
                return;
            }
            let close = ui.small_button(format!("{}  Close", egui_phosphor::regular::X));
            if close.clicked() {
                self.open_lesson(None);
                return;
            }
            let already_read = read && !updated;
            let label = if read && updated {
                "Mark as read (refresh)"
            } else if read {
                "Mark as unread"
            } else {
                "Mark as read"
            };
            if widgets::primary_button(ui, &p, label, vec2(170.0, 28.0), true) {
                self.set_lesson_read(course_id, lesson_id, !already_read);
                if already_read {
                    // A manual unmark consumes the auto-mark edge for
                    // this open: the reader must be scrolled back off
                    // the bottom (or reopened) to arm it again.
                    self.read_auto_marked = true;
                }
            }
            // A read *and updated* lesson's primary button refreshes
            // the hash — unmarking stays reachable next to it.
            if read && updated {
                let resp = ui
                    .add(egui::Button::new("Mark as unread").small())
                    .on_hover_text("Drop the read row without refreshing the hash");
                if resp.clicked() {
                    self.set_lesson_read(course_id, lesson_id, false);
                    self.read_auto_marked = true;
                }
            }
        };
        if folded {
            // The folded strip: the title wraps in a width-capped column
            // beside the caret + Close group.
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width(title_w);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(&lesson.title)
                                .strong()
                                .color(p.text)
                                .size(16.0),
                        );
                        ui.label(RichText::new(format!("· {course_title}")).weak().size(15.0));
                    });
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    actions(ui);
                });
            });
        } else if actions_own_row {
            title_column(ui);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    actions(ui);
                });
            });
        } else {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_max_width(title_w);
                    title_column(ui);
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                    actions(ui);
                });
            });
        }
        // The closure borrows `self` mutably; the body below borrows it
        // too.
        drop(actions);
        if fold_toggle {
            self.read_header_folded = !folded;
        }
        ui.add_space(8.0);

        // ---- body: fills the viewport, scrolls inside its panel
        let body_h = ui.available_height();
        // The card chrome around the scroll area is its margins (28pt)
        // plus a little padding — reserve them from the body height.
        let inner_h = (body_h - 36.0).max(100.0);
        Self::card(&p).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let out = egui::ScrollArea::vertical()
                .id_salt(format!("lesson-view-{key}"))
                .auto_shrink([false, false])
                .max_height(inner_h)
                .show(ui, |ui| {
                    self.markdown(ui, &lesson.body);
                });
            let viewport_h = out.inner_rect.height();
            let offset = out.state.clamped_offset().y;
            let at_bottom = offset >= out.content_size.y - viewport_h - 1.0;
            // `read_open.is_some()`: the Close button clears `read_open`
            // (and re-arms the edge flag) mid-frame — the `return` inside
            // the header's layout closure only exits that closure — so
            // without this guard the very frame that closes the reader
            // would re-mark a lesson the user just unmarked (a lesson
            // that fits the panel is always "at its bottom").
            if at_bottom && self.read_open.is_some() {
                if !read && !self.read_auto_marked {
                    self.read_auto_marked = true;
                    self.set_lesson_read(course_id, lesson_id, true);
                }
            } else if !at_bottom {
                self.read_auto_marked = false;
            }
        });
    }

    /// List mode: the continue-reading shortcut, the Expand all /
    /// Collapse all toolbar and one collapsible card per course with
    /// lessons.
    fn read_list(&mut self, ui: &mut egui::Ui) {
        let p = self.palette;
        // The header (title + description + the shortcut/toolbar row) folds
        // to a lone caret row so the lesson list keeps the whole viewport;
        // unfolded by default.
        let folded = self.read_list_header_folded;
        let mut fold_toggle = false;
        ui.horizontal(|ui| {
            theme::title_ui(ui, "Read");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::header_fold_button(
                    ui,
                    folded,
                    "Fold the header — give the lesson list more room",
                    "Unfold the header",
                ) {
                    fold_toggle = true;
                }
            });
        });
        if fold_toggle {
            self.read_list_header_folded = !folded;
        }
        if !folded {
            ui.add_space(2.0);
            ui.weak(
                "Theory reading — open a lesson and mark it read, or simply \
                 scroll to its end; read lessons unlock the exercises gated on them.",
            );
            ui.add_space(10.0);
        }

        let data = match self.load_browser() {
            Ok(data) => data,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        let groups: Vec<&CourseInfo> = data
            .courses
            .iter()
            .filter(|c| !c.lessons.is_empty())
            .collect();
        if groups.is_empty() {
            ui.weak("No lessons — course files carry none.");
            return;
        }

        // Continue reading: the first unread lesson in load order, with
        // its course id.
        let mut continue_with: Option<(String, String)> = None;
        if !folded {
            let next_unread: Option<(&str, &widgets::LessonRow)> = groups
                .iter()
                .flat_map(|c| c.lessons.iter().map(move |l| (c.id.as_str(), l)))
                .find(|(_, l)| !l.read);

            // The shortcut and the Expand / Collapse all toolbar (right-aligned,
            // mirroring the Courses tab) share **one row**: the shortcut's
            // column is width-capped so the toolbar always fits beside it (the
            // "next unread" text truncates); windows too narrow for both drop
            // the toolbar onto its own right-aligned row instead of
            // overlapping. The two pieces are closures so both layouts reuse
            // them; the shortcut records its click instead of calling
            // `open_lesson` — that needs all of `self`, while the controls
            // closure holds `&mut self.read_collapsed` for its whole life.
            let read_collapsed = &mut self.read_collapsed;
            let mut controls = |ui: &mut egui::Ui| {
                let clicks = widgets::expand_collapse_buttons(
                    ui,
                    !groups.is_empty(),
                    "Collapse every course's lessons",
                    "Expand every course's lessons",
                );
                if clicks.collapse {
                    *read_collapsed = groups.iter().map(|c| c.id.clone()).collect();
                }
                if clicks.expand {
                    read_collapsed.clear();
                }
            };
            let mut shortcut = |ui: &mut egui::Ui| {
                let Some((course_id, lesson)) = next_unread else {
                    return;
                };
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, &p, "Continue reading", vec2(170.0, 30.0), true)
                    {
                        continue_with = Some((course_id.to_string(), lesson.lesson_id.clone()));
                    }
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "next unread: {course_id} · {}",
                                lesson.lesson_id
                            ))
                            .weak(),
                        )
                        .truncate(),
                    );
                });
            };

            // The toolbar's width (two small buttons + spacing), the
            // shortcut's button, and the "next unread" label's comfortable
            // width: below their sum the two stack instead of squeezing into
            // one row — the label used to truncate to "next unread: englis…"
            // on narrow windows.
            const CONTROLS_RESERVE: f32 = 240.0;
            const SHORTCUT_MIN: f32 = 178.0;
            const LABEL_RESERVE: f32 = 300.0;
            if widgets::toolbar_fits(ui, CONTROLS_RESERVE + SHORTCUT_MIN + LABEL_RESERVE) {
                // One row: cap the shortcut's column so the toolbar always
                // fits beside it.
                let cap = ui.available_width() - CONTROLS_RESERVE;
                ui.horizontal(|ui| {
                    ui.horizontal(|ui| {
                        ui.set_max_width(cap);
                        shortcut(ui);
                    });
                    controls(ui);
                });
            } else {
                ui.horizontal(|ui| shortcut(ui));
                ui.add_space(8.0);
                // The horizontal wrapper bounds the controls' row height —
                // without it the RTL child's `Align::Center` would centre the
                // buttons in the panel's *remaining* height.
                ui.horizontal(|ui| controls(ui));
            }
        }
        ui.add_space(10.0);
        if let Some((course_id, lesson_id)) = continue_with {
            self.open_lesson(Some((course_id, lesson_id)));
        }

        // See the Courses tab: the scrollbar's gutter used to inset the
        // course cards right of the toolbar above; hidden, they keep the
        // full content width (wheel / touch / drag still scroll).
        // The cards' pinned inner width (see the Courses tab): measured
        // above the scroll area, where it is the panel's content width.
        let card_inner_w = (ui.available_width() - 30.0).max(80.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::containers::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                for info in groups {
                    let collapsed = self.read_collapsed.iter().any(|id| id == &info.id);
                    let read_count = info.lessons.iter().filter(|l| l.read).count();
                    LearnApp::pinned_card(&p, card_inner_w, ui, |ui| {
                        // The caret is the only action, so the drop-down
                        // threshold stays low — but the text rows wrap
                        // either way: a long title or tag row used to
                        // inflate the row's intrinsic width and spill the
                        // card past the panel edge on a phone.
                        const ACTIONS_RESERVE: f32 = 40.0;
                        const SIDE_BY_SIDE_MIN: f32 = 420.0;
                        let text_rows = |ui: &mut egui::Ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&info.title).strong().color(p.text).size(15.0),
                                );
                                ui.label(RichText::new(format!("· {}", info.id)).weak().size(15.0));
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                badge_wrapped(
                                    ui,
                                    &format!("{read_count}/{} read", info.lessons.len()),
                                    if read_count == info.lessons.len() {
                                        p.correct
                                    } else {
                                        p.near
                                    },
                                    &p,
                                );
                                // The course's tags sit next to the
                                // read-count badge — the same header
                                // vocabulary the Courses tab uses.
                                for tag in &info.tags {
                                    ui.add_space(4.0);
                                    badge_wrapped(ui, tag, p.weak_text, &p);
                                }
                            });
                        };
                        let actions = |ui: &mut egui::Ui| {
                            let caret = if collapsed {
                                egui_phosphor::regular::CARET_RIGHT
                            } else {
                                egui_phosphor::regular::CARET_DOWN
                            };
                            if ui
                                .add(egui::Button::new(caret).small().frame_when_inactive(false))
                                .clicked()
                            {
                                if collapsed {
                                    self.read_collapsed.retain(|id| id != &info.id);
                                } else if !self.read_collapsed.iter().any(|id| id == &info.id) {
                                    self.read_collapsed.push(info.id.clone());
                                }
                            }
                        };
                        widgets::course_header(
                            ui,
                            ACTIONS_RESERVE,
                            SIDE_BY_SIDE_MIN,
                            text_rows,
                            actions,
                        );

                        if collapsed {
                            return;
                        }
                        ui.add_space(6.0);
                        for lesson in &info.lessons {
                            let open = self
                                .read_open
                                .as_ref()
                                .is_some_and(|(c, l)| *c == info.id && *l == lesson.lesson_id);
                            let action = if open {
                                Some((egui_phosphor::regular::X, "Close"))
                            } else {
                                Some((egui_phosphor::regular::BOOK_OPEN_TEXT, "Read"))
                            };
                            let clicks = widgets::lesson_row(ui, &p, lesson, action);
                            if clicks.action {
                                self.open_lesson(if open {
                                    None
                                } else {
                                    Some((info.id.clone(), lesson.lesson_id.clone()))
                                });
                            }
                            if clicks.unread {
                                // The row's direct unread toggle: no need
                                // to open the reading view.
                                self.set_lesson_read(&info.id, &lesson.lesson_id, false);
                            }
                        }
                    });
                    ui.add_space(8.0);
                }
            });
    }
}
