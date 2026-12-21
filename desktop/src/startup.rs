//! Describe the current startup decision. Keep its authority in Rust.

use std::path::Path;

use collab::app::{Decisions, FirstCommitDecision, FirstCommitMissing, NeedsDecision, SetupDecision, TrustDecision, TrustItem, TrustReview};
use collab::runtime::member::sign_in::Provider;
use serde::Serialize;

#[derive(Clone, Serialize)]
pub struct View {
    pub id: u64,
    title: &'static str,
    project: String,
    message: String,
    details: Vec<String>,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Serialize)]
pub struct Choice {
    pub code: &'static str,
    label: &'static str,
}

impl View {
    pub fn stopped(message: String) -> Self {
        Self { id: 0, title: "Collab stopped", project: String::new(), message, details: Vec::new(), choices: Vec::new() }
    }
}

#[derive(Default)]
pub struct Answers {
    setup: Option<SetupDecision>,
    first_commit: Option<FirstCommitDecision>,
    trust: Option<TrustAnswer>,
}

enum TrustAnswer {
    Trust(Box<TrustReview>),
    Skip,
}

impl Answers {
    pub fn decisions(&self) -> Decisions<'_> {
        Decisions {
            setup: self.setup.as_ref().map(|setup| match setup {
                SetupDecision::Claude => SetupDecision::Claude,
                SetupDecision::Model(model) => SetupDecision::Model(model.clone()),
                SetupDecision::Exit => SetupDecision::Exit,
            }),
            first_commit: self.first_commit,
            trust: self.trust.as_ref().map(|trust| match trust {
                TrustAnswer::Trust(review) => TrustDecision::Trust(review),
                TrustAnswer::Skip => TrustDecision::Skip,
            }),
        }
    }

    pub fn choose(&mut self, question: Question, code: &'static str) {
        match question.need {
            NeedsDecision::Setup => {
                self.setup = if code == "openai" { question.model.map(SetupDecision::Model) } else { Some(SetupDecision::Claude) };
            }
            NeedsDecision::FirstCommit(_) => {
                self.first_commit = Some(if code == "create" { FirstCommitDecision::Create } else { FirstCommitDecision::Shared });
            }
            NeedsDecision::Trust(review) => {
                self.trust = Some(if code == "trust" { TrustAnswer::Trust(review) } else { TrustAnswer::Skip });
            }
        }
    }
}

pub struct Question {
    need: NeedsDecision,
    model: Option<String>,
    pub view: View,
}

impl Question {
    pub fn new(need: NeedsDecision, root: &Path) -> Self {
        let mut view = View { id: 0, title: "", project: root.display().to_string(), message: need.to_string(), details: Vec::new(), choices: Vec::new() };
        let mut model = None;
        let mut choice = |code, label| view.choices.push(Choice { code, label });
        match &need {
            NeedsDecision::Setup => {
                view.title = "Set up collab";
                view.details.push("Start with three members. Change or mix models later with /model.".into());
                choice("claude", "Claude Code");
                let provider = Provider::group_account();
                let models = provider.models();
                if let Some(default) = provider.default_of(&models).or_else(|| models.first()) {
                    model = Some(provider.member_model(&default.slug));
                    choice("openai", provider.name());
                }
            }
            NeedsDecision::FirstCommit(missing) => {
                view.title = match missing {
                    FirstCommitMissing::Git | FirstCommitMissing::Repository => "This directory is not a Git repository",
                    FirstCommitMissing::Commit => "This repository has no commits",
                };
                view.details.push("On separate branches, members see only the files you commit. You review each merge.".into());
                view.details.push("In a shared directory, members commit without review.".into());
                choice(
                    "create",
                    if *missing == FirstCommitMissing::Repository { "Create a repository and the first empty commit" } else { "Create the first empty commit" },
                );
                choice("shared", "Work in the shared directory");
            }
            NeedsDecision::Trust(review) => {
                view.title = "Review repository trust";
                view.details.extend(review.issue().map(str::to_owned));
                view.details.extend(review.rows().iter().map(|row| {
                    let what = match row.what {
                        TrustItem::Hook => "Hook",
                        TrustItem::Mcp => "MCP server",
                        TrustItem::Setting => "Setting",
                        TrustItem::File => "File",
                    };
                    format!("{} · {what} · {}: {}", row.provider, row.places.join(", "), row.detail)
                }));
                view.details.extend(review.outside_paths().map(str::to_owned));
                if review.can_trust() {
                    choice("trust", "Trust repository");
                }
                choice("skip", "Start without project settings");
            }
        }
        choice("exit", "Exit");
        Self { need, model, view }
    }
}
