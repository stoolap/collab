mod files;
mod lifecycle;
mod startup;
mod terminal;
mod transport;

fn main() -> tauri::Result<()> {
    let project = lifecycle::project_argument();
    let lifecycle = lifecycle::Lifecycle::default();
    let attach = lifecycle.clone();
    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    transport::builder(builder, lifecycle.clone(), Some(Box::new(move |terminal, wake| attach.attach(terminal, wake))))
        .setup(move |app| {
            let window = transport::main_window(app)?;
            lifecycle.open(&window, project);
            Ok(())
        })
        .run(tauri::tauri_build_context!())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_window_bundles_the_web_page_without_loading_a_remote_origin() {
        let context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
        let window = &context.config().app.windows[0];
        assert!(window.decorations);
        assert!(matches!(&window.url, tauri::WebviewUrl::App(path) if path == std::path::Path::new("shell.html")));
        let assets = context.assets();
        let live = assets.get(&"/live.html".into()).unwrap();
        let live = std::str::from_utf8(&live).unwrap();
        let script = live.split_once(" src=\"").unwrap().1.split_once('"').unwrap().0;
        assert!(script.starts_with("/assets/") && assets.get(&script.into()).is_some());
        assert!(assets.get(&"/shell.html".into()).is_some());
    }
}
