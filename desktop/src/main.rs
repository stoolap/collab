#[cfg(target_os = "macos")]
mod caption;
mod files;
mod launch;
mod lifecycle;
mod notices;
mod projects;
mod recent;
mod startup;
mod terminal;
#[cfg(target_os = "macos")]
mod terminate;
mod transport;

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use tauri::{AppHandle, Manager, RunEvent, WindowEvent};

fn main() -> tauri::Result<()> {
    let project = lifecycle::project_argument();
    let path = match &project {
        Ok(path) => path.as_deref(),
        Err(error) => return show_launch_error(error),
    };
    let owner = match collab::platform::ipc::desktop::endpoint().and_then(|endpoint| launch::start(&endpoint, path)) {
        Ok(launch::Launch::Owner(owner)) => owner,
        Ok(launch::Launch::Forwarded) => return Ok(()),
        Ok(launch::Launch::Rejected) => {
            eprintln!("The running Collab app did not accept the request. It may be quitting.");
            std::process::exit(1);
        }
        Err(error) => return show_launch_error(&error),
    };
    let search = match lifecycle::prepare_runtime() {
        Ok(search) => Arc::new(search),
        Err(error) => return show_launch_error(&error),
    };
    let setup_search = search.clone();
    let mut initial = Some(project);
    let server = Arc::new(Mutex::new(None));
    let setup_server = server.clone();
    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    let app = transport::builder(builder)
        .manage(projects::Projects::default())
        .manage(notices::Notifications::default())
        .setup(move |app| {
            // Tauri panics on this error: RunEvent::Exit does not come
            let listener = set_up(app.handle(), owner).inspect_err(|_| setup_search.stop())?;
            *setup_server.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
            Ok(())
        })
        .build(tauri::tauri_build_context!())?;
    let code = app.run_return(move |app, event| match event {
        RunEvent::Ready => {
            if let Some(project) = initial.take()
                && (!matches!(project, Ok(None)) || app.webview_windows().is_empty())
            {
                show_project(app, project);
            }
        }
        RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } => {
            notices::Notifications::retire(app, &label);
            app.state::<projects::Projects>().destroyed(&label);
        }
        RunEvent::ExitRequested { code, api, .. } => {
            if code.is_some() {
                notices::Notifications::clear(app);
            }
            app.state::<projects::Projects>().exit_requested(app, code, &api);
        }
        RunEvent::Exit => {
            search.stop();
            notices::Notifications::stop(app);
        }
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            for path in urls.into_iter().filter_map(|url| url.to_file_path().ok()) {
                if matches!(initial, Some(Ok(None))) {
                    initial = None;
                }
                show_project(app, Ok(Some(path)));
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { has_visible_windows: false, .. } => show_project(app, Ok(None)),
        _ => {}
    });
    let listener = server.lock().unwrap_or_else(PoisonError::into_inner).take();
    drop(listener);
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn set_up(app: &AppHandle, owner: collab::platform::ipc::desktop::Owner) -> io::Result<launch::Server> {
    #[cfg(target_os = "windows")]
    notices::Notifications::setup(app);
    #[cfg(target_os = "macos")]
    terminate::install(app)?;
    let handle = app.clone();
    launch::Server::start(owner, move |project| queue_project(&handle, project))
}

fn queue_project(handle: &AppHandle, project: Option<PathBuf>) -> bool {
    let app = handle.clone();
    !handle.state::<projects::Projects>().quitting() && handle.run_on_main_thread(move || show_project(&app, Ok(project))).is_ok()
}

fn show_project(app: &AppHandle, project: io::Result<Option<PathBuf>>) {
    if let Err(error) = app.state::<projects::Projects>().open(app, project) {
        eprintln!("Could not open a Collab window: {error}");
    }
}

#[cfg(target_os = "linux")]
fn show_launch_error(error: &io::Error) -> tauri::Result<()> {
    use gtk::prelude::*;
    if gtk::init().is_ok() {
        let dialog =
            gtk::MessageDialog::new(None::<&gtk::Window>, gtk::DialogFlags::MODAL, gtk::MessageType::Error, gtk::ButtonsType::Close, &error.to_string());
        dialog.set_title("Could not open Collab");
        dialog.run();
        dialog.close();
    }
    Err(io::Error::new(error.kind(), error.to_string()).into())
}

#[cfg(not(target_os = "linux"))]
fn show_launch_error(error: &io::Error) -> tauri::Result<()> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
    let message = error.to_string();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            app.dialog().message(message).title("Could not open Collab").kind(MessageDialogKind::Error).show(move |_| handle.exit(1));
            Ok(())
        })
        .run(tauri::tauri_build_context!())?;
    Err(io::Error::new(error.kind(), error.to_string()).into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn caption_only_allows_drag_and_zoom_from_the_local_mac_window() {
        use tauri::utils::{
            acl::{ExecutionContext, get_capabilities, resolved::Resolved},
            platform::Target,
        };

        let context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
        assert!(context.config().app.security.capabilities.is_empty());
        let manifests = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/acl-manifests.json"))).unwrap();
        let capabilities = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/capabilities.json"))).unwrap();
        let capabilities = get_capabilities(context.config(), capabilities, None).unwrap();
        for target in [Target::Linux, Target::Windows, Target::MacOS] {
            let resolved = Resolved::resolve(&manifests, capabilities.clone(), target).unwrap();
            if target == Target::MacOS {
                assert_eq!(resolved.allowed_commands.len(), 2);
                for command in ["plugin:window|start_dragging", "plugin:window|internal_toggle_maximize"] {
                    let [scope] = &resolved.allowed_commands[command][..] else { panic!("Expected just one scope for {command}") };
                    assert!(matches!(scope.context, ExecutionContext::Local));
                    assert_eq!(scope.windows.iter().map(|label| label.as_str()).collect::<Vec<_>>(), ["main", "project-*"]);
                    assert!(scope.webviews.is_empty());
                }
            } else {
                assert!(resolved.allowed_commands.is_empty());
            }
        }
    }

    #[test]
    fn the_window_bundles_the_web_page_without_loading_a_remote_origin() {
        let context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
        let window = &context.config().app.windows[0];
        assert!(window.decorations);
        assert!(matches!(&window.url, tauri::WebviewUrl::App(path) if path == std::path::Path::new("shell.html")));
        let assets = context.assets();
        let live = assets.get(&"/live.html".into()).unwrap();
        let live = std::str::from_utf8(&live).unwrap();
        let script = live.split_once(" src=\"").unwrap().1.split_once('"').unwrap().0;
        assert!(script.starts_with("/assets/") && assets.get(&script.into()).is_some());
        assert!(assets.get(&"/shell.html".into()).is_some());
    }
}
