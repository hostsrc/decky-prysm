//! prysm-pwcapture: lists gamescope PipeWire video nodes and reads one of them.
//!
//! See docs/specs/native-pipewire-capture.md §3.2-3.3. The helper only reads: it lists
//! `Video/Source` nodes, and `capture` opens exactly the node it is given. It finds the
//! PipeWire socket the usual way (`PIPEWIRE_RUNTIME_DIR`, then `XDG_RUNTIME_DIR`); the plugin
//! runs it as root with `XDG_RUNTIME_DIR=/run/user/<uid>`.

mod list;

use clap::{Parser, Subcommand};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "prysm-pwcapture", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print the Video/Source nodes as JSON, after one registry round trip.
    List {
        /// Only nodes whose node.name starts with this. Empty: every video source.
        #[arg(long, default_value = "gamescope")]
        name_prefix: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if std::env::var_os("PIPEWIRE_RUNTIME_DIR").is_none()
        && std::env::var_os("XDG_RUNTIME_DIR").is_none()
    {
        eprintln!(
            "prysm-pwcapture: neither PIPEWIRE_RUNTIME_DIR nor XDG_RUNTIME_DIR is set; \
             set XDG_RUNTIME_DIR=/run/user/<uid> of the PipeWire user"
        );
    }
    pipewire::init();
    let code = match cli.command {
        Command::List { name_prefix } => match list::run(&name_prefix) {
            Ok(entries) => match serde_json::to_string(&entries) {
                Ok(json) => {
                    println!("{json}");
                    0
                }
                Err(e) => {
                    eprintln!("prysm-pwcapture: {e}");
                    1
                }
            },
            Err(e) => {
                eprintln!("prysm-pwcapture: list failed: {e:#}");
                1
            }
        },
    };
    ExitCode::from(code)
}
