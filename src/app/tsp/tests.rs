use super::super::tests::core_app as app;
use super::review::in_review;
use super::tape::task_lanes;
use super::*;
use crate::app::{AgentEvent, Value};
use crate::runtime::member::TurnRetry::{Never, ProviderText};
use crate::tui::TerminalApp;

mod branches;
mod composer;
mod decisions;
mod delivery_receipt;
mod dock;
mod foreign;
mod help;
mod inbox;
mod jobs;
mod member_filter;
mod members;
mod news;
mod personal_shell;
mod plans;
mod receipts;
mod render_cost;
mod runs;
mod spend;
mod stream;
mod stream_actions;
mod stream_notices;
pub(super) mod targets;
mod task_board;
mod task_reviews;
mod tern_styles;
mod tool_cards;
mod waiting;
mod web_roles;
mod work_tape;

fn tray_card(a: &Agent, role: Option<crate::runtime::hub::Role>, board: &str) -> Node<Msg> {
    super::cards::tray_card(a, role, board, None, false)
}

fn keyed<'a>(node: &'a Value, key: &str) -> &'a Value {
    node["c"].as_array().and_then(|kids| kids.iter().find(|n| n["p"]["key"] == key)).unwrap_or(&Value::Null)
}

/// The composer bar's facts (`omp.composer.extras`) in the view's dock:
/// the group's segs are there, as omp's status line is.
fn extras(app: &App) -> Value {
    fn find<'a>(v: &'a Value, role: &str) -> Option<&'a Value> {
        if v["p"]["role"] == role {
            return Some(v);
        }
        v["c"].as_array()?.iter().find_map(|v| find(v, role))
    }
    let role = screen_role!(app.surface.browser, "composer.extras");
    let dock = app.view().regions()[1].unwrap().to_json();
    dock.as_array().into_iter().flatten().find_map(|v| find(v, role)).or_else(|| find(&dock, role)).expect("the composer bar's facts").clone()
}

/// A terminal that says hello as tern does, with plenty of credits, and
/// counts what is written.
struct Fake(std::rc::Rc<std::cell::Cell<usize>>, Vec<Vec<u8>>);

impl tern_sdk::term::Terminal for Fake {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.set(self.0.get() + bytes.len());
        if bytes.windows(7).any(|w| w == b"tsp;q;{") {
            let hello = r#"{"r":"hello","v":1,"term":"tern","ver":"0.4.3","kinds":["col","text","el"],"features":["flow"],"apc":1048576,"credits":1000000,"cols":160,"dark":true,"reduceMotion":false}"#;
            self.1.insert(0, format!("\x1b_tsp;r;{hello}\x1b\\\x1b[?62;52;c").into_bytes());
        }
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
        if self.1.is_empty() {
            return Ok(None);
        }
        let c = self.1.remove(0);
        buf[..c.len()].copy_from_slice(&c);
        Ok(Some(c.len()))
    }
    fn modes(&mut self, _: bool, _: bool) {}
    fn restore(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn waker(&self) -> Option<tern_sdk::Waker> {
        None
    }
}

pub(super) fn decision_ask(app: &mut App, id: &str) -> Receiver<crate::mcp_tools::Approval> {
    use crate::runtime::forward::Card;
    if app.asks.is_empty() {
        app.agents[0].status = Status::Working;
    }
    let (answer, got) = mpsc::channel();
    let event = AgentEvent::McpAsk {
        request_id: id.into(),
        tool: "mcp__collab__fixture__echo".into(),
        input: Value::Null,
        target: crate::mcp_tools::sent_at("fixture", "http://127.0.0.1:8000/mcp", "echo"),
        server: "fixture".into(),
        name: "echo".into(),
        warning: false,
    };
    app.handle(Ev::Forwarded("alice".into(), Card::Ask { event: Box::new(event), answer, warning: false, stop: Default::default() }));
    got
}

fn draw_plan_posts(app: &mut App, count: i64) {
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(count, &mut recent)).unwrap();
    for p in recent {
        app.posted(crate::runtime::hub::Posted { id: p.id, author: p.author, kind: p.kind, body: p.body, mentions: Vec::new(), about: p.about });
    }
}

fn reviewed_plan() -> (App, i64) {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.preview.quiet = true;
    let about = crate::store::About { step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
    let id = app.hub.post_about("alice", "plan", "1. Test the lexer.\n2. Split the parser.", &about).unwrap();
    assert!(crate::runtime::server::review_plan(&app.hub, "bob", id, true, false, "The tests cover both paths.", &[], &[], None, &mut String::new()).unwrap());
    draw_plan_posts(&mut app, 2);
    (app, id)
}
