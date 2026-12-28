//! Headless render tests (M6b/M6c): drive the real [`LearnApp`] through
//! every screen with `egui_kittest` (wgpu backend). The committed PNG
//! baselines under `tests/snapshots/` are the **Linux** rendering: on
//! Linux the frames are compared against them (a layout/render regression
//! fails, not just panics), on other OSes the tests still render, so the
//! module doubles as a GUI smoke test. `LEARN_SNAPSHOTS=overwrite`
//! rebaselines (Linux only) after an intended change; CI and the release
//! gate run `LEARN_SNAPSHOTS=skip` (smoke only — see [`snapshot`]).

use std::path::Path;

use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};

use learn_core::engine::session::{Engine, NextUp};
use learn_core::grading::UserAnswer;
use learn_core::loader;
use learn_core::model::course::{Course, ExerciseKind};
use learn_core::model::progress::Rating;
use learn_core::storage::{ExclusionRepository as _, SqliteExclusions};

use crate::app::{CycleFeedback, ExerciseUi, LearnApp, Phase, PracticeTarget, Screen};
use crate::screens::courses::{MergeDialog, RemoveDialog, RenameDialog};
use crate::theme::ThemeId;

// ---------------------------------------------------------------------------
// one harness at a time
// ---------------------------------------------------------------------------

/// egui#8918: two kittest harnesses rendering **concurrently** on a
/// software adapter (lavapipe on the CI runner, WARP on Windows)
/// intermittently segfaults the test process — no Rust panic, just
/// signal 11 near the end of the run. The issue's isolation table
/// reproduces it with trivial harnesses (no application code) and
/// narrows the fault to concurrent rendering through the egui test
/// stack; its workaround — one harness at a time — is what this lock
/// implements. (Poison-tolerant on purpose: a panicking render test
/// must not cascade into every later test.)
static RENDER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Takes [`RENDER_LOCK`] for the enclosing test — the first statement of
/// every render test. The guard is declared first, hence dropped last,
/// so the harness is gone before the next test's harness is built.
macro_rules! one_harness_at_a_time {
    () => {
        let _harness_lock = RENDER_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    };
}

/// A lessons row's "Read" button: identified by its glyph + two spaces +
/// "Read" — the nav item carries a *different* glyph and three spaces, so
/// the needle never matches it.
fn click_read_button(harness: &mut Harness<LearnApp>) {
    let needle = format!("{}  Read", egui_phosphor::regular::BOOK_OPEN_TEXT);
    harness
        .query_all_by_label_contains(&needle)
        .next()
        .expect("a Read button")
        .click();
}

/// The count of lessons-row "Read" buttons on screen (same needle as
/// [`click_read_button`]).
fn read_button_count(harness: &Harness<LearnApp>) -> usize {
    let needle = format!("{}  Read", egui_phosphor::regular::BOOK_OPEN_TEXT);
    harness.query_all_by_label_contains(&needle).count()
}

/// Unfold course-card sections — the lessons list and the exercises
/// table start **folded** (DECISIONS "Snapshot baselines" era field
/// report), so tests that inspect a card's contents open them first.
fn open_sections(harness: &mut Harness<LearnApp>, course_ids: &[&str], sections: &[&str]) {
    let state = harness.state_mut();
    for id in course_ids {
        for section in sections {
            state
                .course_sections_open
                .push(((*id).to_owned(), (*section).to_owned()));
        }
    }
}

/// The `CARET_RIGHT` button whose centre sits on the row at `y` — the
/// section fold carets share the glyph with collapsed course cards'
/// expand carets, so the row's y picks the right one.
fn fold_caret_on_row<'a>(
    harness: &'a Harness<'a, LearnApp>,
    y: f32,
) -> Option<egui_kittest::Node<'a>> {
    harness
        .query_all_by_label_contains(egui_phosphor::regular::CARET_RIGHT)
        .find(|n| (n.rect().center().y - y).abs() < 12.0)
}

fn fixture_courses() -> Vec<Course> {
    ["math.toml", "english.toml"]
        .iter()
        .map(|f| {
            loader::load_file(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../courses")
                    .join(f),
            )
            .expect("fixture course")
        })
        .collect()
}

fn temp_db(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("learn_render_{tag}_{}.db", uuid::Uuid::new_v4()))
}

/// The courses directory for render tests: the tests never add/remove
/// files (only the dialogs read it) — the system temp dir is fine.
fn temp_courses_dir() -> std::path::PathBuf {
    std::env::temp_dir()
}

/// The wall-clock instant + local offset every render test pins to: the
/// committed PNG baselines were captured on 2026-12-20 at +01:00, and the
/// Progress/Courses screens bucket attempts by *local* calendar day and
/// count due rows against `now` — an unpinned clock makes the snapshots
/// match only on the capture day (and only on machines at that offset).
/// Same idea as the per-test `session_seed` pins below.
fn pinned_clock() -> (chrono::DateTime<chrono::Utc>, chrono::FixedOffset) {
    let now = chrono::DateTime::parse_from_rfc3339("2026-12-20T12:00:00+01:00")
        .expect("test clock parses")
        .with_timezone(&chrono::Utc);
    let offset = chrono::FixedOffset::east_opt(3600).expect("utc+1 offset");
    (now, offset)
}

/// [`LearnApp::new`] with the render-test clock pinned — every harness in
/// this module builds through it so the snapshots stay date- and
/// machine-independent.
fn app(courses: Vec<Course>, db: std::path::PathBuf) -> LearnApp {
    let mut app = LearnApp::new(courses, db, temp_courses_dir());
    app.test_clock = Some(pinned_clock());
    app
}

/// One plausible answer per kind (grading correctness is irrelevant here —
/// the dashboard just needs a varied attempt log).
fn seed_answer(next: &NextUp) -> UserAnswer {
    match &next.exercise.kind {
        ExerciseKind::MultipleChoice { .. } => UserAnswer::Choice(0),
        ExerciseKind::MultiSelect { .. } => UserAnswer::Choices(vec![0]),
        ExerciseKind::TrueFalse { answer } => UserAnswer::Bool(*answer),
        ExerciseKind::Numeric { answer, .. } => UserAnswer::Number(*answer),
        ExerciseKind::FillBlank { slots, .. } => UserAnswer::Texts(
            slots
                .iter()
                .map(|s| s.answers.first().cloned().unwrap_or_default())
                .collect(),
        ),
        ExerciseKind::FreeText { answers, .. } => UserAnswer::Texts(answers.clone()),
        ExerciseKind::Order { items, .. } => UserAnswer::Order(items.clone()),
        ExerciseKind::Match { pairs } => {
            UserAnswer::Match(pairs.iter().map(|p| p.right.clone()).collect())
        }
        ExerciseKind::Flashcard { .. } => UserAnswer::SelfGrade(Rating::Good),
    }
}

/// The fully-correct [`UserAnswer`] for any exercise kind — the engine
/// tests' `answer_for`, ported for the render tests' scripted sessions
/// (the early-badge test needs a *correct* introduction: a wrong one
/// repeats the exercise instead of moving on).
fn canonical_answer(exercise: &learn_core::model::course::Exercise) -> UserAnswer {
    match &exercise.kind {
        ExerciseKind::MultipleChoice { options, answer } => {
            let idx = options
                .iter()
                .position(|o| o == answer)
                .expect("answer is one of the options");
            UserAnswer::Choice(idx)
        }
        ExerciseKind::MultiSelect { options, answers } => UserAnswer::Choices(
            answers
                .iter()
                .map(|a| {
                    options
                        .iter()
                        .position(|o| o == a)
                        .expect("answer is one of the options")
                })
                .collect(),
        ),
        ExerciseKind::TrueFalse { answer } => UserAnswer::Bool(*answer),
        ExerciseKind::Numeric { answer, .. } => UserAnswer::Number(*answer),
        ExerciseKind::FillBlank { slots, .. } => UserAnswer::Texts(
            slots
                .iter()
                .map(|s| s.answers.first().cloned().unwrap_or_default())
                .collect(),
        ),
        ExerciseKind::FreeText { answers, .. } => UserAnswer::Texts(answers.clone()),
        ExerciseKind::Order { answer, .. } => UserAnswer::Order(answer.clone()),
        ExerciseKind::Match { pairs } => {
            UserAnswer::Match(pairs.iter().map(|p| p.right.clone()).collect())
        }
        ExerciseKind::Flashcard { .. } => UserAnswer::SelfGrade(Rating::Good),
    }
}

/// Play short sessions across several calendar days so the Progress screen
/// has heatmap cells, streaks and forecast bars to draw.
fn seed(courses: &[Course], db: &Path) {
    use chrono::{TimeZone, Utc};
    let mut engine = Engine::new(courses.to_vec(), Some(db))
        .expect("engine")
        .with_seed(11);
    let base = Utc.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap();
    for day in 0..10i64 {
        engine.set_now(base + chrono::Duration::days(day));
        engine.begin_session().expect("begin session");
        let plays = 2 + (day % 3) as usize;
        for _ in 0..plays {
            match engine.next().expect("next") {
                Some(next) => {
                    let answer = seed_answer(&next);
                    let _ = engine.submit(&answer, day % 4 == 0); // occasional hint
                }
                None => break,
            }
        }
        // Sessions last a few minutes, so History's Duration column shows
        // real durations rather than 0s.
        engine.set_now(base + chrono::Duration::days(day) + chrono::Duration::minutes(3));
        engine.end_session().expect("end session");
    }

    // Rename the (random UUID) session ids to deterministic ones: the
    // History table renders the first 8 characters, so random ids made the
    // snapshot comparison differ on every run.
    let conn = rusqlite::Connection::open(db).expect("reopen seed db");
    // The rename swaps ids on two tables; with the FK check off the
    // intermediate dangling state is fine.
    conn.pragma_update(None, "foreign_keys", "OFF")
        .expect("fk off");
    let mut stmt = conn
        .prepare("SELECT id FROM sessions ORDER BY started_at, id")
        .expect("select sessions");
    let ids: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("ids");
    for (i, old) in ids.iter().enumerate() {
        let new = format!("seed{i:04}-0000-4000-8000-000000000000");
        conn.execute(
            "UPDATE sessions SET id = ?2 WHERE id = ?1",
            rusqlite::params![old, new],
        )
        .expect("rename session");
        conn.execute(
            "UPDATE attempts SET session_id = ?2 WHERE session_id = ?1",
            rusqlite::params![old, new],
        )
        .expect("rename attempts");
    }
}

/// Render one frame of `harness` through wgpu. The `LEARN_SNAPSHOTS` env
/// var picks the mode:
///
/// - unset ⇒ **compare**: the frame must match the committed baseline
///   under `tests/snapshots/` within a small pixel tolerance (identical
///   size, ≤ 0.5% differing pixels) — a real layout regression fails the
///   test instead of silently rewriting history. A *missing* baseline
///   self-baselines (bootstraps a new snapshot).
/// - `overwrite` ⇒ **rebaseline**: rewrite the baseline after an intended
///   change.
/// - `skip` ⇒ **smoke**: render + size-assert only, no comparison.
///
/// Comparison and rebaselining happen **on Linux only** — the committed
/// set is its rendering, and the wgpu rasterizers differ beyond the pixel
/// tolerance across backends (Vulkan/llvmpipe vs D3D12/WARP), so one set
/// cannot serve two OSes; on other OSes (and under `skip`, which is what
/// CI and the release gate set) the test just renders, catching panics
/// and layout crashes. The pixel comparison is therefore an **author-local
/// act**: rebaseline with `LEARN_SNAPSHOTS=overwrite cargo test
/// -p learn-gui` and commit the set together with the UI change.
fn snapshot(harness: &mut Harness<LearnApp>, name: &str) {
    harness.step();
    // egui snapshots the style at pass start, so a theme flip applied
    // mid-pass only shows on the *next* pass — step once more so the
    // captured frame is settled.
    harness.step();
    let img = harness.render().expect("headless render");
    assert!(
        img.width() > 100 && img.height() > 100,
        "{name}: rendered too small"
    );

    let mode = std::env::var("LEARN_SNAPSHOTS").unwrap_or_default();
    let linux = cfg!(target_os = "linux");
    if mode == "skip" || !linux {
        // Smoke mode (CI / release gate) or a non-Linux OS: the baselines
        // are the Linux rendering, so nothing else compares or writes.
        if mode == "overwrite" && !linux {
            eprintln!(
                "{name}: LEARN_SNAPSHOTS=overwrite ignored off Linux — \
                 the committed baselines are the Linux rendering"
            );
        }
        return;
    }

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots");
    learn_core::fs::create_dir_all(&dir).expect("snapshots dir");
    let path = dir.join(format!("{name}.png"));
    if mode == "overwrite" || !learn_core::fs::exists(&path) {
        img.save(&path).expect("save snapshot");
        return;
    }

    let (expected_px, width, height) =
        read_png(&path).unwrap_or_else(|e| panic!("reading baseline `{}`: {e}", path.display()));
    assert_eq!(
        (width, height),
        (img.width(), img.height()),
        "{name}: frame size changed — rerun with LEARN_SNAPSHOTS=overwrite \
         if this is intended"
    );
    let got_px: Vec<[u8; 4]> = img.pixels().map(|p| p.0).collect();
    let diff = expected_px
        .chunks(4)
        .zip(&got_px)
        .filter(|(want, got)| *want != **got)
        .count();
    let tolerance = (width as usize * height as usize) / 200; // ≤ 0.5% of pixels
    assert!(
        diff <= tolerance,
        "{name}: {diff} px differ from the baseline (tolerance {tolerance}) — \
         rerun with LEARN_SNAPSHOTS=overwrite if this is intended"
    );
}

