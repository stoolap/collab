//! Git decides which author or committer fields are missing. Only the
//! probes get temporary values; the person's settings go to Git unchanged.

use super::*;
use crate::app::prompt::Prompt;

const KEYS: [&str; 2] = ["user.name", "user.email"];
const KEY_PATTERNS: [&str; 2] = [r"^user\.name$", r"^user\.email$"];
const LABELS: [&str; 2] = ["Name", "Email"];
const EXAMPLES: [&str; 2] = ["Collab identity probe", "identity-probe@example.invalid"];
const IDENTS: [(&str, [&str; 2]); 2] =
    [("GIT_AUTHOR_IDENT", ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL"]), ("GIT_COMMITTER_IDENT", ["GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"])];

#[derive(Debug, Default)]
struct Need {
    fields: [bool; 2],
    blocked: Option<String>,
    invalid: Option<String>,
}

impl Need {
    fn ready(&self) -> bool {
        !self.fields.into_iter().any(|missing| missing) && self.blocked.is_none()
    }
}

fn output(cmd: &mut Command, stop: &AtomicBool) -> io::Result<(ExitStatus, String)> {
    let (status, _, error) = run_git(cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()), stop)?;
    Ok((status, error))
}

fn check(root: &Path, create: bool, stop: &AtomicBool) -> io::Result<Need> {
    check_stop(stop)?;
    if platform_git::apple_git_shim() && !output(&mut platform_git::tools_probe(), stop)?.0.success() {
        return Ok(Need { blocked: create.then(|| "Git is not available.".into()), ..Need::default() });
    }
    let command = || {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(root);
        cmd
    };
    if !create {
        match output(command().args(["rev-parse", "--git-dir"]), stop) {
            Ok((status, _)) if status.success() => {}
            Ok(_) => return Ok(Need::default()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Need::default()),
            Err(e) => return Err(e),
        }
    }
    let mut need = Need::default();
    for (ident, env) in IDENTS {
        let probe = |fill: [bool; 2]| {
            let mut cmd = command();
            cmd.args(["-c", "user.useConfigOnly=true", "var", ident]);
            for i in 0..2 {
                if fill[i] {
                    cmd.env(env[i], EXAMPLES[i]);
                }
            }
            output(&mut cmd, stop)
        };
        let (status, _) = probe([false; 2])?;
        if status.success() {
            continue;
        }
        if !probe([true; 2])?.0.success() {
            need.blocked = Some(CHECK_SETTINGS.into());
            break;
        }
        // If a temporary email alone cannot make the identity valid, Git
        // also needs the name, and vice versa.
        need.fields[0] |= !probe([false, true])?.0.success();
        need.fields[1] |= !probe([true, false])?.0.success();
    }
    Ok(need)
}

const CHECK_SETTINGS: &str = "Check your Git settings, then try again.";

fn save_lock(root: &Path, stop: &AtomicBool) -> io::Result<std::fs::File> {
    use crate::platform::files::{nonblocking_no_follow, private_mode};
    use std::fs::{OpenOptions, TryLockError};

    check_stop(stop)?;
    let config = match std::env::var_os("GIT_CONFIG_GLOBAL") {
        Some(file) => root.join(file),
        None => crate::platform::paths::account_home().ok_or_else(|| io::Error::other("Git has no home directory."))?.join(".gitconfig"),
    };
    // The lock is specific to the Git profile, not the Collab project or
    // Collab home. Do not remove it: another project may be waiting on it.
    let mut path = config.into_os_string();
    path.push(".collab-identity.lock");
    let file = nonblocking_no_follow(private_mode(OpenOptions::new().read(true).write(true).create(true).truncate(false))).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("The Git identity lock is not a regular file."));
    }
    loop {
        check_stop(stop)?;
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => thread::sleep(TICK),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

fn save(root: &Path, create: bool, values: &[String; 2], stop: &AtomicBool) -> io::Result<Need> {
    let _lock = save_lock(root, stop)?;
    let mut before = check(root, create, stop)?;
    if before.blocked.is_some() || before.ready() {
        return Ok(before);
    }
    for (i, pattern) in KEY_PATTERNS.into_iter().enumerate() {
        if !before.fields[i] {
            continue;
        }
        if !valid(&values[i]) {
            before.invalid = Some("Enter the missing Git identity fields.".into());
            return Ok(before);
        }
        // A global write must not replace an existing default or try to fix
        // a local override. Look for the key, not its value. A full Git config
        // read includes both global files, unlike `config --global --get`.
        let (status, _) = output(Command::new("git").arg("-C").arg(root).args(["config", "--name-only", "--get-regexp", pattern]), stop)?;
        if status.success() {
            before.blocked = Some("An existing Git setting overrides the missing identity field. Check your Git settings, then check again.".into());
            return Ok(before);
        }
        if status.code() != Some(1) {
            return Err(io::Error::other(CHECK_SETTINGS));
        }
    }
    // Check the proposed defaults, not replacements for the author and
    // committer environment variables. No Git config has changed yet.
    let settings = (0..2).filter(|&i| before.fields[i]).map(|i| format!("{}={}", KEYS[i], values[i].trim())).collect::<Vec<_>>();
    for (ident, _) in IDENTS {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(root).args(["-c", "user.useConfigOnly=true"]);
        for setting in &settings {
            cmd.arg("-c").arg(setting);
        }
        let (status, _) = output(cmd.args(["var", ident]), stop)?;
        if !status.success() {
            before.invalid = Some("Check the name and email, then try again.".into());
            return Ok(before);
        }
    }
    for (i, key) in KEYS.into_iter().enumerate().filter(|(i, _)| before.fields[*i]) {
        let (status, _) = output(Command::new("git").arg("-C").arg(root).args(["config", "--global", "--", key, values[i].trim()]), stop)?;
        if !status.success() {
            return Err(io::Error::other(CHECK_SETTINGS));
        }
    }
    let mut after = check(root, create, stop)?;
    if after.blocked.is_none() && after.fields.iter().zip(values).any(|(missing, value)| *missing && valid(value)) {
        after.blocked = Some("An existing Git setting or environment variable prevents a usable identity. Check those settings, then check again.".into());
    }
    Ok(after)
}

fn valid(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub(crate) const TITLE: &str = "Set your Git identity";
pub(crate) const SCOPE: &str = "Git uses these defaults for all your repositories.";
pub(crate) const WAIT: &str = "Checking your Git identity…";
const FIELD_IDS: [&str; 2] = ["main.setup.step.field0.input", "main.setup.step.field1.input"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    Save,
    Check,
    Exit,
    Field(usize, Option<(usize, usize, String, usize)>),
    Key(KeyEvent),
    Paste(String),
    Redraw,
}

#[derive(Default)]
pub(crate) struct Form {
    need: Need,
    edit: [Prompt; 2],
    at: usize,
    busy: bool,
    show_field_errors: bool,
}

impl Form {
    pub(crate) fn fields(&self) -> impl Iterator<Item = (usize, &'static str, &Prompt)> {
        LABELS.into_iter().enumerate().filter(|(i, _)| self.need.fields[*i] && self.need.blocked.is_none()).map(|(i, label)| (i, label, &self.edit[i]))
    }

    pub(crate) fn selected(&self) -> usize {
        self.at
    }

    pub(crate) fn busy(&self) -> bool {
        self.busy
    }

    pub(crate) fn note(&self) -> Option<&str> {
        self.need.invalid.as_deref().or(self.need.blocked.as_deref())
    }

    pub(crate) fn notice(&self) -> Option<(&'static str, &str)> {
        self.note().map(|next| ("Git could not use your identity", next))
    }

    /// Why a start with nobody to ask ends here.
    pub(crate) fn unanswered(&self) -> String {
        match self.note() {
            Some(problem) => format!("Git cannot use your identity: {problem}"),
            None => "Git has no name or email for your commits. Set user.name and user.email with `git config --global`, or start Collab in a terminal.".into(),
        }
    }

    pub(crate) fn field_error(&self, i: usize) -> Option<&'static str> {
        (self.show_field_errors && !valid(self.edit[i].text())).then_some(if i == 0 { "Enter your name." } else { "Enter your email." })
    }

    pub(crate) fn can_save(&self) -> bool {
        !self.busy && self.need.blocked.is_none() && self.need.fields.iter().zip(&self.edit).all(|(missing, field)| !missing || valid(field.text()))
    }

    pub(crate) fn check_only(&self) -> bool {
        self.need.blocked.is_some()
    }

    fn accepts_stop_keys(&self) -> bool {
        self.busy || self.check_only() || self.edit[self.at].is_empty()
    }

    fn edit(&mut self, change: impl FnOnce(&mut Prompt)) {
        if !self.need.fields[self.at] || self.check_only() {
            return;
        }
        let field = &mut self.edit[self.at];
        let mut next = field.clone();
        change(&mut next);
        if next.text().len() <= 256 && !next.text().chars().any(char::is_control) {
            *field = next;
        }
    }
}

/// `choose` with nobody to ask: Git can still answer that nothing is missing.
pub(in crate::app) fn check_alone(root: &Path, create: bool, stop: &AtomicBool) -> io::Result<bool> {
    let draw = |form: &Form| if form.busy { Ok(()) } else { Err(io::Error::other(form.unanswered())) };
    choose(root, create, stop, draw, || {
        thread::sleep(TICK);
        Ok(None)
    })
}

pub(crate) fn choose(
    root: &Path,
    create: bool,
    stop: &AtomicBool,
    mut draw: impl FnMut(&Form) -> io::Result<()>,
    mut input: impl FnMut() -> io::Result<Option<Action>>,
) -> io::Result<bool> {
    check_stop(stop)?;
    let start = |values: Option<[String; 2]>| {
        let root = root.to_owned();
        Work::start(move |stop| match values {
            Some(values) => save(&root, create, &values, stop),
            None => check(&root, create, stop),
        })
    };
    let mut work = Some(start(None)?);
    let mut form = Form { busy: true, ..Form::default() };
    let mut command = StopCommand::default();
    let mut dirty = true;
    // On the usual path Git responds before there is anything to ask.
    let show_at = std::time::Instant::now() + Duration::from_millis(250);
    loop {
        check_stop(stop)?;
        if let Some(running) = work.as_ref() {
            let result = match running.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return Err(io::Error::other("The Git identity check stopped.")),
            };
            if let Some(result) = result {
                work = None;
                form.busy = false;
                match result {
                    Ok(need) if need.ready() => return Ok(true),
                    Ok(need) => {
                        form.at = need.fields.iter().position(|field| *field).unwrap_or(0);
                        form.need = need;
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
                    Err(e) => form.need.blocked = Some(e.to_string()),
                }
                dirty = true;
            }
        }
        if dirty && (!form.busy || std::time::Instant::now() >= show_at) {
            draw(&form)?;
            dirty = false;
        }
        let Some(action) = input()? else { continue };
        let action = match action {
            Action::Key(key) if key.code == KeyCode::Esc || key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) => Action::Exit,
            Action::Key(key) => match form.accepts_stop_keys().then(|| command.feed(key)).flatten() {
                Some(true) => Action::Exit,
                Some(false) => continue,
                None if key.code == KeyCode::Enter && form.check_only() => Action::Check,
                None if key.code == KeyCode::Enter => Action::Save,
                None => Action::Key(key),
            },
            Action::Paste(text) if text.trim() == "/stop" => Action::Exit,
            Action::Save if form.edit[form.at].text() == "/stop" => Action::Exit,
            action => action,
        };
        if action == Action::Exit {
            return Ok(false);
        }
        dirty = true;
        if form.busy {
            continue;
        }
        match action {
            Action::Check => work = Some(start(None)?),
            Action::Save if form.can_save() => work = Some(start(Some(std::array::from_fn(|i| form.edit[i].text().to_owned())))?),
            Action::Save if !form.check_only() => form.show_field_errors = true,
            Action::Field(i, None) if form.need.fields.get(i) == Some(&true) => form.at = i,
            Action::Field(i, Some((from, to, text, cursor))) if i == form.at => form.edit(|field| field.edit(from, to, &text, cursor)),
            Action::Key(key) if matches!(key.code, KeyCode::Tab | KeyCode::BackTab) && form.need.fields == [true; 2] => form.at ^= 1,
            Action::Key(key) => form.edit(|field| {
                field.edit_key(key);
            }),
            Action::Paste(text) => form.edit(|field| {
                field.clear_selected();
                field.insert_str(&text);
            }),
            _ => {}
        }
        if work.is_some() {
            form.busy = true;
            form.show_field_errors = false;
        }
    }
}

