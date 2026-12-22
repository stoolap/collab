use std::fs::File;
use std::io;
use std::sync::{Mutex, MutexGuard, PoisonError};

use collab::platform::package::Package;
use tauri::async_runtime::{self, JoinHandle};
use tauri::{AppHandle, Manager};

use super::{Action, Flow, Status, Verified, View, download, install_under_lock};
use crate::{projects::Projects, transport};

pub struct Updates(Mutex<State>);

struct State {
    flow: Flow<Verified>,
    package: Option<Package>,
    running: Option<File>,
    installed: Option<File>,
    check: Option<JoinHandle<()>>,
}

impl Updates {
    pub fn new(package: Option<(Package, File)>, config: &tauri::Config) -> Self {
        let enabled = !cfg!(target_os = "linux")
            && !cfg!(debug_assertions)
            && package.is_some()
            && std::env::var_os("COLLAB_NO_UPDATE").is_none()
            && config
                .plugins
                .0
                .get("updater")
                .and_then(|value| serde_json::from_value::<tauri_plugin_updater::Config>(value.clone()).ok())
                .is_some_and(|config| super::trusted_configuration(&config));
        let (package, running) = package.unzip();
        Self(Mutex::new(State { flow: Flow::new(enabled), package, running, installed: None, check: None }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> View {
        self.state().flow.view()
    }

    #[cfg(target_os = "macos")]
    pub fn ready_for(&self, version: &str) -> bool {
        let state = self.state();
        state.flow.status == Status::Ready && state.flow.version.as_deref() == Some(version)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub fn show_fixture(app: &AppHandle, status: Status, version: &str) {
        {
            let updates = app.state::<Self>();
            let mut state = updates.state();
            state.flow.status = status;
            state.flow.version = Some(version.into());
        }
        refresh(app);
    }

    pub fn blocks_projects(&self) -> bool {
        let state = self.state();
        state.package.is_some() && state.running.is_none()
    }

    pub fn installing(&self) -> bool {
        self.state().flow.status == Status::Installing
    }

    pub fn stop(&self) {
        if let Some(check) = self.state().check.take() {
            check.abort();
        }
    }

    // Run actions on the app thread so a project cannot start between the
    // last project check and the transfer to the installation task.
    pub fn act(app: &AppHandle, action: Action) {
        let updates = app.state::<Self>();
        let mut state = updates.state();
        let projects = app.state::<Projects>();
        if projects.quitting() || !state.flow.actions().contains(&action) {
            return;
        }
        match action {
            Action::Check => {
                if let Err(error) = state.restore_running() {
                    eprintln!("Could not resume using the Collab package: {error}");
                    return;
                }
                if let Some(check) = state.flow.start_check() {
                    let app = app.clone();
                    state.check = Some(async_runtime::spawn(async move {
                        let result = match download(&app).await {
                            Ok(update) => Ok(update.map(|update| (update.update.version.clone(), update))),
                            Err(error) => {
                                eprintln!("Could not check the Collab update: {error}");
                                Err(())
                            }
                        };
                        let handle = app.clone();
                        let _ = app.run_on_main_thread(move || {
                            let view = {
                                let updates = handle.state::<Self>();
                                let mut state = updates.state();
                                if state.flow.check != check || state.flow.status != Status::Checking {
                                    return;
                                }
                                state.check = None;
                                state.flow.checked(check, result);
                                state.flow.view()
                            };
                            #[cfg(not(target_os = "linux"))]
                            if view.status == Status::Ready
                                && let Some(version) = view.version.as_deref()
                            {
                                crate::notices::Notifications::update_ready(&handle, version);
                            }
                            #[cfg(target_os = "linux")]
                            let _ = view;
                            refresh(&handle);
                        });
                    }));
                }
            }
            Action::Cancel => {
                if state.flow.cancel()
                    && let Some(check) = state.check.take()
                {
                    check.abort();
                }
            }
            Action::Install => {
                let State { flow, package, running, .. } = &mut *state;
                let Some(package) = package else { return };
                if let Some((verified, exclusive)) = flow.take_install(projects.has_projects(), || package.try_handoff(running)) {
                    let app = app.clone();
                    async_runtime::spawn_blocking(move || Self::install(&app, verified, exclusive));
                }
            }
            #[cfg(target_os = "macos")]
            Action::Relaunch => {
                state.flow.status = Status::Relaunching;
                drop(state);
                Self::relaunch(app);
                return;
            }
        }
        drop(state);
        refresh(app);
    }

    fn install(app: &AppHandle, verified: Verified, exclusive: File) {
        // macOS replaces the bundle here. Windows starts NSIS and exits on
        // success; NSIS must acquire this lock before its first write.
        let result = install_under_lock(exclusive, || verified.update.install(verified.bytes));
        let installed = app.state::<Self>().state().finish_install(result);
        if installed {
            Self::relaunch(app);
        } else {
            refresh(app);
        }
    }

    fn relaunch(app: &AppHandle) {
        #[cfg(target_os = "macos")]
        if let Err(error) = relaunch_bundle() {
            eprintln!("Could not relaunch the updated Collab app: {error}");
            app.state::<Self>().state().flow.status = Status::RelaunchFailed;
            refresh(app);
            return;
        }
        app.exit(0);
    }
}

fn refresh(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    super::menu::refresh(app);
    transport::recent_changed(app);
}

impl State {
    fn finish_install(&mut self, result: Result<File, impl std::fmt::Display>) -> bool {
        self.flow.installed(result.is_ok());
        match result {
            Ok(exclusive) => {
                self.installed = Some(exclusive);
                true
            }
            Err(error) => {
                eprintln!("Could not install the Collab update: {error}");
                if let Err(error) = self.restore_running() {
                    eprintln!("Could not resume using the Collab package: {error}");
                }
                false
            }
        }
    }

    fn restore_running(&mut self) -> io::Result<()> {
        if self.running.is_none()
            && let Some(package) = &self.package
        {
            self.running = Some(package.running()?);
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn a_failed_install_restores_the_apps_shared_package_lock() {
    let home = tempfile::tempdir().unwrap();
    let package = Package::for_test(home.path());
    let peer = Package::for_test(home.path());
    let updates = Updates::new(Some((package, peer.running().unwrap())), &tauri::Config::default());
    let exclusive = {
        let mut state = updates.state();
        let State { package, running, .. } = &mut *state;
        package.as_ref().unwrap().try_handoff(running).unwrap().unwrap()
    };
    assert!(updates.blocks_projects());
    let result = install_under_lock(exclusive, || {
        assert_eq!(peer.running().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        Err("fake installer failed")
    });
    assert!(!updates.state().finish_install(result));
    assert_eq!(updates.view().status, Status::Failed);
    assert!(peer.try_install().unwrap().is_none(), "the app did not restore its shared lock");
    assert!(!updates.blocks_projects());
    // Project startup can acquire its own share without releasing the app's.
    drop(peer.running().unwrap());
    drop(updates);
    assert!(peer.try_install().unwrap().is_some());
}

#[cfg(target_os = "macos")]
fn relaunch_bundle() -> io::Result<()> {
    use std::process::{Command, Stdio};

    let exe = std::env::current_exe()?;
    let bundle = exe.ancestors().nth(3).filter(|path| path.extension().is_some_and(|ext| ext == "app"));
    let bundle = bundle.ok_or_else(|| io::Error::other("Could not find the updated Collab app bundle"))?;
    // Open the bundle normally after both desktop ownership and the process
    // have ended. `open -n` can leave a second Dock icon during the handoff.
    Command::new("/bin/sh")
        .args(["-c", "while kill -0 \"$1\" 2>/dev/null; do sleep 0.1; done; exec /usr/bin/open \"$2\"", "collab-relaunch"])
        .arg(std::process::id().to_string())
        .arg(bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
