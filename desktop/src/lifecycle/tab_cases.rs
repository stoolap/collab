//! The one window: its row of tabs, and what each close does.
//! The projects have no process here: the case ends them itself.

use crate::notices::Notifications;
use collab::app::{FailedMember, StatusEvent, UnreadMessage, WaitKind, Waiting};

use super::address_cases::{addresses, enter, opened, page, run, site};
use super::start_button_cases::point;
use super::*;

pub(super) const CANCEL: Option<gtk::ResponseType> = Some(gtk::ResponseType::Cancel);
pub(super) const KEEP: Option<gtk::ResponseType> = Some(gtk::ResponseType::Accept);
pub(super) const STOP: Option<gtk::ResponseType> = Some(gtk::ResponseType::Reject);

/// Run `act` on the main thread and wait for its answer.
pub(super) fn on_main<T: Send + 'static>(app: &tauri::AppHandle, act: impl FnOnce(&tauri::AppHandle) -> T + Send + 'static) -> T {
    let (send, answer) = channel();
    let ui = app.clone();
    app.run_on_main_thread(move || send.send(act(&ui)).unwrap()).unwrap();
    answer.recv_timeout(LIMIT).unwrap()
}

/// A running project named `name`, in the last tab and in front.
pub(super) fn project(app: &tauri::AppHandle, name: &str) -> (Webview, Lifecycle) {
    let root = collab::platform::paths::collab_home().unwrap().join("work").join(name);
    fs::create_dir_all(&root).unwrap();
    let label = format!("project-of-{name}");
    let made = on_main(app, move |app| {
        let lifecycle = Lifecycle::default();
        let page = transport::worker_page(app, &label, lifecycle.clone()).unwrap();
        assert!(app.state::<Projects>().claim(&page, &Paths::for_dir(&root).unwrap()));
        lifecycle.lock().phase = Phase::Running;
        tabs::raise(&page);
        (page, lifecycle)
    });
    page_shows(&made.0, "project-ready", "document.getElementById('connection-message')");
    made
}

/// The process of a project that was asked to stop ends.
fn end(page: &Webview, lifecycle: &Lifecycle) {
    until(|| lifecycle.lock().phase == Phase::Stopping);
    lifecycle.finish(page, Ok(()));
}

/// The Projects tab. It asks on the main thread: a tab that closes leaves the pages before it leaves the row,
/// and a test that looks between the two counts a tab too many.
pub(super) fn list(app: &tauri::AppHandle) -> Option<Webview> {
    on_main(app, |app| app.state::<Projects>().chooser(app))
}

fn list_alone(app: &tauri::AppHandle) -> bool {
    list(app).is_some_and(|list| tabs::alone(&list) && list.is_front())
}

fn row(app: &tauri::AppHandle) -> Webview {
    app.get_webview("tabs").unwrap()
}

/// Press an element of the row as the mouse does.
fn press(app: &tauri::AppHandle, element: &str) {
    row(app)
        .eval(format!(
            "(part => ['mousedown', 'mouseup', 'click'].forEach(kind =>
                part.dispatchEvent(new MouseEvent(kind, {{ bubbles: true, cancelable: true, detail: 1 }}))))({element})"
        ))
        .unwrap();
}

fn tab(name: &str, part: &str) -> String {
    format!("[...document.querySelectorAll('.tab')].find(tab => tab.querySelector('.tab-name').textContent === '{name}').querySelector('{part}')")
}

fn window_open(app: &tauri::AppHandle) -> bool {
    app.get_window(tabs::window::LABEL).unwrap().is_visible().unwrap()
}

pub(super) fn dark(page: &Webview) {
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        page.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
}

#[test]
fn the_tab_tip_draws_text_without_joining_the_projects_or_taking_commands() {
    run("lifecycle::tests::tab_cases::the_tab_tip_draws_text_without_joining_the_projects_or_taking_commands", 0, |app, start| {
        row_shows(app, "native-tip-ready", "NAMES === 'Projects' && !document.querySelector('[role=tab]').hasAttribute('title')");
        let name = "\"\\</script>\u{2028}<b>Beta</b>";
        let count = tabs::pages(app).len();
        let tip = on_main(app, move |app| {
            tabs::tip::show_for_test(app, "Previous tab", (210., 54.)).unwrap();
            tabs::tip::show_for_test(app, name, (210., 54.)).unwrap()
        });
        let text = format!("document.getElementById('tip-name')?.textContent === {} && !document.querySelector('.tab-tip b')", serde_json::json!(name));
        page_shows(&tip, "tip-text", &text);
        assert!(on_main(app, |app| {
            use gtk::prelude::WidgetExt;
            app.get_window("tab-tip").unwrap().gtk_window().unwrap().window().unwrap().is_shaped()
        }));
        page_shows(&tip, "tip-rounded", "getComputedStyle(document.querySelector('.tab-tip')).borderTopLeftRadius === '8px'");
        tip.eval("Promise.allSettled([window.__TAURI_INTERNALS__.invoke('tab_list'), window.__TAURI_INTERNALS__.invoke('tab_tip', { sequence: 1, target: null })]).then(results => { location.hash = results.every(result => result.status === 'rejected') ? 'denied' : 'accepted'; });").unwrap();
        until(|| tip.url().is_ok_and(|url| url.fragment() == Some("denied")));
        assert_eq!(tabs::pages(app).len(), count);
        assert_eq!(tabs::front(app).unwrap().label(), start.label());
        row_shows(app, "tip-not-a-tab", "!NAMES.includes('Collab tab tip')");
        screenshot(&tip, "tab-tip-isolated", &text);

        on_main(app, tabs::window::hide);
        until(|| app.get_window("tab-tip").is_none());
        assert!(!window_open(app));
        on_main(app, |app| {
            tabs::window::raise(app);
            tabs::tip::show_for_test(app, "Beta", (210., 54.)).unwrap();
        });
        close_window(app);
        until(|| app.get_window("tab-tip").is_none());
    });
}

#[test]
fn the_tab_tip_fits_the_last_line_of_a_long_name_and_its_state() {
    run("lifecycle::tests::tab_cases::the_tab_tip_fits_the_last_line_of_a_long_name_and_its_state", 0, |app, _| {
        let row = row(app);
        let name = "A long project name that wraps across several lines without splitting the shortcut key caps at the end of the first line";
        page_shows(&row, "tip-ruler-ready", "typeof window.collabTabTip === 'function'");
        row.eval(format!(
            "window.collabTabTip({{ name: {}, dot: 'working', failed_members: [], number: 2, mac: false, dark: false, shadow: false }});
             const probe = document.getElementById('tabs-tip-probe');
             probe.hidden = false;
             const bounds = probe.getBoundingClientRect();
             probe.hidden = true;
             location.hash = `tip-size-${{Math.ceil(bounds.width)}}-${{Math.ceil(bounds.height)}}`;",
            serde_json::json!(name)
        ))
        .unwrap();
        let mut size = None;
        until(|| {
            let url = row.url().unwrap();
            size = url
                .fragment()
                .and_then(|value| value.strip_prefix("tip-size-"))
                .and_then(|value| value.split_once('-'))
                .and_then(|(width, height)| Some((width.parse::<f64>().ok()?, height.parse::<f64>().ok()?)));
            size.is_some()
        });
        let size = size.unwrap();
        assert_eq!(size.0, 360.);
        assert!(size.1 > 54.);
        let tip = on_main(app, move |app| tabs::tip::show_for_test(app, name, size).unwrap());
        let fits = format!(
            "(() => {{
                const name = document.getElementById('tip-name');
                const lines = document.createRange();
                lines.selectNodeContents(name);
                const text = lines.getBoundingClientRect();
                const keys = document.getElementById('tip-keys').getBoundingClientRect();
                const state = document.getElementById('tip-state').getBoundingClientRect();
                const box = document.querySelector('.tab-tip').getBoundingClientRect();
                return name.textContent === {} && lines.getClientRects().length > 1 && keys.top < text.bottom &&
                    keys.bottom < text.bottom && text.bottom <= state.top && state.bottom < box.bottom &&
                    box.bottom <= innerHeight && box.right <= innerWidth;
            }})()",
            serde_json::json!(name)
        );
        page_shows(&tip, "long-tip-fits", &fits);
        screenshot(&tip, "tab-tip-long", &fits);
        close_window(app);
    });
}

#[test]
fn a_press_on_a_tab_or_the_plus_button_changes_the_page_in_front() {
    run("lifecycle::tests::tab_cases::a_press_on_a_tab_or_the_plus_button_changes_the_page_in_front", 0, |app, start| {
        page_shows(start, "tabs-start", "!document.getElementById('project-empty').hidden");
        dark(start);
        row_shows(app, "one-tab", "NAMES === 'Projects' && FRONT === 'Projects' &&document.querySelector('.tab-close').hidden");
        screenshot(start, "tabs-one", "true");
        let (orders, _) = project(app, "orders");
        let (website, _) = project(app, "website");
        row_shows(
            app,
            "three-tabs",
            "NAMES === 'Projects|orders|website' && FRONT === 'website' && [...document.querySelectorAll('.tab-close')].every(button => button.offsetWidth === 18)
             && [...document.querySelectorAll('.tab')].every(tab => tab.offsetWidth === 210)",
        );

        press(app, &tab("orders", "[role=tab]"));
        until(|| orders.is_front());
        // GTK gets the title one turn of its loop after the page.
        until(|| orders.window().title().unwrap() == "orders");
        assert_eq!(on_main(app, shown_pages), [orders.label()], "two pages are drawn, or none");
        press(app, "document.getElementById('new-tab')");
        until(|| start.is_front());
        press(app, "document.getElementById('new-tab')");
        row_shows(app, "still-three-tabs", "NAMES === 'Projects|orders|website' && FRONT === 'Projects'");
        assert_eq!(start.window().title().unwrap(), "Collab");

        // Two fast presses keep their order.
        let (send, turns) = channel();
        for turn in 0..100 {
            let send = send.clone();
            tabs::later(app, move |_| send.send(turn).unwrap());
        }
        let ran: Vec<i32> = (0..100).map(|_| turns.recv_timeout(LIMIT).unwrap()).collect();
        assert!(ran.is_sorted(), "{ran:?}");

        press(app, &tab("Projects", ".tab-close"));
        until(|| list(app).is_none());
        assert!(orders.is_front(), "the next tab did not come to the front");
        // A late answer asks for the page that closed.
        tabs::raise(start);
        tabs::show(start);
        on_main(app, |_| ());
        assert!(orders.is_front(), "a closed page took the front");
        assert_eq!(on_main(app, shown_pages), [orders.label()]);
        press(app, "document.getElementById('new-tab')");
        until(|| list(app).is_some_and(|list| list.is_front()));
        row_shows(app, "list-is-last", "NAMES === 'orders|website|Projects'");
        app.state::<Projects>().release(&orders);
        app.state::<Projects>().release(&website);
        app.exit(0);
    });
}

