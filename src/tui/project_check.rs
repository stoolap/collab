//! The person's check setup card, shared by terminal and Tern.

use super::*;
use crate::runtime::server::project_check::{self as service, CheckFile};
use crate::store::{CheckOffer, Session};

const NO_CHECK: &str = "No project check ran for this delivery.";
const BODY: &str = "Collab can run a command, such as your tests, on each delivery before its review.";
const TIMING: &str = "It starts with the next delivery. Saving does not run it now.";
const EMPTY: &str = "No command suggested. Enter the command you want collab to run.";
const NPM: &str = "This command installs dependencies and can run project scripts.";
const DECLINED: &str = "Collab will not ask again in this project. Type /check to set one up later.";

#[derive(Default)]
pub(super) struct State {
    offer: Option<CheckOffer>,
    draft: Prompt,
    proposed: Option<&'static str>,
    error: Option<String>,
    work: Option<Arc<AtomicBool>>,
    next_probe: Option<Instant>,
    id: u64,
    editor_id: u64,
    visible: bool,
    terminal_open: bool,
    editing: bool,
    answering: bool,
    automatic_done: bool,
    refresh_again: bool,
    scroll: u16,
    /// The screen (true: the browser) whose /check is loading the card:
    /// the command gets that screen's keys when the card opens on it.
    focus_on_open: Option<bool>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(work) = &self.work {
            work.store(true, Ordering::Release);
        }
    }
}

pub(super) enum Reply {
    Load(Arc<AtomicBool>, bool, Result<Option<Loaded>, String>),
    Answer(Arc<AtomicBool>, bool, Result<(), String>),
    Probe(u64, io::Result<CheckFile>),
}

pub(super) struct Loaded {
    offer: Option<CheckOffer>,
    file: CheckFile,
    suggestion: Option<&'static str>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Action {
    Close,
    Edit,
    CancelEdit,
    Change(usize, usize, String, usize),
    Save(String),
    Decline,
}

impl App {
    pub(super) fn load_project_check(&mut self, manual: bool) {
        let check = &mut self.project_check;
        if !manual && check.automatic_done {
            return;
        }
        if !manual && check.work.is_some() {
            check.refresh_again = true;
            return;
        }
        let Some(tx) = self.tx.clone() else { return };
        if let Some(work) = check.work.take() {
            work.store(true, Ordering::Release);
        }
        if manual && self.tern {
            check.focus_on_open = Some(self.surface.browser);
        }
        let work = Arc::new(AtomicBool::new(false));
        check.work = Some(work.clone());
        check.answering = false;
        let hub = self.hub.clone();
        let paths = self.paths.clone();
        std::thread::spawn(crate::platform::log::inherit(move || {
            let _work = hub.admit();
            let limit = Instant::now() + Duration::from_secs(5);
            let stop = || hub.is_stopping() || work.load(Ordering::Acquire) || Instant::now() >= limit;
            let load = || {
                let offer = hub.read_until(stop, Session::check_offer).ok_or("Stopped while reading project check setup")?.map_err(|e| e.to_string())?;
                if !manual && !matches!(offer, Some(CheckOffer::Pending(_))) {
                    return Ok(None);
                }
                let file = service::inspect(&paths.data).map_err(|e| e.to_string())?;
                if matches!(file, CheckFile::Configured(_)) && matches!(offer, Some(CheckOffer::Pending(_))) {
                    service::settle_configured(&hub, &paths.data, stop);
                }
                let sha = match &offer {
                    Some(CheckOffer::Pending(sha)) => Some(sha.as_str()),
                    Some(CheckOffer::Declined(sha)) => sha.as_deref(),
                    _ => None,
                };
                let suggestion = if matches!(file, CheckFile::Configured(_)) { None } else { sha.and_then(|sha| service::suggestion(&paths.root, sha, stop)) };
                Ok(Some(Loaded { offer, file, suggestion }))
            };
            let got = load();
            let _ = tx.send(Ev::ProjectCheck(Reply::Load(work, manual, got)));
        }));
    }

