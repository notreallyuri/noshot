# Recording: plan

Planned on 2026-12-03, to be built in later sessions. This file is the brief:
read it together with CLAUDE.md before starting a phase.

## Goal

Screen recording and the instant-replay buffer in this binary, with
everything the Lua script does today, so the Lua script can be dropped.

## Decisions (by the user)

- **gpu-screen-recorder is the recording engine.** The "no outside programs"
  rule stays for screenshots, where chaining grim/slurp/hyprpicker was what
  kept breaking. Recording is different: gpu-screen-recorder (gsr) is one
  mature program that already does zero-copy GPU capture, hardware encoding,
  A/V sync and replay, on AMD, NVIDIA and Intel. Rewriting that would be most
  of the work for little gain. An earlier version of this plan (commit
  6581332) designed a fully built-in engine; it is kept as the fallback in
  "Later" below.
- **noshot owns everything around the engine:** the commands, region
  selection in its own overlay, window picking, the state file the bar reads,
  notifications, and the `[record]` config. The engine sits behind a small
  internal interface so it could be replaced later.
- **Default output: H.264 in MP4** (plays everywhere). HEVC and AV1 are
  config options.
- **`record` shows the desktop portal's picker by default** (gsr
  `-w portal`): it chooses a screen or a window, and window recordings follow
  the window when it moves or gets covered. Recording is deliberate and the
  focused monitor isn't always the one meant, so one click is worth it.
  Direct, dialog-free paths stay: `--focused`, `--output DP-1`, and
  `[record] target = "focused"` to make that the default. Regions are picked
  in noshot's own overlay.
- **`record` opens the Hub options menu first** (user decisions,
  2026-12-03). Plain `noshot record` (no target or option flag) shows a small
  floating panel styled from `[style]`: header "New recording" and a close
  button; a big central red **record button** (with "Record" and an Enter
  keycap under it); **on/off icon toggles** on its left (desktop audio,
  microphone, cursor); **value chips** on its right (auto-stop, FPS,
  quality), each showing its current value, a click opens a small list; a dim
  key-hint line at the bottom. The record button continues to the portal
  picker as above, Esc or the close button exits quietly. Any option flag (or
  `[record] menu = false`) skips the menu, so keybinds stay one keypress.
  The menu starts from `[record]` every time and its choices apply to that
  recording only; it has no target choice, the picker does that. Auto-stop is
  `[record] duration` / `--duration SECS`, done by a detached `__record-timer`
  helper that only stops the recording it was started for. Keys: Enter
  records, A/M/C toggle, D/F/Q step to the next value, Tab / arrows move a
  keyboard focus ring, Space or Enter activate the focused control.
- **`noshot record-menu` is the one key for the menu** (user decisions,
  2026-12-03). With no recording running it opens the Hub. During a recording
  it opens the **live strip**: elapsed time, Resume, microphone and
  desktop-sound toggles, the auto-stop chip (time left; Off / +30s / +1m /
  +5m), Stop & save, and a close button. Opening the strip **pauses** the
  recording and closing it **resumes** (so the strip never appears in a
  full-screen recording). Enter or Esc close and resume, P closes and stays
  paused, M / A / D work as in the Hub, S stops and saves. Cursor, FPS and
  quality can't change live (gsr fixes them at start), so the strip has no
  control for them. The strip is a *later* step: design in the Figma file
  (`live-strip`), not built with the Hub.
- **Audio is always routed through noshot's own PipeWire sources** (user
  decision, 2026-12-03): one fed by the microphone, one by desktop sound.
  gsr records those, so each can be muted and unmuted mid-recording without
  touching the system microphone. What is off at start starts muted, and a
  recording therefore always has an audio track (silent when nothing is on).
  Reason: gsr's IPC has no audio control (only stop, save-replay,
  toggle-pause, set-paused and the replay toggles), and choosing sources at
  start would freeze the choice for the whole recording.
- **`replay` stays direct by default** (the focused monitor): the buffer is
  armed and forgotten, often at login, so a dialog every time defeats it.
  `[record] replay_target` can name a monitor, or be `"pick"` (best with
  `portal_restore`, so the picker appears once).
