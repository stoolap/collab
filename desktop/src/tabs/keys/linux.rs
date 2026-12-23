use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gtk::gdk::{ModifierType, keys::constants as key};
use gtk::glib::Propagation;
use gtk::prelude::*;
use tauri::{Manager, Window};

use super::{Held, Key, shortcut};

/// GTK gives a key to the window before the page in it. Tauri has no event for a key.
pub(in crate::tabs) fn listen(window: &Window) -> tauri::Result<()> {
    let app = window.app_handle().clone();
    let window = window.gtk_window()?;
    // GTK does not mark a repeated press. A key stays down until its own release, or until another window has the keyboard.
    let down = Rc::new(RefCell::new(HashSet::new()));
    let keys = down.clone();
    window.connect_key_press_event(move |_, event| {
        let repeated = !keys.borrow_mut().insert(event.hardware_keycode());
        let Some(shortcut) = read(event) else { return Propagation::Proceed };
        if !repeated {
            shortcut.run(&app);
        }
        Propagation::Stop
    });
    let keys = down.clone();
    window.connect_key_release_event(move |_, event| {
        keys.borrow_mut().remove(&event.hardware_keycode());
        Propagation::Proceed
    });
    window.connect_focus_out_event(move |_, _| {
        down.borrow_mut().clear();
        Propagation::Proceed
    });
    Ok(())
}

fn read(event: &gtk::gdk::EventKey) -> Option<super::Shortcut> {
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
        (_, key::w | key::W) => Key::W,
        _ => return None,
    };
    shortcut(key, &held)
}
