# Architecture

## 1. Layering

Three crates (a Cargo workspace); dependencies point downward only:

```
 learn_app (root bin)                     crates/learn-gui (egui + eframe)
   clap CLI commands        ────────────────►        │
   + GUI launch path                                   │
        \                                             /
         └──────────────► crates/learn-core ◄──────────┘
                           engine/  ── pure state machine, no IO, no UI deps
                          /    \
                       grading/  storage/        loader/ ── TOML → model, validation
                          \        |                /
                           └── model/ (shared types: Course, Exercise, SrsState, Attempt)
                               (+ hash/, parse/, config/, analytics/ — pure helpers)
```

Rules:

- `model` depends on nothing but serde; `hash`/`parse`/`config` are pure too
  (`hash` uses `toml` + `sha2` for canonical exercise hashing).
- `loader` → `model`; errors carry file path + span (`thiserror`).
- `grading` depends on `model` only; one `Grader` impl per kind behind a trait.
- `engine` depends on `model` + `grading` + `storage` traits; returns plain
  `NextUp` / `Feedback` values so CLI and GUI are interchangeable.
- `storage` hides rusqlite behind small repository traits (mockable in tests).
- Only the root crate and `learn-gui` know about UI/clap; nothing in
  `learn-core` imports `egui`, `clap`, or touches stdin/stdout.

## 2. Crate layout

```
 learn_app/
 ├── Cargo.toml              # workspace + root package (`learn` bin, feature `gui` default)
 ├── src/
 │   ├── main.rs             # clap dispatch: subcommand → CLI; bare → GUI (or help)
 │   ├── lib.rs              # `cli` module + `launch_gui` (feature-gated)
 │   └── cli/                # validate / session / stats / sessions / lessons /
 │                           #   lesson / reset / export / backup / import / settings
 ├── crates/learn-core/
 │   └── src/
 │       ├── lib.rs           # config, engine, grading, hash, loader, merge, model,
 │       │                    #   parse, storage, analytics
 │       ├── fs.rs            # platform filesystem seam: native re-exports std::fs;
 │       │                    #   wasm gets an in-memory dir map with the same API
 │       ├── model/           # Course, Lesson, Exercise, ExerciseKind, SrsState,
 │       │   │                # LessonState, Attempt, Rating
 │       │   ├── course.rs    #   serde-tagged enum; polymorphic answers
 │       │   ├── progress.rs  #   FSRS state, lesson reads, attempts, sessions
 │       │   └── text.rs      #   normalization helpers shared by graders
 │       ├── loader/          # mod.rs (load, load_dir, dump), validate.rs (FORMAT.md §6)
 │       ├── merge.rs         # merging courses that share an id (GUI add flow)
 │       ├── grading/         # Grader trait + one impl per kind family (choice/numeric/
 │       │                    #   text/order/pair_match/flashcard) + `grade()` dispatcher
 │       ├── engine/          # scheduler.rs (FSRS math, gating), session.rs (Engine)
 │       ├── storage/         # db.rs (migrations), repo.rs (traits + sqlite), export.rs
  │       │                    #   (JSON snapshot), import.rs (merge), backup.rs (db copy + bundle zip),
 │       │                    #   orphan.rs (shared orphan-row pruning)
 │       ├── config.rs        # paths: flags > learn.toml > defaults ("multiple instances")
 │       ├── hash.rs          # canonical exercise content hashing (FORMAT.md §7)
 │       └── parse.rs         # typed-line → UserAnswer grammar (pure; CLI front end)
 ├── crates/learn-gui/
 │   └── src/
 │       ├── lib.rs           # `run(courses, db_path, courses_dir)` — eframe::run_native wrapper (native entry; the wasm build drives `eframe::WebRunner` from learn-web)
 │       ├── app.rs           # eframe::App shell: nav, header/theme switcher, banner
 │       │                    #   plumbing + the phase vocabulary (the session flow
 │       │                    #   lives in screens/session.rs)
 │       ├── answer.rs        # pure display-position → UserAnswer mapping (no egui, tested)
 │       ├── dialogs.rs       # file dialogs, one API on native (blocking rfd) and
 │       │                    #   wasm (async + scratch files); browser-storage seam
 │       ├── widgets.rs       # per-kind input widgets + shared chrome (primary button,
 │       │                    #   expand/collapse toolbar)
 │       ├── theme.rs         # palettes → Visuals/Style/FontDefinitions (pure, tested)
 │       ├── math.rs          # LaTeX `$…$` → latex-rust PNG → cached egui textures
 │       ├── charts.rs        # hand-drawn heatmap / bar chart / sparkline / badges
 │       ├── screens/         # session flow (picker / exercise / feedback / summary),
 │       │                    #   dashboard, courses browser (+ add/merge/remove
 │       │                    #   dialogs), lesson reader (Read tab), history, settings
 │       └── render_tests.rs  # egui_kittest headless renders → tests/snapshots/*.png
  ├── crates/learn-web/       # the wasm entry (Trunk): `main.rs` (canvas +
  │   │                       #   WebRunner + persistence timer + the entry
  │   │                       #   dialog's start gate), `storage.rs`
  │   │                       #   (localStorage: DB image + course files +
  │   │                       #   the theme mirror), `index.html` (the
  │   │                       #   pre-wasm entry dialog) + Trunk.toml
  │   └── learn.png (favicon)
 ├── courses/                 # fixture courses (math/english/logic/theory/latex) + docs/ specs
 ├── vendor/                  # vendored dependency forks:
 │   └── egui_commonmark_backend/
 │                           #   the commonmark backend fork (list-marker
 │                           #   centring + the code block's copy glyph —
 │                           #   DECISIONS "Markdown rendering fork")
 └── tests/                  # root-crate tests: cli_smoke, report_tests
     (core tests live in crates/learn-core/tests/: engine/grading/storage)
```

