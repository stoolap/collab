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

//! A build's diagnostics read from cargo's output (build, check, clippy,
//! test, run): each error and warning with where it is. The screen shows
//! them above the output itself.

/// An error or a warning, as rustc words it.
#[derive(Debug, PartialEq)]
pub(super) struct Diag {
    pub(super) error: bool,
    /// "error[E0308]: mismatched types"'s code, "E0308"; empty without one.
    pub(super) code: String,
    pub(super) message: String,
    /// Where: "src/main.rs:3:18".
    pub(super) at: String,
}

/// The diagnostics in `out`, each once, errors first; None if it has none
/// with a place (a build that passed, or one that failed some other way).
pub(super) fn read(out: &str) -> Option<Vec<Diag>> {
    let mut diags: Vec<Diag> = Vec::new();
    let mut lines = out.lines();
    while let Some(l) = lines.next() {
        let (error, rest) = match (l.strip_prefix("error"), l.strip_prefix("warning")) {
            (Some(r), _) => (true, r),
            (_, Some(r)) => (false, r),
            _ => continue,
        };
        let (code, message) = match rest.strip_prefix('[').and_then(|r| r.split_once("]: ")) {
            Some((c, m)) => (c, m),
            None => match rest.strip_prefix(": ") {
                Some(m) => ("", m),
                None => continue,
            },
        };
        // its place is the next line; cargo's own summaries have none, and
        // what follows them is read as itself
        let Some(at) = lines.clone().next().and_then(|n| n.trim_start().strip_prefix("--> ")) else { continue };
        lines.next();
        let d = Diag { error, code: code.to_owned(), message: message.to_owned(), at: at.to_owned() };
        // a crate built twice (lib and its tests) says it twice
        if !diags.contains(&d) {
            diags.push(d);
        }
    }
    diags.sort_by_key(|d| !d.error);
    (!diags.is_empty()).then_some(diags)
}

/// How many errors and how many warnings, as "2 errors", errors first; no
/// zeros. Each says whether it is the errors'.
pub(super) fn counts(diags: &[Diag]) -> Vec<(bool, String)> {
    let errors = diags.iter().filter(|d| d.error).count();
    [(true, errors, "error"), (false, diags.len() - errors, "warning")]
        .into_iter()
        .filter(|c| c.1 > 0)
        .map(|(e, n, w)| (e, format!("{n} {w}{}", if n == 1 { "" } else { "s" })))
        .collect()
}

/// The counts on one line: "1 error · 2 warnings".
pub(super) fn summary(diags: &[Diag]) -> String {
    counts(diags).into_iter().map(|c| c.1).collect::<Vec<_>>().join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_errors_and_warnings_with_their_place() {
        let out = "    Checking dg v0.1.0 (/tmp/dg)\n\
                   warning: unused variable: `x`\n --> src/main.rs:2:9\n  |\n2 |     let x = 5;\n  |         ^ help: prefix it with an underscore\n\n\
                   error[E0308]: mismatched types\n --> src/main.rs:3:18\n  |\n3 |     let y: u32 = \"a\";\n\n\
                   warning: unused variable: `x`\n --> src/main.rs:2:9\n\n\
                   warning: `dg` (bin \"dg\") generated 1 warning\n\
                   error: could not compile `dg` (bin \"dg\") due to 1 previous error; 1 warning emitted\n";
        let d = read(out).unwrap();
        let got: Vec<_> = d.iter().map(|d| (d.error, d.code.as_str(), d.message.as_str(), d.at.as_str())).collect();
        assert_eq!(got, [(true, "E0308", "mismatched types", "src/main.rs:3:18"), (false, "", "unused variable: `x`", "src/main.rs:2:9")]);
        assert_eq!(summary(&d), "1 error · 1 warning");
    }

    #[test]
    fn a_clean_build_or_other_output_is_none() {
        assert_eq!(read("    Checking dg v0.1.0\n    Finished `dev` profile in 0.02s\n"), None);
        assert_eq!(read("error: linking with `cc` failed: exit status: 1\n  |\n  = note: ld: not found\n"), None);
        // a diagnostic right under a summary is still read
        let d = read("warning: unused manifest key: x\nerror[E0425]: cannot find value `y`\n --> src/a.rs:1:5\n").unwrap();
        assert_eq!((d.len(), d[0].code.as_str()), (1, "E0425"));
    }
}
