use super::*;
use crate::tui::mouse;
use crate::tui::setup_terminal::{branded, row_hits, terminal_action, terminal_body};
use crossterm::event::{self, Event};
use ratatui::{buffer::Buffer, layout::Rect, text::Line, widgets::Widget};

#[test]
fn setup_releases_only_a_click_and_preserves_shift_bypass() {
    use event::{KeyModifiers, MouseButton::Left, MouseEvent, MouseEventKind::*};
    let mut step = Step::Routes;
    let mut pointer = mouse::Mouse::default();
    let route = Action::Select(Row::Claude);
    let hits = [(Rect::new(2, 3, 12, 1), route)];
    let mut input = |kind, column, modifiers| {
        terminal_action(
            &mut step,
            &mut Default::default(),
            &mut pointer,
            &hits,
            Event::Mouse(MouseEvent { kind, column, row: 3, modifiers }),
            |_| unreachable!(),
        )
    };
    let plain = KeyModifiers::NONE;
    assert_eq!(input(Down(Left), 2, plain), None);
    assert_eq!(input(Drag(Left), 4, plain), None);
    assert_eq!(input(Up(Left), 4, plain), None);
    assert_eq!(input(Down(Left), 2, KeyModifiers::SHIFT), None);
    assert_eq!(input(Up(Left), 2, plain), None);
    assert_eq!(input(Down(Left), 2, plain), None);
    assert_eq!(input(Up(Left), 4, plain), None);
    assert_eq!(input(Down(Left), 2, plain), None);
    assert_eq!(input(Up(Left), 2, plain), Some(route));
}

#[test]
fn brand_text_and_controls_size_the_same_centered_block_independently() {
    let short = "Session ready";
    let long = "The browser goes back to the sign-in page. Copy the address from the browser and paste it here.";
    for width in [26u16, 100] {
        for keys in ["[A] Open", "[A]     [B]     [C]"] {
            for text in [short, long] {
                let area = Rect::new(0, 0, width, 30);
                let mut buf = Buffer::empty(area);
                branded(vec![Line::from("Collab").centered(), Line::from(text), Line::from(keys).centered()]).render(area, &mut buf);
                let rows = buf.content.chunks(usize::from(width)).map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>()).collect::<Vec<_>>();
                let first = rows.iter().position(|row| row.trim_start().starts_with(text.split_once(' ').unwrap().0)).unwrap();
                let keys_row = rows.iter().position(|row| row.trim() == keys).unwrap();
                let body = &rows[first..keys_row];
                let text_width = text.len().min(usize::from(BRAND_TEXT_WIDTH.min(width - 4)));
                let left = (usize::from(width) - text_width.max(keys.len())) / 2;
                assert_eq!(body.iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), text);
                assert_eq!(body.len() == 1, text == short);
                assert!(body.iter().all(|row| row.len() - row.trim_start().len() == left && row.trim().len() <= text_width), "{body:?}");
                let keys_left = rows[keys_row].find(keys).unwrap();
                assert!((keys_left * 2 + keys.len()).abs_diff(usize::from(width)) <= 1);
            }
        }
    }
}

fn routes(agy: AgyStatus, claude: ClaudeStatus, openai: Access) -> Vec<Route> {
    vec![Route::Antigravity(agy), Route::Claude(claude), Route::Provider(Provider::Codex, openai), Route::Others]
}

/// The setup with no provider ready, whatever this machine has.
pub(in crate::app) fn show_offline(screen: StartScreen<'_>) -> io::Result<Start> {
    show(screen, |_| none_ready(), true, LoginAccess { site: LoginSite::Tern, allowed: false, stop: None, command: None })
}

/// As a page shows it, with the project's path.
pub(in crate::app) fn record_setup(session: &mut tern_sdk::Session<Msg>) {
    let root = std::path::Path::new("/work/customers/northwind/warehouse-inventory-service");
    assert!(matches!(show_offline(StartScreen::tern(session, TITLE).with_project(root)).unwrap(), Start::Exit));
}

pub(in crate::app) fn record_provider_choice(session: &mut tern_sdk::Session<Msg>, selected: usize, project: &str, claude_sign_in: bool) -> Vec<u8> {
    use ratatui::backend::{Backend, CrosstermBackend};

    let claude = if claude_sign_in { ClaudeStatus::SignInRequired } else { ClaudeStatus::Ready };
    let routes = routes(AgyStatus::Missing, claude, Access::Unavailable);
    let mut list = checked(&routes);
    list.chosen = Some(selected);
    let root = std::path::Path::new(project);
    draw(&mut StartScreen::tern(session, TITLE).with_project(root), &routes, &list, false, &Step::Routes).unwrap();
    let (_, buffer) = screen(&routes, &list, 100, 30, project);
    let mut ansi = Vec::new();
    let mut backend = CrosstermBackend::new(&mut ansi);
    backend.draw(buffer.content.iter().enumerate().map(|(i, cell)| ((i % 100) as u16, (i / 100) as u16, cell))).unwrap();
    ansi
}

/// The API key's field, before a key is typed.
pub(in crate::app) fn record_api_key(session: &mut tern_sdk::Session<Msg>) {
    let mut window = signin::Window::first_member(Provider::Codex, false);
    window.act(signin::Action::ApiKey);
    draw(&mut StartScreen::tern(session, TITLE), &[], &List::new(Instant::now()), false, &Step::SignIn(window)).unwrap();
}

