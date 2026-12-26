# AGENTS.md

## What this is

`learn_app` — a Rust app that guides the user through studies: self-contained
TOML course files define exercises; the app tracks progress (FSRS spaced
repetition) and adaptively selects what to do next. **GUI-first**: bare
`learn` opens the egui GUI; subcommands (`learn session`, `learn stats`, …)
are the CLI for scripting/CI.

## Current status

**v0.2.1.** Workspace split + GUI-first entry + FSRS
scheduler + M9 lessons + the pre-publish review pass (CLI parity commands,
shared orphan pruning, WAL + busy timeout, local-day analytics, repo/doc
hygiene) + Windows support and the CI / release pipelines (Linux-only
render baselines, DECISIONS "Snapshot baselines") + the WASM web build
(Trunk → GitHub Pages, DECISIONS "Web build") + the session QoL features
(infinite practice goal, "Show answer" aid, remembered course selection) +
LaTeX rendering polish (baseline alignment, sharpness) and the
`latex.toml` showcase + the compact small-display layout (bottom tab bar
below 600 pt), the nav-column hide toggle and the small-window layout
fixes — details in `ROADMAP.md`.
Four crates:

- **`crates/learn-core`** — the UI-agnostic core: course model, TOML
  loader/validation, graders for all 9 kinds, FSRS engine, SQLite storage
  (WAL + busy timeout, transactional `user_version` migrations), JSON
  export, the backup bundle (database copy + everything zip), orphan-row
  pruning, progress analytics, path config (defaults = platform app-data
  dir via `directories` — `$XDG_DATA_HOME/learn_app` /
  `~/Library/Application Support/learn_app` / `%APPDATA%\learn_app\data` —
  holding `learn_app.db` + `courses/`), and the pure typed-line parser.
- **`crates/learn-gui`** — the egui front end: course picker, full session
  flow, markdown rendering, hints, feedback, summaries, dashboard, course
  browser, Read tab, history, settings, nine themes, LaTeX. Exposes
  `learn_gui::run(courses, db_path, courses_dir)` (native) + the async
  file-dialog layer (`dialogs`) the web build shares.
- **`crates/learn-web`** — the wasm entry (Trunk): the canvas +
  `eframe::WebRunner`, browser storage (localStorage: the checkpointed DB
  image + the uploaded course files) and the Pages deploy config. Never
  published; the native workspace build sees an empty `main`.
- **Root `learn_app`** — the `learn` binary: clap CLI commands + the
  GUI launch path (feature `gui`, **on by default**;
  `--no-default-features` builds headless).

**318 tests** (theme builders, prefs/import/analytics, engine `study` +
wall-clock sessions, FSRS scheduler invariants, the M8 adaptive practice
feed, lesson read/unread tracking + lesson-prerequisite gating, orphan-row
pruning, migration upgrade chains, double-submit/double-begin bookkeeping,
spec-error + display-shuffle parsing, local-offset bucketing, the fast
exercise cycle's auto-advance / submit-on-pick / auto-focus prefs, the
reader's auto-mark edge triggers, locked-status badges, backup/restore
round-trips, narrow-window layout regressions, phone-viewport
(portrait/landscape) compact-layout tests, the nav-column hide toggle,
dialog + picker
rendering, CLI functional round-trips, LaTeX raster downsampling +
baseline metrics, GUI screen flow + headless render
tests that compare PNG baselines), clippy-clean (default **and**
`--no-default-features`).

**Next: backlog picks** — LLM-assisted `free_text` grading or
`kind = "code"` exercises, or per-user FSRS parameter fitting (see
`ROADMAP.md`). The engine is UI-agnostic, so the GUI plugs into the same
`Engine`/`NextUp`/`Feedback` API.

## Read these before writing code

| File | What it covers |
|---|---|
| `docs/FORMAT.md` | Course file format — authoritative spec |
| `docs/INSTRUCTIONS.md` | The LLM course-authoring brief (self-contained; keep it in sync with FORMAT.md) |
| `docs/ARCHITECTURE.md` | Layering, crate layout, SQLite schema, dependencies, milestones |
| `docs/DECISIONS.md` | Locked decisions + open items — check before changing any design choice |
| `docs/CONVENTIONS.md` | Code/repo conventions and per-milestone definition of done |
| `docs/HISTORY.md` | Archived milestone detail (M1 → M6c) |
| `ROADMAP.md` | Implementation state and what comes next (backlog) |
| `CHANGELOG.md` | Release notes — Keep a Changelog format |
| `courses/*.toml` | Dev/test fixtures — `math.toml`, `english.toml`, `logic.toml`, `theory.toml`, `latex.toml`; together they exercise every exercise kind + the lessons-only edge case + a LaTeX rendering showcase (one lesson, heavy math), and `validate` must accept them cleanly |

## Commands

