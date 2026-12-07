//! Layout geometry, bounding boxes, hit-testing and cursor shapes for the
//! selection editor.

use super::*;

fn text_width(font: Option<&Font>, s: &str) -> f64 {
    match font {
        Some(f) => f.measure(s, f.size) as f64,
        None => s.chars().count() as f64 * TEXT_PX as f64 * 0.55,
    }
}

const PANEL_SHADOW_X: i32 = 18;
const PANEL_SHADOW_TOP: i32 = 14;
const PANEL_SHADOW_BOT: i32 = 24;

fn shadow_outer(r: &RectF) -> Rect {
    let o = r.outer();
    Rect::new(
        o.x - PANEL_SHADOW_X,
        o.y - PANEL_SHADOW_TOP,
        o.w + 2 * PANEL_SHADOW_X,
        o.h + PANEL_SHADOW_TOP + PANEL_SHADOW_BOT,
    )
}

impl Layout {
    /// The area this layout paints on, for working out what to redraw.
    pub fn bounds(&self) -> Option<Rect> {
        let pad = (HANDLE_R + 6.0).ceil() as i32;
        let mut parts = Vec::new();
        if let Some(s) = self.sel {
            parts.push(Rect::new(
                s.x - pad,
                s.y - pad,
                s.w + 2 * pad,
                s.h + 2 * pad,
            ));
        }
        if let Some((r, _)) = &self.label {
            parts.push(shadow_outer(r));
        }
        if let Some((r, _)) = &self.bar {
            parts.push(shadow_outer(r));
        }
        // drawings are clipped to the selection, so `sel` already covers them
        if let Some(tb) = &self.tools {
            parts.push(shadow_outer(&tb.rect));
            if let Some((r, _)) = &tb.tip {
                parts.push(shadow_outer(r));
            }
            if let Some((r, _)) = &tb.size_pill {
                parts.push(shadow_outer(r));
            }
        }
        parts.into_iter().reduce(|a, b| a.union(&b))
    }
}

impl Editor {
    /// The monitor containing the point, or else the nearest one.
    pub(super) fn monitor_near(&self, (x, y): (f64, f64)) -> &Monitor {
        let dist = |m: &Monitor| {
            let r = m.rect;
            let dx = (r.x as f64 - x).max(0.0).max(x - r.right() as f64);
            let dy = (r.y as f64 - y).max(0.0).max(y - r.bottom() as f64);
            // the far edges are exclusive: a point on one belongs to the next monitor
            if r.contains(x, y) {
                -1.0
            } else {
                dx * dx + dy * dy
            }
        };
        self.monitors
            .iter()
            .min_by(|a, b| dist(a).total_cmp(&dist(b)))
            .expect("at least one monitor")
    }

    pub(super) fn window_at(&self, (x, y): (f64, f64)) -> Option<Rect> {
        self.windows.iter().copied().find(|w| w.contains(x, y))
    }

    /// What a click would select now, shown while there is no selection: the
    /// window under the pointer (or under the press, until it becomes a drag).
    fn candidate(&self) -> Option<Rect> {
        if self.sel.is_some() {
            return None;
        }
        match self.drag {
            Drag::None => self.pointer.and_then(|p| self.window_at(p)),
            Drag::New { anchor } => self.window_at(anchor),
            _ => None,
        }
    }

    /// Size the capture will come out at, in physical pixels.
    fn pixel_size(&self, sel: Rect) -> (i64, i64) {
        let scale = self
            .monitors
            .iter()
            .filter(|m| m.rect.intersect(&sel).is_some())
            .map(|m| m.scale)
            .fold(1.0_f64, f64::max);
        (
            (sel.w as f64 * scale).round() as i64,
            (sel.h as f64 * scale).round() as i64,
        )
    }

