//! `learn` — clap dispatch.
//!
//! Bare `learn` on a desktop launches the GUI; with a subcommand it runs
//! the CLI. Without a terminal *and* without a display (pipes, CI, SSH
//! without X/Wayland forwarding) it prints help with a hint instead of
//! failing deep inside the GUI stack.

use std::io::IsTerminal;

use clap::{CommandFactory, Parser};

fn main() -> anyhow::Result<()> {
    let cli = learn_app::cli::Cli::parse();

    // The GUI needs a terminal to launch from *and* a display to draw on.
    // macOS/Windows always have a display; on Linux check the session env.
    let has_display = if cfg!(unix) {
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
    } else {
        true
    };

    if cli.command.is_none() && (!std::io::stdout().is_terminal() || !has_display) {
        learn_app::cli::Cli::command().print_help()?;
        println!(
            "\n\n`learn` opens the GUI when run on a desktop. Without a display here, \
             use a subcommand: `learn session`, `learn stats`, …"
        );
        return Ok(());
    }

    learn_app::cli::run(cli)
}