- **Full parity, in phases.** Each phase is usable on its own. Until the last
  phase, the Lua script keeps doing whatever isn't ported yet.

## What exists today (Lua, `~/projects/dotfiles/noshot/noshot/record.lua`)

- Commands: `record` (toggle), `record-stop`, `record-pause`, `replay`
  (toggle the RAM buffer), `replay-save`, `status` (JSON for a bar).
- Flags: `--audio` (desktop), `--mic`, both together mixed; `--region`
  (slurp), `--window` (`--pick` or focused), `--output=DP-1`, `--no-cursor`
  (cursor is on by default), `--fps=60`, `--quality=very_high`, `--seconds=N`
  (replay length, default `replay_seconds`).
- Output in `video_dir` (`~/Videos/Recordings`) with `name_format`; stop
  notification with actions (open via `viewer`). Engine: gsr, wf-recorder as
  a fallback (drop wf-recorder).
- **Compatibility contract, must keep:** the Noctalia plugin
  (`~/projects/dotfiles/nothings/noctalia/noshot/service.luau`) reads
  `$XDG_RUNTIME_DIR/noshot-record.state`: `key=value` lines `pid`, `comm`,
  `backend`, `mode` (`record` | `replay`), `file`, `start` (epoch seconds),
  `paused` (`0`/`1`). It treats the recording as over when `/proc/<pid>` is
  gone. `noshot status` prints
  `{"recording":bool,"mode":"","paused":bool,"elapsed":"MM:SS","file":"","text":""}`.
  Keybinds run `noshot record`, `record --audio --mic`, `record-pause`,
  `replay`, `replay-save` (Lua `apps.noshot` in `hypr/config/keybinds.lua`).

## gpu-screen-recorder 6.2 (installed; checked 2026-12-03)

- Targets: `-w monitor-name | region | portal | focused | window_id`.
  `-w region -region WxH+X+Y`. `window_id` and `focused` are X11 things; on
  Wayland a single window is only reachable through `-w portal` (the desktop
  portal's picker; `-restore-portal-session yes` can skip the dialog next
  time).
- Options used here: `-f fps`, `-q quality`, `-k h264|hevc|av1|…`,
  `-ac aac|opus|…`, `-a default_output|default_input` (`a|b` merges into one
  track), `-cursor yes|no`, `-c mp4`, `-o file`, `-r seconds -ro dir
  -replay-storage ram|disk`, `-fm cfr|vfr|content`, `-v no`.
- **Control: `-ipc <socket>`.** Newline-terminated JSON requests
  `{"id":n,"name":…,"data":…}`, every request gets a reply
  `{"id":n,"result":"ok"|"error","data":…}`. Requests: `stop` (reply carries
  the saved file's path), `save-replay` (`data: {"seconds": n}` optional;
  reply carries the path), `toggle-pause`, `set-paused` (`data: bool`),
  `toggle-replay-recording` / `start-replay-recording` (needs `-ro`). Signals
  (SIGINT stop, SIGUSR1 save replay, SIGUSR2 pause) remain as a fallback.
  Read `man gpu-screen-recorder` before relying on details.
- `--list-monitors`, `--list-audio-devices`, `--list-capture-options` help
  with validation and error messages.

### Facts found while building phase 1

- gsr creates the `-ipc` socket at startup, *before* the portal picker is
  answered, so the socket alone doesn't mean recording began. noshot waits
  for the socket **and** the output file (created once capture is running);
  checked with a monitor recording, the portal path could not be exercised
  (it opens a dialog).
- A dismissed picker makes gsr exit, printing "desktop portal capture failed.
  It seems like desktop portal capture was canceled by the user." (from the
  binary's strings; not run). noshot looks for "canceled by the user" in the
  log and treats it as a cancel.
- gsr still writes "gsr info" lines to the log with `-v no`.
- The kernel cuts `/proc/<pid>/comm` to 15 characters ("gpu-screen-reco"), so
  the state's `comm=gpu-screen-recorder` is compared as a 15-char prefix.
