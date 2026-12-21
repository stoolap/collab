use super::*;

mod decisions;
mod instance;
pub use decisions::{Decisions, FirstCommitDecision, FirstCommitMissing, NeedsDecision, SetupDecision, TrustDecision, TrustItem, TrustReview, TrustRow};
pub(super) use instance::StatusFeed;
pub use instance::{Control, FileEvent, Instance, Outcome, Prepared, ProjectStatus, Screen as InstanceScreen, StatusEvent, WaitKind, Waiting};

pub struct BrowserOptions {
    pub headless: bool,
    pub expected_restart: bool,
    pub allowed: Option<crate::web::AllowedOrigin>,
    pub port: Option<u16>,
}

enum Screen {
    /// No terminal, Tern or HTTP server: the embedding app attaches the screen.
    Plain(WebScreenInbox),
    Browser {
        headless: bool,
        expected_restart: bool,
        allowed: Option<crate::web::AllowedOrigin>,
        port: Option<u16>,
    },
}

/// The terminal screen serves no web page, so its options are refused.
fn tern_only(screen: &Screen, serves: bool) -> io::Result<()> {
    let Screen::Browser { allowed, port, .. } = screen else { return Ok(()) };
    let option = if serves {
        None
    } else if allowed.is_some() {
        Some("--allow-origin")
    } else if port.is_some() {
        Some("--port")
    } else {
        None
    };
    option.map_or(Ok(()), |option| Err(io::Error::other(format!("Use {option} in Tern or with collab web serve."))))
}

#[test]
fn the_terminal_screen_refuses_web_page_options() {
    let browser = |allowed: Option<&str>, port| Screen::Browser {
        headless: false,
        expected_restart: false,
        allowed: allowed.map(|origin| crate::web::AllowedOrigin::parse(origin).unwrap()),
        port,
    };
    let refused = |screen, serves| tern_only(&screen, serves).err().map(|e| e.to_string());
    assert_eq!(refused(browser(None, Some(8080)), false).as_deref(), Some("Use --port in Tern or with collab web serve."));
    assert_eq!(refused(browser(Some("https://collab.example.com"), None), false).as_deref(), Some("Use --allow-origin in Tern or with collab web serve."));
    assert_eq!(refused(browser(None, Some(8080)), true), None);
    assert_eq!(refused(browser(Some("https://collab.example.com"), Some(8080)), true), None);
    assert_eq!(refused(browser(None, None), false), None);
    assert_eq!(refused(Screen::Plain(WebScreenInbox::default()), false), None);
}

/// A started group whose screen loop has not run yet.
struct Started {
    app: App,
    rx: mpsc::Receiver<Ev>,
    tsp: Option<tern_sdk::Session<tsp::Msg>>,
    wire: Option<tsp::Frames>,
    web: Option<WebScreenInbox>,
    starting: Starting,
    update: Option<crate::update::Background>,
    headless: bool,
}

