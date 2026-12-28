//! A tab that shows a running group's own page at its Web address.
//! It has no command, no capability and no project: closing it stops nothing.

use std::net::TcpStream;
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::Duration;

use collab::harness::sign_in::DesktopReturn;
use collab::platform::paths::collab_home;
use collab::text::plain;
use tauri::webview::{NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, Manager, Url, Webview, WebviewUrl};

use crate::notices::{self, Notifications};
use crate::projects::Projects;
use crate::ssh::Hosts;
use crate::{files, page_requests, tabs, transport};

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

/// The attempt goes on until its next step, but it shows no page.
#[tauri::command]
pub(crate) fn address_cancel(window: Webview, attempt: u64) -> Loaded {
    transport::recent_page(&window)?;
    window.state::<Projects>().cancel_address(attempt);
    Ok(())
}

/// Remove the record only: an open tab of this address stays.
#[tauri::command]
pub(crate) fn address_remove(window: Webview, address: String) -> Loaded {
    transport::recent_page(&window)?;
    collab_home().and_then(|home| saved::remove(&home, &address)).map_err(|error| error.to_string())?;
    transport::recent_changed(window.app_handle());
    Ok(())
}

/// Bring the open tab of a saved address to the front. False when there is none.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
pub(crate) fn raise(app: &AppHandle, address: &str, start: Option<Webview>) -> bool {
    let page = Url::parse(address).ok().and_then(|url| app.state::<Projects>().address_window(app, &url));
    page.map(|page| raise_page(app, &page, address, start)).is_some()
}

fn raise_page(app: &AppHandle, page: &Webview, origin: &str, start: Option<Webview>) {
    keep(app, origin);
    tabs::raise_from(page, start);
}

/// Show the tab only when its page is there, so that no failure leaves a blank one. It takes the place of the list `start`.
fn open(start: &Webview, address: &str, attempt: u64) -> Loaded {
    let origin = collab::web::address(address).map_err(|error| error.to_string())?;
    let url = Url::parse(&origin).map_err(|error| error.to_string())?;
    let app = start.app_handle();
    let projects = app.state::<Projects>();
    // Closing the list cancels too.
    let cancelled = || projects.address_cancelled(attempt) || tabs::page(app, start.label()).is_none();
    if let Some(page) = projects.address_window(app, &url) {
        raise_page(app, &page, &origin, Some(start.clone()));
        return Ok(());
    }
    let reached = reach(&url);
    if cancelled() {
        return Ok(());
    }
    if !reached {
        return Err(format!("Nothing answers at {origin}. Start the SSH forward or the group, then try again."));
    }
    let name = url.as_str().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_owned();
    let page = load(app, Site { home: url.clone(), name, title: None, rule: |_, _, _| None })?;
    if cancelled() {
        tabs::close(&page);
        return Ok(());
    }
    projects.address_loaded(url, &page);
    keep(app, &origin);
    tabs::raise_from(&page, Some(start.clone()));
    Ok(())
}

/// The title of the page `label` that calls its project so. None when the last title stays.
type Titled = Box<dyn Fn(&AppHandle, &str, Option<&str>) -> Option<String> + Send>;

/// What a remote page shows.
pub(crate) struct Site {
    pub home: Url,
    /// The site's name in notifications.
    pub name: String,
    /// Its first title and the later ones, when they do not end with the address.
    pub title: Option<(String, Titled)>,
    /// Whether the tab may go to a page, or None when only the page's site decides.
    pub rule: fn(&AppHandle, &str, &Url) -> Option<bool>,
}

