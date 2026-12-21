//! Merging two courses that share a course id — the GUI's add-course flow
//! offers it when the picked file's id collides with an already-loaded
//! course (two files may not share an id: `loader::load_dir` rejects
//! duplicates).
//!
//! The merge keeps the base course's meta (id/title/version/tags) and its
//! lesson/exercise positions; incoming-only items are appended after the
//! base ones, collisions resolved per [`MergeStrategy`]. The merged result
//! is meant to be written back to the base course's file via
//! [`dump`](crate::loader::dump).
//!
//! Lessons collide like exercises: per-lesson Overwrite/Skip/Rename. The
//! id namespaces are disjoint (FORMAT.md §6), so a *cross-kind* collision
//! (an incoming lesson whose id the base already uses for an exercise, or
//! vice versa) cannot "replace" anything — it resolves like Rename (the
//! incoming item lands under a fresh `<id>-2`), and Skip drops it.

use std::collections::{HashMap, HashSet};

use crate::model::course::{Course, Exercise, Lesson};

/// What a merge does with one colliding exercise/lesson id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeStrategy {
    /// The incoming exercise replaces the base one (kept at its position).
    #[default]
    Overwrite,
    /// The base exercise stays; the incoming one is dropped.
    Skip,
    /// The base exercise stays; the incoming one is appended under a fresh
    /// id (`<id>-2`, `-3`, …). Incoming prerequisites pointing at the old
    /// id are rewritten to the new one (the rule covers lessons too —
    /// [`MergeStrategy`] applies per colliding id, whichever kind it is).
    Rename,
}

/// Exercise ids present in both courses, in `incoming` order — the
/// collisions a merge preview lists first.
pub fn conflicts(base: &Course, incoming: &Course) -> Vec<String> {
    incoming
        .exercises
        .iter()
        .map(|e| &e.id)
        .filter(|id| base.exercise(id).is_some() || base.lesson(id).is_some())
        .cloned()
        .collect()
}

/// Lesson ids colliding with a base lesson *or* exercise id, in `incoming`
/// order — the second half of the merge preview's conflict list (the
/// cross-kind collisions are listed here; the base item keeps its kind).
pub fn lesson_conflicts(base: &Course, incoming: &Course) -> Vec<String> {
    let mut out = Vec::new();
    for lesson in &incoming.lessons {
        let collides = base.lesson(&lesson.id).is_some() || base.exercise(&lesson.id).is_some();
        if collides && !out.contains(&lesson.id) {
            out.push(lesson.id.clone());
        }
    }
    out
}