#[test]
fn closing_a_tab_behind_keeps_the_front_page_and_its_keys() {
    use gtk::gdk::{ModifierType, keys::constants as keys};
    use gtk::prelude::WidgetExt;
    run("lifecycle::tests::tab_cases::closing_a_tab_behind_keeps_the_front_page_and_its_keys", 0, |app, start| {
        page_shows(start, "close-behind-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        // A drag keeps the button of each tab, but no button takes a press.
        let close = tab("Projects", ".tab-close");
        let shown = format!("{close}.offsetWidth === 18 && {close}.getAttribute('aria-label') === 'Close Projects'");
        row_shows(app, "close-behind-shown", &format!("FRONT === 'orders' && {shown} && getComputedStyle({close}).pointerEvents === 'auto'"));
        row(app).eval("list.toggleAttribute('data-dragging', true)").unwrap();
        row_shows(app, "close-behind-dragging", &format!("{shown} && getComputedStyle({close}).pointerEvents === 'none'"));
        row(app).eval("list.removeAttribute('data-dragging')").unwrap();

        tabs::raise(&orders);
        orders
            .eval("const draft = document.createElement('input'); draft.id = 'draft'; draft.value = 'draft'; document.body.append(draft); draft.focus()")
            .unwrap();
        page_shows(&orders, "close-behind-draft", "document.activeElement?.id === 'draft'");
        // A pointer press in GTK gives focus to the row before the close command runs.
        row(app).with_webview(|view| view.inner().grab_focus()).unwrap();
        press(app, &close);
        row_shows(app, "close-behind-closed", "NAMES === 'orders' && FRONT === 'orders' && !list.hasAttribute('data-dragging')");
        key(app, (keys::x, 53), ModifierType::empty(), true);
        key(app, (keys::x, 53), ModifierType::empty(), false);
        page_shows(&orders, "close-behind-typed", "document.activeElement?.id === 'draft' && document.getElementById('draft').value === 'draftx'");
        assert!(orders.is_front());
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn projects_focuses_open_folder_on_load_without_taking_keys_from_the_front_tab() {
    use gtk::gdk::{ModifierType, keys::constants as keys};
    run("lifecycle::tests::tab_cases::projects_focuses_open_folder_on_load_without_taking_keys_from_the_front_tab", 0, |app, start| {
        let ready = "!document.getElementById('project-empty').hidden";
        page_shows(start, "projects-initial-focus", &format!("{ready} && document.activeElement === open"));
        let (orders, _) = project(app, "orders");
        orders.eval("const draft = document.createElement('input'); draft.id = 'draft'; document.body.append(draft); draft.focus()").unwrap();
        page_shows(&orders, "front-draft-ready", "document.activeElement?.id === 'draft'");
        start.eval("location.search = '?reload-behind'").unwrap();
        page_shows(
            start,
            "projects-loaded-behind",
            "location.search === '?reload-behind' && document.getElementById('app-version').textContent.startsWith('v')",
        );
        key(app, (keys::x, 53), ModifierType::empty(), true);
        key(app, (keys::x, 53), ModifierType::empty(), false);
        page_shows(&orders, "front-draft-typed", "document.activeElement?.id === 'draft' && document.getElementById('draft').value === 'x'");
        assert!(orders.is_front());
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn a_folder_opens_in_the_place_of_the_list_and_its_error_stays_in_the_list() {
    run("lifecycle::tests::tab_cases::a_folder_opens_in_the_place_of_the_list_and_its_error_stays_in_the_list", 0, |app, start| {
        page_shows(start, "folder-start", "!document.getElementById('project-empty').hidden");
        let from_list = |start: &Webview, root: PathBuf| {
            let start = start.clone();
            on_main(app, move |app| app.state::<Projects>().open_from(app, Some(start), root).map_err(|error| error.to_string()))
        };
        let work = collab::platform::paths::collab_home().unwrap().join("work");
        let error = from_list(start, work.join("gone")).unwrap_err();
        start.eval(format!("showProblem({})", serde_json::json!(error))).unwrap();
        page_shows(
            start,
            "folder-error",
            &format!(
                "!document.getElementById('projects-error').hidden && document.getElementById('projects-error').textContent === {}",
                serde_json::json!(error)
            ),
        );
        assert!(list_alone(app));

        // An open project comes to the front from the list, and the list closes.
        let (orders, _) = project(app, "orders");
        let (website, _) = project(app, "website");
        tabs::raise(start);
        from_list(start, work.join("orders")).unwrap();
        until(|| orders.is_front() && list(app).is_none());
        row_shows(app, "no-second-tab", "NAMES === 'orders|website'");
        app.state::<Projects>().release(&orders);
        app.state::<Projects>().release(&website);
        app.exit(0);
    });
}

#[test]
fn the_row_keeps_its_page_and_its_buttons_and_opens_no_menu() {
    run("lifecycle::tests::tab_cases::the_row_keeps_its_page_and_its_buttons_and_opens_no_menu", 0, |app, start| {
        page_shows(start, "row-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        row_shows(app, "row-ready", "NAMES === 'Projects|orders'");
        let row = row(app);
        // A redraw between the press and the release must not take the button away.
        row.eval("window.kept = [...document.querySelectorAll('.tab')]").unwrap();
        tabs::local_status(&orders, true, &[], &[]);
        row_shows(app, "row-kept", "document.querySelector('[data-dot=working]') && kept.every((tab, i) => tab === document.querySelectorAll('.tab')[i])");
        // Only the main button acts, and `✕` waits for the release.
        row.eval(format!(
            "{}.dispatchEvent(new MouseEvent('mousedown', {{ button: 2, bubbles: true, cancelable: true }}));
             {}.dispatchEvent(new MouseEvent('mousedown', {{ button: 0, bubbles: true, cancelable: true }}));",
            tab("Projects", "[role=tab]"),
            tab("orders", ".tab-close")
        ))
        .unwrap();
        row_shows(
            app,
            "row-no-menu",
            "['#drag', '#new-tab', '.tab-name'].every(part => !document.querySelector(part).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 })))",
        );
        // A dropped file or link is a navigation to it.
        row.eval("location.href = '/projects.html'").unwrap();
        row.eval("location.href = 'file:///etc/hostname'").unwrap();
        row_shows(app, "row-still-here", "FRONT === 'orders'");
        assert!(orders.is_front() && !warning_dialog(app, None));
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn the_row_plays_each_visible_arrival_once() {
    run("lifecycle::tests::tab_cases::the_row_plays_each_visible_arrival_once", 0, |app, start| {
        page_shows(start, "arrivals-start", "!document.getElementById('project-empty').hidden");
        row_shows(app, "arrivals-row", "typeof window.collabTabs === 'function' && !document.hidden");
        row(app)
            .eval(
                r#"(() => {
                    const check = (condition, reason) => { if (!condition) throw new Error(reason); };
                    const row = (label, front = false, dot = null, arrival = 0) => ({ label, name: label, front, dot, arrival, close: true });
                    const alpha = row('alpha', true, 'working'), beta = row('beta', false, 'waiting', 1);
                    const gamma = row('gamma', false, 'working'), delta = row('delta', false, 'finished', 1);
                    const draw = (rows, visible = true) => window.collabTabs({ rows, visible });
                    const element = name => [...document.querySelectorAll('.tab')].find(tab => tab.querySelector('.tab-name').textContent === name);
                    const motion = tab => getComputedStyle(tab.querySelector('.tab-dot')).animationName;
                    const finish = tab => tab.querySelector('.tab-dot').dispatchEvent(new AnimationEvent('animationend', { animationName: 'tab-pop' }));
                    window.arrivals = false;
                    try {
                        drawn = false;
                        draw([alpha, beta, gamma]);
                        check(!document.querySelector('[data-arrival]'), 'first draw');
                        check(motion(element('alpha')) === 'none' && motion(element('gamma')) === 'none', 'still working marks in front and in back');
                        const pop = () => element('beta').querySelector('.tab-dot').getAnimations().find(animation => animation.animationName === 'tab-pop');
                        draw([alpha, { ...beta, arrival: 2 }, gamma]);
                        const oldPop = pop();
                        oldPop.currentTime = 2000;
                        const more = { ...beta, arrival: 3 };
                        draw([alpha, more, gamma]);
                        check(element('beta').dataset.arrival === 'waiting' && motion(element('beta')) === 'tab-pop', 'new wait');
                        const firstPop = pop();
                        check(firstPop !== oldPop && firstPop.currentTime < 900, 'a new arrival starts the first run again');
                        const renamed = { ...more, name: 'renamed' };
                        draw([alpha, renamed, gamma]);
                        check(element('renamed').querySelector('.tab-dot').getAnimations().includes(firstPop), 'rename with the effect in progress');
                        draw([renamed, gamma, alpha]);
                        check(!element('renamed').hasAttribute('data-arrival'), 'reorder with the effect in progress');
                        finish(element('renamed'));
                        draw([alpha, renamed, gamma, delta]);
                        check(!document.querySelector('[data-arrival]'), 'new tab');
                        draw([delta, gamma, renamed, alpha]);
                        check(!document.querySelector('[data-arrival]'), 'reorder');
                        draw([delta, gamma, { ...renamed, front: true }, { ...alpha, front: false, arrival: 1 }]);
                        check(!document.querySelector('[data-arrival]'), 'open another tab');
                        const unseen = { ...delta, arrival: 2 };
                        draw([row('alpha', true), unseen, gamma], false);
                        check(!document.querySelector('[data-arrival]') && motion(element('gamma')) === 'none', 'hidden window');
                        draw([row('alpha', true), unseen, gamma]);
                        check(!document.querySelector('[data-arrival]'), 'show after a hidden arrival');
                        const done = { ...unseen, arrival: 3 };
                        draw([row('alpha', true), done, gamma]);
                        check(element('delta').dataset.arrival === 'finished', 'new finish');
                        draw([{ ...done, front: true, arrival: 4 }, row('alpha'), gamma]);
                        check(!document.querySelector('[data-arrival]'), 'front arrival');
                        draw([row('alpha', true), { ...done, arrival: 4 }, gamma]);
                        check(!document.querySelector('[data-arrival]'), 'already seen in front');
                        const kept = { ...done, dot: 'waiting', arrival: 5 };
                        draw([row('alpha', true), kept, gamma]);
                        check(element('delta').dataset.arrival === 'waiting', 'waiting before kept finish');
                        draw([row('alpha', true), { ...kept, dot: 'finished' }, gamma]);
                        check(!document.querySelector('[data-arrival]'), 'uncovered finish');
                        const red = { ...done, dot: 'failed', failed_members: ['ada'], arrival: 6 };
                        drawn = false;
                        draw([alpha, red, gamma]);
                        check(!document.querySelector('[data-arrival]') && motion(element('delta')) === 'none', 'failure at first draw');
                        const two = { ...red, failed_members: ['ada', 'bea'], arrival: 7 };
                        draw([alpha, two, gamma]);
                        const failed = element('delta').querySelector('[role="tab"]');
                        check(failed.getAttribute('aria-label') === 'delta, failed: ada, bea', 'failed label');
                        check(element('delta').dataset.arrival === 'failed' && motion(element('delta')) === 'tab-pop', 'new failure');
                        finish(element('delta'));
                        draw([gamma, { ...two, name: 'renamed failure' }, alpha]);
                        check(!document.querySelector('[data-arrival]'), 'red does not replay on rename or reorder');
                        const frontError = { ...two, front: true, arrival: 8 };
                        draw([gamma, frontError, row('alpha')]);
                        draw([gamma, { ...frontError, front: false }, alpha]);
                        check(!document.querySelector('[data-arrival]'), 'failure in front does not replay in back');
                        const hiddenError = { ...two, arrival: 9 };
                        draw([gamma, hiddenError, alpha], false);
                        draw([gamma, hiddenError, alpha]);
                        check(!document.querySelector('[data-arrival]'), 'hidden failure does not replay');
                        draw([gamma, { ...hiddenError, dot: 'waiting' }, alpha]);
                        check(!document.querySelector('[data-arrival]'), 'red clears to waiting with no effect');
                        check(!document.querySelector('[style]'), 'no inline styles');
                        location.hash = 'arrivals-ok';
                    } catch (error) {
                        location.hash = 'arrivals-' + encodeURIComponent(error.message);
                    }
                })()"#,
            )
            .unwrap();
        let webview = row(app);
        let mut result = String::new();
        until(|| {
            result = webview.url().unwrap().fragment().unwrap_or_default().to_owned();
            result.starts_with("arrivals-") && result != "arrivals-row"
        });
        assert_eq!(result, "arrivals-ok");
        if std::env::var_os("COLLAB_DESKTOP_SHOTS").is_some() {
            let (build, _) = project(app, "Build");
            tabs::local_status(&build, true, &[], &[]);
            let chooser = start.clone();
            on_main(app, move |_| tabs::raise(&chooser));
            row_shows(
                app,
                "still-working",
                "NAMES === 'Projects|Build' && FRONT === 'Projects' && document.querySelector('.tab:not([data-front]) [data-dot=working]')",
            );
            for theme in ["light", "dark"] {
                webview.eval(format!("document.documentElement.dataset.liveTheme = '{theme}'")).unwrap();
                screenshot(&webview, &format!("still-working-{theme}"), &format!("getComputedStyle(document.documentElement).colorScheme === '{theme}'"));
            }
            app.state::<Projects>().release(&build);
        }
        app.exit(0);
    });
}

/// A message to the person in a project behind another tab: a notice, the
/// tab's mark and no badge. Its click opens the project and names the message.
#[test]
fn a_message_in_a_local_project_gives_a_notice_that_opens_it() {
    run("lifecycle::tests::tab_cases::a_message_in_a_local_project_gives_a_notice_that_opens_it", 0, |app, start| {
        page_shows(start, "message-start", "!document.getElementById('project-empty').hidden");
        let (build, life) = project(app, "Build");
        let (review, _) = project(app, "Review");
        row_shows(app, "message-ready", "NAMES === 'Projects|Build|Review' && FRONT === 'Review'");
        build
            .eval(
                "window.told = []; window.__collabNoticeClick = (...named) => { told.push(`named ${named}`); };
                 document.addEventListener('visibilitychange', () => told.push(document.hidden ? 'hidden' : 'shown'))",
            )
            .unwrap();
        // The tab's click tells the page only that it shows again.
        press(app, &tab("Build", ".tab-name"));
        page_shows(&build, "tab-shown", "told.join() === 'shown' && document.hasFocus()");
        press(app, &tab("Review", ".tab-name"));
        page_shows(&build, "tab-hidden", "told.join() === 'shown,hidden'");
        let message = |serial| UnreadMessage { serial, text: "@ada: Is the report ready?".into(), failed: false };
        life.worker_notice(&build, 0, StatusEvent::Changed, ProjectStatus { message: Some(message(41)), ..ProjectStatus::default() });
        let marked = format!("{}.dataset.dot === 'notice'", tab("Build", ".tab-dot"));
        row_shows(app, "message-mark", &marked);
        screenshot(&row(app), "message-mark", &marked);
        let label = build.label().to_owned();
        let id = on_main(app, move |app| Notifications::notice_of(app, &label)).expect("no notice for the message");
        assert_eq!(Notifications::waiting(&build, 0), 0, "a message is on no badge");
        on_main(app, move |app| Notifications::activate(app, id));
        until(|| build.is_front());
        // The page can show itself, and collab open a message there, before the click names one: collab takes either order
        // (`src/app/tsp/web_screen/tests/returns.rs`).
        page_shows(&build, "message-opened", "told.length === 4 && told.slice(2).sort().join() === 'named 41,shown'");

        // What each page tells collab, `here` in `web/src/pages/here.ts`: only the front one, while its window has the focus.
        let here = "!document.hidden && document.hasFocus()";
        page_shows(&build, "front-here", here);
        page_shows(&review, "behind-away", &format!("!({here})"));
        let other = on_main(app, |_| {
            use gtk::prelude::*;
            let window = gtk::Window::new(gtk::WindowType::Toplevel);
            window.show();
            window.present();
            gtk::glib::SendWeakRef::from(window.downgrade())
        });
        page_shows(&build, "window-away", &format!("!({here})"));
        assert!(!on_main(app, {
            let build = build.clone();
            move |_| tabs::in_front(&build)
        }));
        on_main(app, move |_| {
            use gtk::prelude::*;
            if let Some(window) = other.into_weak_ref().upgrade() {
                window.close();
            }
        });
        for page in [&build, &review] {
            app.state::<Projects>().release(page);
        }
        app.exit(0);
    });
}

#[test]
fn a_new_worker_can_play_the_same_failure_serial_again() {
    run("lifecycle::tests::tab_cases::a_new_worker_can_play_the_same_failure_serial_again", 0, |app, start| {
        page_shows(start, "failure-start", "!document.getElementById('project-empty').hidden");
        let (failed, life) = project(app, "Build");
        let (waiting, _) = project(app, "Review");
        let (finished, _) = project(app, "Release");
        let (working, _) = project(app, "Docs");
        row_shows(app, "failure-ready", "NAMES === 'Projects|Build|Review|Release|Docs' && FRONT === 'Docs'");
        let failure = || ProjectStatus { failures: vec![FailedMember { serial: 1, member: "ada".into() }], ..ProjectStatus::default() };
        let dot = tab("Build", ".tab-dot");
        let red = format!("{dot}.dataset.dot === 'failed'");
        let arriving = format!("{red} && {dot}.closest('.tab').dataset.arrival === 'failed'");
        life.worker_notice(&failed, 0, StatusEvent::Changed, failure());
        row_shows(app, "first-failure", &arriving);
        // The wash, the dot and the ring run five times in step, and only the last end is the arrival's.
        let motion = "document.getAnimations().filter(a => ['tab-pop','tab-ring','tab-wash'].includes(a.animationName))";
        row(app).eval(format!("window.flash = {motion}; for (const a of flash) {{ a.pause(); a.currentTime = 4400; }}")).unwrap();
        let fifth = "flash.length === 3 && flash.every(a => { const t = a.effect.getComputedTiming(); return t.duration === 900 && t.iterations === 5 && t.currentIteration === 4; })";
        row_shows(app, "fifth-run", &format!("{fifth} && {arriving}"));
        row(app).eval("for (const a of flash) { a.currentTime = 4499; a.play(); }").unwrap();
        row_shows(app, "flash-over", &format!("{red} && !{dot}.closest('.tab').hasAttribute('data-arrival') && !{motion}.length"));

        let wait = Waiting { kind: WaitKind::Question, key: 1, member: "bea".into(), text: "Fixture".into() };
        tabs::local_status(&waiting, true, &[wait], &[]);
        let ended = finished.clone();
        on_main(app, move |_| tabs::task_finished(&ended));
        tabs::local_status(&working, true, &[], &[]);
        if std::env::var_os("COLLAB_DESKTOP_SHOTS").is_some() {
            let row = row(app);
            page_shows(&row, "settled", "!document.querySelector('[data-arrival]')");
            for theme in ["light", "dark"] {
                row.eval(format!("document.documentElement.dataset.liveTheme = '{theme}'")).unwrap();
                screenshot(&row, &format!("states-{theme}"), &format!("getComputedStyle(document.documentElement).colorScheme === '{theme}'"));
            }
        }
        let restart = failed.clone();
        let next = life.clone();
        on_main(app, move |_| {
            next.lock().generation = 1;
            retire_notices(&restart);
        });
        row_shows(app, "retired-failure", &format!("{dot}.hidden"));
        life.worker_notice(&failed, 0, StatusEvent::Changed, failure());
        life.worker_notice(&failed, 1, StatusEvent::Changed, failure());
        row_shows(app, "next-failure", &arriving);
        if std::env::var_os("COLLAB_DESKTOP_SHOTS").is_some() {
            let row = row(app);
            row.eval("window.redMotion = document.getAnimations().filter(a => ['tab-pop','tab-ring','tab-wash'].includes(a.animationName)); for (const a of redMotion) a.pause();").unwrap();
            for (index, ms) in [0.0, 40.0, 120.0, 220.0, 380.0, 600.0, 899.99, 3820.0].into_iter().enumerate() {
                row.eval(format!("for (const a of redMotion) a.currentTime = {ms}")).unwrap();
                for theme in ["light", "dark"] {
                    row.eval(format!("document.documentElement.dataset.liveTheme = '{theme}'")).unwrap();
                    screenshot(
                        &row,
                        &format!("arrive-{theme}-{index}"),
                        &format!("redMotion.length === 3 && getComputedStyle(document.documentElement).colorScheme === '{theme}'"),
                    );
                }
            }
            row.eval("for (const a of redMotion) { a.currentTime = 4499; a.play(); }").unwrap();
            screenshot(&row, "arrived", &format!("{red} && !document.querySelector('[data-arrival]')"));
        }
        for page in [&failed, &waiting, &finished, &working] {
            app.state::<Projects>().release(page);
        }
        app.exit(0);
    });
}

/// The pages that GTK draws, without the row.
fn shown_pages(app: &tauri::AppHandle) -> Vec<String> {
    use gtk::prelude::*;
    let (send, seen) = channel();
    for page in tabs::pages(app) {
        let (send, label) = (send.clone(), page.label().to_owned());
        page.with_webview(move |view| {
            if view.inner().is_visible() {
                send.send(label).unwrap();
            }
        })
        .unwrap();
    }
    drop(send);
    seen.iter().collect()
}

#[test]
fn the_row_shows_the_state_of_each_project_and_seven_tabs_fit() {
    run("lifecycle::tests::tab_cases::the_row_shows_the_state_of_each_project_and_seven_tabs_fit", 0, |app, start| {
        page_shows(start, "dots-start", "!document.getElementById('project-empty').hidden");
        dark(start);
        let (orders, orders_life) = project(app, "orders");
        let (website, _) = project(app, "website");
        let dot = |name: &str| format!("({})", tab(name, ".tab-dot"));
        tabs::local_status(&orders, false, &[Waiting { kind: WaitKind::Question, key: 1, member: "alice".into(), text: "Fixture".into() }], &[]);
        tabs::local_status(&website, true, &[], &[]);
        let marked = format!(
            "{}.dataset.dot === 'waiting' && {}.dataset.dot === 'working' && {}.hidden && {}.getAttribute('aria-label') === 'orders, waiting for you'",
            dot("orders"),
            dot("website"),
            dot("Projects"),
            tab("orders", "[role=tab]")
        );
        row_shows(app, "dots", &marked);
        screenshot(&website, "tabs-three", "true");
        // The dot goes with the process.
        orders_life.lock().phase = Phase::Stopping;
        orders_life.finish(&orders, Err(io::Error::other("The fixture failed")));
        row_shows(app, "dot-ended", &format!("{}.hidden", dot("orders")));
        assert!(website.is_front() && orders.is_visible().unwrap(), "an error took the front");
        tabs::raise(&orders);
        page_shows(&orders, "error-in-its-tab", "document.getElementById('connection-message')?.textContent === 'The fixture failed'");

        let more: Vec<_> = (4..=7).map(|i| project(app, &format!("a-longer-project-name-{i}")).0).collect();
        row_shows(
            app,
            "seven-tabs",
            "document.querySelectorAll('.tab').length === 7 && document.documentElement.scrollWidth <= innerWidth
             && [...document.querySelectorAll('.tab, #new-tab')].every(part => { const box = part.getBoundingClientRect(); return box.width >= 24 && box.left >= 0 && box.right <= innerWidth; })",
        );
        // The fill under the pointer touches neither the tab's edge nor the page.
        row_shows(
            app,
            "button-room",
            "(() => { const [tab, close, plus, hide] = ['.tab[data-front]', '.tab[data-front] .tab-close', '#new-tab', '#hide-tabs'].map(part => document.querySelector(part).getBoundingClientRect());
             return Math.abs(tab.right - close.right - 7) < 0.1 && close.top - tab.top === 5 && tab.bottom - close.bottom === 5 && close.width === 18
                && Math.abs(plus.left - tab.right - 9) < 0.1 && plus.width === 24 && hide.width === 24
                && plus.top + plus.bottom === tab.top + tab.bottom && hide.top + hide.bottom === tab.top + tab.bottom; })()",
        );
        row_shows(
            app,
            "centered-capsules",
            "[...list.children].every(tab => { const box = tab.getBoundingClientRect();
             return box.height === 28 && box.top === innerHeight - box.bottom && box.top >= 4
                && getComputedStyle(tab).borderRadius === '8px' && getComputedStyle(tab.firstElementChild).borderRadius === '8px'; })",
        );
        // A line stands between the row and the plus, but not beside a last tab that is in front or under the pointer. Its room stays.
        // It is a border, because forced colors remove a gradient.
        let end_line = |shown: bool| {
            format!(
                "(() => {{ const end = document.getElementById('tabs-end'), line = end.getBoundingClientRect(), row = list.getBoundingClientRect();
                 const drawn = getComputedStyle(end);
                 return line.width === 1 && line.height === 16 && Math.abs(line.left - row.right - 4) < 0.1 && (drawn.visibility === 'visible') === {shown}
                    && line.top + line.bottom === row.top + row.bottom
                    && drawn.borderLeftWidth === '1px' && drawn.borderLeftStyle === 'solid' && drawn.borderLeftColor !== 'rgba(0, 0, 0, 0)'
                    && getComputedStyle(list.lastElementChild, '::after').content === 'none'; }})()"
            )
        };
        row_shows(app, "end-line-front", &format!("list.lastElementChild.hasAttribute('data-front') && {}", end_line(false)));
        // The front tab's name has the room of the others.
        row_shows(
            app,
            "seven-names",
            "document.getElementById('all-tabs').hidden
             && (([front, ...others]) => others.every(name => front.clientWidth >= name.clientWidth - 1))(
                [...document.querySelectorAll('.tab[data-front] .tab-name, .tab:not([data-front]):not(:has(.tab-dot[hidden])) .tab-name')]
                    .sort((a, b) => b.closest('.tab').hasAttribute('data-front') - a.closest('.tab').hasAttribute('data-front')))",
        );
        screenshot(more.last().unwrap(), "tabs-seven", "true");

        // In a small window the tabs do not fit, and the button at the row's end opens a menu of all projects.
        let window = orders.window();
        let wide = window.inner_size().unwrap();
        window.set_size(tauri::PhysicalSize::new(720, 500)).unwrap();
        row_shows(
            app,
            "tabs-overflow",
            "(() => { const all = document.getElementById('all-tabs'), box = all.getBoundingClientRect(), front = document.querySelector('.tab[data-front]').getBoundingClientRect(), list = document.getElementById('tabs').getBoundingClientRect();
             return !all.hidden && all.textContent === '7' && box.right <= innerWidth && innerWidth === 720 && front.left >= list.left && front.right <= list.right + 1; })()",
        );
        // A tab that is held at the row's edge scrolls the row to the tabs that do not show.
        // An edge that hides tabs fades, but never the front tab.
        let fades = |left: bool, right: bool| {
            format!(
                "list.hasAttribute('data-more-left') === {left} && list.hasAttribute('data-more-right') === {right} && (getComputedStyle(list).maskImage !== 'none') === {}",
                left || right
            )
        };
        row_shows(
            app,
            "overflow-end",
            &format!("list.scrollLeft > 200 && document.elementFromPoint(540, 20).closest('.tab[data-front]') && {}", fades(true, false)),
        );
        screenshot(more.last().unwrap(), "tabs-cut", "true");
        mouse(app, gtk::gdk::EventType::ButtonPress, 540.0);
        mouse(app, gtk::gdk::EventType::MotionNotify, 5.0);
        row_shows(
            app,
            "overflow-scrolled",
            &format!("list.scrollLeft === 0 && drag.place === 0 && !document.getElementById('all-tabs').hidden && {}", fades(false, true)),
        );
        // The last tab is in front, but the pointer holds it at the other end.
        row_shows(
            app,
            "end-line-dragged",
            &format!(
                "list.lastElementChild.matches('[data-front][data-dragged]')
                 && getComputedStyle(list.lastElementChild.previousElementSibling, '::after').content === 'none'
                 && getComputedStyle(document.getElementById('tabs-end')).visibility === 'visible' && {}",
                fades(false, true)
            ),
        );
        let escape = (gtk::gdk::keys::constants::Escape, 9);
        key(app, escape, gtk::gdk::ModifierType::empty(), true);
        key(app, escape, gtk::gdk::ModifierType::empty(), false);
        mouse(app, gtk::gdk::EventType::ButtonRelease, 5.0);
        // The app draws nothing for the old order. The row itself shows the front tab again.
        row_shows(
            app,
            "overflow-back",
            &format!(
                "(() => {{ const front = list.lastElementChild, box = front.getBoundingClientRect(), row = list.getBoundingClientRect();
                 return drag === undefined && front.hasAttribute('data-front') && box.left >= row.left && box.right <= row.right + 1 && {}; }})()",
                fades(true, false)
            ),
        );
        // Neither the pointer nor a tab change moves anything in a row of the narrowest tabs.
        row(app)
            .eval(
                "window.widths = () => [...document.querySelectorAll('.tab, [role=tab], .tab-name')].map(part => part.getBoundingClientRect().width).join();
                 window.before = widths()",
            )
            .unwrap();
        mouse(app, gtk::gdk::EventType::MotionNotify, 540.0 - 124.0);
        row_shows(app, "narrow-hover", "document.querySelector('.tab:not([data-front]):hover') && widths() === before");
        row_shows(
            app,
            "separate-capsule-fills",
            "(() => { const front = list.lastElementChild, hover = front.previousElementSibling;
             return hover.matches(':hover') && [front, hover].every(tab => {
               const fill = getComputedStyle(tab, '::before');
               return fill.left === '2px' && fill.right === '2px' && fill.borderRadius === '8px'
                  && fill.backgroundColor !== 'rgba(0, 0, 0, 0)'; }); })()",
        );
        screenshot(more.last().unwrap(), "tabs-separated", "true");
        press(app, &tab("a-longer-project-name-6", "[role=tab]"));
        row_shows(
            app,
            "narrow-change",
            "FRONT === 'a-longer-project-name-6' && [...document.querySelectorAll('.tab')].every(tab => tab.offsetWidth === 124 && tab.firstChild.offsetWidth === 92)
             && widths() === before",
        );
        row_shows(app, "end-line-rest", &format!("!document.querySelector('.tab:last-child:is([data-front], :hover)') && {}", end_line(true)));
        screenshot(&more[2], "tabs-end-rest", "true");
        mouse(app, gtk::gdk::EventType::MotionNotify, 540.0);
        row_shows(app, "end-line-hover", &format!("document.querySelector('.tab:last-child:not([data-front]):hover') && {}", end_line(false)));
        screenshot(&more[2], "tabs-end-hover", "true");
        tabs::hide(&website);
        row_shows(app, "six-tabs", "document.getElementById('all-tabs').textContent === '6'");
        press(app, "document.getElementById('all-tabs')");
        let mut rows = Vec::new();
        until(|| {
            rows = popup(None);
            !rows.is_empty()
        });
        let names: Vec<_> = rows.iter().map(|row| row.split(" — ").next().unwrap()).collect();
        let longer: Vec<_> = (4..=7).map(|i| format!("a-longer-project-name-{i}")).collect();
        let rest = ["website", "", "Projects…", "Open Project…", "Connect over SSH…", "", "New Terminal (Ctrl+Shift+T)"];
        let expected: Vec<_> = longer.iter().map(String::as_str).chain(rest).collect();
        assert_eq!(names, expected, "a project without a tab is not last");
        if let Some(directory) = std::env::var_os("COLLAB_DESKTOP_SHOTS") {
            screenshot_pixels(directory, "tabs-menu");
        }
        popup(Some(&rows[0]));
        until(|| more[0].is_front());
        window.set_size(wide).unwrap();
        row_shows(app, "tabs-fit-again", &format!("document.getElementById('all-tabs').hidden && {}", fades(false, false)));
        more.iter().chain([&website]).for_each(|page| app.state::<Projects>().release(page));
        app.exit(0);
    });
}

