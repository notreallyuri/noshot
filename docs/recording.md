# Recording: plan

Planned on 2026-12-03, to be built in later sessions. This file is the brief:
read it together with CLAUDE.md before starting a phase.

## Goal

Built-in screen recording and an instant-replay buffer in this binary, with
everything the Lua script does today, so the Lua script and
gpu-screen-recorder / wf-recorder can be dropped.

## Decisions already made (by the user)

- **No outside programs at runtime.** System *libraries* are fine: libva
  (hardware encoding), libpipewire (audio), libgbm, libfdk-aac/libopus, the
  way libxkbcommon already is. Do not run ffmpeg, gpu-screen-recorder, etc.
  ffmpeg's libraries are also out (bindings lag behind ffmpeg 9.1, and the
  dependency is heavy).
- **Default output: H.264 in MP4** (plays everywhere). HEVC and AV1 are
  config options; the GPU encodes all three.
- **Full parity, in phases.** Each phase is usable on its own. Until the last
  phase, the Lua script + gpu-screen-recorder keep doing whatever isn't
  ported yet.

## What exists today (Lua, `~/projects/dotfiles/noshot/noshot/record.lua`)

- Commands: `record` (toggle), `record-stop`, `record-pause`, `replay`
  (toggle the RAM buffer), `replay-save`, `status` (JSON for a bar).
- Flags: `--audio` (desktop), `--mic`, both together mixed; `--region`
  (slurp), `--window` (`--pick` or focused), `--output=DP-1`, `--no-cursor`
  (cursor is on by default), `--fps=60`, `--quality=very_high`, `--seconds=N`
  (replay length, default `replay_seconds`).
- Output in `video_dir` (`~/Videos/Recordings`) with `name_format`; stop
  notification with actions (open via `viewer`).
- **Compatibility contract, must keep:** the Noctalia plugin
  (`~/projects/dotfiles/nothings/noctalia/noshot/service.luau`) reads
  `$XDG_RUNTIME_DIR/noshot-record.state`: `key=value` lines `pid`, `comm`,
  `backend`, `mode` (`record` | `replay`), `file`, `start` (epoch seconds),
  `paused` (`0`/`1`). It treats the recording as over when `/proc/<pid>` is
  gone. `noshot status` prints
  `{"recording":bool,"mode":"","paused":bool,"elapsed":"MM:SS","file":"","text":""}`.
  Keybinds run `noshot record`, `record --audio --mic`, `record-pause`,
  `replay`, `replay-save` (Lua `apps.noshot` in `hypr/config/keybinds.lua`).

## Machine facts (checked 2026-12-03)

- GPU: AMD RX 9060 XT (RDNA4, radeonsi, Mesa 26.3). VAAPI encode entrypoints:
  H.264 (CB/Main/High), HEVC Main/Main10, AV1 Profile0.
- Hyprland 0.57.2 offers `ext_image_copy_capture_manager_v1`,
  `ext_output_image_capture_source_manager_v1`,
  `ext_foreign_toplevel_image_capture_source_manager_v1`,
  `hyprland_toplevel_export_manager_v1`, `zwlr_screencopy_manager_v1`,
  `zwp_linux_dmabuf_v1`, `wp_linux_drm_syncobj_manager_v1`.
- Installed: pipewire 1.6, libva 2.24, libfdk-aac, opus, ffmpeg 9.1 (ffprobe
  is fine for *tests*, never at runtime).

## Architecture

