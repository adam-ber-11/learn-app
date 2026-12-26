# ROADMAP

Implementation state and planned direction. Status legend:
✅ done · 🚧 in progress · ⏳ planned · 💭 backlog (open questions).

Last updated: 2026-12-26 (v0.2.1 — the compact small-display layout:
bottom tab bar + icon-only theme switcher below 600/520 pt, the nav-column
hide toggle, the small-window layout fixes for the lesson/reader/exercise
headers, the Courses toolbar and the adaptive practice popup. Previously:
v0.2.0 — the WASM web build on GitHub Pages,
the infinite practice goal, the "Show answer" aid, remembered course
selection, LaTeX baseline/sharpness fixes + the `latex.toml` showcase,
the narrow-window layout fixes, render baselines Linux-only. Previously:
v0.1.1 — Windows support with per-OS render
baselines, the CI / release pipelines, rustfmt gate; the pre-publish
review pass — CLI parity commands `backup`/`import`/
`settings`, orphan-row pruning unified, WAL + busy timeout, local-day
analytics bucketing, repo/doc hygiene; M9 lessons; the fast cycle; M7
swapped the scheduler to FSRS).

---

## Current state

**GUI-first, workspace split.** `learn validate | session | stats |
sessions | lessons | lesson | reset | export | backup | import | settings`
all work end-to-end against the fixture courses
(`courses/math.toml`, `english.toml`, `logic.toml`, `theory.toml`,
`latex.toml`);
sessions are recorded, stats render a table with a due horizon and a
7-day activity summary, and `--db`/`--courses`/`learn.toml` give multiple
independent instances. **Bare `learn` opens the egui GUI** — course picker,
all 9 exercise kinds, markdown prompts/explanations, hints, feedback,
session summaries — and the GUI is the **preferred interface**; the CLI
stays supported for scripting/CI (`--json`, batch commands, piped sessions).

**M6b + M6c shipped the rest of the GUI**: nine switchable themes
(light/dark/paper/high-contrast/synthwave/sakura/bubblegum/neon-arcade/
gilded-deco + follow-system, persisted per database),
a Progress dashboard (course cards, 12-week activity heatmap, streaks,
upcoming-review forecast), a course browser with per-exercise status and
jump-to-review, session history, settings (FSRS knobs, snapshot
import/export), LaTeX math rendering, keyboard shortcuts — plus headless
render tests that compare committed PNG baselines of every screen and theme.

**M7 swapped the scheduler**: SM-2 → FSRS (the `fsrs` crate, FSRS-7
defaults). Memory state (stability/difficulty) replaces the ease factor;
the `desired_retention` pref replaces the ease floor. Queue policy
(prerequisite gating, overdue-first, `daily_new`) is unchanged.

**Web build shipped**: the whole GUI also compiles to WebAssembly
(`crates/learn-web`, Trunk) and deploys to GitHub Pages on `v*` tags —
progress and uploaded courses persist in the browser (localStorage), and
the file dialogs work in both worlds behind one API (`learn_gui::dialogs`).

**Tests & lint**: `cargo test --workspace` (unit + integration + headless
render baselines) green; clippy-clean by default **and**
`--no-default-features`; the wasm build is compile-checked on every push.
Course files: `docs/INSTRUCTIONS.md` is the copy-paste brief for LLM-authored courses.

```
learn_app/
├── Cargo.toml        workspace + root `learn` bin (feature `gui` default-on)
├── src/cli/          ✅ validate / session (multi-course, practice) / stats
│                     sessions (list/delete) / lessons / lesson / reset /
│                     export / backup / import / settings
├── crates/learn-core/ ✅ model / loader / grading / engine / storage / config /
│                     hash / parse / analytics — the UI-agnostic core
├── crates/learn-gui/  ✅ egui app: course picker, per-kind widgets, feedback,
│                     summaries, dashboard, courses, history, settings —
│                     exposed as `learn_gui::run(courses, db, courses_dir)`
├── crates/learn-web/  ✅ wasm entry (Trunk): browser storage + the Pages deploy
└── courses/           ✅ math/english/logic fixtures (every kind) + theory
                        (lessons-only) + docs/ specs
```

---

## Milestone history

