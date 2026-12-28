# Decisions

Locked choices for this project. Do not relitigate without explicit user
sign-off; when a decision changes here, change it here first.

Compact decisions live in the table below; decisions that need more than a
sentence get a section in **Decision details** (with the date they were
decided). Open/deferred items are tracked in `ROADMAP.md` § Backlog.

## Locked

| Topic | Decision |
|---|---|
| Course format | TOML via `serde` (serde-tagged enum for `ExerciseKind`) — authoritative spec: FORMAT.md |
| Self-containment | one file = one course; no cross-course references |
| Exercise kinds (v1) | `multiple_choice`, `multi_select`, `true_false`, `numeric`, `fill_blank`, `free_text`, `order`, `match`, `flashcard` |
| Grading | rule-based only: regex-first, then literal; whitespace/case normalization. `grading.regex = false` (both text kinds) opts a candidate list out of the regex reading — literal-only matching. No LLM. |
| Adaptation | **FSRS** spaced repetition (the `fsrs` crate, FSRS-7 default parameters; per-user fitting deferred); introduction queue gated by `prerequisites` + 2-consecutive-correct mastery |
| Storage | SQLite (`rusqlite`, `bundled` feature) + `learn export` → JSON snapshots. `attempts` table is append-only. |
| Session bookkeeping | `begin_session` closes a previous session still open on the same engine; `end_session` is idempotent (a closed session is never re-stamped or deleted by a second call); a second `submit` without `next` is refused instead of double-counting the rep. |
| Sessions | Every `learn session` run records a `sessions` row (start/end, covered courses); attempts carry `session_id`. `sessions delete` detaches attempts; `--purge` removes them. |
| Engine clock | `Engine::now` tracks wall-clock time, advanced by `begin_session`/`next`/`submit`/`end_session` — session durations and attempt timestamps are real. `set_now` pins the clock (tests, replays). |
| Reset | `learn reset` deletes `srs_state` rows only — the attempt log, session history and lesson reads survive. |
| UI | **GUI-first**: one `learn` binary — bare `learn` opens the GUI, subcommands are the CLI (scripting/CI). Engine/grading/storage stay UI-agnostic (no tui/gtk deps outside `learn-gui`). Bare `learn` without a display prints help + a hint. |
| GUI toolkit | **`egui` + `eframe`** (immediate mode) — desktop **and** web (see "Web build" below); no mobile targets for now. The GUI is its own crate (`crates/learn-gui`, `learn_gui::run`) behind the root's `gui` feature, **on by default**; `--no-default-features` builds headless (no GUI stack). Markdown via `egui_commonmark`; LaTeX via `latex-rust` (below). |
| GUI themes | **Nine bundled palettes** — Learn Light (default) / Learn Dark / Paper / High Contrast / Synthwave / Sakura / Bubblegum / Neon Arcade / Gilded Deco — plus "follow system". Pure palette→`Visuals`/`Style` builders in `theme.rs`; the header switcher persists the choice in the `prefs` table (per database). |
| Bundled fonts | **IBM Plex Sans** (+ SemiBold for headings) and **JetBrains Mono**, embedded with `include_bytes!`; **Phosphor** (`egui_phosphor`) registered as the icon-glyph fallback. |
| Text rendering | Prompts/explanations are Markdown; code fences and `$…$` LaTeX stored verbatim, rendered by the UI layer when it exists. |
| DB pragmas | Every open sets `foreign_keys = ON`, `journal_mode = WAL` and a 5 s `busy_timeout` — the GUI holds two connections on one file (settings + the session engine) and a CLI run can overlap either. Migrations run per-step in their own transaction (a half-applied step rolls back whole); a database from a *newer* schema (`user_version` ahead of every known step) is refused with a clear error instead of silently misread. |
| Orphan rows | `srs_state` / `lesson_state` / `exercise_exclusion` rows whose exercise, lesson or course vanished from the course files are pruned by **one** helper (`storage::prune_orphans`) — at `Engine::new` construction, by `learn reset` and by the GUI's Settings reset. Orphan rows never block due reviews, the practice feed or snapshot stats; `attempts`/`sessions` are append-only and never pruned. |
| Local-day bucketing | Analytics (activity grid, streaks, due forecast) take an explicit `FixedOffset` and bucket by the *local* calendar day; the GUI passes the machine's current offset. A user's "today" is their day, not UTC's — attempt timestamps stay stored UTC. |
| Snapshot import | **Merge / upsert**: snapshot `srs_state` rows overwrite matching exercises; attempts, sessions and other rows stay; `course_meta` upserted first so the FK holds on a fresh database. |
| Snapshot exchange | GUI export/import use file dialogs (`rfd` — native path pickers, the browser's download link / file input on wasm); every dialog starts in the **remembered last-used folder** (persisted per database in `prefs`, home directory before the first pick) and the last used file name seeds the save dialogs' file name. There is no on-screen path entry — the Settings "Snapshot file" text field is gone. |
| Course merge | Two files may not share a course id, so an id collision offers *replace* or *merge*: collisions resolve per exercise id (**use new / keep existing / keep both** — the last renames to `<id>-2`; a "set all" prefill sets every collision at once), the merged course keeps the base meta, validates, and is written back to the base file with `loader::dump` — **normalized TOML** (comments/layout do not survive). |
| Linux display backends | eframe's `wayland` and `x11` are **separate features**; the size trim's `default-features = false` list must carry both, or X11-only sessions lose the GUI (`glutin_glx_sys` + `x11-dl`, ~nothing, is the whole cost). |
| Errors | `thiserror` in library modules, `anyhow` at the binary glue; loader errors include file + span where possible. |
| License | MIT — one permissive license for the whole workspace; `license`/`repository`/`keywords`/`categories` in the crate metadata are part of the published surface. |

## Decision details

### CLI paths

`--db` / `--courses` flags, optional `learn.toml` for defaults; precedence
**flag > config file > default**. Multiple instances = multiple `--db`s. The
defaults are the platform app-data directory via `directories` (paths:
README "Where data lives"), holding `learn_app.db` + `courses/`.

### CLI parity commands (2026-12-20)

`learn backup` / `learn import` / `learn settings` expose the GUI's
Settings → Data flows on the CLI: extension dispatch (`.db` database copy /
`.json` snapshot merge / `.zip` full bundle, defaulting to a timestamped zip
next to the database); `settings set` validates the engine-read keys
(`daily_new`, `mastery_streak`, `desired_retention`) and lets unknown keys
through (the GUI owns their vocabulary). The GUI remains the primary
interface — these exist for scripting/CI symmetry.

### Practice feed (2026-12-19)

**Adaptive weak-spot feed** (M8): practice sessions serve due reviews first,
then exercises ranked weakest-first *with noise and a failure pull* (failed
exercises rank as more forgotten and are fed more often; per-call jitter
stops a stubborn failure monopolising the session), then opted-in new
introductions, then an N-goal-only filler over resolved exercises. A failed
attempt re-queues the exercise until answered right (learn-ahead, repeats
unlimited); resolved exercises re-enter once their retrievability decays
below the threshold. Goals = N attempts or natural exhaustion; new
introductions interleave only when opted in per session.

### Lessons (2026-12-20)

**`[[lesson]]` tables in the course file** (full spec: FORMAT.md §3): theory
material, never graded — read state lives in the `lesson_state` table
(`<course_id>:<lesson_id>` → `read_at` + the content hash at read time);
unread = no row; reading is a one-time fact (edits only badge the lesson
*updated*); reads survive `learn reset` and travel with snapshots/backups.
Exercise `prerequisites` **may** reference a lesson id — the lesson being
*read* satisfies that half of the gate (id namespaces are disjoint, so a
preref always resolves to one content item). Lessons-only courses are
valid.

### Backup & restore (2026-12-20)

Settings → Data splits export in three: **Export database** (`.db` — a
standalone SQLite copy via the online backup API), **Export snapshot**
(`.json` — the progress snapshot `learn export` writes) and **Export
everything** (`.zip` — `database.db` + `courses/*.toml` + `manifest.json`).
Import accepts all three shapes: `.db`/`.zip` restore (replace the database;
a zip also overwrites same-named course files and the GUI re-reads
courses/prefs/theme from disk), `.json` keeps the merge semantics.

### Course files, GUI (2026-12-20)

The Courses tab manages the course files: **add** (file picker — `rfd`
native dialogs / xdg-portal, the browser file input on wasm; picked blobs
are materialized into a scratch dir so the flows stay path-based) with
rename / overwrite / **merge** conflict resolution (per-exercise strategies,
see "Course merge" above), and **remove** (confirmation dialog; optionally
drops the course's `srs_state`, `attempts`, `course_meta` and session-list
entries). Merged output is written back with `loader::dump` — normalized
TOML.

### Exercise cycle (2026-12-20)

**Fast cycle** — three persisted prefs (Settings → Session flow, saved per
change): *feedback on correct* = `skip` (default: auto-advance, a toast
carries the verdict + next-review date — sticky mid-session, dropped when
the graded exercise is submitted and replaced in place by the next result
rather than timed out, so the page never shifts mid-exercise) /
`skip_without_explanation` (the feedback card stays when the exercise has an
explanation) / `show` (always); *submit single-choice on pick* =
`clicks_and_keys` (default) / `keys_only` / `off`; *auto-focus* = the answer
field takes keyboard focus when an exercise appears (multi-line free text
submits on Ctrl/Cmd+Enter; a `multiline = false` exercise's single-line
field submits on plain Enter). Wrong / near-miss / partial always get the
full feedback screen. Engine untouched — the GUI phase machine drives it.

### Markdown rendering fork (2026-12-27)

`egui_commonmark_backend` is **vendored** at
`vendor/egui_commonmark_backend` — a copy of 0.27.0 (the newest release)
with two local fixes, pulled in through `[patch.crates-io]`:

- **List markers sit on the line's optical middle** — upstream centres the
  bullet / hollow bullet on the row's geometric centre, which carries the
  font's descent space (inline-code chips stretch the row further), so
  every marker floated above the text it stood beside. The fork centres
  them on the middle of the line's ink band (x-height top → descender
  bottom), probed with the body font, and drops them `MARKER_NUDGE` (7%
  of the row height) lower — the eye anchors a bullet against the line's
  lower half, and the fraction keeps it proportional at every font size
  and window scale (2026-12-28 field report).