    pub fn layout(&self, font: Option<&Font>) -> Layout {
        let candidate = self.candidate();
        let Some(sel) = self.sel.or(candidate) else {
            return Layout {
                mode: self.mode,
                sel: None,
                handles: false,
                label: None,
                bar: None,
                hover: None,
                pressed: None,
                tools: None,
                strokes: self.strokes.clone(),
                live: None,
            };
        };
        let preview = candidate.is_some();
        let (l, t, r, b) = (
            sel.x as f64,
            sel.y as f64,
            sel.right() as f64,
            sel.bottom() as f64,
        );
        let cx = (l + r) / 2.0;
        let idle = !preview && matches!(self.drag, Drag::None | Drag::Button(_) | Drag::Item(_));

        // the action bar: below, else above, else inside along the bottom
        let bar = idle.then(|| {
            let widths: Vec<f64> = buttons(self.mode)
                .iter()
                .map(|(s, _)| text_width(font, s) + 2.0 * BUTTON_PAD_X)
                .collect();
            let w =
                widths.iter().sum::<f64>() + BUTTON_GAP * (widths.len() - 1) as f64 + 2.0 * BAR_PAD;

            let below = self.monitor_near((cx, b - 1.0)).rect;
            let above = self.monitor_near((cx, t)).rect;
            let y = if b + GAP + BAR_H <= below.bottom() as f64 - MARGIN {
                b + GAP
            } else if t - GAP - BAR_H >= above.y as f64 + MARGIN {
                t - GAP - BAR_H
            } else {
                (b - GAP - BAR_H).clamp(
                    below.y as f64 + MARGIN,
                    below.bottom() as f64 - MARGIN - BAR_H,
                )
            };
            let mon = if y >= t { below } else { above };
            let x = (r - w)
                .min(mon.right() as f64 - MARGIN - w)
                .max(mon.x as f64 + MARGIN);

            let bar = RectF { x, y, w, h: BAR_H };
            let mut bx = x + BAR_PAD;
            let buttons = widths
                .iter()
                .map(|&bw| {
                    let rect = RectF {
                        x: bx,
                        y: y + BAR_PAD,
                        w: bw,
                        h: BUTTON_H,
                    };
                    bx += bw + BUTTON_GAP;
                    rect
                })
                .collect::<Vec<_>>();
            (bar, buttons)
        });

        // the size label: above the top-left corner, else just inside it
        let (pw, ph) = self.pixel_size(sel);
        let text = format!("{pw} × {ph}");
        let w = text_width(font, &text) + 2.0 * LABEL_PAD_X;
        let mon = self.monitor_near((l, t)).rect;
        let x = l
            .min(mon.right() as f64 - MARGIN - w)
            .max(mon.x as f64 + MARGIN);
        let mut label = RectF {
            x,
            y: t - GAP - LABEL_H,
            w,
            h: LABEL_H,
        };
        let collides = bar.as_ref().is_some_and(|(b, _)| b.overlaps(&label));
        if label.y < mon.y as f64 + MARGIN || collides {
            label.x = (l + GAP)
                .min(mon.right() as f64 - MARGIN - w)
                .max(mon.x as f64 + MARGIN);
            label.y = t.max(mon.y as f64) + GAP;
        }

        let hover = match (self.drag, self.pointer) {
            (Drag::None, Some(p)) => bar
                .as_ref()
                .and_then(|(_, bs)| bs.iter().position(|b| b.contains(p))),
            _ => None,
        };
        let pressed = match self.drag {
            Drag::Button(i) => Some(i),
            _ => None,
        };

        // the toolbar sits right after the label, on the same top and bottom edges
        let tools = (idle && self.mode == Mode::Screenshot).then(|| {
            let slots = Item::ROW.len() as f64;
            let gaps = Item::ROW.iter().filter(|i| i.is_none()).count() as f64;
            let w = (slots - gaps) * TOOL_SIZE + gaps * TOOL_GROUP_GAP + 2.0 * TOOL_PAD;
            let h = TOOLBAR_H;
            let x = (label.x + label.w + 4.0)
                .min(mon.right() as f64 - MARGIN - w)
                .max(mon.x as f64 + MARGIN);
            let mut y = label.y;
            // on a narrow selection it can run into the action bar: go past the bar
            if let Some((bar, _)) = &bar
                && bar.overlaps(&RectF { x, y, w, h })
            {
                y = if bar.y - 4.0 - h >= mon.y as f64 + MARGIN {
                    bar.y - 4.0 - h
                } else {
                    bar.y + bar.h + 4.0
                };
            }
            let mut ix = x + TOOL_PAD;
            let items: Vec<(RectF, Item)> = Item::ROW
                .iter()
                .filter_map(|slot| match slot {
                    None => {
                        ix += TOOL_GROUP_GAP;
                        None
                    }
                    Some(item) => {
                        let r = RectF {
                            x: ix,
                            y: y + TOOL_PAD,
                            w: TOOL_SIZE,
                            h: TOOL_SIZE,
                        };
                        ix += TOOL_SIZE;
                        Some((r, *item))
                    }
                })
                .collect();
            let hover = match (self.drag, self.pointer) {
                (Drag::None, Some(p)) => items.iter().position(|(r, _)| r.contains(p)),
                (Drag::Item(i), Some(p)) if items[i].0.contains(p) => Some(i),
                _ => None,
            };
            let rect = RectF { x, y, w, h };
            // the tooltip: above the toolbar if there is room, else below it
            let tip = hover.map(|i| {
                let (r, item) = items[i];
                let text = item.tip();
                let tw = text_width(font, &text) + 2.0 * LABEL_PAD_X;
                let tx = (r.x + r.w / 2.0 - tw / 2.0)
                    .min(mon.right() as f64 - MARGIN - tw)
                    .max(mon.x as f64 + MARGIN);
                let above = y - 4.0 - TIP_H;
                let ty = if above >= mon.y as f64 + MARGIN {
                    above
                } else {
                    y + h + 4.0
                };
                (
                    RectF {
                        x: tx,
                        y: ty,
                        w: tw,
                        h: TIP_H,
                    },
                    text,
                )
            });
            // size multiplier pill sits right after the toolbar when not at 1x
            let size_pill = (self.tool.is_some() && self.size_idx != draw::DEFAULT_SIZE).then(|| {
                let s = format!("{}×", self.size());
                let pw = text_width(font, &s) + 2.0 * LABEL_PAD_X;
                let px = x + w + 4.0;
                let (sx, sy) = if px + pw <= mon.right() as f64 - MARGIN {
                    (px, y)
                } else {
                    let sy = if y + h + 4.0 + TOOLBAR_H <= mon.bottom() as f64 - MARGIN {
                        y + h + 4.0
                    } else {
                        (y - 4.0 - TOOLBAR_H).max(mon.y as f64 + MARGIN)
                    };
                    (
                        (x + w - pw)
                            .min(mon.right() as f64 - MARGIN - pw)
                            .max(mon.x as f64 + MARGIN),
                        sy,
                    )
                };
                (
                    RectF {
                        x: sx,
                        y: sy,
                        w: pw,
                        h: TOOLBAR_H,
                    },
                    s,
                )
            });
            Toolbar {
                rect,
                items,
                tool: self.tool,
                color: self.color,
                can_undo: !self.strokes.is_empty(),
                can_redo: !self.undone.is_empty(),
                hover,
                pressed: match self.drag {
                    Drag::Item(i) => Some(i),
                    _ => None,
                },
                tip,
                size_pill,
            }
        });

        Layout {
            mode: self.mode,
            sel: Some(sel),
            handles: !preview && !matches!(self.drag, Drag::New { .. } | Drag::Draw),
            label: Some((label, text)),
            bar,
            hover,
            pressed,
            tools,
            strokes: self.strokes.clone(),
            live: self.typing.clone().or_else(|| self.live.clone()),
        }
    }

