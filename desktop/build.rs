use std::{
    env,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

/// The desktop's own pages. They get the Web build's stylesheet and the logo.
const PAGES: [&str; 5] = ["shell.html", "lost.html", "projects.html", "tabs.html", "tab-tip.html"];
/// The files those pages load, copied as they are.
const FILES: [&str; 12] = [
    "lost.js",
    "shell.css",
    "shell.js",
    "projects.css",
    "projects.js",
    "tabs.css",
    "tabs.js",
    "tab-state.js",
    "tab-tip.css",
    "tab-tip.js",
    "tab-hover.js",
    "window-buttons.js",
];
/// The page of the terminal tab and its files. Only the feature `trial-console` puts them in the app.
const CONSOLE_PAGE: &str = "console.html";
const CONSOLE_FILES: [&str; 2] = ["console.css", "console.js"];
/// What build-web.mjs makes for that page.
const CONSOLE_BUILT: [&str; 3] = ["console-xterm.css", "console-xterm.js", "console-licenses.txt"];

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=../web");
    println!("cargo:rerun-if-changed=../src/app/logo.svg");
    println!("cargo:rerun-if-changed=build-web.mjs");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=tauri.windows.conf.json");
    println!("cargo:rerun-if-changed=pages");
    for name in ["NODE_ENV", "NODE_OPTIONS", "BROWSERSLIST", "BROWSERSLIST_ENV", "BROWSERSLIST_CONFIG"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR")?);
    write_changed(&out.join("tauri.windows.conf.json"), include_bytes!("tauri.windows.conf.json"))?;
    let web = out.join("web");
    let console = (env::var_os("CARGO_FEATURE_TRIAL_CONSOLE").is_some() && env::var_os("CARGO_CFG_UNIX").is_some()).then(|| out.join("console"));
    let (mut names, mut files) = (PAGES.to_vec(), FILES.to_vec());
    let mut build = Command::new("node");
    build.arg("build-web.mjs").arg(&out).env_remove("COLLAB_CONSOLE_DIR");
    if let Some(dir) = &console {
        names.push(CONSOLE_PAGE);
        files.extend(CONSOLE_FILES);
        build.env("COLLAB_CONSOLE_DIR", dir).args(CONSOLE_BUILT);
    }
    if !build.args(&names).args(&files).status()?.success() {
        return Err(io::Error::other("Could not build the Collab Web page").into());
    }
    let live = fs::read_to_string(web.join("live.html"))?;
    let stylesheet = live
        .lines()
        .map(str::trim_start)
        .find(|line| line.starts_with("<link rel=\"stylesheet\"") && line.contains("href=\"/assets/live-"))
        .ok_or_else(|| io::Error::other("Missing live stylesheet"))?;
    let pages = Path::new("pages");
    for name in names {
        let page = fs::read_to_string(pages.join(name))?;
        let page = page
            .replace("<!-- live-styles -->", stylesheet)
            .replace("<!-- collab-logo -->", include_str!("../src/app/logo.svg"))
            .replace("<!-- tab-tip -->", include_str!("pages/tab-tip-fragment.html"));
        write_changed(&web.join(name), page.as_bytes())?;
    }
    for name in files {
        write_changed(&web.join(name), &fs::read(pages.join(name))?)?;
    }
    if let Some(dir) = &console {
        for name in CONSOLE_BUILT {
            write_changed(&web.join(name), &fs::read(dir.join(name))?)?;
        }
    }

    let mut config: serde_json::Value = serde_json::from_str(include_str!("tauri.conf.json"))?;
    config["build"] = serde_json::json!({"frontendDist": "web"});
    let icon = if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") { "icon.ico" } else { "web/assets/icon-192.png" };
    config["bundle"] = serde_json::json!({"icon": [icon]});
    let path = out.join("tauri.conf.json");
    write_changed(&path, &serde_json::to_vec(&config)?)?;
    tauri_build::try_build(tauri_build::Attributes::new().config_path(path).codegen(tauri_build::CodegenContext::new()))?;
    Ok(())
}

fn write_changed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if !fs::read(path).is_ok_and(|previous| previous == bytes) {
        fs::write(path, bytes)?;
    }
    Ok(())
}
