//! Backup & restore (Settings → Data): standalone database copies and a
//! full-backup zip bundle.
//!
//! Two export shapes, both importable again:
//!
//! - **Database only** — [`write_database_copy`] / [`restore_database`]: a
//!   standalone SQLite file via SQLite's online backup API, so the copy is
//!   consistent even while the app holds the database open.
//! - **Everything** — [`write_bundle`] / [`restore_bundle`]: a zip holding
//!   `database.db` (the same backup copy), every `*.toml` course file under
//!   `courses/` and a `manifest.json` (format version, export time, app
//!   version, course list).
//!
//! Restore semantics: importing a `.db` or `.zip` *replaces* the database
//! (a `.zip` additionally overwrites same-named course files); the JSON
//! snapshot merge lives in [`import`](super::import) instead.
//!
//! Error style: this module uses `anyhow` (not the storage layer's
//! `thiserror` `StorageError`) — it is the user-facing backup surface, and
//! its errors carry the zip/manifest context below rather than a typed
//! variant per failure.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::storage::db::open;

/// Entry name of the database inside a bundle zip.
pub const BUNDLE_DB: &str = "database.db";
/// Entry name of the manifest inside a bundle zip.
pub const BUNDLE_MANIFEST: &str = "manifest.json";
/// Entry-name prefix of the course files inside a bundle zip.
pub const BUNDLE_COURSES_DIR: &str = "courses";

/// Bundle layout version — bumped when the entry layout changes;
/// [`restore_bundle`] rejects other values.
const BUNDLE_FORMAT: u32 = 1;

/// What one [`write_bundle`] run packed into the zip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleReport {
    /// Course file names included, sorted.
    pub courses: Vec<String>,
}

/// What one [`restore_bundle`] run wrote back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// Course file names written into the courses directory, sorted.
    pub courses: Vec<String>,
}

/// The zip's `manifest.json` — provenance for the backup.
#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    /// Bundle layout version (see [`BUNDLE_FORMAT`]).
    format: u32,
    /// When the bundle was exported (RFC 3339 when serialized).
    exported_at: DateTime<Utc>,
    /// The exporting app's version (informational).
    app_version: String,
    /// The database entry name.
    database: String,
    /// The course file names under `courses/`.
    courses: Vec<String>,
}

// ---------------------------------------------------------------------------
// database-only export / import
// ---------------------------------------------------------------------------

/// Copy the database at `src` into `dest` (created if missing) with
/// SQLite's online backup API — a consistent standalone copy even while
/// the app holds the database open. Parent directories are created.
pub fn write_database_copy(src: &Path, dest: &Path) -> Result<()> {
    ensure_parent(dest)?;
    require_file(src)?;
    let conn = Connection::open(src)
        .with_context(|| format!("opening the database `{}`", src.display()))?;
    conn.backup(
        rusqlite::MAIN_DB,
        dest,
        None::<fn(rusqlite::backup::Progress)>,
    )
    .with_context(|| format!("copying the database to `{}`", dest.display()))?;
    Ok(())
}

