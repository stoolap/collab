use std::sync::mpsc;

use super::*;
use crate::app::Ev;
use crate::app::key::KeyModifiers;
use crate::runtime::askpass;
use crate::tui::TerminalApp;

const PROGRAM: &str = "app::askpass::tests::fake_program";

/// A program of a `$` command, as sudo: it asks up to ASK times until the
/// answer is "right", and says what it got only as right, wrong or none.
#[test]
#[ignore = "started by the tests below"]
fn fake_program() {
    let Some(times) = std::env::var("ASK").ok().and_then(|n| n.parse::<u32>().ok()) else { return };
    let socket = std::env::var_os("COLLAB_ASKPASS_SOCKET").unwrap();
    for _ in 0..times {
        match askpass::request(std::path::Path::new(&socket), "[fake] password:", false) {
            Ok(answer) if answer == b"right" => return println!("got right"),
            Ok(_) => println!("got wrong"),
            Err(e) => return println!("got none: {e}"),
        }
    }
}

struct Group {
    app: TerminalApp,
    events: mpsc::Receiver<Ev>,
}

impl Group {
    /// An app whose socket serves the helper as the running server does.
    fn new() -> Self {
        let mut app = TerminalApp::offline(&["ann"]);
        let (tx, events) = mpsc::channel();
        app.tx = Some(tx);
        let listener = crate::platform::ipc::Listener::bind(&app.paths.sock).unwrap();
        let hub = app.hub.clone();
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                let hub = hub.clone();
                std::thread::spawn(move || {
                    let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                    let mut line = Vec::new();
                    std::io::BufRead::read_until(&mut reader, b'\n', &mut line).unwrap();
                    let _ = hub.askpass.serve(line.strip_prefix(askpass::HELLO).unwrap(), reader, stream, || hub.is_stopping());
                });
            }
        });
        Self { app, events }
    }

    fn run(&mut self, times: u32) -> String {
        let line = format!("ASK={times} '{}' --exact {PROGRAM} --ignored --nocapture", std::env::current_exe().unwrap().display());
        self.app.shell(&line);
        line
    }

    fn step(&mut self) {
        let event = self.events.recv_timeout(Duration::from_secs(20)).expect("an event of the `$` command");
        self.app.handle(event);
    }

    fn until_asked(&mut self, count: usize) {
        while self.app.askpass.line.len() < count {
            self.step();
        }
        self.app.poll_askpass();
    }

    fn until_ended(&mut self) {
        while !self.app.shells.is_empty() {
            self.step();
        }
    }

    fn answer(&mut self, text: &str) {
        for c in text.chars() {
            self.press(KeyCode::Char(c));
        }
        self.app.askpass_age(GUARD);
        self.press(KeyCode::Enter);
    }

    fn press(&mut self, code: KeyCode) {
        self.app.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// The card's whole text, and every entry's: no password is in one.
    fn card(&self) -> String {
        self.app.entries.iter().map(|e| format!("{}\n{}\n", e.text, e.detail)).collect()
    }

    fn screen(&self) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        term.draw(|f| self.app.draw(f)).unwrap();
        term.backend().buffer().content().iter().map(|cell| cell.symbol()).collect()
    }
}

#[test]
fn a_wrong_answer_is_asked_again_and_the_right_one_goes_to_the_program_only() {
    let mut group = Group::new();
    let line = group.run(3);
    group.until_asked(1);
    let view = group.app.askpass_view().unwrap();
    assert_eq!((view.command, view.prompt, view.note), (line.as_str(), "[fake] password:", None));
    assert!(group.screen().contains("Password for your command"));

    group.answer("wrong-pass");
    group.until_asked(1);
    assert!(group.app.askpass_view().unwrap().note.is_some());
    assert!(group.app.askpass.input.is_empty());

    for c in "right".chars() {
        group.press(KeyCode::Char(c));
    }
    let screen = group.screen();
    assert!(screen.contains("5 characters") && !screen.contains("right "), "{screen}");
    group.app.askpass_age(GUARD);
    group.press(KeyCode::Enter);
    group.until_ended();
    let card = group.card();
    assert!(card.contains("got wrong") && card.contains("got right"), "{card}");
    assert!(!card.contains("wrong-pass") && !group.app.askpass_shown());
    // nor does a member read it with the command's result
    let mut result = String::new();
    group.app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'shell'", 64 * 1024, &mut result)).unwrap();
    assert!(result.contains("got wrong") && result.contains("got right") && !result.contains("wrong-pass"), "{result}");
    assert!(group.app.askpass.answered.is_empty() && group.app.input.is_empty());
}

#[test]
fn a_member_s_command_has_no_helper_and_gets_no_question() {
    let mut group = Group::new();
    let line = group.run(1);
    group.until_asked(1);
    // It names the socket itself, while a `$` command runs.
    let socket = group.app.paths.sock.display();
    let command = format!("env | grep -c ASKPASS; COLLAB_ASKPASS_SOCKET='{socket}' {line}");
    let never = std::sync::atomic::AtomicBool::new(false);
    let ran = crate::harness::native::shell::run(&command, std::path::Path::new("/"), None, Duration::from_secs(20), &never, |_| Ok(())).unwrap();
    assert!(ran.output.starts_with("0\n") && ran.output.contains("got none: Collab asks for a password only for a running `$` command"), "{}", ran.output);
    group.answer("right");
    group.until_ended();
    assert_eq!(group.card().matches("got right").count(), 1);
    assert!(group.events.try_recv().is_err());
}