/// The rows of the open menu, with `!` before one that is off. Choose the one named `pick`.
/// The menu holds the main thread's turn, so this does not wait for one.
pub(super) fn popup(pick: Option<&str>) -> Vec<String> {
    use gtk::prelude::*;
    let (send, seen) = channel();
    let pick = pick.map(str::to_owned);
    // Plain `invoke` is idle work: on a slow machine it waits until the pages have nothing to draw.
    gtk::glib::MainContext::default().invoke_with_priority(gtk::glib::Priority::DEFAULT, move || {
        let menu = gtk::Window::list_toplevels()
            .into_iter()
            .filter(WidgetExt::is_visible)
            .filter_map(|window| window.downcast::<gtk::Window>().ok()?.child()?.downcast::<gtk::Menu>().ok())
            .next();
        let items: Vec<_> = menu.iter().flat_map(ContainerExt::children).filter_map(|item| item.downcast::<gtk::MenuItem>().ok()).collect();
        let name = |item: &gtk::MenuItem| {
            let name = item.label().map(|name| name.replace('_', "")).unwrap_or_default();
            if item.is_sensitive() { name } else { format!("!{name}") }
        };
        send.send(items.iter().map(name).collect()).unwrap();
        if let (Some(menu), Some(item)) = (menu, items.iter().find(|item| pick.as_ref() == Some(&name(item)))) {
            menu.activate_item(item, true);
        }
    });
    seen.recv_timeout(LIMIT).unwrap()
}

