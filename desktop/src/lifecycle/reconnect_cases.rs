//! `Reconnect` of lost SSH tabs, with three groups that run on one host.

use serde_json::json;

use super::address_cases::addresses;
use super::ssh_cases::{CLOSED, LOST, marker, run_ssh, saved, step, type_host};
use super::*;
use crate::ssh::tests::{Fake, Server};

/// The page of the group `name`, which names itself in its title and in its text.
fn page(name: &str) -> String {
    format!("<!doctype html><meta charset=utf-8><title>{name} · collab</title><p id=remote>{name}<script type=module src=/late.js></script>")
}

struct Group {
    name: &'static str,
    fake: Fake,
}

impl Group {
    fn start(server: &Server, name: &'static str, code: &str) -> Self {
        Self::start_in(server, name, name, code)
    }

    fn start_in(server: &Server, folder: &str, name: &'static str, code: &str) -> Self {
        let fake = server.group_in(folder, &page(name), json!({ "web": true, "connected": false }));
        fake.state().code = code.into();
        Self { name, fake }
    }

    fn title(&self) -> String {
        format!("{} — trial", self.name)
    }

    /// The tab whose title names this group while it is connected.
    fn tab(&self, app: &tauri::AppHandle) -> Option<Webview> {
        addresses(app).into_iter().find(|page| page.title().is_ok_and(|title| title == self.title()) && tabs::in_row(page))
    }

    /// The group's connected tab, with this group's own page and only its own code in it.
    #[track_caller]
    fn connected(&self, app: &tauri::AppHandle) -> Webview {
        until(|| self.tab(app).is_some());
        let page = self.tab(app).unwrap();
        let code = self.fake.state().code.clone();
        let own = format!("document.getElementById('remote')?.textContent === '{}' && JSON.stringify(window.codes) === '[\"{code}\"]'", self.name);
        page_shows(&page, &marker("own"), &own);
        page
    }

    /// Opens it from the list of its host.
    fn open(&self, app: &tauri::AppHandle) -> Webview {
        let start = new_list(app, &marker("list"));
        type_host(&start, "trial");
        step(&start, "groups");
        start.eval(format!("[...document.querySelectorAll('#ssh-groups button')].find(row => row.textContent.startsWith('{}')).click()", self.name)).unwrap();
        let page = self.connected(app);
        until(|| no_list(app));
        page
    }
}

fn no_list(app: &tauri::AppHandle) -> bool {
    app.state::<Projects>().chooser(app).is_none()
}

/// The Projects tab, once it is in front.
fn list(app: &tauri::AppHandle) -> Webview {
    until(|| app.state::<Projects>().chooser(app).is_some_and(|list| list.is_front()));
    app.state::<Projects>().chooser(app).unwrap()
}

fn lost(page: &Webview) {
    page_shows(page, &marker("lost"), LOST);
}

fn press(page: &Webview) {
    page.eval("document.getElementById('connection-reload').click()").unwrap();
}

fn three(server: &Server) -> [Group; 3] {
    server.known();
    [("kite", "111111"), ("moss", "222222"), ("reed", "333333")].map(|(name, code)| Group::start(server, name, code))
}

/// When the next button is pressed, after the group before was asked for its code. Its page comes about 300 ms later.
#[derive(Clone, Copy)]
enum Next {
    AtOnce,
    After(u64),
    Connected,
}

const ORDERS: [[usize; 3]; 6] = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];

/// All tabs lose ssh at once. Each comes back in its place as its own group, and nothing else opens.
fn each_order(app: &tauri::AppHandle, server: &Server, waits: impl Fn(usize) -> Next) {
    let groups = three(server);
    let mut pages = groups.each_ref().map(|group| group.open(app));
    let titles = groups.each_ref().map(Group::title);
    let row = || tabs::order(app).iter().filter_map(|label| tabs::page(app, label)?.title().ok()).collect::<Vec<_>>();
    assert_eq!(row(), titles);
    for (round, order) in ORDERS.into_iter().enumerate() {
        server.kill_ssh();
        pages.iter().for_each(lost);
        for (nth, group) in order.into_iter().enumerate() {
            let (send, opened) = channel();
            groups[group].fake.state().opened = Some(send);
            press(&pages[group]);
            match waits(round) {
                Next::AtOnce => {}
                Next::After(_) if nth == 2 => {}
                Next::After(wait) => {
                    opened.recv_timeout(Duration::from_secs(20)).unwrap();
                    thread::sleep(Duration::from_millis(wait));
                }
                Next::Connected => {
                    let page = groups[group].connected(app);
                    until(|| page.is_front() && no_list(app));
                }
            }
        }
        pages = groups.each_ref().map(|group| group.connected(app));
        until(|| no_list(app));
        assert_eq!(row(), titles, "round {round}");
        assert_eq!(addresses(app).len(), 3, "round {round}");
        // Three pages send presses at once in any order.
        if !matches!(waits(round), Next::AtOnce) {
            assert!(pages[order[2]].is_front(), "round {round}: the last one is not in front");
        }
    }
    screenshot(&pages[0], "ssh-reconnect-all-back", "true");
    // The Projects tab opens later without an attempt that nobody asked for.
    let list = new_list(app, &marker("later"));
    thread::sleep(Duration::from_millis(500));
    page_shows(&list, &marker("quiet"), CLOSED);
    app.exit(0);
}

