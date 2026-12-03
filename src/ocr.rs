//! Text recognition with PaddleOCR (PP-OCRv5): a DB text detector and a Latin
//! CTC recognizer, both ONNX models run by the pure-Rust `rten` engine. The
//! pipeline around them (preprocessing, box extraction, line ordering, CTC
//! decoding) is implemented here. The model files are fetched once into a
//! cache directory and checked against pinned SHA-256 hashes, so nothing
//! external is needed at runtime.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use rten_tensor::Tensor;
use rten_tensor::prelude::*;
use sha2::{Digest, Sha256};

use crate::config::Ocr;
use crate::image::Image;

const BASE_URL: &str = "https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0";

/// A model file: name in the cache, path under `BASE_URL`, pinned hash, size in bytes.
pub struct Model {
    pub name: &'static str,
    pub path: &'static str,
    pub sha256: &'static str,
    pub size: u64,
}

/// PP-OCRv5 text detection (DB), ONNX export hosted by RapidOCR.
pub const DETECTION: Model = Model {
    name: "ppocrv5_det_mobile.onnx",
    path: "onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx",
    sha256: "4d97c44a20d30a81aad087d6a396b08f786c4635742afc391f6621f5c6ae78ae",
    size: 4_819_576,
};

/// PP-OCRv5 Latin text recognition (CTC): English, Portuguese and the other
/// Latin-script languages, accents included.
pub const RECOGNITION: Model = Model {
    name: "ppocrv5_latin_rec_mobile.onnx",
    path: "onnx/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile.onnx",
    sha256: "b20bd37c168a570f583afbc8cd7925603890efbcdc000a59e22c269d160b5f5a",
    size: 7_904_513,
};

/// The recognizer's character list, one per line.
pub const DICT: Model = Model {
    name: "ppocrv5_latin_dict.txt",
    path: "paddle/PP-OCRv5/rec/latin_PP-OCRv5_rec_mobile/ppocrv5_latin_dict.txt",
    sha256: "3c0a8a79b612653c25f765271714f71281e4e955962c153e272b7b8c1d2b13ff",
    size: 1_634,
};

/// Where the models live: the configured directory, else `$XDG_CACHE_HOME/noshot`,
/// else `~/.cache/noshot`.
pub fn models_dir(cfg: &Ocr, xdg_cache: Option<&str>, home: Option<&str>) -> Result<PathBuf> {
    if !cfg.models_dir.trim().is_empty() {
        return Ok(crate::config::expand(&cfg.models_dir));
    }
    match (
        xdg_cache.filter(|s| !s.is_empty()),
        home.filter(|s| !s.is_empty()),
    ) {
        (Some(x), _) => Ok(Path::new(x).join("noshot")),
        (None, Some(h)) => Ok(Path::new(h).join(".cache/noshot")),
        _ => bail!("cannot find a cache directory: neither XDG_CACHE_HOME nor HOME is set"),
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn hash_matches(data: &[u8], expected: &str) -> bool {
    sha256_hex(data).eq_ignore_ascii_case(expected)
}

fn download(model: &Model) -> Result<Vec<u8>> {
    let url = format!("{BASE_URL}/{}", model.path);
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .user_agent(concat!("noshot/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(300)))
        .build()
        .into();
    let mut resp = agent
        .get(&url)
        .call()
        .map_err(|e| anyhow!("could not download the OCR model {url} (offline?): {e}"))?;
    let mut data = Vec::with_capacity(model.size as usize);
    resp.body_mut()
        .as_reader()
        .take(model.size + 1024 * 1024)
        .read_to_end(&mut data)
        .with_context(|| format!("downloading {url}"))?;
    if !hash_matches(&data, model.sha256) {
        bail!("{url} does not match its pinned SHA-256; refusing to use it");
    }
    Ok(data)
}

/// The cached file, fetched (atomically) if it is missing or fails its hash.
/// `fetching` runs before each download, to tell the user.
fn ensure(dir: &Path, model: &Model, fetching: &mut dyn FnMut()) -> Result<PathBuf> {
    let path = dir.join(model.name);
    if let Ok(data) = std::fs::read(&path)
        && hash_matches(&data, model.sha256)
    {
        return Ok(path);
    }
    fetching();
    let data = download(model)?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(format!(".{}.{}.part", model.name, std::process::id()));
    std::fs::write(&tmp, &data).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("installing {}", path.display()))?;
    Ok(path)
}

/// A one-line preview for the notification, at most `max` characters.
pub fn preview(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &flat[..i]),
        None => flat,
    }
}

// ---- pure pipeline parts -------------------------------------------------

/// An axis-aligned box in image pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Quad {
    fn w(&self) -> f32 {
        self.x1 - self.x0
    }
    fn h(&self) -> f32 {
        self.y1 - self.y0
    }
    fn cy(&self) -> f32 {
        (self.y0 + self.y1) / 2.0
    }
}

