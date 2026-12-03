//! Reverse image search: put the capture on a temporary image host, then open
//! Google Lens (or whatever `lens_url` says) on the resulting URL.

use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};

use crate::config::{Host, Search};

/// Percent-encode everything but the RFC 3986 unreserved characters.
pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The first http(s) URL in a host's reply (they answer with bare text, or
/// with a bit of HTML or JSON around it).
pub fn extract_url(reply: &str) -> Option<String> {
    let start = reply
        .find("https://")
        .into_iter()
        .chain(reply.find("http://"))
        .min()?;
    let url: String = reply[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>'))
        .collect();
    // "http://" or "https://" alone is not a URL
    (url.split_once("://")
        .is_some_and(|(_, rest)| !rest.is_empty()))
    .then_some(url)
}

/// A multipart/form-data body: the extra text `fields` first, then the file.
pub fn multipart_body(
    boundary: &str,
    field: &str,
    filename: &str,
    data: &[u8],
    fields: &BTreeMap<String, String>,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(data.len() + 512);
    for (name, value) in fields {
        let part = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"\r\n\r\n{value}\r\n",
            quote(name)
        );
        body.extend_from_slice(part.as_bytes());
    }
    let head = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: image/png\r\n\r\n",
        quote(field),
        quote(filename)
    );
    body.extend_from_slice(head.as_bytes());
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

fn quote(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\r', '\n'], " ")
}

fn boundary() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("----noshot{nanos:x}{:x}", std::process::id())
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(concat!("noshot/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(120)))
        // read the host's own explanation instead of a bare "status 412"
        .http_status_as_error(false)
        .build()
        .into()
}

/// Upload to one host; the image URL it answers with.
fn upload_to(agent: &ureq::Agent, host: &Host, png: &[u8]) -> Result<String> {
    let boundary = boundary();
    let body = multipart_body(&boundary, &host.field, "noshot.png", png, &host.fields);
    let mut resp = agent
        .post(&host.url)
        .content_type(format!("multipart/form-data; boundary={boundary}"))
        .send(&body[..])
        .map_err(|e| anyhow!("{e}"))?;
    let status = resp.status();
    let text = resp.body_mut().read_to_string().unwrap_or_default();
    if status.is_success()
        && let Some(url) = extract_url(&text)
    {
        return Ok(url);
    }
    let text = text.trim();
    if !status.is_success() {
        bail!(
            "HTTP {}{}",
            status.as_u16(),
            if text.is_empty() {
                String::new()
            } else {
                format!(": {}", clip(text))
            }
        );
    }
    bail!(
        "{}",
        if text.is_empty() {
            "the host returned nothing".into()
        } else {
            clip(text)
        }
    )
}

fn clip(s: &str) -> String {
    let line = s.lines().next().unwrap_or("");
    match line.char_indices().nth(200) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_string(),
    }
}

/// Try each host in order until one returns a URL.
pub fn upload(png: &[u8], hosts: &[Host]) -> Result<String> {
    if hosts.is_empty() {
        bail!("no upload hosts configured");
    }
    let agent = agent();
    let mut failures = Vec::new();
    for host in hosts {
        match upload_to(&agent, host, png) {
            Ok(url) => return Ok(url),
            Err(e) => {
                eprintln!("noshot: upload to {} failed: {e:#}", host.url);
                failures.push(format!("{}: {e:#}", host.url));
            }
        }
    }
    bail!("{}", failures.join("\n"))
}

/// Where the search engine looks at `image_url`.
pub fn lens_link(lens_url: &str, image_url: &str) -> String {
    format!("{lens_url}{}", urlencode(image_url))
}

/// Open `url` in the configured browser (it may carry arguments, e.g.
/// `flatpak run org.mozilla.firefox`), or xdg-open when none is set. It runs
/// on its own and we don't wait for it.
pub fn open_browser(browser: &str, url: &str) -> Result<()> {
    let mut words = browser.split_whitespace();
    let program = words.next().unwrap_or("xdg-open");
    Command::new(program)
        .args(words)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir("/")
        .process_group(0)
        .spawn()
        .map(drop)
        .with_context(|| format!("starting {program}"))
}

