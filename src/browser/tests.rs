pub(crate) mod processes;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::json;

use super::cdp::{Error, Wait};
use super::page::{Page, Step};
use super::pool::{Pool, START_LIMIT};
use super::process::{CHECK_IN, Executable, FLAGS, MODELS, OWN_REQUESTS, PICKERS, WEBRTC};
use super::proxy::Proxy;
use super::{Call, Output};

pub(super) struct Http {
    pub(super) at: SocketAddr,
    count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Http {
    pub(super) fn new() -> Self {
        Self::with_reply(reply)
    }

    pub(super) fn with_reply(respond: impl Fn(&mut TcpStream) + Send + 'static) -> Self {
        let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        Self::serve(server, respond)
    }

    pub(super) fn at_listener(server: TcpListener) -> Self {
        Self::serve(server, reply)
    }

    fn serve(server: TcpListener, respond: impl Fn(&mut TcpStream) + Send + 'static) -> Self {
        let at = server.local_addr().unwrap();
        let (stop, count) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (closed, seen) = (stop.clone(), count.clone());
        let worker = thread::spawn(move || {
            while let Ok((mut stream, _)) = server.accept() {
                if closed.load(Ordering::Acquire) {
                    break;
                }
                seen.fetch_add(1, Ordering::Relaxed);
                respond(&mut stream);
            }
        });
        Self { at, count, stop, worker: Some(worker) }
    }

    pub(super) fn connections(&self) -> usize {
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

pub(super) fn request_target(socket: &mut TcpStream) -> String {
    socket.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    socket.set_write_timeout(Some(Duration::from_millis(100))).unwrap();
    let mut request = String::new();
    let mut reader = BufReader::new(&mut *socket);
    if reader.read_line(&mut request).is_err() {
        return String::new();
    }
    let mut header = String::new();
    while reader.read_line(&mut header).is_ok_and(|n| n > 2) {
        header.clear();
    }
    request.split_ascii_whitespace().nth(1).unwrap_or_default().to_owned()
}

fn reply(socket: &mut TcpStream) {
    let url = request_target(socket);
    if let Some(to) = url.strip_prefix("/redirect?to=") {
        let _ = write!(socket, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    } else if url == "/download" {
        let _ = write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=luna-fixture-download.txt\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc"
        );
    } else {
        html(socket, "<!doctype html><title>Local fixture</title>");
    }
}

pub(super) fn html(socket: &mut TcpStream, body: &str) {
    let _ = write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

pub(super) fn wait() -> Wait<'static> {
    Wait { until: Instant::now() + Duration::from_secs(8), stopped: &|| false }
}

/// A start gets as long as the browser tool gives it: a busy CI machine can
/// need more than a step may.
pub(super) fn start_wait() -> Wait<'static> {
    Wait { until: Instant::now() + START_LIMIT, ..wait() }
}

fn eventually(got: impl FnMut() -> bool) -> bool {
    eventually_by(Instant::now() + Duration::from_secs(2), got)
}

fn eventually_by(until: Instant, mut got: impl FnMut() -> bool) -> bool {
    while !got() {
        if Instant::now() >= until {
            return false;
        }
        thread::park_timeout(Duration::from_millis(5));
    }
    true
}

fn page(exe: &Executable, root: &Path) -> Page {
    Page::start(exe, root, root, std::sync::Arc::new(|_| None), start_wait()).unwrap()
}

fn eval(page: &mut Page, js: &str) -> String {
    page.step(Step::Eval { js: js.into() }, wait()).unwrap().0
}

#[test]
fn browser_shot_keeps_scroll_and_reports_possible_resize() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let http = Http::with_reply(|socket| {
        request_target(socket);
        html(
            socket,
            "<!doctype html><title>Screenshot targets</title>
            <style>
                body { margin: 0; height: 2400px; }
                [role=button] { position: absolute; left: 21px; width: 120px; height: 59px; background: red; }
                #near { top: 200px; }
                #far { top: 1800px; }
            </style>
            <div id=near role=button aria-label=Visible></div>
            <div id=far role=button aria-label=Offscreen></div>",
        );
    });
    let mut page = page(exe, root.path());
    page.step(Step::Open { url: Some(format!("http://{}/", http.at)), file: None }, wait()).unwrap();
    eval(
        &mut page,
        "(async () => { scrollTo(0,123); await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))); globalThis.notices=[0,0]; addEventListener('scroll',()=>notices[0]++); addEventListener('resize',()=>notices[1]++); })()",
    );
    let cases = [
        (None, false, "Viewport 1280 × 800 px.", false),
        (Some("#near"), false, "Target 120 × 59 px.", false),
        (Some("#far"), false, "Target 120 × 59 px.", true),
        (None, true, "Full ", true),
    ];
    for (selector, full, text, beyond) in cases {
        let target = selector.map(|selector| super::page::Target::Selector(selector.into()));
        eval(&mut page, "notices=[0,0]");
        page.interact("before", None, None, wait()).unwrap();
        let shot = page.capture(target.as_ref(), full, wait()).unwrap();
        let (mime, data) = shot.image.mime_and_data();
        assert_eq!(mime, "image/jpeg", "A compatible Chromium should not need a second capture");
        assert!(shot.text.starts_with(text), "{}", shot.text);
        assert_eq!(shot.text.contains("may send a resize event"), beyond, "{}", shot.text);
        if full {
            assert!(shot.text.contains(" at 0.") && !shot.text.contains("cropped"), "{}", shot.text);
        }
        assert_eq!(
            eval(
                &mut page,
                "(async () => { await new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(r))); return [scrollX,scrollY,notices[0],notices[1]>0]; })()"
            ),
            format!("[0,123,0,{beyond}]"),
            "{}",
            shot.text
        );
        assert_eq!(page.interact("after", None, None, wait()).unwrap(), "", "{text}");
        if selector.is_some() || full {
            // Sample the center to avoid JPEG artifacts near the edges.
            let (x, y) = if full { ("Math.floor(81*image.width/1280)", "Math.floor(1829*image.height/2400)") } else { ("60", "29") };
            let sample = format!(
                "(async () => {{ const image = await createImageBitmap(await (await fetch('data:{mime};base64,{data}')).blob()); const ctx = new OffscreenCanvas(image.width,image.height).getContext('2d'); ctx.drawImage(image,0,0); const [r,g,b] = ctx.getImageData({x},{y},1,1).data; return [r,g,b]; }})()"
            );
            let [r, g, b]: [u8; 3] = serde_json::from_str(&eval(&mut page, &sample)).unwrap();
            let sampled = selector.unwrap_or("#far (full page)");
            assert!(r > 240 && g < 15 && b < 15, "Expected red at {sampled}, got RGB({r}, {g}, {b}): {}", shot.text);
        }
    }
}

#[test]
fn browser_shot_crops_large_bounds_and_rejects_bad_targets() {
    use super::page::Target;

    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let mut page = page(exe, root.path());
    eval(
        &mut page,
        "document.body.style.margin=0; document.body.innerHTML='<button id=big style=\"display:block;width:1280px;height:8000px\">Big</button><button id=hidden hidden>Hidden</button><div id=empty style=\"width:0;height:0\"></div>'",
    );
    let target = Target::Selector("#big".into());
    let large = page.capture(Some(&target), false, wait()).unwrap().text;
    assert!(large.starts_with("Target 1280 × 952 px; cropped to 1280 × 952 of 1280 × 8000 CSS px."), "{large}");
    let full = page.capture(None, true, wait()).unwrap().text;
    assert!(full.starts_with("Full 640 × 1568 px at 0.500×; cropped to 1280 × 3136 of 1280 × 8000 CSS px"), "{full}");
    let read = page.step(Step::Read { target: None }, wait()).unwrap().0;
    let old = read.lines().find(|line| line.contains("button \"Big\"")).unwrap().split_once(']').unwrap().0[1..].parse().unwrap();
    eval(&mut page, "document.querySelector('#big').remove()");
    let stale = page.capture(Some(&Target::Id(old)), false, wait()).err().unwrap().to_string();
    assert!(stale.contains("no longer on the page"), "{stale}");
    for (selector, why) in [("#hidden", "not visible"), ("#empty", "no area")] {
        let error = page.capture(Some(&Target::Selector(selector.into())), false, wait()).err().unwrap().to_string();
        assert!(error.contains(why), "{error}");
    }
    page.step(Step::Set { width: Some(2000), height: None, theme: None }, wait()).unwrap();
    assert!(page.capture(None, false, wait()).err().unwrap().to_string().contains("Set a smaller viewport"));
}

#[test]
fn browser_shot_checks_noise_and_stop() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let mut page = page(exe, root.path());
    eval(
        &mut page,
        "{document.body.style.margin=0; const c=document.body.appendChild(document.createElement('canvas')); c.width=1280; c.height=1800; const ctx=c.getContext('2d'); const image=ctx.createImageData(c.width,c.height); let v=1; for(let i=0;i<image.data.length;i+=4){v=(Math.imul(v,1664525)+1013904223)>>>0; image.data[i]=v>>>24; image.data[i+1]=v>>>16; image.data[i+2]=v>>>8; image.data[i+3]=255;} ctx.putImageData(image,0,0);}",
    );
    let stopped = Wait { stopped: &|| true, ..wait() };
    assert!(
        matches!(page.capture(None, true, stopped), Err(super::cdp::Error::Transport { sent: false, why }) if why.kind() == std::io::ErrorKind::Interrupted)
    );
    match page.capture(None, true, wait()) {
        Ok(shot) => assert!(shot.image.mime_and_data().1.len() < 2 * 1024 * 1024),
        Err(super::cdp::Error::Rejected(why)) => assert!(why.contains("smaller target"), "{why}"),
        Err(other) => panic!("{other}"),
    }
    assert_eq!(eval(&mut page, "document.querySelector('canvas').height"), "1800");
}

