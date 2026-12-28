# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[semantic versioning](https://semver.org/spec/v2.0.0.html).

## [0.6.0] — 2026-12-28

### Added

- **A fullscreen toggle in the header.** The new corner button (right of
  the theme switcher) puts the window into borderless fullscreen and
  back, and its icon follows the platform's actual fullscreen state. The
  web build drives the browser's Fullscreen API on the canvas — eframe's
  web backend ignores viewport commands — and degrades to a no-op where
  element fullscreen is unsupported (older iOS Safari).
- **The status banner can be dismissed.** It spans the panel's full
  width and carries a close button on its right — the fast cycle's
  sticky result toast used to hang around until the next result
  replaced it.
- **Course cards fold their sections.** An expanded course's lessons
  list and exercises table each get a fold caret next to their header
  and start folded — the card shows its two section headers and nothing
  else until you unfold them. "Expand all" opens the sections along
  with the course; "Collapse all" folds them back.

### Changed

- **The exercises table caps at ~75% of the window.** Its area follows
  the rows but never spans more than three quarters of the viewport —
  long courses scroll inside that span instead of pushing the page,
  and short ones stay compact. The old fixed 8-row cap (≈384 pt)
  stranded the rest of the window on tall displays.
- **The header's chrome chips share one height.** The nav and
  fullscreen toggles were `.small()` slivers beside the 190 pt theme
  selector; they are regular buttons now. The page-fold carets and the
  Expand/Collapse-all buttons keep their small shape — those sit
  beside titles and toolbar text, where a tall chip would shout.
- **The banners' dismiss chip carries the banner's colors** — a soft
  tint of the verdict color with a matching glyph — instead of reading
  as a gray stranger bolted onto the notification, and stays the small
  chip it always was.
- **Docs: text grading spells out the unanchored-regex trap** — the
  regex-first reading of `free_text`/`fill_blank` candidates matches as
  an unanchored substring, so a plain word like `went` silently accepts
  `wentss`. `docs/INSTRUCTIONS.md` and `docs/FORMAT.md` §5 document the
  trap (and the other regex edge cases) and recommend
  `grading = { regex = false }` as the default posture for code-like
  answers; the authoring quality checklist now demands either that or
  intentional (anchored / escaped / forgiving) patterns.

### Fixed

- **List markers ride lower on their line.** The reader's bullet / hollow
  bullet dropped a notch (7% of the row height, proportional at every
  font size and scale): the eye anchors a bullet against the line's
  lower half, where the optical-middle anchoring read as high.
- **The result toast no longer doubles its phrasing** — "next review in
  in 27 minutes" reads "next review in 27 minutes" (`format_interval`
  already carries the "in …" part).
- **The Progress page's Upcoming-reviews card no longer clips at mid-size
  windows.** In the side-by-side streaks/forecast row the forecast card
  was pinned to the row's raw *remaining* width as its inner width, so
  the card's own chrome (30 pt) hung past the window edge — the right
  border and the last day's label were cropped.

## [0.5.0] — 2026-12-28

### Added

- **The History card spans the window.** The sessions table's frame now
  stretches to the bottom edge of the viewport (rows stay top-aligned
  inside it), so a short session list no longer strands dead page below
  the card — and the table's horizontal scrollbar sits at the card's
  bottom edge, on screen even on a phone.
- **A 360 pt phone regression.** Render baselines at the OnePlus Nord CE4
  Lite's logical width (1080 device px at dpr 3): the picker's card
  borders stay equidistant from the screen edge, the course list shrinks
  to its courses instead of stranding a dead band above the buttons, and
  the practice options card keeps its own title on screen.
- **`grading.regex` — text matching can opt out of the regex reading**
  (FORMAT.md §5). `grading = { regex = false }` on `free_text` (newly also
  on `fill_blank`) compares every accepted candidate as a plain literal —
  the escape hatch for code-like answers whose metacharacters mean
  themselves (`int a[n];`, `a+b`) without escaping. The default `true`
  keeps the regex-first heuristic, and the field is hash-invisible while
  default, so existing course files hash and grade byte-for-byte as before.
