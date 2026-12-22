//! The Windows installer's hidden command: it puts the package's `bin` folder
//! on the user's PATH and takes it back. NSIS cannot do it: its texts have a
//! length limit, and a PATH can be longer.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::{Deserialize, Serialize};

use super::{package, standalone, version};

const DESKTOP: &str = "collab-desktop.exe";

/// The registry value, with its text exactly as it is stored.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Value {
    text: String,
    /// `REG_EXPAND_SZ`, not `REG_SZ`: Windows expands `%NAME%` in it.
    expand: bool,
}

/// The user's PATH. A trial has its own.
trait Store {
    /// None only if there is no value. Any other failure is an error, so that
    /// no write follows a PATH that we could not read.
    fn read(&self) -> io::Result<Option<Value>>;
    fn write(&self, value: &Value) -> io::Result<()>;
    fn delete(&self) -> io::Result<()>;
}

/// What we wrote. It is stored before PATH is.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Entry {
    entry: String,
    /// The old CLI folder's text, which had this place in PATH before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced: Option<String>,
    /// The user had no PATH value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    created: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct Record {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_path: Option<Entry>,
    /// Fields of another part or version stay as they are.
    #[serde(flatten)]
    more: serde_json::Map<String, serde_json::Value>,
}

/// The CLI in `install.ps1`'s folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Old {
    /// There is none, or it is not a known CLI.
    Unknown,
    /// The package can take its place.
    Replaceable,
    /// It is newer than the package, so it stays the command.
    Newer,
}

struct UserPath<'a, S> {
    store: S,
    /// Where `terminal.json` is.
    records: PathBuf,
    /// The package's `bin` folder.
    bin: PathBuf,
    /// `install.ps1`'s folder.
    old: Option<PathBuf>,
    env: &'a dyn Fn(&str) -> Option<String>,
}

/// The folder of `cli` if it is an installed package's: only its `bin` goes on
/// PATH, so that the desktop app and the uninstaller are no commands.
fn package_bin(cli: &Path) -> io::Result<PathBuf> {
    cli.parent()
        .filter(|bin| bin.file_name().is_some_and(|name| name == "bin"))
        .filter(|bin| bin.parent().is_some_and(|package| package.join(DESKTOP).is_file()))
        .map(Into::into)
        .ok_or_else(|| io::Error::other("Only an installed Collab package can change PATH."))
}

fn old_cli(folder: Option<&Path>) -> Old {
    let Some(cli) = folder.map(|folder| folder.join("collab.exe")).filter(|cli| standalone::find(cli).is_some()) else { return Old::Unknown };
    match standalone::version(&cli, standalone::VERSION_WAIT, &AtomicBool::new(false)) {
        Some(found) if found > version::current() => Old::Newer,
        Some(_) => Old::Replaceable,
        None => Old::Unknown,
    }
}

/// The entries' places in the text. A `;` between quotes is a part of an
/// entry. None if a quote is open at the end: then no split is safe.
fn entries(text: &str) -> Option<Vec<std::ops::Range<usize>>> {
    let (mut found, mut start, mut quoted) = (Vec::new(), 0, false);
    for (at, char) in text.char_indices() {
        match char {
            '"' => quoted = !quoted,
            ';' if !quoted => {
                found.push(start..at);
                start = at + 1;
            }
            _ => {}
        }
    }
    found.push(start..text.len());
    (!quoted).then_some(found)
}

