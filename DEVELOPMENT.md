# Developing follow-me
How to build, test and extend follow-me. For using it, see the [README](README.md). What isn't built yet is in [ROADMAP.md](ROADMAP.md).

## Layout
| Path | What it holds |
|---|---|
| `crates/follow-core` | Player, file formats, math steps, templates, editing operations, jitter removal, convert to math, PNG tracing, scheduler and the hub's rules. No OS code, so all of it is unit tested |
| `crates/follow-backend` | Input capture and injection for Linux (through the helper) and Windows (hooks, Raw Input, `SendInput`), lock state, autostart, and the Windows overlay window |
| `crates/follow-app` | What both programs share: hotkeys, run control, recording sessions, schedules and the hub (`Controller`) |
| `crates/follow-cli` | The `follow-me` program |
| `crates/follow-gui` | The `follow-me-gui` program, built with egui |
| `crates/follow-input` | The Linux input helper, `follow-me-input`, and the protocol and rules it shares with follow-me |
| `templates/` | The Shapes and Actions templates, built into the programs and copied into the config folder on first use |
| `tools/linux/` | Install and uninstall scripts for the helper, and its polkit policy |
| `tools/test-canvas/` | A small Windows drawing program for testing replay. Not part of the product |
| `demo/` | Sample presets and templates, to copy into a `FOLLOW_ME_HOME` |

To add an OS, add one module to `follow-backend` with the same functions as `linux.rs` and `windows.rs`. macOS has only `unsupported.rs`.

### How a run works
`Controller` runs on its own thread in the GUI (`worker.rs`), so the panic stop keeps working when the window is busy or minimised. It reads physical events from the capture channel and handles one run or recording at a time. A `RunHandle` plays on a further thread. Every script type (recordings, math steps, chains) is turned into a `Recording` before it plays, so the player only has one thing to handle. Times are scheduled from the start of the run, so errors don't build up.

