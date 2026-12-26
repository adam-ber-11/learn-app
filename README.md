# learn_app

A Rust app that guides you through your studies: self-contained TOML course
files define exercises + explanations; the app tracks progress with spaced
repetition (FSRS) and adaptively selects what to review next.

**Status:** GUI-first — bare `learn` opens the egui GUI: study sessions, a
progress dashboard (heatmap, streaks, forecasts), course browser, session
history and settings, in nine switchable themes. `validate`, `session`,
`stats`, `sessions`, `lessons`, `reset`, `export`, `backup`, `import`,
`settings` remain available as CLI subcommands (scripting/CI). The same GUI
also **runs in the browser** as a WebAssembly build — deployed to GitHub
Pages on every release tag (progress and uploaded courses persist in the
browser). Workspace: `crates/learn-core` (UI-agnostic core) +
`crates/learn-gui` (egui front end) + `crates/learn-web` (the wasm entry)
+ the root `learn` binary.

## Documents

| File | Purpose |
|---|---|
| [`AGENTS.md`](AGENTS.md) | Entry point for agents building the app — points to everything below |
| [`docs/FORMAT.md`](docs/FORMAT.md) | Full specification of the course file format |
| [`docs/INSTRUCTIONS.md`](docs/INSTRUCTIONS.md) | Copy-paste brief that turns an LLM chat into a course author |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | Layering, crate layout, storage schema, dependencies |
| [`docs/DECISIONS.md`](docs/DECISIONS.md) | Locked design decisions and deliberately deferred open items |
| [`docs/CONVENTIONS.md`](docs/CONVENTIONS.md) | Code/repo conventions and per-milestone definition of done |
| [`docs/HISTORY.md`](docs/HISTORY.md) | Archived milestone detail (M1 → the v0.1.1 era) — what shipped when |
| [`docs/DEVELOPMENT.md`](docs/DEVELOPMENT.md) | Local dev environment — Trunk/clang setup, the web preview servers, browser quirks |
| [`ROADMAP.md`](ROADMAP.md) | Implementation state, milestone status, backlog |
| [`CHANGELOG.md`](CHANGELOG.md) | Release notes — Keep a Changelog format |
| [`courses/`](courses/) | Fixture courses: `math.toml`, `english.toml`, `logic.toml`, `theory.toml`, `latex.toml` — together exercising every exercise kind, the lessons-only edge case and a LaTeX rendering showcase |

## Usage

```sh
learn                                # open the GUI (course picker → sessions)
learn validate                        # lint all course files
learn session                         # new items + due reviews (all courses)
learn session --course math           # restrict to one course
learn session --course a --course b   # play several courses in one session
learn session --practice --goal 20    # adaptive weak-spot practice, 20 attempts
learn stats                            # per-course progress table + activity
learn stats --course math --json       # machine-readable snapshot
learn sessions                         # recorded sessions (history)
learn sessions delete <id> --purge     # remove a session (+ its attempts)
learn lessons                          # lesson read/unread state
learn lesson math math-lesson-1 --mark-read
learn reset --course math --yes        # wipe a schedule (attempts/history stay)
learn export                          # readable progress snapshot (default: snapshot.json next to the database)
learn backup                          # full backup zip next to the database (.db / .json shapes via --out)
learn import backup-….zip             # restore a backup (or merge a .json snapshot)
learn settings                        # list the persisted preferences (FSRS knobs, theme, …)
learn settings set daily_new 10       # change one
```

Headless builds (no GUI stack): `cargo build --no-default-features`.

### Writing courses with an LLM

Courses are plain TOML, and they work best authored with help: paste
[`docs/INSTRUCTIONS.md`](docs/INSTRUCTIONS.md) into an LLM chat together
with your learning material (notes, a chapter, a term list) and ask for a
course file. The brief is self-contained — format, all nine exercise kinds,
grading semantics, the validation rules and a quality bar included — so the
model can produce a file that `learn validate` accepts and that actually
*teaches*. Check the result with:

```sh
learn validate your-course.toml
```

and iterate on the warnings. Drop the file into `<app data dir>/courses/`
(see below) and the app picks it up.

### Where data lives

By default the database and course files live in the platform's standard
app-data directory — `$XDG_DATA_HOME/learn_app` on Linux,
`~/Library/Application Support/learn_app` on macOS, `%APPDATA%\learn_app\data`
on Windows:

```text
<app data dir>/learn_app.db    # SQLite database
<app data dir>/courses/        # course files (*.toml)
<app data dir>/snapshot.json    # default `learn export` output
```

### Multiple instances

Every command takes `--db PATH` / `--courses DIR` (and `--config FILE`), or
reads overrides from `learn.toml` in the working directory:

```toml
db = "data/learn_app.db"   # SQLite database
courses_dir = "courses"    # course file directory
```

Precedence: flag > config file > default. A second independent learning
track is just a second database: `learn --db data/french.db session`.

### Desktop integration

`packaging/` carries the Linux desktop bits:

| File | Purpose |
|---|---|
| `learn.desktop` | application entry (system menu) |
| `learn.svg` / `learn.png` | app icon — also embedded as the window/taskbar and in-app header mark |

Build the release binary (`cargo build --release`) and put it on your `PATH`
(e.g. `~/.local/bin`); for a menu entry, install `learn.desktop` and the
icon into `~/.local/share/applications` and
`~/.local/share/icons/hicolor/scalable/apps` respectively.

## Notes

- **Windows support.** The binary builds and runs on
  `x86_64-pc-windows-msvc` (the release pipeline ships a zip per tag); the
  build needs the MSVC toolchain for the bundled SQLite. Data lives in
  `%APPDATA%\learn_app\data`. CI exercises Linux + Windows on every push.
- **AI-assisted codebase, published as is.** The code (and these docs) were
  written with heavy AI assistance and are maintained on a best-effort
  basis: no support commitments, no stability guarantees beyond semver,
  issues and PRs welcome.
- The data format is the stable surface: course files, the SQLite schema and
  the JSON snapshot format carry forward; the CLI/GUI evolve around them.
