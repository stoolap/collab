use super::*;

/// The node kinds of Tern's element pages (`tern docs elements/*`): their
/// `.sf-<kind>` classes are stable hooks (`tern docs styles/index`).
const TERN_KINDS: &[&str] = &[
    "agent",
    "ansi",
    "attachment",
    "avatar",
    "avatars",
    "badge",
    "block",
    "breadcrumb",
    "button",
    "buttons",
    "calendar",
    "card",
    "carousel",
    "chart",
    "checklist",
    "code",
    "col",
    "date",
    "diff",
    "doc",
    "editor",
    "effort",
    "el",
    "elapsed",
    "empty",
    "field",
    "icon",
    "image",
    "input",
    "item",
    "json",
    "kbd",
    "kv",
    "list",
    "math",
    "md",
    "media",
    "menu",
    "menubar",
    "message",
    "meter",
    "nav",
    "otp",
    "overlay",
    "pager",
    "picker",
    "prefs",
    "progress",
    "questions",
    "rate",
    "row",
    "rows",
    "rule",
    "scroll",
    "section",
    "seg",
    "select",
    "shell",
    "shimmer",
    "skeleton",
    "slider",
    "spacer",
    "spinner",
    "split",
    "stacktrace",
    "stats",
    "status",
    "suggestions",
    "switch",
    "table",
    "tabs",
    "text",
    "toast",
    "tool",
    "trace",
    "tree",
    "web",
];

fn without_css_comments(sheet: &str) -> String {
    sheet.split("/*").enumerate().map(|(i, s)| if i == 0 { s } else { s.split_once("*/").map_or("", |(_, r)| r) }).collect()
}

