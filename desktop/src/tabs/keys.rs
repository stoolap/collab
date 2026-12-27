//! The shortcuts of the tab row.
//!
//! On macOS the menu bar owns their keys. Elsewhere the app reads the key before the page that has the focus.
//! No page can ask for a shortcut: a script or a navigation makes no key of the system.

use tauri::{AppHandle, Manager};

use super::{Tabs, front, in_row, later, page, raise};
use crate::projects::Projects;
#[cfg(not(target_os = "macos"))]
use crate::{console, projects::CONSOLE};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
pub(super) use linux::{keep_focus_at_release, listen};
#[cfg(windows)]
pub(super) use windows::{listen, turn_off_browser_keys};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shortcut {
    /// The tab at this place in the row, from 0. On macOS a row of the Window menu names its tab.
    #[cfg(any(test, not(target_os = "macos")))]
    Tab(usize),
    Previous,
    Next,
    /// The Projects list, as the row's `+` opens it.
    #[cfg(not(target_os = "macos"))]
    New,
    #[cfg(not(target_os = "macos"))]
    Terminal,
    Close,
}

impl Shortcut {
    /// Act in a later turn, so that the key's handler returns at once.
    pub(crate) fn run(self, app: &AppHandle) {
        later(app, move |app| {
            if app.try_state::<Projects>().is_none_or(|projects| projects.quitting()) {
                return;
            }
            #[cfg(not(target_os = "macos"))]
            if self == Self::New {
                return crate::show_projects(app);
            }
            #[cfg(not(target_os = "macos"))]
            if self == Self::Terminal {
                return console::new_tab(app);
            }
            if self == Self::Close {
                return front(app).iter().for_each(Projects::close_tab);
            }
            let target = {
                let tabs = app.state::<Tabs>();
                let state = tabs.state();
                state.front.as_ref().and_then(|front| self.target(&state.row, front)).cloned()
            };
            if let Some(page) = target.and_then(|label| page(app, &label)).filter(in_row) {
                raise(&page);
            }
        });
    }

    fn target<'a>(self, row: &'a [String], front: &str) -> Option<&'a String> {
        let at = row.iter().position(|label| label == front)?;
        let place = match self {
            #[cfg(any(test, not(target_os = "macos")))]
            Self::Tab(place) => place,
            Self::Next => (at + 1) % row.len(),
            Self::Previous => (at + row.len() - 1) % row.len(),
            #[cfg(not(target_os = "macos"))]
            Self::New | Self::Terminal => at,
            Self::Close => at,
        };
        row.get(place).filter(|label| *label != front)
    }
}

/// A key that can be a part of a shortcut.
#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy)]
enum Key {
    /// 1 to 9.
    Digit(usize),
    Tab,
    N,
    T,
    W,
}

