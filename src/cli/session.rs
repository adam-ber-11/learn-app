//! Interactive session driver — the line-based stdin/stdout loop over
//! [`Engine`](learn_core::engine::session::Engine) (M4).
//!
//! Rendering stays plain and testable: the line → [`UserAnswer`] parsing is
//! [`learn_core::parse`] (pure, no TTY — shared with any other front end), and
//! this module adds the TTY loop, the per-kind rendering, and the `h`/`q`
//! session commands.
//!
//! Session commands: `h` reveals the next hint (submit then passes
//! `hinted = true`), `q` quits with a summary line; EOF quits too.

use std::io::{self, BufRead, Write};

use anyhow::{Context, Result, bail};

use learn_core::config::Config;
use learn_core::engine::session::{Engine, Feedback, NextUp, PracticeGoal};
use learn_core::grading::{Grade, UserAnswer};
use learn_core::loader;
use learn_core::model::course::{Course, Exercise, ExerciseKind};
use learn_core::model::progress::format_interval;
use learn_core::parse::{parse_answer, parse_with_display};

/// One practice run's feed configuration (the CLI twin of the GUI's
/// practice options row).
#[derive(Debug, Clone, Copy)]
pub struct PracticeOptions {
    /// When the feed stops ([`PracticeGoal`]).
    pub goal: PracticeGoal,
    /// Interleave eligible new exercises after the weak-spot feed.
    pub include_new: bool,
}

/// `learn session [--course ID]... [--practice [--goal N | --clear-weak |
/// --infinite] [--no-new]]` — load courses, open the DB, play.
///
/// With no `--course`, every course in the configured directory is queued;
/// each `--course ID` narrows the queue to that course (repeatable, so one
/// session can cover several files). The run is recorded as a `sessions` row.
///
/// `Some(practice)` switches to the adaptive feed (M8): due reviews first,
/// then weak spots weakest-first, then (with `include_new`) eligible new
/// introductions.
pub fn run(
    paths: &Config,
    course_filter: &[String],
    practice: Option<PracticeOptions>,
) -> Result<()> {
    let all = loader::load_dir(&paths.courses_dir)?;
    let courses: Vec<Course> = if course_filter.is_empty() {
        all
    } else {
        let ids: Vec<String> = all.iter().map(|c| c.meta.id.clone()).collect();
        course_filter
            .iter()
            .map(|id| {
                all.iter()
                    .find(|c| &c.meta.id == id)
                    .cloned()
                    .with_context(|| {
                        format!(
                            "unknown course `{id}` (available: {})",
                            if ids.is_empty() {
                                "<none>".to_string()
                            } else {
                                ids.join(", ")
                            }
                        )
                    })
            })
            .collect::<Result<Vec<_>>>()?
    };
    if courses.is_empty() {
        bail!(
            "nothing to study — no courses found in `{}`",
            paths.courses_dir.display()
        );
    }

    let mut engine =
        Engine::new(courses, Some(&paths.db)).context("opening the session database")?;
    engine
        .apply_stored_config()
        .context("loading stored FSRS settings")?;
    engine.begin_session().context("recording the session")?;
    if let Some(opts) = practice {
        engine.start_practice(opts.goal, opts.include_new);
        println!("Adaptive practice — weak spots first, weakest recall at the top.");
    } else {
        println!("Session — answer each exercise; `h` = hint, `q` = quit.");
    }

    let summary = session_loop(
        &mut engine,
        &mut io::stdin().lock(),
        &mut io::stdout().lock(),
    )?;
    engine.end_session().context("closing the session record")?;
    println!(
        "{} attempt(s), {} correct.",
        summary.attempts, summary.correct
    );
    Ok(())
}

/// What a finished session did — returned for the summary line.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionSummary {
    /// Attempts graded this session.
    pub attempts: usize,
    /// Of those, how many the grader marked correct.
    pub correct: usize,
}

