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

//! Paths of private user settings, shared by their readers and access rules.

use std::io;
use std::path::PathBuf;

pub(crate) const OPENAI_API_KEY: &str = "openai-api-key.json";
pub(crate) const OPENAI_LOGIN: &str = "codex-login.json";
pub(crate) const OTHER_ENDPOINTS: &str = "others";
pub(crate) const MCP: &str = "mcp";

/// The global directory is never looked up relative to a repository.
pub(crate) fn mcp_directory() -> io::Result<PathBuf> {
    let home = crate::platform::paths::collab_home()?;
    if !home.is_absolute() {
        return Err(io::Error::other("Use an absolute COLLAB_HOME for MCP server settings."));
    }
    Ok(home.join(MCP))
}
