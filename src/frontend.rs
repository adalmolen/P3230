//! The window: a Philips P3230 desk with its colour monitor, the system
//! unit with LEDs, buttons and the two diskette drives, a CRT picture and
//! the F12 host menu.

use crate::config::Config;
use crate::disk;
use crate::machine::{CPU_HZ, Machine};
use minifb::{CursorStyle, Key, KeyRepeat, MouseButton, MouseMode, Scale, ScaleMode, Window, WindowOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const W: usize = 1024;
const H: usize = 960;
/// The visible picture area on the tube (4:3).
const GX: usize = 160;
const GY: usize = 52;
const GW: usize = 704;
const GH: usize = 528;

static FONT16: &[u8; 4096] = include_bytes!("../assets/font8x16.bin");

#[derive(Clone, Copy)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Rect {
    const fn new(x: usize, y: usize, w: usize, h: usize) -> Rect {
        Rect { x, y, w, h }
    }
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x as f32 && py >= self.y as f32 && px < (self.x + self.w) as f32 && py < (self.y + self.h) as f32
    }
}

// clickable parts of the system unit
// lower drive: A: 5.25" 1.2 MB, upper drive: B: 3.5" 1.44 MB (as on the real P3230)
const BAY_A: Rect = Rect::new(694, 806, 264, 88);
const BAY_B: Rect = Rect::new(694, 704, 226, 86);
const BTN_POWER: Rect = Rect::new(928, 708, 30, 78);
const BTN_TURBO: Rect = Rect::new(550, 758, 46, 18);
const BTN_RESET: Rect = Rect::new(604, 758, 46, 18);
const LED_POWER: Rect = Rect::new(566, 734, 10, 5);
const LED_TURBO: Rect = Rect::new(594, 734, 10, 5);
const LED_HDD: Rect = Rect::new(622, 734, 10, 5);
const LED_A: Rect = Rect::new(BAY_A.x + 14, BAY_A.y + 70, 12, 5);
const LED_B: Rect = Rect::new(BAY_B.x + 14, BAY_B.y + 66, 12, 4);
const LED_MON: Rect = Rect::new(852, 614, 8, 8);

// ------------------------------------------------------------------ drawing
fn rgb(r: u32, g: u32, b: u32) -> u32 {
    (r.min(255) << 16) | (g.min(255) << 8) | b.min(255)
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |s: u32| {
        let x = ((a >> s) & 0xFF) as f32;
        let y = ((b >> s) & 0xFF) as f32;
        (x + (y - x) * t) as u32
    };
    rgb(ch(16), ch(8), ch(0))
}

fn shade(c: u32, f: f32) -> u32 {
    let ch = |s: u32| ((((c >> s) & 0xFF) as f32) * f) as u32;
    rgb(ch(16), ch(8), ch(0))
}

struct Canvas<'a> {
    px: &'a mut [u32],
}

impl Canvas<'_> {
    fn put(&mut self, x: usize, y: usize, c: u32) {
        if x < W && y < H {
            self.px[y * W + x] = c;
        }
    }

    fn fill(&mut self, r: Rect, c: u32) {
        for y in r.y..(r.y + r.h).min(H) {
            for x in r.x..(r.x + r.w).min(W) {
                self.px[y * W + x] = c;
            }
        }
    }

    /// Rounded rectangle with a vertical gradient.
    fn rounded(&mut self, r: Rect, rad: usize, top: u32, bottom: u32) {
        let rad = rad as f32;
        for y in r.y..(r.y + r.h).min(H) {
            let c = mix(top, bottom, (y - r.y) as f32 / r.h.max(1) as f32);
            for x in r.x..(r.x + r.w).min(W) {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let cx = fx.clamp(r.x as f32 + rad, (r.x + r.w) as f32 - rad);
                let cy = fy.clamp(r.y as f32 + rad, (r.y + r.h) as f32 - rad);
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                if d <= rad - 0.5 {
                    self.px[y * W + x] = c;
                } else if d < rad + 0.5 {
                    let i = y * W + x;
                    self.px[i] = mix(c, self.px[i], d - (rad - 0.5));
                }
            }
        }
    }

    fn hline(&mut self, x: usize, y: usize, w: usize, c: u32) {
        self.fill(Rect::new(x, y, w, 1), c);
    }

    fn vline(&mut self, x: usize, y: usize, h: usize, c: u32) {
        self.fill(Rect::new(x, y, 1, h), c);
    }

    /// Bevelled frame: light top/left, dark bottom/right.
    fn bevel(&mut self, r: Rect, light: u32, dark: u32) {
        self.hline(r.x, r.y, r.w, light);
        self.vline(r.x, r.y, r.h, light);
        self.hline(r.x, r.y + r.h - 1, r.w, dark);
        self.vline(r.x + r.w - 1, r.y, r.h, dark);
    }

    fn text(&mut self, x: usize, y: usize, s: &str, c: u32, scale: usize) {
        draw_text(self.px, W, x, y, s, c, scale);
    }

    fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, c: u32) {
        let x0 = (cx - rx - 1.0).max(0.0) as usize;
        let y0 = (cy - ry - 1.0).max(0.0) as usize;
        for y in y0..((cy + ry + 2.0) as usize).min(H) {
            for x in x0..((cx + rx + 2.0) as usize).min(W) {
                let dx = (x as f32 + 0.5 - cx) / rx;
                let dy = (y as f32 + 0.5 - cy) / ry;
                let d = (dx * dx + dy * dy).sqrt();
                if d <= 1.0 {
                    let i = y * W + x;
                    let edge = ((1.0 - d) * rx.min(ry)).clamp(0.0, 1.0);
                    self.px[i] = mix(self.px[i], c, edge);
                }
            }
        }
    }
}

/// Map a character to its code page 437 glyph.
fn cp437(c: char) -> u8 {
    match c {
        ' '..='~' => c as u8,
        '½' => 0xAB,
        '¼' => 0xAC,
        '═' => 0xCD,
        '║' => 0xBA,
        '╔' => 0xC9,
        '╗' => 0xBB,
        '╚' => 0xC8,
        '╝' => 0xBC,
        '─' => 0xC4,
        '►' => 0x10,
        '◄' => 0x11,
        '█' => 0xDB,
        '░' => 0xB0,
        '▒' => 0xB1,
        '▓' => 0xB2,
        'é' => 0x82,
        'ë' => 0x89,
        'ï' => 0x8B,
        '·' => 0xFA,
        '•' => 0x07,
        _ => b'?',
    }
}

