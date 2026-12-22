//! Smoke test: clap wiring — command parsing and the global path flags
//! (M5.5). Deeper behaviour lives in the per-module unit tests.

use clap::Parser;

#[test]
fn bare_learn_parses_without_a_subcommand() {
    // Bare `learn` → GUI (main.rs decides on the display-less case).
    let cli = learn_app::cli::Cli::try_parse_from(["learn"]).unwrap();
    assert!(cli.command.is_none());
}

#[test]
fn cli_parses_validate_command() {
    let cli = learn_app::cli::Cli::try_parse_from(["learn", "validate"]).unwrap();
    assert!(matches!(
        cli.command,
        Some(learn_app::cli::Command::Validate { .. })
    ));
}

#[test]
fn cli_parses_session_with_course() {
    let cli =
        learn_app::cli::Cli::try_parse_from(["learn", "session", "--course", "demo"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Session { course, .. }) => assert_eq!(course, vec!["demo"]),
        _ => panic!("wrong variant"),
    }
}

#[test]
fn cli_parses_practice_flags() {
    // `--practice --goal 20 --no-new`
    let cli = learn_app::cli::Cli::try_parse_from([
        "learn",
        "session",
        "--practice",
        "--goal",
        "20",
        "--no-new",
    ])
    .unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Session {
            practice,
            goal,
            clear_weak,
            no_new,
            ..
        }) => {
            assert!(practice);
            assert_eq!(goal, Some(20));
            assert!(!clear_weak);
            assert!(no_new);
        }
        _ => panic!("wrong variant"),
    }

    // `--clear-weak` alone turns on practice mode too.
    let cli = learn_app::cli::Cli::try_parse_from(["learn", "session", "--clear-weak"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Session {
            clear_weak, goal, ..
        }) => {
            assert!(clear_weak);
            assert_eq!(goal, None);
        }
        _ => panic!("wrong variant"),
    }

    // `--infinite` alone turns on practice mode too.
    let cli = learn_app::cli::Cli::try_parse_from(["learn", "session", "--infinite"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Session {
            infinite,
            clear_weak,
            ..
        }) => {
            assert!(infinite);
            assert!(!clear_weak);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn session_course_flag_is_repeatable_for_multi_course_sessions() {
    let cli = learn_app::cli::Cli::try_parse_from([
        "learn", "session", "--course", "demo", "--course", "french",
    ])
    .unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Session { course, .. }) => {
            assert_eq!(course, vec!["demo", "french"]);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn global_path_flags_resolve_and_can_follow_the_subcommand() {
    let cli = learn_app::cli::Cli::try_parse_from([
        "learn",
        "--db",
        "data/french.db",
        "session",
        "--courses",
        "other_courses",
    ])
    .unwrap();
    assert_eq!(cli.db.unwrap().to_str().unwrap(), "data/french.db");
    // `--courses` is a *global* flag: accepted after the subcommand too.
    assert_eq!(cli.courses.unwrap().to_str().unwrap(), "other_courses");
}

#[test]
fn sessions_defaults_to_list_and_delete_takes_id() {
    let cli = learn_app::cli::Cli::try_parse_from(["learn", "sessions"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Sessions { command: None }) => {}
        _ => panic!("bare `learn sessions` must default to listing"),
    }

    let cli =
        learn_app::cli::Cli::try_parse_from(["learn", "sessions", "delete", "abc123", "--purge"])
            .unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Sessions {
            command: Some(learn_app::cli::SessionsCommand::Delete { id, purge }),
        }) => {
            assert_eq!(id, "abc123");
            assert!(purge);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn reset_flags_parse() {
    let cli = learn_app::cli::Cli::try_parse_from(["learn", "reset", "--all", "-y"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Reset { course, all, yes }) => {
            assert_eq!(course, None);
            assert!(all && yes);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn lessons_and_lesson_commands_parse() {
    let cli =
        learn_app::cli::Cli::try_parse_from(["learn", "lessons", "--course", "math", "--json"])
            .unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Lessons { course, json }) => {
            assert_eq!(course.as_deref(), Some("math"));
            assert!(json);
        }
        _ => panic!("wrong variant"),
    }

    let cli = learn_app::cli::Cli::try_parse_from([
        "learn",
        "lesson",
        "math",
        "math-lesson-1",
        "--mark-read",
    ])
    .unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Lesson {
            course,
            lesson,
            mark_read,
            mark_unread,
        }) => {
            assert_eq!(course, "math");
            assert_eq!(lesson, "math-lesson-1");
            assert!(mark_read && !mark_unread);
        }
        _ => panic!("wrong variant"),
    }
}

#[test]
fn backup_import_settings_commands_parse() {
    use learn_app::cli::Cli;

    let cli = Cli::try_parse_from(["learn", "backup", "--out", "b.zip"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Backup { out }) => {
            assert_eq!(out.unwrap(), std::path::PathBuf::from("b.zip"));
        }
        _ => panic!("wrong variant"),
    }

    let cli = Cli::try_parse_from(["learn", "backup"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Backup { out }) => assert!(out.is_none()),
        _ => panic!("wrong variant"),
    }

    let cli = Cli::try_parse_from(["learn", "import", "b.zip"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Import { path }) => {
            assert_eq!(path, std::path::PathBuf::from("b.zip"));
        }
        _ => panic!("wrong variant"),
    }

    let cli = Cli::try_parse_from(["learn", "settings"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Settings { command: None }) => {}
        _ => panic!("bare `learn settings` must default to listing"),
    }

    let cli = Cli::try_parse_from(["learn", "settings", "set", "daily_new", "12"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Settings {
            command: Some(learn_app::cli::settings::SettingsCommand::Set { key, value }),
        }) => {
            assert_eq!(key, "daily_new");
            assert_eq!(value, "12");
        }
        _ => panic!("wrong variant"),
    }

    let cli = Cli::try_parse_from(["learn", "settings", "unset", "theme"]).unwrap();
    match cli.command {
        Some(learn_app::cli::Command::Settings {
            command: Some(learn_app::cli::settings::SettingsCommand::Unset { key }),
        }) => assert_eq!(key, "theme"),
        _ => panic!("wrong variant"),
    }
}

// ---------------------------------------------------------------------------
// functional: the new commands against temp databases
// ---------------------------------------------------------------------------

fn temp_cfg(tag: &str) -> (learn_core::config::Config, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("learn_cli_{tag}_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("courses")).unwrap();
    let db = dir.join("data").join("learn_app.db");
    let cfg = learn_core::config::Config::resolve(None, Some(db), Some(dir.join("courses")))
        .expect("config");
    (cfg, dir)
}

#[test]
fn settings_set_list_unset_round_trip() {
    let (cfg, dir) = temp_cfg("settings");
    let set = |k: &str, v: &str| {
        learn_app::cli::settings::run(
            &cfg,
            Some(learn_app::cli::settings::SettingsCommand::Set {
                key: k.into(),
                value: v.into(),
            }),
        )
    };

    assert!(set("daily_new", "12").is_ok());
    assert!(set("desired_retention", "0.9").is_ok());
    // Known keys are validated — garbage fails instead of parking a value
    // the engine would silently ignore.
    assert!(set("desired_retention", "3.0").is_err());
    assert!(set("daily_new", "twelve").is_err());
    // Unknown keys pass through (the GUI owns their vocabulary).
    assert!(set("theme", "sakura").is_ok());

    // Listing + unsetting.
    learn_app::cli::settings::run(&cfg, None).unwrap();
    let unset = |k: &str| {
        learn_app::cli::settings::run(
            &cfg,
            Some(learn_app::cli::settings::SettingsCommand::Unset { key: k.into() }),
        )
    };
    assert!(unset("daily_new").is_ok());
    assert!(unset("daily_new").is_err(), "unsetting twice fails");

    let conn = learn_core::storage::open(&cfg.db).unwrap();
    let prefs = learn_core::storage::SqlitePrefs::new(&conn);
    use learn_core::storage::PrefsRepository as _;
    assert_eq!(prefs.get("daily_new").unwrap(), None);
    assert_eq!(prefs.get("theme").unwrap().as_deref(), Some("sakura"));

    // Windows cannot delete files SQLite still holds open.
    drop(conn);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn backup_and_import_round_trip() {
    let (cfg, dir) = temp_cfg("backup");

    // Seed one course + one graded attempt.
    std::fs::write(
        dir.join("courses").join("a.toml"),
        "[course]\nid = \"a\"\ntitle = \"A\"\nversion = 1\n\
         [[exercise]]\nid = \"a1\"\nkind = \"true_false\"\nanswer = true\n",
    )
    .unwrap();
    {
        let courses = learn_core::loader::load_dir(&cfg.courses_dir).unwrap();
        let mut engine = learn_core::engine::Engine::new(courses, Some(&cfg.db)).unwrap();
        engine.begin_session().unwrap();
        engine.next().unwrap().expect("an exercise");
        engine
            .submit(&learn_core::grading::UserAnswer::Bool(true), false)
            .unwrap();
        engine.end_session().unwrap();
    }

    // Full-bundle backup → import into a fresh location.
    let zip = dir.join("backup.zip");
    learn_app::cli::backup::run_backup(&cfg, Some(zip.clone())).unwrap();
    let (cfg2, dir2) = temp_cfg("restore");
    learn_app::cli::backup::run_import(&cfg2, &zip).unwrap();
    assert!(
        dir2.join("courses").join("a.toml").is_file(),
        "course restored"
    );
    let conn2 = learn_core::storage::open(&cfg2.db).unwrap();
    let attempts: i64 = conn2
        .query_row("SELECT COUNT(*) FROM attempts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(attempts, 1, "attempt history restored");

    // Snapshot backup → json merge import.
    let snap = dir.join("snap.json");
    learn_app::cli::backup::run_backup(&cfg, Some(snap.clone())).unwrap();
    let (cfg3, dir3) = temp_cfg("merge");
    learn_app::cli::backup::run_import(&cfg3, &snap).unwrap();
    let conn3 = learn_core::storage::open(&cfg3.db).unwrap();
    let srs: i64 = conn3
        .query_row("SELECT COUNT(*) FROM srs_state", [], |r| r.get(0))
        .unwrap();
    assert!(srs >= 1, "the snapshot merged a schedule row");

    // A database copy round-trips too.
    let dbcopy = dir.join("copy.db");
    learn_app::cli::backup::run_backup(&cfg, Some(dbcopy.clone())).unwrap();
    assert!(dbcopy.is_file());
    let conn_copy = learn_core::storage::open(&dbcopy).unwrap();
    let attempts_copy: i64 = conn_copy
        .query_row("SELECT COUNT(*) FROM attempts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(attempts_copy, 1);

    // Windows cannot delete files SQLite still holds open.
    drop(conn_copy);
    drop(conn3);
    drop(conn2);
    for d in [&dir, &dir2, &dir3] {
        std::fs::remove_dir_all(d).unwrap();
    }
}

#[test]
fn session_goal_range_is_enforced() {
    // `--goal 0` (the old silent empty session) and goal+clear-weak are
    // both refused at dispatch time.
    let dir = std::env::temp_dir().join(format!("learn_cli_goal_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let cli = learn_app::cli::Cli::try_parse_from([
        "learn",
        "--db",
        dir.join("x.db").to_str().unwrap(),
        "--courses",
        dir.to_str().unwrap(),
        "session",
        "--goal",
        "0",
    ])
    .unwrap();
    let err = learn_app::cli::run(cli).unwrap_err();
    assert!(err.to_string().contains("1..=500"), "{err}");

    let cli = learn_app::cli::Cli::try_parse_from([
        "learn",
        "--db",
        dir.join("x.db").to_str().unwrap(),
        "--courses",
        dir.to_str().unwrap(),
        "session",
        "--goal",
        "5",
        "--clear-weak",
    ])
    .unwrap();
    let err = learn_app::cli::run(cli).unwrap_err();
    assert!(err.to_string().contains("not more than one"), "{err}");

    // --clear-weak + --infinite are mutually exclusive.
    let cli = learn_app::cli::Cli::try_parse_from([
        "learn",
        "--db",
        dir.join("x.db").to_str().unwrap(),
        "--courses",
        dir.to_str().unwrap(),
        "session",
        "--clear-weak",
        "--infinite",
    ])
    .unwrap();
    let err = learn_app::cli::run(cli).unwrap_err();
    assert!(err.to_string().contains("not both"), "{err}");

    std::fs::remove_dir_all(&dir).unwrap();
}