fn view(form: &Form, head: &Head) -> ui::View<Msg> {
    let mut content = Vec::new();
    if form.busy {
        content.push(ui::text(WAIT).key("wait").into());
    } else {
        for (i, label, field) in form.fields() {
            let mut input = ui::input()
                .key("input")
                .variant(ui::InputVariant::Field)
                .text(field.text())
                .on_focus(Msg::GitIdentity(Action::Field(i, None)))
                .on_edit(move |e| Msg::GitIdentity(Action::Field(i, Some((e.from, e.to, e.text.clone(), e.cursor)))));
            if i == form.at {
                input = input.cursor(field.text()[..field.cursor()].encode_utf16().count());
                if field.all() {
                    input = input.anchor(0usize);
                }
            }
            let mut field = ui::field(label).key(format!("field{i}")).child(input);
            if let Some(error) = form.field_error(i) {
                field = field.error(error);
            }
            content.push(field.into());
        }
    }
    let main = (!form.busy).then(|| {
        let (label, action) = if form.check_only() { ("Check again", Action::Check) } else { ("Save", Action::Save) };
        keyed(label, CREATE_KEY).key("confirm").on_click(Msg::GitIdentity(action))
    });
    StartScreen::dialog(
        Some(head),
        StartDialog {
            title: TITLE,
            context: (!form.busy).then(|| ui::text(SCOPE).key("scope").into()),
            notice: (!form.busy).then(|| form.notice()).flatten().map(|(title, next)| StartNotice { title, next, detail: None }),
            content,
            main,
            danger: false,
            secondary: Vec::new(),
            exit: keyed("Exit", ESC).key("exit").on_click(Msg::GitIdentity(Action::Exit)),
            foot: None,
            wide: false,
        },
    )
}