/// Run the startup decisions and start the runtime. None: a decision ended
/// the start. `control` receives the screen loop's events.
fn begin(
    paths: Paths,
    names: Vec<String>,
    mut opts: Options,
    setup: bool,
    screen: Screen,
    mut input: decisions::Input<'_>,
    control: &Control,
) -> io::Result<Option<Started>> {
    let headless = matches!(screen, Screen::Plain(_) | Screen::Browser { headless: true, .. });
    let (mut tsp, wire) = if headless { (None, None) } else { tsp::connect_counted().unzip() };
    tern_only(&screen, headless || tsp.is_some())?;
    if let Screen::Browser { allowed: Some(origin), .. } = &screen {
        eprintln!("HTTPS origin enabled: {}. A paired tab can read and write project files and approve tool calls.", origin.as_str());
    }
    let headless = tsp.is_none() && headless;
    let start = input.setup(&paths, setup, tsp.as_mut())?;
    let exit = |tsp: Option<tern_sdk::Session<tsp::Msg>>| {
        if let Some(session) = tsp {
            session.close().map_err(io::Error::other)?;
        }
        Ok(None)
    };
    if matches!(start, SetupDecision::Exit) {
        return exit(tsp);
    }
    let stop = control.start_stop();
    input.check_stop()?;
    let owner = server::ProjectOwner::acquire(&paths)?;
    input.check_stop()?;
    let restart = match &screen {
        Screen::Browser { expected_restart, .. } => crate::web::take_restart(&paths.data, *expected_restart)?,
        Screen::Plain(_) => None,
    };
    let use_setup = setup::needed(&paths, setup);
    // before workdir places the first member
    if !input.first_commit(&paths, tsp.as_mut())? || !input.trust(&paths, tsp.as_mut())? {
        return exit(tsp);
    }
    if use_setup {
        setup::apply(&paths, &names, start)?;
    }
    opts.name = std::fs::read_to_string(paths.data.join(NAME_FILE)).ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
    let project_control = matches!(&screen, Screen::Plain(_)).then(|| control.clone());
    let (hub, server) = server::start_owned(&paths, owner, Some(stop), project_control.as_ref().map(Control::worker_panic))?;
    let _log = server.log.enter();
    // a start that fails from here closes the database too
    let starting = Starting(Some(server));
    // the kept credential's route, so a restored card has its model's
    // window on that route before its first turn
    let account = Provider::group_account();
    account.settle_route(&hub);
    let route = if hub.api_spend.is_api() { harness::provider::Route::Api } else { harness::provider::Route::Plan };
    opts.hub = Some(hub.clone());
    let (tx, rx) = mpsc::channel::<Ev>();
    control.listen(tx.clone());
    let (link, web, local_files) = match screen {
        Screen::Plain(web) => {
            control.prepare_files(&paths)?;
            (None, Some(web), control.project_files().map(|_| control.clone()))
        }
        Screen::Browser { allowed, port, .. } if headless || tsp.is_some() => {
            let start = headless || restart.is_some();
            let mut link = browser_link::Link::new(headless, restart);
            link.allowed = allowed;
            link.port = port;
            if start {
                link.request(&paths.data, Some(tx.clone()))?;
            }
            let web = link.inbox.clone();
            (Some(link), Some(web), None)
        }
        _ => (None, None, None),
    };

    let mut event_workers = EventWorkers::default();
    let (post_tx, post_rx) = mpsc::channel::<Posted>();
    hub.set_listener(post_tx);
    // a unit test never reads the person's own MCP settings
    if !cfg!(test)
        && let Ok(dir) = crate::settings_paths::mcp_directory()
    {
        hub.set_mcp(dir);
    }
    event_workers.forward(post_rx, tx.clone(), Ev::Post)?;
    let (redraw_tx, redraw_rx) = mpsc::channel::<()>();
    hub.set_redraw(redraw_tx);
    event_workers.forward(redraw_rx, tx.clone(), |()| Ev::Redraw)?;
    let (agent_tx, agent_rx) = mpsc::channel::<(usize, AgentEvent)>();
    event_workers.forward(agent_rx, tx.clone(), |(i, e)| Ev::Agent(i, e))?;
    let (mcp_tx, mcp_rx) = mpsc::channel();
    hub.set_forwarded(mcp_tx, opts.permission_mode.as_deref() == Some("plan"));
    event_workers.forward(mcp_rx, tx.clone(), |(name, card)| Ev::Forwarded(name, card))?;

    // in tern the session reads the keys
    let light = if tsp.is_none() && !headless {
        // asked before the keys' reader starts, which would take the answer
        let light = light_ground();
        read_keys(tx.clone())?;
        light
    } else {
        false
    };
    event_workers.watch_sign_in(tx.clone(), SIGN_EVERY, move || (account.changed_at(), account.key_changed_at()))?;
    // a newer release, installed in the background, hourly till one is:
    // the restart seg then offers it
    let update = crate::update::automatic()
        .then(|| {
            let hub = Arc::downgrade(&hub);
            crate::update::Background::start(move || hub.upgrade().is_none_or(|hub| hub.is_stopping()))
        })
        .transpose()?;

    if !hub.pr_main_flow {
        worktree::main_tree(&paths);
    }
    // a /rename collab stopped in, finished: the members read before it
    // under their new names
    let renamed = finish_rename(&paths, &hub)?;
    hub.load_api_spend().map_err(io::Error::other)?;
    // the roles the person set, under the names after it
    load_roles(&paths, &hub);
    let names: Vec<String> = names.into_iter().map(|n| renamed.as_ref().filter(|(old, _)| *old == n).map_or(n, |(_, new)| new.clone())).collect();
    let mut moved = Vec::new();
    let agents: Vec<Agent> = names
        .iter()
        .map(|n| {
            let (agent, moves) = kept_agent(&paths, &hub, &opts, route, n);
            if moves {
                let model = agent.model.as_deref().or(opts.model.as_deref()).unwrap_or("default");
                moved.push(format!("@{n} now runs on {}; it starts a new conversation there", shown(model)));
            }
            agent
        })
        .collect();
    // only a member going on with its session: a new one's table is not it
    let resumed: Vec<String> = agents.iter().filter(|a| a.session.is_some()).map(|a| a.name.clone()).collect();
    let usages = kept_usages(&paths, &resumed);
    let day_db = hub.read(crate::store::Session::database);
    let mut surface = tsp::State::default();
    surface.day_history = tsp::member_day::History::seed(&day_db, chrono::Utc::now().timestamp_millis()).unwrap_or_else(|e| {
        crate::log!("collab: reading member of the day: {e}");
        Default::default()
    });
    let close_screen = close_screen::State { openai_before: hub.api_spend.group().api, ..Default::default() };
    let merged = tx.clone();
    let merges = server::Merges::start(hub.clone(), paths.clone(), server::MERGE_TIME, move |news| {
        let _ = merged.send(Ev::Merge(news));
    })?;
    let mut app = App {
        hub,
        paths,
        opts,
        agents,
        member_palette: HashMap::new(),
        entries: Vec::new(),
        inbox_history: Default::default(),
        next_entry_serial: 0,
        tools: HashMap::new(),
        ask_calls: HashMap::new(),
        denied: HashSet::new(),
        shells: Vec::new(),
        shell_workers: HashMap::new(),
        commands: commands::State::with_web(link, local_files),
        asks: VecDeque::new(),
        ask_log: Default::default(),
        sign_in: None,
        in_tern: tsp.is_some(),
        light,
        other_endpoints: None,
        turns: vec![(false, None); names.len()],
        runs: vec![None; names.len()],
        live: vec![None; names.len()],
        live_masks: (0..names.len()).map(|_| Default::default()).collect(),
        thoughts: (0..names.len()).map(|_| Default::default()).collect(),
        input: Prompt::default(),
        terminal_hint: None,
        sel: None,
        detail: None,
        panel: None,
        crew: None,
        spend_detail: None,
        spend: spend::State::new(),
        tape: false,
        peek: None,
        panel_end: std::cell::Cell::new(0),
        layout: Default::default(),
        lift: std::cell::Cell::new(0),
        pick: 0,
        filter: Filter::All,
        quit: false,
        close_screen,
        restart: false,
        pasted: Vec::new(),
        sent: Vec::new(),
        searching: None,
        tx: Some(tx.clone()),
        finished: None,
        building: false,
        branches: HashMap::new(),
        head: String::new(),
        surface,
        reviews: Vec::new(),
        diff: None,
        notes: Vec::new(),
        noting: None,
        plan: None,
        log: None,
        branch_pick: String::new(),
        review: Default::default(),
        copy_pick: String::new(),
        usages,
        context_pick: String::new(),
        member_command: None,
        mcp_cut: HashMap::new(),
        merges: Some(merges),
        events: Default::default(),
        limits: Vec::new(),
        days: Vec::new(),
        rewind_pick: String::new(),
        rewind_ask: None,
        steps: String::new(),
        watched: HashMap::new(),
        job_reader: None,
        job_readouts: HashMap::new(),
        completed_jobs: HashMap::new(),
        reading: None,
        ghosts: Vec::new(),
        titles: HashMap::new(),
        settled: HashSet::new(),
        put_off: HashSet::new(),
        poll_at: (0, 0),
        questions: Vec::new(),
        question_drafts: question::State::default(),
        delivery: delivery::State::new(agent_tx),
        checked: None,
        rules_said: Ok(Vec::new()),
        clear_reads: None,
        unread: Vec::new(),
        opened: Vec::new(),
        tern: false,
        asked: None,
        waiting: false,
        held: Vec::new(),
        paused: false,
        signed_out: false,
        sign_stamp: (None, false, false),
        picker: Default::default(),
        logout_stop: Arc::new(AtomicBool::new(false)),
        project_check: Default::default(),
        phases: Default::default(),
        delegated: Default::default(),
        gh_refs: Default::default(),
        preview: Default::default(),
        recap: recap::State::from_env(),
        event_workers,
        project_control,
        status_feed: Default::default(),
    };
    // a new group's rules, the corrections said most often; the person's
    // own edits stay
    let rules = app.paths.data.join(crate::rules::FILE);
    if !rules.exists() {
        let _ = std::fs::write(&rules, crate::rules::DEFAULT);
    }
    // what was being written when collab restarted
    let draft = app.paths.data.join(DRAFT_FILE);
    if let Ok(text) = std::fs::read_to_string(&draft) {
        app.input.set(text);
        let _ = std::fs::remove_file(&draft);
    }
    // after a restart the rule says it, not the intro again
    if !app.replay() {
        app.info(format!(
            "collab for {}. Members: {}. They start on their first message: {}. /help lists the commands.",
            app.paths.root.display(),
            names.iter().map(|n| format!("@{n}")).collect::<Vec<_>>().join(", "),
            app.wakes()
        ));
    }
    for note in moved {
        app.info(note);
    }
    // the first start on a newer release: its notes, once
    let version = app.paths.data.join(VERSION_FILE);
    if let Some((head, notes)) = std::fs::read_to_string(&version).ok().and_then(|last| crate::update::news(&last, crate::update::notes)) {
        app.update_notice("news", head, notes);
    }
    let _ = std::fs::write(&version, env!("CARGO_PKG_VERSION"));
    app.read_days();
    app.load_project_check(false);
    app.reclaim();
    // a large group history: said once a start, to the person alone, not
    // to the members
    match app.hub.read(|s| s.message_count()) {
        Ok(n) => many_messages(n).into_iter().for_each(|l| app.info(l)),
        Err(e) => crate::log!("collab: the messages' count: {e}"),
    }
    // the codex wrapper's members run on OpenAI, before any starts
    app.move_to_openai();
    app.keep_start_model();
    app.refresh_others();
    // a poll waits on the person's vote too
    app.hub.set_person(&app.opts.human);
    app.sync_roster();
    app.refresh_questions();
    if let Err(e) = server::recover_task_waits(&app.hub, &app.paths.root) {
        app.error(format!("could not recover task waits: {e}"));
    }
    // what members were told while a restart waited
    let wakes = app.paths.data.join(WAKES_FILE);
    let mut told: Vec<(String, i64, String)> =
        std::fs::read_to_string(&wakes).map(|text| text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default();
    app.unread_wakes(&mut told);
    app.recover_question_answers(&mut told);
    app.recover_member_plans(&mut told);
    let _ = std::fs::remove_file(&wakes);
    let restarted = app.paths.data.join(RESTARTED_FILE);
    let asked = std::fs::read_to_string(&restarted).ok();
    let _ = std::fs::remove_file(&restarted);
    let waking: Vec<&str> = told.iter().map(|(n, ..)| n.as_str()).collect();
    // signed out before this start: the OpenAI members wait
    app.sign_state();
    // read the external model catalog once in the background so the first
    // picker frame already has its rows
    app.query_external_models();
    app.refresh_antigravity_quota();
    app.resume_held(asked.as_deref(), &waking);
    for (name, about, msg) in told {
        if let Some(i) = agents::find(&app.agents, &name) {
            app.tell(i, about, msg);
        }
    }
    Ok(Some(Started { app, rx, tsp, wire, web, starting, update, headless }))
}

impl Started {
    /// Run the screen loop on this thread, then close the group as today.
    fn run(self, resume: Option<&ResumeToken>) -> io::Result<(bool, Option<crate::web::RestartGuard>)> {
        let log = self.starting.0.as_ref().map(|server| server.log.clone());
        let _log = log.as_ref().map(|log| log.enter());
        let Self { mut app, rx, tsp, wire, web, mut starting, update, headless } = self;
        // the terminal's own title comes back on leaving, in tern too
        if !headless {
            let _ = io::stdout().write_all(b"\x1b[22;0t");
        }
        let server = &mut starting.0;
        let mut forced = false;
        let project = app.project_control.clone();
        let result = if web.is_some() {
            app.surface.wire = wire.unwrap_or_default();
            let run = || app.run_tsp_screens(tsp, web, rx, server, &mut forced, resume);
            match &project {
                Some(control) => control.runtime(run),
                None => run(),
            }
        } else if let Some(session) = tsp {
            app.surface.wire = wire.unwrap_or_default();
            app.run_tsp(session, rx, server, &mut forced, resume)
        } else {
            let mut term = ratatui::init();
            // a paste arrives whole, not as keys that would send each line; a
            // click reaches the buttons, as tern's do (Shift+drag still
            // selects), unless COLLAB_MOUSE=0 leaves the mouse to the terminal (poll 20)
            let mouse = mouse::capture();
            let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableBracketedPaste);
            if mouse {
                let _ = crossterm::execute!(io::stdout(), crossterm::event::EnableMouseCapture);
            }
            let result = app.run(&mut term, &rx).and_then(|()| app.close_term(&mut term, &rx, server, &mut forced));
            if mouse {
                let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableMouseCapture);
            }
            let _ = crossterm::execute!(io::stdout(), crossterm::event::DisableBracketedPaste);
            ratatui::restore();
            if app.close_screen.confirmed && !app.restart {
                let mut out = io::stdout().lock();
                let _ = writeln!(
                    out,
                    "{}",
                    if forced {
                        "Collab exited without waiting."
                    } else if result.is_ok() && !app.close_screen.steps.iter().filter_map(|(_, o)| *o).any(close_screen::Outcome::failed) {
                        "Collab closed."
                    } else {
                        "Collab could not close cleanly."
                    }
                );
                for line in app.close_summary().usage {
                    let _ = writeln!(out, "  {line}");
                }
                for &(step, outcome) in &app.close_screen.steps {
                    if let Some(outcome) = outcome {
                        let _ = writeln!(out, "  {}", outcome.line(step));
                    }
                }
            }
            result
        };
        if !headless {
            let _ = io::stdout().write_all(b"\x1b[23;0t");
            let _ = io::stdout().flush();
        }
        // An input or rendering error may leave through a different path.
        let result = if let Some(server) = server.take() {
            let close = app.begin_close(server).and_then(|closing| closing.wait_project(project.as_ref()));
            if close.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::TimedOut) { close } else { result.and(close) }
        } else {
            result
        };
        if forced {
            // The terminal is already restored and the restart marker is not set.
            exit_without_waiting();
        }
        drop(update);
        if result.is_ok() && app.restart && project.as_ref().is_none_or(|control| control.failure().is_none()) {
            let _ = std::fs::write(app.paths.data.join(RESTARTED_FILE), app.asked.as_deref().unwrap_or_default());
            worktree::clean_builds(&app.paths, worktree::BUILD_LIMIT);
            let web = app.commands.web.take().map(|link| link.handoff(&app.paths.data)).transpose()?.flatten();
            return Ok((true, web));
        }
        result.map(|()| (false, None))
    }
}