/// Merge `incoming` into `base` under `strategies` (ids missing from the map
/// default to [`MergeStrategy::Overwrite`]).
///
/// Result: base's meta, base lessons followed by base exercises (collisions
/// replaced in place when the strategy is Overwrite) followed by the
/// incoming-only / renamed items; the ordering keeps each kind's base
/// positions intact. Prerequisites of incoming exercises are remapped to
/// renamed ids. `source` is base's — the merged course is written back to
/// base's file.
pub fn merge(
    base: &Course,
    incoming: &Course,
    strategies: &HashMap<String, MergeStrategy>,
) -> Course {
    let strategy = |id: &str| {
        strategies
            .get(id)
            .copied()
            .unwrap_or(MergeStrategy::Overwrite)
    };
    let base_ex_ids: HashSet<&str> = base.exercises.iter().map(|e| e.id.as_str()).collect();
    let base_lesson_ids: HashSet<&str> = base.lessons.iter().map(|l| l.id.as_str()).collect();

    // Every id in play up front, so renames cannot collide with anything
    // (the two namespaces are disjoint *within* a course, but a rename has
    // to avoid the other side's ids of both kinds).
    let mut taken: HashSet<String> = base
        .exercises
        .iter()
        .map(|e| e.id.clone())
        .chain(base.lessons.iter().map(|l| l.id.clone()))
        .chain(incoming.exercises.iter().map(|e| e.id.clone()))
        .chain(incoming.lessons.iter().map(|l| l.id.clone()))
        .collect();

    // ---------------------------------------------------------------------
    // Lessons (same three strategies; cross-kind collisions force Rename).
    // ---------------------------------------------------------------------
    // Renames from *both* namespaces land in one map: incoming ids are
    // disjoint across kinds (FORMAT.md §6), so a prerequisite `<id>`
    // resolves to at most one renamed item — the remap pass below cannot
    // confuse a lesson rename with an exercise rename.
    let mut renamed: HashMap<String, String> = HashMap::new();
    let mut lessons: Vec<Lesson> = base.lessons.clone();
    let mut lesson_overwrites: HashMap<String, Lesson> = HashMap::new();
    let mut appended_lessons: Vec<Lesson> = Vec::new();
    for lesson in &incoming.lessons {
        let same_kind = base_lesson_ids.contains(lesson.id.as_str());
        if same_kind || base_ex_ids.contains(lesson.id.as_str()) {
            match strategy(&lesson.id) {
                MergeStrategy::Skip => continue,
                // A lesson cannot replace a base *exercise* (disjoint
                // namespaces) — it lands under a fresh id instead.
                MergeStrategy::Overwrite if !same_kind => {
                    let mut renamed_lesson = lesson.clone();
                    let new_id = unique_suffix(&lesson.id, &taken);
                    taken.insert(new_id.clone());
                    renamed_lesson.id = new_id.clone();
                    renamed.insert(lesson.id.clone(), new_id);
                    appended_lessons.push(renamed_lesson);
                }
                MergeStrategy::Overwrite => {
                    lesson_overwrites.insert(lesson.id.clone(), lesson.clone());
                }
                MergeStrategy::Rename => {
                    let mut renamed_lesson = lesson.clone();
                    let new_id = unique_suffix(&lesson.id, &taken);
                    taken.insert(new_id.clone());
                    renamed_lesson.id = new_id.clone();
                    renamed.insert(lesson.id.clone(), new_id);
                    appended_lessons.push(renamed_lesson);
                }
            }
        } else {
            appended_lessons.push(lesson.clone());
        }
    }
    for lesson in &mut lessons {
        if let Some(replacement) = lesson_overwrites.remove(&lesson.id) {
            *lesson = replacement;
        }
    }
    lessons.extend(appended_lessons);

    // ---------------------------------------------------------------------
    // Exercises (existing behaviour, plus the cross-kind collision rule).
    // ---------------------------------------------------------------------

    // Pass 1 — decide each incoming exercise's fate:
    //   collision + Rename    → fresh id, recorded in `renamed`, appended;
    //   collision + Skip      → dropped;
    //   collision + Overwrite → replaces the base exercise in place later;
    //   no collision          → appended as-is.
    let mut overwrites: HashMap<String, Exercise> = HashMap::new();
    let mut appended: Vec<Exercise> = Vec::new();
    for ex in &incoming.exercises {
        let collides =
            base_ex_ids.contains(ex.id.as_str()) || base_lesson_ids.contains(ex.id.as_str());
        if collides {
            match strategy(&ex.id) {
                MergeStrategy::Skip => continue,
                // An exercise cannot replace a base *lesson* — fresh id.
                MergeStrategy::Overwrite if !base_ex_ids.contains(ex.id.as_str()) => {
                    let mut renamed_ex = ex.clone();
                    let new_id = unique_suffix(&ex.id, &taken);
                    taken.insert(new_id.clone());
                    renamed.insert(ex.id.clone(), new_id.clone());
                    renamed_ex.id = new_id;
                    appended.push(renamed_ex);
                }
                MergeStrategy::Overwrite => {
                    overwrites.insert(ex.id.clone(), ex.clone());
                }
                MergeStrategy::Rename => {
                    let mut renamed_ex = ex.clone();
                    let new_id = unique_suffix(&ex.id, &taken);
                    taken.insert(new_id.clone());
                    renamed.insert(ex.id.clone(), new_id.clone());
                    renamed_ex.id = new_id;
                    appended.push(renamed_ex);
                }
            }
        } else {
            appended.push(ex.clone());
        }
    }

    // Pass 2 — remap prerequisites that point at a renamed exercise *or
    // lesson* (incoming-only items renamed by a collision alike): both
    // rename maps share the `renamed` table, and incoming ids are disjoint
    // across kinds, so one lookup is unambiguous.
    let remap = |ex: &mut Exercise| {
        for pre in &mut ex.prerequisites {
            if let Some(new) = renamed.get(pre.as_str()) {
                *pre = new.clone();
            }
        }
    };
    for ex in &mut appended {
        remap(ex);
    }
    for ex in overwrites.values_mut() {
        remap(ex);
    }

    // Pass 3 — assemble: base exercises (collisions replaced in place when
    // the strategy is Overwrite) + the appended exercises.
    let mut exercises = Vec::with_capacity(base.exercises.len() + appended.len());
    for ex in &base.exercises {
        exercises.push(
            overwrites
                .get(&ex.id)
                .cloned()
                .unwrap_or_else(|| ex.clone()),
        );
    }
    exercises.extend(appended);

    Course {
        meta: base.meta.clone(),
        lessons,
        exercises,
        source: base.source.clone(),
    }
}

