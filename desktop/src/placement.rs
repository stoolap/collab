//! Open the window at the size and place it last had.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::paths::write_secret;
use serde::{Deserialize, Serialize};
use tauri::{LogicalPosition, LogicalSize, PhysicalPosition, Window, WindowEvent};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos::maximize;
#[cfg(target_os = "macos")]
pub use macos::watch_fullscreen_exit;

/// In the person's Collab folder.
const FILE: &str = "desktop-window.json";
/// A drag sends an event per step. Save once it has stopped for this long.
const SETTLE: Duration = Duration::from_millis(300);
/// The part of the title bar that must be on a screen for the user to drag the window.
const GRIP: (f64, f64) = (100.0, 16.0);
const TITLE_BAR: f64 = 32.0;

/// The outer position and the inner size of a window that is not maximized.
///
/// The position is in the units in which the system lays out its screens: pixels on Windows, points elsewhere.
/// Tauri scales a macOS or GTK position by its own screen, so positions in pixels overlap between screens there.
/// The size is in logical pixels, so it looks the same on a screen of another scale.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

/// What `FILE` holds. A version that does not know a field ignores it.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
struct Record {
    #[serde(flatten)]
    place: Placement,
    /// The person hid the tab row.
    #[serde(default)]
    tabs_hidden: bool,
}

/// The work area of a screen in position units, and how many of them one logical pixel takes.
#[derive(Clone, Copy, Debug)]
struct Screen {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
}

/// Position units per pixel that Tauri reports at this scale.
fn unit(scale: f64) -> f64 {
    if cfg!(windows) { 1.0 } else { scale.recip() }
}

fn overlap(start: f64, length: f64, other: f64, other_length: f64) -> f64 {
    (start + length).min(other + other_length) - start.max(other)
}

impl Screen {
    fn holds_grip(&self, place: &Placement) -> bool {
        overlap(place.x, place.width * self.scale, self.x, self.width) >= GRIP.0 * self.scale
            && overlap(place.y, TITLE_BAR * self.scale, self.y, self.height) >= GRIP.1 * self.scale
    }

    fn distance(&self, place: &Placement) -> f64 {
        let apart_x = -overlap(place.x, place.width * self.scale, self.x, self.width);
        let apart_y = -overlap(place.y, place.height * self.scale, self.y, self.height);
        apart_x.max(0.0).hypot(apart_y.max(0.0))
    }
}

impl Placement {
    fn reachable(&self, screens: &[Screen]) -> bool {
        screens.iter().any(|screen| screen.holds_grip(self))
    }

    /// Keep a place the user can reach. Otherwise fit the whole window, with its frame, on the nearest screen.
    /// The first screen wins a tie.
    fn fit(self, frame: (f64, f64), screens: &[Screen]) -> Self {
        if self.reachable(screens) {
            return self;
        }
        let Some(screen) = screens.iter().min_by(|a, b| a.distance(&self).total_cmp(&b.distance(&self))) else { return self };
        let width = self.width.min(screen.width / screen.scale - frame.0);
        let height = self.height.min(screen.height / screen.scale - frame.1);
        let x = self.x.min(screen.x + screen.width - (width + frame.0) * screen.scale).max(screen.x);
        let y = self.y.min(screen.y + screen.height - (height + frame.1) * screen.scale).max(screen.y);
        Self { x, y, width, height, ..self }
    }

    /// Return none for a hidden or minimized window.
    fn of(window: &Window) -> tauri::Result<Option<Self>> {
        if !window.is_visible()? || window.is_minimized()? {
            return Ok(None);
        }
        let scale = window.scale_factor()?;
        let position = window.outer_position()?;
        let size = window.inner_size()?.to_logical::<f64>(scale);
        Ok(Some(Self {
            x: f64::from(position.x) * unit(scale),
            y: f64::from(position.y) * unit(scale),
            width: size.width,
            height: size.height,
            maximized: window.is_maximized()?,
        }))
    }