fn expanded(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        match after.split_once('%').and_then(|(name, after)| Some((env(name)?, after))) {
            Some((value, after)) => {
                out.push_str(&value);
                rest = after;
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out + rest
}

impl<S: Store> UserPath<'_, S> {
    /// Whether an entry names the folder. Case, quotes, the slashes' direction
    /// and a last `\` make no difference to Windows.
    fn names(&self, entry: &str, folder: &Path, expand: bool) -> bool {
        let plain = |text: &str| text.replace('"', "").replace('/', "\\").trim().trim_end_matches('\\').to_lowercase();
        let entry = if expand { expanded(entry, self.env) } else { entry.into() };
        folder.to_str().is_some_and(|folder| plain(&entry) == plain(folder))
    }

    /// True if PATH changed. A second call changes nothing. The old CLI is
    /// looked at before this, so that little time is between read and write.
    fn add(&self, old: Old) -> io::Result<bool> {
        // `;` and `"` split entries, and Windows can expand a `%`
        let Some(ours) = self.bin.to_str().filter(|bin| !bin.contains([';', '"', '%'])) else {
            return Err(io::Error::other("The folder's name cannot be an entry of PATH."));
        };
        let mut record: Record = package::read_record(&self.records)?;
        let before = self.store.read()?;
        let created = before.is_none();
        let mut value = before.unwrap_or(Value { text: String::new(), expand: true });
        let Some(found) = entries(&value.text) else {
            return Err(io::Error::other("PATH has a quotation mark that does not close."));
        };
        let at = |folder: &Path| found.iter().find(|entry| self.names(&value.text[(*entry).clone()], folder, value.expand)).cloned();
        if at(&self.bin).is_some() {
            return Ok(false);
        }
        // A package that was in another folder left its entry: this one takes
        // its place and what it replaced.
        let moved = record.user_path.take().and_then(|last| Some((found.iter().find(|entry| value.text[(*entry).clone()] == last.entry)?.clone(), last)));
        let mut next = Entry { entry: ours.into(), replaced: None, created };
        if let Some((place, last)) = moved {
            next = Entry { entry: ours.into(), ..last };
            value.text.replace_range(place, ours);
        } else {
            match self.old.as_deref().and_then(at) {
                Some(_) if old == Old::Newer => return Ok(false),
                Some(place) if old == Old::Replaceable => {
                    next.replaced = Some(value.text[place.clone()].into());
                    value.text.replace_range(place, ours);
                }
                _ if value.text.is_empty() => value.text = ours.into(),
                // the text's own end stays as it is, with or without a `;`
                _ if value.text.ends_with(';') => value.text += &format!("{ours};"),
                _ => value.text += &format!(";{ours}"),
            }
        }
        record.user_path = Some(next);
        package::write_record(&self.records, &record)?;
        self.store.write(&value)?;
        Ok(true)
    }

    /// True if PATH changed. An entry that the person changed is theirs, and
    /// one that names another folder is that package's.
    fn remove(&self) -> io::Result<bool> {
        let mut record: Record = package::read_record(&self.records)?;
        let Some(ours) = record.user_path.take().filter(|last| self.names(&last.entry, &self.bin, false)) else { return Ok(false) };
        let value = self.store.read()?;
        let mut changed = false;
        if let Some(mut value) = value
            && let Some(found) = entries(&value.text)
            && let Some(place) = found.into_iter().find(|entry| value.text[entry.clone()] == ours.entry)
        {
            // The record is only data: its text goes on PATH only as the one
            // folder that it can be.
            let back = ours.replaced.filter(|text| {
                entries(text).is_some_and(|parts| parts.len() == 1)
                    && self.old.as_deref().is_some_and(|old| self.names(text, old, value.expand) && old.join("collab.exe").is_file())
            });
            match back {
                Some(back) => value.text.replace_range(place, &back),
                None if value.text[place.end..].starts_with(';') => value.text.replace_range(place.start..place.end + 1, ""),
                None => value.text.replace_range(place.start.saturating_sub(1)..place.end, ""),
            }
            if ours.created && value.text.is_empty() {
                self.store.delete()?;
            } else {
                self.store.write(&value)?;
            }
            changed = true;
        }
        package::write_record(&self.records, &record)?;
        Ok(changed)
    }
}

/// `collab package-path add` and `collab package-path remove`. The installer
/// holds the package lock while it waits for this, so this does not take it.
#[cfg(windows)]
pub(super) fn command(args: &[std::ffi::OsString]) -> io::Result<()> {
    let add = match args {
        [action] if action == "add" => true,
        [action] if action == "remove" => false,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "usage: collab package-path add|remove")),
    };
    let path = UserPath {
        bin: package_bin(&super::paths::exe()?)?,
        records: package::account_records()?,
        old: std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs").join("collab")),
        env: &|name| std::env::var(name).ok(),
        store: registry::UserKey::open("Environment")?,
    };
    let changed = if add { path.add(old_cli(path.old.as_deref())) } else { path.remove() }?;
    if changed {
        registry::announce();
    }
    Ok(())
}

#[cfg(windows)]
mod registry {
    use std::io;
    use std::sync::mpsc;
    use std::time::Duration;

