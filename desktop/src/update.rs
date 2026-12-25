//! Load a package through Tauri before making it available to the installer.

use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::time::Duration;

use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

#[cfg(target_os = "macos")]
pub mod menu;
mod service;
pub use service::Updates;
#[cfg(test)]
pub mod fake_release;

/// The first check of a run waits until the start page has drawn.
pub const FIRST_CHECK: Duration = Duration::from_secs(3);
pub const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Disabled,
    Idle,
    Checking,
    Current,
    Ready,
    WaitingForProjects,
    WaitingForTerminal,
    Cancelled,
    Failed,
    Installing,
    Relaunching,
    #[cfg(target_os = "macos")]
    RelaunchFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Check,
    Install,
    Cancel,
    /// Close the dialog of the person's own check. No status lists it.
    Close,
    #[cfg(target_os = "macos")]
    Relaunch,
}

#[derive(serde::Serialize)]
pub struct View {
    status: Status,
    version: Option<String>,
    actions: &'static [Action],
    asked: Option<u64>,
}

struct Flow<P> {
    status: Status,
    package: Option<P>,
    version: Option<String>,
    check: u64,
    /// The timer's check runs. `status` does not tell it.
    quiet: bool,
    /// The check that the person asked for, until they close its dialog or install its update.
    /// A check can end before the page draws, so `status` alone does not open the dialog.
    asked: Option<u64>,
    /// The versions that the person cancelled in this run. Only their own check offers one again.
    declined: HashSet<String>,
}

impl<P> Flow<P> {
    fn new(enabled: bool) -> Self {
        let status = if enabled { Status::Idle } else { Status::Disabled };
        Self { status, package: None, version: None, check: 0, quiet: false, asked: None, declined: HashSet::new() }
    }

    fn actions(&self) -> &'static [Action] {
        match self.status {
            Status::Idle | Status::Current | Status::Cancelled | Status::Failed => &[Action::Check],
            Status::Ready | Status::WaitingForProjects | Status::WaitingForTerminal => &[Action::Install, Action::Cancel],
            #[cfg(target_os = "macos")]
            Status::RelaunchFailed => &[Action::Relaunch],
            Status::Disabled | Status::Checking | Status::Installing | Status::Relaunching => &[],
        }
    }

    fn view(&self) -> View {
        View { status: self.status, version: self.version.clone(), actions: self.actions(), asked: self.asked }
    }

    /// The number of the check to run now, if one must start. A person who asks during a quiet check sees that check instead.
    fn start_check(&mut self, quiet: bool) -> Option<u64> {
        if !self.actions().contains(&Action::Check) || (quiet && self.quiet) {
            return None;
        }
        let running = std::mem::replace(&mut self.quiet, quiet);
        if !running {
            self.check = self.check.wrapping_add(1);
        }
        if !quiet {
            self.status = Status::Checking;
            self.version = None;
            self.asked = Some(self.check);
        }
        (!running).then_some(self.check)
    }

    /// End the person's own check. Return whether it still ran. An update that is ready stays.
    fn close(&mut self) -> bool {
        let checking = self.status == Status::Checking;
        // An install ends `asked`, so this failure is the check's own.
        if self.asked.take().is_some() && (checking || self.status == Status::Failed) {
            self.status = Status::Idle;
        }
        checking
    }

    /// Whether to download `version`. A quiet check ends here if the person cancelled this version.
    fn wants(&mut self, check: u64, version: &str) -> bool {
        if self.quiet && self.check == check && self.declined.contains(version) {
            self.quiet = false;
            return false;
        }
        true
    }

    /// Take the result of `check`. Return whether the view changed: a quiet check shows only an update.
    fn checked(&mut self, check: u64, result: Result<Option<(String, P)>, ()>) -> bool {
        if self.check != check || !(self.quiet || self.status == Status::Checking) {
            return false;
        }
        let quiet = std::mem::take(&mut self.quiet);
        self.status = match result {
            Ok(Some((version, package))) => {
                self.version = Some(version);
                self.package = Some(package);
                Status::Ready
            }
            _ if quiet => return false,
            Ok(None) => Status::Current,
            Err(()) => Status::Failed,
        };
        true
    }

    fn cancel(&mut self) -> bool {
        if !self.actions().contains(&Action::Cancel) {
            return false;
        }
        self.declined.extend(self.version.clone());
        self.package = None;
        self.status = Status::Cancelled;
        true
    }

    fn take_install(&mut self, projects: bool, try_lock: impl FnOnce() -> io::Result<Option<File>>) -> Option<(P, File)> {
        if !self.actions().contains(&Action::Install) {
            return None;
        }
        self.asked = None;
        if projects {
            self.status = Status::WaitingForProjects;
            return None;
        }
        match try_lock() {
            Ok(Some(lock)) => {
                let package = self.package.take()?;
                self.status = Status::Installing;
                Some((package, lock))
            }
            Ok(None) => {
                self.status = Status::WaitingForTerminal;
                None
            }
            Err(error) => {
                eprintln!("Could not start the Collab update: {error}");
                self.package = None;
                self.status = Status::Failed;
                None
            }
        }
    }

    fn installed(&mut self, success: bool) {
        self.status = if success { Status::Relaunching } else { Status::Failed };
    }
}

