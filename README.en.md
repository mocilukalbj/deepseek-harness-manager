# DeepSeek Harness Manager (dshm)

[简体中文](README.md) | [繁體中文](README.zh-TW.md) | **English**

A **pure Rust** terminal manager and **Web + TUI dual-frontend** launcher for DeepSeek Harness. One `dshm` command lets you:

- Manage kernel versions (install / switch / uninstall), plugins, and shared profile config;
- Open the **Web frontend** in your system browser (default, no desktop shell required) or the optional thin `dsh-webview` native window;
- Launch the **TUI frontend** by handing over the terminal foreground to `dsh-tui` and returning to the manager on exit;
- Launch even when the kernel is missing or broken, acting as a recovery console.

![DeepSeek Harness Manager (English UI)](docs/screenshots/dshm-en.svg)

<details>
<summary>Preview other languages (简体中文 / 繁體中文)</summary>

#### 简体中文 (`--lang zh-CN`)

![DeepSeek Harness Manager (Simplified Chinese UI)](docs/screenshots/dshm-zh-CN.svg)

#### 繁體中文 (`--lang zh-TW`)

![DeepSeek Harness Manager (Traditional Chinese UI)](docs/screenshots/dshm-zh-TW.svg)

</details>

All maintenance logic runs in-process in Rust (`dsh-core`) with **no Tauri, Python, or Harness HTTP management API dependency**. Installing kernels requires Node.js and npm; installing plugins requires pnpm.

## Supported Languages

`dshm` natively supports **Simplified Chinese (`zh-CN`)**, **Traditional Chinese (`zh-TW`)**, and **English (`en`)** with zero runtime asset files.

- **Resolution order**: `--lang <locale>` > `DSHM_LANG` env var > `backend.json` `"lang"` > system locale (`LC_ALL` / `LC_MESSAGES` / `LANGUAGE` / `LANG`, with Windows UI culture hint via `Start-DSH.ps1` under WSL) > `en`.
- **Live switching**: press **`L`** or click **`[L EN]`** in the top bar anytime inside the TUI to cycle `zh-CN → zh-TW → en`.

## Quick Start

Linux / WSL / macOS:

```sh
./Start-DSH.sh                    # Equivalent to ./Start-DSHM.sh: builds (if needed) and opens dshm
./Start-DSHM.sh --normal          # Open manager and connect to normal-mode WebUI (browser)
./Start-DSHM.sh --safe            # Open manager and start safe-mode WebUI
./Start-DSHM.sh --tui             # Open manager and hand off TTY to dsh-tui
./Start-DSHM.sh --safe-tui        # Hand off TTY to dsh-tui safe mode (isolated DSH_HOME)
./Start-DSHM.sh --lang en         # Launch explicitly in English (zh-CN | zh-TW | en | auto)
./Start-DSHM.sh --build-only
```

Or build and run directly:

```sh
cargo build -p dsh-manager --release --locked
./target/release/dshm --help
```

On Windows + WSL, use `Start-DSH.ps1` (`-Normal`, `-Safe`, `-Manage`, `-Web`, `-Tui`, `-SafeTui`, `-OpenMode`, `-Lang`, `-Config`, `-WebviewExe`, `-BuildOnly`, `-ForceBuild`, `-BuildWebView`), which delegates to `Start-DSHM.sh` inside the configured WSL distro and user. See [docs/windows-wsl.md](docs/windows-wsl.md).

### CLI Options

| Option | Description |
| --- | --- |
| `--manage` | Open the manager UI only (default) |
| `--web` / `--normal` | Open manager and connect to normal-mode WebUI |
| `--safe` | Open manager and start safe-mode WebUI |
| `--tui` | Open manager and hand off TTY to `dsh-tui` |
| `--safe-tui` | Hand off TTY to `dsh-tui` safe mode |
| `--open-mode browser\|webview\|auto` | Web open strategy, default `browser` |
| `--lang zh-CN\|zh-TW\|en\|auto` | UI & maintenance language (default: auto-detect; also via `DSHM_LANG` or `backend.json`) |
| `--config <path>` | Path to `backend.json` |
| `--webview-exe <path>` | Path to `dsh-webview(.exe)` binary |
| `-h` / `-V` | Help / version |

Startup modes are mutually exclusive; `--open-mode` and `--lang` are orthogonal and can be combined freely (e.g. `./Start-DSHM.sh --safe --open-mode webview --lang en`).

## Five-Tab Terminal UI

Built with `ratatui + crossterm`, supporting number keys and **Herdr-compatible SGR click / hover wheel** (`?1000h + ?1006h` only; right-click menus, drag selection, and `Ctrl/Alt+Click` remain owned by your outer terminal).