/// Press or release a key of the keyboard, given as its value and its place. GTK gets it as from the system.
pub(super) fn key(app: &tauri::AppHandle, code: (gtk::gdk::keys::Key, u16), held: gtk::gdk::ModifierType, down: bool) {
    on_main(app, move |app| send_key(app, &code, held, down));
}

/// `key` on the main thread.
pub(super) fn send_key(app: &tauri::AppHandle, code: &(gtk::gdk::keys::Key, u16), held: gtk::gdk::ModifierType, down: bool) {
    send_key_at(app, key_time(), code, held, down);
}

/// The time of a key that goes down now. It is in microseconds, and its high bits do not matter.
fn key_time() -> u32 {
    gtk::glib::monotonic_time() as u32
}

fn send_key_at(app: &tauri::AppHandle, time: u32, (value, place): &(gtk::gdk::keys::Key, u16), held: gtk::gdk::ModifierType, down: bool) {
    use gtk::gdk::{self, ffi};
    use gtk::glib::translate::{IntoGlib, ToGlibPtr};
    use gtk::prelude::*;
    let window = app.get_window(tabs::window::LABEL).unwrap().gtk_window().unwrap().window().unwrap();
    let mut event = gdk::Event::new(if down { gdk::EventType::KeyPress } else { gdk::EventType::KeyRelease });
    event.set_device(window.display().default_seat().and_then(|seat| seat.keyboard()).as_ref());
    let raw: *mut ffi::GdkEvent = event.to_glib_none().0;
    // SAFETY: the event is a key event, and it owns the reference to its window.
    unsafe {
        let key = &mut (*raw).key;
        key.window = window.to_glib_full();
        key.time = time;
        (key.keyval, key.hardware_keycode, key.state) = (**value, *place, held.into_glib());
    }
    gtk::main_do_event(&mut event);
}

/// Press, move or release the main button of the mouse in the row, at `x` from its left edge.
fn mouse(app: &tauri::AppHandle, kind: gtk::gdk::EventType, x: f64) {
    mouse_at(&row(app), kind, (x, 20.0));
}

/// Press, move or release the main button of the mouse at a point of `page`.
pub(super) fn mouse_at(page: &Webview, kind: gtk::gdk::EventType, (x, y): (f64, f64)) {
    let (send, done) = channel();
    page.with_webview(move |view| {
        use gtk::gdk::{self, ffi};
        use gtk::glib::translate::ToGlibPtr;
        use gtk::prelude::*;
        let window = view.inner().window().unwrap();
        let mut event = gdk::Event::new(kind);
        event.set_device(window.display().default_seat().and_then(|seat| seat.pointer()).as_ref());
        let raw: *mut ffi::GdkEvent = event.to_glib_none().0;
        let held = if kind == gdk::EventType::ButtonPress { 0 } else { ffi::GDK_BUTTON1_MASK };
        // SAFETY: the event is of the kind that each branch writes, and it owns the reference to its window.
        unsafe {
            if kind == gdk::EventType::MotionNotify {
                let motion = &mut (*raw).motion;
                motion.window = window.to_glib_full();
                (motion.x, motion.y, motion.x_root, motion.y_root, motion.state) = (x, y, x, y, held);
            } else {
                let button = &mut (*raw).button;
                button.window = window.to_glib_full();
                (button.x, button.y, button.x_root, button.y_root, button.state, button.button) = (x, y, x, y, held, 1);
            }
        }
        gtk::main_do_event(&mut event);
        send.send(()).unwrap();
    })
    .unwrap();
    done.recv_timeout(LIMIT).unwrap();
}

