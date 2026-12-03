# noshot

Screenshot tool for Hyprland, in Rust: freeze the screen, select a region on
an editable overlay, then copy / save. Replaces the old Lua script of the same
name (`~/projects/dotfiles/noshot`, still on `$PATH` as `~/.local/bin/noshot`),
which kept breaking because it chained hyprpicker + slurp + grim and polled
`hyprctl layers` to coordinate them.

## Design

- **Capture once, then only display.** Every monitor is grabbed with
  wlr-screencopy into memory *before* any overlay exists. The overlay shows
  those frozen frames; the result is cropped from them (`image::compose`). So
  the overlay can never end up in the capture, and there is no second capture
  racing the overlay going away. Don't reintroduce a capture after selecting.
- **Pixels are B,G,R,A** (`image::Image`) — wl_shm ARGB8888 on little-endian,
  so frames go to the overlay without conversion. 10-bit formats are converted
  down in `wayland::convert`. PNG encoding swaps to RGBA.
- **Coordinates:** selection and UI layout are in global *logical* compositor
  coordinates; each overlay maps them to its own physical pixels
  (`Shot::scale()`). Mixed-scale selections compose at the highest scale.
- **Modules:**
  - `ui.rs` — the selection editor, pure logic (no Wayland): drag / move /
    resize / handles / keys / double-click, and where the size label and the
    Copy·Save·Cancel bar go. Unit-tested; put interaction changes here first.
  - `wayland.rs` — screencopy, layer-shell overlays, input → `Editor`,
    redraws only overlays whose old ∪ new layout bounds changed, cursor shapes.
    Runs on a calloop event loop (Wayland queue = one source); SCTK's
    `get_keyboard_with_repeat` timer repeats held arrow keys.
  - `paint.rs` — software drawing onto the B,G,R,A frame (rounded boxes,
    circles, fontdue text). Font comes from `fc-match sans-serif`.
  - `output.rs` — save, save-as dialog, clipboard, notifications.
  - `hyprland.rs` — IPC socket queries. `windows()` lists the snap targets,
    topmost first. Hyprland's `visible` flag is true even on hidden
    workspaces, and it doesn't report stacking order, so both are inferred:
    only a monitor's active/special workspace (plus pinned) counts; order is
    special > fullscreen > floating/pinned > tiled, then focus recency.
  - `config.rs` — `~/.config/nothings/noshot.toml` (`nothings` is the user's
    namespace for this tool family; `~/.config/noshot` is a symlink to the old
    Lua script). `noshot.example.toml` must parse to `Config::default()` — a
    test enforces it, and `--default-config` prints it.
- **Detached helpers** (hidden subcommands, re-exec of `current_exe`, own
  process group):
  - `__serve-clipboard` — Wayland clipboards are served by the process that
    set them, so (like wl-copy) a helper owns it. The parent only reports
    "copied" after the helper prints `ok`, i.e. after it really owns it.
  - `__notify-saved` — shows the "saved" notification and handles
    Open / Show in folder / Delete; self-exits after 10 min.
- **Single instance:** a kernel file lock (`File::try_lock`) on
  `$XDG_RUNTIME_DIR/noshot.lock`, released with the process — no stale locks.
- **No success popups for `region`** by default: the overlay already showed
  the action. `notify.on_save` (default on) does notify after saving.

## Library notes

- smithay-client-toolkit 0.21 uses `delegate_dispatch2!` (a blanket
  `Dispatch` impl). Our own protocol objects therefore implement SCTK's
  `Dispatch2` **on their user-data types** (`Global`, `FrameData`), not
  `Dispatch` on `App`. Wayland crates come from `smithay_client_toolkit::reexports`
  — don't add direct `wayland-*` deps that could drift in version.
- zbus is 6.x (via notify-rust and rfd) and has no blocking API. The save
  dialog uses `rfd` (xdg-portal backend; GTK file chooser on this machine);
  the file-manager call uses `busctl` (org.freedesktop.FileManager1.ShowItems).
- chrono panics when formatting a bad strftime pattern; `output::stamp` guards it.

## Working on it

- `cargo test` (unit tests), `cargo clippy` (keep it clean).
- To *see* the overlay without dragging: capture a frame and render the
  editor onto it with the ignored preview test:
  ```
  target/release/noshot screen -o DP-1 --stdout > /tmp/in.png
  NOSHOT_PREVIEW_IN=/tmp/in.png NOSHOT_PREVIEW_OUT=/tmp/out.png \
    cargo test preview -- --ignored
  ```
  Add `NOSHOT_PREVIEW_HOVER=x,y` to render the window-snap hover instead
  (uses the live Hyprland window list; the capture is placed at 0,0).
  Captures contain whatever is on the user's screen: delete them afterwards.
- Killing test helpers: `pgrep -f`/`pkill -f` also match the shell command
  that contains the pattern and kill it. Use a pattern that can't match
  itself, e.g. `pgrep -f '[_]_notify-saved'`.
- Install: `cargo install --path .` → `~/.cargo/bin/noshot`. Hyprland binds
  (`~/projects/dotfiles/hypr/config/keybinds.lua`, `variables.lua`) call it
  by full path, because the old Lua `noshot` comes first on `$PATH`.

## State and roadmap

Done: freeze + region editor (move, resize, handles, arrow nudge, size label,
action bar), window snapping (hover highlights the window, a click takes it,
`region.windows` turns it off), `screen` / `all`, copy / save / save-as, TOML
config, notifications with actions. Print, SUPER+Print, CTRL+Print and
ALT+Print (`region --instant`, in place of the Lua `window --pick`) use this
binary.

Still on the old Lua script: OCR, search, edit (satty), recording, replay.

Next, in order:
1. Drawing tools in
   the overlay: pen, arrow, rectangle, highlighter, pixelate, undo; keyboard
   first (`P A R M B`, `Ctrl+Z`, `1`–`5` colours), drawings stored in global
   coordinates so the selection can still move. No text tool yet.
2. OCR (tesseract) and search as overlay actions; then retire the Lua
   screenshot code.
3. Recording: likely gpu-screen-recorder-ui (already installed) instead of
   noshot; decide before porting anything.

Known gaps: rotated monitors only warn.
