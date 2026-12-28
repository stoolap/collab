//! Exact-origin approvals for the site browser, not for the local browser.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::browser::Origin;
use crate::mcp_tools::Approval;
use crate::runtime::{forward::Card, hub::Hub, member::AgentEvent};

const STOPPED: &str = "The person stopped the browser call.";
const REVOKED: &str = "A saved site approval was revoked. Open the site again.";
const WAIT: Duration = Duration::from_secs(170);

/// Read project approvals before applying any of them to a site proxy.
pub(crate) fn saved(hub: &Hub, stop: &dyn Fn() -> bool) -> Result<Vec<String>, String> {
    hub.read_until(stop, |store| store.browser_origins()).ok_or(STOPPED)?.map_err(|e| format!("Could not read site approvals: {e}"))
}

/// Advance the generation in the same writer section as the deletion. A
/// caller that captured an earlier generation cannot reapply a saved grant.
pub(crate) fn revoke(hub: &Hub, origin: &Origin) -> stoolap::Result<bool> {
    let close = hub.write(|store| {
        if !store.revoke_browser_origin(&origin.to_string())? {
            return Ok::<_, stoolap::Error>(None);
        }
        Ok(Some(hub.personal_mcp.browser.revoke_sites()))
    })?;
    if let Some(close) = close {
        close();
        Ok(true)
    } else {
        Ok(false)
    }
}

/// A saved approval does not make a card or an audit row. Callers must
/// check the captured site generation again when they apply the answer.
pub(crate) fn approve(hub: &Hub, member: &str, origin: &Origin, stop: &dyn Fn() -> bool) -> Result<Approval, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !origin.can_request_site() {
        return Err("Only a public site origin can be approved.".into());
    }
    let origin = origin.to_string();
    let generation = hub.personal_mcp.browser.site_generation();
    let invalidated = || hub.personal_mcp.browser.site_generation() != generation;
    let current = || {
        if stop() || hub.is_stopping() {
            Err(STOPPED)
        } else if invalidated() {
            Err(REVOKED)
        } else {
            Ok(())
        }
    };
    current()?;
    let saved = hub.read_until(|| current().is_err(), |store| store.has_browser_origin(&origin));
    current()?;
    if saved.ok_or(STOPPED)?.map_err(|e| format!("Could not read site approval: {e}"))? {
        return Ok(Approval::Always);
    }

    let request_id = format!("browser:{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let event = AgentEvent::BrowserAsk { request_id: request_id.clone(), origin: origin.clone() };
    let (answer, rx) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    if !hub.forwarded(member, Card::Ask { event: Box::new(event), answer, warning: false, stop: cancelled.clone() }) {
        return Err("No interface can ask the person to approve this site.".into());
    }
    let until = Instant::now() + WAIT;
    let picked = loop {
        if let Err(why) = current() {
            break Err(why);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Err("The site approval expired.");
        }
        match rx.recv_timeout(left.min(Duration::from_millis(20))) {
            Ok(answer) => break Ok(answer),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("The site approval closed without an answer."),
        }
    };
    if picked.is_err() {
        cancelled.store(true, Ordering::SeqCst);
        let _ = hub.forwarded(member, Card::Closed { request_id, expired: false });
    }
    let picked = picked?;
    current()?;
    if picked == Approval::Always {
        let saved = hub.write_until(
            || current().is_err(),
            |store| -> Result<_, &'static str> {
                current()?;
                Ok(store.save_browser_origin(&origin))
            },
        );
        current()?;
        saved.ok_or(STOPPED)??.map_err(|e| format!("Could not save site approval: {e}"))?;
    }
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Session;

    fn hub(database: stoolap::Database) -> Hub {
        crate::store::init_schema(&database).unwrap();
        Hub::new(Session::new(database).unwrap()).unwrap()
    }

    #[test]
    fn site_approval_survives_reopen_only_when_always_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("group").display());
        let origin = Origin::parse("https://SITE.test/example?private=value").unwrap();
        let open = || hub(stoolap::Database::open(&dsn).unwrap());
        {
            let hub = open();
            let (tx, rx) = mpsc::channel();
            hub.set_forwarded(tx, false);
            for choice in [Approval::Deny, Approval::Once, Approval::Always] {
                std::thread::scope(|scope| {
                    let ask = scope.spawn(|| approve(&hub, "moss", &origin, &|| false));
                    let (_, card) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
                    let Card::Ask { event, answer, .. } = card else { panic!("expected a site card") };
                    assert!(matches!(*event, AgentEvent::BrowserAsk { origin, .. } if origin == "https://site.test:443"));
                    answer.send(choice).unwrap();
                    assert_eq!(ask.join().unwrap(), Ok(choice));
                });
                assert_eq!(saved(&hub, &|| false).unwrap().len(), usize::from(choice == Approval::Always));
            }
        }
        let hub = open();
        let (tx, rx) = mpsc::channel();
        hub.set_forwarded(tx, false);
        assert_eq!(approve(&hub, "reed", &origin, &|| false), Ok(Approval::Always));
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        // Two cards may have been approved before either reader saw the save.
        hub.write(|store| store.save_browser_origin(&origin.to_string())).unwrap();
        let generation = hub.personal_mcp.browser.site_generation();
        assert_eq!(saved(&hub, &|| false).unwrap(), ["https://site.test:443"]);
        assert!(revoke(&hub, &origin).unwrap());
        assert_ne!(hub.personal_mcp.browser.site_generation(), generation);
        assert!(!revoke(&hub, &origin).unwrap());
        assert!(saved(&hub, &|| false).unwrap().is_empty());
        drop(hub);
        assert!(saved(&open(), &|| false).unwrap().is_empty());
    }

    #[test]
    fn stopping_a_site_card_never_saves_its_grant() {
        let hub = hub(stoolap::Database::open_in_memory().unwrap());
        let origin = Origin::parse("https://site.test").unwrap();
        let (tx, rx) = mpsc::channel();
        hub.set_forwarded(tx, false);
        assert_eq!(approve(&hub, "moss", &origin, &|| true), Err(STOPPED.into()));
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let ask = scope.spawn(|| approve(&hub, "moss", &origin, &|| stop.load(Ordering::SeqCst)));
            let (_, card) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let Card::Ask { answer, .. } = card else { panic!("expected a site card") };
            stop.store(true, Ordering::SeqCst);
            let _ = answer.send(Approval::Always);
            assert_eq!(ask.join().unwrap(), Err(STOPPED.into()));
        });
        assert!(saved(&hub, &|| false).unwrap().is_empty());
    }

    #[test]
    fn a_member_query_cannot_change_browser_approvals() {
        let hub = hub(stoolap::Database::open_in_memory().unwrap());
        for sql in
            ["INSERT INTO browser_origins (origin) VALUES ('https://site.test:443')", "DELETE FROM browser_origins", "SELECT origin FROM browser_origins"]
        {
            assert!(hub.read(|store| store.query(sql, 1000, &mut String::new())).is_err(), "{sql}");
        }
        assert!(saved(&hub, &|| false).unwrap().is_empty());
    }
}