fn browser_call(pool: &Pool, root: &Path, steps: serde_json::Value) -> Output {
    let output = pool.run(Call {
        member: "fixture",
        tree: root,
        scratch: root,
        input: json!({"steps": steps}),
        earlier: false,
        stop: &|| false,
        check_file: std::sync::Arc::new(|_| None),
        site: None,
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
    assert_eq!(page.step(Step::Eval { js: "[alert('One'), confirm('Two'), prompt('Three')]".into() }, quick()).unwrap().0, "[null,false,null]");
    assert_eq!(page.take_guard_notices(), ["Dialog alert dismissed: One", "Dialog confirm dismissed: Two", "Dialog prompt dismissed: Three"]);

    let reply = page.call("Runtime.evaluate", json!({
        "expression": "(async () => { const input = document.body.appendChild(document.createElement('input')); input.type = 'file'; const done = new Promise(resolve => input.oncancel = resolve); input.click(); await done; return input.files.length; })()",
        "userGesture": true, "awaitPromise": true, "returnByValue": true
    }), quick()).unwrap();
    assert_eq!(reply["result"]["value"], 0, "{reply}");
    assert_eq!(page.take_guard_notices(), ["File chooser canceled"]);

    let pickers = "Promise.all(['showOpenFilePicker', 'showSaveFilePicker', 'showDirectoryPicker'].map(async name => { try { await window[name](); } catch (e) { return typeof window[name] + ' ' + e.name; } }))";
    let reply = page.call("Runtime.evaluate", json!({"expression":pickers, "userGesture":true, "awaitPromise":true, "returnByValue":true}), quick()).unwrap();
    assert_eq!(reply["result"]["value"], json!(vec!["undefined TypeError"; 3]), "{reply}");
    assert!(page.take_guard_notices().is_empty());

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
    assert!(page.step(Step::Open { url: Some(next.clone()), file: None }, quick()).unwrap().0.contains(&next));
    assert_eq!(page.take_guard_notices(), ["Dialog beforeunload accepted"]);
}

#[test]
fn browser_start_check_sees_pickers_that_chromium_did_not_turn_off() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    assert!(page(exe, root.path()).lacks_pickers(wait()).unwrap());

    let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
    let flags = FLAGS.iter().copied().filter(|flag| *flag != PICKERS);
    let process = exe.start_with(Some(proxy.address()), start_wait(), flags).unwrap();
    match Page::attach(process, proxy, start_wait()) {
        // This Chromium can cancel the pickers itself.
        Ok(mut page) => assert!(!page.lacks_pickers(wait()).unwrap()),
        Err(why) => assert_eq!(why, "Chromium does not support canceling browser file choosers. No page opened."),
    }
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
    // A resumed popup can send its request before it closes.
    pool.with_page("fixture", |page| assert!(page.resumes_popups() || popup.connections() == 0, "popup reached its origin"));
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

/// The notices of the first events that bring some, up to the limit of a step.
fn late_notices(page: &mut Page) -> Vec<String> {
    let wait = wait();
    loop {
        page.drain_guard_events(wait, true).unwrap();
        let notices = page.take_guard_notices();
        if !notices.is_empty() || Instant::now() >= wait.until {
            return notices;
        }
    }
}

#[test]
fn browser_guard_popups_return_to_a_page_that_closes_or_never_loads_them() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let mut page = page(exe, root.path());
    let http = Http::new();
    page.step(Step::Open { url: Some(format!("http://{}/", http.at)), file: None }, wait()).unwrap();
    for js in ["window.open(location.href + 'popup').close(); 1", "window.open(); 1", "window.open(URL.createObjectURL(new Blob(['popup']))); 1"] {
        let reply = page.call("Runtime.evaluate", json!({"expression":js, "userGesture":true, "returnByValue":true}), wait()).unwrap();
        assert_eq!(reply["result"]["value"], 1, "{js}: {reply}");
        assert_eq!(late_notices(&mut page).len(), 1, "{js}");
        let targets = page.targets(wait());
        assert_eq!(targets, 1, "{js}");
    }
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
    let refused = "Download refused: luna-fixture-download.txt";
    // A call waits a short time for the event. On a busy machine the event can
    // come later: take it here, so that it is not in the next call.
    let told = (0..5).any(|_| {
        let result = browser_call(
            &pool,
            root.path(),
            json!([
                {"op":"open", "url": address},
                {"op":"eval", "js":"const a = document.body.appendChild(document.createElement('a')); a.href = '/download'; a.download = ''; a.click(); 'started'"}
            ]),
        );
        let count = result.text.lines().filter(|line| *line == refused).count();
        if count == 0 {
            pool.with_page("fixture", |page| assert_eq!(late_notices(page), [refused]));
        }
        assert!(count <= 1, "{}", result.text);
        count == 1
    });
    assert!(told, "no call told of its download");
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
    processes::command_line(page.pid())
}

/// Chromium reads only the last `--disable-features` that it gets.
pub(super) fn assert_own_requests_off(page: &Page) {
    let args = command_line(page);
    assert!(args.contains(OWN_REQUESTS) && args.matches("--disable-features=").count() == 1, "{args}");
    assert!(args.matches("--enable-features=").count() <= 1, "{args}");
    // This request comes 10 seconds after the start, later than most tests end.
    assert!(args.contains(MODELS), "{args}");
    let prefs = std::fs::read(page.profile().join("Default/Preferences")).unwrap();
    let prefs: serde_json::Value = serde_json::from_slice(&prefs).unwrap();
    for off in ["/browser/enable_spellchecking", "/browser/enable_text_prediction_v2", "/edge_shopping_assistant_enabled", "/smartscreen/enabled"] {
        assert_eq!(prefs.pointer(off), Some(&json!(false)), "{off}: {prefs}");
    }
    assert_eq!(prefs["webrtc"]["ip_handling_policy"], "disable_non_proxied_udp", "{prefs}");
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

/// Whether a control may let Chromium open UDP sockets. A person's
/// machine can answer them with a firewall dialog.
fn udp_control() -> bool {
    let run = std::env::var_os("COLLAB_TEST_NO_UDP_CONTROL").is_none();
    if !run {
        eprintln!("The UDP control did not run.");
    }
    run
}

/// The processes that this test starts from now on write no core. A page that
/// crashes lives until its core is written, and only then Chromium reports the
/// crash. A hosted runner can read the core through a pipe for many seconds.
#[cfg(target_os = "linux")]
fn no_core_dump() {
    let mut limit = core_limit();
    // The kernel ignores a limit of 0 when `core_pattern` is a pipe. A limit
    // of 1 stops the dump to a pipe and to a file. A process cannot go above
    // its hard limit: with a hard limit of 0, only the dump to a file stops.
    limit.rlim_cur = limit.rlim_max.min(1);
    // SAFETY: `limit` is a valid rlimit for the call.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) }, 0, "{}", std::io::Error::last_os_error());
}

#[cfg(target_os = "linux")]
fn core_limit() -> libc::rlimit {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a valid place for the result.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) }, 0, "{}", std::io::Error::last_os_error());
    limit
}

