//! Course content model: `Course`, `Lesson`, `Exercise`, `ExerciseKind`.
//!
//! Two representations exist:
//! - [`ExerciseSpec`] / [`LessonSpec`] — flat mirrors of the `[[exercise]]` /
//!   `[[lesson]]` TOML tables. Deserialization never fails on *shape*; the
//!   per-kind payload checks happen in [`ExerciseSpec::into_exercise`] and
//!   [`LessonSpec::into_lesson`], which produce typed [`Exercise`] /
//!   [`Lesson`] values (or descriptive errors).
//! - [`Exercise`] / [`Lesson`] — validated content. Used everywhere
//!   downstream (graders, engine, storage hashing).
//!
//! A course's content is **lessons + exercises**: lessons are reading
//! material (Markdown bodies, read/unread tracking — FORMAT.md §3),
//! exercises are graded items. Either list may be empty: a course may be
//! exercises-only, lessons-only, or both.
//!
//! Format spec: `docs/FORMAT.md`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The `[course]` header table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CourseMeta {
    pub id: String,
    pub title: String,
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_version() -> u32 {
    1
}

fn default_difficulty() -> u8 {
    3
}

/// A loaded course: metadata + its lessons and exercises, each in file
/// order.
///
/// Lessons come first in the on-disk file (reading order); both lists may be
/// empty or full — a lessons-only course is valid (FORMAT.md §3).
#[derive(Debug, Clone)]
pub struct Course {
    pub meta: CourseMeta,
    /// Theory/reading material, in file order (FORMAT.md §3).
    pub lessons: Vec<Lesson>,
    pub exercises: Vec<Exercise>,
    /// Path the course was loaded from, for error messages.
    pub source: Option<std::path::PathBuf>,
}

impl Course {
    /// Look up an exercise by id.
    pub fn exercise(&self, id: &str) -> Option<&Exercise> {
        self.exercises.iter().find(|e| e.id == id)
    }

    /// Look up a lesson by id.
    pub fn lesson(&self, id: &str) -> Option<&Lesson> {
        self.lessons.iter().find(|l| l.id == id)
    }
}

/// One `[[lesson]]` table — a piece of theory/reading material (FORMAT.md
/// §3). Lessons are never graded: the app tracks read/unread state per
/// lesson (`lesson_state`), and an exercise's `prerequisites` *may* list a
/// lesson id, gating the exercise's introduction on the lesson being read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Lesson {
    pub id: String,
    pub title: String,
    /// Markdown body — fenced code blocks and `$…$` / `$$…$$` LaTeX are
    /// stored verbatim and rendered by the UI layer (like prompts).
    pub body: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Raw shape of one `[[lesson]]` table (FORMAT.md §3): `id` + `title` +
/// `body` required, `tags` optional.
#[derive(Debug, Deserialize)]
pub struct LessonSpec {
    pub id: String,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl LessonSpec {
    /// Validate the shape and build the typed [`Lesson`].
    ///
    /// Relational checks (id uniqueness, the exercise-id namespace, the
    /// empty-body warning) live in `loader::validate`.
    pub fn into_lesson(self) -> Result<Lesson, SpecError> {
        if self.id.trim().is_empty() {
            return Err(SpecError {
                id: self.id,
                message: "lesson requires a non-empty `id`".into(),
            });
        }
        if self.title.trim().is_empty() {
            return Err(SpecError {
                id: self.id,
                message: "lesson requires a non-empty `title`".into(),
            });
        }
        Ok(Lesson {
            id: self.id,
            title: self.title,
            body: self.body,
            tags: self.tags,
        })
    }
}

/// Raw shape of one `[[exercise]]` table (FORMAT.md §2, §4).
///
/// All kind-specific fields are optional here; `ExerciseSpec::into_exercise`
/// enforces which ones a given `kind` requires.
#[derive(Debug, Deserialize)]
pub struct ExerciseSpec {
    pub id: String,
    pub kind: String,

    // common fields
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub explanation: Option<String>,
    #[serde(default)]
    pub hints: Vec<String>,
    #[serde(default = "default_difficulty")]
    pub difficulty: u8,
    #[serde(default)]
    pub prerequisites: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,

    // choice kinds
    #[serde(default)]
    pub options: Vec<String>,
    /// `answer` is polymorphic: string (choice), bool (true/false),
    /// or float (numeric).
    #[serde(default)]
    pub answer: Option<AnswerField>,
    /// `answers` is polymorphic: list (multi_select / free_text / single
    /// fill_blank) or slot-keyed table (multi-blank fill_blank).
    #[serde(default)]
    pub answers: Option<AnswersField>,

