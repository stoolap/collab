//! Ask before the app ends a page that holds unsaved text.
//!
//! A native close does not wait for the page's own `beforeunload` question.

use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, Webview};

use crate::lifecycle::{DialogChoice, close_dialog};
use crate::projects::Projects;
use crate::tabs;

pub(crate) const TITLE: &str = "Discard unsaved changes?";
/// A page that hangs cannot keep its tab open for longer.
const LIMIT: Duration = Duration::from_secs(1);
/// The page answers with one bit: whether it would ask before it goes away.
const CHECK: &str = "!window.dispatchEvent(new Event('beforeunload', { cancelable: true }))";

/// Run `end` on the app thread, after the person agrees if a page in `windows` holds unsaved text.
/// A second request with the same `key` does nothing while the first one is open.
pub(crate) fn guard(app: &AppHandle, key: &str, windows: Vec<Webview>, end: impl FnOnce() + Send + 'static) {
    if !app.state::<Projects>().begin_question(key) {
        return;
    }
    let (app, key) = (app.clone(), key.to_owned());
    // The answers arrive on the app thread, so another one waits for them.
    thread::spawn(move || {
        let unsaved = unsaved(windows);
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            let finish = {
                let app = ui.clone();
                move |agreed| {
                    app.state::<Projects>().finish_question(&key);
                    if agreed {
                        end();
                    }
                }
            };
            // A page can close while the others answer.
            let unsaved: Vec<_> = unsaved.into_iter().filter(|page| tabs::page(&ui, page.label()).is_some()).collect();
            let Some(window) = unsaved.first() else { return finish(true) };
            tabs::raise(window);
            close_dialog(window, TITLE, &message(unsaved.len()), &[DialogChoice::Discard], move |choice| finish(choice == DialogChoice::Discard));
        });
    });
}

fn message(windows: usize) -> String {
    match windows {
        1 => "This tab has unsaved changes. They will be lost.".into(),
        _ => format!("{windows} tabs have unsaved changes. They will be lost."),
    }
}

/// The pages that hold unsaved text. It waits for the pages, so not on the app thread.
pub(crate) fn unsaved(windows: Vec<Webview>) -> Vec<Webview> {
    let (send, answers) = channel();
    let asked = windows
        .iter()
        .enumerate()
        .filter(|(i, window)| {
            let (send, i) = (send.clone(), *i);
            let answered = move |answer| {
                let _ = send.send((i, answer == "true"));
            };
            window.eval_with_callback(CHECK, answered).is_ok()
        })
        .count();
    let until = Instant::now() + LIMIT;
    let mut found: Vec<_> = (0..asked)
        .map_while(|_| answers.recv_timeout(until.saturating_duration_since(Instant::now())).ok())
        .filter_map(|(i, unsaved)| unsaved.then_some(i))
        .collect();
    found.sort_unstable();
    found.into_iter().map(|i| windows[i].clone()).collect()
}
