//! The settings of the terminals in the real window. `console/settings.rs` has the file without a page.

use super::*;

pub(super) const OPEN: &str =
    "!document.getElementById('console-settings').hidden && document.getElementById('console-settings').contains(document.activeElement)";
pub(super) const CLOSED: &str = "document.getElementById('console-settings').hidden && document.activeElement?.classList.contains('xterm-helper-textarea')";

pub(super) fn file() -> PathBuf {
    collab::platform::paths::collab_home().unwrap().join("desktop-terminal.json")
}

fn saved() -> serde_json::Value {
    fs::read(file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// The person changes a control of the panel.
fn set(page: &Webview, name: &str, value: &str) {
    page.eval(format!(
        "{{ const field = document.getElementById('console-settings').elements['{name}'];
            if (field instanceof RadioNodeList) [...field].find(one => one.value === '{value}').click();
            else if (field.type === 'checkbox') field.click();
            else {{ field.value = '{value}'; field.dispatchEvent(new Event('change', {{ bubbles: true }})); }} }}"
    ))
    .unwrap();
}

/// What a terminal that draws with elements looks like, and what its panel shows.
fn look(page: &Webview) -> serde_json::Value {
    let look = answer(
        page,
        "(() => { const style = (name, field) => getComputedStyle(document.querySelector(name))[field], fields = document.getElementById('console-settings').elements;
           return { behind: style('#console-screen', 'backgroundColor'), background: style('.xterm-scrollable-element', 'backgroundColor'), text: style('.xterm-rows', 'color'),
             font: style('.xterm-rows', 'fontFamily').split(',')[0].replaceAll('\"', ''), size: style('.xterm-rows', 'fontSize'), row: parseFloat(style('.xterm-rows > div', 'height')),
             weight: style('.xterm-rows span:not(.xterm-bold)', 'fontWeight'), chosenWeight: fields.font_weight.value,
             shown: [fields.scheme.value, fields.font.value, fields.size.value, fields.line_height.value, fields.cursor.value, fields.blink.checked, fields.scrollback.value, fields.copy_on_select.checked] }; })()",
    );
    serde_json::from_str(&look).unwrap_or_default()
}

const LIGHT: &str = "rgb(255, 255, 255)";
const DARK: &str = "rgb(13, 17, 23)";