- `stop` replies with the saved path as `data` after the file is finalised;
  the process exits right after. The man page footer says 6.1.5 while
  `--version` says 6.2.0.

### Facts found while building pause

- `set-paused` takes `data: true|false` and is replied to at once (`ok`, no
  data); unlike `toggle-pause` it doesn't fail when already in that state.
- `stop` while paused works: the clip is saved with the recorded part only
  (paused 2 s + 1 s then stop: a 2.03 s file). No resume needed first.
- Paused time is not in the file: a 4 s auto-stop with a 3 s pause in the
  middle gave a 4.07 s clip (about 7 s of wall time).
- The Lua `record-pause` sent SIGUSR2 (a toggle) and flipped `paused` in the
  state file, always notifying. Its `status` `elapsed` is wall time since
  `start`, so it keeps counting while paused; ours does the same. Recorded
  time lives in the noshot-only `$XDG_RUNTIME_DIR/noshot-record.json`
  (`paused_total`, `paused_since`, `stop_after`), never in the state file the
  widget reads. `__record-timer` polls it, so rewriting `stop_after` changes
  or cancels auto-stop.

### Facts found while building the strip and the audio routing

- **Mechanism:** `pactl load-module module-null-sink sink_name=noshot_rec
  sink_properties=device.description='noshot recording'`, then two
  `module-loopback source=<src> sink=noshot_rec latency_msec=30
  source_dont_move=true sink_dont_move=true`; gsr records
  `-a device:noshot_rec.monitor`. pipewire-pulse's `module-null-sink` does
  not become the default sink or source (checked before and after), so the
  user's defaults stay. A loopback's output goes only to `noshot_rec`: the
  mic is never audible on the speakers, and the desktop loopback only taps the
  default sink's monitor (nothing is played twice). Chosen over a single
  `pw-loopback` process: pactl modules are owned by the server, have ids to
  unload, and nothing to supervise if noshot dies.
- **Latency:** 30 ms (`latency_msec`); no crackle seen. gsr's own audio
  buffering dominates what is heard.
- **Module ids** appear in `pactl list short modules` (`536870916`...), loopback
  sink-inputs in `pactl list sink-inputs` with `Owner Module: <id>` (the short
  list shows no owner, `client` is `-`). The mic and desktop loopbacks differ
  only by that owner.
- **A mute set right after load is lost** (the stream resets while it starts):
  setting it once left `Mute: no`. `audio::set_mute` repeats the command until
  the state read back holds twice. Later toggles are instant.
- A recording with both sources muted still has an AAC track (ffprobe: video +
  audio, 4.07 s for a 4 s auto-stop). Without pactl the recorder gets
  `default_output|default_input` directly, as before, and the strip toggles
  are dead.
- The strip paints with the same fonts as the Hub, and "semibold" is the one
  font drawn twice a fraction of a pixel apart (only one weight is loaded).

### Facts found while building region recording

- **Coordinates:** `-region WxH+X+Y`; gsr's man page calls it "compatible with slurp", i.e.
  logical global compositor coordinates, the space noshot selects in, so no conversion is done.
  All monitors here are scale 1, so scaling could not be tested; if a scaled monitor turns out
  to want physical pixels, convert in `region.rs`. A negative offset works (`640x360+400+-900`
  on HDMI-A-1, above DP-1, gave a 640x360 clip).
- **Odd sizes:** gsr rounds up itself (301x201 gave a 302x202 file). noshot rounds down to even
  first, so a 641x361 region is exactly 640x360 (ffprobe on a real clip).
- **Spanning monitors:** gsr accepts a region across two monitors (400x300 over DP-1 and DP-2
  gave a 400x300 file, no error) but records the monitor holding the region's position, so the
  far part cannot be trusted. Decision: a recording covers one monitor. The overlay lets a drag
  cross monitors and cuts the selection to the monitor it covers most on Record; the direct
  `--region=...` form fails with a clear error instead.
- The state file and notifications are unchanged (`mode=record`, `backend=gpu`); nothing in it
  is region-specific, so the Noctalia widget needs no change.
- Recording variant of the overlay: the editor's `Mode::Record`; the preview test renders it
  with `NOSHOT_PREVIEW_RECORD=1` (the input PNG must be RGBA).

