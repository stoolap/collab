#![cfg_attr(windows, windows_subsystem = "windows")]

mod address;
#[cfg(target_os = "macos")]
mod caption;
#[cfg(all(unix, feature = "trial-console"))]
mod console;
#[cfg(unix)]
mod docker;
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
mod file_menu;
mod files;
#[cfg(any(test, target_os = "macos"))]
mod help;
mod launch;
mod lifecycle;
#[cfg(target_os = "macos")]
mod macos_help;
#[cfg(target_os = "macos")]
mod menu;
mod notices;
mod page_requests;
mod placement;
mod projects;
mod recent;
mod remote;
mod ssh;
mod switcher;
mod tabs;
mod terminal_cli;
#[cfg(target_os = "macos")]
mod terminate;
mod transport;
mod unsaved;
#[cfg(any(test, not(target_os = "linux")))]
mod update;

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use collab::runtime::askpass;
use tauri::{AppHandle, Manager, RunEvent};

fn main() -> tauri::Result<()> {
    let mut args = std::env::args_os();
    if askpass::is_helper(args.next().as_deref()) {
        let prompt = args.next().unwrap_or_default();
        let answered = askpass::helper(&prompt.to_string_lossy());
        std::process::exit(i32::from(answered != std::process::ExitCode::SUCCESS));
    }
    #[cfg(windows)]
    if let Some(click) = launch::NoticeClick::argument(std::env::args_os().skip(1)) {
        if let Some(click) = click {
            let _ = collab::platform::ipc::desktop::endpoint().and_then(|endpoint| launch::activate(&endpoint, click));
        }
        return Ok(());
    }
    let package = if cfg!(feature = "packaged") {
        // Do not hold the executable open with a dialog during installation.
        let package = collab::platform::package::Package::at(&lifecycle::installed_cli()?)?;
        let running = package.running()?;
        Some((package, running))
    } else {
        None
    };
    #[cfg(all(not(test), target_os = "linux"))]
    let _package = package;
    #[cfg(any(test, not(target_os = "linux")))]
    let mut package = package;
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
    if let Err(error) = lifecycle::prepare_runtime() {
        return show_launch_error(&error);
    }
    let mut initial = Some(project);
    let server = Arc::new(Mutex::new(None));
    let setup_server = server.clone();
    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    #[cfg(any(test, not(target_os = "linux")))]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    let app = transport::builder(builder)
        .manage(projects::Projects::default())
        .manage(notices::Notifications::default())
        .setup(move |app| {
            #[cfg(any(test, not(target_os = "linux")))]
            app.manage(update::Updates::new(package.take(), app.config()));
            #[cfg(target_os = "macos")]
            menu::setup(app.handle())?;
            let listener = set_up(app.handle(), owner)?;
            app.manage(ssh::Hosts::new()?);
            app.manage(lifecycle::find_search_path(app.handle())?);
            *setup_server.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
            Ok(())
        })
        .build(tauri::tauri_build_context!())?;
    let code = app.run_return(move |app, event| match event {
        RunEvent::Ready => {
            if let Some(project) = initial.take()
                && (!matches!(project, Ok(None)) || tabs::pages(app).is_empty())
            {
                show_project(app, project);
            }
            // The trial has no other way in yet.
            #[cfg(all(unix, feature = "trial-console"))]
            tabs::later(app, |app| {
                if let Err(error) = console::open(app) {
                    eprintln!("Could not open a Collab terminal: {error}");
                }
            });
            #[cfg(any(test, not(target_os = "linux")))]
            update::Updates::start(app, update::FIRST_CHECK, update::CHECK_EVERY);
        }
        RunEvent::ExitRequested { code, api, .. } => {
            tabs::tip::dismiss(app);
            #[cfg(any(test, not(target_os = "linux")))]
            if app.state::<update::Updates>().installing() {
                api.prevent_exit();
                return;
            }
            if code.is_some() {
                notices::Notifications::clear(app);
            }
            app.state::<projects::Projects>().exit_requested(app, code, &api);
        }
        RunEvent::Exit => {
            #[cfg(any(test, not(target_os = "linux")))]
            app.state::<update::Updates>().stop();
            app.state::<collab::platform::search_path::Search>().stop();
            #[cfg(all(unix, feature = "trial-console"))]
            console::stop(app);
            app.state::<terminal_cli::Terminal>().stop();
            app.state::<ssh::Hosts>().stop();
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
        RunEvent::Reopen { has_visible_windows: false, .. } => show_window(app),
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
    #[cfg(not(target_os = "linux"))]
    notices::Notifications::setup(app);
    #[cfg(target_os = "macos")]
    terminate::install(app)?;
    let handle = app.clone();
    launch::Server::start(owner, move |request| queue_launch(&handle, request))
}

fn queue_launch(handle: &AppHandle, request: launch::Request) -> bool {
    let app = handle.clone();
    !handle.state::<projects::Projects>().quitting()
        && handle
            .run_on_main_thread(move || match request {
                launch::Request::Open(Some(project)) => show_project(&app, Ok(Some(project))),
                launch::Request::Open(None) => show_window(&app),
                #[cfg(windows)]
                launch::Request::Activate(click) => notices::Notifications::activate_click(&app, click),
                #[cfg(all(test, not(windows)))]
                launch::Request::Activate(_) => {}
            })
            .is_ok()
}

fn show_project(app: &AppHandle, project: io::Result<Option<PathBuf>>) {
    tabs::later(app, |app| {
        if let Err(error) = app.state::<projects::Projects>().open(app, project) {
            eprintln!("Could not open a Collab tab: {error}");
        }
    });
}

pub(crate) fn show_projects(app: &AppHandle) {
    show_project(app, Ok(None));
}

/// Bring the window back with the tabs that it has.
pub(crate) fn show_window(app: &AppHandle) {
    if !app.state::<projects::Projects>().quitting() && !tabs::window::raise(app) {
        show_projects(app);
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
    fn only_the_tab_row_may_move_a_mac_window_and_theme_a_windows_one() {
        use tauri::utils::{
            acl::{ExecutionContext, get_capabilities, resolved::Resolved},
            platform::Target,
        };

        let context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
        assert!(context.config().app.security.capabilities.is_empty());
        let manifests = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/acl-manifests.json"))).unwrap();
        let capabilities = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/capabilities.json"))).unwrap();
        let capabilities = get_capabilities(context.config(), capabilities, None).unwrap();
        for (target, commands) in [
            (Target::Linux, &[][..]),
            (Target::Windows, &["plugin:window|set_theme"]),
            (Target::MacOS, &["plugin:window|start_dragging", "plugin:window|internal_toggle_maximize"]),
        ] {
            let resolved = Resolved::resolve(&manifests, capabilities.clone(), target).unwrap();
            assert_eq!(resolved.allowed_commands.len(), commands.len());
            for command in commands {
                let [scope] = &resolved.allowed_commands[*command][..] else { panic!("Expected just one scope for {command}") };
                assert!(matches!(scope.context, ExecutionContext::Local));
                assert_eq!(scope.webviews.iter().map(|label| label.as_str()).collect::<Vec<_>>(), ["tabs"]);
                assert!(scope.windows.is_empty(), "a right of the window would go to every page in it, also to a group's own page");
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
