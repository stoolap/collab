use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::json;

use super::cdp::{Error, Wait};
use super::page::{Page, Step};
use super::pool::Pool;
use super::process::{Executable, FLAGS};
use super::proxy::Proxy;
use super::{Call, Output};

struct Http {
    at: SocketAddr,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Http {
    fn new() -> Self {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let at = server.local_addr().unwrap();
        let (stop, count) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (closed, seen) = (stop.clone(), count.clone());
        let worker = thread::spawn(move || {
            while let Ok((mut stream, _)) = server.accept() {
                if closed.load(Ordering::Acquire) {
                    break;
                }
                seen.fetch_add(1, Ordering::Relaxed);
                reply(&mut stream);
            }
        });
        Self { at, count, stop, worker: Some(worker) }
    }

    fn connections(&self) -> usize {
        self.count.load(Ordering::Acquire)
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.at, Duration::from_millis(100));
        self.worker.take().unwrap().join().unwrap();
    }
}

fn reply(socket: &mut TcpStream) {
    socket.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    socket.set_write_timeout(Some(Duration::from_millis(100))).unwrap();
    let mut request = String::new();
    let mut reader = BufReader::new(&mut *socket);
    if reader.read_line(&mut request).is_err() {
        return;
    }
    let mut header = String::new();
    while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
        header.clear();
    }
    let url = request.split_ascii_whitespace().nth(1).unwrap_or_default();
    if let Some(to) = url.strip_prefix("/redirect?to=") {
        let _ = write!(socket, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    } else if url == "/download" {
        let _ = write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=luna-fixture-download.txt\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc"
        );
    } else {
        let body = "<!doctype html><title>Local fixture</title>";
        let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    }
}

fn wait() -> Wait<'static> {
    Wait { until: Instant::now() + Duration::from_secs(8), stopped: &|| false }
}

fn eventually(mut got: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(2);
    while !got() {
        if Instant::now() >= until {
            return false;
        }
        thread::park_timeout(Duration::from_millis(5));
    }
    true
}

fn page(exe: &Executable, root: &Path) -> Page {
    Page::start(exe, root, root, Box::new(|_| None), wait()).unwrap()
}

fn eval(page: &mut Page, js: &str) -> String {
    page.step(Step::Eval { js: js.into() }, wait()).unwrap()
}

fn browser_call(pool: &Pool, root: &Path, steps: serde_json::Value) -> Output {
    let output = pool.run(Call {
        member: "fixture",
        tree: root,
        scratch: root,
        input: json!({"steps": steps}),
        earlier: false,
        stop: &|| false,
        check_file: Box::new(|_| None),
    });
    assert!(!output.is_error, "{}", output.text);
    output
}

#[test]
fn browser_guard_dialogs_and_choosers_do_not_hold_steps() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let mut page = page(exe, root.path());
    let http = Http::new();
    let address = format!("http://{}/", http.at);
    page.step(Step::Open { url: Some(address.clone()), file: None }, wait()).unwrap();
    let quick = || Wait { until: Instant::now() + Duration::from_secs(2), ..wait() };
    assert_eq!(page.step(Step::Eval { js: "[alert('One'), confirm('Two'), prompt('Three')]".into() }, quick()).unwrap(), "[null,false,null]");
    assert_eq!(page.take_guard_notices(), ["Dialog alert dismissed: One", "Dialog confirm dismissed: Two", "Dialog prompt dismissed: Three"]);

    let reply = page.call("Runtime.evaluate", json!({
        "expression": "(async () => { const input = document.body.appendChild(document.createElement('input')); input.type = 'file'; const done = new Promise(resolve => input.oncancel = resolve); input.click(); await done; return input.files.length; })()",
        "userGesture": true, "awaitPromise": true, "returnByValue": true
    }), quick()).unwrap();
    assert_eq!(reply["result"]["value"], 0, "{reply}");
    assert_eq!(page.take_guard_notices(), ["File chooser canceled"]);

    page.call(
        "Runtime.evaluate",
        json!({
            "expression": "addEventListener('beforeunload', e => { e.preventDefault(); e.returnValue = true; });",
            "userGesture": true
        }),
        quick(),
    )
    .unwrap();
    // Chromium requires sticky activation for a beforeunload dialog.
    for kind in ["mousePressed", "mouseReleased"] {
        page.call("Input.dispatchMouseEvent", json!({"type":kind, "x":400, "y":400, "button":"left", "clickCount":1}), quick()).unwrap();
    }
    let next = format!("{address}next");
    assert!(page.step(Step::Open { url: Some(next.clone()), file: None }, quick()).unwrap().contains(&next));
    assert_eq!(page.take_guard_notices(), ["Dialog beforeunload accepted"]);
}

