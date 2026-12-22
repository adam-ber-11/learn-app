//! CLI — clap commands, a thin layer over `engine`. See `docs/ARCHITECTURE.md` §2.
//!
//! Global path flags (`--db`, `--courses`, `--config`) are resolved once
//! into a [`Config`] and passed to every command — that is the "multiple
//! instances" knob (M5.5).

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use learn_core::config::Config;
use learn_core::engine::session::PracticeGoal;

pub mod backup;
pub mod export;
pub mod lessons;
pub mod reset;
pub mod session;
pub mod sessions;
pub mod settings;
pub mod stats;
pub mod validate;

/// Guided study app: TOML courses, FSRS spaced repetition.
#[derive(Parser)]
#[command(name = "learn", version, about)]
pub struct Cli {
    /// Config file (default: learn.toml in the working directory, if any)
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// SQLite database path (overrides the config file)
    #[arg(long, global = true, value_name = "PATH")]
    pub db: Option<PathBuf>,

    /// Directory scanned for course files (overrides the config file)
    #[arg(long, global = true, value_name = "DIR")]
    pub courses: Option<PathBuf>,

    /// Subcommand; `None` (bare `learn`) launches the GUI.
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Lint all course files (FORMAT.md §6 rules)
    Validate {
        /// Course file or directory (default: the configured courses dir)
        path: Option<PathBuf>,
    },
    /// Play a session: new items gated by prerequisites + due FSRS reviews
    Session {
        /// Restrict to one course id (repeat for several; default: all courses)
        #[arg(long = "course", value_name = "ID")]
        course: Vec<String>,
        /// Adaptive practice (M8): feed weak spots — the exercises whose
        /// predicted recall is lowest — before their due date
        #[arg(long)]
        practice: bool,
        /// Practice goal: stop after N graded attempts (1..=500; implies
        /// `--practice`)
        #[arg(long, value_name = "N")]
        goal: Option<usize>,
        /// Practice goal: stop when no exercise is below the retention
        /// target (the default practice goal; implies `--practice`)
        #[arg(long)]
        clear_weak: bool,
        /// Practice goal: keep feeding the most-likely-to-be-forgotten
        /// exercises until the session is ended (implies `--practice`)
        #[arg(long)]
        infinite: bool,
        /// Don't interleave eligible new exercises into the practice feed
        #[arg(long)]
        no_new: bool,
    },
    /// Progress overview: per-course mastery, due counts, accuracy
    Stats {
        /// Restrict to one course id
        #[arg(long, value_name = "ID")]
        course: Option<String>,
        /// Emit the raw JSON snapshot instead of the table
        #[arg(long)]
        json: bool,
    },
    /// Browse and manage recorded sessions
    Sessions {
        #[command(subcommand)]
        command: Option<SessionsCommand>,
    },
    /// List course lessons and their read state
    Lessons {
        /// Restrict to one course id
        #[arg(long, value_name = "ID")]
        course: Option<String>,
        /// Emit the raw JSON list instead of the table
        #[arg(long)]
        json: bool,
    },
    /// Print one lesson — optionally marking it read/unread
    Lesson {
        /// Course id
        course: String,
        /// Lesson id
        lesson: String,
        /// Mark the lesson read (stamps `lesson_state`)
        #[arg(long)]
        mark_read: bool,
        /// Mark the lesson unread (drops its `lesson_state` row)
        #[arg(long)]
        mark_unread: bool,
    },
    /// Reset schedules (srs rows) — attempt history is kept
    Reset {
        /// Reset one course id
        #[arg(long, value_name = "ID")]
        course: Option<String>,
        /// Reset every course
        #[arg(long)]
        all: bool,
        /// Skip the confirmation prompt
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Write a readable JSON snapshot of progress
    Export {
        /// Output file (default: `snapshot.json` next to the database)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Write a backup: `.db` (database copy), `.json` (snapshot) or `.zip`
    /// (database + course files + manifest — the default)
    Backup {
        /// Output file; its extension picks the shape
        /// (default: `backup-<timestamp>.zip` next to the database)
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
    /// Import a backup file: `.json` merges the snapshot into the current
    /// progress; `.db` / `.zip` restore over the database
    Import {
        /// The file to import
        path: PathBuf,
    },
    /// Read or change the persisted preferences (FSRS knobs, theme, …)
    Settings {
        #[command(subcommand)]
        command: Option<settings::SettingsCommand>,
    },
}

#[derive(Subcommand)]
pub enum SessionsCommand {
    /// List recorded sessions (default)
    List,
    /// Remove one session
    Delete {
        /// Session id (or its unique prefix)
        id: String,
        /// Also delete the session's attempts (history leaves the stats)
        #[arg(long)]
        purge: bool,
    },
}

/// `learn` dispatch: resolve paths, then run the chosen command.
///
/// A missing subcommand (bare `learn`) launches the GUI via
/// [`crate::launch_gui`]; `main` already filtered the display-less case.
pub fn run(cli: Cli) -> anyhow::Result<()> {
    let paths = Config::resolve(cli.config.as_deref(), cli.db, cli.courses)?;
    let Some(command) = cli.command else {
        return crate::launch_gui(paths);
    };
    match command {
        Command::Validate { path } => match path.as_deref() {
            Some(p) => validate::run(p, false),
            None => validate::run(&paths.courses_dir, true),
        },
        Command::Session {
            course,
            practice,
            goal,
            clear_weak,
            infinite,
            no_new,
        } => {
            if goal.is_some() && (clear_weak || infinite) {
                anyhow::bail!("pass --goal N, --clear-weak or --infinite, not more than one");
            }
            if clear_weak && infinite {
                anyhow::bail!("pass --clear-weak or --infinite, not both");
            }
            if let Some(n) = goal
                && !(1..=500).contains(&n)
            {
                anyhow::bail!("--goal expects 1..=500 attempts, got {n}");
            }
            // Any of the goal flags turns on practice mode; `--goal N`
            // counts attempts, `--clear-weak` (the default goal) exhausts
            // the weak-spot pool, `--infinite` never stops on its own.
            let practice_options = if practice || goal.is_some() || clear_weak || infinite {
                Some(session::PracticeOptions {
                    goal: if infinite {
                        PracticeGoal::Infinite
                    } else {
                        goal.map(PracticeGoal::Attempts)
                            .unwrap_or(PracticeGoal::ClearWeak)
                    },
                    include_new: !no_new,
                })
            } else {
                None
            };
            session::run(&paths, &course, practice_options)
        }
        Command::Stats { course, json } => stats::run(&paths, course.as_deref(), json),
        Command::Sessions { command } => {
            sessions::run(&paths, command.unwrap_or(SessionsCommand::List))
        }
        Command::Lessons { course, json } => lessons::list(&paths, course.as_deref(), json),
        Command::Lesson {
            course,
            lesson,
            mark_read,
            mark_unread,
        } => lessons::show(&paths, &course, &lesson, mark_read, mark_unread),
        Command::Reset { course, all, yes } => reset::run(&paths, course.as_deref(), all, yes),
        Command::Export { out } => export::run(&paths, out),
        Command::Backup { out } => backup::run_backup(&paths, out),
        Command::Import { path } => backup::run_import(&paths, &path),
        Command::Settings { command } => settings::run(&paths, command),
    }
}
