//! Region recording: the geometry strings, and what a region may be.
//!
//! gpu-screen-recorder takes `-region WxH+X+Y` in logical compositor
//! coordinates (its man page: "compatible with slurp"), the space the overlay
//! selects in. It records one monitor, the one holding the region's position,
//! so a region is kept inside a single monitor; and its encoders want even
//! sizes, so a region is rounded down to even.

use anyhow::{Result, bail};

use crate::image::Rect;

/// What `--region` asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum RegionArg {
    /// No value: pick it in the overlay.
    Pick,
    /// `WxH+X+Y` or slurp's `X,Y WxH`: no overlay.
    Fixed(Rect),
}

impl RegionArg {
    /// The `--region` value; empty means "pick it in the overlay".
    pub fn parse(text: &str) -> Result<Self> {
        if text.trim().is_empty() {
            Ok(Self::Pick)
        } else {
            parse(text).map(Self::Fixed)
        }
    }
}

/// An offset at the start of `s`: a sign (`+`, `-`, or `+-` for a negative
/// number after a plus) and digits. Returns it and the rest.
fn offset(s: &str) -> Option<(i32, &str)> {
    let (neg, s) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => match s.as_bytes().get(1) {
            Some(b'-') => (true, &s[2..]),
            _ => (false, &s[1..]),
        },
        _ => return None,
    };
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n: i32 = s[..end].parse().ok()?;
    Some((if neg { -n } else { n }, &s[end..]))
}

fn number(s: &str) -> Option<i32> {
    s.trim().parse().ok()
}

/// `WxH+X+Y` (an offset may be negative: `+-5` or `-5`), or slurp's `X,Y WxH`.
pub fn parse(text: &str) -> Result<Rect> {
    let text = text.trim();
    let bad = || {
        anyhow::anyhow!(
            "{text:?} is not a region: expected WIDTHxHEIGHT+X+Y (like 800x600+100+50) or X,Y WIDTHxHEIGHT"
        )
    };
    let rect = if let Some((pos, size)) = text.split_once(' ') {
        let (x, y) = pos.split_once(',').ok_or_else(bad)?;
        let (w, h) = size.trim().split_once('x').ok_or_else(bad)?;
        Rect::new(
            number(x).ok_or_else(bad)?,
            number(y).ok_or_else(bad)?,
            number(w).ok_or_else(bad)?,
            number(h).ok_or_else(bad)?,
        )
    } else {
        let (w, rest) = text.split_once('x').ok_or_else(bad)?;
        // the height ends where the first offset's sign begins
        let at = rest.find(['+', '-']).ok_or_else(bad)?;
        let (h, offsets) = rest.split_at(at);
        let (x, offsets) = offset(offsets).ok_or_else(bad)?;
        let (y, trailing) = offset(offsets).ok_or_else(bad)?;
        if !trailing.is_empty() {
            return Err(bad());
        }
        Rect::new(
            x,
            y,
            w.parse().map_err(|_| bad())?,
            h.parse().map_err(|_| bad())?,
        )
    };
    if rect.w <= 0 || rect.h <= 0 {
        bail!("the region {text:?} has no area");
    }
    Ok(rect)
}

/// gsr's `-region` value.
pub fn format(r: Rect) -> String {
    format!("{}x{}+{}+{}", r.w, r.h, r.x, r.y)
}

/// Rounded down to even width and height, which video encoders want
/// (gsr itself would round up: a 301x201 region comes out 302x202).
pub fn even(r: Rect) -> Rect {
    Rect::new(r.x, r.y, r.w & !1, r.h & !1)
}

/// A region typed on the command line: whole inside one monitor, then even.
pub fn fixed(r: Rect, monitors: &[Rect]) -> Result<Rect> {
    if !monitors.iter().any(|m| r.intersect(m) == Some(r)) {
        if monitors.iter().any(|m| r.intersect(m).is_some()) {
            bail!(
                "the region {} is not inside a single monitor; a recording covers one monitor",
                format(r)
            );
        }
        bail!("the region {} is not on any monitor", format(r));
    }
    finish(r)
}

/// A region picked in the overlay: the part on the monitor it covers most
/// (the overlay lets a drag cross monitors, a recording can't), then even.
pub fn picked(r: Rect, monitors: &[Rect]) -> Result<Rect> {
    let area = |m: &Rect| r.intersect(m).map_or(0, |i| i.w as i64 * i.h as i64);
    let Some(best) = monitors.iter().max_by_key(|m| area(m)) else {
        bail!("no monitors to record");
    };
    match r.intersect(best) {
        Some(inside) => finish(inside),
        None => bail!("the selection is not on any monitor"),
    }
}