#[test]
fn each_tab_reconnects_to_its_own_group_one_after_the_other() {
    run_ssh("lifecycle::tests::reconnect_cases::each_tab_reconnects_to_its_own_group_one_after_the_other", |app, _, server| {
        each_order(app, server, |_| Next::Connected);
    });
}

#[test]
fn each_tab_reconnects_to_its_own_group_when_all_are_pressed_at_once() {
    run_ssh("lifecycle::tests::reconnect_cases::each_tab_reconnects_to_its_own_group_when_all_are_pressed_at_once", |app, _, server| {
        each_order(app, server, |_| Next::AtOnce);
    });
}

#[test]
fn each_tab_reconnects_to_its_own_group_when_the_next_is_pressed_before_a_page_comes() {
    run_ssh("lifecycle::tests::reconnect_cases::each_tab_reconnects_to_its_own_group_when_the_next_is_pressed_before_a_page_comes", |app, _, server| {
        each_order(app, server, |round| Next::After(round as u64 * 50));
    });
}

#[test]
fn each_tab_reconnects_to_its_own_group_when_the_next_is_pressed_as_a_page_comes() {
    run_ssh("lifecycle::tests::reconnect_cases::each_tab_reconnects_to_its_own_group_when_the_next_is_pressed_as_a_page_comes", |app, _, server| {
        each_order(app, server, |round| Next::After(355 + round as u64 * 5));
    });
}

#[test]
fn a_tab_gets_nothing_from_another_group_at_its_old_port() {
    run_ssh("lifecycle::tests::reconnect_cases::a_tab_gets_nothing_from_another_group_at_its_old_port", |app, _, server| {
        let [kite, ..] = three(server);
        let tab = kite.open(app);
        // Kite started again on another port, and Moss has the old one.
        let requests = {
            let mut state = kite.fake.state();
            state.port = 1;
            state.body = page("moss");
            state.requests
        };
        // The real page loads itself again.
        tab.eval("location.reload()").unwrap();
        until(|| tab.title().unwrap() != kite.title());
        assert_eq!(tab.title().unwrap(), "kite — trial (Disconnected)");
        lost(&tab);
        assert_eq!(kite.fake.state().requests, requests, "the page asked another group");
        app.exit(0);
    });
}

#[test]
fn a_failed_reconnect_keeps_its_group_for_the_next_try() {
    run_ssh("lifecycle::tests::reconnect_cases::a_failed_reconnect_keeps_its_group_for_the_next_try", |app, _, server| {
        let [kite, moss, _] = three(server);
        let tabs = [kite.open(app), moss.open(app)];
        server.kill_ssh();
        tabs.iter().for_each(lost);
        // As after sleep, when the network is not there yet.
        server.away(true);
        press(&tabs[0]);
        let start = list(app);
        page_shows(&start, "away", "document.getElementById('ssh-dialog').dataset.step === 'host' && !document.getElementById('ssh-notice').hidden");
        server.away(false);
        start.eval("document.getElementById('ssh-next').click()").unwrap();
        let page = kite.connected(app);
        until(|| page.is_front() && no_list(app));
        app.exit(0);
    });
}

#[test]
fn a_group_that_answers_late_or_counts_the_lost_window_comes_back() {
    run_ssh("lifecycle::tests::reconnect_cases::a_group_that_answers_late_or_counts_the_lost_window_comes_back", |app, _, server| {
        let [kite, ..] = three(server);
        let tab = kite.open(app);
        server.kill_ssh();
        lost(&tab);
        {
            let mut state = kite.fake.state();
            state.web["connected"] = true.into();
            // The host gives the others 3 s.
            state.late = Duration::from_millis(3500);
        }
        press(&tab);
        let page = kite.connected(app);
        until(|| page.is_front() && no_list(app));
        app.exit(0);
    });
}