#[test]
fn a_change_reaches_every_open_terminal_at_once_and_is_saved() {
    run("lifecycle::tests::console_cases::settings_cases::a_change_reaches_every_open_terminal_at_once_and_is_saved", 0, |app, start| {
        page_shows(start, "settings-start", "!document.getElementById('project-empty').hidden");
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let (kite, _) = project(app, "kite");
        let row = app.get_webview("tabs").unwrap();
        let others = [&kite, &row, start];
        for page in others {
            page.eval("window.told = 0; addEventListener('collab-console-settings', () => { window.told++; })").unwrap();
        }
        let pages: [_; 2] = std::array::from_fn(|_| open(app, "printf 'Normal \\033[1mBold\\033[0m\\n'"));
        for page in &pages {
            tabs::raise(page);
            until(|| page.is_front());
            page_shows(page, "settings-webgl", "document.querySelector('.xterm-screen canvas')");
            without_webgl(page);
        }
        let shells = pages.each_ref().map(|page| {
            tabs::raise(page);
            shell(app, page)
        });
        let [other, page] = &pages;
        assert!(!file().exists());
        let default = look(page);
        assert_eq!(default["shown"], serde_json::json!(["Collab", "", "13", "1.2", "block", false, "10,000", true]));
        assert_eq!(default["behind"], LIGHT);
        assert_eq!(default["weight"], "300");
        assert_eq!(default["chosenWeight"], "300");

        // The panel lies over the terminal, which keeps its width.
        let width = "document.querySelector('.xterm-screen').getBoundingClientRect().width";
        let before = answer(page, width);
        page.eval("window.__TAURI_INTERNALS__.invoke('console_menu', { selection: false })").unwrap();
        until(|| !popup(None).is_empty());
        popup(Some("Settings…"));
        page_shows(page, "settings-open", OPEN);
        until(|| popup(None).is_empty());
        assert_eq!(answer(page, width), before);
        page_shows(page, "settings-fonts", "document.getElementById('console-font').options.length > 1");
        let font: String = serde_json::from_str(&answer(page, "document.getElementById('console-font').options[1].value")).unwrap();
        let list = "[...document.getElementById('console-scheme').children].map(one => one.label)";
        assert_eq!(answer(page, list), r#"["Collab","Collab Light","Collab Dark","Dark","Light"]"#);
        let group = "['Dracula', 'Solarized Light'].map(name => [...document.getElementById('console-scheme').options].find(one => one.value === name).parentElement.label)";
        assert_eq!(answer(page, group), r#"["Dark","Light"]"#);
        let weights = "[...document.getElementById('console-font-weight').options].map(one => one.text)";
        assert_eq!(answer(page, weights), r#"["Light (300)","Regular (400)","Medium (500)","Semibold (600)"]"#);

        let both = |what: &str, wanted: &dyn Fn(&serde_json::Value) -> bool| {
            let mut seen = serde_json::Value::Null;
            for page in &pages {
                let deadline = Instant::now() + LIMIT;
                while !wanted(&seen) {
                    assert!(Instant::now() < deadline, "{what}: {seen}");
                    seen = look(page);
                }
                seen = serde_json::Value::Null;
            }
        };
        set(page, "scheme", "Dracula");
        both("scheme", &|look| look["behind"] == "rgb(40, 42, 54)" && look["background"] == look["behind"] && look["text"] == "rgb(248, 248, 242)");
        set(page, "font", &font);
        both("font", &|look| look["font"] == *font && look["shown"][1] == *font);
        for weight in [300, 400, 600, 500] {
            let normal = weight.to_string();
            set(page, "font_weight", &normal);
            both("font weight", &|look| look["weight"] == normal && look["chosenWeight"] == normal);
        }
        set(page, "size", "20");
        both("size", &|look| look["size"] == "20px");
        let row_height = look(page)["row"].as_f64().unwrap();
        set(page, "line_height", "2");
        both("line height", &|look| look["row"].as_f64().is_some_and(|row| row > row_height * 1.4) && look["shown"][3] == "2");
        set(page, "cursor", "bar");
        both("cursor", &|look| look["shown"][4] == "bar");
        // It shows behind the panel too, which has the keys.
        page_shows(page, "settings-cursor-behind", "document.querySelector('.xterm-cursor-bar')");
        set(page, "blink", "");
        both("blink", &|look| look["shown"][5] == true);
        for (typed, kept) in [("none", "10,000"), ("7", "1,000"), ("999,999,999,999", "100,000"), ("1500", "1,500")] {
            set(page, "scrollback", typed);
            both(typed, &|look| look["shown"][6] == kept);
        }
        set(page, "copy_on_select", "");
        both("copy", &|look| look["shown"][7] == false);
        let wanted = serde_json::json!({
            "scheme": "Dracula", "font": font, "font_weight": 500, "size": 20, "line_height": 2.0, "cursor": "bar", "blink": true, "scrollback": 1500, "copy_on_select": false,
        });
        assert_eq!(saved(), wanted);

        // The panel gives the keys back, and the shells are the same.
        press(app, (keys::Escape, 9), ModifierType::empty());
        page_shows(page, "settings-closed", CLOSED);
        for (page, pid) in pages.iter().zip(shells) {
            tabs::raise(page);
            assert_eq!(shell(app, page), pid, "a setting restarted a shell");
            page_shows(page, "settings-cursor", "document.querySelector('.xterm-cursor-bar.xterm-cursor-blink')");
        }
        // Only so many lines stay.
        line(app, page, "seq 3000; echo > ~/counted");
        written(page, "counted");
        // The page draws what the shell wrote after that.
        page_shows(page, "settings-counted", "document.querySelector('.xterm-rows').textContent.includes('2999')");
        page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'select-all' })); document.execCommand('copy')").unwrap();
        tabs::raise(page);
        press(app, (keys::C, 54), ctrl_shift());
        let lines = || on_main(app, |_| clipboard().wait_for_text().map_or(0, |text| text.lines().count()));
        until(|| (1500..1600).contains(&lines()));

        // A terminal that opens now has them from its start.
        let late = open(app, "");
        page_shows(&late, "settings-late", "document.querySelector('.xterm-screen canvas')");
        without_webgl(&late);
        assert_eq!(look(&late)["shown"], look(page)["shown"]);
        assert_eq!(look(&late)["background"], "rgb(40, 42, 54)");
        assert_eq!(look(&late)["weight"], "500");
        close_tab(&late);

        page.eval("document.getElementById('console-reset').click()").unwrap();
        both("defaults", &|look| *look == default);
        assert_eq!(
            saved(),
            serde_json::json!({
                "scheme": "Collab", "font": null, "font_weight": 300, "size": 13, "line_height": 1.2, "cursor": "block", "blink": false, "scrollback": 10000, "copy_on_select": true,
            })
        );
        for page in others {
            assert_eq!(answer(page, "window.told"), "0", "{} got the settings", page.label());
        }

        // `Collab` follows the theme of the app. A fixed scheme does not.
        let theme = |dark: bool| {
            start.eval(format!("for (let i = 0; i < 3 && collabTheme.snapshot().dark !== {dark}; i++) collabTheme.advance()")).unwrap();
            for page in &pages {
                page_shows(page, &format!("theme-{dark}"), &format!("window.collabTheme.snapshot().dark === {dark}"));
            }
        };
        theme(true);
        both("dark", &|look| look["background"] == DARK && look["behind"] == DARK);
        for (scheme, color) in [("Collab Light", LIGHT), ("Collab Dark", DARK), ("Solarized Light", "rgb(253, 246, 227)")] {
            set(page, "scheme", scheme);
            for dark in [false, true] {
                theme(dark);
                both(scheme, &|look| look["shown"][0] == scheme && look["background"] == color && look["behind"] == color);
                // The panel keeps the theme of the app.
                let panel = answer(page, "getComputedStyle(document.getElementById('console-settings')).colorScheme");
                assert_eq!(panel, if dark { "\"dark\"" } else { "\"light\"" });
            }
        }
        set(page, "scheme", "Collab");
        both("dark again", &|look| look["background"] == DARK);
        theme(false);
        both("light again", &|look| look["background"] == LIGHT);

        close_tab(page);
        close_tab(other);
        app.state::<Projects>().release(&kite);
        app.exit(0);
    });
}

