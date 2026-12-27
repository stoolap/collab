use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gtk::gdk::{EventKey, EventType, ModifierType, keys::constants as key};
use gtk::glib::{Propagation, WeakRef};
use gtk::prelude::*;
use tauri::{Manager, Webview, Window};

use super::{Held, Key, at_terminal, shortcut};

/// GTK gives a key to the window before the page in it. Tauri has no event for a key.
pub(in crate::tabs) fn listen(window: &Window) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    let window = window.gtk_window()?;
    // GTK does not mark a repeated press. A key stays down until its own release, or until another window has the keyboard.
    let down = Rc::new(RefCell::new(HashSet::new()));
    let given = Rc::new(RefCell::new(Given { visits: Vec::new(), time: 0, last: Vec::new() }));
    let (keys, pages) = (down.clone(), given.clone());
    window.connect_key_press_event(move |window, event| {
        if let Some(end) = end_back(&pages, window, event) {
            return end;
        }
        let repeated = !keys.borrow_mut().insert(event.hardware_keycode());
        let Some(shortcut) = read(event, at_terminal(&app)) else {
            give(&pages, window, event);
            return Propagation::Proceed;
        };
        if !repeated {
            shortcut.run(&app);
        }
        Propagation::Stop
    });
    let keys = down.clone();
    window.connect_key_release_event(move |window, event| {
        if let Some(end) = end_back(&given, window, event) {
            return end;
        }
        keys.borrow_mut().remove(&event.hardware_keycode());
        give(&given, window, event);
        Propagation::Proceed
    });
    window.connect_focus_out_event(move |_, _| {
        down.borrow_mut().clear();
        Propagation::Proceed
    });
    Ok(())
}

/// WebKitGTK gives a page the focus at the press of a mouse button and again at its release. The press of a tab has
/// already given the focus to that tab's page, so the release in the row must leave it there.
pub(in crate::tabs) fn keep_focus_at_release(row: &Webview) -> tauri::Result<()> {
    row.with_webview(|view| {
        let view = view.inner();
        let before = Rc::new(RefCell::new(None));
        let had = before.clone();
        view.connect_button_release_event(move |view, _| {
            let window = view.toplevel().and_then(|window| window.downcast::<gtk::Window>().ok());
            *had.borrow_mut() = window.and_then(|window| window.focused_widget()).filter(|focus| focus != view);
            Propagation::Proceed
        });
        view.connect_event_after(move |_, event| {
            if event.event_type() == EventType::ButtonRelease
                && let Some(page) = before.take()
            {
                page.grab_focus();
            }
        });
    })
}

/// Which page got the keys, and since when.
///
/// WebKitGTK gives a key that its page did not use back to GTK, later, and that page then ignores the next key that it
/// gets, which must be this one. When another tab came to the front meanwhile, GTK would give the key to the new page,
/// and the old one would ignore the first key that the person types there next.
///
/// The time of the keyboard only goes forward, so a key that is not newer than the last one came back, however late.
/// This keeps no key but those of the last millisecond, and of one in which the page changed: they can be a part of a password.
struct Given<P> {
    /// The newest is last.
    visits: Vec<Visit<P>>,
    /// The time of the last key, and the keys of that time.
    time: u32,
    last: Vec<Place>,
}

/// The keys that a page got before another page had the keyboard.
struct Visit<P> {
    page: P,
    /// The time of its first key.
    since: u32,
    /// The keys of that same time that went to the pages before it.
    before: Vec<Place>,
}

/// The place on the keyboard, and press or release.
type Place = (u16, EventType);

impl<P: Clone + PartialEq> Given<P> {
    /// If `time` is after `other`. The time starts again at 0 after 49 days.
    fn after(time: u32, other: u32) -> bool {
        time.wrapping_sub(other).cast_signed() > 0
    }

    /// Record a new key. One without a time of the keyboard is not recorded.
    fn put(&mut self, time: u32, key: Place, page: P, open: impl Fn(&P) -> bool) {
        if time == 0 || !self.visits.is_empty() && Self::after(self.time, time) {
            return;
        }
        if time != self.time {
            self.time = time;
            self.last.clear();
        }
        if self.visits.last().is_none_or(|visit| visit.page != page) {
            self.visits.retain(|visit| open(&visit.page));
            self.visits.push(Visit { page, since: time, before: self.last.clone() });
        }
        self.last.push(key);
    }

