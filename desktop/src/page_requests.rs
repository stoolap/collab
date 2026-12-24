//! What a page asks of its window. The page has no command for it: `page-requests.js`
//! sends each request as a navigation, which its tab refuses.

use tauri::{AppHandle, Url, Webview};

use crate::tabs;

pub(crate) const SCRIPT: &str = include_str!("../pages/page-requests.js");
const SCHEME: &str = "collab-caption";

#[derive(Debug, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "only the macOS window moves from a page"))]
pub(crate) enum Request {
    /// The page has a member bar on the screen, or it has none any more.
    Bar(bool),
    /// The page draws the values of this turn (`tabs/fold.rs`).
    Room(u64),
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
            other => {
                let turn = other.strip_prefix("collab-caption://room/?turn=")?;
                turn.parse().ok().filter(|number: &u64| number.to_string() == turn).map(Self::Room)
            }
        }
    }
}

/// The macOS window at the time when a press on the member bar arrives.
#[cfg(any(test, target_os = "macos"))]
#[derive(Clone, Copy)]
pub(crate) struct Press {
    /// The page is in front, and the row is hidden.
    pub(crate) has_window: bool,
    pub(crate) active: bool,
    pub(crate) fullscreen: bool,
    /// The main button of the mouse is down. A request can wait behind another one until the person let go.
    pub(crate) held: bool,
    /// The time since the last zoom.
    pub(crate) zoomed: Option<std::time::Duration>,
}

#[cfg(any(test, target_os = "macos"))]
impl Press {
    pub(crate) fn moves(self, request: &Request) -> bool {
        self.has_window
            && self.active
            && !self.fullscreen
            && match request {
                Request::Drag => self.held,
                Request::Zoom => self.zoomed.is_none_or(|since| since >= std::time::Duration::from_millis(300)),
                Request::Bar(_) | Request::Room(_) | Request::Tabs => false,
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
            Some(Request::Room(turn)) => tabs::fold::drawn(&page, turn),
            Some(Request::Tabs) => tabs::fold::show_from(&page),
            #[cfg(target_os = "macos")]
            Some(request @ (Request::Drag | Request::Zoom)) => crate::caption::pressed(&page, &request),
            _ => {}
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
    fn only_a_held_press_in_the_page_with_the_window_moves_it() {
        let press = Press { has_window: true, active: true, fullscreen: false, held: true, zoomed: None };
        let after = |millis| Some(std::time::Duration::from_millis(millis));
        assert!(press.moves(&Request::Drag) && press.moves(&Request::Zoom));
        assert!(Press { held: false, ..press }.moves(&Request::Zoom), "a zoom comes at the release");
        assert!(!Press { held: false, ..press }.moves(&Request::Drag), "the person let go");
        assert!(!Press { zoomed: after(299), ..press }.moves(&Request::Zoom) && Press { zoomed: after(300), ..press }.moves(&Request::Zoom));
        for other in [Press { has_window: false, ..press }, Press { active: false, ..press }, Press { fullscreen: true, ..press }] {
            assert!(!other.moves(&Request::Drag) && !other.moves(&Request::Zoom));
        }
    }

    #[test]
    fn only_the_exact_address_is_a_request() {
        let read = |address: &str| Request::read(&Url::parse(address).unwrap());
        assert_eq!(read("collab-caption://bar/?on=1"), Some(Request::Bar(true)));
        assert_eq!(read("collab-caption://bar/?on=0"), Some(Request::Bar(false)));
        assert_eq!(read("collab-caption://tabs/"), Some(Request::Tabs));
        assert_eq!(read("collab-caption://drag/"), Some(Request::Drag));
        assert_eq!(read("collab-caption://zoom/"), Some(Request::Zoom));
        assert_eq!(read("collab-caption://room/?turn=12"), Some(Request::Room(12)));
        for address in [
            "collab-caption://room/",
            "collab-caption://room/?turn=",
            "collab-caption://room/?turn=012",
            "collab-caption://room/?turn=+1",
            "collab-caption://room/?turn=-1",
            "collab-caption://room/?turn=1&turn=2",
            "collab-caption://room/?turn=18446744073709551616",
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
