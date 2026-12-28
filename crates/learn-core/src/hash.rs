//! Canonical content hashing (FORMAT.md §7) — one module, one recipe, no IO.
//!
//! Lives outside `model` (which stays serde-only) and outside `loader`
//! (which owns file *loading*): the hash is consumed by the engine
//! (staleness), storage (export/import) and the CLI, so it sits at the
//! shared level. `loader` re-exports the exercise hash for compatibility.

use sha2::{Digest, Sha256};

use crate::model::course::{Exercise, Lesson};

/// Lowercase hex encoding of a digest.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Canonical content hash of an exercise (FORMAT.md §7).
///
/// Hashes the exercise's TOML serialization — stable across loads for the
/// same content, changes when any field (prompt, answer, options, …) changes.
/// The hash is *not* part of the hashed struct, so recomputation after edits
/// is deterministic.
pub fn content_hash(exercise: &Exercise) -> String {
    let canonical = toml::to_string(exercise).unwrap_or_else(|_| {
        // Exercise serialization is total (no maps, no exotic types), so this
        // branch is unreachable; fall back to Debug to stay infallible.
        format!("{exercise:?}")
    });
    hex(&Sha256::digest(canonical.as_bytes()))
}

/// Canonical content hash of a lesson — the [`content_hash`] twin for
/// `[[lesson]]` tables (FORMAT.md §3/§7).
///
/// The hash powers the "updated since you read this" badge: a stored
/// `lesson_state` row whose hash differs from the current one was read
/// *before* the last edit. The row's read state survives the edit either
/// way (reading is a one-time fact; only the badge reacts).
pub fn lesson_content_hash(lesson: &Lesson) -> String {
    let canonical = toml::to_string(lesson).unwrap_or_else(|_| format!("{lesson:?}"));
    hex(&Sha256::digest(canonical.as_bytes()))
}

/// Course-level content hash: SHA-256 over the per-exercise content hashes
/// joined with `|`, **sorted by exercise id** — stable regardless of the
/// order exercises appear in a file.
///
/// Shared by the engine (`Engine::sync_course_meta`) and the snapshot import
/// so both sides compute the same value for the same content.
pub fn course_hash(ids_and_hashes: impl IntoIterator<Item = (String, String)>) -> String {
    let mut pairs: Vec<(String, String)> = ids_and_hashes.into_iter().collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let joined = pairs
        .iter()
        .map(|(_, h)| h.as_str())
        .collect::<Vec<_>>()
        .join("|");
    hex(&Sha256::digest(joined.as_bytes()))
}

/// [`course_hash`] over a loaded course's exercises (convenience wrapper).
pub fn course_hash_of(exercises: &[Exercise]) -> String {
    course_hash(exercises.iter().map(|e| (e.id.clone(), content_hash(e))))
}