#[test]
fn a_drag_moves_a_tab_along_the_row_and_the_shortcuts_follow() {
    use gtk::gdk::{EventType, ModifierType, keys::constants as keys};
    run("lifecycle::tests::tab_cases::a_drag_moves_a_tab_along_the_row_and_the_shortcuts_follow", 0, |app, start| {
        page_shows(start, "drag-start", "!document.getElementById('project-empty').hidden");
        dark(start);
        let pages = ["orders", "website", "api"].map(|name| project(app, name).0);
        let [orders, website, _] = &pages;
        row_shows(
            app,
            "drag-row",
            "NAMES === 'Projects|orders|website|api' && FRONT === 'api' && list.offsetLeft === 48 && list.children[1].offsetLeft === 258",
        );
        // From the left edge of the list.
        let press = |x| mouse(app, EventType::ButtonPress, 48.0 + x);
        let to = |x| mouse(app, EventType::MotionNotify, 48.0 + x);
        let release = |x| mouse(app, EventType::ButtonRelease, 48.0 + x);
        let order = || tabs::order(app).iter().map(|label| label.trim_start_matches("project-of-").to_owned()).collect::<Vec<_>>()[1..].join("|");
        let idle = "!document.querySelector('[data-dragging], [data-dragged]') && [...list.children].every(tab => !tab.style.transform)";
        screenshot(orders, "drag-before", "true");

        // The tab that slides into the last slot has no divider of its own.
        press(670.0);
        to(470.0);
        row_shows(
            app,
            "drag-end-divider",
            "list.lastElementChild.matches('[data-dragged]') && !list.hasAttribute('data-more-right')
             && list.children[2].style.transform === 'translateX(210px)'
             && getComputedStyle(list.children[2], '::after').content === 'none'
             && getComputedStyle(document.getElementById('tabs-end')).visibility === 'visible'",
        );
        screenshot(orders, "drag-end-divider", "true");
        key(app, (keys::Escape, 9), ModifierType::empty(), true);
        key(app, (keys::Escape, 9), ModifierType::empty(), false);
        release(470.0);
        row_shows(app, "drag-end-back", &format!("NAMES === 'Projects|orders|website|api' && {idle}"));

        // A press that moves a little selects the tab.
        press(268.0);
        until(|| orders.is_front());
        to(272.0);
        release(272.0);
        settled(app);
        page_shows(orders, "press-focus", "document.hasFocus()");
        row_shows(app, "no-drag", &format!("FRONT === 'orders' && {idle} && drag === undefined"));

        // The tab follows the pointer, and the one that it covers by half makes room.
        press(268.0);
        to(300.0);
        row_shows(app, "drag-near", "list.children[1].style.transform === 'translateX(32px)' && !list.children[2].style.transform");
        to(418.0);
        row_shows(
            app,
            "drag-far",
            "list.children[1].style.transform === 'translateX(150px)' && list.children[2].style.transform === 'translateX(-210px)' && !list.children[3].style.transform",
        );
        // A redraw does not end the drag.
        tabs::local_status(website, true, &[], &[]);
        row_shows(app, "drag-redrawn", "document.querySelector('[data-dot=working]') && list.children[1].style.transform === 'translateX(150px)'");
        assert_eq!(order(), "orders|website|api", "the order changed before the release");
        screenshot(orders, "drag-middle", "true");
        release(418.0);
        row_shows(app, "drag-done", &format!("NAMES === 'Projects|website|orders|api' && FRONT === 'orders' && {idle}"));
        until(|| order() == "website|orders|api");
        page_shows(orders, "drag-focus", "document.hasFocus()");
        screenshot(orders, "drag-after", "true");
        key(app, (keys::_2, 11), ModifierType::CONTROL_MASK, true);
        key(app, (keys::_2, 11), ModifierType::CONTROL_MASK, false);
        until(|| website.is_front());

        // Esc puts it back, and the release after it does nothing.
        press(268.0);
        to(700.0);
        row_shows(app, "drag-held", "document.hasFocus() && list.children[1].style.transform === 'translateX(420px)'");
        key(app, (keys::Escape, 9), ModifierType::empty(), true);
        key(app, (keys::Escape, 9), ModifierType::empty(), false);
        row_shows(app, "drag-back", &format!("NAMES === 'Projects|website|orders|api' && {idle}"));
        page_shows(website, "escape-focus", "document.hasFocus()");
        release(700.0);
        settled(app);
        assert_eq!(order(), "website|orders|api");

        // A tab does not leave the row, and one that closes ends its drag.
        press(268.0);
        to(-500.0);
        row_shows(app, "drag-first", "list.children[1].style.transform === 'translateX(-210px)'");
        app.state::<Projects>().release(website);
        tabs::close(website);
        row_shows(app, "drag-closed", &format!("NAMES === 'Projects|orders|api' && {idle} && drag === undefined"));
        release(-500.0);
        settled(app);
        assert_eq!(order(), "orders|api");
        pages.iter().for_each(|page| app.state::<Projects>().release(page));
        app.exit(0);
    });
}

/// Every turn that was asked for before has run, and each turn that one of them asked for: Ctrl+N opens the list in a second one.
pub(super) fn settled(app: &tauri::AppHandle) {
    let (send, ran) = channel();
    tabs::later(app, move |app| tabs::later(app, move |_| send.send(()).unwrap()));
    ran.recv_timeout(LIMIT).unwrap();
}

