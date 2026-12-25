//! `learn-core` — the UI-agnostic core of the learn app.
//!
//! Layering (see `docs/ARCHITECTURE.md` §1):
//! `model` ← `loader`/`grading` ← `engine` ← front ends (`learn-gui`, the
//! CLI commands in the root `learn_app` crate). `engine`, `grading`, `parse`
//! and `model` never touch IO or UI; `storage` hides rusqlite behind small
//! repository traits.
//!
//! - [`analytics`] — pure progress derivations (heatmap grid, streaks,
//!   due forecast) for the GUI dashboard.
//! - [`config`] — path resolution (flags > `learn.toml` > defaults).
//! - [`engine`] — FSRS scheduler + session state machine.
//! - [`grading`] — one grader per exercise-kind family.
//! - [`hash`] — canonical exercise content hashing (FORMAT.md §7).
//! - [`loader`] — TOML → [`model`], validation.
//! - [`merge`] — merging two courses that share a course id (GUI add flow).
//! - [`model`] — shared types (Course, Exercise, SrsState, Attempt).
//! - [`parse`] — typed-line → `UserAnswer` grammar (pure).
//! - [`storage`] — SQLite repositories, JSON snapshot export/import and the
//!   backup bundle (database copy + everything zip).

pub mod analytics;
pub mod config;
pub mod engine;
pub mod fs;
pub mod grading;
pub mod hash;
pub mod loader;
pub mod merge;
pub mod model;
pub mod parse;
pub mod storage;
