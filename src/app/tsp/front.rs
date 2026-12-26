//! The window in front of the conversation, and whether the person sees its
//! last change yet. On a slow link the screen shows the old state for a while
//! after an input. A second `Esc` or a second press of the same door in that
//! time is a repeat of the first: it must not act on a state the person has
//! not seen.

use std::cell::Cell;

use tern_sdk::Input;

use super::super::decision::DecisionFrame;
use super::super::key::{KeyCode, KeyModifiers};
use super::super::{App, Panel};
use super::Msg;
use super::text::key_event;

/// What is in front of the conversation. `Esc` takes one of these away before
/// it reaches the draft.
#[derive(PartialEq)]
struct Front {
    panel: Option<Panel>,
    /// The subagent whose steps the panel shows.
    steps: Option<String>,
    /// The open message, task or question inside the panel.
    part: Option<i64>,
    assign: bool,
    /// Sign-in, other endpoints, password, `/web`, close question, activity,
    /// history search and the editor of a question's own answer.
    others: [bool; 8],
    shell_dismissed: Option<u64>,
}

/// The last change that this screen's own input made to `Front`.
pub(super) struct FrontChange {
    from: Front,
    to: Front,
    /// The first frame with the change; none until it is drawn.
    frame: Cell<Option<u64>>,
}

impl App {
    fn front(&self) -> Front {
        let panel = self.panel.map(|(panel, _)| panel);
        let part = match panel {
            Some(Panel::Inbox) => self.reply_index().map(|i| i as i64),
            Some(Panel::Tasks) => self.surface.task_detail,
            Some(Panel::Plan) => self.review.cancel_plan,
            Some(Panel::Rewind(_)) => self.rewind_ask.map(|(turn, _)| turn as i64),
            _ => None,
        };
        Front {
            panel,
            steps: (panel == Some(Panel::Steps)).then(|| self.steps.clone()),
            part,
            assign: panel == Some(Panel::Tasks) && self.surface.task_assign,
            others: [
                self.sign_in.is_some(),
                self.other_endpoints.is_some(),
                self.askpass_shown(),
                self.browser_window(),
                self.close_screen.confirming,
                self.tape,
                self.searching.is_some(),
                self.tern_question_editing(),
            ],
            shell_dismissed: self.surface.shell_dismissed,
        }
    }

    /// Runs one input of this screen's person, unless it only repeats an
    /// input whose result the screen does not show yet.
    pub(super) fn once_shown<R: Default>(&mut self, input: Input<Msg>, run: impl FnOnce(&mut Self, Input<Msg>) -> R) -> R {
        // Text goes to a field and changes no window.
        if !matches!(input, Input::Key(_) | Input::Msg(..)) || matches!(input, Input::Msg(Msg::Edit(..), _)) {
            return run(self, input);
        }
        if self.repeats_unshown(&input) {
            return R::default();
        }
        // The address is part of the draft, so only an `Esc` that removes it counts.
        let addressed = is_escape(&input) && self.draft_address().is_some();
        let read = self.news.returned.take().filter(|read| self.unshown(&read.frame));
        let open = self.reply_index();
        let from = self.front();
        let result = run(self, input);
        let to = self.front();
        if from != to || (addressed && self.draft_address().is_none()) {
            self.surface.front_change = Some(FrontChange { from, to, frame: Cell::new(None) });
        }
        if let Some(read) = read {
            if self.reply_index() == open {
                self.news.returned = Some(read);
            } else {
                self.unread_again(read);
            }
        }
        result
    }

    /// Runs a change of `Front` that no input of this screen made.
    pub(super) fn changing_front(&mut self, run: impl FnOnce(&mut Self)) {
        let from = self.front();
        run(self);
        self.surface.front_change = Some(FrontChange { from, to: self.front(), frame: Cell::new(None) });
    }

    /// Whether the person made the current input before the page showed `frame`.
    pub(super) fn unshown(&self, frame: &Cell<Option<u64>>) -> bool {
        // A screen that counts no frames cannot tell: it takes every input.
        self.surface.input_acked.is_some_and(|acked| frame.get().is_none_or(|frame| acked < frame))
    }

    /// Notes the frame that shows the last change first.
    pub(super) fn front_drawn(&self, frame: DecisionFrame) {
        let DecisionFrame::AwaitingAck(seq) = frame else { return };
        let change = self.surface.front_change.as_ref().map(|change| &change.frame);
        let read = self.news.returned.as_ref().filter(|read| read.page == self.surface.browser).map(|read| &read.frame);
        for first in change.into_iter().chain(read).filter(|first| first.get().is_none()) {
            first.set(Some(seq));
        }
    }

    fn repeats_unshown(&self, input: &Input<Msg>) -> bool {
        let Some(change) = self.surface.front_change.as_ref().filter(|change| self.unshown(&change.frame)) else { return false };
        is_escape(input)
            || matches!(input, Input::Msg(Msg::ClosePanel, _))
            || self.door(input).is_some_and(|(panel, steps)| {
                [&change.from, &change.to].iter().any(|front| front.panel == Some(panel) && (steps.is_none() || front.steps.as_deref() == steps))
            })
    }

    /// The window that `input` opens, or closes when it is open.
    fn door<'a>(&self, input: &'a Input<Msg>) -> Option<(Panel, Option<&'a str>)> {
        let panel = match input {
            Input::Msg(Msg::Inbox, _) => Panel::Inbox,
            Input::Msg(Msg::Tasks, _) => Panel::Tasks,
            Input::Msg(Msg::Members, _) => Panel::Members,
            Input::Msg(Msg::Keys, _) => Panel::Keys,
            Input::Msg(Msg::Spend, _) => Panel::Spend,
            // As `App::open` reads it; `Watch` opens a panel only for a name with an id.
            Input::Msg(Msg::Open(target) | Msg::Watch(target), _) if matches!(input, Input::Msg(Msg::Open(_), _)) || target.contains('/') => {
                let (name, id) = target.split_once('/').unwrap_or((target, ""));
                if !id.is_empty() && self.entries.iter().any(|entry| entry.under == id) {
                    return Some((Panel::Steps, Some(id)));
                }
                Panel::Member(crate::agents::find(&self.agents, name)?)
            }
            Input::Key(key) => match key_event(key).filter(|key| key.modifiers.contains(KeyModifiers::CONTROL))?.code {
                KeyCode::Char('p') => Panel::Inbox,
                KeyCode::Char('t') => Panel::Tasks,
                KeyCode::Char('o') => Panel::Members,
                _ => return None,
            },
            _ => return None,
        };
        Some((panel, None))
    }
}

fn is_escape(input: &Input<Msg>) -> bool {
    matches!(input, Input::Key(key) if key_event(key).is_some_and(|key| key.code == KeyCode::Esc))
}
