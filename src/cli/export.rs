//! `learn export` — write a JSON snapshot of all progress (M5).
//!
//! Reuses [`crate::cli::stats::gather_paths`] (single place that loads
//! courses + queries the DB, on top of `learn_core::storage::gather`) and
//! [`learn_core::storage::export::write_json`] (pretty JSON, parent dirs
//! created).

use std::path::PathBuf;

use learn_core::config::Config;
use learn_core::storage::export::write_json;

/// `learn export [--out PATH]` — build the snapshot and write it as JSON,
/// printing the destination path and row counts. The default destination is
/// `snapshot.json` next to the database.
pub fn run(paths: &Config, out: Option<PathBuf>) -> anyhow::Result<()> {
    let path = out.unwrap_or_else(|| paths.db.with_file_name("snapshot.json"));

    let gathered = crate::cli::stats::gather_paths(paths)?;
    write_json(&gathered.snapshot, &path)?;

    let attempts: usize = gathered.snapshot.stats.iter().map(|s| s.attempts).sum();
    let lessons: usize = gathered.snapshot.lessons.len();
    println!(
        "wrote {} — {} course(s), {} srs row(s), {lessons} lesson read(s), {attempts} attempt(s)",
        path.display(),
        gathered.snapshot.courses.len(),
        gathered.snapshot.srs.len(),
    );
    Ok(())
}
