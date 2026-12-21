#[cfg(target_os = "macos")]
mod caption;
mod files;
mod lifecycle;
mod startup;
mod terminal;
mod transport;

fn main() -> tauri::Result<()> {
    let project = lifecycle::project_argument();
    let lifecycle = lifecycle::Lifecycle::default();
    let builder = tauri::Builder::default();
    #[cfg(not(target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    transport::builder(builder)
        .setup(move |app| {
            let attach = lifecycle.clone();
            let window = transport::project_window(app, "main", lifecycle.clone(), Some(Box::new(move |terminal, wake| attach.attach(terminal, wake))))?;
            lifecycle.open(&window, project);
            Ok(())
        })
        .run(tauri::tauri_build_context!())
}

#[cfg(test)]
mod tests {
    #[test]
    fn caption_only_allows_drag_and_zoom_from_the_local_mac_window() {
        use tauri::utils::{
            acl::{ExecutionContext, get_capabilities, resolved::Resolved},
            platform::Target,
        };

        let context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
        assert!(context.config().app.security.capabilities.is_empty());
        let manifests = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/acl-manifests.json"))).unwrap();
        let capabilities = serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/capabilities.json"))).unwrap();
        let capabilities = get_capabilities(context.config(), capabilities, None).unwrap();
        for target in [Target::Linux, Target::Windows, Target::MacOS] {
            let resolved = Resolved::resolve(&manifests, capabilities.clone(), target).unwrap();
            if target == Target::MacOS {
                assert_eq!(resolved.allowed_commands.len(), 2);
                for command in ["plugin:window|start_dragging", "plugin:window|internal_toggle_maximize"] {
                    let [scope] = &resolved.allowed_commands[command][..] else { panic!("Expected just one scope for {command}") };
                    assert!(matches!(scope.context, ExecutionContext::Local));
                    assert_eq!(scope.windows.iter().map(|label| label.as_str()).collect::<Vec<_>>(), ["main"]);
                    assert!(scope.webviews.is_empty());
                }
            } else {
                assert!(resolved.allowed_commands.is_empty());
            }
        }
    }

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
