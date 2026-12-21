use std::sync::OnceLock;

use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager, ToastNotifier};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::HSTRING;
use windows_registry::CURRENT_USER;

use super::{Changes, Notice};

#[derive(Default)]
pub(super) struct Backend(OnceLock<Center>);

struct Center {
    aumid: HSTRING,
    group: HSTRING,
    session: u64,
    notifier: ToastNotifier,
}

impl Backend {
    pub fn setup(&self, aumid: &str) {
        if !installed(aumid) {
            return;
        }
        match Center::new(aumid) {
            Ok(center) => {
                report(center.clear());
                let _ = self.0.set(center);
            }
            Err(error) => eprintln!("Could not start Collab notifications: {error}"),
        }
    }

    pub fn session(&self) -> Option<u64> {
        self.0.get().map(|center| center.session)
    }

    pub fn apply(&self, changes: Changes) {
        let Some(center) = self.0.get() else { return };
        if !changes.close.is_empty() {
            report(ToastNotificationManager::History().map(|history| {
                for id in changes.close {
                    report(history.RemoveGroupedTagWithId(&tag(id), &center.group, &center.aumid));
                }
            }));
        }
        for notice in changes.show {
            report(center.show(notice));
        }
    }

    pub fn clear(&self) {
        if let Some(center) = self.0.get() {
            report(center.clear());
        }
    }
}

impl Center {
    fn new(aumid: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let session = loop {
            let session = getrandom::u64().map_err(std::io::Error::other)?;
            if session != 0 {
                break session;
            }
        };
        let aumid = HSTRING::from(aumid);
        // SAFETY: HSTRING supplies a live, NUL-terminated AppUserModelID.
        unsafe { SetCurrentProcessExplicitAppUserModelID(&aumid)? };
        let notifier = ToastNotificationManager::CreateToastNotifierWithId(&aumid)?;
        Ok(Self { aumid, group: HSTRING::from("collab"), session, notifier })
    }

    fn clear(&self) -> windows::core::Result<()> {
        ToastNotificationManager::History()?.ClearWithId(&self.aumid)
    }

    fn show(&self, notice: Notice) -> windows::core::Result<()> {
        let id = tag(notice.id);
        let xml = XmlDocument::new()?;
        let uri = format!("collab:notice:{:016x}:{id}", self.session);
        xml.LoadXml(&HSTRING::from(format!(
            "<toast activationType='protocol' launch='{uri}'><visual><binding template='ToastGeneric'><text/><text/></binding></visual></toast>"
        )))?;
        let text = xml.GetElementsByTagName(&HSTRING::from("text"))?;
        text.Item(0)?.SetInnerText(&HSTRING::from(format!("Collab · {}", notice.project)))?;
        text.Item(1)?.SetInnerText(&HSTRING::from(notice.text))?;
        let toast = ToastNotification::CreateToastNotification(&xml)?;
        toast.SetTag(&id)?;
        toast.SetGroup(&self.group)?;
        self.notifier.Show(&toast)
    }
}

fn tag(id: u64) -> HSTRING {
    HSTRING::from(format!("{id:016x}"))
}

fn installed(aumid: &str) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let Some(exe) = exe.to_str() else { return false };
    let identity = format!(r"Software\Classes\AppUserModelId\{aumid}");
    let command = r"Software\Classes\collab\shell\open\command";
    CURRENT_USER.open(identity).and_then(|key| key.get_string("CollabExecutable")).is_ok_and(|path| path.eq_ignore_ascii_case(exe))
        && CURRENT_USER.open(command).and_then(|key| key.get_string("")).is_ok_and(|value| value.eq_ignore_ascii_case(&format!(r#""{exe}" "%1""#)))
}

fn report(result: windows::core::Result<()>) {
    if let Err(error) = result {
        eprintln!("Could not update Collab notifications: {error}");
    }
}