- **The code block's copy button carries a real glyph** — upstream paints
  the literals `"🗐"` / `"✔"`, in none of the bundled fonts (tofu); the
  fork draws `egui_phosphor`'s `COPY` / `CHECK`.

Upgrading: re-copy `src/` from the new release and re-apply the two fixes
(search `marker_center_y` and `COPY` in `src/elements.rs`; the fork's
README repeats the recipe).

Two chrome decisions travel with it: the **outer list scroll areas**
(the Exercise picker, the Read list, the Courses browser) hide their
vertical scrollbar (`AlwaysHidden`) — the gutter it reserves inset every
card right of the toolbar above, and wheel / touch / drag still scroll —
and the **page-header fold** state (those three screens) is in-memory per
visit, like the reader's header fold, not a persisted preference. The
course cards' **section folds** (lessons / exercises, 2026-12-28) follow
the same idiom — and start *folded*: an expanded course shows its two
section headers with fold carets, "Expand all" opens the sections with
the course, and the exercises table may span 75% of the window before it
scrolls inside its card.

### Excluded exercises (2026-12-27)

The exercise card carries an **Exclude** button next to the hint button:
it drops the exercise from every feed — due reviews, new introductions
and the adaptive weak-spot pool — and skips straight to the next one
(the primary use: an exercise that looks wrong or broken). The
`exercise_exclusion` table (schema v7) holds the rows; the Courses tab
renders the exercise as **excluded** (its own badge colour) with an
**include** button that brings it back. An excluded exercise stays
reachable through the browser's Review button; a content-hash change
(the staleness reset) re-includes it automatically — the "it looks
broken" verdict belongs to the old content. Exclusions survive
`learn reset` and snapshot imports (like lesson reads — a user fact, not
a schedule) and prune with the rest when the exercise itself disappears.