The foundational milestones (M1 model/loader → M6c dashboard & themes,
including the post-M6c screenshot-review fixes) are archived in
[`docs/HISTORY.md`](docs/HISTORY.md). Everything from M7 on stays below.

## ✅ M7 — FSRS replaces SM-2

- **Scheduler**: the `fsrs` crate (FSRS-7 default parameters) drives
  `scheduler::review` — stability/difficulty memory state, forgetting-curve
  intervals, native relearning on lapse. Rating mapping, hint penalty,
  prerequisite gating, overdue-first queue policy and the `daily_new` cap
  are unchanged.
- **State**: `srs_state` stores FSRS memory (`stability`, `difficulty`,
  `stability_fast`, `last_review`) instead of `ease`; migration 4 drops
  existing schedules (attempt history survives).
- **Knobs**: `ease_floor` pref → `desired_retention` (default 0.9, GUI
  slider 0.70–0.95); `learn stats` shows mean stability instead of ease.
- Day granularity kept: sub-day FSRS intervals round the due date up.
- Per-user parameter fitting (`compute_parameters`) deferred — the attempts
  log already carries everything the optimizer needs.

---

## ✅ Post-M7 cleanup (2026-12-19) — audit follow-through

Codebase audit (`~/.opencode/plan/learn_app-cleanup.md`) executed in seven
phases; no user-visible behavior change beyond the two notes below.

- **Correctness**: `order` exercises now require distinct `items` (the
  grader ranks items — duplicates were ungradeable); course/exercise ids may
  not contain `:` (it separates the halves of the storage key). Both are
  `learn validate` rules (FORMAT.md §6). The hint penalty lives in exactly
  one place (the engine — `scheduler::review` lost its dead `hinted`
  param); `Engine::study` returns `NextUp`, not `Result<Option<…>>`.
- **Hashing**: one recipe in `hash.rs` (`content_hash`, `course_hash` —
  course hashes sort by exercise id, so engine and snapshot import agree);
  the engine hashes every exercise **once at construction** (staleness
  reset + `srs_state` seeding reuse the cache) instead of per `next()` —
  a session was O(n²) hashing before. *Behavior note*: stale schedules now
  reset when the engine starts, not when the exercise is first served.
- **Deduplication**: `storage::gather` (one grouped read → snapshot + logs
  + config) backs `learn stats`/`learn export` and the GUI dashboard,
  course browser and settings export; `analytics::SessionRow` +
  `counts_by_session` (single `GROUP BY`) replace the per-session attempt
  fetches and the twin CLI/GUI row types; `format_pct`, `format_duration`,
  `format_interval` and the color `mix()` each have one home.
- **GUI**: derived screen data is cached behind a dirty flag (invalidated
  on session end/submit, settings save, import, reset, history delete) —
  the dashboard/browser no longer re-read whole tables every frame; the
  per-exercise content hashes are computed once at startup; the math-texture
  cache clears on theme switch.
- **Render tests** now *compare* against committed PNG baselines (≤ 0.5%
  pixel tolerance; `LEARN_SNAPSHOTS=overwrite` rebaselines) with
  deterministic seeded session ids — they catch layout regressions, not
  just panics.
- **API trim**: removed `NextUp::is_shuffled`, `SrsState::prereqs_mastered`,
  `Grade::score`/`is_wrong`, the unused `engine::` re-export facade,
  `parse_answer`'s unused exercise param; `scheduler::Config` renamed
  `SchedulerConfig` (it collided with `config::Config`).
- 179 tests, clippy-clean (default **and** `--no-default-features`).

---

## ✅ M8 — Adaptive practice feed ("infinite practice")

Practice mode on the Study tab: instead of ending when the due queue runs
dry, the app keeps feeding questions ordered by the forgetting curve —
serve the exercise whose predicted recall probability is lowest
(`fsrs::current_retrievability` over the stored `stability`/`last_review`;
no new math). Design + decisions:
`~/.opencode/plan/learn_app-adaptive-practice.md`.

- **Queue**: `Engine::start_practice` runs a four-stage selection — due
  reviews first, then `scheduler::adaptive_order` (weakest-first ranking),
  then eligible new items (interleaved only when the user opts in per
  session; prereq gate + `daily_new` cap kept), then an N-goal-only
  filler. `NextUp::early` marks feed servings, `NextUp::weak` the
  weak-spot ones (GUI badge / CLI tag).