/// Decode a committed snapshot PNG into raw RGBA bytes + dimensions.
fn read_png(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    let file = learn_core::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut reader = png::Decoder::new(std::io::BufReader::new(file))
        .read_info()
        .map_err(|e| e.to_string())?;
    let mut buf = vec![
        0u8;
        reader
            .output_buffer_size()
            .ok_or("png decoder reported no output buffer")?
    ];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return Err(format!("unexpected png color type {:?}", info.color_type));
    }
    Ok((buf, info.width, info.height))
}

#[test]
fn renders_every_screen_in_the_default_theme() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("screens");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        // The header's theme ComboBox carries no accessible name of its own.
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    // Study picker (the launch screen).
    snapshot(&mut harness, "exercise-picker-light");

    // A live exercise card: `start_session` *returns* the first phase —
    // the picker path installs it; do the same here. The seed pins the
    // presentation shuffles so the frame is reproducible.
    harness.state_mut().screen = Screen::Exercise;
    harness.state_mut().session_seed = Some(1);
    let phase = harness.state_mut().start_session().expect("start session");
    harness.state_mut().phase = phase;
    // Pin the live session's id: `begin_session` stamps `started_at` from
    // the pinned `test_clock` (pin_engine_clock), but its id is a fresh
    // `Uuid::new_v4()` — and the History snapshot below renders that
    // session as the table's first row, so the random UUID wobbled the
    // frame on every run. Exactly one session is open (seed() closed
    // them all); this test never submits on it, so the engine's
    // in-memory id going stale is harmless.
    let conn = rusqlite::Connection::open(&db).expect("open db to pin session id");
    conn.pragma_update(None, "foreign_keys", "OFF")
        .expect("fk off");
    conn.execute(
        "UPDATE sessions SET id = 'seed9999-0000-4000-8000-000000000000'
         WHERE ended_at IS NULL",
        [],
    )
    .expect("pin the live session id");
    snapshot(&mut harness, "exercise-card-light");

    // Dashboard: cards + heatmap + streaks + forecast.
    harness.state_mut().screen = Screen::Progress;
    snapshot(&mut harness, "progress-light");

    // Scroll down so the due-forecast bar chart is visible (its X-axis
    // labels are clamped into the allocation — wide labels like "overdue"
    // must not bleed past the card edge).
    harness.hover_at(egui::pos2(700.0, 400.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    snapshot(&mut harness, "progress-scrolled-light");
    // Scroll back so the remaining screenshots aren't offset.
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, 300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();

    // Course browser with every course expanded via the "Expand all"
    // button (exercises the multi-expand path), then collapsed again.
    harness.state_mut().screen = Screen::Courses;
    harness.step(); // render the Courses screen so its nodes exist
    harness.get_by_label_contains("Expand all").click();
    harness.step();
    assert_eq!(
        harness.state().expanded_courses.len(),
        2,
        "Expand all opens every match"
    );
    snapshot(&mut harness, "courses-light");
    harness.get_by_label_contains("Collapse all").click();
    harness.step();
    assert!(
        harness.state().expanded_courses.is_empty(),
        "Collapse all clears every course"
    );

    // Session history.
    harness.state_mut().screen = Screen::History;
    snapshot(&mut harness, "history-light");

    // Settings.
    harness.state_mut().screen = Screen::Settings;
    snapshot(&mut harness, "settings-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The header carries the fullscreen toggle in its **top-right corner**
/// (right of the theme switcher): the CORNERS_OUT glyph, and a click
/// must not panic — the native build answers with a viewport command
/// (the window manager owns the effect), the web build with a
/// Fullscreen-API request.
#[test]
fn the_header_carries_a_fullscreen_toggle() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("fullscreen");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);
    harness.step();

    let glyph = egui_phosphor::regular::CORNERS_OUT;
    let rect = harness
        .query_all_by_label_contains(glyph)
        .next()
        .expect("the header's fullscreen toggle")
        .rect();
    // Top-right corner: inside the header band, hard against the right
    // edge (the theme switcher's 14pt inset).
    assert!(rect.max.y <= 60.0, "the toggle left the header: {rect:?}");
    assert!(
        rect.max.x >= 1120.0 - 40.0,
        "the toggle is not in the top-right corner: {rect:?}"
    );
    // The click toggles the viewport command — the headless backend
    // accepts it without a window; the assertion is the absence of a
    // panic on the following frames.
    harness
        .query_all_by_label_contains(glyph)
        .next()
        .expect("the header's fullscreen toggle")
        .click();
    harness.step();
    harness.step();

    learn_core::fs::remove_file(&db).ok();
}

/// The status banner spans the panel's full width and carries its own
/// dismiss button — the fast cycle's sticky result toast has no TTL, so
/// the button is the only way to clear it before the next result.
#[test]
fn the_banner_spans_the_panel_and_carries_a_close_button() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("banner-close");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);
    harness.step();
    harness
        .state_mut()
        .set_message(true, "a banner that spans the panel");
    harness.step();
    harness.step();
    assert!(harness.state().banner.is_some(), "the banner is up");

    // The dismiss X rides the banner's right edge — with the banner
    // pinned to the panel's full width that is the window's right edge
    // (minus the 8 pt inset + the frame's margin), not the message's.
    let dismiss = harness
        .query_all_by_label_contains(egui_phosphor::regular::X)
        .next()
        .expect("the banner's dismiss button");
    assert!(
        dismiss.rect().max.x >= 1120.0 - 40.0,
        "the banner does not span the panel: {:?}",
        dismiss.rect()
    );
    dismiss.click();
    harness.step();
    assert!(
        harness.state().banner.is_none(),
        "the dismiss button clears the banner"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// A course card's sections (the lessons list, the exercises table)
/// start **folded**: an expanded course shows the two section headers
/// with their fold carets and nothing else; the carets unfold each
/// section (and "Expand all" opens them with the course).
#[test]
fn the_course_sections_start_folded() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("sections-folded");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness
        .state_mut()
        .expanded_courses
        .push("math".to_string());
    harness.step();
    harness.step();

    // Folded by default: both section headers render, the table does not.
    let lessons_y = harness
        .query_all_by_label_contains("Lessons (")
        .next()
        .expect("the lessons header")
        .rect()
        .center()
        .y;
    let exercises_y = harness
        .query_all_by_label_contains("Exercises (")
        .next()
        .expect("the exercises header")
        .rect()
        .center()
        .y;
    assert!(
        harness
            .query_all_by_label_contains("review")
            .next()
            .is_none(),
        "the folded exercises section hides its table"
    );
    // Both sections carry a fold caret on their header's row (the card's
    // own expand caret reads CARET_DOWN while the course is expanded,
    // and the *other* course's collapsed card contributes a third
    // CARET_RIGHT elsewhere — the row match picks the section's).
    assert!(
        fold_caret_on_row(&harness, lessons_y).is_some(),
        "the lessons section carries a fold caret"
    );
    assert!(
        fold_caret_on_row(&harness, exercises_y).is_some(),
        "the exercises section carries a fold caret"
    );

    // Unfolding reveals the table. Exercises first: its caret sits
    // *below* the lessons header, so opening it never moves the lessons
    // row (the other order would stale the lessons needle).
    fold_caret_on_row(&harness, exercises_y)
        .expect("the exercises fold caret")
        .click();
    harness.step();
    fold_caret_on_row(&harness, lessons_y)
        .expect("the lessons fold caret")
        .click();
    harness.step();
    harness.step();
    assert_eq!(
        harness.state().course_sections_open.len(),
        2,
        "both carets unfolded their sections"
    );
    assert!(
        harness
            .query_all_by_label_contains("review")
            .next()
            .is_some(),
        "the unfolded exercises section shows its table"
    );
    snapshot(&mut harness, "courses-sections-open-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The exercises table grows with its content but never past ~75% of
/// the window: a long course's table scrolls inside that span instead
/// of stretching its card to the viewport bottom (the 2026-12-28 field
/// report). The tall window makes the cap the binding constraint —
/// uncapped, the area would fill the remaining viewport instead.
#[test]
fn the_exercises_table_caps_at_three_quarters_of_the_window() {
    one_harness_at_a_time!();
    let mut body = String::from("[course]\nid = \"long\"\ntitle = \"Long course\"\n");
    for i in 0..200 {
        body.push_str(&format!(
            "[[exercise]]\nid = \"ex-{i:03}\"\nkind = \"true_false\"\nprompt = \"q {i}\"\nanswer = true\ndifficulty = 1\n"
        ));
    }
    let course = learn_core::loader::load_str(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch.toml"),
        &body,
    )
    .expect("long course");
    let db = temp_db("table-cap");
    seed(std::slice::from_ref(&course), &db);
    let app = app(vec![course], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 2400.0))
        .build_eframe(|_cc| app);
    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness
        .state_mut()
        .expanded_courses
        .push("long".to_string());
    open_sections(&mut harness, &["long"], &["exercises"]);
    harness.step();
    harness.step();

    let img = harness.render().expect("headless render");
    let p = harness.state().palette;
    // The card's left border column: the last y painted with the border
    // colour is the card's bottom edge (minus its corner radius). The
    // 75% cap stops the card ~80pt above the viewport bottom; the old
    // uncapped area would fill the remaining viewport to the bottom.
    let bs = p.card_border.r() as i16 + p.card_border.g() as i16 + p.card_border.b() as i16;
    let mut last_border_y = 0u32;
    for x in 203..217 {
        for y in 0..img.height() {
            let px = img.get_pixel(x, y);
            let s = px.0[0] as i16 + px.0[1] as i16 + px.0[2] as i16;
            if (s - bs).abs() <= 12 && y > last_border_y {
                last_border_y = y;
            }
        }
    }
    assert!(
        last_border_y < 2300,
        "the table's card reaches the viewport bottom — the 75% cap is \
         missing (last border y = {last_border_y})"
    );
    assert!(
        last_border_y > 2100,
        "the capped card is too short — the content floor is missing \
         (last border y = {last_border_y})"
    );

    learn_core::fs::remove_file(&db).ok();
}

#[test]
fn renders_the_alternative_themes() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("themes");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    for id in ThemeId::ALL.into_iter().filter(|id| *id != ThemeId::Light) {
        harness.state_mut().screen = Screen::Progress;
        // Re-point the preference and force a re-apply on the next frame.
        let state = harness.state_mut();
        state.theme_pref = id.name().to_string();
        state.theme = id;
        state.palette = id.palette();
        state.theme_applied = false;
        snapshot(&mut harness, &format!("progress-{}", id.name()));
    }

    learn_core::fs::remove_file(&db).ok();
}