pub(in crate::app) fn show(paths: &Paths, create: bool, screen: StartScreen<'_>, pending: Option<&dyn Fn() -> io::Result<()>>) -> io::Result<bool> {
    let never = AtomicBool::new(false);
    let stop = screen.stop().unwrap_or(&never);
    let screen = std::cell::RefCell::new(screen);
    let mut pending = pending;
    let opened = std::cell::Cell::new(false);
    let result = choose(
        &paths.root,
        create,
        stop,
        |form| {
            if let Some(notify) = pending.take() {
                notify()?;
            }
            opened.set(true);
            let focus = (!form.busy && form.fields().next().is_some()).then_some(FIELD_IDS[form.at]);
            screen.borrow_mut().render(|head| view(form, head), focus)
        },
        || {
            // Do not claim the page's connection unless there is a screen
            // to show. The running group can use its first handshake.
            if !opened.get() && !screen.borrow().in_tern() {
                thread::sleep(TICK);
                return Ok(None);
            }
            Ok(match screen.borrow_mut().next()? {
                StartInput::Input(input) => match *input {
                    Input::Msg(Msg::GitIdentity(action), _) => Some(action),
                    Input::Msg(Msg::StopAll, _) => Some(Action::Exit),
                    Input::Msg(Msg::Send(text), _) if text.trim() == "/stop" => Some(Action::Exit),
                    Input::Key(key) if key.name == "paste" => key.text.map(Action::Paste),
                    Input::Key(key) => crate::app::tsp::key_event(&key).map(Action::Key),
                    _ => None,
                },
                StartInput::Idle => None,
                StartInput::Redraw => Some(Action::Redraw),
                StartInput::Closed => Some(Action::Exit),
            })
        },
    );
    let closed = screen.into_inner().close();
    result.and_then(|go| closed.map(|()| go))
}

#[cfg(test)]
pub(in crate::app) fn record(session: &mut tern_sdk::Session<Msg>, error: bool) -> ratatui::buffer::Buffer {
    let mut screen = StartScreen::tern(session, "collab");
    let mut form = Form { need: Need { fields: [true; 2], ..Need::default() }, show_field_errors: error, at: usize::from(error), ..Form::default() };
    if error {
        form.edit[0].set("Ada Example".into());
    }
    screen.render(|head| view(&form, head), Some(FIELD_IDS[form.at])).unwrap();
    screen.close().unwrap();
    crate::tui::setup_terminal::capture_start(|f| {
        use crate::tui::{nocommit_terminal::identity_lines, setup_terminal::start_frame};
        f.render_widget(start_frame(identity_lines(&form)), f.area());
    })
}

#[cfg(test)]
mod tests;
