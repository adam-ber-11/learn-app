//! TOML → model loading, content hashing, directory loading.
//! Format spec: `docs/FORMAT.md`. Validation rules: `validate` submodule.

pub mod validate;

use std::path::Path;

use serde::Deserialize;

use crate::model::course::{
    Course, CourseMeta, Exercise, ExerciseKind, ExerciseSpec, GradingOptions, Lesson, LessonSpec,
};

/// Canonical exercise content hash — canonical home is [`crate::hash`];
/// re-exported here because loading and hashing are FORMAT.md §7 siblings.
pub use crate::hash::content_hash;

pub use validate::{Issue, Level, ValidationReport, validate_all};

/// Errors produced while loading one or more course files.
#[derive(Debug, thiserror::Error)]
pub enum LoaderError {
    #[error("cannot read `{path}`: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("`{path}`: TOML syntax error: {message}")]
    Syntax { path: String, message: String },
    #[error("`{path}`: lesson `{id}`: {message}")]
    Lesson {
        path: String,
        id: String,
        message: String,
    },
    #[error("`{path}`: exercise `{id}`: {message}")]
    Exercise {
        path: String,
        id: String,
        message: String,
    },
    #[error("`{path}`: course id `{id}` duplicates one in `{first}`")]
    DuplicateCourse {
        path: String,
        id: String,
        first: String,
    },
}

/// Raw on-disk shape of a course file: one `[course]` table, any number of
/// `[[lesson]]` tables and any number of `[[exercise]]` tables (FORMAT.md
/// §1–3). Lessons and exercises are both optional — a course may carry
/// exercises only, lessons only, or both.
#[derive(Debug, Deserialize)]
struct CourseFile {
    course: CourseMeta,
    #[serde(default)]
    lesson: Vec<LessonSpec>,
    #[serde(default)]
    exercise: Vec<ExerciseSpec>,
}

/// Load and type-check a single course file.
pub fn load_file(path: &Path) -> Result<Course, LoaderError> {
    let text = crate::fs::read_to_string(path).map_err(|e| LoaderError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    load_str(path, &text)
}

/// Load a course from an in-memory string (used by tests and the GUI later).
pub fn load_str(path: &Path, text: &str) -> Result<Course, LoaderError> {
    let p = path.display().to_string();
    let file: CourseFile = toml::from_str(text).map_err(|e| LoaderError::Syntax {
        path: p.clone(),
        message: format_toml_error(&e, text),
    })?;

    let mut lessons = Vec::with_capacity(file.lesson.len());
    for spec in file.lesson {
        let lesson =
            spec.into_lesson()
                .map_err(|e: crate::model::SpecError| LoaderError::Lesson {
                    path: p.clone(),
                    id: e.id,
                    message: e.message,
                })?;
        lessons.push(lesson);
    }

    let mut exercises = Vec::with_capacity(file.exercise.len());
    for spec in file.exercise {
        let ex =
            spec.into_exercise()
                .map_err(|e: crate::model::SpecError| LoaderError::Exercise {
                    path: p.clone(),
                    id: e.id,
                    message: e.message,
                })?;
        exercises.push(ex);
    }

    Ok(Course {
        meta: file.course,
        lessons,
        exercises,
        source: Some(path.to_path_buf()),
    })
}

/// Is `p` a course file for [`load_dir`]?
///
/// The contract is a regular, non-dotfile `*.toml` (extension matched
/// case-insensitively — Windows/macOS filesystems are case-insensitive,
/// so `COURSE.TOML` loads). Download artifacts carrying `.toml` as a
/// non-final segment (`exam.toml.txt` — phone file managers and
/// downloads hand those over) load too: the add flow copies them in and
/// parses them fine, and without this rule the next `load_dir` would
/// silently drop them — the web build's "courses disappear after a
/// refresh, and re-adding them collides on the name" bug. Directories
/// (a `notes.toml` *dir* would otherwise fail the whole load) and
/// dotfiles (editor backups) stay out.
fn is_course_file(p: &Path) -> bool {
    crate::fs::is_file(p)
        && !p
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        && (p
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("toml"))
            || p.file_name()
                .is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().contains(".toml.")))
}

