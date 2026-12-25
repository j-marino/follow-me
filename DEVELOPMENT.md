# Developing follow-me

This covers what you need to pick up development. For installing and using the program, and what each feature does, see the [README](README.md).

## Layout
| Crate | What it holds |
|---|---|
| `follow-core` | Player, file formats, math steps, editing operations, jitter removal, convert to math, PNG tracing, scheduler. No OS code, so all of it is unit tested. |
| `follow-backend` | Input capture and injection for Linux and Windows, and the Windows overlay window. |
| `follow-app` | What both programs share: hotkeys, run control, recording sessions, schedules (`Controller`). |
| `follow-cli` | The `follow-me` program. |
| `follow-gui` | The `follow-me-gui` program, built with egui. |
| `tools/test-canvas` | A small Windows drawing program for testing replay. Not part of the product. |

To add an OS, add one module to `follow-backend` with the same functions as `linux.rs` and `windows.rs`. macOS currently has only `unsupported.rs`.

### How a run works
`Controller` runs on its own thread in the GUI (`worker.rs`), so the panic stop keeps working when the window is busy or minimised. It reads physical events from the capture channel and handles one run or recording at a time. A `RunHandle` plays on a further thread. Every script type (recordings, math steps, chains) is turned into a `Recording` before it plays, so the player only has one thing to handle. Times are scheduled from the start of the run, so errors don't build up.