    use windows_registry::{CURRENT_USER, Key, Type};
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE};

    use super::{Store, Value};

    const NAME: &str = "Path";
    const ANNOUNCE_WAIT: Duration = Duration::from_secs(2);

    pub struct UserKey(Key);

    impl UserKey {
        pub fn open(path: &str) -> io::Result<Self> {
            Ok(Self(CURRENT_USER.create(path)?))
        }
    }

    impl Store for UserKey {
        fn read(&self) -> io::Result<Option<Value>> {
            let value = match self.0.get_value(NAME) {
                Ok(value) => value,
                // the HRESULT form of the code
                Err(error) if error.code().0 as u32 == 0x8007_0000 | ERROR_FILE_NOT_FOUND => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            let expand = match value.ty() {
                Type::ExpandString => true,
                Type::String => false,
                _ => return Err(io::Error::other("The user's PATH is not a text in the registry.")),
            };
            // An error, not a replacement character, if it is not UTF-16.
            let text: String = value.try_into().map_err(io::Error::other)?;
            if text.contains('\0') {
                return Err(io::Error::other("The user's PATH has a null character."));
            }
            Ok(Some(Value { text, expand }))
        }

        fn write(&self, value: &Value) -> io::Result<()> {
            let write = if value.expand { self.0.set_expand_string(NAME, &value.text) } else { self.0.set_string(NAME, &value.text) };
            Ok(write?)
        }

        fn delete(&self) -> io::Result<()> {
            Ok(self.0.remove_value(NAME)?)
        }
    }

    /// Tell Explorer, so that a terminal from the Start menu has the new PATH
    /// without a sign-out. Windows applies the timeout to each window, not to
    /// the broadcast, so the call has its own thread and we leave in time.
    pub fn announce() {
        let (done, wait) = mpsc::channel();
        std::thread::spawn(move || {
            let area: Vec<u16> = "Environment\0".encode_utf16().collect();
            // SAFETY: The text is NUL-terminated and lives for the call. No
            // result is asked for.
            unsafe {
                SendMessageTimeoutW(
                    HWND_BROADCAST,
                    WM_SETTINGCHANGE,
                    0,
                    area.as_ptr() as isize,
                    SMTO_ABORTIFHUNG,
                    ANNOUNCE_WAIT.as_millis() as u32,
                    std::ptr::null_mut(),
                )
            };
            let _ = done.send(());
        });
        let _ = wait.recv_timeout(ANNOUNCE_WAIT);
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// A key of its own: the user's PATH is not in it.
        struct Trial(String);

        impl Drop for Trial {
            fn drop(&mut self) {
                let _ = CURRENT_USER.remove_tree(&self.0);
            }
        }

        #[test]
        fn a_long_path_keeps_its_text_and_type_in_the_registry() {
            let trial = Trial(format!("Software\\CollabTest\\{}", std::process::id()));
            let store = UserKey::open(&trial.0).unwrap();
            assert_eq!(store.read().unwrap(), None);
            for expand in [true, false] {
                super::super::tests::a_long_path_is_the_same_in(&store, expand);
            }
            store.delete().unwrap();
            assert_eq!(store.read().unwrap(), None);
            store.0.set_u32(NAME, 1).unwrap();
            assert!(store.read().is_err());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;

    impl<S: Store> Store for &S {
        fn read(&self) -> io::Result<Option<Value>> {
            (*self).read()
        }
        fn write(&self, value: &Value) -> io::Result<()> {
            (*self).write(value)
        }
        fn delete(&self) -> io::Result<()> {
            (*self).delete()
        }
    }

    #[derive(Default)]
    struct Fake {
        value: RefCell<Option<Value>>,
        writes: RefCell<usize>,
        unreadable: bool,
    }

    impl Store for Fake {
        fn read(&self) -> io::Result<Option<Value>> {
            if self.unreadable { Err(io::ErrorKind::PermissionDenied.into()) } else { Ok(self.value.borrow().clone()) }
        }
        fn write(&self, value: &Value) -> io::Result<()> {
            *self.writes.borrow_mut() += 1;
            *self.value.borrow_mut() = Some(value.clone());
            Ok(())
        }
        fn delete(&self) -> io::Result<()> {
            *self.writes.borrow_mut() += 1;
            *self.value.borrow_mut() = None;
            Ok(())
        }
    }

    impl Fake {
        fn with(text: &str) -> Self {
            Self { value: RefCell::new(Some(Value { text: text.into(), expand: true })), ..Self::default() }
        }

        fn text(&self) -> String {
            self.value.borrow().as_ref().unwrap().text.clone()
        }
    }

    const BIN: &str = r"C:\Users\ada\AppData\Local\Collab\bin";
    const OLD: &str = r"C:\Users\ada\AppData\Local\Programs\collab";

    /// With a new entry and with one in the old CLI folder's place.
    pub fn a_long_path_is_the_same_in(store: &impl Store, expand: bool) {
        let account = Account::new(store);
        let old = account.home.path().join("old");
        fs::create_dir(&old).unwrap();
        fs::write(old.join("collab.exe"), "old").unwrap();
        let folders: Vec<_> = (0..150).map(|at| format!(r"%USERPROFILE%\tools\Größe {at}\bin")).collect();
        let text = format!(r#"C:\first\;"C:\with;semicolon";;{};{}\;C:\last;"#, folders.join(";"), old.display());
        assert!(text.len() > 4000);
        let before = Value { text, expand };
        store.write(&before).unwrap();
        assert_eq!(store.read().unwrap(), Some(before.clone()));
        let path = || UserPath { old: Some(old.clone()), ..account.path() };
        for (cli, after) in [(Old::Unknown, format!("{}{BIN};", before.text)), (Old::Replaceable, before.text.replace(&format!(r"{}\", old.display()), BIN))] {
            assert!(path().add(cli).unwrap());
            assert_eq!(store.read().unwrap(), Some(Value { text: after, expand }));
            assert!(path().remove().unwrap());
            assert_eq!(store.read().unwrap(), Some(before.clone()));
        }
    }

    struct Account<S> {
        home: tempfile::TempDir,
        store: S,
        bin: String,
    }

    fn env(name: &str) -> Option<String> {
        name.eq_ignore_ascii_case("LocalAppData").then(|| r"C:\Users\ada\AppData\Local".into())
    }

    impl<S: Store> Account<S> {
        fn new(store: S) -> Self {
            Self { home: tempfile::tempdir().unwrap(), store, bin: BIN.into() }
        }

        fn path(&self) -> UserPath<'_, &S> {
            UserPath { store: &self.store, records: self.home.path().into(), bin: self.bin.clone().into(), old: Some(OLD.into()), env: &env }
        }

        fn record(&self) -> serde_json::Value {
            serde_json::from_slice(&fs::read(self.home.path().join(package::RECORD)).unwrap()).unwrap()
        }
    }

    #[test]
    fn a_new_entry_goes_last_and_removal_gives_the_same_text() {
        for (before, after) in [
            ("", BIN.to_owned()),
            (r"C:\a", format!(r"C:\a;{BIN}")),
            (r"C:\a;", format!(r"C:\a;{BIN};")),
            (r"C:\a;;%X%\b", format!(r"C:\a;;%X%\b;{BIN}")),
            (";", format!(";{BIN};")),
            (r#""C:\a;b""#, format!(r#""C:\a;b";{BIN}"#)),
        ] {
            let account = Account::new(Fake::with(before));
            assert!(account.path().add(Old::Unknown).unwrap());
            assert_eq!(account.store.text(), after);
            assert!(account.path().remove().unwrap());
            assert_eq!(account.store.text(), before);
            assert_eq!(account.record(), serde_json::json!({}));
        }
    }

    #[test]
    fn a_user_without_a_path_has_none_again_after_removal() {
        let account = Account::new(Fake::default());
        assert!(account.path().add(Old::Unknown).unwrap());
        assert_eq!(*account.store.value.borrow(), Some(Value { text: BIN.into(), expand: true }));
        assert!(account.path().remove().unwrap());
        assert_eq!(*account.store.value.borrow(), None);
    }

    #[test]
    fn a_second_add_writes_nothing_and_keeps_what_the_first_replaced() {
        let account = Account::new(Fake::with(&format!(r"C:\a;{OLD}\;C:\b")));
        assert!(account.path().add(Old::Replaceable).unwrap());
        assert_eq!(account.store.text(), format!(r"C:\a;{BIN};C:\b"));
        let record = account.record();
        assert_eq!(record["user_path"], serde_json::json!({ "entry": BIN, "replaced": format!(r"{OLD}\") }));
        for old in [Old::Unknown, Old::Replaceable, Old::Newer] {
            assert!(!account.path().add(old).unwrap());
        }
        assert_eq!(*account.store.writes.borrow(), 1);
        assert_eq!(account.record(), record);
    }

    #[test]
    fn the_old_folder_is_found_in_each_form_that_windows_reads() {
        for entry in [
            OLD.to_owned(),
            format!(r"{OLD}\"),
            format!(r#""{OLD}""#),
            OLD.to_uppercase(),
            r"%LOCALAPPDATA%\Programs\collab".to_owned(),
            r"%LocalAppData%/Programs/collab/".to_owned(),
        ] {
            let account = Account::new(Fake::with(&format!(r"C:\a;{entry};C:\b")));
            assert!(account.path().add(Old::Replaceable).unwrap());
            assert_eq!(account.store.text(), format!(r"C:\a;{BIN};C:\b"), "{entry}");
        }
        // REG_SZ is not expanded
        let account = Account::new(Fake::with(r"%LOCALAPPDATA%\Programs\collab"));
        account.store.value.borrow_mut().as_mut().unwrap().expand = false;
        assert!(account.path().add(Old::Replaceable).unwrap());
        assert_eq!(*account.store.value.borrow(), Some(Value { text: format!(r"%LOCALAPPDATA%\Programs\collab;{BIN}"), expand: false }));
    }

    #[test]
    fn a_newer_cli_on_path_stays_the_command() {
        let account = Account::new(Fake::with(OLD));
        assert!(!account.path().add(Old::Newer).unwrap());
        assert_eq!(account.store.text(), OLD);
        assert!(!account.home.path().join(package::RECORD).exists());
        // it is not on PATH, so it is not the command
        let account = Account::new(Fake::with(r"C:\a"));
        assert!(account.path().add(Old::Newer).unwrap());
        assert_eq!(account.store.text(), format!(r"C:\a;{BIN}"));
    }

    #[test]
    fn an_unknown_file_in_the_old_folder_keeps_its_entry() {
        let account = Account::new(Fake::with(OLD));
        assert!(account.path().add(Old::Unknown).unwrap());
        assert_eq!(account.store.text(), format!("{OLD};{BIN}"));
    }

    #[test]
    fn removal_restores_only_the_old_folder_that_still_has_its_cli() {
        let account = Account::new(Fake::with(""));
        let old = account.home.path().join("old");
        fs::create_dir(&old).unwrap();
        let before = format!(r"C:\a;{};C:\b", old.display());
        let path = || UserPath { old: Some(old.clone()), ..account.path() };
        for (cli, replaced, after) in [
            (true, None, before.clone()),
            (false, None, r"C:\a;C:\b".to_owned()),
            (true, Some(r"C:\evil".to_owned()), r"C:\a;C:\b".to_owned()),
            (true, Some(format!(r"{};C:\evil", old.display())), r"C:\a;C:\b".to_owned()),
        ] {
            account.store.write(&Value { text: before.clone(), expand: true }).unwrap();
            assert!(path().add(Old::Replaceable).unwrap());
            if let Some(replaced) = replaced {
                let mut record = account.record();
                record["user_path"]["replaced"] = replaced.into();
                package::write_record(account.home.path(), &record).unwrap();
            }
            if cli {
                fs::write(old.join("collab.exe"), "old").unwrap();
            }
            assert!(path().remove().unwrap());
            assert_eq!(account.store.text(), after);
            let _ = fs::remove_file(old.join("collab.exe"));
        }
    }

    #[test]
    fn removal_leaves_what_the_person_changed() {
        let account = Account::new(Fake::with(r"C:\a"));
        assert!(account.path().add(Old::Unknown).unwrap());
        // new entries around ours stay
        account.store.write(&Value { text: format!(r"C:\new;C:\a;{BIN};C:\later"), expand: false }).unwrap();
        assert!(account.path().remove().unwrap());
        assert_eq!(*account.store.value.borrow(), Some(Value { text: r"C:\new;C:\a;C:\later".into(), expand: false }));

        assert!(account.path().add(Old::Unknown).unwrap());
        let changed = format!(r"C:\a;{BIN}\more");
        account.store.write(&Value { text: changed.clone(), expand: true }).unwrap();
        assert!(!account.path().remove().unwrap());
        assert_eq!(account.store.text(), changed);
        assert_eq!(account.record(), serde_json::json!({}));
        // a later removal has nothing to restore
        assert!(!account.path().remove().unwrap());
    }

    #[test]
    fn the_entry_moves_with_the_package_and_keeps_what_it_replaced() {
        let mut account = Account::new(Fake::with(&format!(r"C:\a;{OLD};C:\b")));
        assert!(account.path().add(Old::Replaceable).unwrap());
        account.bin = r"D:\Collab\bin".into();
        assert!(account.path().add(Old::Replaceable).unwrap());
        assert_eq!(account.store.text(), r"C:\a;D:\Collab\bin;C:\b");
        let record = account.record();
        assert_eq!(record["user_path"], serde_json::json!({ "entry": r"D:\Collab\bin", "replaced": OLD }));

        // the first folder's uninstaller runs later
        account.bin = BIN.into();
        assert!(!account.path().remove().unwrap());
        assert_eq!((account.store.text(), account.record()), (r"C:\a;D:\Collab\bin;C:\b".into(), record));
        account.bin = r"D:\Collab\bin".into();
        assert!(account.path().remove().unwrap());
        // the old CLI is gone, so its entry does not come back
        assert_eq!((account.store.text(), account.record()), (r"C:\a;C:\b".into(), serde_json::json!({})));
    }

    #[test]
    fn a_path_or_record_that_cannot_be_read_is_not_written() {
        let account = Account::new(Fake { unreadable: true, ..Fake::default() });
        assert!(account.path().add(Old::Unknown).is_err());
        assert!(!account.home.path().join(package::RECORD).exists());

        let account = Account::new(Fake::with(r#"C:\a;"C:\b"#));
        assert!(account.path().add(Old::Unknown).is_err());

        let account = Account::new(Fake::with(r"C:\a"));
        fs::write(account.home.path().join(package::RECORD), "damaged").unwrap();
        assert!(account.path().add(Old::Unknown).is_err());
        assert!(account.path().remove().is_err());
        assert_eq!(*account.store.writes.borrow(), 0);

        for bin in [r"C:\a;b\bin", r"C:\%X%\bin"] {
            let account = Account { bin: bin.into(), ..Account::new(Fake::with(r"C:\a")) };
            assert!(account.path().add(Old::Unknown).is_err());
            assert_eq!(*account.store.writes.borrow(), 0);
        }
    }

    #[test]
    fn removal_that_cannot_read_path_keeps_the_record() {
        let mut account = Account::new(Fake::with(r"C:\a"));
        assert!(account.path().add(Old::Unknown).unwrap());
        account.store.unreadable = true;
        assert!(account.path().remove().is_err());
        assert_eq!(account.record()["user_path"]["entry"], BIN);
    }

    #[test]
    fn other_fields_of_the_record_stay() {
        let account = Account::new(Fake::with(r"C:\a"));
        let other = serde_json::json!({ "undone": true, "later": { "a": [1] } });
        package::write_record(account.home.path(), &other).unwrap();
        assert!(account.path().add(Old::Unknown).unwrap());
        assert_eq!(account.record()["later"], other["later"]);
        assert!(account.path().remove().unwrap());
        assert_eq!(account.record(), other);
    }

    #[test]
    fn a_long_path_is_the_same_after_removal() {
        for expand in [true, false] {
            a_long_path_is_the_same_in(&Fake::default(), expand);
        }
    }

    #[test]
    fn only_a_package_s_bin_folder_goes_on_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        assert!(package_bin(&bin.join("collab.exe")).is_err());
        fs::write(dir.path().join(DESKTOP), "").unwrap();
        assert_eq!(package_bin(&bin.join("collab.exe")).unwrap(), bin);
        assert!(package_bin(&dir.path().join("collab.exe")).is_err());
    }

    #[test]
    fn only_a_known_cli_is_run_for_its_version() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(old_cli(None), Old::Unknown);
        assert_eq!(old_cli(Some(dir.path())), Old::Unknown);
        fs::write(dir.path().join("collab.exe"), "another program").unwrap();
        assert_eq!(old_cli(Some(dir.path())), Old::Unknown);
    }
}