#[test]
fn browser_guard_closes_popups_without_pausing_iframes_or_workers() {
    if Executable::installed().is_none() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let pool = Pool::default();
    let http = Http::new();
    let popup = Http::new();
    let url = format!("http://{}/popup", popup.at);
    let main = format!("http://{}/", http.at);
    browser_call(&pool, root.path(), json!([{"op":"open", "url": main}]));
    // Chromium allows a popup only after trusted input. Activate the page before
    // the measured tool call, with no CDP work or fixture wait after the eval.
    pool.with_page("fixture", |page| {
        for kind in ["mousePressed", "mouseReleased"] {
            page.call("Input.dispatchMouseEvent", json!({"type":kind, "x":400, "y":400, "button":"left", "clickCount":1}), wait()).unwrap();
        }
    });
    let result = browser_call(
        &pool,
        root.path(),
        json!([
            {"op":"eval", "js":format!("window.fixturePopup = window.open({url:?}); location.href")}
        ]),
    );
    let popup_notice = format!("Popup closed: {url}");
    assert_eq!(result.text.lines().filter(|line| *line == popup_notice).count(), 1, "{}", result.text);
    assert_eq!(popup.connections(), 0, "popup reached its origin");
    let result = browser_call(
        &pool,
        root.path(),
        json!([
            {"op":"eval", "js":format!(r#"(async () => {{
        const frame = document.createElement('iframe');
        frame.src = {main:?} + 'frame';
        const loaded = new Promise(resolve => frame.onload = resolve);
        document.body.append(frame);
        const worker = new Worker(URL.createObjectURL(new Blob(['postMessage(42)'])));
        const value = await new Promise(resolve => worker.onmessage = e => resolve(e.data));
        await loaded;
        return [location.href, frame.contentDocument.title, value, window.fixturePopup.closed];
    }})()"#)}
        ]),
    );
    let main_retained = format!(r#"1. eval: [{main:?},"Local fixture",42,true]"#);
    assert!(result.text.lines().any(|line| line == main_retained), "{}", result.text);
    assert!(!result.text.contains("Popup closed"), "{}", result.text);
    browser_call(&pool, root.path(), json!([{"op":"open", "url": url}]));
    assert!(popup.connections() >= 1, "control did not reach the popup origin");
}

#[test]
fn browser_guard_refuses_downloads_instead_of_writing_files() {
    if Executable::installed().is_none() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let pool = Pool::default();
    let http = Http::new();
    let address = format!("http://{}/", http.at);
    let result = browser_call(
        &pool,
        root.path(),
        json!([
            {"op":"open", "url": address},
            {"op":"eval", "js":"const a = document.body.appendChild(document.createElement('a')); a.href = '/download'; a.download = ''; a.click(); 'started'"}
        ]),
    );
    assert_eq!(result.text.lines().filter(|line| *line == "Download refused: luna-fixture-download.txt").count(), 1, "{}", result.text);
    assert_eq!(root.path().read_dir().unwrap().count(), 0);

    fn downloads(dir: &Path) -> usize {
        dir.read_dir()
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    downloads(&entry.path())
                } else {
                    let name = entry.file_name();
                    usize::from(name.to_string_lossy().contains("luna-fixture-download") || name.to_string_lossy().ends_with(".crdownload"))
                }
            })
            .sum()
    }
    assert_eq!(downloads(&pool.process("fixture").unwrap().1), 0);
    let next = browser_call(&pool, root.path(), json!([{"op":"console"}]));
    assert!(!next.text.contains("Download refused"), "{}", next.text);
}

