use clap::Parser;
use env_logger::{Builder, Target};
use std::{fs::OpenOptions, path::PathBuf};

use crate::{app::App, cli::Cli};

mod app;
mod cli;
mod filesystem;
mod renderer;

#[tokio::main]
async fn main() {
    initialize_logger().await;
    let mut app = App::new(Cli::parse());
    app.run().await
}

async fn initialize_logger() {
    let log_path = get_user_log_path();

    // Ensure the parent directory exists before creating the file
    if let Some(parent) = log_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .expect("Failed to create log directory");
    }

    let log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .expect("Failed to open log file");

    Builder::from_default_env()
        .target(Target::Pipe(Box::new(log_file)))
        .init();
}

fn get_user_log_path() -> PathBuf {
    let mut base_dir = dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base_dir.push("tem");
    base_dir.push("app.log");
    base_dir
}
