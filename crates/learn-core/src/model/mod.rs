//! Shared data types — depends on nothing but serde.
//! See `docs/ARCHITECTURE.md` §1–2.

pub mod course;
pub mod progress;
pub mod text;

pub use course::{
    Course, CourseMeta, Exercise, ExerciseKind, FillBlankSlot, GradingOptions, Lesson, MatchPair,
    SpecError,
};
pub use progress::{Attempt, LessonState, Rating, SrsState, exercise_key, lesson_key};