pub(in crate::app) fn record_step(session: &mut tern_sdk::Session<Msg>, scene: &str) -> Buffer {
    let (routes, step) = match scene {
        "status-unknown" => (routes(AgyStatus::Unknown, ClaudeStatus::Missing, Access::Missing), Step::Routes),
        "install-offer" => (vec![], Step::External(Operation::Install, External::Offer)),
        "install-failed" => (vec![], Step::External(Operation::Install, External::Failed("Could not write to the home folder: permission denied.".into()))),
        _ => panic!("unknown setup fixture {scene}"),
    };
    let project = "/work/demo/warehouse";
    let list = checked(&routes);
    let mut screen = StartScreen::tern(session, TITLE).with_project(std::path::Path::new(project));
    draw(&mut screen, &routes, &list, false, &step).unwrap();
    let area = Rect::new(0, 0, 100, 30);
    let mut buffer = Buffer::empty(area);
    terminal_body(&routes, &list, false, &step, area, project).render(area, &mut buffer);
    buffer
}

#[cfg(unix)]
pub(in crate::app) fn record_external(session: &mut tern_sdk::Session<Msg>, waiting: bool) -> String {
    let state = if waiting {
        let mut login = wait_for_screenshot();
        login.link = Some(format!("https://claude.ai/oauth/authorize?state={}&redirect_uri=http%3A%2F%2F127.0.0.1%3A45678%2Fcallback", "fixture".repeat(18)));
        External::Waiting(login)
    } else {
        External::Failed(String::new())
    };
    let terminal = external_scene(session, Operation::SignIn(Tool::Claude), state);
    assert!(terminal.contains(if waiting { "Esc  Cancel" } else { "R  Check again" }));
    terminal
}

#[cfg(unix)]
pub(in crate::app) fn record_install(session: &mut tern_sdk::Session<Msg>, scene: &str) -> String {
    let state = match scene {
        "offer" => External::Offer,
        "waiting" => External::Waiting(wait_for_screenshot()),
        "failure" => External::Failed("The installer could not write to your home folder. Permission denied.".into()),
        _ => panic!("unknown installer screen: {scene}"),
    };
    external_scene(session, Operation::Install, state)
}

#[cfg(unix)]
fn wait_for_screenshot() -> SetupProcess {
    let mut cmd = std::process::Command::new("sleep");
    cmd.arg("30");
    SetupProcess::start(cmd, &LoginAccess { site: LoginSite::Terminal, allowed: true, stop: None, command: None }, false).unwrap()
}

#[cfg(unix)]
fn external_scene(session: &mut tern_sdk::Session<Msg>, operation: Operation, state: External) -> String {
    let step = Step::External(operation, state);
    let mut screen = StartScreen::tern(session, TITLE);
    let now = Instant::now();
    let list = List::new(now);
    draw(&mut screen, &[], &list, false, &step).unwrap();
    let area = Rect::new(0, 0, 80, 24);
    let mut buf = Buffer::empty(area);
    terminal_body(&[], &list, false, &step, area, "").render(area, &mut buf);
    (0..area.height).map(|y| (0..area.width).map(|x| buf[(x, y)].symbol()).collect::<String>().trim_end().to_owned() + "\n").collect()
}

#[test]
fn installer_requires_local_access_and_its_own_action() {
    let open = |local| Route::Claude(ClaudeStatus::Missing).open(LoginSite::Terminal, local);
    assert!(matches!(open(false), Continue(Step::Next(_))));
    let Continue(mut step @ Step::External(Operation::Install, External::Offer)) = open(true) else {
        panic!("no installer offer");
    };
    assert_eq!(key_action(&mut step, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), |_| {}), None);
    let mut stop = crate::app::trust::StopCommand::default();
    for (c, modifiers) in [('i', KeyModifiers::NONE), ('I', KeyModifiers::NONE), ('I', KeyModifiers::SHIFT)] {
        assert_eq!(setup_key(&mut step, &mut stop, KeyEvent::new(KeyCode::Char(c), modifiers), |_| {}), Some(Action::Install));
    }
    for modifiers in [KeyModifiers::CONTROL, KeyModifiers::ALT, KeyModifiers::SUPER, KeyModifiers::SUPER | KeyModifiers::SHIFT] {
        for c in ['i', 'I'] {
            assert_eq!(setup_key(&mut step, &mut stop, KeyEvent::new(KeyCode::Char(c), modifiers), |_| {}), None);
        }
    }
    let Step::External(operation, state) = step else { unreachable!() };
    assert_eq!(state.detail(operation), Some(INSTALL_COMMAND));
    assert!(matches!(after_external(Operation::Install, &none_ready()), Step::External(Operation::Install, External::Failed(_))));
}