/// The rules of `sheet` whose selector names a class of Tern's: those with
/// one Tern says may change (its kinds' inner parts and state classes) or
/// does not document, then those with its stable `.sf-<kind>` hooks alone.
fn tern_classes(sheet: &str) -> (usize, usize) {
    let (mut fragile, mut stable) = (0, 0);
    // comments name classes too (".q-*"): they are no selector
    let text = without_css_comments(sheet);
    let mut rest = text.as_str();
    while let Some(open) = rest.find('{') {
        // a selector runs from the end of the rule before it to its brace, over as many lines as it takes
        let selector = rest[..open].rsplit('}').next().unwrap_or_default();
        rest = &rest[open + 1..];
        // an at-rule's own rules follow inside its brace
        if selector.trim_start().starts_with('@') {
            continue;
        }
        rest = rest.split_once('}').map_or("", |(_, r)| r);
        // attribute values ('collab.choice') are not classes
        let bare: String = selector.split('\'').step_by(2).collect();
        // a class starts with a letter: "0.5" is no class
        let classes: Vec<&str> = bare
            .split('.')
            .skip(1)
            .map(|c| c.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')).next().unwrap_or_default())
            .filter(|c| c.starts_with(|ch: char| ch.is_ascii_alphabetic()))
            .collect();
        let stable_hook = |c: &str| c == "sf" || c.strip_prefix("sf-").is_some_and(|k| TERN_KINDS.contains(&k));
        if classes.iter().any(|c| !stable_hook(c)) {
            fragile += 1;
        } else if !classes.is_empty() {
            stable += 1;
        }
    }
    (fragile, stable)
}

/// Keep to Tern's stable hooks. Two rules are exempt, as Tern has no stable
/// hook for either: one moves the small corner beside the avatar, one lets
/// a long command scroll over its answers. A node of ours for the command
/// would be under the answers: Tern draws the approval panel over the body.
#[test]
fn collab_css_writes_no_new_rule_on_tern_s_inner_classes() {
    let avatar_corner =
        ".sf-message:not(.cb-message)[data-variant='bubble'][data-side='start'].has-av:not(.continued) > .sf-msg-body { border-radius: 6px 18px 18px; }";
    let command = "\n[data-role='collab.ask.command'] .sf-tool-ask.card > .sf-tool-ask-text { ";
    assert!(SHEET.contains(avatar_corner) && SHEET.contains(command), "only the avatar corner and the command to allow are exempt");
    assert_eq!(tern_classes(SHEET), (2, 13), "a rule on a Tern class came or went: lower the count when one goes");
    // a rule on an inner part counts, as one on a stable hook alone does
    assert_eq!(tern_classes(".sf-tray-card[data-role='a.b'] { top: 0; }\n.sf-message[data-side='end'] { top: 0; }\n"), (1, 1));
    assert_eq!(tern_classes("@media (x) { .sf-tool .sf-tool-head { top: 0; } }\n[data-role='omp.tray.tail'] { top: 0; }\n"), (1, 0));
    // a selector list broken over lines is one rule; a comment is none
    assert_eq!(tern_classes("/* .q-pick */\n.sf-tray-card,\n[data-role='a'] { top: 0; }\n"), (1, 0));
}

/// `tern docs styles/variables` lists the readable theme tokens. The message
/// fill is documented in `elements/work`, and `--tc` under `styles` → Tones.
/// The live web page supplies `--collab-brand`. Tern uses the logo's fallback.
fn undocumented_css_variables(sheet: &str) -> (Vec<String>, Vec<String>) {
    const READ: &[&str] =
        &["accent", "bg-2", "bg-4", "bg-6", "live", "ok", "sf-c-accent", "sf-c-error", "sf-c-muted", "sf-c-success", "sf-c-warning", "t1", "t2", "tc", "warn"];
    const WRITE: &[&str] = &["msg-bubble", "omp-syntaxFunction", "omp-syntaxKeyword", "omp-syntaxNumber", "omp-syntaxString", "omp-syntaxType"];
    // These web text roles do not exist in Tern. Preserve the original Tern values.
    const WEB_FALLBACKS: &[(&str, &str)] =
        &[("theme-detail-size", "13px"), ("theme-detail-line", "inherit"), ("theme-badge-size", "12px"), ("theme-badge-line", "inherit")];
    let local = |name: &str| name.starts_with("collab-");
    let text = without_css_comments(sheet);
    let mut reads = Vec::new();
    let mut writes = Vec::new();
    let mut defined = Vec::new();
    for (i, _) in text.match_indices("--") {
        let suffix = &text[i + 2..];
        let name = suffix.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')).next().unwrap_or_default();
        if let Some(before) = text[..i].trim_end().strip_suffix("var(") {
            if let Some((_, fallback)) = WEB_FALLBACKS.iter().find(|(web, _)| *web == name)
                && suffix[name.len()..].trim_start().strip_prefix(',').and_then(|tail| tail.split_once(')')).is_some_and(|(value, _)| value.trim() == *fallback)
            {
                continue;
            }
            // These two old tokens may only follow their 0.9.57 replacements.
            let replacement = match name {
                "card" => "var(--bg-4",
                "page" => "var(--bg-2",
                _ => "",
            };
            if replacement.is_empty() || !before.trim_end().strip_suffix(',').is_some_and(|first| first.trim_end().ends_with(replacement)) {
                reads.push(name);
            }
        } else if suffix[name.len()..].trim_start().starts_with(':') {
            defined.push(name);
            if !local(name) && !WRITE.contains(&name) {
                writes.push(name.to_owned());
            }
        }
    }
    let reads = reads
        .into_iter()
        .filter(|n| !(*n == "collab-brand" || READ.contains(n) || WRITE.contains(n) || local(n) && defined.contains(n)))
        .map(str::to_owned)
        .collect();
    (reads, writes)
}

#[test]
fn collab_css_uses_documented_tern_variables() {
    assert_eq!(undocumented_css_variables(SHEET), (vec![], vec![]), "undocumented variable reads and writes");
    assert_eq!(
        undocumented_css_variables("a { x: var(--theme-detail-size); y: var(--theme-detail-line, 18px); z: var(--theme-badge-size, 12px); }"),
        (vec!["theme-detail-size".into(), "theme-detail-line".into()], vec![]),
    );
    assert_eq!(
        undocumented_css_variables("a { x: var(--bg-4, var(--card)); y: var(--bg-2, var(--page)); z: var(--card) var(--page); }"),
        (vec!["card".into(), "page".into()], vec![]),
    );
    assert_eq!(
        undocumented_css_variables(
            "/* var(--ignored); --ignored: 0 */ x { --collab-local: 0; --mystery: 1; color: var( --err, var(--t1)); x: var(--collab-local); }"
        ),
        (vec!["err".into()], vec!["mystery".into()]),
    );
}

#[test]
fn a_card_over_an_empty_session_hides_the_welcome_until_it_closes() {
    use crate::app::browser_link::{Link, Window};

    let mut app = app();
    app.info("collab for /r. Members: @alice.".into());
    let now = Instant::now();
    let welcome = |app: &App| app.local_tern_view(None, now).regions()[0].unwrap().child_nodes()[0].clone();
    let before = welcome(&app);
    assert_eq!((before.props()["role"].as_str(), before.props().get("hidden")), (Some("collab.welcome"), None));

    let mut link = Link::new(false, None);
    link.window = Some(Window::Invite { address: "http://127.0.0.1:1234/".into(), code: "123 456".into(), forwarding: None });
    app.commands.web = Some(link);
    let covered = welcome(&app);
    assert_eq!((covered.props()["role"].as_str(), covered.props()["hidden"].as_bool()), (Some("collab.welcome"), Some(true)));
    app.commands.web = None;
    assert_eq!(format!("{:?}", welcome(&app)), format!("{before:?}"));

    app.close_screen.confirming = true;
    assert_eq!(welcome(&app).props()["hidden"].as_bool(), Some(true));
    // the page dims the session behind a card
    let page = app.view_for_web(None, now, &[]);
    assert!(!page.regions()[0].unwrap().child_nodes()[0].props().contains_key("hidden"));

    // the first message ends the welcome, also behind a card
    app.entry("robin", None, Kind::Mine, "hello".into(), String::new());
    app.close_screen.confirming = false;
    assert!(!format!("{:?}", app.local_tern_view(None, now)).contains("collab.welcome"));
}

#[test]
fn escape_closes_the_browser_window_and_leaves_the_session_behind_it() {
    use crate::app::browser_link::{Link, Window};
    use crate::web::Cause;

    let mut app = app();
    app.input.set("a draft".into());
    app.commands.web = Some(Link::new(false, None));
    let escape = |app: &mut App| drop(app.tsp_input(Input::Key(Key::named("escape")), "s1", &mut true));
    let code = Window::Invite { address: "http://127.0.0.1:1234/".into(), code: "123 456".into(), forwarding: None };
    for window in [Window::Building, code, Window::Failed(Cause::PortInUse(8080))] {
        app.commands.web.as_mut().unwrap().window = Some(window);
        escape(&mut app);
        assert!(!app.browser_window());
        assert_eq!(app.input.text(), "a draft");
    }
    escape(&mut app);
    assert!(app.input.is_empty(), "without the window the key clears the draft");
}

#[test]
fn pairing_code_is_only_in_the_local_tern_view() {
    use crate::app::browser_link::{Link, Window};

    let mut app = app();
    let mut link = Link::new(false, None);
    link.window = Some(Window::Invite { address: "http://127.0.0.1:1234/".into(), code: "123 456".into(), forwarding: None });
    app.commands.web = Some(link);
    let now = Instant::now();
    assert!(format!("{:?}", app.local_tern_view(None, now)).contains("123 456"));
    assert!(!format!("{:?}", app.view_for_tern(None, now)).contains("123 456"));
    assert!(!format!("{:?}", app.hidden_view(None, None, now)).contains("123 456"));
    app.surface.browser = true;
    app.submit("/web");
    assert!(format!("{:?}", app.view_for_tern(None, now)).contains("This browser is connected."));
    assert!(!app.entries.iter().any(|entry| entry.text.contains("123 456") || entry.text.contains("This browser is connected.")));
    assert!(matches!(app.commands.web.as_ref().and_then(|link| link.window.as_ref()), Some(Window::Invite { .. })));
}
