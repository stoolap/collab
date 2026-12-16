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

//! Diagnostics: to stderr, or to a file once the TUI owns the terminal.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static FILE: OnceLock<Mutex<File>> = OnceLock::new();

pub fn to_file(path: &Path) -> io::Result<()> {
    let f = OpenOptions::new().create(true).append(true).open(path)?;
    let _ = FILE.set(Mutex::new(f));
    Ok(())
}

/// Logs an offline command's detail without changing the process log destination.
pub fn in_group(data: &Path, args: std::fmt::Arguments) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(data.join("collab.log")) {
        let _ = writeln!(file, "{args}");
    }
}

pub fn line(args: std::fmt::Arguments) {
    match FILE.get() {
        Some(f) => {
            let _ = writeln!(f.lock().unwrap_or_else(|e| e.into_inner()), "{args}");
        }
        None => eprintln!("{args}"),
    }
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { $crate::platform::log::line(format_args!($($t)*)) };
}
