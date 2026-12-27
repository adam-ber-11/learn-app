//! `learn backup` / `learn import` — the CLI side of the Settings → Data
//! flows: the same three shapes the GUI writes/reads, dispatched by file
//! extension.
//!
//! | Shape | `backup` writes | `import` reads |
//! |---|---|---|
//! | `.db`  | standalone SQLite copy (online backup API) | replaces the database |
//! | `.json`| the progress snapshot (`learn export`)    | merges schedule rows |
//! | `.zip` | database + course files + manifest        | restores both       |
//!
//! `backup` without `--out` writes `backup-<timestamp>.zip` next to the
//! database — the full bundle, the shape that travels.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use chrono::Utc;

use learn_core::config::Config;
use learn_core::storage::{
    backup::{restore_bundle, restore_database, write_bundle, write_database_copy},
    export::write_json,
    import::{import_snapshot, read_json},
    open,
};

/// `learn backup [--out PATH]` — write a backup file; the extension picks
/// the shape (`.db` copy, `.json` snapshot, anything else a full bundle).
pub fn run_backup(paths: &Config, out: Option<PathBuf>) -> Result<()> {
    let dest = match out {
        Some(path) => path,
        None => {
            let stamp = Utc::now().format("%Y%m%d-%H%M%S");
            paths.db.with_file_name(format!("backup-{stamp}.zip"))
        }
    };

    let summary = match extension_of(&dest).as_deref() {
        Some("db") => {
            write_database_copy(&paths.db, &dest)?;
            "database copy".to_string()
        }
        Some("json") => {
            let gathered = crate::cli::stats::gather_paths(paths)?;
            let attempts: usize = gathered.snapshot.stats.iter().map(|s| s.attempts).sum();
            write_json(&gathered.snapshot, &dest)?;
            format!(
                "snapshot — {} course(s), {attempts} attempt(s)",
                gathered.snapshot.courses.len()
            )
        }
        // No extension (or anything else) ⇒ the full bundle.
        _ => {
            let report = write_bundle(&dest, &paths.db, &paths.courses_dir, Utc::now())?;
            format!(
                "full bundle — database + {} course file(s)",
                report.courses.len()
            )
        }
    };
    println!("wrote {summary} to `{}`", dest.display());
    Ok(())
}

/// `learn import <FILE>` — merge a JSON snapshot, or restore a `.db` copy /
/// `.zip` bundle over the current database (the GUI's Import dispatch).
pub fn run_import(paths: &Config, path: &Path) -> Result<()> {
    match extension_of(path).as_deref() {
        Some("json") => {
            let conn = open(&paths.db)?;
            let snapshot = read_json(path)?;
            let report = import_snapshot(&conn, &snapshot)?;
            let excluded = if report.excluded > 0 {
                format!(", {} exclusion(s)", report.excluded)
            } else {
                String::new()
            };
            println!(
                "merged `{}` — {} course(s), {} schedule row(s), {} lesson read(s){excluded}.",
                path.display(),
                report.courses,
                report.srs,
                report.lessons
            );
            Ok(())
        }
        Some("db") => {
            restore_database(path, &paths.db)?;
            println!("restored `{}` over the database.", path.display());
            Ok(())
        }
        Some("zip") => {
            let report = restore_bundle(path, &paths.db, &paths.courses_dir)?;
            println!(
                "restored `{}` — database + {} course file(s).",
                path.display(),
                report.courses.len()
            );
            Ok(())
        }
        other => match other {
            Some(ext) => bail!(
                "unknown backup shape `.{ext}` — expected `.json` (snapshot merge), \
                 `.db` (database restore) or `.zip` (full bundle)"
            ),
            None => bail!(
                "`{}` has no extension — expected `.json`, `.db` or `.zip`",
                path.display()
            ),
        },
    }
}

/// The lowercased file extension, if any.
fn extension_of(path: &std::path::Path) -> Option<String> {
    path.extension().map(|e| e.to_string_lossy().to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_dispatch_is_case_insensitive() {
        assert_eq!(
            extension_of(Path::new("a.BAK.JSON")).as_deref(),
            Some("json")
        );
        assert_eq!(extension_of(Path::new("x.db")).as_deref(), Some("db"));
        assert_eq!(extension_of(Path::new("noext")).as_deref(), None);
    }
}
