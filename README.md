<div align="center">

<img src="docs/icon.png" width="96" height="96" alt="OpenTerm">

# OpenTerm

**The terminal that knows your servers, and a home for your coding agents.**<br>
Shell, SSH, Proxmox and Docker in one window, with Claude Code and Codex agents that remember, plan and work in the background.

[![Latest release](https://img.shields.io/github/v/release/kczepiec/openterm?style=flat-square&color=111&label=release)](https://github.com/kczepiec/openterm/releases/latest)
[![macOS](https://img.shields.io/badge/macOS-13%2B-111?style=flat-square&logo=apple)](https://github.com/kczepiec/openterm/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-111?style=flat-square)](LICENSE)

[**Download for macOS**](https://github.com/kczepiec/openterm/releases/latest) &nbsp;·&nbsp; [Features](#features) &nbsp;·&nbsp; [Agents](#agents) &nbsp;·&nbsp; [Privacy](#security-and-privacy) &nbsp;·&nbsp; [Development](#development) &nbsp;·&nbsp; [Releasing](#releasing)

<br>

<img src="docs/demo.gif" alt="OpenTerm walkthrough: terminal, SSH, monitoring, agents and board" width="100%">

</div>

<br>

## Features

|  |  |
| --- | --- |
| **Terminal** | Tabs, vertical and horizontal splits, broadcast input to several panes. Shell integration for zsh and bash records every command with its exit code, duration and working directory, so History and Sessions can find it again. |
| **Agents** | Persistent Claude Code and Codex agents with their own instructions, memory, background tasks, schedules, skills and MCP connectors. See [Agents](#agents). |
| **Browser** | A built-in browser your Claude Code agents can read and use, live beside the conversation. Every action waits for your approval. See [Browser](#browser). |
| **Providers** | Sign in to several Claude Code and ChatGPT (Codex) accounts. Usage rings in the sidebar show the 5-hour and weekly limits, and work can be spread across accounts by remaining usage. |
| **AI assistant** | Bring your own Anthropic or OpenAI key. It answers with terminal context and proposes commands in runnable blocks. Agent mode works through multi-step tasks (“install Docker”), and you approve every command. |
| **Automations** | A drag-and-drop canvas of triggers, commands and agent steps, with an ask-an-agent condition, a diagram mode and drawing tools. |
| **Vault** | Tokens, logins and notes kept in the macOS Keychain. The AI sees only names like `$GITHUB_TOKEN`; values are injected at run time and masked in the output. |
| **SSH & SFTP** | Saved connections, quick connect (type `user@host` in <kbd>⌘K</kbd>), and a file browser with upload, download and drag & drop from Finder. |
| **Proxmox** | Clusters, VMs and containers, snapshots and tasks over an API token. |
| **Dev tools** | Containers, listening ports, a system monitor, Homebrew packages, logs and 250+ ready-made snippets. |
| **Workspace** | Workspaces, projects and quick connections in the sidebar. Collapse it to an icon rail, pin your favourite views to the top, and jump with <kbd>⌘1</kbd> to <kbd>⌘9</kbd>. |
| **MCP server** | Optional, `127.0.0.1` only and token-protected. Lets Claude Code or Claude Desktop drive your terminal. |
| **Auto-update** | Signed, notarized builds from GitHub Releases, installed with one click. A *What's new* window follows each update. |

OpenTerm speaks **English** and **Polish**. It follows your system language, and you can switch in *Settings → Appearance → Language*.

## Agents

An agent is a lasting profile, not a single chat. Each one has:

- **A profile**: name, a generated mascot and colour, instructions, a project folder, an account (or any account of a provider), a model and an access level: *Read only*, *Edit files* or *Full access*.
- **A conversation**: the main thread, resumed across app restarts.
- **Tasks**: background threads you can open and continue. Up to 4 run at once per agent; the rest wait in a queue. Finished tasks can be archived.
- **Routines**: a prompt on a schedule (hourly, daily, on weekdays or weekly). A run either starts a new task or posts to the conversation. A run missed while OpenTerm was closed runs once on the next start, or is skipped.
- **Memory**: short facts the agent saves with `<remember>` and drops with `<forget>` while it works. You can add, read and delete them too.
- **Skills**: folders with a `SKILL.md` (front matter `name` and `description`, then the instructions). Write one in the app or import the ones you already use from `~/.claude/skills`, `~/.agents/skills` or `~/.codex/skills`.
- **Connectors**: MCP servers, either a local command or a remote URL. A catalog covers GitHub, Context7, Playwright, Filesystem, Fetch, Notion and Sequential Thinking, and you can add any other server.
- **Attachments**: paste, drop or pick files and images in the message box.

The conversation stays in place; tasks, routines, memory, skills, connectors and the profile open from icons in the agent's header. The mascot shows what the agent is doing: it breathes when idle, hops while working, dozes while tasks wait and frowns after a failure.

### How an agent runs

OpenTerm drives the CLIs you already have, `claude` and `codex`, in non-interactive mode. Each account uses its own `CLAUDE_CONFIG_DIR` or `CODEX_HOME`.

If no `codex` is installed, OpenTerm gets it for you: adding a ChatGPT account downloads Codex from [OpenAI's GitHub releases](https://github.com/openai/codex/releases) (about 140 MB) into OpenTerm's own data folder, then opens the sign-in. While a ChatGPT account is saved, that copy is checked for a new stable release at start and once a day. A Codex you installed yourself is used instead and never changed.

| | Claude Code | Codex |
| --- | --- | --- |
| Instructions, skills and memory | `--append-system-prompt` on every turn | At the start of a thread's first turn |
| Conversation | `--session-id`, then `--resume` | `exec`, then `exec resume` |
| Connectors | A private temporary `--mcp-config` file, removed after the turn; the servers' tools are allowed outside read-only mode | `-c mcp_servers.*` overrides; secrets travel as environment variables |
| Skills and attachments | `--add-dir` for the folders they are in | Paths listed in the prompt |

Routines run only while OpenTerm is open.

### Browser

Claude Code agents can open pages, read them, take screenshots, click, type and scroll in a browser built into OpenTerm. The page shows live beside the conversation, and the *Browser* view has a tab of your own.

- **Every action asks.** Opening a page, clicking, typing, pressing a key, scrolling and going back each wait for your approval, in every access mode, with no *Always allow*. The box names the page and the element. Reading a page follows the agent's normal rules.
- **You log in, not the agent.** When a site needs a login, the agent hands the browser to you. Sign in on the live page and press *Done*. You can also take over at any time: the agent cannot act until you give the browser back, and its turn may end meanwhile.
- **One shared profile.** All agents and your own tab use the same browser profile, kept apart from your everyday browser. A site you sign in to stays signed in after a restart, and every agent with the browser can use that login. *Settings → Browser → Clear browser data* signs you out of everything.
- **What stays elsewhere.** Claude Code keeps its own transcripts of each conversation, with the text agents typed and the screenshots they took. Clearing browser data does not remove them.
- **You answer the page's dialogs.** When a page shows an alert, a confirm or a prompt, it waits for you: the pane shows what it says, and only you can answer. The agent reads what the page said and whether you chose OK or Cancel; OpenTerm does not give it what you typed (the page may show it). The agent cannot act in the browser until you answer. A page that keeps asking can be closed. Leaving a page with unsaved changes is always allowed.

It needs Google Chrome, Microsoft Edge, Brave or Chromium installed, and macOS. Codex agents, group chats and read-only mode do not get the browser.

### Agents folder

Agents without a project work in their own folder. The default location is `~/OpenTerm`; change it in *Settings → Providers → Agents folder*.

```
~/OpenTerm/
├── Agents/<name>-<id>/   working folder of an agent without a project
├── Skills/<slug>/SKILL.md
└── Attachments/          pasted files and images
```

Existing files are not moved when you pick another folder.

## Security and privacy

- **Secrets stay in the Keychain.** API keys, Vault items and connector tokens never come back to the interface. Vault values are injected only at run time and masked in the output.
- **CLI credentials are never read.** OpenTerm starts `claude` and `codex` with their own config folders and leaves their sign-in files alone.
- **Each agent has an access level** that maps to the CLI's own permission modes.
- **The MCP server is off by default.** When on, it listens on `127.0.0.1` only and requires a bearer token.
- **Update checks** read `latest.json` from GitHub and listen to the public [ntfy.sh](https://ntfy.sh) topic `openterm-releases`. A message there only triggers a check: every update must pass the signature check before it installs.
- **Codex downloads** come from OpenAI's GitHub releases over HTTPS, only while a ChatGPT account is saved and no Codex of your own is found. A file installs only with the right SHA-256, OpenAI's Apple signature and the version of its release, and never over a newer version. The requests carry nothing about you.
- **Where data lives**: app data in `~/Library/Application Support/app.openterm.terminal`, agent work in the agents folder above.

## Install

1. Download `OpenTerm_<version>_aarch64.dmg` from the [latest release](https://github.com/kczepiec/openterm/releases/latest).
2. Drag **OpenTerm** to **Applications** and open it.
3. For agents, sign in to an account in *Settings → Providers*. Claude needs [Claude Code](https://docs.anthropic.com/en/docs/claude-code) installed first; Codex is downloaded when you add a ChatGPT account.

The app is signed with a Developer ID and notarized by Apple. New versions show up in the bottom-left corner of the sidebar, usually within minutes of a release, and install with one click.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| <kbd>⌘K</kbd> | Command palette and quick connect |
| <kbd>⌘T</kbd> / <kbd>⌘W</kbd> | New tab / close tab |
| <kbd>⌘D</kbd> / <kbd>⇧⌘D</kbd> | Split vertically / horizontally |
| <kbd>⌘F</kbd> | Find in terminal |
| <kbd>⌘I</kbd> | AI assistant |
| <kbd>⌘B</kbd> | Right panel (CPU, memory and more) |
| <kbd>⌘1</kbd> to <kbd>⌘9</kbd> | Switch views, pinned ones first |
| <kbd>⌘+</kbd> / <kbd>⌘-</kbd> | Larger / smaller terminal font |

## Development

Requirements: Node 20+, Rust stable and the Xcode Command Line Tools.

```bash
npm install
npm run tauri dev
```

The UI also runs in a plain browser against a mocked backend (`src/devMock.ts`), which is handy for design work:

```bash
npm run dev        # → http://localhost:1420
```

Checks:

```bash
npx tsc --noEmit
cd src-tauri && cargo test
```

### Project layout

```
src/                     React 19 + TypeScript UI
src/components/          views; agents live in Agents*.tsx, agentChat.ts and AgentConnectors.tsx
src/locales/             translations, one file per area (`en` + `pl`)
src/changelog.json       release notes shown in the app after an update
src-tauri/src/           Rust backend
  pty.rs, history.rs       terminal and shell history
  ssh.rs, sftp.rs          SSH and file transfer
  proxmox.rs, monitor.rs   Proxmox and system stats
  providers.rs             Claude Code / Codex accounts and agent turns
  codex_install.rs         OpenTerm's own copy of the Codex CLI: download, checks, updates
  skills.rs                skill library, agents folder, attachments
  agent_mcp.rs             MCP connectors for agents
  mcp.rs                   the built-in MCP server
  secrets.rs               Keychain vault
  automations.rs, ai.rs    automations and the AI assistant
src-tauri/shell/         zsh and bash integration scripts
scripts/                 local release tooling
```

## Releasing

Releases are built and published locally with one script, with no CI involved. Add the version to `src/changelog.json` first (its English lines become the release notes), then:

```bash
scripts/release.sh 0.2.8
```

The script bumps the version and builds the app, signing it with your Developer ID. It notarizes and staples both the app and the disk image, then signs the updater archive and writes `latest.json`. Finally it tags the commit, publishes the release with `gh` and posts to the ntfy topic so open apps check at once.

The running app polls `https://github.com/kczepiec/openterm/releases/latest/download/latest.json` every 5 minutes, when you come back to the window, and repeatedly for 12 minutes after a release notice. When the version is newer, it downloads the `.app.tar.gz` and verifies it against the public key in `src-tauri/tauri.conf.json` before installing.

<details>
<summary><b>One-time setup</b></summary>

<br>

1. **Updater key**: generated once and kept outside the repo. Back it up: without it no future update can be published.
   ```bash
   npx tauri signer generate -w ~/.tauri/openterm.key
   ```
2. **Developer ID certificate**: a `Developer ID Application` certificate in your login keychain.
3. **Notarization**: create an App Store Connect API key (*Users and Access → Integrations*, Developer access). Save the `.p8` file to `~/.appstoreconnect/private_keys/`, then create `~/.tauri/openterm-notary.env`:
   ```bash
   APPLE_API_ISSUER=<issuer id>
   APPLE_API_KEY=<key id>
   APPLE_API_KEY_PATH=$HOME/.appstoreconnect/private_keys/AuthKey_<key id>.p8
   ```
4. **GitHub CLI**: logged in with `gh auth login`.

</details>

## License

[MIT](LICENSE)
