//! A window that shows a running group's own page at its Web address.
//! It has no command, no capability and no project: closing it stops nothing.

use std::net::TcpStream;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::Duration;

use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::projects::Projects;
use crate::{files, transport};

const REACH: Duration = Duration::from_secs(3);
const LOAD: Duration = Duration::from_secs(10);

type Loaded = Result<(), String>;

#[tauri::command]
pub(crate) async fn address_open(window: WebviewWindow, address: String) -> Loaded {
    transport::recent_page(&window)?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || open(&app, &address)).await.map_err(|error| error.to_string())?
}

/// Show the window only when its page is there, so that no failure leaves a blank one.
fn open(app: &AppHandle, address: &str) -> Loaded {
    let origin = collab::web::address(address).map_err(|error| error.to_string())?;
    let url = Url::parse(&origin).map_err(|error| error.to_string())?;
    let projects = app.state::<Projects>();
    if let Some(window) = projects.address_window(app, &url) {
        return projects.focus(&window).map_err(|error| error.to_string());
    }
    if !reach(&url) {
        return Err(format!("Nothing answers at {origin}. Start the SSH forward or the group, then try again."));
    }
    let (load, loaded) = channel();
    let (send, built) = channel();
    let ui = app.clone();
    app.run_on_main_thread(move || {
        let _ = send.send(ui.state::<Projects>().open_address(&ui, &url, load));
    })
    .map_err(|error| error.to_string())?;
    let window = built.recv().map_err(|_| "Collab is quitting")?.map_err(|error| error.to_string())?;
    let loaded = loaded.recv_timeout(LOAD).unwrap_or_else(|_| Err(format!("The page at {origin} did not load. Try again.")));
    match loaded {
        Ok(()) => projects.focus(&window).map_err(|error| error.to_string()),
        Err(error) => {
            projects.destroyed(window.label());
            let _ = window.destroy();
            Err(error)
        }
    }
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

pub(crate) fn window(app: &AppHandle, label: &str, home: &Url, load: Sender<Loaded>) -> tauri::Result<WebviewWindow> {
    let mut config = app.config().app.windows[0].clone();
    config.label = label.to_owned();
    config.url = WebviewUrl::External(home.clone());
    config.visible = false;
    let site = home.as_str().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_owned();
    config.title.clone_from(&site);
    let (denied, origin, page) = (load.clone(), home.clone(), home.clone());
    WebviewWindowBuilder::from_config(app, &config)?
        .on_navigation(move |url| {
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
        .build()
}
