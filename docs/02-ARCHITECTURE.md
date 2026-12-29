# 02 · Architecture

Windfall is one Rust workspace that builds one executable, `windfall.exe`.
Run with no arguments, it starts the tray app. The same binary also has
`run`, `mcp`, `doctor` and `demo` subcommands.

```
crates/
  windfall-core    OS-neutral: command grammar, streaming line splitter, safety gate,
                   instant commands, own request model (`intent.rs`),
                   coordinate mapping, element table, prompt and
                   turn builder, config. Unit-tested on any OS.
  windfall-llm     Planner providers over plain HTTP (blocking reqwest + SSE):
                   anthropic, openai (Responses), gemini, openai-compatible
                   (openrouter / ollama / lmstudio / vllm / deepseek / groq), fake.
  windfall-win     Windows backends (windows-rs): DPI, GDI capture, UI Automation
                   worker, SendInput, background actions, LL hooks (Esc×2, takeover),
                   app/folder launcher, window list, secure-desktop and elevation
                   checks, clipboard, SAPI speech, overlay window.
  windfall-agent   The loop: observe → plan (stream) → gate → execute → repeat.
                   Run log, kill switch, confirmation callback, tasks and notes.
  windfall         The binary: CLI (clap), tray + egui panel, global hotkey,
                   MCP server (stdio and loopback HTTP), voice (feature "voice").
```

## Data flow of one turn

```mermaid
flowchart LR
  subgraph prefetch [Workers, always warm]
    C[Capture worker<br/>GDI per monitor, hash] --> O
    U[UIA worker<br/>MTA thread, cache request] --> O
  end
  O[Observation<br/>JPEG ≤1280px + #N table] --> T[Turn builder<br/>static prompt + compact history]
  T --> P[Planner stream<br/>SSE text deltas]
  P --> L[Line splitter]
  L -->|each complete line| G{Safety gate}
  G -->|allow| E[Executor<br/>mode: dry/background/drive/guide]
  G -->|confirm| Q[Confirm pill<br/>countdown, Cancel/Now]
  Q --> E
  G -->|deny| X[Reported to the model next turn]
  E --> S[Settle: wait for 2 equal frame hashes, ≤1.5 s]
  S --> O
  K[LL hooks: Esc×2, user input] -.stop / pause.-> E
```

## Key design decisions

### 1. Plain-text line grammar, not provider tool calls
Every provider gets the same system prompt and returns plain text, one
command per line. This gives:

- one code path for every model (local 7B vision models included);
- streaming execution with no JSON to buffer;
- minimal output tokens.

The full grammar is in [04-COMMANDS.md](04-COMMANDS.md).

### 2. Coordinates
- The process is **Per-Monitor-V2 DPI aware**: an embedded manifest plus a
  `SetProcessDpiAwarenessContext` call at startup. Every rectangle from GDI,
  UIA and SendInput is then in physical virtual-desktop pixels. Those can be
  negative on a left or upper monitor.
- The model sees one monitor at a time: the one with the foreground window,
  or the one the user picked. The image is downscaled by `s = min(1, 1280 /
  long_edge)`.
- `Mapping { origin_x, origin_y, scale }` converts model pixels to physical
  pixels: `phys = origin + round(model / scale)`. Results are clamped to the
  monitor. The mapping is OS-neutral and unit-tested.

### 3. Modes (executor behaviour)
| Mode | Mouse/keys | UIA patterns | Pointer moves | Notes |
|---|---|---|---|---|
| `dry-run` | no | no | no | The overlay shows where it would act. The CLI defaults to this. |
| `background` | no SendInput: posted messages to the target window | yes: Invoke, Value, Toggle, ExpandCollapse, SelectionItem, Focus | never | The GUI default. Some apps ignore posted input; the result then tells the model to use `#N` or ask the user to allow Drive. |
| `drive` | SendInput (tagged with `dwExtraInfo` = WINDFALL tag) | yes | yes | Opt-in in Settings or with `--mode drive`. Real user input pauses it. |
| `guide` | refused | no | no | `point` / `box` / `arrow` / `answer` are drawn on the overlay only. |

### 4. Safety gate (`windfall-core::safety`)
Each parsed line becomes `Allow`, `Confirm(reason)` or `Deny(reason)`. The
rules are deterministic: no model call, so there is no latency cost.

- **Deny:** typed text that looks like a destructive shell command
  (`format`, `rd /s`, `Remove-Item -Recurse`, `del /f /s /q`, `reg delete`,
  `bcdedit`, `diskpart`, `cipher /w`, `vssadmin delete`, `shutdown`, `iwr …|iex`,
  and so on). Also any action when the secure desktop or lock screen is active.
- **Confirm:**
  - send keys (`ctrl+enter`, `alt+s`) and `enter` in a field named like
    to/subject/message/chat;
  - `shift+delete`, or `delete` while Explorer is the target;
  - pressing an element whose name matches send / delete / remove / pay /
    buy / order / checkout / submit / publish / transfer / uninstall /
    format / sign out;
  - typing into password-like fields;
  - `open` of an executable or script from an unknown path;
  - any `runas`.
- `confirm_all` and `confirm_none` are user settings (`[safety]` in config).
- A UI with no confirm handler (headless MCP without a client confirm) **denies**.

