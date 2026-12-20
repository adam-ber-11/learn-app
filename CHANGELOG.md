# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[semantic versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] — first release

A GUI-first guided study app: self-contained TOML course files define
exercises and lessons; progress is tracked with FSRS spaced repetition and
an adaptive weak-spot feed. Three crates — `learn-core` (UI-agnostic engine,
loader, graders, storage), `learn-gui` (egui front end), and the root `learn`
binary (clap CLI + GUI launch path).

### GUI

- **Exercise tab** — course picker with due/lesson badges; all nine exercise
  kinds (`multiple_choice`, `multi_select`, `true_false`, `numeric`,
  `fill_blank`, `free_text`, `order`, `match`, `flashcard`); hints; feedback
  card with explanation, correct answer and next-review date; rich session
  summary (accuracy, streaks, grade breakdown, most-missed).
- **Fast cycle** — three persisted prefs: feedback-on-correct auto-advance
  (sticky verdict toast), single-choice submit-on-pick, auto-focus.
- **Adaptive practice** — weak-spot feed ordered by predicted recall with
  failure pull and per-call jitter; goals = N attempts or clear-weak-spots;
  optional new-exercise interleave.
- **Read tab** — lesson reading view with mark read/unread and
  scroll-to-end auto-mark; "updated since you read" badges via content hash.
- **Progress dashboard** — per-course cards, 12-week activity heatmap,
  streaks, 14-day due forecast, weekly accuracy trends (local calendar days).
- **Courses tab** — search/filter, per-exercise status badges,
  jump-to-review, add course (native picker, rename/overwrite/merge conflict
  resolution), remove course (with optional database cleanup).
- **History** — recorded sessions with per-session stats; delete with or
  without attempts.
- **Settings** — FSRS knobs (`daily_new`, `mastery_streak`,
  `desired_retention`), export/import (database copy, JSON snapshot merge,
  full-backup zip bundle), schedule reset with orphan pruning.
- **Nine themes** + follow-system, embedded fonts, LaTeX math rendering,
  keyboard shortcuts; headless render tests compare committed PNG baselines.

### CLI

`validate` · `session` (multi-course, practice goals) · `stats [--json]` ·
`sessions list|delete` · `lessons` / `lesson --mark-read|--mark-unread` ·
`reset [--course|--all]` · `export` · `backup` · `import` · `settings`.
Global `--db` / `--courses` / `--config` flags plus a `learn.toml` config
file give multiple independent learning tracks.

### Core

- Typed course model + TOML loader with span-aware errors; validation per
  FORMAT.md §6 (errors + authoring warnings); normalized `dump` writer for
  the merge flow.
- Rule-based graders for all nine kinds (regex-first text grading, partial
  credit for `order`/`match`, near-miss for `numeric`).
- FSRS-7 scheduler; content-hash staleness resets; prerequisite + lesson
  read gating; append-only attempt log with per-attempt seeds (replayable).
- SQLite storage (`PRAGMA user_version` migrations, WAL + busy timeout),
  JSON snapshot export/import, backup bundles, orphan-row pruning.
- Progress analytics (activity grid, streaks, due forecast) — pure functions,
  clock- and offset-parameterised.

### Breaking changes accepted at 0.1.0 (no migrations yet)

- The SM-2 → FSRS migration (schema v4) **drops every stored schedule** —
  attempt history and session records survive.
- Staleness resets the *whole* schedule on any content-hash change (history
  kept); finer granularity is deferred.
- `match` answers are positional (right-string per canonical pair).
- The v0.1.0 line drops `srs_state.ease`; `desired_retention` replaces the
  ease floor.
- `learn session --goal N` and `--clear-weak` imply practice mode; passing
  both goals at once is an error.
- `load_dir` skips directories and dotfiles, and matches the `.toml`
  extension case-insensitively.
- Databases from a *newer* schema version are refused instead of silently
  misread.