/// The recognizer's labels: index 0 is the CTC blank, then the dictionary,
/// then a trailing space.
pub fn charset(dict: &str) -> Vec<String> {
    let mut v = vec![String::new()];
    v.extend(dict.lines().map(|l| l.trim_end_matches('\r').to_string()));
    v.push(" ".to_string());
    v
}

/// Greedy CTC decoding of `[steps, classes]` scores: best class per step,
/// repeats collapsed, blanks dropped. Returns the text and its mean confidence.
pub fn ctc_decode(scores: &[f32], classes: usize, charset: &[String]) -> (String, f32) {
    let mut text = String::new();
    let (mut prev, mut conf, mut n) = (usize::MAX, 0.0f32, 0u32);
    for step in scores.chunks_exact(classes) {
        let (best, &p) = step
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .unwrap_or((0, &0.0));
        if best != 0
            && best != prev
            && let Some(c) = charset.get(best)
        {
            text.push_str(c);
            conf += p;
            n += 1;
        }
        prev = best;
    }
    (text, if n == 0 { 0.0 } else { conf / n as f32 })
}

/// Reading order: rows top to bottom (boxes whose vertical centres fall within
/// half a line height share a row), each row left to right. Returns indices
/// grouped by row.
pub fn order_rows(boxes: &[Quad]) -> Vec<Vec<usize>> {
    let mut idx: Vec<usize> = (0..boxes.len()).collect();
    idx.sort_by(|&a, &b| boxes[a].cy().total_cmp(&boxes[b].cy()));
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for i in idx {
        match rows.last_mut() {
            Some(row)
                if {
                    let first = &boxes[row[0]];
                    (boxes[i].cy() - first.cy()).abs() < first.h().min(boxes[i].h()) / 2.0
                } =>
            {
                row.push(i)
            }
            _ => rows.push(vec![i]),
        }
    }
    for row in &mut rows {
        row.sort_by(|&a, &b| boxes[a].x0.total_cmp(&boxes[b].x0));
    }
    rows
}

/// Boxes of the connected regions of `prob > thresh`, grown by the DB "unclip"
/// distance (the map holds shrunken text regions), mapped to image pixels by
/// `scale` and clamped to `(w, h)`. Regions that are tiny or have a low mean
/// score are dropped.
pub fn find_boxes(
    prob: &[f32],
    pw: usize,
    ph: usize,
    scale: (f32, f32),
    offset: (f32, f32),
    size: (f32, f32),
) -> Vec<Quad> {
    const THRESH: f32 = 0.3;
    const BOX_THRESH: f32 = 0.5;
    const UNCLIP: f32 = 1.6;
    let mut seen = vec![false; pw * ph];
    let mut out = Vec::new();
    let mut stack = Vec::new();
    for start in 0..pw * ph {
        if seen[start] || prob[start] <= THRESH {
            continue;
        }
        seen[start] = true;
        stack.push(start);
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
        let (mut sum, mut count) = (0.0f32, 0u32);
        while let Some(p) = stack.pop() {
            let (x, y) = (p % pw, p / pw);
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
            sum += prob[p];
            count += 1;
            for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                if nx < 0 || ny < 0 || nx >= pw as i32 || ny >= ph as i32 {
                    continue;
                }
                let n = ny as usize * pw + nx as usize;
                if !seen[n] && prob[n] > THRESH {
                    seen[n] = true;
                    stack.push(n);
                }
            }
        }
        let (bw, bh) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32);
        if bw.min(bh) < 3.0 || sum / (count as f32) < BOX_THRESH {
            continue;
        }
        let d = bw * bh * UNCLIP / (2.0 * (bw + bh));
        let q = Quad {
            x0: ((x0 as f32 - d) * scale.0 + offset.0).max(0.0),
            y0: ((y0 as f32 - d) * scale.1 + offset.1).max(0.0),
            x1: ((x1 as f32 + 1.0 + d) * scale.0 + offset.0).min(size.0),
            y1: ((y1 as f32 + 1.0 + d) * scale.1 + offset.1).min(size.1),
        };
        if q.w() >= 3.0 && q.h() >= 3.0 {
            out.push(q);
        }
    }
    out
}