#[test]
fn a_terminal_shows_the_defaults_for_what_it_cannot_use_and_keeps_the_file() {
    run("lifecycle::tests::console_cases::settings_cases::a_terminal_shows_the_defaults_for_what_it_cannot_use_and_keeps_the_file", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let opened = |step: &str, text: &str| {
            fs::write(file(), text).unwrap();
            let page = open(app, "");
            page_shows(&page, step, "document.querySelector('.xterm-screen canvas')");
            without_webgl(&page);
            assert_eq!(fs::read_to_string(file()).unwrap(), text, "a start changed the file");
            page
        };
        let page = opened("damaged", "{\"size\":");
        let default = look(&page);
        assert_eq!(default["shown"], serde_json::json!(["Collab", "", "13", "1.2", "block", false, "10,000", true]));
        close_tab(&page);
        until(|| !is_open(app, &page));

        // A name from another computer or a later version is not used and stays saved. It is no style either.
        let font = "Not Here\", serif; }";
        let page = opened("unknown", &serde_json::json!({ "scheme": "Of a later version", "font": font }).to_string());
        assert_eq!(look(&page), default);
        page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'settings' }))").unwrap();
        page_shows(&page, "unknown-open", OPEN);
        set(&page, "size", "14");
        until(|| saved()["size"] == 14);
        assert_eq!((&saved()["scheme"], &saved()["font"]), (&"Of a later version".into(), &font.into()));
        until(|| look(&page)["size"] == "14px");
        assert_eq!(look(&page)["font"], default["font"]);

        // A change that cannot be saved changes nothing, and the panel says so.
        fs::remove_file(file()).unwrap();
        fs::create_dir(file()).unwrap();
        fs::write(file().join("kept"), "").unwrap();
        set(&page, "size", "20");
        page_shows(
            &page,
            "not-saved",
            "(error => !error.hidden && error.textContent.startsWith('Could not save the settings: '))(document.getElementById('console-settings-error'))
                && document.getElementById('console-size').value === '14'",
        );
        assert_eq!(look(&page)["size"], "14px");
        fs::remove_dir_all(file()).unwrap();
        set(&page, "size", "20");
        until(|| look(&page)["size"] == "20px");
        page_shows(&page, "save-error-cleared", "document.getElementById('console-settings-error').hidden");
        // Find takes the place of the panel, and the panel that of Find.
        press(app, (keys::F, 41), ctrl_shift());
        page_shows(&page, "find-over-settings", "document.getElementById('console-settings').hidden && document.activeElement?.id === 'console-query'");
        page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'settings' }))").unwrap();
        page_shows(&page, "settings-over-find", &format!("document.getElementById('console-find').hidden && {OPEN}"));
        page.eval("document.getElementById('console-settings-close').click()").unwrap();
        page_shows(&page, "settings-cross", CLOSED);
        close_tab(&page);
        until(|| !is_open(app, &page));
        app.exit(0);
    });
}

