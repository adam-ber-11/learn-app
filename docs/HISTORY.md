# History

Milestone record — what shipped when. The live state (current architecture,
backlog, known deviations) lives in [`ROADMAP.md`](../ROADMAP.md); this file
is the archived detail of the foundational milestones M1 → M6c.

---

## Milestones

### ✅ M1 — Model, loader, validation
- Typed model: `Course`, `Exercise`, 9-kind `ExerciseKind`, polymorphic
  `answer`/`answers` fields, multi-slot `fill_blank` parsing.
- Loader with span-aware TOML errors, canonical content hashing, `load_dir`.
- Validation per FORMAT.md §6: prerefs, cycles, answer⊆options, permutations,
  tolerance rules; authoring warnings. `learn validate` exits non-zero on errors.
- 20 tests; the fixture courses validate with zero errors/warnings.

### ✅ M2 — Graders
- One grader per kind family behind a `Grader` trait + `grade()` dispatcher.
- Text grading: regex-first with literal fallback, `(?i)` case folding,
  normalization per `GradingOptions`.
- Partial credit: normalized Kendall tau (`order`), pair fraction (`match`).
- Numeric near-miss (≤2× tolerance) surfaced for engine mapping.
- 47 tests, table-driven per CONVENTIONS.md.

### ✅ M3 — Storage
- SQLite via `rusqlite` (bundled); `PRAGMA user_version` migrations.
- Tables: `course_meta`, `srs_state` (incl. `consecutive_correct` mastery
  gate), append-only `attempts` (UUID ids, JSON answers, seed for replay).
- Repository traits + SQLite impls; `is_stale` content-hash helper.
- 12 tests (in-memory DB).

### ✅ M4 — Engine + CLI session
- SM-2: interval ladder 1d → 6d → ×ease, lapse resets, hint penalty
  (rating downgrade), ease floor 1.3, initial ease seeded from difficulty.
- Selection: overdue-first reviews, prerequisite-gated introductions
  (2-consecutive-correct mastery), `daily_new` cap.
- `Engine` (UI-agnostic): `next() -> NextUp` with seeded display shuffles,
  `submit() -> Feedback` with grade→rating mapping and staleness reset.
- Interactive `learn session`: per-kind stdin parsing, hints (`h`), quit
  summary (`q`), flashcard two-phase reveal.
- 18 tests + live smoke test.

### ✅ M5 — Stats + export
- Pure `build_snapshot` → `CourseStats` per course (introduced/mastered/due,
  avg ease, attempts, accuracy).
- `learn stats [--course X]` table; `learn export [path]` pretty JSON with
  per-exercise content hashes. Shared `gather()` IO point.
- 7 tests + live smoke test.

---

### ✅ M5.5 — CLI-UX (sessions, stats table, reset, multi-instance)

- **Config**: `--db` / `--courses` global flags + optional `learn.toml`
  (precedence: flag > config file > defaults). Multiple instances = multiple
  `--db`s (`learn --db data/french.db session`).
- **Session records** (migration 2): `sessions` table + `attempts.session_id`;
  `Engine::begin_session`/`end_session` stamp every attempt. `learn session
  --course a --course b` plays several courses in one recorded session.
- **`learn sessions`**: history table (date, duration, courses, attempts,
  accuracy); `sessions delete <id>` detaches attempts, `--purge` removes them.
- **Stats**: aligned table with `█░` progress bars, due horizon (due now /
  due 7d), 7-day activity summary, `--json` escape hatch.
- **`learn reset [--course ID | --all]`**: wipes `srs_state` rows (keeps the
  append-only attempt log + session history), prunes orphaned rows, confirms
  unless `--yes`.
- 21 new tests (config precedence, session repo, formatters, engine stamping).

---

## ✅ M6a — GUI: session view (egui)

Plugged a GUI into the existing engine — **zero core changes**, as predicted:
`Engine`/`NextUp`/`Feedback` carried everything the UI needed.

- **Toolkit locked**: `egui` + `eframe` (DECISIONS.md). Separate
  `learn-gui` binary behind an optional `gui` feature — plain
  `cargo build`/`test`/`clippy` never compile the GUI stack.
- **`src/gui/`**: course picker (multi-select, mirrors `--course`), session
  engine driven from UI callbacks, feedback + summary screens, session
  records via `begin_session`/`end_session`.
- **All 9 exercise kinds** with per-kind widgets (radio/checkbox groups,
  numeric + fill-blank + free-text fields, order up/down reordering, match
  dropdowns, flashcard two-phase reveal + self-grade buttons). Display
  shuffles map back to canonical indices in pure, unit-tested
  `gui::answer` helpers — the GUI twin of the CLI's `parse_with_display`.
- **Markdown** prompts/explanations/hints via `egui_commonmark`
  (cached); LaTeX still verbatim (M6c).
- **Hints** button per exercise (rating downgrade happens engine-side).
- 7 new tests (display→answer mapping per kind, match/order permutation
  mapping, fixture-driven screen-flow test). 139 tests, clippy-clean with
  and without `--features gui`.

---

## ✅ M6.5 — GUI-first entry + workspace split

Structural refactor (no behavior change beyond the entry point):

- **Three-crate workspace**: `crates/learn-core` (model, loader, grading,
  engine, storage + `config`/`hash`/`parse` — pure helpers pulled out of
  `cli`), `crates/learn-gui` (egui app, `learn_gui::run`), and the root
  `learn_app` package (the `learn` binary: clap commands + GUI launch).
  `[workspace.dependencies]` pins every shared dep once.
