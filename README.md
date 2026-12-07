# noshot

A screenshot and screen-recording tool for Hyprland, written in Rust.

noshot freezes the screen first: every monitor is captured into memory
(wlr-screencopy) before any overlay appears. You then select and edit a region
on top of those frozen frames, and the result is cropped from them. The overlay
can therefore never end up in the capture, and nothing is captured a second
time after you select.

## Features

- Region editor: drag, move, resize with handles, nudge with the arrow keys,
  and click a window to snap to it.
- Annotations: pen, arrow, rectangle, ellipse, triangle, text, numbered steps, marker and pixelate, with adjustable sizes (`[` / `]` or scroll wheel), configurable colours, undo and redo. A clickable toolbar shows the shortcuts.
- Copy to the clipboard, save to a file, or save with a file dialog.
- OCR: read the text in a region and copy it (PaddleOCR models, run locally;
  Latin alphabets including accents).
- Reverse image search: upload the region and open Google Lens on it.
- Whole-screen (`screen`) and all-monitors (`all`) captures with no interaction.
- Screen recording through gpu-screen-recorder: an options menu, region
  recording, pause and resume, a live strip to mute sources or set an
  auto-stop while recording, and an instant-replay buffer.
- Appearance and defaults are configurable in a TOML file.

## Requirements

- Hyprland, or another wlroots-style compositor that supports wlr-screencopy
  and layer-shell. Window snapping uses Hyprland's IPC.
- [gpu-screen-recorder](https://git.dec05eba.com/gpu-screen-recorder/about/)
  for recording and replay.
- `pactl` and PipeWire (optional): used to mix and mute microphone and desktop
  audio while recording.
- fontconfig (`fc-match`) to find the UI font.
- xdg-desktop-portal with a file chooser backend, for the save-as dialog.
- A notification daemon.
- A Rust toolchain that supports edition 2024, to build.

## Install

```sh
cargo install --path .
# or
cargo install --git https://github.com/notreallyuri/noshot
```

This installs `noshot` into `~/.cargo/bin`.

## Usage

`noshot [COMMAND] [OPTIONS]`. With no command, `region` is used.

| Command | What it does |
| --- | --- |
| `region` | Drag a rectangle on the frozen screen (or click a window or a monitor), adjust it, then pick an action |
| `screen` | Capture one whole monitor, no interaction (`--output NAME`, default: the focused one) |
| `all` | Capture every monitor stitched together |
| `record` | Start recording, or stop if one is running. Opens the options menu unless target or option flags are given |
| `record-menu` | The options menu before a recording, the live strip during one |
| `record-stop` | Stop the recording and save it |
| `record-pause` | Pause the recording, or resume it |
| `status` | Print the recording state as JSON (usable by status bars and widgets) |
| `replay` | Keep the last seconds of the screen in memory, or stop doing so |
| `replay-save` | Save the instant-replay buffer to a clip (`--seconds N` for only the last N seconds) |

Useful options:

| Option | Applies to | Meaning |
| --- | --- | --- |
| `--instant` | `region` | Capture as soon as the drag ends, skipping the editing step |
| `--edit` | `region` | Start in drawing mode |
| `--ocr` | `region` | Make text recognition the default action |
| `--search` | `region` | Make reverse image search the default action |
| `--no-copy`, `--no-save`, `--ask` | screenshots | Leave out copying or saving, or pick the location in a dialog |
| `--stdout` | screenshots | Write the PNG to stdout and do nothing else |
| `-o`, `--output NAME` | `screen`, `record`, `replay` | Choose a monitor |
| `--pick`, `--window`, `--focused` | `record`, `replay` | Choose the target: the portal's picker (screens or windows), or the focused monitor |
| `--region[=WxH+X+Y]` | `record` | Record one region: select it on an overlay, or give the geometry (`--region="X,Y WxH"` also works) |
| `--audio`, `--mic`, `--cursor`, `--no-cursor` | `record`, `replay` | Audio sources and pointer |
| `--fps`, `--quality`, `--codec` | `record`, `replay` | Encoder settings |
| `--duration SECS` | `record` | Stop by itself after this much recorded time |
| `--seconds SECS` | `replay`, `replay-save` | Buffer length, or how much to save |
| `--dir`, `--name-format` | all | Where to save, and the strftime file name pattern |
| `--file PATH` | screenshots | Write the PNG directly to `PATH` (skips `dir` and `name_format`) |
| `--notify`, `--no-notify` | all | Force or silence notifications |
| `--config FILE` | all | Read settings from another file |
| `--default-config` | | Print a commented config with every default, then exit |

Run `noshot --help` for the full list.

### Region editor keys

| Key | Action |
| --- | --- |
| Enter, double-click | Default action (copy and save, unless configured otherwise) |
| `Ctrl+C` | Copy |
| `Ctrl+S` | Save |
| `Ctrl+F` | Reverse image search |
| `Ctrl+T` | Read text (OCR) |
| Arrows | Move the selection by 1 px (`Ctrl`: 10 px) |
| `Shift` + arrows | Resize from the bottom-right corner |
| `P` `A` `R` `E` `V` `T` `N` `M` `B` | Pen, arrow, rectangle, ellipse, triangle, text, numbered step, marker, pixelate (press again to leave the tool) |
| `[` / `]` or scroll wheel | Step active tool size (`0.5×` to `3.2×`) |
| `Shift` + drag (`R` / `E` / `V`) | Square, circle, or equilateral triangle |
| `Shift+Enter` (`T`) | Insert a new line while typing text (`Enter` commits) |
| Arrows, `Home`/`End`, `Delete`, `Ctrl+Backspace`, drag (`T`) | Move caret, delete word/char, or reposition pending text |
| `1` to `5` | Colour |
| `Ctrl+Z`, `Ctrl+Shift+Z` (or `Ctrl+Y`) | Undo, redo |
| Esc | Leave the tool, or cancel |

### Hyprland binds

```ini
bind = , Print, exec, noshot region
bind = SUPER, Print, exec, noshot screen
bind = SHIFT, Print, exec, noshot region --edit
bind = SUPER SHIFT, S, exec, noshot region --ocr
bind = SUPER SHIFT, R, exec, noshot record
bind = SUPER ALT, R, exec, noshot record-pause
bind = SUPER, F12, exec, noshot replay-save
```

## Configuration

Settings live in `~/.config/nothings/noshot.toml`. Print the defaults, with
comments, and edit from there:

```sh
mkdir -p ~/.config/nothings
noshot --default-config > ~/.config/nothings/noshot.toml
```

The same file is in the repository as [`noshot.example.toml`](noshot.example.toml).
It covers actions, save location, notifications, the overlay's colours and
font, search hosts, OCR and recording defaults. Command-line flags override it
for one run.

Recording internals (state files, audio routing, replay) are described in
[`docs/recording.md`](docs/recording.md).

## Privacy

- **Reverse image search uploads your capture** (annotations included) to a
  public file host: the hosts in `[search].hosts`, litterbox.catbox.moe first
  (kept 24 hours) and catbox.moe as a fallback (kept indefinitely). Anyone with
  the link can view it. noshot then opens Google Lens on that URL. Use it only
  on content you are fine making public.
- OCR runs locally, but the models are downloaded from ModelScope the first
  time you use it, and checked against pinned SHA-256 hashes. They are cached
  in `~/.cache/noshot` (or `[ocr] models_dir`).
- Screenshots and recordings stay on your machine; nothing is sent anywhere
  unless you use search.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