#[test]
fn a_paste_goes_to_the_shell_only_from_the_terminal() {
    run("lifecycle::tests::console_cases::settings_cases::a_paste_goes_to_the_shell_only_from_the_terminal", 0, |app, _| {
        use webkit2gtk::WebViewExt;
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let page = open(app, "");
        page_shows(&page, "paste-webgl", "document.querySelector('.xterm-screen canvas')");
        without_webgl(&page);
        until(|| page.is_front());
        page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'settings' }))").unwrap();
        page_shows(&page, "paste-panel", OPEN);
        page.eval("window.pasted = 0; addEventListener('paste', () => { window.pasted++; }, { capture: true })").unwrap();
        on_main(app, |_| clipboard().set_text("leaked "));
        for id in ["console-settings", "console-scheme", "console-font", "console-reset"] {
            page.eval(format!("document.getElementById('{id}').focus()")).unwrap();
            assert!(page_has(&page, &format!("document.activeElement?.id === '{id}'")), "{id} has not the keys");
            // The event alone, and what the system's own key and menu do.
            put(&page, "leaked ");
            page.with_webview(|view| view.inner().execute_editing_command("Paste")).unwrap();
            press(app, (keys::V, 55), ctrl_shift());
            page_shows(&page, &format!("pasted-{id}"), "window.pasted === 3");
            page.eval("window.pasted = 0").unwrap();
        }

        // The field of the panel takes a paste itself.
        page.eval("{ const field = document.getElementById('console-scrollback'); field.focus(); field.select(); }").unwrap();
        on_main(app, |_| clipboard().set_text("2500"));
        press(app, (keys::v, 55), CTRL);
        page_shows(&page, "paste-field", "document.getElementById('console-scrollback').value === '2500'");
        press(app, (keys::Tab, 23), ModifierType::empty());
        until(|| saved()["scrollback"] == 2500);

        // The menu of the terminal gives it the keys, also while the panel is open. All that came to the shell is on this line.
        on_main(app, |_| clipboard().set_text("echo pasted > ~/said"));
        page.eval("document.querySelector('.xterm-screen').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: 60, clientY: 60 }))")
            .unwrap();
        until(|| !popup(None).is_empty());
        popup(Some("Paste"));
        until(|| popup(None).is_empty());
        page_shows(&page, "paste-terminal", &format!("({TEXT}).endsWith('echo pasted > ~/said')"));
        assert!(page_has(&page, &format!("({TEXT}) === 'trial$ echo pasted > ~/said' && !document.getElementById('console-settings').hidden")));
        line(app, &page, "");
        assert_eq!(written(&page, "said"), "pasted");
        close_tab(&page);
        until(|| !is_open(app, &page));
        app.exit(0);
    });
}

