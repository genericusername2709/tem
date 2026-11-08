use clap::Parser;

#[derive(Parser, Debug)]
pub struct Cli {
    #[arg(short, long, help = "Start tem in the directory specified by the path")]
    pub path: Option<String>,

    #[arg(
        short,
        long,
        default_value_t = false,
        help = "If set, opens a new OS Window in the specified terminal, \
        instead of running the TUI in the current terminal"
    )]
    new_window: bool,

    #[arg(
        short,
        long,
        help = "Only supported along with new-window argument, when set this command is used to run open a new window, ensure this supports specification of a command to run using the -c flag."
    )]
    term: Option<String>,
}