## Building and testing
You need Rust 1.88 or newer, which `eframe` requires. To build for Windows from another system, see the [README](README.md#windows).
```sh
cargo build --release
cargo test --workspace
cargo test -p follow-core -- --ignored --nocapture   # real-time timing check
cargo clippy --workspace --all-targets
cargo fmt --all
```
- **Keep `Cargo.lock`,** so everyone builds the same dependency versions.
- **Delete `target` before copying or archiving the project,** with `cargo clean`. It holds only build output and takes several GB, while the source is under 1 MB. It rebuilds on the next build, which takes a few minutes.
- **Set `FOLLOW_ME_HOME`** to use a different config folder, which keeps test runs away from real presets.

### File formats
- **`recording.jsonl`:** a header line with the format version, then one event per line, with its time in microseconds. `follow-core/src/recording.rs` handles it, and a cut-off last line from a crash is tolerated. Change `FORMAT_VERSION` if the format changes.
- **`preset.toml`:** the `Preset` struct in `follow-core/src/preset.rs`. Unknown settings are errors, so typos get caught. When renaming a setting, keep reading the old name, as with `abort_on_user_input`.
- **`config.toml`:** the `Config` struct in the same file, for program-wide settings.

### Testing without Windows
Automated tests cover the logic, using `LogInjector` and `VirtualClock` in place of real input and time. Real input needs a real machine, but [Wine](https://www.winehq.org) runs the Windows build, including its hooks and injection, and has reproduced real Windows overlay bugs.

`xdotool` can act as the user, and `tools/test-canvas` shows what replay really does. It draws while the left button is held, clears on a right-click, and logs every point to `C:\canvas.log`, so shapes can be checked with numbers:
```sh
x86_64-w64-mingw32-gcc -O1 -mwindows -o canvas.exe tools/test-canvas/canvas.c
WINEPREFIX=/tmp/fm-wine FOLLOW_ME_HOME='C:\fm' wine canvas.exe &
WINEPREFIX=/tmp/fm-wine FOLLOW_ME_HOME='C:\fm' wine target/x86_64-pc-windows-gnu/release/follow-me-gui.exe &
```
Some things catch people out when testing this way:

- **Screenshots can mislead about the overlay.** `import -window root` and a plain VNC client have both shown the overlay as see-through while a person watching the same desktop saw black. Read the overlay's window state as well (`xprop -id <window> _NET_WM_STATE`). It should be `SKIP_PAGER, SKIP_TASKBAR`. An empty state or `DEMANDS_ATTENTION` has meant a black overlay. A taskbar entry on its own hasn't. For anything visual, ask someone to look.
- **Wine reports injected mouse motion as real input.** A preset on the default `on_user_input = "abort"` stops at its first movement, so set `on_user_input = "ignore"` when testing under Wine. Real Windows marks injected motion with a null device handle, and the capture code filters on that.
- **Wine's hooks only see Wine's windows.** Global hotkeys only fire when a Wine window has focus, and the editing hook only sees the mouse over Wine windows. Real Windows doesn't have this limit.
- **Fast relative moves get accelerated,** at 6 counts or more per event, as they can be on Windows.
- **`xdotool windowclose` can leave the process running** with its hooks active. End it by process ID, and don't use `pkill -f` with a pattern that's also in your own command line.
- **Check that the right window is active before each simulated click,** or clicks land on whatever else is open.

## Design decisions
These look odd at first, but each exists for a reason. Check the reason before changing them.

### Overlay
- **Windows uses a layered window, drawn in software** (`backend/windows.rs`, `gui/scene.rs`). A transparent OpenGL window shows solid black there.
- **Its pixels are fully clear except for the script.** Don't give them a faint alpha to catch clicks, as that has shown as solid black. Instead, a low-level mouse hook takes the mouse during Edit, except over the toolbar.
- **The window stops 1 pixel inside each desktop edge.** A window that exactly covers a screen gets treated as full screen, which also showed it on black.
- **A new window is opened each time Edit starts.** Under Wine, a long-lived overlay window can lose its window state after a drag and a later return to Edit, and it then shows on black. The underlying cause isn't known, so this is a workaround.
- **The toolbar is a single window for the whole overlay session,** hidden in View, and it's a normal window rather than part of the overlay.
- **The overlay's window thread reports ready before it shows the window,** and the GUI waits with a timeout. Showing a window can send messages to the GUI's thread, so doing these the other way round can deadlock.
- **No lock is held while calling Windows hook functions,** because the hook callback takes the same lock.
- **On Linux, the overlay is a transparent egui window.** There, the main window needs `with_transparent` too, because the display mode is chosen when it opens.
- **`Scene` is the one description of what's drawn,** with egui and software renderers, so the editor and both overlays can't disagree.

### Input and playback
- **Raw Input supplies relative motion on Windows,** as games recentre the cursor, which makes hook coordinates useless for them. Motion from a null device handle is our own injected input.
- **Absolute positions never count as user activity,** because of that same recentring.
- **`SendInput` uses scancodes,** as many games ignore virtual keys. `wVk` is filled in as well, because Wine needs it to produce characters.
- **Keys are stored by physical position** (USB HID codes, named like `KeyW`), so recordings work across systems and keyboard layouts.
- **Wayland can't read the pointer position,** so absolute mode there starts by driving the pointer to the top-left corner.
- **Every exit path releases held input,** using a guard that also runs during a panic.
- **Auto reversal moves in small steps,** as larger ones get accelerated and overshoot.
- **A script must never type at a lock screen.** Scheduled runs treat an unknown lock state as locked.

### Scripts
- **Motion rounds the running total, not each step,** so lines and circles add up exactly, however often they repeat.
- **At equal times, motion goes before key and button events,** or a button released at the end of a line misses its last step.
- **A click's position is where the last event put the pointer** (`exact_position_at`), not an interpolated one.
- **Variation is an offset from the base value,** so it can't add up over many loops.
- **Presets are saved as they're edited, but recordings only on Save,** with the last version kept as `.bak`. Converting to math keeps the recording, so clearing the steps goes back to it.

## Verification status
| Area | How it's been checked |
|---|---|
| Core logic and file formats | Automated tests |
| Windows capture and replay | By hand on real Windows |
| GUI, math mode, chains, editor, PNG import | Under Wine with simulated input |
| Overlay on Windows | Under Wine, with a person watching. **Not yet confirmed on real Windows** |
| Overlay on Linux | On X11 with a compositor |
| Linux capture and injection | **Never run on real input devices** |
| Wayland, multiple monitors, mixed display scales | **Untested** |

The test plan below is the work still to do. Start with the items marked in bold above.

## Known issues
- Trackpads are only partly supported, and haven't been tested. See the [trackpad plan](TRACKPAD_PLAN.md).
- The overlay's state loss under Wine is worked around, not understood (see [Overlay](#overlay)).
- A middle monitor in a stack of three is still fully covered by the overlay, so it could be treated as full screen.
- Pen lines can only be added at the end of a script.
- Absolute scripts don't warn when the screen layout has changed since they were made.
- The GUI's log doesn't yet say which input paused or stopped a run, but the command line prints it.

## Test plan
These need a real machine, on both Linux and Windows unless they say otherwise.
1. **Tabs:** Ctrl+T then Ctrl+W, 500 times. Tab count is unchanged and Ctrl isn't stuck.
2. **Camera drift:** in a first-person game, record a 360° turn, loop 20 times, and compare the direction you end up facing.
3. **Typing accuracy:** replay a paragraph with capitals and symbols 100 times, then diff it.
4. **Click accuracy:** click small targets for 50 loops in `absolute` mode.
5. **Drag and drop:** move a file between folders and back, 50 times.
6. **Scrolling:** scroll a long document down and back, ending in the same place.
7. **Panic while holding keys:** press F12 during a held Ctrl+Shift+click and confirm nothing stays down in a key tester. Repeat with `kill -9` to see what happens.
8. **Abort on input:** nudge the mouse during playback. It should stop within about 50 ms.
9. **Long run:** play a 1-hour recording and check the lag in `runs.log` is under 50 ms.
10. **Cross-OS:** record the tab test on one system and replay it on the other.
11. **Schedule and lock:** use an every-minute schedule, then lock the screen. The run is skipped, logged, and nothing reaches the lock screen.
12. **Cancel drift:** replay a recording that veered with Cancel drift on, and compare the direction you're facing after 20 loops.
13. **Shapes:** draw each Shapes template in a paint program. The closed shapes should end where they began, and should stay the same when looped.
14. **Turn calibration:** with a `turn` of 360°, check it ends up facing the same way, then loop it 20 times.
15. **Pause on input:** with `pause` and `continue`, press a key mid-run. It lets go of everything, waits until the user has been idle, then carries on. Repeat with `rest` and the pause hotkey.
16. **Endless:** run past the 2-hour limit, or leave it as long as possible, and confirm it stops only when stopped.
17. **Vary:** with small `timing_ms` and `mouse` values, run 100 loops of the camera drift test. Facing should match as it does without Vary.
18. **GUI:** closing the window during a run releases held keys; F12 works with the window minimised.
19. **Input modes:** try Ignore (only F12 works, even F10 does nothing), then Pause with and without auto reversal: turn the camera while paused and check the aim returns only with it on.
20. **Chain:** chain two presets, run it endless, and stop it with F12. Edit a part and check the chain uses the change.
21. **Editor:** drag a path, move a press, add and delete one, Undo and Redo. Check Preview sends nothing, then save and play it into a paint program.
22. **Overlay transparency:** press F8 over a webpage and a paint program. Lines should float over them with the page visible, and in View, clicks should reach what's underneath. Try a game in borderless windowed mode too. If the whole screen goes black, press F8 twice to turn it off, and see [Overlay](#overlay).
23. **Overlay true size:** draw a 200 px line with a math step, and measure it against something on screen. Repeat at a Windows display scale above 100%.
24. **PNG from a photo editor:** export a transparent PNG with thin lines. Import it from the cursor, and then over a screenshot with screen position, and check it lands on what you drew.
25. **Multiple monitors:** show the overlay and play a screen-position script on each monitor, including one left of or above the main one, and with mixed display scales.
26. **Resolution change:** play an absolute script after changing resolution, and see where it lands.
27. **Overlay editing:** in Edit, draw, erase and drag on screen, then Save. Toolbar buttons must work straight after a drag. Leave Edit, click something underneath in View, and enter Edit again: it must still be see-through.
28. **Preset list:** New, name it, rename it, right-click everything, and select several to merge and chain.
29. **Settings:** rebind every hotkey, set both countdowns, try a key that's already used, and restart to check they're kept.
30. **Pen and eraser:** draw on a blank page, play it into a paint program, and check it's the size drawn. Erase part of it, and check the gap.
31. **Remove jitter:** record something shaky at each strength. Clicks must land where they did before.
32. **Convert to math:** record a few clicks, convert with lines and then curves, and play each. Clicks must land where the clicks were.
33. **Unplug and replug:** disconnect a device while recording. Capture carries on, and F12 still works from another keyboard.
