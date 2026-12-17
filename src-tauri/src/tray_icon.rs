//! The whole menu-bar item is drawn here as one image (icon and text
//! together), so everything is centered exactly and the user can compose it:
//! a meter or ring per provider, abbreviation, percent, reset countdown,
//! today's spend and balance, on one line or two stacked lines.
//!
//! Mono images are templates (the system tints them for light and dark menu
//! bars); "level" color draws meters in green/orange/red and picks the text
//! color from the menu bar appearance; "brand" also writes each abbreviation
//! in its provider's color.

use std::sync::OnceLock;

use crate::catalog::Brand;
use crate::prefs::{TrayColor, TrayIcon, TrayLayout, TrayPrefs};

/// Everything known about one provider shown in the menu bar.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderSeg {
    /// Short abbreviation, e.g. "GPT".
    pub label: String,
    /// Remaining % of the shortest and the longest window.
    pub top: Option<f64>,
    pub bottom: Option<f64>,
    /// Remaining % of the reference window (what the ring and percent show).
    pub focus: Option<f64>,
    /// Compact time to the reference window's reset, e.g. "3h", "19m".
    pub countdown: Option<String>,
    /// Stale or signed out.
    pub dim: bool,
    pub brand: Option<Brand>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayModel {
    pub segs: Vec<ProviderSeg>,
    pub today_spend: Option<f64>,
    pub balance: Option<f64>,
    /// A provider incident is open.
    pub alert: bool,
}

pub struct Rendered {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Template images are tinted by the system.
    pub template: bool,
}

/// Pixels per point; menu-bar images are 18 pt tall.
const S: f64 = 2.0;
const H: u32 = 36;
const BIG: f32 = 26.0; // 13 pt
const SMALL: f32 = 20.0; // 10 pt
const LINE: f32 = 19.0; // 9.5 pt, stacked lines

#[derive(Clone, Copy)]
struct Rgba(u8, u8, u8, u8);

impl Rgba {
    /// "#RRGGBB"; anything else comes out black.
    fn hex(s: &str) -> Rgba {
        let v = u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap_or(0);
        Rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, 255)
    }

    fn alpha(self, a: f64) -> Rgba {
        Rgba(
            self.0,
            self.1,
            self.2,
            (f64::from(self.3) * a).round() as u8,
        )
    }
}