fn draw_text(px: &mut [u32], stride: usize, x: usize, y: usize, s: &str, c: u32, scale: usize) {
    let rows = px.len() / stride;
    for (i, ch) in s.chars().enumerate() {
        let g = cp437(ch) as usize * 16;
        for row in 0..16 {
            let bits = FONT16[g + row];
            for col in 0..8 {
                if bits & (0x80 >> col) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let xx = x + (i * 8 + col) * scale + sx;
                            let yy = y + row * scale + sy;
                            if xx < stride && yy < rows {
                                px[yy * stride + xx] = c;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Small 8x8 lettering (button labels).
fn draw_text8(px: &mut [u32], stride: usize, x: usize, y: usize, s: &str, c: u32) {
    let rows = px.len() / stride;
    for (i, ch) in s.chars().enumerate() {
        let g = cp437(ch) as usize * 8;
        for row in 0..8 {
            let bits = crate::ega::FONT8[g + row];
            for col in 0..8 {
                let (xx, yy) = (x + i * 8 + col, y + row);
                if bits & (0x80 >> col) != 0 && xx < stride && yy < rows {
                    px[yy * stride + xx] = c;
                }
            }
        }
    }
}

/// The Philips shield: a blue shield with waves and stars.
fn philips_shield(cv: &mut Canvas, x: usize, y: usize, s: f32) {
    let blue = rgb(0x1d, 0x3f, 0x95);
    let w = (24.0 * s) as usize;
    let h = (30.0 * s) as usize;
    for yy in 0..h {
        let fy = yy as f32 / h as f32;
        // shield outline: straight sides, rounded point at the bottom
        let half = if fy < 0.6 { 1.0 } else { (1.0 - ((fy - 0.6) / 0.4).powi(2)).max(0.0).sqrt() };
        let hw = (w as f32 / 2.0 * half) as usize;
        let cx = x + w / 2;
        for xx in cx.saturating_sub(hw)..cx + hw {
            cv.put(xx, y + yy, blue);
        }
    }
    // waves
    let white = rgb(0xF4, 0xF4, 0xEE);
    for k in 0..3 {
        let base = y as f32 + h as f32 * (0.38 + k as f32 * 0.1);
        for xx in 0..(w as f32 * 0.8) as usize {
            let fx = xx as f32 / (w as f32 * 0.8);
            let yy = base + (fx * std::f32::consts::TAU * 1.5).sin() * 1.4 * s;
            cv.put(x + (w as f32 * 0.1) as usize + xx, yy as usize, white);
        }
    }
    // stars
    for (sx, sy) in [(0.25, 0.18), (0.75, 0.82), (0.3, 0.78), (0.7, 0.2)] {
        let px = x as f32 + w as f32 * sx;
        let py = y as f32 + h as f32 * sy * 0.85;
        cv.ellipse(px, py, 1.2 * s, 1.2 * s, white);
    }
}

/// The static parts of the scene, drawn once.
fn draw_scene(bg: &mut [u32]) {
    let mut cv = Canvas { px: bg };
    // wall and desk
    for y in 0..H {
        let c = if y < 924 { mix(rgb(0x2E, 0x2A, 0x26), rgb(0x1B, 0x19, 0x17), y as f32 / 924.0) } else { mix(rgb(0x5E, 0x43, 0x30), rgb(0x3A, 0x29, 0x1D), (y - 924) as f32 / 36.0) };
        for x in 0..W {
            cv.px[y * W + x] = c;
        }
    }
    for k in 0..6 {
        let y = 928 + k * 6;
        for x in 0..W {
            let wob = ((x as f32 * 0.013 + k as f32).sin() * 2.0) as isize;
            let yy = (y as isize + wob) as usize;
            if yy < H {
                let i = yy * W + x;
                cv.px[i] = shade(cv.px[i], 0.9);
            }
        }
    }
    // shadow of the computer on the desk
    cv.rounded(Rect::new(40, 914, 950, 16), 8, rgb(0x2A, 0x1E, 0x15), rgb(0x34, 0x25, 0x1A));

    // ------------------------------------------------------------ monitor
    let case_top = rgb(0xDD, 0xD8, 0xC9);
    let case_bot = rgb(0xC0, 0xBA, 0xAA);
    // stand
    cv.rounded(Rect::new(420, 640, 184, 32), 6, rgb(0xB9, 0xB3, 0xA3), rgb(0x9C, 0x96, 0x87));
    cv.rounded(Rect::new(100, 10, 824, 640), 22, case_top, case_bot);
    cv.rounded(Rect::new(102, 12, 820, 6), 3, rgb(0xEC, 0xE8, 0xDC), case_top);
    // recess around the tube
    cv.rounded(Rect::new(GX - 22, GY - 20, GW + 44, GH + 40), 16, rgb(0x8E, 0x89, 0x7B), rgb(0xB0, 0xAA, 0x9A));
    cv.rounded(Rect::new(GX - 14, GY - 12, GW + 28, GH + 24), 14, rgb(0x2A, 0x2A, 0x27), rgb(0x3A, 0x39, 0x35));
    cv.rounded(Rect::new(GX - 8, GY - 7, GW + 16, GH + 14), 18, rgb(0x0E, 0x10, 0x0F), rgb(0x0B, 0x0C, 0x0C));
    // badge and controls below the picture
    philips_shield(&mut cv, 152, 600, 0.9);
    cv.text(180, 598, "PHILIPS", rgb(0x1D, 0x3F, 0x95), 2);
    cv.text(320, 612, "CM 8833  COLOUR MONITOR", rgb(0x6A, 0x66, 0x5C), 1);
    for kx in [700.0f32, 740.0, 780.0] {
        cv.ellipse(kx, 618.0, 9.0, 9.0, rgb(0x8A, 0x85, 0x78));
        cv.ellipse(kx - 1.0, 617.0, 7.0, 7.0, rgb(0xB5, 0xB0, 0xA2));
    }
    cv.rounded(Rect::new(820, 608, 26, 20), 4, rgb(0x5A, 0x57, 0x50), rgb(0x3E, 0x3C, 0x37));
    // vent slots on the monitor top
    for k in 0..14 {
        cv.fill(Rect::new(380 + k * 20, 22, 12, 3), rgb(0xA6, 0xA0, 0x91));
    }

    // -------------------------------------------------------- system unit
    // wide, flat desktop case in warm beige, like the photo of the P3230
    let su = Rect::new(30, 668, 964, 252);
    cv.rounded(su, 6, rgb(0xE6, 0xE1, 0xD2), rgb(0xC9, 0xC3, 0xB2));
    cv.fill(Rect::new(32, 680, 960, 2), rgb(0xB0, 0xAA, 0x9A));
    cv.fill(Rect::new(32, 682, 960, 1), rgb(0xF2, 0xEE, 0xE2));
    cv.fill(Rect::new(32, 912, 960, 4), rgb(0x9A, 0x94, 0x85));
    for fx in [60usize, 930] {
        cv.rounded(Rect::new(fx, 916, 36, 8), 3, rgb(0x22, 0x21, 0x1F), rgb(0x18, 0x17, 0x16));
    }
    // dark name strip: "P 3230", emblem, "PHILIPS"
    let strip = Rect::new(54, 696, 604, 24);
    cv.rounded(strip, 2, rgb(0x4A, 0x4A, 0x4C), rgb(0x34, 0x34, 0x36));
    cv.bevel(strip, rgb(0x2A, 0x2A, 0x2C), rgb(0xF0, 0xEC, 0xE0));
    cv.text(68, 700, "P 3230", rgb(0xE8, 0xE8, 0xE4), 1);
    philips_shield(&mut cv, 346, 699, 0.6);
    cv.text(590, 700, "PHILIPS", rgb(0xE8, 0xE8, 0xE4), 1);
    // LEDs and small buttons under the right end of the strip
    for r in [LED_POWER, LED_TURBO, LED_HDD] {
        cv.fill(Rect::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2), rgb(0x30, 0x2E, 0x2A));
    }
    // ventilation louvres
    for k in 0..19 {
        let y = 734 + k * 9;
        cv.fill(Rect::new(54, y, 486, 4), rgb(0x8A, 0x85, 0x78));
        cv.fill(Rect::new(54, y, 486, 1), rgb(0x6E, 0x6A, 0x60));
        cv.fill(Rect::new(54, y + 4, 486, 1), rgb(0xF0, 0xEC, 0xE0));
    }
    // drive frame
    let frame = Rect::new(680, 692, 292, 212);
    cv.rounded(frame, 4, rgb(0xC4, 0xBE, 0xAE), rgb(0xD2, 0xCC, 0xBC));
    cv.bevel(frame, rgb(0x9A, 0x94, 0x86), rgb(0xF0, 0xEC, 0xE0));
    for b in [BAY_B, BAY_A] {
        cv.rounded(b, 2, rgb(0xDE, 0xD8, 0xC8), rgb(0xCE, 0xC8, 0xB8));
        cv.bevel(b, rgb(0xF2, 0xEE, 0xE2), rgb(0x9A, 0x94, 0x86));
    }
    cv.text(BAY_B.x + BAY_B.w - 18, BAY_B.y + 6, "B", rgb(0x6A, 0x66, 0x5C), 1);
    cv.text(BAY_A.x + BAY_A.w - 18, BAY_A.y + 6, "A", rgb(0x6A, 0x66, 0x5C), 1);
    for r in [LED_A, LED_B] {
        cv.fill(Rect::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2), rgb(0x30, 0x2E, 0x2A));
    }
    cv.text(70, 934, "F12 = menu   click a diskette drive to insert or eject a diskette", rgb(0xB8, 0xA8, 0x94), 1);
}

/// Drive bays, buttons and LEDs (change while running).
fn draw_dynamic(px: &mut [u32], st: &Lamps) {
    let mut cv = Canvas { px };
    let led = |on: bool, c: u32| if on { c } else { shade(c, 0.22) };
    let green = rgb(0x50, 0xFF, 0x60);
    let amber = rgb(0xFF, 0xB0, 0x20);
    let red = rgb(0xFF, 0x40, 0x30);
    cv.fill(LED_POWER, led(st.power, green));
    cv.fill(LED_TURBO, led(st.turbo, amber));
    cv.fill(LED_HDD, led(st.hdd, red));
    cv.fill(LED_A, led(st.fd[0], green));
    cv.fill(LED_B, led(st.fd[1], amber));
    cv.ellipse(LED_MON.x as f32 + 4.0, LED_MON.y as f32 + 4.0, 3.5, 3.5, led(st.power, green));
    // glow of lit LEDs
    for (r, on, c) in [(LED_POWER, st.power, green), (LED_TURBO, st.turbo, amber), (LED_HDD, st.hdd, red), (LED_A, st.fd[0], green), (LED_B, st.fd[1], amber)] {
        if on {
            for y in r.y.saturating_sub(3)..r.y + r.h + 3 {
                for x in r.x.saturating_sub(3)..r.x + r.w + 3 {
                    if !r.contains(x as f32, y as f32) {
                        let i = y * W + x;
                        cv.px[i] = mix(cv.px[i], c, 0.25);
                    }
                }
            }
        }
    }

    // buttons
    let btn = |cv: &mut Canvas, r: Rect, pressed: bool, top: u32, bot: u32| {
        let (t, b) = if pressed { (bot, top) } else { (top, bot) };
        cv.rounded(r, 2, t, b);
        cv.bevel(r, if pressed { shade(bot, 0.8) } else { mix(top, 0xFFFFFF, 0.4) }, shade(bot, 0.6));
    };
    btn(&mut cv, BTN_TURBO, st.turbo, rgb(0xC8, 0xC2, 0xB2), rgb(0xA8, 0xA2, 0x92));
    btn(&mut cv, BTN_RESET, false, rgb(0xC8, 0xC2, 0xB2), rgb(0xA8, 0xA2, 0x92));
    // printed labels, moving down with the button when it is pressed
    for (r, label, pressed) in [(BTN_TURBO, "TURBO", st.turbo), (BTN_RESET, "RESET", false)] {
        let x = r.x + (r.w - label.len() * 8) / 2;
        let y = r.y + (r.h - 8) / 2 + pressed as usize;
        draw_text8(cv.px, W, x, y, label, rgb(0x4A, 0x46, 0x3E));
    }
    // big power switch beside the upper drive
    btn(&mut cv, BTN_POWER, st.power, rgb(0xDA, 0xD4, 0xC4), rgb(0xB4, 0xAE, 0x9E));
    let mark = if st.power { rgb(0x50, 0x50, 0x50) } else { rgb(0x90, 0x8A, 0x7C) };
    cv.fill(Rect::new(BTN_POWER.x + 14, BTN_POWER.y + 10, 2, 12), mark);

    // upper drive B: 3.5", slot with flap and push button
    let slot = Rect::new(BAY_B.x + 24, BAY_B.y + 32, 150, 12);
    cv.fill(slot, rgb(0x26, 0x26, 0x26));
    cv.bevel(slot, rgb(0x55, 0x55, 0x55), rgb(0xF0, 0xEC, 0xE0));
    if st.disk[1] {
        cv.fill(Rect::new(slot.x + 4, slot.y + 3, slot.w - 8, 6), rgb(0x24, 0x3A, 0x70));
        cv.fill(Rect::new(slot.x + 4, slot.y + 3, slot.w - 8, 1), rgb(0x40, 0x5A, 0x95));
    } else {
        cv.fill(Rect::new(slot.x + 3, slot.y + 4, slot.w - 6, 4), rgb(0x3A, 0x3A, 0x3A));
    }
    let ej = Rect::new(BAY_B.x + 184, BAY_B.y + 32, 26, 12);
    cv.rounded(ej, 2, rgb(0xC4, 0xBE, 0xAE), rgb(0xA4, 0x9E, 0x90));
    cv.bevel(ej, rgb(0xF0, 0xEC, 0xE0), rgb(0x7A, 0x75, 0x69));

    // lower drive A: 5.25", slot with the turning lever in the middle
    let slot = Rect::new(BAY_A.x + 24, BAY_A.y + 36, 216, 14);
    cv.fill(slot, rgb(0x14, 0x14, 0x14));
    cv.bevel(slot, rgb(0x55, 0x55, 0x55), rgb(0xF0, 0xEC, 0xE0));
    let cx = slot.x + slot.w / 2;
    if st.disk[0] {
        // diskette jacket in the slot, lever turned down (closed)
        cv.fill(Rect::new(slot.x + 4, slot.y + 4, slot.w - 8, 6), rgb(0x26, 0x26, 0x28));
        cv.fill(Rect::new(slot.x + 4, slot.y + 4, slot.w - 8, 1), rgb(0x4A, 0x4A, 0x4C));
        cv.rounded(Rect::new(cx - 7, slot.y - 22, 14, 58), 4, rgb(0xCE, 0xC8, 0xB8), rgb(0xA8, 0xA2, 0x94));
        cv.bevel(Rect::new(cx - 7, slot.y - 22, 14, 58), rgb(0xF0, 0xEC, 0xE0), rgb(0x7A, 0x75, 0x69));
    } else {
        cv.rounded(Rect::new(cx - 30, slot.y, 60, 14), 4, rgb(0xCE, 0xC8, 0xB8), rgb(0xA8, 0xA2, 0x94));
        cv.bevel(Rect::new(cx - 30, slot.y, 60, 14), rgb(0xF0, 0xEC, 0xE0), rgb(0x7A, 0x75, 0x69));
    }
}

struct Lamps {
    power: bool,
    turbo: bool,
    hdd: bool,
    fd: [bool; 2],
    disk: [bool; 2],
}

// ----------------------------------------------------------------- CRT
/// Precomputed per-pixel tables for the picture tube.
struct Crt {
    /// brightness (0..256) per glass pixel: rounded corners and vignette
    vign: Vec<u16>,
    /// additive reflection per glass pixel
    glare: Vec<u8>,
}

impl Crt {
    fn new() -> Crt {
        let mut vign = vec![0u16; GW * GH];
        let mut glare = vec![0u8; GW * GH];
        let rad = 22.0f32;
        for y in 0..GH {
            for x in 0..GW {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let cx = fx.clamp(rad, GW as f32 - rad);
                let cy = fy.clamp(rad, GH as f32 - rad);
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                let corner = (rad + 0.5 - d).clamp(0.0, 1.0);
                // brighter in the middle, darker at the edges of the tube
                let nx = (fx / GW as f32) * 2.0 - 1.0;
                let ny = (fy / GH as f32) * 2.0 - 1.0;
                let v = 1.0 - 0.18 * (nx * nx * nx * nx) - 0.22 * (ny * ny * ny * ny) - 0.06 * (nx * nx + ny * ny);
                vign[y * GW + x] = (v * corner * 256.0) as u16;
                // soft window reflection in the upper left of the curved glass
                let gx = (fx / GW as f32 - 0.22) / 0.28;
                let gy = (fy / GH as f32 - 0.16) / 0.16;
                let g = (1.0 - (gx * gx + gy * gy)).max(0.0);
                glare[y * GW + x] = (g * g * 9.0 * corner) as u8 + (corner * 3.0) as u8;
            }
        }
        Crt { vign, glare }
    }

    /// Draw the emulated screen (sw x sh) onto the glass.
    #[allow(clippy::too_many_arguments)]
    fn draw(&self, out: &mut [u32], src: &[u32], sw: usize, sh: usize, effect: bool, brightness: f32, collapse: Option<f32>) {
        let glass = rgb(0x0E, 0x10, 0x0F);
        // horizontal mapping with a soft (linear) filter
        let mut xmap = Vec::with_capacity(GW);
        for x in 0..GW {
            let f = ((x as f32 + 0.5) * sw as f32 / GW as f32 - 0.5).max(0.0);
            let i = (f as usize).min(sw.saturating_sub(1));
            let t = if effect { ((f - i as f32) * 256.0) as u32 } else if f - i as f32 >= 0.5 { 256 } else { 0 };
            xmap.push((i, (i + 1).min(sw.saturating_sub(1)), t.min(256)));
        }
        let scan_depth = if sh <= 300 { 0.55 } else { 0.28 };
        let bright = (brightness.clamp(0.0, 1.0) * 256.0) as u32;
        for y in 0..GH {
            let pos = (y as f32 + 0.5) * sh as f32 / GH as f32;
            let sy = (pos as usize).min(sh.saturating_sub(1));
            let t = pos - sy as f32;
            let mut row_b = if effect {
                let d = (t - 0.5).abs() * 2.0;
                ((1.0 - scan_depth * d * d) * 256.0) as u32
            } else {
                256
            };
            // power-off: picture collapses to a line, then a dot
            let mut keep_x = (0usize, GW);
            if let Some(c) = collapse {
                let hh = (GH as f32 * (1.0 - c * 4.0).max(0.004)) as usize;
                let cy = GH / 2;
                if y + hh / 2 < cy || y > cy + hh / 2 {
                    row_b = 0;
                } else {
                    row_b = 256 + (c * 900.0) as u32;
                }
                let hw = (GW as f32 * (1.0 - (c - 0.25).max(0.0) * 1.3).max(0.0)) as usize / 2;
                keep_x = (GW / 2 - hw.min(GW / 2), GW / 2 + hw.min(GW / 2));
            }
            let row = &src[sy * sw..sy * sw + sw];
            let o = (GY + y) * W + GX;
            for x in 0..GW {
                let vi = y * GW + x;
                let v = self.vign[vi] as u32;
                if v == 0 {
                    out[o + x] = glass;
                    continue;
                }
                let (a, b, f) = xmap[x];
                let (pa, pb) = if collapse.is_some() {
                    if x >= keep_x.0 && x < keep_x.1 { (0xFFFFFF, 0xFFFFFF) } else { (0, 0) }
                } else {
                    (row[a], row[b])
                };
                let k = (row_b * bright >> 8) * v >> 8;
                let g = if effect { self.glare[vi] as u32 } else { 0 };
                let ch = |s: u32| {
                    let ca = (pa >> s) & 0xFF;
                    let cb = (pb >> s) & 0xFF;
                    let c = (ca * (256 - f) + cb * f) >> 8;
                    // glass tint + phosphor glow (slight lift of dark levels)
                    ((c * k >> 8) + g + 14 * v / 256).min(255)
                };
                let mut r = ch(16);
                let mut gg = ch(8);
                let mut bb = ch(0);
                if effect {
                    // aperture grille: faint RGB triads
                    match (GX + x) % 3 {
                        0 => {
                            gg = gg * 230 >> 8;
                            bb = bb * 230 >> 8;
                        }
                        1 => {
                            r = r * 230 >> 8;
                            bb = bb * 230 >> 8;
                        }
                        _ => {
                            r = r * 230 >> 8;
                            gg = gg * 230 >> 8;
                        }
                    }
                }
                out[o + x] = rgb(r, gg, bb);
            }
        }
    }
}

// ---------------------------------------------------------- keyboard map
/// XT (set 1) scancode for a host key; bool = extended (E0 prefix).
fn scancode(k: Key) -> Option<(u8, bool)> {
    use Key::*;
    Some(match k {
        Escape => (0x01, false),
        Key1 => (0x02, false),
        Key2 => (0x03, false),
        Key3 => (0x04, false),
        Key4 => (0x05, false),
        Key5 => (0x06, false),
        Key6 => (0x07, false),
        Key7 => (0x08, false),
        Key8 => (0x09, false),
        Key9 => (0x0A, false),
        Key0 => (0x0B, false),
        Minus => (0x0C, false),
        Equal => (0x0D, false),
        Backspace => (0x0E, false),
        Tab => (0x0F, false),
        Q => (0x10, false),
        W => (0x11, false),
        E => (0x12, false),
        R => (0x13, false),
        T => (0x14, false),
        Y => (0x15, false),
        U => (0x16, false),
        I => (0x17, false),
        O => (0x18, false),
        P => (0x19, false),
        LeftBracket => (0x1A, false),
        RightBracket => (0x1B, false),
        Enter => (0x1C, false),
        LeftCtrl => (0x1D, false),
        A => (0x1E, false),
        S => (0x1F, false),
        D => (0x20, false),
        F => (0x21, false),
        G => (0x22, false),
        H => (0x23, false),
        J => (0x24, false),
        K => (0x25, false),
        L => (0x26, false),
        Semicolon => (0x27, false),
        Apostrophe => (0x28, false),
        Backquote => (0x29, false),
        LeftShift => (0x2A, false),
        Backslash => (0x2B, false),
        Z => (0x2C, false),
        X => (0x2D, false),
        C => (0x2E, false),
        V => (0x2F, false),
        B => (0x30, false),
        N => (0x31, false),
        M => (0x32, false),
        Comma => (0x33, false),
        Period => (0x34, false),
        Slash => (0x35, false),
        RightShift => (0x36, false),
        NumPadAsterisk => (0x37, false),
        LeftAlt => (0x38, false),
        Space => (0x39, false),
        CapsLock => (0x3A, false),
        F1 => (0x3B, false),
        F2 => (0x3C, false),
        F3 => (0x3D, false),
        F4 => (0x3E, false),
        F5 => (0x3F, false),
        F6 => (0x40, false),
        F7 => (0x41, false),
        F8 => (0x42, false),
        F9 => (0x43, false),
        F10 => (0x44, false),
        NumLock => (0x45, false),
        ScrollLock => (0x46, false),
        NumPad7 => (0x47, false),
        NumPad8 => (0x48, false),
        NumPad9 => (0x49, false),
        NumPadMinus => (0x4A, false),
        NumPad4 => (0x4B, false),
        NumPad5 => (0x4C, false),
        NumPad6 => (0x4D, false),
        NumPadPlus => (0x4E, false),
        NumPad1 => (0x4F, false),
        NumPad2 => (0x50, false),
        NumPad3 => (0x51, false),
        NumPad0 => (0x52, false),
        NumPadDot => (0x53, false),
        F11 => (0x57, false),
        NumPadEnter => (0x1C, true),
        RightCtrl => (0x1D, true),
        NumPadSlash => (0x35, true),
        RightAlt => (0x38, true),
        Home => (0x47, true),
        Up => (0x48, true),
        PageUp => (0x49, true),
        Left => (0x4B, true),
        Right => (0x4D, true),
        End => (0x4F, true),
        Down => (0x50, true),
        PageDown => (0x51, true),
        Insert => (0x52, true),
        Delete => (0x53, true),
        _ => return None,
    })
}

fn is_modifier(k: Key) -> bool {
    matches!(k, Key::LeftShift | Key::RightShift | Key::LeftCtrl | Key::RightCtrl | Key::LeftAlt | Key::RightAlt | Key::CapsLock | Key::NumLock | Key::ScrollLock)
}

fn send_key(m: &mut Machine, k: Key, make: bool) {
    if k == Key::Pause {
        if make {
            for c in [0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5] {
                m.key(c);
            }
        }
        return;
    }
    if let Some((sc, ext)) = scancode(k) {
        if ext {
            m.key(0xE0);
        }
        m.key(if make { sc } else { sc | 0x80 });
    }
}

// ----------------------------------------------------------------- menu
#[derive(Clone, Copy, PartialEq)]
enum Action {
    Pick(usize),
    Eject(usize),
    NewDisk(usize),
    SyncHost,
    Turbo,
    Crt,
    Sounds,
    Volume,
    CtrlAltDel,
    Reset,
    Power,
    Quit,
}

const MENU: [Action; 14] = [
    Action::Pick(0),
    Action::Eject(0),
    Action::Pick(1),
    Action::Eject(1),
    Action::NewDisk(0),
    Action::NewDisk(1),
    Action::SyncHost,
    Action::Turbo,
    Action::Crt,
    Action::Sounds,
    Action::Volume,
    Action::CtrlAltDel,
    Action::Reset,
    Action::Quit,
];

struct Ui {
    cfg: Config,
    cfg_path: PathBuf,
    base: PathBuf,
    powered: bool,
    power_changed: Instant,
    menu_open: bool,
    menu_sel: usize,
    osd: Option<(String, Instant)>,
    held: Vec<Key>,
    repeat_key: Option<Key>,
    repeat_at: Instant,
    mouse_was_down: bool,
    cursor_hidden: bool,
    /// last host mouse position over the picture (scene coordinates)
    last_mouse: Option<(f32, f32)>,
    quit: bool,
}

fn yes_no(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

impl Ui {
    fn label(&self, m: &Machine, a: Action) -> String {
        let dname = |d: usize| m.floppy_name(d).unwrap_or_else(|| "empty".into());
        match a {
            Action::Pick(0) => format!("Diskette A: 5¼\" insert...    [{}]", short(&dname(0), 14)),
            Action::Pick(_) => format!("Diskette B: 3½\" insert...    [{}]", short(&dname(1), 14)),
            Action::Eject(0) => "Diskette A: eject".into(),
            Action::Eject(_) => "Diskette B: eject".into(),
            Action::NewDisk(0) => "New blank diskette in A: (1.2 MB)...".into(),
            Action::NewDisk(_) => "New blank diskette in B: (1.44 MB)...".into(),
            Action::SyncHost => "Write host folder (D:) now".into(),
            Action::Turbo => format!("Turbo (as fast as possible)    {}", yes_no(m.bus.turbo)),
            Action::Crt => format!("CRT look (scanlines, glass)    {}", yes_no(self.cfg.crt_effect)),
            Action::Sounds => format!("Drive and fan sounds           {}", yes_no(m.bus.sfx.enabled)),
            Action::Volume => format!("Volume  ◄ {:3}% ►", (m.bus.volume * 100.0).round() as i32),
            Action::CtrlAltDel => "Ctrl+Alt+Del (warm boot)".into(),
            Action::Reset => "Reset button (cold boot)".into(),
            Action::Power => "Power switch".into(),
            Action::Quit => "Quit".into(),
        }
    }

    fn message(&mut self, s: impl Into<String>) {
        self.osd = Some((s.into(), Instant::now()));
    }

    fn floppy_dir(&self) -> PathBuf {
        Config::resolve(&self.base, &self.cfg.floppy_dir).unwrap_or_else(|| self.base.clone())
    }

    fn do_action(&mut self, m: &mut Machine, a: Action) {
        match a {
            Action::Pick(d) => {
                let title = if d == 0 { "Diskette for drive A: (5¼\" 1.2 MB)" } else { "Diskette for drive B: (3½\" 1.44 MB)" };
                let pick = rfd::FileDialog::new()
                    .set_title(title)
                    .set_directory(self.floppy_dir())
                    .add_filter("Diskette images", &["img", "ima", "vfd", "flp", "dsk", "IMG", "IMA"])
                    .add_filter("All files", &["*"])
                    .pick_file();
                if let Some(p) = pick {
                    self.insert(m, d, &p);
                }
            }
            Action::Eject(d) => {
                if m.bus.floppy[d].is_some() {
                    m.eject_floppy(d);
                    self.set_floppy_cfg(d, None);
                    self.message(format!("{}: ejected", drive_letter(d)));
                }
            }
            Action::NewDisk(d) => {
                let size = if d == 0 { 1_228_800 } else { 1_474_560 };
                let _ = std::fs::create_dir_all(self.floppy_dir());
                let p = rfd::FileDialog::new()
                    .set_title("Save new diskette as")
                    .set_directory(self.floppy_dir())
                    .set_file_name("NEW.IMG")
                    .save_file();
                if let Some(p) = p {
                    match disk::create_formatted_floppy(&p, size) {
                        Ok(()) => self.insert(m, d, &p),
                        Err(e) => self.message(format!("Error: {}", e)),
                    }
                }
            }
            Action::SyncHost => {
                m.sync_host_now();
                let n = m.bus.hostfs.as_ref().map(|f| f.log.len()).unwrap_or(0);
                self.message(format!("D: written ({} changes in total)", n));
            }
            Action::Turbo => {
                m.bus.turbo = !m.bus.turbo;
                self.message(format!("Turbo {}", yes_no(m.bus.turbo)));
            }
            Action::Crt => {
                self.cfg.crt_effect = !self.cfg.crt_effect;
            }
            Action::Sounds => {
                m.bus.sfx.enabled = !m.bus.sfx.enabled;
                self.cfg.drive_sounds = m.bus.sfx.enabled;
            }
            Action::Volume => {}
            Action::CtrlAltDel => {
                for c in [0x1D, 0x38, 0xE0, 0x53, 0xE0, 0xD3, 0xB8, 0x9D] {
                    m.key(c);
                }
            }
            Action::Reset => {
                if self.powered {
                    m.sync_host_now();
                    m.power_on();
                    self.message("Reset");
                }
            }
            Action::Power => self.toggle_power(m),
            Action::Quit => self.quit = true,
        }
    }

    fn toggle_power(&mut self, m: &mut Machine) {
        self.powered = !self.powered;
        self.power_changed = Instant::now();
        if self.powered {
            m.power_on();
        } else {
            m.shutdown();
            m.bus.sfx.power = false;
            m.bus.audio.clear();
        }
    }

    fn insert(&mut self, m: &mut Machine, d: usize, p: &Path) {
        if m.bus.floppy[d].is_some() {
            m.eject_floppy(d);
        }
        match m.insert_floppy(d, p) {
            Ok(()) => {
                self.set_floppy_cfg(d, Some(p));
                let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                self.message(format!("{}: {}", drive_letter(d), name));
            }
            Err(e) => self.message(format!("{}: cannot open {}: {}", drive_letter(d), p.display(), e)),
        }
    }

    fn set_floppy_cfg(&mut self, d: usize, p: Option<&Path>) {
        let s = p.map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        if d == 0 {
            self.cfg.floppy_a = s;
        } else {
            self.cfg.floppy_b = s;
        }
    }

    fn release_all(&mut self, m: &mut Machine) {
        for k in std::mem::take(&mut self.held) {
            send_key(m, k, false);
        }
        self.repeat_key = None;
    }

    fn menu_key(&mut self, m: &mut Machine, k: Key) {
        match k {
            Key::Escape | Key::F12 => self.menu_open = false,
            Key::Up => self.menu_sel = (self.menu_sel + MENU.len() - 1) % MENU.len(),
            Key::Down => self.menu_sel = (self.menu_sel + 1) % MENU.len(),
            Key::Left | Key::Right if MENU[self.menu_sel] == Action::Volume => {
                let d = if k == Key::Left { -0.1 } else { 0.1 };
                m.bus.volume = ((m.bus.volume + d) * 10.0).round().clamp(0.0, 10.0) / 10.0;
                self.cfg.volume = m.bus.volume;
            }
            Key::Enter | Key::NumPadEnter | Key::Space => {
                let a = MENU[self.menu_sel];
                if !matches!(a, Action::Volume | Action::Crt | Action::Sounds | Action::Turbo) {
                    self.menu_open = false;
                }
                self.do_action(m, a);
            }
            _ => {}
        }
    }

    /// Menu geometry in screen pixels: (x, y, w, first item y, row height).
    fn menu_box() -> (usize, usize, usize, usize, usize) {
        let w = 54 * 8;
        let x = GX + (GW - w) / 2;
        let h = (MENU.len() + 6) * 16;
        let y = GY + (GH - h) / 2;
        (x, y, w, y + 3 * 16, 16)
    }

    fn draw_menu(&self, m: &Machine, px: &mut [u32]) {
        let (x, y, w, iy, rh) = Self::menu_box();
        let blue = rgb(0x00, 0x00, 0xAA);
        let grey = rgb(0xAA, 0xAA, 0xAA);
        let white = rgb(0xFF, 0xFF, 0xFF);
        let yellow = rgb(0xFF, 0xFF, 0x55);
        let cyan = rgb(0x00, 0xAA, 0xAA);
        let black = 0;
        let rows = MENU.len() + 6;
        let mut cv = Canvas { px };
        // shadow
        cv.fill(Rect::new(x + 16, y + 16, w, rows * 16), rgb(0x08, 0x08, 0x08));
        cv.fill(Rect::new(x, y, w, rows * 16), blue);
        let cols = w / 8;
        let line = |l: char, mid: char, r: char| format!("{}{}{}", l, mid.to_string().repeat(cols - 2), r);
        cv.text(x, y, &line('╔', '═', '╗'), grey, 1);
        for r in 1..rows - 1 {
            cv.text(x, y + r * 16, "║", grey, 1);
            cv.text(x + w - 8, y + r * 16, "║", grey, 1);
        }
        cv.text(x, y + (rows - 1) * 16, &line('╚', '═', '╝'), grey, 1);
        let title = " PHILIPS P3230  -  Control panel ";
        cv.text(x + (w - title.len() * 8) / 2, y, title, yellow, 1);
        for (i, a) in MENU.iter().enumerate() {
            let yy = iy + i * rh;
            let s = self.label(m, *a);
            if i == self.menu_sel {
                cv.fill(Rect::new(x + 16, yy, w - 32, rh), cyan);
                cv.text(x + 24, yy, &s, black, 1);
            } else {
                cv.text(x + 24, yy, &s, white, 1);
            }
        }
        let help = "Arrows = select   Enter = run   Esc = back";
        cv.text(x + 24, y + (rows - 2) * 16, &help, grey, 1);
    }

    fn menu_hit(&self, px: f32, py: f32) -> Option<usize> {
        let (x, _, w, iy, rh) = Self::menu_box();
        if px < (x + 16) as f32 || px >= (x + w - 16) as f32 || py < iy as f32 {
            return None;
        }
        let i = ((py - iy as f32) / rh as f32) as usize;
        (i < MENU.len()).then_some(i)
    }
}

fn drive_letter(d: usize) -> &'static str {
    if d == 0 { "A" } else { "B" }
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}~", s.chars().take(n - 1).collect::<String>()) }
}

/// Map a window mouse position to scene coordinates (the scene keeps its
/// aspect ratio inside the window).
fn to_scene(win: &Window, mx: f32, my: f32) -> (f32, f32) {
    let (ww, wh) = win.get_size();
    if ww == 0 || wh == 0 {
        return (mx, my);
    }
    let s = (ww as f32 / W as f32).min(wh as f32 / H as f32);
    let ox = (ww as f32 - W as f32 * s) / 2.0;
    let oy = (wh as f32 - H as f32 * s) / 2.0;
    ((mx - ox) / s, (my - oy) / s)
}

// ----------------------------------------------------------------- mouse
/// Virtual screen height the mouse driver uses for the current mode.
fn mouse_height(m: &mut Machine) -> i32 {
    match m.bus.ram[0x449] {
        0x0F | 0x10 => 350,
        0x00..=0x03 | 0x07 => (m.bus.ram[0x484] as i32 + 1).max(25) * 8,
        _ => 200,
    }
}

/// The built-in mouse driver's cursor, drawn over the PC's picture.
fn draw_mouse_cursor(m: &mut Machine, px: &mut [u32], sw: usize, sh: usize) {
    let ms = &m.bus.mouse;
    if !ms.used || !ms.enabled || ms.visible < 0 || sw == 0 || sh == 0 {
        return;
    }
    let (x, y) = (ms.ix(), ms.iy());
    let (hx, hy) = (ms.hot_x, ms.hot_y);
    let vh = mouse_height(m).max(1);
    if m.bus.ega.is_text() {
        // inverted character cell
        let cols = (sw / 8).max(1);
        let rows = (vh / 8).max(1) as usize;
        let cw = sw / cols;
        let ch = (sh / rows).max(1);
        let c = ((x.max(0) as usize) * cols / 640).min(cols - 1);
        let r = ((y.max(0) as usize) / 8).min(rows - 1);
        for yy in r * ch..((r + 1) * ch).min(sh) {
            for xx in c * cw..((c + 1) * cw).min(sw) {
                px[yy * sw + xx] ^= 0x00FF_FFFF;
            }
        }
        return;
    }
    // arrow: '#' white, '.' black outline
    const ARROW: [&str; 16] = [
        ".", "..", ".#.", ".##.", ".###.", ".####.", ".#####.", ".######.", ".#######.", ".########.", ".#####....", ".##.##.", ".#..##.", "....##.", "    .##.", "    ....",
    ];
    let sx0 = (x - hx) as i64 * sw as i64 / 640;
    let sy0 = (y - hy) as i64 * sh as i64 / vh as i64;
    for (ry, row) in ARROW.iter().enumerate() {
        for (rx, c) in row.chars().enumerate() {
            let col = match c {
                '#' => 0x00FF_FFFF,
                '.' => 0,
                _ => continue,
            };
            let px_x = sx0 + rx as i64;
            let px_y = sy0 + ry as i64;
            if px_x >= 0 && px_y >= 0 && (px_x as usize) < sw && (px_y as usize) < sh {
                px[px_y as usize * sw + px_x as usize] = col;
            }
        }
    }
}

// ----------------------------------------------------------------- main loop
pub fn run(mut m: Machine, cfg: Config, cfg_path: PathBuf, base: PathBuf) {
    let scale = if cfg.window_scale >= 1.9 { Scale::X2 } else { Scale::X1 };
    let mut win = match Window::new(
        "Philips P3230  -  80286 10 MHz  ·  F12 = menu",
        W,
        H,
        WindowOptions { resize: true, scale, scale_mode: ScaleMode::AspectRatioStretch, ..WindowOptions::default() },
    ) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("p3230: cannot open window: {e}");
            m.shutdown();
            return;
        }
    };
    win.set_target_fps(60);
    win.set_background_color(0x1B, 0x19, 0x17);

    #[cfg(feature = "audio")]
    let audio = crate::audio::Audio::open();
    #[cfg(feature = "audio")]
    if audio.is_none() {
        eprintln!("p3230: no sound device, running without sound");
    }

    let mut bg = vec![0u32; W * H];
    draw_scene(&mut bg);
    let mut frame = vec![0u32; W * H];
    let mut screen = Vec::new();
    let crt = Crt::new();
    let mut ui = Ui {
        cfg,
        cfg_path,
        base,
        powered: true,
        power_changed: Instant::now(),
        menu_open: false,
        menu_sel: 0,
        osd: None,
        held: Vec::new(),
        repeat_key: None,
        repeat_at: Instant::now(),
        mouse_was_down: false,
        cursor_hidden: false,
        last_mouse: None,
        quit: false,
    };
    let mut last = Instant::now();
    let mut lamps = Lamps { power: true, turbo: false, hdd: false, fd: [false; 2], disk: [false; 2] };

    while win.is_open() && !ui.quit {
        // ------------------------------------------------------- input
        if !win.is_active() && !ui.held.is_empty() {
            ui.release_all(&mut m);
        }
        // a key the host no longer reports as down was released (covers
        // missed key-up events, e.g. after switching windows)
        let gone: Vec<Key> = ui.held.iter().copied().filter(|k| !win.is_key_down(*k)).collect();
        for k in gone {
            ui.held.retain(|h| *h != k);
            send_key(&mut m, k, false);
            if ui.repeat_key == Some(k) {
                ui.repeat_key = None;
            }
        }
        for k in win.get_keys_pressed(KeyRepeat::No) {
            if k == Key::F12 {
                ui.release_all(&mut m);
                ui.menu_open = !ui.menu_open;
                continue;
            }
            if ui.menu_open {
                ui.menu_key(&mut m, k);
                continue;
            }
            if !ui.powered {
                continue;
            }
            // macOS reports Caps Lock as held while the lock is on: each
            // change of the lock is one press of the key
            if cfg!(target_os = "macos") && k == Key::CapsLock {
                send_key(&mut m, k, true);
                send_key(&mut m, k, false);
                continue;
            }
            send_key(&mut m, k, true);
            if !ui.held.contains(&k) {
                ui.held.push(k);
            }
            if !is_modifier(k) {
                ui.repeat_key = Some(k);
                // AT keyboard default: 500 ms delay, 10.9 characters/s
                ui.repeat_at = Instant::now() + Duration::from_millis(500);
            }
        }
        // menu keys auto-repeat on the host for convenience
        if ui.menu_open {
            for k in win.get_keys_pressed(KeyRepeat::Yes) {
                if matches!(k, Key::Up | Key::Down) && win.is_key_down(k) && !win.is_key_pressed(k, KeyRepeat::No) {
                    ui.menu_key(&mut m, k);
                }
            }
        }
        for k in win.get_keys_released() {
            if cfg!(target_os = "macos") && k == Key::CapsLock {
                if ui.powered && !ui.menu_open {
                    send_key(&mut m, k, true);
                    send_key(&mut m, k, false);
                }
                continue;
            }
            if let Some(i) = ui.held.iter().position(|h| *h == k) {
                ui.held.remove(i);
                send_key(&mut m, k, false);
            }
            if ui.repeat_key == Some(k) {
                ui.repeat_key = None;
            }
        }
        if let Some(k) = ui.repeat_key
            && Instant::now() >= ui.repeat_at
        {
            send_key(&mut m, k, true);
            ui.repeat_at += Duration::from_micros(91_700);
            if ui.repeat_at < Instant::now() {
                ui.repeat_at = Instant::now() + Duration::from_micros(91_700);
            }
        }

        // mouse: drives, buttons, menu
        // presses since the last frame, so short clicks are never lost
        let presses = win.take_mouse_presses();
        let down = win.get_mouse_down(MouseButton::Left) || presses & 1 != 0;
        let pos = win.get_mouse_pos(MouseMode::Discard).map(|(x, y)| to_scene(&win, x, y));
        let over_ui = pos.map(|(x, y)| [BAY_A, BAY_B, BTN_POWER, BTN_TURBO, BTN_RESET].iter().any(|r| r.contains(x, y))).unwrap_or(false);
        win.set_cursor_style(if over_ui && !ui.menu_open { CursorStyle::OpenHand } else { CursorStyle::Arrow });
        // the host mouse over the picture is the PC's mouse
        let glass = Rect::new(GX, GY, GW, GH);
        let on_screen = ui.powered && !ui.menu_open && pos.map(|(x, y)| glass.contains(x, y)).unwrap_or(false);
        // macOS counts hide/show calls, so only call it when it changes
        if ui.cursor_hidden != on_screen {
            win.set_cursor_visibility(!on_screen);
            ui.cursor_hidden = on_screen;
        }
        if on_screen {
            let (x, y) = pos.unwrap();
            let held = (win.get_mouse_down(MouseButton::Left) as u8)
                | ((win.get_mouse_down(MouseButton::Right) as u8) << 1)
                | ((win.get_mouse_down(MouseButton::Middle) as u8) << 2);
            // a click shorter than a frame still counts: it is pressed in
            // this frame and released in the next one
            let b = held | presses;
            let vh = mouse_height(&mut m) as f32;
            // the picture fills the glass: map the host pointer straight
            // onto the driver's virtual screen (640 wide)
            let vx = ((x - GX as f32) * 640.0 / GW as f32) as f64;
            let vy = ((y - GY as f32) * vh / GH as f32) as f64;
            let (dx, dy) = match ui.last_mouse {
                Some((lx, ly)) => (((x - lx) * 640.0 / GW as f32) as f64, ((y - ly) * vh / GH as f32) as f64),
                None => (0.0, 0.0),
            };
            m.bus.mouse.move_to(vx, vy, dx, dy);
            m.bus.mouse.set_buttons(b);
            // the serial mouse only reports movement (in mickeys)
            m.bus.serial.motion(dx, dy * 2.0, b);
            ui.last_mouse = Some((x, y));
        } else if ui.last_mouse.take().is_some() {
            m.bus.mouse.set_buttons(0);
            m.bus.serial.motion(0.0, 0.0, 0);
        }
        if down && !ui.mouse_was_down
            && let Some((x, y)) = pos
        {
            if ui.menu_open {
                if let Some(i) = ui.menu_hit(x, y) {
                    ui.menu_sel = i;
                    ui.menu_key(&mut m, Key::Enter);
                } else if !Rect::new(GX, GY, GW, GH).contains(x, y) {
                    ui.menu_open = false;
                }
            } else if BAY_A.contains(x, y) {
                let a = if m.bus.floppy[0].is_some() { Action::Eject(0) } else { Action::Pick(0) };
                ui.do_action(&mut m, a);
            } else if BAY_B.contains(x, y) {
                let a = if m.bus.floppy[1].is_some() { Action::Eject(1) } else { Action::Pick(1) };
                ui.do_action(&mut m, a);
            } else if BTN_POWER.contains(x, y) {
                ui.do_action(&mut m, Action::Power);
            } else if BTN_TURBO.contains(x, y) {
                ui.do_action(&mut m, Action::Turbo);
            } else if BTN_RESET.contains(x, y) {
                ui.do_action(&mut m, Action::Reset);
            }
        }
        ui.mouse_was_down = down;

        // ------------------------------------------------------- emulate
        let now = Instant::now();
        let dt = (now - last).as_secs_f64().min(0.1);
        last = now;
        if ui.powered {
            if m.bus.turbo {
                // run flat out for most of the frame
                let budget = Instant::now() + Duration::from_millis(13);
                while Instant::now() < budget {
                    m.run(CPU_HZ / 1000);
                }
                m.bus.audio.clear();
            } else {
                m.run((dt * CPU_HZ as f64) as u64);
            }
            m.periodic();
        }
        #[cfg(feature = "audio")]
        if let Some(a) = &audio {
            if !m.bus.audio.is_empty() {
                a.push(&m.bus.audio);
            }
        }
        m.bus.audio.clear();

        // ------------------------------------------------------- draw
        frame.copy_from_slice(&bg);
        let since = ui.power_changed.elapsed().as_secs_f32();
        if ui.powered {
            let (sw, sh) = m.bus.ega.render(&mut screen);
            draw_mouse_cursor(&mut m, &mut screen, sw, sh);
            // the tube needs a moment to warm up
            let warm = (since / 1.6).clamp(0.0, 1.0);
            crt.draw(&mut frame, &screen, sw.max(1), sh.max(1), ui.cfg.crt_effect, warm.powf(0.6), None);
        } else if since < 0.45 {
            screen.clear();
            screen.push(0);
            crt.draw(&mut frame, &screen, 1, 1, ui.cfg.crt_effect, 1.0, Some(since / 0.45));
        } else {
            screen.clear();
            screen.push(0);
            crt.draw(&mut frame, &screen, 1, 1, ui.cfg.crt_effect, 0.0, None);
        }

        for l in m.bus.led_floppy.iter_mut() {
            *l = l.saturating_sub(1);
        }
        lamps.power = ui.powered;
        lamps.turbo = m.bus.turbo;
        lamps.hdd = m.bus.led_hdd > 0 && ui.powered;
        m.bus.led_hdd = m.bus.led_hdd.saturating_sub(1);
        lamps.fd = [m.bus.led_floppy[0] > 0 && ui.powered, m.bus.led_floppy[1] > 0 && ui.powered];
        lamps.disk = [m.bus.floppy[0].is_some(), m.bus.floppy[1].is_some()];
        draw_dynamic(&mut frame, &lamps);

        if let Some((s, t)) = &ui.osd {
            if t.elapsed() < Duration::from_millis(2500) {
                let s = s.clone();
                draw_text(&mut frame, W, GX + 26, GY + 22, &s, 0, 1);
                draw_text(&mut frame, W, GX + 24, GY + 20, &s, rgb(0x60, 0xFF, 0x70), 1);
            } else {
                ui.osd = None;
            }
        }
        if ui.menu_open {
            ui.draw_menu(&m, &mut frame);
        }
        if win.update_with_buffer(&frame, W, H).is_err() {
            break;
        }
    }

    m.shutdown();
    let mut cfg = ui.cfg.clone();
    cfg.volume = m.bus.volume;
    cfg.drive_sounds = m.bus.sfx.enabled;
    cfg.save(&ui.cfg_path);
    if let Some(fs) = &m.bus.hostfs {
        for l in &fs.log {
            eprintln!("host: {}", l);
        }
    }
}