/// Load every course file ([`is_course_file`]) directly inside `dir`
/// (non-recursive), sorted by filename for deterministic course order.
///
/// A missing directory is not an error — it simply means "no courses yet"
/// (the default courses dir does not exist until the user adds one; see
/// `learn_core::config` and the GUI's Courses tab).
pub fn load_dir(dir: &Path) -> Result<Vec<Course>, LoaderError> {
    if !crate::fs::exists(dir) {
        return Ok(Vec::new());
    }
    let entries = crate::fs::read_dir(dir).map_err(|e| LoaderError::Io {
        path: dir.display().to_string(),
        source: e,
    })?;

    let mut paths: Vec<_> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| is_course_file(p))
        .collect();
    paths.sort();

    let mut courses = Vec::with_capacity(paths.len());
    let mut seen_ids: Vec<(String, String)> = Vec::new();
    for path in &paths {
        let course = load_file(path)?;
        let path_str = path.display().to_string();
        if let Some((_, first_path)) = seen_ids
            .iter()
            .find(|(id, p)| *id == course.meta.id && *p != path_str)
        {
            return Err(LoaderError::DuplicateCourse {
                path: path_str,
                id: course.meta.id.clone(),
                first: first_path.clone(),
            });
        }
        seen_ids.push((course.meta.id.clone(), path_str));
        courses.push(course);
    }
    Ok(courses)
}

/// Best-effort human-readable TOML error, including line/column computed
/// from the error span (toml 1.x exposes `message` + `span`, not line/col).
/// The column counts *characters*, not bytes, so multi-byte text before the
/// error does not shift the reported position.
fn format_toml_error(e: &toml::de::Error, input: &str) -> String {
    let msg = e.message();
    match e.span() {
        Some(range) => {
            let start = range.start.min(input.len());
            let prefix = &input[..start];
            let line = prefix.matches('\n').count() + 1;
            let col = prefix.chars().count()
                - prefix
                    .rfind('\n')
                    .map(|i| prefix[..=i].chars().count())
                    .unwrap_or(0)
                + 1;
            format!("{msg} (line {line}, column {col})")
        }
        None => msg.to_string(),
    }
}

/// Serialize a course back to the on-disk TOML shape (FORMAT.md §1–4) —
/// the writer sibling of [`load_str`]. Used by the GUI's merge flow to
/// write a merged course back to its file.
///
/// The output is *normalized*: comments and the original layout do not
/// survive, and multi-line strings are written as escaped single-line
/// strings. Lesson order and exercise order are preserved (lessons are
/// written before exercises, mirroring the on-disk convention).
/// Round-tripping (`dump` → [`load_str`]) is content-lossless.
pub fn dump(course: &Course) -> String {
    let mut root = toml::Table::new();
    root.insert(
        "course".to_string(),
        toml::Value::try_from(&course.meta)
            .expect("course meta serializes (CourseMeta is plain strings/ints — total)"),
    );
    let lessons = course
        .lessons
        .iter()
        .map(|l| toml::Value::Table(lesson_table(l)))
        .collect::<Vec<_>>();
    root.insert("lesson".to_string(), toml::Value::Array(lessons));
    let exercises = course
        .exercises
        .iter()
        .map(|ex| toml::Value::Table(exercise_table(ex)))
        .collect::<Vec<_>>();
    root.insert("exercise".to_string(), toml::Value::Array(exercises));
    // Total by construction: every float in an exercise is finite (the
    // loader refuses `nan`/`inf` at parse time), and the table is plain
    // strings/arrays — `to_string_pretty` cannot fail on it.
    toml::to_string_pretty(&root).expect("course serializes (finite floats only)")
}

/// A string array as a TOML value (shared by the lesson/exercise tables).
fn string_array(values: &[String]) -> toml::Value {
    toml::Value::Array(
        values
            .iter()
            .map(|s| toml::Value::String(s.clone()))
            .collect(),
    )
}

/// A `grading` table (FORMAT.md §5) for [`dump`]: the three normalization
/// flags always, `regex` only when it deviates from the default — the same
/// omission the canonical serialization (and the content hash) makes.
fn grading_table(grading: &GradingOptions) -> toml::Value {
    let mut g = toml::Table::new();
    g.insert("normalize".into(), toml::Value::Boolean(grading.normalize));
    g.insert(
        "case_sensitive".into(),
        toml::Value::Boolean(grading.case_sensitive),
    );
    g.insert("trim".into(), toml::Value::Boolean(grading.trim));
    if !grading.regex {
        g.insert("regex".into(), toml::Value::Boolean(false));
    }
    toml::Value::Table(g)
}