#[cfg(unix)]
#[test]
fn installer_starts_only_on_request_and_checks_status_after_exit() {
    use std::cell::Cell;
    use std::process::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static INSTALL_CHECKS: AtomicUsize = AtomicUsize::new(0);
    fn check(_: &AtomicBool) -> Vec<Route> {
        let first = INSTALL_CHECKS.fetch_add(1, Ordering::Relaxed) == 0;
        routes(AgyStatus::Missing, if first { ClaudeStatus::Missing } else { ClaudeStatus::SignInRequired }, Access::Missing)
    }

    for (script, interrupt) in [
        ("exit 0", None),
        ("printf 'Starting installer\\n\\033Permission denied\\n  \\n' >&2; exit 9", None),
        ("exec sleep 30", Some("cancel")),
        ("exec sleep 30", Some("stop")),
        ("exec sleep 30", Some("prestop")),
    ] {
        INSTALL_CHECKS.store(0, Ordering::Relaxed);
        let stop = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let command = |operation| {
            assert!(matches!(operation, Operation::Install));
            let mut cmd = Command::new("sh");
            let body = format!("if read -r x; then exit 6; fi; echo \"$$\" > \"$1\"; {script}");
            cmd.args(["-c", &body, "fake-installer"]).arg(&pid);
            cmd
        };
        let action = Cell::new(None);
        let opened = Cell::new(false);
        let done = Cell::new(false);
        let deadline = Instant::now() + Duration::from_secs(4);
        let result = choose(
            false,
            LoginAccess { site: LoginSite::Terminal, allowed: true, stop: Some(&stop), command: Some(&command) },
            check,
            Duration::ZERO,
            |_, list, _, step| {
                action.set(match step {
                    Step::Routes if !opened.get() => Some(if list.chosen == Some(1) {
                        opened.set(true);
                        Action::Enter
                    } else {
                        Action::Select(Row::Claude)
                    }),
                    Step::Routes => {
                        assert_eq!(interrupt, Some("cancel"));
                        done.set(true);
                        Some(Action::Exit)
                    }
                    Step::External(Operation::Install, External::Offer) => {
                        assert!(!pid.exists());
                        if interrupt == Some("prestop") {
                            stop.store(true, Ordering::Release);
                        }
                        Some(Action::Install)
                    }
                    Step::External(Operation::Install, External::Failed(error)) => {
                        assert_eq!(error, "Permission denied");
                        assert_eq!(INSTALL_CHECKS.load(Ordering::Relaxed), 2);
                        done.set(true);
                        Some(Action::Exit)
                    }
                    Step::External(Operation::SignIn(Tool::Claude), External::Offer) => {
                        assert_eq!(script, "exit 0");
                        assert_eq!(INSTALL_CHECKS.load(Ordering::Relaxed), 2);
                        done.set(true);
                        Some(Action::Exit)
                    }
                    _ => None,
                });
                Ok(())
            },
            |step| {
                assert!(Instant::now() < deadline, "{script} {interrupt:?}");
                if matches!(step, Step::External(Operation::Install, External::Waiting(_))) && std::fs::metadata(&pid).is_ok_and(|m| m.len() > 0) {
                    if interrupt == Some("cancel") {
                        return Ok(Some(Action::Back));
                    }
                    if interrupt == Some("stop") {
                        let mut typed = crate::app::trust::StopCommand::default();
                        for c in "/stop".chars() {
                            assert_eq!(setup_key(step, &mut typed, KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE), |_| {}), None);
                        }
                        done.set(true);
                        return Ok(setup_key(step, &mut typed, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), |_| {}));
                    }
                }
                thread::sleep(Duration::from_millis(2));
                Ok(action.take())
            },
        );
        if interrupt == Some("prestop") {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(!pid.exists());
        } else {
            assert!(matches!(result.unwrap(), Start::Exit));
            assert!(done.get());
            assert!(!crate::platform::proc::group_left(std::fs::read_to_string(pid).unwrap().trim().parse().unwrap()));
        }
    }
}

/// The routes no provider is ready on, one is, two are.
fn none_ready() -> Vec<Route> {
    routes(AgyStatus::Missing, ClaudeStatus::Missing, Access::Missing)
}
fn one_ready() -> Vec<Route> {
    routes(AgyStatus::Missing, ClaudeStatus::Ready, Access::Missing)
}
fn two_ready() -> Vec<Route> {
    routes(AgyStatus::Ready, ClaudeStatus::Ready, Access::Missing)
}

fn checked(routes: &[Route]) -> List {
    let mut list = List::new(Instant::now());
    list.checked(routes, false, Instant::now());
    list
}

/// The screen's rows as text.
fn screen(routes: &[Route], list: &List, width: u16, height: u16, project: &str) -> (Vec<String>, Buffer) {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    let frame = terminal.draw(|f| f.render_widget(terminal_body(routes, list, false, &Step::Routes, f.area(), project), f.area())).unwrap();
    let rows = frame.buffer.content.chunks(usize::from(width)).map(|row| row.iter().map(|cell| cell.symbol()).collect()).collect();
    (rows, frame.buffer.clone())
}

