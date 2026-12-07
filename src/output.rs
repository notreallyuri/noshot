//! What happens to a finished capture: saving, the clipboard, notifying.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use wl_clipboard_rs::copy::{MimeType, Options, Source};

/// Hidden subcommand the clipboard server runs as.
pub const SERVE_CLIPBOARD: &str = "__serve-clipboard";
/// Hidden subcommand that shows the "saved" notification and acts on its buttons.
pub const NOTIFY_SAVED: &str = "__notify-saved";

const FALLBACK_FORMAT: &str = "%Y-%m-%d_%H-%M-%S";

/// The current time through `name_format`. A broken pattern falls back
/// instead of taking the capture down (chrono panics on one otherwise).
fn stamp(name_format: &str) -> String {
    use std::fmt::Write as _;
    let now = chrono::Local::now();
    let mut out = String::new();
    if write!(out, "{}", now.format(name_format)).is_ok() && !out.is_empty() && !out.contains('/') {
        return out;
    }
    eprintln!("noshot: name_format {name_format:?} is not usable, using {FALLBACK_FORMAT:?}");
    now.format(FALLBACK_FORMAT).to_string()
}

/// `dir/<name_format>.<ext>`, with a number added if that name is taken. Creates `dir`.
pub fn unique_path(dir: &Path, name_format: &str, ext: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let stamp = stamp(name_format);
    let mut path = dir.join(format!("{stamp}.{ext}"));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!("{stamp}-{n}.{ext}"));
        n += 1;
    }
    Ok(path)
}

/// Write `png` into `dir` under a timestamped name that isn't taken yet.
pub fn save(png: &[u8], dir: &Path, name_format: &str) -> Result<PathBuf> {
    let path = unique_path(dir, name_format, "png")?;
    std::fs::write(&path, png).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

/// Write `png` directly to `path`, creating missing parent directories.
pub fn save_to(png: &[u8], path: &Path) -> Result<PathBuf> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(path, png).with_context(|| format!("writing {}", path.display()))?;
    Ok(path.to_path_buf())
}

/// Put `png` on the clipboard.
///
/// Wayland clipboards are served by the process that set them, for as long
/// as it lives. So, like wl-copy, this hands the data to a detached copy of
/// ourselves that keeps serving pastes until something else is copied. It
/// returns only once that process confirms it owns the clipboard: a "copied"
/// notification is never sent for a copy that didn't happen.
pub fn copy(png: &[u8]) -> Result<()> {
    copy_as(png, "image/png")
}

/// Put the URL on the clipboard as text.
pub fn copy_text(text: &str) -> Result<()> {
    copy_as(text.as_bytes(), "text/plain;charset=utf-8")
}

fn copy_as(data: &[u8], mime: &str) -> Result<()> {
    let exe = std::env::current_exe().context("locating our own executable")?;
    let mut child = Command::new(exe)
        .arg(SERVE_CLIPBOARD)
        .arg(mime)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .current_dir("/")
        // its own process group: it must outlive us, and the bind that started us
        .process_group(0)
        .spawn()
        .context("starting the clipboard server")?;

    child
        .stdin
        .take()
        .expect("piped")
        .write_all(data)
        .context("handing the image to the clipboard server")?;

    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("piped")).read_line(&mut line)?;
    if line.trim() != "ok" {
        let status = child.wait()?;
        bail!("the clipboard server gave up ({status})");
    }
    Ok(())
}

/// Body of the detached clipboard server: own the clipboard, say so, serve.
pub fn serve_clipboard(mime: &str) -> Result<()> {
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data)?;
    let mut opts = Options::new();
    opts.foreground(true);
    // Plain text is offered under every standard text type (text/plain,
    // UTF8_STRING, STRING, TEXT, ...), not just one.
    let kind = if mime.starts_with("text/") {
        MimeType::Text
    } else {
        MimeType::Specific(mime.to_string())
    };
    let prepared = opts
        .prepare_copy(Source::Bytes(data.into_boxed_slice()), kind)
        .context("taking the clipboard")?;
    let mut out = std::io::stdout();
    writeln!(out, "ok")?;
    out.flush()?;
    prepared.serve().context("serving the clipboard")?;
    Ok(())
}

/// Ask where to save through the desktop's file chooser (the xdg portal),
/// starting in `dir` with a timestamped name filled in. None if cancelled.
pub fn save_as(png: &[u8], dir: &Path, name_format: &str) -> Result<Option<PathBuf>> {
    let _ = std::fs::create_dir_all(dir);
    let chosen = rfd::FileDialog::new()
        .set_title("Save screenshot")
        .set_directory(dir)
        .set_file_name(format!("{}.png", stamp(name_format)))
        .add_filter("PNG image", &["png"])
        .save_file();
    let Some(mut path) = chosen else {
        return Ok(None);
    };
    if path.extension().is_none() {
        path.set_extension("png");
    }
    std::fs::write(&path, png).with_context(|| format!("writing {}", path.display()))?;
    Ok(Some(path))
}