    /// Place a hidden window. Show it after this.
    pub fn apply(self, window: &Window) -> tauri::Result<()> {
        let (outer, inner) = (window.outer_size()?, window.inner_size()?);
        let scale = window.scale_factor()?;
        let frame = |outer: u32, inner: u32| f64::from(outer.saturating_sub(inner)) / scale;
        let place = self.fit((frame(outer.width, inner.width), frame(outer.height, inner.height)), &screens(window)?);
        // A move to a screen of another scale can change the size, so the size comes second.
        if cfg!(windows) {
            window.set_position(PhysicalPosition::new(place.x, place.y))?;
        } else {
            window.set_position(LogicalPosition::new(place.x, place.y))?;
        }
        window.set_size(LogicalSize::new(place.width, place.height))?;
        if place.maximized { maximize(window) } else { Ok(()) }
    }
}

#[cfg(not(target_os = "macos"))]
fn maximize(window: &Window) -> tauri::Result<()> {
    window.maximize()
}

/// The placement to save, from what the window reports at each event.
#[derive(Clone, Copy, Default)]
struct Track {
    last: Option<Placement>,
    /// The bounds before `last`. Windows and GTK can report the bounds of a maximized or
    /// fullscreen window before its new state, so `last` can hold those until the state comes.
    before: Option<Placement>,
}

impl Track {
    /// A maximized or fullscreen window keeps the bounds it returns to.
    fn report(&mut self, now: Placement, fullscreen: bool, screens: &[Screen]) {
        if now.maximized || fullscreen {
            if self.before.is_some() && self.last == Some(Placement { maximized: false, ..now }) {
                self.last = self.before;
            }
            if now.maximized {
                self.last = Some(Placement { maximized: true, ..self.last.unwrap_or(now) });
            }
        } else if self.last != Some(now) && now.reachable(screens) {
            // Windows moves a minimized window off every screen, so a place out of reach does not count.
            self.before = self.last.replace(now);
        }
    }
}

