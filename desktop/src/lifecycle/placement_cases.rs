use tauri::{LogicalPosition, LogicalSize, Window};

use super::*;

const TEST: &str = "lifecycle::tests::placement_cases::the_window_opens_where_it_was_when_the_app_quit";
const DEFAULT: (i32, i32) = (1000, 700);
/// Position and size.
type Place = ((i32, i32), (i32, i32));
const PLACES: [Place; 2] = [((60, 40), (630, 520)), ((210, 90), (720, 480))];

#[test]
fn the_window_opens_where_it_was_when_the_app_quit() {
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
    let (send, first) = channel();
    let first = std::sync::Mutex::new(Some(first));
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .setup(move |app| {
            use gtk::prelude::*;
            let window = app.state::<Projects>().open(app.handle(), Ok(None))?.window();
            // The size when it first appears, before the person can see a change.
            window.gtk_window()?.connect_map_event(move |native, _| {
                let _ = send.send(native.size());
                gtk::glib::Propagation::Proceed
            });
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    app.run_return(move |app, event| {
        if let tauri::RunEvent::ExitRequested { code, api, .. } = &event {
            app.state::<Projects>().exit_requested(app, *code, api);
        }
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let (app, send, first) = (app.clone(), send.clone(), first.lock().unwrap().take().unwrap());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let first = first.recv_timeout(Duration::from_secs(10)).unwrap();
                let window = app.get_window(tabs::window::LABEL).unwrap();
                if restarted { reopened(&window, first) } else { moved(&window, first) }
            }));
            send.send(checked).unwrap();
            app.exit(0);
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
    if !restarted {
        // Quit saved the last move without the wait.
        assert_eq!(saved(), Some(PLACES[1]));
    }
    fs::write(dir.join("returned"), []).unwrap();
}

fn saved() -> Option<Place> {
    let file = collab::platform::paths::collab_home().unwrap().join("desktop-window.json");
    let record: serde_json::Value = serde_json::from_slice(&fs::read(file).ok()?).unwrap();
    let number = |field: &str| record[field].as_f64().map(|value| value as i32);
    Some(((number("x")?, number("y")?), (number("width")?, number("height")?)))
}

fn place(window: &Window, ((x, y), (width, height)): Place) {
    window.set_position(LogicalPosition::new(x, y)).unwrap();
    window.set_size(LogicalSize::new(width, height)).unwrap();
    until(|| is_at(window, ((x, y), (width, height))));
}

fn is_at(window: &Window, place: Place) -> bool {
    let (position, size) = (window.outer_position().unwrap(), window.inner_size().unwrap());
    ((position.x, position.y), (size.width as i32, size.height as i32)) == place
}

fn moved(window: &Window, first: (i32, i32)) {
    assert_eq!(first, DEFAULT, "a window with no saved place opens at the default size");
    place(window, PLACES[0]);
    until(|| saved() == Some(PLACES[0]));
    place(window, ((5, 5), (500, 400)));
    place(window, PLACES[1]);
}

fn reopened(window: &Window, first: (i32, i32)) {
    assert_eq!(first, PLACES[1].1, "the window appeared before it had its saved size");
    until(|| is_at(window, PLACES[1]));
}
