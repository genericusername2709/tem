use clap::Parser;

use crate::{app::App, cli::Cli};

mod app;
mod cli;
mod filesystem;
mod text_input;
mod logger;
mod renderer;

#[tokio::main]
async fn main() {
    let parsed_inputs = Cli::parse();
    logger::initialize_logger(&parsed_inputs);
    let mut app = App::new(&parsed_inputs);
    app.run().await
}
