use std::{fs::OpenOptions, path::PathBuf};

use env_logger::{Builder, Target};
use log::LevelFilter;

use crate::cli::{Cli, LogVerbosity};

pub fn initialize_logger(parsed_inputs: &Cli) {
    if parsed_inputs.verbosity == LogVerbosity::Off {
        return;
    }

    let log_path = get_user_log_path();

    // Ensure the parent directory exists before creating the file
    if let Some(parent) = log_path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        eprintln!(
            "Warning: Failed to create log directory '{}': {e}",
            parent.display()
        );
        return;
    }

    let log_file = match OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        Ok(file) => file,
        Err(e) => {
            eprintln!(
                "Warning: Failed to open log file '{}': {e}",
                log_path.display()
            );
            return;
        }
    };

    Builder::from_default_env()
        .target(Target::Pipe(Box::new(log_file)))
        .filter_level(determine_level_filter(parsed_inputs.verbosity))
        .init();
}

fn determine_level_filter(verbosity: LogVerbosity) -> LevelFilter {
    match verbosity {
        LogVerbosity::Off => LevelFilter::Off,
        LogVerbosity::Error => LevelFilter::Error,
        LogVerbosity::Warn => LevelFilter::Warn,
        LogVerbosity::Info => LevelFilter::Info,
        LogVerbosity::Debug => LevelFilter::Debug,
    }
}

fn get_user_log_path() -> PathBuf {
    let mut base_dir = dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base_dir.push("tem");
    base_dir.push("app.log");
    base_dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn determine_level_filter_maps_all_variants() {
        assert_eq!(determine_level_filter(LogVerbosity::Off), LevelFilter::Off);
        assert_eq!(
            determine_level_filter(LogVerbosity::Error),
            LevelFilter::Error
        );
        assert_eq!(
            determine_level_filter(LogVerbosity::Warn),
            LevelFilter::Warn
        );
        assert_eq!(
            determine_level_filter(LogVerbosity::Info),
            LevelFilter::Info
        );
        assert_eq!(
            determine_level_filter(LogVerbosity::Debug),
            LevelFilter::Debug
        );
    }

    #[test]
    fn get_user_log_path_ends_with_tem_app_log() {
        let log_path = get_user_log_path();
        assert!(log_path.ends_with(PathBuf::from("tem").join("app.log")));
    }

    #[test]
    fn initialize_logger_off_returns_without_error() {
        let cli = Cli::parse_from(["tem", "--verbosity", "off"]);
        initialize_logger(&cli);
    }
}
