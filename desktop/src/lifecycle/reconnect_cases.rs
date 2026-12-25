//! `Reconnect` of lost SSH tabs, with three groups that run on one host.

use serde_json::json;

use super::address_cases::addresses;
use super::ssh_cases::{CLOSED, LOST, marker, run_ssh, step, type_host};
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
        let fake = server.group_in(name, &page(name), json!({ "web": true, "connected": false }));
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
fn a_tab_comes_back_from_a_host_that_does_not_know_the_wanted_folder() {
    run_ssh("lifecycle::tests::reconnect_cases::a_tab_comes_back_from_a_host_that_does_not_know_the_wanted_folder", |app, _, server| {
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
        step(&start, "groups");
        // Enter opens none of the two others.
        page_shows(&start, "no-focus", "document.activeElement.id === 'ssh-cancel' && document.querySelectorAll('#ssh-groups button').length === 2");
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
