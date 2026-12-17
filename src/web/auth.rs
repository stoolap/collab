//! Local pairing and the page-bound proof. The caller holds the acceptance lock.

use std::io;
use std::time::{Duration, Instant};

use ring::rand::SecureRandom;
use ring::{hmac, rand};

pub(super) const PROTOCOL: &str = "collab-web.1";
const TRIES: u8 = 5;
const CODE_LIFE: Duration = Duration::from_secs(120);
const PROOF_LIFE: Duration = Duration::from_secs(5);

pub(super) fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut out = [0; N];
    rand::SystemRandom::new().fill(&mut out).map_err(|_| io::Error::other("Cannot get random bytes."))?;
    Ok(out)
}

pub(super) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

pub(super) fn unhex(s: &str) -> Option<[u8; 32]> {
    fn half(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            _ => None,
        }
    }
    if s.len() != 64 {
        return None;
    }
    let mut out = [0; 32];
    for (at, pair) in s.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        out[at] = (half(pair[0])? << 4) | half(pair[1])?;
    }
    Some(out)
}

struct Code {
    value: String,
    until: Instant,
    left: u8,
}

pub(super) struct Credential {
    pub host: String,
    pub bytes: [u8; 32],
}

pub(super) struct Auth {
    code: Option<Code>,
    pub credential: Option<Credential>,
    key_epoch: u64,
}

pub(super) enum Pair {
    Open([u8; 32]),
    Wrong(u8),
    Expired,
}

pub(super) struct Proof {
    pub s: [u8; 32],
    pub mac: String,
    c: [u8; 32],
    key_epoch: u64,
    pub until: Instant,
}

fn payload(label: &[u8], c: &[u8; 32], s: &[u8; 32], host: &str, page: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(label.len() + 1 + 3 * 32 + host.len());
    out.extend_from_slice(label);
    out.push(0);
    out.extend_from_slice(c);
    out.extend_from_slice(s);
    out.extend_from_slice(host.as_bytes());
    out.extend_from_slice(page);
    out
}

impl Auth {
    pub fn new(credential: Option<Credential>) -> Self {
        Self { code: None, credential, key_epoch: 0 }
    }

    pub fn issue(&mut self, now: Instant) -> io::Result<String> {
        const RANGE: u32 = 1_000_000;
        let value = loop {
            let n = u32::from_ne_bytes(random()?);
            if n < (u32::MAX / RANGE) * RANGE {
                break format!("{:06}", n % RANGE);
            }
        };
        self.code = Some(Code { value: value.clone(), until: now + CODE_LIFE, left: TRIES });
        Ok(value)
    }

    pub fn code_pending(&self, now: Instant) -> bool {
        self.code.as_ref().is_some_and(|code| now < code.until)
    }

    pub fn pair(&mut self, value: &str, host: &str, now: Instant) -> io::Result<Pair> {
        let Some(code) = self.code.as_mut() else { return Ok(Pair::Expired) };
        if now >= code.until {
            self.code = None;
            return Ok(Pair::Expired);
        }
        if code.value != value {
            code.left -= 1;
            if code.left == 0 {
                self.code = None;
                return Ok(Pair::Expired);
            }
            return Ok(Pair::Wrong(code.left));
        }
        let bytes = random()?;
        self.code = None;
        self.credential = Some(Credential { host: host.into(), bytes });
        self.key_epoch = self.key_epoch.wrapping_add(1);
        Ok(Pair::Open(bytes))
    }

    pub fn prove(&self, c: [u8; 32], host: &str, page: &[u8; 32], now: Instant) -> io::Result<Option<Proof>> {
        let Some(credential) = self.credential.as_ref().filter(|key| key.host == host) else { return Ok(None) };
        let s = random()?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &credential.bytes);
        let mac = hex(hmac::sign(&key, &payload(b"collab-web.1 server", &c, &s, host, page)).as_ref());
        Ok(Some(Proof { c, s, mac, key_epoch: self.key_epoch, until: now + PROOF_LIFE }))
    }

    pub fn answer(&self, proof: Proof, mac: &[u8; 32], host: &str, page: &[u8; 32], now: Instant) -> bool {
        if proof.key_epoch != self.key_epoch || now >= proof.until {
            return false;
        }
        self.credential.as_ref().filter(|key| key.host == host).is_some_and(|credential| {
            let key = hmac::Key::new(hmac::HMAC_SHA256, &credential.bytes);
            hmac::verify(&key, &payload(b"collab-web.1 tab", &proof.c, &proof.s, host, page), mac).is_ok()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_proof_vector_matches_rust() {
        let v: serde_json::Value = serde_json::from_str(include_str!("../../web/fixtures/live-proof.json")).unwrap();
        let field = |name: &str| v[name].as_str().unwrap();
        let bytes = |name: &str| unhex(field(name)).unwrap();
        let k = hmac::Key::new(hmac::HMAC_SHA256, &bytes("key"));
        for (label, field) in [(b"collab-web.1 server".as_slice(), "server"), (b"collab-web.1 tab".as_slice(), "tab")] {
            assert!(hmac::verify(&k, &payload(label, &bytes("c"), &bytes("s"), v["host"].as_str().unwrap(), &bytes("page")), &bytes(field)).is_ok());
        }
    }

    #[test]
    fn code_expiry_and_five_wrong_answers_belong_to_the_code() {
        let now = Instant::now();
        let mut auth = Auth::new(None);
        let host = "127.0.0.1:12345";
        let code = auth.issue(now).unwrap();
        assert!(matches!(auth.pair(&code, host, now + CODE_LIFE).unwrap(), Pair::Expired));
        let code = auth.issue(now).unwrap();
        let wrong = if code == "000000" { "123456" } else { "000000" };
        for left in (1..5).rev() {
            assert!(matches!(auth.pair(wrong, host, now).unwrap(), Pair::Wrong(n) if n == left));
        }
        assert!(matches!(auth.pair(wrong, host, now).unwrap(), Pair::Expired));
        assert!(matches!(auth.pair(&code, host, now).unwrap(), Pair::Expired));
    }

    #[test]
    fn a_new_code_cancels_proofs_from_the_previous_key() {
        let now = Instant::now();
        let (host, page) = ("127.0.0.1:12345", [5; 32]);
        let mut auth = Auth::new(Some(Credential { host: host.into(), bytes: [2; 32] }));
        let proof = auth.prove([7; 32], host, &page, now).unwrap().unwrap();
        let tag = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &[2; 32]), &payload(b"collab-web.1 tab", &proof.c, &proof.s, host, &page));
        let mac = tag.as_ref().try_into().unwrap();
        let code = auth.issue(now).unwrap();
        assert!(matches!(auth.pair(&code, host, now).unwrap(), Pair::Open(_)));
        assert!(!auth.answer(proof, mac, host, &page, now));
        assert!(matches!(auth.pair(&code, host, now).unwrap(), Pair::Expired));
        assert!(auth.prove([7; 32], "localhost:12345", &page, now).unwrap().is_none());
    }
}