- **The file dialogs remember their folder.** Courses-add, import and the
  three exports all start in the folder the user last resolved a dialog in
  (persisted per database in `prefs`, `last_dialog_dir`), falling back to
  the home directory — instead of opening in the app's data storage, where
  the database happens to live.

### Changed

- **Phone cards keep their borders off the screen edge** (the 2026-12-28
  field report: "the right border looks cropped"). Card frames are now
  pinned to the measured inner width — exact-size badge chips used to
  push a plain frame a few pt past the panel's inset, so the right border
  hugged the edge while the left kept its margin. With the pin the borders
  are symmetric at egui's 8 pt inset — small displays keep the full width
  for content — the dark palettes' card borders carry more contrast, and
  the picker's course list shrinks to its content; the practice options
  card reserves its wrapped shape on phones so its title stays visible.
  The web entry dialog's CSS mirror follows the new borders (its test
  pins the match).
- **The free_text answer key is readable.** The feedback card's "correct
  answer:" line and the exercise's "Show answer" aid show the primary
  candidate on the line and the remaining accepted forms under a collapsed
  "N more accepted forms" header (one candidate per line) — no more raw
  `^int\s*\*\s*p;$ / …` pile-up. The CLI's one-line print keeps the
  primary candidate.
- **Docs:** FORMAT.md §7 states what `[course].version` actually is —
  author-facing metadata the app stores and round-trips but never reads
  or displays (staleness is content-hash driven).

## [0.4.0] — 2026-12-27

### Added

- **The feedback card shows your answer** — the review screen (the
  wrong / near-miss / partial-credit page) now renders what you actually
  answered above the canonical answer ("your answer: finish" over
  "correct answer: start"), for every kind that carries answer text:
  picked options resolve through the presentation shuffle, `match` renders
  as `left = your pick`, typed entries and orders render as typed. A
  correct attempt whose answer equals the key skips the line (no
  duplicate); the CLI `session` feedback prints it too.
- **Foldable page headers** — the Exercise picker, the Read tab's list
  and the Courses browser each carry a caret next to the page title that
  folds the header block (title, description, toolbars) away so the list
  below keeps the whole viewport; unfolded by default, and a per-visit
  affordance (the caret is all that remains when folded).

### Changed

- **The order exercise's drag handle leads the row** — the grab target
  sits at the start of every row, before its number, where the gesture
  starts; and the live reorder now moves the dragged row in whole-row
  pitches of the pointer's displacement from the press point (rounded),
  instead of chasing the nearest handle — the two rows no longer swap
  back and forth (the flicker) while the pointer rests between them.
- **The course-authoring brief warns about regex metacharacters in
  `free_text` answers** — a new grading suite (authored C-course
  exercises run through the loader and the public grader) pins the
  regex-first rule: a valid-regex candidate never falls back to literal
  comparison, so `int a[n];` reads `[n]` as a character class and
  `const double *const p;` reads ` *` as a spaces quantifier.
  `docs/INSTRUCTIONS.md` now documents the trap and the escape /
  anchor / forgiving-pattern workarounds for code-like answers.

### Fixed

- **The reader's list markers sit on their lines** — bullets and hollow
  bullets were centred on the row's geometric centre, which carries the
  font's descent space (and inline-code chips stretch the row further),
  so every marker floated above the text it stood beside. They are
  centred on the line's optical middle now. The fix lives in a vendored
  fork of `egui_commonmark_backend` (`vendor/`, see its README), which
  also gives the code block's copy button a real glyph — upstream's
  literal rendered as tofu in the bundled font stack.
- **The History table's delete buttons share one column edge** — the
  header's empty action cell seeded the first row narrower than the
  button cluster, so row one's buttons sat left of every later row; the
  header cell now carries an invisible replica of the cluster.
- **The course lists keep the full content width** — the outer scroll
  areas' vertical-scrollbar gutter used to inset every card right of the
  toolbar above (read on a phone as "the card spills past the window's
  left edge": its right edge stopped short while the left stayed at the
  margin). The scrollbars are hidden on those lists — wheel, touch and
  drag still scroll — and the cards align with the toolbar in every
  scroll state.

