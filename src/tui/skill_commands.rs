// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use super::{App, COMMANDS};
use crate::harness::{Kind, native::skills::valid_name};
use crate::runtime::agents::{Agent, SkillCatalog};
use crate::runtime::hub;

pub(super) enum Submission {
    Sent,
    Keep,
    Replace(String),
}

fn collab_command(name: &str) -> bool {
    matches!(name, "exit" | "spend" | "cost") || COMMANDS.iter().any(|(command, _)| command[1..].split(' ').next() == Some(name))
}

#[derive(Default)]
pub(super) struct Menu {
    // Keep catalogs alive so a new report cannot reuse a cached address.
    members: Vec<(String, Option<SkillCatalog>)>,
    rows: Vec<(String, String)>,
}

impl Menu {
    fn rows(&mut self, agents: &[Agent]) -> &[(String, String)] {
        let roster = agents.iter().filter(|a| !a.removed);
        let same = roster
            .clone()
            .map(|a| (a.name.as_str(), a.skills.as_ref().map(|s| s.as_ptr())))
            .eq(self.members.iter().map(|(name, skills)| (name.as_str(), skills.as_ref().map(|s| s.as_ptr()))));
        if !same {
            self.members = roster.map(|a| (a.name.clone(), a.skills.clone())).collect();
            self.rows = skill_rows(&self.members);
        }
        &self.rows
    }
}

impl App {
    pub(super) fn submit_skill(&mut self, raw: &str, watched: Option<&str>, reply: bool) -> Option<Submission> {
        let text = raw.trim_start();
        let slash = text.strip_prefix('/')?;
        let (name, args) = slash.split_once(char::is_whitespace).unwrap_or((slash, ""));
        if !valid_name(name) || collab_command(name) {
            return None;
        }
        let bare_address = args.trim_start().strip_prefix('@').is_some_and(|tail| !tail.bytes().next().is_some_and(hub::is_name_byte));
        let text = self.prepare_input(text);
        // Keep the request whole. Use the same address or reply prefix as an ordinary message.
        let active = |target: &str| self.agents.iter().any(|member| member.name == target && !member.removed);
        let mut named = false;
        let mut unknown = None;
        hub::for_each_addressed(&text, |target| {
            named = true;
            if target != "all" && unknown.is_none() && !active(target) {
                unknown = Some(target.to_owned());
            }
        });
        let reply = (!named && reply).then(|| self.replying()).flatten();
        let implicit = (!named).then(|| reply.map(|entry| entry.who.as_str()).or(watched)).flatten();
        if bare_address {
            self.command_reply("Put a member name after @. No message sent.".into());
            return Some(Submission::Keep);
        }
        if let Some(target) = unknown.as_deref().or_else(|| implicit.filter(|&target| !active(target))) {
            self.command_reply(format!("No member named @{target}. No message sent."));
            return Some(Submission::Keep);
        }
        let (sent, replied) = if named {
            (text, false)
        } else if let Some(entry) = reply {
            (hub::reply(&entry.who, entry.post, &entry.detail, &self.opts.human, &text), true)
        } else if let Some(watched) = watched {
            (format!("@{watched} {text}"), false)
        } else {
            (text, false)
        };
        let mut targets = self.addressed(&sent);
        if !named && implicit.is_none() && targets.iter().any(|&i| self.plans(&self.agents[i])) {
            targets.retain(|&i| self.plans(&self.agents[i]));
        }
        let listed = |i: usize| self.agents[i].skills.as_ref()?.iter().find(|(skill, _)| skill == name).map(|(skill, _)| skill);
        let has = |i: usize| listed(i).is_some();
        let names = |members: &[usize]| members.iter().map(|&i| format!("@{}", self.agents[i].name)).collect::<Vec<_>>().join(", ");
        let owners: Vec<_> = (0..self.agents.len()).filter(|&i| !self.agents[i].removed && has(i)).collect();
        let missing: Vec<_> = targets.iter().copied().filter(|&i| !has(i)).collect();
        let (unreported, absent): (Vec<_>, Vec<_>) = missing.into_iter().partition(|&i| self.agents[i].skills.is_none());
        let (unsupported, pending): (Vec<_>, Vec<_>) = unreported.into_iter().partition(|&i| self.agents[i].harness == Kind::Antigravity);
        let mut note = String::new();
        if !absent.is_empty() {
            let _ = write!(note, "Missing /{name}: {}. ", names(&absent));
        }
        if !unsupported.is_empty() {
            let _ = write!(note, "No skill list from {}. ", names(&unsupported));
        }
        if !pending.is_empty() {
            let _ = write!(note, "Skills not reported yet by {}. ", names(&pending));
            // Do not send a guessed name. Let the person confirm a normal request.
            self.command_reply(format!("/{name} is not a collab command. {note}Press Enter to send a normal message."));
            let separator = if args.trim().is_empty() { "" } else { ": " };
            return Some(Submission::Replace(format!("Use the {name} skill{separator}{}", args.trim_start())));
        }
        if let Some(&owner) = owners.first().filter(|_| !note.is_empty()) {
            let _ = write!(note, "Available from {}. Type /{name} @{} …", names(&owners), self.agents[owner].name);
        } else if owners.is_empty() && unsupported.is_empty() && !targets.is_empty() {
            note = format!("unknown command /{name}; /help lists them");
        }
        if targets.is_empty() || !note.is_empty() {
            self.command_reply(if note.is_empty() { "No members have reported skills yet.".into() } else { note.trim_end().to_owned() });
            return Some(Submission::Keep);
        }
        let skill = targets.first().and_then(|&i| listed(i)).cloned()?;
        if self.post_text(&sent, replied, Some(&skill)) {
            self.record_submission(raw);
            Some(Submission::Sent)
        } else {
            Some(Submission::Keep)
        }
    }