fn command_line(page: &Page) -> String {
    process_command_line(page.pid())
}

fn process_command_line(pid: u32) -> String {
    // Chromium may replace argv with a single process title.
    String::from_utf8(std::fs::read(format!("/proc/{pid}/cmdline")).unwrap()).unwrap().replace('\0', " ")
}

#[test]
fn browser_remembers_the_webrtc_check_for_the_tested_version() {
    let exe = Executable::new("chromium-fixture".into());
    let stopped = Wait { stopped: &|| true, ..wait() };
    assert!(exe.check_webrtc("one".into(), stopped, || panic!("ran a stopped probe")).is_err());
    assert!(exe.check_webrtc("one".into(), wait(), || Err("interrupted".into())).is_err());
    exe.check_webrtc("one".into(), wait(), || Ok(true)).unwrap();
    exe.check_webrtc("one".into(), wait(), || panic!("repeated the probe")).unwrap();
    assert!(exe.check_webrtc("two".into(), wait(), || Ok(false)).unwrap_err().contains("No page opened"));
    assert!(exe.check_webrtc("two".into(), wait(), || panic!("repeated the probe")).is_err());
}

#[test]
fn browser_webrtc_sends_no_udp_with_the_policy_on() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let http = Http::new();
    let run = |control| {
        let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        udp.set_nonblocking(true).unwrap();
        let mut page = if control {
            let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
            let flags = FLAGS.iter().copied().filter(|flag| !flag.starts_with("--force-webrtc-ip-handling-policy="));
            let process = exe.start_with(Some(proxy.address()), wait(), flags).unwrap();
            Page::attach(process, proxy, wait()).unwrap()
        } else {
            let page = page(exe, root.path());
            let args = command_line(&page);
            assert!(args.split_ascii_whitespace().any(|arg| arg == "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"), "{args:?}");
            page
        };
        assert_eq!(page.probe_webrtc(wait()).unwrap(), !control, "WebRTC startup probe on the empty page");
        page.step(Step::Open { url: Some(format!("http://{}/", http.at)), file: None }, wait()).unwrap();
        let js = format!(
            "(async () => {{
                const pc = new RTCPeerConnection({{iceServers: [{{urls: 'stun:{}'}}]}});
                const seen = [];
                pc.onicecandidate = e => {{ if (e.candidate) seen.push(e.candidate.protocol); }};
                pc.createDataChannel('fixture');
                await pc.setLocalDescription(await pc.createOffer());
                await new Promise(done => setTimeout(done, 800));
                pc.close();
                return seen;
            }})()",
            udp.local_addr().unwrap()
        );
        let answer = eval(&mut page, &js);
        let mut packet = [0; 2048];
        let packets = std::iter::from_fn(|| udp.recv_from(&mut packet).ok()).count();
        (packets, answer)
    };
    let (packets, answer) = run(true);
    assert!(packets > 0, "WebRTC control sent no STUN packets; page returned {answer}");
    let (packets, answer) = run(false);
    assert_eq!(packets, 0);
    assert!(!answer.contains("udp"), "{answer}");
}