#[test]
fn a_tab_comes_back_from_a_host_that_does_not_know_the_wanted_group() {
    run_ssh("lifecycle::tests::reconnect_cases::a_tab_comes_back_from_a_host_that_does_not_know_the_wanted_group", |app, _, server| {
        server.old_collab();
        // Moss is not the first of the list.
        let [_, moss, _] = three(server);
        let tab = moss.open(app);
        server.kill_ssh();
        lost(&tab);
        press(&tab);
        let page = moss.connected(app);
        until(|| page.is_front() && no_list(app));
        app.exit(0);
    });
}

fn web(group: &Group, web: bool) {
    group.fake.state().web = json!({ "web": web, "connected": false, "why": null });
}

/// Two groups that look the same in each list: the end of a folder's name can be a space. The first one is
/// open in the tab. The other one comes first in the host's list, and the receiver hears when it is asked for a code.
fn look_alikes(app: &tauri::AppHandle, server: &Server) -> (Group, Group, Webview, std::sync::mpsc::Receiver<()>) {
    server.known();
    let (own, other) = (Group::start_in(server, "kite ", "own", "111111"), Group::start_in(server, "kite", "other", "222222"));
    web(&other, false);
    let start = new_list(app, &marker("list"));
    type_host(&start, "trial");
    step(&start, "groups");
    start.eval("document.querySelector('#ssh-groups button').click()").unwrap();
    let tab = own.connected(app);
    until(|| no_list(app));
    web(&other, true);
    let (send, asked) = channel();
    other.fake.state().opened = Some(send);
    (own, other, tab, asked)
}

/// The list has this many groups to pick, and Enter picks none.
#[track_caller]
fn person_picks(start: &Webview, groups: usize) {
    step(start, "groups");
    let cancel = format!("document.activeElement.id === 'ssh-cancel' && document.querySelectorAll('#ssh-groups button').length === {groups}");
    page_shows(start, &marker("cancel"), &cancel);
}

/// The dialog says why the wanted group did not open, and Enter is `Try again`.
#[track_caller]
fn not_there(start: &Webview, groups: usize, notice: &[&str]) {
    let shown = format!(
        "document.getElementById('ssh-dialog').dataset.step === 'groups' && document.activeElement.id === 'ssh-next' && document.activeElement.textContent === 'Try again'
            && document.querySelectorAll('#ssh-groups button').length === {groups} && document.getElementById('ssh-groups').hidden === ({groups} === 0)
            && JSON.stringify([...document.getElementById('ssh-notice').children].map(part => part.textContent)) === JSON.stringify({})",
        json!(notice)
    );
    page_shows(start, &marker("missing"), &shown);
}

/// What Enter does on the button that has the focus.
fn enter(start: &Webview) {
    start.eval("document.activeElement.click()").unwrap();
}

fn cancel(start: &Webview) {
    start.eval("document.getElementById('ssh-cancel').click()").unwrap();
    page_shows(start, &marker("cancelled"), CLOSED);
}

fn click_saved(start: &Webview) {
    start.eval("document.querySelector('#host-rows .project-row').click()").unwrap();
}

#[test]
fn a_tab_and_a_saved_row_take_no_group_that_only_looks_the_same() {
    run_ssh("lifecycle::tests::reconnect_cases::a_tab_and_a_saved_row_take_no_group_that_only_looks_the_same", |app, _, server| {
        let (own, _other, tab, asked) = look_alikes(app, server);
        web(&own, false);
        server.kill_ssh();
        lost(&tab);
        press(&tab);
        let start = list(app);
        // The tab's title has the page's name, not the folder's.
        let notice = ["own cannot open in a window", "Check it on trial, then try again."];
        not_there(&start, 1, &notice);
        enter(&start);
        step(&start, "busy");
        not_there(&start, 1, &notice);
        cancel(&start);
        click_saved(&start);
        not_there(&start, 1, &notice);
        assert_eq!(addresses(app).len(), 1);

        web(&own, true);
        press(&tab);
        let page = own.connected(app);
        until(|| page.is_front() && no_list(app));
        assert!(asked.try_recv().is_err(), "the other group was asked for a code");
        assert_eq!(addresses(app).len(), 1);
        app.exit(0);
    });
}