- **Ranking with noise**: the feed key is retrievability *minus* a
  failure pull (`FAILURE_PULL × min(failures, WRONGS_CAP)` — failed
  exercises rank as more forgotten, so they are fed more often) *plus*
  per-call `± FEED_NOISE` jitter (seeded ⇒ reproducible), so a stubborn
  failure does not monopolise the session; ties break by exercise key.
- **Loop prevention**: in-session seen set — a served exercise is skipped
  until it fails again (`Engine::submit` drops it on a wrong answer,
  Anki-style learn-ahead, repeats unlimited) or its retrievability decays
  below the threshold again (the early-review window).
- **Goals**: `PracticeGoal::Attempts(N)` (stop after N graded attempts;
  `practice_progress()` feeds the header readout) or `ClearWeak` (natural
  exhaustion: the weak-spot pool empties); manual "End session" always
  available; the existing `Phase::Done` summary fires on goal completion
  ("Practice complete"). The N-goal also has a **filler stage**: when the
  weak pool and new introductions run out it keeps feeding resolved
  exercises (same ranking, seen set cleared) instead of stalling.
- **Entry point**: an "Adaptive practice" button on the Study picker with
  an inline goal picker + "Include new exercises" toggle; CLI parity via
  `learn session --practice [--goal N | --clear-weak] [--no-new]`.
- **Picker layout fix**: the course list's non-shrinking ScrollArea ate
  the whole viewport and pushed the button row below the fold — the
  picker now reserves a bottom bar so the buttons are reachable.
- **Tests**: scheduler ordering/seen-set/threshold units, engine goal +
  loop-prevention + early-Good-extends-stability integration tests, CLI
  flag parsing, and render snapshots of the options row and the WEAK SPOT
  badge + goal progress. 193 tests, clippy-clean (default **and**
  `--no-default-features`).

---

## ✅ Post-M8 — Extravagant theme pack (2026-12-19)

The theme system grew from four to nine palettes (color-only additions —
new `Palette` consts in `theme.rs`, no layout changes):

- **Synthwave** (dark): deep violet background with hot magenta + cyan accents.
- **Sakura** (light): blush-cream background, deep rose accent.
- **Bubblegum** (light): candy-pink surfaces, deep magenta accent.
- **Neon Arcade** (dark): near-black background, electric green accent, purple hyperlinks.
- **Gilded Deco** (dark): espresso-green surfaces, antique gold accent.

Persisted as `synthwave` / `sakura` / `bubblegum` / `arcade` / `deco`; the
header switcher labels them "Synthwave" / "Sakura" / "Bubblegum" /
"Neon Arcade" / "Gilded Deco". No new tests were needed: the WCAG-style
contrast assertions and `theme.rs` unit tests iterate `ThemeId::ALL`, and
`renders_the_alternative_themes` now snapshots every non-default theme
(`progress-<name>.png`) — so the five new palettes are covered without a
single new test.

---

## ✅ Courses tab — add / merge / remove course files (2026-12-20)

The Courses tab became the place that manages the course files themselves
(the Progress tab's per-card Study button went away — starting a course
lives in one place now):

- **Add course** — a native file picker (`rfd`, xdg-portal on Linux),
  multi-select: several course files can be picked at once (a conflict
  dialog pauses the batch until resolved): the picked `*.toml` is loaded,
  validated, and copied into the courses directory. Conflicts resolve
  interactively — a **rename dialog** with a live validity check (entry
  box, `.toml` auto-appended) when the file name is taken, a **merge
  preview** when the course id is taken (per-collision overwrite / skip /
  rename strategies), plain copy-in otherwise. Re-picking a loaded file
  reloads it in place; picking a file already in the directory adopts it.
- **Merge** — `learn_core::merge` merges two courses sharing an id:
  collisions resolve per exercise id (*use new* / *keep existing* / *keep
  both* → rename `<id>-2`, prerequisites follow the rename; "set all"
  buttons prefill every collision), the merged course validates and is
  written back to the base file with `loader::dump` (learn-core's new
  course→TOML writer; normalized output, round-trip tested).