/// For a failure text: whether a core dump can delay the end of a page.
fn core_dump_state() -> String {
    #[cfg(target_os = "linux")]
    {
        let piped = std::fs::read_to_string("/proc/sys/kernel/core_pattern").map(|pattern| pattern.starts_with('|'));
        let limit = core_limit();
        format!("core_pattern is a pipe: {piped:?}; core limit: {} soft, {} hard", limit.rlim_cur, limit.rlim_max)
    }
    #[cfg(not(target_os = "linux"))]
    String::new()
}

/// A page whose browser end is a script. The script answers the WebRTC check
/// and ends the page as `crash` says.
#[cfg(unix)]
fn page_that_crashes(root: &Path, crash: &str) -> Page {
    use std::os::unix::fs::PermissionsExt;
    let script = r#"#!/usr/bin/env bash
crash='CRASH' opened=0
say() { printf '%s\0' "$1" >&4; }
crashed() { say '{"method":"Inspector.targetCrashed","params":{},"sessionId":"PAGE"}'; }
while IFS= read -r -d '' request <&3; do
    id=${request#*\"id\":} id=${id%%,*} now=
    [[ $request == *'"Page.navigate"'* ]] && opened=$((opened + 1))
    [[ $opened == 1 || $crash == always* ]] && now=${crash#always }
    case $request in
    *'"Browser.getVersion"'*) say "{\"id\":$id,\"result\":{\"product\":\"Chrome/161.0.0.0\"}}" ;;
    *'"Page.navigate"'*)
        if [[ $now == navigate ]]; then crashed; continue; fi
        say "{\"id\":$id,\"result\":{\"loaderId\":\"L$opened\"},\"sessionId\":\"PAGE\"}"
        if [[ $now == load ]]; then crashed; continue; fi
        say "{\"method\":\"Page.lifecycleEvent\",\"params\":{\"name\":\"load\",\"loaderId\":\"L$opened\"},\"sessionId\":\"PAGE\"}" ;;
    *'"Runtime.evaluate"'*)
        if [[ $now == packet ]]; then
            port=${request#*stun:127.0.0.1:} port=${port%%[!0-9]*}
            printf x >"/dev/udp/127.0.0.1/$port"
        fi
        if [[ $now == evaluate || $now == packet ]]; then crashed; continue; fi
        say "{\"id\":$id,\"result\":{\"result\":{\"type\":\"boolean\",\"value\":true}},\"sessionId\":\"PAGE\"}" ;;
    esac
done
"#;
    let path = root.join("browser");
    std::fs::write(&path, script.replace("CRASH", crash)).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let proxy = Proxy::start(root, root, Box::new(|_| None)).unwrap();
    let process = Executable::new(path).start(Some(proxy.address()), wait()).unwrap();
    Page::new(process, proxy, "PAGE".into(), json!("TARGET"))
}

#[cfg(unix)]
#[test]
fn browser_webrtc_check_runs_once_more_after_a_crash_at_each_step() {
    let probe = |crash: &str| page_that_crashes(tempfile::tempdir().unwrap().path(), crash).probe_webrtc(wait());
    for crash in ["navigate", "load", "evaluate"] {
        assert_eq!(probe(crash), Ok(true), "crash at {crash}");
        let why = "Cannot verify Chromium's WebRTC policy after a page crash: The page crashed.. No page opened.";
        assert_eq!(probe(&format!("always {crash}")), Err(why.into()), "crash at each {crash}");
    }
    assert_eq!(probe("packet"), Ok(false), "UDP before the crash");
}

