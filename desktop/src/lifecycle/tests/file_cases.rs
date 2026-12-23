use std::os::unix::fs::symlink;

use serde_json::json;

use super::*;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const LINK: &str = "https://example.invalid/?a=one&b=two";

pub(super) fn fake_browser(tools: &Path, home: &Path) {
    let browser = tools.join("browser-fixture");
    fs::write(&browser, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$COLLAB_DESKTOP_TEST_DIR/opened-url\"\n").unwrap();
    fs::set_permissions(browser, fs::Permissions::from_mode(0o700)).unwrap();
    let apps = home.join("data/applications");
    fs::create_dir_all(&apps).unwrap();
    fs::write(
        apps.join("fixture-browser.desktop"),
        "[Desktop Entry]\nType=Application\nName=Fixture browser\nExec=browser-fixture %u\nMimeType=x-scheme-handler/https;\n",
    )
    .unwrap();
    fs::create_dir_all(home.join("config")).unwrap();
    fs::write(home.join("config/mimeapps.list"), "[Default Applications]\nx-scheme-handler/https=fixture-browser.desktop\n").unwrap();
}

pub(super) fn exercise(window: &WebviewWindow, paths: &Paths, dir: &Path) {
    let root = &paths.root;
    let text = root.join("sample.txt");
    let outside = dir.join("outside.png");
    let attachments = paths.data.join("attachments");
    fs::write(&text, "before").unwrap();
    fs::write(&outside, PNG).unwrap();
    let context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
    let picture = context.assets().get(&"/assets/icon-192.png".into()).unwrap();
    fs::write(root.join("picture.png"), &picture).unwrap();
    symlink(&outside, root.join("outside.png")).unwrap();
    assert_eq!(fs::metadata(&attachments).unwrap().permissions().mode() & 0o077, 0);

    let id = transport::workspace(window).unwrap().transport.lock().id;
    ready(window, id);
    context_menu_probe(window, true);
    window.eval(format!("window.outsideFixture = {}", json!(outside))).unwrap();
    js(
        window,
        "files",
        r#"
        const files = await post('/files', {path: ''});
        const listing = await files.text();
        check(files.ok && JSON.parse(listing).entries.some(entry => entry.name === 'sample.txt'), `listing ${files.status}: ${listing}`);
        const read = await post('/file', {path: 'sample.txt'});
        check(read.ok && read.headers.get('content-length') === '6' && await read.text() === 'before', 'read');
        const version = read.headers.get('x-collab-version');
        check(/^[0-9a-f]{64}$/.test(version), 'version');
        for (const [path, status] of [['.git/config', 400], ['../outside.png', 400], ['outside.png', 403]]) {
            check((await post('/file', {path})).status === status, path);
            check((await post('/file-save', {path, base: version, text: 'bad'})).status === status, 'write ' + path);
        }
        const external = await post('/image-preview', {path: window.outsideFixture});
        check(external.ok && external.headers.get('content-type') === 'image/png' && (await external.arrayBuffer()).byteLength === 8, 'external image');
        const project = {'x-collab-files': ''};
        check((await post('/image-preview', {path: 'picture.png'}, project)).ok, 'project image');
        check((await post('/image-preview', {path: 'outside.png'}, project)).status === 403, 'project image outside root');
        check((await post('/image-preview', {path: window.outsideFixture}, project)).status === 400, 'absolute project image');
        check((await post('/file-save', {path: 'sample.txt', base: version, text: 'after'})).ok, 'save');
        check((await post('/file-save', {path: 'sample.txt', base: version, text: 'stale'})).status === 409, 'version conflict');
        check((await upload()).status === 201, 'upload');
        check((await post('/unknown', {})).status === 404, 'limited routes');
        check((await post('/file', {path: 'notes.txt'}, {'collab-terminal': '0'})).status === 403, 'no old page');
        let unsafe = false;
        try { await window.__TAURI_INTERNALS__.invoke('open_external', {id: pageId, url: 'file:///etc/hosts'}); unsafe = true; } catch (_) {}
        check(!unsafe, 'external protocol refused');
        for (const command of ['start_help', 'start_releases']) {
            const result = await window.__TAURI_INTERNALS__.invoke(command).then(() => '', String);
            check(result === 'Command requires its local Collab page', command + ' refused in a project');
        }
    "#,
    );
    assert!(!dir.join("opened-url").exists());
    assert_eq!(fs::read_to_string(&text).unwrap(), "after");
    window
        .eval(format!(
            r#"{{
        const host = document.createElement('div');
        const root = host.attachShadow({{mode: 'open'}});
        const link = document.createElement('a');
        link.href = {};
        link.target = '_blank';
        link.onclick = event => event.stopPropagation();
        root.append(link);
        document.body.append(host);
        link.click();
        host.remove();
    }}"#,
            json!(LINK)
        ))
        .unwrap();
    until(|| dir.join("opened-url").is_file());
    assert_eq!(fs::read_to_string(dir.join("opened-url")).unwrap().trim_end(), LINK);
    assert_eq!(window.url().unwrap().path(), "/live.html");
}