    // numeric
    #[serde(default)]
    pub tolerance: Option<f64>,
    #[serde(default)]
    pub tolerance_pct: Option<f64>,
    #[serde(default)]
    pub unit: Option<String>,

    // text
    #[serde(default)]
    pub grading: Option<GradingOptions>,

    // free_text
    /// `free_text` answer input shape (FORMAT.md §4): `true` (the default)
    /// renders a multi-line field — plain Enter types newlines, the UI
    /// submits on Ctrl/Cmd+Enter; `false` renders a single-line field
    /// whose Enter submits directly. Only read for `free_text`; ignored
    /// on other kinds (the flat-spec convention).
    #[serde(default = "default_yes")]
    pub multiline: bool,

    // order
    #[serde(default)]
    pub items: Vec<String>,

    // match
    #[serde(default)]
    pub pairs: Vec<MatchPair>,

    // flashcard
    #[serde(default)]
    pub front: Option<String>,
    #[serde(default)]
    pub back: Option<String>,
}

/// Polymorphic `answer` field.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum AnswerField {
    Str(String),
    Bool(bool),
    Num(f64),
    /// Used by `order`, whose `answer` is the correct permutation.
    Arr(Vec<String>),
}

/// Polymorphic `answers` field (list of candidates vs. per-slot table).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum AnswersField {
    List(Vec<String>),
    Slots(BTreeMap<String, Vec<String>>),
}

/// One left/right correspondence (FORMAT.md §4, `match`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchPair {
    pub left: String,
    pub right: String,
}

/// Text-normalization options for `free_text` / `fill_blank` grading
/// (FORMAT.md §5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GradingOptions {
    /// Collapse internal whitespace runs to a single space.
    #[serde(default = "default_yes")]
    pub normalize: bool,
    /// Case-sensitive comparison.
    #[serde(default)]
    pub case_sensitive: bool,
    /// Trim leading/trailing whitespace.
    #[serde(default = "default_yes")]
    pub trim: bool,
    /// Try each candidate as a regex first (FORMAT.md §5). `false`
    /// disables regex matching entirely — candidates are compared as
    /// normalized literals only. Omitted from the canonical serialization
    /// while it carries the default, so course files written before the
    /// field existed hash exactly as before.
    #[serde(default = "default_yes", skip_serializing_if = "regex_is_default")]
    pub regex: bool,
}

impl GradingOptions {
    /// True when every field carries its format default — the hard-coded
    /// behavior `fill_blank` had before it accepted a `grading` table.
    /// Omitted from the canonical serialization and `dump` output then,
    /// so pre-`grading` content hashes stay byte-identical.
    pub fn is_format_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for GradingOptions {
    fn default() -> Self {
        Self {
            normalize: true,
            case_sensitive: false,
            trim: true,
            regex: true,
        }
    }
}

fn default_yes() -> bool {
    true
}

/// `skip_serializing_if` predicate for [`GradingOptions::regex`]: the
/// field stays out of the canonical serialization (and therefore the
/// content hash) while it carries the format default.
fn regex_is_default(regex: &bool) -> bool {
    *regex
}

/// `skip_serializing_if` predicate for [`ExerciseKind::FreeText`]'s
/// `multiline`: the field stays out of the canonical serialization (and
/// therefore the content hash) while it carries the format default, so
/// course files written before the field existed hash exactly as before.
fn multiline_is_default(multiline: &bool) -> bool {
    *multiline
}

/// `skip_serializing_if` predicate for [`ExerciseKind::FillBlank`]'s
/// `grading`: the table stays out of the canonical serialization (and
/// therefore the content hash) while it carries the format defaults.
fn grading_is_format_default(grading: &GradingOptions) -> bool {
    grading.is_format_default()
}

/// One slot of a `fill_blank` exercise: its placeholder name in the prompt
/// and the accepted answers for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FillBlankSlot {
    /// Placeholder name as it appears in the prompt (`blank`, `blank1`, …).
    pub name: String,
    /// Accepted answers; regex first, then literal (FORMAT.md §5) unless
    /// the exercise's `grading.regex = false` compares literals only.
    pub answers: Vec<String>,
}

/// Typed exercise content. Produced by `ExerciseSpec::into_exercise`.
///
/// `PartialEq` only (no `Eq`): `ExerciseKind::Numeric` carries `f64`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Exercise {
    pub id: String,
    pub kind: ExerciseKind,
    /// None for `flashcard` (which uses front/back instead).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
    pub hints: Vec<String>,
    /// 1 (easy) .. 5 (hard); author-declared difficulty (content-hash input;
    /// FSRS derives per-item difficulty from the review history itself).
    pub difficulty: u8,
    /// Intra-course exercise ids gating introduction (FORMAT.md §2).
    pub prerequisites: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