#[test]
fn setup_fits_every_row_and_the_keys_in_a_100_by_30_terminal() {
    let api = || routes(AgyStatus::Unknown, ClaudeStatus::SignInRequired, Access::Api(None));
    let unusable = || routes(AgyStatus::SignInRequired, ClaudeStatus::Unknown, Access::Unavailable);
    for (width, height) in [(100, 30), (80, 24), (60, 24)] {
        for routes in [none_ready(), one_ready(), two_ready(), api(), unusable()] {
            let mut list = checked(&routes);
            list.chosen = Some(2);
            let project = "/work/demo/warehouse";
            let (rows, buf) = screen(&routes, &list, width, height, project);
            let version = concat!("v", env!("CARGO_PKG_VERSION"));
            let v = rows.iter().position(|row| row.trim() == format!("collab {version}")).unwrap();
            let question = rows.iter().position(|row| row.trim() == QUESTION).unwrap();
            assert!(v < question);
            assert_eq!(rows[question + 1].trim(), project);
            // alphabetical, Others last, each row whole on one line
            let column = |row: &str, text: &str| row[..row.find(text).unwrap()].chars().count();
            let first = column(&rows[question + 3], routes[0].title());
            for (i, route) in routes.iter().enumerate() {
                let row = &rows[question + 3 + i];
                let marker = if list.chosen == Some(i) { "▌ " } else { "  " };
                assert!(row.contains(&format!("{marker}{}  {}", route.row().letter(), route.title())), "{rows:#?}");
                assert!(row.trim_end().ends_with(route.state().label()), "{rows:#?}");
                // a chosen row's name and state stay in the others' columns
                assert_eq!(column(row, route.title()), first, "{rows:#?}");
                assert_eq!(column(row, route.state().label()), first + 16, "{rows:#?}");
            }
            let (label, explanation) = routes[2].offer();
            let explanation = rows.iter().position(|row| row.trim() == explanation).unwrap();
            let keys = format!("Enter  {label}    R  Check again    Esc  Exit");
            assert_eq!(rows[explanation + 2].trim(), keys, "{rows:#?}");
            let after_keys: Vec<_> = rows[explanation + 3..].iter().map(|row| row.trim()).filter(|row| !row.is_empty()).collect();
            assert_eq!(after_keys.join(" "), START_NOTE, "{rows:#?}");
            assert!(rows.iter().all(|row| !row.contains('…') || row.contains("Checking")), "{rows:#?}");
            // A click selects the row without opening it.
            let hits = row_hits(&buf, &routes);
            assert_eq!(
                hits.iter().map(|(_, a)| format!("{a:?}")).collect::<Vec<_>>(),
                routes.iter().map(|r| format!("{:?}", Action::Select(r.row()))).collect::<Vec<_>>()
            );
            assert_eq!(hits[0].0.y as usize, question + 3);
        }
    }
}

#[test]
fn setup_keeps_the_end_of_a_long_path_and_the_full_install_action() {
    let routes = none_ready();
    let mut list = checked(&routes);
    list.chosen = Some(0);
    let project = format!("/work/{}/warehouse-inventory-service", "東".repeat(60));
    let (rows, _) = screen(&routes, &list, 100, 30, &project);
    let path = rows.iter().find(|row| row.trim().starts_with('…')).unwrap().trim();
    assert!(path.contains('東') && path.ends_with("/warehouse-inventory-service"), "{path}");
    assert!(rows.iter().any(|row| row.trim() == "Enter  Show installation instructions    R  Check again    Esc  Exit"), "{rows:#?}");
}

#[test]
fn the_install_offer_and_failure_use_the_start_column() {
    let area = Rect::new(0, 0, 100, 30);
    let project = "/work/demo/warehouse";
    let list = List::new(Instant::now());
    let error = "permission denied ".to_owned() + &"東".repeat(100);
    for (step, body, keys) in [
        (External::Offer, "Install Claude Code with Anthropic’s installer:", "I  Install    Esc  Back"),
        (External::Failed(error), "Claude Code installation did not finish", "R  Check again    Esc  Back"),
    ] {
        let mut buf = Buffer::empty(area);
        terminal_body(&[], &list, false, &Step::External(Operation::Install, step), area, project).render(area, &mut buf);
        let rows: Vec<String> = (0..area.height).map(|y| (0..area.width).map(|x| buf[(x, y)].symbol()).collect()).collect();
        for expected in ["collab v", TITLE, project, body, keys] {
            assert!(rows.iter().any(|row| row.starts_with(&format!("{:16}{expected}", ""))), "{expected}: {rows:#?}");
        }
        if body.starts_with("Claude") {
            let shown = rows.concat();
            assert!(shown.contains("permission denied") && shown.matches('東').count() == 100 && !shown.contains('…'), "{rows:#?}");
        }
    }
}

#[test]
fn no_provider_is_chosen_unless_exactly_one_is_ready() {
    let now = Instant::now();
    assert_eq!(checked(&none_ready()).chosen, None);
    assert_eq!(checked(&one_ready()).chosen, Some(1));
    assert_eq!(checked(&two_ready()).chosen, None);
    let (rows, _) = screen(&two_ready(), &checked(&two_ready()), 80, 24, "/work/demo/warehouse");
    assert!(rows.iter().all(|row| !row.contains('▌')), "{rows:#?}");
    assert!(rows.iter().any(|row| row.trim() == "R  Check again    Esc  Exit"), "{rows:#?}");
    // Enter with no row chosen says what to do
    let mut list = checked(&two_ready());
    let later = list.quiet + GUARD;
    assert_eq!(list.act(Action::Enter, &two_ready(), false, later, GUARD), None);
    assert_eq!(list.note.as_deref(), Some(CHOOSE));
    // the first ↓ chooses the first row, ↑ the last; they stop at the ends
    assert_eq!(list.act(Action::Move(true), &two_ready(), false, now, GUARD), None);
    assert_eq!((list.chosen, list.note.as_deref()), (Some(0), None));
    let mut up = checked(&none_ready());
    up.act(Action::Move(false), &none_ready(), false, now, GUARD);
    assert_eq!(up.chosen, Some(3));
    up.act(Action::Move(true), &none_ready(), false, now, GUARD);
    assert_eq!(up.chosen, Some(3));
    // a check keeps the person's choice and says what it found
    list.checked(&one_ready(), true, now);
    assert_eq!((list.chosen, list.note.as_deref()), (Some(0), Some("Checked: 1 ready.")));
    // with no choice made, a check that finds one ready chooses it
    let mut list = checked(&none_ready());
    list.checked(&none_ready(), true, now);
    assert_eq!((list.chosen, list.note.as_deref()), (None, Some("Checked: none ready.")));
    list.checked(&one_ready(), true, now);
    assert_eq!(list.chosen, Some(1));
    assert_eq!(list.selected(&one_ready()).map(Route::offer).map(|(label, _)| label), Some("Start with Claude Code"));
}

