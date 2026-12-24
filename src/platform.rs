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

//! What collab asks of the machine it runs on: its files' paths, processes
//! and their groups, the log, and the operating system's shell.

pub(crate) mod browser;
pub(crate) mod capture;
pub mod command_shell;
pub(crate) mod files;
pub(crate) mod git;
pub mod ipc;
pub(crate) mod lock_job;
pub mod log;
pub mod package;
pub mod paths;
pub mod proc;
#[cfg(unix)]
pub(crate) mod relay;
pub mod run;
pub mod scratch;
pub mod search_path;
#[cfg(unix)]
pub mod shell_path;
pub(crate) mod socket;
pub(crate) mod standalone;
#[cfg(unix)]
pub mod terminal_command;
#[cfg(any(windows, test))]
mod user_path;
pub(crate) mod version;
