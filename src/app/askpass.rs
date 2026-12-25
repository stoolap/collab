//! The window that asks the person for a password, or for a yes or a no, that
//! a program of their `$` command needs. Questions wait in line. The answer
//! leaves the window only for the program that asked (`runtime::askpass`).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::App;
use super::key::{KeyCode, KeyEvent};
use super::prompt::typed;
use crate::platform::proc::Caller;
use crate::runtime::askpass::{Kind, Question};

const WAIT: Duration = Duration::from_secs(300);
/// Enter does nothing this long after a question shows: it can be meant for
/// the message the person was writing.
const GUARD: Duration = Duration::from_millis(500);
const MAX_ANSWER: usize = 1000;
const MASK: &str = "••••••••";
const HIDDEN: &str = "What you type stays hidden. It goes only to this program.";
const PASSWORD: Words = Words {
    title: "Password for your command",
    field: "Password",
    input: "Type or paste the password",
    foot: HIDDEN,
    send: "Send password",
    timeout: "No password was given in 5 minutes, so Collab stopped the command.",
    cancelled: "You gave no password, so Collab stopped the command.",
};
const HOST_KEY: Words = Words {
    title: "Question from your command",
    field: "Answer",
    input: "Type yes or no",
    foot: HIDDEN,
    send: "Send answer",
    timeout: "No answer was given in 5 minutes, so Collab stopped the command.",
    cancelled: "You gave no answer, so Collab stopped the command.",
};
const CONFIRM: Words = Words { foot: "What you type is visible. It goes only to this program.", ..HOST_KEY };
const RECORDING: &str = "A `$` command asked for a password. This session records input, so Collab did not ask you. Open a session without TSP recording.";
/// The Tern id of the window's field.
pub(super) const FIELD_ID: &str = "layer.askpass.body.field.input";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Send,
    Cancel,
}

/// What the window and its notices say for one kind of question.
pub(crate) struct Words {
    pub title: &'static str,
    pub field: &'static str,
    pub input: &'static str,
    pub foot: &'static str,
    pub send: &'static str,
    timeout: &'static str,
    cancelled: &'static str,
}

struct Waiting {
    question: Question,
    command: String,
    kind: Kind,
}

impl Waiting {
    fn words(&self) -> &'static Words {
        match self.kind {
            Kind::Confirm => &CONFIRM,
            Kind::HostKey => &HOST_KEY,
            Kind::Password => &PASSWORD,
        }
    }
}

#[derive(Default)]
pub(crate) struct State {
    line: VecDeque<Waiting>,
    /// When the first question showed.
    shown: Option<Instant>,
    input: String,
    /// The commands whose last answer was a password.
    answered: Vec<u32>,
}

/// What both screens show of the first question.
pub(crate) struct View<'a> {
    pub command: &'a str,
    pub caller: String,
    pub prompt: &'a str,
    pub note: Option<&'static str>,
    pub more: Option<String>,
    pub words: &'static Words,
    /// The mask and the count of characters typed. For ssh's yes or no, the
    /// text itself.
    pub typed: Option<(&'a str, Option<String>)>,
    /// What is typed can go to the program.
    pub ready: bool,
}

impl App {
    /// The question has the keys: no other secret window or the exit prompt is open.
    pub(crate) fn askpass_shown(&self) -> bool {
        !self.askpass.line.is_empty() && self.sign_in.is_none() && self.other_endpoints.is_none() && !self.close_screen.confirming
    }

    pub(super) fn askpass_asked(&mut self, question: Question, command: String) {
        if self.tern && crate::platform::run::get().recording {
            return self.error(RECORDING.into());
        }
        // A stopped command stays in `shells` until its end event comes.
        if self.shells.contains(&question.shell) && !self.commands.stopped.contains(&format!("$ {}", question.shell)) {
            let kind = question.kind();
            self.askpass.line.push_back(Waiting { question, command, kind });
        }
    }

    /// Starts the first question's time when it shows, and ends its command
    /// when the time is over.
    pub(crate) fn poll_askpass(&mut self) {
        if !self.askpass_shown() {
            return;
        }
        if self.askpass.shown.get_or_insert_with(Instant::now).elapsed() >= WAIT {
            self.askpass_stop(|words| words.timeout);
        }
    }

    /// The `$` command ended: its questions go.
    pub(super) fn askpass_ended(&mut self, shell: u32) {
        self.hub.askpass.end(shell);
        self.askpass.answered.retain(|&pid| pid != shell);
        if self.askpass.line.front().is_some_and(|first| first.question.shell == shell) {
            self.askpass.next();
        }
        self.askpass.line.retain(|waiting| waiting.question.shell != shell);
    }

    pub(super) fn askpass_action(&mut self, action: Action) {
        match action {
            Action::Send if self.askpass.ready() => {
                let mut answer = std::mem::take(&mut self.askpass.input);
                self.askpass.next();
                if let Some(first) = self.askpass.line.pop_front() {
                    let (shell, kind) = (first.question.shell, first.kind);
                    if kind == Kind::Confirm {
                        answer = answer.trim().to_ascii_lowercase();
                    }
                    self.askpass.answered.retain(|&pid| pid != shell);
                    if kind == Kind::Password {
                        self.askpass.answered.push(shell);
                    }
                    let _ = first.question.answer.send(answer);
                }
            }
            Action::Send => {}
            Action::Cancel => self.askpass_stop(|words| words.cancelled),
        }
    }

