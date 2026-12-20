//! `learn validate` — lint course files (FORMAT.md §6).
//!
//! `is_default` marks the configured courses dir (no explicit path): it may
//! be absent until the user adds a course, so it validates as empty instead
//! of erroring. An explicit path that does not exist is an error.

use std::path::Path;

use learn_core::loader::{self, Level};

/// `learn validate [PATH]` — lint one file or a whole directory; exits
/// non-zero when any course carries an error-level issue.
pub fn run(target: &Path, is_default: bool) -> anyhow::Result<()> {
    let missing = !target.exists();
    if missing && !is_default {
        anyhow::bail!("no such course file or directory: `{}`", target.display());
    }
    let courses = if target.is_dir() || missing {
        loader::load_dir(target)?
    } else {
        vec![loader::load_file(target)?]
    };

    if courses.is_empty() {
        println!(
            "no course files in `{}` yet — add a *.toml course there.",
            target.display()
        );
        return Ok(());
    }

    let reports = loader::validate_all(&courses);
    let mut errors = 0usize;
    let mut warnings = 0usize;

    for report in &reports {
        let course = courses.iter().find(|c| c.meta.id == report.course_id);
        let title = course.map(|c| c.meta.title.as_str()).unwrap_or("?");
        let count = course.map(|c| c.exercises.len()).unwrap_or(0);
        let lessons = course.map(|c| c.lessons.len()).unwrap_or(0);
        let content = if lessons > 0 {
            format!("{count} exercises · {lessons} lessons")
        } else {
            format!("{count} exercises")
        };
        println!("{} — {title} ({content})", report.course_id);
        for issue in &report.issues {
            let mark = match issue.level {
                Level::Error => "error  ",
                Level::Warning => "warning",
            };
            let where_ = issue
                .exercise_id
                .as_deref()
                .map(|id| format!(" [{id}]"))
                .unwrap_or_default();
            println!("  {mark}{where_:<16} {}", issue.message);
        }
        errors += report.errors().count();
        warnings += report.warnings().count();
    }

    println!(
        "\n{} course(s), {errors} error(s), {warnings} warning(s)",
        reports.len()
    );
    if errors > 0 {
        std::process::exit(1);
    }
    Ok(())
}
