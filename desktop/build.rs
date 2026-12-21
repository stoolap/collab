use std::{env, error::Error, fs, io, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=../web");
    println!("cargo:rerun-if-changed=../src/tui/logo.svg");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=tauri.windows.conf.json");
    println!("cargo:rerun-if-changed=shell.html");
    println!("cargo:rerun-if-changed=shell.css");
    println!("cargo:rerun-if-changed=shell.js");
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR")?);
    fs::copy("tauri.windows.conf.json", out.join("tauri.windows.conf.json"))?;
    let web = out.join("web");
    if web.exists() {
        fs::remove_dir_all(&web)?;
    }
    if !Command::new("sh").arg("../web/build.sh").arg(&web).status()?.success() {
        return Err(io::Error::other("Could not build the Collab Web page").into());
    }
    let live = fs::read_to_string(web.join("live.html"))?;
    let stylesheet = live
        .lines()
        .map(str::trim_start)
        .find(|line| line.starts_with("<link rel=\"stylesheet\"") && line.contains("href=\"/assets/live-"))
        .ok_or_else(|| io::Error::other("Missing live stylesheet"))?;
    let shell = include_str!("shell.html").replace("<!-- live-styles -->", stylesheet).replace("<!-- collab-logo -->", include_str!("../src/tui/logo.svg"));
    fs::write(web.join("shell.html"), shell)?;
    fs::copy("shell.css", web.join("shell.css"))?;
    fs::copy("shell.js", web.join("shell.js"))?;

    let mut config: serde_json::Value = serde_json::from_str(include_str!("tauri.conf.json"))?;
    config["build"] = serde_json::json!({"frontendDist": "web"});
    config["bundle"] = serde_json::json!({"icon": ["web/assets/icon-192.png"]});
    let path = out.join("tauri.conf.json");
    fs::write(&path, serde_json::to_vec(&config)?)?;
    tauri_build::try_build(tauri_build::Attributes::new().config_path(path).codegen(tauri_build::CodegenContext::new()))?;
    Ok(())
}
