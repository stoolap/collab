use std::cell::RefCell;
use std::rc::Rc;

use tauri::{LogicalPosition, LogicalSize};

use super::*;

const TEST: &str = "lifecycle::tests::placement_cases::each_project_window_opens_where_it_was_when_the_app_quit";
const DEFAULT: (i32, i32) = (1000, 700);
/// Project, position and size.
type Place = (&'static str, (i32, i32), (i32, i32));
const PLACES: [Place; 2] = [("a", (60, 40), (630, 520)), ("b", (210, 90), (720, 480))];

#[test]
fn each_project_window_opens_where_it_was_when_the_app_quit() {
    let Ok(dir) = std::env::var("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        for stage in ["first", "second"] {
            fs::write(dir.path().join("stage"), stage).unwrap();
            run_window_test(TEST, dir.path(), &home, dir.path(), None);
            fs::remove_file(dir.path().join("returned")).unwrap();
        }
        return;
    };
    let dir = PathBuf::from(dir);
    let restarted = fs::read_to_string(dir.join("stage")).unwrap() == "second";
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .setup(|app| {
            app.state::<Projects>().open(app.handle(), Ok(None))?;
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let trial = dir.clone();
    let (send, result) = channel();
    app.run_return(move |app, event| {
        if let tauri::RunEvent::ExitRequested { code, api, .. } = &event {
            app.state::<Projects>().exit_requested(app, *code, api);
        }
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let (app, dir, send) = (app.clone(), trial.clone(), send.clone());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| if restarted { reopened(&app, &dir) } else { moved(&app, &dir) }));
            send.send(checked).unwrap();
            app.exit(0);
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
    if !restarted {
        // Quit saved the last move without the wait.
        assert_eq!(saved(&dir, "b"), Some(PLACES[1]));
    }
    fs::write(dir.join("returned"), []).unwrap();
}

/// Open a project on the main thread. Return its window and its size when it first appeared.
fn open(app: &tauri::AppHandle, root: &Path) -> (WebviewWindow, (i32, i32)) {
    fs::create_dir_all(root).unwrap();
    let (send, opened) = channel();
    let (ui, root) = (app.clone(), root.canonicalize().unwrap());
    app.run_on_main_thread(move || {
        let projects = ui.state::<Projects>();
        projects.open(&ui, Ok(Some(root.clone()))).unwrap();
        let window = projects.project_window(&ui, &root).unwrap();
        let native = window.gtk_window().unwrap();
        if native.is_mapped() {
            send.send((window, native.size())).unwrap();
            return;
        }
        let first = Rc::new(RefCell::new(Some((send, window))));
        native.connect_map_event(move |native, _| {
            if let Some((send, window)) = first.borrow_mut().take() {
                send.send((window, native.size())).unwrap();
            }
            gtk::glib::Propagation::Proceed
        });
    })
    .unwrap();
    opened.recv_timeout(Duration::from_secs(10)).unwrap()
}

fn record(dir: &Path, name: &str) -> PathBuf {
    Paths::near(&dir.join(name)).unwrap().data.join("desktop-recent.json")
}

fn saved(dir: &Path, name: &'static str) -> Option<Place> {
    let record: serde_json::Value = serde_json::from_slice(&fs::read(record(dir, name)).unwrap()).unwrap();
    let number = |field: &str| record["window"][field].as_f64().map(|value| value as i32);
    Some((name, (number("x")?, number("y")?), (number("width")?, number("height")?)))
}

fn place(window: &WebviewWindow, (x, y): (i32, i32), (width, height): (i32, i32)) {
    window.set_position(LogicalPosition::new(x, y)).unwrap();
    window.set_size(LogicalSize::new(width, height)).unwrap();
}

fn is_at(window: &WebviewWindow, (x, y): (i32, i32), (width, height): (i32, i32)) -> bool {
    let (position, size) = (window.outer_position().unwrap(), window.inner_size().unwrap());
    (position.x, position.y, size.width as i32, size.height as i32) == (x, y, width, height)
}

fn moved(app: &tauri::AppHandle, dir: &Path) {
    for (name, position, size) in PLACES {
        let root = dir.join(name);
        fs::create_dir(&root).unwrap();
        let record = record(dir, name);
        fs::create_dir_all(record.parent().unwrap()).unwrap();
        fs::write(&record, br#"{"last_opened":7,"removed":false}"#).unwrap();
        let (window, first) = open(app, &root);
        assert_eq!(first, DEFAULT, "a project with no saved window opens at the default size");
        place(&window, (5, 5), (500, 400));
        until(|| is_at(&window, (5, 5), (500, 400)));
        place(&window, position, size);
        until(|| is_at(&window, position, size));
        if name == "a" {
            until(|| saved(dir, name) == Some((name, position, size)));
        }
    }
}

fn reopened(app: &tauri::AppHandle, dir: &Path) {
    for (name, position, size) in PLACES {
        let (window, first) = open(app, &dir.join(name));
        assert_eq!(first, size, "{name} appeared before it had its saved size");
        until(|| is_at(&window, position, size));
    }
    let new = dir.join("new");
    assert_eq!(open(app, &new).1, DEFAULT);
    thread::sleep(Duration::from_millis(500));
    assert!(!record(dir, "new").parent().unwrap().exists(), "the window alone made a data directory for a project that never ran");
}