/// Bilinear resize of a B,G,R,A image region to `dw`x`dh`, into a planar f32
/// tensor `[1, 3, dh, dw]` normalized as `(v/255 - mean) / std` per channel
/// (channels stay in the capture's B,G,R order, which is what Paddle expects).
fn to_tensor(
    img: &Image,
    region: Quad,
    dw: usize,
    dh: usize,
    mean: [f32; 3],
    std: [f32; 3],
) -> Tensor<f32> {
    let (sw, sh) = (img.width as usize, img.height as usize);
    // a region reaching past the image repeats the edge pixels
    let (rx, ry) = (region.x0, region.y0);
    let (rw, rh) = ((region.x1 - rx).max(1.0), (region.y1 - ry).max(1.0));
    let mut data = vec![0.0f32; 3 * dw * dh];
    let px = |x: usize, y: usize, c: usize| img.data[(y * sw + x) * 4 + c] as f32;
    for y in 0..dh {
        let fy = (ry + (y as f32 + 0.5) * rh / dh as f32 - 0.5).clamp(0.0, sh as f32 - 1.0);
        let (y0, ty) = (fy.floor() as usize, fy.fract());
        let y1 = (y0 + 1).min(sh - 1);
        for x in 0..dw {
            let fx = (rx + (x as f32 + 0.5) * rw / dw as f32 - 0.5).clamp(0.0, sw as f32 - 1.0);
            let (x0, tx) = (fx.floor() as usize, fx.fract());
            let x1 = (x0 + 1).min(sw - 1);
            for c in 0..3 {
                let top = px(x0, y0, c) * (1.0 - tx) + px(x1, y0, c) * tx;
                let bot = px(x0, y1, c) * (1.0 - tx) + px(x1, y1, c) * tx;
                let v = top * (1.0 - ty) + bot * ty;
                data[c * dw * dh + y * dw + x] = (v / 255.0 - mean[c]) / std[c];
            }
        }
    }
    Tensor::from_data(&[1, 3, dh, dw], data)
}

/// Detector input size: scaled so the short side is at least 736 and the long
/// side at most 2560 (bigger inputs cost time for no gain), both rounded to
/// multiples of 32.
pub fn det_size(w: u32, h: u32) -> (usize, usize) {
    let (w, h) = (w as f32, h as f32);
    let mut s = 1.0f32;
    if w.min(h) < 736.0 {
        s = 736.0 / w.min(h);
    }
    if w.max(h) * s > 2560.0 {
        s = 2560.0 / w.max(h);
    }
    let round = |v: f32| (((v * s / 32.0).round() as usize).max(1)) * 32;
    (round(w), round(h))
}

/// Margin added around the image for detection, in px.
const PAD: f32 = 32.0;

// ---- engine --------------------------------------------------------------

fn run_model(model: &rten::Model, input: Tensor<f32>) -> Result<Tensor<f32>> {
    let out = model
        .run_one(input.view().into(), None)
        .map_err(|e| anyhow!("running the OCR model: {e}"))?;
    out.try_into()
        .map_err(|_| anyhow!("unexpected OCR model output type"))
}