## [0.3.0] — 2026-12-27

### Added

- **Exclude button on the exercise card** — next to the hint button: drops
  the exercise from every feed (due reviews, new introductions, the
  adaptive weak-spot pool) and skips to the next one — the primary use is
  an exercise that looks wrong or broken. The Courses tab renders the
  exercise as **excluded** (a new status badge, with its own colour — every
  status tag now has a distinct one) with an **include** button that brings
  it back; the exercise stays reachable via Review, a content-hash change
  re-includes it, and exclusions survive `learn reset` and snapshot imports.
- **Free-text exercises pick single- or multi-line answers** — course
  authors can set `multiline = false` on a `free_text` exercise: the app
  renders a single-line answer field and Enter submits it, instead of the
  multi-line field's Ctrl/Cmd+Enter. Omitting the field keeps the
  multi-line shape every existing course already has (backward-compatible
  on disk *and* in the content hash), and the Submit row's key hint
  follows the exercise's shape.
- **The header logo links home** — clicking the app icon or the "learn"
  wordmark switches to the Exercise screen (the app's landing page) from
  any tab; both carry a "Go to exercises" tooltip.
- **Free-text exercises get the "Show answer" aid** — the reveal button
  now works for `free_text` too: it shows the exercise's accepted
  answer(s) without grading (flashcards keep their own Reveal button,
  which reveals the back). The revealed answer renders wrapped, so a long
  model answer no longer runs off a phone's card.
- **The web deploy opens with an entry dialog** — before the wasm starts,
  the page shows what the app is, the pending wasm download size, a
  Continue button and a "don't show this on future visits" toggle; the
  app builds once Continue is pressed (or the dialog is skipped), and the
  dialog paints with the theme selected in the app — the storage layer
  mirrors the theme pref into localStorage, and "follow system" resolves
  against the OS like the app's own resolver.

### Changed

- **The order exercise reorders by dragging** — each row of an `order`
  exercise carries a drag handle at its start: press and drag to move the
  row (the arrangement reorders live under the pointer; a bare press
  keeps it, so a stray tap never shuffles). The ↑/↓ button pairs are gone;
  a render test presses, drags and releases a handle to pin the gesture.
- **The reader's header folds away** — the reading view's header carries a
  fold caret: folded, it shrinks to a one-line strip (title + Close) and
  the lesson body gets the whole viewport. The "Scrolling to the end
  marks the lesson read." footer hint is gone as well — the body now also
  uses the space the footer reserved.

### Fixed

- **The feedback card's long lines wrap on phones** — the "next review
  in … — due …" line and the correct-answer line laid out at their
  natural width and ran past a phone's card edge (the review date got
  cropped); both now wrap inside the card. The feedback baseline is
  rebaselined.
- **The radio groups stack under their label again** — 0.2.2's end-of-line
  knob placement stair-stepped the radio groups on narrow windows (each
  option wrapped onto its own right-aligned line, the group clipped at
  the card edge); below 560 pt the label now stacks above the options as
  before, while the single-value entry boxes keep the end-of-line knob and
  the hint text keeps its own full-width line. Narrow-window baselines
  rebaselined.
- **A long status banner wraps instead of spilling off the window** — the
  banner's message laid out at its natural width, so on a phone an export
  path ran past the window edge (clipping the rows beside it with it); the
  message now wraps in the space beside the icon. A phone-width banner
  baseline pins the wrap.
- **The `?selftest=1` check keeps the browser's data** — the storage
  round-trip ended in a full `clear()`, so visiting the documented check
  silently wiped a real browser's saved database and course files; it now
  restores the stored keys after the round-trip.
- **A deploy swap no longer blanks the web app** — Pages caches index.html
  for ten minutes while every deploy replaces the hashed bundle, so a
  refresh inside that window pointed at deleted assets and the page stayed
  silently blank; a resource error now reloads once past the cache, and a
  second failure paints the message instead of a blank canvas.

## [0.2.2] — 2026-12-27

### Changed

- **`cargo fmt --check` joins the definition of done** — the wrapping drift
  CI caught is reformatted, and `docs/CONVENTIONS.md` now lists the fmt
  gate next to clippy so it is part of local done, not just CI.

