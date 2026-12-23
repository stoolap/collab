#[cfg(target_os = "macos")]
pub use native::{appearance, collapse, forget, install, mark, rail};

const RAIL_WIDTH: f64 = 232.0;
const RAIL_SECONDS: f64 = 0.32;

fn native_sidebar(version: f64) -> bool {
    version >= 2685.0
}

#[cfg(target_os = "macos")]
mod native {
    use std::{cell::RefCell, collections::HashMap};

    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{
        NSAnimatablePropertyContainer, NSAnimationContext, NSAppKitVersionNumber, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua,
        NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSColor, NSSplitViewController, NSSplitViewItem, NSView, NSViewController, NSWindow,
        NSWindowOrderingMode,
    };
    use tauri::{
        Webview,
        window::{Effect, EffectsBuilder},
    };

    use super::{RAIL_SECONDS, RAIL_WIDTH, native_sidebar};

    struct Sidebar {
        // The content view retains the view, not its controller.
        _controller: Retained<NSSplitViewController>,
        item: Retained<NSSplitViewItem>,
    }

    thread_local! {
        static SIDEBARS: RefCell<HashMap<String, Sidebar>> = RefCell::default();
    }

    fn with_window<T>(page: &Webview, use_window: impl FnOnce(&NSWindow, MainThreadMarker) -> T) -> Option<T> {
        let main = MainThreadMarker::new()?;
        let window = page.window();
        // The Tauri window owns this NSWindow. Use it only on the main thread.
        let native = unsafe { &*window.ns_window().ok()?.cast::<NSWindow>() };
        Some(use_window(native, main))
    }

    pub fn install(window: &Webview) -> bool {
        // AppKit exports this version number as a scalar constant.
        if !native_sidebar(unsafe { NSAppKitVersionNumber }) {
            return window.window().set_effects(EffectsBuilder::new().effect(Effect::Sidebar).build()).is_ok();
        }
        let sidebar = with_window(window, |native, main| {
            let content = native.contentView()?;
            let empty = || {
                let view = NSViewController::new(main);
                view.setView(&NSView::new(main));
                view
            };
            let item = NSSplitViewItem::sidebarWithViewController(&empty());
            item.setAllowsFullHeightLayout(true);
            item.setCanCollapse(true);
            // AppKit chooses its own width when it animates an item open. Pin the item
            // to the docked web rail rather than moving the divider during that animation.
            item.setMinimumThickness(RAIL_WIDTH);
            item.setMaximumThickness(RAIL_WIDTH);
            let controller = NSSplitViewController::new(main);
            controller.addSplitViewItem(&item);
            controller.addSplitViewItem(&NSSplitViewItem::splitViewItemWithViewController(&empty()));
            item.setCollapsed(true);
            let view = controller.view();
            view.setFrame(content.bounds());
            view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
            content.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
            native.setBackgroundColor(Some(&NSColor::windowBackgroundColor()));
            Some(Sidebar { _controller: controller, item })
        });
        let Some(Some(sidebar)) = sidebar else { return false };
        SIDEBARS.with(|entries| entries.borrow_mut().insert(window.label().to_owned(), sidebar));
        true
    }

    pub fn forget(label: &str) {
        let removed = SIDEBARS.with(|entries| entries.borrow_mut().remove(label));
        drop(removed);
    }

    pub fn collapse(label: &str) {
        set(label, false, false);
    }

    pub fn rail(label: &str, expanded: bool, animate: bool) {
        set(label, expanded, animate);
    }

    fn set(label: &str, expanded: bool, animate: bool) {
        // AppKit may deliver window events during layout. Release the map borrow first.
        let Some(item) = SIDEBARS.with(|entries| entries.borrow().get(label).map(|sidebar| sidebar.item.clone())) else { return };
        if item.isCollapsed() == expanded {
            if animate {
                NSAnimationContext::beginGrouping();
                NSAnimationContext::currentContext().setDuration(RAIL_SECONDS);
                item.animator().setCollapsed(!expanded);
                NSAnimationContext::endGrouping();
            } else {
                item.setCollapsed(!expanded);
            }
        }
    }

    pub fn appearance(window: &Webview, dark: Option<bool>) {
        with_window(window, |native, _| {
            // These AppKit appearance names are immutable framework constants.
            let appearance = dark.and_then(|dark| NSAppearance::appearanceNamed(unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }));
            native.setAppearance(appearance.as_deref());
        });
    }

    pub fn mark(window: &Webview) {
        let _ = window
            .eval("if(location.protocol==='tauri:'&&location.hostname==='localhost')document.documentElement?.setAttribute('data-window-backdrop','macos')");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_26_gets_a_native_split_view() {
        assert!(!native_sidebar(2684.9));
        assert!(native_sidebar(2685.0));
        assert!(native_sidebar(2800.0));
    }

    #[test]
    fn native_rail_matches_the_page_width_and_duration() {
        assert!(include_str!("../../web/src/tsp/kinds/rail.tsx").contains(&format!("open = {RAIL_WIDTH};")));
        assert!(
            include_str!("../../web/src/tsp/theme.css")
                .contains(&format!("--theme-motion-sheet-slide: {}s;", RAIL_SECONDS.to_string().trim_start_matches('0')))
        );
    }
}
