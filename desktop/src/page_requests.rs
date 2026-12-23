//! What a page asks of its window. The page has no command for it: `page-requests.js`
//! sends each request as a navigation, which its tab refuses.

use tauri::{AppHandle, Url, Webview};

use crate::tabs;

pub(crate) const SCRIPT: &str = include_str!("../page-requests.js");
const SCHEME: &str = "collab-caption";

#[derive(Debug, PartialEq)]
enum Request {
    /// The page has a member bar on the screen, or it has none any more.
    Bar(bool),
    /// Show the tab row again.
    Tabs,
    /// The person holds an empty part of the member bar.
    Drag,
    /// The person pressed there twice.
    Zoom,
}

impl Request {
    /// None for an address that `page-requests.js` does not write.
    fn read(url: &Url) -> Option<Self> {
        match url.as_str() {
            "collab-caption://bar/?on=1" => Some(Self::Bar(true)),
            "collab-caption://bar/?on=0" => Some(Self::Bar(false)),
            "collab-caption://tabs/" => Some(Self::Tabs),
            "collab-caption://drag/" => Some(Self::Drag),
            "collab-caption://zoom/" => Some(Self::Zoom),
            _ => None,
        }
    }
}

/// Whether `url` is a request of the page `label` and not a place to go to.
pub(crate) fn take(app: &AppHandle, label: &str, url: &Url) -> bool {
    if url.scheme() != SCHEME {
        return false;
    }
    if let Some(page) = tabs::page(app, label) {
        match Request::read(url) {
            Some(Request::Bar(on)) => tabs::fold::bar(&page, on),
            Some(Request::Tabs) => tabs::fold::show_from(&page),
            // The macOS window keeps the row outside fullscreen, and moves from there.
            Some(Request::Drag | Request::Zoom) | None => {}
        }
        answer(&page, false);
    }
    true
}

/// The page sends its next request only after this answer. `open`: the system now shows its notification.
pub(crate) fn answer(page: &Webview, open: bool) {
    // Never put text of the page in this script.
    let _ = page.eval(if open { "window.__collabAnswer?.(true)" } else { "window.__collabAnswer?.(false)" });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_address_is_a_request() {
        let read = |address: &str| Request::read(&Url::parse(address).unwrap());
        assert_eq!(read("collab-caption://bar/?on=1"), Some(Request::Bar(true)));
        assert_eq!(read("collab-caption://bar/?on=0"), Some(Request::Bar(false)));
        assert_eq!(read("collab-caption://tabs/"), Some(Request::Tabs));
        assert_eq!(read("collab-caption://drag/"), Some(Request::Drag));
        assert_eq!(read("collab-caption://zoom/"), Some(Request::Zoom));
        for address in [
            "collab-caption:tabs",
            "collab-caption://tabs",
            "collab-caption://tabs/?on=0",
            "collab-caption://tabs/#hide",
            "collab-caption://tabs/other",
            "collab-caption://hide/",
            "collab-caption://bar/",
            "collab-caption://bar/?on=true",
            "collab-caption://bar/?on=1&on=0",
            "collab-caption://bar/?on=%31",
            "collab-caption://bar/?on=1&label=other",
            "collab-caption://account@drag/",
            "collab-caption://drag:1/",
            "collab-caption://drag/?x=1",
            "https://drag/",
        ] {
            assert_eq!(read(address), None, "{address}");
        }
    }
}
