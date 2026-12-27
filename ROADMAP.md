# ROADMAP

Implementation state and planned direction. Status legend:
✅ done · 🚧 in progress · ⏳ planned · 💭 backlog (open questions).

Last updated: 2026-12-27 (v0.3.0 — the feature release: the exercise
exclusion toggle, single-/multi-line free-text answers, the free-text
"Show answer" aid, drag-handle reordering in the order exercise, the
folding reader header, the header logo link and the themed web entry
dialog; plus the phone-layout and selftest fixes. Release-by-release
detail: [`CHANGELOG.md`](CHANGELOG.md); the archived milestone record:
[`docs/HISTORY.md`](docs/HISTORY.md).

---

## Current state

**GUI-first, workspace split.** `learn validate | session | stats |
sessions | lessons | lesson | reset | export | backup | import | settings`
all work end-to-end against the fixture courses
(`courses/math.toml`, `english.toml`, `logic.toml`, `theory.toml`,
`latex.toml`); sessions are recorded, stats render a table with a due
horizon and a 7-day activity summary, and `--db`/`--courses`/`learn.toml`
give multiple independent instances. **Bare `learn` opens the egui GUI** —
course picker, all 9 exercise kinds, markdown prompts/explanations, hints,
feedback, session summaries — and the GUI is the **preferred interface**;
the CLI stays supported for scripting/CI (`--json`, batch commands, piped
sessions).

**Full GUI surface shipped** (M6b + M6c): nine switchable themes +
follow-system, the Progress dashboard (course cards, 12-week activity
heatmap, streaks, due forecast), the course browser (add/merge/remove,
per-exercise status, jump-to-review), the Read tab (lessons, mark-read +
auto-mark), History, Settings, adaptive practice, the fast exercise cycle,
LaTeX rendering, the compact small-display layout — headless render tests
compare committed PNG baselines of every screen.

**FSRS scheduler** (M7): the `fsrs` crate, FSRS-7 defaults; memory state
(stability/difficulty) replaces SM-2's ease factor, `desired_retention`
replaces the ease floor; queue policy (prerequisite gating, overdue-first,
`daily_new`) is unchanged.

**Web build shipped** (v0.2.0): the whole GUI also compiles to WebAssembly
(`crates/learn-web`, Trunk) and deploys to GitHub Pages on `v*` tags —
progress and uploaded courses persist in the browser (localStorage), and
the file dialogs work in both worlds behind one API (`learn_gui::dialogs`).
The deployed page opens with a themed pre-app entry dialog (what the app
is, the pending wasm size, Continue, hide-on-future-visits) that the app
waits on before starting.

**Tests & lint**: `cargo test --workspace` (unit + integration + headless
render baselines) green; clippy-clean by default **and**
`--no-default-features`; the wasm build is compile-checked on every push.
Course files: `docs/INSTRUCTIONS.md` is the copy-paste brief for
LLM-authored courses.

Crate layout and responsibilities: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)
§2; the shipped-milestone record (M1 → v0.1.1): [`docs/HISTORY.md`](docs/HISTORY.md).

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