//! `free_text` grading correctness against real authored exercises from a
//! C course: the VLA-declaration task (id `c-046`) and the const-pointer
//! task (id `c-049`). The originals are in Czech; the prompt/explanation
//! texts below are translated, while the `answers` / `grading` lines are
//! the authored ones.
//!
//! The exercises' TOML is parsed through the loader (FORMAT.md §1–4), and
//! candidate answers are graded through the public [`grade`] dispatcher —
//! the same entry point the engine uses.
//!
//! The exercises here pin down the FORMAT.md §5 rule that dominates this
//! kind of content: **every accepted string is tried as a regex first**, and
//! only an *invalid* regex falls back to normalized literal comparison.
//! Both examples show what that costs C-code candidates:
//!
//! - `int a[n];` is a valid regex (`[n]` is a character class matching one
//!   `n`), so it never reaches the literal path — and matches `int an;`,
//!   not `int a[n];`.
//! - `const double *const p;` is a valid regex where ` *` is a
//!   zero-or-more-**spaces** quantifier, so its language contains no `*` at
//!   all — it matches `const double const p;` (star forgotten), not the
//!   intended `const double *const p;`.
//!
//! Escaping the metacharacters in the candidate (`\[n\]`, `\*`) restores
//! the literal reading — the workaround documented in docs/INSTRUCTIONS.md.

use std::path::Path;

use learn_core::grading::{UserAnswer, grade};
use learn_core::loader;
use learn_core::model::course::{Exercise, ExerciseKind};

/// The exercise's `answers` line, from the authored course.
const C046_ANSWERS: &str = r#"["int a[n];", "int arr[n];", "int pole[n];"]"#;
/// The exercise's `grading` line, from the authored course.
const C046_GRADING: &str = "{ normalize = true, case_sensitive = false, trim = true }";

/// Load the `c-046` exercise from TOML (the authored exercise, translated
/// and wrapped in the minimal `[course]` header the format requires), with
/// the `answers` / `grading` lines overridable for variant tests.
fn c046(answers: &str, grading: &str) -> Exercise {
    let toml = format!(
        r#"
[course]
id = "c"
title = "C — free_text test"

[[exercise]]
id = "c-046"
kind = "free_text"
prompt = """
Declare a variable-length array (VLA) of n ints (assume n > 0 has already been read).
"""
answers = {answers}
grading = {grading}
explanation = """
Since C99, C supports variable-length arrays (VLAs) on the stack, whose
size is determined while the program runs.
"""
hints = ["Use the int type, an array name, and [n]."]
difficulty = 2
prerequisites = ["c-006", "c-lesson-02"]
tags = ["array", "vla"]
"#
    );
    let course = loader::load_str(Path::new("c-046.toml"), &toml).expect("course loads");
    course
        .exercises
        .into_iter()
        .next()
        .expect("exactly one exercise")
}

/// The exercise as authored.
fn c046_default() -> Exercise {
    c046(C046_ANSWERS, C046_GRADING)
}

fn texts(input: &str) -> UserAnswer {
    UserAnswer::Texts(vec![input.to_string()])
}

fn is_correct(ex: &Exercise, input: &str) -> bool {
    grade(ex, &texts(input)).is_correct()
}

#[test]
fn c046_parses_with_its_grading_options() {
    let ex = c046_default();
    assert_eq!(ex.id, "c-046");
    match &ex.kind {
        ExerciseKind::FreeText {
            answers,
            grading,
            multiline,
        } => {
            assert_eq!(
                answers,
                &[
                    "int a[n];".to_string(),
                    "int arr[n];".to_string(),
                    "int pole[n];".to_string()
                ]
            );
            assert!(grading.normalize, "normalize = true from the file");
            assert!(
                !grading.case_sensitive,
                "case_sensitive = false from the file"
            );
            assert!(grading.trim, "trim = true from the file");
            assert!(*multiline, "multiline defaults to true (FORMAT.md §4)");
        }
        other => panic!("expected free_text, got {other}"),
    }
}