    fn askpass_stop(&mut self, why: fn(&Words) -> &'static str) {
        let Some((shell, why)) = self.askpass.line.front().map(|first| (first.question.shell, why(first.words()))) else { return };
        self.info(why.into());
        self.stop_shell_group(&[shell]);
    }

    pub(super) fn askpass_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.askpass_action(Action::Cancel),
            KeyCode::Enter if self.askpass.shown.is_some_and(|shown| shown.elapsed() >= GUARD) => self.askpass_action(Action::Send),
            KeyCode::Backspace => _ = self.askpass.input.pop(),
            KeyCode::Char(c) if typed(key.modifiers) => self.askpass.push(c.encode_utf8(&mut [0; 4])),
            _ => {}
        }
    }

    pub(super) fn askpass_paste(&mut self, text: &str) {
        // A copied line's end is not part of the password.
        let text = text.trim_end_matches(['\r', '\n']);
        // Text that shows is one plain line.
        let shows = self.askpass.line.front().is_some_and(|first| first.kind == Kind::Confirm);
        if !(shows && text.contains(char::is_control)) {
            self.askpass.push(text);
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn askpass_age(&mut self, by: Duration) {
        self.askpass.shown = Instant::now().checked_sub(by);
    }

    /// The first question, while it shows.
    pub(crate) fn askpass_view(&self) -> Option<View<'_>> {
        if !self.askpass_shown() {
            return None;
        }
        let first = self.askpass.line.front()?;
        let more = self.askpass.line.len() - 1;
        let wants = if self.askpass.line.iter().skip(1).all(|w| w.kind == Kind::Password) { "a password" } else { "an answer" };
        let input = self.askpass.input.as_str();
        // The questions before this one are answered by now, also those it
        // waited behind.
        let again = first.kind == Kind::Password && self.askpass.answered.contains(&first.question.shell);
        Some(View {
            command: &first.command,
            caller: caller(first.question.caller.as_ref()),
            prompt: &first.question.prompt,
            note: again.then_some("The command asks again. The last password may have been wrong."),
            more: (more > 0).then(|| format!("{more} more {} for {wants}.", if more == 1 { "program waits" } else { "programs wait" })),
            words: first.words(),
            typed: (!input.is_empty()).then(|| match first.kind {
                Kind::Confirm => (input, None),
                Kind::HostKey | Kind::Password => (MASK, Some(format!("{} characters", input.chars().count()))),
            }),
            ready: self.askpass.ready(),
        })
    }

    pub(super) fn askpass_tern<M: Clone + Send + Sync + 'static>(&self, msg: impl Fn(Action) -> M) -> Option<tern_sdk::Node<M>> {
        use tern_sdk::ui;
        let view = self.askpass_view()?;
        let muted = |text: String| ui::text(ui::span(text).style(ui::Token::Muted));
        let mut field = ui::input().key("input").readonly(true).mono(true).placeholder(view.words.input);
        if let Some((text, count)) = &view.typed {
            field = field.cursor(text.encode_utf16().count()).text(*text);
            if let Some(count) = count {
                field = field.suffix(count.clone());
            }
        }
        let mut body = ui::col()
            .key("body")
            .gap(ui::Gap::Sm)
            .child(ui::text(ui::span(format!("$ {}", view.command)).style(ui::Token::Code)).key("command"))
            .child(ui::text(format!("Asked by: {}", view.caller)).key("caller"))
            .child(muted("The program's text:".into()).key("says"))
            .child(ui::text(view.prompt.to_owned()).key("prompt"));
        if let Some(note) = view.note {
            body = body.child(ui::text(ui::span(note).style(ui::Token::Error)).key("note"));
        }
        body = body
            .child(ui::field(view.words.field).key("field").role("collab.signin.field").child(field))
            .child(muted(view.words.foot.into()).key("hidden"))
            .child(ui::button(view.words.send).key("send").disabled(!view.ready).keys(["enter"]).on_click(msg(Action::Send)));
        if let Some(more) = view.more {
            body = body.child(muted(more).key("more"));
        }
        Some(
            ui::overlay()
                .key("askpass")
                .head(view.words.title)
                .size(ui::OverlaySize::Md)
                .modal(true)
                .on_action("close", msg(Action::Cancel))
                .child(body)
                .end(ui::button("Stop the command").key("cancel").keys(["esc"]).on_click(msg(Action::Cancel)))
                .into(),
        )
    }
}

impl State {
    /// The next question shows with an empty field and its full time.
    fn next(&mut self) {
        self.input = String::new();
        self.shown = None;
    }

    /// ssh takes an empty answer as a yes, so its yes or no goes only when the
    /// person typed one of them.
    fn ready(&self) -> bool {
        self.line.front().is_some_and(|first| match first.kind {
            Kind::Confirm => ["yes", "no"].iter().any(|word| self.input.trim().eq_ignore_ascii_case(word)),
            Kind::HostKey | Kind::Password => !self.input.is_empty(),
        })
    }

    fn push(&mut self, text: &str) {
        if self.input.len() + text.len() <= MAX_ANSWER {
            self.input.push_str(text);
        }
    }
}

/// A name alone proves nothing: a program that calls itself sudo and does
/// not run as root is shown as such.
fn caller(caller: Option<&Caller>) -> String {
    match caller {
        Some(Caller { name, root: true }) => format!("{name} (runs as root)"),
        Some(Caller { name, .. }) if name.starts_with("sudo") => format!("a program named {name} that does not run as root. It is not the system's sudo."),
        Some(Caller { name, .. }) if !name.is_empty() => name.clone(),
        _ => "unknown program".into(),
    }
}

#[cfg(all(test, unix))]
mod tests;
