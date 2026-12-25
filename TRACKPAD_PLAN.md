# Trackpad plan
How follow-me should support devices with only a trackpad, such as laptops without a mouse plugged in. None of this has been tested on a real trackpad yet: the current state below comes from reading the code.

## Current state
Playback doesn't read the physical device, so it should work on any device. The gaps are in recording, and in noticing when someone touches the trackpad during a run.

| | Linux | Windows |
|---|---|---|
| Playing a script | Should work, through a virtual mouse | Should work, through `SendInput` |
| Hotkeys and panic stop on the laptop keyboard | Should work | Should work, but may need Fn |
| Recording trackpad movement | No | Likely in absolute mode, uncertain in relative mode |
| Recording physical button presses | Yes | Likely |
| Recording taps and two-finger scrolling | No | Likely |
| Pausing or stopping on a press | Yes | Likely, and taps and scrolling too |
| Pausing or stopping on finger movement | No | Uncertain |

### Linux
`is_input_device` in `crates/follow-backend/src/linux.rs` accepts any device with `BTN_LEFT`, so touchpads with a button are already opened, and their presses are recorded and count as user activity. Their finger positions are ignored, as the device loop only reads keys and relative axes.

The desktop, usually through `libinput`, is what turns those positions into pointer movement, taps and scrolling, so follow-me sees none of these. `follow-me doctor` already warns about the movement when it finds a touchpad.

### Windows
Touchpad input reaches the low-level mouse hook like a mouse's would, so absolute mode, clicks, taps and scrolling should work.

Anything that depends on relative motion is the doubt, because that comes only from Raw Input. `window_proc` in `crates/follow-backend/src/windows.rs` discards events with a null device handle, as that's how it filters out our own injected motion. Some precision touchpads may report a null handle too. This is unconfirmed. If they do:

- **Relative recordings** made on them will have no mouse movement.
- **Finger movement won't pause or stop a run.** `is_activity` in `crates/follow-core/src/hotkey.rs` deliberately ignores absolute positions, because a game recentring its cursor also changes them, so only relative motion counts.

## Workarounds available now
These need no trackpad capture:

- Use math steps and the Shapes and Actions templates.
- Import a path from a PNG.
- Draw with the Pen tool in the Editor or on-screen overlay.
- Record with a USB mouse or on another machine, then export and import the preset.
- On Linux, use a pointing stick if the laptop has one, as these usually appear as a separate mouse. Check this with `follow-me doctor`.

## Plan
### 1. Test on Windows (no code)
On a Windows laptop with no mouse plugged in:

1. Record a trackpad movement, a tap and a two-finger scroll in **relative** mode, then check the result in the Editor.
2. Do the same in **absolute** mode.
3. Start a run and move a finger on the trackpad without pressing, to check that it pauses or stops. The default `abort` setting is fine for this.
4. Try this on both a precision touchpad and an older one, if possible.

This decides whether step 2 is needed.

### 2. Windows relative mode fix (small, only if step 1 shows it's needed)
Work out relative movement from the mouse hook's positions when Raw Input has none, since the hook can already tell real input from injected input using `LLMHF_INJECTED`.

This should fix both recording and finger-movement detection, since both use relative motion.

- **Don't count motion twice** on a machine with both a mouse and a touchpad. The hook also sees the mouse's movement.
- **Captured cursors:** absolute positions are ignored as activity today because a game recentring its cursor changes them. Check that this fix doesn't bring back false pauses in a game, and that the deltas are usable there. Document the limit if it can't be solved.

### 3. Linux touch detection (small)
Read the finger-position and touch events that the device loop currently ignores, so that moving a finger can pause or stop a run, even with no button pressed.

- **Activity without recording:** positions must not end up in recordings as movement, so this needs a way to report activity on its own.
- **Resting fingers:** use a threshold like the one for mouse motion, so a palm or a resting finger doesn't stop a run.

Movement, taps and scrolling still aren't recorded after this.

### 4. Linux full recording (medium)
Read touchpads through `libinput`, rather than approximating its behaviour from raw positions. This should interpret movement, tapping and two-finger scrolling much as the desktop does.

- **New system dependency:** it needs `libinput` when building and running. Put it behind the Linux backend, so `follow-core` and the Windows build don't change.
- **Settings can differ:** its configuration belongs to the desktop and can't be read in a common way, so pointer speed and tap settings may not match. Start with sensible defaults, and make them settings if needed.
- **Permissions:** it needs the same `input` group access as the existing capture, so `doctor`'s explanation still applies.

Step 4 would also cover what step 3 does, so skip step 3 if full recording is wanted straight away. If it isn't, step 3 is still useful alone.

## Finished when
- A script recorded with only a trackpad replays the same path and clicks, on both Windows and Linux.
- Touching the trackpad during a run pauses or stops it on both, and replaying a script doesn't trigger this itself.
- A machine with both a mouse and a trackpad records each movement once.
- The trackpad limits in the [README](README.md) are updated or removed, and `doctor` no longer warns about what now works.
- The [test plan](DEVELOPMENT.md#test-plan) has a trackpad item, and its verification status is recorded.