impl Exercise {
    /// The visual stand-in for `{{slot}}` template markers at display time.
    pub const BLANK_DISPLAY: &'static str = "___";

    /// The prompt as the UIs should *show* it (FORMAT.md §4): every
    /// `{{slot}}` marker of a `fill_blank` exercise becomes
    /// [`Exercise::BLANK_DISPLAY`](Self::BLANK_DISPLAY), so the sentence
    /// reads like a worksheet ("The opposite of *hot* is ___.") instead of
    /// leaking the template. Every other kind's prompt passes through
    /// verbatim; `None`-prompted exercises yield an empty string.
    pub fn display_prompt(&self) -> Cow<'_, str> {
        let Some(prompt) = &self.prompt else {
            return Cow::Borrowed("");
        };
        let ExerciseKind::FillBlank { .. } = &self.kind else {
            return Cow::Borrowed(prompt);
        };
        // Same scan as `build_fill_blank_slots`: `{{name}}` runs in order.
        let mut out = String::with_capacity(prompt.len());
        let mut rest = prompt.as_str();
        while let Some(start) = rest.find("{{") {
            let Some(end) = rest[start + 2..].find("}}") else {
                break; // Unclosed marker: leave the remainder verbatim.
            };
            out.push_str(&rest[..start]);
            out.push_str(Self::BLANK_DISPLAY);
            rest = &rest[start + 2 + end + 2..];
        }
        out.push_str(rest);
        Cow::Owned(out)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExerciseKind {
    MultipleChoice {
        options: Vec<String>,
        answer: String,
    },
    MultiSelect {
        options: Vec<String>,
        answers: Vec<String>,
    },
    TrueFalse {
        answer: bool,
    },
    Numeric {
        answer: f64,
        /// Absolute tolerance; exclusive with `tolerance_pct`.
        tolerance: Option<f64>,
        /// Relative tolerance in percent.
        tolerance_pct: Option<f64>,
        unit: Option<String>,
    },
    FillBlank {
        /// Slots in the order their placeholders appear in the prompt.
        slots: Vec<FillBlankSlot>,
        /// Text-matching options (FORMAT.md §5): regex-first by default,
        /// `regex = false` comparing literals only. Omitted from the
        /// canonical serialization while it carries the format default,
        /// so pre-`grading` fill_blank content hashes the same.
        #[serde(skip_serializing_if = "grading_is_format_default")]
        grading: GradingOptions,
    },
    FreeText {
        answers: Vec<String>,
        grading: GradingOptions,
        /// Answer input shape (FORMAT.md §4): `true` (the default, and every
        /// file written before the field existed) — a multi-line field whose
        /// plain Enter types newlines; `false` — a single-line field whose
        /// Enter submits. Omitted from the canonical serialization while it
        /// carries the default, so pre-`multiline` content hashes the same.
        #[serde(skip_serializing_if = "multiline_is_default")]
        multiline: bool,
    },
    Order {
        /// Canonical (correct) order.
        items: Vec<String>,
        /// Correct order; must be a permutation of `items`.
        answer: Vec<String>,
    },
    Match {
        pairs: Vec<MatchPair>,
    },
    Flashcard {
        front: String,
        back: String,
    },
}

/// Error converting a raw spec into a typed [`Exercise`].
#[derive(Debug, thiserror::Error)]
#[error("exercise `{id}`: {message}")]
pub struct SpecError {
    pub id: String,
    pub message: String,
}

impl ExerciseSpec {
    fn err(&self, msg: impl Into<String>) -> SpecError {
        SpecError {
            id: self.id.clone(),
            message: msg.into(),
        }
    }