### Fixed

- **Settings, the courses table and lesson rows no longer squeeze on
  phones** — a settings knob sits at the end of the label's line with the
  hint text on its own line below; the exercise table scrolls sideways
  (a floor width) instead of overlapping its review button onto the
  interval cell; and a read lesson's date moves under the title on narrow
  windows instead of offsetting it.
- **Phone layouts no longer clip** — the course cards (Courses + Read
  tabs) wrap their title and chip rows inside the card and drop the
  action buttons onto their own right-aligned row on narrow windows; the
  Exercise picker's title wraps beside its checkbox (clicking the title
  still toggles the course); settings rows stack the label above the
  knobs below 560 pt; and the rename / merge / remove dialogs clamp to
  the viewport instead of spilling off both edges. New phone render tests
  pin the dialogs; narrow-window baselines rebaselined.
- **Uploaded course files survive a refresh** — a course file whose name
  carries `.toml` as a non-final segment (`exam-v3_1.toml.txt`, the
  double extension phone downloads hand over) now loads on startup like
  a plain `*.toml`; previously the web build restored the file after a
  refresh but listed no course, and re-adding it collided on the name.
- **The dead expand button no longer lingers in the compact layout** —
  the header's nav-column toggle now only appears at desktop widths:
  below 600 pt the bottom tab bar navigates regardless of the
  persisted hidden-column pref, so collapsing at a wide width and then
  shrinking the window no longer leaves a `>` button that could not
  bring the column back anyway.

## [0.2.1] — 2026-12-26

### Added

- **The compact small-display layout** — the GUI adapts to phones and
  extreme aspect ratios without touching the desktop shell: below 600 pt
  of window width the left nav column becomes a **bottom tab bar**
  (icon-over-label cells, the selected one tinted) and the header's theme
  switcher collapses to an icon-only combo below 520 pt; the Exercise
  picker's start/practice row wraps onto its own line instead of clipping
  at the panel edge; the session summary's stat cards stack one per line
  instead of equal thirds; and the exercise / feedback / summary bodies
  scroll inside the leftover height so their action rows stay pinned on
  short (landscape-phone) viewports. The web shell follows suit: a `100dvh`
  canvas with `viewport-fit=cover` safe-area padding. New render tests
  cover portrait (390×784) and landscape (844×390) phones; the
  narrow-window baselines are rebaselined against the compact shell.
- **The nav column can be hidden** — a header toggle (left of the theme
  switcher, desktop widths only) docks the left navigation away and the
  bottom tab bar takes over; the choice persists per database like the
  theme. Hiding the column hands its width to the content.

### Fixed