fn ready(window: &WebviewWindow, id: u64) {
    until(|| crate::transport::workspace(window).unwrap().transport.lock().live(id));
}

pub(super) fn check_own_file(window: &WebviewWindow, content: &str, id: u64) {
    ready(window, id);
    js(
        window,
        &format!("own-file-{id}"),
        &format!(
            r#"
        const probe = {{path: 'notes.txt'}};
        const reply = await post('/file', probe, {{}}, {id});
        check(reply.ok && await reply.text() === {}, 'wrong project file');
        if ({id} > 1) check((await post('/file', probe, {{}}, {id} - 1)).status === 403, 'old page read');
    "#,
            json!(content)
        ),
    );
}
pub(super) fn check_restarted_files(window: &WebviewWindow, root: &Path, old: u64) {
    assert_eq!(fs::read_to_string(root.join("notes.txt")).unwrap(), "first window");
    let transport = &transport::workspace(window).unwrap().transport;
    let current = transport.lock().id;
    js(
        window,
        "obsolete-restart-page",
        &format!(
            "const invoke = window.__TAURI_INTERNALS__.invoke;
             const channel = '__CHANNEL__:' + window.__TAURI_INTERNALS__.transformCallback(() => {{}});
             check(await invoke('terminal_connect', {{channel, attachmentStopped: channel}}).then(() => false, () => true), 'old connect');
             check(await invoke('terminal_ack', {{id:{old}, count:0}}).then(() => false, () => true), 'old ack');
             await invoke('terminal_disconnect', {{id:{old}}});
             check((await post('/file', {{path: 'notes.txt'}}, {{}}, {old})).status === 403, 'old file grant');"
        ),
    );
    assert!(transport.lock().live(current), "a late request retired the new channel");
    check_own_file(window, "first window", current);
    window.reload().unwrap();
    until(|| transport.lock().id > current);
    let reloaded = transport.lock().id;
    check_own_file(window, "first window", reloaded);
}
fn js(window: &WebviewWindow, marker: &str, test: &str) {
    eval(window, marker, test);
    success(window, marker);
}

fn eval(window: &WebviewWindow, marker: &str, test: &str) {
    let page = transport::workspace(window).unwrap().transport.lock().id;
    window.eval(format!(r#"
        void (async () => {{
            const check = (valid, reason) => {{ if (!valid) throw Error(reason); }};
            const pageId = {page};
            const post = (path, value, additional = {{}}, page = pageId) => fetch('collab-files://localhost' + path, {{
                method: 'POST', mode: 'cors', credentials: 'omit',
                headers: {{'collab-terminal': String(page), 'collab-request': String(window.fixtureSequence = (window.fixtureSequence || 1000) + 1), ...additional}},
                body: value instanceof Uint8Array ? value : JSON.stringify(value),
            }});
            const upload = () => post('/attachment', Uint8Array.from([137,80,78,71,13,10,26,10]));
            try {{ {test} location.hash = '{marker}-ok'; }}
            catch (error) {{ location.hash = '{marker}-error:' + String(error); }}
        }})();
    "#)).unwrap();
}

fn success(window: &WebviewWindow, marker: &str) {
    until(|| {
        let url = window.url().unwrap();
        let fragment = url.fragment().unwrap_or_default();
        assert!(!fragment.starts_with(&format!("{marker}-error:")), "{fragment}");
        fragment == format!("{marker}-ok")
    });
}