- **GUI-first entry**: `Command` became optional — bare `learn` launches the
  GUI (feature `gui`, now **default-on**; `--no-default-features` stays
  headless for CI). No display + no subcommand ⇒ help + a hint line. The
  standalone `learn-gui` binary is gone.
- **Decoupling done along the way**: `content_hash` moved to a shared `hash`
  module (loader re-exports), `build_snapshot` takes `mastery_streak`
  instead of the scheduler `Config` (storage no longer imports engine), and
  the typed-line parser moved from `cli::session` to core `parse` (pure,
  UI-agnostic — the GUI's `answer.rs` stays its presentation twin).
- 141 tests, clippy-clean in both feature modes.

---

## ✅ M6b — Style system & themes

The stock egui look was the app's weakest surface; it's now a theme system
(`crates/learn-gui/src/theme.rs`).

- **Pure builders**: palette → `Visuals` + `Style` + `FontDefinitions` as
  plain functions (headless-testable), `ThemeId` + `apply(ctx, id)`;
  semantic tokens (accent, correct/near/wrong, card fills, heatmap ramp) —
  the hardcoded colors left `app.rs`.
- **Modern default** ("Learn Light"): warm paper background, deep-teal
  accent, rounded widgets, generous spacing, card-style panels, subtle
  control borders.
- **Bundled fonts**: IBM Plex Sans (+ SemiBold for headings) and JetBrains
  Mono via `include_bytes!`; Phosphor icons (`egui_phosphor`) as the glyph
  fallback for icons.
- **Themes**: Learn Light (default) / Learn Dark / Paper / High Contrast +
  "follow system" (`ctx.system_theme()`); header switcher; the choice
  persists in the `prefs` table (migration 3), per database.
- **Contrast-tested**: WCAG-style luminance assertions per palette +
  headless apply/font tests.

---

## ✅ M6c — GUI: dashboard + progress tracker

- **Navigation shell**: left nav (Study / Progress / Courses / History /
  Settings) + themed header carrying the theme switcher; the session flow
  lives under Study (`SidePanel`/`Panel` layout in `app.rs`).
- **Dashboard**: course cards (progress bars, mastered/due badges,
  accuracy, ease, weekly-accuracy sparklines), 12-week activity heatmap,
  current + longest streaks, upcoming-review forecast — derived in the
  core by `build_snapshot` + `analytics` (pure) and hand-drawn with the
  egui painter (`charts.rs`), no chart dependency.
- **Progress tracker / course browser**: search + tag filter; per-exercise
  rows with status badges (new / learning / due / mastered / stale), due
  date, interval, recent-attempt strip and a jump-to-review button
  (`Engine::study`).
- **History**: session table with delete / delete+purge (mirrors
  `learn sessions`).
- **Settings**: SM-2 knobs persisted in `prefs` and shared with the CLI
  (`stored_config`), snapshot export/import (merge semantics), schedule
  reset with confirmation; About card.
- **LaTeX**: `$…$` math renders through `latex-rust` (PNG → cached egui
  textures) via `egui_commonmark`'s math callback; verbatim fallback on
  parse errors.
- **Keyboard**: Enter submits/advances, digits pick options, `h` hints,
  `t`/`f` booleans, flashcard digits 1–4 self-grade.
- **Headless render tests** (`egui_kittest` + wgpu) save PNG previews of
  every screen and theme under `crates/learn-gui/tests/snapshots/`.

---

## ✅ Post-M6c fixes — screenshot review (2026-12-19)

- **Stacked markdown fragments**: `LearnApp::markdown` pinned its child ui
  to `ui.max_rect()`, so egui redrew *every* fragment from the container's
  top-left — flashcard backs landed on fronts, feedback explanations on
  the header row, hints on prompts. The child ui now starts at the parent's
  cursor (`new_child`'s default region).
- **Selected-label visibility**: the themes set `selection.stroke =
  Stroke::NONE`, but egui 0.38 uses `selection.stroke` as the foreground of
  *selected* `selectable_label`s (and the color of mouse-selected text) —
  the active theme row rendered as a blank highlighted bar. It is now the
  palette's text color (readable on `accent_soft` in every palette).
- **Engine clock**: `Engine::now` was frozen at construction, so every
  attempt in a session shared one timestamp and `end_session` stamped
  `ended_at == started_at` (History durations all "0s"). `begin_session` /
  `next` / `submit` / `end_session` now advance it with wall-clock time
  (`tick`); `set_now` pins the clock for tests/replays.
- **Fill-blank display**: `{{slot}}` template markers no longer leak into
  the UI — `Exercise::display_prompt` renders them as `___` blanks (GUI +
  CLI), and the input fields are labelled "Answer" / "Answer 1…N" instead
  of the raw slot names.
- **History table scaling**: the last grid column absorbs the leftover
  width so the table spans the window (actions right-align); narrow
  windows scroll sideways (`.hscroll`) instead of clipping trailing
  columns; the header subtitle yields when it would collide with the theme
  switcher. The table body moved into `LearnApp::history_table` and sits
  in the app's card idiom (fill + hairline stroke + rounding) with
  `auto_shrink([false, true])`, so the border wraps the rows tightly and
  scrolls internally once they overflow.
- **Picker meta-row alignment**: the study picker indented the
  "N exercises" + badges row with a hardcoded 28pt that missed the
  checkbox label; it now computes `spacing.icon_width + spacing.icon_spacing`
  (egui's `CheckboxStyle` gap), aligning the row exactly under the course
  title.
- **Render tests** now cover the screens above (revealed flashcard,
  feedback card, fill-blank card, open theme menu, history at 560/380px
  incl. a sideways scroll) — snapshots in `tests/snapshots/`.

---