- **Remove course** — a trash button per card opens a confirmation dialog
  ("also remove its progress, attempts and history from the database",
  default on): the file goes, and so do the `srs_state` / `attempts` /
  `course_meta` rows; sessions strip the id (empty sessions are deleted,
  mixed sessions keep their history).
- The status banner moved from the Settings screen to the central panel,
  so every screen can report its action results.
- Per-card buttons (Study / expand / remove) stay bare at rest — the chip
  appears only on hover — and the dialogs put the alternative path
  (Replace / Overwrite) on the left, opposite the primary decision.
- Settings' snapshot path entry is gone: **Export…** / **Import…** open
  native file dialogs seeded from the last used path (or `<db>.json`).
- Every button gained hover/press feedback: the theme no longer switches
  `button_frame` off (an empty frame hid the per-state fills, so buttons
  looked dead on hover and vanished on press), and explicitly filled
  buttons (the accent primaries) get a painted hover/press tint.

New repo methods (`attempts.delete_for_course`, `course_meta.delete`,
`sessions.strip_course`) + unit tests; render-test snapshots for all
three dialogs.

---

## ✅ Settings — split export + backup import (2026-12-20)

- **Export database…** — a standalone `.db` copy of the SQLite database
  (online backup API, consistent while the app runs).
- **Export snapshot…** — the JSON progress snapshot (same format as
  `learn export` / `learn stats --json`; merge-importable).
- **Export everything…** — a `.zip` bundle: `database.db` + every
  `courses/*.toml` + `manifest.json` (format version, export time, app
  version, course list). `learn-core::storage::backup` owns the format.
- **Import…** accepts all three shapes: `.db` / `.zip` restore (the app
  re-reads courses, prefs and theme from disk — `LearnApp::reload_after_restore`;
  a zip also overwrites same-named course files), `.json` keeps the
  snapshot merge semantics.

---

## ✅ Exercise-cycle rework — the fast cycle (2026-12-20)

One exercise used to cost 3–4 actions (click the field, type, **Submit**,
then **Next exercise**) — the feedback screen demanded an action even when
there was nothing to read. The cycle now minimises the non-learning steps
(DECISIONS "Exercise cycle"):

- **Auto-advance on correct** — a correct answer with nothing left to read
  skips `Phase::Reviewing`: the next exercise serves immediately and a
  transient toast ("✓ correct · next review in 4.8 days") carries the
  verdict + schedule. Wrong / near-miss / partial always get the full
  feedback card; flashcards surface their self-rating in the toast.
- **Submit-on-pick** — `multiple_choice` / `true_false` submit the instant
  a pick lands (click, digit, or T/F); multi-part kinds keep Submit.
- **Auto-focus** — the text kinds' first answer field takes keyboard focus
  when an exercise appears (type → Enter, zero clicks); free text submits
  on Ctrl/Cmd+Enter (plain Enter keeps typing newlines).
- **Settings → Session flow** — three prefs persisted per change
  (`cycle_feedback` = `skip` / `skip_without_explanation` / `show`,
  `cycle_pick_submit` = `clicks_and_keys` / `keys_only` / `off`,
  `cycle_focus`), read back at startup and after a database restore.
- Net result: single-choice **1 action**, text **2** (hands stay on the
  keyboard), flashcard **2 keys**. Engine/CLI untouched — the GUI phase
  machine (`submit_exercise` → `next_exercise`) drives it all.
- **Sticky result toast**: the banner carrying a result stays up (top of
  the panel) until the graded exercise is *submitted* — then it is dropped
  (the new result replaces it in place, or the feedback card takes over);
  a timer-driven disappearance re-shifted the whole page mid-exercise.
  Plain banners ("Saved — …") keep their TTL; tab switches dismiss those
  only. On the summary ("Practice complete") or the picker the toast is
  stale information: it demotes to the plain TTL and fades like any other
  banner (`banner_sticky_now`).
- **Picker keyboard flow**: Enter while the practice-n field holds focus
  hands the keyboard to "Start practice" (the next Enter starts the
  practice session) instead of starting the plain session behind the
  options card.
- 5 new tests (auto-advance, explanation mode, imperfect answers,
  pref round-trip, toast snapshot); settings/feedback baselines rebaselined.
  Follow-up: the settings rows' labels float above the option centreline
  (the radio/knob response rects carry button padding the label galley
  lacks) — `knob_label` now compensates with a measured pad, pinned by a
  `settings_rows_share_their_baseline` regression test.