#[test]
fn browser_webrtc_sends_no_udp_with_the_policy_on() {
    let Some(exe) = Executable::installed() else { return };
    #[cfg(target_os = "linux")]
    no_core_dump();
    let probe = |page: &mut Page| page.probe_webrtc(wait()).unwrap_or_else(|why| panic!("{why} {}", core_dump_state()));
    let root = tempfile::tempdir().unwrap();
    let http = Http::new();
    let run = |control| {
        let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        udp.set_nonblocking(true).unwrap();
        let mut page = if control {
            let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
            let flags = FLAGS.iter().copied().filter(|flag| !flag.starts_with("--force-webrtc-ip-handling-policy="));
            let process = exe.start_with(Some(proxy.address()), start_wait(), flags).unwrap();
            Page::attach(process, proxy, start_wait()).unwrap()
        } else {
            let page = page(exe, root.path());
            let args = command_line(&page);
            assert!(args.split_ascii_whitespace().any(|arg| arg == "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"), "{args:?}");
            page
        };
        assert_eq!(probe(&mut page), !control, "WebRTC startup probe on the empty page");
        page.crash(wait());
        assert_eq!(probe(&mut page), !control, "WebRTC startup probe on a page that crashes");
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
    if udp_control() {
        let (packets, answer) = run(true);
        assert!(packets > 0, "WebRTC control sent no STUN packets; page returned {answer}");
    }
    let (packets, answer) = run(false);
    assert_eq!(packets, 0);
    assert!(!answer.contains("udp"), "{answer}");
}

#[test]
fn browser_refuses_to_start_without_the_webrtc_policy_in_both_modes() {
    let Some(exe) = Executable::installed() else { return };
    if !udp_control() {
        return;
    }
    let refused = Some("Chromium did not block direct WebRTC UDP. No page opened.");
    let root = tempfile::tempdir().unwrap();
    // Each start has its own executable, because one keeps its first answer.
    let local = Page::start(&exe.without(WEBRTC), root.path(), root.path(), Arc::new(|_| None), start_wait());
    assert_eq!(local.err().as_deref(), refused, "local mode");
    if crate::platform::browser::SITE_SUPPORTED {
        let site = Page::start_site(&exe.without(WEBRTC), Proxy::start_site().unwrap(), start_wait(), true);
        assert_eq!(site.err().as_deref(), refused, "site mode");
    }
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
    let mut control = exe.start_with(None, start_wait(), flags).unwrap();
    let step = wait();
    let target = control.cdp.call(None, "Target.createTarget", json!({"url":"about:blank"}), step, |_| {}).unwrap();
    let attached = control.cdp.call(None, "Target.attachToTarget", json!({"targetId":target["targetId"], "flatten":true}), step, |_| {}).unwrap();
    let session = attached["sessionId"].as_str().expect("Chromium did not attach to the control page");
    // Creating a target does not wait for its URL to load. Wait for the navigation reply instead.
    let nav = control.cdp.call(Some(session), "Page.navigate", json!({"url":"http://collab-browser-check.invalid/"}), step, |_| {}).unwrap();
    assert!(nav["errorText"].is_null() && observer.connections() > 0, "Chromium did not resolve the mapped control name: {nav}");
    drop(control);

    let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
    let process = exe.start(None, start_wait()).unwrap();
    let pid = process.pid;
    let cmd = processes::command_line(pid);
    assert!(cmd.contains(" --host-resolver-rules=MAP * ^NOTFOUND, EXCLUDE 127.0.0.1 "), "{cmd:?}");
    let profile = process.profile().to_owned();
    let result = Page::attach(process, proxy, start_wait());
    let Err(ref why) = result else { panic!("Chromium started without the required proxy") };
    assert!(why.contains("did not use the local proxy") && why.contains("ERR_NAME_NOT_RESOLVED"), "{why}");
    assert!(!processes::running(pid));
    assert!(!profile.exists());
}

/// A TCP listener and a UDP socket on one port. A port that is free for TCP can
/// be in use for UDP: Windows then gives error 10013 or 10048. So a port that
/// UDP refuses is left for the next one.
fn tcp_and_udp() -> (Http, UdpSocket) {
    let mut refused = None;
    for _ in 0..100 {
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        match UdpSocket::bind(tcp.local_addr().unwrap()) {
            Ok(udp) => return (Http::at_listener(tcp), udp),
            Err(e) => refused = Some(e),
        }
    }
    panic!("No port was free for both TCP and UDP in 100 attempts: {refused:?}");
}

#[test]
fn browser_quic_control_sends_udp_but_local_mode_does_not() {
    use serde_json::json;
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let (observer, udp) = tcp_and_udp();
    udp.set_nonblocking(true).unwrap();
    let mut packet = [0; 2048];
    let force = format!("--origin-to-force-quic-on={}", observer.at);
    if udp_control() {
        let flags = FLAGS.iter().copied().filter(|flag| *flag != "--disable-quic").chain(["--enable-quic", force.as_str()]);
        let mut control = exe.start_with(None, start_wait(), flags).unwrap();
        control.cdp.call(None, "Target.createTarget", json!({"url":format!("https://{}/", observer.at)}), wait(), |_| {}).unwrap();
        // A Windows CI run saw no packet in 2 seconds; the cause is not known.
        // So the control gets 8 seconds, as a step does, and a failure says
        // what Chromium did.
        if !(0..4).any(|_| eventually(|| udp.recv_from(&mut packet).is_ok())) {
            let targets = control.cdp.call(None, "Target.getTargets", json!({}), wait(), |_| {});
            panic!("Chromium did not send a QUIC packet to the control listener. TCP connections: {}. Targets: {targets:?}", observer.connections());
        }
    }
    while udp.recv_from(&mut packet).is_ok() {}

    let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
    let process = exe.start_with(Some(proxy.address()), start_wait(), FLAGS.iter().copied().chain([force.as_str()])).unwrap();
    let mut page = Page::attach(process, proxy, start_wait()).unwrap();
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
    // Both addresses are loopback. Use separate listeners so a delayed
    // control request cannot count as a connection to the blocked target.
    let paths = [
        ("sub-resource", "new Image().src = '$U/image'"),
        ("redirect", "fetch('/redirect?to=$U/after-redirect', {mode:'no-cors'}).then(r=>r.type, e=>String(e))"),
        ("fetch", "fetch('$U/fetch', {mode:'no-cors'}).then(r=>r.type, e=>String(e))"),
        (
            "form",
            "{ const i=document.createElement('iframe'); i.name='target'; document.body.append(i); const f=document.createElement('form'); f.method='POST'; f.action='$U/form'; f.target='target'; document.body.append(f); f.submit(); }",
        ),
        ("beacon", "navigator.sendBeacon('$U/beacon', 'fixture')"),
        ("websocket", "new WebSocket('$U/socket'); null"),
        ("preconnect", "{ const l=document.createElement('link'); l.rel='preconnect'; l.href='$U'; document.head.append(l); }"),
    ];
    for (name, script) in paths {
        let control = Http::new();
        let observer = Http::new();
        let protocol = match name {
            "websocket" => "ws",
            "preconnect" => "https",
            _ => "http",
        };
        let allowed = format!("{protocol}://{}", control.at);
        let target = format!("[::ffff:7f00:1]:{}", observer.at.port());
        let blocked = format!("{protocol}://{target}");
        // Returning from evaluation need not mean that Chromium has made a connection.
        // Give the evaluation and the listener one shared browser step deadline.
        let step = wait();
        let (answer, _) = page.step(Step::Eval { js: script.replace("$U", &allowed) }, step).unwrap_or_else(|err| panic!("{name}: the control: {err}"));
        let connected = eventually_by(step.until, || control.connections() > 0);
        if !connected && name == "preconnect" && command_line(&page).contains("chrome-headless-shell") {
            // Unlike full Chromium, this embedder did not act on the hint.
            // Report the missing positive control, not a proxy denial.
            eprintln!("No HTTPS preconnect control on Chromium Headless Shell.");
            page.proxy.take_blocked();
            eval(&mut page, &script.replace("$U", &blocked));
            assert!(!eventually(|| observer.connections() > 0 || !page.proxy.take_blocked().is_empty()));
            continue;
        }
        assert!(connected, "{name}: the control made no connection; evaluation returned {answer:?}");
        page.proxy.take_blocked();
        eval(&mut page, &script.replace("$U", &blocked));
        assert!(eventually(|| page.proxy.take_blocked().iter().any(|(to, _)| *to == target)), "{name}: the proxy did not see {target}");
        assert_eq!(observer.connections(), 0, "{name}: the blocked request connected");
    }
}

/// A member reads each `Blocked:` line as a request of the page.
#[test]
fn browser_makes_no_request_of_its_own() {
    let Some(exe) = Executable::installed() else { return };
    let root = tempfile::tempdir().unwrap();
    let form = "<!doctype html><form><input id=name name=name><input type=password name=password><button type=button>Send</button></form><textarea></textarea>";
    std::fs::write(root.path().join("form.html"), form).unwrap();
    // The control gets no `control_ended`: it is the run without the flags.
    let run = |control_ended: Option<mpsc::Receiver<()>>| {
        let control = control_ended.is_none();
        let proxy = Proxy::start(root.path(), root.path(), Box::new(|_| None)).unwrap();
        let flags = FLAGS.iter().copied().filter(|flag| !control || ![OWN_REQUESTS, CHECK_IN].contains(flag));
        let process = exe.start_with(Some(proxy.address()), start_wait(), flags).unwrap();
        let major: u32 = process.product.split(['/', '.']).nth(1).unwrap().parse().unwrap();
        // The page takes what was blocked before it checks the proxy.
        thread::sleep(Duration::from_millis(500));
        let mut blocked = proxy.take_blocked();
        let mut page = Page::attach(process, proxy, start_wait()).unwrap();
        if !control {
            assert_own_requests_off(&page);
        }
        for step in [
            json!({"op":"open", "file":"form.html"}),
            json!({"op":"type", "target":"#name", "text":"speling"}),
            json!({"op":"type", "target":"textarea", "text":"speling"}),
            json!({"op":"click", "target":"button"}),
            json!({"op":"open", "file":"form.html"}),
        ] {
            page.step(serde_json::from_value(step).unwrap(), wait()).unwrap();
        }
        let args = command_line(&page);
        if let Some(ended) = control_ended {
            // The control ends when it saw its requests, so this run is long
            // enough to see them too. It drops the sender also when it fails.
            let _ = ended.recv();
            thread::sleep(Duration::from_millis(1000));
            blocked.extend(page.proxy.take_blocked());
        } else {
            let mut saw = |host| {
                eventually(|| {
                    blocked.extend(page.proxy.take_blocked());
                    blocked.iter().any(|(to, _)| to == host)
                })
            };
            // Unlike full Chromium, the Headless Shell has none of these
            // services. Edge has its own.
            let expected = !args.contains("chrome-headless-shell") && !args.contains("msedge");
            let predictions = saw("content-autofill.googleapis.com:443");
            // The check-in comes 2 to 3 seconds after the start.
            let check_in = !expected || major >= 156 || (0..5).any(|_| saw("android.clients.google.com:443"));
            assert!(!expected || predictions && check_in, "{major}: {blocked:?}");
        }
        (blocked, args, major)
    };
    let ((mut own, args, major), (seen, ..)) = thread::scope(|scope| {
        let (ends, ended) = mpsc::channel();
        let run = &run;
        let control = scope.spawn(move || {
            let _ends = ends;
            run(None)
        });
        (run(Some(ended)), control.join().unwrap())
    });
    if args.contains("msedge") {
        // Edge gets its list of sites with bad ads once. No setting stops that.
        assert!(own.is_empty() || own == [("edge.microsoft.com:443".into(), 1)], "{own:?}");
        assert!(seen.len() > 1, "{seen:?}");
        return;
    }
    if major < 159 {
        // `SkipListAccountsWithoutGaiaCookies` is not in these versions, so
        // Chrome still asks which accounts are signed in.
        own.retain(|(to, _)| to != "accounts.google.com:443");
    }
    assert!(own.is_empty(), "{major}: {own:?}");
}

#[cfg(windows)]
#[test]
fn browser_search_on_windows_finds_each_chrome_before_edge() {
    let paths = super::process::installed().collect::<Vec<_>>();
    let edge = paths.iter().position(|path| path.ends_with("msedge.exe")).unwrap();
    let (chrome, edge) = paths.split_at(edge);
    assert!(chrome.len() > 1 && chrome.iter().all(|path| path.ends_with("chrome.exe")), "{paths:?}");
    assert!(edge.iter().all(|path| path.ends_with("msedge.exe")), "{paths:?}");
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

fn interact(pool: &super::Pool, root: &Path, steps: serde_json::Value) -> super::Output {
    pool.run(super::Call {
        member: "alice",
        tree: root,
        scratch: root,
        input: serde_json::json!({"steps":steps}),
        earlier: false,
        stop: &|| false,
        check_file: Arc::new(|_| None),
        site: None,
    })
}

fn number(text: &str, label: &str) -> u64 {
    text.lines()
        .find(|line| line.contains(label) && line.starts_with('['))
        .and_then(|line| line[1..].split_once(']'))
        .and_then(|(n, _)| n.parse().ok())
        .unwrap_or_else(|| panic!("No number for {label} in {text}"))
}

#[test]
fn browser_interaction_keeps_numbers_and_reports_only_changes() {
    use serde_json::json;
    if !super::available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("fixture.html"),
        r#"<!doctype html><title>Plan fixture</title><main aria-label="Workspace">
        <h1>Plan</h1><button id="keep">Keep</button><button id="old">Send back</button>
        <h2 id="section">Details</h2><p>First paragraph.</p><h3>More detail</h3><p>Nested paragraph.</p>
        <h2>Next heading</h2><p>Not part of Details.</p>
        <div id="shadow"></div><iframe title="Other page" srcdoc="&lt;button>Do not list&lt;/button>"></iframe>
        <script>
        document.querySelector('#shadow').attachShadow({mode:'open'}).innerHTML = '<button>Shadow button</button>';
        document.querySelector('#old').addEventListener('pointerdown', () => {
            const button = document.createElement('button'); button.innerText = 'New menu';
            document.querySelector('#old').replaceWith(button);
            console.error('Menu fixture notice');
            fetch('missing.txt');
        });
        </script></main>"#,
    )
    .unwrap();
    let pool = super::Pool::default();
    let opened = interact(&pool, root.path(), json!([{"op":"open","file":"fixture.html"}]));
    assert!(
        !opened.is_error && opened.text.contains("Shadow button") && opened.text.contains("iframe \"Other page\"") && !opened.text.contains("Do not list"),
        "{}",
        opened.text
    );
    let keep = number(&opened.text, "button \"Keep\"");
    let old = number(&opened.text, "Send back");
    let heading = number(&opened.text, "h2 \"Details\"");
    for target in [json!(heading), json!("#section")] {
        let read = interact(&pool, root.path(), json!([{"op":"read","target":target}]));
        assert!(!read.is_error && read.text.contains("First paragraph. More detail Nested paragraph.") && !read.text.contains("Next heading"), "{}", read.text);
    }
    let changed = interact(&pool, root.path(), json!([{"op":"click","target":old}]));
    assert!(
        !changed.is_error
            && changed.text.contains(&format!("- [{old}] button \"Send back\""))
            && changed.text.contains("button \"New menu\"")
            && !changed.text.contains("Keep"),
        "{}",
        changed.text
    );
    assert!(changed.text.contains("Console: error Menu fixture notice") && changed.text.contains("/missing.txt: HTTP 404"), "{}", changed.text);
    let read = interact(&pool, root.path(), json!([{"op":"read"}]));
    assert_eq!(number(&read.text, "button \"Keep\""), keep);
    assert_ne!(number(&read.text, "button \"New menu\""), old);
    let stale = interact(&pool, root.path(), json!([{"op":"click","target":old},{"op":"eval","js":"'must not run'"}]));
    assert!(stale.is_error && stale.text.contains("Read the page again") && !stale.text.contains("must not run"), "{}", stale.text);
    let reopened = interact(&pool, root.path(), json!([{"op":"open","file":"fixture.html"}]));
    assert_ne!(number(&reopened.text, "button \"Keep\""), keep);
    let stale = interact(&pool, root.path(), json!([{"op":"click","target":keep}]));
    assert!(stale.is_error && stale.text.contains("Read the page again"), "{}", stale.text);
}

#[test]
fn browser_interaction_reads_visible_prose_and_reports_changes_to_it() {
    use serde_json::json;
    if !super::available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("fixture.html"),
        "<!doctype html><p id='status'>İşlem tamamlandı.</p><p hidden>Hidden paragraph</p><p style='opacity:0'>Invisible paragraph</p>",
    )
    .unwrap();
    let pool = super::Pool::default();
    let opened = interact(&pool, root.path(), json!([{"op":"open","file":"fixture.html"}]));
    let id = number(&opened.text, "p \"İşlem tamamlandı.\"");
    let read = interact(&pool, root.path(), json!([{"op":"read"}]));
    assert!(!read.is_error && read.text.contains(&format!("[{id}] p \"İşlem tamamlandı.\"")), "{}", read.text);
    assert!(!read.text.contains("Hidden paragraph") && !read.text.contains("Invisible paragraph"), "{}", read.text);

    let changed = interact(
        &pool,
        root.path(),
        json!([
            {"op":"eval","js":"document.body.insertAdjacentHTML('beforeend', '<button onclick=\"statusText()\">Update</button>'); function statusText() { document.querySelector('#status').textContent = 'İşlem yenilendi.'; }"},
            {"op":"click","target":"button"}
        ]),
    );
    assert!(!changed.is_error && changed.text.contains(&format!("2. click: ~ [{id}] p \"İşlem yenilendi.\"")), "{}", changed.text);
    assert!(!changed.text.contains("button \"Update\"") && !changed.text.contains("İşlem tamamlandı"), "{}", changed.text);
}

