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

pub mod agents;
pub(crate) mod forward;
pub(crate) mod grant;
pub mod hub;
pub(crate) mod inbox;
pub mod ipc;
pub mod mcp;
pub(crate) mod move_lines;
pub mod server;