struct Canvas {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        Canvas {
            w,
            h,
            px: vec![0; (w * h * 4) as usize],
        }
    }

    /// Source-over blend with coverage `a` (0..1).
    fn blend(&mut self, x: i64, y: i64, c: Rgba, a: f64) {
        if x < 0 || y < 0 || x >= i64::from(self.w) || y >= i64::from(self.h) || a <= 0.0 {
            return;
        }
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        let sa = f64::from(c.3) / 255.0 * a.min(1.0);
        let da = f64::from(self.px[i + 3]) / 255.0;
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            return;
        }
        for (k, sc) in [c.0, c.1, c.2].into_iter().enumerate() {
            let dc = f64::from(self.px[i + k]);
            self.px[i + k] = ((f64::from(sc) * sa + dc * da * (1.0 - sa)) / oa).round() as u8;
        }
        self.px[i + 3] = (oa * 255.0).round() as u8;
    }

    /// Anti-aliased coverage via 4×4 supersampling of `inside(x, y)`.
    fn fill(
        &mut self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        c: Rgba,
        inside: impl Fn(f64, f64) -> bool,
    ) {
        for y in y0.floor().max(0.0) as i64..y1.ceil() as i64 {
            for x in x0.floor().max(0.0) as i64..x1.ceil() as i64 {
                let mut cov = 0.0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let px = x as f64 + (f64::from(sx) + 0.5) / 4.0;
                        let py = y as f64 + (f64::from(sy) + 0.5) / 4.0;
                        if inside(px, py) {
                            cov += 1.0 / 16.0;
                        }
                    }
                }
                self.blend(x, y, c, cov);
            }
        }
    }

    /// Capsule (rounded rectangle with radius = half its height).
    fn capsule(&mut self, x0: f64, y0: f64, w: f64, h: f64, c: Rgba) {
        if w <= 0.0 {
            return;
        }
        let r = (h / 2.0).min(w / 2.0);
        let (x1, y1) = (x0 + w, y0 + h);
        // Centers of the end caps; max() keeps lo <= hi under float rounding
        // (clamp panics otherwise, which aborts inside the AppKit run loop).
        let (cx0, cy0) = (x0 + r, y0 + r);
        let (cx1, cy1) = ((x1 - r).max(cx0), (y1 - r).max(cy0));
        self.fill(x0, y0, x1, y1, c, |px, py| {
            if px < x0 || px > x1 || py < y0 || py > y1 {
                return false;
            }
            let cx = px.clamp(cx0, cx1);
            let cy = py.clamp(cy0, cy1);
            (px - cx).powi(2) + (py - cy).powi(2) <= r * r
        });
    }

    /// Ring segment from 12 o'clock, clockwise, covering `frac` of the circle.
    fn arc(&mut self, cx: f64, cy: f64, r: f64, width: f64, frac: f64, c: Rgba) {
        let (ri, ro) = (r - width / 2.0, r + width / 2.0);
        let frac = frac.clamp(0.0, 1.0);
        self.fill(cx - ro, cy - ro, cx + ro, cy + ro, c, |px, py| {
            let (dx, dy) = (px - cx, py - cy);
            let d = (dx * dx + dy * dy).sqrt();
            if d < ri || d > ro {
                return false;
            }
            let ang = (dx.atan2(-dy) / std::f64::consts::TAU).rem_euclid(1.0);
            ang <= frac
        });
    }

    fn text(&mut self, x: f64, baseline: f64, s: &str, size: f32, c: Rgba) {
        let Some(font) = font() else { return };
        let mut pen = x;
        for ch in s.chars() {
            let (m, bitmap) = font.rasterize(ch, size);
            let gx = pen.round() as i64 + i64::from(m.xmin);
            let gy = (baseline.round() as i64) - (m.height as i64 + i64::from(m.ymin));
            for row in 0..m.height {
                for col in 0..m.width {
                    let cov = f64::from(bitmap[row * m.width + col]) / 255.0;
                    self.blend(gx + col as i64, gy + row as i64, c, cov);
                }
            }
            pen += f64::from(m.advance_width);
        }
    }
}

/// The system UI font: SF on macOS, Segoe UI on Windows; `None` draws no text.
fn font() -> Option<&'static fontdue::Font> {
    static FONT: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    FONT.get_or_init(|| {
        let candidates: &[&str] = if cfg!(target_os = "macos") {
            &[
                "/System/Library/Fonts/SFNS.ttf",
                "/System/Library/Fonts/Helvetica.ttc",
            ]
        } else if cfg!(windows) {
            &[
                "C:\\Windows\\Fonts\\segoeui.ttf",
                "C:\\Windows\\Fonts\\arial.ttf",
            ]
        } else {
            &["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"]
        };
        candidates.iter().find_map(|p| {
            let bytes = std::fs::read(p).ok()?;
            fontdue::Font::from_bytes(
                bytes,
                fontdue::FontSettings {
                    scale: 40.0,
                    ..Default::default()
                },
            )
            .ok()
        })
    })
    .as_ref()
}

fn text_width(s: &str, size: f32) -> f64 {
    let Some(font) = font() else { return 0.0 };
    s.chars()
        .map(|c| f64::from(font.metrics(c, size).advance_width))
        .sum()
}

/// Baseline that centers digits' cap height on `center_y`.
fn baseline_for(center_y: f64, size: f32) -> f64 {
    let cap = font().map_or(f64::from(size) * 0.7, |f| {
        f.metrics('0', size).height as f64
    });
    center_y + cap / 2.0
}

