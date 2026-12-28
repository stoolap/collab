use std::ffi::OsString;

use serde_json::json;

use super::{Cdp, Wait};

pub(super) const ADDED_NO_SANDBOX: &str = "The Chromium launcher added --no-sandbox. Choose a sandboxed Chromium. Sites stay closed.";
const MISSING: &str = "Chromium did not report its launch arguments. Sites stay closed.";

// Chrome rewrites /proc/PID/cmdline as a single title, without argument
// boundaries. Read Chromium's command line through the DevTools pipe instead.
pub(super) fn check(cdp: &mut Cdp, expected: &[OsString], wait: Wait<'_>) -> Result<(), String> {
    let command = cdp
        .call(None, "Browser.getBrowserCommandLine", json!({}), wait, |_| {})
        .map_err(|_| wait.check().err().map_or_else(|| MISSING.into(), |e| e.to_string()))?;
    let args = command["arguments"].as_array().ok_or(MISSING)?;
    let args: Vec<&str> = args.iter().skip(1).map(|arg| arg.as_str()).collect::<Option<_>>().ok_or(MISSING)?;
    if !expected.iter().any(|arg| arg == "--no-sandbox") && args.iter().any(|arg| *arg == "--no-sandbox" || arg.starts_with("--no-sandbox=")) {
        return Err(ADDED_NO_SANDBOX.into());
    }
    // Full Chrome and Headless Shell add their own headless UI defaults.
    // Do not ignore unknown flags, duplicates of required flags, or args
    // that can alter a site process's network and profile boundaries.
    let defaults = [
        "--allow-pre-commit-input",
        "--disable-gpu",
        "--flag-switches-begin",
        "--flag-switches-end",
        "--noerrdialogs",
        "--ozone-override-screen-size=800,600",
        "--ozone-platform=headless",
    ];
    let mut expected = expected.iter();
    for arg in args.into_iter().filter(|arg| !defaults.contains(arg)) {
        if expected.next().and_then(|want| want.to_str()) != Some(arg) {
            let name = arg.split('=').next().unwrap_or_default();
            if name.starts_with("--") && name.len() <= 80 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return Err(format!("Chromium reported an unexpected option: {name}. Sites stay closed."));
            }
            return Err("Chromium reported an unexpected launch argument. Sites stay closed.".into());
        }
    }
    if expected.next().is_some() {
        return Err("Chromium did not report all required launch options. Sites stay closed.".into());
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn browser_site_args_require_a_reply_and_report_only_the_unexpected_option_name() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    for (reply, reason) in [
        (
            json!({"result":{"arguments":["browser","--proxy-server=private-value","about:blank"]}}),
            "Chromium reported an unexpected option: --proxy-server. Sites stay closed.",
        ),
        (json!({"result":{}}), MISSING),
        (json!({"error":{"code":-32000,"message":"Cannot get browser command line"}}), MISSING),
    ] {
        let mut cmd = Command::new("bash");
        cmd.args(["-c", r#"IFS= read -r -d '' request <&3; [[ $request == *Browser.getBrowserCommandLine* ]] && printf '%s\0' "$1" >&4"#, "fake"]);
        let mut reply = reply;
        reply["id"] = 1.into();
        cmd.arg(reply.to_string());
        let (mut cdp, mut process) = Cdp::spawn(cmd).unwrap();
        let wait = Wait { until: Instant::now() + Duration::from_secs(2), stopped: &|| false };
        let result = check(&mut cdp, &[OsString::from("about:blank")], wait);
        assert!(process.wait().unwrap().success());
        assert_eq!(result.unwrap_err(), reason);
    }
}