/// One `[[lesson]]` table in the flat on-disk shape ([`LessonSpec`]'s
/// inverse; FORMAT.md §3).
fn lesson_table(lesson: &Lesson) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("id".to_string(), toml::Value::String(lesson.id.clone()));
    t.insert(
        "title".to_string(),
        toml::Value::String(lesson.title.clone()),
    );
    t.insert("body".to_string(), toml::Value::String(lesson.body.clone()));
    if !lesson.tags.is_empty() {
        t.insert("tags".to_string(), string_array(&lesson.tags));
    }
    t
}

/// One `[[exercise]]` table in the flat on-disk shape: `id` + `kind` +
/// the kind's payload fields + the common fields ([`ExerciseSpec`]'s
/// inverse; FORMAT.md §2, §4).
fn exercise_table(ex: &Exercise) -> toml::Table {
    let mut t = toml::Table::new();
    t.insert("id".to_string(), toml::Value::String(ex.id.clone()));

    // kind + its payload fields (FORMAT.md §4).
    match &ex.kind {
        ExerciseKind::MultipleChoice { options, answer } => {
            t.insert("kind".into(), toml::Value::String("multiple_choice".into()));
            t.insert("options".into(), string_array(options));
            t.insert("answer".into(), toml::Value::String(answer.clone()));
        }
        ExerciseKind::MultiSelect { options, answers } => {
            t.insert("kind".into(), toml::Value::String("multi_select".into()));
            t.insert("options".into(), string_array(options));
            t.insert("answers".into(), string_array(answers));
        }
        ExerciseKind::TrueFalse { answer } => {
            t.insert("kind".into(), toml::Value::String("true_false".into()));
            t.insert("answer".into(), toml::Value::Boolean(*answer));
        }
        ExerciseKind::Numeric {
            answer,
            tolerance,
            tolerance_pct,
            unit,
        } => {
            t.insert("kind".into(), toml::Value::String("numeric".into()));
            t.insert("answer".into(), toml::Value::Float(*answer));
            if let Some(tol) = tolerance {
                t.insert("tolerance".into(), toml::Value::Float(*tol));
            }
            if let Some(pct) = tolerance_pct {
                t.insert("tolerance_pct".into(), toml::Value::Float(*pct));
            }
            if let Some(u) = unit {
                t.insert("unit".into(), toml::Value::String(u.clone()));
            }
        }
        ExerciseKind::FillBlank { slots, grading } => {
            t.insert("kind".into(), toml::Value::String("fill_blank".into()));
            // Single blank: flat candidate list; multiple blanks: per-slot
            // table keyed by placeholder name (`build_fill_blank_slots`'
            // inverse — the loader accepts both forms for one slot).
            if let [slot] = slots.as_slice() {
                t.insert("answers".into(), string_array(&slot.answers));
            } else {
                let mut answers = toml::Table::new();
                for slot in slots {
                    answers.insert(slot.name.clone(), string_array(&slot.answers));
                }
                t.insert("answers".into(), toml::Value::Table(answers));
            }
            // Omitted while the table carries the format defaults
            // (`is_format_default` — the hard-coded behavior this kind had
            // before the field existed).
            if !grading.is_format_default() {
                t.insert("grading".into(), grading_table(grading));
            }
        }
        ExerciseKind::FreeText {
            answers,
            grading,
            multiline,
        } => {
            t.insert("kind".into(), toml::Value::String("free_text".into()));
            t.insert("answers".into(), string_array(answers));
            // Omitted while it carries the format default (FORMAT.md §4).
            if !*multiline {
                t.insert("multiline".into(), toml::Value::Boolean(false));
            }
            t.insert("grading".into(), grading_table(grading));
        }
        ExerciseKind::Order { items, answer } => {
            t.insert("kind".into(), toml::Value::String("order".into()));
            t.insert("items".into(), string_array(items));
            t.insert("answer".into(), string_array(answer));
        }
        ExerciseKind::Match { pairs } => {
            t.insert("kind".into(), toml::Value::String("match".into()));
            let pairs = pairs
                .iter()
                .map(|p| {
                    let mut m = toml::Table::new();
                    m.insert("left".to_string(), toml::Value::String(p.left.clone()));
                    m.insert("right".to_string(), toml::Value::String(p.right.clone()));
                    toml::Value::Table(m)
                })
                .collect();
            t.insert("pairs".into(), toml::Value::Array(pairs));
        }
        ExerciseKind::Flashcard { front, back } => {
            t.insert("kind".into(), toml::Value::String("flashcard".into()));
            t.insert("front".into(), toml::Value::String(front.clone()));
            t.insert("back".into(), toml::Value::String(back.clone()));
        }
    }

    // Common fields (FORMAT.md §2) — omitted when at their loaded defaults.
    if let Some(prompt) = &ex.prompt {
        t.insert("prompt".into(), toml::Value::String(prompt.clone()));
    }
    if let Some(explanation) = &ex.explanation {
        t.insert(
            "explanation".into(),
            toml::Value::String(explanation.clone()),
        );
    }
    if !ex.hints.is_empty() {
        t.insert("hints".into(), string_array(&ex.hints));
    }
    t.insert(
        "difficulty".into(),
        toml::Value::Integer(i64::from(ex.difficulty)),
    );
    if !ex.prerequisites.is_empty() {
        t.insert("prerequisites".into(), string_array(&ex.prerequisites));
    }
    if !ex.tags.is_empty() {
        t.insert("tags".into(), string_array(&ex.tags));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The workspace fixture directory (`courses/`).
    fn courses_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../courses")
    }

    fn fixture_courses() -> Vec<Course> {
        load_dir(&courses_dir()).expect("courses/ loads")
    }

    #[test]
    fn fixture_courses_load_as_five_subjects() {
        let courses = fixture_courses();
        let mut ids: Vec<&str> = courses.iter().map(|c| c.meta.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["english", "latex", "logic", "math", "theory"]);

        let counts: Vec<(&str, usize)> = courses
            .iter()
            .map(|c| (c.meta.id.as_str(), c.exercises.len()))
            .collect();
        // The split keeps the old demo fixture's coverage: 6 + 7 + 7 = 20.
        // `theory` is the lessons-only fixture: zero exercises; `latex` is
        // the rendering showcase (one lesson, no exercises).
        assert_eq!(
            counts,
            vec![
                ("english", 7),
                ("latex", 0),
                ("logic", 7),
                ("math", 6),
                ("theory", 0)
            ]
        );
    }

    /// The web build's refresh bug: a course file the add flow copied in
    /// under a double extension (`exam.toml.txt`) must survive the next
    /// `load_dir`, while stray non-course files in the dir stay skipped.
    #[test]
    fn load_dir_accepts_double_extension_course_files() {
        let dir = std::env::temp_dir().join(format!("learn_loader_dbl_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        crate::fs::write(
            dir.join("exam.toml.txt"),
            "[course]\nid = \"dbl\"\ntitle = \"Double\"\n",
        )
        .unwrap();
        crate::fs::write(dir.join("notes.md"), "not toml").unwrap();

        let courses = load_dir(&dir).expect("the double-extension file loads");
        assert_eq!(courses.len(), 1, "notes.md is not a course file");
        assert_eq!(courses[0].meta.id, "dbl");
        assert_eq!(courses[0].source, Some(dir.join("exam.toml.txt")));

        crate::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_dir_loads_as_no_courses() {
        // The default courses dir may not exist until the user adds one —
        // a missing directory loads as an empty list, not an error.
        let dir =
            std::env::temp_dir().join(format!("learn_loader_missing_{}", uuid::Uuid::new_v4()));
        let courses = load_dir(&dir).expect("missing dir ⇒ no courses");
        assert!(courses.is_empty());
    }

    #[test]
    fn fixture_courses_carry_lessons() {
        let courses = fixture_courses();
        // Every fixture course carries at least one lesson; the lessons-only
        // fixture carries two and no exercises.
        for course in &courses {
            assert!(
                !course.lessons.is_empty(),
                "course `{}` should carry lessons",
                course.meta.id
            );
        }
        let theory = courses.iter().find(|c| c.meta.id == "theory").unwrap();
        assert_eq!(theory.lessons.len(), 2);
        assert!(theory.exercises.is_empty(), "lessons-only edge case");
        // Lesson ids are unique within their course.
        for course in &courses {
            let mut seen: Vec<&str> = Vec::new();
            for lesson in &course.lessons {
                assert!(
                    !seen.contains(&lesson.id.as_str()),
                    "duplicate lesson id in `{}`",
                    course.meta.id
                );
                seen.push(lesson.id.as_str());
            }
        }
    }

    /// A lessons-only course file: no `[[exercise]]` tables at all — the
    /// lessons-only edge case loads, validates and dumps.
    #[test]
    fn lessons_only_course_loads_and_validates() {
        let text = r#"
            [course]
            id = "readme"
            title = "Readme"
            [[lesson]]
            id = "r1"
            title = "First"
            body = "Theory one."
            [[lesson]]
            id = "r2"
            title = "Second"
            body = "Theory two."
            tags = ["extra"]
        "#;
        let course = load_str(&PathBuf::from("readme.toml"), text).expect("loads");
        assert!(course.exercises.is_empty());
        assert_eq!(course.lessons.len(), 2);
        assert_eq!(course.lessons[0].id, "r1");
        assert_eq!(course.lessons[1].tags, vec!["extra".to_string()]);
        let report = validate_all(std::slice::from_ref(&course));
        assert!(report[0].is_clean(), "issues: {:?}", report[0].issues);
        // …and it round-trips through `dump`.
        let reloaded = load_str(&PathBuf::from("readme.toml"), &dump(&course)).unwrap();
        assert_eq!(reloaded.lessons, course.lessons);
    }

    #[test]
    fn lessons_and_exercises_may_interleave_in_the_file() {
        // TOML collects `[[lesson]]` / `[[exercise]]` into their own arrays
        // regardless of order — the file order within each kind is kept.
        let text = r#"
            [course]
            id = "mix"
            title = "Mix"
            [[exercise]]
            id = "e1"
            kind = "true_false"
            prompt = "q"
            explanation = "x"
            answer = true
            [[lesson]]
            id = "l1"
            title = "L"
            body = "b"
        "#;
        let course = load_str(&PathBuf::from("mix.toml"), text).unwrap();
        assert_eq!(course.lessons.len(), 1);
        assert_eq!(course.exercises.len(), 1);
    }

    #[test]
    fn fixture_courses_cover_every_kind() {
        let kinds: Vec<String> = fixture_courses()
            .iter()
            .flat_map(|c| c.exercises.iter())
            .map(|e| e.kind.to_string())
            .collect();
        for expected in [
            "multiple_choice",
            "multi_select",
            "true_false",
            "numeric",
            "fill_blank",
            "free_text",
            "order",
            "match",
            "flashcard",
        ] {
            assert!(
                kinds.contains(&expected.to_string()),
                "missing kind {expected}"
            );
        }
    }

    #[test]
    fn multi_slot_fill_blank_parses_slots() {
        let course = load_file(&courses_dir().join("logic.toml")).expect("logic");
        let ex = course.exercise("lg-003").unwrap();
        match &ex.kind {
            crate::model::ExerciseKind::FillBlank { slots, .. } => {
                assert_eq!(slots.len(), 2);
                assert_eq!(slots[0].name, "blank1");
                assert_eq!(slots[1].name, "blank2");
                assert!(slots[0].answers.contains(&"not Q".to_string()));
            }
            other => panic!("expected fill_blank, got {other}"),
        }
    }

    /// `free_text`'s `multiline` flag (FORMAT.md §4): the default is
    /// `true` — the shape every file written before the field existed
    /// carries — `dump` omits it while default and writes it back when
    /// not, so both shapes round-trip.
    #[test]
    fn free_text_multiline_parses_and_dump_round_trips() {
        let course_with = |extra: &str| {
            format!(
                "[course]\nid = \"t\"\ntitle = \"t\"\n\
                 [[exercise]]\nid = \"e1\"\nkind = \"free_text\"\nanswers = [\"x\"]\n{extra}\n"
            )
        };
        let multiline_of = |course: &Course| match &course.exercises[0].kind {
            ExerciseKind::FreeText { multiline, .. } => *multiline,
            other => panic!("expected free_text, got {other}"),
        };

        // No field ⇒ the format default (multi-line), and the dump omits it.
        let default = load_str(&PathBuf::from("t.toml"), &course_with("")).unwrap();
        assert!(multiline_of(&default));
        assert!(!dump(&default).contains("multiline"));

        // Explicit single-line: parsed, written back, reloaded unchanged.
        let single = load_str(&PathBuf::from("t.toml"), &course_with("multiline = false")).unwrap();
        assert!(!multiline_of(&single));
        let dumped = dump(&single);
        assert!(dumped.contains("multiline = false"));
        let reloaded = load_str(&PathBuf::from("t.toml"), &dumped).unwrap();
        assert_eq!(reloaded.exercises, single.exercises);
    }

    /// `grading.regex` (FORMAT.md §5): the default keeps the regex-first
    /// reading and the dump omits it; `regex = false` switches both text
    /// kinds to literal-only matching and round-trips through `dump`.
    #[test]
    fn grading_regex_parses_and_dump_round_trips() {
        let regex_of = |course: &Course| match &course.exercises[0].kind {
            ExerciseKind::FreeText { grading, .. } => grading.regex,
            ExerciseKind::FillBlank { grading, .. } => grading.regex,
            other => panic!("expected a text kind, got {other}"),
        };

        // No field ⇒ the format default (regex-first), and the dump omits it.
        let free_default = load_str(
            &PathBuf::from("t.toml"),
            "[course]\nid = \"t\"\ntitle = \"t\"\n\
             [[exercise]]\nid = \"e1\"\nkind = \"free_text\"\nanswers = [\"x\"]\n",
        )
        .unwrap();
        assert!(regex_of(&free_default));
        assert!(!dump(&free_default).contains("regex"));

        // `regex = false` on free_text: parsed, written back, reloaded.
        let free_literal = load_str(
            &PathBuf::from("t.toml"),
            "[course]\nid = \"t\"\ntitle = \"t\"\n\
             [[exercise]]\nid = \"e1\"\nkind = \"free_text\"\nanswers = [\"x\"]\n\
             grading = { normalize = true, case_sensitive = false, trim = true, regex = false }\n",
        )
        .unwrap();
        assert!(!regex_of(&free_literal));
        let dumped = dump(&free_literal);
        assert!(dumped.contains("regex = false"));
        let reloaded = load_str(&PathBuf::from("t.toml"), &dumped).unwrap();
        assert_eq!(reloaded.exercises, free_literal.exercises);

        // The same flag on fill_blank (which had no `grading` table before).
        let fill_literal = load_str(
            &PathBuf::from("t.toml"),
            "[course]\nid = \"t\"\ntitle = \"t\"\n\
             [[exercise]]\nid = \"e1\"\nkind = \"fill_blank\"\n\
             prompt = \"fill {{blank}}\"\nanswers = [\"x\"]\n\
             grading = { regex = false }\n",
        )
        .unwrap();
        assert!(!regex_of(&fill_literal));
        let dumped = dump(&fill_literal);
        assert!(dumped.contains("regex = false"));
        let reloaded = load_str(&PathBuf::from("t.toml"), &dumped).unwrap();
        assert_eq!(reloaded.exercises, fill_literal.exercises);

        // A default-graded fill_blank keeps its table out of the dump.
        let fill_default = load_str(
            &PathBuf::from("t.toml"),
            "[course]\nid = \"t\"\ntitle = \"t\"\n\
             [[exercise]]\nid = \"e1\"\nkind = \"fill_blank\"\n\
             prompt = \"fill {{blank}}\"\nanswers = [\"x\"]\n",
        )
        .unwrap();
        assert!(regex_of(&fill_default));
        assert!(!dump(&fill_default).contains("grading"));
    }

    #[test]
    fn content_hash_is_stable_and_content_sensitive() {
        let course = load_file(&courses_dir().join("math.toml")).expect("math");
        let ex = course.exercise("math-001").unwrap();
        assert_eq!(content_hash(ex), content_hash(ex));

        let mut edited = ex.clone();
        edited.difficulty = 5;
        assert_ne!(content_hash(ex), content_hash(&edited));
    }

    #[test]
    fn syntax_error_reports_line() {
        let err = load_str(&PathBuf::from("x.toml"), "course = 5").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("line"), "error should mention a line: {msg}");
    }

    #[test]
    fn unknown_kind_is_rejected_with_id() {
        let text = r#"
            [course]
            id = "t"
            title = "t"
            [[exercise]]
            id = "e1"
            kind = "hangman"
        "#;
        let err = load_str(&PathBuf::from("x.toml"), text).unwrap_err();
        assert!(err.to_string().contains("e1"));
        assert!(err.to_string().contains("hangman"));
    }

    /// Table-driven `into_exercise` structure errors — every `SpecError`
    /// branch the per-kind checks own, each broken field rejected with a
    /// message naming it.
    #[test]
    fn spec_errors_cover_every_structure_branch() {
        let course_with =
            |body: &str| format!("[course]\nid = \"t\"\ntitle = \"t\"\n[[exercise]]\n{body}\n");
        let cases: &[(&str, &str)] = &[
            (
                "id = \"\"\nkind = \"true_false\"\nanswer = true",
                "non-empty `id`",
            ),
            (
                "id = \"e1\"\nkind = \"true_false\"\nanswer = true\ndifficulty = 9",
                "difficulty must be 1..=5",
            ),
            (
                "id = \"e1\"\nkind = \"numeric\"\nanswer = \"x\"\ntolerance = 0.1",
                "numeric requires a numeric `answer`",
            ),
            (
                "id = \"e1\"\nkind = \"numeric\"\nanswer = 1\ntolerance = 0.1\ntolerance_pct = 5",
                "xor",
            ),
            (
                "id = \"e1\"\nkind = \"numeric\"\nanswer = 1",
                "requires `tolerance` or `tolerance_pct`",
            ),
            (
                "id = \"e1\"\nkind = \"numeric\"\nanswer = 1\ntolerance = 0",
                "must be > 0",
            ),
            (
                "id = \"e1\"\nkind = \"numeric\"\nanswer = 1\ntolerance = nan",
                "must be finite",
            ),
            (
                "id = \"e1\"\nkind = \"numeric\"\nanswer = inf\ntolerance = 0.1",
                "must be finite",
            ),
            (
                "id = \"e1\"\nkind = \"multiple_choice\"\noptions = []\nanswer = \"a\"",
                "requires non-empty `options`",
            ),
            (
                "id = \"e1\"\nkind = \"order\"\nitems = []\nanswer = [\"a\"]",
                "order requires non-empty `items`",
            ),
            (
                "id = \"e1\"\nkind = \"match\"",
                "match requires at least one `pair`",
            ),
            (
                "id = \"e1\"\nkind = \"flashcard\"\nback = \"b\"",
                "flashcard requires `front`",
            ),
            (
                "id = \"e1\"\nkind = \"free_text\"\nanswers = []",
                "non-empty `answers`",
            ),
        ];
        for (body, expected) in cases {
            let err = load_str(&PathBuf::from("x.toml"), &course_with(body))
                .err()
                .unwrap_or_else(|| panic!("expected an error for:\n{body}"));
            assert!(
                err.to_string().contains(expected),
                "body {body:?}: expected `{expected}` in `{err}`"
            );
        }
    }

    /// `dump` → `load_str` is content-lossless for every fixture: every
    /// exercise kind, single- and multi-blank `fill_blank`, match pairs,
    /// grading options, prerequisites and lessons included.
    #[test]
    fn dump_round_trips_every_fixture() {
        for name in [
            "math.toml",
            "english.toml",
            "latex.toml",
            "logic.toml",
            "theory.toml",
        ] {
            let course = load_file(&courses_dir().join(name)).expect("fixture loads");
            let reloaded = load_str(&PathBuf::from(name), &dump(&course))
                .unwrap_or_else(|e| panic!("{name}: dumped text must reload: {e}"));
            assert_eq!(reloaded.meta, course.meta, "{name}: meta");
            assert_eq!(reloaded.lessons, course.lessons, "{name}: lessons");
            assert_eq!(reloaded.exercises, course.exercises, "{name}: exercises");
        }
    }

    /// A merged course (see the `merge` module) dumps and reloads cleanly
    /// too — the GUI's merge flow depends on it.
    #[test]
    fn dump_round_trips_a_merged_course() {
        use std::collections::HashMap;

        let base = load_file(&courses_dir().join("math.toml")).unwrap();
        let mut incoming = load_file(&courses_dir().join("english.toml")).unwrap();
        incoming.meta.id = base.meta.id.clone(); // force an id collision
        let merged = crate::merge::merge(&base, &incoming, &HashMap::new());
        assert_eq!(merged.meta.id, base.meta.id);
        assert!(merged.exercises.len() > base.exercises.len());

        let reloaded = load_str(Path::new("merged.toml"), &dump(&merged)).unwrap();
        assert_eq!(reloaded.meta, merged.meta);
        assert_eq!(reloaded.exercises, merged.exercises);
        // And the result still validates as a course file.
        assert!(validate_all(&[reloaded]).into_iter().all(|r| r.is_clean()));
    }
}
