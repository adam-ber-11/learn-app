//! `learn_app` — the `learn` binary's library: clap CLI commands plus the
//! GUI launch path.
//!
//! The heavy lifting lives in [`learn_core`] (model, loader, grading,
//! engine, storage); the egui front end in [`learn_gui`] (feature `gui`,
//! on by default — `--no-default-features` builds headless).
//!
//! - [`cli`] — subcommands: `validate` / `session` / `stats` / `sessions` /
//!   `lessons` / `lesson` / `reset` / `export` / `backup` / `import` /
//!   `settings`.
//! - [`launch_gui`] — bare `learn`: load the configured courses, run the GUI.

pub mod cli;

/// Bare `learn`: load every course in `paths.courses_dir` and run the egui
/// GUI over them, persisting progress to `paths.db`.
///
/// An empty or missing courses directory is not an error: the GUI opens
/// with an empty course list and its study screen says so.
#[cfg(feature = "gui")]
pub fn launch_gui(paths: learn_core::config::Config) -> anyhow::Result<()> {
    use anyhow::Context;

    let courses = if paths.courses_dir.is_dir() {
        learn_core::loader::load_dir(&paths.courses_dir)
            .with_context(|| format!("loading courses from `{}`", paths.courses_dir.display()))?
    } else {
        Vec::new()
    };
    learn_gui::run(courses, paths.db, paths.courses_dir)
        // anyhow's context needs Send errors; the glow backend's
        // Error::NoGlutinConfigs holds a Box<dyn Error>, so map manually.
        .map_err(|e| anyhow::anyhow!("running the GUI: {e}"))?;
    Ok(())
}

/// Headless build (`--no-default-features`): no GUI to launch.
#[cfg(not(feature = "gui"))]
pub fn launch_gui(_paths: learn_core::config::Config) -> anyhow::Result<()> {
    anyhow::bail!(
        "bare `learn` opens the GUI, but this build was compiled without the `gui` feature — \
         pass a subcommand instead (see `learn --help`)"
    )
}
