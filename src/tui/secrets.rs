// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Credentials on screen (omp's secrets): what collab shows of the work (a
//! tool's result, a post, a member's text) with a key's body hidden, so a
//! shot or an export leaks no key. The members' own context keeps them.

mod stream;
pub(super) use stream::Stream;

/// Prefixes of the credentials whose body is hidden, longest first; true
/// for the AWS ones, whose body is 16 capitals and digits.
const PREFIXES: &[(&str, bool)] = &[
    ("github_pat_", false),
    ("sk-proj-", false),
    ("sk_live_", false),
    ("sk_test_", false),
    ("rk_live_", false),
    ("sk-ant-", false),
    ("whsec_", false),
    ("glpat-", false),
    ("xoxa-", false),
    ("xoxb-", false),
    ("xoxp-", false),
    ("xoxr-", false),
    ("xoxs-", false),
    ("ghp_", false),
    ("gho_", false),
    ("ghu_", false),
    ("ghs_", false),
    ("ghr_", false),
    ("npm_", false),
    ("AKIA", true),
    ("ASIA", true),
    ("AIza", false),
    ("sk-", false),
    ("hf_", false),
];

/// The least a credential's body is long: "sk-1" or "ghp_test" stay.
const BODY: usize = 16;

/// What takes a hidden body's place.
pub const HIDDEN: &str = "…[secret]";

