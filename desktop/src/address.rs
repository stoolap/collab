//! A window that shows a running group's own page at its Web address.
//! It has no command, no capability and no project: closing it stops nothing.

use std::net::TcpStream;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::Duration;

use collab::platform::paths::collab_home;
use collab::text::plain;
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Manager, Url, Webview, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use crate::notices::{self, Notifications};
use crate::projects::Projects;
use crate::remote::{self, Place};
use crate::{files, tabs, transport, unsaved};

#[cfg(any(test, target_os = "macos"))]
pub(crate) mod caption;
pub(crate) mod saved;

const REACH: Duration = Duration::from_secs(3);
const LOAD: Duration = Duration::from_secs(10);

type Loaded = Result<(), String>;

#[tauri::command]
pub(crate) async fn address_open(window: Webview, address: String, attempt: u64) -> Loaded {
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
pub(crate) fn address_cancel(window: Webview, attempt: u64) -> Loaded {
    transport::recent_page(&window)?;
    window.state::<Projects>().cancel_address(attempt);
    Ok(())
}

/// Remove the record only: an open window of this address stays.
#[tauri::command]
pub(crate) fn address_remove(window: Webview, address: String) -> Loaded {
    transport::recent_page(&window)?;
    collab_home().and_then(|home| saved::remove(&home, &address)).map_err(|error| error.to_string())?;
    transport::recent_changed(window.app_handle());
    Ok(())
}

/// Show the window only when its page is there, so that no failure leaves a blank one.
fn open(start: &Webview, address: &str, attempt: u64) -> Loaded {
    let origin = collab::web::address(address).map_err(|error| error.to_string())?;
    let url = Url::parse(&origin).map_err(|error| error.to_string())?;
    let app = start.app_handle();
    let projects = app.state::<Projects>();
    // Closing the start window cancels too.
    let cancelled = || projects.address_cancelled(attempt) || tabs::page(app, start.label()).is_none();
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
    let window = load(
        app,
        Site {
            home: url.clone(),
            name,
            ssh: None,
            rule: |_, _, _| None,
            #[cfg(target_os = "macos")]
            caption: caption::State::default(),
        },
    )?;
    if cancelled() {
        let _ = tabs::close(&window);
        return Ok(());
    }
    projects.address_loaded(url, &window);
    keep(app, &origin);
    projects.focus(&window).map_err(|error| error.to_string())
}

/// What an address window shows.
pub(crate) struct Site {
    pub home: Url,
    /// The site's name in notifications.
    pub name: String,
    /// The group of an SSH window. Its title ends with the host as saved, not with the forward's address.
    pub ssh: Option<Place>,
    /// Whether the window may go to a page, or None when only the page's site decides.
    pub rule: fn(&AppHandle, &str, &Url) -> Option<bool>,
    #[cfg(target_os = "macos")]
    pub caption: caption::State,
}

/// A hidden window whose page is there. A failure leaves no window.
pub(crate) fn load(app: &AppHandle, site: Site) -> Result<Webview, String> {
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
        let _ = tabs::close(&window);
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

/// The project that a page's title names. The title is data of the host.
fn page_name(title: &str) -> Option<String> {
    const TITLE_CHARS: usize = 120;
    let title = title.trim();
    // The group's initial title is a placeholder until the project arrives.
    if title == "collab" {
        return None;
    }
    let project = plain(title.strip_suffix(" · collab").unwrap_or(title), TITLE_CHARS).replace('\n', "");
    Some(project.trim().to_owned()).filter(|project| !project.is_empty())
}

fn address_title(host: &str, title: &str) -> String {
    page_name(title).map_or_else(|| host.to_owned(), |project| format!("{project} — {host}"))
}

pub(crate) fn window(app: &AppHandle, label: &str, site: Site, load: Sender<Loaded>) -> tauri::Result<Webview> {
    #[cfg(target_os = "macos")]
    let caption = site.caption;
    let Site { home, name, ssh, rule, .. } = site;
    let host = match (home.host_str(), home.port_or_known_default()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        _ => name.clone(),
    };
    let mut config = transport::window_config(app);
    config.label = label.to_owned();
    config.url = WebviewUrl::External(home.clone());
    config.visible = false;
    config.title = ssh.as_ref().map_or_else(|| host.clone(), |place| place.title(None));
    let title_home = home.clone();
    #[cfg(target_os = "macos")]
    let title_state = caption.clone();
    let (denied, origin, page) = (load.clone(), home.clone(), home);
    let (ui, from_window) = (app.clone(), label.to_owned());
    #[cfg(target_os = "macos")]
    let (navigation, document) = (caption.clone(), caption.clone());
    let builder = WebviewWindowBuilder::from_config(app, &config)?
        .initialization_script_for_all_frames(transport::context_menu_script())
        .initialization_script(include_str!("../address-notice.js"));
    #[cfg(target_os = "macos")]
    let builder = builder.initialization_script(include_str!("../address-caption.js"));
    let builder = builder
        .on_navigation(move |url| {
            #[cfg(target_os = "macos")]
            if url.scheme() == caption::SCHEME {
                caption::signal(&navigation, &ui, &from_window, &origin, url);
                return false;
            }
            if url.scheme() == notices::SCHEME {
                Notifications::page(&ui, &from_window, &name, url);
                return false;
            }
            // A dropped file is not a redirect from the remote host.
            if url.scheme() == "file" {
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
        .on_page_load(move |_window, payload| {
            #[cfg(target_os = "macos")]
            if payload.event() == PageLoadEvent::Started {
                caption::started(&document, _window.as_ref());
            }
            if payload.event() == PageLoadEvent::Finished && same_site(payload.url(), &page) {
                #[cfg(target_os = "macos")]
                caption::finished(&document, _window.as_ref(), payload.url(), &load);
                #[cfg(not(target_os = "macos"))]
                let _ = load.send(Ok(()));
            }
        })
        .on_document_title_changed(move |window, title| {
            // Only the group's own page names its project.
            if !window.url().is_ok_and(|url| same_site(&url, &title_home)) {
                return;
            }
            let title = match &ssh {
                Some(place) => remote::named(window.app_handle(), window.label(), place, page_name(&title).as_deref()),
                None => Some(address_title(&host, &title)),
            };
            let Some(title) = title else { return };
            let renamed = tabs::retitle(window.as_ref(), &title);
            #[cfg(not(target_os = "linux"))]
            if renamed.is_ok() {
                #[cfg(target_os = "macos")]
                title_state.publish(window.as_ref(), &title_home, &title);
                Notifications::projects_changed(window.app_handle());
            }
            if let Err(error) = renamed {
                eprintln!("Could not name the Collab address window: {error}");
            }
        });
    let window = builder.build()?.as_ref().clone();
    #[cfg(target_os = "macos")]
    {
        crate::caption::exclude_from_window_list(&window.window())?;
        crate::menu::watch_focus(&window);
        crate::caption::watch(&window, move || caption.active());
    }
    let closing = window.clone();
    window.window().on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let window = closing.clone();
            unsaved::guard(closing.app_handle(), closing.label(), vec![closing.clone()], move || {
                if let Err(error) = tabs::close(&window) {
                    eprintln!("Could not close the Collab address window: {error}");
                }
            });
        }
    });
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::address_title;

    #[test]
    fn an_address_shows_only_the_project_and_host() {
        let host = "localhost:8377";
        assert_eq!(address_title(host, ""), host);
        assert_eq!(address_title(host, "collab"), host);
        assert_eq!(address_title(host, "collab · collab"), "collab — localhost:8377");
        assert_eq!(address_title(host, "a\u{202e}\nb\r\u{1b} · collab"), "ab — localhost:8377");
        assert_eq!(address_title(host, &format!("{} · collab", "ğ".repeat(118))), format!("{} — {host}", "ğ".repeat(118)));
        assert_eq!(address_title(host, &"ğ".repeat(130)), format!("{} — {host}", "ğ".repeat(120)));
    }
}
