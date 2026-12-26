# Roadmap
What isn't built yet. Each section can ship alone unless it says what it needs. Sizes are estimates: S, M or L.

Shared rules for all of it:
- **Older builds keep working.** No new keys in `preset.toml` or `config.toml`, which refuse unknown ones. New settings go in new files. Data that changes what plays may raise the recording's format version, so older builds refuse it rather than play it wrong.
- **Nothing loses work.** Anything that replaces a preset's script goes through `App::ask_first`. Anything else is one undoable edit per gesture.
- **One selection:** time ranges in microseconds, the same on the canvas and the bar. Edits are pure `follow-core` functions returning `Edit { recording, map }`, and arrowheads are remapped by waypoints.

## Cross-process run lock (S)
The GUI, `follow-me daemon`, background mode and `follow-me play` can each play at the same time. Add a second lock, held for each run: a named mutex `Local\follow-me-run` on Windows and a `flock` on Linux. A run that can't get it is refused with "another follow-me is playing". The lock file holds the PID, which `play --toggle` and `follow-me stop` below can use.

## Linux hub
The Hub window edits `hub.toml` on Linux, but the desktop catches the keys. On Wayland only the compositor can swallow keys, so the desktop should own the combinations, with follow-me making them easy to set up.

**L1, now (S; needs the run lock):**
- `play --countdown N` overrides the preset's countdown for one run.
- `play` sends nothing while Ctrl, Shift, Alt or Win is physically held, for up to 5 s, reading key state from the helper (`EVIOCGKEY`). This stops the script's first keys combining with held modifiers.
- `play --toggle` stops a running run of that preset instead of starting one. `follow-me stop` stops any run (SIGINT to the PID in the run lock).
- `follow-me hub kde` writes one `follow-me-<preset>.desktop` launcher per mapping in `~/.local/share/applications`, with `follow-me play <preset> --countdown 0 --toggle`, and prints the steps to bind them in System Settings → Shortcuts. Use the full path to `follow-me`, as shortcuts may not get the shell's `PATH`. Side buttons are mapped to a key such as F13 in System Settings → Mouse first.

**L2, with the helper (M):**
- Each new follow-me asks for a password, so a shortcut that starts `follow-me play` prompts on every press. Fix: a D-Bus service `org.followme.Hub` on the session bus (`Play(s)`, `Toggle(s)`, `Stop()`), served by the approved daemon with zbus (already a dependency). `follow-me play` tries it first, and runs itself, with a prompt, only if there's no daemon.
- The cost: any program running as that user can then ask the daemon to play a preset with no prompt. Alternative: the daemon registers combinations through the GlobalShortcuts portal, so the desktop calls it directly (ashpd is already in `Cargo.lock` through rfd), at the cost of no window logic.
- A KWin script template in `tools/kwin/follow-me-hub/`, filled in by `follow-me hub kwin`, for combinations that depend on the active window. KWin scripts can't start programs, so it calls D-Bus with `callDBus`. Install with `kpackagetool6 --type=KWin/Script -i`.

**Checks:** on KDE Plasma (Wayland), a shortcut with `--countdown 0 --toggle` starts on release with no Ctrl carried into the script, and a second press stops it with nothing held. A shortcut during a GUI run is refused. With L2, one approval at login covers 20 presses, and with the daemon stopped `play` asks. KDE menu names and the KWin API differ between Plasma versions, so check them on a real machine before documenting.

**Open:** whether `hub kde` should also write `kglobalshortcutsrc`, or only the launchers.

## Math sections in recordings (L)
Select part of a recording and convert it to math steps, edit those steps, and go back.

