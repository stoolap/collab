//! Load a package through Tauri before making it available to the installer.

use std::fs::File;
use std::io;
use std::time::Duration;

use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

#[cfg(target_os = "macos")]
pub mod menu;
mod service;
pub use service::Updates;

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
    #[cfg(target_os = "macos")]
    Relaunch,
}

#[derive(serde::Serialize)]
pub struct View {
    status: Status,
    version: Option<String>,
    actions: &'static [Action],
}

struct Flow<P> {
    status: Status,
    package: Option<P>,
    version: Option<String>,
    check: u64,
}

impl<P> Flow<P> {
    fn new(enabled: bool) -> Self {
        Self { status: if enabled { Status::Idle } else { Status::Disabled }, package: None, version: None, check: 0 }
    }

    fn actions(&self) -> &'static [Action] {
        match self.status {
            Status::Idle | Status::Current | Status::Cancelled | Status::Failed => &[Action::Check],
            Status::Checking => &[Action::Cancel],
            Status::Ready | Status::WaitingForProjects | Status::WaitingForTerminal => &[Action::Install, Action::Cancel],
            #[cfg(target_os = "macos")]
            Status::RelaunchFailed => &[Action::Relaunch],
            Status::Disabled | Status::Installing | Status::Relaunching => &[],
        }
    }

    fn view(&self) -> View {
        View { status: self.status, version: self.version.clone(), actions: self.actions() }
    }

    fn start_check(&mut self) -> Option<u64> {
        if !self.actions().contains(&Action::Check) {
            return None;
        }
        self.status = Status::Checking;
        self.version = None;
        self.check = self.check.wrapping_add(1);
        Some(self.check)
    }

    fn checked(&mut self, check: u64, result: Result<Option<(String, P)>, ()>) {
        if self.status != Status::Checking || self.check != check {
            return;
        }
        self.status = match result {
            Ok(Some((version, package))) => {
                self.version = Some(version);
                self.package = Some(package);
                Status::Ready
            }
            Ok(None) => Status::Current,
            Err(()) => Status::Failed,
        };
    }

    fn cancel(&mut self) -> bool {
        if !self.actions().contains(&Action::Cancel) {
            return false;
        }
        self.package = None;
        self.status = Status::Cancelled;
        true
    }

    fn take_install(&mut self, projects: bool, try_lock: impl FnOnce() -> io::Result<Option<File>>) -> Option<(P, File)> {
        if !self.actions().contains(&Action::Install) {
            return None;
        }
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

async fn download<R: Runtime>(app: &AppHandle<R>) -> tauri_plugin_updater::Result<Option<Verified>> {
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
    let bytes = update.download(|_, _| {}, || {}).await?;
    Ok(Some(Verified { update, bytes }))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use super::*;

    const PACKAGE: &[u8] = b"collab update test package";
    // Generated for this fixture with minisign. The private key was discarded.
    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXkgQzI3MkU2QjUwRDdFQzZBNQpSV1NseG40TnRlWnl3azAvRXluZll6MURCVkxCdFZGRlJodE91bTFTa2JyUERpajhacUxzTUhMSQo=";
    const SIGNATURE: &str = concat!(
        "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG1pbmlzaWduIHNlY3JldCBrZXkKUlVTbHhuNE50ZVp5d25XOUxNWWNGUlNIbm9SYVZPdjdN",
        "c3RjSVJDa2o4c0RNRFlRQ2ZwSUFoL1FJaTZWaGVjYVhLTEltT3dhUkRkUEhJWWk4Mk5PR2FKK0RDc0VqSjNRdVFzPQp0cnVzdGVkIGNvbW1lbnQ6IGZp",
        "bGU6cGFja2FnZQl2ZXJzaW9uOjEuMC4wClVmYXdObjVLamNTK2Q5S2UxVzhybURMOHdQV3VRbHBCVTNsTFVlMHFhTGY1VXJzRkRWcndpck82QWltaDJE",
        "UUZKVG50VzU4Qlh3VWJXRHFlZGtLcUN3PT0K",
    );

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
        assert!(disabled.start_check().is_none());
        assert_eq!(disabled.view().actions, &[]);
        let mut flow = Flow::new(true);
        let stale = flow.start_check().unwrap();
        assert!(flow.cancel());
        let current = flow.start_check().unwrap();
        flow.checked(stale, Ok(Some(("1.0.0".into(), "stale"))));
        assert_eq!(flow.view().status, Status::Checking);
        flow.checked(current, Ok(Some(("2.0.0".into(), "verified"))));
        assert_eq!(flow.view().status, Status::Ready);
        assert_eq!(flow.view().version.as_deref(), Some("2.0.0"));
        assert!(flow.cancel());
        assert!(flow.take_install(false, || panic!("cancelled update tried to install")).is_none());
    }

    #[test]
    fn an_install_waits_for_projects_and_terminal_and_cannot_be_cancelled_after_handoff() {
        for success in [false, true] {
            let mut flow = Flow::new(true);
            let check = flow.start_check().unwrap();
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
            assert!(flow.start_check().is_none());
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
        for (version, bytes, valid) in [("1.0.0", PACKAGE, true), ("1.0.0", &b"damaged"[..], false), ("2.0.0", PACKAGE, false)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            // A release's latest.json names one package for each platform.
            let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
            let manifest = serde_json::json!({ "version": version, "platforms": {
                format!("{os}-{}", std::env::consts::ARCH): { "url": format!("{origin}/package"), "signature": SIGNATURE },
                "other-platform": { "url": format!("{origin}/other"), "signature": "" },
            } })
            .to_string();
            let server = std::thread::spawn(move || {
                for (path, body) in [("/update", manifest.as_bytes()), ("/package", bytes)] {
                    let (mut socket, _) = listener.accept().unwrap();
                    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut reader = BufReader::new(&mut socket);
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    assert!(line.starts_with(&format!("GET {path} ")), "{line}");
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                    socket.write_all(body).unwrap();
                }
            });
            let mut context = tauri::test::mock_context(tauri::test::noop_assets());
            context.config_mut().plugins.0.insert(
                "updater".into(),
                serde_json::json!({
                    "pubkey": KEY,
                    "endpoints": [format!("{origin}/update")],
                    "requireSignedVersion": true,
                    "dangerousInsecureTransportProtocol": true,
                }),
            );
            let app = tauri::test::mock_builder().plugin(tauri_plugin_updater::Builder::new().build()).build(context).unwrap();
            let result = tauri::async_runtime::block_on(download(app.handle()));
            if valid {
                let verified = result.unwrap().unwrap();
                assert_eq!(verified.update.version, version);
                assert_eq!(verified.bytes, bytes);
            } else {
                assert!(matches!(result, Err(tauri_plugin_updater::Error::Minisign(_)) | Err(tauri_plugin_updater::Error::SignedVersionMismatch { .. })));
            }
            server.join().unwrap();
        }
    }
}
