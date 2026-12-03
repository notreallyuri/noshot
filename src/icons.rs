//! Vector icons for the recording menu and the live strip, drawn from lucide-style shapes
//! (24-unit design size, 2-unit round strokes) scaled to any size, so they
//! stay crisp at scale 1 and 2.

use crate::paint::{Canvas, Color};
use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Speaker,
    /// the speaker with a cross, for muted desktop sound
    SpeakerOff,
    Mic,
    /// the microphone struck through
    MicOff,
    /// an outlined play triangle
    Play,
    Pointer,
    Timer,
    Gauge,
    Sparkle,
    X,
    ChevronDown,
    Check,
    /// the Enter key's return arrow
    Enter,
}

type P = (f32, f32);

/// Points on an arc around (cx, cy), angles in degrees (y points down).
fn arc(cx: f32, cy: f32, r: f32, from: f32, to: f32) -> Vec<P> {
    let n = (((to - from).abs() / 8.0).ceil() as usize).max(2);
    (0..=n)
        .map(|i| {
            let a = (from + (to - from) * i as f32 / n as f32) * PI / 180.0;
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

fn quad(a: P, c: P, b: P, out: &mut Vec<P>) {
    for i in 1..=8 {
        let t = i as f32 / 8.0;
        let u = 1.0 - t;
        out.push((
            u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
            u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
        ));
    }
}

/// The strokes of an icon in its 24-unit box.
fn strokes(icon: Icon) -> Vec<Vec<P>> {
    match icon {
        Icon::Speaker => vec![
            vec![
                (11.0, 5.0),
                (6.0, 9.0),
                (2.0, 9.0),
                (2.0, 15.0),
                (6.0, 15.0),
                (11.0, 19.0),
                (11.0, 5.0),
            ],
            arc(12.0, 12.0, 5.0, -45.0, 45.0),
            arc(12.0, 12.0, 10.0, -45.0, 45.0),
        ],
        Icon::SpeakerOff => vec![
            vec![
                (11.0, 5.0),
                (6.0, 9.0),
                (2.0, 9.0),
                (2.0, 15.0),
                (6.0, 15.0),
                (11.0, 19.0),
                (11.0, 5.0),
            ],
            vec![(22.0, 9.0), (16.0, 15.0)],
            vec![(16.0, 9.0), (22.0, 15.0)],
        ],
        Icon::Play => vec![vec![(6.0, 4.0), (20.0, 12.0), (6.0, 20.0), (6.0, 4.0)]],
        Icon::MicOff => {
            let mut v = strokes(Icon::Mic);
            v.push(vec![(3.0, 3.0), (21.0, 21.0)]);
            v
        }
        Icon::Mic => {
            // the capsule, 9..15 wide and 2..15 tall
            let mut cap = arc(12.0, 5.0, 3.0, 180.0, 360.0);
            cap.extend(arc(12.0, 12.0, 3.0, 0.0, 180.0));
            cap.push(cap[0]);
            let mut cradle = vec![(19.0, 10.0)];
            cradle.extend(arc(12.0, 12.0, 7.0, 0.0, 180.0));
            cradle.push((5.0, 10.0));
            vec![cap, cradle, vec![(12.0, 19.0), (12.0, 22.0)]]
        }
        Icon::Pointer => vec![vec![
            (4.4, 4.4),
            (20.2, 10.8),
            (14.0, 12.4),
            (12.4, 18.6),
            (11.6, 20.0),
            (4.4, 4.4),
        ]],
        Icon::Timer => vec![
            vec![(10.0, 2.0), (14.0, 2.0)],
            vec![(12.0, 14.0), (15.0, 11.0)],
            arc(12.0, 14.0, 8.0, 0.0, 360.0),
        ],
        Icon::Gauge => vec![
            vec![(12.0, 14.0), (16.0, 10.0)],
            arc(12.0, 14.0, 10.0, 150.0, 390.0),
        ],
        Icon::Sparkle => {
            let (t, r, b, l) = ((12.0, 2.3), (21.7, 12.0), (12.0, 21.7), (2.3, 12.0));
            let mut v = vec![t];
            quad(t, (14.4, 9.6), r, &mut v);
            quad(r, (14.4, 14.4), b, &mut v);
            quad(b, (9.6, 14.4), l, &mut v);
            quad(l, (9.6, 9.6), t, &mut v);
            vec![v]
        }
        Icon::X => vec![
            vec![(18.0, 6.0), (6.0, 18.0)],
            vec![(6.0, 6.0), (18.0, 18.0)],
        ],
        Icon::ChevronDown => vec![vec![(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]],
        Icon::Check => vec![vec![(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)]],
        Icon::Enter => {
            let mut v = vec![(20.0, 4.0), (20.0, 11.0)];
            v.extend(arc(16.0, 11.0, 4.0, 0.0, 90.0));
            v.push((4.0, 15.0));
            vec![v, vec![(9.0, 10.0), (4.0, 15.0), (9.0, 20.0)]]
        }
    }
}

/// Paint `icon` centred on (cx, cy); `size` is the physical px of its
/// 24-unit box.
pub fn paint(canvas: &mut Canvas, icon: Icon, cx: f32, cy: f32, size: f32, color: Color) {
    let k = size / 24.0;
    let (x0, y0) = (cx - size / 2.0, cy - size / 2.0);
    // thin strokes at small sizes would turn faint: never under 1 px
    let width = (2.0 * k).max(1.0);
    let all = (0, 0, canvas.width, canvas.height);
    for s in strokes(icon) {
        let pts: Vec<P> = s.iter().map(|p| (x0 + p.0 * k, y0 + p.1 * k)).collect();
        canvas.polyline(&pts, width, color, all);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_stays_inside_its_box_and_paints() {
        for icon in [
            Icon::Speaker,
            Icon::SpeakerOff,
            Icon::Mic,
            Icon::MicOff,
            Icon::Play,
            Icon::Pointer,
            Icon::Timer,
            Icon::Gauge,
            Icon::Sparkle,
            Icon::X,
            Icon::ChevronDown,
            Icon::Check,
            Icon::Enter,
        ] {
            for s in strokes(icon) {
                for p in s {
                    assert!(
                        (-0.01..=24.01).contains(&p.0) && (-0.01..=24.01).contains(&p.1),
                        "{icon:?} {p:?}"
                    );
                }
            }
            let mut data = vec![0u8; 32 * 32 * 4];
            let mut c = Canvas {
                data: &mut data,
                width: 32,
                height: 32,
                translucent: true,
            };
            paint(&mut c, icon, 16.0, 16.0, 20.0, Color::WHITE);
            assert!(data.iter().any(|&b| b > 0), "{icon:?} painted nothing");
        }
    }
}
