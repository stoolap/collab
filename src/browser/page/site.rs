use serde_json::json;

use super::{EventCommand, Executable, Page, Proxy, Wait};
use crate::browser::process::SITE_SANDBOX;
use crate::platform::browser;

const PROBE: &str = "https://collab-browser-check.invalid/pickers";

impl Page {
    #[allow(dead_code, reason = "The site tool does not call this path until the origin and approval gates are ready.")]
    pub(in crate::browser) fn start_site(exe: &Executable, proxy: Proxy, wait: Wait<'_>, #[cfg(test)] allow_without_sandbox: bool) -> Result<Self, String> {
        if !proxy.is_site() {
            return Err("A site browser needs a site proxy. Sites stay closed.".into());
        }
        let process = exe.start_site(
            proxy.address(),
            wait,
            #[cfg(test)]
            allow_without_sandbox,
        )?;
        #[cfg(not(test))]
        let allow_without_sandbox = false;
        let mut page = Self::attach_mode(process, proxy, wait, Some(!allow_without_sandbox))?.check_webrtc(exe, wait)?;
        for name in ["geolocation", "notifications", "camera", "microphone", "clipboard-read"] {
            page.call_in(false, "Browser.setPermission", json!({"permission":{"name":name}, "setting":"denied"}), wait)
                .map_err(|e| format!("Cannot block the browser's {name} permission: {e}. Sites stay closed."))?;
        }
        Ok(page)
    }

    pub(super) fn check_site_page(&mut self, require_sandbox: bool, check_pickers: bool, wait: Wait<'_>) -> Result<(), String> {
        self.open_site_probe(wait)?;
        if check_pickers {
            let absent = self
                .evaluate("!['showOpenFilePicker', 'showSaveFilePicker', 'showDirectoryPicker'].some(name => name in window)", wait)
                .map_err(|e| e.to_string())?;
            if absent != true {
                return Err("Chromium cannot cancel its file choosers. Sites stay closed.".into());
            }
        }
        if require_sandbox {
            let processes = self.call_in(false, "SystemInfo.getProcessInfo", json!({}), wait).map_err(|_| SITE_SANDBOX)?;
            let renderers: Vec<u32> = processes["processInfo"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["type"] == "renderer")
                .filter_map(|p| u32::try_from(p["id"].as_u64()?).ok())
                .collect();
            if !browser::sandboxed_renderers(self.process.pid, &renderers) {
                return Err(SITE_SANDBOX.into());
            }
        }
        self.navigate("about:blank", wait).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn open_site_probe(&mut self, wait: Wait<'_>) -> Result<(), String> {
        self.call("Fetch.enable", json!({"patterns":[{"urlPattern":PROBE}]}), wait).map_err(|e| e.to_string())?;
        let session = self.session.as_str();
        self.process
            .cdp
            .call_with_events(Some(session), "Page.navigate", json!({"url":PROBE}), wait, |event| {
                let params = &event["params"];
                if event["sessionId"] != session || event["method"] != "Fetch.requestPaused" || params["request"]["url"] != PROBE {
                    return None;
                }
                Some(EventCommand {
                    session: Some(session.into()),
                    method: "Fetch.fulfillRequest",
                    params: json!({"requestId":params["requestId"], "responseCode":200, "responseHeaders":[{"name":"Content-Type","value":"text/html"}], "body":""}),
                    then: None,
                })
            })
            .map_err(|e| e.to_string())?;
        let context = self.evaluate("[location.href, isSecureContext]", wait).map_err(|e| e.to_string())?;
        if context != json!([PROBE, true]) {
            return Err("Cannot verify the browser in a secure context. Sites stay closed.".into());
        }
        self.call("Fetch.disable", json!({}), wait).map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