### Compact layout (2026-12-26)

Below **600 pt** of window width the shell switches to the compact layout:
the left nav column becomes a **bottom tab bar** (`Panel::bottom`, its own
id salt — a panel's persisted state is keyed by id alone, so sharing "nav"
with the left column leaks its full-width rect into the column's width), and
below 520 pt the header's theme switcher is an icon-only combo. The
picker's action row wraps and the summary's stat cards stack one per line
on narrow windows; the exercise / feedback / summary bodies scroll inside
the leftover height on short viewports (the picker's reserve pattern). The
lesson rows, the reader header and the exercise header use the same
drop-down pattern: when capping the text column for a trailing button group
would squeeze it, the buttons drop onto their own right-aligned row.
Desktop widths keep the classic shell; the web shell uses `100dvh` +
`viewport-fit=cover` safe-area padding. On desktop widths a header toggle
docks the column away (persisted per database like the theme) and the
bottom tab bar navigates while it is hidden; the toggle exists **only at
desktop widths** — in the width-driven compact layout the bottom bar
navigates unconditionally, so a hidden-column pref leaves no dead expand
button.

**2026-12-27 (phone screenshots):** the same vocabulary covers the
*content* cards. The Courses / Read course-card headers and the picker's
title row wrap inside their card (`horizontal_wrapped` + `badge_wrapped`;
the picker title stays a separate label beside a bare checkbox so clicking
the title still toggles the course), and the trailing action group uses
`widgets::course_header`'s drop-down. Below 560 pt a settings row
(`knob_row`) keeps the hint text on its own full-width line: radio groups
stack the label above the options, single-value entry boxes keep the knob
at the end of the label's line — neither squeezes the hints into a sliver;
the exercises
table carries a `min_scrolled_width` floor so a phone scrolls it sideways
instead of overlapping the right-aligned review button onto the interval
cell; and a lesson row's read date joins its meta row *under* the title on
narrow windows (the badge stays inline) instead of offsetting the title.
The course-file dialogs clamp their windows to the viewport and hand the
same budget to their bodies. And a course file whose name carries
`.toml` as a non-final segment (`exam-v3_1.toml.txt` — the double
extension phone downloads hand over) loads like `*.toml`: the web build
restored such a file after a refresh but listed no course, and re-adding
collided on the name.

### LaTeX rendering

**`latex-rust`** (pure Rust, embedded STIX Two Math): `$…$` → parse + layout
→ PNG → **box-downsampled to the exact device-pixel grid** (1:1 sampling —
bilinear over a 4× raster alone aliases thin strokes; sharpened 2026-12-25)
→ cached egui textures via `egui_commonmark`'s math callback, keyed per
scale factor. The tight-cropped PNG hides its baseline, so the `MathImage`
widget paints each formula **on the surrounding text's baseline** (the line
grows to fit descenders, TeX style; 2026-12-25) and **centres `$$…$$`
display equations**. Inline math keeps a 13 pt em vs the 14.5 pt body — STIX
glyphs read larger than IBM Plex at equal point size; ~10% optical
compensation. Unparseable math falls back to verbatim `$…$`. (Typst-based
renderers were stale on egui 0.38; latex-rust's vector `egui` backend is
pinned to egui 0.36.)

### Release size

**~19 MB binary**: `[profile.release]` = thin LTO + `codegen-units = 1` +
`panic = "abort"` + `strip = "symbols"`, and eframe runs the **glow**
backend (drops the wgpu/naga/ash stack; accesskit and the web screen reader
are off for size — render tests keep wgpu via `egui_kittest`, a dev-dep).
`src/lib.rs` maps the GUI error by hand because glow's `eframe::Error` holds
a non-`Send` box. Measured: stock 43 MB → fat LTO 18 MB/11 min → thin LTO
19 MB/6 min; glow and accesskit trims take the thin build to 19 MB.

### Web build (2026-12-25)

**`crates/learn-web`** — the same egui app compiled to
`wasm32-unknown-unknown` (Trunk → `index.html`), deployed to GitHub Pages by
`.github/workflows/pages.yml` on `v*` tags (the site tracks the latest
release; `workflow_dispatch` re-deploys an existing tag). `learn-gui` stays
platform-neutral: `run()` is the native entry, the wasm entry drives
`eframe::WebRunner` in learn-web. File dialogs: native keeps the blocking
`rfd::FileDialog`; wasm runs `AsyncFileDialog` on the JS event loop and
delivers results through channels drained per frame (`learn_gui::dialogs`),
materializing picked blobs into a scratch dir so the add/merge/import flows
keep working on plain paths. Filesystem: wasm's `std::fs` is stubs (every op
returns "operation not supported"), so the course-file layer sits behind
**`learn_core::fs`** — native re-exports `std::fs`, wasm gets an in-memory
directory map with the same API (`learn-core/src/fs.rs`); the `?selftest=1`
page runs the storage round-trip in the browser and paints the verdict.
Persistence: SQLite runs on `rsqlite-vfs`'s **in-memory VFS**; a 2 s timer +
`pagehide` flush export the checkpointed database image (base64) and mirror
`courses_dir` into `localStorage` (`learn-web/src/storage.rs`) through
`WebRunner::app_mut` — which downcasts via `App::as_any_mut`, so `LearnApp`
implements it (eframe panics without it); "Reset web data" (Settings → Data,
wasm-only) clears storage + reloads. The `?selftest=1` round-trip restores
the stored keys afterwards, so the documented check never wipes a real
browser's data. And because Pages' ten-minute HTML cache outlives a deploy's
hashed bundle, `index.html` reloads once past the cache on a resource error
instead of blanking on the deleted assets. `wasm-opt -Oz` on release builds;
~11 MB wasm / ~5 MB gzip.