/// The history table must stay usable in a small window — the columns
/// scroll instead of squeezing into each other.
#[test]
fn renders_the_history_table_in_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("narrow");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::History;
    harness.set_size(egui::vec2(560.0, 480.0));
    harness.step();
    snapshot(&mut harness, "history-narrow");

    harness.set_size(egui::vec2(380.0, 420.0));
    harness.step();
    snapshot(&mut harness, "history-tiny");

    // Wheel-scroll sideways: the trailing columns (Id + actions) must be
    // reachable in a small window (negative x reveals the right edge).
    harness.hover_at(egui::pos2(280.0, 300.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(-200.0, 0.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    snapshot(&mut harness, "history-tiny-scrolled");

    learn_core::fs::remove_file(&db).ok();
}

/// The Progress page must stay usable in a small window: the bottom row
/// (streaks + upcoming reviews) stacks vertically instead of squeezing
/// the forecast card into the leftover pixels, and the heatmap window
/// shrinks to fit its card.
#[test]
fn renders_the_progress_page_in_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("progress-narrow");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Progress;
    harness.set_size(egui::vec2(560.0, 480.0));
    harness.step();
    // Wheel down so the stacked bottom row is the visible part.
    harness.hover_at(egui::pos2(300.0, 300.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    snapshot(&mut harness, "progress-narrow");

    learn_core::fs::remove_file(&db).ok();
}

/// Phone viewports (the compact layout): portrait and landscape
/// extremes. Portrait — the bottom tab bar replaces the left column and
/// the picker's button row wraps instead of clipping at the panel edge.
/// Landscape — the exercise body scrolls inside the leftover height so
/// the Submit row stays on screen.
#[test]
fn renders_the_phone_viewports() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("phone");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(390.0, 784.0))
        .build_eframe(|_cc| app);

    // Portrait picker: both buttons stay inside the viewport (the row
    // wraps on a narrow window instead of clipping).
    harness.step();
    for label in ["Start session", "Adaptive practice"] {
        let rect = harness.get_by_label_contains(label).rect();
        assert!(
            rect.max.x <= 391.0 && rect.min.y >= 0.0 && rect.max.y <= 785.0,
            "{label} clips off the viewport on a portrait phone: {rect:?}"
        );
    }
    snapshot(&mut harness, "phone-portrait-picker-light");

    // The tab bar's Settings cell — the last of six equal cells in the
    // bottom bar — switches screens when tapped.
    let cell = egui::pos2(390.0 * 5.0 / 6.0 + 390.0 / 12.0, 784.0 - 26.0);
    harness.hover_at(cell);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos: cell,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    }
    assert_eq!(
        harness.state().screen,
        Screen::Settings,
        "the tab bar's last cell switches screens"
    );
    // The settings rows on a phone: the radio groups stack their label
    // above the options, the entry boxes keep the knob at the end of the
    // label's line, and the hint drops below either way.
    harness.step();
    snapshot(&mut harness, "phone-portrait-settings-light");

    // The summary's stat cards stack one per line on a phone (equal
    // thirds would leave ~54 pt of inner width) and the "New session"
    // row stays pinned below the scrolling summary.
    harness.state_mut().screen = Screen::Exercise;
    harness.state_mut().phase = Phase::Done {
        attempts: 7,
        correct: 5,
    };
    harness.step();
    snapshot(&mut harness, "phone-portrait-done-light");
    let restart = harness.get_by_label_contains("New session").rect();
    assert!(
        restart.max.y <= 785.0,
        "the summary's way out must stay on screen on a portrait phone: {restart:?}"
    );

    // Landscape: run a session and check the exercise screen — the body
    // scrolls inside the leftover height, the Submit row stays visible.
    harness.set_size(egui::vec2(844.0, 390.0));
    harness.state_mut().screen = Screen::Exercise;
    harness.state_mut().phase = Phase::Picking;
    harness.step();
    harness.get_by_label_contains("Start session").click();
    harness.step();
    assert!(
        matches!(harness.state().phase, Phase::Exercising(_)),
        "the picker starts a session"
    );
    snapshot(&mut harness, "phone-landscape-exercise-light");
    let submit = harness.get_by_label_contains("Submit").rect();
    assert!(
        submit.max.y <= 391.0,
        "Submit must stay on screen on a landscape phone: {submit:?}"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// Wide window: the forecast chart's slots stretch across the full card
/// (bars stay capped, gaps grow) — the chart must fill the card instead
/// of leaving dead margin on the right.
#[test]
fn renders_the_progress_page_in_a_wide_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("progress-wide");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1600.0, 900.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Progress;
    // Scroll so the forecast chart (the part with the dead-margin risk)
    // is the visible part.
    harness.hover_at(egui::pos2(800.0, 500.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    snapshot(&mut harness, "progress-wide");

    learn_core::fs::remove_file(&db).ok();
}

/// Mid-size window (the field-reported ~900px): the side-by-side bottom
/// row must not overhang the window edge. Regression — the forecast card
/// used to pin itself to the row's raw *remaining* width as its **inner**
/// width, overhanging by the card chrome (30pt): the right border and the
/// last forecast label clipped off the window.
#[test]
fn renders_the_progress_page_at_a_mid_width_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("progress-mid");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(904.0, 700.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Progress;
    // Scroll so the stacked bottom row (the part with the overhang risk)
    // is the visible part.
    harness.hover_at(egui::pos2(450.0, 400.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    snapshot(&mut harness, "progress-mid");

    learn_core::fs::remove_file(&db).ok();
}

/// The summary screen must have a way out: "New session" returns to the
/// course picker. Regression — `done()` used to reset `self.phase` in place,
/// but the `Phase::Done` it *returned* was assigned over it by
/// `exercise_screen`, so the screen re-asserted itself every frame.
#[test]
fn new_session_leaves_the_summary_screen() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("done");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().phase = Phase::Done {
        attempts: 7,
        correct: 5,
    };
    // Visual record: the 3×3 summary grid (attempts/correct/accuracy,
    // time/hints/streak, grade breakdown/new-vs-reviewed/most-missed)
    // renders without overflow.
    snapshot(&mut harness, "exercise-done-light");

    harness.get_by_label_contains("New session").click();
    harness.step();
    assert!(
        matches!(harness.state().phase, Phase::Picking),
        "New session must return to the picker, got {:?}",
        harness.state().phase
    );

    // A session that served nothing (e.g. "Exercise" on a finished course)
    // explains itself instead of showing a row of zeros.
    harness.state_mut().phase = Phase::Done {
        attempts: 0,
        correct: 0,
    };
    snapshot(&mut harness, "exercise-done-empty-light");

    learn_core::fs::remove_file(&db).ok();
}

/// M8: the practice options row on the picker, and an early (weak-spot)
/// review card carrying the "WEAK SPOT" badge + goal progress.
#[test]
fn renders_practice_options_and_the_early_badge() {
    one_harness_at_a_time!();
    use learn_core::engine::session::PracticeGoal;

    let courses = fixture_courses();
    let db = temp_db("practice");
    seed(&courses, &db);
    let app = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        // Tall enough that the picker's button row is inside the viewport.
        .with_size(egui::vec2(1120.0, 1000.0))
        .build_eframe(|_cc| app);

    // The picker's "Adaptive practice" button opens the options row.
    let node = harness.get_by_label_contains("Adaptive practice");
    eprintln!("rect={:?}", node.rect());
    node.click();
    harness.step();
    eprintln!("practice_open = {}", harness.state().practice_open);
    assert!(
        harness.state().practice_open,
        "the options row must open on click"
    );
    snapshot(&mut harness, "exercise-practice-options-light");

    // An early-review card: build a practice engine over a fresh database,
    // introduce one exercise, then advance past its recall crossing but
    // before its due date (half its stability) — the adaptive feed serves
    // it as a weak spot, and the Attempts goal shows in the header.
    let db2 = temp_db("practice-engine");
    let mut engine = Engine::new(courses.clone(), Some(&db2))
        .expect("engine")
        .with_seed(5);
    engine.apply_stored_config().expect("config");
    engine.begin_session().expect("begin");
    engine.set_now(
        chrono::DateTime::parse_from_rfc3339("2026-12-01T00:00:00Z")
            .expect("rfc3339")
            .with_timezone(&chrono::Utc),
    );
    engine.start_practice(PracticeGoal::Attempts(5), true);
    let nu = engine.next().expect("next").expect("first new");
    // The canonical answer: a wrong one would repeat the exercise
    // (repeat-until-correct) instead of moving on to the early review.
    engine
        .submit(&canonical_answer(&nu.exercise), false)
        .expect("submit");
    let st = engine.state(&nu.exercise_key).expect("state").expect("row");
    let hours = (f64::from(st.stability) * 12.0) as i64;
    engine.config_mut().desired_retention = 0.99;
    engine.set_now(engine.now() + chrono::Duration::try_hours(hours).expect("hours"));
    let early = engine.next().expect("next").expect("an early review");
    assert!(early.early, "the feed must serve the weak spot early");
    assert_eq!(
        engine.practice_progress(),
        Some((1, 5)),
        "the header shows the goal progress"
    );

    harness.state_mut().engine = Some(engine);
    harness.state_mut().phase = Phase::Exercising(Box::new(ExerciseUi::new(early)));
    snapshot(&mut harness, "exercise-early-badge-light");

    learn_core::fs::remove_file(&db).ok();
    learn_core::fs::remove_file(&db2).ok();
}

/// The screens where successive markdown fragments must *stack* rather than
/// redraw at the container's top-left (flashcard front + back, feedback
/// header + explanation), plus the theme menu with its selected entry.
#[test]
fn renders_stacked_markdown_and_the_theme_menu() {
    one_harness_at_a_time!();
    use egui_kittest::kittest::Queryable;

    let course = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/english.toml"),
    )
    .expect("fixture course");
    let db = temp_db("markdown");
    let app = app(vec![course], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    // en-001 is a flashcard: reveal the back so front, back and the grade
    // buttons all render in one card. The seed pins the presentation
    // shuffles (en-002's feedback depends on the option order).
    harness.state_mut().session_seed = Some(3);
    harness.state_mut().review_exercise("english", "en-001");
    if let Phase::Exercising(ex) = &mut harness.state_mut().phase {
        ex.flashcard_revealed = true;
    }
    snapshot(&mut harness, "exercise-flashcard-light");

    // en-002 carries an explanation: answer + submit to reach the feedback
    // card, whose header and explanation must not overlap. `Show` pins the
    // feedback screen — the fast cycle's default would auto-advance a
    // correct answer straight to the next exercise.
    harness.state_mut().cycle_feedback = CycleFeedback::Show;
    harness.state_mut().review_exercise("english", "en-002");
    if let Phase::Exercising(ex) = &mut harness.state_mut().phase {
        ex.inputs.selected_option = Some(0);
    }
    harness.key_press(egui::Key::Enter);
    harness.step();
    snapshot(&mut harness, "exercise-feedback-light");

    // en-004 is the fill_blank fixture: its prompt shows `___` blanks and
    // the field is labelled "Answer" (no raw `{{blank}}` / "blank:").
    harness.state_mut().review_exercise("english", "en-004");
    snapshot(&mut harness, "exercise-fill-blank-light");

    // Open the theme switcher: the selected entry's label must be visible
    // (egui styles selected labels with `selection.stroke`). The closed
    // ComboBox carries its text in the a11y *value*, not the label.
    harness.state_mut().theme_pref = ThemeId::Light.name().to_string();
    harness.step(); // let the header re-render with the new selected_text
    harness
        .get_by(|node| node.value().is_some_and(|v| v.contains("Learn Light")))
        .click();
    harness.step();
    snapshot(&mut harness, "theme-menu-light");

    learn_core::fs::remove_file(&db).ok();
}

/// `free_text`'s two input shapes (FORMAT.md §4): the default multi-line
/// field (lg-004 — plain Enter types newlines, Ctrl/Cmd+Enter submits, and
/// the submit row's key hint says so) and the author-chosen single-line
/// field (en-006 — `multiline = false`, Enter submits like every other
/// text kind).
#[test]
fn renders_free_text_single_and_multiline() {
    one_harness_at_a_time!();
    let courses_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses");
    let load = |name: &str| {
        learn_core::loader::load_file(&courses_root.join(name)).expect("fixture course")
    };
    let db = temp_db("free-text");
    let app = app(vec![load("english.toml"), load("logic.toml")], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    // en-006 (`multiline = false`): a single-line field, Enter submits.
    harness.state_mut().review_exercise("english", "en-006");
    snapshot(&mut harness, "exercise-free-text-single-line-light");

    // lg-004: the default multi-line field — the submit row carries the
    // command-modifier hint.
    harness.state_mut().review_exercise("logic", "lg-004");
    snapshot(&mut harness, "exercise-free-text-multi-line-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The `free_text` answer key: the primary candidate renders on the
/// "correct answer:" line and the remaining accepted forms collect under
/// a collapsed "N more accepted forms" header — expanded, every candidate
/// on its own line (the readability fix for raw multi-regex answers).
#[test]
fn free_text_alternates_fold_under_the_answer_line() {
    one_harness_at_a_time!();
    let courses_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses");
    let load = |name: &str| {
        learn_core::loader::load_file(&courses_root.join(name)).expect("fixture course")
    };
    let db = temp_db("free-text-fold");
    let app = app(vec![load("logic.toml")], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    // A wrong answer reaches the feedback card, whose key shows lg-004's
    // primary candidate (`^domain$`) with its two alternates under a fold.
    harness.state_mut().cycle_feedback = CycleFeedback::Show;
    harness.state_mut().review_exercise("logic", "lg-004");
    if let Phase::Exercising(ex) = &mut harness.state_mut().phase {
        ex.inputs.free_text = "range".into();
    }
    harness.step(); // render the exercise card so the query finds its buttons
    harness.get_by_label_contains("Submit").click();
    harness.step();
    snapshot(&mut harness, "exercise-free-text-fold-light");

    // The fold opens: every remaining candidate on its own line.
    harness
        .get_by_label_contains("2 more accepted forms")
        .click();
    harness.step();
    snapshot(&mut harness, "exercise-free-text-fold-open-light");

    learn_core::fs::remove_file(&db).ok();
}

/// Study picker: Enter while the practice-n field holds focus hands the
/// keyboard to "Start practice" — the next Enter starts the practice
/// session (it must not start the plain session behind the options card).
#[test]
fn enter_on_the_practice_n_field_focuses_start_practice() {
    one_harness_at_a_time!();
    let db = temp_db("practice-enter");
    let app = app(fixture_courses(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);
    harness.state_mut().practice_open = true;
    harness.state_mut().practice_target = PracticeTarget::Attempts;
    harness.step();

    harness.get_by_label_contains("N exercises").click();
    harness.step();
    // The n field is a SpinButton (a DragValue); clicking it takes focus.
    harness
        .get_by_role(egui::accesskit::Role::SpinButton)
        .click();
    harness.step();
    harness.key_press(egui::Key::Enter);
    harness.step();
    // First Enter: the Start-practice button takes focus, no session yet.
    assert!(
        matches!(harness.state().phase, Phase::Picking),
        "the first Enter must not start a session"
    );
    assert!(
        harness.get_by_label_contains("Start practice").is_focused(),
        "the first Enter focuses Start practice"
    );
    harness.key_press(egui::Key::Enter);
    harness.step();
    assert!(
        matches!(harness.state().phase, Phase::Exercising(_)),
        "the second Enter starts the practice session"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// Settings rows: a row's label and its option widgets share a centreline.
/// (The radio/knob response rects carry button padding the bare label
/// galley lacks — `knob_label` compensates; this pins the compensation so
/// a theme/font change cannot silently reintroduce the float.)
#[test]
fn settings_rows_share_their_baseline() {
    one_harness_at_a_time!();
    let db = temp_db("align");
    let app = app(fixture_courses(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);
    harness.state_mut().screen = Screen::Settings;
    harness.step();
    harness.step();
    for (label, option) in [
        ("Feedback on correct answers", "Always show"),
        ("Submit single-choice on pick", "Click or key"),
    ] {
        let l = harness.get_by_label_contains(label).rect().center().y;
        let o = harness.get_by_label_contains(option).rect().center().y;
        assert!(
            (l - o).abs() < 1.0,
            "{label:?} centre {l:.1} vs {option:?} centre {o:.1}"
        );
    }
    learn_core::fs::remove_file(&db).ok();
}

/// Fast cycle (default `Skip`): a correct answer auto-advances — the next
/// exercise renders with the result toast standing in for the feedback
/// screen. The seed pins the served exercise's presentation shuffles.
#[test]
fn renders_the_fast_cycle_result_toast() {
    one_harness_at_a_time!();
    let course = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/math.toml"),
    )
    .expect("fixture course");
    let db = temp_db("fast-cycle");
    let app = app(vec![course], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().session_seed = Some(3);
    harness.state_mut().review_exercise("math", "math-004");
    if let Phase::Exercising(ex) = &mut harness.state_mut().phase {
        ex.inputs.numeric_input = "60".to_string();
    }
    harness.key_press(egui::Key::Enter);
    harness.step();
    assert!(
        harness.state().banner.is_some(),
        "the auto-advance fired the result toast"
    );
    snapshot(&mut harness, "exercise-fast-cycle-toast-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The exercise tables must keep their full height even when the course
/// list is scrolled: a nested scroll area's available height is the
/// distance to the viewport bottom, which would collapse tables sitting
/// low in the list (regression: tables clamped to ~64pt).
#[test]
fn renders_the_courses_tables_when_the_list_is_scrolled() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("courses-scrolled");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(933.0, 745.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness.get_by_label_contains("Expand all").click();
    harness.step();

    // Scroll the course list down so the last tables sit low in the
    // viewport — the wheel must chain to the outer list.
    harness.hover_at(egui::pos2(500.0, 400.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -30.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    snapshot(&mut harness, "courses-scrolled-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The Exclude toggle (DECISIONS "Excluded exercises"), both ends:
/// the exercise page's button drops the exercise from the feed and
/// serves the next one; the Courses table renders the exercise as
/// **excluded** with an **include** button that brings it back.
#[test]
fn renders_the_exercise_exclusion_toggle_and_the_include_button() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("exclude");

    // Pre-seed one exclusion (`math:math-001`): `Engine::new` syncs the
    // `course_meta` rows the exclusion's FK needs, then the row goes in
    // through a second connection (the GUI's write path, effectively).
    {
        let _engine = Engine::new(courses.clone(), Some(&db)).expect("engine syncs course_meta");
        let conn = rusqlite::Connection::open(&db).expect("reopen seed db");
        SqliteExclusions::new(&conn)
            .insert("math:math-001", "math")
            .expect("exclude math-001");
    }

    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    // ---- Courses tab: the excluded row carries the badge + include button.
    harness.state_mut().screen = Screen::Courses;
    harness.state_mut().expanded_courses = vec!["math".to_string()];
    open_sections(&mut harness, &["math"], &["exercises"]);
    harness.step();
    assert!(
        harness.query_all_by_label_contains("excluded").count() >= 1,
        "the excluded exercise renders the badge"
    );
    snapshot(&mut harness, "courses-excluded-light");
    let include = harness
        .query_all_by_label_contains("include")
        .next()
        .expect("an include button");
    include.click();
    // The click is processed *after* the table rendered (the action runs
    // at the end of the screen's pass) — one more frame shows the result.
    harness.step();
    harness.step();
    assert_eq!(
        harness.query_all_by_label_contains("excluded").count(),
        0,
        "include brings the row back into the feed"
    );

    // ---- Exercise page: Exclude skips the exercise and serves the next.
    harness.state_mut().screen = Screen::Exercise;
    harness.state_mut().session_seed = Some(3);
    harness.state_mut().review_exercise("math", "math-003");
    harness.step();
    let exclude = harness
        .query_all_by_label_contains("Exclude")
        .next()
        .expect("an Exclude button beside the hint button");
    exclude.click();
    harness.step();
    match &harness.state().phase {
        Phase::Exercising(ex) => assert_ne!(
            ex.next.exercise.id, "math-003",
            "the excluded exercise is skipped, the next one served"
        ),
        other => panic!("expected an exercise after excluding, got {other:?}"),
    }
    // The exclusion is recorded (the Courses table would show it again).
    harness.state_mut().screen = Screen::Courses;
    harness.step();
    assert!(
        harness.query_all_by_label_contains("excluded").count() >= 1,
        "the excluded exercise shows up in the Courses table"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// Regression (settings banner): editing a knob dismisses the banner —
/// the values are *unsaved* again — and the banner's removal must not
/// steal the widget's keyboard focus. The banner's widgets consume auto
/// ids, so without a stable scope id the knob's id shifted when the
/// banner disappeared and the second keystroke went nowhere.
#[test]
fn editing_a_field_dismisses_the_banner_without_losing_focus() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("banner");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Settings;
    harness.state_mut().set_message(
        true,
        "Saved — applies to the next session you start.".to_string(),
    );
    harness.step();
    assert!(
        harness.state().banner.is_some(),
        "banner is up before the edit"
    );

    // The first scheduling knob (a drag value) is the settings screen's
    // first editable widget; click it to take keyboard focus.
    let label = harness
        .get_by_label_contains("New exercises per session")
        .rect();
    let knob = egui::pos2(label.right() + 30.0, label.center().y);
    harness.hover_at(knob);
    for pressed in [true, false] {
        harness.event(egui::Event::PointerButton {
            pos: knob,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    }

    // First char: the edit makes the banner stale ⇒ dropped.
    harness.event(egui::Event::Text("5".to_string()));
    harness.step();
    let after_first = harness.state().daily_new;
    assert_ne!(after_first, 10, "the first char lands");
    assert!(
        harness.state().banner.is_none(),
        "editing makes the settings unsaved ⇒ the banner drops at once"
    );

    // Second char: focus survived the banner's removal.
    harness.event(egui::Event::Text("8".to_string()));
    harness.step();
    assert_ne!(
        harness.state().daily_new,
        after_first,
        "the banner's removal (triggered by the first char) must not \
         shift the knob's id and steal focus before the second char"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// Regression (settings banner): the export message carries an inline
/// `code` span. egui 0.38's `RichText` does no markdown parsing, so the
/// backticks used to render as literal glyphs — stray ticks around the
/// path. They are now consumed and the path renders as a monospace chip
/// on the theme's code background.
#[test]
fn renders_the_export_banner_with_a_code_span() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("banner-code");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Settings;
    harness.state_mut().snapshot_path = "data/snapshot.json".to_string();
    harness.state_mut().set_message(
        true,
        "Exported snapshot to `data/snapshot.json`.".to_string(),
    );
    harness.step();

    // The backticks are consumed as code-span markers, so the banner's
    // accessible label reads as plain prose. Literal backticks would
    // keep the ticks inside the text and fail this match.
    let _banner = harness.get_by_label_contains("Exported snapshot to data/snapshot.json.");

    snapshot(&mut harness, "settings-export-banner-light");

    // The wrap regression: at phone width the message used to lay out at
    // its natural width and run past the window edge (clipping the code
    // chip); the label wraps in the space beside the icon instead. The
    // longer path is the phone screenshot's actual message — the short
    // one fits on one line at 390 pt and would pin nothing.
    harness.state_mut().set_message(
        true,
        "Exported snapshot to `scratch/snapshot.json`.".to_string(),
    );
    harness.set_size(egui::vec2(360.0, 784.0));
    harness.step();
    snapshot(&mut harness, "settings-export-banner-phone-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The Settings import flow (`.db` / `.zip`): after restoring a bundle,
/// `reload_after_restore` re-reads the courses directory and drops the
/// cached connection/engine — the app runs over the restored state.
#[test]
fn restoring_a_bundle_then_reloading_swaps_courses_and_progress() {
    one_harness_at_a_time!();
    let dir = std::env::temp_dir().join(format!("learn_render_restore_{}", uuid::Uuid::new_v4()));
    learn_core::fs::create_dir_all(&dir).unwrap();
    let courses_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses");

    // The live side: a seeded database + two course files.
    let live_courses_dir = dir.join("live_courses");
    learn_core::fs::create_dir_all(&live_courses_dir).unwrap();
    for name in ["math.toml", "english.toml"] {
        learn_core::fs::copy(courses_root.join(name), live_courses_dir.join(name)).unwrap();
    }
    let db = dir.join("live.db");
    seed(&fixture_courses(), &db);

    // The backup side: a fresh database + one custom course file.
    let backup_db = dir.join("backup.db");
    {
        use learn_core::storage::repo::CourseMetaRepository as _;
        let conn = learn_core::storage::open(&backup_db).unwrap();
        learn_core::storage::repo::SqliteCourseMeta::new(&conn)
            .upsert(
                &learn_core::model::course::CourseMeta {
                    id: "beta".into(),
                    title: "Beta".into(),
                    version: 1,
                    tags: vec![],
                },
                "hash",
            )
            .unwrap();
    }
    let backup_courses_dir = dir.join("backup_courses");
    learn_core::fs::create_dir_all(&backup_courses_dir).unwrap();
    learn_core::fs::write(
        backup_courses_dir.join("beta.toml"),
        r#"
        [course]
        id = "beta"
        title = "Beta"

        [[exercise]]
        id = "b1"
        kind = "true_false"
        prompt = "q?"
        explanation = "x"
        answer = true
        difficulty = 1
        "#,
    )
    .unwrap();
    let zip = dir.join("backup.zip");
    learn_core::storage::backup::write_bundle(
        &zip,
        &backup_db,
        &backup_courses_dir,
        chrono::Utc::now(),
    )
    .unwrap();

    let mut app = LearnApp::new(fixture_courses(), db.clone(), live_courses_dir.clone());
    app.test_clock = Some(pinned_clock());
    assert_eq!(app.courses.len(), 2);
    // The live database carries the seeded progress.
    assert!(
        app.gathered()
            .unwrap()
            .snapshot
            .stats
            .iter()
            .any(|s| s.course_id == "math" && s.introduced > 0)
    );

    learn_core::storage::backup::restore_bundle(&zip, &db, &live_courses_dir).unwrap();
    app.reload_after_restore().unwrap();

    // The bundle's course file joins the directory; the database is the
    // bundle's fresh one (no schedule rows anywhere).
    let ids: Vec<&str> = app.courses.iter().map(|c| c.meta.id.as_str()).collect();
    assert_eq!(
        ids,
        ["beta", "english", "math"],
        "load_dir sorts by file name"
    );
    assert_eq!(app.selected, vec![true; 3]);
    let stats = &app.gathered().unwrap().snapshot.stats;
    let beta = stats.iter().find(|s| s.course_id == "beta").expect("beta");
    assert_eq!(beta.exercise_count, 1, "the bundle's course file");
    assert_eq!(beta.introduced, 0, "the bundle's database is fresh");
    assert!(stats.iter().all(|s| s.introduced == 0));
    assert!(app.content_hashes.contains_key("beta:b1"));

    // Windows cannot delete files SQLite still holds open — the app's lazy
    // connection included.
    drop(app);
    learn_core::fs::remove_dir_all(&dir).unwrap();
}

/// A fresh install has no courses yet (empty or missing courses dir): the
/// GUI must still open — the picker explains the empty state, and every
/// other screen degrades gracefully instead of panicking.
#[test]
fn renders_with_no_courses() {
    one_harness_at_a_time!();
    let db = temp_db("empty");
    let app = app(Vec::new(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    // The launch screen (Study picker) shows its empty-state note.
    snapshot(&mut harness, "exercise-picker-empty-light");

    // Every other screen must render without panicking.
    for (screen, name) in [
        (Screen::Progress, "progress"),
        (Screen::Courses, "courses"),
        (Screen::History, "history"),
        (Screen::Settings, "settings"),
    ] {
        harness.state_mut().screen = screen;
        snapshot(&mut harness, &format!("{name}-empty-light"));
    }

    learn_core::fs::remove_file(&db).ok();
}

/// The Exercise picker's Select all / Select none shortcuts drive the
/// per-course checkboxes (and therefore the Start-session button's
/// enabled state).
#[test]
fn picker_select_all_and_select_none_toggle_every_course() {
    one_harness_at_a_time!();
    let courses = fixture_courses(); // math + english
    let db = temp_db("select-all");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Exercise;
    harness.step();
    assert!(
        harness.state().selected.iter().all(|&b| b),
        "every course starts selected"
    );

    // With everything selected, "Select all" is disabled and "Select
    // none" is the actionable one.
    harness.get_by_label_contains("Select none").click();
    harness.step();
    assert!(
        harness.state().selected.iter().all(|&b| !b),
        "Select none clears every checkbox"
    );

    harness.get_by_label_contains("Select all").click();
    harness.step();
    assert!(
        harness.state().selected.iter().all(|&b| b),
        "Select all re-selects every course"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// Narrow-window regression (settings): the row layouts wrap instead of
/// overflowing — the knobs' hint text and the export buttons drop to the
/// next line rather than getting cropped at the card edge.
#[test]
fn settings_rows_wrap_on_narrow_windows() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("narrow");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(620.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Settings;
    harness.step();
    snapshot(&mut harness, "settings-narrow-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The Courses tab's management dialogs: the remove confirmation (records
/// checkbox, default on), the rename dialog (invalid empty entry) and the
/// merge preview (colliding ids with per-collision strategies).
#[test]
fn renders_the_add_remove_dialogs() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("dialogs");
    seed(&courses, &db);
    let app = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();

    // Remove confirmation.
    harness.state_mut().remove_dialog = Some(RemoveDialog {
        course_id: "math".into(),
        remove_records: true,
    });
    harness.step();
    snapshot(&mut harness, "courses-remove-dialog-light");
    harness.state_mut().remove_dialog = None;

    // Rename dialog with an empty (invalid) entry — the error line and
    // the disabled Add button must show.
    let external = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/english.toml");
    harness.state_mut().rename_dialog = Some(RenameDialog {
        picked: external.clone(),
        target: String::new(),
    });
    harness.step();
    snapshot(&mut harness, "courses-rename-dialog-light");
    harness.state_mut().rename_dialog = None;

    // Merge preview: every exercise id of the loaded `english` course
    // collides with the picked variant's — the scrollable list with its
    // per-collision radios and the "set all" prefills.
    let incoming = courses[1].clone();
    harness.state_mut().merge_dialog = Some(MergeDialog {
        picked: external,
        course: incoming,
        target_id: "english".into(),
        strategies: std::collections::HashMap::new(),
        error: None,
    });
    harness.step();
    snapshot(&mut harness, "courses-merge-dialog-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The management dialogs clamp to the viewport on a phone: the rename
/// dialog (a fixed 500pt body used to spill off both edges of a 390pt
/// screen) and the merge preview stay inside the screen, their lists
/// folding / scrolling instead of clipping.
#[test]
fn renders_the_dialogs_on_a_phone() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("phone-dialogs");
    seed(&courses, &db);
    let app = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(390.0, 784.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();

    let external = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/english.toml");
    harness.state_mut().rename_dialog = Some(RenameDialog {
        picked: external.clone(),
        target: "english-2.toml".into(),
    });
    harness.step();
    snapshot(&mut harness, "phone-rename-dialog-light");
    let title = harness.get_by_label_contains("already exists").rect();
    assert!(
        title.min.x >= 0.0 && title.max.x <= 391.0,
        "the rename dialog spills off the phone screen: {title:?}"
    );
    let add = harness.get_by_label("Add").rect();
    assert!(
        add.max.x <= 391.0 && add.min.y >= 0.0 && add.max.y <= 785.0,
        "the rename dialog's Add button leaves the viewport: {add:?}"
    );
    snapshot(&mut harness, "phone-rename-dialog-light");

    // Merge preview: every english id collides — the per-collision list
    // scrolls inside the dialog instead of widening it.
    let incoming = courses[1].clone();
    harness.state_mut().rename_dialog = None;
    harness.state_mut().merge_dialog = Some(MergeDialog {
        picked: external,
        course: incoming,
        target_id: "english".into(),
        strategies: std::collections::HashMap::new(),
        error: None,
    });
    harness.step();
    snapshot(&mut harness, "phone-merge-dialog-light");
    let title = harness.get_by_label_contains("colliding").rect();
    assert!(
        title.min.x >= 0.0 && title.max.x <= 391.0,
        "the merge dialog spills off the phone screen: {title:?}"
    );
    snapshot(&mut harness, "phone-merge-dialog-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The Courses exercise table in a phone window: the grid's floor width
/// makes the table scroll **sideways** instead of squeezing its columns,
/// so the right-aligned review button no longer overlaps the interval /
/// due cells.
#[test]
fn renders_the_courses_table_in_a_phone_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("phone-table");
    seed(&courses, &db);
    let app = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(390.0, 784.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness.state_mut().expanded_courses = vec![courses[0].meta.id.clone()];
    open_sections(&mut harness, &[&courses[0].meta.id], &["exercises"]);
    harness.step();
    snapshot(&mut harness, "phone-courses-table-light");

    let button = harness
        .query_all_by_label_contains("review")
        .next()
        .expect("a review button")
        .rect();
    let due = harness
        .query_all_by_label_contains("2026-")
        .next()
        .expect("a due date")
        .rect();
    assert!(
        !button.intersects(due),
        "the review button overlaps the due date on a phone: {button:?} vs {due:?}"
    );

    // Scroll the table sideways to its end: the content is wider than
    // the viewport, so the review button must become fully reachable
    // (the floor width guarantees the grid never squeezes the button
    // into its neighbours at any window size).
    // Hover the table's own header row so the wheel chains to its
    // horizontal scroll area (not the outer list's).
    let anchor = harness
        .query_all_by_label_contains("Status")
        .next()
        .expect("the Status header")
        .rect()
        .center();
    // Wheel the table sideways to its end (the touch drag pans it on a
    // real phone; the test input has no touch screen).
    // Negative x reveals the right edge (the history table's test
    // scrolls the same way).
    for _ in 0..4 {
        harness.hover_at(anchor);
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(-240.0, 0.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    }
    let button = harness
        .query_all_by_label_contains("review")
        .next()
        .expect("a review button")
        .rect();
    eprintln!("DEBUG after wheels button={button:?} anchor={anchor:?}");
    assert!(
        button.min.x >= 0.0 && button.max.x <= 391.0,
        "the review button is not fully reachable by scrolling: {button:?}"
    );

    // A read lesson on a phone: the read date joins the meta row under
    // the title (the badge stays inline) instead of offsetting it.
    let course = &courses[0];
    let lesson = course.lessons.first().expect("fixture lessons");
    harness
        .state_mut()
        .set_lesson_read(&course.meta.id, &lesson.id, true);
    harness.step();
    snapshot(&mut harness, "phone-courses-lesson-read-light");

    learn_core::fs::remove_file(&db).ok();
}

/// A mid-size window (desktop nav column + a ~480pt centre panel): the
/// grid's floor width must cover the table's *natural* width there too —
/// a floor below it still squeezes the right-aligned review button onto
/// the Recent strip (the overlap the phone screenshot showed).
#[test]
fn renders_the_courses_table_in_a_mid_size_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("mid-table");
    seed(&courses, &db);
    let app = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(680.0, 600.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness.state_mut().expanded_courses = vec![courses[0].meta.id.clone()];
    open_sections(&mut harness, &[&courses[0].meta.id], &["exercises"]);
    harness.step();
    snapshot(&mut harness, "courses-table-mid-light");

    let button = harness
        .query_all_by_label_contains("review")
        .next()
        .expect("a review button")
        .rect();
    let recent = harness
        .query_all_by_label_contains("Recent")
        .next()
        .expect("the Recent header")
        .rect();
    assert!(
        !button.intersects(recent),
        "the review button overlaps the Recent column: {button:?} vs {recent:?}"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// The exercise picker's lessons-only edge case: the card shows its lesson
/// count + unread badge (no Read button any more — reading lives in the
/// Read tab) and its meta row starts at the same x as a mixed card's.
#[test]
fn renders_the_picker_lessons_only_meta() {
    one_harness_at_a_time!();
    let theory = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/theory.toml"),
    )
    .expect("fixture course");
    let english = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/english.toml"),
    )
    .expect("fixture course");
    let db = temp_db("picker-theory");
    let app = app(vec![english, theory], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    snapshot(&mut harness, "exercise-picker-lessons-only-light");

    // Alignment regression: the lessons-only card's meta row ("2 lessons ·
    // 2 unread") must start at the same x as a mixed card's first meta
    // label ("7 exercises") — the gap between the exercise and lesson
    // labels is emitted only *between* them.
    let mixed_x = harness.get_by_label_contains("7 exercises").rect().left();
    let lessons_only_x = harness
        .get_by_label_contains("2 lessons · 2 unread")
        .rect()
        .left();
    assert!(
        (mixed_x - lessons_only_x).abs() < 0.5,
        "meta rows misaligned: mixed {mixed_x} vs lessons-only {lessons_only_x}"
    );

    // The picker carries no Read button any more (only the nav does).
    assert_eq!(
        read_button_count(&harness),
        0,
        "the picker has no Read button"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// The picker's meta row wraps inside the card on narrow windows: with
/// enough badges (unread + tags + due counts) a single row would overflow
/// the card and clip at the panel edge — the picker's scroll area is
/// vertical-only. The wrapped badges keep their natural width (no
/// per-character collapse) and stay inside the window.
#[test]
fn renders_the_picker_meta_row_wrapping_in_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("picker-narrow");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        // The center column ends up ~340pt: narrower than every card's
        // meta row, so the row has to wrap.
        .with_size(egui::vec2(560.0, 480.0))
        .build_eframe(|_cc| app);

    snapshot(&mut harness, "exercise-picker-narrow-light");

    let counts = harness
        .query_all_by_label_contains("exercises")
        .next()
        .expect("an exercises label")
        .rect();
    let due = harness
        .query_all_by_label_contains("due now")
        .next()
        .expect("a due-now badge")
        .rect();
    assert!(
        due.min.y > counts.max.y,
        "the due badge did not wrap below the count labels: {due:?} vs {counts:?}"
    );
    assert!(
        due.right() < 560.0 && due.left() > 0.0,
        "the wrapped badge is clipped at the window edge: {due:?}"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// The Courses tab's lessons section (FORMAT.md §3): read/unread badges
/// per lesson + the new Exercises section header, and the row's **Read**
/// button jumping into the Read tab with the lesson open.
#[test]
fn renders_the_courses_lessons_section_and_read_jump() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("lessons");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    // Expand the math course: its lessons section and the exercises header
    // above the table render.
    harness
        .state_mut()
        .expanded_courses
        .push("math".to_string());
    open_sections(&mut harness, &["math"], &["lessons", "exercises"]);
    harness.step();
    snapshot(&mut harness, "courses-lessons-light");

    // The first lesson row's Read button jumps to the Read tab with the
    // lesson open (the reader lives there now).
    click_read_button(&mut harness);
    harness.step();
    assert_eq!(
        harness.state().screen,
        Screen::Read,
        "Read opens the Read tab"
    );
    assert_eq!(
        harness.state().read_open,
        Some(("math".to_string(), "math-lesson-1".to_string()))
    );

    learn_core::fs::remove_file(&db).ok();
}

/// The Read tab (FORMAT.md §3): the grouped lesson list with its
/// continue-reading shortcut, the reader of the open lesson, the
/// read-state flip, and the auto-mark edge case — unmarking at the
/// bottom must not re-mark on the next frame.
#[test]
fn renders_the_read_tab() {
    one_harness_at_a_time!();
    let mut courses = fixture_courses();
    // A one-word lesson: it fits the reader panel without scrolling, so
    // opening it auto-marks it read (already "at" its bottom).
    let short = learn_core::loader::load_str(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("short.toml"),
        r#"
        [course]
        id = "short"
        title = "Short course"
        [[lesson]]
        id = "s1"
        title = "A tiny lesson"
        body = "One sentence is plenty to read."
        "#,
    )
    .expect("short course");
    courses.push(short);
    let db = temp_db("read");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Read;
    harness.step();
    // The grouped list with the continue-reading shortcut.
    snapshot(&mut harness, "read-tab-light");

    // Open a long lesson: the reader renders its Markdown + LaTeX body.
    harness
        .state_mut()
        .open_lesson(Some(("math".to_string(), "math-lesson-1".to_string())));
    harness.step();
    snapshot(&mut harness, "read-lesson-open-light");

    // The header's fold caret shrinks it to a one-line strip (title +
    // Close) so the body gets the whole viewport; clicking it again
    // restores the full header.
    harness
        .query_all_by_label_contains(egui_phosphor::regular::CARET_UP)
        .next()
        .expect("the fold caret")
        .click();
    harness.step();
    assert!(
        harness.state().read_header_folded,
        "the caret folds the header"
    );
    snapshot(&mut harness, "read-header-folded-light");
    harness
        .query_all_by_label_contains(egui_phosphor::regular::CARET_DOWN)
        .next()
        .expect("the fold caret (folded)")
        .click();
    harness.step();
    assert!(!harness.state().read_header_folded, "and unfolds again");

    // Marking it read flips the row badge and the reader's button.
    harness
        .state_mut()
        .set_lesson_read("math", "math-lesson-1", true);
    harness.step();
    snapshot(&mut harness, "read-lesson-read-light");

    // The short lesson auto-marks on open (it fits without scrolling)…
    harness
        .state_mut()
        .open_lesson(Some(("short".to_string(), "s1".to_string())));
    harness.step();
    harness.step();
    assert!(
        harness
            .state()
            .read_open
            .as_ref()
            .is_some_and(|(c, l)| c == "short" && l == "s1"),
        "the reader stays open"
    );
    // …and unmarking it at the bottom does not re-mark it (the
    // edge-triggered flag): two more frames later it is still unread.
    harness.get_by_label_contains("Mark as unread").click();
    harness.step();
    harness.step();
    let conn = rusqlite::Connection::open(&db).expect("reopen read db");
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM lesson_state WHERE lesson_key = 'short:s1'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(rows, 0, "unmarking at the bottom must not re-mark");

    // Re-mark, close, and reopen: an *already-read* lesson must also
    // unmark and stay unread — the manual unmark consumes the auto-mark
    // edge for this open (the hole that made short lessons impossible to
    // unmark).
    harness.get_by_label_contains("Mark as read").click();
    harness.step();
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM lesson_state WHERE lesson_key = 'short:s1'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(rows, 1, "manual re-mark works");
    harness.state_mut().open_lesson(None);
    harness.step();
    harness
        .state_mut()
        .open_lesson(Some(("short".to_string(), "s1".to_string())));
    harness.step();
    harness.step();
    harness.get_by_label_contains("Mark as unread").click();
    harness.step();
    harness.step();
    let rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM lesson_state WHERE lesson_key = 'short:s1'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(rows, 0, "unmarking an already-read lesson sticks");

    // With every lesson read the continue-reading shortcut is gone (back
    // in list mode — the reader would hide the toolbar).
    harness.state_mut().open_lesson(None);
    harness.step();
    for (course, lesson) in [
        ("math", "math-lesson-1"),
        ("math", "math-lesson-2"),
        ("english", "en-lesson-1"),
        ("short", "s1"),
    ] {
        harness.state_mut().set_lesson_read(course, lesson, true);
    }
    harness.step();
    harness.step();
    assert!(
        harness
            .query_by_label_contains("Continue reading")
            .is_none(),
        "all lessons read ⇒ no continue-reading shortcut"
    );
    snapshot(&mut harness, "read-all-read-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The reading view of a structured lesson (list + heading — the theory
/// fixture) on a **short window**: the lesson body scrolls inside the
/// full-window panel while the header and footer stay put.
#[test]
fn renders_the_read_tab_with_a_structured_lesson() {
    one_harness_at_a_time!();
    let theory = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/theory.toml"),
    )
    .expect("fixture course");
    let db = temp_db("read-theory");
    let app = app(vec![theory], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        // Short window: the body must scroll, not squeeze the footer.
        .with_size(egui::vec2(1120.0, 480.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Read;
    harness
        .state_mut()
        .open_lesson(Some(("theory".to_string(), "th-lesson-1".to_string())));
    harness.step();
    harness.step();
    // Scroll the lesson body inside its panel.
    harness.hover_at(egui::pos2(500.0, 300.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -200.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness.step();
    snapshot(&mut harness, "read-lesson-theory-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The LaTeX showcase course through the Read view — the regression
/// baseline for baseline-aligned, device-resolution math: inline spans in
/// the structures table share the text baseline, and `$$…$$` display
/// equations centre under the heading.
#[test]
fn renders_the_latex_showcase_read_view() {
    one_harness_at_a_time!();
    let latex = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/latex.toml"),
    )
    .expect("fixture course");
    let db = temp_db("read-latex");
    let app = app(vec![latex], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Read;
    harness
        .state_mut()
        .open_lesson(Some(("latex".to_string(), "latex-lesson-1".to_string())));
    harness.step();
    harness.step();
    snapshot(&mut harness, "read-latex-showcase-light");

    // Scroll to the display-equation section (centred `$$…$$` blocks).
    harness.hover_at(egui::pos2(600.0, 400.0));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -20.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness.step();
    snapshot(&mut harness, "read-latex-showcase-display-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The Read tab's list mode: per-course collapse carets plus the
/// Expand all / Collapse all toolbar buttons.
#[test]
fn renders_the_read_tab_collapse_controls() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("read-collapse");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Read;
    harness.step();
    assert!(
        harness.state().read_collapsed.is_empty(),
        "every course starts expanded"
    );

    // Collapse all ⇒ every course card collapses to its header.
    harness.get_by_label_contains("Collapse all").click();
    harness.step();
    let collapsed = harness.state().read_collapsed.clone();
    assert_eq!(collapsed.len(), 2, "Collapse all folds every course");
    snapshot(&mut harness, "read-collapsed-light");

    // Expand all ⇒ everything comes back.
    harness.get_by_label_contains("Expand all").click();
    harness.step();
    assert!(
        harness.state().read_collapsed.is_empty(),
        "Expand all unfolds"
    );

    // A single card's caret toggles just that course.
    let caret = egui_phosphor::regular::CARET_DOWN.to_string();
    harness
        .query_all_by_label_contains(&caret)
        .next()
        .expect("a card caret")
        .click();
    harness.step();
    assert_eq!(
        harness.state().read_collapsed,
        vec!["math".to_string()],
        "the first card is the first course in load order"
    );
    snapshot(&mut harness, "read-card-collapsed-light");

    learn_core::fs::remove_file(&db).ok();
}

/// Hover + press feedback: the button's frame changes under the pointer
/// (hover fill) and while pressed (accent fill) — regression for the
/// `button_frame = false` era, where egui painted an empty frame in every
/// state and the buttons looked dead on hover / vanished on press.
#[test]
fn renders_hover_and_press_feedback() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("hover");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();

    let center = harness.get_by_label_contains("Expand all").rect().center();
    harness.hover_at(center);
    harness.step();
    snapshot(&mut harness, "courses-hover-light");

    let press = |harness: &mut Harness<LearnApp>, pressed: bool| {
        harness.event(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        harness.step();
    };
    press(&mut harness, true);
    snapshot(&mut harness, "courses-press-light");
    press(&mut harness, false);

    learn_core::fs::remove_file(&db).ok();
}

/// Unmarking a *short* lesson (one that fits the reader panel) must stick:
/// the edge-triggered auto-mark fires once per open, so "Mark as unread"
/// stays unread until the user marks it read again — and closing the
/// reader must not undo it either (the close frame would otherwise
/// re-mark the lesson at its bottom).
#[test]
fn unmarking_a_short_lesson_sticks() {
    one_harness_at_a_time!();
    let short = learn_core::loader::load_str(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("short.toml"),
        r#"
        [course]
        id = "short"
        title = "Short course"
        [[lesson]]
        id = "s1"
        title = "A tiny lesson"
        body = "One sentence is plenty to read."
        "#,
    )
    .expect("short course");
    let db = temp_db("short-unmark");
    let app = app(vec![short], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);
    harness.state_mut().screen = Screen::Read;

    let row_count = || -> i64 {
        let conn = rusqlite::Connection::open(&db).expect("reopen");
        conn.query_row(
            "SELECT COUNT(*) FROM lesson_state WHERE lesson_key = 'short:s1'",
            [],
            |r| r.get(0),
        )
        .expect("count")
    };

    // Open ⇒ the fitting lesson auto-marks on open.
    harness
        .state_mut()
        .open_lesson(Some(("short".to_string(), "s1".to_string())));
    harness.step();
    harness.step();
    assert_eq!(row_count(), 1, "auto-marked on open");

    // Unmark ⇒ stays unread across frames (no re-mark at the bottom).
    harness.get_by_label_contains("Mark as unread").click();
    harness.step();
    harness.step();
    harness.step();
    assert_eq!(row_count(), 0, "unmark sticks");

    // Closing the reader keeps it unread — the close frame must not
    // re-arm the edge into re-marking a lesson that fits the panel (the
    // header's `return` only exits the layout closure, so the body would
    // otherwise auto-mark on the very frame Close runs).
    harness.get_by_label_contains("Close").click();
    harness.step();
    harness.step();
    assert_eq!(row_count(), 0, "closing after an unmark keeps it unread");

    // Reopening re-arms the edge (FORMAT.md §3): a fitting lesson is
    // already at its bottom, so it marks itself read on open again.
    harness
        .state_mut()
        .open_lesson(Some(("short".to_string(), "s1".to_string())));
    harness.step();
    harness.step();
    assert_eq!(row_count(), 1, "reopening re-arms the auto-mark edge");

    // Unmark once more ⇒ sticks; then the manual re-mark works.
    harness.get_by_label_contains("Mark as unread").click();
    harness.step();
    harness.step();
    assert_eq!(row_count(), 0, "unmark sticks again");
    harness.get_by_label_contains("Mark as read").click();
    harness.step();
    assert_eq!(row_count(), 1, "manual re-mark works");

    learn_core::fs::remove_file(&db).ok();
}

/// A read row's direct unread toggle (the counter-clockwise arrow) marks
/// the lesson unread without opening the reading view — from both the
/// Read tab's list and the Courses tab's lessons section.
#[test]
fn marks_unread_from_the_row_toggle() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("row-unread");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    let count = || -> i64 {
        let conn = rusqlite::Connection::open(&db).expect("reopen");
        conn.query_row(
            "SELECT COUNT(*) FROM lesson_state WHERE lesson_key = 'math:math-lesson-1'",
            [],
            |r| r.get(0),
        )
        .expect("count")
    };

    harness.state_mut().screen = Screen::Read;
    harness
        .state_mut()
        .set_lesson_read("math", "math-lesson-1", true);
    harness.step();
    harness.step();
    assert_eq!(count(), 1, "the row is read");

    // The read row carries the toggle; unread rows do not.
    let glyph = egui_phosphor::regular::ARROW_COUNTER_CLOCKWISE.to_string();
    let toggles = harness.query_all_by_label_contains(&glyph).count();
    assert_eq!(toggles, 1, "exactly the read row carries the toggle");
    harness.get_by_label_contains(&glyph).click();
    harness.step();
    harness.step();
    assert_eq!(count(), 0, "the row toggle unmarks without opening");

    learn_core::fs::remove_file(&db).ok();
}

/// The exercise table's **locked** status: an exercise whose prerequisite
/// is an *unread lesson* renders as locked (the lesson named on hover)
/// instead of "new" — and unlocks once the lesson is read.
#[test]
fn renders_the_locked_status_for_unread_lesson_gates() {
    one_harness_at_a_time!();
    let courses = fixture_courses(); // math + english
    let db = temp_db("locked");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness
        .state_mut()
        .expanded_courses
        .extend(["math".to_string(), "english".to_string()]);
    open_sections(&mut harness, &["math", "english"], &["exercises"]);
    harness.step();

    // math-005 gates on math-lesson-2 and en-007 on en-lesson-1 — both
    // lessons unread on a fresh database ⇒ both exercises locked.
    assert_eq!(
        harness.query_all_by_label_contains("locked").count(),
        2,
        "both lesson-gated exercises are locked"
    );

    // Reading the lesson unlocks its exercise.
    harness
        .state_mut()
        .set_lesson_read("english", "en-lesson-1", true);
    harness.step();
    harness.step();
    assert_eq!(
        harness.query_all_by_label_contains("locked").count(),
        1,
        "reading en-lesson-1 unlocks en-007"
    );

    snapshot(&mut harness, "courses-locked-light");
    learn_core::fs::remove_file(&db).ok();
}

/// A lessons-only course's card carries no Exercise button — there is
/// nothing for an exercise session to serve (FORMAT.md §3.1).
#[test]
fn renders_the_lessons_only_card_without_an_exercise_button() {
    one_harness_at_a_time!();
    let theory = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/theory.toml"),
    )
    .expect("fixture course");
    let english = learn_core::loader::load_file(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses/english.toml"),
    )
    .expect("fixture course");
    let db = temp_db("lessons-only-card");
    let app = app(vec![theory, english], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness
        .state_mut()
        .expanded_courses
        .extend(["theory".to_string(), "english".to_string()]);
    open_sections(&mut harness, &["theory", "english"], &["lessons"]);
    harness.step();

    // The nav tab is labelled "{icon}   Exercise" and carries an inner
    // label node — the *Button* with the exact "Exercise" label only ever
    // belonged to the card's button: english (with exercises) carries
    // exactly one, the lessons-only theory card none.
    assert_eq!(
        harness
            .query_all_by_role_and_label(egui::accesskit::Role::Button, "Exercise")
            .count(),
        1,
        "only the exercise-carrying course shows the button"
    );
    snapshot(&mut harness, "courses-lessons-only-light");

    learn_core::fs::remove_file(&db).ok();
}

/// Narrow-window regression (Read tab): the continue-reading shortcut and
/// the Expand / Collapse all toolbar share **one row** without
/// overlapping — the shortcut's "next unread" text truncates to keep the
/// toolbar's column clear.
#[test]
fn renders_the_read_tab_toolbar_on_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("read-narrow");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(620.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Read;
    harness.step();

    let shortcut = harness.get_by_label_contains("Continue reading").rect();
    for label in ["Expand all", "Collapse all"] {
        let rect = harness.get_by_label_contains(label).rect();
        assert!(
            !shortcut.intersects(rect),
            "the shortcut overlaps the {label} button on a narrow window"
        );
    }
    snapshot(&mut harness, "read-tab-narrow-light");

    learn_core::fs::remove_file(&db).ok();
}

/// Reader header regression: a long lesson title's column is width-capped,
/// so it wraps beside the mark/close buttons instead of sliding
/// underneath them (the title used to run under "Mark as unread").
#[test]
fn renders_the_reader_header_without_overlapping_the_actions() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("read-header");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(620.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Read;
    harness
        .state_mut()
        .open_lesson(Some(("english".to_string(), "en-lesson-1".to_string())));
    harness.step();
    harness.step();

    // "Word classes: naming words and doing words" is wider than the
    // title column on a narrow window — it must wrap, not slide under
    // the buttons. ("Mark as" matches the button whichever way the
    // auto-mark has flipped it.)
    let title = harness.get_by_label_contains("Word classes").rect();
    for label in ["Mark as", "Close"] {
        let rect = harness.get_by_label_contains(label).rect();
        assert!(
            !title.intersects(rect),
            "the title runs under the {label} button"
        );
    }
    assert!(
        title.width() > 200.0,
        "the title keeps a readable width on a narrow window: {title:?}"
    );
    snapshot(&mut harness, "read-header-narrow-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The Exercise picker remembers its checked courses across restarts: the
/// selection persists to the `prefs` table and a fresh app over the same
/// database restores it (a database without the pref keeps the
/// all-selected default — covered by every other picker test).
#[test]
fn picker_selection_survives_a_restart() {
    one_harness_at_a_time!();
    let courses = fixture_courses(); // math + english
    let db = temp_db("remember-selection");
    let first = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| first);

    harness.state_mut().screen = Screen::Exercise;
    harness.step();

    // Uncheck everything, then re-check english via its card's checkbox.
    harness.get_by_label_contains("Select none").click();
    harness.step();
    harness
        .get_by_label_contains("Simple English Vocabulary")
        .click();
    harness.step();
    assert_eq!(
        harness.state().selected,
        vec![false, true],
        "only english stays checked"
    );
    drop(harness);

    // A restart over the same database restores exactly that selection.
    let app2 = app(courses, db.clone());
    assert_eq!(
        app2.selected,
        vec![false, true],
        "the selection is remembered"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// The order exercise's drag handles: a press-and-drag moves the row onto
/// the drop row (the arrangement reorders live), while a bare press keeps
/// it — the up/down buttons' replacement.
#[test]
fn order_exercise_drag_reorders_rows() {
    one_harness_at_a_time!();
    let db = temp_db("order-dnd");
    let app = app(fixture_courses(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Exercise;
    harness.state_mut().session_seed = Some(2);
    harness.state_mut().review_exercise("math", "math-006"); // the order fixture
    harness.step();
    harness.step();

    let order = |h: &Harness<LearnApp>| -> Vec<usize> {
        let Phase::Exercising(ex) = &h.state().phase else {
            panic!("expected an exercise, got {:?}", h.state().phase);
        };
        ex.inputs.order_current.clone()
    };
    let before = order(&harness);
    assert!(before.len() >= 2, "the fixture has several items");

    let glyph = egui_phosphor::regular::HAND_GRABBING;
    let handles: Vec<egui::Rect> = harness
        .query_all_by_label_contains(glyph)
        .map(|n| n.rect())
        .collect();
    assert_eq!(handles.len(), before.len(), "one handle per row");
    let start = handles[0].center();

    // A bare press (no movement) must not reorder.
    harness.hover_at(start);
    harness.event(egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    assert_eq!(order(&harness), before, "a press alone keeps the order");

    // Drag row 0 onto row 1: the arrangement swaps live.
    let drop = handles[1].center();
    harness.event(egui::Event::PointerMoved(drop));
    harness.step();
    let after = order(&harness);
    assert_eq!(
        after[1], before[0],
        "the dragged item lands on the drop row"
    );
    assert_eq!(after[0], before[1]);

    // Release: the drag ends and the arrangement sticks.
    harness.event(egui::Event::PointerButton {
        pos: drop,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    assert_eq!(order(&harness), after, "the release keeps the arrangement");
    snapshot(&mut harness, "order-dnd-light");

    // Flicker regression: rest the pointer *between* two rows. The old
    // nearest-handle target flipped back and forth every frame while the
    // pointer sat between the two handles (the two rows swapping rapidly);
    // the rounded pointer displacement swaps once and stays put.
    let pitch = (handles[1].center().y - handles[0].center().y).abs();
    let between = egui::pos2(handles[0].center().x, handles[0].center().y + 0.6 * pitch);
    harness.hover_at(handles[0].center());
    harness.event(egui::Event::PointerButton {
        pos: handles[0].center(),
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness.event(egui::Event::PointerMoved(between));
    for _ in 0..4 {
        harness.step();
    }
    let settled = order(&harness);
    for _ in 0..4 {
        harness.step();
    }
    assert_eq!(
        order(&harness),
        settled,
        "the pointer resting between rows must not re-swap: {settled:?}"
    );
    assert_eq!(settled[1], before[1], "0.6 of a pitch swaps row 1 once");

    learn_core::fs::remove_file(&db).ok();
}

/// The exercise card's "Show answer" aid: reveals the canonical answer
/// without grading (the render-test seed serves the order exercise, whose
/// answer is canonical).
#[test]
fn show_answer_reveals_the_correct_answer() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("show-answer");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Exercise;
    harness.state_mut().session_seed = Some(1);
    let phase = harness.state_mut().start_session().expect("start session");
    harness.state_mut().phase = phase;
    harness.step();

    harness.get_by_label_contains("Show answer").click();
    harness.step(); // the click is processed …
    harness.step(); // … and the reveal renders on the following frame
    harness.get_by_label_contains("answer:");
    snapshot(&mut harness, "exercise-answer-revealed-light");

    learn_core::fs::remove_file(&db).ok();
}

/// Narrow-window regression (error banner): a long error — like the loader's,
/// which quotes the file path in backticks — wraps beside the dismiss button
/// instead of overflowing the panel, and the backtick spans render as code
/// chips rather than literal ticks.
#[test]
fn error_banner_wraps_long_errors() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("error-wrap");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(620.0, 800.0))
        .build_eframe(|_cc| app);

    harness.state_mut().error = Some(
        "adding course: loading the picked file: `/home/adam/Documents/learn_courses/\
         c-programming-final-exam-v2.toml` : TOML syntax error: missing escaped value, \
         expected one of \"]\", \"}\", \",\" or a newline"
            .to_string(),
    );
    snapshot(&mut harness, "error-banner-narrow-light");

    learn_core::fs::remove_file(&db).ok();
}

/// Narrow-window regression (the 560px picker bug report): the selection
/// cluster's right-to-left sub-layout reports no width of its own, so a
/// wrapping layout can't split it — below the threshold the count keeps
/// row one and the Select all / Select none buttons drop onto their own
/// right-aligned row instead of clipping at the panel edge (the Courses
/// toolbar's pattern). At 560pt the compact shell's freed width fits the
/// whole cluster beside the count; the drop is checked at phone width.
/// Wide windows keep the cluster on the subtitle's row.
#[test]
fn renders_the_picker_selection_toolbar_on_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("picker-toolbar-narrow");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(560.0, 640.0))
        .build_eframe(|_cc| app);
    harness.step();

    let cluster = |h: &Harness<LearnApp>| -> [egui::Rect; 3] {
        let rects: Vec<egui::Rect> = ["selected", "Select none", "Select all"]
            .iter()
            .map(|needle| h.query_all_by_label_contains(needle).next().unwrap().rect())
            .collect();
        rects.try_into().expect("count + two buttons")
    };
    let subtitle = |h: &Harness<LearnApp>| {
        h.query_all_by_label_contains("Pick one or more")
            .next()
            .expect("the picker subtitle")
            .rect()
    };
    snapshot(&mut harness, "exercise-picker-toolbar-narrow-light");
    // The compact shell (bottom tab bar) frees the width the left nav
    // used to take: at 560pt the whole cluster fits on one row,
    // right-aligned beside the count.
    let [count, none, all] = cluster(&harness);
    assert!(
        (none.center().y - count.center().y).abs() < 1.0 && none.left() >= count.right(),
        "the compact row keeps the cluster beside the count: \
         {none:?} vs {count:?}"
    );
    assert!(
        all.right() <= 560.0 && none.right() <= all.left(),
        "the cluster clips or misorders at the panel edge: {none:?} {all:?}"
    );
    // The subtitle keeps its own row above the cluster.
    let sub = subtitle(&harness);
    assert!(
        count.top() >= sub.bottom(),
        "the subtitle must keep its row on a narrow window: {sub:?} vs {count:?}"
    );

    // Below the cluster's minimum width the buttons drop onto their own
    // right-aligned row instead of clipping — the 560px bug report's
    // original regression, now checked at phone width.
    harness.set_size(egui::vec2(380.0, 640.0));
    harness.step();
    snapshot(&mut harness, "exercise-picker-toolbar-tiny-light");
    let [count, none, all] = cluster(&harness);
    assert!(
        none.top() >= count.bottom(),
        "the buttons must drop below the count on a phone-width window: \
         {none:?} vs {count:?}"
    );
    assert!(
        all.right() <= 380.0 && none.right() <= all.left(),
        "the dropped button row clips or misorders at the panel edge: \
         {none:?} {all:?}"
    );
    assert!(
        (all.right() - count.right()).abs() < 1.0,
        "the dropped rows stay right-aligned with the count: {all:?} vs {count:?}"
    );

    // Wide windows put the cluster on the subtitle's row, right-aligned
    // beside it (the Courses toolbar's pattern).
    harness.set_size(egui::vec2(1120.0, 800.0));
    harness.step();
    let [count, none, all] = cluster(&harness);
    let sub = subtitle(&harness);
    assert!(
        (none.top() - count.top()).abs() < 4.0 && (all.top() - count.top()).abs() < 4.0,
        "the cluster must share one row on a wide window: {none:?} {all:?}"
    );
    assert!(
        sub.bottom() > count.top() && sub.top() < count.bottom(),
        "the cluster must share the subtitle's row on a wide window: \
         {sub:?} vs {count:?}"
    );
    assert!(
        count.left() >= sub.right(),
        "the cluster must sit beside, not over, the subtitle: {count:?} vs {sub:?}"
    );
    assert!(
        all.right() > 1120.0 - 20.0,
        "the cluster stays right-aligned on a wide window: {all:?}"
    );

    let _ = learn_core::fs::remove_file(&db);
}

/// Short-window regression (the 440px bug report): with the adaptive
/// practice options open the card stays inside the viewport — its
/// contents scroll inside the card (the course list's floor yields
/// pixels to it) instead of the Start-practice button clipping below
/// the panel edge.
#[test]
fn renders_the_practice_card_in_a_short_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("practice-short");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1283.0, 440.0))
        .build_eframe(|_cc| app);
    harness.state_mut().practice_open = true;
    snapshot(&mut harness, "exercise-practice-short-light");

    let start_practice = |h: &Harness<LearnApp>| {
        h.query_all_by_label_contains("Start practice")
            .next()
            .expect("the Start-practice button")
            .rect()
    };
    let before = start_practice(&harness);
    assert!(
        before.bottom() > 440.0,
        "unscrolled, the button sits below the fold inside the card: {before:?}"
    );

    // Wheel over the card: its contents scroll and the button arrives.
    let title = harness
        .query_all_by_label_contains("Adaptive practice")
        .nth(1)
        .expect("the card's title label")
        .rect();
    harness.hover_at(title.center());
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    snapshot(&mut harness, "exercise-practice-short-scrolled-light");
    let after = start_practice(&harness);
    assert!(
        after.bottom() <= 440.0,
        "scrolling the card must reveal the button: {after:?}"
    );

    let _ = learn_core::fs::remove_file(&db);
}

/// Narrow-window regression (the 745px bug reports): the Courses toolbar's
/// Expand/Collapse group drops to its own row instead of overlapping the
/// search field, and the Read tab's lesson rows keep their action buttons
/// inside the card.
#[test]
fn renders_the_toolbars_on_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("toolbar-narrow");
    let app = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(745.0, 640.0))
        .build_eframe(|_cc| app);
    harness.state_mut().screen = Screen::Courses;
    harness.step();
    snapshot(&mut harness, "courses-toolbar-narrow-light");
    harness.state_mut().screen = Screen::Read;
    harness.step();
    snapshot(&mut harness, "read-toolbar-narrow-light");
    let _ = learn_core::fs::remove_file(&db);
}

/// Narrow-window regression (exercise header): the course/id label is
/// width-capped and wraps, and the counters drop onto their own
/// right-aligned row instead of running under the label and the
/// End-session button (the shared drop-down pattern).
#[test]
fn renders_the_exercise_header_on_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("exercise-narrow");
    let app = app(courses.clone(), db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(460.0, 640.0))
        .build_eframe(|_cc| app);

    let mut engine = Engine::new(courses, Some(&db))
        .expect("engine")
        .with_seed(3);
    engine.begin_session().expect("begin");
    let next = engine.next().expect("next").expect("first next");
    harness.state_mut().phase = Phase::Exercising(Box::new(ExerciseUi::new(next)));
    harness.step();
    harness.step();

    let label = harness.get_by_label_contains("· math-001").rect();
    let end = harness.get_by_label_contains("End session").rect();
    assert!(
        !label.intersects(end),
        "the course label runs under End session: {label:?} {end:?}"
    );
    let counters = harness.get_by_label_contains("done ·").rect();
    assert!(
        counters.top() >= label.bottom(),
        "the counters drop onto their own row: {counters:?} vs {label:?}"
    );
    snapshot(&mut harness, "exercise-header-narrow-light");

    learn_core::fs::remove_file(&db).ok();
}

/// Narrow-window regression (the 640px Courses trim): the fixed-width
/// search field used to inflate the central panel's minimum and push
/// the Add button and the Expand/Collapse group off the canvas — the
/// field shrinks with the window instead.
#[test]
fn renders_the_courses_toolbar_on_a_narrow_window() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("courses-narrow");
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(640.0, 640.0))
        .build_eframe(|_cc| app);

    harness.state_mut().screen = Screen::Courses;
    harness.step();
    snapshot(&mut harness, "courses-toolbar-narrow-640-light");
    for label in ["Add course", "Collapse all", "Expand all"] {
        let rect = harness.get_by_label_contains(label).rect();
        assert!(
            rect.max.x <= 640.0 && rect.min.x >= 0.0,
            "{label} trims off the canvas on a 640px window: {rect:?}"
        );
    }

    // Expanded lesson rows: the trailing Read button drops onto its own
    // row so the title keeps a readable width (the shared drop-down
    // pattern — the reserve would squeeze it to a sliver).
    harness.get_by_label_contains("Expand all").click();
    harness.step();
    harness.step();
    let title = harness.get_by_label_contains("Anchor facts").rect();
    let read_btn = harness
        .query_all_by_label_contains(&format!("{}  Read", egui_phosphor::regular::BOOK_OPEN_TEXT))
        .next()
        .expect("a lesson Read button")
        .rect();
    assert!(
        title.width() > 180.0,
        "the lesson title keeps a readable width: {title:?}"
    );
    assert!(
        read_btn.top() >= title.bottom(),
        "the Read button drops below the lesson title: {read_btn:?} vs {title:?}"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// The header's nav toggle: on desktop widths it hides the left column
/// (the bottom tab bar navigates while it is hidden) and shows it again;
/// the choice persists per database. Hiding widens the content — the
/// Courses search field grows with the freed column.
#[test]
fn the_nav_toggle_hides_and_restores_the_column() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("nav-hidden");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1120.0, 800.0))
        .build_eframe(|_cc| app);
    harness.state_mut().screen = Screen::Courses;
    harness.step();
    let add_before = harness.get_by_label_contains("Add course").rect();

    let toggle = |h: &mut Harness<LearnApp>| {
        let glyph = if h.state().nav_hidden {
            egui_phosphor::regular::CARET_RIGHT
        } else {
            egui_phosphor::regular::CARET_LEFT
        };
        // The course cards' expand chevrons are also CARET_RIGHTs — the
        // header toggle is the topmost match.
        let node = h
            .query_all_by_label_contains(glyph)
            .min_by(|a, b| {
                a.rect()
                    .center()
                    .y
                    .partial_cmp(&b.rect().center().y)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .expect("the header's nav toggle");
        node.click();
        // The click flips the flag mid-frame (the compact decision is
        // made at frame start) — step once more so the shell relayouts.
        h.step();
        h.step();
    };

    toggle(&mut harness);
    assert!(harness.state().nav_hidden, "the toggle hides the column");
    // The column is gone: the bottom tab bar navigates (its labels are
    // painted, not widgets) and the content keeps the full width — the
    // toolbar shifts left into the freed column.
    let add_hidden = harness.get_by_label_contains("Add course").rect();
    assert!(
        add_hidden.left() < add_before.left(),
        "hiding the column must widen the content: {add_hidden:?} vs {add_before:?}"
    );
    snapshot(&mut harness, "courses-nav-hidden-light");

    toggle(&mut harness);
    assert!(
        !harness.state().nav_hidden,
        "the toggle restores the column"
    );
    let add_back = harness.get_by_label_contains("Add course").rect();
    assert!(
        (add_back.left() - add_before.left()).abs() < 1.0,
        "restoring returns the width: {add_back:?} vs {add_before:?}"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// The nav toggle is a desktop-width affordance: in the width-driven
/// compact layout the bottom tab bar navigates regardless of the
/// persisted pref, so a `nav_hidden` database (collapsed at a wide
/// width, then the window shrunk) must not leave the dead expand
/// button in the header — the column can't appear at that width.
#[test]
fn the_nav_toggle_is_gone_in_compact_layout() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("nav-hidden-compact");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(460.0, 640.0))
        .build_eframe(|_cc| app);
    // The persisted hidden-column pref on a phone-width window: the
    // bottom bar navigates and the header carries no toggle. (The
    // Exercise picker paints no carets of its own, so any
    // CARET_RIGHT match would be the header's expand button.)
    harness.state_mut().screen = Screen::Exercise;
    harness.state_mut().nav_hidden = true;
    harness.step();
    harness.step();
    assert!(
        harness
            .query_all_by_label_contains(egui_phosphor::regular::CARET_RIGHT)
            .next()
            .is_none(),
        "the dead expand button must not linger in the compact layout"
    );

    learn_core::fs::remove_file(&db).ok();
}

/// A course shaped like the phone field report's: a long title, a long
/// id, tag chips and a nested list with inline-code chips (the shape that
/// made the list markers float above their lines).
fn field_report_course() -> Course {
    learn_core::loader::load_str(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("scratch.toml"),
        r#"
        [course]
        id = "c-final-exam"
        title = "Programming in C — Final Exam Course"
        tags = ["c", "programming", "exam", "compilers", "pointers"]

        [[lesson]]
        id = "c-lesson-1"
        title = "Memory classes, files, function pointers and algorithms"
        body = """
Dynamic memory: `malloc`/`free`, arrays and strings. Key points:

- Direct access: a list inserts and removes in place, without
  moving elements around.
- Stack (LIFO), queue (FIFO).
- Hash table: maps a key to a bucket, resolves collisions (e.g. by
  chaining), average `O(1)`.
- Recursion: needs a base case; risks stack overflow.
- Sorting and searching:
    - *Select sort*: picks the minimum from the remainder.
    - *Bubble sort*: swaps neighbours (`O(n^2)`).
    - *Insert sort*: inserts into the sorted part (`O(n^2)`,
      fast on nearly sorted data).
    - *qsort*: needs a comparator returning `< 0`, `0`, `> 0`.
    - *Binary search*: needs a sorted array, worst case `O(log n)`.
        """

        [[exercise]]
        id = "c-ex-1"
        kind = "true_false"
        prompt = "A stack is LIFO?"
        answer = true
        difficulty = 1
        "#,
    )
    .expect("field-report course")
}

/// The 2026-12-27 phone field report, pinned as regressions:
///
/// - **the Courses card shares the toolbar's right edge** — the list's
///   vertical scrollbar gutter used to inset every card ~18pt right of the
///   toolbar above (read as "the card spills past the window's left edge":
///   its right edge stopped short while the left stayed at the margin);
/// - **the header's fold caret** collapses the header block (search row
///   included) so the list keeps the whole viewport, and brings it back;
/// - **the History table's action buttons** sit on one column edge — the
///   header's empty action cell used to seed the first row narrower than
///   the button cluster, misaligning it against every later row;
/// - **the reader's list markers** sit on their lines (snapshot — the
///   vendored commonmark backend centres them on the text's optical
///   middle instead of the row's geometric centre).
#[test]
fn renders_the_phone_field_report_fixes() {
    one_harness_at_a_time!();
    let course = field_report_course();
    let db = temp_db("phone-fixes");
    seed(std::slice::from_ref(&course), &db);
    let app = app(vec![course], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(390.0, 780.0))
        .build_eframe(|_cc| app);

    // ---- Courses: card and toolbar share the right edge.
    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness
        .state_mut()
        .expanded_courses
        .push("c-final-exam".into());
    open_sections(&mut harness, &["c-final-exam"], &["lessons", "exercises"]);
    harness.step();
    let toolbar_right = harness.get_by_label_contains("Add course").rect().right();
    let card_right = harness
        .query_all_by_role_and_label(egui::accesskit::Role::Button, "Exercise")
        .next()
        .expect("the course card's Exercise button")
        .rect()
        .right();
    assert!(
        (toolbar_right - card_right) >= 8.0 && (toolbar_right - card_right) <= 20.0,
        "the course card stops short of the toolbar's right edge: \
         {toolbar_right} vs {card_right}"
    );
    snapshot(&mut harness, "courses-phone-light");

    // ---- The fold caret collapses the header (search row included) and
    // unfolds it again.
    harness
        .query_all_by_label_contains(egui_phosphor::regular::CARET_UP)
        .next()
        .expect("the header's fold caret")
        .click();
    // The toggle lands mid-frame (the click is processed while the
    // header renders); a second frame shows the folded layout.
    harness.step();
    harness.step();
    assert!(
        harness.state().courses_header_folded,
        "the caret folds the header"
    );
    assert!(
        harness
            .query_all_by_label_contains("Add course")
            .next()
            .is_none(),
        "the search toolbar folds away with the header"
    );
    snapshot(&mut harness, "courses-phone-header-folded-light");
    harness
        .query_all_by_label_contains(egui_phosphor::regular::CARET_DOWN)
        .next()
        .expect("the fold caret (folded)")
        .click();
    harness.step();
    harness.step();
    assert!(!harness.state().courses_header_folded, "and unfolds again");
    harness.get_by_label_contains("Add course");

    // ---- History: every row's delete buttons on one column edge.
    harness.state_mut().screen = Screen::History;
    harness.step();
    let trash_xs: Vec<f32> = harness
        .query_all_by_label_contains(egui_phosphor::regular::TRASH)
        .map(|n| n.rect().center().x)
        .collect();
    assert!(
        trash_xs.iter().copied().fold(f32::MIN, f32::max)
            - trash_xs.iter().copied().fold(f32::MAX, f32::min)
            < 1.0,
        "the delete buttons are not on one column edge: {trash_xs:?}"
    );

    // ---- The reader's list markers (the snapshot pins the alignment).
    harness.state_mut().screen = Screen::Read;
    harness
        .state_mut()
        .open_lesson(Some(("c-final-exam".to_string(), "c-lesson-1".to_string())));
    harness.step();
    harness.step();
    snapshot(&mut harness, "read-lesson-phone-light");

    learn_core::fs::remove_file(&db).ok();
}

/// The 2026-12-28 phone field report, pinned at the OnePlus Nord CE4
/// Lite's logical width (1080 device px at dpr 3 ⇒ **360 pt** — narrower
/// than any baseline before it):
///
/// - the picker's course list **shrinks to its courses** — no dead
///   scroll-area band stranded above the Start-session buttons;
/// - the practice options card shows **its own title** without
///   scrolling (the fixed reserve used to push it into the card's
///   inner scroll area);
/// - the card borders stay **equidistant from the screen edge** (the
///   central panel's 8 pt default inset read as "cropped" on the right).
#[test]
fn renders_the_360pt_phone_field_report() {
    one_harness_at_a_time!();
    let course = field_report_course();
    let db = temp_db("phone-360");
    seed(std::slice::from_ref(&course), &db);
    let app = app(vec![course], db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(360.0, 790.0))
        .build_eframe(|_cc| app);

    // ---- Exercise picker: the list shrinks to the one course, and the
    // practice card keeps its title on screen.
    harness.state_mut().practice_open = true;
    harness.step();
    harness.step();
    let img = harness.render().expect("headless render");
    let wf = harness.state().palette.window_fill;
    let win = (wf.r() as i16, wf.g() as i16, wf.b() as i16);
    let x = (img.width() / 2) as u32;
    // Walk up from just above the buttons through the window-fill band:
    // the dead gap a non-shrinking list used to leave (≈ 90 pt) vs the
    // ~12 pt of explicit spacing a shrunk list leaves.
    let mut gap = 0i64;
    let mut y = harness.get_by_label_contains("Start session").rect().min.y as i64 - 4;
    while y > 0 {
        let px = img.get_pixel(x, y as u32);
        let d = (px.0[0] as i16 - win.0) + (px.0[1] as i16 - win.1) + (px.0[2] as i16 - win.2);
        if d.abs() > 12 {
            break;
        }
        gap += 1;
        y -= 1;
    }
    assert!(
        gap < 24,
        "the picker strands a dead band above the buttons: {gap} px"
    );
    let title = harness
        .query_all_by_label_contains("Adaptive practice")
        .nth(1)
        .expect("the practice card's title label");
    let title = title.rect();
    assert!(
        title.min.y >= 0.0 && title.max.y <= 790.0,
        "the practice card's title clips off the viewport: {title:?}"
    );
    snapshot(&mut harness, "phone-360-picker-light");

    // ---- Courses: symmetric card insets.
    harness.state_mut().screen = Screen::Courses;
    harness.step();
    harness
        .state_mut()
        .expanded_courses
        .push("c-final-exam".into());
    harness.step();
    // The pinned card's two border columns, probed in pixels: the field
    // report's complaint was the right border hugging the screen edge.
    let img = harness.render().expect("headless render");
    let border = harness.state().palette.card_border;
    let y = (harness
        .get_by_label_contains("Programming in C")
        .rect()
        .min
        .y
        + 6.0) as u32;
    let cols: Vec<u32> = (0..img.width())
        .filter(|x| {
            let px = img.get_pixel(*x, y);
            (px.0[0] as i16 - border.r() as i16).abs() <= 10
                && (px.0[1] as i16 - border.g() as i16).abs() <= 10
                && (px.0[2] as i16 - border.b() as i16).abs() <= 10
        })
        .collect();
    let left = cols.first().copied().expect("the card's left border");
    let right = cols.last().copied().expect("the card's right border");
    assert!(
        (left as i32 - (img.width() as i32 - 1 - right as i32)).abs() <= 2,
        "the card's borders are not equidistant from the edge: {left} vs {right}"
    );
    snapshot(&mut harness, "phone-360-courses-light");

    // ---- Read: the list folds the same way at this width.
    harness.state_mut().screen = Screen::Read;
    harness.step();
    snapshot(&mut harness, "phone-360-read-light");

    learn_core::fs::remove_file(&db).ok();
}

/// History's card spans the window's remaining height (the field-report
/// bonus): at desktop size the frame's fill reaches the bottom inset
/// with a ten-row list instead of stranding dead page below it, while
/// the margin strip below the frame stays the window fill.
#[test]
fn history_card_spans_the_window_height() {
    one_harness_at_a_time!();
    let courses = fixture_courses();
    let db = temp_db("history-span");
    seed(&courses, &db);
    let app = app(courses, db.clone());
    let mut harness: Harness<LearnApp> = Harness::builder()
        .wgpu()
        .with_accessibility_check(false)
        .with_size(egui::vec2(1010.0, 760.0))
        .build_eframe(|_cc| app);
    harness.state_mut().screen = Screen::History;
    harness.step();
    harness.step();
    let img = harness.render().expect("headless render");
    let p = harness.state().palette;
    // The palette in the same space as the rendered pixels (u8).
    let card = (
        p.card_fill.r() as i16,
        p.card_fill.g() as i16,
        p.card_fill.b() as i16,
    );
    // The strip below the frame is the central panel's fill, not the
    // window's (the panel covers the whole middle).
    let win = (
        p.panel_fill.r() as i16,
        p.panel_fill.g() as i16,
        p.panel_fill.b() as i16,
    );
    let x = (img.width() - 60) as u32; // inside the central panel, clear of the nav
    let h = img.height() as i64;
    // Inside the stretched frame (its bottom edge sits 8 pt from the
    // window's): card fill, not window fill.
    let near_bottom = img.get_pixel(x, (h - 16) as u32);
    let d_card = (near_bottom.0[0] as i16 - card.0)
        + (near_bottom.0[1] as i16 - card.1)
        + (near_bottom.0[2] as i16 - card.2);
    assert!(
        d_card.abs() <= 12,
        "the frame stops short of the window: {near_bottom:?}"
    );
    // The panel's margin strip below the frame stays window fill.
    let margin = img.get_pixel(x, (h - 3) as u32);
    let d_win =
        (margin.0[0] as i16 - win.0) + (margin.0[1] as i16 - win.1) + (margin.0[2] as i16 - win.2);
    assert!(
        d_win.abs() <= 12,
        "the margin strip is not window fill: {margin:?}"
    );
    snapshot(&mut harness, "history-span-desktop-light");

    learn_core::fs::remove_file(&db).ok();
}
