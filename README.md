# follow-me
Record your keyboard and mouse, or describe what they should do, and replay it as often as you need. It's for repetitive work on Windows and Linux (Wayland and X11), in games and on the desktop. macOS isn't supported yet.

Developing follow-me? See [DEVELOPMENT.md](DEVELOPMENT.md).

## Install
### Windows
Download the latest release from this repository's **Releases** page. Until the first is out, build it as [DEVELOPMENT.md](DEVELOPMENT.md) describes.

Antivirus may flag the programs, since an unsigned program that hooks the keyboard looks like a keylogger.

### Linux
There's no Linux release. Install [Rust](https://rustup.rs), then build follow-me and install its input helper once:
```sh
cargo build --release && sudo tools/linux/install-input-helper.sh
```
The programs are then in `target/release`. Each time follow-me starts, your desktop asks for your password, to let it read and send keyboard and mouse input until it closes. Only follow-me gets that, not every program you run, and only while you're at the desktop:

- **While nothing's recording or playing,** it sees only its four hotkeys. **While a script plays,** it sees the hotkeys, and only that some key or button moved, not which, so it can stop when you touch them. **Only recording** sees what you type.
- **F12, locking the screen or switching user** let go of everything and stop it sending, whatever state follow-me is in.
- It can't stop a program that shows the same password prompt, if you approve it, or one that changes follow-me before it starts.
- Don't start follow-me itself with `sudo`. It then reads and writes devices itself, without the helper's checks; approve the password prompt instead.
- `sudo tools/linux/uninstall-input-helper.sh` removes it. `follow-me doctor` checks it, including that something can ask for your password (KDE and GNOME have one; on Sway or Hyprland start a polkit agent).

### Where things are kept
Settings, presets, templates, `hub.toml` and `runs.log` (run history) are in `%APPDATA%\follow-me` on Windows and `~/.config/follow-me` on Linux.

## Before you use it
- **Recordings store everything you type in plain text, including passwords.** Don't type secrets while recording, and check recordings before sharing them.
- **Recording stops and saves when the screen locks or you switch user,** minus the last second or two, and won't start while locked. On Linux this relies on the desktop telling logind. **Some lockers, such as swaylock by default, don't, so with those stop recording before you lock.** `follow-me doctor` shows whether the lock can be read.
- **Replay sends real input to whichever window has focus.** It doesn't check which, and a stray Ctrl+W can close the wrong thing, so mind what's focused when the countdown ends.
- **Replay runs blind.** It can't see or react to pop-ups, slow page loads or any other change.
- **Games and servers may ban macros and overlays.** Check their rules first.

## Getting around
`follow-me-gui` is the main window, `follow-me` the command line. Press **New** and type a name. In the list:

- **Right-click** a preset to open, play, record, rename, duplicate, merge, export or delete it, remove jitter, or convert it to math.
- **Double-click** or **F2** renames, **Del** deletes, and **Ctrl+N** makes a new one.
- **Ctrl-click** or **Shift-click** selects several, to merge, chain or delete.

**More** has **From image…** and **Import…**. **Log** shows what happened.

### Settings
**Settings** (Ctrl+,) has hotkeys, countdowns, theme, overlay opacity, pen speed, monitor and schedules. Click a hotkey to change it. Keys you type with (letters, digits, Space, Esc, arrows, modifiers and so on) can't be hotkeys, as they'd act in every window.

| Default key | Action |
|---|---|
| **F9** | Start or stop recording. During the countdown, starts straight away |
| **F10** | Play, or pause and resume |
| **F8** | Overlay: off, view, edit |
| **F12** | Panic stop |

The playing countdown is for new presets: change each in **Playback**, or use **Apply to all presets**.

## Features

### Record and replay
Press F9, wait for the countdown, do the task, and press F9 again. **Playback** sets each preset's speed, countdown and:

- **Repeat:** a number of times, a duration, until the runtime limit (2 hours by default), or **endless**, until you stop it.
- **Relative mouse:** replays raw movement, as games with a captured cursor need.
- **Absolute mouse:** replays screen positions. Linux can't read the pointer's position, so there, choose it before recording (or use `--mouse absolute`). The pointer then starts from the top-left corner, when recording and on each loop.

