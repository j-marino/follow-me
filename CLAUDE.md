# follow-me: onboarding
follow-me records keyboard and mouse input, or builds it from math steps, templates and images, and replays it on Windows and Linux. It's in Rust, with an egui GUI (`follow-me-gui`) and a CLI (`follow-me`). [README.md](README.md) covers use, [DEVELOPMENT.md](DEVELOPMENT.md) building, testing and design decisions, and [ROADMAP.md](ROADMAP.md) what isn't built.

## Crates
- `follow-core`: player, file formats, math steps, templates, editing and time operations, hub rules, scheduler. No OS code.
- `follow-backend`: capture and injection per OS (`linux.rs` and `linux_helper.rs`, `windows.rs`), lock state, autostart, Windows overlay.
- `follow-app`: `Controller`, shared by both programs: hotkeys, runs, recording sessions, schedules, the hub.
- `follow-cli`: the `follow-me` program.
- `follow-gui`: the `follow-me-gui` program.
- `follow-input`: the Linux input helper `follow-me-input`, and its protocol and rules.

## How it fits together
- `Controller` (follow-app) reads physical events from the backend's capture channel and runs one recording or run at a time. The GUI runs it on its own thread (`follow-gui/src/worker.rs`), so F12 works while the window is busy.
- Every script (recording, math steps, chain) becomes a `Recording` before it plays, so the player handles one thing. Times are scheduled from the run's start, so errors don't add up.
- On Windows, capture is low-level hooks plus Raw Input. On Linux, the helper reads and writes devices and follow-me talks to it over a socket pair.
- Settings and data live in the config folder: `config.toml`, `view.toml`, `hub.toml`, `presets/`, `templates/` and `runs.log`.

## Commands
`rust-toolchain.toml` pins 1.88, the minimum supported Rust. Install it and stable with rustup, and for Windows builds add `x86_64-pc-windows-gnu` to both and install mingw-w64.
```sh
cargo build --release                                   # Linux or Windows, native
cargo build --release --target x86_64-pc-windows-gnu    # Windows, from Linux

cargo test --workspace
cargo +stable test --workspace
cargo clippy --workspace --all-targets
cargo +stable clippy --workspace --all-targets
cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu
cargo +stable clippy --workspace --all-targets --target x86_64-pc-windows-gnu
cargo fmt --all --check

FOLLOW_ME_HOME=/tmp/fm-test cargo run -p follow-gui             # GUI, with a throwaway config folder
FOLLOW_ME_HOME=/tmp/fm-test cargo run -p follow-cli -- list     # CLI
cargo run -p follow-cli -- play <preset> --dry-run              # sends nothing
```
On Linux, real input needs the helper installed: `sudo tools/linux/install-input-helper.sh` after a release build. Under Wine: `wine target/x86_64-pc-windows-gnu/release/follow-me-gui.exe` (see DEVELOPMENT.md, Testing under Wine). `demo/` has sample presets and templates to copy into a `FOLLOW_ME_HOME`.

## Conventions
- **Comments explain why,** not what. User-facing text is plain, short and British-leaning, with no marketing words.
- **Write files atomically,** by writing beside them and renaming over: `follow_core::templates::replace_file`. A failed save must leave the old file. Clippy refuses `fs::write` and `File::create` (`clippy.toml`); allow one only where nothing can be lost, with the reason beside it.
- **The panic key must always work:** minimised, busy, mid-hub-start, during a recording. Every exit path releases held input.
- **Hooks must stay fast.** Windows removes a slow low-level hook, and the panic key goes with it. No I/O or allocation in hook paths: `follow-core/tests/hook_paths_dont_allocate.rs` checks `Matcher` and `KeySet`, so keep hook state in them.
- **New config goes in new files.** `config.toml` and `preset.toml` refuse unknown keys, so new keys there would make older builds refuse the file. See `view.toml` and `hub.toml`. A recording's header accepts unknown fields.
- **Nothing types at a lock screen.** An unknown lock state counts as locked for anything that starts without a keypress in follow-me.
- **No new dependencies without need.** Check any that are added build on 1.88.
- **Pure logic goes in `follow-core`,** with unit tests. Use `LogInjector` and `VirtualClock` rather than real input and time.