/// The primary screen comes first.
fn screens(window: &Window) -> tauri::Result<Vec<Screen>> {
    let screens = window.primary_monitor()?.into_iter().chain(window.available_monitors()?);
    Ok(screens
        .map(|monitor| {
            let (area, scale) = (monitor.work_area(), monitor.scale_factor());
            let unit = unit(scale);
            Screen {
                x: f64::from(area.position.x) * unit,
                y: f64::from(area.position.y) * unit,
                width: f64::from(area.size.width) * unit,
                height: f64::from(area.size.height) * unit,
                scale: scale * unit,
            }
        })
        .collect())
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One wait for any number of events.
#[derive(Default)]
struct Settle(Mutex<Option<Instant>>);

impl Settle {
    /// Return true when the caller must start the wait.
    fn event(&self) -> bool {
        lock(&self.0).replace(Instant::now()).is_none()
    }

    fn wait(&self) {
        loop {
            let left = {
                let mut last = lock(&self.0);
                let left = last.map_or(Duration::ZERO, |last| SETTLE.saturating_sub(last.elapsed()));
                if left.is_zero() {
                    *last = None;
                    return;
                }
                left
            };
            thread::sleep(left);
        }
    }
}

/// Saves the window's placement, and whether its tab row is hidden, in the person's Collab folder.
pub struct Keeper {
    home: PathBuf,
    track: Mutex<Track>,
    tabs_hidden: AtomicBool,
    saved: Mutex<Option<Record>>,
    settle: Settle,
}

impl Keeper {
    /// A record that cannot be read counts as none.
    pub fn new(home: PathBuf) -> Arc<Self> {
        let saved: Option<Record> = fs::read(home.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let track = Mutex::new(Track { last: saved.map(|saved| saved.place), before: None });
        let tabs_hidden = AtomicBool::new(saved.is_some_and(|saved| saved.tabs_hidden));
        Arc::new(Self { home, track, tabs_hidden, saved: Mutex::new(saved), settle: Settle::default() })
    }

    pub fn tabs_hidden(&self) -> bool {
        self.tabs_hidden.load(Ordering::Relaxed)
    }

    pub fn hide_tabs(&self, hidden: bool) {
        self.tabs_hidden.store(hidden, Ordering::Relaxed);
        self.write();
    }

    pub fn placement(&self) -> Option<Placement> {
        lock(&self.track).last
    }

    pub fn watch(self: &Arc<Self>, window: &Window) {
        if self.placement().is_none() {
            // The first event can already report a maximized window.
            self.look(window);
        }
        #[cfg(target_os = "macos")]
        {
            let (keeper, target) = (self.clone(), window.clone());
            let watched = macos::watch_live_resize(window, move || {
                keeper.read(&target);
                keeper.write_later(&target);
            });
            if let Err(error) = watched {
                eprintln!("Could not watch the Collab window's size: {error}");
            }
        }
        let (keeper, target) = (self.clone(), window.clone());
        window.on_window_event(move |event| {
            if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
                // The window can be maximized or minimized before the wait ends, so look now.
                keeper.look(&target);
                keeper.write_later(&target);
            }
        });
    }

    fn write_later(self: &Arc<Self>, window: &Window) {
        if !self.settle.event() {
            return;
        }
        let (keeper, target) = (self.clone(), window.clone());
        if let Err(error) = thread::Builder::new().name("window-place".into()).spawn(move || keeper.settled(target)) {
            *lock(&self.settle.0) = None;
            eprintln!("Could not watch the Collab window: {error}");
        }
    }

    fn settled(self: Arc<Self>, window: Window) {
        self.settle.wait();
        // Read every value in one turn of the main thread, then write the file off it.
        let (send, looked) = channel();
        let (keeper, target) = (self.clone(), window.clone());
        let asked = window.run_on_main_thread(move || {
            keeper.look(&target);
            let _ = send.send(());
        });
        if asked.is_ok() && looked.recv().is_ok() {
            self.write();
        }
    }

    fn look(&self, window: &Window) {
        #[cfg(target_os = "macos")]
        if macos::in_live_resize(window).unwrap_or(false) {
            return;
        }
        self.read(window);
    }

    fn read(&self, window: &Window) {
        let read = || {
            if let Some(now) = Placement::of(window)? {
                let (fullscreen, screens) = (window.is_fullscreen()?, screens(window)?);
                lock(&self.track).report(now, fullscreen, &screens);
            }
            tauri::Result::Ok(())
        };
        if let Err(error) = read() {
            eprintln!("Could not read the Collab window's place: {error}");
        }
    }

    /// Save on the main thread, before the window hides or the app quits.
    pub fn save(&self, window: &Window) {
        self.look(window);
        self.write();
    }

    fn write(&self) {
        let mut saved = lock(&self.saved);
        let Some(place) = self.placement() else { return };
        let last = Record { place, tabs_hidden: self.tabs_hidden() };
        if Some(last) == *saved {
            return;
        }
        match write_secret(&self.home, FILE, &last) {
            Ok(()) => *saved = Some(last),
            Err(error) => eprintln!("Could not save the Collab window's place: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Screen = Screen { x: 0.0, y: 25.0, width: 1920.0, height: 1015.0, scale: 1.0 };
    const RIGHT: Screen = Screen { x: 1920.0, y: 0.0, width: 2880.0, height: 1800.0, scale: 2.0 };
    const FRAME: (f64, f64) = (16.0, 39.0);

    fn at(x: f64, y: f64, width: f64, height: f64) -> Placement {
        Placement { x, y, width, height, maximized: false }
    }

    #[test]
    fn a_record_of_an_older_version_shows_the_tabs_and_that_version_reads_a_new_one() {
        let place = at(10.0, 20.0, 800.0, 600.0);
        let old = serde_json::to_vec(&place).unwrap();
        assert_eq!(serde_json::from_slice::<Record>(&old).unwrap(), Record { place, tabs_hidden: false });
        let new = serde_json::to_vec(&Record { place, tabs_hidden: true }).unwrap();
        assert_eq!(serde_json::from_slice::<Placement>(&new).unwrap(), place);
        assert!(serde_json::from_slice::<Record>(&new).unwrap().tabs_hidden);
    }

    #[test]
    fn a_reachable_place_stays_and_a_lost_one_fits_on_the_nearest_screen() {
        let both = [MAIN, RIGHT];
        for (case, saved, screens, expected) in [
            ("inside", at(300.0, 200.0, 630.0, 520.0), &both[..], at(300.0, 200.0, 630.0, 520.0)),
            ("partly off the left edge", at(-500.0, 200.0, 630.0, 520.0), &both, at(-500.0, 200.0, 630.0, 520.0)),
            ("on the second screen", at(2400.0, 100.0, 900.0, 600.0), &both, at(2400.0, 100.0, 900.0, 600.0)),
            ("second screen gone", at(2400.0, 100.0, 900.0, 600.0), &both[..1], at(1004.0, 100.0, 900.0, 600.0)),
            ("too little left to grab", at(-540.0, 200.0, 630.0, 520.0), &both, at(0.0, 200.0, 630.0, 520.0)),
            ("title bar above the screen", at(300.0, -300.0, 630.0, 520.0), &both[..1], at(300.0, 25.0, 630.0, 520.0)),
            ("title bar below the screen", at(300.0, 1030.0, 630.0, 520.0), &both[..1], at(300.0, 481.0, 630.0, 520.0)),
            ("larger than the screen", at(9000.0, 9000.0, 3000.0, 2000.0), &both[..1], at(0.0, 25.0, 1904.0, 976.0)),
            ("scaled screen", at(9000.0, 100.0, 900.0, 600.0), &both, at(2968.0, 100.0, 900.0, 600.0)),
            ("no screen known", at(9000.0, 100.0, 900.0, 600.0), &[], at(9000.0, 100.0, 900.0, 600.0)),
        ] {
            assert_eq!(saved.fit(FRAME, screens), expected, "{case}");
            let maximized = Placement { maximized: true, ..saved };
            assert_eq!(maximized.fit(FRAME, screens), Placement { maximized: true, ..expected }, "{case}, maximized");
        }
    }

    #[test]
    fn a_maximized_or_minimized_window_keeps_its_last_normal_bounds() {
        let (old, new) = (at(300.0, 200.0, 630.0, 520.0), at(200.0, 100.0, 900.0, 640.0));
        let early = at(0.0, 25.0, 1920.0, 1015.0);
        let max = |place| Placement { maximized: true, ..place };
        let minimized = at(-32000.0, -32000.0, 160.0, 28.0);
        let (normal, full) = (false, true);
        for (case, saved, reports, expected) in [
            // No time passes between the events, so no case may need a wait.
            ("resized, then maximized", Some(old), &[(new, normal), (max(early), normal)][..], Some(max(new))),
            ("the bounds come before the state", Some(old), &[(new, normal), (early, normal), (max(early), normal), (max(early), normal)], Some(max(new))),
            ("restored, the bounds come first", Some(max(old)), &[(max(early), normal), (max(old), normal), (old, normal)], Some(old)),
            ("resized, then minimized", Some(old), &[(new, normal), (minimized, normal)], Some(new)),
            ("resized, then fullscreen", Some(old), &[(new, normal), (early, normal), (early, full)], Some(new)),
            ("first seen maximized", None, &[(max(early), normal)], Some(max(early))),
            ("first seen minimized", None, &[(minimized, normal)], None),
        ] {
            let mut track = Track { last: saved, before: None };
            reports.iter().for_each(|&(now, fullscreen)| track.report(now, fullscreen, &[MAIN]));
            assert_eq!(track.last, expected, "{case}");
        }
    }

    #[test]
    fn the_window_place_lasts_and_an_unreadable_record_counts_as_none() {
        let home = tempfile::tempdir().unwrap();
        let keeper = Keeper::new(home.path().join("home"));
        assert_eq!(keeper.placement(), None);
        keeper.write();
        assert!(!home.path().join("home").exists(), "no place is known yet");
        let place = Placement { maximized: true, ..at(40.0, 60.0, 802.4, 520.0) };
        lock(&keeper.track).last = Some(place);
        keeper.write();
        assert_eq!(Keeper::new(home.path().join("home")).placement(), Some(place));
        fs::write(home.path().join("home").join(FILE), br#"{"x":4"#).unwrap();
        assert_eq!(Keeper::new(home.path().join("home")).placement(), None);
    }

    #[test]
    fn a_drag_starts_one_wait_and_the_next_drag_another() {
        let settle = Settle::default();
        for _ in 0..2 {
            assert_eq!((0..1000).filter(|_| settle.event()).count(), 1);
            let started = Instant::now();
            settle.wait();
            assert!(started.elapsed() >= SETTLE - Duration::from_millis(50));
        }
    }
}