## Setting up
Install Rust with [rustup](https://rustup.rs). `rust-toolchain.toml` pins 1.88, the minimum (`eframe` needs it), so rustup fetches and uses exactly that in this folder. Rust from a distro's packages ignores that file: check `rustc --version`, as Cargo stops with an error below 1.88.

Add stable too, for the second set of checks:
```sh
rustup toolchain install stable --profile minimal --component clippy,rustfmt
```

- **Linux** needs a C linker, such as `gcc` from `build-essential` (Debian, Ubuntu) or `gcc` (Fedora, Arch).
- **Windows** needs the Visual Studio build tools, which rustup's installer offers to set up.

### Building
```sh
cargo build --release
```
This makes `follow-me-gui`, `follow-me` and, on Linux, `follow-me-input` in `target/release`. To use input on Linux, install the helper once with `sudo tools/linux/install-input-helper.sh`, and again after changing `follow-input`.

### Building for Windows from Linux
Add the target to both toolchains, and install mingw-w64 (`gcc-mingw-w64-x86-64` on Debian and Ubuntu, `mingw64-gcc` on Fedora, `mingw-w64-gcc` on Arch):
```sh
rustup target add x86_64-pc-windows-gnu
rustup target add x86_64-pc-windows-gnu --toolchain stable
cargo build --release --target x86_64-pc-windows-gnu
```
The programs are then in `target/x86_64-pc-windows-gnu/release`. They run under Wine (see [Testing under Wine](#testing-under-wine)). WSL can't see the keyboard and mouse, so from WSL copy them to Windows and run them there.

### Linux releases
A plain build needs the build machine's glibc or newer: one from Ubuntu 24.04 won't start on Ubuntu 22.04 or Debian 12. To build for glibc 2.28 and newer (Debian 10, RHEL 8, Ubuntu 20.04 and later) without a container:
```sh
python3 -m venv ~/.local/share/zigbuild
~/.local/share/zigbuild/bin/pip install cargo-zigbuild==0.24.1 ziglang==0.17.1
PATH="$HOME/.local/share/zigbuild/bin:$PATH" cargo-zigbuild zigbuild --release --locked \
  --target x86_64-unknown-linux-gnu.2.28 -p follow-gui -p follow-cli -p follow-input
```
The programs are then in `target/x86_64-unknown-linux-gnu/release`. Check one with `readelf -V`: nothing should be above `GLIBC_2.28`.

## Checks
Run each on 1.88 (the default here) and on stable, as Clippy's lints differ between versions:
```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo +stable test --workspace
cargo +stable clippy --workspace --all-targets
cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu
cargo +stable clippy --workspace --all-targets --target x86_64-pc-windows-gnu
cargo fmt --all --check
cargo test -p follow-core -- --ignored --nocapture   # real-time timing check
```
The Windows tests can run under Wine: `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=wine cargo test --workspace --target x86_64-pc-windows-gnu`.

- **Test a change of dependencies on 1.88 itself.** Clippy's `msrv` lint doesn't see what dependencies need.
- **Keep `Cargo.lock`,** so everyone builds the same dependency versions.
- **`target` holds only build output,** and grows to several GB. `cargo clean` before copying or archiving the project.

### Environment variables
| Variable | Effect |
|---|---|
| `FOLLOW_ME_HOME` | Use this config folder instead of `~/.config/follow-me` or `%APPDATA%\follow-me`. Keeps test runs away from real presets |
| `FOLLOW_ME_INPUT_HELPER` | Start this helper directly, rather than the installed one through pkexec. For tests |
| `FOLLOW_ME_INPUT_FAKE` | Runs the helper in a test mode that needs no root and touches no device. It refuses to run as root in this mode |

The helper's own tests, and the backend's end-to-end test, set both of the last two.

## File formats
- **`recording.jsonl`:** a header line with the format version, then one event per line, with its time in microseconds. `follow-core/src/recording.rs` handles it, and a cut-off last line from a crash is tolerated. Change `FORMAT_VERSION` if the format changes. `Header` accepts unknown fields, so new optional data can go there without locking older builds out.
- **`preset.toml`:** the `Preset` struct in `follow-core/src/preset.rs`. Unknown settings are errors, so typos get caught. When renaming a setting, keep reading the old name, as with `abort_on_user_input`.
- **`config.toml`:** the `Config` struct in the same file, for program-wide settings. It also refuses unknown keys, so new settings go in new files, which older builds never read: `view.toml` (`screens.rs`) and `hub.toml` (`hub.rs`).
- **Templates:** see `follow-core/src/templates/schema.md`, which `follow-me templates schema` prints.
- **Helper protocol** (`follow-input/src/lib.rs`): fixed-size 16-byte frames, the first byte the version. Anything unexpected closes the connection. Change `VERSION` if the frames change, and reinstall the helper.

## Testing under Wine
Automated tests cover the logic, using `LogInjector` and `VirtualClock` in place of real input and time. [Wine](https://www.winehq.org) runs the Windows build, including its hooks and injection, and has reproduced real Windows overlay bugs. Xvfb gives it a display with no screen, and `xdotool` acts as someone at the keyboard.

`tools/test-canvas` shows what replay really does. It draws while the left button is held, clears on a right-click, and logs to `C:\canvas.log`: `down X Y`, `draw X Y`, `up X Y`, `clear`, `key down N` and `key up N` (virtual-key codes), `xbutton down N` (1 is Back, 2 Forward) and `middle down`. So shapes and keys can be checked with numbers.
```sh
sudo apt install wine xvfb xdotool          # or your distro's equivalent
x86_64-w64-mingw32-gcc -O1 -mwindows -o canvas.exe tools/test-canvas/canvas.c
Xvfb :64 -screen 0 1920x1080x24 &
export DISPLAY=:64 WINEPREFIX="$HOME/.local/share/fm-wine" FOLLOW_ME_HOME='C:\fm'
mkdir -p "$WINEPREFIX/drive_c/fm" && cp -R demo/presets demo/templates "$WINEPREFIX/drive_c/fm/"
wine canvas.exe &
wine target/x86_64-pc-windows-gnu/release/follow-me-gui.exe &
```
A window manager on the Xvfb display (for example `mutter --x11`) makes focus and window states behave as on a desktop.

Things that catch people out:
- **Hooks only see Wine's windows.** Global hotkeys and hub combinations only fire when a Wine window has focus, and the editing hook only sees the mouse over Wine windows. Click by window, and check that the right one is active before each simulated click.
- **Wine reports injected mouse motion as real input,** so a preset on the default `on_user_input = "abort"` stops at its first movement. Set `on_user_input = "ignore"` when testing playback under Wine. Real Windows marks injected motion with a null device handle, and the capture code filters on that.
- **`xdotool key F13` can lose the key-up on Xvfb.** Use `xdotool keydown F13` and `keyup F13` separately, or F14 and above.
- **Screenshots can mislead about the overlay.** `import -window root` and a plain VNC client have both shown it see-through while a person watching saw black. Read the overlay's window state as well (`xprop -id <window> _NET_WM_STATE`): it should be `SKIP_PAGER, SKIP_TASKBAR`. An empty state or `DEMANDS_ATTENTION` has meant a black overlay. For anything visual, have someone look.
- **Wine 9 never clears its count of paints asked for with `RDW_INTERNALPAINT`,** which winit uses for every frame, so winit's wait returns at once and an idle window uses most of a core. `follow-gui/src/wine.rs` waits for new input instead, only under Wine. Measure CPU with that in mind.
- **Fast relative moves get accelerated,** at 6 counts or more per event, as they can be on Windows.
- **`xdotool windowclose` can leave the process running** with its hooks active. End it by process ID, and don't use `pkill -f` with a pattern that's also in your own command line.
- **Wine can't lock the screen,** so Windows' lock detection has only run there in its unlocked state.

## Design decisions
These look odd at first, but each exists for a reason. Check the reason before changing them.

### Overlay
- **Windows uses a layered window, drawn in software** (`backend/windows.rs`, `gui/scene.rs`). A transparent OpenGL window shows solid black there.
- **Its pixels are fully clear except for the script.** Don't give them a faint alpha to catch clicks, as that has shown as solid black. Instead, a low-level mouse hook takes the mouse during Edit, except over the toolbar and follow-me's own On screen and Hide overlay buttons.
- **The window stops 1 pixel inside each desktop edge.** A window that exactly covers a screen gets treated as full screen, which also showed it on black.
- **A new window is opened each time Edit starts.** Under Wine, a long-lived overlay window can lose its window state after a drag and a later return to Edit, and then shows on black. The cause isn't known, so this is a workaround.
- **The toolbar is one window for the whole overlay session,** hidden in View. It's a normal window, not part of the overlay, and has no minimise button.
- **The overlay's window thread reports ready before it shows the window,** and the GUI waits with a timeout. Showing a window can send messages to the GUI's thread, so the other order can deadlock.
- **No lock is held while calling Windows hook functions,** because the hook callback takes the same lock.
- **On Linux, the overlay is a transparent egui window.** The main window needs `with_transparent` too, because the display mode is chosen when it opens.
- **`Scene` is the one description of what's drawn,** with egui and software renderers, so the editor and both overlays can't disagree.

### Input and playback
- **Raw Input supplies relative motion on Windows,** as games recentre the cursor, which makes hook coordinates useless for them. Motion from a null device handle is our own injected input.
- **Absolute positions never count as user activity,** because of that same recentring.
- **`SendInput` uses scancodes,** as many games ignore virtual keys. `wVk` is filled in as well, because Wine needs it to produce characters.
- **Keys are stored by physical position** (USB HID codes, named like `KeyW`), so recordings work across systems and keyboard layouts.
- **Linux's backend can't read the pointer position,** so absolute mode there starts by driving the pointer to the top-left corner.
- **Every exit path releases held input,** using a guard that also runs during a panic.
- **Auto reversal moves in small steps,** as larger ones get accelerated and overshoot.
- **A script must never type at a lock screen.** Scheduled runs and hub starts treat an unknown lock state as locked.
- **Playback sleeps, then spins for the last stretch** (`RealClock`). The spin is only as long as sleeps have been running late, plus a spare of 1 ms on Windows and 90 µs on Linux. Waits where nothing happens only doze.

### The Linux helper
- **Only the helper touches devices.** Once it's installed, follow-me always reads and plays through it (`route` in `backend/linux.rs`), even if a device or two can be read directly: reading only those missed the laptop's keyboard, mice and touchpads without a word. Run as root, follow-me uses the devices itself. follow-me starts it through pkexec, over a private socket pair, and it exits when that closes. It drops root after opening `/dev/uinput`, to the `follow-me-input` user with the `input` group.
- **The helper enforces its rules itself** (`Gate`), so they hold if follow-me hangs: it passes on only what the mode needs, and the panic key, a locked screen or an inactive session release everything and stop injection.

### The hub
- **Matching happens inside the Windows low-level hooks,** which must stay fast: Windows removes a hook that takes too long, and F12 with it. `Matcher` is a small table with fixed-size state and no I/O, and held keys are a fixed `KeySet`; a test fails if either allocates.
- **The trigger's press, repeats and release are swallowed.** When Alt or Win is held, an unassigned key (VK 0xE8) is sent so no menu or Start opens. F13 to F24 are mapped from virtual-key codes too.
- **Injected keys from other programs can fire the hub,** so mouse software can send F13 for a side button. follow-me's own injected input is tagged and ignored.
- **One process owns the hub,** through the named mutex `Local\follow-me-hub`. Background mode holds `Local\follow-me-background` and quits when `Local\follow-me-quit` is set.

### Scripts
- **Motion rounds the running total, not each step,** so lines and circles add up exactly, however often they repeat.
- **At equal times, motion goes before key and button events,** or a button released at the end of a line misses its last step.
- **A click's position is where the last event put the pointer** (`exact_position_at`), not an interpolated one.
- **Variation is an offset from the base value,** so it can't add up over many loops.
- **Time ranges are half-open,** except that one ending at the script's duration includes the events there, usually the last release.
- **Undo keeps only what each edit changed** (`history::Slice`): the events in between, and a shift in time for an unchanged tail. It's capped at 100 steps and 256 MB.
- **Files are saved by writing beside them and renaming over** (`templates::replace_file`), so a save that fails leaves the old file. Clippy refuses other ways of writing files.
- **A drag only rewrites what it bends** (`drag_path_on`), and works the rest out again on release.
- **Presets are saved as they're edited, but recordings only on Save,** with the last version kept as `.bak`. Converting to math keeps the recording, so clearing the steps goes back to it.
- **Converting to math makes each press an anchor,** with one straight line, or as few curves as follow the movement, between each pair. Keys pressed within 30 ms of each other without moving become one chord.
- **Shapes and Actions are ordinary templates,** copied in the first time templates are used, so one that's deleted stays deleted.
- **Trimming the start of a recording that homes first adds slow travel,** from the corner to where it now starts.
- **Pin to screen changes the mouse mode as part of the edit,** and Save writes the mode with the recording, so the two on disk always go together and one Undo takes back both. It places each count at the overlay's Scale in pixels, as the overlay draws it, so what's shown is what plays, assuming a count moves the pointer a pixel. Positions a Windows recording already had are dropped, as they're where it was recorded.
- **An image is thinned to lines one pixel wide,** down the middle of each stroke.

## Known issues
- Lock detection on Linux trusts logind's hint, so with lockers that don't set it, or follow-me started over SSH, recordings and runs carry on behind the lock screen.
- Runs check the lock every 20 ms, so can send about that much input to a lock screen, plus however late the desktop reports it. With no answer they let go of everything within 250 ms.
- The overlay's state loss under Wine is worked around, not understood (see [Overlay](#overlay)).
- A middle monitor in a stack of three is still fully covered by the overlay, so it could be treated as full screen.
- Trimming can turn the arrowhead nearest the cut by up to 2 px at its tip.
- Absolute scripts don't warn when the screen layout has changed since they were made.
- The GUI's log doesn't say which input paused or stopped a run. The command line prints the kind, and must never print which key, as the daemon's output goes to the system journal.

## Manual tests
These need a real machine, on both Linux and Windows unless they say otherwise. Use a key tester and a paint program (or `tools/test-canvas`) to check results.
1. **Tabs:** Ctrl+T then Ctrl+W, 500 times. The tab count is unchanged and Ctrl isn't stuck.
2. **Camera drift:** in a first-person game, record a 360° turn and loop it 20 times, then compare the direction you face. Repeat with Cancel drift on, and with small Vary values: facing should match.
3. **Turn calibration:** a `turn` of 360° ends facing the same way, also looped 20 times.
4. **Typing accuracy:** replay a paragraph with capitals and symbols 100 times, then diff it.
5. **Click accuracy:** click small targets for 50 loops in `absolute` mode.
6. **Drag and drop:** move a file between folders and back, 50 times.
7. **Scrolling:** scroll a long document down and back, ending in the same place.
8. **Panic while holding keys:** press F12 during a held Ctrl+Shift+click: nothing stays down. Repeat with `kill -9` to see what happens.
9. **Input modes:** nudge the mouse during playback: it stops within about 50 ms. With Pause and `continue`, press a key mid-run: it lets go, waits until idle, then carries on; repeat with `rest` and the pause hotkey. With Ignore, only F12 works. With auto reversal, turn the camera while paused: the aim returns only with it on.
10. **Long and endless runs:** a 1-hour recording lags under 50 ms in `runs.log`. An endless run passes the 2-hour limit and stops only when stopped.
11. **Cross-OS:** record the tab test on one system and replay it on the other.
12. **Schedule and lock:** with an every-minute schedule, lock the screen. The run is skipped, logged, and nothing reaches the lock screen.
13. **Lock while recording:** type, lock, type the password, unlock. The recording has stopped and holds none of the password. Repeat by switching user, with each desktop's locker. Lock during a run that types into a text box: at most a character or two reaches the lock screen. On Windows, lock with Win+L and check a UAC prompt too.
14. **Shapes:** draw each Shapes template in a paint program. Closed shapes end where they began, and stay the same when looped.
15. **GUI:** closing the window during a run releases held keys, and F12 works with the window minimised.
16. **Chain:** chain two presets, run it endless, and stop it with F12. Edit a part and check the chain uses the change.
17. **Preset list and settings:** New, rename, right-click everything, select several to merge and chain. Rebind every hotkey, set both countdowns, try a key that's already used, and restart to check they're kept.
18. **Editor:** drag a path, move a press, add and delete one, Undo and Redo. Preview sends nothing. Save and play into a paint program.
19. **Pen and eraser:** draw on a blank page, play it, and check it's the size drawn. Erase part of it, and check the gap. Erase the start and middle of a recorded drag.
20. **Box select and cut:** box part of a drawing that crosses itself three times: the bar shows three stretches. Press Del and play it. With *stays put*, what follows lands where it did; with *follows*, it carries on from the gap. Repeat on the overlay.
21. **The bar:** at the smallest window with 14 different keys, scroll to and drag every row. Trim each end of a relative, an absolute and (on Linux) a homed recording, play each, then undo. Cut three stretches with Close up on and off, split twice and click between, and insert a 2 s wait: nothing stays held.
22. **Speed:** select part of a recording, type 2x and play it, then 1x: Save stays off. Slow a drawing to 0.2x with Fill in movement on and off and compare the lines.
23. **Move and resize:** drag, resize by corner and side, turn with Shift, flip and nudge part of a drawing. Play each: what follows lands where it did. Undo each step.
24. **Erase path:** click a stroke with D, drag D over another, and Alt-click with the Eraser. Nothing stays held, and the strokes are gone.
25. **Remove jitter and convert to math:** record something shaky at each strength, and clicks land where they did. Convert a few clicks with lines and curves: clicks land where they were, and a burst of fast taps takes as long as it did.
26. **Templates:** drop a template that types and presses Enter into `templates/my_game`. The preview shows the text and the warning. Add, undo, redo. Save two steps as a template in a new folder and use it. In the manager, rename, move, remove, restore, import and export, with undo; F2 and Del there never touch a preset.
27. **Overlay:** press F8 over a webpage, a paint program and a borderless game. Lines float over them, and in View clicks reach what's underneath. In Edit, draw, erase and drag, then Save: toolbar buttons work straight after a drag. Leave Edit, click underneath in View, enter Edit again: still see-through. If the screen goes black, F8 twice turns it off.
28. **Overlay true size:** a 200 px math line measures 200 px on screen, also at a Windows display scale above 100%.
29. **Multiple monitors and resolution:** the Editor's borders match the real layout, including at a scale above 100%. Play a screen-position script on each monitor, including one left of or above the main one, and with mixed scales. Play an absolute script after changing resolution.
30. **PNG:** export a transparent PNG with thin lines from a photo editor. Import it from the cursor, then over a screenshot with screen position: it lands on what was drawn.
31. **Unplug and replug:** disconnect a device while recording. Capture carries on, and F12 works from another keyboard.
32. **Linux input helper** (each desktop): build and run `sudo tools/linux/install-input-helper.sh`, then start `follow-me-gui`. The prompt says follow-me wants keyboard and mouse input. Cancel it, check the message, press Retry and approve. Record the laptop's keyboard, a USB mouse and the touchpad's buttons, also with a device you can read without the helper plugged in (a gamepad, say): all are recorded, and the helper runs from the moment recording starts. Play, F12 mid-run (nothing stays held), lock mid-run (it stops), switch user (nothing is read). `ps -o user,args -C follow-me-input` shows it running as `follow-me-input`, not root. Closing follow-me ends the helper. `follow-me doctor` is all ok, and says capture is through the helper; with `sudo` it warns. Touch the touchpad mid-run and note whether the run pauses, as the README says it doesn't. `sudo tools/linux/uninstall-input-helper.sh` leaves none of its files.
33. **Linux daemon with the helper:** `follow-me daemon --install`, then log out and in. Note whether the prompt appears for a systemd user service, and what happens if it doesn't.
34. **Hub on Windows:** map Ctrl+Alt+1, and F13 through an extra mouse button's software, with Notepad focused. Pressing each plays its preset, and no 1 appears. No menu opens after Alt, and Start doesn't open after Win+F13. A second press stops the run.
35. **Hub and the lock:** lock with Win+L, press the combination, unlock: nothing ran, and the log says so.
36. **Hub in the background:** close the window with Keep running on, and check combinations still work. Tick Start the hub when I log in, log out and in: it works, with no console window. Open the window: it shows Running in the background, and Stop background hands the hub over.
37. **Login task without administrator rights** (the task's XML and the window not waiting are tested; Windows' answer isn't): run follow-me-gui normally and tick Start the hub when I log in. Either no prompt, or a UAC prompt. Refused: an error shows and the box stays unticked. Approved: the box ticks, and it starts at your next login. Untick it the same way.
38. **Hub window:** on Windows, KDE Wayland and under Wine, Ctrl+H opens the Hub as its own window. Drag it past the main window's edge and to another monitor. Minimise the main window and use the Hub, including listening for a combination. Ctrl+H or the close button in the Hub closes it; closing the main window closes both.
39. **Moving all of a path:** convert the triangle to a drawing, open the overlay in Edit, Box round all of it and drag it to the centre: it follows the pointer, also at a display scale above 100% and on a monitor left of the main one. In the Editor, the same drag moves the path and the monitor stays still. Then press **Pin to screen**, Save, move the pointer to follow-me's window and press F10 over a paint program: it draws exactly over the overlay's lines, not from the pointer. On Windows, repeat at a display scale of 125% and on a monitor left of the main one, and with the overlay's Scale at 2x. On Linux (homed), each loop first goes to the top-left corner and travels to the start, then draws over the lines; check with two monitors too. Undo, Save and play: it plays from the pointer again, with Mouse back on Relative.
40. **Hub in a game:** in a game that reads raw input, check a swallowed trigger doesn't reach the game.
