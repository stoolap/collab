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

//! The running group: its members, the hub, the main process's server, the
//! local socket and the MCP that members speak over it.

pub(crate) mod approval_card;
pub mod askpass;
pub(crate) mod browser_approval;
pub mod code_map;
pub(crate) mod forward;
pub(crate) mod grant;
pub mod hub;
pub mod mcp;
pub mod media;
pub mod member;
pub(crate) mod move_lines;
pub(crate) mod pairing;
pub mod runs;
pub mod server;
pub(crate) mod shell_recovery;
pub(crate) mod task_context;
pub mod wake;
pub mod worktree;