struct Verified {
    update: Update,
    bytes: Vec<u8>,
}

fn install_under_lock<E>(exclusive: File, install: impl FnOnce() -> Result<(), E>) -> Result<File, E> {
    install()?;
    Ok(exclusive)
}

fn trusted_configuration(config: &tauri_plugin_updater::Config) -> bool {
    !config.pubkey.trim().is_empty()
        && !config.endpoints.is_empty()
        && config.endpoints.iter().all(|endpoint| endpoint.scheme() == "https")
        && config.require_signed_version
        && !config.dangerous_accept_invalid_certs
        && !config.dangerous_accept_invalid_hostnames
        && !config.allow_downgrades
}

/// Load the newer release that `wants` accepts by its version.
async fn download<R: Runtime>(app: &AppHandle<R>, wants: impl FnOnce(&str) -> bool) -> tauri_plugin_updater::Result<Option<Verified>> {
    let builder = app.updater_builder().timeout(Duration::from_secs(120));
    #[cfg(not(test))]
    let builder = builder.configure_client(|client| client.https_only(true));
    #[cfg(test)]
    let builder = builder.no_proxy();
    // Windows may fail to launch the installer. Do not clean up the live app
    // before Tauri knows whether the installer could start.
    let updater = builder.on_before_exit(|| {}).build()?;
    let Some(update) = updater.check().await? else {
        return Ok(None);
    };
    if !wants(&update.version) {
        return Ok(None);
    }
    let bytes = update.download(|_, _| {}, || {}).await?;
    Ok(Some(Verified { update, bytes }))
}

#[cfg(test)]
mod tests {
    use super::fake_release::{Answer, FakeRelease, KEY, PACKAGE, VERSION};
    use super::*;

    #[test]
    fn no_checks_without_a_key_endpoint_and_signed_versions() {
        let mut config = tauri_plugin_updater::Config::default();
        assert!(!trusted_configuration(&config));
        config.pubkey = KEY.into();
        config.require_signed_version = true;
        assert!(!trusted_configuration(&config));
        config.endpoints.push("https://example.invalid/update".parse().unwrap());
        assert!(trusted_configuration(&config));
        config.require_signed_version = false;
        assert!(!trusted_configuration(&config));
    }

    #[test]
    fn cancelled_checks_cannot_publish_their_result() {
        let mut disabled = Flow::<&str>::new(false);
        assert!(disabled.start_check(false).is_none());
        assert!(disabled.start_check(true).is_none());
        assert_eq!(disabled.view().actions, &[]);
        let mut flow = Flow::new(true);
        let stale = flow.start_check(false).unwrap();
        assert!(!flow.cancel(), "only an update can be cancelled");
        assert!(flow.close());
        assert_eq!((flow.view().status, flow.view().asked), (Status::Idle, None));
        let current = flow.start_check(false).unwrap();
        flow.checked(stale, Ok(Some(("1.0.0".into(), "stale"))));
        assert_eq!(flow.view().status, Status::Checking);
        flow.checked(current, Ok(Some(("2.0.0".into(), "verified"))));
        assert_eq!(flow.view().status, Status::Ready);
        assert_eq!(flow.view().version.as_deref(), Some("2.0.0"));
        assert!(flow.cancel());
        assert!(flow.take_install(false, || panic!("cancelled update tried to install")).is_none());
    }

    #[test]
    fn a_quiet_check_shows_only_an_update_that_the_person_did_not_cancel() {
        let found = |version: &str| Ok(Some((version.to_owned(), "verified")));
        let mut flow = Flow::new(true);
        for nothing in [Ok(None), Err(())] {
            let check = flow.start_check(true).unwrap();
            assert!(flow.start_check(true).is_none(), "two quiet checks at once");
            assert_eq!(flow.view().status, Status::Idle);
            assert!(!flow.checked(check, nothing));
            assert_eq!(flow.view().status, Status::Idle);
        }
        let check = flow.start_check(true).unwrap();
        assert!(flow.wants(check, "1.0.0"));
        assert!(flow.checked(check, found("1.0.0")));
        assert_eq!(flow.view().status, Status::Ready);
        assert!(flow.start_check(true).is_none(), "a check started over an update that is ready");
        assert!(flow.cancel());

        let check = flow.start_check(true).unwrap();
        assert!(!flow.wants(check, "1.0.0"));
        assert!(!flow.checked(check, Ok(None)));
        assert_eq!(flow.view().status, Status::Cancelled);
        let check = flow.start_check(true).unwrap();
        assert!(flow.wants(check, "1.1.0"), "a newer version is a new offer");
        assert!(flow.checked(check, found("1.1.0")));
        assert!(flow.cancel());

        // The second cancel does not bring the first version back.
        for version in ["1.0.0", "1.1.0"] {
            let check = flow.start_check(true).unwrap();
            assert!(!flow.wants(check, version));
        }
        let check = flow.start_check(true).unwrap();

        // The person asks during the quiet check: it goes on where they see it.
        assert!(flow.start_check(false).is_none(), "a second download");
        assert_eq!(flow.view().status, Status::Checking);
        assert!(flow.wants(check, "1.0.0"));
        assert!(flow.checked(check, Err(())));
        assert_eq!(flow.view().status, Status::Failed);
        let check = flow.start_check(true).unwrap();
        assert!(flow.start_check(false).is_none());
        assert!(flow.close());
        assert!(!flow.checked(check, found("1.1.0")));
        assert_eq!(flow.view().status, Status::Idle);
    }