---

## ✅ M9 — Lessons (theory reading material)

Courses grew a second content type: **lessons** (`[[lesson]]` tables —
FORMAT.md §3). Theory/reading material with `id` / `title` / Markdown
`body` / optional `tags`, written before the exercises; a course may hold
lessons only, exercises only, or both (the `theory` fixture is the
lessons-only edge case).

- **Read/unread tracking** — `lesson_state` table (migration 5):
  `<course_id>:<lesson_id>` → `read_at` + the lesson's content hash at
  read time. Unread = no row. Reading is a *one-time fact*: content edits
  never un-read a lesson, they only badge it **updated** (the stored hash
  mismatches). `Engine::mark_read` / `mark_unread` / `lesson_read` /
  `lesson_state` / `lesson_states` are the API; orphan rows (a lesson
  renamed away or deleted) are pruned at engine construction and by
  `learn reset`.
- **Optional gating** — an exercise's `prerequisites` may reference a
  lesson id: the scheduler treats "lesson read" as satisfying that half of
  the gate (`scheduler::next_introducible`); exercise prerefs keep the
  mastery streak. Lesson ids and exercise ids are disjoint per course
  (validation rule), so a preref always resolves to one content item.
- **GUI** — a dedicated **Read** tab: a card per course with lessons
  (title + `k/N read` badge) listing its lessons through the shared row
  widget (read / unread / updated badges, read date) and an inline reader
  for the open lesson: Markdown + LaTeX via the existing commonmark/LaTeX
  stack, a *Mark as read* / *Mark as unread* button, **Esc** to close, and
  edge-triggered auto-mark on scroll-to-end (a lesson that fits the panel
  is already at its end). A **Continue reading** shortcut opens the first
  unread lesson; it disappears once everything is read. The Courses tab's
  lessons section is the browser half: the same row widget plus a **Read**
  jump into the Read tab, and an **Exercises (k/N introduced)** header
  above the exercise table. The Exercise tab's picker shows lesson counts +
  unread badges; the dashboard cards carry a `k/N lessons` badge; the
  "Nothing to study" screen points at unread lessons.
- **CLI** — `learn lessons [--course ID] [--json]` lists lessons with read
  state; `learn lesson <course> <id> [--mark-read|--mark-unread]` prints a
  lesson and flips its state; `learn stats` grew a `LESSONS` column;
  `learn validate` reports lesson counts.
- **Format plumbing** — `loader::dump` round-trips lessons (before
  exercises); the merge flow resolves lesson collisions with the same
  per-id strategies (cross-kind collisions force a rename — the id
  namespaces are disjoint); the course-level hash now folds in per-lesson
  hashes; JSON snapshots carry `lesson_hashes` + read rows (merge-import
  upserts them; pre-lessons snapshots import cleanly); removing a course
  drops its read rows. Reads survive `learn reset`.
- **Fixtures** — `math`/`english`/`logic` carry lessons (math-005 and
  lg-007 gate on one; en-007 gates on its lesson), and the new
  `theory.toml` is the lessons-only fixture. 267 tests, clippy-clean
  (default **and** `--no-default-features`).

---

## ✅ Post-M9 — Exercise / Read tab rework (2026-12-20)

GUI restructure on top of M9 (screenshot review + intuition pass):

- **Nav**: the Study tab became **Exercise** (`Screen::Exercise`, card
  buttons "Exercise", `ScreenAction::ExerciseCourse`); a sixth tab,
  **Read**, hosts lesson reading. Render baselines renamed `study-*` →
  `exercise-*`.
- **Read tab** (`screens/read.rs`): two modes. **List mode** (no lesson
  open): the continue-reading shortcut, an Expand all / Collapse all
  toolbar and one collapsible card per course with lessons (per-card
  caret), rows rendered through the shared row widget (read / unread /
  updated badges, read date) + a Read jump into the reading view.
  **Reading view** (lesson open): the lesson spans the whole window —
  header row (title · course, status badges, mark-read/unread, Close),
  a body scroll area filling the viewport, and the footer hint — the
  same full-panel idiom the Exercise tab's exercise view uses. The
  Courses tab's lessons section is the browser half (badges + a Read
  jump via `ScreenAction::ReadLesson`), and an
  **Exercises (k/N introduced)** header sits above its exercise table.
  The Exercise tab's picker shows lesson counts + unread badges; the
  dashboard cards carry a `k/N lessons` badge; the "Nothing to study"
  screen points at unread lessons.