fn has_font(page: &Webview, family: &str) -> bool {
    page_has(page, &format!("[...document.getElementById('console-font').options].some(option => option.value === '{family}')"))
}

#[test]
fn bold_falls_back_when_normal_and_bold_use_the_same_face() {
    run("lifecycle::tests::console_cases::settings_cases::bold_falls_back_when_normal_and_bold_use_the_same_face", 0, |app, start| {
        page_shows(start, "weight-start", "!document.getElementById('project-empty').hidden");
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let page = open(app, "printf 'Normal Wg08  \\033[1mBold Wg08\\033[0m\\n'");
        page_shows(&page, "weight-webgl", "document.querySelector('.xterm-screen canvas')");
        without_webgl(&page);
        page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'settings' }))").unwrap();
        page_shows(&page, "weight-fonts", &format!("{OPEN} && document.getElementById('console-font').options.length > 1"));

        // Compare the pixels of the weights xterm requests, at the size of the terminal.
        let check = |family: &str, normal: i32, bold, distinct| {
            set(&page, "font_weight", &normal.to_string());
            let test = format!(
                r#"(() => {{
                    const plain = document.querySelector('.xterm-rows span:not(.xterm-bold)'),
                          strong = document.querySelector('.xterm-rows .xterm-bold');
                    if (!plain || !strong) return false;
                    const a = getComputedStyle(plain), b = getComputedStyle(strong);
                    if (!a.fontFamily.includes('{family}') || a.fontWeight !== '{normal}' || b.fontWeight !== '{bold}') return false;
                    const pen = document.createElement('canvas').getContext('2d', {{ willReadFrequently: true }});
                    const pixels = weight => {{
                        pen.clearRect(0, 0, 64, 24);
                        pen.font = `${{weight}} ${{a.fontSize}} ${{a.fontFamily}}`;
                        pen.fillText('Wg08', 0, 16);
                        return pen.getImageData(0, 0, 64, 24).data;
                    }};
                    const normal = pixels(a.fontWeight), same = other => pixels(other).every((part, index) => part === normal[index]);
                    return same(b.fontWeight) === !{distinct} && (a.fontWeight !== '600' || {distinct} || !same(400));
                }})()"#
            );
            page_shows(&page, &format!("weight-{}-{normal}-{bold}", family.replace(' ', "-")), &test);
        };
        if has_font(&page, "Liberation Mono") {
            set(&page, "font", "Liberation Mono");
            for (normal, bold) in [(300, 700), (400, 700), (500, 600), (600, 700)] {
                check("Liberation Mono", normal, bold, normal != 600);
            }
        }
        if has_font(&page, "JetBrains Mono") {
            set(&page, "font", "JetBrains Mono");
            for normal in [300, 400, 500, 600] {
                check("JetBrains Mono", normal, normal + 100, true);
            }
        }
        close_tab(&page);
        until(|| !is_open(app, &page));
        app.exit(0);
    });
}