fn level_color(remaining: f64) -> Rgba {
    if remaining <= 10.0 {
        Rgba(255, 69, 58, 255)
    } else if remaining <= 25.0 {
        Rgba(255, 159, 10, 255)
    } else {
        Rgba(48, 209, 88, 255)
    }
}

fn money(v: f64) -> String {
    if v >= 1000.0 {
        format!("${:.1}k", v / 1000.0)
    } else if v >= 100.0 {
        format!("${v:.0}")
    } else {
        format!("${v:.2}")
    }
}

/// One positioned element; drawing happens after the total width is known.
enum Op {
    Meter {
        top: Option<f64>,
        bottom: Option<f64>,
        dim: bool,
    },
    Ring {
        value: Option<f64>,
        dim: bool,
    },
    Text {
        s: String,
        size: f32,
        center_y: f64,
        strength: f64,
        dim: bool,
        /// Drawn in this color at full strength instead of the ink.
        brand: Option<Brand>,
    },
    SpendGlyph,
    BalanceGlyph,
}

const METER_W: f64 = 18.0 * S;
const RING_W: f64 = 15.0 * S;
const GLYPH_W: f64 = 9.0 * S;
const GAP: f64 = 3.0 * S;
const SEG_GAP: f64 = 8.0 * S;

fn op_width(op: &Op) -> f64 {
    match op {
        Op::Meter { .. } => METER_W,
        Op::Ring { .. } => RING_W,
        Op::Text { s, size, .. } => text_width(s, *size),
        Op::SpendGlyph | Op::BalanceGlyph => GLYPH_W,
    }
}

/// Lays out ops left to right with the given gaps; returns (x, op) pairs and the width.
fn row(items: Vec<(Op, f64)>) -> (Vec<(f64, Op)>, f64) {
    let mut x = 0.0;
    let mut out = Vec::new();
    for (i, (op, gap_before)) in items.into_iter().enumerate() {
        if i > 0 {
            x += gap_before;
        }
        let w = op_width(&op);
        out.push((x, op));
        x += w;
    }
    (out, x)
}

fn seg_ops(
    seg: &ProviderSeg,
    p: &TrayPrefs,
    size: f32,
    center_y: f64,
    with_icon: bool,
) -> Vec<(Op, f64)> {
    let mut v: Vec<(Op, f64)> = Vec::new();
    if with_icon {
        match p.icon {
            TrayIcon::Meter => v.push((
                Op::Meter {
                    top: seg.top,
                    bottom: seg.bottom,
                    dim: seg.dim,
                },
                GAP,
            )),
            TrayIcon::Ring => v.push((
                Op::Ring {
                    value: seg.focus,
                    dim: seg.dim,
                },
                GAP,
            )),
            TrayIcon::None => {}
        }
    }
    let small = if size >= BIG { SMALL } else { size };
    if p.label {
        v.push((
            Op::Text {
                s: seg.label.clone(),
                size: small,
                center_y,
                strength: 0.6,
                dim: seg.dim,
                brand: seg.brand.filter(|_| p.color == TrayColor::Brand),
            },
            GAP,
        ));
    }
    if p.percent {
        let s = seg.focus.map_or("–".to_string(), |t| format!("{t:.0}%"));
        v.push((
            Op::Text {
                s,
                size,
                center_y,
                strength: 1.0,
                dim: seg.dim,
                brand: None,
            },
            if p.label { 2.5 * S } else { GAP },
        ));
    }
    if p.countdown {
        if let Some(c) = &seg.countdown {
            v.push((
                Op::Text {
                    s: c.clone(),
                    size: small,
                    center_y,
                    strength: 0.6,
                    dim: seg.dim,
                    brand: None,
                },
                GAP,
            ));
        }
    }
    v
}