- **Small windows no longer squeeze text into slivers** — the lesson
  rows (Read + Courses tabs), the reader's header and the exercise
  header card use the shared drop-down pattern: when the trailing
  buttons / counters would leave the title unreadable, the buttons drop
  onto their own right-aligned row instead of capping the text column
  (and the exercise header's course/id label wraps beside them).
- **The Courses toolbar no longer trims on narrow windows** — the search
  field's fixed 320 pt width inflated the central panel's minimum and
  pushed the "Add course" button (and the Expand/Collapse group) off the
  canvas at ~640 px; the field now shrinks with the window down to a
  readable minimum.
- **The adaptive practice options card no longer clips on short
  windows** — the course list's height floor yields pixels to the card,
  and the card's contents scroll inside it when the window is too short
  to show all of them: the "Start practice" button stays reachable
  instead of sitting below the panel edge.
- **The Exercise picker's selection cluster follows the toolbar
  threshold pattern** — on wide windows it shares the subtitle's row,
  right-aligned beside it (the Courses / Read toolbar pattern); below
  the threshold it drops beneath the subtitle, and when even that
  doesn't fit the "N of M selected" count keeps row one while the
  "Select all" / "Select none" buttons drop onto their own
  right-aligned row instead of clipping at the panel edge.
- **CI hardening** — the Pages workflow moves to the Node 24 action
  majors, and the ubuntu runner segfault is fixed by running one
  kittest harness at a time.

## [0.2.0] — 2026-12-25

### Added

- **The web build** (`crates/learn-web`) — the whole GUI as a WebAssembly
  app, deployed to GitHub Pages on `v*` tags (`.github/workflows/pages.yml`;
  Trunk + `wasm-opt`). Progress persists across reloads: the database image
  and the uploaded course files are checkpointed to `localStorage` on a 2 s
  timer and on `pagehide` (Settings → Data gains "Reset web data"). File
  dialogs work in both worlds — the blocking native dialogs and the
  browser's file-input/download flow share one API (`learn_gui::dialogs`);
  picked files are materialized into a scratch dir so the add/merge/import
  flows are unchanged. The course-file layer sits behind a platform
  filesystem seam (`learn_core::fs`: `std::fs` on native, an in-memory
  directory map on wasm, where `std::fs` is stubs). CI checks the wasm
  build on every push.
- **The Exercise picker remembers its selection** — the checked courses are
  persisted to the `prefs` table (`selected_courses`) and restored on the
  next launch; a database without the pref keeps the all-selected default.
- **A "Show answer" aid on the exercise card** — reveals the canonical
  answer (monospace) without grading; the kinds without one (free text,
  flashcards) don't show the button.
- **An "Infinite" practice goal** — next to "Clear weak spots" in the
  picker (and `learn session --infinite`): the weak-spot feed (then the
  filler) keeps serving the most-likely-to-be-forgotten exercises until
  the session is ended, instead of stopping on natural exhaustion.
- **`courses/latex.toml`** — a LaTeX rendering showcase fixture: one short
  lesson packed with `$…$` / `$$…$$` examples (fractions, radicals,
  matrices, `cases`, `aligned`, tags, accents, fonts). A render test
  rasterizes every math span of the course through `latex-rust`, so the
  showcase never falls back to verbatim text.
- **Read-view render baselines for the showcase** (`read-latex-showcase-*`)
  — the regression guard for math alignment/sharpness: the structures table
  (inline spans) and the display-equation section.

### Changed

- **Wrong answers repeat the exercise** — a not-quite-correct answer
  (wrong / near-miss / partial) re-serves the *same* exercise, with a
  fresh presentation seed, until it is answered correctly — in plain
  sessions and practice alike.
- **"Clear weak spots" ignores the `daily_new` pace cap** — the goal
  keeps introducing eligible new exercises until the material runs out;
  the session used to end after a few exercises while unintroduced ones
  remained (the prerequisite/lesson gates still apply, and the
  "Include new exercises" checkbox still opts out).
- **Showing the answer marks the attempt as aided** — like a hint, the
  rating drops one step before FSRS sees it, so peeking never schedules
  the exercise as fully self-recalled; the feedback card and the summary
  now say "aid used" (hint *or* revealed answer).
- **Render baselines are Linux-only; image comparison left the pipelines** —
  the 56 `<name>-windows.png` baselines and the `Snapshots` workflow are
  gone (the Windows set had drifted since its one CI regeneration).
  `LEARN_SNAPSHOTS` is now the single switch: unset **compares** against
  the committed Linux baselines, `overwrite` **rebaselines** them (Linux
  only — a WARP frame must not clobber the Linux rendering), `skip`
  renders smoke-only. CI runs the render tests with `LEARN_SNAPSHOTS=skip`
  (still the only GUI smoke on Windows), and the release pipeline gained a
  `cargo test` gate (tag pushes don't trigger CI). An intended UI change
  can no longer fail the first pipeline: rebaseline locally and commit the
  set with the change.
- **LaTeX sits on the text baseline** — the `MathImage` widget paints each
  formula so its baseline aligns with the surrounding text (the line grows
  to fit descenders, TeX style) instead of top-aligning the tight-cropped
  PNG; `$$…$$` display equations centre in the available width, as
  `courses/latex.toml` promises.

### Fixed

- **The Read tab's toolbar truncated on narrow windows** — the
  "next unread: …" label squeezed against the Expand/Collapse buttons;
  below the combined width the shortcut and the controls stack into two
  rows instead (the same threshold pattern the Courses toolbar uses).
- **Lesson rows clipped their action buttons on narrow windows** — the
  Read/Close button (and the read row's unread toggle) ran past the card
  edge; the title/id now wrap inside a width-capped column, and the tag
  chips move to their own wrapped line (a `Frame`-based badge measures
  its child at the *remaining* line width, so a chip landing on a
  nearly-full line collapsed to one character per line).
- **The Courses toolbar overlapped on narrow windows** — the Expand/Collapse
  group (a right-to-left sub-layout, which reports no width of its own)
  sat on top of the search field; below the combined width it drops to
  its own right-aligned row.
- **Literal backticks in user-facing strings** — the error banner, the
  remove-course dialog and the locked-exercise tooltip quoted ids/paths
  with backticks that rendered as stray ticks (egui's `RichText` does no
  markdown parsing). They now go through the same backtick→code-chip
  splitting the status banner already used (`theme::code_spans`).
- **The error banner overflows narrow windows** — a long error (the
  loader's quotes the file path) ran past the panel edge, hiding the
  dismiss button; the message column is now width-capped so the error
  wraps beside the button (the reader-header pattern).
- **The History table overflows on narrow windows** — a session spanning
  several long course ids stretched the table past the panel, cropping
  Accuracy / Id / the action buttons; the Courses cell now shows the
  first id + a `+N` marker with the full list on hover.
- **The History render frame is byte-stable** — `renders_every_screen_in_the_default_theme`
  renders History *after* starting a live session, and that session's
  `begin_session` id is a fresh `Uuid::new_v4()`: the History table's
  first row is the live session, so its Id cell wobbled on every run
  (absorbed by the pixel tolerance, but never byte-stable under
  `LEARN_SNAPSHOTS=overwrite`). The test now pins the id to
  `seed9999-…` — the same treatment `pin_engine_clock` gives the clock.
- **LaTeX sharpness** — formula rasters are box-downsampled on the CPU to
  the exact device-pixel grid they are displayed on (1:1 sampling at any
  scale factor, cache keyed per scale factor), replacing the bilinear-only
  minification of the 4× raster that stair-stepped thin strokes.

## [0.1.1] — 2026-12-21

### Added

- **Windows support in CI** — the workspace builds, tests and clippy-clean on
  `windows-latest` as part of `.github/workflows/ci.yml` (Linux + Windows
  matrix); data lives in `%APPDATA%\learn_app\data`.
- **CI pipeline** (`.github/workflows/ci.yml`) — `cargo fmt --check`, the
  headless build, `cargo test --workspace` and both clippy configurations
  (`-D warnings`) on every push/PR; the ubuntu leg installs mesa so the
  render tests get a software Vulkan adapter (the runner has no GPU).
- **Release pipeline** (`.github/workflows/release.yml`) — tag `v*` (or
  `workflow_dispatch`) builds `learn` for Linux, Windows and macOS, packages
  each with the desktop-integration files, and publishes the archives +
  `SHA256SUMS` as a GitHub Release. crates.io publishing stays manual.
- **`Snapshots` workflow** (`.github/workflows/snapshots.yml`) — dispatch-run
  regeneration of the render-test PNG baselines on both OSes, committed back
  to the branch.

### Changed

- **rustfmt across the workspace** — one-time reformat; CI now gates on
  `cargo fmt --check`.
- **Render tests pin the wall clock** (`LearnApp::test_clock`) — the
  Progress/Courses/History snapshots no longer drift with the capture day or
  the machine's timezone; baselines rebaselined once against the pinned
  clock.
- **Snapshot baselines are per OS** — Windows compares against
  `<name>-windows.png` (its wgpu/D3D12-WARP rasterization differs beyond the
  pixel tolerance from the Vulkan-captured set); a missing set self-baselines
  on first run.

### Fixed

- **X11 sessions** — the size-trimmed eframe feature list kept only
  `wayland`; `x11` is back (X11-only desktops had lost the GUI).
- Test cleanup no longer races SQLite's open files on Windows (connections
  are dropped before temp-dir removal — two sweeps: the engine/connection
  holders and, in a second pass, the backup round-trip's destination
  connection).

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