    pub(super) fn poll_project_check(&mut self) {
        let check = &mut self.project_check;
        if !check.visible || check.work.is_some() || check.next_probe.is_none_or(|at| Instant::now() < at) {
            return;
        }
        let Some(tx) = self.tx.clone() else { return };
        check.next_probe = None;
        let data = self.paths.data.clone();
        let hub = self.hub.clone();
        let id = check.id;
        std::thread::spawn(crate::platform::log::inherit(move || {
            let file = service::inspect(&data);
            if matches!(file, Ok(CheckFile::Configured(_))) {
                service::settle_configured(&hub, &data, || false);
            }
            let _ = tx.send(Ev::ProjectCheck(Reply::Probe(id, file)));
        }));
    }

    pub(super) fn project_check_reply(&mut self, reply: Reply) -> bool {
        let check = &mut self.project_check;
        let same = |work: &Arc<AtomicBool>| check.work.as_ref().is_some_and(|open| Arc::ptr_eq(open, work));
        let path = self.paths.data.join("check");
        match reply {
            Reply::Load(work, manual, got) if same(&work) => {
                check.work = None;
                let asked = check.focus_on_open.take();
                match got {
                    Ok(Some(Loaded { file: CheckFile::Configured(command), .. })) => {
                        check.automatic_done = true;
                        self.close_project_check();
                        if manual {
                            self.command_reply(format!("Project check: {}\n{command}", path.display()));
                        }
                    }
                    Ok(Some(Loaded { offer, suggestion, .. })) => {
                        let was_open = check.visible;
                        let changed = check.offer != offer;
                        if !was_open || changed {
                            check.id += 1;
                            check.proposed = suggestion;
                            if !was_open || !check.editing {
                                check.draft.set(suggestion.unwrap_or_default().into());
                                check.editing = suggestion.is_none();
                                check.scroll = 0;
                            }
                            if !was_open {
                                check.editor_id = check.id;
                                check.error = None;
                            }
                        }
                        check.automatic_done = offer.is_some();
                        check.visible = true;
                        check.focus_on_open = asked.filter(|_| check.editing);
                        check.terminal_open |= manual && !self.tern;
                        if check.terminal_open {
                            self.panel = None;
                            self.detail = None;
                        }
                        check.offer = offer;
                        check.next_probe = Some(Instant::now() + Duration::from_secs(1));
                        if !check.automatic_done && std::mem::take(&mut check.refresh_again) {
                            self.load_project_check(false);
                        }
                    }
                    Err(why) if manual => self.error(format!("Could not read project check at {}: {why}", path.display())),
                    _ => {
                        if std::mem::take(&mut check.refresh_again) {
                            self.load_project_check(false);
                        }
                        return false;
                    }
                }
            }
            Reply::Answer(work, saved, result) if same(&work) => {
                check.work = None;
                check.answering = false;
                match result {
                    Ok(()) => {
                        self.close_project_check();
                        if saved {
                            self.info(format!("Project check saved.\nEdit this file to change the command:\n{}\nIt will run on the next delivery. A failed check sends the task back to its owner.", path.display()));
                        } else {
                            self.info(DECLINED.into());
                        }
                    }
                    Err(why) => {
                        let refresh = std::mem::take(&mut check.refresh_again) || why == service::OFFER_CHANGED;
                        check.error = Some(if why.starts_with("A project check is already configured") {
                            why
                        } else if saved {
                            format!("Could not save the project check: {why}. Your command is still here.")
                        } else {
                            format!("Could not dismiss project check setup: {why}.")
                        });
                        if refresh {
                            self.load_project_check(false);
                        }
                    }
                }
            }
            Reply::Probe(id, file) if check.id == id && check.visible => {
                check.next_probe = Some(Instant::now() + Duration::from_secs(1));
                if check.work.is_some() {
                    return false;
                }
                if matches!(file, Ok(CheckFile::Configured(_))) {
                    self.close_project_check();
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    fn close_project_check(&mut self) {
        let check = &mut self.project_check;
        if let Some(work) = check.work.take() {
            work.store(true, Ordering::Release);
        }
        check.id += 1;
        check.answering = false;
        check.focus_on_open = None;
        check.visible = false;
        check.terminal_open = false;
        check.automatic_done = true;
    }

    pub(in crate::tui) fn project_check_action(&mut self, id: u64, action: Action) {
        let check = &self.project_check;
        let expected = if matches!(action, Action::Change(..)) { check.editor_id } else { check.id };
        if id != expected || !check.visible || self.secret_window() {
            return;
        }
        let check = &mut self.project_check;
        if let Action::Change(from, to, text, cursor) = action {
            if check.editing && !check.answering {
                check.draft.edit(from, to, &text, cursor);
            }
            return;
        }
        if matches!(action, Action::Close) {
            return self.close_project_check();
        }
        if check.work.is_some() {
            return;
        }
        let answer = match action {
            Action::Close => return,
            Action::Edit => return check.editing = true,
            Action::CancelEdit => {
                check.draft.set(check.proposed.unwrap_or_default().into());
                check.error = None;
                return check.editing = check.proposed.is_none();
            }
            Action::Change(..) => return,
            Action::Save(command) if check.draft.text() == command => Some(command),
            Action::Save(_) => return,
            Action::Decline => None,
        };
        let Some(tx) = self.tx.clone() else { return };
        let work = Arc::new(AtomicBool::new(false));
        let offer = check.offer.clone();
        check.work = Some(work.clone());
        check.answering = true;
        check.error = None;
        let data = self.paths.data.clone();
        let hub = self.hub.clone();
        std::thread::spawn(crate::platform::log::inherit(move || {
            let _work = hub.admit();
            let result = service::answer(&hub, &data, offer.as_ref(), answer.as_deref(), || work.load(Ordering::Acquire));
            let _ = tx.send(Ev::ProjectCheck(Reply::Answer(work, answer.is_some(), result)));
        }));
    }

    fn check_intro(&self) -> String {
        if matches!(self.project_check.offer, Some(CheckOffer::Pending(_))) { format!("{NO_CHECK} {BODY}") } else { BODY.into() }
    }

    pub(super) fn check_hint(&self) -> Option<&'static str> {
        (self.project_check.visible && !self.project_check.terminal_open && !self.tern)
            .then_some("No project check ran for this delivery. Type /check to set one up.")
    }

    pub(super) fn check_terminal_open(&self) -> bool {
        self.project_check.terminal_open
            && !self.secret_window()
            && self.terminal_question().is_none()
            && self.asks.is_empty()
            && !self.tape
            && self.panel.is_none()
            && self.detail.is_none()
    }

    pub(super) fn check_key(&mut self, k: KeyEvent) -> bool {
        if !self.check_terminal_open() {
            return false;
        }
        let check = &mut self.project_check;
        let id = check.id;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let action = match k.code {
            KeyCode::Esc => Some(Action::Close),
            KeyCode::Char('s') if (check.editing && ctrl) || (!check.editing && !ctrl) => Some(Action::Save(check.draft.text().to_owned())),
            KeyCode::Char('n') if !check.editing && !ctrl => Some(Action::Decline),
            KeyCode::Char('e') if !check.editing && !ctrl => Some(Action::Edit),
            KeyCode::Char('n') if check.editing && ctrl => Some(Action::Decline),
            KeyCode::Char('e') if check.editing && ctrl && check.proposed.is_some() => Some(Action::CancelEdit),
            _ => None,
        };
        if let Some(action) = action {
            self.project_check_action(id, action);
        } else if !check.answering && check.editing {
            check.draft.edit_key(k);
        } else {
            match k.code {
                KeyCode::Up => check.scroll = check.scroll.saturating_sub(1),
                KeyCode::Down => check.scroll = check.scroll.saturating_add(1),
                _ => {}
            }
        }
        true
    }

    /// The card's command field is drawn on Tern or the web.
    pub(super) fn check_field_shown(&self) -> bool {
        self.project_check.visible && self.project_check.editing && !self.secret_window()
    }

    /// The command field has this screen's keys.
    pub(super) fn check_has_keys(&self) -> bool {
        self.surface.check_keys && self.check_field_shown()
    }

    /// The field to give this screen's keys to as the card changes: the
    /// command once this screen's /check opened the card on it, the main
    /// editor once the command had them and is gone. Else `caret`.
    pub(super) fn check_caret(&mut self, caret: Option<&'static str>) -> Option<&'static str> {
        let shown = self.check_field_shown();
        if shown && self.project_check.focus_on_open == Some(self.surface.browser) {
            self.project_check.focus_on_open = None;
            return Some(tsp::CHECK_FIELD);
        }
        if !shown && self.surface.check_keys {
            return caret.or(Some(self.editor_focus()));
        }
        caret
    }

    /// A key Tern or the web sends while the command field has the keys.
    /// It edits the command. Esc closes the card only and returns true.
    /// Enter saves nothing.
    pub(super) fn check_field_key(&mut self, k: KeyEvent) -> bool {
        let check = &mut self.project_check;
        if k.code == KeyCode::Esc {
            let id = check.id;
            self.project_check_action(id, Action::Close);
            return true;
        }
        if !check.answering && !check.draft.edit_key(k) {
            match k.code {
                KeyCode::Up => _ = check.draft.up(),
                KeyCode::Down => _ = check.draft.down(),
                _ => {}
            }
        }
        false
    }

    pub(super) fn check_paste(&mut self, text: &str) {
        let check = &mut self.project_check;
        if check.editing && !check.answering {
            check.draft.clear_selected();
            check.draft.insert_str(text);
        }
    }

    pub(super) fn draw_project_check(&self, f: &mut ratatui::Frame, area: ratatui::layout::Rect) {
        use ratatui::{
            layout::Rect,
            style::{Color, Style},
            text::Line,
            widgets::{Block, Borders, Clear, Paragraph, Wrap},
        };
        let check = &self.project_check;
        if area.width < 4 || area.height < 4 {
            return;
        }
        let width = area.width - 2;
        let (rows, (x, y)) = check.draft.layout(usize::from(width));
        let intro = self.check_intro();
        let mut head = vec![Line::raw(intro), Line::raw(TIMING)];
        if check.proposed.is_none() {
            head.push(Line::raw(EMPTY));
        }
        if check.draft.text() == "npm ci && npm test" {
            head.push(Line::raw(NPM));
        }
        if let Some(error) = &check.error {
            head.push(Line::styled(error, Style::default().fg(Color::Red)));
        }
        let head = Paragraph::new(head).wrap(Wrap { trim: false });
        let head_height = head.line_count(width).min(usize::from(area.height.saturating_sub(4))) as u16;
        let actions = if check.work.is_some() {
            "Saving… · Esc closes"
        } else if check.editing && check.proposed.is_some() {
            "Ctrl+S save · Ctrl+E cancel edit · Ctrl+N don't ask · Esc closes"
        } else if check.editing {
            "Ctrl+S save · Ctrl+N don't ask · Esc closes"
        } else {
            "s Save check · e Edit · n Don't ask again · Esc closes"
        };
        let foot = Paragraph::new(actions).wrap(Wrap { trim: false });
        let foot_height = foot.line_count(width).min(usize::from(area.height.saturating_sub(head_height + 3))) as u16;
        let command_height = rows.len().min(usize::from(area.height.saturating_sub(head_height + foot_height + 2))) as u16;
        let height = head_height + command_height + foot_height + 2;
        let area = Rect { y: area.bottom() - height, height, ..area };
        f.render_widget(Clear, area);
        f.render_widget(Block::default().borders(Borders::ALL).title(" Project check "), area);
        let inner = Rect { x: area.x + 1, y: area.y + 1, width, height: head_height };
        f.render_widget(head, inner);
        let body = Rect { y: inner.bottom(), height: command_height, ..inner };
        let end = rows.len().saturating_sub(usize::from(command_height));
        let scroll = if check.editing { y.saturating_sub(usize::from(command_height).saturating_sub(1)) } else { usize::from(check.scroll) }.min(end);
        let rows: Vec<_> = rows
            .into_iter()
            .skip(scroll)
            .take(usize::from(command_height))
            .map(|s| Line::raw(s.chars().filter(|c| !c.is_control()).collect::<String>()))
            .collect();
        f.render_widget(Paragraph::new(rows).style(Style::default().fg(Color::Cyan)), body);
        f.render_widget(foot, Rect { y: body.bottom(), height: foot_height, ..inner });
        if check.editing && command_height > 0 {
            f.set_cursor_position((
                body.x + x.min(usize::from(width - 1)) as u16,
                body.y + y.saturating_sub(scroll).min(usize::from(command_height - 1)) as u16,
            ));
        }
    }

    pub(super) fn project_check_card(&self) -> Option<tern_sdk::Node<tsp::Msg>> {
        use tern_sdk::ui;
        let check = &self.project_check;
        if !check.visible || self.secret_window() {
            return None;
        }
        let act = |action| tsp::Msg::ProjectCheck(check.id, action);
        let busy = check.work.is_some();
        let title = ui::row()
            .key("head")
            .prop("justify", "between")
            .prop("align", "center")
            .child(ui::text("Project check").key("tag").role("collab.choice.tag"))
            .child(
                ui::button("")
                    .key("close")
                    .icon("x")
                    .size(ui::ButtonSize::Sm)
                    .variant(ui::ButtonVariant::Quiet)
                    .title("Close")
                    .prop("aria", "Close")
                    .on_click(act(Action::Close)),
            );
        let mut body = ui::col()
            .key("body")
            .role("collab.choice.body")
            .gap(ui::Gap::Sm)
            .child(ui::text(self.check_intro()).key("intro"))
            .child(ui::text(TIMING).key("timing"));
        if check.proposed.is_none() {
            body = body.child(ui::text(EMPTY).key("why"));
        }
        let command = check.draft.text();
        if check.editing {
            let id = check.editor_id;
            let mut editor = ui::editor()
                .key("command")
                .text(command.to_owned())
                .placeholder("Check command")
                .prop("aria", "Check command")
                .cursor(command[..check.draft.cursor()].encode_utf16().count())
                .variant(ui::InputVariant::Field)
                .max_lines(4u32)
                .sendable(false)
                .readonly(check.answering)
                .on_focus(tsp::Msg::FocusField(tsp::CHECK_FIELD))
                .on_edit(move |e| tsp::Msg::ProjectCheck(id, Action::Change(e.from, e.to, e.text.clone(), e.cursor)));
            // Cmd+A's selection shows, as in the main box
            if check.draft.all() && !command.is_empty() {
                editor = editor.anchor(0usize);
            }
            body = body.child(editor);
        } else {
            body = body.child(ui::code(command).lang("bash").wrap(true).key("command"));
        }
        if command == "npm ci && npm test" {
            body = body.child(ui::text(NPM).key("npm"));
        }
        if let Some(error) = &check.error {
            body = body.child(ui::text(vec![ui::span(error.clone()).style(ui::Token::Error)]).key("error"));
        }
        let mut foot = tsp::choice_footer()
            .child(ui::button("Don't ask again").key("decline").variant(ui::ButtonVariant::Quiet).disabled(busy).on_click(act(Action::Decline)));
        if check.proposed.is_some() {
            let (name, action) = if check.editing { ("Cancel edit", Action::CancelEdit) } else { ("Edit", Action::Edit) };
            foot = foot.child(ui::button(name).key("edit").disabled(busy).on_click(act(action)));
        }
        foot = foot.child(
            ui::button("Save check")
                .key("save")
                .variant(ui::ButtonVariant::Primary)
                .disabled(command.trim().is_empty() || busy)
                .on_click(act(Action::Save(command.to_owned()))),
        );
        Some(ui::col().key("project-check").role("collab.choice").child(ui::col().key("header").child(title)).child(body).child(foot).into())
    }
}

#[cfg(test)]
impl App {
    /// The card open on an empty command, as a first delivery opens it.
    pub(in crate::tui) fn show_project_check(&mut self, command: &str) {
        let check = &mut self.project_check;
        check.id += 1;
        check.editor_id = check.id;
        check.visible = true;
        check.editing = true;
        check.draft.set(command.into());
    }

    /// The command while the card is open.
    pub(in crate::tui) fn project_check_draft(&self) -> Option<&str> {
        self.project_check.visible.then(|| self.project_check.draft.text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(tern: bool, data: &Path) -> (App, Receiver<Ev>) {
        let mut app = App::offline(&["ann"]);
        app.paths.data = data.into();
        app.tern = tern;
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        (app, rx)
    }

    fn answer_event(app: &mut App, rx: &Receiver<Ev>) {
        app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn tern_project_check_keeps_header_and_actions_outside_scrollable_body() {
        let mut app = App::offline(&["ann"]);
        app.tern = true;
        app.project_check.visible = true;
        let card = |app: &App| app.project_check_card().unwrap().to_json();
        let check = &mut app.project_check;
        check.editing = true;
        let empty = card(&app);
        assert_eq!(empty["c"][0]["k"], "col");
        assert_eq!(empty["c"][0]["c"][0]["k"], "row");
        assert_eq!(empty["c"][1]["p"]["role"], "collab.choice.body");
        assert_eq!(empty["c"][1]["c"][2]["p"]["text"], EMPTY);
        assert_eq!(empty["c"][1]["c"][3]["k"], "editor");
        assert_eq!(empty["c"][2]["k"], "row");
        assert_eq!(empty["c"][2]["c"][1]["p"]["disabled"], true);

        let check = &mut app.project_check;
        check.editing = false;
        check.proposed = Some("npm ci && npm test");
        check.draft.set("npm ci && npm test".into());
        let npm = card(&app);
        assert_eq!(npm["c"][1]["c"][2]["k"], "code");
        assert_eq!(npm["c"][1]["c"][2]["p"]["lang"], "bash");
        assert_eq!(npm["c"][1]["c"][3]["p"]["text"], NPM);

        let long = format!("echo {}", "word ".repeat(100));
        app.project_check.draft.set(long.clone());
        let proposed = card(&app);
        assert_eq!(proposed["c"][1]["c"][2]["p"]["text"], long);
        assert_eq!(proposed["c"][1]["c"][2]["p"]["wrap"], true);

        let check = &mut app.project_check;
        check.editing = true;
        check.answering = true;
        check.work = Some(Arc::new(AtomicBool::new(false)));
        let saving = card(&app);
        assert_eq!(saving["c"][1]["c"][2]["k"], "editor");
        assert_eq!(saving["c"][1]["c"][2]["p"]["readonly"], true);
        for action in saving["c"][2]["c"].as_array().unwrap() {
            assert_eq!(action["p"]["disabled"], true);
        }

        let check = &mut app.project_check;
        check.work = None;
        check.answering = false;
        check.error = Some("Check command is too long".into());
        let error = card(&app);
        assert_eq!(error["c"][1]["c"][3]["p"]["spans"][0]["t"], "Check command is too long");
        assert_ne!(error["c"][2]["c"][2]["p"]["disabled"], true);
    }

    #[test]
    fn project_check_manual_paths_do_not_save_without_an_explicit_current_action() {
        for tern in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("check");
            let (mut app, rx) = app(tern, dir.path());
            app.input.set("an unrelated group draft".into());
            app.submit("/check");
            answer_event(&mut app, &rx);
            assert!(app.project_check.visible && app.project_check.editing);
            let old = app.project_check.id;
            app.project_check_action(old, Action::Decline);
            answer_event(&mut app, &rx);
            assert!(!app.project_check.visible);
            assert_eq!(app.hub.read(Session::check_offer).unwrap(), Some(CheckOffer::Declined(None)));
            assert!(!path.exists());
            app.submit("/check");
            answer_event(&mut app, &rx);
            let id = app.project_check.id;
            app.project_check_action(id, Action::Change(0, 0, "echo current".into(), 12));
            app.project_check_action(old, Action::Save("echo current".into()));
            app.project_check_action(id, Action::Save("echo stale".into()));
            assert!(app.project_check.work.is_none());
            assert!(!path.exists());
            if !tern {
                app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                assert!(!path.exists());
            }
            app.project_check_action(id, Action::Save("echo current".into()));
            answer_event(&mut app, &rx);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "echo current\n");
            assert_eq!(app.hub.read(Session::check_offer).unwrap(), Some(CheckOffer::Saved));
            assert!(!app.project_check.visible);
            assert_eq!(app.input.text(), "an unrelated group draft");
            app.submit("/check");
            answer_event(&mut app, &rx);
            assert!(app.entries.iter().any(|e| e.text.contains("Project check:") && e.text.contains("echo current")));
        }
    }

    #[test]
    fn project_check_first_delivery_rebinds_an_open_manual_draft_without_using_old_save() {
        for tern in [false, true] {
            for early_click in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("check");
                let (mut app, rx) = app(tern, dir.path());
                app.submit("/check");
                answer_event(&mut app, &rx);
                let old = app.project_check.id;
                let command = "echo edited";
                app.project_check_action(old, Action::Change(0, 0, command.into(), command.len()));

                app.hub
                    .write(|s| {
                        let mut title = String::new();
                        s.add_task(1, "first work", "ann", None, None)?;
                        s.claim(1, "ann", &mut title)?;
                        assert!(s.done_delivery(1, "ann", None, None, false, Some("fixture"), Some(None), None, true, &mut title)?.is_none());
                        Ok::<_, stoolap::Error>(())
                    })
                    .unwrap();
                if early_click {
                    app.project_check_action(old, Action::Save(command.into()));
                    answer_event(&mut app, &rx);
                    assert!(!path.exists());
                } else {
                    app.handle(Ev::Post(Posted {
                        id: 1,
                        author: "collab".into(),
                        kind: "done".into(),
                        body: "@ann finished task 1".into(),
                        mentions: vec![],
                        about: crate::store::About { sha: Some("fixture".into()), ..crate::store::About::of("ann", Some(1), Some("done.alone")) },
                    }));
                }
                // An edit already sent by the old field remains valid; its Save does not.
                app.project_check_action(old, Action::Change(command.len(), command.len(), " draft".into(), command.len() + 6));
                answer_event(&mut app, &rx);
                let new = app.project_check.id;
                assert_ne!(new, old);
                assert_eq!(app.project_check.offer, Some(CheckOffer::Pending("fixture".into())));
                assert_eq!(app.project_check.draft.text(), "echo edited draft");
                assert_eq!(app.project_check.terminal_open, !tern);
                app.project_check_action(old, Action::Save("echo edited draft".into()));
                assert!(app.project_check.work.is_none());
                assert!(!path.exists());
                app.project_check_action(new, Action::Save("echo edited draft".into()));
                answer_event(&mut app, &rx);
                assert_eq!(std::fs::read_to_string(path).unwrap(), "echo edited draft\n");
            }
        }
    }

    #[test]
    fn project_check_blocks_a_stale_save_after_the_file_is_filled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("check");
        let (mut app, rx) = app(true, dir.path());
        app.submit("/check");
        answer_event(&mut app, &rx);
        let id = app.project_check.id;
        app.project_check_action(id, Action::Change(0, 0, "echo local draft".into(), 16));
        std::fs::write(&path, "echo from an editor\n").unwrap();
        app.project_check_action(id, Action::Save("echo local draft".into()));
        answer_event(&mut app, &rx);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "echo from an editor\n");
        assert_eq!(app.project_check.draft.text(), "echo local draft");
        assert!(app.project_check.error.as_deref().unwrap().contains("already configured"));
        assert!(app.project_check_reply(Reply::Probe(id, service::inspect(dir.path()))));
        assert!(!app.project_check.visible);
        assert_eq!(app.hub.read(Session::check_offer).unwrap(), None);
    }

    #[test]
    fn project_check_reports_an_unreadable_file_and_can_close_without_answering() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("check");
        let (mut app, rx) = app(true, dir.path());
        std::fs::create_dir(&path).unwrap();
        app.submit("/check");
        answer_event(&mut app, &rx);
        assert!(app.entries.iter().any(|e| e.text.contains("check is not a regular file")));
        assert!(!app.project_check.visible);
        std::fs::remove_dir(&path).unwrap();
        app.submit("/check");
        answer_event(&mut app, &rx);
        assert!(app.project_check_card().is_some());
        app.project_check_action(app.project_check.id, Action::Close);
        assert!(app.project_check_card().is_none());
        assert_eq!(app.hub.read(Session::check_offer).unwrap(), None);
        assert!(!path.exists());
    }

    /// The command gets the keys when the person opens the card on it, by
    /// /check or Edit, never when the card opens itself; once it is gone,
    /// closed, saved or no longer edited, the main editor gets them back.
    #[test]
    fn tern_project_check_moves_the_keys_only_when_the_person_asks() {
        use tsp::{CHECK_FIELD, Msg};
        let dir = tempfile::tempdir().unwrap();
        let (mut app, rx) = app(true, dir.path());
        let editor = app.editor_focus();
        app.show_project_check("");
        assert_eq!(app.check_caret(None), None, "a card that opens itself leaves the keys");
        app.close_project_check();

        app.submit("/check");
        answer_event(&mut app, &rx);
        assert_eq!(app.check_caret(None), Some(CHECK_FIELD));
        assert_eq!(app.check_caret(None), None, "once");
        app.surface.check_keys = true;
        assert!(app.check_has_keys());
        // a refresh keeps the field and its keys
        app.project_check_reply(Reply::Probe(app.project_check.id, Ok(CheckFile::Missing)));
        assert_eq!(app.check_caret(None), None);
        app.on_msg(Msg::ProjectCheck(app.project_check.id, Action::Close));
        assert!(!app.check_has_keys());
        assert_eq!(app.check_caret(None), Some(editor));

        // Edit on a proposed command
        app.surface.check_keys = false;
        app.show_project_check("cargo test");
        app.project_check.editing = false;
        app.project_check.proposed = Some("cargo test");
        let id = app.project_check.id;
        assert_eq!(app.on_msg(Msg::ProjectCheck(id, Action::Edit)).caret, Some(CHECK_FIELD));
        app.surface.check_keys = true;
        app.on_msg(Msg::ProjectCheck(id, Action::CancelEdit));
        assert_eq!(app.check_caret(None), Some(editor), "Cancel edit hides the field");

        // Save: the card goes once the answer comes
        app.surface.check_keys = false;
        let id = app.project_check.id;
        app.on_msg(Msg::ProjectCheck(id, Action::Edit));
        app.surface.check_keys = true;
        app.on_msg(Msg::ProjectCheck(id, Action::Save("cargo test".into())));
        assert_eq!(app.check_caret(None), None, "the field stays while it saves");
        answer_event(&mut app, &rx);
        assert!(!app.project_check.visible);
        assert_eq!(app.check_caret(Some("layer.inbox.foot")), Some("layer.inbox.foot"), "a field asked for already wins");
        assert_eq!(app.check_caret(None), Some(editor));
    }
}