#[test]
fn a_row_without_an_id_opens_only_a_group_that_none_looks_like() {
    run_ssh("lifecycle::tests::reconnect_cases::a_row_without_an_id_opens_only_a_group_that_none_looks_like", |app, _, server| {
        let (own, other, tab, asked) = look_alikes(app, server);
        let mut rows = saved();
        let id = rows[0]["id"].take();
        // A bad id is as none, which is what an older version saved.
        rows[0]["id"] = "../x".into();
        fs::write(collab::platform::paths::collab_home().unwrap().join("desktop-hosts.json"), json!(rows).to_string()).unwrap();
        close_tab(&tab);
        until(|| addresses(app).is_empty());
        let start = new_list(app, "older");
        click_saved(&start);
        person_picks(&start, 2);
        cancel(&start);

        // The host leaves out a group that says nothing for 3 s.
        other.fake.state().late = Duration::from_secs(4);
        click_saved(&start);
        own.connected(app);
        assert!(asked.try_recv().is_err(), "the other group was asked for a code");
        until(|| no_list(app));
        let rows = saved();
        assert_eq!((rows.len(), &rows[0]["id"]), (1, &id));
        app.exit(0);
    });
}

#[test]
fn a_tab_that_an_error_took_from_the_queue_reconnects_later() {
    run_ssh("lifecycle::tests::reconnect_cases::a_tab_that_an_error_took_from_the_queue_reconnects_later", |app, _, server| {
        let [kite, moss, _] = three(server);
        let tabs = [kite.open(app), moss.open(app)];
        server.kill_ssh();
        tabs.iter().for_each(lost);
        kite.fake.state().late = Duration::from_millis(3500);
        press(&tabs[0]);
        let start = list(app);
        step(&start, "busy");
        press(&tabs[1]);
        // The press goes through the page's navigation and the main thread.
        thread::sleep(Duration::from_millis(500));
        server.kill_ssh();
        page_shows(&start, "failed", "document.getElementById('ssh-dialog').dataset.step === 'host' && !document.getElementById('ssh-notice').hidden");
        thread::sleep(Duration::from_millis(500));
        step(&start, "host");
        tabs.iter().for_each(lost);

        for (tab, group) in tabs.iter().zip([&kite, &moss]).rev() {
            press(tab);
            let page = group.connected(app);
            until(|| page.is_front() && no_list(app));
        }
        assert_eq!(addresses(app).len(), 2);
        app.exit(0);
    });
}

#[test]
fn a_stopped_group_is_named_and_try_again_opens_it() {
    run_ssh("lifecycle::tests::reconnect_cases::a_stopped_group_is_named_and_try_again_opens_it", |app, _, server| {
        let [kite, moss, reed] = three(server);
        let tab = kite.open(app);
        let (send, asked) = channel();
        moss.fake.state().opened = Some(send);
        server.kill_ssh();
        lost(&tab);
        kite.fake.run(false);
        press(&tab);
        let start = list(app);
        let notice = ["kite is not running on trial", "Start it there, then try again."];
        not_there(&start, 2, &notice);
        screenshot(&start, "ssh-reconnect-not-running", "true");
        // Also when nothing runs there.
        moss.fake.run(false);
        reed.fake.run(false);
        enter(&start);
        not_there(&start, 0, &notice);
        screenshot(&start, "ssh-reconnect-none-running", "true");

        [&moss, &reed, &kite].iter().for_each(|group| group.fake.run(true));
        enter(&start);
        let page = kite.connected(app);
        until(|| page.is_front() && no_list(app));
        assert!(asked.try_recv().is_err(), "another group was asked for a code");
        assert_eq!(addresses(app).len(), 1);
        app.exit(0);
    });
}

#[test]
fn a_reconnect_opens_no_other_group_when_its_own_is_not_there() {
    run_ssh("lifecycle::tests::reconnect_cases::a_reconnect_opens_no_other_group_when_its_own_is_not_there", |app, _, server| {
        let [kite, moss, _] = three(server);
        let tabs = [kite.open(app), moss.open(app)];
        server.kill_ssh();
        tabs.iter().for_each(lost);
        kite.fake.state().web = json!({ "web": false, "connected": false, "why": "This group runs in a terminal without Web." });
        press(&tabs[0]);
        let start = list(app);
        not_there(&start, 2, &["kite cannot open in a window", "Check it on trial, then try again.", "This group runs in a terminal without Web."]);
        screenshot(&start, "ssh-reconnect-not-there", "true");
        assert_eq!(addresses(app).len(), 2);
        // The list waits for a choice, and Moss does not wait for the list.
        press(&tabs[1]);
        let page = moss.connected(app);
        until(|| page.is_front() && no_list(app));
        assert_eq!(addresses(app).len(), 2);
        app.exit(0);
    });
}
