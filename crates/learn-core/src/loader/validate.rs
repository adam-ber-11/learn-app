//! Validation rules (FORMAT.md §6): relational checks across exercises and
//! courses, plus authoring warnings.

use std::collections::{HashMap, HashSet};

use crate::model::course::{Course, Exercise, ExerciseKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

#[derive(Debug, Clone)]
pub struct Issue {
    pub level: Level,
    /// `None` ⇒ course-level issue.
    pub exercise_id: Option<String>,
    pub message: String,
}

impl Issue {
    fn error(exercise_id: Option<String>, message: impl Into<String>) -> Self {
        Self {
            level: Level::Error,
            exercise_id,
            message: message.into(),
        }
    }
    fn warning(exercise_id: Option<String>, message: impl Into<String>) -> Self {
        Self {
            level: Level::Warning,
            exercise_id,
            message: message.into(),
        }
    }
}

/// All issues for one course.
#[derive(Debug, Clone)]
pub struct ValidationReport {
    pub course_id: String,
    pub issues: Vec<Issue>,
}

impl ValidationReport {
    pub fn errors(&self) -> impl Iterator<Item = &Issue> {
        self.issues.iter().filter(|i| i.level == Level::Error)
    }
    pub fn warnings(&self) -> impl Iterator<Item = &Issue> {
        self.issues.iter().filter(|i| i.level == Level::Warning)
    }
    pub fn is_clean(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Validate a set of already-loaded courses (cross-course checks included).
pub fn validate_all(courses: &[Course]) -> Vec<ValidationReport> {
    courses
        .iter()
        .map(|course| {
            let mut issues = Vec::new();

            // Duplicate course id within the passed slice (load_dir also
            // guards this across files).
            let dup = courses
                .iter()
                .filter(|c| c.meta.id == course.meta.id)
                .count();
            if dup > 1 {
                issues.push(Issue::error(
                    None,
                    format!("course id `{}` appears {dup} times", course.meta.id),
                ));
            }

            issues.extend(validate_course(course));
            ValidationReport {
                course_id: course.meta.id.clone(),
                issues,
            }
        })
        .collect()
}

/// Validate a single course (FORMAT.md §6).
pub fn validate_course(course: &Course) -> Vec<Issue> {
    let mut issues = Vec::new();
    let ids: HashSet<&str> = course.exercises.iter().map(|e| e.id.as_str()).collect();
    let lesson_ids: HashSet<&str> = course.lessons.iter().map(|l| l.id.as_str()).collect();

    // A course with neither exercises nor lessons loads and "validates" —
    // warn, because it can never serve or teach anything.
    if course.exercises.is_empty() && course.lessons.is_empty() {
        issues.push(Issue::warning(
            None,
            "course has no exercises and no lessons — nothing to serve".to_string(),
        ));
    }

    // Duplicate exercise ids.
    let mut seen = HashSet::new();
    for ex in &course.exercises {
        if !seen.insert(ex.id.as_str()) {
            issues.push(Issue::error(
                Some(ex.id.clone()),
                "duplicate exercise id".to_string(),
            ));
        }
    }
    // Duplicate lesson ids.
    let mut seen_lessons = HashSet::new();
    for lesson in &course.lessons {
        if !seen_lessons.insert(lesson.id.as_str()) {
            issues.push(Issue::error(
                Some(lesson.id.clone()),
                "duplicate lesson id".to_string(),
            ));
        }
    }

    // `:` separates the two halves of an `exercise_key`
    // (`"<course_id>:<exercise_id>"`, FORMAT.md §7); the engine and scheduler
    // split keys on the first `:`, so a colon in either id makes the key
    // ambiguous. Lesson keys (`<course_id>:<lesson_id>`) share the rule.
    if course.meta.id.contains(':') {
        issues.push(Issue::error(
            None,
            format!(
                "course id `{}` contains `:` — it would break `<course>:<exercise>` keys",
                course.meta.id
            ),
        ));
    }
    for ex in &course.exercises {
        if ex.id.contains(':') {
            issues.push(Issue::error(
                Some(ex.id.clone()),
                format!(
                    "exercise id `{}` contains `:` — it would break `<course>:<exercise>` keys",
                    ex.id
                ),
            ));
        }
    }
    for lesson in &course.lessons {
        if lesson.id.contains(':') {
            issues.push(Issue::error(
                Some(lesson.id.clone()),
                format!(
                    "lesson id `{}` contains `:` — it would break `<course>:<lesson>` keys",
                    lesson.id
                ),
            ));
        }
        // The two id namespaces are disjoint: a prerequisite reference must
        // resolve to exactly one content item.
        if ids.contains(lesson.id.as_str()) {
            issues.push(Issue::error(
                Some(lesson.id.clone()),
                format!(
                    "lesson id `{}` is also an exercise id — ids must be unique across both",
                    lesson.id
                ),
            ));
        }
    }

    // Prerequisites exist — they reference exercises *or* lessons (a lesson
    // prereq gates the exercise's introduction on the lesson being read,
    // FORMAT.md §3).
    for ex in &course.exercises {
        let mut seen_prereqs = HashSet::new();
        for p in &ex.prerequisites {
            if !seen_prereqs.insert(p.as_str()) {
                issues.push(Issue::warning(
                    Some(ex.id.clone()),
                    format!("prerequisite `{p}` is listed twice"),
                ));
            }
            if !ids.contains(p.as_str()) && !lesson_ids.contains(p.as_str()) {
                issues.push(Issue::error(
                    Some(ex.id.clone()),
                    format!("prerequisite `{p}` not found in this course"),
                ));
            }
        }
    }

    // Prerequisite cycles (exercises only — lessons carry no prerequisites).
    for cycle in find_prereq_cycle(course) {
        issues.push(Issue::error(
            Some(cycle[0].clone()),
            format!("prerequisite cycle: {}", cycle.join(" → ")),
        ));
    }

    // Per-kind relational checks.
    for ex in &course.exercises {
        issues.extend(check_kind(ex));
        issues.extend(check_warnings(ex, course));
    }
    // Lesson authoring warnings.
    for lesson in &course.lessons {
        if lesson.body.trim().is_empty() {
            issues.push(Issue::warning(
                Some(lesson.id.clone()),
                "empty lesson body — nothing to read".to_string(),
            ));
        }
    }

    issues
}

fn check_kind(ex: &Exercise) -> Vec<Issue> {
    let mut issues = Vec::new();
    let id = Some(ex.id.clone());

    match &ex.kind {
        ExerciseKind::MultipleChoice { options, answer } => {
            if !options.iter().any(|o| o == answer) {
                issues.push(Issue::error(
                    id,
                    format!("answer `{answer}` is not among the options"),
                ));
            }
            warn_duplicate_options(&mut issues, &ex.id, options);
        }
        ExerciseKind::MultiSelect { options, answers } => {
            for a in answers {
                if !options.iter().any(|o| o == a) {
                    issues.push(Issue::error(
                        Some(ex.id.clone()),
                        format!("answer `{a}` is not among the options"),
                    ));
                }
            }
            warn_duplicate_options(&mut issues, &ex.id, options);
        }
        ExerciseKind::Order { items, answer } => {
            // Distinct items are required: the grader maps each item to its
            // canonical rank (`OrderGrader`), and two positions sharing one
            // item can never rank distinctly — a duplicate would make the
            // exercise ungradeable as `Correct`.
            let mut seen = HashSet::new();
            for item in items {
                if !seen.insert(item.as_str()) {
                    issues.push(Issue::error(
                        Some(ex.id.clone()),
                        format!("duplicate order item `{item}` — `items` must be distinct"),
                    ));
                }
            }
            if !is_permutation(items, answer) {
                issues.push(Issue::error(id, "`answer` is not a permutation of `items`"));
            }
        }
        ExerciseKind::Match { pairs } => {
            let mut lefts = HashSet::new();
            for p in pairs {
                if !lefts.insert(p.left.as_str()) {
                    issues.push(Issue::error(
                        Some(ex.id.clone()),
                        format!("duplicate left side `{}`", p.left),
                    ));
                }
            }
        }
        _ => {}
    }
    issues
}

/// Authoring warning: the same option text listed twice would show up twice
/// in the UI (and confuse a multiple-choice answer). One warning per
/// duplicated text, not per extra occurrence.
fn warn_duplicate_options(issues: &mut Vec<Issue>, ex_id: &str, options: &[String]) {
    let mut seen = HashSet::new();
    let mut reported = HashSet::new();
    for o in options {
        if !seen.insert(o.as_str()) && reported.insert(o.as_str()) {
            issues.push(Issue::warning(
                Some(ex_id.to_string()),
                format!("option `{o}` appears more than once"),
            ));
        }
    }
}

fn check_warnings(ex: &Exercise, course: &Course) -> Vec<Issue> {
    let mut issues = Vec::new();

    // Flashcards carry their content in `back`; `explanation` is optional.
    let wants_explanation = !matches!(ex.kind, ExerciseKind::Flashcard { .. });
    if wants_explanation && ex.explanation.as_ref().is_none_or(|e| e.trim().is_empty()) {
        issues.push(Issue::warning(
            Some(ex.id.clone()),
            "no `explanation` — learners get no feedback",
        ));
    }
    if ex.prerequisites.is_empty() && ex.difficulty >= 4 {
        issues.push(Issue::warning(
            Some(ex.id.clone()),
            format!(
                "difficulty {} with no prerequisites — consider gating it",
                ex.difficulty
            ),
        ));
    }

    // Duplicate prompt / front text within the course.
    let text = match &ex.kind {
        ExerciseKind::Flashcard { front, .. } => front.clone(),
        _ => match ex.prompt.clone() {
            Some(t) => t,
            None => return issues, // no prompt to compare
        },
    };
    let dup = course
        .exercises
        .iter()
        .filter(|other| {
            other.id != ex.id
                && match &other.kind {
                    ExerciseKind::Flashcard { front, .. } => front == &text,
                    _ => other.prompt.as_deref() == Some(text.as_str()),
                }
        })
        .count();
    if dup > 0 {
        issues.push(Issue::warning(
            Some(ex.id.clone()),
            format!("{dup} other exercise(s) share the same prompt text"),
        ));
    }

    issues
}

/// Find prerequisite cycles via iterative DFS (colors: 0 unvisited,
/// 1 in-stack, 2 done). All node names are owned Strings to sidestep
/// borrow-across-frames lifetimes; graphs here are tiny.
fn find_prereq_cycle(course: &Course) -> Vec<Vec<String>> {
    let mut color: HashMap<String, u8> = HashMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut cycles = Vec::new();
    let mut frame: Vec<(String, std::vec::IntoIter<String>)> = Vec::new();

    for ex in &course.exercises {
        if color.get(&ex.id).copied().unwrap_or(0) != 0 {
            continue;
        }
        color.insert(ex.id.clone(), 1);
        stack.push(ex.id.clone());
        frame.push((ex.id.clone(), ex.prerequisites.clone().into_iter()));

        while let Some((_, it)) = frame.last_mut() {
            match it.next() {
                Some(child) => {
                    match color.get(&child).copied().unwrap_or(0) {
                        0 => {
                            color.insert(child.clone(), 1);
                            stack.push(child.clone());
                            let prerefs = course
                                .exercise(&child)
                                .map(|e| e.prerequisites.clone())
                                .unwrap_or_default();
                            frame.push((child.clone(), prerefs.into_iter()));
                        }
                        1 => {
                            // child is on the stack → cycle found.
                            if let Some(pos) = stack.iter().position(|s| *s == child) {
                                let mut cycle = stack[pos..].to_vec();
                                cycle.push(child.clone());
                                cycle.push(cycle[0].clone());
                                cycles.push(cycle);
                            }
                        }
                        _ => {}
                    }
                }
                None => {
                    if let Some((node, _)) = frame.pop() {
                        color.insert(node, 2);
                        stack.pop();
                    }
                }
            }
        }
    }
    cycles
}

fn is_permutation(items: &[String], answer: &[String]) -> bool {
    answer.len() == items.len() && {
        let mut a: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
        a.sort_unstable();
        let mut b: Vec<&str> = answer.iter().map(|s| s.as_str()).collect();
        b.sort_unstable();
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn fixture_courses_are_clean() {
        let courses = crate::loader::load_dir(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../courses"),
        )
        .unwrap();
        let msgs: Vec<String> = validate_all(&courses)
            .into_iter()
            .flat_map(|r| {
                let course_id = r.course_id.clone();
                r.issues
                    .iter()
                    .map(move |i| {
                        format!(
                            "{course_id}: {:?} {}: {}",
                            i.level,
                            i.exercise_id.as_deref().unwrap_or("-"),
                            i.message
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(
            msgs.is_empty(),
            "courses/*.toml should validate cleanly: {msgs:#?}"
        );
    }

    #[test]
    fn cycle_is_detected() {
        let text = r#"
[course]
id = "c"
title = "c"
[[exercise]]
id = "a"
kind = "true_false"
answer = true
prerequisites = ["b"]
[[exercise]]
id = "b"
kind = "true_false"
answer = true
prerequisites = ["a"]
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues.iter().any(|i| i.message.contains("cycle")),
            "{issues:?}"
        );
    }

    #[test]
    fn missing_prereq_is_error() {
        let text = r#"
[course]
id = "c"
title = "c"
[[exercise]]
id = "a"
kind = "true_false"
answer = true
prerequisites = ["ghost"]
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Error && i.message.contains("ghost")),
            "{issues:?}"
        );
    }

    #[test]
    fn duplicate_order_items_are_an_error() {
        let text = r#"
[course]
id = "c"
title = "c"
[[exercise]]
id = "o1"
kind = "order"
items = ["a", "a", "b"]
answer = ["a", "b", "a"]
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Error && i.message.contains("duplicate order item")),
            "{issues:?}"
        );
    }

    /// Authoring warnings: duplicate option texts, a course with nothing
    /// to serve, and a prerequisite listed twice.
    #[test]
    fn authoring_warnings_fire() {
        // Duplicate options (multiple_choice).
        let text = r#"
[course]
id = "c"
title = "c"
[[exercise]]
id = "m1"
kind = "multiple_choice"
prompt = "p"
options = ["a", "a", "b"]
answer = "a"
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Warning
                    && i.message.contains("appears more than once")),
            "{issues:?}"
        );

        // Empty course — no exercises, no lessons.
        let text = r#"
[course]
id = "c"
title = "c"
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Warning
                    && i.message.contains("nothing to serve")),
            "{issues:?}"
        );

        // Duplicate prerequisite entries.
        let text = r#"
[course]
id = "c"
title = "c"
[[exercise]]
id = "a"
kind = "true_false"
answer = true
[[exercise]]
id = "b"
kind = "true_false"
answer = true
prerequisites = ["a", "a"]
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Warning
                    && i.message.contains("listed twice")),
            "{issues:?}"
        );
    }

    #[test]
    fn colon_in_course_or_exercise_id_is_an_error() {
        let text = r#"
[course]
id = "co:lons"
title = "c"
[[exercise]]
id = "a:b"
kind = "true_false"
answer = true
[[exercise]]
id = "c"
kind = "true_false"
answer = true
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Error
                    && i.exercise_id.is_none()
                    && i.message.contains("course id")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Error
                    && i.exercise_id.as_deref() == Some("a:b")
                    && i.message.contains("exercise id")),
            "{issues:?}"
        );
    }

    /// Lesson ids are unique, colon-free and disjoint from the exercise id
    /// namespace; an empty body warns.
    #[test]
    fn lesson_id_rules() {
        let text = r#"
[course]
id = "c"
title = "c"
[[lesson]]
id = "dup"
title = "First"
body = "a"
[[lesson]]
id = "dup"
title = "Second"
body = "b"
[[lesson]]
id = "a:b"
title = "Colon"
body = "c"
[[lesson]]
id = "shared"
title = "Shared"
body = "d"
[[exercise]]
id = "shared"
kind = "true_false"
prompt = "q"
explanation = "x"
answer = true
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Error && i.message.contains("duplicate lesson id")),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Error && i.message.contains("lesson id `a:b`")),
            "{issues:?}"
        );
        assert!(
            issues.iter().any(
                |i| i.level == Level::Error && i.message.contains("also an exercise id")
            ),
            "{issues:?}"
        );
    }

    /// A prerequisite may reference a lesson id — the exercise unlocks once
    /// the lesson is read (FORMAT.md §3).
    #[test]
    fn lesson_prerequisites_resolve() {
        let text = r#"
[course]
id = "c"
title = "c"
[[lesson]]
id = "l1"
title = "L"
body = "b"
[[exercise]]
id = "e1"
kind = "true_false"
prompt = "q"
explanation = "x"
answer = true
prerequisites = ["l1"]
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .all(|i| !(i.level == Level::Error && i.message.contains("prerequisite"))),
            "{issues:?}"
        );
    }

    /// An empty lesson body is a warning, not an error.
    #[test]
    fn empty_lesson_body_warns() {
        let text = r#"
[course]
id = "c"
title = "c"
[[lesson]]
id = "l1"
title = "Empty"
body = "   "
"#;
        let course = crate::loader::load_str(&PathBuf::from("x.toml"), text).unwrap();
        let issues = validate_course(&course);
        assert!(
            issues
                .iter()
                .any(|i| i.level == Level::Warning && i.message.contains("empty lesson body")),
            "{issues:?}"
        );
    }
}