#[test]
fn only_enter_opens_the_selection_and_a_held_or_early_enter_starts_nothing() {
    let t0 = Instant::now();
    let at = |ms| t0 + Duration::from_millis(ms);
    let routes = one_ready();
    let mut list = List::new(t0);
    assert_eq!(list.act(Action::Enter, &routes, true, at(5_000), GUARD), None);
    list.checked(&routes, false, at(5_000));
    // A held key repeats every 40 ms.
    for ms in (5_040..6_040).step_by(40) {
        assert_eq!(list.act(Action::Enter, &routes, false, at(ms), GUARD), None, "{ms}");
    }
    assert_eq!(list.act(Action::Enter, &routes, false, at(6_299), GUARD), None);
    assert_eq!(list.act(Action::Select(Row::Others), &routes, false, at(6_300), GUARD), None);
    assert_eq!(list.chosen, Some(3));
    assert_eq!(list.act(Action::Enter, &routes, false, at(6_599), GUARD), Some(3));
}

#[test]
fn each_key_does_what_its_row_or_button_says() {
    let key = KeyEvent::from;
    let error = || Step::Error(Retry::Models(Catalog::Provider(Provider::Codex)), "HTTP 403".into());
    let mut pairs: Vec<(Step, KeyEvent, Action)> = two_ready().iter().map(|r| (Step::Routes, letter(r.row().letter()), Action::Select(r.row()))).collect();
    pairs.extend([
        (Step::Routes, letter('R'), Action::Recheck),
        (Step::Routes, key(KeyCode::Char('R')), Action::Recheck),
        (Step::Routes, key(KeyCode::Up), Action::Move(false)),
        (Step::Routes, key(KeyCode::Down), Action::Move(true)),
        (Step::Routes, key(KeyCode::Enter), Action::Enter),
        (Step::Routes, ESC, Action::Back),
        (Step::Next("Run agy login in another terminal.".into()), letter('R'), Action::Recheck),
        (Step::Next("Run agy login in another terminal.".into()), ESC, Action::Back),
        (error(), letter('R'), Action::Retry),
        (error(), ESC, Action::Back),
    ]);
    for (mut step, key, action) in pairs {
        assert_eq!(format!("{:?}", key_action(&mut step, key, |_| {})), format!("{:?}", Some(action)), "{key:?}");
    }
    let mut step = Step::Next(String::new());
    assert!(key_action(&mut step, key(KeyCode::Enter), |_| {}).is_none());
}

#[test]
fn a_row_that_is_not_ready_opens_its_next_step() {
    let next = |route: Route| match route.open(LoginSite::Terminal, false) {
        Continue(Step::Next(text)) => text,
        _ => panic!("expected a next step"),
    };
    assert_eq!(next(Route::Claude(ClaudeStatus::SignInRequired)), "Run claude auth login in another terminal.");
    assert_eq!(next(Route::Claude(ClaudeStatus::Unknown)), "Run claude auth status in another terminal.");
    assert!(next(Route::Claude(ClaudeStatus::Missing)).starts_with("Install Claude Code: https://"));
    assert_eq!(next(Route::Antigravity(AgyStatus::Missing)), format!("Install Antigravity: {AGY_INSTALL_URL}"));
    assert_eq!(next(Route::Antigravity(AgyStatus::SignInRequired)), "Run agy login in another terminal.");
    assert_eq!(next(Route::Antigravity(AgyStatus::Unknown)), "Run agy login --status in another terminal.");
    assert!(matches!(Route::Claude(ClaudeStatus::Ready).open(LoginSite::Terminal, false), Break(Start::Claude)));
    for site in [LoginSite::Terminal, LoginSite::Desktop, LoginSite::Tern] {
        for openai in [Access::Missing, Access::Unavailable] {
            assert!(matches!(Route::Provider(Provider::Codex, openai).open(site, false), Continue(Step::SignIn(_))));
        }
    }
}

/// A page starts the tools' steps where they were seen to open nothing on
/// the host; a recording leaves the command, with the reason.
#[test]
fn a_page_offers_a_tools_sign_in_or_says_why_not() {
    let open = |route: Route, allowed| match route.open(LoginSite::Web, allowed) {
        Continue(Step::Next(text)) => Some(text),
        Continue(Step::External(_, External::Offer)) => None,
        _ => panic!("unexpected step"),
    };
    let seen = crate::platform::browser::STAYS_CLOSED;
    let claude = || Route::Claude(ClaudeStatus::SignInRequired);
    let agy = || Route::Antigravity(AgyStatus::SignInRequired);
    assert_eq!(open(claude(), true), (!seen).then(|| "Run claude auth login in another terminal.".into()));
    assert_eq!(open(agy(), true), (!seen).then(|| "Run agy login in another terminal.".into()));
    assert_eq!(open(claude(), false).unwrap(), "This session records input. Run claude auth login in another terminal.");
    assert_eq!(open(agy(), false).unwrap(), "This session records input. Run agy login in another terminal.");
    assert_eq!(open(Route::Claude(ClaudeStatus::Missing), true), None);
    assert!(open(Route::Antigravity(AgyStatus::Missing), true).unwrap().starts_with("Install Antigravity: https://"));
}

/// Runs the setup on `check`'s routes, with `actions` as the person's
/// input once the rows show; then Exit. Returns how it ended and what
/// each frame showed.
fn drive(check: fn(&AtomicBool) -> Vec<Route>, actions: Vec<Action>) -> (Start, Vec<String>) {
    drive_at(LoginSite::Terminal, check, actions)
}

