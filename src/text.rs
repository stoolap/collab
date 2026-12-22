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

//! How text shows: markdown and code syntax as styled lines.

pub(crate) mod citations;
pub mod md;
pub(crate) mod secrets;
pub mod syntax;

/// How a rendered row continues the preceding row, before its display prefix.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum LineBreak {
    #[default]
    Hard,
    Soft(usize),
    Table,
}

/// Appends `s` to `out` in base64 (standard alphabet, padded).
pub(crate) fn base64(s: impl AsRef<[u8]>, out: &mut String) {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for c in s.as_ref().chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(A[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
}

/// The first `limit` characters of another program's `text` as plain lines: no
/// control or direction character, so it cannot draw over the lines around it.
pub fn plain(text: &str, limit: usize) -> String {
    let hidden = |c: char| (c.is_control() && c != '\n') || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars().filter(|&c| !hidden(c)).take(limit).collect::<String>().trim().to_owned()
}

/// Unix seconds `at` as local "YYYY-MM-DD HH:MM".
pub fn local_time(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}
