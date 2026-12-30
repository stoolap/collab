use std::io::Write as _;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

use serde_json::json;

use super::*;
use crate::browser::Site;
use crate::browser::tests::{Http, html, processes, request_target};
use crate::browser::tool::SavedSites;

const PUBLIC: Ipv4Addr = Ipv4Addr::new(9, 9, 9, 9);
const OTHER: Ipv4Addr = Ipv4Addr::new(8, 8, 8, 8);

fn fixture<'a>(member: &'static str, root: &'a Path, steps: Value) -> Call<'a> {
    Call { member, tree: root, scratch: root, input: json!({"steps":steps}), earlier: false, stop: &|| false, check_file: Arc::new(|_| None), site: None }
}

fn site_proxy(main: SocketAddr, other: SocketAddr) -> std::io::Result<Proxy> {
    Proxy::start_test_site(
        |name, port| {
            let ip = match name {
                "site.test" => PUBLIC,
                "other.test" | "child.site.test" => OTHER,
                "private.test" => Ipv4Addr::LOCALHOST,
                _ => return Ok(vec![]),
            };
            Ok(vec![SocketAddr::new(ip.into(), port)])
        },
        move |addr| match addr.ip() {
            ip if ip == PUBLIC && addr.port() == 80 => Some(main),
            ip if ip == PUBLIC || ip == OTHER => Some(other),
            _ => None,
        },
    )
}

fn dead((pid, profile): &(u32, std::path::PathBuf)) {
    assert!(!processes::running(*pid));
    assert!(!profile.exists(), "{}", profile.display());
}