The old single-binary layout's invariants are unchanged: `Engine`/`NextUp`/
`Feedback` carry everything a UI needs, so the GUI and CLI drive the same
session loop.

The Courses tab also manages the course files: add (file picker — `rfd`
native dialogs / xdg-portal, the browser file input on wasm; picked blobs
are materialized into a scratch dir so the flow below is path-based) with
rename/overwrite/merge conflict resolution, and remove (confirmation
dialog; optionally drops the course's `srs_state`, `attempts`,
`course_meta` and session-list entries). Merging writes normalized TOML
back via `loader::dump` (learn-core's course→TOML writer).

The web build (`crates/learn-web`) reuses all of the above unchanged: the
same `LearnApp`, the same fs-based course flow (on the emulated FS), and a
storage layer that persists the checkpointed database image + the course
files to `localStorage` (DECISIONS "Web build").

## 3. Storage (SQLite)

```sql
CREATE TABLE course_meta (
  id TEXT PRIMARY KEY, title TEXT, version INTEGER,
  content_hash TEXT, tags TEXT              -- tags: JSON array of strings
);
CREATE TABLE srs_state (
  exercise_key  TEXT PRIMARY KEY,      -- "<course_id>:<exercise_id>"
  course_id     TEXT NOT NULL,
  content_hash  TEXT NOT NULL,         -- staleness detection (FORMAT.md §7)
  stability     REAL NOT NULL DEFAULT 0, -- FSRS memory stability (days)
  difficulty    REAL NOT NULL DEFAULT 0, -- FSRS memory difficulty (1..10)
  stability_fast REAL NOT NULL DEFAULT 0, -- FSRS-7 fast trace
  last_review   TEXT,                  -- RFC 3339; NULL until first review
  interval      REAL NOT NULL DEFAULT 0,  -- days, FSRS output
  reps          INTEGER NOT NULL DEFAULT 0,
  lapses        INTEGER NOT NULL DEFAULT 0,
  consecutive_correct INTEGER NOT NULL DEFAULT 0,  -- mastery gate (ARCH §4)
  due           TEXT NOT NULL,         -- RFC 3339
  introduced    INTEGER NOT NULL DEFAULT 0,
  FOREIGN KEY (course_id) REFERENCES course_meta(id)
);
CREATE TABLE attempts (                       -- append-only log
  exercise_key TEXT NOT NULL,
  id          TEXT PRIMARY KEY,       -- UUID v4 string
  session_id  TEXT,                   -- FK sessions.id; NULL pre-M5.5 attempts
  ts          TEXT NOT NULL,           -- RFC 3339
  answer      TEXT,                    -- JSON-encoded UserAnswer
  correct     INTEGER,
  grade       REAL,                    -- legacy SM-2 quality 0..5 (analytics only)
  rating      TEXT,                    -- again/hard/good/easy (post-mapping)
  hinted      INTEGER NOT NULL DEFAULT 0,
  seed        INTEGER              -- StdRng seed → reproducible sessions
);
CREATE TABLE sessions (                       -- one row per `learn session` run
  id          TEXT PRIMARY KEY,       -- UUID v4 string
  started_at  TEXT NOT NULL,          -- RFC 3339
  ended_at    TEXT,                   -- NULL while open
  course_ids  TEXT NOT NULL           -- JSON array of covered course ids
);
CREATE TABLE lesson_state (                    -- read/unread tracking (FORMAT.md §3)
  lesson_key   TEXT PRIMARY KEY,      -- "<course_id>:<lesson_id>"
  course_id    TEXT NOT NULL,         -- FK → course_meta(id)
  content_hash TEXT NOT NULL,         -- lesson hash at read time ("updated" badge)
  read_at      TEXT NOT NULL,          -- RFC 3339; unread = no row
  FOREIGN KEY (course_id) REFERENCES course_meta(id)
);
CREATE TABLE prefs (                          -- GUI settings (migration 3)
  key   TEXT PRIMARY KEY,       -- "theme", "daily_new", "mastery_streak", "desired_retention"
  value TEXT NOT NULL
);
CREATE TABLE exercise_exclusion (             -- feed exclusions (migration 7)
  exercise_key TEXT PRIMARY KEY,      -- "<course_id>:<exercise_id>"
  course_id    TEXT NOT NULL,
  FOREIGN KEY (course_id) REFERENCES course_meta(id)
);
CREATE INDEX idx_attempts_exercise ON attempts(exercise_key, ts);
CREATE INDEX idx_attempts_session ON attempts(session_id);
CREATE INDEX idx_lesson_state_course ON lesson_state(course_id);
CREATE INDEX idx_srs_state_course ON srs_state(course_id);   -- v6
CREATE INDEX idx_attempts_ts ON attempts(ts);                -- v6
CREATE INDEX idx_exclusion_course ON exercise_exclusion(course_id); -- v7
```

Connection pragmas (every open): `foreign_keys = ON`, `journal_mode = WAL`
and a 5 s `busy_timeout` — the GUI holds two connections on one file (the
shared settings connection + the session engine's) and a CLI run can overlap
either. Migrations are ordered functions behind `PRAGMA user_version`, each
applied inside its own transaction (a half-applied step rolls back whole);
a database whose `user_version` is *ahead* of every known migration is
refused with a clear error instead of being misread.

`learn reset` deletes `srs_state` rows (schedule restarts) but never
`attempts`/`sessions`/`lesson_state` (lesson reads survive — reading is a
user fact, not a schedule; neither do `exercise_exclusion` rows — see
DECISIONS "Excluded exercises"); it also prunes
`srs_state` rows whose exercise and `lesson_state` rows whose lesson no
longer exists in the course files — the same `storage::prune_orphans`
helper `Engine::new` runs at construction (orphan rows would otherwise
block the due reviews behind them). The GUI's Settings reset shares the
helper.
`learn sessions delete` detaches the session's attempts (`session_id` ⇒
NULL) unless `--purge` removes them too.

The database lives in the platform app-data directory (paths: README
"Where data lives"; overridden by `--db` / `learn.toml`); no external
migration crate. Backup & restore (Settings → Data and the CLI parity
commands) cover three shapes: a standalone database copy (`.db`, online
backup API), a full bundle (zip — database + course files +
`manifest.json`) and a JSON snapshot (merge-import) — DECISIONS
"Backup & restore".

## 4. FSRS specifics

- The scheduler is the `fsrs` crate (FSRS-7 default parameters; per-user
  parameter fitting deferred). `scheduler::review` is a pure adapter:
  rating → FSRS answer branch → new memory state + interval.
- Rating mapping: auto-graders → correct = `good`, wrong = `again` (or `hard`
  after ≥1 prior lapse); near-miss numeric (within 2×tolerance) = `hard`.
- Hint used during an attempt ⇒ downgrade one rating step.
- `desired_retention` (default 0.9) is the scheduler's target recall
  probability; the interval follows from the forgetting curve.
- Day granularity: sub-day FSRS intervals (e.g. relearn after `again`)
  round the due date up to one day.
- Introduction: exercise is *new-eligible* when all prerequisites have
  `consecutive_correct ≥ mastery_streak` (2 by default); otherwise it stays
  in the pool.
- **Exclusions**: an `exercise_exclusion` row (the exercise card's Exclude
  button — DECISIONS "Excluded exercises") skips both queue stages of
  `scheduler::select` (due reviews *and* new introductions) and the
  adaptive feed's weak-spot pool; the exercise stays reachable through the
  browser's Review button, and a content-hash change (the staleness reset)
  re-includes it automatically.
- Session = up to `daily_new` (default 10) new items + due reviews, overdue
  first. All parameters live in `engine::scheduler::SchedulerConfig`.
- **Adaptive practice feed** (M8): practice sessions (`Engine::start_practice`;
  CLI `learn session --practice`, GUI "Adaptive practice") queue in three
  stages: due reviews first, then the *weak-spot feed* — introduced exercises
  ordered by ascending predicted retrievability (`scheduler::adaptive_order`
  over `fsrs::current_retrievability` of the stored memory), each served at
  most once per round (an in-session seen set prevents re-spinning) — then
  eligible new introductions when opted in per session. Goals: stop after N
  attempts, or on natural exhaustion (the weak pool empties); `NextUp::early`
  marks weak-spot servings so the UI can badge them.

## 5. Dependencies

| Crate | Use |
|---|---|
| `serde`, `toml`, `serde_json` | format + export |
| `clap` (derive) | CLI |
| `directories` | platform app-data directory for the default paths (`learn-core`) |
| `rusqlite` (bundled, `backup`) | storage + the Settings database copy/restore |
| `zip` | the Settings full-backup bundle (database + courses + manifest) |
| `fsrs` | FSRS-7 scheduler + memory model (M7; optimizer unused for now) |
| `thiserror` / `anyhow` | typed errors / glue |
| `chrono` | time |
| `rand` | seedable shuffles |
| `regex` | text grading |
| `sha2` | content hashing |
| `uuid` | session + attempt ids (v4) |
| `eframe` 0.38 / `egui_commonmark` 0.27 | GUI — `crates/learn-gui` crate, behind the root's default-on `gui` feature |
| `egui_commonmark_backend` (vendored) | the commonmark backend fork — `vendor/`, DECISIONS "Markdown rendering fork" |
| `rfd` 0.18 | native file dialogs (add course, backup import/export) — xdg-portal on Linux, no GTK build dep |
| `latex-rust` 3 (`png`) + `png` | LaTeX `$…$` → PNG → egui textures (embedded STIX Two Math) |
| `egui_phosphor` 0.15 | Phosphor icon font (glyph fallback for icons) |
| `egui_kittest` 0.38 (dev) | Headless render tests + PNG snapshots |

## 6. Milestones

Milestone history lives outside this document:
[`HISTORY.md`](HISTORY.md) archives the shipped milestones (M1 → the
v0.1.1 era), `ROADMAP.md` carries the live implementation state and the
backlog, and `CHANGELOG.md` holds the release notes. Each milestone ends
green — the definition of done is in `CONVENTIONS.md`.