    pub(super) fn hit(&self, p: (f64, f64), font: Option<&Font>) -> Hit {
        let Some(sel) = self.sel else {
            return Hit::Outside;
        };
        let layout = self.layout(font);
        if let Some((_, buttons)) = &layout.bar
            && let Some(i) = buttons.iter().position(|b| b.contains(p))
        {
            return Hit::Button(i);
        }
        if let Some(tb) = &layout.tools {
            if let Some(i) = tb.items.iter().position(|(r, _)| r.contains(p)) {
                return Hit::Item(i);
            }
            // the panel around the buttons swallows clicks rather than drawing
            if tb.rect.contains(p) || tb.size_pill.as_ref().is_some_and(|(r, _)| r.contains(p)) {
                return Hit::Item(usize::MAX);
            }
        }
        if let Some(t) = &self.typing {
            let (tx, ty, tw, th) = t.text_bounds(font);
            if p.0 >= tx - 6.0 && p.0 <= tx + tw + 6.0 && p.1 >= ty - 6.0 && p.1 <= ty + th + 6.0 {
                return Hit::LiveText;
            }
        }
        // corners first: on a small selection they would otherwise lose to the edges
        let near = |h: Handle| {
            let (hx, hy) = h.point(sel);
            ((hx - p.0).powi(2) + (hy - p.1).powi(2)).sqrt() <= HANDLE_HIT
        };
        for h in [Handle::NW, Handle::NE, Handle::SE, Handle::SW] {
            if near(h) {
                return Hit::Handle(h);
            }
        }
        let (l, t, r, b) = (
            sel.x as f64,
            sel.y as f64,
            sel.right() as f64,
            sel.bottom() as f64,
        );
        let within_x = p.0 >= l && p.0 <= r;
        let within_y = p.1 >= t && p.1 <= b;
        let edge = HANDLE_HIT * 0.6;
        if within_x && (p.1 - t).abs() <= edge {
            return Hit::Handle(Handle::N);
        }
        if within_x && (p.1 - b).abs() <= edge {
            return Hit::Handle(Handle::S);
        }
        if within_y && (p.0 - l).abs() <= edge {
            return Hit::Handle(Handle::W);
        }
        if within_y && (p.0 - r).abs() <= edge {
            return Hit::Handle(Handle::E);
        }
        if sel.contains(p.0, p.1) {
            Hit::Inside
        } else {
            Hit::Outside
        }
    }

    pub fn cursor(&self, font: Option<&Font>) -> Cursor {
        match self.drag {
            Drag::New { .. } => Cursor::Crosshair,
            Drag::Move { .. } | Drag::MoveText { .. } => Cursor::Grabbing,
            Drag::Resize { handle, .. } => Cursor::Resize(handle),
            Drag::Button(_) | Drag::Item(_) => Cursor::Pointer,
            Drag::Draw => Cursor::Crosshair,
            Drag::None => match self.pointer.map(|p| self.hit(p, font)) {
                Some(Hit::Button(_)) => Cursor::Pointer,
                Some(Hit::Item(i)) if i != usize::MAX => Cursor::Pointer,
                Some(Hit::Item(_)) => Cursor::Default,
                Some(Hit::LiveText) => Cursor::Move,
                Some(Hit::Handle(h)) => Cursor::Resize(h),
                Some(Hit::Inside) if self.tool.is_none() => Cursor::Move,
                _ => Cursor::Crosshair,
            },
        }
    }
}
