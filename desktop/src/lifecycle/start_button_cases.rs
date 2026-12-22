use super::*;

#[test]
fn every_start_button_answers_the_pointer_and_shows_its_focus() {
    address_cases::run("lifecycle::tests::start_button_cases::every_start_button_answers_the_pointer_and_shows_its_focus", 0, buttons_case);
}

/// Show every button of the start page. The page's own code shows some of them only in states that need a project, an update or a second CLI.
const SETUP: &str = r##"
document.querySelectorAll('.projects [hidden], #terminal-cli-show').forEach(part => { part.hidden = false; });
document.getElementById('address-rows').innerHTML = '<li><button class="project-row">Row</button><button class="remove-project">Remove</button></li>'
    + '<li><button class="project-row">Row</button><button class="stop-project">Stop</button></li>';
document.getElementById('ssh-groups').innerHTML = '<li><button class="project-row" type="button">Row</button></li><li><button class="project-row" type="button">Row</button></li>';
document.getElementById('ssh-next').textContent = 'Connect';
document.getElementById('terminal-cli-action').textContent = 'Undo';
document.documentElement.style.scrollBehavior = 'auto';
window.checks = {
    parts: ['.projects button', '#address-dialog button', '#stop-dialog button', '#ssh-dialog button'],
    pick(part, index) {
        document.querySelector('dialog[open]')?.close();
        document.activeElement?.blur();
        const all = document.querySelectorAll(this.parts[part]);
        this.button = all[index];
        if (!this.button) { location.hash = `none/${part}/${index}`; return; }
        this.button.closest('dialog')?.showModal();
        document.activeElement?.blur();
        this.button.scrollIntoView({ block: 'center' });
        this.rest = this.fill();
        const box = this.button.getBoundingClientRect();
        location.hash = `at/${part}/${index}/${Math.round(box.left + 12)}/${Math.round(box.top + box.height / 2)}`;
    },
    fill() {
        const own = getComputedStyle(this.button), row = getComputedStyle(this.button.parentElement);
        return [own.backgroundColor, own.backgroundImage, own.textDecorationLine, this.button.matches('.project-row') && row.backgroundColor].join();
    },
    hovered() { return this.button.matches(':hover') && this.fill() !== this.rest && getComputedStyle(this.button).textDecorationLine === 'none'; },
    left() { return !this.button.matches(':hover') && this.fill() === this.rest; },
    contrast(a, b) {
        const light = color => color.match(/[\d.]+/g).slice(0, 3).map(part => part / 255)
            .map(part => part <= .04045 ? part / 12.92 : ((part + .055) / 1.055) ** 2.4).reduce((sum, part, index) => sum + part * [.2126, .7152, .0722][index], 0);
        const [dark, bright] = [light(a), light(b)].sort((x, y) => x - y);
        return (bright + .05) / (dark + .05);
    },
    ringed() {
        this.button.focus({ focusVisible: true });
        const ring = getComputedStyle(this.button), row = this.button.matches('.project-row');
        let under = this.button.parentElement;
        while (!getComputedStyle(under).backgroundColor.startsWith('rgb(')) under = under.parentElement;
        // A gap outside a filled button, or the inside of a row that has no fill, puts the ring on the surface.
        return ring.outlineStyle === 'solid' && ring.outlineWidth === '2px' && ring.outlineOffset === (row ? '-2px' : '2px')
            && this.contrast(ring.outlineColor, getComputedStyle(under).backgroundColor) >= 3;
    },
};
"##;

fn buttons_case(app: &tauri::AppHandle, start: &WebviewWindow) {
    page_shows(start, "buttons-start", "!document.getElementById('project-empty').hidden");
    start.eval(SETUP).unwrap();
    for dark in [false, true] {
        start.eval(format!("for (let i = 0; i < 3 && collabTheme.snapshot().dark !== {dark}; i++) collabTheme.advance()")).unwrap();
        page_shows(start, &format!("dark-{dark}"), &format!("collabTheme.snapshot().dark === {dark}"));
        let mut seen = 0;
        for part in 0..4 {
            for index in 0.. {
                let Some((x, y)) = pick(start, part, index) else { break };
                seen += 1;
                let name = format!("{part}-{index}-{dark}");
                point(start, x, y);
                page_shows(start, &format!("hovered-{name}"), "checks.hovered()");
                point(start, 1, 1);
                page_shows(start, &format!("left-{name}"), "checks.left()");
                page_shows(start, &format!("ringed-{name}"), "checks.ringed()");
            }
        }
        assert_eq!(seen, 24, "the page has other buttons than this test knows");
    }
    // A disabled button stays as it is.
    start.eval("document.getElementById('address-open').disabled = true").unwrap();
    let (x, y) = pick(start, 1, 1).unwrap();
    point(start, x, y);
    page_shows(start, "disabled", "checks.button.id === 'address-open' && checks.button.matches(':hover') && checks.fill() === checks.rest");
    app.exit(0);
}

/// Choose a button and return a point in it, or none after the last one.
fn pick(start: &WebviewWindow, part: usize, index: usize) -> Option<(i32, i32)> {
    start.eval(format!("checks.pick({part}, {index})")).unwrap();
    let (prefix, none) = (format!("at/{part}/{index}/"), format!("none/{part}/{index}"));
    let mut point = None;
    until(|| {
        let url = start.url().unwrap();
        let hash = url.fragment().unwrap_or_default();
        point = hash.strip_prefix(&prefix).and_then(|at| at.split_once('/')).map(|(x, y)| (x.parse().unwrap(), y.parse().unwrap()));
        point.is_some() || hash == none
    });
    point
}

/// Move the real pointer to a point of the page.
fn point(start: &WebviewWindow, x: i32, y: i32) {
    let window = start.clone();
    start
        .run_on_main_thread(move || {
            let native = window.gtk_window().unwrap();
            let (_, left, top) = native.window().unwrap().origin();
            let pointer = native.display().default_seat().unwrap().pointer().unwrap();
            pointer.warp(&native.display().default_screen(), left + x, top + y);
        })
        .unwrap();
}