/// The pictures of the panel, and of `Find` on a dark and on a light ready scheme.
pub(super) fn scenes(app: &tauri::AppHandle, page: &Webview, folder: &std::ffi::OsStr) {
    let window = app.get_window(tabs::window::LABEL).unwrap();
    let size = window.inner_size().unwrap();
    window.set_size(tauri::PhysicalSize::new(size.width, 620)).unwrap();
    page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'settings' }))").unwrap();
    page_shows(page, "scene-settings", &format!("{OPEN} && document.getElementById('console-font').options.length > 1"));
    screenshot(page, "terminal-settings", "document.getElementById('console-font-weight').value === '300'");
    let paints = |scheme: &str, color: &str| {
        set(page, "scheme", scheme);
        until(|| page_has(page, &format!("getComputedStyle(document.getElementById('console-screen')).backgroundColor === '{color}'")));
    };
    paints("Dracula", "rgb(40, 42, 54)");
    screenshot(page, "terminal-settings-dracula", "true");
    // The system draws the list, in a window of its own.
    let list = |_: &tauri::AppHandle| {
        use gtk::prelude::*;
        let mut windows = gtk::Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<gtk::Window>().ok());
        windows.any(|window| window.is_visible() && window.window_type() == gtk::WindowType::Popup)
    };
    let open_list = |id: &str, scene: &str| {
        let field: (f64, f64) = serde_json::from_str(&answer(
            page,
            &format!("(() => {{ const box = document.getElementById('{id}').getBoundingClientRect(); return [box.left + 20, box.top + 10]; }})()"),
        ))
        .unwrap();
        mouse_at(page, gtk::gdk::EventType::ButtonPress, field);
        until(|| on_main(app, list));
        screenshot_pixels(folder.to_owned(), scene);
        press(app, (keys::Escape, 9), ModifierType::empty());
        until(|| !on_main(app, list));
    };
    paints("Apprentice", "rgb(38, 38, 38)");
    open_list("console-scheme", "terminal-schemes");
    paints("Ayu Light", "rgb(248, 249, 250)");
    open_list("console-scheme", "terminal-schemes-light-group");
    open_list("console-font", "terminal-fonts");
    for (scheme, color, scene) in
        [("Dracula", "rgb(40, 42, 54)", "terminal-find-dracula"), ("Solarized Light", "rgb(253, 246, 227)", "terminal-find-solarized-light")]
    {
        paints(scheme, color);
        press(app, (keys::F, 41), ctrl_shift());
        page_shows(page, &format!("{scene}-open"), "document.activeElement?.id === 'console-query'");
        screenshot(page, scene, "document.getElementById('console-count').textContent.endsWith(' of 7')");
        press(app, (keys::Escape, 9), ModifierType::empty());
    }
    for (scheme, color, scene) in [
        ("TokyoNight Night", "rgb(26, 27, 38)", "terminal-tokyonight-night"),
        ("Everforest Light Hard", "rgb(242, 239, 223)", "terminal-everforest-light-hard"),
    ] {
        paints(scheme, color);
        assert_eq!(saved()["scheme"], scheme);
        screenshot(page, scene, "document.getElementById('console-settings').hidden");
    }
    set(page, "scheme", "Collab");
    until(|| saved()["scheme"] == "Collab");
    without_webgl(page);
    line(app, page, "printf '\\033[2J\\033[HNormal   Wg08 0123456789\\n\\033[1mBold     Wg08 0123456789\\033[0m\\n'");
    for (family, bold, scene) in
        [("JetBrains Mono", 400, "terminal-settings-weight-light-face"), ("Liberation Mono", 700, "terminal-settings-weight-two-faces")]
    {
        page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'settings' }))").unwrap();
        page_shows(page, "scene-font-weight", OPEN);
        let available = has_font(page, family);
        if available {
            set(page, "font", family);
        }
        press(app, (keys::Escape, 9), ModifierType::empty());
        if available {
            screenshot(
                page,
                scene,
                &format!(
                    "{CLOSED} && getComputedStyle(document.querySelector('.xterm-rows')).fontFamily.includes('{family}') && getComputedStyle(document.querySelector('.xterm-rows .xterm-bold')).fontWeight === '{bold}'"
                ),
            );
        }
    }
    window.set_size(size).unwrap();
}