#[test]
fn browser_site_switches_processes_and_keeps_scope_at_the_proxy() {
    if !crate::platform::browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("local.html"), "<!doctype html><title>Local file gate</title><button>Local</button>secret-file-marker").unwrap();
    let pool = Pool::default();
    let local = Http::new();
    let local_v6 = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).ok().map(Http::at_listener);
    let main = Http::with_reply(|socket| {
        let target = request_target(socket);
        if let Some(to) = target.strip_prefix("/redirect?to=") {
            let _ = write!(socket, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        } else {
            html(socket, "<!doctype html><title>Approved site</title><button>Site</button>");
        }
    });
    let other = Http::new();
    let decisions = Mutex::new(Vec::new());
    let allow = AtomicBool::new(false);
    let approve = |origin: &Origin, _: &dyn Fn() -> bool| {
        lock(&decisions).push(origin.to_string());
        Ok(allow.load(Ordering::Acquire))
    };
    let make = || site_proxy(main.at, other.at);
    let run = |member, steps| {
        let mut call = fixture(member, root.path(), steps);
        call.site = Some(Site { saved: &|_| Ok(vec![]), approve: &approve, proxy: Some(&make) });
        pool.run_with(call, exe)
    };
    let local_url = format!("http://{}/", local.at);
    let local_v6_url = local_v6.as_ref().map(|server| format!("http://{}/", server.at));
    if let (Some(server), Some(url)) = (&local_v6, &local_v6_url) {
        let positive = run("alice", json!([{"op":"open","url":url}]));
        assert!(!positive.is_error && server.connections() > 0, "{}", positive.text);
    }
    let opened = run(
        "alice",
        json!([
            {"op":"open","url":local_url}, {"op":"eval","js":"localStorage.marker='local';document.cookie='local=secret';document.cookie"},
            {"op":"open","file":"local.html"}
        ]),
    );
    assert!(!opened.is_error && opened.text.contains("local=secret") && opened.text.contains("secret-file-marker"), "{}", opened.text);
    assert!(local.connections() > 0);
    let local_process = pool.process("alice").unwrap();
    let mut file_url = String::new();
    pool.with_page("alice", |page| file_url = page.proxy.file_url(Path::new("local.html")).unwrap());

    let site_open = json!([{"op":"open","url":"HTTP://SITE.test/?private=not-in-card"}]);
    let denied = run("alice", site_open.clone());
    assert!(denied.is_error && denied.text.contains("denied for http://site.test:80"), "{}", denied.text);
    assert_eq!(main.connections(), 0);
    assert_eq!(pool.process("alice").unwrap(), local_process);
    allow.store(true, Ordering::Release);
    let control = run("bob", json!([{"op":"open","url":"http://other.test/"}]));
    assert!(!control.is_error && other.connections() > 0, "{}", control.text);
    pool.end_member("bob");
    let other_before = other.connections();
    let site = run("alice", site_open);
    assert!(!site.is_error && site.text.starts_with("Closed the local browser") && site.text.contains("Approved site"), "{}", site.text);
    assert!(main.connections() > 0);
    dead(&local_process);
    let file_socket = Origin::parse(&file_url).unwrap().to_string().trim_start_matches("http://").parse::<SocketAddr>().unwrap();
    assert!(TcpStream::connect_timeout(&file_socket, Duration::from_millis(200)).is_err());
    let site_process = pool.process("alice").unwrap();
    assert_ne!(local_process, site_process);
    let old_call = pool.run_with(fixture("alice", root.path(), json!([{"op":"read"}])), exe);
    assert!(old_call.is_error && old_call.text.contains("cannot use the site browser"), "{}", old_call.text);
    let again = run(
        "alice",
        json!([
            {"op":"open","url":"http://site.test/again"},
            {"op":"eval","js":"[document.cookie,localStorage.marker]"},
            {"op":"eval","js":"localStorage.marker='site'; document.cookie='site=secret'; document.cookie"}
        ]),
    );
    assert!(!again.is_error && again.text.contains(r#"["",null]"#) && again.text.contains("site=secret"), "{}", again.text);
    let local_before = local.connections();
    let v6_before = local_v6.as_ref().map(Http::connections);
    let localhost_url = format!("http://localhost:{}/x", local.at.port());
    let mut paths = vec![
        "http://other.test/x".to_owned(),
        "http://child.site.test/x".to_owned(),
        "http://site.test:81/x".to_owned(),
        local_url.clone(),
        localhost_url.clone(),
        file_url,
        format!("file://{}/local.html", root.path().display()),
    ];
    paths.extend(local_v6_url.clone());
    let paths = json!(paths);
    let denied = run(
        "alice",
        json!([{"op":"eval","js":format!(r#"(async () => {{
        const targets = {paths};
        new Image().src = 'http://other.test/image';
        new WebSocket('ws://other.test/socket');
        for (const url of targets.slice(3).filter(url => url.startsWith('http:'))) {{
            new Image().src = url;
            new WebSocket(url.replace(/^http:/, 'ws:'));
        }}
        return await Promise.all(targets.map(url => fetch(url).then(r => r.text()).catch(() => 'blocked')));
    }})()"#)}]),
    );
    assert!(!denied.is_error && !denied.text.contains("secret-file-marker"), "{}", denied.text);
    for origin in ["http://other.test:80", "http://site.test:81", "http://child.site.test:80"] {
        assert!(denied.text.contains(&format!("Blocked: {origin},")), "{}", denied.text);
    }
    assert_eq!(denied.text.matches("To ask for an origin, open it.").count(), 1, "{}", denied.text);
    let redirect = run("alice", json!([{"op":"open","url":"http://site.test/redirect?to=http://other.test/redirected"}]));
    assert!(redirect.text.contains("Blocked: http://other.test:80"), "{}", redirect.text);
    for target in [&local_url, &localhost_url].into_iter().chain(local_v6_url.as_ref()) {
        let redirect = run("alice", json!([{"op":"open","url":format!("http://site.test/redirect?to={target}")} ]));
        let origin = Origin::parse(target).unwrap();
        assert!(redirect.text.contains(&format!("Blocked: {origin},")), "{}", redirect.text);
    }
    let resolved_private = run("alice", json!([{"op":"open","url":"http://private.test/"}]));
    assert!(resolved_private.text.contains("Blocked: http://private.test:80"), "{}", resolved_private.text);
    assert_eq!(other.connections(), other_before);
    assert_eq!(local.connections(), local_before);
    assert_eq!(local_v6.as_ref().map(Http::connections), v6_before);
    assert_eq!(*lock(&decisions), ["http://site.test:80", "http://other.test:80", "http://site.test:80", "http://private.test:80"]);

    let returned = run("alice", json!([{"op":"open","url":local_url},{"op":"eval","js":"[document.cookie,localStorage.marker]"}]));
    dead(&site_process);
    assert!(!returned.is_error && returned.text.starts_with("Closed the site browser") && returned.text.contains(r#"["",null]"#), "{}", returned.text);
    let back = run("alice", json!([{"op":"open","url":"http://site.test/"},{"op":"eval","js":"[document.cookie,localStorage.marker]"}]));
    assert!(!back.is_error && back.text.contains(r#"["",null]"#), "{}", back.text);
    assert_eq!(lock(&decisions).last().unwrap(), "http://site.test:80");
    assert_eq!(lock(&decisions).len(), 5);
}

#[test]
fn browser_site_and_local_pages_keep_the_view_that_set_gave() {
    if !crate::platform::browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    // The page keeps what it saw while it loaded.
    let page = "<!doctype html><script>const dark = matchMedia('(prefers-color-scheme: dark)').matches; window.seen = [innerWidth, innerHeight, dark]</script>";
    std::fs::write(root.path().join("local.html"), page).unwrap();
    let server = Http::with_reply(move |socket| {
        request_target(socket);
        html(socket, page);
    });
    let pool = Pool::default();
    let make = || site_proxy(server.at, server.at);
    let run = |steps| {
        let mut call = fixture("alice", root.path(), steps);
        call.site =
            Some(Site { saved: &|_| Ok(vec!["http://site.test:80".into()]), approve: &|_, _| panic!("saved approval needs no card"), proxy: Some(&make) });
        let result = pool.run_with(call, exe);
        assert!(!result.is_error, "{}", result.text);
        result.text
    };
    let seen = json!({"op":"eval","js":"window.seen"});
    let site = json!({"op":"open","url":"http://site.test/"});
    let local = json!({"op":"open","file":"local.html"});

    let text = run(json!([{"op":"set","width":560,"height":480,"theme":"dark"}, site, seen]));
    assert!(text.contains("[560,480,true]"), "{text}");
    let text = run(json!([local, seen]));
    assert!(text.starts_with("Closed the site browser") && text.contains("[560,480,true]"), "{text}");
    let text = run(json!([{"op":"set","width":640,"theme":"light"}, site, seen]));
    assert!(text.contains("[640,480,false]"), "{text}");
}

#[test]
fn browser_site_revocation_ends_site_processes_and_refuses_a_stale_snapshot() {
    if !crate::platform::browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let listener = Http::new();
    let pool = Pool::default();
    let make = || site_proxy(listener.at, listener.at);
    let grant = || vec!["http://site.test:80".into()];
    let local = fixture("local", root.path(), json!([{"op":"eval","js":"3"}]));
    assert!(!pool.run_with(local, exe).is_error);
    let local = pool.process("local").unwrap();
    let open = json!([{"op":"open","url":"http://site.test/"}]);
    let run = |member, saved: &SavedSites<'_>| {
        let mut call = fixture(member, root.path(), open.clone());
        call.site = Some(Site { saved, approve: &|_, _| panic!("saved approval needs no card"), proxy: Some(&make) });
        pool.run_with(call, exe)
    };
    let positive = run("alice", &|_| Ok(grant()));
    assert!(!positive.is_error && listener.connections() > 0, "{}", positive.text);
    let site = pool.process("alice").unwrap();
    let baseline = listener.connections();
    let stale = run("bob", &|_| {
        let snapshot = grant();
        pool.revoke_sites()();
        Ok(snapshot)
    });
    assert!(stale.is_error && stale.text.contains(REVOKED), "{}", stale.text);
    assert_eq!(listener.connections(), baseline);
    assert!(pool.process("alice").is_none() && pool.process("bob").is_none());
    dead(&site);
    assert_eq!(pool.process("local"), Some(local));
}

#[test]
fn browser_site_open_tells_a_dead_address_from_a_refused_origin() {
    if !crate::platform::browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let pool = Pool::default();
    let make = || Proxy::start_test_site(|_, port| Ok(vec![SocketAddr::new(PUBLIC.into(), port)]), |_| None);
    let mut call = fixture("alice", root.path(), json!([{"op":"open","url":"https://site.test/"}]));
    call.site = Some(Site { saved: &|_| Ok(vec![]), approve: &|_, _| Ok(true), proxy: Some(&make) });
    let output = pool.run_with(call, exe);
    assert!(output.is_error && output.text.contains("No connection: https://site.test:443, connect failed."), "{}", output.text);
    assert!(!output.text.contains("Blocked: https://site.test"), "{}", output.text);
}

#[test]
fn browser_site_result_leaves_out_only_the_start_check() {
    if !crate::platform::browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let server = Http::new();
    let pool = Pool::default();
    let make = || site_proxy(server.at, server.at);
    let run = |steps| {
        let mut call = fixture("alice", root.path(), steps);
        call.site = Some(Site { saved: &|_| Ok(vec![]), approve: &|_, _| Ok(true), proxy: Some(&make) });
        pool.run_with(call, exe)
    };
    let opened = run(json!([{"op":"open","url":"http://site.test/"}]));
    assert!(!opened.is_error && !opened.text.contains("browser-check"), "{}", opened.text);
    let page = run(json!([{"op":"eval","js":"Promise.all(['collab-browser-check', 'collab-browser-check-0000000000000000', 'other']
        .map(name => fetch(`https://${name}.invalid/`).catch(() => 'blocked')))"}]));
    for name in ["collab-browser-check", "collab-browser-check-0000000000000000", "other"] {
        assert!(page.text.contains(&format!("Blocked: https://{name}.invalid:443, ")), "{}", page.text);
    }
}

#[test]
fn browser_site_stop_during_dns_closes_the_process_before_the_resolver_returns() {
    if !crate::platform::browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let listener = Http::new();
    let pool = Pool::default();
    let normal = || site_proxy(listener.at, listener.at);
    let control = {
        let mut call = fixture("control", root.path(), json!([{"op":"open","url":"http://site.test/"}]));
        call.site = Some(Site { saved: &|_| Ok(vec![]), approve: &|_, _| Ok(true), proxy: Some(&normal) });
        pool.run_with(call, exe)
    };
    assert!(!control.is_error && listener.connections() > 0, "{}", control.text);
    let baseline = listener.connections();
    let mapped = Arc::new(AtomicUsize::new(0));
    let stop = AtomicBool::new(false);
    let (started, seen) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let released = Arc::new(Mutex::new(released));
    let make = || {
        let (started, released, mapped) = (started.clone(), released.clone(), mapped.clone());
        let addr = listener.at;
        Proxy::start_test_site(
            move |_, port| {
                let _ = started.send(None);
                let _ = lock(&released).recv_timeout(Duration::from_secs(5));
                Ok(vec![SocketAddr::new(PUBLIC.into(), port)])
            },
            move |_| {
                mapped.fetch_add(1, Ordering::AcqRel);
                Some(addr)
            },
        )
    };
    thread::scope(|scope| {
        let work = scope.spawn(|| {
            let mut call = fixture("alice", root.path(), json!([{"op":"open","url":"http://site.test/"},{"op":"eval","js":"'must not run'"}]));
            let stopped = || stop.load(Ordering::Acquire);
            call.stop = &stopped;
            call.site = Some(Site { saved: &|_| Ok(vec![]), approve: &|_, _| Ok(true), proxy: Some(&make) });
            let output = pool.run_with(call, exe);
            let _ = started.send(Some(output.text.clone()));
            output
        });
        // The lookup comes after the whole browser start, so it can take as
        // long as the tool lets a start and a step take.
        let first = seen.recv_timeout(START_LIMIT + STEP_LIMIT).expect("no name lookup and no result");
        assert_eq!(first, None, "the call ended before its name lookup");
        let start = Instant::now();
        stop.store(true, Ordering::Release);
        let output = work.join().unwrap();
        assert!(output.is_error && output.text.contains("stopped") && !output.text.contains("must not run"), "{}", output.text);
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(pool.process("alice").is_none());
    });
    release.send(()).unwrap();
    assert_eq!(mapped.load(Ordering::Acquire), 0);
    assert_eq!(listener.connections(), baseline);
}
