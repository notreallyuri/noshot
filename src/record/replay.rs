//! Replay clips: where gsr's disk buffer lives, and moving a saved clip into
//! the clip directory under a `name_format` name.
//!
//! gsr (`-replay-storage disk`) keeps its buffer in the `-o` directory, in a
//! folder `gsr-replay-<start time>.gsr` that holds the segment files. It
//! deletes the folder on a clean stop; a crash or kill leaves it behind. The
//! clip a save writes (`Replay_<time>.mp4`) lands in the same `-o` directory.

use std::fs::{self, File};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::output;

/// A leftover buffer folder of gsr: a directory named `gsr-replay*.gsr`.
pub fn is_leftover_buffer(name: &str, is_dir: bool) -> bool {
    is_dir && name.starts_with("gsr-replay") && name.ends_with(".gsr")
}

/// Delete leftover buffer folders in `dir` (nothing else), returning how many.
/// Only call this when no recorder is running.
pub fn clear_leftovers(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for e in entries.flatten() {
        // file_type() does not follow symlinks: a link named like a buffer is left alone
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
        let name = e.file_name();
        if is_leftover_buffer(&name.to_string_lossy(), is_dir) && fs::remove_dir_all(e.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Move `src` to `dst` (which must not exist): a rename, or across
/// filesystems a copy that is flushed to disk before the original goes. On
/// failure `src` is untouched and no partial `dst` is left.
pub fn move_file(src: &Path, dst: &Path) -> Result<()> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let copied = (|| -> Result<()> {
        fs::copy(src, dst).with_context(|| format!("copying to {}", dst.display()))?;
        File::open(dst)?.sync_all().context("flushing the copy")?;
        Ok(())
    })();
    if let Err(e) = copied {
        let _ = fs::remove_file(dst);
        return Err(e);
    }
    fs::remove_file(src).with_context(|| format!("removing {}", src.display()))?;
    Ok(())
}

/// Give a clip gsr wrote its final place: `dir/<name_format>.mp4`, unique.
/// Returns the clip's path and, if it could not be moved, why: the clip is
/// then still where gsr wrote it.
pub fn place_clip(clip: &Path, dir: &Path, name_format: &str) -> (PathBuf, Option<String>) {
    let moved = output::unique_path(dir, name_format, "mp4").and_then(|dst| {
        move_file(clip, &dst)?;
        Ok(dst)
    });
    match moved {
        Ok(dst) => (dst, None),
        Err(e) => (clip.to_path_buf(), Some(format!("{e:#}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("noshot-replay-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn leftover_matcher_is_exact() {
        assert!(is_leftover_buffer("gsr-replay-2026-12-03_15-04-39.gsr", true));
        assert!(is_leftover_buffer("gsr-replay.gsr", true));
        assert!(!is_leftover_buffer("gsr-replay-2026.gsr", false));
        assert!(!is_leftover_buffer("gsr-replay-2026", true));
        assert!(!is_leftover_buffer("my-gsr-replay-1.gsr", true));
        assert!(!is_leftover_buffer("Replay_2026.mp4", true));
        assert!(!is_leftover_buffer("gsr-replay-1.gsr.bak", true));
    }

    #[test]
    fn clear_leftovers_removes_only_buffer_dirs() {
        let d = tmp("clear");
        fs::create_dir_all(d.join("gsr-replay-1.gsr")).unwrap();
        fs::write(d.join("gsr-replay-1.gsr/Replay_0.gsr"), b"x").unwrap();
        fs::create_dir_all(d.join("gsr-replay-2.gsr")).unwrap();
        fs::create_dir_all(d.join("holiday")).unwrap();
        fs::write(d.join("gsr-replay-3.gsr"), b"a file, not a folder").unwrap();
        fs::write(d.join("clip.mp4"), b"x").unwrap();
        assert_eq!(clear_leftovers(&d), 2);
        let mut left: Vec<_> = fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["clip.mp4", "gsr-replay-3.gsr", "holiday"]);
        assert_eq!(clear_leftovers(&d.join("missing")), 0);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn place_clip_moves_and_never_overwrites() {
        let d = tmp("place");
        let buf = d.join("buf");
        let clips = d.join("clips");
        fs::create_dir_all(&buf).unwrap();
        let mut got = Vec::new();
        for i in 0..2 {
            let src = buf.join(format!("Replay_{i}.mp4"));
            fs::write(&src, format!("clip{i}")).unwrap();
            let (dst, warn) = place_clip(&src, &clips, "fixed");
            assert!(warn.is_none(), "{warn:?}");
            assert!(!src.exists());
            got.push(dst);
        }
        assert_eq!(got[0], clips.join("fixed.mp4"));
        assert_eq!(got[1], clips.join("fixed-1.mp4"));
        assert_eq!(fs::read_to_string(&got[0]).unwrap(), "clip0");
        assert_eq!(fs::read_to_string(&got[1]).unwrap(), "clip1");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn place_clip_keeps_the_clip_when_the_move_fails() {
        let d = tmp("fail");
        let src = d.join("Replay_0.mp4");
        fs::write(&src, b"clip").unwrap();
        // the target "directory" is a file, so it cannot be created
        let blocker = d.join("blocker");
        fs::write(&blocker, b"x").unwrap();
        let (path, warn) = place_clip(&src, &blocker.join("sub"), "n");
        assert_eq!(path, src);
        assert!(warn.is_some());
        assert_eq!(fs::read(&src).unwrap(), b"clip");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn move_file_failure_leaves_source_and_no_target() {
        let d = tmp("mv");
        let src = d.join("a.mp4");
        fs::write(&src, b"x").unwrap();
        // a missing target directory fails both rename and copy
        assert!(move_file(&src, &d.join("nodir/b.mp4")).is_err());
        assert!(src.exists() && !d.join("nodir").exists());
        let _ = fs::remove_dir_all(d);
    }
}