```sh
cargo build && cargo test --workspace && cargo clippy --workspace --all-targets
cargo run                          # bare `learn` → GUI (no display ⇒ help + hint)
cargo run -- validate              # lint courses/*.toml
cargo run -- session --course math # play a session (stdin/stdout)
cargo run -- session --practice --goal 20   # adaptive practice, 20 attempts
cargo run -- sessions               # recorded sessions (history)
cargo run -- stats --course math
cargo run -- lessons                # lesson read/unread state
cargo run -- lesson math math-lesson-1 --mark-read
cargo run -- reset --course math --yes
cargo run -- export                  # writes <app data dir>/snapshot.json
cargo run -- backup --out b.zip     # full backup (default: timestamped zip)
cargo run -- import b.zip           # restore (or merge a .json snapshot)
cargo run -- settings                # list prefs; `settings set KEY VALUE`
cargo build --no-default-features  # headless build (no GUI stack)
cargo test -p learn-gui                            # compare render frames against
                                                    # the committed Linux baselines
LEARN_SNAPSHOTS=overwrite cargo test -p learn-gui  # rebaseline them after an intended
                                                    # UI change (Linux only — commit
                                                    # the set with the change; CI
                                                    # runs `LEARN_SNAPSHOTS=skip`)
cd crates/learn-web && trunk serve       # the web build, locally (needs clang for
                                         # the wasm C build; `trunk build --release`
                                         # for the deployed bundle)
cargo check -p learn-web --target wasm32-unknown-unknown   # the CI wasm gate
```

### Starting the web dev server

No server process is checked in — start one when you need to look at the
web build:

```sh
cd crates/learn-web && trunk serve --port 8090   # dev build, hot reload
```

- `trunk` lives in `~/.local/bin` (installed from a GitHub release); it
  fetches `wasm-bindgen`/`wasm-opt` into `~/.cache/trunk` on first use.
- The wasm C build (rusqlite's SQLite) needs **clang**: on this machine
  `sudo zypper install clang`, or point cargo at an extracted toolchain:
  `CC_wasm32_unknown_unknown=<dir>/usr/bin/clang-23
  LD_LIBRARY_PATH=<dir>/usr/lib64`.
- Release bundle for the deploy: `trunk build --release` → `dist/`.
- Pages-style check (the project base path): serve a directory holding
  `learn-app/` — a copy of `dist/` — e.g. `python3 -m http.server 8092`
  from there, then open `http://127.0.0.1:8092/learn-app/`.
- **Reload the 8092 preview when you finish:** the standing server
  (`python3 -m http.server 8092 --bind 127.0.0.1`, cwd `/tmp/pages-test`)
  serves `/tmp/pages-test/learn-app/` — a copy of the web build. After
  finishing GUI/web-affecting changes, rebuild the release bundle
  (`trunk build --release` in `crates/learn-web`) and replace that copy
  (`rm -rf /tmp/pages-test/learn-app && mkdir -p /tmp/pages-test/learn-app
  && cp -r dist/. /tmp/pages-test/learn-app/`, restarting the server if
  it is down) so `http://127.0.0.1:8092/learn-app/` shows the new work.
- Browser quirks when verifying: the in-app Chromium has **no WebGL**
  (blank canvas; page logic still runs), headless Firefox stalls on fetch
  body reads under `--virtual-time-budget`. For real pixels use the
  author's browser or the native render baselines; `?selftest=1` runs the
  storage round-trip and paints its verdict on the page.

## Non-negotiables

- **Git Safety:** You are working in a Git repository where `origin` has
  write access. Follow these rules strictly:
  - **Commit your own finished work freely:** committing is allowed (and
    expected) without asking first — it is the *only* permanent repository
    change you may make on your own. No resetting, deleting branches, or
    other state changes unless the user asks for them.
  - **Never push:** Running `git push` or modifying the remote repository is
    strictly forbidden under any circumstances.
- `learn-core`'s engine/grading/parse/model never import UI crates and never
  touch stdin/stdout; the GUI and CLI drive them via `Engine`/`NextUp`/
  `Feedback`.
- Changing the format ⇒ update `docs/FORMAT.md` **and** the fixture courses
  in the same commit.
- Every milestone ends green: tests, clippy (default **and**
  `--no-default-features`), the fixture courses validate.
- **CI gates the repo:** `.github/workflows/ci.yml` runs `cargo fmt
  --check`, the headless build, the workspace tests and clippy (both
  feature configs, `-D warnings`) on Linux **and** Windows (render tests as
  smoke — `LEARN_SNAPSHOTS=skip`; the PNG-baseline comparison is
  author-local, DECISIONS "Snapshot baselines"), plus a wasm job that
  `cargo check`s `learn-web` for `wasm32-unknown-unknown` on Linux;
  `.github/workflows/release.yml` runs the test gate, then packages tag
  `v*` into per-OS archives + `SHA256SUMS` and publishes them;
  `.github/workflows/pages.yml` Trunk-builds the web bundle on tag `v*`
  and deploys it to GitHub Pages. Keep all three workflows green.
- Dependencies have a 7-day cooldown (`.cargo/config.toml`, Cargo ≥ 1.100):
  resolutions skip versions published in the last 7 days (supply-chain
  buffer; `Cargo.lock` entries are exempt). For an urgent fix to a too-new
  crate: `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow cargo update -p
  <crate> --precise <ver>`. Don't bump `global-min-publish-age` past what
  the current lockfile tolerates without checking `cargo update --dry-run`.
