# Conventions

How the codebase is built and what "done" means.

## Code conventions

- **Adding an exercise kind** = one `serde`-tagged enum variant in
  `model::course` + one `Grader` impl + a FORMAT.md section + a fixture-course
  entry. Keep these four in the same commit.
- **Engine purity**: `learn-core`'s `engine/`, `grading/`, `parse/` and
  `model/` never import UI crates and never read stdin/stdout directly — the
  CLI (root crate) and GUI (`learn-gui`) drive them via `Engine` calls
  returning plain data (`NextUp`, `Feedback`).
- **Content hash**: on load, hash each exercise's canonical content; persist
  the hash in `srs_state`. On mismatch, mark the row stale — keep history,
  reset the schedule only if the exercise's meaning changed
  (FORMAT.md §7).
- **Determinism**: all shuffling goes through a seedable `rand::StdRng`; store
  the seed per attempt so a session is reproducible in tests.
- **Dates**: `chrono`, RFC 3339 in storage.
- **Tests**: every grader gets table-driven unit tests (correct, near-miss,
  case/whitespace variants, regex anchors). Loader validation gets one
  broken-fixture per rule — broken inputs live inline in the unit tests,
  next to the rule they break; whole *valid* courses live in `courses/`.

## Definition of done (per milestone)

1. `cargo test --workspace` green, `cargo clippy --workspace --all-targets`
   clean — **and** `cargo clippy --workspace --all-targets
   --no-default-features` clean (the headless build), no `unwrap()` outside
   tests.
2. `learn validate` accepts `courses/*.toml` with zero errors/warnings.
3. New behavior has at least one fixture-driven test.
4. `docs/FORMAT.md` / `docs/DECISIONS.md` updated if the format or a decision
   changed.
5. CI green (`.github/workflows/ci.yml`): `cargo fmt --check`, the headless
   build, the workspace tests and both clippy configurations on Linux **and**
   Windows (the render tests run with `LEARN_SNAPSHOTS=skip` — smoke only).
   The PNG-baseline comparison is the local visual gate: `cargo test
   -p learn-gui` compares against the committed Linux baselines,
   `LEARN_SNAPSHOTS=overwrite` rebaselines them after an intended UI change
   (DECISIONS "Snapshot baselines"). Date-dependent screens read
   `LearnApp::now_utc()` / `local_offset()` (not `Utc::now()` /
   `Local::now()`) so the render-test baselines stay pinned (DECISIONS
   "Render-test clock").