# 04 · Command grammar

The planner (any model) answers with plain text, **one command per line**.
Each line runs as soon as its newline arrives. Coordinates are pixels in the
screenshot attached to that turn, with the origin at the top-left.

```
click X Y [left|right|middle] [xN]     click (xN = click count)
double X Y                             double click
right X Y                              right click
move X Y                               move the pointer (drive) / hover
drag X1 Y1 X2 Y2                       press, move, release
scroll X Y up|down|left|right [N]      N wheel notches (default 3)
type "text"                            type into the focused field (\n = Enter, \t = Tab)
press KEY[+KEY...]                     e.g. press ctrl+l, press enter, press alt+f4
hold KEY | release KEY | release all   hold a modifier across lines
wait MS                                wait (max 10000)

press #N                               invoke element N (button, link, menu item, checkbox, tab)
type #N "text"                         set/replace the text of field N
focus #N                               focus element N
point #N "label"                       (guide) point at element N

open "Name"                            open an app, folder, file or URL ("Notepad", "Downloads", "https://…")
reveal "C:\path\file"                  show a file selected in File Explorer
window minimize|maximize|restore|close   minimize, maximize, restore or close the app in front, in every mode (also bare `minimize`, `maximize`, `restore`)
switch "App or title"                    bring another open window forward and act in it (`switch` alone: the next window); never Alt+Tab

### Batching (MCP and Live)

One `windfall_act` call can carry many lines. To keep a batch correct after a step opens a menu or dialog, name controls instead of numbering them: `press [btn "Save"]`, `type [edit "File name"] "report"`, `press [* "Rename"]` (`*` = any role). Each name is looked up in a fresh UI Automation read when its line runs (about 0.2 s, no screenshot), waiting up to 3 s for it to appear. Add `expect` lines to check results locally, without a screenshot or a model: `expect title "Lab 1"` (front window title contains), `expect app "chrome"`, `expect [btn "Finish"]` (control present), `expect gone [dlg "Save as"]` (absent), `expect value [edit "Name"] "report"`; each waits up to 3 s. The first failed line stops the batch, and the same call four times in a row is refused (the client is looping). `windfall_act` with `observe: true` returns a fresh screenshot and controls with the results; `windfall_observe` with `screenshot: false` returns controls only. Batches and tasks from different clients (panel, Live, Claude, Codex, Antigravity) hold one desktop lock, so they wait for each other instead of interleaving clicks; reading the screen never waits.
monitor N                              look at display N next turn
inspect X Y W H                        zoom into a region; you see it at full resolution next turn

say "text"                             short message to the user (spoken if voice replies are on)
answer "text"                          long written answer card (\n for new lines)
note "text"                            remember a fact across turns
done "summary"                         the task is finished

point X Y "label"                      (guide) show a pointer with a label
box X Y W H "label"                    (guide) outline a region
arrow X1 Y1 X2 Y2 "label"              (guide) arrow to the second point
circle #N "label"                      (guide) circle around an element
circle X Y R "label"                   (guide) true circle, radius R (default 40)
ellipse X Y W H "label"                (guide) ellipse inside the rectangle
draw X1 Y1 X2 Y2 ... "label"           (guide) freehand stroke through up to 256 points, smoothed
clear                                  (guide) remove drawings
```

Key names: `ctrl alt shift win enter tab esc space backspace delete insert
home end pageup pagedown up down left right f1…f24 capslock printscreen
menu`, single characters (`a`, `1`, `/`, `=`), with aliases `return`,
`escape`, `del`, `cmd` (= win), `control`, `option` (= alt), `pgup`, `pgdn`.

## Teaching (no model call)

A task that starts with `remember`, `from now on`, `always`, `never`, `teach:` or
`next time` is saved as a lesson instead of run. Add "here" to tie it to the
current app. CLI: `windfall teach "text" [--app exe]`, `windfall learned`,
`windfall learned --forget-lesson N`.

## Shortcuts in Background mode

`press ctrl+s` works without bringing the app to the front. Windfall resolves
the shortcut to what it means, in this order, and says which route it took:

1. `alt+f4` closes the window; copy, cut, paste, undo and select-all in
   standard edit controls go as edit messages.
2. The classic menu bar item showing that shortcut ("Save  Ctrl+S") runs.
3. A control that advertises the shortcut through UI Automation is invoked.
4. Otherwise the keys are posted while the app sees the modifiers held. Most
   Win32 apps accept this; it cannot be confirmed, so look again afterwards.

If the shortcut resolves to a risky command (Delete, Send, Pay...), it is
refused with its name; use `press #N` on that control so you can confirm it.
`win+` shortcuts belong to the Windows shell and need Drive mode.

## Parser rules

- A line is trimmed. Leading list markers (`-`, `*`, `1.`, `1)`) and
  surrounding backticks are removed. Code fence lines are ignored.
- Quoted strings use `"…"` with escapes `\"`, `\\`, `\n` and `\t`. A
  single-quoted string is accepted too.
- Command words are case-insensitive.
- A line that does not parse becomes `Unknown(line)`. It is reported back to
  the model and never executed.
- At most `max_lines_per_turn` actions (default 8) run per turn. The rest are
  dropped with a note.

## Results sent back next turn (compact)

```
ok click 412 80
ok type #7
confirm-declined press #12 "Send"
denied type: destructive shell text
fail press #9: stale_target
screen unchanged
```

## Instant commands (no model)

The request goes straight to commands when it matches one of these, so no
tokens are spent and it runs in about a millisecond:

| Say / type | Runs |
|---|---|
| `scroll up|down [N]`, `page up|down` | scroll at the screen centre |
| `next tab` / `previous tab` / `new tab` / `close tab` | `ctrl+tab` / `ctrl+shift+tab` / `ctrl+t` / `ctrl+w` |
| `zoom in` / `zoom out` / `reset zoom` | `ctrl+=` / `ctrl+-` / `ctrl+0` |
| `copy` / `paste` / `undo` / `redo` / `select all` / `save` | the matching ctrl shortcut |
| `press <keys>` / `type <text>` | literal |
| `open <name>` / `show <folder>` | `open "<name>"` |
| `minimize` / `maximize` / `snap left` / `snap right` | `win+down` / `win+up` / `win+left` / `win+right` |
| `switch window` | `alt+tab` |
| `lock screen`? | not instant: it goes to the model, then the gate |
| `again` | repeat the last instant command within 15 s |