/// `<base>-2`, `-3`, … — the first candidate not in `taken`.
fn unique_suffix(base: &str, taken: &HashSet<String>) -> String {
    let mut n = 2;
    loop {
        let candidate = format!("{base}-{n}");
        if !taken.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::course::{CourseMeta, Exercise, ExerciseKind, Lesson};

    fn ex(id: &str, prereqs: &[&str]) -> Exercise {
        Exercise {
            id: id.into(),
            kind: ExerciseKind::TrueFalse { answer: true },
            prompt: Some(format!("{id}?")),
            explanation: None,
            hints: vec![],
            difficulty: 3,
            prerequisites: prereqs.iter().map(|s| s.to_string()).collect(),
            tags: vec![],
        }
    }

    fn lesson(id: &str, body: &str) -> Lesson {
        Lesson {
            id: id.into(),
            title: format!("Lesson {id}"),
            body: body.into(),
            tags: vec![],
        }
    }

    fn course(id: &str, exercises: Vec<Exercise>) -> Course {
        Course {
            meta: CourseMeta {
                id: id.into(),
                title: id.into(),
                version: 1,
                tags: vec![],
            },
            lessons: vec![],
            exercises,
            source: None,
        }
    }

    fn course_with_lessons(id: &str, lessons: Vec<Lesson>, exercises: Vec<Exercise>) -> Course {
        Course {
            lessons,
            ..course(id, exercises)
        }
    }

    fn strategies(pairs: &[(&str, MergeStrategy)]) -> HashMap<String, MergeStrategy> {
        pairs.iter().map(|&(k, v)| (k.to_string(), v)).collect()
    }

    #[test]
    fn conflicts_lists_shared_ids_in_incoming_order() {
        let base = course("c", vec![ex("a", &[]), ex("x", &[])]);
        let incoming = course("c", vec![ex("x", &[]), ex("b", &[]), ex("a", &[])]);
        assert_eq!(conflicts(&base, &incoming), ["x", "a"]);
    }

    #[test]
    fn lesson_conflicts_lists_shared_and_cross_kind_ids() {
        let base = course_with_lessons(
            "c",
            vec![lesson("l1", "b"), lesson("l2", "b")],
            vec![ex("x", &[])],
        );
        // `l1` collides with a base lesson; `x` collides with a base
        // exercise (cross-kind); `new` collides with nothing.
        let incoming = course_with_lessons(
            "c",
            vec![lesson("l1", "b2"), lesson("x", "b"), lesson("new", "b")],
            vec![],
        );
        assert_eq!(lesson_conflicts(&base, &incoming), ["l1", "x"]);
    }

    #[test]
    fn overwrite_replaces_in_place() {
        let base = course("c", vec![ex("a", &[]), ex("b", &[])]);
        let incoming = course("c", vec![ex("a", &[]), ex("new", &[])]);
        let merged = merge(&base, &incoming, &strategies(&[]));

        assert_eq!(
            merged
                .exercises
                .iter()
                .map(|e| e.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "new"],
            "collision keeps the base position; new exercises append"
        );
        // The default strategy is Overwrite: the incoming "a" wins.
        assert_eq!(
            merged.exercise("a").unwrap().prompt.as_deref(),
            Some("a?"),
            "same text here — the content check below uses difficulty"
        );
        let mut incoming_a = ex("a", &[]);
        incoming_a.difficulty = 5;
        let incoming = course("c", vec![incoming_a, ex("new", &[])]);
        let merged = merge(&base, &incoming, &strategies(&[]));
        assert_eq!(
            merged.exercise("a").unwrap().difficulty,
            5,
            "Overwrite brings the incoming content"
        );
    }

    #[test]
    fn skip_keeps_the_base_exercise() {
        let base = course("c", vec![ex("a", &[])]);
        let mut incoming_a = ex("a", &[]);
        incoming_a.difficulty = 5;
        let incoming = course("c", vec![incoming_a, ex("new", &[])]);
        let merged = merge(&base, &incoming, &strategies(&[("a", MergeStrategy::Skip)]));

        assert_eq!(merged.exercises.len(), 2);
        assert_eq!(
            merged.exercise("a").unwrap().difficulty,
            3,
            "Skip keeps the base content"
        );
        assert!(merged.exercise("new").is_some());
    }

    #[test]
    fn rename_appends_with_a_fresh_id_and_remapping() {
        let base = course("c", vec![ex("a", &[]), ex("b", &["a"])]);
        let incoming = course(
            "c",
            vec![
                ex("a", &[]),         // collides → renamed to a-2
                ex("z", &["a", "b"]), // prereqs must follow the rename
            ],
        );
        let merged = merge(
            &base,
            &incoming,
            &strategies(&[("a", MergeStrategy::Rename)]),
        );

        let ids: Vec<&str> = merged.exercises.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "a-2", "z"], "renamed exercise appends");
        assert_eq!(
            merged.exercise("a-2").unwrap().prompt.as_deref(),
            Some("a?"),
            "the renamed exercise carries the incoming content"
        );
        assert_eq!(
            merged.exercise("z").unwrap().prerequisites,
            ["a-2", "b"],
            "prerequisites pointing at the renamed id follow it"
        );
    }

    /// A prerequisite pointing at an incoming *lesson* that the merge
    /// renames must follow the lesson's new id — otherwise the merged
    /// course carries a dangling prereq and fails validation.
    #[test]
    fn renamed_lesson_prereqs_follow_the_rename() {
        let base = course_with_lessons("c", vec![lesson("l1", "base")], vec![]);
        let incoming = course_with_lessons("c", vec![lesson("l1", "new")], vec![ex("e1", &["l1"])]);
        let merged = merge(
            &base,
            &incoming,
            &strategies(&[("l1", MergeStrategy::Rename)]),
        );

        let lesson_ids: Vec<&str> = merged.lessons.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(lesson_ids, ["l1", "l1-2"]);
        assert_eq!(
            merged.exercise("e1").unwrap().prerequisites,
            ["l1-2"],
            "a prereq pointing at the renamed lesson follows it"
        );
        // The merged course validates clean — no dangling prerequisite.
        let errors = crate::loader::validate::validate_course(&merged)
            .into_iter()
            .filter(|i| i.level == crate::loader::Level::Error)
            .count();
        assert_eq!(errors, 0);
    }

    #[test]
    fn rename_avoids_ids_taken_by_either_side() {
        // Incoming holds both `a` (collision) and `a-2` (no collision):
        // the rename must skip `a-2` and land on `a-3`. Appended order
        // follows the incoming file (the renamed `a` first).
        let base = course("c", vec![ex("a", &[])]);
        let incoming = course("c", vec![ex("a", &[]), ex("a-2", &[])]);
        let merged = merge(
            &base,
            &incoming,
            &strategies(&[("a", MergeStrategy::Rename)]),
        );

        let ids: Vec<&str> = merged.exercises.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a", "a-3", "a-2"]);
    }

    #[test]
    fn meta_and_source_are_the_bases() {
        let mut base = course("c", vec![ex("a", &[])]);
        base.meta.title = "Base title".into();
        base.source = Some("courses/c.toml".into());
        let mut incoming = course("c", vec![ex("b", &[])]);
        incoming.meta.title = "Incoming title".into();

        let merged = merge(&base, &incoming, &strategies(&[]));
        assert_eq!(merged.meta, base.meta);
        assert_eq!(merged.source, base.source);
    }

    // ------------------------------------------------------------------
    // lessons (FORMAT.md §3)
    // ------------------------------------------------------------------

    #[test]
    fn lesson_collision_overwrite_replaces_in_place() {
        let base = course_with_lessons("c", vec![lesson("l1", "base")], vec![]);
        let incoming = course_with_lessons("c", vec![lesson("l1", "new")], vec![]);
        let merged = merge(&base, &incoming, &strategies(&[]));
        assert_eq!(merged.lessons.len(), 1);
        assert_eq!(
            merged.lessons[0].body, "new",
            "Overwrite brings the content"
        );
    }

    #[test]
    fn lesson_collision_rename_appends_a_fresh_id() {
        let base = course_with_lessons("c", vec![lesson("l1", "base")], vec![]);
        let incoming =
            course_with_lessons("c", vec![lesson("l1", "new"), lesson("l2", "x")], vec![]);
        let merged = merge(
            &base,
            &incoming,
            &strategies(&[("l1", MergeStrategy::Rename)]),
        );
        let ids: Vec<&str> = merged.lessons.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["l1", "l1-2", "l2"]);
        assert_eq!(merged.lessons[1].body, "new");
    }

    #[test]
    fn lesson_collision_skip_drops_the_incoming_lesson() {
        let base = course_with_lessons("c", vec![lesson("l1", "base")], vec![]);
        let incoming = course_with_lessons("c", vec![lesson("l1", "new")], vec![]);
        let merged = merge(
            &base,
            &incoming,
            &strategies(&[("l1", MergeStrategy::Skip)]),
        );
        assert_eq!(merged.lessons.len(), 1);
        assert_eq!(merged.lessons[0].body, "base");
    }

    /// A cross-kind collision (an incoming lesson whose id the base uses
    /// for an exercise, or vice versa) cannot replace anything — the
    /// namespaces are disjoint — so it lands under a fresh id (or is
    /// skipped), keeping the merged course valid.
    #[test]
    fn cross_kind_collisions_rename_or_skip() {
        let base = course_with_lessons("c", vec![], vec![ex("x", &[])]);
        let incoming = course_with_lessons("c", vec![lesson("x", "b")], vec![]);
        // Overwrite on a cross-kind collision ⇒ forced rename.
        let merged = merge(&base, &incoming, &strategies(&[]));
        let lesson_ids: Vec<&str> = merged.lessons.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(lesson_ids, ["x-2"]);
        assert_eq!(merged.exercises.len(), 1);
        // Skip drops it.
        let merged = merge(&base, &incoming, &strategies(&[("x", MergeStrategy::Skip)]));
        assert!(merged.lessons.is_empty());
    }

    /// Non-colliding lessons simply append after the base ones.
    #[test]
    fn incoming_only_lessons_append() {
        let base = course_with_lessons("c", vec![lesson("l1", "base")], vec![ex("e", &[])]);
        let incoming = course_with_lessons("c", vec![lesson("l9", "new")], vec![ex("e2", &[])]);
        let merged = merge(&base, &incoming, &strategies(&[]));
        let ids: Vec<&str> = merged.lessons.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["l1", "l9"]);
        // Base positions are kept for both kinds.
        assert_eq!(merged.exercises[0].id, "e");
        assert_eq!(merged.exercises[1].id, "e2");
    }
}
