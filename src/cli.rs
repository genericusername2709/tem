use clap::{Parser, ValueEnum};

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogVerbosity {
    #[value(alias = "o")]
    Off,
    #[value(alias = "e")]
    Error,
    #[value(alias = "w")]
    Warn,
    #[value(alias = "i")]
    Info,
    #[value(alias = "d")]
    Debug,
}

#[derive(Parser, Debug)]
pub struct Cli {
    #[arg(short, long, help = "Start tem in the directory specified by the path")]
    pub path: Option<String>,

    #[arg(
        short,
        long,
        help = "Terminal emulator command used when opening a new terminal window (via 't')"
    )]
    pub term: Option<String>,

    #[arg(
        short,
        long,
        value_enum,
        help = "Verbosity level for logging to app.log",
        default_value_t = LogVerbosity::Warn
    )]
    pub verbosity: LogVerbosity,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verbosity_defaults_to_warn() {
        let cli = Cli::parse_from(["tem"]);
        assert_eq!(cli.verbosity, LogVerbosity::Warn);
    }

    #[test]
    fn verbosity_parses_full_names() {
        assert_eq!(
            Cli::parse_from(["tem", "--verbosity", "off"]).verbosity,
            LogVerbosity::Off
        );
        assert_eq!(
            Cli::parse_from(["tem", "--verbosity", "error"]).verbosity,
            LogVerbosity::Error
        );
        assert_eq!(
            Cli::parse_from(["tem", "--verbosity", "warn"]).verbosity,
            LogVerbosity::Warn
        );
        assert_eq!(
            Cli::parse_from(["tem", "--verbosity", "info"]).verbosity,
            LogVerbosity::Info
        );
        assert_eq!(
            Cli::parse_from(["tem", "--verbosity", "debug"]).verbosity,
            LogVerbosity::Debug
        );
    }

    #[test]
    fn verbosity_parses_single_letter_aliases() {
        assert_eq!(
            Cli::parse_from(["tem", "-v", "o"]).verbosity,
            LogVerbosity::Off
        );
        assert_eq!(
            Cli::parse_from(["tem", "-v", "e"]).verbosity,
            LogVerbosity::Error
        );
        assert_eq!(
            Cli::parse_from(["tem", "-v", "w"]).verbosity,
            LogVerbosity::Warn
        );
        assert_eq!(
            Cli::parse_from(["tem", "-v", "i"]).verbosity,
            LogVerbosity::Info
        );
        assert_eq!(
            Cli::parse_from(["tem", "-v", "d"]).verbosity,
            LogVerbosity::Debug
        );
    }

    #[test]
    fn cli_parses_path_and_term_flags() {
        let defaults = Cli::parse_from(["tem"]);
        assert_eq!(defaults.path, None);
        assert_eq!(defaults.term, None);

        let custom = Cli::parse_from(["tem", "-p", "/tmp/work", "-t", "kitty"]);
        assert_eq!(custom.path.as_deref(), Some("/tmp/work"));
        assert_eq!(custom.term.as_deref(), Some("kitty"));

        assert!(Cli::try_parse_from(["tem", "--new-window"]).is_err());
    }
}
