//! A window that shows a running group's own page at its Web address.
//! It has no command, no capability and no project: closing it stops nothing.

use std::net::TcpStream;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::Duration;

use collab::platform::paths::collab_home;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

use crate::notices::{self, Notifications};
use crate::projects::Projects;
use crate::{files, transport, unsaved};

pub(crate) mod saved;

const REACH: Duration = Duration::from_secs(3);
const LOAD: Duration = Duration::from_secs(10);

type Loaded = Result<(), String>;

#[tauri::command]
pub(crate) async fn address_open(window: WebviewWindow, address: String, attempt: u64) -> Loaded {
    transport::recent_page(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let opened = open(&window, &address, attempt);
        window.state::<Projects>().address_finished(attempt);
        opened
    })
    .await
    .map_err(|error| error.to_string())?
}

/// The attempt goes on until its next step, but it shows no window.
#[tauri::command]
pub(crate) fn address_cancel(window: WebviewWindow, attempt: u64) -> Loaded {
    transport::recent_page(&window)?;
    window.state::<Projects>().cancel_address(attempt);
    Ok(())
}

/// Remove the record only: an open window of this address stays.
#[tauri::command]
pub(crate) fn address_remove(window: WebviewWindow, address: String) -> Loaded {
    transport::recent_page(&window)?;
    collab_home().and_then(|home| saved::remove(&home, &address)).map_err(|error| error.to_string())?;
    transport::recent_changed(window.app_handle());
    Ok(())
}

/// Show the window only when its page is there, so that no failure leaves a blank one.
fn open(start: &WebviewWindow, address: &str, attempt: u64) -> Loaded {
    let origin = collab::web::address(address).map_err(|error| error.to_string())?;
    let url = Url::parse(&origin).map_err(|error| error.to_string())?;
    let app = start.app_handle();
    let projects = app.state::<Projects>();
    // Closing the start window cancels too.
    let cancelled = || projects.address_cancelled(attempt) || app.get_webview_window(start.label()).is_none();
    if let Some(window) = projects.address_window(app, &url) {
        keep(app, &origin);
        return projects.focus(&window).map_err(|error| error.to_string());
    }
    let reached = reach(&url);
    if cancelled() {
        return Ok(());
    }
    if !reached {
        return Err(format!("Nothing answers at {origin}. Start the SSH forward or the group, then try again."));
    }
    let name = url.as_str().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_owned();
    let window = load(app, Site { home: url.clone(), name, rule: |_, _, _| None })?;
    if cancelled() {
        let _ = window.destroy();
        return Ok(());
    }
    projects.address_loaded(url, &window);
    keep(app, &origin);
    projects.focus(&window).map_err(|error| error.to_string())
}

/// What an address window shows.
pub(crate) struct Site {
    pub home: Url,
    /// The window's title starts with it.
    pub name: String,
    /// Whether the window may go to a page, or None when only the page's site decides.
    pub rule: fn(&AppHandle, &str, &Url) -> Option<bool>,
}

/// A hidden window whose page is there. A failure leaves no window.
pub(crate) fn load(app: &AppHandle, site: Site) -> Result<WebviewWindow, String> {
    let origin = site.home.origin().ascii_serialization();
    let (load, loaded) = channel();
    let (send, built) = channel();
    let ui = app.clone();
    app.run_on_main_thread(move || {
        let _ = send.send(ui.state::<Projects>().open_address(&ui, site, load));
    })
    .map_err(|error| error.to_string())?;
    let window = built.recv().map_err(|_| "Collab is quitting")?.map_err(|error| error.to_string())?;
    let loaded = loaded.recv_timeout(LOAD).unwrap_or_else(|_| Err(format!("The page at {origin} did not load. Try again.")));
    if let Err(error) = loaded {
        let _ = window.destroy();
        return Err(error);
    }
    Ok(window)
}

/// The page is there, so a record that cannot be written must not fail the opening.
fn keep(app: &AppHandle, origin: &str) {
    if let Err(error) = collab_home().and_then(|home| saved::opened(&home, origin)) {
        eprintln!("Could not save a Collab address: {error}");
    }
    transport::recent_changed(app);
}

fn reach(url: &Url) -> bool {
    let (send, answer) = channel();
    let url = url.clone();
    // A name lookup has no time limit of its own.
    thread::spawn(move || {
        let answers = url.socket_addrs(|| None).is_ok_and(|all| all.iter().any(|address| TcpStream::connect_timeout(address, REACH).is_ok()));
        let _ = send.send(answers);
    });
    answer.recv_timeout(REACH).unwrap_or(false)
}

fn same_site(url: &Url, home: &Url) -> bool {
    // A blob: URL has the origin of the page that made it.
    url.scheme() == home.scheme() && url.origin() == home.origin()
}

pub(crate) fn window(app: &AppHandle, label: &str, site: Site, load: Sender<Loaded>) -> tauri::Result<WebviewWindow> {
    let Site { home, name: site, rule } = site;
    let mut config = app.config().app.windows[0].clone();
    config.label = label.to_owned();
    config.url = WebviewUrl::External(home.clone());
    config.visible = false;
    config.title.clone_from(&site);
    let (denied, origin, page) = (load.clone(), home.clone(), home);
    let (ui, from_window, from_site) = (app.clone(), label.to_owned(), site.clone());
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .initialization_script(include_str!("../address-notice.js"))
        .on_navigation(move |url| {
            if url.scheme() == notices::SCHEME {
                Notifications::page(&ui, &from_window, &from_site, url);
                return false;
            }
            if let Some(goes) = rule(&ui, &from_window, url) {
                return goes;
            }
            let stays = same_site(url, &origin);
            if !stays {
                // Only the first page's result is read.
                let to = url.host_str().unwrap_or(url.scheme());
                let from = origin.as_str().trim_end_matches('/');
                let _ = denied.send(Err(format!("{from} sends you to {to}. Collab cannot open an address behind another site's sign-in page.")));
            }
            stays
        })
        .on_new_window(|url, _| {
            if let Err(error) = files::browse(url.as_str()) {
                eprintln!("Could not open a link from a Collab address: {error}");
            }
            NewWindowResponse::Deny
        })
        .on_download(|_, _| false)
        .on_page_load(move |_, payload| {
            if payload.event() == PageLoadEvent::Finished && same_site(payload.url(), &page) {
                let _ = load.send(Ok(()));
            }
        })
        // The page writes its own title, so the address comes first.
        .on_document_title_changed(move |window, title| {
            if let Err(error) = window.set_title(&format!("{site} — {title}")) {
                eprintln!("Could not name the Collab address window: {error}");
            }
        })
        .build()?;
    let closing = window.clone();
    window.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let window = closing.clone();
            unsaved::guard(closing.app_handle(), closing.label(), vec![closing.clone()], move || {
                if let Err(error) = window.destroy() {
                    eprintln!("Could not close the Collab address window: {error}");
                }
            });
        }
    });
    Ok(window)
}
