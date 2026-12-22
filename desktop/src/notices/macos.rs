use std::sync::{Mutex, PoisonError};

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, define_class, msg_send};
use objc2_app_kit::NSApplication;
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString, ns_string};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification, UNNotificationPresentationOptions, UNNotificationRequest,
    UNNotificationResponse, UNNotificationSettings, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tauri::{AppHandle, Manager};

use super::{Changes, Notice, Notifications};

#[derive(Default)]
pub(super) struct Backend(Mutex<Option<Center>>);

struct Center {
    _delegate: Retained<Delegate>,
    permission: Permission,
}

enum Permission {
    Asking(Vec<Notice>),
    Allowed,
    Denied,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "CollabNotificationDelegate"]
    #[ivars = AppHandle]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn present(&self, _: &UNUserNotificationCenter, _: &UNNotification, completion: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
            completion.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn received(&self, _: &UNUserNotificationCenter, response: &UNNotificationResponse, completion: &DynBlock<dyn Fn()>) {
            if let Ok(id) = response.notification().request().identifier().to_string().parse() {
                let app = self.ivars().clone();
                let _ = self.ivars().run_on_main_thread(move || Notifications::activate(&app, id));
            }
            completion.call(());
        }
    }
);

impl Backend {
    pub fn apply(&self, app: &AppHandle, changes: Changes) {
        let Some(main) = MainThreadMarker::new() else { return };
        if let Some(badge) = changes.badge {
            let count = (badge != 0).then(|| NSString::from_str(&badge.to_string()));
            NSApplication::sharedApplication(main).dockTile().setBadgeLabel(count.as_deref());
        }
        let mut center = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if center.is_none() {
            if changes.show.is_empty() || !bundled() {
                return;
            }
            let native = UNUserNotificationCenter::currentNotificationCenter();
            *center = Some(center_with(app, &native, Permission::Asking(changes.show)));
            drop(center);
            request_permission(app, &native);
            return;
        }
        if let Some(center) = center.as_mut() {
            let native = UNUserNotificationCenter::currentNotificationCenter();
            if !changes.close.is_empty() {
                let ids = NSArray::from_retained_slice(&changes.close.iter().map(|id| NSString::from_str(&id.to_string())).collect::<Vec<_>>());
                native.removePendingNotificationRequestsWithIdentifiers(&ids);
                native.removeDeliveredNotificationsWithIdentifiers(&ids);
            }
            match &mut center.permission {
                Permission::Asking(pending) => {
                    pending.retain(|notice| !changes.close.contains(&notice.id));
                    pending.extend(changes.show);
                }
                Permission::Allowed => show(app, &native, changes.show),
                Permission::Denied => {}
            }
        }
    }

    pub fn stop(&self) {
        if self.0.lock().unwrap_or_else(PoisonError::into_inner).take().is_some() {
            UNUserNotificationCenter::currentNotificationCenter().setDelegate(None);
        }
    }
}

fn center_with(app: &AppHandle, native: &UNUserNotificationCenter, permission: Permission) -> Center {
    let delegate: Retained<Delegate> = unsafe { msg_send![super(Delegate::alloc().set_ivars(app.clone())), init] };
    native.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    native.removeAllPendingNotificationRequests();
    native.removeAllDeliveredNotifications();
    Center { _delegate: delegate, permission }
}

fn bundled() -> bool {
    let bundle = NSBundle::mainBundle();
    bundle.bundleIdentifier().as_deref() == Some(ns_string!("com.stoolap.collab")) && bundle.bundleURL().pathExtension().as_deref() == Some(ns_string!("app"))
}

pub(super) fn update_ready(app: &AppHandle, version: &str) {
    if !bundled() {
        return;
    }
    let app = app.clone();
    let version = version.to_owned();
    let completion = RcBlock::new(move |settings: std::ptr::NonNull<UNNotificationSettings>| {
        // The notification center supplies a live settings object for this callback.
        let status = unsafe { settings.as_ref() }.authorizationStatus();
        if !matches!(status, UNAuthorizationStatus::Authorized | UNAuthorizationStatus::Provisional) {
            return;
        }
        let (handle, version) = (app.clone(), version.clone());
        let _ = app.run_on_main_thread(move || {
            let updates = handle.state::<crate::update::Updates>();
            if !updates.ready_for(&version) {
                return;
            }
            {
                let state = handle.state::<Notifications>();
                let mut center = state.macos.0.lock().unwrap_or_else(PoisonError::into_inner);
                let native = UNUserNotificationCenter::currentNotificationCenter();
                let center = center.get_or_insert_with(|| center_with(&handle, &native, Permission::Allowed));
                if matches!(center.permission, Permission::Denied) {
                    center.permission = Permission::Allowed;
                }
            }
            Notifications::show_update(&handle, &version);
        });
    });
    UNUserNotificationCenter::currentNotificationCenter().getNotificationSettingsWithCompletionHandler(&completion);
}

fn request_permission(app: &AppHandle, native: &UNUserNotificationCenter) {
    let app = app.clone();
    let completion = RcBlock::new(move |allowed: Bool, _: *mut NSError| {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let state = handle.state::<Notifications>();
            let mut center = state.macos.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(center) = center.as_mut() {
                let permission = if allowed.as_bool() { Permission::Allowed } else { Permission::Denied };
                let old = std::mem::replace(&mut center.permission, permission);
                if let Permission::Asking(pending) = old
                    && allowed.as_bool()
                {
                    show(&handle, &UNUserNotificationCenter::currentNotificationCenter(), pending);
                }
            }
        });
    });
    native.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert, &completion);
}

fn show(app: &AppHandle, native: &UNUserNotificationCenter, notices: Vec<Notice>) {
    for notice in notices {
        if !Notifications::is_update(app, notice.id)
            && !Notifications::window(app, notice.id).is_some_and(|window| !window.is_focused().unwrap_or(true) || !window.is_visible().unwrap_or(true))
        {
            continue;
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.project));
        content.setBody(&NSString::from_str(&notice.text));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&notice.id.to_string()), &content, None);
        native.addNotificationRequest_withCompletionHandler(&request, None);
    }
}
