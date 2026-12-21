use std::os::unix::fs::symlink;

use collab::web::FileOperation;
use serde_json::json;

use super::*;
use crate::files::fixture;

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
    let text = root.join("notes.txt");
    let outside = dir.join("outside.png");
    let attachments = paths.data.join("attachments");
    fs::write(&text, "before").unwrap();
    fs::write(&outside, PNG).unwrap();
    let context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
    let picture = context.assets().get(&"/assets/icon-192.png".into()).unwrap();
    fs::write(root.join("picture.png"), &picture).unwrap();
    symlink(&outside, root.join("outside.png")).unwrap();
    assert_eq!(fs::metadata(&attachments).unwrap().permissions().mode() & 0o077, 0);

    ready(window, 1);
    window.eval(format!("window.outsideFixture = {}", json!(outside))).unwrap();
    js(
        window,
        "files",
        r#"
        const files = await post('/files', {path: ''});
        const listing = await files.text();
        check(files.ok && JSON.parse(listing).entries.some(entry => entry.name === 'notes.txt'), `listing ${files.status}: ${listing}`);
        const read = await post('/file', {path: 'notes.txt'});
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
        check((await post('/file-save', {path: 'notes.txt', base: version, text: 'after'})).ok, 'save');
        check((await post('/file-save', {path: 'notes.txt', base: version, text: 'stale'})).status === 409, 'version conflict');
        check((await post('/unknown', {})).status === 404, 'limited routes');
        check((await post('/file', {path: 'notes.txt'}, {'collab-terminal': '0'})).status === 403, 'no old page');
        let unsafe = false;
        try { await window.__TAURI_INTERNALS__.invoke('open_external', {id: 1, url: 'file:///etc/hosts'}); unsafe = true; } catch (_) {}
        check(!unsafe, 'external protocol refused');
    "#,
    );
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

    // /stop reaches the upload worker without HTTP; an upload which reached disk still rolls back.
    let (waiting, resume) = fixture::hold(FileOperation::Upload);
    eval(window, "upload-stopped", "check((await upload()).status === 409, 'stopped upload');");
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    submit(window, "/stop @all");
    until(|| fixture::canceled(window, "/attachment"));
    resume.send(()).unwrap();
    success(window, "upload-stopped");
    assert_eq!(fs::read_dir(&attachments).unwrap().count(), 0);

    fs::set_permissions(&attachments, fs::Permissions::from_mode(0o755)).unwrap();
    js(window, "upload-private", "check((await upload()).status === 500, 'private directory');");
    fs::set_permissions(&attachments, fs::Permissions::from_mode(0o700)).unwrap();
    // Hold the old window's save immediately before rename. Reload, then give the save its last check.
    let (waiting, resume) = fixture::hold(FileOperation::Save);
    eval(
        window,
        "old-save",
        r#"
        const read = await post('/file', {path: 'notes.txt'});
        await post('/file-save', {path: 'notes.txt', base: read.headers.get('x-collab-version'), text: 'stale'});
    "#,
    );
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    window.reload().unwrap();
    ready(window, 2);
    resume.send(()).unwrap();
    until(|| fixture::idle(window, "/file-save"));
    assert_eq!(fs::read_to_string(&text).unwrap(), "after");
    assert!(!fs::read_dir(root).unwrap().any(|entry| entry.unwrap().file_name().to_string_lossy().starts_with(".collab-save-")));
    let draft = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.ed"]')"#;
    page_shows(window, "draft-ready", draft);
    window
        .eval(format!(
            r#"{{
        const clipboardData = new DataTransfer();
        clipboardData.items.add(new File([Uint8Array.from({})], 'pasted.png', {{type: 'image/png'}}));
        ({draft}).dispatchEvent(new ClipboardEvent('paste', {{clipboardData, bubbles: true, cancelable: true, composed: true}}));
    }}"#,
            json!(picture.as_ref())
        ))
        .unwrap();
    page_shows(
        window,
        "image-marked",
        r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.ed"]')?.textContent.includes('[image image.png]')"#,
    );
    let image = fs::read_dir(&attachments).unwrap().next().unwrap().unwrap().path().join("image.png");
    assert_eq!(fs::read(&image).unwrap(), picture.as_ref());
    submit(window, "@alice Preview [image image.png]");
    let image_link = format!(
        "Array.from(document.querySelector('.tsp-surface')?.shadowRoot?.querySelectorAll('.cb-path-image') ?? []).find(link => link.title === {})",
        json!(image),
    );
    page_shows(window, "attachment-link", &image_link);
    window.eval(format!("({image_link}).click()")).unwrap();
    let image_visible = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('dialog[open] img[src^="blob:"]')?.naturalWidth === 192"#;
    page_shows(window, "attachment-visible", image_visible);
    screenshot(window, "attachment-preview", image_visible);
    window.eval(r#"document.querySelector('.tsp-surface').shadowRoot.querySelector('[aria-label="Close image"]').click()"#).unwrap();

    let folder = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.bar.extras.folder"][aria-expanded]')"#;
    page_shows(window, "folder-ready", folder);
    window.eval(format!("({folder}).click()")).unwrap();
    page_shows(window, "folder-open", r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[role="treeitem"][title="notes.txt"]')"#);
    window.eval(r#"document.querySelector('.tsp-surface').shadowRoot.querySelector('[role="treeitem"][title="notes.txt"]').click()"#).unwrap();
    let file_visible = r#"(() => {
        const viewer = document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('.cb-file-viewer');
        return viewer?.querySelector('.cb-file-content')?.textContent.includes('after') && getComputedStyle(viewer).display === 'grid';
    })()"#;
    page_shows(window, "file-visible", file_visible);
    screenshot(window, "file-viewer", file_visible);
    window.eval(r#"document.querySelector('.tsp-surface').shadowRoot.querySelector('[aria-label="Close file"]').click()"#).unwrap();
    page_shows(window, "file-closed", r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[role="treeitem"][title="picture.png"]')"#);
    window.eval(r#"document.querySelector('.tsp-surface').shadowRoot.querySelector('[role="treeitem"][title="picture.png"]').click()"#).unwrap();
    page_shows(window, "preview-visible", image_visible);
    screenshot(window, "image-preview", image_visible);
    js(
        window,
        "new-page",
        r#"
        const read = await post('/file', {path: 'notes.txt'}, {}, 2);
        check(read.ok && await read.text() === 'after', 'new generation reads');
        check((await post('/file-save', {path: 'notes.txt', text: 'stale'}, {}, 1)).status === 403, 'old generation rejects write');
    "#,
    );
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

pub(super) fn hold_restart_save(window: &WebviewWindow, id: u64) -> Sender<()> {
    // Hold the old request outside ProjectFiles' write lock so shutdown can pass it.
    let (waiting, resume) = fixture::hold_request(FileOperation::Save);
    eval(
        window,
        "restart-save-pending",
        &format!(
            "const read = await post('/file', {{path: 'notes.txt'}}, {{}}, {id});
             await post('/file-save', {{path: 'notes.txt', base: read.headers.get('x-collab-version'), text: 'stale'}}, {{}}, {id});"
        ),
    );
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    resume
}

pub(super) fn check_restarted_files(window: &WebviewWindow, root: &Path, old: u64) {
    until(|| fixture::idle(window, "/file-save"));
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
    window.eval(format!(r#"
        void (async () => {{
            const check = (valid, reason) => {{ if (!valid) throw Error(reason); }};
            const post = (path, value, additional = {{}}, page = 1) => fetch('collab-files://localhost' + path, {{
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