fn money_ops(m: &TrayModel, p: &TrayPrefs, center_y: f64) -> Vec<(Op, f64)> {
    let mut v = Vec::new();
    if p.today_spend {
        if let Some(t) = m.today_spend {
            v.push((Op::SpendGlyph, SEG_GAP));
            v.push((
                Op::Text {
                    s: money(t),
                    size: BIG,
                    center_y,
                    strength: 1.0,
                    dim: false,
                    brand: None,
                },
                2.0 * S,
            ));
        }
    }
    if p.balance {
        if let Some(b) = m.balance {
            v.push((Op::BalanceGlyph, SEG_GAP));
            v.push((
                Op::Text {
                    s: money(b),
                    size: BIG,
                    center_y,
                    strength: 1.0,
                    dim: false,
                    brand: None,
                },
                2.0 * S,
            ));
        }
    }
    v
}

/// Renders the menu-bar image at 2× (36 px tall = 18 pt).
pub fn render(m: &TrayModel, p: &TrayPrefs, dark_menu_bar: bool) -> Rendered {
    // Only macOS tints template images; elsewhere mono ink follows the theme.
    let template = p.color == TrayColor::Mono && cfg!(target_os = "macos");
    let ink = if template || !dark_menu_bar {
        Rgba(0, 0, 0, 255)
    } else {
        Rgba(255, 255, 255, 255)
    };
    let mid = f64::from(H) / 2.0;
    let placeholder = ProviderSeg {
        label: String::new(),
        top: None,
        bottom: None,
        focus: None,
        countdown: None,
        dim: true,
        brand: None,
    };

    // Positioned ops in image coordinates.
    let mut placed: Vec<(f64, Op)> = Vec::new();
    let mut x = 2.0 * S;
    let segs: Vec<&ProviderSeg> = if m.segs.is_empty() {
        vec![&placeholder]
    } else {
        m.segs.iter().collect()
    };

    if p.layout == TrayLayout::Stacked && segs.len() > 1 {
        // Icon of the provider with the least left, then two small lines.
        let tight = segs
            .iter()
            .min_by(|a, b| {
                a.focus
                    .unwrap_or(101.0)
                    .total_cmp(&b.focus.unwrap_or(101.0))
            })
            .copied()
            .unwrap_or(segs[0]);
        if p.icon != TrayIcon::None {
            let (ops, w) = row(seg_ops(
                tight,
                &TrayPrefs {
                    label: false,
                    percent: false,
                    countdown: false,
                    ..p.clone()
                },
                LINE,
                mid,
                true,
            ));
            placed.extend(ops.into_iter().map(|(ox, op)| (x + ox, op)));
            x += w + GAP;
        }
        let lines = [mid - 4.6 * S, mid + 4.6 * S];
        let mut block_w: f64 = 0.0;
        for (seg, cy) in segs.iter().take(2).zip(lines) {
            let line_prefs = TrayPrefs {
                label: true,
                percent: true,
                ..p.clone()
            };
            let (ops, w) = row(seg_ops(seg, &line_prefs, LINE, cy, false));
            placed.extend(ops.into_iter().map(|(ox, op)| (x + ox, op)));
            block_w = block_w.max(w);
        }
        x += block_w;
    } else {
        for (i, seg) in segs.iter().enumerate() {
            if i > 0 {
                x += SEG_GAP;
            }
            let (ops, w) = row(seg_ops(seg, p, BIG, mid, true));
            placed.extend(ops.into_iter().map(|(ox, op)| (x + ox, op)));
            x += w;
        }
    }
    let (ops, w) = row(money_ops(m, p, mid));
    if !ops.is_empty() {
        x += SEG_GAP;
        placed.extend(ops.into_iter().map(|(ox, op)| (x + ox, op)));
        x += w;
    }
    if m.alert {
        x += 3.0 * S; // room for the incident dot
    }
    let width = (x + 2.0 * S).ceil().max(f64::from(H) * 0.6) as u32;

    let mut c = Canvas::new(width, H);
    // The empty track must stay visible when dimmed at 0% (an exhausted, stale provider).
    let track = if template {
        ink.alpha(0.4)
    } else {
        Rgba(128, 128, 128, 120)
    };
    for (ox, op) in placed {
        match op {
            Op::Meter { top, bottom, dim } => {
                let a = if dim { 0.7 } else { 1.0 };
                let (bar_h, gap) = (4.5 * S, 2.0 * S);
                let y0 = mid - bar_h - gap / 2.0;
                for (y, val) in [(y0, top), (y0 + bar_h + gap, bottom)] {
                    c.capsule(ox, y, METER_W, bar_h, track.alpha(a));
                    if let Some(rem) = val {
                        let rem = rem.clamp(0.0, 100.0);
                        let fw = if rem <= 0.0 {
                            0.0
                        } else {
                            (METER_W * rem / 100.0).max(bar_h)
                        };
                        let fill = if template { ink } else { level_color(rem) };
                        c.capsule(ox, y, fw, bar_h, fill.alpha(a));
                    }
                }
            }
            Op::Ring { value, dim } => {
                let a = if dim { 0.7 } else { 1.0 };
                let r = RING_W / 2.0 - 1.5 * S;
                let cx = ox + RING_W / 2.0;
                c.arc(cx, mid, r, 2.6 * S, 1.0, track.alpha(a));
                if let Some(v) = value {
                    let fill = if template { ink } else { level_color(v) };
                    c.arc(cx, mid, r, 2.6 * S, v / 100.0, fill.alpha(a));
                }
            }
            Op::Text {
                s,
                size,
                center_y,
                strength,
                dim,
                brand,
            } => {
                let dim_a = if dim { 0.65 } else { 1.0 };
                let tint = brand.map(|b| Rgba::hex(if dark_menu_bar { b.dark } else { b.light }));
                let color = match tint {
                    // Black-and-white brands (ChatGPT, Cursor) keep the menu-bar ink.
                    Some(c) if !(c.0 == c.1 && c.1 == c.2) => c.alpha(dim_a),
                    _ => ink.alpha(strength * dim_a),
                };
                c.text(ox, baseline_for(center_y, size), &s, size, color);
            }
            Op::SpendGlyph => {
                // Three rising bars.
                let base = mid + 5.0 * S;
                for (i, h) in [4.0, 7.0, 10.0].into_iter().enumerate() {
                    c.capsule(
                        ox + i as f64 * 3.2 * S,
                        base - h * S,
                        2.2 * S,
                        h * S,
                        ink.alpha(0.75),
                    );
                }
            }
            Op::BalanceGlyph => {
                // A coin: ring with a dot.
                let cx = ox + GLYPH_W / 2.0;
                c.arc(cx, mid, 3.4 * S, 1.5 * S, 1.0, ink.alpha(0.75));
                c.capsule(
                    cx - 1.1 * S,
                    mid - 1.1 * S,
                    2.2 * S,
                    2.2 * S,
                    ink.alpha(0.75),
                );
            }
        }
    }
    if m.alert {
        let dot = if template {
            ink
        } else {
            Rgba(255, 69, 58, 255)
        };
        c.capsule(f64::from(width) - 4.5 * S, 0.5 * S, 3.5 * S, 3.5 * S, dot);
    }
    Rendered {
        rgba: c.px,
        width,
        height: H,
        template,
    }
}