/// Upload, open the search, and return the image URL.
pub fn run(png: &[u8], cfg: &Search) -> Result<String> {
    let url = upload(png, &cfg.hosts).context("upload failed")?;
    open_browser(&cfg.browser, &lens_link(&cfg.lens_url, &url))?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn encodes_urls() {
        assert_eq!(
            urlencode("https://a.b/c d.png?x=1&y"),
            "https%3A%2F%2Fa.b%2Fc%20d.png%3Fx%3D1%26y"
        );
        assert_eq!(urlencode("AZaz09-._~"), "AZaz09-._~");
        assert_eq!(urlencode("é"), "%C3%A9");
    }

    #[test]
    fn finds_urls_in_replies() {
        assert_eq!(
            extract_url("https://litter.catbox.moe/abc.png\n").as_deref(),
            Some("https://litter.catbox.moe/abc.png")
        );
        assert_eq!(
            extract_url("{\"url\":\"http://x.y/z.png\"}").as_deref(),
            Some("http://x.y/z.png")
        );
        assert_eq!(
            extract_url("<a href='https://x.y/1'>x</a>").as_deref(),
            Some("https://x.y/1")
        );
        assert_eq!(extract_url("Error: file too large"), None);
        assert_eq!(extract_url("see https://"), None);
        assert_eq!(extract_url(""), None);
    }

    #[test]
    fn builds_multipart() {
        let mut fields = BTreeMap::new();
        fields.insert("reqtype".to_string(), "fileupload".to_string());
        let body = multipart_body("B", "fileToUpload", "a\"b.png", &[0, 255, 10], &fields);
        let mut expected = Vec::new();
        expected.extend_from_slice(
            b"--B\r\nContent-Disposition: form-data; name=\"reqtype\"\r\n\r\nfileupload\r\n",
        );
        expected.extend_from_slice(
            b"--B\r\nContent-Disposition: form-data; name=\"fileToUpload\"; filename=\"a\\\"b.png\"\r\nContent-Type: image/png\r\n\r\n",
        );
        expected.extend_from_slice(&[0, 255, 10]);
        expected.extend_from_slice(b"\r\n--B--\r\n");
        assert_eq!(body, expected);
    }

    #[test]
    fn builds_lens_link() {
        assert_eq!(
            lens_link(
                "https://lens.google.com/uploadbyurl?url=",
                "https://h/a.png"
            ),
            "https://lens.google.com/uploadbyurl?url=https%3A%2F%2Fh%2Fa.png"
        );
    }

    /// One-shot local HTTP server answering with `status` and `reply`; returns
    /// its address and a handle yielding the raw request.
    fn serve_once(
        status: &'static str,
        reply: &'static str,
    ) -> (String, std::thread::JoinHandle<Vec<u8>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = sock.read(&mut buf).unwrap();
                req.extend_from_slice(&buf[..n]);
                // headers, then the whole body per Content-Length
                if let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&req[..end]).to_lowercase();
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if req.len() >= end + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            );
            sock.write_all(resp.as_bytes()).unwrap();
            req
        });
        (format!("http://{addr}/api"), handle)
    }

    fn host(url: String) -> Host {
        Host {
            url,
            field: "fileToUpload".into(),
            fields: BTreeMap::from([("time".to_string(), "24h".to_string())]),
        }
    }

    #[test]
    fn falls_back_to_the_next_host() {
        let (bad, bad_req) = serve_once("500 Internal Server Error", "boom");
        let (good, good_req) = serve_once("200 OK", "https://files.example/x.png\n");
        let url = upload(b"PNGDATA", &[host(bad), host(good)]).unwrap();
        assert_eq!(url, "https://files.example/x.png");
        let req = String::from_utf8_lossy(&good_req.join().unwrap()).to_string();
        assert!(req.to_lowercase().contains("user-agent: noshot/"));
        assert!(req.contains("multipart/form-data; boundary="));
        assert!(req.contains("name=\"time\"") && req.contains("PNGDATA"));
        bad_req.join().unwrap();
    }

    #[test]
    fn reports_every_failure() {
        let (a, ra) = serve_once("412 Precondition Failed", "too big");
        let err = upload(b"x", &[host(a)]).unwrap_err().to_string();
        assert!(err.contains("HTTP 412") && err.contains("too big"), "{err}");
        ra.join().unwrap();
        assert!(upload(b"x", &[]).is_err());
    }
}
