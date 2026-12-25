# follow-me
Record your keyboard and mouse with a hotkey, or describe what they should do, then replay it as many times as you need. It's built for repetitive work in games and on the desktop, and runs on Windows and Linux (Wayland and X11). macOS isn't supported yet.

Working on follow-me itself? See [DEVELOPMENT.md](DEVELOPMENT.md).

## Install
There are no prebuilt downloads yet, so you build it with [Rust](https://rustup.rs), version 1.88 or newer:
```sh
cargo build --release
```
This makes `follow-me-gui`, the main window, and `follow-me`, the command line, in `target/release`. The `target` folder is only build output and takes several GB, so you can delete it with `cargo clean` once you've copied the programs out.

### Windows
Build with the command above. Rust's installer sets up the Visual Studio build tools it needs.

To build for Windows from Linux or WSL instead:
```sh
rustup target add x86_64-pc-windows-gnu
sudo apt install gcc-mingw-w64-x86-64
cargo build --release --target x86_64-pc-windows-gnu
```
The programs are then in `target/x86_64-pc-windows-gnu/release`. WSL can't see your keyboard and mouse, so copy them to Windows and run them there.

Antivirus may flag the programs, since an unsigned program that hooks the keyboard looks like a keylogger.

### Linux
Run `follow-me doctor` for the one-time setup. It asks you to join the `input` group, which lets **any** program you run read every keystroke, so follow-me never does this for you.

### Where things are kept
Settings, presets and `runs.log`, a history of runs and skipped schedules, are in `%APPDATA%\follow-me` on Windows and `~/.config/follow-me` on Linux.

## Before you use it
- **Recordings store everything you type in plain text, including passwords.** Don't type secrets while recording, and check a recording before sharing it.
- **Replay sends real input to whichever window has focus.** A stray Ctrl+W can close the wrong thing, so mind what's focused when the countdown ends.
- **Replay runs blind.** It can't see the screen, so it won't react to a pop-up, a slow page load or anything else that changes.
- **Games and servers may ban macros and overlays.** Check the rules before using it in a game or on a server.

## Getting around
Press **New** and type a name. The list on the left works like a file explorer:

- **Right-click** a preset to open, play, record, rename, duplicate, merge, export or delete it, or to remove jitter and convert it to math.
- **Double-click** it, or press **F2**, to rename it. **Del** deletes it, and **Ctrl+N** makes a new one.
- **Ctrl-click** or **Shift-click** selects several, then right-click to merge them into one recording or chain them, or to delete them.

**More** has **From image…** and **Import…**. **Log**, at the bottom of the window, shows what's happened.

### Settings
**Settings** (Ctrl+,) has the hotkeys, the countdowns before recording and playing, the theme, overlay opacity and pen speed. To change a hotkey, click it and press the new key.

| Default key | Action |
|---|---|
| **F9** | Start or stop recording. Pressing it during the countdown starts straight away |
| **F10** | Play, or pause and resume |
| **F8** | Overlay: off, view, edit |
| **F12** | Panic stop |

The countdown before playing is given to new presets, and each preset can change its own in its **Playback** tab. **Apply to all presets** sets it everywhere.

## Features

### Record and replay
Press F9, wait for the countdown, do the task, and press F9 again. Each preset sets its speed, countdown, mouse mode and how it repeats.

- **Repeat** a set number of times, for a duration, until the runtime limit (2 hours by default), or **endless**, which runs until you stop it.
- **Relative mouse** replays raw movement, which is what games with a captured cursor need.
- **Absolute mouse** reproduces screen positions. Wayland can't read the pointer position, so there, record with `--mouse absolute`, and the pointer starts from the top-left corner when recording and on each loop.
- **Trim** cuts a recording down to the part you want: drag the handles in the **Trim** tab.

### Math mode
Steps describe input exactly instead of recording it. Build them in the **Math steps** tab, which previews the path.

**Add from template** gives you ready-made steps to use or adapt:

- **Shapes:** circle, square, rectangle, triangle, diamond, pentagon, hexagon, star, heart, figure of eight, wave and zigzag. Each starts from wherever the pointer is and holds the left mouse button, so it draws in a paint program. That also means it can drag things, so mind what's under the pointer.
- **Actions:** click 10 times, double-click, scroll down then back up, open and close a browser tab, switch to the last window, and select all and copy.

| Step | Does |
|---|---|
| `wait` | Nothing, for a while |
| `hold` | Holds keys and buttons together |
| `tap` | Presses and releases, such as Ctrl+T |
| `line` | Moves in a perfectly straight line |
| `circle` | Moves around a circle from the current position |
| `curve` | Moves along a smooth curve, shaped by two control points |
| `move_to` | Jumps to a screen position. Only in absolute mouse mode, where it must come before any other movement |
| `turn` | Turns by an angle, using a calibrated `units_per_degree` |
| `scroll` | Scrolls by whole notches |
| `together` | Runs steps at the same time |
| `repeat` | Runs steps several times |

Movement adds up exactly, so it doesn't build up rounding errors however often it repeats.

To set `units_per_degree`, make a `turn` of 360° and adjust the value until you end up facing the same way.

### Stopping a recording that veers
A recorded turn that's slightly off repeats on every loop, so small errors build up. The **Trim** tab shows how far each loop drifts. To fix it, you can, in the **Playback** tab:

- Turn on **Cancel drift**, which adjusts your recording slightly so each loop ends facing where it began. Don't use it if a loop is meant to end facing a new direction.
- Choose **Remove mouse movement**, keeping only keys and buttons.

If the mouse doesn't need to move at all, a math `hold` step is better still, since it can't veer.

### When you touch your keyboard or mouse
Each preset chooses what happens:

- **Stop the run**, the default.
- **Pause where it is**, letting go of everything. It then rests until you press F10, or continues once you've been idle for a set time.
- **Ignore everything except the panic hotkey.** Even F10 does nothing.

**Auto reversal** is an option for Pause. When the run resumes, it moves the mouse back by however far you moved it, then presses held keys again, so the script keeps its original aim. It can't undo anything else, such as walking. On the desktop in relative mode it can be slightly off, as Windows accelerates your hand movement.

### Vary
Adds small random changes around the base values on every loop, in timing and mouse position. They don't add up: events stay on schedule, and the mouse ends each loop exactly where it would have.

### Chains
A chain plays presets in order, as one script: open a tab, then draw a circle. Build one in the **Chain** tab, by selecting presets and right-clicking, or with `follow-me chain both open-tab circle:3`. Each part has its own count, gap, speed and mouse mode, while repeat, endless and input settings apply to the whole chain. Changing a part changes every chain that uses it. To join presets into one standalone recording instead, use **Merge**.

### Visual editor
The **Editor** tab shows a script like a drawing: the mouse's path, thick and orange where a mouse button is held, with each press marked. **Preview** runs through it **without sending any input**. Like a photo editor, it has tools down the side:

| Tool | Key | What it does |
|---|---|---|
| **Select** | V | Drag a line to bend it. Drag a click to move it on screen, or Shift-drag to slide it along the line. **Bend width** sets how far a bend spreads |
| **Pen** | P | Draw a new line, or click to place a click. You choose which button it holds, and new lines go on the end of the script |
| **Line** | L | Drag out a straight line |
| **Eraser** | E | Rub out lines and clicks. The mouse still crosses the gap, in a straight line with its button up |
| **Add press** | K | Choose a key or button, then click a point on a line to add it there |

You can also drag the ends of the bars in the strip below to change timing, and click a press to change it or type an exact time. Scroll to zoom, drag empty space to pan, and press **Fit** to reset. A new preset opens as a blank page, at true size.

Changes don't play until you press **Save**, or Ctrl+S, and the previous version is kept as `recording.jsonl.bak`. Undo and Redo are Ctrl+Z and Ctrl+Y. Math steps need **Convert to a drawing** first, which keeps them in `preset.toml.bak`.

### Remove jitter
On any recording, **Remove jitter** smooths out hand shake with one click, at Light, Medium or Strong. Clicks and key presses stay exactly where they were, as do the start, the end and all the timing. Use **Undo** if it goes too far.

### Convert to math
**Convert to math** rebuilds a recording from the points that matter. Each click and key press becomes an anchor, and they're joined by:

- **Straight lines**, one between each pair of anchors.
- **Curves**, which follow how you actually moved, using as few as they can.

The result is ordinary math steps you can edit, and it's timed like the recording. Your recording is kept, so **Clear steps** goes back to it.

### Overlay
Press **F8**, or use **On screen** in the Editor, to draw the script over your actual screen at true size, at reduced opacity.

- **View** shows the lines, and clicks go through to your game or webpage.
- **Edit** lets you use the editor's tools right on the screen, from a small toolbar window. It takes the mouse while it's on, so nothing underneath can be clicked. Press Esc in the toolbar, or F8, to leave.

A script that starts from the cursor appears at the screen's centre, and you can drag empty space in Edit to slide it to where it'll start. **Scale** adjusts how it's drawn, without changing the script.

Games must be in **borderless windowed** mode, as nothing can draw over exclusive full screen. In a game with a captured cursor, mouse counts turn the camera rather than move across the screen, so the lines show the motion's shape rather than where things are. Wayland may not allow the overlay to cover the whole screen or stay on top.

### Scripts from images
Draw lines in Photoshop or any editor, export a **PNG with a transparent background**, then use **More → From image…** or drop it on the window. The mouse follows a one-pixel line down the middle of each stroke, lifting any held button to travel between separate lines. Use thin lines for best accuracy: thick strokes and sharp corners can add small spikes, and filled shapes become a line down their middle.

| Placement | Use it for |
|---|---|
| **From the cursor** | Games. Starts wherever the mouse is, with one image pixel as one mouse count |
| **Screen position** | Drawing over a screenshot. Image pixels are screen pixels, plus an offset for where the image's corner sits |

It opens in the Editor with **Add press** selected, so you can pick a key and click points on the line. From the command line, use `follow-me image tree tree.png --hold left --at 0,0`.

### Schedules
Add a standard cron expression to a preset, such as `0 9 * * 1-5` for 09:00 on weekdays. Schedules run inside `follow-me daemon`, or in the GUI with the option in **Settings** ticked (not both at once), so the same preset works on both systems. `daemon --install` starts it at login. Scheduled runs don't start while the screen is locked, and any run stops if it locks. **On Linux this relies on logind's lock status, which some lockers, such as swaylock, don't set**, so check with `follow-me doctor` before trusting it.

## Resolutions and multiple monitors
| Script type | If the resolution changes | With multiple monitors |
|---|---|---|
| **Relative**: games, math steps, images from the cursor | Moves the same number of counts, so it's the same size in pixels. It takes up more or less of the screen | Works on whichever monitor the pointer is on, and can cross between them |
| **Absolute**: screen positions | Goes to the same pixel coordinates, without scaling, so it may land on something else or get stopped at the screen's edge | Coordinates cover the whole desktop. Monitors left of or above the main one use negative coordinates, and rearranging monitors moves where a script lands |

- **Display scaling** (such as 150%): positions are physical pixels, so they're not affected directly. What's on screen still moves, though, so an absolute click may miss its target.
- **Mouse settings:** relative movement depends on Windows pointer speed and **Enhance pointer precision**. One count is one pixel only at the default speed with that setting off, and fast movement can overshoot, so stay under about 600 counts per second.
- **Moving a script between setups:** relative scripts travel well. Absolute scripts should be re-recorded, or imported again with a new offset.

## Known limitations
- **Linux touchpads:** only physical button presses are seen. Movement, taps and scrolling aren't recorded and won't pause or stop a run, so use a mouse, and F12 to stop. See the [trackpad plan](TRACKPAD_PLAN.md).
- **Active window:** follow-me doesn't check which window has focus.
- **Force-quitting or a power loss** can leave keys held until you press them again.
- **Windows running as administrator** ignore follow-me unless it's elevated too.

## Command line
```
follow-me doctor                                   check permissions and devices
follow-me record <preset> [--mouse relative|absolute]
follow-me play <preset> [--speed N] [--count N] [--duration 30m] [--endless] [--dry-run]
follow-me list | show <preset> | edit <preset> | rm <preset>
follow-me trim <preset> [--start 2s] [--end 1m]
follow-me chain <preset> <part[:count]>...
follow-me image <preset> <file.png> [--speed N] [--hold left|right] [--at x,y]
follow-me export <preset> [-o file] | import <file> [--name new]
follow-me daemon [--preset <name>] [--install | --uninstall]
```

## Preset files
Each preset is a folder in `presets/`, and the GUI edits these for you. Every setting in `preset.toml` is optional:
```toml
recording = "recording.jsonl"
mouse_mode = "relative"        # relative | absolute
mouse_correction = "none"      # none | close_loop | remove
speed = 1.0
start_delay_secs = 5
units_per_degree = 6.667       # for turn steps

[repeat]
mode = "count"                 # count | duration | forever | endless
count = 50
# duration = "30m"             # for mode = "duration"
gap_ms = 250

[safety]
on_user_input = "pause"        # abort | pause | ignore
resume = "continue"            # rest | continue
resume_after = "3s"
reverse_input = false          # auto reversal
max_runtime = "2h"             # a duration, or "off"

[vary]
timing_ms = 3
mouse = 2

[schedule]
cron = "0 9 * * 1-5"
on_missed = "skip"             # skip | run_once
on_locked = "skip"             # skip | wait

[[steps]]                      # math steps play instead of the recording
action = "hold"
keys = ["KeyW"]
buttons = ["left"]
duration = "60s"

[[chain]]                      # a chain plays instead of steps or a recording
preset = "open-tab"
count = 1
gap_ms = 500
```

## License
See [LICENSE](LICENSE).
