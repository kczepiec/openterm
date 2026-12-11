<div align="center">

<img src="docs/icon.png" width="96" height="96" alt="OpenTerm">

# OpenTerm

**The terminal that knows your servers.**<br>
Shell, SSH, Proxmox, Docker and an AI assistant that runs commands only when you say so.

[![Latest release](https://img.shields.io/github/v/release/kczepiec/openterm?style=flat-square&color=111&label=release)](https://github.com/kczepiec/openterm/releases/latest)
[![macOS](https://img.shields.io/badge/macOS-13%2B-111?style=flat-square&logo=apple)](https://github.com/kczepiec/openterm/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-111?style=flat-square)](LICENSE)

[**Download for macOS**](https://github.com/kczepiec/openterm/releases/latest) &nbsp;·&nbsp; [Features](#features) &nbsp;·&nbsp; [Development](#development) &nbsp;·&nbsp; [Releasing](#releasing)

<br>

<img src="docs/screenshot.png" alt="OpenTerm main window" width="100%">

</div>

<br>

## Features

|  |  |
| --- | --- |
| **Terminal** | Tabs, split view, broadcast input. Shell integration for zsh and bash records every command with its exit code, duration and working directory. |
| **AI assistant** | Bring your own Anthropic or OpenAI key. Answers with terminal context and proposes commands in runnable blocks. Agent mode works through multi-step tasks (“install Docker”), and you approve every command. |
| **Vault** | Tokens, logins and notes kept in the macOS Keychain. The AI sees only names like `$GITHUB_TOKEN`; values are injected at run time and masked in the output. |
| **SSH & SFTP** | Saved connections, one-key connect, a file browser with upload and download. |
| **Proxmox** | Clusters, VMs and containers, snapshots and tasks over the API token. |
| **Dev tools** | Containers, listening ports, system monitor, Homebrew packages, automations and 250+ ready-made snippets. |
| **MCP server** | Optional, `127.0.0.1` only, token-protected. Lets Claude Code or Claude Desktop drive your terminal. |
| **Auto-update** | Signed, notarized builds delivered from GitHub Releases. Open apps hear about a release within seconds through the public [ntfy.sh](https://ntfy.sh) topic `openterm-releases`, and check `latest.json` every 5 minutes as a fallback. |

## Install

1. Download `OpenTerm_<version>_aarch64.dmg` from the [latest release](https://github.com/kczepiec/openterm/releases/latest).
2. Drag **OpenTerm** to **Applications** and open it.

The app is signed with a Developer ID and notarized by Apple. New versions show up in the bottom-left corner of the sidebar and install with one click.

OpenTerm speaks **English** and **Polish**: it follows your system language, and you can switch in *Settings → Appearance → Language*.

## Development

Requirements: Node 20+, Rust stable and the Xcode Command Line Tools.

```bash
npm install
npm run tauri dev
```

The UI also runs in a plain browser against a mocked backend, which is handy for design work:

```bash
npm run dev        # → http://localhost:1420
```

Backend tests:

```bash
cd src-tauri && cargo test
```

### Project layout

```
src/              React 19 + TypeScript UI
src/locales/      translations (one file per area, `en` + `pl`)
src-tauri/src/    Rust backend: PTY, SSH/SFTP, Proxmox, AI, Vault, MCP
src-tauri/shell/  zsh and bash integration scripts
scripts/          local release tooling
```

## Releasing

Releases are built and published locally with one script, with no CI involved.

```bash
scripts/release.sh 0.2.0 "What's new in this version"
```

The script bumps the version, then builds the app and signs it with your Developer ID. It notarizes and staples both the app and the disk image. It also signs the updater archive and writes `latest.json`, tags the commit, and publishes the release with `gh`.

The running app polls `https://github.com/kczepiec/openterm/releases/latest/download/latest.json`. When the version is newer, it downloads the `.app.tar.gz` and verifies it against the public key in `src-tauri/tauri.conf.json` before installing.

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
