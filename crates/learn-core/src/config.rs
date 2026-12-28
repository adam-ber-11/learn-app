//! CLI configuration — where the database and course files live.
//!
//! Precedence (M5.5 decision, DECISIONS.md): **CLI flag > config file >
//! default**. The config file is TOML:
//!
//! ```toml
//! db = "data/learn_app.db"   # SQLite database path
//! courses_dir = "courses"    # directory scanned for course files
//! ```
//!
//! It is looked up at `learn.toml` in the working directory (or the path
//! given by `--config`); a missing *default* file is fine, a missing
//! `--config` file is an error. This gives "multiple instances" one knob:
//! `learn --db data/french.db session` plays a fully independent track.
//!
//! The **defaults** are the platform's standard app-data locations (via
//! `directories::ProjectDirs`): `$XDG_DATA_HOME/learn_app` on Linux,
//! `~/Library/Application Support/learn_app` on macOS, `%APPDATA%\learn_app`
//! on Windows — the database is `<data_dir>/learn_app.db`, courses live in
//! `<data_dir>/courses`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use directories::ProjectDirs;

/// Default config file location (relative to the working directory).
pub const DEFAULT_CONFIG_FILE: &str = "learn.toml";
/// Application name under the platform data directory.
pub const APP_NAME: &str = "learn_app";

/// The platform's standard app-data directory for this app. Falls back to
/// the working directory when the platform reports no home directory (rare).
pub fn data_dir() -> PathBuf {
    ProjectDirs::from("", "", APP_NAME)
        .map(|dirs| dirs.data_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Default SQLite location: `<data_dir>/learn_app.db`.
pub fn default_db() -> PathBuf {
    data_dir().join("learn_app.db")
}

/// Default course directory: `<data_dir>/courses`.
pub fn default_courses_dir() -> PathBuf {
    data_dir().join("courses")
}

/// The platform's home directory — the file dialogs' fallback start
/// folder, before the user has picked anywhere (and on a database with
/// no stored last folder).
pub fn home_dir() -> PathBuf {
    directories::BaseDirs::new()
        .map(|dirs| dirs.home_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Resolved paths every CLI command runs against.
#[derive(Debug, Clone)]
pub struct Config {
    /// SQLite database file.
    pub db: PathBuf,
    /// Directory scanned for course files.
    pub courses_dir: PathBuf,
}

/// The on-disk config file shape (all keys optional).
#[derive(Debug, Default, serde::Deserialize)]
pub struct FileConfig {
    /// Database path override.
    pub db: Option<PathBuf>,
    /// Courses directory override.
    pub courses_dir: Option<PathBuf>,
}

impl Config {
    /// Resolve the effective paths: flags win over the config file, which
    /// wins over the defaults. `config_path` is the explicit `--config`
    /// value (missing file ⇒ error); `None` probes `./learn.toml` and
    /// tolerates its absence.
    pub fn resolve(
        config_path: Option<&Path>,
        db_flag: Option<PathBuf>,
        courses_flag: Option<PathBuf>,
    ) -> Result<Self> {
        let file = match config_path {
            Some(path) => {
                let text = crate::fs::read_to_string(path)
                    .with_context(|| format!("reading config `{}`", path.display()))?;
                toml::from_str::<FileConfig>(&text)
                    .with_context(|| format!("parsing config `{}`", path.display()))?
            }
            None => match crate::fs::read_to_string(DEFAULT_CONFIG_FILE) {
                Ok(text) => toml::from_str::<FileConfig>(&text)
                    .context("parsing learn.toml (set db / courses_dir keys)")?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileConfig::default(),
                Err(e) => return Err(anyhow::Error::new(e).context("reading learn.toml")),
            },
        };

        let db = db_flag.or(file.db).unwrap_or_else(default_db);
        let courses_dir = courses_flag
            .or(file.courses_dir)
            .unwrap_or_else(default_courses_dir);

        if db.as_os_str().is_empty() {
            bail!("empty `db` path — check your flags or config file");
        }
        Ok(Self { db, courses_dir })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write a temp config file and resolve against it.
    fn with_config(body: &str, db: Option<PathBuf>, courses: Option<PathBuf>) -> Result<Config> {
        let dir = std::env::temp_dir().join(format!("learn_cfg_{}", uuid::Uuid::new_v4()));
        crate::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("learn.toml");
        crate::fs::write(&path, body).unwrap();
        let cfg = Config::resolve(Some(&path), db, courses)?;
        crate::fs::remove_dir_all(&dir).unwrap();
        Ok(cfg)
    }

    #[test]
    fn defaults_when_no_file_and_no_flags() {
        let cfg = Config::resolve(None, None, None).expect("defaults");
        // Defaults live under the platform app-data directory.
        let data = data_dir();
        assert_eq!(cfg.db, data.join("learn_app.db"));
        assert_eq!(cfg.courses_dir, data.join("courses"));
        assert_eq!(cfg.db, default_db());
        assert_eq!(cfg.courses_dir, default_courses_dir());
    }

    #[test]
    fn flags_beat_the_config_file() {
        let cfg = with_config(
            "db = \"file.db\"\ncourses_dir = \"file_courses\"",
            Some(PathBuf::from("flag.db")),
            None,
        )
        .unwrap();
        assert_eq!(cfg.db, Path::new("flag.db"), "flag wins");
        assert_eq!(
            cfg.courses_dir,
            Path::new("file_courses"),
            "file used where no flag"
        );
    }

    #[test]
    fn config_file_beats_defaults() {
        let cfg = with_config("courses_dir = \"my_courses\"", None, None).unwrap();
        assert_eq!(cfg.courses_dir, Path::new("my_courses"));
        assert_eq!(cfg.db, default_db());
    }

    #[test]
    fn missing_explicit_config_is_an_error() {
        let err = Config::resolve(Some(Path::new("nope/learn.toml")), None, None).unwrap_err();
        assert!(err.to_string().contains("reading config"), "{err}");
    }
}