/// Recognize the text in an image. `fetching` is called before any model download.
pub fn recognize(img: &Image, cfg: &Ocr, fetching: &mut dyn FnMut()) -> Result<String> {
    let dir = models_dir(
        cfg,
        std::env::var("XDG_CACHE_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )?;
    let det_path = ensure(&dir, &DETECTION, fetching)?;
    let rec_path = ensure(&dir, &RECOGNITION, fetching)?;
    let dict_path = ensure(&dir, &DICT, fetching)?;
    let load =
        |p: &Path| rten::Model::load_file(p).map_err(|e| anyhow!("loading {}: {e}", p.display()));
    let (det, rec) = (load(&det_path)?, load(&rec_path)?);
    let charset =
        charset(&std::fs::read_to_string(&dict_path).context("reading the OCR dictionary")?);

    // margin of repeated edge pixels: the detector misses text touching the border
    let pad = PAD;
    let (pwid, phei) = (img.width as f32 + 2.0 * pad, img.height as f32 + 2.0 * pad);
    let (dw, dh) = det_size(pwid as u32, phei as u32);
    let full = Quad {
        x0: -pad,
        y0: -pad,
        x1: pwid - pad,
        y1: phei - pad,
    };
    let input = to_tensor(
        img,
        full,
        dw,
        dh,
        [0.485, 0.456, 0.406],
        [0.229, 0.224, 0.225],
    );
    let map = run_model(&det, input)?;
    let shape = map.shape().to_vec();
    let (ph, pw) = (shape[shape.len() - 2], shape[shape.len() - 1]);
    let prob = map.to_vec();
    let boxes = find_boxes(
        &prob,
        pw,
        ph,
        (pwid / pw as f32, phei / ph as f32),
        (-pad, -pad),
        (img.width as f32, img.height as f32),
    );

    let mut texts = vec![String::new(); boxes.len()];
    for (i, b) in boxes.iter().enumerate() {
        // text lines are scaled to a height of 48 px, keeping the aspect ratio
        let width = ((48.0 * b.w() / b.h()).ceil() as usize).clamp(16, 3200);
        let scores = run_model(&rec, to_tensor(img, *b, width, 48, [0.5; 3], [0.5; 3]))?;
        let classes = *scores.shape().last().unwrap_or(&0);
        if classes != charset.len() {
            bail!(
                "OCR model and dictionary disagree ({classes} classes, {} labels)",
                charset.len()
            );
        }
        let (text, conf) = ctc_decode(&scores.to_vec(), classes, &charset);
        if conf >= 0.3 {
            texts[i] = text;
        }
    }
    let lines = order_rows(&boxes).into_iter().map(|row| {
        row.iter()
            .map(|&i| texts[i].trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    });
    Ok(lines
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_prefers_config_then_xdg_then_home() {
        let mut cfg = Ocr::default();
        assert_eq!(
            models_dir(&cfg, Some("/x"), Some("/h")).unwrap(),
            PathBuf::from("/x/noshot")
        );
        assert_eq!(
            models_dir(&cfg, Some(""), Some("/h")).unwrap(),
            PathBuf::from("/h/.cache/noshot")
        );
        assert_eq!(
            models_dir(&cfg, None, Some("/h")).unwrap(),
            PathBuf::from("/h/.cache/noshot")
        );
        assert!(models_dir(&cfg, None, None).is_err());
        cfg.models_dir = "/m".into();
        assert_eq!(
            models_dir(&cfg, Some("/x"), Some("/h")).unwrap(),
            PathBuf::from("/m")
        );
    }

    #[test]
    fn hashing() {
        // sha256("abc")
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_hex(b"abc"), abc);
        assert!(hash_matches(b"abc", &abc.to_uppercase()));
        assert!(!hash_matches(b"abd", abc));
    }

    #[test]
    fn previews() {
        assert_eq!(preview("a  b\nc", 10), "a b c");
        assert_eq!(preview("abcdef", 3), "abc…");
        assert_eq!(preview("ação ação", 2), "aç…");
    }

    #[test]
    fn charset_has_blank_and_space() {
        let c = charset("a\nç\r\n");
        assert_eq!(c, vec!["", "a", "ç", " "]);
    }

    #[test]
    fn ctc_collapses_repeats_and_drops_blanks() {
        let cs = charset("a\nb\nç");
        // classes: 0 blank, 1 a, 2 b, 3 ç, 4 space
        let step = |k: usize| {
            let mut v = vec![0.0; 5];
            v[k] = 0.9;
            v
        };
        // a a blank a b b 4 ç  ->  "aab ç"
        let seq = [1, 1, 0, 1, 2, 2, 4, 3];
        let scores: Vec<f32> = seq.iter().flat_map(|&k| step(k)).collect();
        let (text, conf) = ctc_decode(&scores, 5, &cs);
        assert_eq!(text, "aab ç");
        assert!((conf - 0.9).abs() < 1e-6);
        assert_eq!(ctc_decode(&[], 5, &cs), (String::new(), 0.0));
        assert_eq!(ctc_decode(&step(0), 5, &cs).0, "");
    }

    #[test]
    fn rows_follow_reading_order() {
        let q = |x0: f32, y0: f32| Quad {
            x0,
            y0,
            x1: x0 + 50.0,
            y1: y0 + 20.0,
        };
        // second row listed first, and a row's boxes out of order
        let boxes = [q(10.0, 100.0), q(200.0, 3.0), q(10.0, 0.0), q(100.0, 100.0)];
        assert_eq!(order_rows(&boxes), vec![vec![2, 1], vec![0, 3]]);
        assert!(order_rows(&[]).is_empty());
    }

    #[test]
    fn boxes_from_probability_map() {
        // 20x10 map with one bright 10x4 region and one single-pixel speck
        let (pw, ph) = (20, 10);
        let mut m = vec![0.0f32; pw * ph];
        for y in 3..7 {
            for x in 4..14 {
                m[y * pw + x] = 0.9;
            }
        }
        m[0] = 0.9;
        let b = find_boxes(&m, pw, ph, (2.0, 2.0), (0.0, 0.0), (40.0, 20.0));
        assert_eq!(b.len(), 1);
        let q = b[0];
        // unclipped outward, scaled by 2, clamped to the image
        assert!(q.x0 < 8.0 && q.x1 > 28.0 && q.y0 < 6.0 && q.y1 > 14.0);
        assert!(q.x0 >= 0.0 && q.x1 <= 40.0 && q.y0 >= 0.0 && q.y1 <= 20.0);
    }

    #[test]
    fn detector_size_is_multiple_of_32() {
        for (w, h) in [(300, 100), (2560, 1440), (5000, 3000), (1, 1)] {
            let (dw, dh) = det_size(w, h);
            assert!(
                dw % 32 == 0 && dh % 32 == 0 && dw > 0 && dh > 0,
                "{w}x{h} -> {dw}x{dh}"
            );
            assert!(dw.max(dh) <= 2560 + 32);
        }
        assert_eq!(det_size(2560, 1440), (2560, 1440));
    }

    #[test]
    fn tensor_is_normalized_planar() {
        let img = Image {
            width: 2,
            height: 2,
            data: [10u8, 20, 30, 255].repeat(4),
        };
        let full = Quad {
            x0: 0.0,
            y0: 0.0,
            x1: 2.0,
            y1: 2.0,
        };
        let t = to_tensor(&img, full, 2, 2, [0.0; 3], [1.0; 3]);
        assert_eq!(t.shape(), &[1, 3, 2, 2]);
        let d = t.to_vec();
        assert!(
            (d[0] - 10.0 / 255.0).abs() < 1e-5
                && (d[4] - 20.0 / 255.0).abs() < 1e-5
                && (d[8] - 30.0 / 255.0).abs() < 1e-5
        );
    }

    /// Run the engine on an 8-bit PNG:
    /// NOSHOT_OCR_IN=img.png cargo test ocr_file --release -- --ignored --nocapture
    #[test]
    #[ignore]
    fn ocr_file() {
        let Ok(path) = std::env::var("NOSHOT_OCR_IN") else {
            return;
        };
        let decoder =
            png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        let ch = info.color_type.samples();
        let mut img = Image::new(info.width, info.height);
        for (i, px) in img.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let s = &buf[i * ch..];
            let (r, g, b) = if ch >= 3 {
                (s[0], s[1], s[2])
            } else {
                (s[0], s[0], s[0])
            };
            *px = [b, g, r, 255];
        }
        let t = std::time::Instant::now();
        let text = recognize(&img, &Ocr::default(), &mut || eprintln!("downloading")).unwrap();
        println!("-----\n{text}\n-----\n{:?}", t.elapsed());
    }
}