    /// The page of a key that came back, or None for a new key.
    fn back(&mut self, time: u32, key: Place) -> Option<P> {
        if time == 0 || Self::after(time, self.time) || time == self.time && !self.last.contains(&key) {
            return None;
        }
        let own = |visit: &Visit<P>| Self::after(time, visit.since) || time == visit.since && !visit.before.contains(&key);
        let at = self.visits.iter().rposition(own)?;
        let page = self.visits[at].page.clone();
        // A page answers its keys in their order, so no key of its earlier visits comes back any more.
        let mut place = 0..;
        self.visits.retain(|visit| place.next() >= Some(at) || visit.page != page);
        Some(page)
    }
}

#[derive(Clone)]
struct Page(WeakRef<gtk::Widget>);

impl PartialEq for Page {
    fn eq(&self, other: &Self) -> bool {
        self.0.upgrade() == other.0.upgrade()
    }
}

fn give(given: &RefCell<Given<Page>>, window: &gtk::ApplicationWindow, event: &EventKey) {
    if let Some(page) = window.focused_widget() {
        let key = (event.hardware_keycode(), event.event_type());
        given.borrow_mut().put(event.time(), key, Page(page.downgrade()), |page| page.0.upgrade().is_some());
    }
}

/// End a key that came back at its page. None for a new key.
fn end_back(given: &RefCell<Given<Page>>, window: &gtk::ApplicationWindow, event: &EventKey) -> Option<Propagation> {
    let page = given.borrow_mut().back(event.time(), (event.hardware_keycode(), event.event_type()))?.0.upgrade();
    if page.is_some() && page == window.focused_widget() {
        return Some(Propagation::Proceed);
    }
    if let Some(page) = page {
        page.event(event);
    }
    Some(Propagation::Stop)
}

fn read(event: &EventKey, at_terminal: bool) -> Option<super::Shortcut> {
    let state = event.state();
    let held = Held {
        ctrl: state.contains(ModifierType::CONTROL_MASK),
        alt: state.intersects(ModifierType::MOD1_MASK | ModifierType::MOD5_MASK),
        shift: state.contains(ModifierType::SHIFT_MASK),
    };
    let key = match (event.hardware_keycode(), event.keyval()) {
        // The digit row by its place: on some keyboards it gives a digit only with Shift.
        (code @ 10..=18, _) => Key::Digit(usize::from(code) - 9),
        (_, key::Tab | key::ISO_Left_Tab) => Key::Tab,
        (_, key::n | key::N) => Key::N,
        (_, key::t | key::T) => Key::T,
        (_, key::w | key::W) => Key::W,
        _ => return None,
    };
    shortcut(key, &held, at_terminal)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: EventType = EventType::KeyPress;

    fn given(keys: &[(u32, u16, &'static str)]) -> Given<&'static str> {
        let mut given = Given { visits: Vec::new(), time: 0, last: Vec::new() };
        for &(time, code, page) in keys {
            assert_eq!(given.back(time, (code, DOWN)), None, "{code} is new");
            given.put(time, (code, DOWN), page, |_| true);
        }
        given
    }

    #[test]
    fn a_key_ends_at_its_page_also_when_other_pages_got_keys_at_the_same_time() {
        let keys = [(100, 7, "a"), (100, 8, "b"), (100, 9, "c"), (101, 10, "c"), (102, 11, "a")];
        for some in 1..=keys.len() {
            for (time, code, page) in &keys[..some] {
                assert_eq!(given(&keys[..some]).back(*time, (*code, DOWN)), Some(*page), "{code} after {some} keys");
            }
        }
        // The time starts again at 0. A key without a time is new.
        assert_eq!(given(&[(u32::MAX, 7, "a"), (3, 8, "b")]).back(u32::MAX, (7, DOWN)), Some("a"));
        assert_eq!(given(&[(100, 7, "a")]).back(0, (7, DOWN)), None);
    }

    #[test]
    fn the_record_stays_small_and_still_knows_a_key_that_comes_back_last() {
        let mut given = given(&[(1, 7, "slow")]);
        for time in 2..10_000 {
            let page = if time % 2 == 0 { "a" } else { "b" };
            given.put(time, (8, DOWN), page, |_| true);
            assert_eq!(given.back(time, (8, DOWN)), Some(page));
            assert!(given.visits.len() <= 3 && given.last.len() == 1);
        }
        assert_eq!(given.back(1, (7, DOWN)), Some("slow"));
        given.put(10_000, (8, DOWN), "c", |page| *page == "b");
        assert_eq!(given.visits.iter().map(|visit| visit.page).collect::<Vec<_>>(), ["b", "c"]);
    }
}