- **Behaviour:** Selection → Convert to math → Straight lines or Curves makes one section per range, tinted on the path and bar. Every click, key and scroll is an anchor, so each lands where it did, at the same time. **Edit steps** opens the step editor for the section; a new length ripples through the timeline. **Restore original** brings back the recorded events, with any later move, resize or retime applied. **Keep shape as recorded** drops the math. Moving, resizing and retiming a whole section keep it math; anything steps can't express (bending, erasing part) turns it into recorded motion with a note, and undo brings the math back. A steps preset converted to a drawing becomes one section, and **Back to math steps** restores it while it's the whole script.
- **Data model:** sections live in the header line of the recording, which stays the events that play. `Header` ignores unknown fields, so `FORMAT_VERSION` stays 1 and older builds play the file, dropping sections when they rewrite it. Losing a section loses editability, never behaviour.
  ```
  {"format":1,"os":"linux","homed":false,"sections":{"format":1,"items":[
    {"from":1200000,"len":800000,"owns":"motion","units_per_degree":null,"steps":[…],"original":[…],"transform":[…]}],
    "placement":{…}}}
  ```
  A new `Document { recording, sections }` reads the header a second time, leniently. `owns: motion` means the steps make the motion in `(from, from+len]`, and presses stay recorded; `owns: all` (from steps or a template) means they make every event. `placement` records a homed script's offset and travel. On load and after each edit, each section is compiled and compared with its events, and one that doesn't match becomes recorded motion. `original` is compact event arrays, about 40% more file at most.
- **Phases:** `Document` and load and save (export, import, duplicate and CLI trim carry it); convert a selection; edit, restore and keep shape; transforms keeping sections math. Files: core `mathify`, `math`, `duration` (microsecond durations), a new `document`; GUI `steps`, `amend_view`.
- **Then, saving a selection as a template (S):** a **Save as template…** action in the Editor, using a pure `selection_to_steps` on the unsaved document. It keeps each range's full length, presses what's held at the start and releases what's held at the end, and joins ranges in time order. `Recording::trim` then `to_math` isn't enough, as it gets lengths wrong.
- **Open:** keep originals for Restore always (default), or offer **Forget original** per section.

## Editor and timeline extras (S each)
- A homed script's whole move as a travel from the corner; a red flag for parts off the monitor; **Slow down to fit** after a resize.
- New lines **In place of the selection**; the Windows overlay passing Alt to the Eraser.
- Dropping a template TOML or folder on the window to import it (today every drop opens From image).
- Proposed, not asked for: smooth or straighten a selection, duplicate it, change the button that draws it, **Pin to screen** (turn a relative script into an absolute one where the overlay shows it), move or duplicate a clip on the bar, and loop the preview over a selection (sending no input).
- **Open:** what Fit shows (script and monitor, today, or script only).

## Mixed mouse modes (L)
Let parts of one script play as screen positions and the rest as raw movement, for example clicking an inventory slot, then turning a game camera.

- **Today:** mode is per preset. Windows records both streams (hook positions and Raw Input) and plays one. Chains already play parts of different modes in one run with `mouse_resolved`.
- **Behaviour:** the mode at any moment is the kind of the last motion event. In the Editor, any selection gets a **Mouse: Screen / Relative** choice (key M), as one undoable edit that doesn't change time. The new motion comes from the other recorded stream where it still exists, otherwise it's worked out from the path. Screen parts are drawn teal, relative → screen jumps dashed, and the bar labels Screen spans. Playback shows **Mouse: Mixed**, and choosing a single mode offers **Make all relative** or **Make all screen positions**. In math, `move_to` becomes allowed in relative presets, and a new `screen { steps }` block places its steps as positions.
- **Joins:** screen → relative starts where the screen part left the pointer. Relative → screen is one jump (flagged if a button is held). After any screen position, cuts, trims and erases join with one jump to the exact position, which fixes two bugs that mixing would expose: a cut or a start trim over a screen position followed by relative moves loses those moves.
- **Data model:** each event's motion kind is its mode. Mixed recordings write `{"format":2,…,"mixed":true}`, so older builds refuse them rather than click in the wrong place. Unmixed recordings stay format 1. The first mix drops the unused stream, so the file is exactly what plays. `preset.mouse_mode` is ignored for motion while mixed. `amend.rs` replaces `absolute: bool` with `PathKind { Relative, Absolute, Mixed { lead_start } }`, plus `set_mode(&Recording, &Selection, MotionKind, lead_start) -> Result<Edit>`.
- **Other features:** Cancel drift does nothing once a script has a screen position; Remove mouse movement and Vary touch relative parts only; auto reversal jumps back in screen parts.
- **Phases:** 1, core model and the join fix (M); 2, Editor (L); 3, math and templates (M; per-section convert needs math sections); 4, optional mode-switch hotkey while recording (S); 5, Linux (M; needs absolute positioning, below).
- **Open:** source of switched motion (recorded stream first, default); a relative → screen join with a button held (jump, default, or a short travel); a relative part before the first screen position (starts from the pointer, default, or pinned); marking modes while recording (Editor only, default, or a hotkey).

