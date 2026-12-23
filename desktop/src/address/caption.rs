//! Only a marked main document can use its window's title strip.

use std::time::{Duration, Instant};

use tauri::Url;

const PROBE_LIMIT: Duration = Duration::from_millis(250);
const ACTION_LIMIT: Duration = Duration::from_millis(250);
pub(super) const SCHEME: &str = "collab-caption";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Drag,
    Zoom,
}

impl Action {
    fn from_url(url: &Url) -> Option<Self> {
        match url.as_str() {
            "collab-caption://drag/" => Some(Self::Drag),
            "collab-caption://zoom/" => Some(Self::Zoom),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Document {
    generation: u64,
    phase: Phase,
    actions: [Option<Instant>; 2],
}

#[derive(Default)]
enum Phase {
    #[default]
    Loading,
    Probing(Instant),
    System,
    Overlay,
}

impl Document {
    fn start(&mut self) -> bool {
        self.generation += 1;
        matches!(std::mem::replace(&mut self.phase, Phase::Loading), Phase::Overlay)
    }

    fn probe(&mut self, now: Instant) -> Option<u64> {
        if !matches!(self.phase, Phase::Loading) {
            return None;
        }
        self.phase = Phase::Probing(now + PROBE_LIMIT);
        Some(self.generation)
    }

    fn settle(&mut self, generation: u64, result: &str, now: Instant) -> Option<bool> {
        if self.generation != generation || !matches!(self.phase, Phase::Probing(_)) {
            return None;
        }
        let overlay = result == r#""left-v1""# && matches!(self.phase, Phase::Probing(until) if now < until);
        self.phase = Phase::System;
        Some(overlay)
    }

    fn take_action(&mut self, action: Action, now: Instant) -> bool {
        let last = &mut self.actions[action as usize];
        if !matches!(self.phase, Phase::Overlay) || last.is_some_and(|last| now.duration_since(last) < ACTION_LIMIT) {
            return false;
        }
        *last = Some(now);
        true
    }

    fn title(&self, current: &Url, home: &Url, title: &str) -> Option<String> {
        (matches!(self.phase, Phase::Overlay) && super::same_site(current, home)).then(|| crate::projects::caption_title_script(title, 512))
    }
}

#[cfg(target_os = "macos")]
pub(crate) use mac::State;
#[cfg(target_os = "macos")]
pub(super) use mac::{finished, signal, started};

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::{Arc, Mutex, MutexGuard, mpsc::Sender};

    use dispatch2::{DispatchQueue, DispatchTime};
    use tauri::{AppHandle, Webview};

    use super::*;
    use crate::address::{Loaded, same_site};
    use crate::{caption, tabs};

    // WebKit evaluates this in the main frame. Nothing in the result is executable.
    const MARKER: &str = r#"document.head?.querySelector('meta[name="collab-window-controls"]')?.content ?? ''"#;

    #[derive(Clone, Default)]
    pub(crate) struct State(Arc<Mutex<Document>>);

    impl State {
        fn lock(&self) -> MutexGuard<'_, Document> {
            self.0.lock().unwrap_or_else(|error| error.into_inner())
        }

        pub(crate) fn active(&self) -> bool {
            matches!(self.lock().phase, Phase::Overlay)
        }

        pub(crate) fn publish(&self, view: &Webview, home: &Url, title: &str) {
            let script = view.url().ok().and_then(|current| self.lock().title(&current, home, title));
            if let Some(script) = script {
                let _ = view.eval(script);
            }
        }
    }

    pub(crate) fn started(state: &State, view: &Webview) {
        let was_overlay = state.lock().start();
        if was_overlay && let Err(error) = caption::remote(&view.window(), false) {
            eprintln!("Could not restore the address title bar: {error}");
        }
    }

    pub(crate) fn finished(state: &State, view: &Webview, url: &Url, load: &Sender<Loaded>) {
        let Some(generation) = state.lock().probe(Instant::now()) else { return };
        let settle = {
            let (state, view, url, load) = (state.clone(), view.clone(), url.clone(), load.clone());
            move |marker: &str| {
                let Some(overlay) = state.lock().settle(generation, marker, Instant::now()) else { return };
                if overlay && view.url().is_ok_and(|current| current == url) {
                    let result = view.window().is_fullscreen().and_then(|fullscreen| {
                        view.eval(caption::script(fullscreen))?;
                        caption::remote(&view.window(), true)
                    });
                    if let Err(error) = result {
                        let _ = view.eval(caption::script(true));
                        eprintln!("Could not install the address title strip: {error}");
                    } else {
                        state.lock().phase = Phase::Overlay;
                        if let Ok(title) = tabs::title(&view) {
                            state.publish(&view, &url, &title);
                        }
                    }
                }
                let _ = load.send(Ok(()));
            }
        };
        let timeout = settle.clone();
        let timer = DispatchTime::try_from(PROBE_LIMIT).ok().is_some_and(|when| DispatchQueue::main().after(when, move || timeout("")).is_ok());
        if !timer
            || view
                .eval_with_callback(MARKER, {
                    let settle = settle.clone();
                    move |marker| settle(&marker)
                })
                .is_err()
        {
            settle("");
        }
    }

    pub(crate) fn signal(state: &State, app: &AppHandle, label: &str, home: &Url, url: &Url) {
        let Some(action) = Action::from_url(url) else { return };
        if !state.active() {
            return;
        }
        let Some(view) = tabs::page(app, label) else { return };
        let window = view.window();
        if !window.is_focused().unwrap_or(false) || window.is_fullscreen().unwrap_or(true) || !view.url().is_ok_and(|url| same_site(&url, home)) {
            return;
        }
        if state.lock().take_action(action, Instant::now()) {
            let _ = match action {
                Action::Drag => window.start_dragging(),
                Action::Zoom if window.is_resizable().unwrap_or(false) => match window.is_maximized() {
                    Ok(true) => window.unmaximize(),
                    Ok(false) if window.is_maximizable().unwrap_or(false) => window.maximize(),
                    _ => Ok(()),
                },
                Action::Zoom => Ok(()),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_caption_addresses_are_actions() {
        let parse = |url| {
            let url = Url::parse(url).unwrap();
            (url.scheme() == SCHEME).then(|| Action::from_url(&url)).flatten()
        };
        assert_eq!(parse("collab-caption://drag/"), Some(Action::Drag));
        assert_eq!(parse("collab-caption://zoom/"), Some(Action::Zoom));
        for url in ["collab-caption://ready/", "collab-caption://drag/?x=1", "collab-caption://zoom/#main", "collab-caption://other@drag/", "https://drag/"] {
            assert_eq!(parse(url), None, "{url}");
        }
    }

    #[test]
    fn only_a_marked_same_site_document_gets_its_clean_window_title() {
        let home = Url::parse("http://127.0.0.1:8040/").unwrap();
        let lost = Url::parse("tauri://localhost/lost.html").unwrap();
        let title = "fold\"er</script>\u{202e} — ho\"st</script>\n\u{2067} (Disconnected)";
        let now = Instant::now();
        let mut doc = Document::default();
        let generation = doc.probe(now).unwrap();
        assert_eq!(doc.settle(generation, "", now), Some(false));
        assert!(doc.title(&home, &home, title).is_none());
        doc.phase = Phase::Overlay;
        assert!(doc.title(&lost, &home, title).is_none());
        let script = doc.title(&home, &home, title).unwrap();
        let value = script
            .strip_prefix("document.documentElement.setAttribute('data-window-title',")
            .unwrap()
            .strip_suffix(");window.dispatchEvent(new Event('window-controls-change'))")
            .unwrap();
        assert_eq!(serde_json::from_str::<String>(value).unwrap(), "fold\"er</script> — ho\"st</script> (Disconnected)");
        assert_eq!(doc.title(&home, &home, &"x".repeat(600)), doc.title(&home, &home, &"x".repeat(512)));
        assert!(doc.start());
        assert!(doc.title(&home, &home, title).is_none());
    }

    #[test]
    fn an_unmarked_or_expired_probe_cannot_open_the_strip() {
        let now = Instant::now();
        for (value, elapsed) in [("", Duration::ZERO), ("left-v1", Duration::ZERO), (r#""left-v1""#, PROBE_LIMIT)] {
            let mut doc = Document::default();
            let generation = doc.probe(now).unwrap();
            assert!(!doc.take_action(Action::Drag, now));
            assert_eq!(doc.settle(generation, value, now + elapsed), Some(false));
            assert_eq!(doc.settle(generation, r#""left-v1""#, now + elapsed), None);
            assert!(!doc.take_action(Action::Zoom, now + elapsed));
        }
    }

    #[test]
    fn a_new_document_invalidates_the_previous_probe_and_actions() {
        let now = Instant::now();
        let mut doc = Document::default();
        let old = doc.probe(now).unwrap();
        assert!(!doc.start());
        let new = doc.probe(now).unwrap();
        assert_eq!(doc.settle(old, r#""left-v1""#, now), None);
        assert_eq!(doc.settle(new, r#""left-v1""#, now), Some(true));
        doc.phase = Phase::Overlay;
        assert!(doc.take_action(Action::Drag, now));
        assert!(doc.take_action(Action::Zoom, now));
        assert!(!doc.take_action(Action::Drag, now));
        assert!(!doc.take_action(Action::Zoom, now));
        assert!(doc.take_action(Action::Drag, now + ACTION_LIMIT));
        assert!(doc.start());
        assert!(!doc.take_action(Action::Zoom, now + ACTION_LIMIT));
    }
}