/// The key of a Windows virtual-key code. The code of a key that an input method took (0xE5) is none of them.
#[cfg(any(windows, all(test, target_os = "linux")))]
fn windows_key(code: u32) -> Option<Key> {
    const TAB: u32 = 0x09;
    match u8::try_from(code).ok()? {
        digit @ b'1'..=b'9' => Some(Key::Digit(usize::from(digit - b'0'))),
        b'N' => Some(Key::N),
        b'T' => Some(Key::T),
        b'W' => Some(Key::W),
        _ if code == TAB => Some(Key::Tab),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
struct Held {
    ctrl: bool,
    alt: bool,
    shift: bool,
}

/// Whether the tab in front is a terminal.
#[cfg(not(target_os = "macos"))]
fn at_terminal(app: &AppHandle) -> bool {
    app.state::<Tabs>().state().front.as_ref().is_some_and(|front| front.starts_with(CONSOLE))
}

/// In a terminal, Ctrl+N and Ctrl+W belong to the shell: the next command, and the end of a word. With Shift they are the app's in every tab.
/// Windows reports AltGr as Ctrl and Alt, and AltGr types `$` and `#` on some keyboards.
#[cfg(not(target_os = "macos"))]
fn shortcut(key: Key, held: &Held, at_terminal: bool) -> Option<Shortcut> {
    if !held.ctrl || held.alt {
        return None;
    }
    match (key, held.shift) {
        (Key::Digit(digit), false) => Some(Shortcut::Tab(digit - 1)),
        (Key::Tab, false) => Some(Shortcut::Next),
        (Key::Tab, true) => Some(Shortcut::Previous),
        (Key::N, shift) if app_has(shift, at_terminal) => Some(Shortcut::New),
        (Key::W, shift) if app_has(shift, at_terminal) => Some(Shortcut::Close),
        (Key::T, true) if console::HERE => Some(Shortcut::Terminal),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
fn app_has(shift: bool, at_terminal: bool) -> bool {
    if shift { console::HERE } else { !at_terminal }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_and_previous_go_round_and_a_missing_tab_changes_nothing() {
        let row = ["a", "b", "c"].map(String::from);
        let target = |shortcut: Shortcut, front| shortcut.target(&row, front).map(String::as_str);
        assert_eq!([target(Shortcut::Next, "a"), target(Shortcut::Next, "c")], [Some("b"), Some("a")]);
        assert_eq!([target(Shortcut::Previous, "b"), target(Shortcut::Previous, "a")], [Some("a"), Some("c")]);
        assert_eq!([target(Shortcut::Tab(2), "a"), target(Shortcut::Tab(3), "a"), target(Shortcut::Tab(0), "a")], [Some("c"), None, None]);
        assert_eq!(Shortcut::Next.target(&row[..1], "a"), None);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn only_ctrl_without_alt_makes_a_shortcut() {
        let read = |key, [ctrl, alt, shift]: [bool; 3]| shortcut(key, &Held { ctrl, alt, shift }, false);
        let ctrl = [true, false, false];
        assert_eq!([read(Key::Digit(1), ctrl), read(Key::Digit(9), ctrl)], [Some(Shortcut::Tab(0)), Some(Shortcut::Tab(8))]);
        assert_eq!([read(Key::Tab, ctrl), read(Key::Tab, [true, false, true])], [Some(Shortcut::Next), Some(Shortcut::Previous)]);
        assert_eq!([read(Key::W, ctrl), read(Key::N, ctrl), read(Key::T, ctrl)], [Some(Shortcut::Close), Some(Shortcut::New), None]);
        for key in [Key::Digit(4), Key::Tab, Key::N, Key::T, Key::W] {
            for held in [[false, false, false], [false, true, false], [true, true, false], [true, true, true]] {
                assert_eq!(read(key, held), None, "{held:?}");
            }
        }
    }

    /// check.sh runs it with and without the feature `trial-console`.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn only_a_build_with_the_terminal_tab_has_its_keys() {
        let read = |key, shift, at_terminal| shortcut(key, &Held { ctrl: true, alt: false, shift }, at_terminal);
        let ours = |shortcut| cfg!(all(unix, feature = "trial-console")).then_some(shortcut);
        for at_terminal in [false, true] {
            let keys = [Key::T, Key::N, Key::W].map(|key| read(key, true, at_terminal));
            assert_eq!(keys, [ours(Shortcut::Terminal), ours(Shortcut::New), ours(Shortcut::Close)]);
            assert_eq!([read(Key::Tab, false, at_terminal), read(Key::Digit(1), false, at_terminal)], [Some(Shortcut::Next), Some(Shortcut::Tab(0))]);
        }
        assert_eq!([Key::N, Key::W].map(|key| read(key, false, true)), [None; 2]);
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn a_key_that_an_input_method_took_is_no_shortcut_on_windows() {
        const VK_PROCESSKEY: u32 = 0xE5;
        let ctrl = Held { ctrl: true, alt: false, shift: false };
        let read = |code| windows_key(code).and_then(|key| shortcut(key, &ctrl, false));
        assert_eq!(read(VK_PROCESSKEY), None);
        let known = [Shortcut::Tab(0), Shortcut::Tab(8), Shortcut::Next, Shortcut::New, Shortcut::Close];
        assert_eq!([0x31, 0x39, 0x09, 0x4E, 0x57].map(read), known.map(Some));
        assert_eq!([0x30, 0x3A, 0x77, 0x131].map(read), [None; 4]);
    }
}