/// The interactive loop: `engine.next()` → render → read → `engine.submit()`
/// → verdict, until `q`, EOF, or the engine runs out of exercises.
///
/// Split out from [`run`] so tests can drive it with in-memory stdin/stdout.
pub fn session_loop(
    engine: &mut Engine,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<SessionSummary> {
    let mut summary = SessionSummary::default();

    loop {
        let Some(next) = engine.next().context("selecting the next exercise")? else {
            writeln!(out, "\n— session complete —")?;
            break;
        };
        render_exercise(&next, out)?;

        let Some((answer, hinted)) = read_answer(&next, stdin, out)? else {
            // User typed `q` / EOF.
            break;
        };

        let fb = engine
            .submit(&answer, hinted)
            .context("grading the answer")?;
        render_feedback(&fb, out)?;
        summary.attempts += 1;
        if fb.correct {
            summary.correct += 1;
        }
    }

    Ok(summary)
}

/// Read one line, or `None` on EOF.
fn read_line(
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    prompt: &str,
) -> io::Result<Option<String>> {
    write!(out, "{prompt}")?;
    out.flush()?;
    let mut line = String::new();
    match stdin.read_line(&mut line)? {
        0 => Ok(None), // EOF
        _ => Ok(Some(line.trim().to_string())),
    }
}

/// Render + collect the answer for one exercise.
///
/// Handles the per-exercise commands (`h` hint, `q` quit) and the flashcard
/// two-phase flow (front shown by [`render_exercise`], then Enter reveals the
/// back, then the self-grade). Returns `None` when the user quit.
fn read_answer(
    next: &NextUp,
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<(UserAnswer, bool)>> {
    let exercise = &next.exercise;
    let mut hints_used = 0usize;

    // Flashcards: reveal the back after any line (Enter), then self-grade.
    // `q` quits at *either* prompt.
    if let ExerciseKind::Flashcard { back, .. } = &exercise.kind {
        let reveal = read_line(stdin, out, "[Enter to reveal the back] ")?;
        match reveal.as_deref() {
            None => return Ok(None), // EOF
            Some("q") | Some("quit") => return Ok(None),
            _ => {}
        }
        writeln!(out, "\n{back}\n")?;
        let line = read_line(stdin, out, "grade (a)gain (h)ard (g)ood (e)asy: ")?;
        let Some(line) = line else { return Ok(None) };
        if line == "q" {
            return Ok(None);
        }
        let answer = parse_answer(&exercise.kind, &line)?;
        return Ok(Some((answer, false)));
    }

    loop {
        let Some(line) = read_line(stdin, out, "> ")? else {
            return Ok(None); // EOF
        };
        match line.as_str() {
            "q" | "quit" => return Ok(None),
            "h" | "hint" => {
                if hints_used < exercise.hints.len() {
                    writeln!(out, "hint: {}", exercise.hints[hints_used])?;
                    hints_used += 1;
                } else {
                    writeln!(out, "(no more hints)")?;
                }
                continue;
            }
            "" => continue, // blank line: re-prompt
            _ => {}
        }
        let answer = parse_with_display(next, &line)?;
        return Ok(Some((answer, hints_used > 0)));
    }
}

/// Print the exercise's prompt when it has one, with `{{slot}}` markers
/// rendered as blanks ([`Exercise::display_prompt`], FORMAT.md §4).
fn render_prompt(exercise: &Exercise, out: &mut dyn Write) -> io::Result<()> {
    if exercise.prompt.is_some() {
        writeln!(out, "{}", exercise.display_prompt())?;
    }
    Ok(())
}

/// Print the exercise: prompt (or flashcard front), numbered options/items/
/// pairs in *display* order, and the input instructions for its kind.
fn render_exercise(next: &NextUp, out: &mut dyn Write) -> io::Result<()> {
    let exercise = &next.exercise;
    let kind_tag = if next.weak {
        "weak"
    } else if next.early {
        "practice"
    } else if next.is_new {
        "new"
    } else {
        "review"
    };
    writeln!(out, "\n── {} [{kind_tag}] ──", exercise.id)?;

    match &exercise.kind {
        ExerciseKind::MultipleChoice { options, .. }
        | ExerciseKind::MultiSelect { options, .. } => {
            render_prompt(exercise, out)?;
            let owned: Vec<usize> = (0..options.len()).collect();
            let display = next.display_options.as_deref().unwrap_or(&owned);
            for (pos, &idx) in display.iter().enumerate() {
                writeln!(out, "{:>2}. {}", pos + 1, options[idx])?;
            }
            let multi = matches!(exercise.kind, ExerciseKind::MultiSelect { .. });
            let hint = if multi {
                "select every that applies (comma-separated numbers)"
            } else {
                "pick one (number)"
            };
            writeln!(out, "→ {hint}")?;
        }
        ExerciseKind::TrueFalse { .. } => {
            render_prompt(exercise, out)?;
            writeln!(out, "→ true or false (t/f)")?;
        }
        ExerciseKind::Numeric { unit, .. } => {
            render_prompt(exercise, out)?;
            match unit {
                Some(u) => writeln!(out, "→ number in {u}")?,
                None => writeln!(out, "→ number")?,
            }
        }
        ExerciseKind::FillBlank { slots, .. } => {
            render_prompt(exercise, out)?;
            if slots.len() > 1 {
                writeln!(
                    out,
                    "→ fill each blank ({} blanks, comma-separated)",
                    slots.len()
                )?;
            } else {
                writeln!(out, "→ fill the blank")?;
            }
        }
        ExerciseKind::FreeText { .. } => {
            render_prompt(exercise, out)?;
            writeln!(out, "→ your answer")?;
        }
        ExerciseKind::Order { items, .. } => {
            render_prompt(exercise, out)?;
            let owned: Vec<usize> = (0..items.len()).collect();
            let display = next.display_items.as_deref().unwrap_or(&owned);
            for (pos, &idx) in display.iter().enumerate() {
                writeln!(out, "{:>2}. {}", pos + 1, items[idx])?;
            }
            let positions: Vec<String> = (1..=items.len()).map(|n| n.to_string()).collect();
            writeln!(
                out,
                "→ the positions in your order, e.g. {}",
                positions.join(" ")
            )?;
        }
        ExerciseKind::Match { pairs } => {
            render_prompt(exercise, out)?;
            let owned: Vec<usize> = (0..pairs.len()).collect();
            let lefts = next.display_lefts.as_deref().unwrap_or(&owned);
            let rights = next.display_rights.as_deref().unwrap_or(&owned);
            writeln!(out, "rights:")?;
            for (pos, &idx) in rights.iter().enumerate() {
                writeln!(out, "{:>2}. {}", pos + 1, pairs[idx].right)?;
            }
            writeln!(out, "lefts:")?;
            for (pos, &idx) in lefts.iter().enumerate() {
                writeln!(out, "{:>2}. {}", pos + 1, pairs[idx].left)?;
            }
            writeln!(
                out,
                "→ for each left, the right's number (comma-separated, in left order)"
            )?;
        }
        ExerciseKind::Flashcard { front, .. } => {
            writeln!(out, "{front}")?;
        }
    }
    Ok(())
}

/// Print the verdict: ✓ / ✗ / ≈, explanation, next due, correct answer.
fn render_feedback(fb: &Feedback<'_>, out: &mut dyn Write) -> io::Result<()> {
    let mark = match fb.grade {
        Grade::Correct => "✓",
        Grade::NearMiss | Grade::Partial { .. } => "≈",
        Grade::Wrong => "✗",
    };
    writeln!(out, "{} (rating: {})", mark, rating_label(fb))?;
    if let Some(explanation) = fb.explanation {
        writeln!(out, "  {explanation}")?;
    }
    // The user's own answer first, then the key — the wrong-answer
    // pairing the GUI's feedback card renders too.
    if let Some(answer) = &fb.user_answer
        && (!fb.correct || fb.correct_answer.as_deref() != Some(answer.as_str()))
    {
        writeln!(out, "  your answer: {answer}")?;
    }
    if !fb.correct
        && let Some(answer) = &fb.correct_answer
    {
        writeln!(out, "  correct answer: {answer}")?;
    }
    writeln!(out, "  next review: {}", format_interval(fb.interval_days))?;
    Ok(())
}

/// Short lowercase label for a feedback rating (CLI rendering detail —
/// [`Feedback`](learn_core::engine::session::Feedback) lives in the core
/// crate, so this can't be an inherent method).
fn rating_label(fb: &Feedback<'_>) -> String {
    format!("{:?}", fb.rating).to_lowercase()
}
