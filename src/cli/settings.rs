//! `learn settings` — read and change the persisted preferences (the
//! `prefs` table, shared with the GUI's Settings screen): the FSRS knobs,
//! the theme and the fast-cycle prefs.
//!
//! `set` validates the *known* keys (so a typo cannot silently park a
//! garbage `desired_retention` the engine would ignore); unknown keys are
//! stored verbatim — the GUI owns their vocabulary (theme names, cycle
//! modes).

use anyhow::{Result, anyhow, bail};

use learn_core::config::Config;
use learn_core::engine::session::{
    PREF_DAILY_NEW, PREF_DESIRED_RETENTION, PREF_MASTERY_STREAK,
};
use learn_core::storage::{PrefsRepository as _, SqlitePrefs, open};

/// `learn settings` (list) / `learn settings set KEY VALUE` /
/// `learn settings unset KEY`.
pub fn run(paths: &Config, command: Option<SettingsCommand>) -> Result<()> {
    let conn = open(&paths.db)?;
    let prefs = SqlitePrefs::new(&conn);

    match command {
        None | Some(SettingsCommand::List) => {
            let rows = prefs.all()?;
            if rows.is_empty() {
                println!(
                    "no preferences stored yet — the app runs on defaults \
                     (`learn settings set daily_new 10` to change one)."
                );
                return Ok(());
            }
            println!("KEY                    VALUE");
            for (key, value) in rows {
                println!("{key:<22}  {value}");
            }
            Ok(())
        }
        Some(SettingsCommand::Set { key, value }) => {
            validate_known(&key, &value)?;
            prefs.set(&key, &value)?;
            println!("set {key} = {value}");
            Ok(())
        }
        Some(SettingsCommand::Unset { key }) => {
            if prefs.delete(&key)? {
                println!("removed {key} (the default applies again)");
            } else {
                bail!("no preference `{key}` — see `learn settings`");
            }
            Ok(())
        }
    }
}

#[derive(clap::Subcommand)]
pub enum SettingsCommand {
    /// List every stored preference (default)
    List,
    /// Set a preference — known keys are validated
    Set {
        /// Preference key (`daily_new`, `mastery_streak`,
        /// `desired_retention`, `theme`, `cycle_*`)
        key: String,
        /// The value
        value: String,
    },
    /// Remove a preference (the default applies again)
    Unset {
        /// Preference key
        key: String,
    },
}

/// Validate the keys the engine actually reads, so a typo fails here
/// instead of being silently ignored by [`stored_config`].
fn validate_known(key: &str, value: &str) -> Result<()> {
    match key {
        PREF_DAILY_NEW | PREF_MASTERY_STREAK => {
            value
                .trim()
                .parse::<u32>()
                .map_err(|_| anyhow!("{key} expects a whole number, got `{value}`"))?;
        }
        PREF_DESIRED_RETENTION => {
            let f: f32 = value
                .trim()
                .parse()
                .map_err(|_| anyhow!("{key} expects a number, got `{value}`"))?;
            if !(0.5..=0.99).contains(&f) {
                bail!("{key} must be 0.5..=0.99, got {f}");
            }
        }
        // Unknown keys: the GUI owns their vocabulary (theme, cycle prefs).
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_keys_are_validated() {
        assert!(validate_known(PREF_DAILY_NEW, "12").is_ok());
        assert!(validate_known(PREF_DAILY_NEW, "twelve").is_err());
        assert!(validate_known(PREF_MASTERY_STREAK, "2").is_ok());
        assert!(validate_known(PREF_DESIRED_RETENTION, "0.9").is_ok());
        assert!(validate_known(PREF_DESIRED_RETENTION, "0.3").is_err());
        assert!(validate_known(PREF_DESIRED_RETENTION, "nope").is_err());
        // Unknown keys pass through untouched.
        assert!(validate_known("theme", "sakura").is_ok());
        assert!(validate_known("cycle_focus", "1").is_ok());
    }
}