/// Restore the standalone database at `src` over `dest` — every table of
/// `dest` is replaced with `src`'s (the app's database path). `dest` is
/// created + migrated when missing.
pub fn restore_database(src: &Path, dest: &Path) -> Result<()> {
    ensure_parent(dest)?;
    require_file(src)?;
    let mut conn = open(dest)?;
    conn.restore(
        rusqlite::MAIN_DB,
        src,
        None::<fn(rusqlite::backup::Progress)>,
    )
    .with_context(|| format!("restoring `{}` over `{}`", src.display(), dest.display()))?;
    // The restore replaced the file wholesale — it may carry an *older*
    // schema than this build expects. Re-run the migrations so the
    // connection's expectations match the file it now reads.
    super::db::migrate(&mut conn, &dest.display().to_string()).map_err(anyhow::Error::new)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// full-backup bundle (zip)
// ---------------------------------------------------------------------------

/// Pack everything into one zip: the database (via [`write_database_copy`]),
/// every `*.toml` in `courses_dir` (sorted, under `courses/`) and a
/// `manifest.json`. Returns the packed course names.
pub fn write_bundle(
    zip_path: &Path,
    db: &Path,
    courses_dir: &Path,
    now: DateTime<Utc>,
) -> Result<BundleReport> {
    ensure_parent(zip_path)?;
    require_file(db)?;
    let course_files = list_course_files(courses_dir)?;

    // The backup API writes to a path, not a stream: stage the database
    // copy in the temp dir, then stream it into the zip.
    let staged = std::env::temp_dir().join(format!("learn_bundle_{}.db", uuid::Uuid::new_v4()));
    write_database_copy(db, &staged)?;
    let db_bytes = crate::fs::read(&staged)
        .with_context(|| format!("reading the staged database `{}`", staged.display()))?;
    let _ = crate::fs::remove_file(&staged);

    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(zip_stamp(now));
    let mut writer = ZipWriter::new(
        crate::fs::File::create(zip_path)
            .with_context(|| format!("creating `{}`", zip_path.display()))?,
    );

    let manifest = Manifest {
        format: BUNDLE_FORMAT,
        exported_at: now,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        database: BUNDLE_DB.to_string(),
        courses: course_names(&course_files),
    };
    writer
        .start_file(BUNDLE_MANIFEST, options)
        .context("starting the manifest entry")?;
    writer
        .write_all(&serde_json::to_vec_pretty(&manifest).context("serializing the manifest")?)
        .context("writing the manifest entry")?;

    for (name, path) in &course_files {
        writer
            .start_file(format!("{BUNDLE_COURSES_DIR}/{name}"), options)
            .with_context(|| format!("starting the course entry `{name}`"))?;
        writer
            .write_all(&crate::fs::read(path).with_context(|| format!("reading `{name}`"))?)
            .with_context(|| format!("writing the course entry `{name}`"))?;
    }

    writer
        .start_file(BUNDLE_DB, options)
        .context("starting the database entry")?;
    writer
        .write_all(&db_bytes)
        .context("writing the database entry")?;

    writer.finish().context("finishing the bundle zip")?;
    Ok(BundleReport {
        courses: course_names(&course_files),
    })
}

/// Restore a [`write_bundle`] zip over `db_dest` / `courses_dir`: the
/// database replaces `db_dest`'s, every `courses/*.toml` entry overwrites
/// the same-named file in `courses_dir` (other files stay). The manifest is
/// validated when present (format version); a missing one is tolerated.
pub fn restore_bundle(
    zip_path: &Path,
    db_dest: &Path,
    courses_dir: &Path,
) -> Result<RestoreReport> {
    let file = crate::fs::File::open(zip_path)
        .with_context(|| format!("opening the bundle `{}`", zip_path.display()))?;
    let mut archive = ZipArchive::new(file)
        .with_context(|| format!("reading the bundle `{}`", zip_path.display()))?;

    // Manifest first — provenance check; a missing manifest is fine.
    if let Ok(mut entry) = archive.by_name(BUNDLE_MANIFEST) {
        let mut text = String::new();
        entry
            .read_to_string(&mut text)
            .with_context(|| format!("reading `{BUNDLE_MANIFEST}`"))?;
        let manifest: Manifest =
            serde_json::from_str(&text).with_context(|| format!("parsing `{BUNDLE_MANIFEST}`"))?;
        if manifest.format != BUNDLE_FORMAT {
            bail!(
                "`{}` uses bundle format {} — this build reads format {BUNDLE_FORMAT}",
                zip_path.display(),
                manifest.format
            );
        }
    }

    // Course entry names first (the borrow of the archive ends), then the
    // bytes — only direct children of `courses/` (zip-slip safe).
    let prefix = format!("{BUNDLE_COURSES_DIR}/");
    let course_names: Vec<String> = archive
        .file_names()
        .filter_map(|name| name.ok())
        .filter_map(|name| {
            let name = name.into_owned();
            name.strip_prefix(&prefix)
                .filter(|rest| rest.ends_with(".toml") && !rest.contains('/') && !rest.is_empty())
                .map(str::to_owned)
        })
        .collect();

    // The database entry is mandatory — a bundle without it is not a full
    // backup. Stage it in the temp dir: the restore API takes a path.
    let staged = std::env::temp_dir().join(format!("learn_bundle_{}.db", uuid::Uuid::new_v4()));
    {
        let mut entry = archive.by_name(BUNDLE_DB).with_context(|| {
            format!(
                "the bundle `{}` has no `{BUNDLE_DB}` entry",
                zip_path.display()
            )
        })?;
        let mut buf = Vec::new();
        entry
            .read_to_end(&mut buf)
            .with_context(|| format!("reading `{BUNDLE_DB}`"))?;
        crate::fs::write(&staged, buf)
            .with_context(|| format!("staging the database `{}`", staged.display()))?;
    }
    restore_database(&staged, db_dest)?;
    let _ = crate::fs::remove_file(&staged);

    let mut written = Vec::new();
    if !course_names.is_empty() {
        crate::fs::create_dir_all(courses_dir)
            .with_context(|| format!("creating `{}`", courses_dir.display()))?;
        for name in &course_names {
            let mut entry = archive
                .by_name(&format!("{prefix}{name}"))
                .with_context(|| format!("reading `{prefix}{name}`"))?;
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .with_context(|| format!("reading `{prefix}{name}`"))?;
            let dest = courses_dir.join(name);
            crate::fs::write(&dest, &buf)
                .with_context(|| format!("writing `{}`", dest.display()))?;
            // A corrupt course in the bundle should fail the restore, not
            // surface as a missing course at the next `load_dir`.
            crate::loader::load_file(&dest)
                .with_context(|| format!("restored course `{name}` does not load"))?;
            written.push(name.clone());
        }
        written.sort();
    }
    Ok(RestoreReport { courses: written })
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// Every `*.toml` in `dir`, sorted by file name. A missing or empty
/// directory yields an empty list (the bundle still carries the database).
fn list_course_files(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    if crate::fs::is_dir(dir) {
        for entry in crate::fs::read_dir(dir)
            .with_context(|| format!("reading the courses directory `{}`", dir.display()))?
        {
            let path = entry?.path();
            if !crate::fs::is_file(&path) {
                continue;
            }
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if name.ends_with(".toml") {
                files.push((name, path));
            }
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
    }
    Ok(files)
}

fn course_names(files: &[(String, PathBuf)]) -> Vec<String> {
    files.iter().map(|(name, _)| name.clone()).collect()
}

/// Zip entry timestamp for `now` (DOS-time resolution; an out-of-range
/// date falls back to the zip default).
fn zip_stamp(now: DateTime<Utc>) -> zip::DateTime {
    zip::DateTime::try_from(now.naive_utc()).unwrap_or_default()
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        crate::fs::create_dir_all(parent)
            .with_context(|| format!("creating `{}`", parent.display()))?;
    }
    Ok(())
}

/// The backup/restore API would silently *create* a missing source; fail
/// with a clear error instead.
fn require_file(path: &Path) -> Result<()> {
    if crate::fs::is_file(path) {
        Ok(())
    } else {
        bail!("`{}` does not exist", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_file_reports_missing_sources() {
        let dir = std::env::temp_dir().join(format!("learn_backup_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        let missing = dir.join("nope.db");
        let err = require_file(&missing).unwrap_err();
        assert!(err.to_string().contains("does not exist"), "{err}");
        crate::fs::write(dir.join("here.db"), b"x").unwrap();
        assert!(require_file(&dir.join("here.db")).is_ok());
        crate::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn list_course_files_sorts_and_ignores_non_toml() {
        let dir = std::env::temp_dir().join(format!("learn_backup_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        for name in ["b.toml", "a.toml", "notes.txt", "c.toml"] {
            crate::fs::write(dir.join(name), b"x").unwrap();
        }
        crate::fs::create_dir_all(dir.join("d.toml")).unwrap(); // a dir, not a file
        let files = list_course_files(&dir).unwrap();
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a.toml", "b.toml", "c.toml"]);
        crate::fs::remove_dir_all(&dir).unwrap();

        // A missing directory yields an empty list, not an error.
        assert!(list_course_files(&dir.join("gone")).unwrap().is_empty());
    }

    #[test]
    fn zip_stamp_round_trips_through_naive_utc() {
        let now = DateTime::from_naive_utc_and_offset(
            chrono::NaiveDate::from_ymd_opt(2026, 12, 20)
                .unwrap()
                .and_hms_opt(10, 30, 0)
                .unwrap(),
            Utc,
        );
        let stamp = zip_stamp(now);
        assert_eq!(stamp.year(), 2026);
        assert_eq!(stamp.month(), 12);
        assert_eq!(stamp.day(), 20);
    }
}