## Where to look
| Change | Start in |
|---|---|
| Playback, timing, chains | `follow-core/src/player.rs`, `preset.rs` |
| Recording format | `follow-core/src/recording.rs`, `event.rs` |
| Math steps | `follow-core/src/math.rs`; convert to math in `mathify.rs` |
| Templates | `follow-core/src/templates/`, CLI in `follow-cli/src/templates.rs`, GUI in `follow-gui/src/templates_view.rs`, `manager.rs` |
| Editor edits | `follow-core/src/amend.rs`, `selection.rs`, `transform.rs`, `timeops.rs`, `history.rs`; GUI in `follow-gui/src/amend_view.rs`, `bar.rs`, `arrows.rs` |
| Drawing, overlay | `follow-gui/src/scene.rs`; Windows overlay window in `follow-backend/src/windows.rs` |
| Hotkeys, stopping on input | `follow-core/src/hotkey.rs`, `follow-app/src/controller.rs`, `runner.rs` |
| Hub | `follow-core/src/hub.rs` (rules, `Matcher`), `follow-app/src/controller.rs`, `follow-backend/src/windows.rs` (hooks), `follow-gui/src/hub_view.rs` |
| Schedules, daemon, background mode | `follow-core/src/scheduler.rs`, `follow-app`, `follow-cli/src/main.rs`, `follow-gui/src/main.rs` |
| Linux input | `follow-backend/src/linux_helper.rs`, `follow-input/`, `tools/linux/` |
| Key names | `follow-core/src/keys.rs` |
| GUI windows and tabs | `follow-gui/src/app.rs`, `steps.rs`, `worker.rs` |
| CLI commands | `follow-cli/src/main.rs` |

## Before finishing a change
- Tests and Clippy pass on 1.88 and stable, natively and for `x86_64-pc-windows-gnu`, and `cargo fmt --all --check` is clean.
- New logic in `follow-core` has unit tests. Anything touching real input has a manual test in DEVELOPMENT.md.
- The README says what changed for users, in plain words, and ROADMAP.md loses anything now built.
- Files that older builds read still load in them.

## Gotchas
- **Run Clippy on 1.88 as well as stable.** Lints differ by version, and a distro's `cargo` may ignore `rust-toolchain.toml`: check `cargo --version`.
- **Use a separate `CARGO_TARGET_DIR` for experiments,** so you don't overwrite a build in `target/` that someone is testing with.
- **Wine limits:** hooks only see Wine's windows, so hotkeys and hub combinations only fire with a Wine window focused. Wine reports injected motion as real input, so set `on_user_input = "ignore"` to test playback. Wine can't lock the screen. `xdotool key F13` can lose its key-up on Xvfb: use `keydown` and `keyup`, or F14 and above.
- **The helper's protocol is fixed-size 16-byte frames,** with a version in the first byte (`follow-input/src/lib.rs`). Change both sides and `VERSION` together, and reinstall the helper to test.
- **The helper's rules hold without follow-me:** the panic key, lock and session checks live in `Gate`, in the helper. Don't move them to follow-me's side.
- **Linux can't read the pointer position,** so absolute scripts there home to the top-left corner first.
- **Windows hooks and Raw Input:** relative motion comes from Raw Input, and a null device handle means follow-me's own injected motion. Injected input is tagged so the hub and recording ignore it.
- **Overlay:** keep clear pixels at zero alpha, and read DEVELOPMENT.md's overlay decisions before changing it. Several odd choices avoid a black screen.
- **Time ranges are half-open,** except a range ending at the script's duration, which includes the events there.