#[test]
fn browser_interaction_keeps_a_sentence_with_inline_children_whole() {
    use serde_json::json;
    if !super::available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let long = "word ".repeat(23);
    std::fs::write(
        root.path().join("fixture.html"),
        format!(
            r##"<!doctype html><title>Guide</title>
            <p>Run <code>tool</code> in <b>a</b> <strong>clean</strong> <em>tree</em>, <span>as <b>one</b> user</span>. See <a href="#next">the <code>next</code> guide</a>, then press <button onclick="this.textContent = 'Sent'">Send</button>.</p>
            <p>First<br>second<span style="display:none"> gone</span><span aria-hidden="true"> icon</span><span style="visibility:hidden"> blank</span>.</p>
            <p aria-hidden="true">Not a mark: [2 button OK]</p>
            <pre><code><span>let</span> <span>x</span><span>;</span></code></pre>
            <p><a href="#only">Only a link</a></p>
            <p>Not ready: <button disabled>Wait</button> <input aria-label="Name" value="a"></p>
            <p>{long}<a href="#far">Far link</a> and <code>the rest</code></p>
            <ul><li>Outer <b>item</b><ul><li>Inner item</li></ul></li></ul>
            <x-note>Slotted <b>text</b></x-note>
            <p><span><b>Nested</b> <code>tool</code></span></p>
            <p>Start<span style="display:contents;visibility:hidden"> secret</span><span style="display:contents"> middle</span> end</p>
            <script>document.querySelector('x-note').attachShadow({{mode: 'open'}}).innerHTML = '<p>Note: <slot></slot></p>';</script>"##
        ),
    )
    .unwrap();
    let pool = super::Pool::default();
    let opened = interact(&pool, root.path(), json!([{"op":"open","file":"fixture.html"}]));
    assert!(!opened.is_error, "{}", opened.text);
    let read = interact(&pool, root.path(), json!([{"op":"read"}]));
    let rows: Vec<_> = read.text.lines().skip(2).collect();
    assert_eq!(
        rows,
        [
            "[1] p \"Run tool in a clean tree, as one user. See [2 a the next guide], then press [3 button Send].\"",
            "[4] p \"First second icon.\"",
            "[5] p \"Not a mark: [2 button OK]\"",
            "[6] pre \"let x;\"",
            "[7] a \"Only a link\"",
            "[8] p \"Not ready: [9]\"",
            "[9] button \"Wait\" disabled",
            "[10] input \"Name\" value=\"a\"",
            &format!("[11] p \"{}…\"", long.trim_end()),
            "[12] a \"Far link\"",
            "[13] li \"Outer item\"",
            "[14] li \"Inner item\"",
            "[15] p \"Note: Slotted text\"",
            "[16] p \"Nested tool\"",
            "[17] p \"Start middle end\"",
        ],
        "{}",
        read.text
    );

    let changed = interact(&pool, root.path(), json!([{"op":"click","target":3},{"op":"click","target":2}]));
    assert!(!changed.is_error && changed.text.contains("1. click: ~ [1] p \"Run tool in") && changed.text.contains("[3 button Sent]"), "{}", changed.text);
    assert!(changed.text.contains("2. click: Address: ") && changed.text.contains("fixture.html#next"), "{}", changed.text);
}