## Trackpads
Playback doesn't depend on the device. The gaps are in recording and in noticing a touch during a run.

1. **Test on Windows (no code):** on a laptop with no mouse, record trackpad movement, a tap and a two-finger scroll in relative and absolute mode, and move a finger during a run. Try a precision touchpad and an older one. Relative motion comes from Raw Input, where follow-me drops null device handles as its own input; if some touchpads report those too, relative recordings have no movement and touches don't stop runs.
2. **Windows fix, if needed (S):** work out relative movement from the hook's positions when Raw Input has none, using `LLMHF_INJECTED` to skip injected input. Don't count a mouse's movement twice, and check games with a captured cursor don't get false pauses.
3. **Linux touch detection (S):** the helper reads finger positions so a touch can pause or stop a run, with a threshold for resting fingers. Positions must not reach recordings.
4. **Linux full recording (M):** read touchpads through libinput in the helper, which interprets movement, taps and scrolling. A new system dependency, kept out of `follow-core` and the Windows build. Covers step 3.

Done when a trackpad-only script replays the same path and clicks on both systems, touches stop runs, a machine with both records each movement once, and the README's trackpad limits and `doctor`'s warning are updated.

## Linux input: what's left
- **Prove on real desktops:** the helper has only run in its test mode. On GNOME, KDE and Sway or Hyprland, check pkexec passes the socket, hotplug works after dropping root, the prompt appears from a systemd user service at login, the failure is clear with no polkit agent, SELinux on Fedora allows it, and marking follow-me non-dumpable breaks nothing. Then clean installs on Ubuntu, Fedora and Arch.
- **Absolute positions:** try an absolute uinput device in the helper, which mixed modes also need. Multiple monitors may map differently on each desktop.
- **Monitor layout on Wayland:** `wl_output` and `xdg-output`, for the Editor's borders.
- **Overlay on top:** layer-shell where offered. GNOME doesn't, so it needs another answer.
- **X11, optional:** XInput2 and XTEST need no privileges and give true positions, so X11 could skip the helper.

## Known bugs
- `follow-me import` prints raw terminal escapes from the file in its error.
- Ctrl-C at `follow-me rm`'s prompt does nothing.
- `follow-me list | head` can panic on the closed pipe.
- `preset::write_private` follows symlinks.
- The Chain tab says "on the Settings tab", and means Playback.
- Undoing a move in Manage templates leaves the new, empty folders behind.
- Save steps as template keeps an old error on screen after the fields change.
- After an edit that makes the script longer, the bar isn't fitted again, so its end can be off screen.
- Preset names differ by case alone on Linux ("a" and "A"), which can't both exist on Windows.

## Checks that need real hardware
- Win+L during a run and during a recording on Windows, with a UAC prompt too.
- Each Linux desktop's locker, including ones that don't set logind's hint.
- Several monitors, including ones left of or above the main one, and mixed display scales.
- Display scaling above 100%, for the overlay's true size and absolute clicks.
- The overlay on real Windows, and on Linux generally.
- A game reading raw input while the hub swallows its trigger; the Alt and Win menu masking; Start after Win+key.
- Autostart at login: the hub's scheduled task on Windows, and the daemon with the helper on Linux.
- Pointer acceleration: speed changes and joins with Enhance pointer precision on and off, and libinput.

## Open questions
- The Releases URL, and whether the release includes both programs.
- Code signing. The README's antivirus note depends on it.
- Whether scripts open fitted to the monitor (today) or to just the script.