/// A loaded page that is not in the row yet. A failure leaves no page.
pub(crate) fn load(app: &AppHandle, site: Site) -> Result<Webview, String> {
    let origin = site.home.origin().ascii_serialization();
    let (load, loaded) = channel();
    let (send, built) = channel();
    let ui = app.clone();
    app.run_on_main_thread(move || {
        let _ = send.send(ui.state::<Projects>().open_address(&ui, site, load));
    })
    .map_err(|error| error.to_string())?;
    let page = built.recv().map_err(|_| "Collab is quitting")?.map_err(|error| error.to_string())?;
    let loaded = loaded.recv_timeout(LOAD).unwrap_or_else(|_| Err(format!("The page at {origin} did not load. Try again.")));
    if let Err(error) = loaded {
        tabs::close(&page);
        return Err(error);
    }
    Ok(page)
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

/// The log line for a link that did not open. The system's error can repeat the
/// link, and a query or a fragment can hold a secret, as a sign-in's state.
fn not_opened(url: &Url, error: &str) -> String {
    if url.query().is_some() || url.fragment().is_some() {
        return "Could not open a link from a Collab address in the browser.".into();
    }
    format!("Could not open a link from a Collab address: {error}")
}

/// Open a link of the page `label` in the person's browser. When the app itself
/// connected the tab, over SSH or to a container, the group's ChatGPT sign-in
/// returns to this computer, so the app first listens for that. It stops when
/// the connection ends or the tab closes: a container goes on without its tab.
fn open_link(app: &AppHandle, label: &str, port: Option<u16>, url: Url) {
    let browse = move |url: &Url| {
        if let Err(error) = files::browse(url.as_str()) {
            eprintln!("{}", not_opened(url, &error));
        }
    };
    let connected = |app: &AppHandle, label: &str| app.try_state::<Hosts>().is_some_and(|hosts| hosts.holds(label)) && tabs::has_tab(app, label);
    let Some(port) = port.filter(|_| DesktopReturn::takes(url.as_str()) && connected(app, label)) else { return browse(&url) };
    let (app, ui, label) = (app.clone(), app.clone(), label.to_owned());
    // The group's answer can take a moment, and the app must not wait for it.
    thread::spawn(move || {
        app.state::<Hosts>().sign_in_return.listen(url.as_str(), port, move || connected(&ui, &label));
        let _ = app.run_on_main_thread(move || browse(&url));
    });
}

pub(crate) fn page(app: &AppHandle, label: &str, site: Site, load: Sender<Loaded>) -> tauri::Result<Webview> {
    let Site { home, name, title, rule } = site;
    let host = match (home.host_str(), home.port_or_known_default()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        _ => name.clone(),
    };
    let mut config = transport::window_config(app);
    config.label = label.to_owned();
    config.url = WebviewUrl::External(home.clone());
    let (first_title, titled) = title.map_or_else(|| (host.clone(), None), |(first, titled)| (first, Some(titled)));
    // Only a tab that the app connected itself has titles of its own.
    #[cfg(target_os = "linux")]
    let connected = titled.is_some();
    let (opener, opened, port) = (app.clone(), label.to_owned(), home.port());
    let title_home = home.clone();
    let (denied, origin, page) = (load.clone(), home.clone(), home);
    let (ui, own) = (app.clone(), label.to_owned());
    let blank = tabs::window::blank(&tabs::window::get(app)?);
    let builder = WebviewBuilder::from_config(&config);
    #[cfg(target_os = "macos")]
    let builder = builder.initialization_script(include_str!("../pages/address-link.js"));
    let builder = builder
        .background_color(blank)
        .initialization_script_for_all_frames(transport::context_menu_script())
        .initialization_script(page_requests::SCRIPT)
        .initialization_script(include_str!("../pages/address-notice.js"))
        .on_navigation(move |url| {
            if page_requests::take(&ui, &own, url) {
                return false;
            }
            if url.scheme() == notices::SCHEME {
                Notifications::page(&ui, &own, &name, url, |view| view.url().is_ok_and(|url| same_site(&url, &origin)));
                return false;
            }
            // A dropped file is not a redirect from the remote host.
            if url.scheme() == "file" {
                return false;
            }
            if let Some(goes) = rule(&ui, &own, url) {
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
        .on_new_window(move |url, _| {
            open_link(&opener, &opened, port, url);
            NewWindowResponse::Deny
        })
        .on_download(|_, _| false)
        .on_page_load(move |view, payload| {
            if payload.event() == PageLoadEvent::Started {
                Notifications::set_page_waiting(&view, 0);
                tabs::remote_working(&view, false);
                tabs::fold::bar(&view, false);
            } else if payload.event() == PageLoadEvent::Finished && same_site(payload.url(), &page) {
                let _ = load.send(Ok(()));
            }
        })
        .on_document_title_changed(move |page, title| {
            // Only the group's own page names its project.
            if !page.url().is_ok_and(|url| same_site(&url, &title_home)) {
                return;
            }
            let title = match &titled {
                Some(titled) => titled(page.app_handle(), page.label(), page_name(&title).as_deref()),
                None => Some(address_title(&host, &title)),
            };
            if let Some(title) = title {
                tabs::retitle(&page, &title);
                #[cfg(not(target_os = "linux"))]
                Notifications::projects_changed(page.app_handle());
            }
        });
    let view = tabs::add(app, &first_title, builder, label)?;
    #[cfg(target_os = "linux")]
    if connected {
        no_error_page(&view)?;
    }
    Ok(view)
}

/// A page that loads itself again as its connection ends fails to load. WebKitGTK then loads its own error page,
/// which can take the place of the app's page for a lost connection. The last page stays until that one comes.
#[cfg(target_os = "linux")]
fn no_error_page(page: &Webview) -> tauri::Result<()> {
    use webkit2gtk::{BackForwardListExt, WebViewExt};
    page.with_webview(|view| {
        // With no page to keep, the error page says more than an empty tab.
        view.inner().connect_load_failed(|view, _, _, _| view.back_forward_list().is_some_and(|list| list.current_item().is_some()));
    })
}

#[cfg(test)]
mod tests {
    use tauri::Url;

    use super::{address_title, not_opened};

    #[test]
    fn a_link_that_does_not_open_puts_no_state_in_the_log() {
        let error = |link: &str| not_opened(&Url::parse(link).unwrap(), &format!("no program for {link}"));
        for link in ["https://auth.openai.com/api/accounts/authorize?state=SECRET", "https://example.invalid/#state=SECRET"] {
            assert_eq!(error(link), "Could not open a link from a Collab address in the browser.");
        }
        assert!(error("https://example.invalid/page").ends_with(": no program for https://example.invalid/page"));
    }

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
