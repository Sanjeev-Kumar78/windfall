<p align="center">
  <img src="assets/banner.jpg" alt="Windfall — Talk or type. Windfall clicks." width="100%" />
</p>

<p align="center">
  <img src="assets/logo.jpg" alt="Windfall logo" width="64" height="64" />
</p>

<h1 align="center">Windfall</h1>

<p align="center">
  <strong>Talk or type. Windfall clicks.</strong><br />
  A safe, fast Windows computer-use agent written in Rust.
</p>

<p align="center">
  <a href="https://github.com/Sanjeev-Kumar78/windfall/actions/workflows/ci.yml"><img src="https://github.com/Sanjeev-Kumar78/windfall/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/Sanjeev-Kumar78/windfall/releases/latest"><img src="https://img.shields.io/github/v/release/Sanjeev-Kumar78/windfall?color=DEA852&label=release" alt="Latest release" /></a>
  <a href="https://github.com/Sanjeev-Kumar78/windfall/releases/tag/nightly"><img src="https://img.shields.io/badge/build-nightly-555555" alt="Nightly auto-build" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT License" /></a>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4" alt="Windows 10 and 11" />
  <img src="https://img.shields.io/badge/rust-stable%20MSVC-orange" alt="Rust stable MSVC" />
</p>

---

Windfall reads your screen, inspects app controls with Windows UI Automation, and operates Windows apps. It works with File Explorer, Settings, Office, browsers, and Store apps.

Every action passes through a safety gate before execution.

> **WARNING:** To stop Windfall immediately at any time, press **Esc** twice within 1000 ms, press **Esc** three times within 1800 ms, or press **Pause**.

---

## Contents