    pub(super) fn skill_choices(&self, prefix: &str) -> Vec<(String, String)> {
        self.commands.skill_menu.borrow_mut().rows(&self.agents).iter().filter(|(name, _)| name[1..].starts_with(prefix)).cloned().collect()
    }
}

fn skill_rows(members: &[(String, Option<SkillCatalog>)]) -> Vec<(String, String)> {
    let mut choices = BTreeMap::<&str, (&str, Vec<&str>)>::new();
    for (member, skills) in members {
        for (name, description) in skills.iter().flat_map(|s| s.iter()) {
            let (shown, owners) = choices.entry(name).or_default();
            if shown.is_empty() {
                *shown = description;
            }
            if owners.last() != Some(&member.as_str()) {
                owners.push(member);
            }
        }
    }
    choices
        .into_iter()
        .filter(|(name, _)| !collab_command(name))
        .map(|(name, (description, owners))| {
            let mut detail = String::new();
            if owners.len() != members.len() {
                for owner in owners {
                    if !detail.is_empty() {
                        detail.push_str(", ");
                    }
                    let _ = write!(detail, "@{owner}");
                }
            }
            if let Some(line) = description.lines().find(|line| !line.trim().is_empty()) {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str(line.trim());
            }
            (format!("/{name} "), detail)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::hub::Posted;
    use crate::runtime::{agents::Status, member::AgentEvent};
    use crate::tui::{Filter, Kind as RowKind, Panel};
    use std::sync::mpsc::{self, Receiver};

    fn group() -> (App, Receiver<Posted>) {
        let mut app = App::offline(&["ann", "bob"]);
        app.hub.set_roster(vec!["ann".into(), "bob".into()]);
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        app.agents[0].harness = Kind::Claude;
        app.agents[1].harness = Kind::OpenAi;
        app.agent_event(0, AgentEvent::Skills(vec![("dataviz".into(), "Chart design\nMore".into()), ("help".into(), "Not the Collab command".into())]));
        app.agent_event(1, AgentEvent::Skills(vec![("repo:chart".into(), "Project data".into())]));
        (app, rx)
    }

    fn send(app: &mut App, text: &str) {
        app.input.set(text.into());
        app.submit_input(false);
    }

    #[test]
    fn menu_shows_skills_after_commands_with_owners_and_replaces_a_restarted_list() {
        let (mut app, _) = group();
        app.input.set("/".into());
        let menu = app.list();
        assert_eq!(
            menu[..COMMANDS.len()].iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
            COMMANDS.iter().map(|(name, _)| *name).collect::<Vec<_>>()
        );
        assert_eq!(menu[COMMANDS.len()..], [("/dataviz ".into(), "@ann · Chart design".into()), ("/repo:chart ".into(), "@bob · Project data".into())]);
        app.agents[0].on_exit();
        assert!(!app.list().iter().any(|(name, _)| name == "/dataviz "));
        app.agent_event(0, AgentEvent::Skills(vec![("other".into(), "A new skill".into())]));
        assert_eq!(app.list()[COMMANDS.len()], ("/other ".into(), "@ann · A new skill".into()));
        app.agents[0].name = "lee".into();
        assert_eq!(app.list()[COMMANDS.len()].1, "@lee · A new skill");
        app.agents[1].removed = true;
        assert_eq!(app.list()[COMMANDS.len()..], [("/other ".into(), "A new skill".into())]);
    }

    #[test]
    fn explicit_claude_skill_and_implicit_openai_skill_keep_the_request_and_queue_the_instruction() {
        let (mut app, rx) = group();
        app.agents[0].status = Status::Working;
        app.agents[1].status = Status::Working;
        let typed = "/dataviz @ann sales  by month\nUse bars.";
        send(&mut app, typed);
        assert!(app.input.is_empty());
        let post = rx.try_recv().unwrap();
        assert_eq!(post.body, typed);
        assert_eq!(post.mentions, ["ann"]);
        app.posted(post);
        let mut saved = Vec::new();
        app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut saved)).unwrap();
        assert_eq!(saved[0].body, typed);
        let wake = &app.agents[0].queue[0];
        assert!(wake.1.contains(&format!("(use the dataviz skill for this request) wrote to you:\n{typed}")));
        let auto_read = crate::runtime::wake::woken(std::slice::from_ref(wake), &format!("#{} robin [say] {typed}", wake.0));
        assert!(auto_read.contains("(use the dataviz skill for this request) wrote to you."));
        assert_eq!(auto_read.matches(typed).count(), 1);
        assert_eq!(app.queued()[0].1, typed);
        assert_eq!(crate::tui::first_line(&wake.1), format!("#{} @robin: /dataviz @ann sales  by month", wake.0));
        assert!(app.agents[1].queue.is_empty());

        app.filter = Filter::Agent(1);
        send(&mut app, "/repo:chart weekly");
        let post = rx.try_recv().unwrap();
        assert_eq!(post.body, "@bob /repo:chart weekly");
        app.posted(post);
        assert!(app.agents[1].queue[0].1.contains("(use the repo:chart skill for this request)"));
    }

    #[test]
    fn a_skill_refusal_keeps_the_draft_and_an_unreported_list_offers_a_normal_message() {
        let (mut app, rx) = group();
        for typed in ["/dataviz sales", "/dataviz @bob sales", "/dataviz @nobody sales", "/hlep"] {
            send(&mut app, typed);
            assert!(rx.try_recv().is_err());
            assert_eq!(app.input.text(), typed);
            let line = &app.entries.last().unwrap().text;
            if typed.contains("@nobody") {
                assert!(line.contains("No member named @nobody"), "{line}");
            } else if typed.starts_with("/dataviz") {
                assert!(line.contains("Missing /dataviz: @bob") && line.contains("Type /dataviz @ann"), "{line}");
            } else {
                assert!(line.starts_with("unknown command /hlep"), "{line}");
            }
        }
        app.agents[0].skills = None;
        send(&mut app, "/dataviz @ann sales");
        assert!(rx.try_recv().is_err());
        assert_eq!(app.input.text(), "Use the dataviz skill: @ann sales");
        app.submit_input(false);
        assert_eq!(rx.try_recv().unwrap().body, "Use the dataviz skill: @ann sales");

        app.agents[0].harness = Kind::Antigravity;
        send(&mut app, "/dataviz @ann sales");
        assert!(rx.try_recv().is_err());
        assert!(app.entries.last().unwrap().text.contains("No skill list from @ann"));
        assert_eq!(app.input.text(), "/dataviz @ann sales");
    }

    #[test]
    fn a_punctuated_unknown_recipient_does_not_wake_the_group() {
        let (mut app, rx) = group();
        app.agents[1].skills = app.agents[0].skills.clone();
        let typed = "/dataviz @nobody, sales";
        send(&mut app, typed);
        assert!(rx.try_recv().is_err());
        assert_eq!(app.input.text(), typed);
        assert!(app.entries.last().unwrap().text.contains("No member named @nobody."));
    }

    #[test]
    fn an_unknown_recipient_later_in_a_skill_request_never_sends_it() {
        let (mut app, rx) = group();
        app.agents[1].skills = app.agents[0].skills.clone();
        for typed in ["/dataviz sales @nobody", "/dataviz @ann sales @nobody."] {
            send(&mut app, typed);
            assert!(rx.try_recv().is_err(), "sent {typed}");
            assert_eq!(app.input.text(), typed);
            assert!(app.entries.last().unwrap().text.contains("No member named @nobody."));
        }
        send(&mut app, "/dataviz sales @ann.");
        assert_eq!(rx.try_recv().unwrap().mentions, ["ann"]);
    }

    #[test]
    fn a_skill_request_does_not_treat_email_or_quoted_names_as_addresses() {
        let (mut app, rx) = group();
        app.agents[1].skills = app.agents[0].skills.clone();
        let typed = "/dataviz sales@example.test and `@nobody` and \"@unknown\"";
        send(&mut app, typed);
        let post = rx.try_recv().unwrap();
        assert_eq!(post.body, typed);
        assert_eq!(post.mentions, ["all"]);
    }

    #[test]
    fn a_stale_watched_recipient_does_not_wake_a_remaining_member() {
        let (mut app, rx) = group();
        app.tern = true;
        app.agents[1].skills = app.agents[0].skills.clone();
        app.agents[0].removed = true;
        let typed = "/dataviz sales";
        app.input.set(typed.into());
        app.submit_input_to(false, Some("ann".into()));
        assert!(rx.try_recv().is_err());
        assert_eq!(app.input.text(), typed);
    }

    #[test]
    fn a_stale_reply_recipient_does_not_wake_a_remaining_member() {
        let (mut app, rx) = group();
        app.agents[1].skills = app.agents[0].skills.clone();
        app.agents[0].removed = true;
        let i = app.entry("ann", None, RowKind::Post { to_me: true }, "Any data?".into(), "Any data?".into());
        app.entries[i].post = 30;
        app.panel = Some((Panel::Inbox, 0));
        app.reading = Some(i);
        let typed = "/dataviz sales";
        app.input.set(typed.into());
        app.submit_input(true);
        assert!(rx.try_recv().is_err());
        assert_eq!(app.input.text(), typed);
    }

    #[test]
    fn a_shared_skill_can_go_to_the_group_without_a_recipient() {
        let (mut app, rx) = group();
        app.agents[1].skills = app.agents[0].skills.clone();
        app.agents.iter_mut().for_each(|a| a.status = Status::Working);
        let typed = "/dataviz sales";
        send(&mut app, typed);
        let post = rx.try_recv().unwrap();
        assert_eq!(post.body, typed);
        assert_eq!(post.mentions, ["all"]);
        app.posted(post);
        for a in &app.agents {
            assert_eq!(a.queue.len(), 1);
            assert!(a.queue[0].1.contains("use the dataviz skill for this request"));
        }
    }

    #[test]
    fn a_typo_before_the_first_skill_report_does_not_send_a_message() {
        let (mut app, rx) = group();
        app.agents.iter_mut().for_each(|a| a.skills = None);
        send(&mut app, "/hlep");
        assert!(rx.try_recv().is_err());
        let line = &app.entries.last().unwrap().text;
        assert!(line.starts_with("/hlep is not a collab command. Skills not reported yet by"), "{line}");
    }

    #[test]
    fn plain_posts_never_get_the_skill_instruction() {
        let (mut app, rx) = group();
        app.agents[0].status = Status::Working;
        // This is the hub path of `collab say`; it does not validate a skill.
        app.hub.post("robin", "say", "/dataviz @ann sales").unwrap();
        app.hub.post("bob", "answer", "/dataviz @ann sales").unwrap();
        // An urgent post strips ! before recording it, but remains a plain post.
        send(&mut app, "!/dataviz sales");
        for post in rx.try_iter() {
            app.posted(post);
        }
        assert_eq!(app.agents[0].queue.len(), 3);
        assert!(app.agents[0].queue.iter().all(|(_, text)| !text.contains("use the dataviz skill")));
    }

    #[test]
    fn regular_restart_keeps_a_prepared_skill_wake_without_a_new_catalog() {
        let (mut app, _) = group();
        let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
        app.hub = hub;
        app.hub.set_roster(vec!["ann".into(), "bob".into()]);
        let (tx, rx) = mpsc::channel();
        app.hub.set_listener(tx);
        app.agents[0].status = Status::Idle;
        app.waiting = true;
        app.filter = Filter::Agent(0);
        send(&mut app, "/dataviz sales");
        app.posted(rx.try_recv().unwrap());
        assert_eq!(app.held.len(), 1);
        app.begin_close(server).unwrap().wait().unwrap();

        let mut next = App::offline(&["ann", "bob"]);
        let stored = std::fs::read_to_string(app.paths.data.join(crate::tui::WAKES_FILE)).unwrap();
        let mut held: Vec<(String, i64, String)> = stored.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        next.unread_wakes(&mut held);
        assert_eq!(held.len(), 1);
        assert!(next.agents[0].skills.is_none());
        next.agents[0].status = Status::Working;
        let (name, about, text) = held.pop().unwrap();
        assert_eq!(name, "ann");
        next.tell(0, about, text);
        assert!(next.agents[0].queue[0].1.contains("(use the dataviz skill for this request) wrote to you:\n@ann /dataviz sales"));
        assert!(next.agents[1].queue.is_empty());
    }

    #[test]
    fn a_restart_without_a_wake_file_recovers_only_the_written_post() {
        let (mut app, _) = group();
        let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
        app.hub = hub;
        app.hub.set_roster(vec!["ann".into(), "bob".into()]);
        app.filter = Filter::Agent(0);
        send(&mut app, "/dataviz sales");
        // Stop before the post's listener runs, so the transient instruction is lost.
        assert_eq!(app.delivery.skill_wakes.len(), 1);
        app.begin_close(server).unwrap().wait().unwrap();
        assert!(!app.paths.data.join(crate::tui::WAKES_FILE).exists());
        let (hub, server) = crate::runtime::server::start(&app.paths).unwrap();
        let mut saved = Vec::new();
        hub.read(|s| s.messages_before(i64::MAX, 10, &mut saved)).unwrap();
        let written: Vec<_> = saved.iter().filter(|m| m.author == "robin").map(|m| m.body.as_str()).collect();
        assert_eq!(written, ["@ann /dataviz sales"]);
        assert_eq!(app.addressed(written[0]), [0]);
        server.close().unwrap();
    }
}