fn finish(r: Rect) -> Result<Rect> {
    let r = even(r);
    if r.w < 2 || r.h < 2 {
        bail!("the region {} is too small to record", format(r));
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DP1: Rect = Rect {
        x: 0,
        y: 0,
        w: 2560,
        h: 1440,
    };
    const DP2: Rect = Rect {
        x: 2560,
        y: 180,
        w: 1920,
        h: 1080,
    };
    const HDMI: Rect = Rect {
        x: 320,
        y: -1080,
        w: 1920,
        h: 1080,
    };

    #[test]
    fn parses_geometry() {
        assert_eq!(
            parse("800x600+100+50").unwrap(),
            Rect::new(100, 50, 800, 600)
        );
        assert_eq!(parse(" 640x360+0+0 ").unwrap(), Rect::new(0, 0, 640, 360));
    }

    #[test]
    fn parses_negative_offsets() {
        assert_eq!(
            parse("640x360+400+-900").unwrap(),
            Rect::new(400, -900, 640, 360)
        );
        assert_eq!(
            parse("640x360-10+20").unwrap(),
            Rect::new(-10, 20, 640, 360)
        );
        assert_eq!(
            parse("640x360-10-20").unwrap(),
            Rect::new(-10, -20, 640, 360)
        );
        assert_eq!(
            parse("640x360+-10+-20").unwrap(),
            Rect::new(-10, -20, 640, 360)
        );
    }

    #[test]
    fn parses_slurp_format() {
        assert_eq!(
            parse("100,50 800x600").unwrap(),
            Rect::new(100, 50, 800, 600)
        );
        assert_eq!(
            parse("-5,-1080 640x360").unwrap(),
            Rect::new(-5, -1080, 640, 360)
        );
    }

    #[test]
    fn rejects_nonsense() {
        for bad in [
            "",
            "800x600",
            "800x600+1",
            "800x600+1+2+3",
            "axb+1+2",
            "800+1+2",
            "1,2",
            "0x600+1+2",
            "800x0+1+2",
            "-5x6+1+2",
            "800x600+1+x",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(
            parse("800x600+1+x")
                .unwrap_err()
                .to_string()
                .contains("WIDTHxHEIGHT")
        );
    }

    #[test]
    fn arg_empty_is_pick() {
        assert_eq!(RegionArg::parse("").unwrap(), RegionArg::Pick);
        assert_eq!(
            RegionArg::parse("2x2+0+0").unwrap(),
            RegionArg::Fixed(Rect::new(0, 0, 2, 2))
        );
        assert!(RegionArg::parse("junk").is_err());
    }

    #[test]
    fn formats_for_gsr_and_round_trips() {
        let r = Rect::new(400, -900, 640, 360);
        assert_eq!(format(r), "640x360+400+-900");
        assert_eq!(parse(&format(r)).unwrap(), r);
        assert_eq!(format(Rect::new(1, 2, 3, 4)), "3x4+1+2");
    }

    #[test]
    fn even_rounds_down() {
        assert_eq!(even(Rect::new(5, 5, 301, 201)), Rect::new(5, 5, 300, 200));
        assert_eq!(even(Rect::new(5, 5, 300, 200)), Rect::new(5, 5, 300, 200));
    }

    #[test]
    fn fixed_must_fit_one_monitor() {
        let mons = [DP1, DP2, HDMI];
        assert_eq!(
            fixed(Rect::new(2700, 300, 641, 361), &mons).unwrap(),
            Rect::new(2700, 300, 640, 360)
        );
        assert_eq!(
            fixed(Rect::new(400, -900, 640, 360), &mons).unwrap(),
            Rect::new(400, -900, 640, 360)
        );
        // the whole monitor, edge to edge
        assert_eq!(fixed(DP2, &mons).unwrap(), DP2);
        let spans = fixed(Rect::new(2400, 500, 400, 300), &mons).unwrap_err();
        assert!(spans.to_string().contains("single monitor"), "{spans}");
        let off = fixed(Rect::new(5000, 5000, 100, 100), &mons).unwrap_err();
        assert!(off.to_string().contains("not on any monitor"), "{off}");
        // half off the desktop is not inside one monitor either
        assert!(fixed(Rect::new(-50, 100, 200, 200), &mons).is_err());
        assert!(fixed(Rect::new(10, 10, 1, 1), &mons).is_err());
    }

    #[test]
    fn picked_keeps_the_bigger_monitor_part() {
        let mons = [DP1, DP2];
        // 160 px on DP-1, 240 on DP-2: the DP-2 part
        let r = picked(Rect::new(2400, 500, 400, 301), &mons).unwrap();
        assert_eq!(r, Rect::new(2560, 500, 240, 300));
        // inside one monitor it only goes even
        assert_eq!(
            picked(Rect::new(10, 10, 101, 51), &mons).unwrap(),
            Rect::new(10, 10, 100, 50)
        );
        assert!(picked(Rect::new(9000, 0, 10, 10), &mons).is_err());
        assert!(picked(Rect::new(0, 0, 10, 10), &[]).is_err());
    }
}