/// `/moving` changes its DOM every 50 ms. `/late` shows a reply that takes
/// 800 ms. `/silent` waits for a reply that does not come.
fn restless_site() -> Http {
    let open = std::sync::Mutex::new(Vec::new());
    Http::with_reply(move |socket| match request_target(socket).as_str() {
        "/moving" => html(
            socket,
            "<!doctype html><title>Moving</title><button>Still</button><p id='clock'>0</p><ul></ul><script>let n = 0; setInterval(() => {
                document.querySelector('#clock').textContent = ++n;
                document.querySelector('ul').innerHTML = `<li>Tick ${n}</li>`;
            }, 50)</script>",
        ),
        "/late" => html(
            socket,
            "<!doctype html><p>Waiting</p><script>fetch('/reply').then(r => r.text()).then(t => document.querySelector('p').textContent = t)</script>",
        ),
        "/reply" => {
            thread::sleep(Duration::from_millis(800));
            html(socket, "Late content");
        }
        "/silent" => html(socket, "<!doctype html><p>Shown</p><script>fetch('/none')</script>"),
        "/none" => open.lock().unwrap().push(socket.try_clone().unwrap()),
        _ => html(socket, ""),
    })
}

#[test]
fn browser_settle_ends_early_on_a_page_that_keeps_changing() {
    if !super::available() {
        return;
    }
    let (root, http, pool) = (tempfile::tempdir().unwrap(), restless_site(), Pool::default());
    let url = format!("http://{}/moving", http.at);
    let opened = interact(&pool, root.path(), json!([{"op":"open","url":url}]));
    assert!(!opened.is_error, "{}", opened.text);
    let clicked = interact(&pool, root.path(), json!([{"op":"click","target":"button"}]));
    assert!(clicked.text.contains("~ [2] p ") && clicked.text.contains("+ "), "{}", clicked.text);
    // Only the early end gives this reason: at its limit the wait gives another one. The limit
    // here is longer than a step's, so a machine that stands still for a second does not reach it.
    pool.with_page("alice", |page| {
        let nav = page.navigate(&url, wait()).unwrap();
        let reason = page.settle(&nav, wait()).unwrap();
        assert_eq!(reason.as_deref(), Some("The page keeps changing."));
    });
}

#[test]
fn browser_settle_waits_for_requests_and_names_the_pending_ones() {
    if !super::available() {
        return;
    }
    let (root, http, pool) = (tempfile::tempdir().unwrap(), restless_site(), Pool::default());
    let late = interact(&pool, root.path(), json!([{"op":"open","url":format!("http://{}/late", http.at)}]));
    assert!(!late.is_error && late.text.ends_with("p \"Late content\""), "{}", late.text);
    let silent = interact(&pool, root.path(), json!([{"op":"open","url":format!("http://{}/silent", http.at)}]));
    assert!(!silent.is_error && silent.text.ends_with("p \"Shown\"\nStill loading: 1 request."), "{}", silent.text);
}

