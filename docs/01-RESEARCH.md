# 01 · Research: Skydive, Freefall, and what Windows needs

Status: research notes collected 2026-12-16. These notes are the basis for
[02-ARCHITECTURE.md](02-ARCHITECTURE.md) and [03-EDGE-CASES.md](03-EDGE-CASES.md).

## OpenAI Skydive (launched 2026-12-14)

Sources: OpenAI "Meet Skydive" (openai.com/index/meet-skydive/ — the page
itself could not be fetched from the build machine), MacRumors, CNBC,
TechCrunch and Yahoo coverage from 2026-12-14.

| Area | What Skydive does |
|---|---|
| Where it runs | A mode inside the ChatGPT **macOS** desktop app. Windows was reported as "coming soon". |
| How you start it | Click the Skydive icon, then type or speak. You can mix typing and voice in one session. |
| Perception | A live video feed of the screen. No source mentions an accessibility tree. |
| Speed | Claimed >10× faster than OpenAI's earlier computer use (17× at "Default", 26× at "Fastest"). It often starts acting **before you finish speaking**. |
| Control | You can interrupt, correct or redirect it mid-task. **Moving the mouse overrides it.** Stop with an on-screen Stop button or **Esc twice**. |
| Safety | It **pauses for review** before sending messages or permanently deleting files. |
| Privacy | Screen video and audio are not stored or used for training. Transcripts, action logs and screen summaries may be kept when a safety check flags something. |
| Price | ChatGPT Pro / Business Premium usage limits. |

## Freefall (github.com/walidboulanouar/freefall, MIT)

An open-source Skydive alternative for macOS. It has a Python "brain", a Swift
menu-bar app, and Rust clients for Linux and Windows that are still
experimental and untested on Windows. We studied its design. We copy none of
its code.

Ideas worth keeping:

1. **Line grammar instead of JSON tool calls.** The planner writes one command
   per line (`click 412 80`, `type "hello"`, `press ctrl+l`, `done "…"`). Each
   line runs **as soon as it is complete**, while the model keeps writing. This
   is cheap in output tokens and works with *any* model, including small local
   ones that are bad at tool calling.
2. **Accessibility elements as `#N`.** The target app's UI elements are listed
   compactly, and the model can write `press #12` instead of guessing pixels.
   Each element is checked again right before acting.
3. **Modes:** Dry-run (plan only), Background (UIA patterns, pointer never
   moves), Drive (real mouse/keyboard, opt-in), Guide (point and draw only).
4. **Instant commands.** "scroll down", "next tab", "open Downloads" and
   similar run locally with no model call.
5. **Safety gate.** Every line is checked: deny rules for shell text, confirm
   send/delete/pay/credential, Esc-twice kill switch, user input wins.
6. **Any provider.** Thin HTTP adapters for OpenAI, Anthropic, Gemini,
   OpenRouter and OpenAI-compatible servers (Ollama, LM Studio, vLLM).
7. **MCP server.** Lets other agents (Claude, Codex, Cursor) observe and act
   through the same gate.

What Freefall lacks on Windows (from its README): drive mode is refused,
nothing under `src/win/` has run on a real desktop, the brain needs a bundled
Python, and there is no tray UI.

## Requirements for Windfall (our Windows build)

Taken from the two products and from the user's request:

- [x] 100% Rust: brain, Windows backends, UI, MCP server. No Python, no Node.
- [x] Tray app with an Ask panel, mode switch, transcript, Stop, Settings.
- [x] Global hotkey to summon (`Ctrl+Alt+Space`), Esc twice to stop, and real user input pauses Drive.
- [x] Screen capture with per-monitor DPI, multi-monitor, own windows excluded.
- [x] UI Automation tree for the target window, with `#N` element actions and no password values.
- [x] Four modes: Dry-run, Background, Drive, Guide.
- [x] Streaming line-by-line execution; instant local commands.
- [x] Providers: Anthropic, OpenAI (Responses), Gemini, OpenRouter, any OpenAI-compatible (Ollama, LM Studio, vLLM, DeepSeek, Groq), plus an offline demo.
- [x] MCP server (stdio, plus HTTP on loopback with a bearer token) so the **Claude desktop app, Claude Code, ChatGPT/Codex or Cursor** can drive Windows through Windfall's safety gate.
- [x] Token efficiency and speed (see below).
- [x] File Explorer helpers: open folders, reveal a file (`explorer /select`), known folders.
- [x] Optional PowerToys integration. It is detected, never required.
- [x] Voice: push-to-talk to any Whisper-compatible endpoint, local or cloud. It is behind a cargo feature.
- [x] Spoken replies through Windows SAPI (local, no network).

## Token efficiency and real-time techniques

The user asked for this explicitly, so it shapes the design:

| Technique | Effect |
|---|---|
| Line grammar output (`click 412 80`) | About 5–10× fewer output tokens than JSON tool calls. Parsing is streaming and needs no tool-calling support. |
| Execute each line as it streams | The first action starts while the model is still writing. |
| One image per turn | Only the newest screenshot is sent as an image. Older turns become one-line text summaries ("turn 3: clicked #12 Save → dialog opened"). |
| Downscale + JPEG | Long edge ≤ 1280 px by default (configurable; 1024 for local models), JPEG q≈70. Coordinates map back exactly. |
| Change gating | Frames are hashed. If the screen did not change after an action, the turn says "screen unchanged" and skips the image. |
| Compact element table | `#12 btn "Save" 340,22` per line, capped (default 120), offscreen and zero-size nodes dropped. The model can act without pixel guessing. |
| Static system prompt first | Prompt caching: Anthropic gets `cache_control` on the system block, and OpenAI/Gemini/Ollama reuse a stable prefix. |
| Instant commands | Common requests cost zero tokens and run in about a millisecond. |
| Settle detection | After an action, wait until two frames match (max 1.5 s) instead of a fixed sleep. |
| Background prefetch | A capture worker and a UIA worker refresh while the model thinks, so the next turn starts with fresh data. |
| Warm connections | One pooled HTTPS client per provider, pre-connected at start. Ollama `keep_alive` keeps the model in memory. |
| Turn and step budgets | `max_turns` and `max_lines_per_turn` stop runaway loops and spend. |
