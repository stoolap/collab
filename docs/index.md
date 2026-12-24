---
title: Collab
---
# One working group for you and your AI agents

Collab brings Claude Code, OpenAI, Antigravity and OpenAI-compatible agents into one project. You share a conversation and a task board. Members work on separate branches and review changes before they merge. You choose what to approve and when to push.

[Download the desktop app](#downloads) · [Open the desktop guide](desktop.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/desktop-dark.png">
  <img src="assets/desktop-light.png" alt="Collab desktop with two project tabs, a conversation and a tool permission request">
</picture>

## Downloads

The desktop app includes the `collab` terminal command. Choose the package for your system:

- **macOS (Apple silicon):** Open [the latest release](https://github.com/stoolap/collab/releases/latest#release-assets). Download `Collab_VERSION_aarch64.dmg` and move **Collab** to Applications.
- **Windows (x64):** Open [the latest release](https://github.com/stoolap/collab/releases/latest#release-assets) and run `Collab_VERSION_x64-setup.exe`.
- **Windows (ARM64):** Open [the latest release](https://github.com/stoolap/collab/releases/latest#release-assets) and run `Collab_VERSION_arm64-setup.exe`.
- **Linux (x64):** Download the [Debian package](https://github.com/stoolap/collab/releases/latest/download/collab-desktop-x86_64-unknown-linux-gnu.deb) and install it with your package manager.

See the [desktop guide](desktop.md) to open your first project or connect to a group over SSH.

### Standalone CLI

On Linux or macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/stoolap/collab/main/install.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://raw.githubusercontent.com/stoolap/collab/main/install.ps1 | iex
```

Run `collab` in your project directory. See [installation details on GitHub](https://github.com/stoolap/collab#install) for requirements and install locations.

## Documentation

- [Desktop app](desktop.md)
- [Browser workspace](browser.md)
- [Screens and shells](screens-and-shells.md)
- [Commands and keys](commands-and-keys.md)
- [Providers and sign-in](providers-and-sign-in.md)
- [Roles and plans](roles-and-plans.md)
- [Member tools](member-tools.md)
- [MCP servers](mcp-servers.md)
- [Repository trust](repository-trust.md)
- [Data and maintenance](data-and-maintenance.md)
- [OpenAI usage data](openai-usage.md)
- [Verification notes](verification.md)
