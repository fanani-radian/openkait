use crate::{
    data_path,
    folders::{Folders, Slot},
    server,
};
use serde::Deserialize;
use std::{
    error::Error,
    sync::{Arc, Mutex},
};
use tao::{
    dpi::LogicalSize,
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use tokio::runtime::Runtime;
use wry::{NewWindowResponse, PageLoadEvent, WebViewBuilder};

#[derive(Deserialize)]
struct Request {
    token: String,
    #[serde(flatten)]
    command: Command,
}

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum Command {
    Start,
    PickFolder { slot: Slot },
    WorkspaceReady,
    OpenReceiptFolder { id: uuid::Uuid },
}

enum DesktopEvent {
    Command(Request),
    SplashLoaded,
    ChatPageLoaded,
    OpenWorkspace,
    OpeningWorkspace,
    Started(String),
    Failed,
}

pub fn run(runtime: Runtime) -> Result<(), Box<dyn Error>> {
    let event_loop = EventLoopBuilder::<DesktopEvent>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("OpenKAIT")
        .with_inner_size(LogicalSize::new(1080.0, 760.0))
        .with_min_inner_size(LogicalSize::new(360.0, 480.0))
        .build(&event_loop)?;
    let startup_token = uuid::Uuid::new_v4().to_string();
    let startup = include_str!("../ui/setup.html").replace("__STARTUP_TOKEN__", &startup_token);
    let smoke_test = std::env::args().any(|arg| arg == "--smoke-test");
    let proxy = event_loop.create_proxy();
    let ipc = proxy.clone();
    let loading = proxy.clone();
    let workspace_url = Arc::new(Mutex::new(None::<String>));
    let navigation = Arc::clone(&workspace_url);
    let webview = WebViewBuilder::new()
        .with_html(startup)
        .with_background_color((250, 249, 247, 255))
        .with_navigation_handler(move |target| {
            if target == "about:blank" {
                return true;
            }
            navigation
                .lock()
                .ok()
                .and_then(|url| url.clone())
                .is_some_and(|url| {
                    target == url || url.split_once('#').is_some_and(|(home, _)| target == home)
                })
        })
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Finished) {
                let event = if url == "about:blank" {
                    DesktopEvent::SplashLoaded
                } else {
                    DesktopEvent::ChatPageLoaded
                };
                let _ = loading.send_event(event);
            }
        })
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_ipc_handler(move |request| {
            if let Ok(message) = serde_json::from_str::<Request>(request.body()) {
                let _ = ipc.send_event(DesktopEvent::Command(message));
            }
        })
        .build(&window)?;
    let folders = Folders::default();
    let mut starting = false;
    let mut opened = false;
    let mut phase = "start";

    event_loop.run(move |event, _, control| {
        *control = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control = ControlFlow::Exit;
            }
            Event::NewEvents(StartCause::Init) => {
                let _ = proxy.send_event(DesktopEvent::Command(Request {
                    token: startup_token.clone(),
                    command: Command::Start,
                }));
            }
            Event::UserEvent(DesktopEvent::SplashLoaded) if !opened => {
                let _ = webview.evaluate_script(&format!("window.openKaitSetup?.('{phase}')"));
            }
            Event::UserEvent(DesktopEvent::ChatPageLoaded) if smoke_test => {
                eprintln!("WebView2 finished navigating.");
            }
            Event::UserEvent(DesktopEvent::Command(Request { token, command })) => match command {
                Command::Start if token == startup_token && !starting && !opened => {
                    let ready = workspace_url.lock().expect("workspace URL").is_some();
                    if ready {
                        let _ = proxy.send_event(DesktopEvent::OpenWorkspace);
                        return;
                    }
                    starting = true;
                    phase = "start";
                    let _ = webview.evaluate_script("window.openKaitSetup?.('start')");
                    let proxy = proxy.clone();
                    let folders = folders.clone();
                    runtime.spawn(async move {
                        let path = match data_path() {
                            Ok(path) => path,
                            Err(error) => {
                                eprintln!("OpenKAIT startup: {error}");
                                let _ = proxy.send_event(DesktopEvent::Failed);
                                return;
                            }
                        };
                        let _ = proxy.send_event(DesktopEvent::OpeningWorkspace);
                        match server::start(path, folders).await {
                            Ok((listener, app, url)) => {
                                let _ = proxy.send_event(DesktopEvent::Started(url));
                                if let Err(error) = axum::serve(listener, app).await {
                                    eprintln!("OpenKAIT server: {error}");
                                }
                            }
                            Err(error) => {
                                eprintln!("OpenKAIT startup: {error}");
                                let _ = proxy.send_event(DesktopEvent::Failed);
                            }
                        }
                    });
                }
                Command::WorkspaceReady | Command::PickFolder { .. } | Command::OpenReceiptFolder { .. } if opened => {
                    let authenticated = workspace_url
                        .lock()
                        .expect("workspace URL")
                        .as_deref()
                        .and_then(|url| url.split_once('#'))
                        .is_some_and(|(_, session)| token == session);
                    if !authenticated {
                        return;
                    }
                    match command {
                        Command::WorkspaceReady => {
                            if smoke_test {
                                *control = ControlFlow::Exit;
                            }
                        }
                        Command::OpenReceiptFolder { id } => {
                            let opened = open_receipt_folder(id);
                            let _ = webview.evaluate_script(&format!(
                                "window.dispatchEvent(new CustomEvent('openkait-receipt-folder', {{detail: {opened}}}))"
                            ));
                        }
                        Command::PickFolder { slot } => {
                            let title = match slot {
                                Slot::Source => "Choose the folder with your PDFs",
                                Slot::Output => "Choose where to save organized copies",
                            };
                            if let Some(folder) = rfd::FileDialog::new()
                                .set_title(title)
                                .set_parent(&window)
                                .pick_folder()
                            {
                                folders.select(slot, folder);
                            }
                            let _ = webview.evaluate_script(
                                "window.dispatchEvent(new Event('openkait-folder-picked'))",
                            );
                        }
                        Command::Start => {}
                    }
                }
                _ => {}
            },
            Event::UserEvent(DesktopEvent::OpeningWorkspace) => {
                phase = "workspace";
                let _ = webview.evaluate_script("window.openKaitSetup?.('workspace')");
            }
            Event::UserEvent(DesktopEvent::Started(url)) => {
                starting = false;
                phase = "ready";
                *workspace_url.lock().expect("workspace URL") = Some(url);
                let _ = webview.evaluate_script("window.openKaitSetup?.('ready')");
                let advance = proxy.clone();
                runtime.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    let _ = advance.send_event(DesktopEvent::OpenWorkspace);
                });
            }
            Event::UserEvent(DesktopEvent::OpenWorkspace) if !opened => {
                let url = workspace_url.lock().expect("workspace URL").clone();
                if let Some(url) = url {
                    opened = webview.load_url(&url).is_ok();
                    if smoke_test {
                        eprintln!("WebView2 accepted chat navigation: {opened}");
                        if !opened {
                            *control = ControlFlow::ExitWithCode(1);
                        }
                    }
                    if !opened {
                        phase = "failed";
                        let _ = webview.evaluate_script("window.openKaitSetup?.('failed')");
                    }
                }
            }
            Event::UserEvent(DesktopEvent::Failed) => {
                starting = false;
                phase = "failed";
                let _ = webview.evaluate_script("window.openKaitSetup?.('failed')");
                if smoke_test {
                    *control = ControlFlow::ExitWithCode(1);
                }
            }
            _ => {}
        }
    });
}

fn open_receipt_folder(id: uuid::Uuid) -> bool {
    data_path()
        .ok()
        .and_then(|path| {
            rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()
        })
        .and_then(|db| server::receipt_output(&db, id))
        .is_some_and(|path| {
            std::process::Command::new("explorer.exe")
                .arg(path)
                .spawn()
                .is_ok()
        })
}