**Entry dialog (2026-12-27):** the deployed page opens with a pre-app
dialog — what the app is, the pending wasm download size (a HEAD of the
bundle trunk preloads), a Continue button and a "don't show this on
future visits" toggle (`learn_app.entry.v1`). `main.rs` builds the app
only once the dialog's `learnEntryGate` promise resolves (Continue
pressed, or the dialog skipped — the hide flag / `?selftest=1`), so the
dialog never covers a running app; the wasm downloads while it is up.
Its colors mirror the app's theme: the storage layer mirrors the theme
pref into `learn_app.theme.v1` (a plain key the page can read before any
Rust runs — the database image is base64 SQLite), `"system"` resolves
against the OS like the app's own resolver, and a learn-web test pins the
dialog's CSS tokens to `theme.rs`'s palettes.

### Render-test clock (2026-12-21)

Render tests pin the wall clock (`LearnApp::test_clock` = 2026-12-20 12:00
+01:00, offset included): date-dependent screens read `now_utc()` /
`local_offset()` instead of `Utc::now()` / `Local::now()`, and `Engine`
sessions are pinned via `set_now`, so the committed PNG baselines and
session stamps do not drift with the day or the machine's timezone. Random
ids are pinned the same way:
`renders_every_screen_in_the_default_theme` renames the live session it
begins to `seed9999-…` — it sorts first in the History frame, and its
`Uuid::new_v4()` id would otherwise wobble that cell on every run.
Rebaseline with `LEARN_SNAPSHOTS=overwrite`.