fn drive_at(site: LoginSite, check: fn(&AtomicBool) -> Vec<Route>, actions: Vec<Action>) -> (Start, Vec<String>) {
    let shown = std::cell::RefCell::new(Vec::new());
    let mut actions = actions.into_iter();
    let start = choose(
        false,
        LoginAccess { site, allowed: false, stop: None, command: None },
        check,
        Duration::ZERO,
        |_, list, checking, step| {
            shown.borrow_mut().push(match step {
                _ if checking => "checking".to_owned(),
                Step::Routes => format!("routes {:?} {:?}", list.chosen, list.note),
                Step::Next(text) => text.clone(),
                Step::SignIn(_) => "sign-in".to_owned(),
                Step::Error(_, error) => error.as_str().to_owned(),
                Step::Loading(..) | Step::Endpoints(_) | Step::External(..) => "other".to_owned(),
            });
            Ok(())
        },
        |_| {
            if shown.borrow().last().is_none_or(|s| s == "checking") {
                thread::sleep(Duration::from_millis(1));
                return Ok(None);
            }
            Ok(Some(actions.next().unwrap_or(Action::Exit)))
        },
    )
    .unwrap();
    (start, shown.into_inner())
}

fn is_exit(start: &Start) -> bool {
    matches!(start, Start::Exit)
}

#[test]
fn first_start_with_no_provider_ready_asks_to_choose() {
    let (start, shown) = drive(|_| none_ready(), vec![Action::Enter]);
    assert!(is_exit(&start));
    assert_eq!(shown, ["routes None None", &format!("routes None Some({CHOOSE:?})")]);
}

#[test]
fn first_start_with_one_provider_ready_starts_it_on_enter() {
    let (start, shown) = drive(|_| one_ready(), vec![Action::Enter]);
    assert!(matches!(start, Start::Claude));
    assert_eq!(shown, ["routes Some(1) None"]);
}

#[test]
fn first_start_with_two_ready_starts_the_chosen_one() {
    let (start, shown) = drive(|_| two_ready(), vec![Action::Enter, Action::Move(true), Action::Move(true), Action::Enter]);
    assert!(matches!(start, Start::Claude));
    assert_eq!(shown[2..], ["routes Some(0) None", "routes Some(1) None"]);
}

#[test]
fn claude_code_signed_out_says_how_to_sign_in_then_checks_again() {
    let check = |_: &AtomicBool| routes(AgyStatus::Missing, ClaudeStatus::SignInRequired, Access::Missing);
    let (start, shown) = drive(check, vec![Action::Select(Row::Claude), Action::Enter, Action::Recheck]);
    assert!(is_exit(&start));
    assert_eq!(
        shown,
        ["routes None None", "routes Some(1) None", "Run claude auth login in another terminal.", "checking", "routes Some(1) Some(\"Checked: none ready.\")"]
    );
}

#[test]
fn esc_from_the_sign_in_returns_to_the_rows_with_the_choice_kept() {
    let (start, shown) = drive(|_| none_ready(), vec![Action::Move(false), Action::Move(false), Action::Enter, Action::Back]);
    assert!(is_exit(&start));
    assert_eq!(shown[2..], ["routes Some(2) None", "sign-in", "routes Some(2) None"]);
}

#[test]
fn a_failed_start_retries_the_sign_in() {
    let check = |_: &AtomicBool| routes(AgyStatus::Missing, ClaudeStatus::Missing, Access::Api(Some(Vec::new())));
    let (start, shown) = drive(check, vec![Action::Enter, Action::Retry, Action::Back]);
    assert!(is_exit(&start));
    let none = "No models were listed. Check the project of the API key, or use another key. (model list)";
    assert_eq!(shown, ["routes Some(2) None", none, "sign-in", "routes Some(2) None"]);
}

/// Every way to OpenAI's sign-in or key field: the first choice and each retry.
#[test]
fn a_web_page_gets_openais_window_for_a_browser_elsewhere() {
    let elsewhere = |step: Step| {
        let Step::SignIn(window) = step else { panic!("expected the window") };
        assert_eq!(window.before(&[])[1], "Then open the ChatGPT sign-in page.");
        window.api_key
    };
    for access in [Access::Missing, Access::Unavailable] {
        let Continue(step) = Route::Provider(Provider::Codex, access).open(LoginSite::Web, true) else { panic!("expected a step") };
        assert!(!elsewhere(step));
    }
    let again = no_model("The sign-in ended", "Sign in again.", notice::Action::SignInAgain);
    let another = no_model("No models were listed", "Use another key.", notice::Action::UseAnotherApiKey);
    let models = Retry::Models(Catalog::Provider(Provider::Codex));
    let sign_in = Retry::SignIn(Provider::Codex);
    for (retry, error, api_key) in [(&models, &again, false), (&sign_in, &"Sign-in timed out.".into(), false), (&sign_in, &another, true)] {
        assert_eq!(elsewhere(retry.start(error, LoginSite::Web)), api_key);
        assert!(matches!(retry.start(error, LoginSite::Desktop), Step::SignIn(_)));
    }
    // an account that is ready starts from the page too
    let ready = |_: &AtomicBool| routes(AgyStatus::Missing, ClaudeStatus::Missing, Access::Api(Some(vec!["gpt-5.4-mini".into()])));
    assert!(matches!(drive_at(LoginSite::Web, ready, vec![Action::Enter]).0, Start::Model(_)));
}