- **Capture:** `ext-image-copy-capture-v1` into GPU buffers (DMA-BUF,
  allocated with GBM on the render node, format and modifier picked from the
  session's constraints / dmabuf feedback). Source: an output, or a toplevel
  for window recording (works when the window is covered or moved). Cursor via
  the session's paint-cursors option. Frames arrive on damage: write
  variable frame rate with real timestamps, capped at `fps`.
- **Encode:** VAAPI. Import each DMA-BUF as a VA surface (DRM PRIME 2),
  convert BGRX→NV12 (and crop for region recording) with VA video
  processing, encode H.264/HEVC/AV1. Candidate crates: `cros-libva` (VA
  bindings) and `cros-codecs` (has VAAPI encoders); the spike decides whether
  they fit or a thin hand-written encoder is simpler. Rate control: constant
  quality (CQP/ICQ) mapped from `quality` presets. Keyframe every ~1 s (replay
  needs it).
- **Audio:** PipeWire (`pipewire` crate): default sink monitor for `--audio`,
  default source for `--mic`, mixed in-process (sum + clamp) into one track;
  device names configurable. Encode AAC-LC with libfdk-aac (system library);
  Opus as an option. Timestamps on CLOCK_MONOTONIC like the frames, for sync.
- **Container:** fragmented MP4 written by our own small muxer module
  (ftyp/moov with avcC/hvcC/av1C + esds/dOps, then moof+mdat per ~1 s
  fragment). Fragmented so a crash still leaves a playable file and so replay
  saving is just "write the buffered fragments". Unit-test the boxes; check
  real files with ffprobe in tests.
- **Process model:** `noshot record …` is a client. It talks to a recorder
  daemon over `$XDG_RUNTIME_DIR/noshot-record.sock`; if none is running, it
  starts one (`noshot __recorder`, re-exec of `current_exe`, own process
  group, like the other helpers) and waits for "started". `record-stop`,
  `record-pause`, `replay`, `replay-save`, `status` are socket commands. The
  daemon writes the compat state file (`comm=noshot`, `backend=noshot`) and
  removes it on exit. Screenshots keep working while recording (separate
  lock); the overlay will show up in the recording, which is acceptable.
- **Replay:** the daemon encodes continuously into a RAM ring of encoded
  fragments covering at least `replay_seconds`; `replay-save` writes from the
  first keyframe inside the window.
- **Config:** a `[record]` section in `noshot.toml` (`dir`, `name_format`,
  `fps`, `codec`, `quality`, `cursor`, `audio`, `mic`, `audio_device`,
  `mic_device`, `audio_codec`, `replay_seconds`), keeping
  `noshot.example.toml == Config::default()`.

## Phases

Each phase: Sonnet agent(s) in worktrees (see the user's standing rule: Sonnet
writes the code; the main session plans, reviews, merges), tests + clippy
clean, merged to `main` before the next one starts.

0. **Spike (gate).** Hidden subcommand or example: record DP-1 for 10 s via
   ext-image-copy-capture → DMA-BUF → VAAPI H.264 → raw `.h264` (or a first
   MP4). Measure CPU use at 1440p60 and check the file with ffprobe and by
   viewing extracted frames. Settle: GBM allocation and modifiers, BGRX→NV12
   path (VPP vs. encoder-side conversion), `cros-libva`/`cros-codecs` vs.
   hand-written, how to pick a window (toplevel source vs.
   `hyprland_toplevel_export` by window address). **Gate:** smooth 1440p60
   with low CPU. If DMA-BUF capture or VA import doesn't work, report options
   before going on (e.g. wlr-screencopy with DMA-BUF).
1. **Monitor recording, video only.** Daemon + socket, `record` /
   `record-stop` / `status`, `--output`, cursor, fps, quality, codec, fMP4
   muxer, compat state file, "saved" notification with the existing actions.
2. **Audio.** Desktop, mic, mixed; AAC (fdk-aac), Opus option; A/V sync
   checked on a real clip (e.g. a clap or a test tone).
3. **Region, window, pause.** Region picked in noshot's own overlay (a
   recording variant of the editor: selection only, bar `Record · Cancel`,
   window snapping included); window by click; pause/resume shifting
   timestamps.
4. **Replay buffer.** `replay` toggle, `replay-save`, `--seconds`.
5. **Switch over.** Point the record/replay keybinds at this binary (or have
   the Lua script forward them like screenshots), update the Noctalia plugin
   (its bundled `bin/noshot.lua`, settings that still mention satty/editor,
   README), remove the Lua recorder and the gpu-screen-recorder/wf-recorder
   dependency, update CLAUDE.md.

## Testing rules

- Recordings contain the user's screen: keep test clips under
  `/tmp/claude-1000/`, short, and delete them afterwards. Never upload them.
- Never open the overlay in tests (`noshot region`, region recording);
  use the preview test pattern for anything visual.
- Don't leave a recorder daemon running: stop it, then check with
  `pgrep -f '[_]_recorder'`.

## Open risks

- VA encode from imported RGB DMA-BUFs on radeonsi (modifiers, VPP support).
- Maturity of Hyprland's ext-image-copy-capture (damage, toplevel sources).
- `fdk-aac` / `pipewire` crate APIs and versions.
- A/V sync and drift on long recordings.