### Snapshot baselines

**Linux-only** (since 2026-12-25; the per-OS Windows set was dropped — it
had drifted since its one CI regeneration): the committed
`tests/snapshots/*.png` set is the Linux rendering, and the pixel
comparison (identical size, ≤ 0.5% differing pixels) is an **author-local act
on Linux** — `LEARN_SNAPSHOTS` unset compares, `overwrite` rebaselines
(Linux only), `skip` renders smoke-only. Other OSes never compare (the wgpu
rasterizers — Vulkan/llvmpipe vs D3D12/WARP — differ beyond the tolerance),
and CI + the release gate run `skip`, so an intended UI change cannot fail
a pipeline: rebaseline locally with `LEARN_SNAPSHOTS=overwrite cargo test
-p learn-gui` and commit the set with the change. A missing baseline
self-baselines on Linux.

### CI & release (2026-12-21)

`.github/workflows/ci.yml` (push/PR → Linux + Windows matrix:
`cargo fmt --check`, headless build, workspace tests, clippy ×2 feature
configs with `-D warnings`; `LEARN_SNAPSHOTS=skip` — the render tests run as
smoke, no pixel comparison; plus a **wasm job**:
`cargo check -p learn-web --target wasm32-unknown-unknown` keeps the web
build compile-clean between releases); `.github/workflows/release.yml` (tag
`v*` or `workflow_dispatch` → test gate + per-OS archives + `SHA256SUMS` via
`gh release create`); `.github/workflows/pages.yml` (tag `v*` or
`workflow_dispatch` → Trunk release build → GitHub Pages, see "Web build").
crates.io publishing stays manual (`cargo publish`).

## Open (deferred deliberately)

Tracked with notes in [`ROADMAP.md`](../ROADMAP.md) § Backlog — including
LLM-assisted `free_text` grading and `kind = "code"` exercises (the format
leaves room: FORMAT.md §9).