/// The battery proper. With `case_sensitive = false` the input is
/// lowercased and each candidate regex gets a `(?i)` prefix
/// (grading/text.rs).
#[test]
fn c046_answer_battery() {
    let ex = c046_default();

    let correct = [
        // Regex reading of the candidates: `[n]` is a character class of one
        // `n`, so `int a[n];` compiles to the pattern matching `int an;`.
        ("int an;", "candidate 1's regex reading"),
        ("int arrn;", "candidate 2's regex reading"),
        ("int polen;", "candidate 3's regex reading"),
        // Normalization: trim.
        ("  int an;  ", "trim = true"),
        // Normalization: case folding (input lowercased, candidates `(?i)`).
        ("INT AN;", "case_sensitive = false"),
        // Normalization: whitespace-run collapsing (also newlines — the
        // default `multiline = true` input shape).
        ("int  an;", "normalize = true collapses runs"),
        ("int\nan;", "normalize = true collapses newlines"),
        // Unanchored regex semantics: a match anywhere in the input counts.
        ("int an; // VLA", "unanchored candidate regex"),
    ];
    for (input, why) in correct {
        assert!(
            is_correct(&ex, input),
            "{input:?} should be correct ({why})"
        );
    }

    let wrong = [
        // The answers the exercise *seems* to intend: every candidate is a
        // valid regex, so the literal-bracket reading never happens, and
        // `[n]` (one `n`) cannot match the literal `[n]` of the input.
        ("int a[n];", "brackets vs character class"),
        ("INT A[N];", "…even case-folded"),
        ("int arr[n];", "candidate 2, same reading"),
        ("int pole[n];", "candidate 3, same reading"),
        (
            "int a\\[n\\];",
            "escaped input has backslashes the pattern lacks",
        ),
        ("int a[n+0];", "extra expression inside the brackets"),
        ("int an", "missing semicolon"),
        ("int a;", "missing array name"),
        ("", "empty answer"),
    ];
    for (input, why) in wrong {
        assert!(!is_correct(&ex, input), "{input:?} should be wrong ({why})");
    }
}

/// The grading options come from the file, not the defaults: with
/// `case_sensitive = true` the input keeps its case and candidates lose the
/// `(?i)` prefix, so the upper-case reading of a correct answer misses.
#[test]
fn c046_case_sensitive_variant() {
    let ex = c046(
        C046_ANSWERS,
        "{ normalize = true, case_sensitive = true, trim = true }",
    );
    assert!(is_correct(&ex, "int an;"));
    assert!(!is_correct(&ex, "INT AN;"));
}

/// Escaping the candidate's brackets (`int a\[n\];` in TOML, i.e.
/// `int a\\[n\\];` in the test source) makes the regex read the brackets
/// literally — then the intended `int a[n];` answers grade correct and the
/// bracket-less `int an;` does not.
#[test]
fn escaped_bracket_candidates_flip_the_reading() {
    let ex = c046(
        r#"["int a\\[n\\];", "int arr\\[n\\];", "int pole\\[n\\];"]"#,
        C046_GRADING,
    );
    assert!(is_correct(&ex, "int a[n];"), "intended answer now correct");
    assert!(is_correct(&ex, "int arr[n];"));
    assert!(is_correct(&ex, "int pole[n];"));
    assert!(
        !is_correct(&ex, "int an;"),
        "bracket-less reading no longer matches"
    );
}

