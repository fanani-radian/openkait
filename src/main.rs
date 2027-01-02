#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod agent;
#[cfg(windows)]
mod desktop;
mod examples;
mod folders;
mod jobs;
mod server;

use std::{error::Error, path::PathBuf};
use tokio::runtime::Runtime;

fn data_path() -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    let directory = if let Some(path) = std::env::var_os("OPENKAIT_DATA_DIR") {
        PathBuf::from(path)
    } else if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is unavailable")?)
            .join("OpenKAIT")
    } else if let Some(path) = std::env::var_os("XDG_DATA_HOME") {
        PathBuf::from(path).join("openkait")
    } else {
        PathBuf::from(std::env::var_os("HOME").ok_or("HOME is unavailable")?)
            .join(".local/share/openkait")
    };
    std::fs::create_dir_all(&directory)?;
    Ok(directory.join("workspace.sqlite3"))
}

fn run() -> Result<(), Box<dyn Error>> {
    let runtime = Runtime::new()?;

    #[cfg(windows)]
    if !std::env::args().any(|argument| argument == "--headless") {
        return desktop::run(runtime);
    }

    let path = data_path().map_err(|error| -> Box<dyn Error> { error })?;
    let (listener, app, url) = runtime
        .block_on(server::start(path, Default::default()))
        .map_err(|error| -> Box<dyn Error> { error })?;
    println!("OpenKAIT: {url}");
    runtime.block_on(async {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await
    })?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}
