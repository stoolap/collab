use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gtk::gio::{self, BusType, Cancellable, DBusCallFlags, DBusConnection, DBusSignalFlags, SignalSubscriptionId};
use gtk::glib::{Variant, variant::ToVariant};
use tauri::{AppHandle, Manager};

use super::{Changes, Notice, Notifications};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

#[derive(Default)]
pub(super) struct Backend(Mutex<State>);

#[derive(Default)]
struct State {
    bus: Option<(DBusConnection, SignalSubscriptionId)>,
    // None while waiting for Notify to return the native ID.
    ids: HashMap<u64, Option<u32>>,
}

impl Backend {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn apply(&self, app: &AppHandle, changes: Changes) {
        for id in changes.close {
            let mut state = self.state();
            if let Some(Some(remote)) = state.ids.remove(&id)
                && let Some((bus, _)) = &state.bus
            {
                call(bus, "CloseNotification", (remote,).to_variant(), |_| {});
            }
        }
        for notice in changes.show {
            self.state().ids.insert(notice.id, None);
            let app = app.clone();
            gio::bus_get(BusType::Session, Cancellable::NONE, move |bus| {
                let state = app.state::<Notifications>();
                if let Ok(bus) = bus {
                    state.linux.show(&app, bus, notice);
                } else {
                    state.linux.state().ids.remove(&notice.id);
                }
            });
        }
    }

    fn show(&self, app: &AppHandle, bus: DBusConnection, notice: Notice) {
        if !Notifications::window(app, notice.id).is_some_and(|window| !window.is_focused().unwrap_or(true) || !window.is_visible().unwrap_or(true)) {
            self.state().ids.remove(&notice.id);
            return;
        }
        {
            let mut state = self.state();
            if !state.ids.contains_key(&notice.id) {
                return;
            }
            state.bus.get_or_insert_with(|| (bus.clone(), subscribe(app, &bus)));
        }
        let app = app.clone();
        let hints = HashMap::<String, Variant>::new();
        let body = gtk::glib::markup_escape_text(&notice.text);
        let params = ("Collab", 0u32, "com.stoolap.collab", notice.project, body.as_str(), ["default", "Open project"].as_slice(), hints, -1i32);
        call(&bus, "Notify", params.to_variant(), {
            let bus = bus.clone();
            move |reply| {
                let notifications = app.state::<Notifications>();
                let mut state = notifications.linux.state();
                if let Some((remote,)) = reply.ok().and_then(|reply| reply.get::<(u32,)>()) {
                    if let Some(id) = state.ids.get_mut(&notice.id) {
                        *id = Some(remote);
                    } else {
                        call(&bus, "CloseNotification", (remote,).to_variant(), |_| {});
                    }
                } else {
                    state.ids.remove(&notice.id);
                }
            }
        });
    }

    pub fn stop(&self) {
        if let Some((bus, subscription)) = self.state().bus.take() {
            bus.signal_unsubscribe(subscription);
        }
    }
}

fn subscribe(app: &AppHandle, bus: &DBusConnection) -> SignalSubscriptionId {
    let app = app.clone();
    bus.signal_subscribe(Some(SERVICE), Some(SERVICE), None, Some(PATH), None, DBusSignalFlags::NONE, move |_, _, _, _, signal, args| {
        let state = app.state::<Notifications>();
        if signal == "ActionInvoked"
            && let Some((remote, action)) = args.get::<(u32, String)>()
            && action == "default"
        {
            let id = state.linux.state().ids.iter().find_map(|(id, active)| (*active == Some(remote)).then_some(*id));
            if let Some(id) = id {
                Notifications::activate(&app, id);
            }
        } else if signal == "NotificationClosed"
            && let Some((remote, _)) = args.get::<(u32, u32)>()
        {
            state.linux.state().ids.retain(|_, id| *id != Some(remote));
        }
    })
}

fn call(bus: &DBusConnection, method: &str, params: Variant, reply: impl FnOnce(Result<Variant, gtk::glib::Error>) + 'static) {
    bus.call(Some(SERVICE), PATH, SERVICE, method, Some(&params), None, DBusCallFlags::NONE, 3000, Cancellable::NONE, reply);
}
