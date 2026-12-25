//! The notification of a remote group's page in an address window. The page has
//! no command: its text comes in a navigation that the window refuses.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use collab::text::plain;
use tauri::Url;

/// `address-notice.js` sends each request to an address of this scheme.
pub(crate) const SCHEME: &str = "collab-notice";
const TITLE_CHARS: usize = 120;
const BODY_CHARS: usize = 300;
const MINUTE: Duration = Duration::from_secs(60);
const PER_MINUTE: usize = 6;

#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    Show(String),
    Close,
    Working(bool),
    Waiting(u8),
}

impl Request {
    /// None for an address that `address-notice.js` does not write.
    pub fn read(url: &Url) -> Option<Self> {
        match url.host_str()? {
            "show" => {
                let field = |name, limit| url.query_pairs().find(|(key, _)| key == name).map(|(_, text)| short(&text, limit)).filter(|text| !text.is_empty());
                let text = [field("title", TITLE_CHARS), field("body", BODY_CHARS)].into_iter().flatten().collect::<Vec<_>>().join("\n");
                (!text.is_empty()).then_some(Self::Show(text))
            }
            "close" => Some(Self::Close),
            "working" => match url.as_str() {
                "collab-notice://working/?on=1" => Some(Self::Working(true)),
                "collab-notice://working/?on=0" => Some(Self::Working(false)),
                _ => None,
            },
            "waiting" => {
                let count = url.as_str().strip_prefix("collab-notice://waiting/?count=")?;
                match count.as_bytes() {
                    [digit @ b'0'..=b'9'] => Some(Self::Waiting(digit - b'0')),
                    [tens @ b'1'..=b'9', units @ b'0'..=b'9'] => Some(Self::Waiting((tens - b'0') * 10 + (units - b'0'))),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

fn short(text: &str, limit: usize) -> String {
    let mut text = plain(text, limit + 1);
    if let Some((end, _)) = text.char_indices().nth(limit) {
        text.truncate(end);
        text.pop();
        text.push('…');
    }
    text
}

/// One address window's notice. A new one takes the place of the last.
#[derive(Default)]
pub(super) struct Page {
    pub open: Option<u64>,
    pub waiting: u8,
    shown: VecDeque<Instant>,
}

impl Page {
    /// Whether one more notice may show now, which counts it.
    pub fn admit(&mut self, now: Instant) -> bool {
        self.shown.retain(|&at| now.duration_since(at) < MINUTE);
        let admitted = self.shown.len() < PER_MINUTE;
        if admitted {
            self.shown.push_back(now);
        }
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(address: &str) -> Option<Request> {
        Request::read(&Url::parse(address).unwrap())
    }

    #[test]
    fn a_page_supplies_only_short_plain_text() {
        assert_eq!(read("collab-notice://show/?title=Bob&body=asks%20%3Cb%3Eyou%3C%2Fb%3E"), Some(Request::Show("Bob\nasks <b>you</b>".into())));
        assert_eq!(read("collab-notice://show/?title=a%1b%E2%80%AEb%07"), Some(Request::Show("ab".into())));
        let Some(Request::Show(text)) = read(&format!("collab-notice://show/?title={}&body={}", "ğ".repeat(121), "b".repeat(5000))) else { panic!() };
        let (title, body) = text.split_once('\n').unwrap();
        assert_eq!((title.chars().count(), body.chars().count()), (TITLE_CHARS, BODY_CHARS));
        assert!(title.ends_with("ğ…") && body.ends_with("b…"));
        let Some(Request::Show(text)) = read(&format!("collab-notice://show/?title={}", "a".repeat(120))) else { panic!() };
        assert_eq!(text, "a".repeat(120));
    }

    #[test]
    fn a_wrong_address_is_no_request() {
        assert_eq!(read("collab-notice://close/"), Some(Request::Close));
        for address in [
            "collab-notice:show",
            "collab-notice://open/?title=a",
            "collab-notice://show/",
            "collab-notice://show/?title=&body=%20",
            "collab-notice://show/?x=a",
        ] {
            assert_eq!(read(address), None, "{address}");
        }
    }

    #[test]
    fn working_takes_only_the_two_status_addresses() {
        assert_eq!(read("collab-notice://working/?on=1"), Some(Request::Working(true)));
        assert_eq!(read("collab-notice://working/?on=0"), Some(Request::Working(false)));
        for address in [
            "https://working/?on=1",
            "collab-notice://working/elsewhere?on=1",
            "collab-notice://working/?on=true",
            "collab-notice://working/?on=1&on=0",
            "collab-notice://working/?on=%31",
            "collab-notice://working/?on=1&label=other",
            "collab-notice://working/?on=1#hash",
            "collab-notice://account@working/?on=1",
            "collab-notice://working:1/?on=1",
        ] {
            assert_eq!(read(address), None, "{address}");
        }
    }

    #[test]
    fn waiting_takes_only_the_canonical_decimal_from_zero_to_ninety_nine() {
        for count in 0..100 {
            assert_eq!(read(&format!("collab-notice://waiting/?count={count}")), Some(Request::Waiting(count)));
        }
        for url in [
            "https://waiting/?count=3",
            "collab-notice://waiting/x?count=3",
            "collab-notice://waiting/?count=3&count=0",
            "collab-notice://waiting/?count=3&label=project",
            "collab-notice://waiting/?count=3#hash",
            "collab-notice://waiting/?count=%33",
            "collab-notice://waiting/?count=03",
            "collab-notice://waiting/?count=",
            "collab-notice://waiting/?count=100",
            "collab-notice://waiting/?count=-1",
            "collab-notice://waiting/?count=+3",
            "collab-notice://waiting/?count=3.0",
            "collab-notice://user@waiting/?count=3",
            "collab-notice://waiting:123/?count=3",
        ] {
            assert_eq!(read(url), None, "{url}");
        }
    }
}