#[test]
fn a_key_without_list_access_does_not_say_that_it_cannot_use_a_model() {
    let Continue(Step::Error(Retry::SignIn(_), error)) = api_start(Provider::Codex, None) else { panic!("expected an error") };
    assert_eq!(
        error.as_str(),
        "This API key cannot list models. Check model-list access for the key and its project, or use a key that can list models. (model list)"
    );
    assert!(matches!(error, ErrorText::Notice(notice) if notice.action == Some(notice::Action::UseAnotherApiKey)));
}

#[test]
fn timed_out_sign_in_retries_sign_in_not_models() {
    let provider = Provider::Codex;
    let mut window = signin::Window::first_member(provider, false);
    window.expire();
    let mut step = Step::SignIn(window);
    let mut frame = SignInFrame::default();
    // Only a successful poll returns a provider to the model loader.
    assert_eq!(frame.poll(&mut step), (true, None));
    let Step::Error(retry, message) = &step else { panic!("expected sign-in timeout") };
    assert_eq!((retry.title(), message.as_str()), ("Sign-in did not finish", "Sign-in timed out. Try again to start a new sign-in."));
    let area = Rect::new(0, 0, 100, 30);
    let mut buf = Buffer::empty(area);
    terminal_body(&[], &List::new(Instant::now()), false, &step, area, "/work/demo").render(area, &mut buf);
    let rows: Vec<String> = (0..area.height).map(|y| (0..area.width).map(|x| buf[(x, y)].symbol()).collect()).collect();
    let title = rows.iter().position(|row| row.trim() == "Sign-in did not finish").unwrap();
    assert_eq!(buf[(16, title as u16)].fg, ratatui::style::Color::Red);
    assert_eq!(rows[title + 1].trim(), "Sign-in timed out. Try again to start a new sign-in.");
    step = retry.start(message, LoginSite::Terminal);
    assert!(matches!(step, Step::SignIn(_)));
    assert_eq!(frame.poll(&mut step), (true, None));
}

#[test]
fn slash_stop_leaves_the_sign_in_by_key_and_by_button() {
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    for by_key in [true, false] {
        let mut window = signin::Window::first_member(Provider::Codex, false);
        assert!(window.act(signin::Action::ApiKey).is_none());
        let mut step = Step::SignIn(window);
        let submit = |step: &mut Step| {
            if by_key { key_action(step, enter, |_| {}) } else { sign_in_action(step, signin::Action::Submit, |_| {}) }
        };
        assert!(submit(&mut step).is_none());
        assert!(paste(&mut step, "/stop\n".into()).is_none());
        assert!(matches!(submit(&mut step), Some(Action::Back)));
    }
}

#[test]
fn idle_sign_in_does_not_request_another_frame() {
    let mut step = Step::SignIn(signin::Window::first_member(Provider::Codex, false));
    let mut frame = SignInFrame::default();
    assert_eq!(frame.poll(&mut step), (true, None));
    for _ in 0..200 {
        assert_eq!(frame.poll(&mut step), (false, None));
    }
    let Step::SignIn(window) = &mut step else { panic!("expected sign-in window") };
    window.expire();
    assert_eq!(frame.poll(&mut step), (true, None));
}

#[test]
fn antigravity_requires_external_sign_in_and_a_ready_launcher() {
    for unavailable in [AgyStatus::Missing, AgyStatus::SignInRequired, AgyStatus::Unknown] {
        assert!(!Route::Antigravity(unavailable).ready());
    }
    assert!(Route::Antigravity(AgyStatus::Ready).ready());
}

#[test]
fn setup_uses_the_plan_default_or_the_first_listed_model() {
    let provider = Provider::Codex;
    let listed =
        |slug: &str, priority| Model { slug: slug.into(), display_name: slug.into(), window: None, priority, tiers: None, effort_updates: Some(false) };
    let mut models = [listed("fixture-first", Some(9)), listed("fixture-default", Some(1))];
    assert!(matches!(plan_model(provider, &models), Some(Start::Model(model)) if model == "openai/fixture-default"));
    models[0].priority = None;
    assert!(matches!(plan_model(provider, &models), Some(Start::Model(model)) if model == "openai/fixture-first"));
    assert!(plan_model(provider, &[]).is_none());
}

