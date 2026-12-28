use std::path::Path;
use std::time::{Duration, Instant};

use ring::rand;
use serde_json::{Value, json};

use super::{Error, EventCommand, Executable, Page, Proxy, Wait};
use crate::browser::process::SITE_SANDBOX;
use crate::platform::browser;

const PROCESSES: &str = "SystemInfo.getProcessInfo";
const SANDBOX_WAIT: Duration = Duration::from_secs(1);

impl Page {
    pub(in crate::browser) fn start_site(exe: &Executable, proxy: Proxy, wait: Wait<'_>, #[cfg(test)] allow_without_sandbox: bool) -> Result<Self, String> {
        if !proxy.is_site() {
            return Err("A site browser needs a site proxy. Sites stay closed.".into());
        }
        let result = Self::start_checked_site(
            exe,
            proxy,
            wait,
            #[cfg(test)]
            allow_without_sandbox,
        );
        // Without site support no other browser helps.
        result.map_err(|why| if browser::SITE_SUPPORTED && why == SITE_SANDBOX { exe.sandbox_refused() } else { why })
    }

    fn start_checked_site(exe: &Executable, proxy: Proxy, wait: Wait<'_>, #[cfg(test)] allow_without_sandbox: bool) -> Result<Self, String> {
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
        if self.site_check.is_empty() {
            // A page cannot guess the name and so hide its own request.
            let random = rand::generate::<[u8; 8]>(&rand::SystemRandom::new()).map_err(|_| "Cannot get random bytes. Sites stay closed.")?;
            self.site_check = format!("https://collab-browser-check-{:016x}.invalid", u64::from_be_bytes(random.expose()));
        }
        let url = format!("{}/pickers", self.site_check);
        self.call("Fetch.enable", json!({"patterns":[{"urlPattern":url}]}), wait).map_err(|e| e.to_string())?;
        let session = self.session.as_str();
        self.process
            .cdp
            .call_with_events(Some(session), "Page.navigate", json!({"url":url}), wait, |event| {
                let params = &event["params"];
                if event["sessionId"] != session || event["method"] != "Fetch.requestPaused" || params["request"]["url"] != url {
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
        if context != json!([url, true]) {
            return Err("Cannot verify the browser in a secure context. Sites stay closed.".into());
        }
        self.call("Fetch.disable", json!({}), wait).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The requests that the proxy refused, without those for the start
    /// check: Chromium can still connect to its origin after the check ends.
    pub(in crate::browser) fn take_blocked(&self) -> Vec<(String, usize)> {
        let mut blocked = self.proxy.take_blocked();
        blocked.retain(|(origin, _)| self.site_check.is_empty() || origin.strip_suffix(":443") != Some(&self.site_check));
        blocked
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