Trim recordings on the [bar](#the-bar). Anything held at a cut is pressed or let go there. Chains and math steps can't be trimmed.

### Math mode
Build exact input in the **Math steps** tab, with a preview. Movement adds up exactly, however often it repeats.

| Step | Does |
|---|---|
| `wait` | Nothing, for a while |
| `hold` | Holds keys and buttons together |
| `tap` | Presses and releases, such as Ctrl+T |
| `line` | Moves in a straight line |
| `circle` | Moves around a circle from where it is |
| `curve` | Moves along a curve, shaped by two control points |
| `move_to` | Jumps to a screen position. Windows only, in absolute mouse mode, where it must come before other movement |
| `turn` | Turns by an angle, using `units_per_degree` |
| `scroll` | Scrolls by whole notches |
| `together` | Runs steps at the same time |
| `repeat` | Runs steps several times |

To set `units_per_degree`, adjust it until a 360° `turn` ends facing the same way.

**Add from template** has steps to adapt:

- **Shapes:** circle, square, rectangle, triangle, diamond, pentagon, hexagon, star, heart, figure of eight, wave and zigzag. They draw from the pointer with the left button held, so can drag what's under it.
- **Actions:** click 10 times, double-click, scroll down then back up, open and close a browser tab, switch to the last window, and select all and copy.

### Templates
A template is math steps in a TOML file in `templates`, beside `presets`. `templates/my_game/jump.toml` has the id `my_game/jump`, in any case.

An AI agent or script can write one, check it and make it a preset without the GUI:
```sh
follow-me templates schema
follow-me templates validate draft.toml
follow-me templates add example_game/do_action_x draft.toml     # or - for stdin
follow-me templates use example_game/do_action_x do-action-x
follow-me play do-action-x --dry-run                            # sends nothing
```
`schema` explains the format, with an example. Errors give the line and fix. Copying a file in is the same as `add`, and `add <id> --from-preset <preset>` saves a preset's steps.

- **A template can type and click anything,** so read `follow-me templates show <id> --summary` before using someone else's. Adding or using one never plays it.
- **Add from template lists every template,** in its folders. Shapes and Actions as they came add on one click. Any other is shown first, with everything it presses and types, and **Add**, **Use as new preset** or **Cancel**. Broken ones are greyed out with the reason. Deleted ones stay deleted: download them again from [`templates`](templates).
- **Save steps as template…**, at the bottom of that menu, saves all or some of a preset's steps, into a folder if you like.
- **Undo** and **Redo** (Ctrl+Z, Ctrl+Y) in Math steps take back adds, Clear steps and edits, one gesture at a time.
- **Manage templates…**, at the bottom of Add from template, shows them all with search and details, and adds, uses, renames, moves, removes, restores, imports and exports them. Every change can be undone.
- **Sharing:** `export` copies a template, a folder or everything (`.`) to a new file or folder, leaving out broken ones. `import` checks everything first and brings in nothing if any file is wrong or a link. Taken names are skipped unless you say `--number` or `--replace`.
- **Removed** keeps what `rm` and `--replace` take out, until `empty-removed --yes`. `removed` lists it and `restore` puts it back.

### Stopping a recording that veers
Errors build up with each loop. Click the drift shown by the Editor's time to cancel it, or in **Playback** choose:

- **Cancel drift** to adjust each loop to end where it began. Don't use it if a loop should end facing a new direction.
- **Remove mouse movement** to keep only keys and buttons.

If the mouse needn't move at all, a math `hold` can't veer.

### When you touch your keyboard or mouse
Each preset chooses:

- **Stop the run**, the default.
- **Pause where it is**, letting go of everything. It resumes when you press F10 or, if set, once you've been idle for a while, and presses held keys again.
- **Ignore everything except the panic hotkey.** Even F10 does nothing.

With Pause, **Auto reversal** undoes your mouse movement on resuming, to keep the script's aim. It can't undo anything else, such as walking, and can be slightly off on the desktop in relative mode.

### Vary
Varies timing and mouse position slightly at random, without adding up: each loop keeps to schedule and ends in the same place.

### Chains
A chain plays presets in order. Build one in **Chain**, by right-clicking several or with `follow-me chain both open-tab circle:3`. Parts keep their own count, gap, speed and mouse mode. Repeat and input settings are the chain's. Editing a part changes every chain using it. **Merge** makes a standalone recording instead.

### Visual editor
The **Editor** draws the mouse's path, thick and orange where a button is held, and marks presses. **Preview** runs it **without sending any input**.

| Tool | Key | What it does |
|---|---|---|
| **Select** | V | Drag a line to bend it (**Bend width** sets the spread). Drag a click to move it, or Shift-drag to slide it along the line |
| **Box** | B | Drag a box to select what's in it, or click a stroke (again for the one under it). Shift adds, Ctrl takes away, Ctrl+A takes everything, Esc clears. **Del** or **Cut** removes it, all of it if everything's selected, closing up the time unless **Close up** is off, which leaves a wait. With **After it** on *stays put*, the mouse moves back across the gap so what follows keeps its place. The selection shows on the bar too. With Select, Shift-drag empty space for a box |
| **Shape** | (with Box or Select) | A selection has a frame: drag inside it (Box) to move it, a corner to resize in proportion (Shift frees it), a side to stretch one way, or the knob above to turn it (Shift snaps to 15°). Arrow keys nudge it by 1, or 10 with Shift. **Shape** in the selection row flips, turns by 90° and resizes by a percentage. Moving all of a relative script only moves where it's shown to start, as it plays from wherever the pointer is: **Pin to screen** makes it play there. Joins that would be too fast for the pointer are slowed, and a note says how much time that adds |
| **Pen** | P | Draw lines or place clicks, with your choice of button. New lines go on the end, or at the playhead (**New lines go**), which moves what follows later |
| **Line** | L | Drag out a straight line |
| **Eraser** | E | Rub out lines and clicks. The mouse still crosses the gap, straight and with its button up |
| **Erase path** | D | Takes strokes away completely, with their clicks and time: click one (it's highlighted first), or drag over what should go. Holding **Alt** with the Eraser does the same. With **After it** on *stays put*, the mouse moves back across the gap |
| **Add press** | K | Choose a key or button, then click on the line |

Labels are placed where they don't cover each other, and **View → Labels** shows all that fit, only those near the pointer, or none. Resting the pointer on a line brings that stroke forward and fades the rest, so crossing lines can be told apart.

Scroll zooms. Pan by dragging empty space or with the right or middle button. **Fit** shows everything. Only the left button edits. New presets are blank pages, at true size.

**Changes don't play until you Save** (Ctrl+S), which keeps the last version as `recording.jsonl.bak`. Ctrl+Z undoes and Ctrl+Y redoes. To edit math steps here, use **Convert to a drawing**, which keeps them in `preset.toml.bak`.

#### The bar
Time runs along the bar, with a row per key and button.

| To | Do |
|---|---|
| Move the playhead | Click or drag the ruler, `,` and `.` (event before or after), Home and End |
| Preview | Space, also for steps and chains |
| Trim | Drag an orange handle, or press I or O to start or end at the playhead. Until another edit, dragging back restores the cut. Dragging the end out adds a wait |
| Change a press | Drag either end, or click it and type the time |
| Zoom and pan | Ctrl+scroll, scroll on the ruler, or `=` and `-`. Shift+scroll pans |
| Put a drag back | Esc |
| Choose a stretch of time | Drag under the ruler. Shift adds, Ctrl takes away. It's the same selection as the canvas's Box |
| Split | S, or right-click → **Split**. It changes nothing, but a click between splits takes that clip |
| Insert a wait | Right-click where it goes → **Insert a wait** |
| Change speed | With time selected, type a **Speed** (0.1x to 10x) or a length, or drag the selection's end under the ruler. Typing 1x again puts it back exactly. **Fill in movement** adds points when slowing, so lines don't jump. With **Close up** off, what follows keeps its time. A note says if movement becomes fast enough for the system to speed it up further |
| Stop snapping | N, or **View → Snapping** |

Trimming the start of a recording that starts from the corner adds travel time, and says how much.

#### Monitor
**View → Monitor** shows or hides monitor borders and centres. **Settings → Monitor** chooses a detected, standard or custom one.

- **Screen position scripts** show where they'll play, on all monitors.
- **Relative scripts** assume a central start. To move it without changing the script, drag the cross with Select, type it under **View**, or slide it on the overlay. To play it where it's shown, use **Pin to screen** (see [Overlay](#overlay)).
- **Wayland** doesn't say where monitors are, so only the size is used.

### Remove jitter
**Remove jitter** smooths hand shake, at Light, Medium or Strong, keeping clicks, presses, timing and both ends exact. **Undo** reverses it.

### Convert to math
**Convert to math** turns a recording into editable steps, timed to the millisecond: **Straight lines** between presses, or **Curves** following your movement. **Clear steps** goes back to the recording.

### Overlay
Press **F8**, or use **On screen** in the Editor, to draw the script over your screen at true size.

- **View** shows the lines, and clicks go through to what's underneath.
- **Edit** puts the editor's tools on screen, in a small toolbar. It takes the mouse, so nothing underneath can be clicked. On Windows, **On screen** and **Hide overlay** in follow-me's window still can; on Linux the overlay covers that window too. **To leave,** press Done, close the toolbar, press F8, or press Esc in follow-me. Each takes the overlay off the screen.

Scripts that start from the cursor appear central: drag empty space in Edit, or select all of it with Box and drag it, to place them. They still play from wherever the pointer is when they start, unless you pin them. **Scale** only affects drawing.

**Pin to screen**, in the overlay's toolbar or the selection row when all of a relative script is selected, makes it play exactly where it's shown, at the scale shown. It becomes a screen position script, and Mouse becomes Absolute when you Save. On Windows it then moves the pointer straight to each position. On Linux, which can't place the pointer, each loop starts from the top-left corner and travels slowly to the start first, as absolute recordings there do. Undo takes back both. Games with a captured cursor need relative scripts, so don't pin those. It isn't offered for math steps (use **Convert to a drawing** first), chains, or with Mouse correction on.

Games must be **borderless windowed**, not exclusive full screen. With a captured cursor, lines show shape, not position. On Wayland the overlay may not cover the screen or stay on top.

### Scripts from images
Drop a **PNG with a transparent background** on the window, or use **More → From image…**. The mouse follows each stroke's middle, with any held button up between lines. Use thin lines: thick ones and sharp corners can add spikes, and filled shapes become lines.

| Placement | Use it for |
|---|---|
| **From the cursor** | Games. Starts at the pointer, one image pixel to one mouse count |
| **Screen position** | Screenshots. Image pixels are screen pixels, offset by the image's corner |

It opens with **Add press** selected. Or use `follow-me image tree tree.png --hold left --at 0,0`.

### Hub
The hub plays a preset from any window when you press a combination: modifiers (Ctrl, Shift, Alt and Win, either side) plus one key or mouse button (Middle, Back or Forward). Press **Hub** or Ctrl+H to open the Hub, a window of its own that you can move anywhere. There you can:

- turn the hub on, and see which follow-me runs it;
- add combinations: press **Press a combination…**, then choose the preset, **At once** or **After its countdown**, **Not over another** or **Replaces another**, and whether to **Also type it**;
- choose **Keep the hub running when this window closes** and **Start the hub when I log in**.

Warnings and refusals show under each row. **Playback** also has a Hub row with **Add combination…**, right-clicking a preset gives **Assign a combination…**, and the top bar shows "hub on" or "hub in the background".

**Which combinations work.** These are refused: the four hotkeys, with or without modifiers; Ctrl+Alt+Del and Win+L; Ctrl+Shift+Esc and Ctrl+Alt+Esc; the left and right buttons; typing keys alone or with only Shift; and duplicates. You're warned, but may go ahead, about common shortcuts (Ctrl+C, V, X, Z, Y, A, S, W, T, F and N, Alt+Tab, Alt+F4, Win+D, E, R and Tab, Win+a number, PrintScreen), F1 to F7 and F11 alone, the middle button alone, and combinations another program has already taken. Rebinding a hotkey in Settings to a key a combination uses is refused.

**What happens when you press one.**
- It waits until you've let go of every key in it, for up to 5 s, then starts with no countdown, unless the combination says to use the preset's own.
- Pressing it again while its preset plays stops it. If another preset is playing, it's ignored and logged, unless set to replace it.
- It never starts while the screen is locked, and says so in the log. The panic key cancels a start that's waiting.
- The combination is kept from the window you're in, unless **Also type it** is on. So that letting go of Alt or Win opens no menu or Start, follow-me then sends an unassigned key.
- While recording, combinations do nothing and aren't recorded, though modifiers you were already holding may be.
- During a run, the trigger key doesn't count as touching your keyboard, but its modifiers do. So keys with no modifiers, such as F13 to F24 or mouse side buttons, suit it best. Mouse software that sends F13 for a side button works, and that key isn't recorded either.

**With the window closed.** `follow-me-gui --background` runs the hub and schedules with no window, and only one runs at a time. A window opened meanwhile shows **Running in the background** with **Stop background**, and then takes the hub over within a second. Closing the window with Keep running ticked starts background mode. **Start the hub when I log in** adds a scheduled task, `follow-me`, that starts it when you log in, on battery too; it replaces one made by `follow-me daemon --install`. If Windows won't let follow-me add or remove the task itself, it asks for administrator permission. `follow-me daemon` also runs the hub.

**Where it's kept.** `hub.toml`, beside `config.toml`. Older versions of follow-me never read it.
```toml
on = true
background = true          # keep running when the window closes
[[mapping]]
combo = "Ctrl+Alt+Digit1"  # modifiers, then a key name, or MouseBack, MouseForward, MouseMiddle
preset = "open-tab"
countdown = "preset"       # default "none": starts once the keys are let go
during_run = "replace"     # default "ignore"
pass_through = true        # default false: the focused window doesn't get the trigger
enabled = true
```
From the command line: `follow-me hub list`, `add`, `rm`, `check`, `on` and `off` (see [Command line](#command-line)). `add` accepts forms such as `ctrl+alt+1` and `F13`, and `check` exits with 1 if a combination can't be used.

**On Linux,** the Hub window edits combinations, but follow-me doesn't catch them itself, so what's above about pressing one doesn't apply. Bind each in your desktop's shortcut settings instead: see [Linux: play a preset from a keyboard shortcut](#linux-play-a-preset-from-a-keyboard-shortcut).

#### Linux: play a preset from a keyboard shortcut
The desktop runs `follow-me play <preset>` when you press the keys. Below, the preset is `farm`.

**First, in a terminal:**

1. Find the program's full path, as a shortcut doesn't get your terminal's `PATH`. In the folder you built in:
   ```sh
   realpath target/release/follow-me
   ```
   If you've put `follow-me` on your `PATH`, `command -v follow-me` gives it instead. Below it's `/home/you/follow-me/target/release/follow-me`.
2. Check the preset loads. This sends nothing:
   ```sh
   /home/you/follow-me/target/release/follow-me play farm --dry-run
   ```
3. Run it for real. Your desktop asks for your password, then it plays:
   ```sh
   /home/you/follow-me/target/release/follow-me play farm
   ```
4. In **Playback**, set the preset's countdown to at least 1 s, so its first keys don't combine with the modifiers you're still holding, and it doesn't stop at once because you're touching the keyboard.

If you set `FOLLOW_ME_HOME`, a shortcut won't have it: use `env FOLLOW_ME_HOME=/your/folder /home/you/follow-me/target/release/follow-me play farm` as the command.

**KDE Plasma 6:**

1. Open System Settings → **Keyboard** → **Shortcuts**.
2. Press **Add New** at the bottom, then **Command or Script…**.
3. Enter the command, `/home/you/follow-me/target/release/follow-me play farm`, and a name, then add it.
4. With the new entry selected, add a shortcut to it and press the keys.

On Plasma 5 it's System Settings → Shortcuts → **Custom Shortcuts**: **Edit** → **New** → **Global Shortcut** → **Command/URL**, then set the keys on **Trigger** and the command on **Action**.

**GNOME:**

1. Open Settings → **Keyboard** → **View and Customise Shortcuts** → **Custom Shortcuts**.
2. Press **Add Shortcut**, or **+** if you already have some.
3. Enter a name, such as `follow-me farm`, and the command, `/home/you/follow-me/target/release/follow-me play farm`.
4. Press **Set Shortcut…**, press the keys, then **Add**.

Or from a terminal. Run it once per shortcut, changing `farm`, the command and the keys; it keeps your other custom shortcuts:
```sh
key=org.gnome.settings-daemon.plugins.media-keys
path=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/follow-me-farm/
gsettings set $key.custom-keybinding:$path name 'follow-me farm'
gsettings set $key.custom-keybinding:$path command '/home/you/follow-me/target/release/follow-me play farm'
gsettings set $key.custom-keybinding:$path binding '<Control><Alt>1'
old=$(gsettings get $key custom-keybindings)
case $old in
  *"'$path'"*) new=$old ;;
  "@as []") new="['$path']" ;;
  *) new="${old%]}, '$path']" ;;
esac
gsettings set $key custom-keybindings "$new"
```

**Check it works.** Press the shortcut: the password prompt appears, then the preset plays. Each run adds a line to `runs.log` in the config folder, which the GUI's **Log** doesn't show, as it lists only the GUI's own runs:
```sh
tail -n 5 ~/.config/follow-me/runs.log
```
If nothing happens and there's no new line, follow-me stopped before playing, and the reason went nowhere. Run the command in a terminal to see it. Without the helper installed, it says `the input helper isn't installed`, and `follow-me doctor` says how to fix it. If the password isn't given, it says `input wasn't approved, or the helper didn't start`.

**Worth knowing:**

- **Every press asks for your password,** as each one starts a new `follow-me`.
- **Choose keys the desktop doesn't already use,** or it may take them, or refuse to set them. F13 to F24 or mouse side buttons mapped to keys, with no modifiers, suit it best.
- **Pressing the shortcut again doesn't stop the run:** it starts another `follow-me`. No command stops a run from another shortcut. **F12** still stops it, as does touching the keyboard or mouse if the preset stops on input.

### Schedules
Give a preset a cron expression, such as `0 9 * * 1-5` (09:00 on weekdays). Schedules run in `follow-me daemon` (`--install` starts it at login), in background mode (see [Hub](#hub)), or in the GUI if ticked in **Settings** each time it opens. Use only one of these: two can play at the same time.

Scheduled runs don't start while the screen is locked: they skip, or wait with `on_locked = "wait"`. Any run stops if it locks. **On Linux this relies on logind's lock status, which some lockers, such as swaylock by default, don't set**, so check with `follow-me doctor` before trusting it.

## Resolutions and multiple monitors
| Script | If the resolution changes | With several monitors |
|---|---|---|
| **Relative** | Same size in pixels, so more or less of the screen | Starts on the pointer's monitor and can cross |
| **Absolute** | Same pixel positions, so may hit something else or the edge | Covers all, with negative positions left of or above the main one. Rearranging moves where it lands |

- **Display scaling** moves what's on screen, so absolute clicks may miss.
- **Windows pointer speed** and **Enhance pointer precision** affect relative movement. One count is one pixel only at the default speed with that off. Fast movement can overshoot, so stay under about 600 counts per second.
- **Between setups,** relative scripts travel well. Re-record absolute ones or re-import their images.

## Known limitations
- **Linux touchpads:** only physical button presses are seen. Movement, taps and scrolling aren't recorded and won't pause or stop a run, so use a mouse, and F12 to stop.
- **Force-quitting or a power loss** can leave keys held until you press them again.
- **Windows running as administrator** ignore follow-me unless it's elevated too, and the hub doesn't see combinations pressed in them.
- **On Linux, absolute (homed) recordings** can't be chained or converted to math.
- **The hub on Linux** only edits combinations: the desktop's shortcuts catch them (see [Linux: play a preset from a keyboard shortcut](#linux-play-a-preset-from-a-keyboard-shortcut)).
- **Locking:** runs check the lock every 20 ms, so a character or two can reach the lock screen. On Linux this relies on the desktop telling logind, and over SSH it can't tell.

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
follow-me templates schema [--example]
follow-me templates list [folder] [--json]
follow-me templates show <id> [--summary]
follow-me templates validate <file|-> | --all
follow-me templates add <id> <file|-> [--replace]
follow-me templates add <id> --from-preset <preset> [--steps 2-4,6] [--replace]
follow-me templates use <id> <new-preset> [--units-per-degree N]
follow-me templates rm <id> [--yes] | removed | restore <entry> [--as <id>] | empty-removed --yes
follow-me templates mkdir <folder> | mv <id> <new-id>
follow-me templates import <file|folder> [--into <folder>] [--dry-run] [--replace | --number]
follow-me templates export <id|folder|.> <path>
follow-me hub list | check | on | off
follow-me hub add <combo> <preset> [--countdown] [--replace] [--pass-through]
follow-me hub rm <combo>
follow-me daemon [--preset <name>] [--install | --uninstall]
```
`templates` exits with 0 for success, 1 for invalid or failed, and 2 for bad arguments.

## Preset files
Each preset is a folder in `presets/`. In `preset.toml`, which the GUI edits, every setting is optional:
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