/// Show the "saved" notification from a detached helper, so its buttons
/// keep working after this capture has exited.
pub fn notify_saved(summary: &str, path: &Path) {
    let spawned = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg(NOTIFY_SAVED)
            .arg(summary)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .current_dir("/")
            .process_group(0)
            .spawn()
    });
    if let Err(e) = spawned {
        eprintln!("noshot: notification helper failed to start: {e}");
        notify(summary, &shorten(path), Some(path));
    }
}

/// Body of the helper: show the notification, wait for a button.
pub fn run_notify_saved(summary: &str, path: &Path) -> Result<()> {
    let Some(file) = path.to_str() else {
        return Ok(());
    };
    // some daemons keep the popup in their history and never report it
    // closed; don't linger forever waiting on a button nobody will press
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(600));
        std::process::exit(0);
    });
    let mut n = notify_rust::Notification::new();
    n.appname("noshot").summary(summary).body(&shorten(path));
    // a picture is its own icon; anything else (a recording) gets a generic one
    if is_image(path) {
        n.icon(file).image_path(file);
    } else {
        n.icon("video-x-generic");
    }
    n.action("open", "Open")
        .action("folder", "Show in folder")
        .action("delete", "Delete");
    let handle = n.show().context("showing the notification")?;
    handle.wait_for_action(|action| match action {
        "open" => detach(Command::new("xdg-open").arg(path)),
        "folder" => show_in_folder(path),
        "delete" => {
            if let Err(e) = std::fs::remove_file(path) {
                notify_error(&format!("Couldn't delete {}: {e}", shorten(path)));
            }
        }
        _ => {}
    });
    Ok(())
}

fn is_image(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
    )
}

/// Start a program and let it run on without us.
fn detach(cmd: &mut Command) {
    let _ = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
}

/// Open the file manager with the file selected (org.freedesktop.FileManager1),
/// or just its folder when no file manager offers that.
fn show_in_folder(path: &Path) {
    let uri = file_uri(path);
    let shown = Command::new("busctl")
        .args([
            "--user",
            "call",
            "org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
        ])
        .args([
            "org.freedesktop.FileManager1",
            "ShowItems",
            "ass",
            "1",
            &uri,
            "",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !shown && let Some(dir) = path.parent() {
        detach(Command::new("xdg-open").arg(dir));
    }
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_encoded_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(b as char)
            }
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri
}

pub fn notify(summary: &str, body: &str, image: Option<&Path>) {
    let mut n = notify_rust::Notification::new();
    n.appname("noshot").summary(summary).body(body);
    if let Some(path) = image.and_then(|p| p.to_str()) {
        n.icon(path).image_path(path);
    }
    if let Err(e) = n.show() {
        eprintln!("noshot: notification failed: {e}");
    }
}

pub fn notify_error(body: &str) {
    notify_error_as("Screenshot failed", body);
}

pub fn notify_error_as(summary: &str, body: &str) {
    let mut n = notify_rust::Notification::new();
    n.appname("noshot")
        .summary(summary)
        .body(body)
        .urgency(notify_rust::Urgency::Critical);
    let _ = n.show();
}

fn shorten_with(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home.filter(|h| !h.as_os_str().is_empty())
        && let Ok(rest) = path.strip_prefix(home)
    {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

/// `~/Pictures/Screenshots` written short, for notifications.
pub fn shorten(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    shorten_with(path, home.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shorten_respects_path_boundaries() {
        let home = Some(Path::new("/home/yuri"));
        assert_eq!(
            shorten_with(Path::new("/home/yuri/Pictures/a.png"), home),
            "~/Pictures/a.png"
        );
        assert_eq!(shorten_with(Path::new("/home/yuri"), home), "~");
        assert_eq!(
            shorten_with(Path::new("/home/yuri2/a.png"), home),
            "/home/yuri2/a.png"
        );
        assert_eq!(
            shorten_with(Path::new("/home/yuri/a.png"), Some(Path::new(""))),
            "/home/yuri/a.png"
        );
        assert_eq!(
            shorten_with(Path::new("/tmp/a.png"), None),
            "/tmp/a.png"
        );
    }

    #[test]
    fn save_to_creates_parents_and_writes() {
        let base = std::env::temp_dir().join(format!("noshot-save-to-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let target = base.join("nested/dir/shot.png");
        let saved = save_to(b"PNG", &target).unwrap();
        assert_eq!(saved, target);
        assert_eq!(std::fs::read(&target).unwrap(), b"PNG");
        let _ = std::fs::remove_dir_all(&base);
    }
}
