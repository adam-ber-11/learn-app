//! Adaptive engine — pure state machine, no IO, no UI deps.
//! See `docs/ARCHITECTURE.md` §4 (FSRS specifics) and §2.

pub mod scheduler;
pub mod session;

pub use session::Engine;