#[test]
fn browser_refuses_to_start_if_chromium_does_not_use_its_proxy() {
    use serde_json::json;

    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    // Compare against Chromium resolving the same name to a local test
    // endpoint. This controls the resolver outcome, not UDP DNS traffic.
    let observer = Http::new();
    let map = format!("--host-resolver-rules=MAP collab-browser-check.invalid {}, MAP * ^NOTFOUND", observer.at);
    let flags = FLAGS.iter().copied().filter(|flag| !flag.starts_with("--host-resolver-rules=")).chain([map.as_str()]);
    let mut control = exe.start_with(None, wait(), flags).unwrap();
    control.cdp.call(None, "Target.createTarget", json!({"url":"http://collab-browser-check.invalid/"}), wait(), |_| {}).unwrap();
    assert!(eventually(|| observer.connections() > 0), "Chromium did not resolve the mapped control name");
    drop(control);

    let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
    let process = exe.start(None, wait()).unwrap();
    let pid = process.pid;
    let cmd = process_command_line(pid);
    assert!(cmd.contains(" --host-resolver-rules=MAP * ^NOTFOUND, EXCLUDE 127.0.0.1 "), "{cmd:?}");
    let profile = process.profile().to_owned();
    let result = Page::attach(process, proxy, wait());
    let Err(ref why) = result else { panic!("Chromium started without the required proxy") };
    assert!(why.contains("did not use the local proxy") && why.contains("ERR_NAME_NOT_RESOLVED"), "{why}");
    assert!(!Path::new("/proc").join(pid.to_string()).exists());
    assert!(!profile.exists());
}

#[test]
fn browser_quic_control_sends_udp_but_local_mode_does_not() {
    use serde_json::json;
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let observer = Http::new();
    let udp = UdpSocket::bind(observer.at).unwrap();
    udp.set_nonblocking(true).unwrap();
    let mut packet = [0; 2048];
    let force = format!("--origin-to-force-quic-on={}", observer.at);
    let flags = FLAGS.iter().copied().filter(|flag| *flag != "--disable-quic").chain(["--enable-quic", force.as_str()]);
    let mut control = exe.start_with(None, wait(), flags).unwrap();
    control.cdp.call(None, "Target.createTarget", json!({"url":format!("https://{}/", observer.at)}), wait(), |_| {}).unwrap();
    assert!(eventually(|| udp.recv_from(&mut packet).is_ok()), "Chromium did not send a QUIC packet to the control listener");
    drop(control);
    while udp.recv_from(&mut packet).is_ok() {}

    let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
    let process = exe.start_with(Some(proxy.address()), wait(), FLAGS.iter().copied().chain([force.as_str()])).unwrap();
    let mut page = Page::attach(process, proxy, wait()).unwrap();
    assert!(command_line(&page).contains(" --disable-quic "));
    page.step(Step::Open { url: Some(format!("http://{}/", observer.at)), file: None }, wait()).unwrap();
    let js = format!("fetch('https://{}/').then(r => r.text(), e => e.name)", observer.at);
    assert_eq!(eval(&mut page, &js), "TypeError");
    let protocols = eval(&mut page, "performance.getEntriesByType('navigation').map(e => e.nextHopProtocol)");
    assert!(!protocols.contains("h3"), "{protocols}");
    assert!(matches!(udp.recv_from(&mut packet), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
}

#[test]
fn browser_proxy_is_the_network_door_for_page_requests() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let host = Http::new();
    let mut page = page(exe, root.path());
    page.step(Step::Open { url: Some(format!("http://{}/", host.at)), file: None }, wait()).unwrap();
    // Both address forms lead to the same local observer. The proxy's
    // policy rejects the IPv4-mapped IPv6 spelling, before it connects.
    let paths = [
        ("sub-resource", "new Image().src = '$U/image'"),
        ("redirect", "fetch('/redirect?to=$U/after-redirect', {mode:'no-cors'}).catch(()=>null)"),
        ("fetch", "fetch('$U/fetch', {mode:'no-cors'}).catch(()=>null)"),
        (
            "form",
            "{ const i=document.createElement('iframe'); i.name='target'; document.body.append(i); const f=document.createElement('form'); f.method='POST'; f.action='$U/form'; f.target='target'; document.body.append(f); f.submit(); }",
        ),
        ("beacon", "navigator.sendBeacon('$U/beacon', 'fixture')"),
        ("websocket", "new WebSocket('$U/socket'); null"),
        ("preconnect", "{ const l=document.createElement('link'); l.rel='preconnect'; l.href='$U'; document.head.append(l); }"),
    ];
    for (name, script) in paths {
        let observer = Http::new();
        let protocol = match name {
            "websocket" => "ws",
            "preconnect" => "https",
            _ => "http",
        };
        let allowed = format!("{protocol}://{}", observer.at);
        let target = format!("[::ffff:7f00:1]:{}", observer.at.port());
        let blocked = format!("{protocol}://{target}");
        eval(&mut page, &script.replace("$U", &allowed));
        let connected = eventually(|| observer.connections() > 0);
        if !connected && name == "preconnect" && command_line(&page).contains("chrome-headless-shell") {
            // Unlike full Chromium, this embedder did not act on the hint.
            // Report the missing positive control, not a proxy denial.
            eprintln!("No HTTPS preconnect control on Chromium Headless Shell.");
            page.proxy.take_blocked();
            eval(&mut page, &script.replace("$U", &blocked));
            assert!(!eventually(|| observer.connections() > 0 || !page.proxy.take_blocked().is_empty()));
            continue;
        }
        assert!(connected, "{name}: the control made no connection");
        let before = observer.connections();
        page.proxy.take_blocked();
        eval(&mut page, &script.replace("$U", &blocked));
        assert!(eventually(|| page.proxy.take_blocked().iter().any(|(to, _)| *to == target)), "{name}: the proxy did not see {target}");
        assert_eq!(observer.connections(), before, "{name}: the blocked request connected");
    }
}

#[test]
fn browser_stop_during_an_effect_kills_the_pending_reply() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let mut page = page(exe, root.path());
    let host = Http::new();
    page.step(Step::Open { url: Some(format!("http://{}/", host.at)), file: None }, wait()).unwrap();
    let observer = Http::new();
    let js = format!("fetch('http://{}/effect', {{mode:'no-cors'}}).then(() => new Promise(() => {{}}))", observer.at);
    let stopped = || observer.connections() != 0;
    let result = page.step(Step::Eval { js }, Wait { stopped: &stopped, ..wait() });
    assert!(matches!(result, Err(Error::Transport { why, sent: true }) if why.kind() == std::io::ErrorKind::Interrupted));
}