| Tab | Contents |
| --- | --- |
| **1 Launch** | Overview: active kernel, Web backend status, `dsh-tui` version with alignment/compatibility badges, shared config status. Dual frontend cards: Web (`o` normal, `x` stop, `s` safe, `k` stop safe, `m` cycle open mode) and TUI (`t` launch, `u` safe TUI, `D` doctor, `j` manage) |
| **2 Kernel** | Local kernels, npm version lookup and exact-version installation; compatibility panel pins **`dsh-tui` compatibility** (`tui_compat`) at the top, followed by per-profile plugin peer checks |
| **3 dsh-tui** | Profile / launcher (`dsh-tui`, `dst`) versions and alignment, one-key alignment (`a` / `A`), diagnostics report (`D`), managed version switching & guarded uninstall, npm release query & install |
| **4 Plugins & Config** | Top panel for Web + TUI shared `cordis.patch.yml` (unify / merge drift / split with confirmation modal and auto-backup); plugin list below (`dsh-tui` protected; `S` syncs third-party plugins between `web` and `dsh-tui`) |
| **5 Logs** | Bounded tail of `maintenance.log` with automatic token redaction (`j/k/wheel` scroll) |

See [docs/dshm.md](docs/dshm.md) for complete keybindings and architecture details.

## Web Open Modes

- **`browser` (default)**: Invokes the system opener directly with an **argument array** (never shell interpolation) — Linux `xdg-open`, WSL `wslview` or `rundll32.exe url.dll,FileProtocolHandler`, macOS `open`, Windows `rundll32.exe`. Safe mode automatically rewrites `127.0.0.1` to `localhost` so browser cookies stay isolated from normal mode.
- **`webview`**: Uses the optional thin `dsh-webview` shell (`tao + wry`), controlled via single-line JSON over stdin (tokens never appear in CLI arguments, port-locked navigation, separate cookie dirs for normal vs. safe mode).
- **`auto`**: Uses `dsh-webview` when available, otherwise falls back to the system browser.

## TTY Foreground Handoff (`dsh-tui`)

When launching `dsh-tui`, `dshm` cleanly disables mouse reporting, leaves the alternate screen, disables raw mode, runs `dsh-tui` in the foreground with inherited stdio, restores the manager UI on exit with `terminal.clear()` + silent refresh, and reports the exit code (or signal termination). Panic hooks and Drop guards ensure terminal restoration on any failure path.

## Shared Config (`cordis.patch.yml`)

Tab 4 manages lossless block-level unification of `web` and `dsh-tui` `cordis.patch.yml` patches into `$DSH_HOME/cordis.patch.yml` (preserving YAML formatting, comments, and `!!js` tags; failing closed on missing/duplicate ids). Every unify/merge/split prompts for confirmation and writes private `.bak-<timestamp>` backups (mode `0600`). Safe mode uses an isolated `DSH_HOME` and is never affected.

## Configuration

Copy `backend.example.json` to `backend.json` (or `backend.wsl.example.json` on Windows + WSL):

```json
{
  "home": "/home/alice",
  "port": 3080,
  "safe_port": 3081,
  "web_open_mode": "browser",
  "lang": "auto",
  "journal_unit": "dsh-web.service"
}
```

| Field | Purpose |
| --- | --- |
| `home` | Unix home directory of the backend user (WSL user home on Windows) |
| `port` | Normal-mode backend port |
| `safe_port` | Optional, defaults to `port + 1` (must differ from `port`) |
| `journal_unit` | Optional systemd user service name for normal backend start/stop/log discovery |
| `launcher` | Optional start/stop launcher script (relative paths resolve from `home`) |
| `log_glob` | Optional log file path or glob for discovering normal-mode auth URLs |
| `dsh_home` | Optional, defaults to `home/.dsh` |
| `management_home` | Optional, defaults to `home/.local/share/dsh-tauri` |
| `core_executable` | Optional absolute path to managed `dsh` symlink |
| `tui_executable` | Optional managed `dsh-tui` launcher path |
| `webview_exe` | Optional path to `dsh-webview(.exe)` (also `DSH_WEBVIEW_EXE` / `--webview-exe`) |
| `web_open_mode` | Optional default Web open mode (`browser` / `webview` / `auto`) |
| `lang` | Optional UI language (`zh-CN` / `zh-TW` / `en` / `auto`) |
| `distribution` / `user` | Required for Windows + WSL |

## Verification

```sh
cargo test --workspace --locked
cargo build -p dsh-manager --release --locked
cargo build -p dsh-webview --release --locked   # optional window shell
./Start-DSHM.sh --build-only
./target/release/dshm --lang en --help
```
