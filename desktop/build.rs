use std::{
    env,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=../web");
    println!("cargo:rerun-if-changed=../src/app/logo.svg");
    println!("cargo:rerun-if-changed=build-web.mjs");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=tauri.windows.conf.json");
    println!("cargo:rerun-if-changed=shell.html");
    println!("cargo:rerun-if-changed=shell.css");
    println!("cargo:rerun-if-changed=shell.js");
    println!("cargo:rerun-if-changed=lost.html");
    println!("cargo:rerun-if-changed=lost.js");
    println!("cargo:rerun-if-changed=projects.html");
    println!("cargo:rerun-if-changed=projects.css");
    println!("cargo:rerun-if-changed=projects.js");
    println!("cargo:rerun-if-changed=tabs.html");
    println!("cargo:rerun-if-changed=tabs.css");
    println!("cargo:rerun-if-changed=tabs.js");
    println!("cargo:rerun-if-changed=tab-state.js");
    println!("cargo:rerun-if-changed=tab-tip.html");
    println!("cargo:rerun-if-changed=tab-tip.css");
    println!("cargo:rerun-if-changed=tab-tip.js");
    println!("cargo:rerun-if-changed=window-buttons.js");
    for name in ["NODE_ENV", "NODE_OPTIONS", "BROWSERSLIST", "BROWSERSLIST_ENV", "BROWSERSLIST_CONFIG"] {
        println!("cargo:rerun-if-env-changed={name}");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR")?);
    write_changed(&out.join("tauri.windows.conf.json"), include_bytes!("tauri.windows.conf.json"))?;
    let web = out.join("web");
    if !Command::new("node").arg("build-web.mjs").arg(&out).status()?.success() {
        return Err(io::Error::other("Could not build the Collab Web page").into());
    }
    let live = fs::read_to_string(web.join("live.html"))?;
    let stylesheet = live
        .lines()
        .map(str::trim_start)
        .find(|line| line.starts_with("<link rel=\"stylesheet\"") && line.contains("href=\"/assets/live-"))
        .ok_or_else(|| io::Error::other("Missing live stylesheet"))?;
    for (name, page) in [
        ("shell.html", include_str!("shell.html")),
        ("lost.html", include_str!("lost.html")),
        ("projects.html", include_str!("projects.html")),
        ("tabs.html", include_str!("tabs.html")),
        ("tab-tip.html", include_str!("tab-tip.html")),
    ] {
        let page = page.replace("<!-- live-styles -->", stylesheet).replace("<!-- collab-logo -->", include_str!("../src/app/logo.svg"));
        write_changed(&web.join(name), page.as_bytes())?;
    }
    write_changed(&web.join("lost.js"), include_bytes!("lost.js"))?;
    write_changed(&web.join("shell.css"), include_bytes!("shell.css"))?;
    write_changed(&web.join("shell.js"), include_bytes!("shell.js"))?;
    write_changed(&web.join("projects.css"), include_bytes!("projects.css"))?;
    write_changed(&web.join("projects.js"), include_bytes!("projects.js"))?;
    write_changed(&web.join("tabs.css"), include_bytes!("tabs.css"))?;
    write_changed(&web.join("tabs.js"), include_bytes!("tabs.js"))?;
    write_changed(&web.join("tab-state.js"), include_bytes!("tab-state.js"))?;
    write_changed(&web.join("tab-tip.css"), include_bytes!("tab-tip.css"))?;
    write_changed(&web.join("tab-tip.js"), include_bytes!("tab-tip.js"))?;
    write_changed(&web.join("window-buttons.js"), include_bytes!("window-buttons.js"))?;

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
