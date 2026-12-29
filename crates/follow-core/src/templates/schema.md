# follow-me templates, format 1
A template is math steps in a TOML file. The shortest reliable route, from writing one to checking what it would play:

```sh
follow-me templates schema
follow-me templates validate draft.toml
follow-me templates add example_game/do_action_x draft.toml     # or - for stdin
follow-me templates use example_game/do_action_x do-action-x
follow-me play do-action-x --dry-run                            # sends nothing
```

`validate` exits with 0 when the file is fine. Otherwise it exits with 1 and gives each problem's line, step and fix. `use` makes a new preset and never changes an existing one. Nothing plays until someone plays that preset.

Copying the file to `<config>/templates/example_game/do_action_x.toml` is equivalent to `add`. `<config>` is `$FOLLOW_ME_HOME` if that's set, or else `~/.config/follow-me` on Linux and `%APPDATA%\follow-me` on Windows.

## A complete example
`follow-me templates schema --example` prints just this, so it can be the start of a draft.

```toml
{{example}}
```

## The file
These go above the first `[[steps]]`, and there are no other settings. The file's path is the template's name, so it has no `name`.

| Setting | Value |
|---|---|
| `format` | `1`. Required |
| `description` | Optional. One line, up to 500 characters |
| `units_per_degree` | Optional. Mouse counts in one degree, for turn steps. It differs between games and mouse settings, so measure it |
| `steps` | At least one, each starting with `[[steps]]` |

## Steps
Steps run in order. Each is a table with an `action` and these settings, and no others.

| `action` | Required | Optional, with default |
|---|---|---|
| `wait` | `duration` | |
| `hold` | `duration`, and at least one key or button | `keys = []`, `buttons = []` |
| `tap` | at least one key or button | `keys = []`, `buttons = []`, `hold = "50ms"` |
| `line` | `dx`, `dy`, `duration` | |
| `circle` | `radius`, `duration` | `turns = 1`, `start_degrees = 0` (right-hand side), `clockwise = true` |
| `curve` | `dx`, `dy`, `c1x`, `c1y`, `c2x`, `c2y`, `duration`, all points relative to the curve's start | |
| `move_to` | `x`, `y`, in whole screen pixels. Needed before any other movement in the template, if used at all | |
| `turn` | `duration`, and a calibration when used | `yaw = 0` (right), `pitch = 0` (down) |
| `scroll` | | `dx = 0` (right), `dy = 0` (up), in whole notches |
| `together` | `steps` | starts them all at once, and lasts as long as the longest |
| `repeat` | `steps`, and a `count` of 1 or more | runs them in order, `count` times |

- **Units:** movement is in mouse counts, with x to the right and y downwards. Durations are quoted whole numbers with units `ms`, `s`, `m` or `h` (`"250ms"`, `"1h30m"`), never `"1.5s"` or a bare number. Movement can't take zero time.
- **Holding while moving** is a `together` of a `hold` and the movement. For several movements in a row, put them in a `repeat` with `count = 1` inside the `together`, as everything directly inside a `together` starts at once.
- **Every press is let go** by itself, at the end of its `hold` or `tap`.
- **Starting place:** without a `move_to`, a template starts wherever the pointer is. With one it's at screen positions, which aren't scaled to other screens and can't be played on Linux yet.
- **Steps inside steps** are inline tables, as in the example. Dotted names such as `a.b = 1` aren't allowed, except in headers such as `[[steps.steps]]`.
- **In errors,** step 3.1 is the first step inside step 3.

## Limits
| Limit | Value |
|---|---|
| The file | 1 MiB of UTF-8 |
| Written steps | 10,000, up to 16 levels deep |
| Steps after repeats | 200,000 |
| Motion samples, one for each 8 ms moving | 2,000,000 |
| Events | 500,000 |
| Total duration | 24 hours |
| A duration's text | 32 characters |
| Keys and buttons in a step | 16, none twice |
| Movement in a step, after calibration | 1,000,000 counts either way, so a `radius` up to 500,000 |
| `move_to` | 100,000 pixels either way |
| `scroll` | 1,000 notches either way |
| An id, such as `example_game/do_action_x` | 8 parts and 150 bytes, each part up to 60 bytes. Case doesn't matter |

A part of an id has letters, digits, spaces, `.`, `-` and `_`. It can't start with a dot or space, end with a dot or space, or be a name Windows reserves, such as `CON` or `COM1`.

## Buttons
```
left right middle back forward
```

## Keys
Physical keys, named as on a US keyboard, whatever the layout types. Names are exact, case included.

```
{{keys}}
```