### Facts found while building replay

- A replay buffer's `-o` is a directory and `-c mp4` is needed. gsr creates the `-ipc`
  socket at once and prints nothing that says "capturing now" (only encoder setup lines), so
  noshot counts the buffer as running once the socket has existed 0.8 s and gsr is still alive.
  The portal picker path could not be exercised; there the same wait applies, so with `pick`
  the state may be written while the picker is still open (a dismissed picker makes gsr exit
  and the state goes stale and is cleaned up as usual).
- `save-replay` replies `{"result":"ok","data":"<path>"}`; the file is named
  `Replay_%Y-%m-%d_%H-%M-%S.mp4` by gsr in the `-o` directory (two saves in one second
  overwrite each other). `data: {"seconds": n}` limits the clip; a value larger than the buffer
  gives the whole buffer (999 on a 5 s buffer: no error). Buffer 5 s -> clip 6.67 s;
  `seconds: 2` -> 3.73 s (cuts land on keyframes, so clips run a little long). Video + audio
  tracks with `--audio`.
- `set-paused` on a replay: error `"pausing is not supported when recording a replay"`.
  `stop` on a replay: `ok` with no `data`, nothing is written.
- Decisions: replay audio uses the devices directly, not the PipeWire routing (a buffer can't
  pause, so there is no strip to mute with, and modules would stay loaded for hours). `record`
  and `replay` refuse to run beside each other with an error; the Lua script's toggle stopped
  whatever was running.

### Facts found while building `replay_buffer_dir` (verified with a real run)

- gsr has no option for the disk buffer's place: with `-replay-storage disk` it creates, inside
  the `-o` directory, a folder `gsr-replay-<start time>.gsr` (e.g.
  `gsr-replay-2026-12-03_15-04-39.gsr`, mode 0700) holding segment files (`Replay_0.gsr`,
  growing). A save writes `Replay_<time>.mp4` into the same `-o` directory (the folder stays).
  A clean `stop` deletes the folder; only the mp4 remains. A crash or kill leaves the folder.
- So the buffer is moved by pointing `-o` at another directory, and the saved clip is moved
  out of it afterwards. Design: `[record] replay_buffer_dir` (empty = `dir`; `~` expanded;
  created; must be absolute or `~/`; ignored with `ram`). gsr gets `-o <buffer dir>`; the state
  file's `file` stays the clip dir (`dir`), which is what `replay-save` moves clips into.
- `replay-save` takes the path from the IPC reply and moves the clip to
  `dir/<name_format>.mp4` through `output::unique_path` (so two saves in one second no longer
  overwrite), also when the buffer dir is the clip dir (a rename in place; `name_format` applies
  to all replays). Rename, else copy + fsync + delete across filesystems. If the move fails the
  clip stays where gsr wrote it, with a warning on stderr and in the notification.
- Stale cleanup: `replay` start with no live recorder deletes directories named exactly
  `gsr-replay*.gsr` in the buffer dir (never files, links or anything else) (`replay.rs`).

## Architecture

- **No noshot daemon.** gsr itself is the long-running process. Every
  `noshot record…` call is a short-lived client:
  - **start:** build the gsr command line from flags + `[record]` config,
    spawn gsr detached (own process group, stdout/stderr to
    `$XDG_RUNTIME_DIR/noshot-record.log`) with
    `-ipc $XDG_RUNTIME_DIR/noshot-record.sock`, wait until the socket appears
    or gsr exits (then notify the failure with the log's tail), and write the
    state file: `pid` = gsr's pid, `comm=gpu-screen-recorder`, `backend=gpu`,
    `mode`, `file` (output file, or the replay dir), `start`, `paused=0`.
    Same format the Lua script writes, so the widget needs no change.
  - **stop / pause / replay-save:** talk to the socket, wait for the reply,
    update the state file (`paused`), notify. `stop` gets the saved path from
    the reply and uses the existing `__notify-saved` helper (Open / Show in
    folder / Delete).
  - **status:** read the state file, check the pid, print the JSON above.
  - **stale state:** if the pid is gone, clean up the state file and socket.
  - **orphans:** the client can die after spawning gsr and before writing the
    state (Ctrl+C, closed terminal; seen once with a portal recording). While
    starting, the client catches SIGINT/SIGTERM/SIGHUP, and any command adopts
    a gsr whose `/proc/<pid>/cmdline` has `-ipc <our socket>` but no state file
    (stopped via the SIGINT fallback if its socket file is gone). `start`
    never deletes the socket of a live recorder.
- **Engine interface:** a small trait (`start(spec)`, `stop`, `set_paused`,
  `save_replay(seconds)`) with the gsr implementation in `src/record/gsr.rs`
  (or similar); `spec` is noshot's own description of the job (target, fps,
  quality, codec, audio sources, cursor, replay length, output path).