#[test]
fn setup_selects_the_catalog_of_the_local_credential() {
    use crate::harness::openai::{api_key::TEST_ENV, models::HOME, oauth::sign_in_fake, oauth::sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    HOME.set(Some(home.path().to_owned()));
    assert!(matches!(Provider::Codex.access(), Access::Missing), "the user's own key never reaches a test");
    let provider = Provider::Codex;
    std::fs::write(home.path().join("openai-api-key.json"), r#"{"key":"test-file-key","models":["gpt-6.2-sol","gpt-5.4-mini"]}"#).unwrap();
    let picker = provider.api_catalog().unwrap();
    assert_eq!(picker, ["gpt-5.4-mini", "gpt-6.2-sol"]);
    assert!(matches!(provider.access().start(provider, LoginSite::Terminal), Break(Start::Model(m)) if m == provider.member_model(&picker[0])));
    // a sign-in with that key ends: it starts, and the rows learn the key
    let mut rows = none_ready();
    assert!(matches!(after_sign_in(provider, true, Some(&mut rows), LoginSite::Terminal), Break(Start::Model(m)) if m == provider.member_model(&picker[0])));
    assert!(rows[2].ready(), "{}", rows[2].state().label());
    TEST_ENV.set(Some("test-env-key".to_owned()));
    assert!(matches!(provider.access().start(provider, LoginSite::Terminal), Continue(Step::Error(Retry::SignIn(_), _))));
    assert!(matches!(api_start(provider, Some(&[])), Continue(Step::Error(Retry::SignIn(_), _))));
    sign_in_fake(home.path());
    assert!(matches!(provider.access(), Access::Plan));
    sign_out_fake(home.path(), false);
    assert!(matches!(provider.access().start(provider, LoginSite::Terminal), Continue(Step::SignIn(_))));
    TEST_ENV.set(None);
    HOME.set(None);
}

#[cfg(unix)]
#[test]
fn external_sign_in_checks_status_and_stops_without_leaving_a_command() {
    use std::cell::Cell;
    use std::process::Command;
    use std::sync::atomic::AtomicUsize;

    static CHECKS: AtomicUsize = AtomicUsize::new(0);
    static READY_AFTER_LOGIN: AtomicBool = AtomicBool::new(false);
    static AGY: AtomicBool = AtomicBool::new(false);
    fn check(_: &AtomicBool) -> Vec<Route> {
        let count = CHECKS.fetch_add(1, Ordering::Relaxed);
        let ready = count > 0 && READY_AFTER_LOGIN.load(Ordering::Relaxed);
        if AGY.load(Ordering::Relaxed) {
            routes(if ready { AgyStatus::Ready } else { AgyStatus::SignInRequired }, ClaudeStatus::Missing, Access::Missing)
        } else {
            routes(AgyStatus::Missing, if ready { ClaudeStatus::Ready } else { ClaudeStatus::SignInRequired }, Access::Missing)
        }
    }

    for (agy, script, ready, interrupt) in [
        (false, "exit 0", true, None),
        (true, "exit 0", true, None),
        (false, "exit 0", false, None),
        (false, "exit 9", true, None),
        (true, "exec sleep 30", false, Some("cancel")),
        (false, "exec sleep 30", false, Some("typed")),
        (false, "exec sleep 30", false, Some("stop")),
        (false, "exec sleep 30", false, Some("prestop")),
    ] {
        CHECKS.store(0, Ordering::Relaxed);
        READY_AFTER_LOGIN.store(ready, Ordering::Relaxed);
        AGY.store(agy, Ordering::Relaxed);
        let stop = AtomicBool::new(false);
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("pid");
        let command = |operation: Operation| {
            let Operation::SignIn(tool) = operation else { panic!("unexpected installer") };
            let url = match tool {
                Tool::Agy => "https://accounts.google.com/o/oauth2/auth?state=fake",
                Tool::Claude => "https://claude.ai/oauth/authorize?state=fake",
            };
            let mut cmd = Command::new("sh");
            let body = format!("if read -r x; then exit 6; fi; printf '%s\\n' \"$$\" > \"$1\"; printf '%s\\n' '{url}' >&2; {script}");
            cmd.args(["-c", &body, "fake-claude"]).arg(&marker);
            cmd
        };
        let action = Cell::new(None);
        let shown_routes = Cell::new(false);
        let verified = Cell::new(false);
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut slash = crate::app::trust::StopCommand::default();
        let result = choose(
            false,
            LoginAccess { site: LoginSite::Terminal, allowed: true, stop: Some(&stop), command: Some(&command) },
            check,
            Duration::ZERO,
            |_, list, _, step| {
                action.set(match step {
                    Step::Routes if !shown_routes.get() => Some(if list.chosen == Some(usize::from(!agy)) {
                        shown_routes.set(true);
                        Action::Enter
                    } else {
                        Action::Select(if agy { Row::Antigravity } else { Row::Claude })
                    }),
                    Step::External(_, External::Offer) => {
                        if interrupt == Some("prestop") {
                            stop.store(true, Ordering::Release);
                        }
                        Some(Action::BeginExternal)
                    }
                    Step::External(_, External::Waiting(login)) if login.link.is_some() => match interrupt {
                        Some("cancel") => Some(Action::Back),
                        Some("typed") => None,
                        Some("stop") => {
                            stop.store(true, Ordering::Release);
                            None
                        }
                        _ => None,
                    },
                    Step::Routes | Step::External(_, External::Failed(_)) => {
                        if interrupt.is_none() {
                            assert_eq!(matches!(step, Step::Routes), ready && script == "exit 0");
                            assert_eq!(CHECKS.load(Ordering::Relaxed), 2);
                            verified.set(true);
                        }
                        Some(Action::Exit)
                    }
                    _ => None,
                });
                Ok(())
            },
            |step| {
                assert!(Instant::now() < deadline, "{script} {interrupt:?}");
                if interrupt == Some("typed") && matches!(step, Step::External(_, External::Waiting(login)) if login.link.is_some()) {
                    for c in "/stop".chars() {
                        assert_eq!(setup_key(step, &mut slash, KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE), |_| {}), None);
                    }
                    return Ok(setup_key(step, &mut slash, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), |_| {}));
                }
                thread::sleep(Duration::from_millis(2));
                Ok(action.take())
            },
        );
        if matches!(interrupt, Some("stop" | "prestop")) {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        } else {
            assert!(matches!(result.unwrap(), Start::Exit));
        }
        if interrupt == Some("prestop") {
            assert!(!marker.exists());
        } else {
            let pid = std::fs::read_to_string(marker).unwrap().trim().parse().unwrap();
            assert!(!crate::platform::proc::group_left(pid));
        }
        assert_eq!(verified.get(), interrupt.is_none());
    }
}
