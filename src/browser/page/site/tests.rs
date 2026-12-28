use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use super::*;
use crate::browser::Origin;

fn wait() -> Wait<'static> {
    Wait { until: Instant::now() + Duration::from_secs(8), stopped: &|| false }
}

#[test]
fn browser_site_start_proves_the_sandbox_or_refuses() {
    if !browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    // A successful local launch must not let a later site start reuse the
    // local no-sandbox fallback.
    let local = Page::start(exe, root.path(), root.path(), std::sync::Arc::new(|_| None), wait()).unwrap();
    drop(local);
    if let Err(why) = Page::start_site(exe, Proxy::start_site().unwrap(), wait(), false) {
        // A Linux system can refuse Chromium its namespaces. macOS always has the sandbox.
        assert!(why == exe.sandbox_refused() && std::env::consts::OS == "linux", "{why}");
        println!("{why}");
    }
}

#[test]
fn browser_site_proof_fails_for_a_browser_without_a_sandbox() {
    if !browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let mut page = Page::start_site(exe, Proxy::start_site().unwrap(), wait(), true).unwrap();
    page.open_site_probe(wait()).unwrap();
    assert_eq!(page.prove_sandbox(wait()).unwrap_err(), SITE_SANDBOX);
}

#[test]
fn browser_site_start_check_has_a_random_name_and_the_proxy_refuses_it() {
    if !browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let names = [(); 2].map(|()| {
        let mut page = Page::start_site(exe, Proxy::start_site().unwrap(), wait(), true).unwrap();
        let origin = format!("{}:443", page.site_check);
        // Full Chromium connects to the origin by itself after the check, the
        // Headless Shell does not. So the page asks, and waits for the refusal.
        page.proxy.take_blocked();
        let ask = format!("fetch('{}/', {{mode:'no-cors'}}).then(() => 'answered', () => 'refused')", page.site_check);
        assert_eq!(page.evaluate(&ask, wait()).unwrap(), "refused");
        let blocked = page.proxy.take_blocked();
        assert!(blocked.iter().any(|(to, _)| *to == origin), "{origin}: {blocked:?}");
        origin
    });
    assert_ne!(names[0], names[1]);
}

#[cfg(unix)]
#[test]
fn browser_site_proof_needs_the_systems_word_for_each_renderer() {
    let profile = tempfile::tempdir().unwrap();
    std::fs::write(profile.path().join("Local State"), "{}").unwrap();
    let mut plain = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let us = std::process::id();
    let list = |processes: Value| json!({"result":{"processInfo":processes}});
    let mut answers = Vec::new();
    for reply in [
        json!({"error":{"code":-32000,"message":"Not supported"}}),
        json!({"result":{}}),
        list(json!([])),
        list(json!([{"type":"browser","id":us}])),
        list(json!([{"type":"renderer"}])),
        list(json!([{"type":"renderer","id":u64::from(u32::MAX) + 1}])),
        list(json!([{"type":"renderer","id":plain.id()}])),
        list(json!([{"type":"renderer","id":plain.id()}, {"id":us}])),
        list(json!([{"type":"renderer","id":plain.id()}, {"type":1,"id":us}])),
    ] {
        let (mut cdp, mut process) = crate::browser::process::fake_reply(PROCESSES, reply);
        let processes = cdp.call(None, PROCESSES, json!({}), wait(), |_| {});
        answers.push(sandbox_proof(processes, us, profile.path(), wait()));
        assert!(process.wait().unwrap().success());
    }
    plain.kill().unwrap();
    plain.wait().unwrap();
    let refused = || Err(SITE_SANDBOX.to_owned());
    assert_eq!(answers, [refused(), refused(), Ok(false), Ok(false), refused(), refused(), Ok(false), refused(), refused()]);
}

#[test]
fn browser_site_denies_permissions_and_http_auth() {
    if !browser::SITE_SUPPORTED {
        return;
    }
    let Some(exe) = Executable::installed() else { return };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let public = SocketAddr::from(([93, 184, 216, 34], 80));
    let proxy = Proxy::start_test_site(
        move |host, port| {
            assert_eq!((host, port), ("site.test", 80));
            Ok(vec![public])
        },
        move |requested| (requested == public).then_some(address),
    )
    .unwrap();
    assert!(proxy.allow_origin(Origin::parse("http://site.test").unwrap()));
    let mut page = Page::start_site(exe, proxy, wait(), true).unwrap();
    crate::browser::tests::assert_own_requests_off(&page);
    listener.set_nonblocking(true).unwrap();
    let fixture = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(8);
        let mut challenged = 0;
        while Instant::now() < until && challenged < 2 {
            if let Ok((mut stream, _)) = listener.accept() {
                challenged += usize::from(respond(&mut stream));
            } else {
                std::thread::park_timeout(Duration::from_millis(5));
            }
        }
        assert_eq!(challenged, 2, "The browser did not reach both authentication fixtures");
    });
    page.open_site_probe(wait()).unwrap();
    let permissions = page
        .evaluate(
            "Promise.all(['geolocation','notifications','camera','microphone','clipboard-read'].map(name => navigator.permissions.query({name}).then(p => p.state)))",
            wait(),
        )
        .unwrap();
    assert_eq!(permissions, json!(["denied", "denied", "denied", "denied", "denied"]));
    page.navigate("http://site.test/", wait()).unwrap();
    let within_settle = Wait { until: Instant::now() + super::super::SETTLE, ..wait() };
    assert_eq!(page.evaluate("fetch('/auth').then(r => r.status, () => 0)", within_settle).unwrap(), 401);
    let within_settle = Wait { until: Instant::now() + super::super::SETTLE, ..wait() };
    match page.navigate("http://site.test/auth?navigation", within_settle) {
        Ok(nav) => assert!(page.settle(&nav, within_settle).unwrap().is_none()),
        Err(crate::browser::cdp::Error::Rejected(why)) => assert!(why.contains("ERR_HTTP_RESPONSE_CODE_FAILURE"), "{why}"),
        Err(error) => panic!("The authentication challenge held the navigation: {error}"),
    }
    fixture.join().unwrap();
}

fn respond(stream: &mut TcpStream) -> bool {
    // On macOS an accepted socket is non-blocking when its listener is.
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    stream.set_write_timeout(Some(Duration::from_millis(200))).unwrap();
    let mut reader = BufReader::new(&mut *stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let auth = matches!(line.split_ascii_whitespace().nth(1), Some("/auth" | "/auth?navigation"));
    loop {
        line.clear();
        if !reader.read_line(&mut line).is_ok_and(|n| n > 2) {
            break;
        }
        assert!(!line.to_ascii_lowercase().starts_with("authorization:"));
    }
    if auth {
        write!(stream, "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"fixture\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    } else {
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    }
    auth
}
