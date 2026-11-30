//! `vma-auto`: the sound director (ADR 0020 § 7). Started by the user beside VMA:
//!
//! ```sh
//! vma-auto [settings.json]
//! ```
//!
//! Without an argument it reads `vma-auto.json` next to the program, and writes an example
//! there if there is none. It stops on Ctrl+C.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use vma_auto::config::Config;

fn default_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("vma-auto.json")))
        .unwrap_or_else(|| PathBuf::from("vma-auto.json"))
}

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let path = std::env::args_os()
        .nth(1)
        .map_or_else(default_path, PathBuf::from);
    if !path.exists() {
        let example = serde_json::to_string_pretty(&Config::example()).unwrap_or_default();
        return match std::fs::write(&path, example + "\n") {
            Ok(()) => {
                eprintln!(
                    "Pas de réglages : exemple écrit dans {}.\nMettez-y les noms de vos micros et \
                     caméras tels qu'ils sont dans VMA, puis relancez vma-auto.",
                    path.display()
                );
                ExitCode::from(2)
            }
            Err(e) => {
                eprintln!(
                    "Pas de réglages, et {} ne peut être écrit : {e}",
                    path.display()
                );
                ExitCode::FAILURE
            }
        };
    }
    let config = match Config::read(&path) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let stop = Arc::new(AtomicBool::new(false));
    vma_auto::client::run(&config, &stop);
    ExitCode::SUCCESS
}