    /// Validate payload shape and build the typed exercise.
    ///
    /// Relational checks (prerequisites, cross-exercise uniqueness) live in
    /// `loader::validate`; this method covers per-exercise structure only.
    pub fn into_exercise(self) -> Result<Exercise, SpecError> {
        if self.id.trim().is_empty() {
            return Err(self.err("exercise requires a non-empty `id`"));
        }
        if !(1..=5).contains(&self.difficulty) {
            return Err(self.err(format!("difficulty must be 1..=5, got {}", self.difficulty)));
        }

        let kind = match self.kind.as_str() {
            "multiple_choice" => {
                let options = self.require_options()?;
                let answer = match self.answer {
                    Some(AnswerField::Str(s)) => s,
                    _ => return Err(self.err("multiple_choice requires a string `answer`")),
                };
                ExerciseKind::MultipleChoice { options, answer }
            }
            "multi_select" => {
                let options = self.require_options()?;
                let answers = match self.answers {
                    Some(AnswersField::List(v)) if !v.is_empty() => v,
                    _ => return Err(self.err("multi_select requires a non-empty `answers` list")),
                };
                ExerciseKind::MultiSelect { options, answers }
            }
            "true_false" => {
                let answer = match self.answer {
                    Some(AnswerField::Bool(b)) => b,
                    _ => return Err(self.err("true_false requires a boolean `answer`")),
                };
                ExerciseKind::TrueFalse { answer }
            }
            "numeric" => {
                let answer = match self.answer {
                    Some(AnswerField::Num(n)) => n,
                    _ => return Err(self.err("numeric requires a numeric `answer`")),
                };
                // TOML accepts `nan` / `inf` float literals — they would
                // serialize back to nothing the loader can re-read (and
                // `dump`'s writer rejects them), so refuse them here.
                if !answer.is_finite() {
                    return Err(self.err(format!("numeric `answer` must be finite, got {answer}")));
                }
                let (tolerance, tolerance_pct) = match (self.tolerance, self.tolerance_pct) {
                    (Some(_), Some(_)) => {
                        return Err(
                            self.err("numeric takes `tolerance` xor `tolerance_pct`, not both")
                        );
                    }
                    (None, None) => {
                        return Err(self.err("numeric requires `tolerance` or `tolerance_pct`"));
                    }
                    t => t,
                };
                if let Some(t) = tolerance.filter(|t| !t.is_finite()) {
                    return Err(self.err(format!("`tolerance` must be finite, got {t}")));
                }
                if let Some(p) = tolerance_pct.filter(|p| !p.is_finite()) {
                    return Err(self.err(format!("`tolerance_pct` must be finite, got {p}")));
                }
                if let Some(t) = tolerance.filter(|t| *t <= 0.0) {
                    return Err(self.err(format!("`tolerance` must be > 0, got {t}")));
                }
                if let Some(p) = tolerance_pct.filter(|p| *p <= 0.0) {
                    return Err(self.err(format!("`tolerance_pct` must be > 0, got {p}")));
                }
                ExerciseKind::Numeric {
                    answer,
                    tolerance,
                    tolerance_pct,
                    unit: self.unit,
                }
            }
            "fill_blank" => {
                let slots = self.build_fill_blank_slots()?;
                ExerciseKind::FillBlank {
                    slots,
                    grading: self.grading.clone().unwrap_or_default(),
                }
            }
            "free_text" => {
                let answers = match self.answers {
                    Some(AnswersField::List(v)) if !v.is_empty() => v,
                    _ => return Err(self.err("free_text requires a non-empty `answers` list")),
                };
                ExerciseKind::FreeText {
                    answers,
                    grading: self.grading.unwrap_or_default(),
                    multiline: self.multiline,
                }
            }
            "order" => {
                let items = self.items.clone();
                if items.is_empty() {
                    return Err(self.err("order requires non-empty `items`"));
                }
                let answer = match self.answer {
                    Some(AnswerField::Arr(v)) if !v.is_empty() => v,
                    _ => {
                        return Err(
                            self.err("order requires `answer` as a non-empty list of strings")
                        );
                    }
                };
                ExerciseKind::Order { items, answer }
            }
            "match" => {
                if self.pairs.is_empty() {
                    return Err(self.err("match requires at least one `pair`"));
                }
                ExerciseKind::Match { pairs: self.pairs }
            }
            "flashcard" => {
                let front = self
                    .front
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| self.err("flashcard requires `front`"))?;
                let back = self
                    .back
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| self.err("flashcard requires `back`"))?;
                ExerciseKind::Flashcard { front, back }
            }
            other => {
                return Err(self.err(format!(
                    "unknown exercise kind `{other}` (see docs/FORMAT.md §4)"
                )));
            }
        };