### 5. UI Automation worker
A dedicated thread runs `CoInitializeEx(COINIT_MULTITHREADED)` and owns
`IUIAutomation`. For each snapshot it:

1. Gets the foreground (or bound) top-level window. It skips our own windows.
2. Builds one `IUIAutomationCacheRequest` (Name, ControlType,
   BoundingRectangle, IsEnabled, IsOffscreen, IsPassword, AutomationId,
   HasKeyboardFocus) with `TreeScope_Subtree`. It then calls
   `FindAllBuildCache(TreeScope_Descendants, ControlViewCondition)`: one
   cross-process round trip.
3. Filters out offscreen nodes, zero-size nodes and pure layout panes. It
   keeps interactive controls and short text. It caps at `max_elements`.
4. Never reads `Value` for password fields or anything under them.
5. Returns `Vec<Element>` with an index, role, name, rect and a stable
   fingerprint (runtime id + name + role).

Before `press #N`, the element is located again by runtime id. If it is gone,
or its name or rect changed, the action fails with `stale_target`. The
timeouts (2 s connection, 5 s transaction) are set through `IUIAutomation2`.

### 6. Kill switch and takeover
A hook thread installs `WH_KEYBOARD_LL` and `WH_MOUSE_LL`. It never swallows
input.

- **Esc twice within 800 ms** from a real (non-injected) key sets
  `STOP: AtomicBool`.
- **Real mouse movement over 24 px, a click, or a key** while Drive is acting
  sets `TAKEOVER`. The current batch stops and held keys are released.
- Injected events are recognised by `LLKHF_INJECTED` plus our `dwExtraInfo`
  tag, so our own Esc does not trigger the stop.
- The executor checks the flags before every input record. Live (non-dry)
  modes refuse to start if the hooks fail to install.

### 7. Providers (`windfall-llm`)
```rust
pub trait Planner: Send {
    fn name(&self) -> String;
    /// Stream plain-text deltas for one turn. `on_delta` returns false to cancel.
    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage>;
}
```
| Provider string | Endpoint | Caching |
|---|---|---|
| `anthropic:claude-opus-5-5` (default) | `POST /v1/messages`, `stream: true`, adaptive thinking, effort `low` | `cache_control` on the system block |
| `openai:<model>` | `POST /v1/responses`, `stream: true` | automatic prefix cache |
| `gemini:<model>` | `:streamGenerateContent?alt=sse` | implicit cache |
| `openrouter:<id>`, `ollama:<m>`, `lmstudio:<m>`, `vllm:<m>`, `deepseek:<m>`, `groq:<m>`, `openai-compatible:<m>` | `POST {base}/chat/completions`, `stream: true` | provider-side |
| `fake:demo` | none (scripted) | — |

Keys are read from environment variables (`ANTHROPIC_API_KEY`,
`OPENAI_API_KEY`, `GEMINI_API_KEY`, `OPENROUTER_API_KEY`, …) or from Windows
Credential Manager (`windfall:<provider>`), which the Settings panel writes.
Keys are never written to config or logs.

### 8. Connecting from the Claude or ChatGPT apps (MCP)
`windfall mcp` serves the Model Context Protocol over stdio.
`windfall mcp --http 127.0.0.1:8766` serves it over HTTP and requires
`Authorization: Bearer $WINDFALL_MCP_TOKEN`. Tools:

| Tool | Does |
|---|---|
| `windfall_observe` | Newest screenshot (JPEG) and `#N` element table of the foreground window. |
| `windfall_act` | Runs command lines through the same gate and mode. |
| `windfall_run_task` | Runs a full task with Windfall's own planner (when a provider is configured). |
| `windfall_status` / `windfall_stop` | Follow a task, or stop it. |
| `windfall_set_mode` | Changes the mode (`dry-run` / `background` / `drive` / `guide`). |
| `windfall_open` | Opens an app, folder, file or URL. |

This lets the user's **Claude desktop app, Claude Code, ChatGPT (developer
mode connectors), Codex or Cursor** act as the brain, with no API key in
Windfall.

### 9. Files
- Config: `%APPDATA%\Windfall\config.toml`
- Run logs (JSONL, one line per command with timings): `%LOCALAPPDATA%\Windfall\runs\`
- Learned wordings: `%LOCALAPPDATA%\Windfall\learned_phrases.txt`
- Per-app notes: `[notes]` table in the config.

### 10. Who answers a request
1. Fixed phrases ("next tab").
2. The own request model: one command, or up to four simple steps. No network.
3. A control's name on screen ("click Save").
4. A saved recipe of the same task.
5. The planner (your main model).

Each stage passes on what it is not sure of. The own model is two linear
classifiers over hashed words, letter groups and word meanings, with 8-bit
weights (`intent/model.bin`, 1 MB). It picks from a fixed list, so it cannot
invent a command. See [04-COMMANDS](04-COMMANDS.md#windfalls-own-request-model).

### 11. PowerToys
This is optional; `doctor` reports whether it is installed. Windfall can use
it in these ways:

- `open` falls back to PowerToys Command Palette / Run (`Alt+Space`) when it
  cannot resolve an app name, in Drive mode only.
- Instant commands `snap left|right|max` use built-in `Win+Arrow`. They work
  with FancyZones too.
- Nothing requires PowerToys. OCR, launching and window control all use
  Windows APIs directly.