1. [Modes](#modes)
2. [Features](#features)
3. [Requirements](#requirements)
4. [Install](#install)
5. [Build from source](#build-from-source)
6. [Quick start](#quick-start)
7. [Desktop panel and quick actions](#desktop-panel-and-quick-actions)
8. [Gemini Live and Gemini Decision](#gemini-live-and-gemini-decision)
9. [Local models](#local-models)
10. [MCP server setup](#mcp-server-setup)
11. [Safety and privacy](#safety-and-privacy)
12. [CI/CD and releases](#cicd-and-releases)
13. [Project structure](#project-structure)
14. [Known limits](#known-limits)
15. [License](#license)

---

## Modes

You can run Windfall in three ways:

| Mode | How to start | Who plans the steps |
|---|---|---|
| **Desktop panel** | Run `windfall.exe` or press `Ctrl+Alt+Space`. | Your selected model. |
| **MCP server** | Run `windfall connect all` to register Windfall. | Your AI app (Antigravity, Claude Code, Claude Desktop, Codex, Gemini CLI, Cursor, VS Code). |
| **Terminal** | Run `windfall run`, `windfall act`, or `windfall observe`. | Your selected model or your own commands. |

Supported cloud providers: **Google Gemini**, **Anthropic Claude**, **OpenAI**, **OpenRouter**, **DeepSeek**, **Groq**, **xAI**, and **Mistral**.

Supported local servers: **Ollama**, **LM Studio**, and any **OpenAI-compatible server**. Local models need no API key and keep data on your PC.

---

## Features

- **Background mode:** Windfall uses UI Automation patterns and window messages. Your pointer does not move.
- **Root-verified keyboard routing:** Windfall checks that the target focus window belongs to the target root window before it posts keys. Posted keys do not leak to sibling windows on the same UI thread.
- **Non-stealing switch:** In Background mode, `switch` pins the target window without stealing focus when you work in another window.
- **One window per task:** In Background mode, a task stays in its own window while you work in others. If that window closes, Windfall does not continue in a different window that you use.
- **Several windows of one app:** Each open window has a number, such as `W3`. Use `switch "W3"` when two windows have the same name.
- **Own request model:** Windfall has a small model of its own (1 MB, in the `.exe`). It understands plain English and Hindi requests, such as "make it a bit louder" or "open notepad and type hello", without a network, a key or tokens. It learns your wording as you use it. It asks your main model when it is not sure. It was trained on phrases written for Windfall and on [MASSIVE](https://huggingface.co/datasets/AmazonScience/massive) (CC BY 4.0) and [CLINC150](https://huggingface.co/datasets/clinc/clinc_oos) (CC BY 3.0), adapted.
- **Quick Actions bar:** One-click buttons in the panel run fast tasks (`Sound`, `Downloads`, `Snap L`, `Snap R`, `Clear`) without a model call.
- **Quadrant window snapping:** Use `window snap tl|tr|bl|br` to tile windows into exact quarter-screen quadrants, or `left|right|top|bottom|center`.
- **Set-of-Marks screenshots:** Windfall draws `#N` badges on up to 40 interactive controls inside the screenshot.
- **Offline Windows OCR fallback:** If an app exposes fewer than 5 meaningful UI Automation controls, Windfall reads visible text locally with `Windows.Media.Ocr`.
- **Capture-excluded overlay guard:** Windfall detects `WDA_EXCLUDEFROMCAPTURE` overlays with `GetWindowDisplayAffinity`, warns you, and refuses blind clicks inside them.
- **App learning:** Run `windfall explore "Settings"` or click **Learn app** to save a local map of buttons, tabs, and menus.
- **Task memory (recipes):** Successful tasks are saved by control name and replay safely without a model call.
- **Guide mode:** Windfall draws arrows, boxes, circles, and lines on screen without clicking.
- **Heuristic emergency stop:** Stops on `Esc` ×2 (1000 ms), `Esc` ×3 (1800 ms), or `Pause`. Stops mid-loop in `type_text`, `press_on`, and `act_lines`. Shows a **STOPPED** badge and **Resume** button in the panel.
- **Fast streaming and low tokens:** Sends only the newest image when the screen changes, stores history as text, and caches the system prompt.

---

## Requirements

- Windows 10 or Windows 11 (x64).
- For building from source: Rust (stable, `x86_64-pc-windows-msvc`) and Visual Studio C++ Build Tools.

---

## Install

### Option 1: Download a release

1. Open the [Releases](https://github.com/Sanjeev-Kumar78/windfall/releases) page.
2. Download `windfall-windows-x64.exe` or `windfall-<version>-windows-x64.zip`.
3. Download `SHA256SUMS.txt`.
4. Verify the file hash in PowerShell:

```powershell
Get-FileHash .\windfall-windows-x64.exe -Algorithm SHA256
```

5. Compare the output with `SHA256SUMS.txt`.
6. Place `windfall.exe` in a permanent folder (for example, `C:\Tools\Windfall\windfall.exe`).

For automatic builds from `main`, download from the [nightly pre-release](https://github.com/Sanjeev-Kumar78/windfall/releases/tag/nightly).

### Option 2: Build from source

See [Build from source](#build-from-source) below.

---

## Build from source

1. Clone the repository.

```powershell
git clone https://github.com/Sanjeev-Kumar78/windfall.git
cd windfall
```

2. Set a short build directory. This prevents Windows `LNK1104` path-length errors.

```powershell
$env:CARGO_TARGET_DIR = "C:\wf-target"
```

3. Run the test suite.

```powershell
cargo test --workspace --no-fail-fast
```

4. Build the release binary.

```powershell
cargo build --release
```

The binary is created at `C:\wf-target\release\windfall.exe`.

To build without microphone or voice support:

```powershell
cargo build --release --no-default-features
```

When you finish testing, delete `C:\wf-target` to free disk space.

---

## Quick start

1. Check your PC setup.

```powershell
.\windfall.exe doctor
```

2. Store an API key in Windows Credential Manager. (Skip this step if you use Ollama or MCP only.)

```powershell
.\windfall.exe key set GEMINI_API_KEY
```

3. Start the desktop panel.

```powershell
.\windfall.exe
```

4. Press `Ctrl+Alt+Space` at any time to open or focus the panel.
5. Select **Preview**, **Background**, **Drive** (if enabled), or **Guide**.
6. Type a task. Example: `open Downloads and sort by date modified`. Simple requests such as `open calculator and type 12+30` need no API key.
7. To stop Windfall immediately, press **Esc** twice or press **Pause**.

### Run the offline demo

This command needs no API key and runs in dry-run mode:

```powershell
windfall demo
```

### Common terminal commands

| Command | Action |
|---|---|
| `windfall run "turn on dark mode" --mode background` | Runs one task from the terminal. |
| `windfall act "open \"Downloads\"; window snap tl" --mode background` | Runs command lines through the safety gate. |
| `windfall observe --save screen.jpg` | Prints UI controls and saves a screenshot. |
| `windfall explore "Settings" --deep` | Maps an app's controls, tabs, and menus. |
| `windfall windows --find chrome` | Lists open windows and shows the `switch` target. |
| `windfall teach "my invoices are in D:\\Invoices"` | Saves a lesson for future tasks. |
| `windfall learned` | Shows saved lessons, learned wordings, recipes, and app maps. |
| `windfall learned --forget` | Deletes all learned data. |
| `windfall decide-stats` | Shows Gemini Decision accuracy and latency. |
| `windfall decide-check "open a new tab"` | Tests Gemini Decision on the front window. |
| `windfall speed` | Times each part of a planner turn; `-p gemini:gemini-3.5-flash-lite` times another model. Sends a drawn test picture, not your screen. |
| `windfall models gemini` | Lists models available for your saved API key. |
| `windfall key set NAME` / `windfall key delete NAME` | Stores or deletes a key in Windows Credential Manager. |
| `windfall config` | Prints the config file path and contents. |

---

## Desktop panel and quick actions

The top bar includes:

- **Mode selector:** Switch between **Preview**, **Background**, **Drive** (when enabled), and **Guide**.
- **STOPPED badge and Resume button:** Appears when emergency stop is active. Click **Resume** to clear the stop flag.
- **Quick Actions bar:** Runs common tasks locally with no model call:
  - **Sound** — opens `ms-settings:sound`.
  - **Downloads** — opens your Downloads folder.
  - **Snap L / Snap R** — snaps the front window left or right.
  - **Clear** — removes overlay drawings.

Open **Settings** to configure three tabs:

- **Model:** Choose the main provider, manage API keys in Windows Credential Manager, set fallbacks, and configure Gemini Live and Gemini Decision 2.
- **Behaviour:** Toggle Drive mode, per-action confirmation, speech output, Set-of-Marks badges, offline OCR fallback, JPEG quality, decision mode, and retention.
- **Learned:** View saved lessons and recipes. Click **Refresh** to reload or **Forget** to delete a lesson.

---

## Gemini Live and Gemini Decision

### Gemini Decision 2 (fast decisions)

1. Open **Settings** -> **Model**.
2. Save `GEMINI_API_KEY` if it is not saved.
3. Set **Gemini Decision model** to `gemini-decision-2`.
4. Choose a mode:
   - `Off` — disabled.
   - `Shadow` — runs in parallel and logs agreement without clicking.
   - `On` — executes a confident single-pass decision through the safety gate without calling the main planner.
5. Click **Save**.

> **NOTE:** On a Windows laptop without a dedicated NVIDIA GPU, cloud `gemini-decision-2` in text-only mode (`image = false`) responded in ~435 ms during local benchmarks, compared to ~4.1 s for a CPU-only 0.8B local decision model.

### Gemini Live (voice and vision)

Click **Live** in the panel, or run:

```powershell
windfall live --mode guide --headphones --voice Kore
```

| Flag | Action |
|---|---|
| `--headphones` | Keeps the microphone open while Gemini speaks. |
| `--no-screen` | Disables screenshot sharing (voice only). |
| `--voice Kore` | Selects a prebuilt voice (`Kore`, `Puck`, `Zephyr`). |
| `--language hi-IN` | Sets the speech language (BCP-47 tag). |
| `--model NAME` | Selects another Live model. |
| `--check` | Tests configuration without audio devices. |

---

## Local models

1. Install Ollama and pull a vision model.

```powershell
ollama pull qwen3-vl:8b
```

2. Open **Settings** -> **Model**.
3. Select **Ollama (this PC)** and pick your model.
4. Click **Save**.

For LM Studio, select **LM Studio (this PC)**. For other servers, select **OpenAI-compatible server** and set `base_urls.openai-compatible` in `%APPDATA%\Windfall\config.toml`.

---

## MCP server setup

Run this command to print setup instructions for all supported clients:

```powershell
windfall connect all
```

| Client | Command or config |
|---|---|
| **Google Antigravity** | `agy mcp add windfall <path>\windfall.exe -- mcp --mode background` |
| **Claude Code** | `claude mcp add windfall -- <path>\windfall.exe mcp --mode background` |
| **Claude Desktop** | Add `mcpServers.windfall` to `%APPDATA%\Claude\claude_desktop_config.json`. |
| **Codex** | `codex mcp add windfall -- <path>\windfall.exe mcp --mode background` |
| **Gemini CLI** | `gemini mcp add windfall <path>\windfall.exe mcp --mode background` |
| **Cursor / VS Code** | Add to `~/.cursor/mcp.json` or `.vscode/mcp.json`. |

Example JSON config:

```json
{
  "mcpServers": {
    "windfall": {
      "command": "C:\\path\\to\\windfall.exe",
      "args": ["mcp", "--mode", "background"]
    }
  }
}
```

### MCP tools

| Tool | Action |
|---|---|
| `windfall_observe` | Returns a screenshot and `#N` controls. Supports `screenshot=false`, `region=[x,y,w,h]`, and `delta=true`. |
| `windfall_act` | Runs command lines through the safety gate. Plain requests such as `make it a bit louder` also work. Supports `observe=true`, `delta=true`, and local `expect` checks. |
| `windfall_explore` | Maps an app's controls (`deep=true` opens tabs and menus in Background mode). |
| `windfall_open` | Opens an app, Store app, known folder, file, or URL. |
| `windfall_run_task` | Hands a complete goal to Windfall's configured planner. Simple requests need no planner. |
| `windfall_set_mode` | Changes mode (`dry-run`, `background`, `drive`, `guide`). Drive requires `allow_drive = true`. |
| `windfall_stop` | Stops active work, clears cached state, and releases held keys. |

### MCP safety

- **Out-of-band stop:** `ping`, `notifications/cancelled`, and `windfall_stop` execute immediately over stdio even while `windfall_run_task` runs.
- **Rate limit and loop guard:** Allows at most 40 acting calls per minute and refuses the same non-scroll call more than 3 times in a row.
- **Audit redaction:** `mcp-audit.jsonl` redacts `type "..."` text, `scheme://user:pass@` URL credentials, and secret parameters (`key=`, `token=`, `access_token=`, `secret=`, `password=`, `api_key=`, `apikey=`, `authorization=`, `bearer `).
- **Loopback HTTP mode:** `--http 127.0.0.1:PORT` requires `WINDFALL_MCP_TOKEN` (16+ characters), binds to loopback only, checks bearer tokens in constant time, and rejects non-loopback `Host` and `Origin` headers.
- **Protocol versions:** `2025-06-18`, `2025-03-26`, and `2024-11-05`.

---

## Safety and privacy

| Protection | How it works |
|---|---|
| **Emergency stop** | Press `Esc` twice (1000 ms), `Esc` three times (1800 ms), or `Pause`. Held keys are always released. |
| **Safety gate** | Classifies every command as *allow*, *confirm* (auto-deny countdown), or *deny*. |
| **Prompt-injection guard** | Treats all text on screen, web pages, and control names as untrusted data. Strips hidden Unicode tags. |
| **Private surfaces** | Never reads password values, never clicks capture-excluded overlays, and never acts on its own window. |
| **API keys** | Stored in Windows Credential Manager (`windfall:KEY_NAME`) or environment variables. |
| **Clean disk** | Screenshots, audio, and panel chat are not saved. Raw run logs are removed unless `retention.keep_run_logs = true`. |
| **Security policy** | See [SECURITY.md](SECURITY.md). |

---

## CI/CD and releases

Windfall uses two GitHub Actions workflows on `windows-latest`:

- **[CI](.github/workflows/ci.yml):** Runs on every push and pull request to `main`.
  1. Checks workspace compilation (`cargo check --workspace --all-targets`).
  2. Runs all unit and integration tests (`cargo test --workspace --no-fail-fast`).
  3. Builds both standard (`windfall-windows-x64.exe`) and lite (`--no-default-features`) release binaries.
  4. Uploads build artifacts and `SHA256SUMS.txt` (retained 14 days).
  5. Updates the rolling `nightly` pre-release on every push to `main`.
- **[Release](.github/workflows/release.yml):** Runs on semantic version tags (`v*.*.*`) and manual dispatch.
  1. Runs the full test suite.
  2. Builds `windfall-windows-x64.exe`, `windfall-windows-x64-lite.exe`, `windfall-<tag>-windows-x64.zip`, and `SHA256SUMS.txt`.
  3. Publishes a GitHub Release with generated release notes. Tags containing `-alpha`, `-beta`, or `-rc` are marked as pre-releases.

To publish a new major or minor release:

```powershell
git tag v1.0.0
git push origin v1.0.0
```

---

## Project structure

| Crate | Purpose |
|---|---|
| `windfall-core` | Command grammar, coordinate mapping, safety gate, prompts, instant commands, own request model, config. |
| `windfall-llm` | Streaming HTTP clients (Anthropic, OpenAI, Gemini, Ollama, OpenAI-compatible), fallbacks, Gemini Decision 2, STT. |
| `windfall-win` | Win32 capture (`BitBlt` / `PrintWindow`), offline `Windows.Media.Ocr`, UI Automation, input, hooks, overlay, launcher, credentials, speech. |
| `windfall-agent` | Observe/plan/gate/execute loop, Set-of-Marks badges, app maps, lessons, recipes, housekeeping. |
| `windfall` | Desktop panel (`eframe`/`egui`), tray icon, global hotkeys, voice, Gemini Live, MCP server, CLI. |

---

## Known limits

- **Automated tests:** 133 passing unit and integration tests (plus 2 opt-in ignored live tests).
- **Own request model:** It handles one command or a few simple steps, in English and Hindi. It does not see the screen. Tasks that need the screen go to your main model.
- **Tasks run one at a time:** Windfall does not run several tasks at once.
- **Background focus:** Some apps, such as browsers, need the keyboard focus for a moment before keys work. Windfall gives it back, but it can miss a few of your keystrokes.
- **Admin windows:** Windows blocks a non-admin process from automating elevated windows.
- **Games and DirectX/OpenGL apps:** Background UI Automation may be ignored. Use Drive mode when needed.
- **Win+ shortcuts in Background mode:** Windows requires real keyboard input for `Win+` shortcuts. Use `open` or Drive mode.
- **UAC, lock screen, and Ctrl+Alt+Del:** Blocked by Windows and by Windfall's safety design.

Windfall is an original project. No code is copied from Skydive or Freefall.

---

## License

Windfall is licensed under the [MIT License](LICENSE). Copyright (c) 2026 Sanjeev Kumar.