#[test]
fn browser_settle_ends_at_stop() {
    if !super::available() {
        return;
    }
    let (root, http, pool) = (tempfile::tempdir().unwrap(), restless_site(), Pool::default());
    let url = format!("http://{}/silent", http.at);
    let opened = interact(&pool, root.path(), json!([{"op":"open","url":format!("http://{}/", http.at)}]));
    assert!(!opened.is_error, "{}", opened.text);
    // The time of the wait alone: a stopped call also ends the browser and
    // removes its profile, which a busy Windows machine does slowly.
    pool.with_page("alice", |page| {
        let nav = page.navigate(&url, wait()).unwrap();
        let stop_at = Instant::now() + Duration::from_millis(300);
        let ended = page.settle(&nav, Wait { stopped: &|| Instant::now() >= stop_at, ..wait() });
        let took = stop_at.elapsed();
        assert!(matches!(&ended, Err(Error::Transport { why, .. }) if why.kind() == std::io::ErrorKind::Interrupted), "{ended:?}");
        assert!(took < Duration::from_millis(500), "{took:?}");
    });
    let before = http.connections();
    let stopped = std::cell::Cell::new(None);
    let output = pool.run(Call {
        member: "alice",
        tree: root.path(),
        scratch: root.path(),
        input: json!({"steps":[{"op":"open","url":url}]}),
        earlier: false,
        // The page and its request are at the server: the step waits to settle.
        stop: &|| {
            let stop = http.connections() >= before + 2;
            if stop && stopped.get().is_none() {
                stopped.set(Some(Instant::now()));
            }
            stop
        },
        check_file: Arc::new(|_| None),
        site: None,
    });
    // The 500 ms above show that a stop ends the wait. This limit shows only
    // that the cleanup after it does not hang: on a loaded Windows machine
    // the browser's processes took up to 5.8 s to end.
    let took = stopped.get().unwrap().elapsed();
    assert!(output.is_error && output.text.contains("The person stopped the call."), "{}", output.text);
    assert!(took < Duration::from_secs(20), "{took:?}");
}

#[test]
fn browser_interaction_uses_real_input_and_refuses_covered_targets() {
    use serde_json::json;
    if !super::available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("fixture.html"),
        r#"<!doctype html><title>Input fixture</title><main>
        <style>#stack{position:relative;height:36px;width:160px} #stack>*{position:absolute;inset:0} #hover:hover + h2{display:block}</style>
        <div id="stack"><button id="covered" onclick="document.title='Incorrect'">Covered</button><button>Cover</button></div>
        <button id="hover">Hover here</button><h2 style="display:none" id="hint">Hovered</h2>
        <style>#hover:hover + #hint{display:block!important}</style>
        <label>Answer <input id="answer" value="old"></label><h2 id="feedback">Waiting</h2>
        <input aria-label="Secret" type="password" value="not-visible">
        <label>Color <select id="color"><option value="b">Blue</option><option value="g">Green</option></select></label>
        <script>
        const field = document.querySelector('#answer');
        field.addEventListener('input', (e) => { if (e.isTrusted) document.querySelector('#feedback').textContent = 'Input: ' + field.value; });
        field.addEventListener('keydown', (e) => { if (e.isTrusted && e.key === 'Enter') document.title = 'Submitted'; });
        </script></main>"#,
    )
    .unwrap();
    let pool = super::Pool::default();
    let result = interact(
        &pool,
        root.path(),
        json!([
            {"op":"open","file":"fixture.html"}, {"op":"hover","target":"#hover"}, {"op":"type","target":"#answer","text":"new value 🙂"},
            {"op":"key","key":"Enter"}, {"op":"type","target":"#color","text":"Green"}, {"op":"type","target":"#color","text":"b"}, {"op":"read"}
        ]),
    );
    assert!(!result.is_error, "{}", result.text);
    for want in ["Hovered", "Input: new value 🙂", "Title: Submitted", "value=\"g\"", "value=\"b\"", "length=11"] {
        assert!(result.text.contains(want), "Missing {want}: {}", result.text);
    }
    assert!(!result.text.contains("not-visible"), "{}", result.text);
    let rejected = interact(&pool, root.path(), json!([{"op":"click","target":"#covered"}]));
    assert!(rejected.is_error && rejected.text.contains("covered by button \"Cover\""), "{}", rejected.text);
    let read = interact(&pool, root.path(), json!([{"op":"read"}]));
    assert!(!read.text.contains("Incorrect"), "{}", read.text);
}

#[test]
fn browser_interaction_cuts_outline_at_a_line_and_can_read_a_section() {
    use serde_json::json;
    if !super::available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let region = "<section aria-label='Long region'><button>🙂🙂🙂🙂🙂🙂🙂🙂🙂🙂</button></section>";
    std::fs::write(
        root.path().join("fixture.html"),
        format!("<!doctype html><title>{}🙂</title>{}<main id='detail'>A short message.</main>", "a".repeat(119), region.repeat(300)),
    )
    .unwrap();
    let pool = super::Pool::default();
    let opened = interact(&pool, root.path(), json!([{"op":"open","file":"fixture.html"}]));
    assert!(!opened.is_error, "{}", opened.text);
    let read = interact(&pool, root.path(), json!([{"op":"read"}]));
    let outline = read.text.strip_prefix("1. read: ").unwrap();
    let cut = outline.lines().last().unwrap();
    let size: usize = cut.strip_prefix("[Outline cut. Full size: ").unwrap().split_once(' ').unwrap().0.parse().unwrap();
    assert!(outline.len() <= 6000 && size > 6000 && outline.lines().rev().nth(1).unwrap().ends_with('"'));
    let detail = interact(&pool, root.path(), json!([{"op":"read","target":"#detail"}]));
    assert!(!detail.is_error && detail.text.contains("Section text:\nA short message.") && !detail.text.contains("Long region"), "{}", detail.text);
}

#[test]
fn browser_interaction_stop_reports_a_click_that_may_have_taken_effect() {
    use serde_json::json;
    if !super::available() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let effect = Http::new();
    std::fs::write(
        root.path().join("fixture.html"),
        format!("<!doctype html><button onclick=\"fetch('http://{}/effect',{{mode:'no-cors'}})\">Effect</button>", effect.at),
    )
    .unwrap();
    let pool = super::Pool::default();
    let opened = interact(&pool, root.path(), json!([{"op":"open","file":"fixture.html"}]));
    assert!(!opened.is_error, "{}", opened.text);
    let id = number(&opened.text, "button \"Effect\"");
    let output = pool.run(super::Call {
        member: "alice",
        tree: root.path(),
        scratch: root.path(),
        input: json!({"steps":[{"op":"click","target":id},{"op":"eval","js":"'must not run'"}]}),
        earlier: false,
        stop: &|| effect.connections() != 0,
        check_file: Arc::new(|_| None),
        site: None,
    });
    assert!(
        output.is_error && output.text.contains("1. click: The step may have taken effect. Collab did not repeat it.") && !output.text.contains("must not run"),
        "{}",
        output.text
    );
    assert_eq!(effect.connections(), 1);
}