/// Pads to a centered square (Windows and Linux tray icons are square).
pub fn squared(r: Rendered) -> Rendered {
    let side = r.width.max(r.height);
    let (ox, oy) = ((side - r.width) / 2, (side - r.height) / 2);
    let mut px = vec![0u8; (side * side * 4) as usize];
    let row = (r.width * 4) as usize;
    for y in 0..r.height {
        let src = (y * r.width * 4) as usize;
        let dst = (((y + oy) * side + ox) * 4) as usize;
        px[dst..dst + row].copy_from_slice(&r.rgba[src..src + row]);
    }
    Rendered {
        rgba: px,
        width: side,
        height: side,
        template: r.template,
    }
}

/// PNG bytes of a rendering, for the live preview in Settings.
pub fn to_png(r: &Rendered) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, r.width, r.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        if let Ok(mut w) = enc.write_header() {
            let _ = w.write_image_data(&r.rgba);
        }
    }
    out
}

/// "3h", "19m", "2d" for the menu bar.
pub fn short_countdown(secs: i64) -> String {
    let m = (secs.max(0) + 59) / 60;
    match m {
        0..=59 => format!("{m}m"),
        60..=2879 => format!("{}h", m / 60),
        _ => format!("{}d", m / 1440),
    }
}

/// Short abbreviation for a provider key (custom providers use two letters of their name).
pub fn abbreviation(key: &str, display: &str) -> String {
    let known = match key {
        "claude" => "CL",
        "openai" => "GPT",
        "grok" => "GR",
        "cursor" => "CU",
        "copilot" => "GH",
        "gemini" => "GM",
        "antigravity" => "AG",
        "windsurf" => "WS",
        "kiro" => "KR",
        "jetbrains" => "JB",
        "amp" => "AM",
        "factory" => "FD",
        "augment" => "AU",
        "zed" => "ZD",
        "warp" => "WP",
        "openrouter" => "OR",
        "openai-api" => "OA",
        "anthropic-api" => "AN",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    display
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(focus: f64) -> ProviderSeg {
        ProviderSeg {
            label: "CX".into(),
            top: Some(focus),
            bottom: Some(80.0),
            focus: Some(focus),
            countdown: Some("3h".into()),
            dim: false,
            brand: crate::catalog::brand_for("claude", &[]),
        }
    }

    fn alpha_rows(r: &Rendered, x0: u32, x1: u32) -> Vec<u32> {
        (0..r.height)
            .filter(|&y| {
                (x0..x1.min(r.width)).any(|x| r.rgba[((y * r.width + x) * 4 + 3) as usize] > 100)
            })
            .collect()
    }

    #[test]
    fn elements_widen_the_image() {
        let m = TrayModel {
            segs: vec![seg(72.0)],
            today_spend: Some(39.86),
            balance: Some(128.4),
            alert: false,
        };
        let base = TrayPrefs {
            percent: false,
            ..Default::default()
        };
        let icon_only = render(&m, &base, false);
        assert_eq!(icon_only.height, 36);
        let rich = render(
            &m,
            &TrayPrefs {
                percent: true,
                label: true,
                countdown: true,
                today_spend: true,
                balance: true,
                ..base.clone()
            },
            false,
        );
        assert!(rich.width > icon_only.width);
        assert_eq!(rich.template, cfg!(target_os = "macos"));
        let colored = render(
            &m,
            &TrayPrefs {
                color: TrayColor::Level,
                ..base
            },
            true,
        );
        assert!(!colored.template);
        assert_eq!(
            colored.rgba.len() as u32,
            colored.width * colored.height * 4
        );
    }

    #[test]
    fn percent_text_is_vertically_centered_with_the_meter() {
        if font().is_none() {
            return; // no system font in this environment
        }
        let m = TrayModel {
            segs: vec![seg(72.0)],
            ..Default::default()
        };
        let r = render(&m, &TrayPrefs::default(), false);
        let meter = alpha_rows(&r, 4, 4 + METER_W as u32);
        let text = alpha_rows(&r, 4 + METER_W as u32 + 4, r.width);
        let center = |rows: &[u32]| (rows[0] + rows[rows.len() - 1]) as f64 / 2.0;
        assert!(!meter.is_empty() && !text.is_empty());
        assert!(
            (center(&meter) - center(&text)).abs() <= 1.5,
            "meter {meter:?} text {text:?}"
        );
    }

    #[test]
    fn brand_color_only_tints_the_abbreviation() {
        if font().is_none() {
            return;
        }
        let m = TrayModel {
            segs: vec![seg(72.0)],
            ..Default::default()
        };
        let label_only = |color, dark| {
            let r = render(
                &m,
                &TrayPrefs {
                    icon: TrayIcon::None,
                    percent: false,
                    label: true,
                    color,
                    ..Default::default()
                },
                dark,
            );
            let mut rgb: Vec<[u8; 3]> = r
                .rgba
                .chunks(4)
                .filter(|p| p[3] > 0)
                .map(|p| [p[0], p[1], p[2]])
                .collect();
            rgb.dedup();
            rgb
        };
        assert_eq!(label_only(TrayColor::Brand, true), vec![[0xFE, 0x8F, 0x5B]]);
        assert_eq!(
            label_only(TrayColor::Brand, false),
            vec![[0xAB, 0x45, 0x01]]
        );
        // ChatGPT's white would vanish on a light menu bar: it keeps the ink.
        let white = TrayModel {
            segs: vec![ProviderSeg {
                brand: crate::catalog::brand_for("openai", &[]),
                ..seg(72.0)
            }],
            ..Default::default()
        };
        let r = render(
            &white,
            &TrayPrefs {
                icon: TrayIcon::None,
                percent: false,
                label: true,
                color: TrayColor::Brand,
                ..Default::default()
            },
            false,
        );
        assert!(r
            .rgba
            .chunks(4)
            .filter(|p| p[3] > 0)
            .all(|p| p[..3] == [0, 0, 0]));
        assert_eq!(label_only(TrayColor::Level, true), vec![[255, 255, 255]]);
        // Meters keep their level colors in brand mode.
        let meter = render(
            &m,
            &TrayPrefs {
                percent: false,
                color: TrayColor::Brand,
                ..Default::default()
            },
            true,
        );
        assert!(meter
            .rgba
            .chunks(4)
            .any(|p| p[3] == 255 && p[..3] == [48, 209, 88]));
    }

    #[test]
    fn stacked_layout_and_helpers() {
        let m = TrayModel {
            segs: vec![seg(72.0), seg(10.0)],
            ..Default::default()
        };
        let r = render(
            &m,
            &TrayPrefs {
                layout: TrayLayout::Stacked,
                icon: TrayIcon::Ring,
                ..Default::default()
            },
            false,
        );
        assert!(r.width > 0);
        assert!(!to_png(&r).is_empty());
        let sq = squared(r);
        assert_eq!(sq.width, sq.height);
        assert_eq!(short_countdown(19 * 60), "19m");
        assert_eq!(short_countdown(3 * 3600 + 60), "3h");
        assert_eq!(short_countdown(5 * 86_400), "5d");
        assert_eq!(abbreviation("openai", "ChatGPT"), "GPT");
        assert_eq!(abbreviation("grok", "Grok"), "GR");
        assert_eq!(abbreviation("antigravity", "Antigravity"), "AG");
        assert_eq!(abbreviation("custom:x", "Sub2API"), "SU");
        assert_eq!(money(39.861), "$39.86");
        assert_eq!(money(1234.0), "$1.2k");
    }

    #[test]
    fn renders_every_combination() {
        let models = [
            TrayModel::default(),
            TrayModel {
                segs: vec![seg(0.0)],
                today_spend: Some(73.3),
                balance: None,
                alert: false,
            },
            TrayModel {
                segs: vec![seg(72.0), seg(10.0), seg(55.0)],
                today_spend: Some(0.0),
                balance: Some(1478.3),
                alert: true,
            },
        ];
        for m in &models {
            for icon in [TrayIcon::Meter, TrayIcon::Ring, TrayIcon::None] {
                for layout in [TrayLayout::Inline, TrayLayout::Stacked] {
                    for color in [TrayColor::Mono, TrayColor::Level, TrayColor::Brand] {
                        for bits in 0..32u8 {
                            let p = TrayPrefs {
                                icon,
                                layout,
                                color,
                                percent: bits & 1 != 0,
                                label: bits & 2 != 0,
                                countdown: bits & 4 != 0,
                                today_spend: bits & 8 != 0,
                                balance: bits & 16 != 0,
                                ..Default::default()
                            };
                            for dark in [false, true] {
                                let r = render(m, &p, dark);
                                assert_eq!(r.rgba.len() as u32, r.width * r.height * 4);
                                assert!(r.width > 0);
                            }
                        }
                    }
                }
            }
        }
    }
}
