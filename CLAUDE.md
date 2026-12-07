# noshot

Screenshot and screen-recording tool for Hyprland, in Rust: freeze the screen,
select a region on an editable overlay, then copy / save; record through
gpu-screen-recorder. It replaced an old Lua script of the same name (removed
from the dotfiles in phase 4), whose screenshot half kept breaking because it
chained hyprpicker + slurp + grim and polled `hyprctl layers` to coordinate
them. This binary is now the only `noshot` on `$PATH`.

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
  - `ui/` — the selection editor, pure logic (no Wayland): drag / move /
    resize / handles / keys / double-click, and where the size label, toolbar,
    size pill and Copy·Save·Search·Text·Cancel bar go. Unit-tested; put interaction changes here first.
  - `draw.rs` — annotation tools (`P` pen, `A` arrow, `R` rectangle, `E` ellipse,
    `V` triangle, `T` text, `N` numbered step, `M` marker, `B` pixelate; `[`/`]` or scroll wheel
    steps size `0.5×`..`3.2×`; `1`–`5` colours from `[style] palette`; `Ctrl+Z` / `Ctrl+Shift+Z` undo and
    redo; Esc or the tool's key again leaves the tool). Strokes are in global
    logical coordinates and `draw::render` paints them both on each overlay
    (clipped to the selection) and onto the composed result (`main::annotate`, which only loads the font if strokes use `Text` or `Step`).
    Shift while dragging a rectangle / ellipse / triangle makes it square / circle /
    equilateral; applied when the point is recorded (`Stroke::extend_with`, the editor
    tracks Shift via `Editor::set_mods`), so stored strokes are already constrained.
    **Text:** a click with the Text tool starts a pending text (`Editor::typing`, shown as
    `Layout::live` with a caret; `Stroke::text`, 22 px * size, halo for legibility). While typing
    wayland asks `editor.typing()` and sends `Key::Char` (from the event's utf8),
    `Backspace`/`Delete`/`Home`/`End`/arrows (`Ctrl+` for word motion/deletion), or `Ctrl+[`/`]`;
    dragging the text box moves its anchor (`Drag::MoveText`); Shift+Enter = newline, Enter / Esc / a click
    elsewhere / switching tool / Copy·Save·Search·Text commit it (empty = dropped, no undo
    step); Ctrl+Z drops the pending text only; the toolbar recolours it. `draw::render` takes the `Font`,
    `palette`, and the live stroke (only the live text has a caret).
    With a tool active, a drag inside *or outside* the selection draws
    (clipped); handles still resize. Pixelate averages the pixels already on
    the canvas, on a grid anchored at the global origin.
    The same actions are a clickable toolbar after the size label (`ui::Toolbar`,
    icons in `wayland/render.rs`); hovering a button shows a tooltip with its
    shortcut. A click runs the button's key, so keys and buttons can't diverge.
  - `wayland/` — screencopy (including rotated/flipped `wl_output::Transform` in `screencopy.rs`),
    layer-shell overlays, input → `Editor`, per-buffer partial dirty-rect restore & `damage_buffer`
    tracking (`render::paint_bounds` / `restore_rect`), cursor shapes.
    Runs on a calloop event loop (Wayland queue = one source); SCTK's
    `get_keyboard_with_repeat` timer repeats held navigation/typing keys.
  - `paint.rs` — software drawing onto the B,G,R,A frame (rounded boxes,
    circles, thick lines, triangles, pixelate, outlines, soft shadows, fontdue text).
    `Color` parses `#rrggbb[aa]`. Font comes from `fc-match` with the `[style] font` pattern.
  - `search.rs` — reverse image search (`region --search`, the Search button,
    `Ctrl+F`): uploads the PNG (annotations included) with `ureq` (rustls, no
    curl) as a hand-built multipart body to `[search].hosts` in order until one
    answers with a URL, opens `lens_url` + the encoded URL in `browser`
    (empty = xdg-open; detached), and copies the image URL as text through
    the same clipboard helper (`__serve-clipboard <mime>`). It neither saves
    nor copies the PNG. The capture goes to a public host: say so in docs.
  - `ocr.rs` — text recognition (`region --ocr`, the Text button, `Ctrl+T`):
    PaddleOCR PP-OCRv5 (DB detector + *Latin* CTC recognizer, so Portuguese
    accents work) run by pure-Rust `rten`; the pipeline around the models
    (preprocess, DB box extraction, row ordering, CTC decode) is ours and unit
    tested. Runs after the overlay closes, like save/search; the text goes to
    the clipboard via `output::copy_text`. Models are downloaded on first use
    (see Library notes).
  - `record/` — screen recording (`record`, `record-menu`, `record-stop`, `record-pause`, `status`), engine
    gpu-screen-recorder (gsr; see `docs/recording.md`). `mod.rs`: commands, `Spec` (noshot's job
    description), `Engine` trait, state file, status JSON; `gsr.rs`: command
    line, detached spawn, IPC client (`-ipc` socket). No daemon: gsr is the
    long-running process, each `noshot record…` call is a short client. State
    file `$XDG_RUNTIME_DIR/noshot-record.state` keeps the Lua script's
    `key=value` format (the Noctalia widget reads it), and is written only once
    recording has really begun (socket *and* output file exist: gsr creates the
    socket before the portal picker is answered). A cancelled picker is
    detected by gsr's log line "canceled by the user" and is not an error.
    Record commands take `noshot-record.lock`, never the screenshot lock.
    **Never orphan** (`adopt.rs`): while gsr starts, `SignalGuard` catches SIGINT/
    SIGTERM/SIGHUP (a no-op handler, not SIG_IGN, which gsr would inherit) so a Ctrl+C or
    closed terminal can't kill the client between spawn and state write. A recorder whose
    cmdline has `-ipc <our socket>` but no state file is adopted (state rebuilt from
    `/proc`: start time from stat field 22 + btime) by toggle, `record-stop` and
    `status` (status only when the lock is free: a starting recorder looks the same);
    `Gsr::start` refuses to delete the socket of a live recorder.
    **Pause:** `record-pause` toggles (`Engine::set_paused`: IPC `set-paused` with a bool
    `data`; with no socket, an adopted/Lua recorder, SIGUSR2 only when the wanted state differs
    from the state file's `paused`), sets `paused` in the state file and notifies Paused /
    Resumed (`--no-notify` silences; the replay buffer can't pause). `status` `elapsed` stays
    wall time since `start` (as in Lua: it keeps counting while paused). Stopping while paused
    works directly (checked), no resume needed.
    **Hub menu:** A plain `noshot record`
    (no target or option flag, `[record] menu = true`) first opens the Hub options menu
    (header + close, icon toggles for audio/mic/cursor, a big red record button, value chips
    for auto-stop/fps/quality that open a list, key-hint line):
    `menu.rs` is its pure logic (values, layout, hit-testing, keys, Tab/arrow focus ring,
    chip lists, hover/focus names in the footer in place of the key hints; unit-tested; change interactions there first), `menu_wl.rs` its
    layer-shell surface (own small SCTK `App`, separate from `wayland.rs` because it needs
    no screencopy; painted with `paint.rs`, `icons.rs` vector icons and `[style]` incl.
    `record` red, on a `Canvas { translucent: true }`, premultiplied ARGB). The surface is
    sized once for the panel plus the tallest chip list; a click outside the open list
    closes it. Keys: Enter record (or activate the focused control), Esc closes a list /
    cancels, A/M/C toggle audio/mic/cursor, D/F/Q step duration/fps/quality (letters ignore
    Ctrl/Alt/Super), Tab/Shift+Tab/arrows move the focus ring (shown after the first), Space activates.
    Choices go onto a copy of `[record]`; cancel exits 1 quietly. The menu is closed and
    the connection dropped before gsr starts. `--duration` / `[record] duration` auto-stop
    through the `__record-timer` helper, counted in *recorded* time (see Clock file).
    **Live strip:** `noshot record-menu`: no recording -> exactly `record` (Hub, then start); recording -> the
    **live strip** (`strip.rs` pure logic like `menu.rs`, `strip_wl.rs` painting + entry; the
    surface/`App` is `menu_wl.rs`'s, generalised over `Panel::{Hub, Strip}`; `Ink` shares text
    and key-cap painting). Opening pauses (`set_paused`, unless already paused); Enter/Resume
    resumes, Esc/close restores the earlier state, P stays paused, S/Stop & save stops (normal
    stop path), M/A toggle mic/desktop at once (mute via `audio::set_mute` in the `after`
    hook of `menu_wl::show`, written to the clock file; a refused mute is un-shown), D opens
    the auto-stop list (Off / +30s / +1m / +5m added to the remaining time, or from now if Off;
    D steps within it). The new `stop_after` is written when the strip closes and a
    `__record-timer` is spawned if none runs (`timer_running` scans `/proc`). Toggles are dim
    and dead when `audio.live` is false. The panel is vertically centred in a surface that has
    room below for the list and a hover/focus hint pill; no footer.
    **Region recording** (`--region`, `region.rs` = pure geometry): a target flag like `--focused`
    (skips the Hub; conflicts with `--pick/--window/--focused/--output`; record-only). No value:
    `ui::Mode::Record` of the same `Editor` (select/move/resize/nudge/snap, Enter or double-click =
    Record, Esc = Cancel; no toolbar, tools, copy/save/search/text keys; bar `Record · Cancel`,
    Record filled with `[style] record`, ink `on_accent`), shown by `record::pick_region`
    (screenshot lock held while up, overlay and connection gone before gsr starts). A value
    (`--region=WxH+X+Y` or slurp's `"X,Y WxH"`) skips the overlay and must lie inside one monitor
    (error otherwise); an overlay selection spanning monitors is cut to the monitor it covers
    most (gsr records one monitor). Sizes are rounded down to even. gsr gets
    `-w region -region WxH+X+Y` (logical coordinates, negative offsets as `+-900`).
    **Audio routing** (`audio.rs`, always): gsr can't change sources mid-recording, so every
    start runs `pactl load-module module-null-sink sink_name=noshot_rec` plus two
    `module-loopback`s into it (mic = default source, desktop = default sink's monitor;
    `latency_msec=30`, `*_dont_move`), and gsr records `device:noshot_rec.monitor` (one track,
    silent if both are muted). Mute = `set-sink-input-mute` on the loopback's sink-input, found
    by `Owner Module` in `pactl list sink-inputs` (the short list has no owner); `set_mute`
    reads the state back because a just-created stream forgets an early mute. The null sink
    is never the default sink (checked). Modules are unloaded after gsr exited (stop, stale
    cleanup, failed/cancelled start) and leftovers by name first on every start. No pactl or an
    unroutable name (`app:`) -> gsr gets the devices directly, `audio.live=false`, strip toggles
    dead, one notice. Parsing and command lines are pure and unit-tested; real pactl only in
    the ignored `routing_real` test.
    **Clock file** `$XDG_RUNTIME_DIR/noshot-record.json` (`clock.rs`, noshot-only, atomic
    writes; the state file gets no new keys): `{"paused_total", "paused_since"|null,
    "stop_after"|null, "audio"|null}`, seconds as floats, epoch for `paused_since`.
    `Clock::active_secs` is the recorded time; a missing file means nothing paused, no
    auto-stop. Removed with the state file (stop, stale cleanup). The saved notification shows
    recorded time. `audio` = `{live, sink_module, mic_module, desktop_module, mic, desktop}`:
    the PipeWire routing above and what is audible now.
    **Replay** (`replay`, `replay-save`): same gsr, state file, lock, socket, SignalGuard and
    orphan adoption as a recording (`adopt::state_from_args` already reads `-r` as `replay`).
    `replay` toggles: gsr `-r secs -replay-storage ram|disk -c mp4 -o <dir>` (`-o` is the
    *directory*; `[record] dir` or `--dir`), state `mode=replay`, `file` = that dir, no
    clock file, no timer. Length `--seconds` / `replay_seconds` (2..86400); target `--output` /
    `--focused` / `--pick`, else `replay_target` (`focused` = Hyprland's focused monitor, `pick`
    = portal, else a monitor name). Ready = the socket has existed 0.8 s without gsr exiting
    (no output file to wait for). **Audio is the devices directly** (`--audio` / `--mic` or
    the config defaults, like Lua), not the PipeWire routing: a replay can't pause, so no
    strip, nothing to mute live. `replay-save [--seconds N]` sends IPC `save-replay` (with
    `data: {"seconds": N}` only when given; 1..86400) and the reply's `data` is the clip's real
    path (gsr names it `Replay_<timestamp>.mp4`; `name_format` does not apply; two saves in the
    same second share a name) -> `__notify-saved` (Open / Show in folder / Delete). No socket
    (Lua-started buffer): SIGUSR1, no path, `--seconds` refused. One recorder at a time, with
    clear errors instead of Lua's "any toggle stops whatever runs": `record` while replay
    runs, `replay` while recording runs, `replay-save` with a recording or nothing running,
    `record-pause` / `record-menu` on a replay all refuse. `record-stop` stops a replay too
    (notifies "Replay buffer stopped"; nothing is saved by stopping).
    **Replay overrides:** optional `[record] replay_{fps,quality,codec,audio_codec,cursor,audio,mic,audio_device,mic_device}` (`Option`, unset = inherit) resolved by `Record::for_replay`; flags beat them.
    **Replay clips** (`replay.rs`): `[record] replay_buffer_dir` (disk storage only) is gsr's
    `-o`, since gsr keeps its `gsr-replay-<time>.gsr` buffer folder in the `-o` dir; the state
    file's `file` stays `dir`. `replay-save` moves the clip gsr reports into `dir` as
    `name_format` + `unique_path` (also with no buffer dir), rename or copy+fsync+delete; on
    failure the clip stays put with a warning. `replay` start deletes leftover
    `gsr-replay*.gsr` directories (exact match) in the buffer dir.
    **Flags:** `[record]` config; record-only flags are rejected with screenshot modes
    and vice versa (`main::misplaced_flags`).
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
    `[style]` (`theme = "noctalia"` or a palette JSON path fills the colours not written explicitly: built-in < theme < explicit keys; pure mapping in `palette_colors`, resolved in `config::load`, any error warns and keeps the defaults; `theme_mode` dark/light; colours, `palette` for keys 1-5, `panel_radius` for panel corners and `radius` for the items inside them (buttons, toggles, chips, keycaps; smaller items scale from it, 0 = square), font, shadow, handles, dim; `menu_opacity` replaces `panel`'s alpha for the recording menus only, via `Style::for_menus`) is passed to `Session::select`
    and used by `paint_layout`; no hard-coded colours in `wayland/`.
- **Detached helpers** (hidden subcommands, re-exec of `current_exe`, own
  process group):
  - `__serve-clipboard` — Wayland clipboards are served by the process that
    set them, so (like wl-copy) a helper owns it. The parent only reports
    "copied" after the helper prints `ok`, i.e. after it really owns it.
  - `__record-timer pid start saved info binary` — polls every 500 ms: reads the state file
    and the clock file and decides with the pure `clock::timer_decision`: stop once
    `active_secs >= stop_after` (paused time doesn't count), keep waiting, or exit quietly if
    the recording is gone/replaced (`record::same_recording`: same pid and start) or
    `stop_after` is null. The limit is not an argument: anything that rewrites `stop_after`
    in the clock file (the live strip does this) changes or cancels the auto-stop. The stop re-checks
    the decision under the record lock.
  - `__notify-saved` — shows the "saved" notification and handles
    Open / Show in folder / Delete; self-exits after 10 min.
- **Single instance:** a kernel file lock (`File::try_lock`) on
  `$XDG_RUNTIME_DIR/noshot.lock`, released with the process — no stale locks.
- **No success popups for `region`** by default: the overlay already showed
  the action. `notify.on_save` (default on) does notify after saving.

## Library notes

- OCR: `rten` 0.28 (+ `rten-tensor`) loads the ONNX models directly; no
  onnxruntime, so the binary has no extra shared-library dependency (it grew
  by about 6.5 MB). Models come from RapidOCR's ModelScope hosting
  (`https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/`),
  cached in `[ocr] models_dir` or `$XDG_CACHE_HOME/noshot` (`~/.cache/noshot`),
  written atomically and verified against SHA-256 pins in `ocr.rs`:
  `onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx` (4d97c44a...),
  `onnx/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile.onnx` (b20bd37c...),
  `paddle/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile/ppocrv5_latin_dict.txt`
  (3c0a8a79...). To change a model, update URL path, size and hash together.
  The rejected `ocrs` crate only knows an ASCII alphabet (accents became `?`).
  Preview: `NOSHOT_OCR_IN=img.png cargo test ocr_file --release -- --ignored
  --nocapture` (8-bit PNGs only).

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
  The record menu has its own preview (no screen content; never open it for real):
  ```
  cargo test menu_preview -- --ignored
  ```
  writes `/tmp/claude-1000/hub-{default,tooltip,list,focus,record-hover,close-hover}-{1,2}x.png`
  (`NOSHOT_MENU_PREVIEW_DIR` changes the folder). `cargo test strip_preview -- --ignored` does
  the same for the live strip: `strip-{default,hover,hover-resume,list,focus,off,direct}-{1,2}x.png`. `NOSHOT_PREVIEW_STYLE=file.toml` previews another `[style]`.
- `NOSHOT_MENU_DUMP=/path/file.png` (Hub or strip, real run): `App::draw` writes the
  buffer it just painted as an RGBA PNG with the alpha kept (premultiplied B,G,R
  turned into straight RGBA) and prints the buffer size, scale, panel rect and
  the B,G,R,A bytes (premultiplied) at the panel's centre and 8 px inside each edge to stderr.
  Every frame overwrites the file; the dump has no screen content.
- Killing test helpers: `pgrep -f`/`pkill -f` also match the shell command
  that contains the pattern and kill it. Use a pattern that can't match
  itself, e.g. `pgrep -f '[_]_notify-saved'`.
- Install: `cargo install --path .` → `~/.cargo/bin/noshot`. Hyprland binds
  (`~/projects/dotfiles/hypr/config/keybinds.lua`, `variables.lua`: one
  `apps.noshot`) still call it by full path (not needed for `$PATH` any more).
  Binds: Print `region`, SUPER+Print `screen`, SHIFT+Print `region --edit`,
  ALT+Print `region --instant`, CTRL+Print `all`, SUPER+SHIFT+S `region --ocr`,
  SUPER+SHIFT+A `region --search`; SUPER+SHIFT+R `record` (Hub; stops a running
  recording), SUPER+SHIFT+ALT+R `record --region`, SUPER+CTRL+R `record-menu`
  (live strip), SUPER+ALT+R `record-pause`, SUPER+SHIFT+F12 `replay`,
  SUPER+F12 `replay-save`. The Noctalia plugin
  (`~/projects/dotfiles/nothings/noctalia/noshot`) runs this binary and reads
  the state file; the dotfiles installer no longer links a `noshot` command.

## State and roadmap

Done: `region --edit` (SHIFT+Print; starts in drawing mode: the configured
`region.edit_tool` activates once, when the first selection is made; Escape
leaves it and it is not forced back), OCR text action (see `ocr.rs`; the `shot_ocr` bind calls
`region --ocr` on this binary), reverse image search (see `search.rs`; SUPER+SHIFT+A calls
`region --search` on this binary), freeze + region editor (move, resize, handles, arrow nudge, size label,
action bar, held arrows repeat), drawing tools (see `draw.rs`: pen, arrow, rectangle, ellipse,
triangle, text, step, marker, pixelate, plus size stepping and configurable palette), rotated monitors, `--file`, window snapping (hover highlights the window, a click takes it,
`region.windows` turns it off), `screen` / `all`, copy / save / save-as, TOML
config (incl. `[style]` for the overlay's look), notifications with actions. Print, SUPER+Print, CTRL+Print and
ALT+Print (`region --instant`, in place of the Lua `window --pick`) use this
binary.

The Lua script is gone (phase 4): `~/.local/bin/noshot`, `~/.config/noshot`
and the dotfiles' `noshot/` directory were removed, wf-recorder is no longer a
dependency, and every bind and the Noctalia plugin call this binary.

Recording (gpu-screen-recorder, plan in `docs/recording.md`): all phases done:
`record` (Hub options menu, or direct with flags), `--region`, `record-pause`,
PipeWire audio routing, the live strip (`record-menu`), `replay` /
`replay-save`, and the switch over from the Lua script.

Next: nothing planned. Possible later work: a built-in recording engine
(see "Later" in `docs/recording.md`).