/// [`course_hash`] over a course's *whole* content — exercises **and**
/// lessons (FORMAT.md §7): lesson ids are disjoint from exercise ids, so
/// the two hash sets simply join. Editing a lesson therefore changes the
/// course-level hash ("course updated"), exactly like editing an exercise.
pub fn course_hash_of_content(exercises: &[Exercise], lessons: &[Lesson]) -> String {
    course_hash(
        exercises
            .iter()
            .map(|e| (e.id.clone(), content_hash(e)))
            .chain(
                lessons
                    .iter()
                    .map(|l| (l.id.clone(), lesson_content_hash(l))),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::{Exercise, ExerciseKind};

    fn exercise(difficulty: u8) -> Exercise {
        Exercise {
            id: "e".into(),
            kind: ExerciseKind::TrueFalse { answer: true },
            prompt: Some("q".into()),
            explanation: None,
            hints: vec![],
            difficulty,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    #[test]
    fn hash_is_stable_and_content_sensitive() {
        let a = exercise(1);
        let b = exercise(1);
        assert_eq!(
            content_hash(&a),
            content_hash(&b),
            "same content ⇒ same hash"
        );

        let edited = exercise(5);
        assert_ne!(
            content_hash(&a),
            content_hash(&edited),
            "difficulty is content"
        );
    }

    /// `FreeText::multiline` stays out of the canonical serialization
    /// while it carries the format default, so content predating the
    /// field hashes exactly as before; switching the shape is a content
    /// change the hash does see.
    #[test]
    fn free_text_multiline_default_is_hash_invisible() {
        use crate::model::course::GradingOptions;
        let free_text = |multiline: bool| Exercise {
            id: "e".into(),
            kind: ExerciseKind::FreeText {
                answers: vec!["a".into()],
                grading: GradingOptions::default(),
                multiline,
            },
            prompt: Some("q".into()),
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        };
        let canonical = |ex: &Exercise| toml::to_string(ex).expect("serializes");

        let multi = free_text(true);
        let single = free_text(false);
        assert!(
            !canonical(&multi).contains("multiline"),
            "the default is omitted: {}",
            canonical(&multi)
        );
        assert!(
            canonical(&single).contains("multiline = false"),
            "the non-default shape is hashed: {}",
            canonical(&single)
        );
        assert_ne!(content_hash(&multi), content_hash(&single));
    }

    /// `GradingOptions::regex` stays out of the canonical serialization
    /// while it carries the format default, so content predating the field
    /// hashes exactly as before; disabling regex matching is a content
    /// change the hash does see. The same omission applies to a
    /// `fill_blank`'s `grading` table while it equals the defaults.
    #[test]
    fn grading_regex_default_is_hash_invisible() {
        use crate::model::course::GradingOptions;
        let free_text = |regex: bool| Exercise {
            id: "e".into(),
            kind: ExerciseKind::FreeText {
                answers: vec!["a".into()],
                grading: GradingOptions {
                    regex,
                    ..GradingOptions::default()
                },
                multiline: true,
            },
            prompt: Some("q".into()),
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        };
        let fill_blank = |grading: GradingOptions| Exercise {
            id: "e".into(),
            kind: ExerciseKind::FillBlank {
                slots: vec![crate::model::course::FillBlankSlot {
                    name: "blank".into(),
                    answers: vec!["x".into()],
                }],
                grading,
            },
            prompt: Some("q".into()),
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        };
        let canonical = |ex: &Exercise| toml::to_string(ex).expect("serializes");

        let regex_on = free_text(true);
        let regex_off = free_text(false);
        assert!(
            !canonical(&regex_on).contains("regex"),
            "the default is omitted: {}",
            canonical(&regex_on)
        );
        assert!(
            canonical(&regex_off).contains("regex = false"),
            "the non-default mode is hashed: {}",
            canonical(&regex_off)
        );
        assert_ne!(content_hash(&regex_on), content_hash(&regex_off));

        let default_fb = fill_blank(GradingOptions::default());
        let literal_fb = fill_blank(GradingOptions {
            regex: false,
            ..GradingOptions::default()
        });
        assert!(
            !canonical(&default_fb).contains("grading"),
            "the default grading table is omitted: {}",
            canonical(&default_fb)
        );
        assert!(canonical(&literal_fb).contains("regex = false"));
        assert_ne!(content_hash(&default_fb), content_hash(&literal_fb));
    }

    #[test]
    fn course_hash_is_file_order_independent() {
        let mut a = exercise(1);
        a.id = "e1".into();
        let mut b = exercise(2);
        b.id = "e2".into();
        let forward = course_hash_of(&[a.clone(), b.clone()]);
        let reversed = course_hash_of(&[b.clone(), a.clone()]);
        assert_eq!(forward, reversed, "exercise order must not matter");

        // The engine (over `Exercise`s) and the snapshot import (over an
        // id-keyed map) agree for the same content.
        let sorted_map: std::collections::BTreeMap<String, String> = [
            ("e2".to_string(), content_hash(&b)),
            ("e1".to_string(), content_hash(&a)),
        ]
        .into_iter()
        .collect();
        let via_map = crate::hash::course_hash(sorted_map.into_iter().map(|(k, v)| (k, v.clone())));
        assert_eq!(forward, via_map);

        // Content sensitivity carries through.
        let mut edited = b.clone();
        edited.difficulty = 5;
        assert_ne!(forward, course_hash_of(&[a, edited]));
    }
}