fn token(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

fn key_body_valid(body: &str, aws: bool) -> bool {
    if aws {
        body.len() == BODY && body.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    } else {
        body.len() >= BODY && body.bytes().any(|b| b.is_ascii_digit())
    }
}

/// `s` with each credential's body hidden: a token after a known prefix,
/// a Bearer token, a PEM private key's body, a URL's password.
pub fn mask(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        // a JSON text's escaped break or tab starts a word too
        let at_word = s[..i].chars().next_back().is_none_or(|p| !token(p) || matches!(p, 'n' | 'r' | 't') && s[..i - 1].ends_with('\\'));
        if let Some((keep, len)) = secret(&s[i..], at_word) {
            out.push_str(&s[i..i + keep]);
            out.push_str(HIDDEN);
            i += len;
        } else {
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// A diff's lines, each masked, and a PEM private key's body lines hidden
/// whole, as `mask` hides it in one text; the count of lines stays.
pub fn mask_lines<'a>(lines: impl Iterator<Item = &'a mut String>) {
    let mut mask = LineMask::default();
    for l in lines {
        *l = mask.line(l);
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct LineMask {
    key: bool,
}

impl LineMask {
    pub(super) fn line(&mut self, l: &str) -> String {
        let t = l.trim();
        if self.key && t.starts_with("-----END ") {
            self.key = false;
            return mask(l);
        }
        if self.key {
            return HIDDEN.into();
        }
        self.key = t.starts_with("-----BEGIN ") && t.ends_with("PRIVATE KEY-----");
        mask(l)
    }

    /// Moves past `l` as `line` does, without masking it: whether `line`
    /// would hide it whole as a key's body line.
    pub(super) fn pass(&mut self, l: &str) -> bool {
        let t = l.trim();
        if self.key {
            self.key = !t.starts_with("-----END ");
            return self.key;
        }
        self.key = t.starts_with("-----BEGIN ") && t.ends_with("PRIVATE KEY-----");
        false
    }
}

/// A credential `rest` starts with: how much of it stays shown and how
/// long it is.
fn secret(rest: &str, at_word: bool) -> Option<(usize, usize)> {
    // scheme://user:password@host
    if let Some(url) = rest.strip_prefix("://") {
        let end = url.find(|c: char| "/?#@".contains(c) || c.is_whitespace())?;
        let colon = url[..end].find(':')?;
        return (url[end..].starts_with('@') && colon + 1 < end).then_some((3 + colon + 1, 3 + end));
    }
    if !at_word {
        return None;
    }
    if rest.starts_with("-----BEGIN ") {
        let body = pem_body(rest)?;
        if rest[body..].starts_with(HIDDEN) {
            return None;
        }
        // to the END line's last dash, or all of it if cut before
        let end = rest.find("-----END ").map_or(rest.len(), |e| rest[e + 9..].find("-----").map_or(rest.len(), |n| e + 9 + n + 5));
        return Some((body, end));
    }
    if let Some(t) = rest.strip_prefix("Bearer ") {
        let n = t.find(|c: char| !(token(c) || ".+/=".contains(c))).unwrap_or(t.len());
        return (n >= BODY).then_some((7, 7 + n));
    }
    PREFIXES.iter().find_map(|&(p, aws)| {
        let body = rest.strip_prefix(p)?;
        let n = body.find(|c: char| !token(c)).unwrap_or(body.len());
        let body = &body[..n];
        key_body_valid(body, aws).then_some((p.len(), p.len() + n))
    })
}

fn pem_body(rest: &str) -> Option<usize> {
    let head = rest.find("PRIVATE KEY-----")? + "PRIVATE KEY-----".len();
    let after = rest[head..].trim_start_matches([' ', '\t']);
    let nl = ["\n", "\r\n", "\\n", "\\r\\n"].into_iter().find(|nl| after.starts_with(nl))?;
    (!rest[..head].contains(['\n', '\\'])).then_some(rest.len() - after.len() + nl.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credentials_body_is_hidden_and_a_short_or_plain_word_is_not() {
        let key = "sk-ant-api03-AbCdEf0123456789xyz";
        assert_eq!(mask(&format!("export KEY={key} done")), "export KEY=sk-ant-…[secret] done");
        assert_eq!(mask("token ghp_0123456789abcdefABCDEF0123456789abcd."), "token ghp_…[secret].");
        assert_eq!(mask("github_pat_11ABCDEFG0123456789_abcdefghijk"), "github_pat_…[secret]");
        assert_eq!(mask("AKIAIOSFODNN7EXAMPLE and AIzaSyA1234567890abcdefghijklmnopqrs"), "AKIA…[secret] and AIza…[secret]");
        assert_eq!(mask("-H 'Authorization: Bearer eyJhbGciOi.J9eyJzdWIiOi.0xMjM0NTY3OD'"), "-H 'Authorization: Bearer …[secret]'");
        assert_eq!(mask("DATABASE_URL=postgres://app:hunter2@db:5432/x"), "DATABASE_URL=postgres://app:…[secret]@db:5432/x");
        let pem = "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIB\nAKCAQEA\n-----END RSA PRIVATE KEY-----\nb";
        assert_eq!(mask(pem), "a\n-----BEGIN RSA PRIVATE KEY-----\n…[secret]\nb");
        // cut before its END: hidden to the end
        assert_eq!(mask("-----BEGIN PRIVATE KEY-----\nMIIEv"), "-----BEGIN PRIVATE KEY-----\n…[secret]");
        // what stays: short bodies, words without a digit, a prefix inside
        // a word, AWS-looking words, URLs without a password, a public key
        for plain in [
            "sk-1",
            "ghp_test",
            "task-0123456789abcdef01",
            "ghp_some_long_identifier_name",
            "ASIA_PACIFIC_REGION_NAME_1",
            "https://github.com/stoolap/collab/pull/12",
            "ssh://git@host:22/x",
            "-----BEGIN PUBLIC KEY-----\nMIIB",
            "Bearer token",
            "",
            "çok güzel → sk-",
        ] {
            assert_eq!(mask(plain), plain);
        }
        // a diff's lines: a key's body hidden line by line, the count kept
        let mut lines: Vec<String> =
            ["A=1", "-----BEGIN OPENSSH PRIVATE KEY-----", "b3BlbnNzaC1r", "ZXktdjEAAAAA", "-----END OPENSSH PRIVATE KEY-----", key, "B=2"]
                .map(String::from)
                .into();
        mask_lines(lines.iter_mut());
        assert_eq!(lines, ["A=1", "-----BEGIN OPENSSH PRIVATE KEY-----", HIDDEN, HIDDEN, "-----END OPENSSH PRIVATE KEY-----", "sk-ant-…[secret]", "B=2"]);
        // in JSON text a key after an escaped break starts a word
        assert_eq!(mask(&format!(r#""a\n{key}""#)), r#""a\nsk-ant-…[secret]""#);
        assert_eq!(mask(r#""x\n-----BEGIN PRIVATE KEY-----\nMIIEv\n-----END PRIVATE KEY-----\n""#), r#""x\n-----BEGIN PRIVATE KEY-----\n…[secret]\n""#);
        // masking twice changes nothing more
        let once = mask(&format!("{key} https://u:p@h"));
        assert_eq!(mask(&once), once);
        let once = mask(pem);
        assert_eq!(mask(&once), once);
    }

    #[test]
    fn a_key_in_json_text_is_hidden_as_in_plain_text() {
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIB\r\nAKCAQEA\n-----END RSA PRIVATE KEY-----\n";
        let args = serde_json::json!({"key": pem, "token": "Bearer eyJhbGciOi.J9eyJzdWIiOi.0xMjM0NTY3OD", "gh": "ghp_0123456789abcdefABCDEF0123456789abcd"});
        let hidden = r#"{"key":"-----BEGIN RSA PRIVATE KEY-----\n…[secret]\n","token":"Bearer …[secret]","gh":"ghp_…[secret]"}"#;
        assert_eq!(mask(&args.to_string()), hidden);
        assert_eq!(mask(hidden), hidden);
        let pretty = mask(&serde_json::to_string_pretty(&args).unwrap());
        assert!(!pretty.contains("MIIEpAIB") && !pretty.contains("AKCAQEA") && pretty.contains("\"token\""), "{pretty}");
        // a CRLF key, cut before its END: hidden to the end
        assert_eq!(mask(r#"{"k":"-----BEGIN PRIVATE KEY-----\r\nMIIEv"#), r#"{"k":"-----BEGIN PRIVATE KEY-----\r\n…[secret]"#);
    }
}