/// Contrast case for the fallback rule: `int a[n;` (unclosed class) is an
/// *invalid* regex, so it falls back to normalized literal comparison — and
/// then the bracketed input matches.
#[test]
fn invalid_regex_candidate_falls_back_to_literal() {
    let ex = c046(r#"["int a[n;"]"#, C046_GRADING);
    assert!(is_correct(&ex, "int a[n;"), "literal comparison");
    assert!(
        !is_correct(&ex, "int a[n];"),
        "semicolon not in the literal"
    );
    assert!(!is_correct(&ex, "int an;"), "no regex reading here");
}

/// The escape hatch: `grading.regex = false` disables regex matching
/// entirely — candidates compare as normalized literals, so the intended
/// bracketed answers are correct *without* escaping, and the regex-only
/// readings (`int an;`) stop matching. Normalization still applies.
#[test]
fn regex_disabled_makes_candidates_literal() {
    let ex = c046(
        C046_ANSWERS,
        "{ normalize = true, case_sensitive = false, trim = true, regex = false }",
    );
    assert!(is_correct(&ex, "int a[n];"), "literal comparison");
    assert!(is_correct(&ex, "int arr[n];"));
    assert!(
        is_correct(&ex, "  INT A[N];  "),
        "trim + case folding remain"
    );
    assert!(
        !is_correct(&ex, "int an;"),
        "the character-class reading is gone"
    );
    assert!(
        !is_correct(&ex, "int a[n]; // VLA"),
        "literal equality, not an unanchored match"
    );
}

// ---------------------------------------------------------------------------
// c-049 — const-pointer declaration: the `*` quantifier trap
// ---------------------------------------------------------------------------

/// The exercise's `answers` line, from the authored course.
const C049_ANSWERS: &str = r#"["const double *const p;", "double const *const p;"]"#;
/// The exercise's `grading` line, from the authored course.
const C049_GRADING: &str = "{ normalize = true, case_sensitive = false, trim = true }";

/// Load the `c-049` exercise from TOML (the authored exercise, translated
/// and wrapped in the minimal `[course]` header the format requires), with
/// the `answers` / `grading` lines overridable for variant tests.
fn c049(answers: &str, grading: &str) -> Exercise {
    let toml = format!(
        r#"
[course]
id = "c"
title = "C — free_text test"

[[exercise]]
id = "c-049"
kind = "free_text"
prompt = """
Write a constant pointer to a constant value of type double (name it p).
"""
answers = {answers}
grading = {grading}
explanation = """
Both parts carry const: neither the pointed-to value nor the address
stored in p may be changed through p.
"""
hints = ["Put const before double and after the *."]
difficulty = 4
prerequisites = ["c-010"]
tags = ["pointers", "const"]
"#
    );
    let course = loader::load_str(Path::new("c-049.toml"), &toml).expect("course loads");
    course
        .exercises
        .into_iter()
        .next()
        .expect("exactly one exercise")
}

/// The exercise as authored.
fn c049_default() -> Exercise {
    c049(C049_ANSWERS, C049_GRADING)
}

#[test]
fn c049_parses_with_its_grading_options() {
    let ex = c049_default();
    assert_eq!(ex.id, "c-049");
    match &ex.kind {
        ExerciseKind::FreeText {
            answers,
            grading,
            multiline,
        } => {
            assert_eq!(
                answers,
                &[
                    "const double *const p;".to_string(),
                    "double const *const p;".to_string()
                ]
            );
            assert!(grading.normalize);
            assert!(!grading.case_sensitive);
            assert!(grading.trim);
            assert!(*multiline);
        }
        other => panic!("expected free_text, got {other}"),
    }
}

/// The battery proper. Each candidate is a valid regex whose ` *` is a
/// zero-or-more-**spaces** quantifier, so the pattern language contains no
/// literal `*`: the intended starred answers miss, while star-less readings
/// of the declaration match.
#[test]
fn c049_answer_battery() {
    let ex = c049_default();

    let correct = [
        // Candidate 1 read as regex: "const double" + zero-or-more spaces +
        // "const p;" — the star is gone, so these match.
        (
            "const double const p;",
            "candidate 1's regex reading, one space",
        ),
        (
            "const doubleconst p;",
            "candidate 1's regex reading, zero spaces",
        ),
        ("double const const p;", "candidate 2's regex reading"),
        (
            "double constconst p;",
            "candidate 2's regex reading, zero spaces",
        ),
        // Normalization: trim / case folding / whitespace collapsing.
        ("  const double const p;  ", "trim = true"),
        ("CONST DOUBLE CONST P;", "case_sensitive = false"),
        (
            "const  double  const  p;",
            "normalize = true collapses runs",
        ),
    ];
    for (input, why) in correct {
        assert!(
            is_correct(&ex, input),
            "{input:?} should be correct ({why})"
        );
    }

    let wrong = [
        // The answers the exercise *seems* to intend: no candidate pattern
        // contains a literal `*`, so every starred input misses.
        (
            "const double *const p;",
            "intended answer — star has no pattern",
        ),
        (
            "double const *const p;",
            "other intended answer, same story",
        ),
        ("const double * const p;", "spaced star"),
        ("const double* const p;", "star glued left, spaced right"),
        ("const double *p;", "second const missing"),
        ("const double const p", "semicolon missing"),
        ("", "empty answer"),
    ];
    for (input, why) in wrong {
        assert!(!is_correct(&ex, input), "{input:?} should be wrong ({why})");
    }
}

/// Escaping the stars (`const double \*const p;` in TOML, i.e.
/// `const double \\*const p;` in the test source) restores the literal
/// reading — then the intended starred answers grade correct and the
/// star-less readings do not.
#[test]
fn escaped_star_candidates_flip_the_reading() {
    let ex = c049(
        r#"["const double \\*const p;", "double const \\*const p;"]"#,
        C049_GRADING,
    );
    assert!(
        is_correct(&ex, "const double *const p;"),
        "intended answer now correct"
    );
    assert!(is_correct(&ex, "double const *const p;"));
    assert!(
        !is_correct(&ex, "const double const p;"),
        "star-less reading no longer matches"
    );
}

/// A more forgiving authoring: `\s*` around an escaped `\*` accepts every
/// conventional spacing of the star (`double *const`, `double* const`,
/// `double*const`) while still requiring the star itself.
#[test]
fn flexible_whitespace_star_variant() {
    let ex = c049(r#"["const double\\s*\\*\\s*const\\s+p;"]"#, C049_GRADING);
    assert!(is_correct(&ex, "const double *const p;"));
    assert!(is_correct(&ex, "const double* const p;"));
    assert!(is_correct(&ex, "const double*const p;"));
    assert!(
        !is_correct(&ex, "const double const p;"),
        "the star is still required"
    );
}