#[test]
fn cancel_stop_and_the_time_limit_end_the_question_and_the_command() {
    let mut group = Group::new();
    let cases: [fn(&mut Group); 3] = [
        |g| g.press(KeyCode::Esc),
        // As the Web and Tern send it while the window has the keys.
        |g| _ = g.app.on_msg(crate::app::tsp::Msg::Send("/stop $".into())),
        |g| {
            g.app.askpass_age(WAIT);
            g.app.poll_askpass();
        },
    ];
    for end in cases {
        group.app.entries.clear();
        group.run(3);
        group.until_asked(1);
        for c in "typed-pass".chars() {
            group.press(KeyCode::Char(c));
        }
        end(&mut group);
        assert!(!group.app.askpass_shown() && group.app.askpass.input.is_empty());
        group.until_ended();
        let card = group.card();
        assert!(card.contains("stopped") && !card.contains("got wrong") && !card.contains("typed-pass"), "{card}");
    }
}

#[test]
fn a_stop_before_the_question_shows_leaves_none() {
    let mut group = Group::new();
    group.run(1);
    group.app.stop_shells();
    group.until_ended();
    assert!(group.app.askpass.line.is_empty());

    // The question is on its way when the stop comes. It arrives before the
    // command's end event, then after it.
    for ended in [false, true] {
        group.run(1);
        let question = loop {
            match group.events.recv_timeout(Duration::from_secs(20)).unwrap() {
                Ev::Askpass(question, command) => break Ev::Askpass(question, command),
                event => group.app.handle(event),
            }
        };
        group.app.stop_shells();
        if ended {
            group.until_ended();
        }
        assert_eq!(group.app.shells.is_empty(), ended);
        group.app.handle(question);
        assert!(group.app.askpass.line.is_empty());
        group.until_ended();
    }
}

#[test]
fn two_commands_ask_in_line() {
    let mut group = Group::new();
    group.run(1);
    group.until_asked(1);
    group.run(1);
    group.until_asked(2);
    assert!(group.app.askpass_view().unwrap().more.is_some());
    let first = group.app.askpass.line[0].question.shell;
    group.answer("right");
    // Enter held from the first answer sends nothing to the second program.
    group.app.poll_askpass();
    group.press(KeyCode::Char('x'));
    group.press(KeyCode::Enter);
    assert_eq!(group.app.askpass.line.len(), 1);
    assert_ne!(group.app.askpass.line[0].question.shell, first);
    group.press(KeyCode::Backspace);
    group.answer("right");
    group.until_ended();
    assert_eq!(group.card().matches("got right").count(), 2);
}

#[test]
fn a_question_waits_behind_a_sign_in_and_takes_a_paste_whole() {
    let mut group = Group::new();
    group.app.open_sign_in(crate::runtime::member::sign_in::Provider::Codex);
    group.run(1);
    group.until_asked(1);
    assert!(!group.app.askpass_shown() && group.app.askpass.shown.is_none());
    group.press(KeyCode::Esc);
    assert!(group.app.askpass_shown());
    group.app.poll_askpass();
    group.app.handle(Ev::Paste("right\n".into()));
    assert_eq!(group.app.askpass.input, "right");
    group.answer("");
    group.until_ended();
    assert!(group.card().contains("got right"));
}

#[test]
fn terminal_personal_shell_stop_targets_the_drawn_command_and_askpass_takes_escape() {
    use crate::app::tsp::Msg;
    use ratatui::layout::Position;

    let mut group = Group::new();
    group.app.shell("sleep 20");
    group.app.shell("sleep 21");
    let older = group.app.shells[0];
    let newest = group.app.shells[1];
    let screen = group.screen();
    assert!(screen.contains("Running") && screen.contains("sleep 21"));
    let click = group.app.layout.hits.borrow().iter().find(|(_, msg)| matches!(msg, Msg::StopPersonalShell(_))).unwrap().0;
    group.app.click(Position::new(click.x + 1, click.y));
    while group.app.shells.contains(&newest) {
        group.step();
    }
    let older_still_runs = group.app.shells == [older];
    let stopped_still_shows = group.screen().contains("Stopped");
    group.app.stop_shells();
    group.until_ended();
    assert!(older_still_runs && stopped_still_shows);

    group.run(1);
    group.until_asked(1);
    let question = group.screen();
    assert!(question.contains("Password for your command"));
    assert!(!group.app.layout.hits.borrow().iter().any(|(_, msg)| matches!(msg, Msg::ClosePersonalShell(_) | Msg::StopPersonalShell(_))));
    group.app.handle(Ev::Key(KeyCode::Esc.into()));
    group.until_ended();
    assert!(group.screen().contains("Stopped"));
}

#[test]
fn a_command_has_no_terminal_and_its_line_and_exit_code_stay() {
    let mut group = Group::new();
    group.app.shell("(exec 3<>/dev/tty) 2>/dev/null && echo terminal || echo none; exit 7");
    group.until_ended();
    let card = group.card();
    assert!(card.contains("Exit code 7\nnone") && !card.contains("collab_skip"), "{card}");
}

#[test]
fn a_name_that_is_not_root_s_sudo_is_said() {
    let named = |name: &str, root| caller(Some(&Caller { name: name.into(), root }));
    assert_eq!(named("sudo", true), "sudo (runs as root)");
    assert!(named("sudo", false).contains("not the system's sudo"));
    assert_eq!(named("ssh", false), "ssh");
    assert_eq!(caller(None), "unknown program");
}