    #[test]
    fn the_persons_check_stays_asked_until_they_close_it_or_install() {
        let found = || Ok(Some(("1.0.0".to_owned(), "verified")));
        for (result, ended, closed) in
            [(Ok(None), Status::Current, Status::Current), (Err(()), Status::Failed, Status::Idle), (found(), Status::Ready, Status::Ready)]
        {
            let mut flow = Flow::new(true);
            let check = flow.start_check(false).unwrap();
            assert_eq!(flow.view().asked, Some(check));
            assert!(flow.checked(check, result));
            assert_eq!((flow.view().status, flow.view().asked), (ended, Some(check)));
            assert!(!flow.close());
            assert_eq!((flow.view().status, flow.view().asked), (closed, None));
        }

        // The app's own check is not asked for, but one that the person joins is, under a new number.
        let mut flow = Flow::new(true);
        let first = flow.start_check(true).unwrap();
        assert_eq!(flow.view().asked, None);
        assert!(flow.start_check(false).is_none());
        assert_eq!(flow.view().asked, Some(first));
        assert!(flow.close());
        let second = flow.start_check(false).unwrap();
        assert_ne!(first, second);
        assert!(flow.checked(second, found()));

        // The card shows the install. Its failure stays there.
        assert!(flow.take_install(false, || Err(io::Error::other("no lock"))).is_none());
        assert_eq!((flow.view().status, flow.view().asked), (Status::Failed, None));
        assert!(!flow.close());
        assert_eq!(flow.view().status, Status::Failed);
    }

    #[test]
    fn an_install_waits_for_projects_and_terminal_and_cannot_be_cancelled_after_handoff() {
        for success in [false, true] {
            let mut flow = Flow::new(true);
            let check = flow.start_check(false).unwrap();
            flow.checked(check, Ok(Some(("1.0.0".into(), "verified"))));
            assert!(flow.take_install(true, || panic!("app tried to install with open projects")).is_none());
            assert_eq!(flow.view().status, Status::WaitingForProjects);
            assert!(flow.take_install(false, || Ok(None)).is_none());
            assert_eq!(flow.view().status, Status::WaitingForTerminal);
            let lock = tempfile::NamedTempFile::new().unwrap();
            let peer = lock.reopen().unwrap();
            let (package, exclusive) = flow
                .take_install(false, || {
                    let exclusive = lock.reopen()?;
                    exclusive.try_lock()?;
                    Ok(Some(exclusive))
                })
                .unwrap();
            assert_eq!(package, "verified");
            assert_eq!(flow.view().status, Status::Installing);
            assert!(!flow.cancel());
            assert!(flow.start_check(false).is_none());
            assert!(flow.start_check(true).is_none());
            let installed = install_under_lock(exclusive, || {
                assert!(matches!(peer.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)));
                success.then_some(()).ok_or("fake installer failed")
            });
            flow.installed(installed.is_ok());
            assert_eq!(flow.view().status, if success { Status::Relaunching } else { Status::Failed });
            if success {
                assert!(matches!(peer.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)));
                drop(installed.unwrap());
            }
            peer.try_lock_shared().unwrap();
        }
    }

    #[test]
    fn only_the_verified_package_for_the_announced_version_is_ready() {
        for (version, bytes, valid) in [(VERSION, PACKAGE, true), (VERSION, &b"damaged"[..], false), ("2.0.0", PACKAGE, false)] {
            let server = FakeRelease::start(Answer::Release(version, bytes));
            let mut context = tauri::test::mock_context(tauri::test::noop_assets());
            server.configure(context.config_mut());
            let app = tauri::test::mock_builder().plugin(tauri_plugin_updater::Builder::new().build()).build(context).unwrap();
            let result = tauri::async_runtime::block_on(download(app.handle(), |_| true));
            if valid {
                let verified = result.unwrap().unwrap();
                assert_eq!(verified.update.version, version);
                assert_eq!(verified.bytes, bytes);
            } else {
                assert!(matches!(result, Err(tauri_plugin_updater::Error::Minisign(_)) | Err(tauri_plugin_updater::Error::SignedVersionMismatch { .. })));
            }
            assert_eq!(server.requests(), ["/update", "/package"]);
        }
    }
}
