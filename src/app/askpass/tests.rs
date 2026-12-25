use std::sync::mpsc;

use super::*;
use crate::app::Ev;
use crate::app::key::KeyModifiers;
use crate::runtime::askpass;
use crate::tui::TerminalApp;

const PROGRAM: &str = "app::askpass::tests::fake_program";

const HOST: &str =
    "The authenticity of host 'kite.example (192.0.2.7)' can't be established.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ";

/// A program of a `$` command, as sudo or ssh: it asks each question of ASK
/// (`p` a password, `c` with ssh's hint, `h` about a host key) until the
/// answer is "right", and says what it got only as right, yes, wrong or none.
#[test]
#[ignore = "started by the tests below"]
fn fake_program() {
    let Ok(questions) = std::env::var("ASK") else { return };
    let socket = std::env::var_os("COLLAB_ASKPASS_SOCKET").unwrap();
    for question in questions.chars() {
        let (prompt, confirm) = match question {
            'c' => ("Add key kite to agent?", true),
            'h' => (HOST, false),
            _ => ("[fake] password:", false),
        };
        match askpass::request(std::path::Path::new(&socket), prompt, confirm) {
            Ok(answer) if answer == b"right" => return println!("got right"),
            Ok(answer) if answer == b"yes" => println!("got yes"),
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

    fn run(&mut self, times: usize) -> String {
        self.run_asking(&"p".repeat(times))
    }

    fn run_asking(&mut self, questions: &str) -> String {
        let line = format!("ASK={questions} '{}' --exact {PROGRAM} --ignored --nocapture", std::env::current_exe().unwrap().display());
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

    /// The window as the Web and Tern get it.
    fn web(&self) -> String {
        serde_json::to_string(&self.app.askpass_tern(|_| (), true).unwrap().to_json()).unwrap()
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
    for (ix, end) in cases.into_iter().enumerate() {
        for (question, noun) in [("ppp", "password"), ("ccc", "answer"), ("hhh", "answer")] {
            group.app.entries.clear();
            group.run_asking(question);
            group.until_asked(1);
            for c in "typed-pass".chars() {
                group.press(KeyCode::Char(c));
            }
            end(&mut group);
            assert!(!group.app.askpass_shown() && group.app.askpass.input.is_empty());
            group.until_ended();
            let card = group.card();
            assert!(card.contains("stopped") && !card.contains("got wrong") && !card.contains("typed-pass"), "{card}");
            let notice = [format!("You gave no {noun}, so"), String::new(), format!("No {noun} was given in 5 minutes, so")];
            assert!(card.contains(&notice[ix]), "{card}");
        }
    }
}

#[test]
fn ssh_s_yes_or_no_shows_and_only_a_yes_or_a_no_goes() {
    let mut group = Group::new();
    group.run_asking("cp");
    group.until_asked(1);
    for text in ["", "maybe"] {
        group.answer(text);
        assert!(group.app.askpass_shown() && !group.app.askpass_view().unwrap().ready, "{text}");
    }
    let screen = group.screen();
    assert!(screen.contains("Question from your command") && screen.contains(" maybe ") && screen.contains("What you type is visible."), "{screen}");
    assert!(!screen.contains("Send answer") && !screen.to_lowercase().contains("password"), "{screen}");
    assert!(group.web().contains(r#""maybe""#));
    for _ in "maybe".chars() {
        group.press(KeyCode::Backspace);
    }
    // Text of two lines is no answer.
    group.app.handle(Ev::Paste("yes\nno".into()));
    assert!(group.app.askpass.input.is_empty());
    for c in " Yes ".chars() {
        group.press(KeyCode::Char(c));
    }
    assert!(group.screen().contains("└ Enter  Send answer    Esc  Stop the command ─"));
    group.answer("");
    // The yes was no password: the next question does not call one wrong.
    group.until_asked(1);
    let view = group.app.askpass_view().unwrap();
    assert_eq!((view.words.title, view.note), ("Password for your command", None));
    group.answer("right");
    group.until_ended();
    let card = group.card();
    assert!(card.contains("got yes") && card.contains("got right") && !card.contains("maybe"), "{card}");
}

#[test]
fn a_host_key_question_asks_for_an_answer_and_stays_hidden() {
    let mut group = Group::new();
    group.run_asking("phpp");
    group.until_asked(1);
    group.answer("wrong-pass");
    group.until_asked(1);
    let view = group.app.askpass_view().unwrap();
    assert_eq!((view.words.title, view.words.input, view.words.send, view.note), ("Question from your command", "Type yes or no", "Send answer", None));
    for c in "SHA256:typed".chars() {
        group.press(KeyCode::Char(c));
    }
    for shown in [group.screen(), group.web()] {
        assert!(shown.contains("12 characters") && shown.contains("What you type stays hidden.") && !shown.contains("SHA256:typed"), "{shown}");
        assert!(!shown.contains("Send password") && !shown.contains("the password"), "{shown}");
    }
    group.answer("");
    group.until_asked(1);
    assert!(group.app.askpass_view().unwrap().note.is_none(), "the last answer was no password");
    group.answer("wrong-pass");
    group.until_asked(1);
    assert!(group.app.askpass_view().unwrap().note.is_some());
    group.answer("right");
    group.until_ended();
    let card = group.card();
    assert!(card.matches("got wrong").count() == 3 && !card.contains("SHA256:typed"), "{card}");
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

/// Questions of one command that wait together: the note follows the answer
/// just before the question shows, not the one before it came.
#[test]
fn the_note_about_a_wrong_password_follows_the_line() {
    let mut group = Group::new();
    group.app.shells.push(7);
    // Each question of the line with the answer it gets and its note.
    for line in [&[(false, "one", false), (false, "two", true)][..], &[(false, "one", true), (true, "yes", false), (false, "two", false)]] {
        let answers: Vec<_> = line
            .iter()
            .map(|&(confirm, ..)| {
                let (answer, got) = mpsc::channel();
                let question = Question { shell: 7, caller: None, prompt: "[fake]".into(), confirm, answer };
                group.app.askpass_asked(question, "fake".into());
                got
            })
            .collect();
        for (&(_, answer, noted), got) in line.iter().zip(answers) {
            assert_eq!(group.app.askpass_view().unwrap().note.is_some(), noted, "{answer}");
            group.answer(answer);
            assert_eq!(got.try_recv().unwrap(), answer);
        }
    }
}

/// Both screens show the command, who asks, the program's text, the field and
/// its note in this order; a long text gives way to the field.
#[test]
fn the_window_keeps_its_order_and_a_long_text_leaves_the_field() {
    let mut app = TerminalApp::offline(&["ann"]);
    app.shells.push(7);
    app.askpass.answered.push(7);
    let long = (1..=40).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    for prompt in ["Passphrase for the key:", long.as_str(), ""] {
        let question = Question { shell: 7, caller: None, prompt: prompt.into(), confirm: false, answer: mpsc::channel().0 };
        app.askpass.line.push_back(Waiting { question, command: "word ".repeat(200), kind: Kind::Password });
        app.askpass.input = "typed-pass".into();
        for (width, height) in [(100, 30), (80, 24), (60, 14)] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            term.draw(|f| app.draw(f)).unwrap();
            let screen = crate::tui::buffer_text(term.backend().buffer(), false);
            let rows: Vec<_> = screen.lines().collect();
            let at = |text: &str| rows.iter().position(|row| row.contains(text)).unwrap_or_else(|| panic!("{text}: {screen}"));
            // A program can ask with no text.
            let first = prompt.lines().next().unwrap_or("Asked by:");
            let order =
                ["Password for your command", "$ word", "Asked by:", first, "10 characters", "The command asks again.", "stays hidden", "Enter  Send password"];
            assert!(order.map(at).is_sorted(), "{screen}");
            let last = |row: usize| rows[row].trim_end_matches([' ', '│']).ends_with('…');
            assert!(last(at("Asked by:") - 1), "a cut command says so: {screen}");
            assert_eq!(last(at("10 characters") - 1), prompt == long, "a cut text says so: {screen}");
            assert!(!screen.contains("typed-pass"));
        }
        let web = serde_json::to_string(&app.askpass_tern(|_| (), true).unwrap().to_json()).unwrap();
        let order = ["Password for your command", "$ word", "Asked by:", "\"prompt\"", "\"field\"", "Send password", "Stop the command", "stays hidden"];
        assert!(order.map(|text| web.find(text).unwrap_or_else(|| panic!("{text}: {web}"))).is_sorted(), "{web}");
        assert!(web.contains(r#""error":"The command asks again."#) && !web.contains("typed-pass"), "{web}");
        app.askpass.line.clear();
    }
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
