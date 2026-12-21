use std::thread;
use std::time::{Duration, Instant};

use super::*;
use tauri::ipc::{CallbackFn, InvokeResponse};
use tauri::webview::InvokeRequest;

fn input_local(window: &WebviewWindow, id: u64) -> InvokeResponse {
    input(window, &format!("{APP_ORIGIN}/live.html"), id)
}

fn recording() -> impl Iterator<Item = Vec<u8>> {
    include_str!("../../../web/fixtures/recorded-changes.jsonl").lines().filter_map(|line| {
        let (header, body) = line.split_once(",\"body\":")?;
        if !header.contains(r#""dir":"out""#) {
            return None;
        }
        let verb = header.split_once(r#""verb":""#)?.1.split_once('"')?.0;
        Some(format!("\x1b_tsp;{verb};{}\x1b\\", body.strip_suffix('}')?).into_bytes())
    })
}

fn until(terminal: &mut dyn Terminal, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut input = Vec::new();
    let mut buffer = [0; 1024];
    while Instant::now() < deadline {
        match terminal.read(&mut buffer, Some(deadline.saturating_duration_since(Instant::now()))).unwrap() {
            None => continue,
            Some(0) => break,
            Some(n) => input.extend_from_slice(&buffer[..n]),
        }
        if String::from_utf8_lossy(&input).contains(needle) {
            return String::from_utf8(input).unwrap();
        }
    }
    panic!("no {needle}: {:?}", String::from_utf8_lossy(&input));
}

#[test]
fn the_main_webview_replays_and_reattaches_when_reloaded() {
    let (term, receiver) = std::sync::mpsc::channel();
    let mut context: tauri::Context<Wry> = tauri::tauri_build_context!();
    context.config_mut().app.windows[0].url = tauri::WebviewUrl::App("live.html".into());
    let app = builder(tauri::Builder::default().any_thread())
        .setup(move |app| {
            let term = term.clone();
            project_window(app, "main", Lifecycle::default(), Some(Box::new(move |terminal, _| term.send(terminal).is_ok())))?;
            Ok(())
        })
        .build(context)
        .unwrap();
    let mut receiver = Some(receiver);
    let (completed, result) = std::sync::mpsc::channel();
    app.run_return(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let receiver = receiver.take().unwrap();
        let window = app.get_webview_window("main").unwrap();
        let app = app.clone();
        let completed = completed.clone();
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                for id in 1..=4 {
                    let mut terminal = receiver.recv_timeout(Duration::from_secs(8)).expect("packaged live page connects");
                    assert!(until(&mut *terminal, "\"term\":\"collab-web\"").starts_with("\x1b_tsp;r;"));
                    for frame in recording() {
                        terminal.write(&frame).unwrap();
                    }
                    assert!(until(&mut *terminal, "\"ev\":\"ack\"").contains("\"sf\":\"s1\""));
                    assert_eq!(workspace(&window).unwrap().transport.lock().id, id);
                    if id == 1 {
                        leave_pending_channel_payload(&window, &mut *terminal, id);
                        window.reload().unwrap();
                        // `on_page_load` closes the old input even when pagehide does not arrive.
                        until_closed(&mut *terminal, Duration::from_secs(3));
                    } else if id == 2 {
                        assert!(workspace(&window).unwrap().transport.lock().abandoned_bytes >= 8000);
                        assert!(matches!(input_local(&window, 1), InvokeResponse::Err(_)));
                        assert!(matches!(input(&window, "https://outside.invalid/", 2), InvokeResponse::Err(_)));
                        assert!(matches!(input_local(&window, 2), InvokeResponse::Ok(_)));
                        assert!(until(&mut *terminal, "key marker").ends_with("key marker"));
                        withhold_delivery_ack(&window, &mut *terminal);
                    } else if id == 3 {
                        // No subsequent write: the health probe detects one lost frame.
                        leave_pending_channel_payload(&window, &mut *terminal, id);
                        until_closed(&mut *terminal, Duration::from_secs(8));
                    } else {
                        // The same probes keep an idle connection open past the delivery deadline.
                        thread::sleep(Duration::from_secs(6));
                        assert_eq!(workspace(&window).unwrap().transport.lock().id, id);
                        assert!(matches!(input_local(&window, id), InvokeResponse::Ok(_)));
                        assert!(until(&mut *terminal, "key marker").ends_with("key marker"));
                    }
                }
                window.eval("location.assign('https://outside.invalid/')").unwrap();
                thread::sleep(Duration::from_millis(100));
                assert!(is_app(&window.url().unwrap(), APP_ORIGIN));
            }));
            completed.send(result).unwrap();
            app.exit(0);
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
}

fn leave_pending_channel_payload(window: &WebviewWindow, terminal: &mut dyn Terminal, id: u64) {
    window
        .eval(format!(
            "{{ const fetchChannel = window.fetch.bind(window);
                 const note = text => window.__TAURI_INTERNALS__.invoke('terminal_input', new TextEncoder().encode(text),
                    {{ headers: {{ 'collab-terminal': '{id}' }} }});
                 window.fetch = (url, options) => {{
                   if (!String(url).includes('__TAURI_CHANNEL__')) return fetchChannel(url, options);
                   window.fetch = fetchChannel;
                   note('pending fetch');
                   return new Promise(() => {{}});
                 }};
                 note('holding fetch'); }}",
        ))
        .unwrap();
    until(terminal, "holding fetch");
    terminal.write(&[b' '; 8000]).unwrap();
    until(terminal, "pending fetch");
}

fn withhold_delivery_ack(window: &WebviewWindow, terminal: &mut dyn Terminal) {
    window
        .eval(
            "const raf = window.requestAnimationFrame, held = [];
                 window.requestAnimationFrame = callback => held.push(callback);
                 window.resumeFrames = () => {
                   window.requestAnimationFrame = raf;
                   for (const callback of held) raf(callback);
                 };
                 window.__TAURI_INTERNALS__.invoke('terminal_input', new TextEncoder().encode('paused RAF'),
                    { headers: { 'collab-terminal': '2' } });",
        )
        .unwrap();
    until(terminal, "paused RAF");
    // ASCII outside an escape packet does not change the TSP scene.
    // A callback already scheduled before the pause can confirm one more window.
    for _ in 0..=128 {
        match terminal.write(&[b' '; 124]) {
            Ok(()) => continue,
            Err(err) => {
                assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
                window.eval("window.resumeFrames()").unwrap();
                return;
            }
        }
    }
    panic!("the terminal outlived its credit window without an acknowledgement");
}

fn input(window: &WebviewWindow, origin: &str, id: u64) -> InvokeResponse {
    let (result, response) = std::sync::mpsc::channel();
    let webview = window.as_ref().clone();
    let request = InvokeRequest {
        cmd: "terminal_input".into(),
        callback: CallbackFn(0),
        error: CallbackFn(1),
        url: origin.parse().unwrap(),
        body: InvokeBody::Raw(b"key marker".to_vec()),
        headers: [("collab-terminal".parse().unwrap(), id.to_string().parse().unwrap())].into_iter().collect(),
        invoke_key: window.app_handle().invoke_key().to_owned(),
    };
    window.run_on_main_thread(move || webview.on_message(request, Box::new(move |_, _, reply, _, _| result.send(reply).unwrap()))).unwrap();
    response.recv_timeout(Duration::from_secs(2)).unwrap()
}

fn until_closed(terminal: &mut dyn Terminal, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if terminal.read(&mut [0; 1024], Some(Duration::from_millis(50))).unwrap() == Some(0) {
            return;
        }
    }
    panic!("old terminal did not close");
}
