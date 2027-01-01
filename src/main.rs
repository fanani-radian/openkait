#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod server;

use std::{error::Error, path::PathBuf};
use tokio::runtime::Runtime;

fn data_path() -> Result<PathBuf, Box<dyn Error>> {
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
    let (listener, app, url) = runtime.block_on(server::start(data_path()?))?;
    let headless = !cfg!(windows) || std::env::args().any(|arg| arg == "--headless");

    if headless {
        println!("OpenKAIT: {url}");
        runtime.block_on(async {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = tokio::signal::ctrl_c().await;
                })
                .await
        })?;
        return Ok(());
    }

    #[cfg(windows)]
    {
        runtime.spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                eprintln!("{error}");
            }
        });
        desktop(url)?;
    }

    Ok(())
}

#[cfg(windows)]
fn desktop(url: String) -> Result<(), Box<dyn Error>> {
    use tao::{
        dpi::LogicalSize,
        event::{Event, WindowEvent},
        event_loop::{ControlFlow, EventLoop},
        window::WindowBuilder,
    };
    use wry::WebViewBuilder;

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("OpenKAIT")
        .with_inner_size(LogicalSize::new(1120.0, 760.0))
        .with_min_inner_size(LogicalSize::new(360.0, 480.0))
        .build(&event_loop)?;
    let origin = url.split('#').next().unwrap_or(&url).to_owned();
    let initial_url = url.clone();
    let webview = WebViewBuilder::new()
        .with_url(&url)
        .with_navigation_handler(move |target| target == origin || target == initial_url)
        .build(&window)?;

    event_loop.run(move |event, _, control| {
        let _keep_alive = (&webview, &window);
        *control = ControlFlow::Wait;
        if let Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } = event
        {
            *control = ControlFlow::Exit;
        }
    });
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}
