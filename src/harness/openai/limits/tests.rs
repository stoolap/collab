use super::*;

#[test]
fn a_limit_reached_is_the_full_window_s() {
    let window = |used: u64, mins: u64| json!({"usedPercent": used, "windowDurationMins": mins, "resetsAt": 1});
    let status = |r: Value| limits(&r).into_iter().map(|l| l.status).collect::<Vec<_>>();
    let reached = |a, b| json!({"primary": window(a, 300), "secondary": window(b, 10080), "rateLimitReachedType": "rate_limit_reached"});
    assert_eq!(status(reached(100, 40)), ["rejected", "allowed"]);
    // none full (credits, a workspace's limit): each
    assert_eq!(status(reached(60, 40)), ["rejected", "rejected"]);
    assert_eq!(status(json!({"primary": window(100, 300), "rateLimitReachedType": null})), ["allowed"]);
}

/// Only a ChatGPT account with collab's email is collab's, whatever the
/// case of its letters.
#[test]
fn only_the_chatgpt_account_with_the_same_email_is_the_same() {
    let chatgpt = |email: Value| json!({"account": {"type": "chatgpt", "email": email, "planType": "pro"}, "requiresOpenaiAuth": true});
    assert!(same_account(&chatgpt(json!("Ann@Example.test")), "ann@example.test"));
    assert!(!same_account(&chatgpt(json!("bob@example.test")), "ann@example.test"));
    assert!(!same_account(&chatgpt(Value::Null), "ann@example.test"));
    assert!(!same_account(&json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": true}), "ann@example.test"));
    assert!(!same_account(&json!({"account": null, "requiresOpenaiAuth": true}), "ann@example.test"));
}

#[test]
#[cfg(unix)]
fn the_plan_s_limits_are_read_only_of_the_same_account() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("asked");
    // As the real one answers (codex 0.172's schema): initialize, the
    // account, then the limits. Each request asked is logged.
    let fake = |name: &str, account: &str| {
        let p = tmp.path().join(name);
        let body = format!(
            r#"#!/bin/sh
while read -r line; do
  echo "$line" >> '{log}'
  case "$line" in
    *'"method":"initialize"'*) echo '{{"id":1,"result":{{}}}}' ;;
    *'"method":"account/read"'*) echo '{{"id":2,"result":{{"account":{account},"requiresOpenaiAuth":true}}}}' ;;
    *'"method":"account/rateLimits/read"'*) echo '{{"id":3,"result":{{"rateLimits":{{"primary":{{"usedPercent":85,"windowDurationMins":10080,"resetsAt":1796895171}},"secondary":null,"rateLimitReachedType":null}}}}}}' ;;
  esac
done
"#,
            log = log.display()
        );
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.to_str().unwrap().to_owned()
    };
    // a test forking meanwhile holds the script open for writing for a
    // moment, and the run is then refused as busy: again, for 5 s
    let run = |codex: &str, wait| {
        let _ = std::fs::remove_file(&log);
        let since = Instant::now();
        loop {
            match read_limits(codex, "ann@example.test", wait) {
                Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && since.elapsed() < Duration::from_secs(5) => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                read => break read,
            }
        }
    };
    let asked = || std::fs::read_to_string(&log).unwrap_or_default();
    let week = Limit { name: "codex_seven_day".into(), used: 0.85, resets: 1796895171, status: "allowed".into() };
    let same = fake("same", r#"{"type":"chatgpt","email":"ANN@example.test","planType":"pro"}"#);
    assert_eq!(run(&same, Duration::from_secs(5)).unwrap(), Some(vec![week]));
    assert!(asked().contains(r#""method":"account/read","params":{}"#), "{}", asked());
    // another account's, an API key's or one with no email: no limits,
    // and they are not asked for
    for (name, account) in [
        ("other", r#"{"type":"chatgpt","email":"bob@example.test","planType":"pro"}"#),
        ("key", r#"{"type":"apiKey"}"#),
        ("noemail", r#"{"type":"chatgpt","email":null,"planType":"pro"}"#),
        ("none", "null"),
    ] {
        assert_eq!(run(&fake(name, account), Duration::from_secs(5)).unwrap(), None, "{name}");
        assert!(asked().contains("account/read") && !asked().contains("rateLimits"), "{name}: {}", asked());
    }
    // one that says nothing is given up, not waited on
    let mute = tmp.path().join("mute");
    std::fs::write(&mute, "#!/bin/sh\nexec sleep 30\n").unwrap();
    std::fs::set_permissions(&mute, std::fs::Permissions::from_mode(0o755)).unwrap();
    let at = Instant::now();
    assert_eq!(run(mute.to_str().unwrap(), Duration::from_millis(300)).unwrap_err().to_string(), "codex app-server gave no answer to initialize");
    assert!(at.elapsed() < Duration::from_secs(10));
    // nor is a codex that is not there an answer
    assert_eq!(
        read_limits(tmp.path().join("missing").to_str().unwrap(), "ann@example.test", Duration::from_secs(1)).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}