#[test]
#[ignore = "measure on a pinned core"]
fn browser_start_warm_and_proxy_cost() {
    use super::{Call, Pool};
    use serde_json::json;

    let exe = Executable::installed().expect("install Chromium before measuring");
    let root = tempfile::tempdir().unwrap();
    let host = Http::new();
    let url = format!("http://{}/", host.at);
    let mut warm = page(exe, root.path());
    let args = command_line(&warm);
    println!("{}; sandbox={}", args.split_ascii_whitespace().next().unwrap(), !args.contains(" --no-sandbox "));
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let get = |address, target: &str| {
        let start = Instant::now();
        let mut socket = TcpStream::connect_timeout(&address, Duration::from_secs(1)).unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        write!(socket, "GET {target} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", host.at).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        assert!(response.contains("Local fixture"));
        ms(start.elapsed())
    };
    println!("cold_ms webrtc_ms warm_ms settle_ms direct_ms proxy_ms");
    for i in 0..5 {
        let url = format!("{url}?try={i}");
        let pool = Pool::default();
        let input = json!({"steps":[{"op":"open","url":url}]});
        exe.repeat_webrtc_check();
        let start = Instant::now();
        let result =
            pool.run(Call { member: "alice", tree: root.path(), scratch: root.path(), input, earlier: false, stop: &|| false, check_file: Box::new(|_| None) });
        let cold = ms(start.elapsed());
        assert!(!result.is_error && result.text.contains("Local fixture"), "{}", result.text);
        let webrtc = ms(pool.webrtc_time("alice"));
        drop(pool);
        let start = Instant::now();
        let nav = warm.navigate(&url, wait()).unwrap();
        let settle = Instant::now();
        assert!(warm.settle(&nav, wait()).unwrap());
        let waiting = ms(settle.elapsed());
        assert_eq!(eval(&mut warm, "document.title"), "Local fixture");
        let collab = ms(start.elapsed()) - waiting;
        let direct = get(host.at, "/");
        let proxied = get(warm.proxy.address(), &url);
        println!("{cold:.3} {webrtc:.3} {collab:.3} {waiting:.3} {direct:.3} {proxied:.3}");
    }
}
