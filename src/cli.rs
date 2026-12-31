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

//! The `collab` commands that look after collab itself: `doctor`, the MCP
//! shim a member starts, and `update`.

pub mod doctor;
pub mod locks;
pub mod mcp_server;
#[cfg(unix)]
pub mod remote;
pub mod scratch;
pub mod shim;
pub mod stack;
pub mod verify;
#[cfg(unix)]
pub mod watched;