- **Auto-mark edge trigger**: the scroll-to-end mark fires once per open
  (`read_auto_marked`, re-armed by `LearnApp::open_lesson` whenever the
  open lesson changes) — "Mark as unread" at the bottom no longer
  re-marks on the next frame. A *manual* unmark consumes the edge too:
  an already-read short lesson (one that fits the panel, i.e. always at
  its bottom) can now be unmarked and stays unread.
- **Unmarking everywhere it is needed**: read rows carry a direct
  counter-clockwise-arrow **mark as unread** toggle in both the Read
  tab's list and the Courses tab's lessons section (no opening required);
  the reading view's header offers **Mark as unread** next to the primary
  button; and a read *and updated* lesson — whose primary button is
  "Mark as read (refresh)" — keeps an explicit "Mark as unread" button
  beside it, so refreshing never hides the unmark.
- **One toolbar row + capped header columns** (screenshot review): the
  continue-reading shortcut and the Expand / Collapse all controls share
  a single row on the Read tab — the shortcut's column is width-capped
  (the "next unread" text truncates), and windows too narrow for both
  stack the toolbar onto its own right-aligned row; the reader's header
  likewise caps the title column, so long titles wrap beside the
  mark/close buttons instead of sliding underneath them.
- **Close-frame unmark fix**: the header's `return` only exited the
  layout closure, so closing the reader ran the body's auto-mark on the
  same frame — re-marking a short lesson the user had just unmarked
  ("takes no effect after pressing close"). The auto-mark now requires
  the reader to still be open (`read_open.is_some()`); reopening still
  re-arms the edge (FORMAT.md §3).
- **Courses table statuses**: an exercise gated behind an unread lesson
  renders a **locked** chip (lock glyph; the gating lesson named on
  hover) instead of "new" until the lesson is read, and a lessons-only
  course card drops its Exercise button (nothing to serve).
- **Courses tab**: an **Exercises (k/N introduced)** section header above
  the exercise table (same idiom as the `Lessons (k/N read)` header), so
  the table no longer starts bare.
- **Exercise tab picker**: the lessons-only card's Read button is gone
  (the Read tab is the single reading entry point), and the meta row's
  exercise/lesson gap is emitted only *between* rendered labels — a
  lessons-only card's meta row now starts at the same x as every other
  card's (regression test compares the two label rects).
- **Reader height**: a nested `ScrollArea`'s available height is the
  *remaining* outer-viewport space at its position, so the reader panel
  once collapsed when its card sat low in the list (first cured with
  `min_scrolled_height` == `max_height`). The full-window reading view
  above removed the nesting altogether: the body scroll area now fills
  the viewport inside its panel and scrolls there;
  `renders_the_read_tab_with_a_structured_lesson` pins a structured
  lesson scrolling inside its panel on a short window.
- **Fixtures/tests**: `renders_the_read_tab` (grouped list, reader,
  read-state flip, unmark-at-bottom regression, continue-reading hidden
  when all read), `renders_the_courses_lessons_section_and_read_jump`,
  `renders_the_picker_lessons_only_meta` (alignment + no Read button),
  `unmarking_a_short_lesson_sticks` (unmark survives the close frame),
  `renders_the_locked_status_for_unread_lesson_gates`,
  `renders_the_lessons_only_card_without_an_exercise_button`, and the
  narrow-window no-overlap assertions
  (`renders_the_read_tab_toolbar_on_a_narrow_window`,
  `renders_the_reader_header_without_overlapping_the_actions`).

---

## ✅ Pre-publish review pass (2026-12-20)

The whole-project review before the first tag — breaking changes allowed,
no migrations owed:

- **Repo hygiene**: stale root `english.toml`/`logic.toml` (pre-lessons
  duplicates of `courses/`) and the tracked `snapshot.json` export artifact
  removed; `.gitignore` cleaned (cargo cruft block, `/snapshot.json`,
  editor dirs); empty `tests/fixtures/` dropped (the convention doc claimed
  it — fixtures are inline); MIT `LICENSE`, crate metadata
  (`license`/`repository`/`keywords`/`categories`/`rust-version`),
  `CHANGELOG.md`; GUI render baselines kept (the tests *compare* against
  them).
- **Engine/storage**: orphan `srs_state`/`lesson_state` rows pruned at
  engine construction via one shared `storage::prune_orphans` (CLI `reset`
  and the GUI Settings reset now share it too — the GUI reset previously
  skipped orphan pruning); orphan rows no longer block due reviews or the
  practice feed, and no longer inflate snapshot stats. DB opens with WAL +
  a 5 s busy timeout (the GUI holds two connections); migrations run inside
  per-step transactions; a *newer*-schema database is refused instead of
  silently misread; v6 adds `srs_state(course_id)` + `attempts(ts)`
  indexes; row-conversion errors name the offending row; `db::open` /
  `read_json` errors carry the path; `restore_database` re-migrates after
  the file swap; bundle restore re-parses every restored course file.
- **Loader/merge/model**: `load_dir` skips directories + dotfiles and
  matches the `.toml` extension case-insensitively; TOML error columns
  count characters, not bytes; empty exercise ids rejected (asymmetric with
  lessons — fixed); non-finite `numeric` answers/tolerances rejected at
  load; merge remaps prerequisites pointing at *renamed lessons* (was
  exercise-only — a dangling-prereq bug); new authoring warnings
  (duplicate option texts, empty course, duplicate prerequisite entries).
- **Scheduler**: `lapses` saturating; interval clamp instead of a double
  unwrap; the default `FSRS` parameter set built once per process.
- **CLI ⇄ GUI parity**: `learn backup` / `learn import` / `learn settings`
  on the existing core APIs (`.db`/`.json`/`.zip` dispatch, prefs list/set/
  unset with known-key validation); GUI lesson marking and `Engine::mark_read`
  now share one write helper (`write_lesson_read`); GUI error banner gets a
  dismiss button; `--goal` range-enforced (1..=500, matching the GUI) and
  `--goal`+`--clear-weak` is an error instead of a silent precedence;
  `begin_session` closes a still-open previous session; double `submit`
  refused instead of double-counting the rep.