        Ok(Exercise {
            id: self.id,
            kind,
            prompt: self.prompt,
            explanation: self.explanation,
            hints: self.hints,
            difficulty: self.difficulty,
            prerequisites: self.prerequisites,
            tags: self.tags,
        })
    }

    fn require_options(&self) -> Result<Vec<String>, SpecError> {
        if self.options.is_empty() {
            return Err(self.err("requires non-empty `options`"));
        }
        Ok(self.options.clone())
    }

    /// Scan the prompt for `{{blank}}` / `{{blankN}}` placeholders and bind
    /// them to accepted answers (FORMAT.md §4, fill_blank).
    ///
    /// - Single blank: `answers` is a flat list of candidates.
    /// - Multiple blanks: `answers` is a table keyed by placeholder name.
    /// - A placeholder repeated in the prompt shares one candidate list.
    fn build_fill_blank_slots(&self) -> Result<Vec<FillBlankSlot>, SpecError> {
        let prompt = self
            .prompt
            .as_deref()
            .ok_or_else(|| self.err("fill_blank requires `prompt` with {{blank}} slots"))?;

        // Placeholder names, deduplicated, in order of first appearance.
        let mut seen: Vec<String> = Vec::new();
        let mut rest = prompt;
        while let Some(start) = rest.find("{{") {
            let after = &rest[start + 2..];
            let Some(end) = after.find("}}") else {
                break;
            };
            let name = after[..end].trim().to_string();
            if !name.is_empty() && !seen.contains(&name) {
                seen.push(name);
            }
            rest = &after[end + 2..];
        }

        if seen.is_empty() {
            return Err(self.err("fill_blank prompt has no {{blank}} placeholder"));
        }

        let mut slots = Vec::with_capacity(seen.len());
        for name in seen.iter() {
            let answers = match &self.answers {
                Some(AnswersField::List(v)) if seen.len() == 1 && !v.is_empty() => v.clone(),
                Some(AnswersField::List(_)) => {
                    return Err(self.err(format!(
                        "prompt has {} blanks but `answers` is a flat list; \
                         use a per-slot table keyed by blank name",
                        seen.len()
                    )));
                }
                Some(AnswersField::Slots(map)) => match map.get(name).filter(|v| !v.is_empty()) {
                    Some(v) => v.clone(),
                    None => {
                        return Err(self.err(format!(
                            "`answers` table has no non-empty entry for slot `{name}`"
                        )));
                    }
                },
                None => return Err(self.err("fill_blank requires `answers`")),
            };
            slots.push(FillBlankSlot {
                name: name.clone(),
                answers,
            });
        }

        Ok(slots)
    }
}

impl fmt::Display for ExerciseKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            ExerciseKind::MultipleChoice { .. } => "multiple_choice",
            ExerciseKind::MultiSelect { .. } => "multi_select",
            ExerciseKind::TrueFalse { .. } => "true_false",
            ExerciseKind::Numeric { .. } => "numeric",
            ExerciseKind::FillBlank { .. } => "fill_blank",
            ExerciseKind::FreeText { .. } => "free_text",
            ExerciseKind::Order { .. } => "order",
            ExerciseKind::Match { .. } => "match",
            ExerciseKind::Flashcard { .. } => "flashcard",
        };
        f.write_str(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(kind: ExerciseKind, prompt: Option<&str>) -> Exercise {
        Exercise {
            id: "e".into(),
            kind,
            prompt: prompt.map(str::to_owned),
            explanation: None,
            hints: vec![],
            difficulty: 1,
            prerequisites: vec![],
            tags: vec![],
        }
    }

    #[test]
    fn display_prompt_blanks_fill_blank_markers() {
        let fb = ExerciseKind::FillBlank {
            slots: vec![FillBlankSlot {
                name: "blank".into(),
                answers: vec!["cold".into()],
            }],
            grading: GradingOptions::default(),
        };
        let e = ex(fb, Some("The opposite of *hot* is {{blank}}.\n"));
        assert_eq!(e.display_prompt(), "The opposite of *hot* is ___.\n");
    }

    #[test]
    fn display_prompt_covers_multi_blank_and_other_kinds() {
        let multi = ExerciseKind::FillBlank {
            slots: vec![
                FillBlankSlot {
                    name: "blank1".into(),
                    answers: vec!["a".into()],
                },
                FillBlankSlot {
                    name: "blank2".into(),
                    answers: vec!["b".into()],
                },
            ],
            grading: GradingOptions::default(),
        };
        let e = ex(multi, Some("if {{blank1}} then {{blank2}}."));
        assert_eq!(e.display_prompt(), "if ___ then ___.");

        // Other kinds pass through verbatim — `{{…}}` outside fill_blank
        // prompts is author text, not a slot.
        let other = ex(
            ExerciseKind::TrueFalse { answer: true },
            Some("literal {{blank}} stays"),
        );
        assert_eq!(other.display_prompt(), "literal {{blank}} stays");

        // No prompt (flashcard) ⇒ empty.
        let none = ex(
            ExerciseKind::Flashcard {
                front: "f".into(),
                back: "b".into(),
            },
            None,
        );
        assert_eq!(none.display_prompt(), "");
    }
}
