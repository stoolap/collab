use super::*;
use crate::harness::Speed;
use crate::runtime::member::{AgentEvent, Init};

fn app() -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    (app, dir)
}

/// `line` sent; the line that answers it.
fn say(app: &mut App, line: &str) -> String {
    let n = app.entries.len();
    app.submit(line);
    assert!(app.entries.len() > n, "{line}: no answer");
    app.entries.last().unwrap().text.clone()
}

fn kept(app: &App) -> String {
    std::fs::read_to_string(app.paths.data.join("models")).unwrap_or_default()
}

fn members_panel(app: &mut App) -> String {
    app.panel = Some((Panel::Members, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    app.panel = None;
    buffer_text(term.backend().buffer(), false)
}

#[test]
fn fast_mode_goes_on_and_off_for_one_member_and_a_restart_keeps_it() {
    let (mut app, _dir) = app();
    say(&mut app, "/model @alice fable");
    assert!(!members_panel(&mut app).contains(" · fast"));
    app.agents[0].context = 148_000;
    // the money in the same sentence, with the context written again
    assert_eq!(
        say(&mut app, "/fast @alice"),
        "@alice: fast mode is on from its next turn; on a Claude plan, fast turns are billed to usage credits, not the plan, \
         and about 148K tokens of context are written to the cache again at the fast price."
    );
    assert_eq!((app.agents[0].speed, app.agents[1].speed), (Some(Speed::Fast), None));
    assert_eq!(kept(&app), "alice fable - fast\n");
    let panel = members_panel(&mut app);
    assert_eq!(panel.matches(" · fast").count(), 2, "{panel}");
    assert_eq!(say(&mut app, "/fast @alice on"), "@alice: fast mode is already on");

    // a start as `run`'s, by the file alone
    let start = |app: &App| super::super::startup::kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, "alice").0;
    assert_eq!(start(&app).speed, Some(Speed::Fast));
    // a word this collab does not know is no mode, and no refusal to start
    std::fs::write(app.paths.data.join("models"), "alice fable high warp\n").unwrap();
    let a = start(&app);
    assert_eq!((a.model.as_deref(), a.effort.as_deref(), a.speed), (Some("fable"), Some("high"), None));

    // an effort keeps it, a rename too
    say(&mut app, "/effort @alice high");
    assert_eq!(kept(&app), "alice fable high fast\n");
    assert_eq!(say(&mut app, "/fast @alice"), "@alice: fast mode is off. Its next turn runs at the standard speed.");
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice fable high\n"));
    assert_eq!(say(&mut app, "/fast @alice off"), "@alice: fast mode is already off");
}

#[test]
fn fast_mode_that_does_not_go_on_says_why_and_changes_nothing() {
    let (mut app, _dir) = app();
    // no model picked and none said yet
    assert_eq!(say(&mut app, "/fast @alice"), "@alice: fast mode does not go on. Its model is not known before its first turn. Pick one with /model first.");
    // said by its program: the model it resolves to, not the alias
    app.agents[0].init = Some(Init { model: "claude-opus-5-6".into(), ..Init::default() });
    let opus = "@alice: fast mode does not go on. claude-opus-5-6 has no fast mode in Claude Code. Switch to fable with /model first.";
    assert_eq!(say(&mut app, "/fast @alice"), opus);
    app.agents[0].init = None;
    say(&mut app, "/model @alice opus");
    assert_eq!(say(&mut app, "/fast @alice"), opus);
    assert_eq!(app.agents[0].model.as_deref(), Some("opus"), "the model stays");
    say(&mut app, "/model @alice fable");
    assert_eq!(say(&mut app, "/ultrafast @alice"), "@alice: ultrafast mode does not go on. Claude Code has no ultrafast mode. Use /fast.");
    assert_eq!(say(&mut app, "/fast @alice now"), "/fast @alice now: not one of on, off");
    for line in ["/fast", "/fast @carol", "/ultrafast @carol"] {
        assert!(say(&mut app, line).contains("@name [on|off]: turn "), "{line}");
    }
    app.agents[0].harness = harness::Kind::Antigravity;
    app.agents[0].model = Some("google/gemini-4-hydrogen".into());
    let said = say(&mut app, "/fast @alice");
    assert!(said.contains("has no fast mode in Collab. Switch to another model with /model first."), "{said}");
    assert_eq!(app.agents[0].speed, None);
}

#[test]
fn fast_mode_ends_with_a_model_that_has_none() {
    let (mut app, _dir) = app();
    say(&mut app, "/model @alice fable");
    say(&mut app, "/fast @alice");
    let said = say(&mut app, "/model @alice opus");
    assert_eq!(
        said,
        "@alice now runs on anthropic/opus; its prompt cache starts cold. \
         Its fast mode is off: claude-opus-5-6 has no fast mode in Claude Code. Switch to fable with /model first."
    );
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice opus -\n"));
}

/// A program that takes no setting, as one whose channel closed.
struct Closed;

impl harness::Harness for Closed {
    fn send(&mut self, _: &str, _: &harness::Turn) -> std::io::Result<()> {
        Ok(())
    }
    fn compact(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn set_model(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Err(std::io::Error::other("the member has ended"))
    }
    fn set_effort(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Err(std::io::Error::other("the member has ended"))
    }
    fn set_speed(&mut self, _: Option<Speed>) -> std::io::Result<()> {
        Err(std::io::Error::other("the member has ended"))
    }
    fn set_mode(&mut self, _: &str) -> std::io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, _: &str, _: harness::Answer) -> std::io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// A switch said to have failed is not the next start's: no paid mode, no
/// model and no effort comes on by a restart.
#[test]
fn fast_mode_a_program_did_not_take_is_not_kept_for_its_next_start() {
    let (mut app, _dir) = app();
    say(&mut app, "/model @alice fable");
    say(&mut app, "/effort @alice low");
    app.agents[0].run_on(Box::new(Closed));
    app.agents[0].init = Some(Init { model: "claude-fable-5-2".into(), ..Init::default() });
    assert_eq!(say(&mut app, "/fast @alice"), "could not switch @alice's speed: the member has ended");
    assert_eq!((app.agents[0].speed, app.agents[0].speed_due), (None, false));
    assert_eq!(kept(&app), "alice fable low\n");
    assert_eq!(say(&mut app, "/effort @alice high"), "could not switch @alice's effort: the member has ended");
    assert_eq!((app.agents[0].effort.as_deref(), kept(&app).as_str()), (Some("low"), "alice fable low\n"));

    // on: a model with no such mode, not taken, leaves both as they were
    app.agents[0].kill();
    say(&mut app, "/fast @alice");
    app.agents[0].run_on(Box::new(Closed));
    app.agents[0].init = Some(Init { model: "claude-fable-5-2".into(), ..Init::default() });
    assert_eq!(say(&mut app, "/model @alice opus"), "could not switch @alice's model: the member has ended");
    assert_eq!((app.agents[0].model.as_deref(), app.agents[0].speed), (Some("fable"), Some(Speed::Fast)));
    assert_eq!(app.agents[0].init.as_ref().unwrap().model, "claude-fable-5-2");
    assert_eq!(kept(&app), "alice fable low fast\n");

    // off is kept, taken or not
    assert_eq!(say(&mut app, "/fast @alice off"), "could not switch @alice's speed: the member has ended. The mode is off from its next start");
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice fable low\n"));
}

/// Two members on one alias can run two versions of it: each one's own
/// program says which.
#[test]
fn fast_mode_follows_the_member_s_own_version_of_an_alias() {
    let (mut app, _dir) = app();
    let runs = |model: &str| Some(Init { model: model.into(), ..Init::default() });
    say(&mut app, "/model @alice opus");
    say(&mut app, "/model @bob opus");
    (app.agents[0].init, app.agents[1].init) = (runs("claude-opus-5-5"), runs("claude-opus-5-6"));
    let refused = "@bob: fast mode does not go on. claude-opus-5-6 has no fast mode in Claude Code. Switch to fable with /model first.";
    assert_eq!(say(&mut app, "/fast @bob"), refused);
    // bob said none yet: the version collab knows, not alice's
    app.agents[1].init = None;
    assert_eq!(say(&mut app, "/fast @bob"), refused);
    assert!(say(&mut app, "/fast @alice").contains("fast mode is on"));
    assert_eq!((app.agents[0].speed, app.agents[1].speed), (Some(Speed::Fast), None));

    // from the version with the mode to the alias, with no turn between:
    // what the last turn ran on does not answer for the next
    say(&mut app, "/model @alice claude-opus-5-5");
    app.agents[0].init = runs("claude-opus-5-5");
    assert_eq!(app.agents[0].speed, Some(Speed::Fast));
    let said = say(&mut app, "/model @alice opus");
    assert!(said.contains("Its fast mode is off: claude-opus-5-6 has no fast mode"), "{said}");
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice opus -\nbob opus -\n"));
}

/// Claude Code takes the setting and can still answer at the standard
/// speed: its record of the turn has the last word.
#[test]
fn fast_mode_a_turn_did_not_have_goes_off_with_one_line() {
    let init = |not_fast: Option<&str>| AgentEvent::Init(Init { model: "claude-fable-5-2".into(), not_fast: not_fast.map(str::to_owned), ..Init::default() });
    let told = |app: &App| app.entries.iter().filter(|e| e.text.contains("fast mode is off")).map(|e| e.text.clone()).collect::<Vec<_>>();
    for at_the_end in [false, true] {
        let (mut app, _dir) = app();
        // a member with no mode is not told of it
        app.agent_event(0, init(Some("off")));
        app.agent_event(0, AgentEvent::NotFast("off".into()));
        assert!(told(&app).is_empty());
        say(&mut app, "/model @alice fable");
        // on while a turn runs: that turn still says off, and it stays
        app.agents[0].status = Status::Working;
        say(&mut app, "/fast @alice");
        app.agent_event(0, AgentEvent::NotFast("off".into()));
        assert_eq!(app.agents[0].speed, Some(Speed::Fast));
        app.agents[0].on_turn_end(None, 0);
        app.agent_event(0, init(None));
        assert_eq!(app.agents[0].speed, Some(Speed::Fast));
        if at_the_end {
            app.agent_event(0, AgentEvent::NotFast("cooldown".into()));
        }
        app.agent_event(0, init(Some("sdk_opt_in_required")));
        let why = if at_the_end { "cooldown" } else { "sdk_opt_in_required" };
        assert_eq!(told(&app), [format!("@alice: fast mode is off. Claude Code ran its turn at the standard speed ({why}). /fast @alice tries again.")]);
        assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice fable -\n"));
    }
}

#[test]
fn fast_mode_of_an_openai_member_follows_the_plan_s_list_and_the_api_s_prices() {
    use harness::openai::models::{self, Model};
    let (mut app, _dir) = app();
    let home = tempfile::tempdir().unwrap();
    harness::openai::oauth::sign_in_fake(home.path());
    models::HOME.set(Some(home.path().to_owned()));
    // the kept list is read again only when its file time changes: each list
    // gets its own, as two writes can fall in one step of the machine's clock
    let mut at = std::time::SystemTime::now();
    let mut list = |tiers: Option<&[&str]>| {
        let model = |slug: &str| Model {
            slug: slug.into(),
            display_name: slug.into(),
            window: None,
            priority: None,
            tiers: tiers.map(|t| t.iter().map(|&t| t.to_owned()).collect()),
            effort_updates: Some(false),
        };
        let path = home.path().join(models::FILE);
        std::fs::write(&path, serde_json::to_vec(&["gpt-6.2-sol", "gpt-fixture"].map(model)).unwrap()).unwrap();
        at += std::time::Duration::from_secs(1);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(at).unwrap();
    };
    // a list an older collab kept says no tiers: not known, and no refusal
    // for good
    list(None);
    say(&mut app, "/model @alice openai/gpt-6.2-sol");
    let said = say(&mut app, "/fast @alice");
    assert!(said.contains("does not go on. Collab does not know yet if the ChatGPT plan has fast mode for gpt-6.2-sol."), "{said}");
    list(Some(&["priority"]));
    let said = say(&mut app, "/ultrafast @alice");
    assert!(said.contains("does not go on. The ChatGPT plan lists no ultrafast mode for gpt-6.2-sol."), "{said}");
    assert_eq!(say(&mut app, "/fast @alice"), "@alice: fast mode is on from its next turn; fast turns can use more of the ChatGPT plan's limits.");
    // one mode takes the other's place
    list(Some(&["priority", "ultrafast"]));
    say(&mut app, "/ultrafast @alice");
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (Some(Speed::Ultrafast), "alice openai/gpt-6.2-sol - ultrafast\n"));
    assert_eq!(members_panel(&mut app).matches(" · ultrafast").count(), 2);
    say(&mut app, "/fast @alice");
    assert_eq!(app.agents[0].speed, Some(Speed::Fast));
    // the plan's next list has none: off, said once
    list(None);
    app.unfit_speeds();
    say(&mut app, "/model @alice openai/gpt-6.2-sol");
    assert_eq!(app.agents[0].speed, Some(Speed::Fast), "a list that does not say keeps it on the same model");
    // another model has to be known to take it: off, in the answer and the file
    let said = say(&mut app, "/model @alice openai/gpt-fixture");
    assert!(said.contains(". Its fast mode is off: Collab does not know yet if the ChatGPT plan has fast mode for gpt-fixture."), "{said}");
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice openai/gpt-fixture -\n"));
    // from Claude too, where the mode was on
    say(&mut app, "/model @alice fable");
    assert!(say(&mut app, "/fast @alice").contains("fast mode is on"));
    let said = say(&mut app, "/model @alice openai/gpt-6.2-sol");
    assert!(said.contains(". Its fast mode is off: Collab does not know yet"), "{said}");
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice openai/gpt-6.2-sol -\n"));
    list(Some(&["priority"]));
    say(&mut app, "/fast @alice");
    assert_eq!(app.agents[0].speed, Some(Speed::Fast));
    list(Some(&[]));
    app.unfit_speeds();
    app.unfit_speeds();
    let off = "@alice: Its fast mode is off: The ChatGPT plan lists no fast mode for gpt-6.2-sol. Switch to another model with /model first.";
    assert_eq!(app.entries.iter().filter(|e| e.text == off).count(), 1);
    assert_eq!((app.agents[0].speed, kept(&app).as_str()), (None, "alice openai/gpt-6.2-sol -\n"));

    // the API's by the prices known
    app.hub.api_spend.select_api(true);
    assert_eq!(say(&mut app, "/fast @alice"), "@alice: fast mode is on from its next turn; fast requests cost 2 times the standard API price.");
    let said = say(&mut app, "/model @alice openai/gpt-fixture");
    assert!(
        said.ends_with("Its fast mode is off: Collab knows no fast price for gpt-fixture on the API. Switch to another model with /model first."),
        "{said}"
    );
}