- **Analytics**: day bucketing takes a local `FixedOffset` (the GUI passes
  the machine's) — streaks/heatmap/forecast follow the user's calendar day
  instead of UTC's.
- **Docs**: `docs/INSTRUCTIONS.md` (the LLM course-authoring brief),
  `docs/HISTORY.md` (M1–M6c archived out of ROADMAP), README updated
  (commands, packaging without `install.sh`, LLM-authoring section, AI
  disclaimer + "published as is"), FORMAT.md warning list, ARCHITECTURE
  (cli line, `rfd` dep, pragmas), CONVENTIONS (fixtures claim), DECISIONS
  (new locked rows), AGENTS.md refreshed.
- **Tests**: +30 — migration upgrade chain, future-version refusal,
  two-connection concurrency, orphan-row engine behaviour, double-submit /
  double-begin bookkeeping, spec-error table, display-shuffle parsing
  (choice/order/match), local-offset bucketing, validate warnings, bundle
  manifest mismatch, CLI functional round-trips (settings, backup/import,
  goal range).

---

## ✅ Windows support + CI/release pipelines (2026-12-21)

- **Windows**: the workspace builds/tests/clippy-clean on
  `windows-latest`; the glow backend and native dialogs were already
  cross-platform, the work was the test sweep below plus one fix: the
  size-trimmed eframe feature list had dropped `x11` (X11-only desktops
  lost the GUI) — both Linux display backends are on again.
- **Test sweep for Windows file semantics**: SQLite opens files without
  `FILE_SHARE_DELETE`, so every test that removes a temp dir while a
  connection/engine/app is alive now drops the handle first (engine_tests ×4,
  db.rs ×2, cli_smoke ×2, render_tests ×1).
- **Render-test clock pin**: `LearnApp::test_clock` (2026-12-20 12:00 +01:00,
  offset included) replaces `Utc::now()` / `Local::now()` on the
  date-dependent screens (Progress/Courses/History) and pins `Engine`
  sessions via `set_now` — the PNG baselines and session stamps no longer
  drift with the capture day or machine timezone; baselines rebaselined once
  against the pinned clock.
- **CI** (`.github/workflows/ci.yml`): push/PR → Linux + Windows matrix
  running `cargo fmt --check`, the headless build, `cargo test --workspace`
  and both clippy configurations (`-D warnings`), with `rust-cache`; the
  ubuntu leg installs mesa so the render tests get a software Vulkan
  adapter (the runner has no GPU and no Vulkan ICD).
- **Per-OS snapshot baselines**: the wgpu rasterizers differ beyond the
  0.5% pixel tolerance (Vulkan/llvmpipe vs D3D12/WARP), so Windows compares
  against `<name>-windows.png` and the `Snapshots` workflow (dispatch)
  regenerates + commits both sets.
- **Release** (`.github/workflows/release.yml`): tag `v*` (or
  `workflow_dispatch`) → per-OS archives (linux/windows/macos, desktop files
  on Linux) + `SHA256SUMS`, published via `gh release create`; a guard step
  fails when the tag doesn't match the crate version. crates.io publishing
  stays manual.
- **rustfmt**: one-time workspace reformat (191 spots); CI gates on
  `cargo fmt --check` from now on.
- **Compact small-display layout**: below 600 pt of window width the nav
  column becomes a bottom tab bar and the header's theme switcher an
  icon-only combo below 520 pt; the picker's action row wraps and the
  summary's stat cards stack on narrow windows, and the session bodies
  scroll inside the leftover height on short ones so their action rows
  stay pinned. On desktop widths a header toggle docks the column away
  (persisted per database, bottom bar navigates while hidden); the
  Courses toolbar's search field shrinks with the window instead of
  trimming the row. Desktop widths keep the classic shell; render tests
  cover portrait + landscape phones. CHANGELOG `[Unreleased]`.
- **Docs**: README/AGENTS/DECISIONS/ARCHITECTURE state the Windows data dir
  (`%APPDATA%\learn_app\data`); DECISIONS gains locked rows (Linux display
  backends, render-test clock, CI & release); CONVENTIONS' definition of done
  gains the CI gate; CHANGELOG `[Unreleased]`.

---

## 💭 Backlog (unscheduled)

| Item | Notes |
|---|---|
| Web bundle size | The wasm build ships ~11 MB (~5 MB gzip) — SQLite + egui + the embedded fonts. Candidates: `wasm-opt`'s shrink-level tuning, subsetting the embedded fonts, dropping unused web-sys surfaces. Only worth it if first-load time bites. |
| LLM-assisted grading | Optional second-pass grader for `free_text` synonyms; deterministic rules stay primary. v2 candidate. |
| Code-write exercises | `kind = "code"` (stub + hidden tests). Format headroom reserved in FORMAT.md §9; needs an execution backend decision. |
| Audio/quiz variants | E.g. listening exercises, spaced *re-presentation* of missed items — format extension, not engine change. |
| Multi-user / sync | Attempts are already append-only + keyed; a sync layer (e.g. file-based or SQLite-over-ssh) could ride on the export format. |
| `learn review --all` batch mode | Non-interactive review runner for CI/reporting. |

---

## Known deviations & deliberate cuts

- **Grading is rule-based only** (no LLM) — DECISIONS.md, locked.
- **`match` answers are positional** (right-string per canonical pair), not
  arbitrary permutations — documented on `MatchGrader`.
- **Staleness resets the whole schedule** on any content-hash change (history
  kept) — FORMAT.md §7 allows finer granularity; simplicity chosen.
- **Some schema columns are nullable** (`course_meta.title/version/…`,
  `attempts.correct/…`) while the row readers assume non-null — a hand-
  edited NULL surfaces as a typed `StorageError::BadRow` naming the row
  instead of a `NOT NULL` table rebuild. Acceptable at this scale.
- **`strip_course` is N+1** over the sessions table (read → JSON-parse →
  update per row) — fine for human-scale histories.
- **GUI is egui** (M6a) — self-drawn, not "native"; chosen for immediate-mode
  fit with the engine's `next`/`submit` loop. Engine stays toolkit-agnostic.