- **Targets:**
  - default for `record`: the portal picker (see below), from
    `[record] target = "pick"`; `"focused"` switches the default to direct.
  - monitor: by name (`--output`), or the focused one (`--focused`,
    `hyprland::focused_monitor`); no dialog.
  - replay: `[record] replay_target` = `"focused"` (default), a monitor name,
    or `"pick"`.
  - region: picked in noshot's own overlay (a recording variant of the
    editor: selection only, bar `Record · Cancel`, window snapping included),
    passed as `-region`. Check how gsr interprets region coordinates on
    scaled monitors (logical vs physical) and convert.
  - picker (the `record` default, also `--pick`, and `--window`, which is the
    same picker): `-w portal`, so the portal's picker (Hyprland's
    xdg-desktop-portal-hyprland) chooses a screen or window; a window
    recording follows the window. Show the picker every time by
    default (`-restore-portal-session no`), because a restored session would
    silently reuse the previous window; `[record] portal_restore = false`
    makes restoring an option. Cancelling the picker is a cancel, not an
    error (check how gsr reports it). Check that the portal is installed and
    give a clear error if not.
- **Options menu (the Hub):** logic in `src/record/menu.rs` (pure: layout,
  hit tests, keys, focus order, chip lists), surface and painting in
  `src/record/menu_wl.rs`, vector icons in `src/icons.rs`. It runs inside
  `start`, after the target is checked and before gsr is spawned; the surface
  and the Wayland connection are closed first. The record lock is held while
  it is open, like the picker. The layer surface is sized once to the panel
  plus room below for the tallest chip list plus a shadow margin, transparent
  everywhere else; input outside the panel and the open list counts as
  "outside" (closes the list). That is simpler and more robust than growing
  the surface while a list is open (no resize round trip, no flicker).
  `[style] record` is the record red.
- **Live strip and `record-menu`** (built): the Hub's layer surface code
  (`menu_wl.rs`) shows either panel; `strip.rs` is the pure logic,
  `strip_wl.rs` the painting. Driven by the running recording's state and
  clock files; it pauses via `set-paused` on open and acts on close (resume,
  restore, stay paused, stop). The auto-stop chip rewrites `stop_after` and
  spawns a `__record-timer` only if none is running (found in `/proc`;
  duplicates are harmless anyway). Mic / desktop toggles set the mute of
  noshot's PipeWire sources immediately (see the audio decision).
