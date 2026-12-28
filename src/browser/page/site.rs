use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Error, EventCommand, Executable, Page, Proxy, Wait};
use crate::browser::process::SITE_SANDBOX;
use crate::platform::browser;

const PROBE: &str = "https://collab-browser-check.invalid/pickers";
const PROCESSES: &str = "SystemInfo.getProcessInfo";
const SANDBOX_WAIT: Duration = Duration::from_secs(1);

impl Page {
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
            self.prove_sandbox(wait)?;
        }
        self.navigate("about:blank", wait).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn prove_sandbox(&mut self, wait: Wait<'_>) -> Result<(), String> {
        // A renderer can start before its sandbox closes. Each round needs one
        // list in which all are sandboxed: Chromium lists every renderer, so
        // the loaded page's own is in it.
        let until = Instant::now() + SANDBOX_WAIT;
        loop {
            let processes = self.call_in(false, PROCESSES, json!({}), wait);
            if sandbox_proof(processes, self.process.pid, self.process.profile(), wait)? {
                return Ok(());
            }
            wait.check().map_err(|e| e.to_string())?;
            if Instant::now() >= until {
                return Err(SITE_SANDBOX.into());
            }
            std::thread::park_timeout(Duration::from_millis(20));
        }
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

/// The system's word, not the browser's, whether each renderer in the reply is sandboxed.
fn sandbox_proof(processes: Result<Value, Error>, browser: u32, profile: &Path, wait: Wait<'_>) -> Result<bool, String> {
    let processes = processes.map_err(|_| wait.check().err().map_or_else(|| SITE_SANDBOX.into(), |e| e.to_string()))?;
    let renderers = processes["processInfo"]
        .as_array()
        .ok_or(SITE_SANDBOX)?
        .iter()
        .filter_map(|p| match p["type"].as_str() {
            Some("renderer") => Some(p["id"].as_u64().and_then(|id| u32::try_from(id).ok())),
            Some(_) => None,
            // It could be a renderer.
            None => Some(None),
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(SITE_SANDBOX)?;
    Ok(browser::sandboxed_renderers(browser, &renderers, &profile.join("Local State")))
}

#[cfg(test)]
mod tests;
