# AGENTS.md

## What this is

`learn_app` — a Rust app that guides the user through studies: self-contained
TOML course files define exercises; the app tracks progress (FSRS spaced
repetition) and adaptively selects what to do next. **GUI-first**: bare
`learn` opens the egui GUI; subcommands (`learn session`, `learn stats`, …)
are the CLI for scripting/CI. Four crates — `learn-core` (UI-agnostic core),
`learn-gui` (egui front end), `learn-web` (the wasm entry) and the root
`learn` binary; layout and responsibilities in `docs/ARCHITECTURE.md`.

Current status, version and next steps: `ROADMAP.md`; release notes:
`CHANGELOG.md`.

## Read these before writing code

| File | What it covers |
|---|---|
| `docs/FORMAT.md` | Course file format — authoritative spec |
| `docs/INSTRUCTIONS.md` | The LLM course-authoring brief (self-contained; keep it in sync with FORMAT.md) |
| `docs/ARCHITECTURE.md` | Layering, crate layout, SQLite schema, dependencies |
| `docs/DECISIONS.md` | Locked decisions + open items — check before changing any design choice |
| `docs/CONVENTIONS.md` | Code/repo conventions and the definition of done |
| `docs/HISTORY.md` | Archived milestone detail (M1 → v0.1.1) |
| `docs/DEVELOPMENT.md` | Local dev environment: Trunk/clang setup, the web preview servers, browser quirks |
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
cargo test -p learn-gui              # render tests vs the committed Linux baselines
LEARN_SNAPSHOTS=overwrite cargo test -p learn-gui  # rebaseline after an intended
                                   #   UI change (policy: DECISIONS "Snapshot baselines")
cd crates/learn-web && trunk serve --port 8090   # web dev server (see below)
cargo check -p learn-web --target wasm32-unknown-unknown   # the CI wasm gate
```

### Web dev server

Setup, the standing 8092 Pages-style preview and the browser quirks live in
`docs/DEVELOPMENT.md` — read it before verifying web work. **Always start
the preview server with a 10-minute timeout** so a stalled server never
hangs the session forever.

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
- Every milestone ends green (definition of done: `docs/CONVENTIONS.md`).
- **CI gates the repo:** `.github/workflows/ci.yml` (fmt + headless build +
  workspace tests + clippy ×2 feature configs on Linux **and** Windows, plus
  the wasm check), `release.yml` (tag `v*` archives) and `pages.yml` (the
  web bundle) — what they run exactly: DECISIONS "CI & release". Keep all
  three green.
- Dependencies have a 7-day cooldown (`.cargo/config.toml`, Cargo ≥ 1.100):
  resolutions skip versions published in the last 7 days (supply-chain
  buffer; `Cargo.lock` entries are exempt). For an urgent fix to a too-new
  crate: `CARGO_RESOLVER_INCOMPATIBLE_PUBLISH_AGE=allow cargo update -p
  <crate> --precise <ver>`. Don't bump `global-min-publish-age` past what
  the current lockfile tolerates without checking `cargo update --dry-run`.