- **Missing gsr:** a clear error notification ("Recording needs
  gpu-screen-recorder"), nothing else breaks.
- **Config:** a `[record]` section in `noshot.toml`: `dir`
  (`~/Videos/Recordings`), `name_format`, `fps` (60), `codec` (`h264`),
  `quality` (`very_high`), `audio_codec` (`aac`), `cursor` (true), `audio` /
  `mic` defaults (false), `audio_device` (`default_output`), `mic_device`
  (`default_input`), `replay_seconds` (30), `replay_storage` (`ram`), `replay_buffer_dir` (empty = `dir`), and
  `target` (`pick`), `replay_target` (`focused`), `portal_restore` (false),
  replay-only overrides `replay_fps`, `replay_quality`, `replay_codec`, `replay_audio_codec`,
  `replay_cursor`, `replay_audio`, `replay_mic`, `replay_audio_device`, `replay_mic_device`
  (all unset = inherit the normal key; validated like it; precedence: flag > `replay_*` >
  normal key; `Record::for_replay`),
  `binary` (`gpu-screen-recorder`). Keep `noshot.example.toml ==
  Config::default()`. Validate names against gsr's lists where cheap.

## Phases

Each phase: Sonnet agent(s) in worktrees (the user's standing rule: Sonnet
writes the code; the main session plans, reviews, merges), tests + clippy
clean, merged to `main` before the next one starts.

1. **Recording screens and windows.** `record` (toggle) with the portal
   picker as default, `--pick` / `--window`, `--focused`, `--output`,
   `record-stop`, `status`, `--audio`, `--mic`, `--no-cursor`, fps/quality/codec flags,
   `[record]` config, state file, socket control, saved notification, failure
   reporting. Unit-test the gsr command line and the IPC messages (against a
   fake socket); one short real recording, checked with ffprobe.
2. **Order of work after phase 1** (decided 2026-12-03):
   1. **The Hub** options menu (done first; no recording needed). *Done.*
   2. **Pause + `record-pause`** (`set-paused`, state file `paused`), pulled
      forward from the old phase 2 because the live strip needs it. *Done*
      (recorded-time clock in `noshot-record.json`; auto-stop counts
      recorded time).
   3. **Live strip + `record-menu` + PipeWire audio routing.** *Done.*
   4. **Region recording** (the rest of the old phase 2): the overlay's
      recording variant for regions (`--region`). *Done* (see "Facts found while
      building region recording").
3. **Replay.** *Done* (see "Facts found while building replay"). `replay` (toggle; `-r`, `-ro`, `-replay-storage`; target from
   `replay_target`, focused monitor by default),
   `replay-save` (`--seconds` via the socket), notifications with the saved
   clip.
4. **Switch over.** *Done* (2026-12-03). The dotfiles now have a single
   `apps.noshot = ~/.cargo/bin/noshot`; the Lua script (`dotfiles/noshot/`,
   `~/.config/noshot`, `~/.local/bin/noshot`) is deleted; the dotfiles
   installer no longer links a `noshot` command (its environment check warns if
   `noshot` is missing from `$PATH`); wf-recorder and the grim/slurp/satty/
   tesseract notes are gone from the README; the Noctalia plugin runs this
   binary (setting `binary_path`; the config-sync drop-in, satty/editor/OCR
   language/recorder settings, `--delay`, `window --pick` and `last` are gone).
   Final binds:

   | Key | Command |
   |---|---|
   | Print | `region` |
   | SUPER+Print | `screen` |
   | SHIFT+Print | `region --edit` |
   | ALT+Print | `region --instant` |
   | CTRL+Print | `all` |
   | SUPER+SHIFT+S | `region --ocr` |
   | SUPER+SHIFT+A | `region --search` |
   | SUPER+SHIFT+R | `record` (Hub; stops a running recording) |
   | SUPER+SHIFT+ALT+R | `record --region` |
   | SUPER+CTRL+R | `record-menu` (live strip) |
   | SUPER+ALT+R | `record-pause` |
   | SUPER+SHIFT+F12 | `replay` |
   | SUPER+F12 | `replay-save` |

## Later (only if gsr becomes a problem)

A built-in engine behind the same interface: ext-image-copy-capture DMA-BUF
frames → VAAPI (H.264/HEVC/AV1 on the RX 9060 XT), PipeWire audio + AAC via
libfdk-aac, our own fragmented-MP4 writer, replay as a RAM ring of
fragments. Hyprland 0.57 offers the needed protocols (output and toplevel
capture sources, linux-dmabuf). See commit 6581332 for the full design.

## Testing rules

- Recordings contain the user's screen: keep test clips under
  `/tmp/claude-1000/`, a few seconds long, and delete them afterwards. Never
  upload them.
- Never open the overlay in tests (`noshot region`, region recording); use
  the preview test pattern for anything visual.
- Don't leave a recorder running: stop it, then check with
  `pgrep -f '^[g]pu-screen-recorder'` and make sure the state file and socket
  are gone. Don't touch a recording the user started themselves.