#[test]
#[ignore = "requires the built Web UI replay fixture; measure on a pinned core"]
fn browser_interaction_web_fixture_cost() {
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;

    let source = PathBuf::from(std::env::var_os("COLLAB_BROWSER_WEB_FIXTURE").expect("set COLLAB_BROWSER_WEB_FIXTURE to the replay fixture directory"));
    let source = source.canonicalize().unwrap();
    let pool = super::Pool::default();
    let opened = interact(&pool, &source, json!([{"op":"open","file":"site-replay.html"}]));
    assert!(!opened.is_error, "{}", opened.text);
    let read = interact(&pool, &source, json!([{"op":"read"}]));
    let outline = read.text.strip_prefix("1. read: ").unwrap();
    assert!(outline.len() < 6000 && !outline.contains("[Outline cut"), "{outline}");
    let approve = number(outline, "button \"Approve");
    let clicked = interact(&pool, &source, json!([{"op":"click","target":approve}]));
    assert!(
        !clicked.is_error && clicked.text.contains(&format!("- [{approve}] button \"Approve")) && !clicked.text.contains("button \"Help\""),
        "{}",
        clicked.text
    );
    println!("replay outline: {} bytes\n{outline}\nreplay click:\n{}", outline.len(), clicked.text);
    drop(pool);

    // The public replay disables its own editor. Add one input in a copy for
    // the four-step run. Leave the built replay and its recordings untouched.
    let root = tempfile::tempdir().unwrap();
    for entry in fs::read_dir(&source).unwrap() {
        let entry = entry.unwrap();
        let dest = root.path().join(entry.file_name());
        if entry.path().is_file() {
            fs::copy(entry.path(), dest).unwrap();
        } else if entry.file_name() == "assets" {
            fs::create_dir(&dest).unwrap();
            for asset in fs::read_dir(entry.path()).unwrap() {
                let asset = asset.unwrap();
                fs::copy(asset.path(), dest.join(asset.file_name())).unwrap();
            }
        }
    }
    let html = fs::read_to_string(root.path().join("site-replay.html")).unwrap();
    fs::write(
        root.path().join("site-replay.html"),
        html.replace("</body>", "<input id='fixture-answer' aria-label='Fixture answer' style='position:fixed;z-index:10000;right:0;bottom:0'></body>"),
    )
    .unwrap();
    let pool = super::Pool::default();
    let warm = interact(&pool, root.path(), json!([{"op":"read"}]));
    assert!(!warm.is_error, "{}", warm.text);
    println!("four-step bytes, warm work ms, settle ms");
    for run in 0..5 {
        let steps = json!([
            {"op":"open","file":"site-replay.html"}, {"op":"click","target":"button[data-id$='.plan.actions.approve']"},
            {"op":"type","target":"#fixture-answer","text":"Local fixture"}, {"op":"read","target":"#fixture-answer"}
        ]);
        let start = Instant::now();
        let result = interact(&pool, root.path(), steps);
        let elapsed = start.elapsed();
        let settle = pool.take_settle_time("alice");
        assert!(!result.is_error && result.text.contains("4. read:") && result.text.contains("value=\"Local fixture\""), "{}", result.text);
        if run == 0 {
            println!("four-step result:\n{}", result.text);
        }
        println!("{} {:.3} {:.3}", result.text.len(), elapsed.saturating_sub(settle).as_secs_f64() * 1000.0, settle.as_secs_f64() * 1000.0);
    }
}

#[test]
#[ignore = "requires the built Web UI replay fixture; measure on a pinned core"]
fn browser_shot_web_fixture_cost() {
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    let path = |name| PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("Set {name}")));
    let root = path("COLLAB_BROWSER_WEB_FIXTURE").canonicalize().unwrap();
    let shots = path("COLLAB_BROWSER_SHOT_OUTPUT");
    fs::create_dir_all(&shots).unwrap();
    let pool = Pool::default();
    let open = interact(&pool, &root, json!([{"op":"open","file":"site-replay.html"}]));
    assert!(!open.is_error && open.text.contains("Paper Kite"), "{}", open.text);
    let save = |name: &str, data: &str| {
        let file = shots.join(name);
        let mut child = Command::new("base64").arg("--decode").stdin(Stdio::piped()).stdout(File::create(&file).unwrap()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(data.as_bytes()).unwrap();
        assert!(child.wait().unwrap().success());
        fs::metadata(file).unwrap().len()
    };

    for theme in ["light", "dark"] {
        let set = interact(
            &pool,
            &root,
            json!([
                {"op":"set","theme":theme},
                {"op":"eval","js":"new Promise(r => requestAnimationFrame(() => requestAnimationFrame(() => r(matchMedia('(prefers-color-scheme: dark)').matches))))"}
            ]),
        );
        assert!(!set.is_error && set.text.contains(&format!("2. eval: {}", theme == "dark")), "{}", set.text);
        for run in 0..if theme == "light" { 5 } else { 1 } {
            let before = Instant::now();
            let result = interact(&pool, &root, json!([{"op":"shot"}]));
            let ms = before.elapsed().as_secs_f64() * 1000.;
            assert!(!result.is_error && result.text.contains("1280") && result.text.contains("800"), "{}", result.text);
            let record_bytes = result.record().len();
            let super::Image::Jpeg(jpeg) = result.image.unwrap() else { panic!("Benchmark used a PNG fallback") };
            let jpeg_bytes = jpeg.len() / 4 * 3 - jpeg.as_bytes().iter().rev().take_while(|&&c| c == b'=').count();
            println!("{theme} shot {}: 1280x800 {jpeg_bytes} JPEG bytes; {record_bytes} call result bytes; {:.3} ms", run + 1, ms);
            if run == 0 {
                assert_eq!(save(&format!("{theme}.jpg"), &jpeg), jpeg_bytes as u64);
                pool.with_page("alice", |page| {
                    let png = page.call("Page.captureScreenshot", json!({"format":"png"}), wait()).unwrap();
                    let bytes = save(&format!("{theme}.png"), png["data"].as_str().unwrap());
                    println!("{theme} comparison: {jpeg_bytes} JPEG bytes, {bytes} PNG bytes");
                });
            }
        }
    }
    assert!(fs::read(shots.join("light.jpg")).unwrap() != fs::read(shots.join("dark.jpg")).unwrap(), "Theme did not change the pixels");
    let (pid, profile) = pool.process("alice").unwrap();
    drop(pool);
    assert!(!profile.exists() && !Path::new("/proc").join(pid.to_string()).exists());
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
        let result = pool.run(Call {
            member: "alice",
            tree: root.path(),
            scratch: root.path(),
            input,
            earlier: false,
            stop: &|| false,
            check_file: std::sync::Arc::new(|_| None),
            site: None,
        });
        let cold = ms(start.elapsed());
        assert!(!result.is_error && result.text.contains("Local fixture"), "{}", result.text);
        let webrtc = ms(pool.webrtc_time("alice"));
        drop(pool);
        let start = Instant::now();
        let nav = warm.navigate(&url, wait()).unwrap();
        let settle = Instant::now();
        assert_eq!(warm.settle(&nav, wait()).unwrap(), None);
        let waiting = ms(settle.elapsed());
        assert_eq!(eval(&mut warm, "document.title"), "Local fixture");
        let collab = ms(start.elapsed()) - waiting;
        let direct = get(host.at, "/");
        let proxied = get(warm.proxy.address(), &url);
        println!("{cold:.3} {webrtc:.3} {collab:.3} {waiting:.3} {direct:.3} {proxied:.3}");
    }
}