#[test]
fn only_a_key_of_the_person_changes_or_closes_a_tab() {
    use gtk::gdk::{ModifierType, keys::Key, keys::constants as keys};
    const ONE: (Key, u16) = (keys::_1, 10);
    const TWO: (Key, u16) = (keys::_2, 11);
    const THREE: (Key, u16) = (keys::_3, 12);
    const NINE: (Key, u16) = (keys::_9, 18);
    const TAB: (Key, u16) = (keys::Tab, 23);
    const W: (Key, u16) = (keys::w, 25);
    const SHIFT: (Key, u16) = (keys::Shift_L, 50);
    run("lifecycle::tests::tab_cases::only_a_key_of_the_person_changes_or_closes_a_tab", 0, |app, start| {
        const CTRL: ModifierType = ModifierType::CONTROL_MASK;
        page_shows(start, "keys-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        let (website, _) = project(app, "website");
        tabs::raise(start);
        enter(start, &site(page));
        let remote = opened(app);
        until(|| list(app).is_none() && remote.is_front());
        row_shows(app, "keys-row", "document.querySelectorAll('.tab').length === 3");
        let press = |code, held| {
            key(app, code, held, true);
            key(app, code, held, false);
        };

        // The row is: the remote page in the place of the list, orders, website.
        for (code, held, front) in [
            (TWO, CTRL, &orders),
            (THREE, CTRL, &website),
            (TAB, CTRL, &remote),
            ((keys::ISO_Left_Tab, TAB.1), CTRL | ModifierType::SHIFT_MASK, &website),
            (ONE, CTRL, &remote),
        ] {
            press(code, held);
            until(|| front.is_front());
        }

        // The page gets every other key, and none of a shortcut.
        remote.eval("window.keys = []; addEventListener('keydown', event => window.keys.push(event.key))").unwrap();
        page_shows(&remote, "keys-heard", "window.keys");
        press(NINE, CTRL);
        press(TWO, CTRL | ModifierType::MOD1_MASK);
        press(TWO, ModifierType::MOD5_MASK);
        press(TWO, ModifierType::empty());
        page_shows(&remote, "keys-typed", "window.keys.filter(key => key === '2').length === 3 && !window.keys.includes('9')");
        settled(app);
        assert!(remote.is_front(), "AltGr or a plain digit changed the tab");

        // WebKit gives a key back that its page did not use. After a tab change it ends at its own page:
        // the new one does not get it, and the old one still gets its next key. Also when many keys come back late.
        website.eval("window.keys = []; addEventListener('keydown', event => window.keys.push(event.key))").unwrap();
        page_shows(&website, "back-ready", "window.keys");
        let other = website.clone();
        on_main(app, move |app| {
            send_key(app, &(keys::F7, 73), ModifierType::empty(), true);
            for _ in 0..20 {
                send_key(app, &(keys::F6, 72), ModifierType::empty(), true);
                send_key(app, &(keys::F6, 72), ModifierType::empty(), false);
            }
            tabs::raise(&other);
        });
        page_shows(&remote, "back-seen", "window.keys.filter(key => key === 'F6').length === 20 && window.keys.includes('F7')");
        press((keys::F8, 74), ModifierType::empty());
        page_shows(&website, "back-new", "window.keys.join() === 'F8'");
        tabs::raise(&remote);
        press((keys::F9, 75), ModifierType::empty());
        page_shows(&remote, "back-old", "window.keys.includes('F9')");
        page_shows(&website, "back-end", "window.keys.join() === 'F8'");

        // Also when the new page got its first key at the same time.
        for (more, seen) in [(false, "F8"), (true, "F8,F5")] {
            [&remote, &website].iter().for_each(|page| page.eval("window.keys = []").unwrap());
            page_shows(&remote, "same-ready", "window.keys.length === 0");
            page_shows(&website, "same-ready", "window.keys.length === 0");
            let other = website.clone();
            on_main(app, move |app| {
                let time = key_time();
                send_key_at(app, time, &(keys::F7, 73), ModifierType::empty(), true);
                tabs::raise(&other);
                send_key_at(app, time, &(keys::F8, 74), ModifierType::empty(), true);
                if more {
                    send_key_at(app, time.wrapping_add(1), &(keys::F5, 71), ModifierType::empty(), true);
                }
            });
            page_shows(&remote, "same-old", "window.keys.join() === 'F7'");
            page_shows(&website, "same-new", &format!("window.keys.join() === '{seen}'"));
            tabs::raise(&remote);
            press((keys::F9, 75), ModifierType::empty());
            page_shows(&remote, "same-next", "window.keys.join() === 'F7,F9'");
            page_shows(&website, "same-end", &format!("window.keys.join() === '{seen}'"));
        }

        // A script and a navigation make no key of the system.
        for page in [&remote, &orders] {
            tabs::raise(page);
            until(|| page.is_front());
            page.eval(
                "for (const [key, code, keyCode] of [['2', 'Digit2', 50], ['3', 'Digit3', 51], ['Tab', 'Tab', 9], ['w', 'KeyW', 87]])
                    for (const kind of ['keydown', 'keypress', 'keyup'])
                        for (const target of [document.body, window])
                            target.dispatchEvent(new KeyboardEvent(kind, { key, code, keyCode, which: keyCode, ctrlKey: true, bubbles: true, cancelable: true }));
                window.close(); location.href = 'collab-tab://close'; window.scripted = true;",
            )
            .unwrap();
            page_shows(page, "keys-scripted", "window.scripted");
            settled(app);
            assert!(page.is_front() && tabs::order(app).len() == 3, "a script changed the tabs");
        }

        // A held key acts once, also when another key goes down and up. Its release makes the next press a new one.
        // All in one turn: the window of another test on this screen can take the keyboard between two turns, and that ends the hold.
        let hold = |code: (Key, u16)| {
            on_main(app, move |app| {
                for _ in 0..3 {
                    send_key(app, &code, CTRL, true);
                    send_key(app, &SHIFT, CTRL, true);
                    send_key(app, &SHIFT, CTRL | ModifierType::SHIFT_MASK, false);
                }
            });
        };
        tabs::raise(&remote);
        until(|| remote.is_front());
        hold(TAB);
        until(|| orders.is_front());
        settled(app);
        assert!(orders.is_front(), "a held key went on to the next tab");
        key(app, TAB, CTRL, false);
        press(ONE, CTRL);
        until(|| remote.is_front());
        hold(W);
        until(|| addresses(app).is_empty());
        settled(app);
        assert!(tabs::order(app).len() == 2 && !project_dialog(app, CLOSE_TITLE, None), "a held key closed two tabs");
        key(app, W, CTRL, false);
        press(W, CTRL);
        until(|| warning_dialog(app, CANCEL));
        app.state::<Projects>().release(&orders);
        app.state::<Projects>().release(&website);
        app.exit(0);
    });
}

/// WebView2 loses the focused element of a page that hides with the focus in it.
#[test]
fn the_next_page_has_the_focus_before_the_other_one_hides() {
    use gtk::prelude::WidgetExt;
    run("lifecycle::tests::tab_cases::the_next_page_has_the_focus_before_the_other_one_hides", 0, |app, start| {
        page_shows(start, "focus-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        let (send, hidden) = channel();
        for (page, next) in [(&orders, start), (start, &orders)] {
            let (next, send, label) = (next.clone(), send.clone(), page.label().to_owned());
            page.with_webview(move |view| {
                view.inner().connect_hide(move |_| {
                    let (send, label) = (send.clone(), label.clone());
                    next.with_webview(move |next| send.send((label, next.inner().is_focus())).unwrap()).unwrap();
                });
            })
            .unwrap();
        }
        // A window without the keyboard moves no focus.
        until(|| orders.window().is_focused().unwrap());
        for (next, page) in [(start, &orders), (&orders, start)] {
            tabs::raise(next);
            assert_eq!(hidden.recv_timeout(LIMIT).unwrap(), (page.label().to_owned(), true));
        }
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn ctrl_n_opens_one_list_and_no_page_gets_the_key() {
    use gtk::gdk::{ModifierType, keys::Key, keys::constants as keys};
    use gtk::prelude::WidgetExt;
    const N: (Key, u16) = (keys::n, 57);
    const CTRL: ModifierType = ModifierType::CONTROL_MASK;
    run("lifecycle::tests::tab_cases::ctrl_n_opens_one_list_and_no_page_gets_the_key", 0, |app, start| {
        page_shows(start, "new-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        tabs::raise(start);
        enter(start, &site(page));
        let remote = opened(app);
        until(|| list(app).is_none() && remote.is_front());
        let press = |held| {
            key(app, N, held, true);
            key(app, N, held, false);
        };
        let one_list = || list(app).is_some_and(|list| list.is_front()) && tabs::order(app).len() == 3;

        // The key goes to no page, and its letter to no draft. A plain `n` does both.
        for page in [&remote, &orders] {
            tabs::raise(page);
            page.eval(
                "window.keys = []; addEventListener('keydown', event => window.keys.push(event.key), true);
                 window.draft = document.createElement('textarea'); document.body.append(draft); draft.focus()",
            )
            .unwrap();
            page_shows(page, "new-ready", "document.activeElement === window.draft");
            for _ in 0..20 {
                press(CTRL);
                until(one_list);
                tabs::raise(page);
                until(|| page.is_front());
            }
            press(ModifierType::empty());
            page_shows(page, "new-typed", "window.keys.join() === 'n' && window.draft.value === 'n'");
            for held in [ModifierType::SHIFT_MASK, CTRL | ModifierType::MOD1_MASK, CTRL | ModifierType::MOD5_MASK] {
                press(held);
            }
            page_shows(page, "new-others", "window.keys.length === 4");
            settled(app);
            assert!(page.is_front(), "another key than Ctrl+N opened the list");
        }

        // Also from the list and from the row, and once for a held key.
        press(CTRL);
        until(one_list);
        press(CTRL);
        settled(app);
        assert!(one_list(), "the list opened again");
        tabs::close(&list(app).unwrap());
        until(|| list(app).is_none());
        row(app).with_webview(|view| view.inner().grab_focus()).unwrap();
        on_main(app, |app| (0..5).for_each(|_| send_key(app, &N, CTRL, true)));
        until(one_list);
        settled(app);
        assert!(one_list(), "a held key opened two lists");
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn a_page_that_closes_itself_stays_in_its_tab() {
    run("lifecycle::tests::tab_cases::a_page_that_closes_itself_stays_in_its_tab", 0, |app, start| {
        // WebKit obeys only a page with one history entry, and `page_shows` adds one. So this is the first question to each page.
        page_shows(start, "start-stays", STAYS);
        let (orders, _) = project(app, "orders");
        page_shows(&orders, "project-stays", STAYS);
        tabs::raise(start);
        enter(start, &site(page));
        let remote = opened(app);
        until(|| list(app).is_none());
        page_shows(&remote, "address-stays", STAYS);
        press(app, "document.getElementById('new-tab')");
        until(|| list(app).is_some());
        page_shows(&list(app).unwrap(), "plus-stays", STAYS);
        assert_eq!(tabs::order(app).len(), 3);
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

/// A full Projects page. Its own refresh would take these rows away.
const FULL_LIST: &str = r##"
refresh = async () => {};
recentProjects = ['Larch', 'Kite', 'Jade', 'Iris', 'Harbor', 'Fern', 'Dune', 'Cove', 'Brook', 'Birch', 'Aspen', 'Alder'].map((name, i) => ({
    id: name, name, path: `~/work/${name}`, can_stop: i < 2, ...[{ state: 'attention', status: '2 waiting' }, { state: 'running', status: 'Running' }][i] ?? { state: 'stopped', status: 'Stopped' },
}));
renderProjects();
element('projects-title').textContent = 'Projects';
element('projects-intro').textContent = 'Continue a project or open another folder.';
element('host-rows').replaceChildren(...[['trial', '/groups/Star', 1], ['trial', '/groups/Moon'], ['trial', '/groups/Frost'], ['build', '/srv/Dawn']]
    .map(([host, folder, waiting]) => hostItem({ host: `${host}.invalid`, folder, waiting })));
element('address-rows').replaceChildren(addressItem('https://group.invalid'));
for (const id of ['saved-hosts', 'saved-addresses', 'open-ssh']) element(id).hidden = false;
cli = { key: null, title: 'Terminal command', lines: [] };
renderCli();
renderUpdate({ status: 'current', version: null, actions: ['check'], asked: null }, '0.9.0', true);
"##;

#[test]
fn the_projects_page_keeps_its_rows_quiet_and_its_foot_at_the_end() {
    run("lifecycle::tests::tab_cases::the_projects_page_keeps_its_rows_quiet_and_its_foot_at_the_end", 0, |app, start| {
        page_shows(start, "quiet-start", "!busy && !document.getElementById('project-empty').hidden");
        dark(start);
        point(start, 1, 1);
        start.eval(FULL_LIST).unwrap();
        // The rows whose arrow, and whose button over it, show.
        let shown = |part: &str, names: &str| {
            format!(
                "[...document.querySelectorAll('.projects li')].filter(row => {{ const part = row.querySelector('{part}'); return part && getComputedStyle(part).opacity === '1'; }})
                    .map(row => row.querySelector('.project-name').textContent).join() === '{names}'"
            )
        };
        let quiet = format!("{} && {}", shown(".project-arrow", ""), shown(".remove-project", ""));
        let foot = |bar: bool| {
            format!(
                "(() => {{ const box = part => document.querySelector(part).getBoundingClientRect(), foot = box('.projects-foot'), scroll = document.querySelector('.projects-scroll');
                    return (box('.projects-bar').height > 0) === {bar} && scroll.scrollHeight === scroll.clientHeight && foot.bottom === innerHeight
                        && foot.top > box('.project-lists').bottom && document.querySelectorAll('.project-status').length === 3; }})()"
            )
        };
        let list = format!("{quiet} && {}", foot(false));
        page_shows(start, "quiet-list", &list);
        screenshot(start, "projects-page", &list);

        // Each row button has its text and its `×` in one row, and Tab reaches the hidden one.
        let button = "document.querySelectorAll('#host-rows .remove-project')[1]";
        start.eval(format!("{button}.focus({{ focusVisible: true }})")).unwrap();
        let focused = format!(
            "{} && {} && {button}.matches(':focus-visible') && {button}.getBoundingClientRect().right < {button}.parentElement.querySelector('.project-arrow').getBoundingClientRect().left",
            shown(".project-arrow", "Moon"),
            shown(".remove-project", "Moon")
        );
        page_shows(start, "quiet-focus", &focused);
        screenshot(start, "projects-page-focus", &focused);
        start.eval("document.activeElement.blur()").unwrap();
        // Point to the third row even when the actions use two lines.
        super::start_button_cases::point_at(start, "#project-rows li:nth-child(3) .project-row");
        let pointed = format!("{} && {}", shown(".project-arrow", "Jade"), shown(".remove-project", ""));
        page_shows(start, "quiet-pointer", &pointed);
        screenshot(start, "projects-page-pointer", &pointed);
        point(start, 1, 1);

        let size = start.window().inner_size().unwrap();
        start.window().set_size(tauri::PhysicalSize::new(390, size.height)).unwrap();
        let narrow = "innerWidth === 390 && document.documentElement.scrollWidth <= innerWidth
            && [...document.querySelectorAll('.projects button, .project-status')].filter(part => part.offsetWidth)
                .every(part => { const box = part.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth && part.scrollWidth <= part.clientWidth; })";
        page_shows(start, "quiet-narrow", narrow);
        screenshot(start, "projects-page-narrow", narrow);
        start.eval("document.querySelector('.projects-scroll').scrollTo(0, 1e6)").unwrap();
        screenshot(start, "projects-page-narrow-end", "document.querySelector('.projects-foot').getBoundingClientRect().bottom <= innerHeight + 1");
        start.window().set_size(size).unwrap();

        press(app, "document.getElementById('hide-tabs')");
        let alone = format!("document.documentElement.hasAttribute('data-tabs-hidden') && {}", foot(true));
        page_shows(start, "quiet-no-tabs", &alone);
        screenshot(start, "projects-page-no-tabs", &alone);
        app.exit(0);
    });
}

#[test]
fn the_button_hides_the_row_until_the_page_in_front_shows_it_again() {
    use gtk::gdk::{ModifierType, keys::constants as keys};
    run("lifecycle::tests::tab_cases::the_button_hides_the_row_until_the_page_in_front_shows_it_again", 0, |app, start| {
        page_shows(start, "fold-start", "!document.getElementById('project-empty').hidden");
        dark(start);
        let [orders, website] = ["orders", "website"].map(|name| project(app, name).0);
        let window = orders.window();
        let button = "document.getElementById('hide-tabs')";
        let row_height = || {
            on_main(app, |app| {
                let (send, height) = channel();
                row(app)
                    .with_webview(move |view| {
                        use gtk::prelude::WidgetExt;
                        send.send(if view.inner().is_visible() { view.inner().allocated_height() } else { 0 }).unwrap();
                    })
                    .unwrap();
                height.recv().unwrap()
            })
        };
        // The page in front has the rest of the window, and learns only that the row is hidden.
        let shows = |page: &Webview, marker: &str, hidden: bool| {
            let row = if hidden { 0 } else { tabs::HEIGHT as i32 };
            until(|| page.is_front() && row_height() == row);
            let height = window.inner_size().unwrap().height as i32 - row;
            page_shows(page, marker, &format!("innerHeight === {height} && document.documentElement.hasAttribute('data-tabs-hidden') === {hidden}"));
        };
        let saved = || {
            let file = collab::platform::paths::collab_home().unwrap().join("desktop-window.json");
            let record: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
            record["tabs_hidden"].as_bool()
        };
        let asks = |page: &Webview, kind: &str, address: &str| page.eval(format!("__collabRequest('{kind}', 'collab-caption://{address}')")).unwrap();

        // A page with no member bar could not show the row again.
        shows(&website, "fold-no-bar", false);
        row_shows(app, "fold-dim", &format!("!{button}.hidden && {button}.disabled"));
        asks(&website, "bar", "bar/?on=1");
        // The tip shows at once, beside the button. A press takes it away.
        let tip = |shown: bool| format!("(getComputedStyle({button}, '::after').content === '\"Hide tabs\"') === {shown}");
        row_shows(app, "fold-ready", &format!("!{button}.disabled && {}", tip(false)));
        screenshot(&website, "tabs-button", "true");
        mouse(app, gtk::gdk::EventType::MotionNotify, 20.0);
        row_shows(app, "fold-tip", &format!("{button}.matches(':hover') && {}", tip(true)));
        screenshot(&website, "tabs-button-tip", "true");
        website.eval("window.draft = document.createElement('textarea'); document.body.append(draft); draft.focus()").unwrap();
        page_shows(&website, "fold-draft", "document.activeElement === window.draft");
        // A press from the keyboard: the row has the focus, and the page gets it back.
        row(app).with_webview(|view| view.inner().grab_focus()).unwrap();
        press(app, button);
        shows(&website, "fold-hidden", true);
        row_shows(app, "fold-tip-gone", &tip(false));
        key(app, (keys::x, 53), ModifierType::empty(), true);
        key(app, (keys::x, 53), ModifierType::empty(), false);
        page_shows(&website, "fold-typed", "window.draft.value === 'x'");
        website.eval("draft.remove()").unwrap();
        until(|| saved() == Some(true));
        screenshot(&website, "tabs-hidden", "true");

        // Another page keeps the row, and the choice stays.
        key(app, (keys::_2, 11), ModifierType::CONTROL_MASK, true);
        key(app, (keys::_2, 11), ModifierType::CONTROL_MASK, false);
        shows(&orders, "fold-other", false);
        asks(&orders, "bar", "bar/?on=1");
        shows(&orders, "fold-other-hidden", true);
        // Only the page in front shows the row.
        asks(&website, "tabs", "tabs/");
        settled(app);
        shows(&orders, "fold-still-hidden", true);
        // A new document has no bar until it says so.
        orders.eval("location.reload()").unwrap();
        shows(&orders, "fold-loads", false);
        assert_eq!(saved(), Some(true));
        asks(&orders, "bar", "bar/?on=1");
        shows(&orders, "fold-loaded", true);
        asks(&orders, "bar", "bar/?on=0");
        shows(&orders, "fold-bar-gone", false);
        asks(&orders, "bar", "bar/?on=1");
        shows(&orders, "fold-bar-back", true);
        // The page that connects and the page of a lost connection have no bar. On Windows the row also moves the window there.
        // The project is at shell.html already, so that one comes second: the marker of the old document would stop its load.
        for name in ["lost", "shell"] {
            orders.eval(format!("location.href = '/{name}.html'")).unwrap();
            page_shows(&orders, &format!("fold-at-{name}"), &format!("location.pathname === '/{name}.html' && document.readyState === 'complete'"));
            settled(app);
            shows(&orders, &format!("fold-{name}"), false);
        }
        asks(&orders, "bar", "bar/?on=1");
        shows(&orders, "fold-after-lost", true);
        // A lost page keeps its bar, and the row shows the way out.
        tabs::remote_lost(&orders);
        shows(&orders, "fold-lost", false);
        tabs::raise(&website);
        shows(&website, "fold-back", true);

        // The Projects page has a bar and a button of its own. Only the macOS window has buttons at its left.
        tabs::raise(start);
        shows(start, "fold-projects", true);
        const SHOW: &str = "document.getElementById('show-tabs')";
        page_shows(
            start,
            "fold-projects-button",
            &format!("document.documentElement.style.getPropertyValue('--cb-window-controls') === '0px' && {SHOW}.getBoundingClientRect().left === 12"),
        );
        screenshot(start, "tabs-hidden-projects", "true");
        start.eval(format!("{SHOW}.focus(); {SHOW}.click()")).unwrap();
        shows(start, "fold-projects-shown", false);
        page_shows(start, "fold-projects-focus", "document.activeElement === open && !document.documentElement.style.getPropertyValue('--cb-window-controls')");
        press(app, button);
        shows(start, "fold-projects-again", true);
        tabs::raise(&website);
        shows(&website, "fold-back-again", true);

        asks(&website, "tabs", "tabs/");
        shows(&website, "fold-shown", false);
        until(|| saved() == Some(false));
        row_shows(app, "fold-tip-waits", &tip(false));
        // It never hides the row.
        asks(&website, "tabs", "tabs/");
        settled(app);
        shows(&website, "fold-still-shown", false);

        // The tip comes with the next entry, and not for a pointer that rests where the row comes back.
        let moves = |to: &[f64]| to.iter().for_each(|x| mouse(app, gtk::gdk::EventType::MotionNotify, *x));
        moves(&[200.0]);
        row_shows(app, "fold-left", &format!("!{button}.matches(':hover') && {}", tip(false)));
        moves(&[20.0, 22.0]);
        row_shows(app, "fold-tip-again", &tip(true));
        // The keyboard presses the button while the pointer is away from it.
        let with_keyboard = |marker: &str| {
            moves(&[200.0]);
            row_shows(app, &format!("{marker}-away"), &format!("!{button}.matches(':hover')"));
            row(app).with_webview(|view| view.inner().grab_focus()).unwrap();
            // A key reaches the button only after the row has the focus. An earlier click comes before the button's `focus` event.
            row_shows(app, &format!("{marker}-focused"), &format!("({button}.focus(), document.hasFocus())"));
            row(app).eval(format!("{button}.click()")).unwrap();
            shows(&website, &format!("{marker}-hidden"), true);
            asks(&website, "tabs", "tabs/");
            shows(&website, &format!("{marker}-shown"), false);
            row_shows(app, &format!("{marker}-waits"), &tip(false));
        };
        with_keyboard("fold-keys");
        moves(&[20.0]);
        row_shows(app, "fold-keys-rests", &format!("{button}.matches(':hover') && {}", tip(false)));
        moves(&[22.0]);
        row_shows(app, "fold-keys-enters", &tip(true));
        with_keyboard("fold-focus");
        row(app).with_webview(|view| view.inner().grab_focus()).unwrap();
        row_shows(app, "fold-focus-again", &tip(true));
        [&orders, &website].iter().for_each(|page| app.state::<Projects>().release(page));
        app.exit(0);
    });
}

#[test]
fn a_page_that_forces_its_end_leaves_a_tab_that_closes() {
    use gtk::gdk::{ModifierType, keys::constants as keys};
    run("lifecycle::tests::tab_cases::a_page_that_forces_its_end_leaves_a_tab_that_closes", 0, |app, start| {
        page_shows(start, "force-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        for with_key in [false, true] {
            press(app, "document.getElementById('new-tab')");
            until(|| list(app).is_some_and(|list| list.is_front()));
            let address = site(page);
            let list = list(app).unwrap();
            page_shows(&list, "force-list", "document.getElementById('app-version').textContent");
            enter(&list, &address);
            let remote = opened(app);
            until(|| remote.is_front());
            let (send, ended) = channel();
            remote
                .with_webview(move |view| {
                    gtk::prelude::WidgetExt::connect_destroy(&view.inner(), move |_| {
                        let _ = send.send(());
                    });
                })
                .unwrap();
            // The script of the app is not in a frame, so the frame still has the browser's own function.
            remote.eval("document.body.append(document.createElement('iframe')); frames[0].close.call(window)").unwrap();
            ended.recv_timeout(LIMIT).unwrap();
            assert!(remote.is_front() && tabs::order(app).len() == 2);
            if with_key {
                key(app, (keys::w, 25), ModifierType::CONTROL_MASK, true);
                key(app, (keys::w, 25), ModifierType::CONTROL_MASK, false);
            } else {
                press(app, &tab(address.trim_start_matches("http://"), ".tab-close"));
            }
            until(|| addresses(app).is_empty() && orders.is_front());
            page_shows(&orders, &format!("others-work-{with_key}"), "true");
        }
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn only_the_shown_page_is_in_the_window_after_a_tab_change_and_a_resize() {
    run("lifecycle::tests::tab_cases::only_the_shown_page_is_in_the_window_after_a_tab_change_and_a_resize", 0, |app, start| {
        page_shows(start, "bounds-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        let window = orders.window();
        // `kept` is the window's size when the other page was last in front.
        let fills = |page: &Webview, marker: &str, other: &Webview, kept: tauri::PhysicalSize<u32>| {
            until(|| page.is_front());
            let size = window.inner_size().unwrap();
            let height = size.height - tabs::HEIGHT as u32;
            let below_row = |size: tauri::PhysicalSize<u32>| tauri::LogicalSize::new(f64::from(size.width), f64::from(size.height) - tabs::HEIGHT);
            until(|| tabs::framed(page) == (tauri::LogicalPosition::new(0.0, tabs::HEIGHT).into(), below_row(size)));
            let (at, away) = tabs::framed(other);
            assert_eq!(away, below_row(kept), "{marker}: the hidden page has another size");
            let right = at.to_logical::<f64>(1.0).x + away.width;
            assert!(right <= 0.0, "{marker}: the hidden page ends at {right}");
            page_shows(page, marker, &format!("innerWidth === {} && innerHeight === {height}", size.width));
            row_shows(app, marker, &format!("innerWidth === {} && innerHeight === {}", size.width, tabs::HEIGHT));
            assert_eq!(on_main(app, shown_pages), [page.label()], "{marker}: {} is in the window", other.label());
        };
        let first = window.inner_size().unwrap();
        fills(&orders, "bounds-made", start, first);
        tabs::raise(start);
        fills(start, "bounds-changed", &orders, first);
        let small = tauri::PhysicalSize::new(720, 500);
        window.set_size(small).unwrap();
        until(|| window.inner_size().unwrap() == small);
        fills(start, "bounds-resized", &orders, first);
        tabs::raise(&orders);
        fills(&orders, "bounds-resized-behind", start, small);
        // Fullscreen needs a window manager, and this screen has none. The pages only get its new size.
        let full = *window.current_monitor().unwrap().unwrap().size();
        window.set_size(full).unwrap();
        until(|| window.inner_size().unwrap() == full);
        fills(&orders, "bounds-screen", start, small);
        tabs::raise(start);
        fills(start, "bounds-screen-changed", &orders, full);
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn a_closed_tab_keeps_its_project_and_draft_or_stops_only_that_project() {
    run("lifecycle::tests::tab_cases::a_closed_tab_keeps_its_project_and_draft_or_stops_only_that_project", 0, |app, start| {
        page_shows(start, "close-start", "!document.getElementById('project-empty').hidden");
        let (orders, orders_life) = project(app, "orders");
        let (website, website_life) = project(app, "website");
        tabs::close(start);
        orders.eval("document.body.dataset.draft = 'a composer draft'").unwrap();
        assert!(!suspended(&orders) && !suspended(&website), "a tab behind gets no updates");

        press(app, &tab("website", ".tab-close"));
        until(|| warning_dialog(app, CANCEL));
        assert!(website.is_front() && website_life.is_running());
        press(app, &tab("orders", ".tab-close"));
        until(|| warning_dialog(app, None));
        assert!(orders.is_front(), "the question did not bring the background tab to the front");
        until(|| warning_dialog(app, KEEP));
        until(|| !orders.is_visible().unwrap());
        assert!(website.is_front() && orders_life.is_running() && suspended(&orders));
        // The question comes once. The last tab gives its place to the list, and the window stays.
        press(app, &tab("website", ".tab-close"));
        until(|| list_alone(app));
        assert!(window_open(app) && website_life.is_running());

        crate::switcher::raise(app, orders.label());
        until(|| orders.is_front() && !suspended(&orders));
        page_shows(&orders, "draft-kept", "document.body.dataset.draft === 'a composer draft'");
        app.run_on_main_thread({
            let (orders, life) = (orders.clone(), orders_life.clone());
            move || life.finish_close(&orders, 0, DialogChoice::Stop)
        })
        .unwrap();
        end(&orders, &orders_life);
        until(|| tabs::page(app, orders.label()).is_none());
        assert!(website_life.is_running() && list_alone(app));
        app.state::<Projects>().release(&website);
        app.exit(0);
    });
}

fn suspended(page: &Webview) -> bool {
    transport::is_suspended(page)
}

#[test]
fn the_window_asks_once_for_all_projects_and_hides_with_its_tabs() {
    run("lifecycle::tests::tab_cases::the_window_asks_once_for_all_projects_and_hides_with_its_tabs", 0, |app, start| {
        page_shows(start, "window-start", "!document.getElementById('project-empty').hidden");
        let asks = |text: &str, answer| until(|| project_dialog_text(app, CLOSE_WINDOW_TITLE, Some(text.into()), answer));
        let (orders, orders_life) = project(app, "orders");
        close_window(app);
        asks("1 project is running.", CANCEL);
        assert!(window_open(app) && orders_life.is_running());

        // A project without a tab counts too.
        let (website, website_life) = project(app, "website");
        tabs::hide(&website);
        enter(start, &site(page));
        let remote = opened(app);
        until(|| list(app).is_none());
        close_window(app);
        asks("2 projects are running.", KEEP);
        until(|| !window_open(app));
        assert!(suspended(&orders) && suspended(&website) && orders_life.is_running() && website_life.is_running());
        page_shows(&remote, "remote-lives", "document.getElementById('remote')");

        // It returns as it was, and the answer holds for this run.
        on_main(app, crate::show_window);
        until(|| window_open(app) && !suspended(&orders));
        assert!(suspended(&website) && remote.is_front());
        row_shows(app, "window-back", "document.querySelectorAll('.tab').length === 2");
        close_window(app);
        until(|| !window_open(app));

        // A notification brings the window back with its own tab. A tab behind another one notifies too.
        for (page, name) in [(&website, "website"), (&orders, "orders")] {
            let waiting = [Waiting { kind: WaitKind::Question, key: 1, member: "alice".into(), text: "Fixture".into() }];
            let target = page.clone();
            let id = on_main(app, move |app| {
                crate::notices::Notifications::change(&target, 0, name, StatusEvent::Changed, &waiting);
                crate::notices::Notifications::notice_of(app, target.label()).expect("a project that no one sees showed no notice")
            });
            on_main(app, move |app| crate::notices::Notifications::activate(app, id));
            until(|| window_open(app) && page.is_front() && !suspended(page));
        }

        // `Stop projects` quits: it stops both.
        app.run_on_main_thread({
            let app = app.clone();
            move || Projects::quit(&app)
        })
        .unwrap();
        end(&orders, &orders_life);
        end(&website, &website_life);
    });
}

#[test]
fn stop_projects_asks_for_unsaved_editor_changes_once_and_then_stops_every_project() {
    run("lifecycle::tests::tab_cases::stop_projects_asks_for_unsaved_editor_changes_once_and_then_stops_every_project", 0, |app, start| {
        page_shows(start, "stop-start", "!document.getElementById('project-empty').hidden");
        let (orders, orders_life) = project(app, "orders");
        let (website, website_life) = project(app, "website");
        edit(&orders);
        edit(&website);
        close_window(app);
        until(|| project_dialog_text(app, CLOSE_WINDOW_TITLE, Some("2 projects are running.".into()), STOP));
        until(|| project_dialog_text(app, unsaved::TITLE, Some("2 tabs have".into()), CANCEL));
        until(|| !project_dialog(app, unsaved::TITLE, None));
        assert!(orders_life.is_running() && website_life.is_running() && window_open(app));
        close_window(app);
        until(|| project_dialog(app, CLOSE_WINDOW_TITLE, STOP));
        until(|| project_dialog(app, unsaved::TITLE, STOP));
        end(&orders, &orders_life);
        end(&website, &website_life);
    });
}

#[test]
fn a_hidden_window_comes_back_for_its_remote_tabs_when_the_last_project_ends() {
    run("lifecycle::tests::tab_cases::a_hidden_window_comes_back_for_its_remote_tabs_when_the_last_project_ends", 0, |app, start| {
        page_shows(start, "hidden-start", "!document.getElementById('project-empty').hidden");
        let (orders, life) = project(app, "orders");
        enter(start, &site(page));
        let remote = opened(app);
        until(|| list(app).is_none());
        tabs::raise(&orders);
        close_window(app);
        until(|| project_dialog(app, CLOSE_WINDOW_TITLE, KEEP));
        until(|| !window_open(app));
        life.lock().phase = Phase::Stopping;
        end(&orders, &life);
        until(|| window_open(app) && remote.is_front());
        let asks_focus = |app: &tauri::AppHandle| app.get_window(tabs::window::LABEL).unwrap().gtk_window().unwrap().gets_focus_on_map();
        assert!(!on_main(app, asks_focus), "the window takes the focus from another app");
        on_main(app, |app| assert!(tabs::window::raise(app)));
        assert!(on_main(app, asks_focus), "the person asked for the window");
        // No local project is left, so the close asks nothing and ends the app.
        close_window(app);
    });
}

#[test]
fn a_hidden_window_without_remote_tabs_ends_the_app_with_its_last_project() {
    run("lifecycle::tests::tab_cases::a_hidden_window_without_remote_tabs_ends_the_app_with_its_last_project", 0, |app, start| {
        page_shows(start, "hidden-start", "!document.getElementById('project-empty').hidden");
        let (orders, life) = project(app, "orders");
        close_window(app);
        until(|| project_dialog(app, CLOSE_WINDOW_TITLE, KEEP));
        until(|| !window_open(app));
        life.lock().phase = Phase::Stopping;
        end(&orders, &life);
    });
}

#[test]
fn a_stop_question_keeps_its_project_when_the_tab_in_front_changes() {
    run("lifecycle::tests::tab_cases::a_stop_question_keeps_its_project_when_the_tab_in_front_changes", 0, |app, start| {
        page_shows(start, "target-start", "!document.getElementById('project-empty').hidden");
        let (orders, orders_life) = project(app, "orders");
        let (website, website_life) = project(app, "website");
        for (page, life) in [(&orders, &orders_life), (&website, &website_life)] {
            assert!(life.is_running());
            tabs::raise(page);
        }
        let expected = transport::live_project(app, orders.label()).unwrap().1;
        tabs::raise(&website);
        let (target, late) = (expected.clone(), expected);
        on_main(app, move |app| transport::stop_project(app, target));
        end(&orders, &orders_life);
        until(|| tabs::page(app, orders.label()).is_none());
        // Its answer comes after the project is gone.
        on_main(app, move |app| transport::stop_project(app, late));
        assert!(website_life.is_running() && website.is_front());
        app.state::<Projects>().release(&website);
        app.exit(0);
    });
}

#[test]
fn a_page_of_the_app_or_of_a_group_gets_no_command_of_the_row() {
    run("lifecycle::tests::tab_cases::a_page_of_the_app_or_of_a_group_gets_no_command_of_the_row", 0, |app, start| {
        page_shows(start, "refuse-start", "!document.getElementById('project-empty').hidden");
        dark(start);
        let (orders, _) = project(app, "orders");
        enter(start, &site(page));
        let remote = opened(app);
        until(|| list(app).is_none());
        tabs::raise(&orders);
        until(|| orders.is_front());
        let target = remote.clone();
        on_main(app, move |app| {
            Notifications::page(app, target.label(), "fixture", &Url::parse("collab-notice://working/?title=not-a-request").unwrap(), |_| true);
        });
        row_shows(app, "remote-no-other-state", "!document.querySelector('[data-dot]:not([hidden])')");
        let target = remote.clone();
        on_main(app, move |app| {
            Notifications::page(
                app,
                target.label(),
                "fixture",
                &Url::parse("collab-notice://show/?title=private-text&dot=finished&label=orders").unwrap(),
                |_| true,
            );
        });
        row_shows(
            app,
            "remote-notice-only",
            "document.querySelectorAll('[data-dot=notice]').length === 1 && !document.querySelector('[data-dot=working], [data-dot=finished]') && !document.body.innerHTML.includes('private-text')",
        );
        for page in [&orders, &remote] {
            tabs::raise(page);
            for command in [
                "tab_list",
                "tab_show",
                "tab_close",
                "tab_drag",
                "tab_move",
                "tab_new",
                "tab_fold",
                "window_button",
                "window_hover",
                "plugin:window|start_dragging",
                "plugin:window|set_theme",
                "plugin:window|close",
            ] {
                let marker = format!("no-{}", command.replace([':', '|'], "-"));
                page.eval(format!(
                    "window.__TAURI_INTERNALS__.invoke('{command}', {{ label: '{}', to: 0, value: 'dark', button: 'close' }}).then(() => {{ window.answer = 'ran' }}, () => {{ window.answer = '{marker}' }})",
                    orders.label()
                ))
                .unwrap();
                page_shows(page, &marker, &format!("window.answer === '{marker}'"));
            }
        }
        row_shows(app, "remote-notice-read", "!document.querySelector('[data-dot=notice]')");
        let working = "dispatchEvent(new CustomEvent('collab-working', {detail:true}))";
        let front = "document.querySelectorAll('[data-dot=working]').length === 1 && document.querySelector('.tab[data-front] [data-dot=working]')";
        let behind = "document.querySelector('.tab:not([data-front]) [data-dot=working]')";
        remote.eval(working).unwrap();
        row_shows(app, "remote-working-front", front);
        screenshot(&row(app), "remote-working-front", front);
        tabs::raise(&orders);
        row_shows(app, "remote-working-behind", behind);
        screenshot(&row(app), "remote-working-behind", behind);
        tabs::raise(&remote);
        remote.eval("location.reload()").unwrap();
        row_shows(app, "remote-working-reset", "!document.querySelector('[data-dot=working]')");
        page_shows(&remote, "remote-loaded-again", "document.getElementById('remote')");
        remote.eval(working).unwrap();
        row_shows(app, "remote-working-again", "document.querySelector('.tab[data-front] [data-dot=working]')");
        assert!(list(app).is_none() && orders.is_visible().unwrap());
        // A press on a tab that is gone does nothing.
        row(app).eval("window.__TAURI_INTERNALS__.invoke('tab_close', { label: 'project-gone' })").unwrap();
        close_tab(&remote);
        until(|| addresses(app).is_empty());
        row_shows(app, "remote-working-closed", "!document.querySelector('[data-dot=working]')");
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}

#[test]
fn remote_waits_follow_their_tab_and_reach_the_project_list_and_menu() {
    run("lifecycle::tests::tab_cases::remote_waits_follow_their_tab_and_reach_the_project_list_and_menu", 0, |app, start| {
        page_shows(start, "waiting-start", "!document.getElementById('project-empty').hidden");
        let (orders, _) = project(app, "orders");
        let generation = transport::live_project(app, orders.label()).unwrap().1.generation;
        let local = orders.clone();
        on_main(app, move |_| {
            let waits = [WaitKind::Permission, WaitKind::Poll].map(|kind| Waiting { kind, key: 1, member: "fixture".into(), text: String::new() });
            Notifications::change(&local, generation, "orders", StatusEvent::Changed, &waits);
            tabs::local_status(&local, false, &waits, &[]);
        });
        enter(start, &site(page));
        let remote = opened(app);
        until(|| remote.is_front());
        page_shows(&remote, "old-remote", "document.getElementById('remote')");
        remote.eval("document.title = 'Remote trial · collab'; dispatchEvent(new CustomEvent('collab-working', {detail:false}))").unwrap();
        assert_eq!(Notifications::total_waiting(app), 2, "an old remote has no wait count");

        let report = |count| remote.eval(format!("dispatchEvent(new CustomEvent('collab-waiting', {{detail:{count}}}))")).unwrap();
        let total = |count| until(|| Notifications::total_waiting(app) == count);
        report(3);
        total(5);
        let mark = "document.querySelector('.tab[data-front] [data-dot=waiting]') && document.querySelector('.tab[data-front] [role=tab]').getAttribute('aria-label').endsWith(', waiting for you')";
        row_shows(app, "remote-waiting-front", mark);
        screenshot(&row(app), "remote-waiting-front", mark);

        let start = new_list(app, "remote-list-open");
        let listed = "(() => {
            const remote = document.querySelector('#address-rows .project-status');
            const local = document.querySelector('#project-rows .project-status');
            return remote?.textContent === '3 waiting for you' && local?.textContent === '2 waiting for you'
                && remote.dataset.state === 'attention' && local.dataset.state === 'attention';
        })()";
        page_shows(&start, "remote-waiting-list", listed);
        screenshot(&start, "remote-waiting-list", listed);

        row(app).eval("window.__TAURI_INTERNALS__.invoke('tab_menu', { left: 100 })").unwrap();
        let mut items = Vec::new();
        until(|| {
            items = popup(None);
            items.iter().any(|item| item.starts_with("Remote trial — ") && item.ends_with(" — 3 waiting"))
        });
        if let Some(directory) = std::env::var_os("COLLAB_DESKTOP_SHOTS") {
            screenshot_pixels(directory, "remote-waiting-switcher");
        }
        popup(items.iter().find(|item| item.starts_with("Remote trial — ")).map(String::as_str));
        until(|| remote.is_front());

        report(0); // The page sends zero when its link closes.
        total(2);
        report(3); // The next link may report the same previous count.
        total(5);
        remote.eval("location.reload()").unwrap();
        total(2);
        page_shows(&remote, "remote-waiting-reloaded", "document.getElementById('remote')");
        report(3);
        total(5);
        close_tab(&remote);
        total(2);
        let local = orders.clone();
        on_main(app, move |_| Notifications::change(&local, generation, "orders", StatusEvent::Changed, &[]));
        total(0);
        app.state::<Projects>().release(&orders);
        app.exit(0);
    });
}
