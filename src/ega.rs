//! ATI EGA Wonder (IBM EGA compatible, 256 KB) video adapter.
//!
//! Emulates the EGA register set (sequencer, graphics controller, CRTC and
//! attribute controller), planar video memory with latches and all EGA write
//! and read modes, and renders text and graphics modes from the register
//! state the same way the real hardware scans memory.

pub const FONT8: &[u8; 2048] = include_bytes!("../assets/font8x8.bin");
pub const FONT14: &[u8; 3584] = include_bytes!("../assets/font8x14.bin");

pub struct Ega {
    pub planes: [Vec<u8>; 4],
    latch: [u8; 4],
    pub misc: u8,
    pub seq_idx: u8,
    pub seq: [u8; 8],
    pub gc_idx: u8,
    pub gc: [u8; 16],
    pub crtc_idx: u8,
    pub crtc: [u8; 32],
    pub attr_idx: u8,
    attr_ff: bool,
    pub attr: [u8; 32],
    pub frame: u64,
    /// cycles per frame and the cycle count when the current frame began
    pub cycles_per_frame: u64,
    pub frame_cycle: u64,
    pub now: u64,
    pub ati_idx: u8,
    pub ati: [u8; 64],
}

impl Default for Ega {
    fn default() -> Self {
        Self::new()
    }
}

/// EGA 64 colour palette entry -> RGB.
pub fn ega_rgb(v: u8, cga_monitor: bool) -> u32 {
    if cga_monitor {
        // 200 line modes: monitor interprets the signals as RGBI
        let i = (v >> 4) & 1;
        let r = (v >> 2) & 1;
        let g = (v >> 1) & 1;
        let b = v & 1;
        let mut rr = r as u32 * 0xAA + i as u32 * 0x55;
        let mut gg = g as u32 * 0xAA + i as u32 * 0x55;
        let bb = b as u32 * 0xAA + i as u32 * 0x55;
        if r == 1 && g == 1 && b == 0 && i == 0 {
            // brown
            gg = 0x55;
            rr = 0xAA;
        }
        (rr << 16) | (gg << 8) | bb
    } else {
        let c = |hi: u8, lo: u8| -> u32 { (((v >> hi) & 1) as u32) * 0xAA + (((v >> lo) & 1) as u32) * 0x55 };
        (c(2, 5) << 16) | (c(1, 4) << 8) | c(0, 3)
    }
}

impl Ega {
    pub fn new() -> Ega {
        Ega {
            planes: [vec![0; 65536], vec![0; 65536], vec![0; 65536], vec![0; 65536]],
            latch: [0; 4],
            misc: 0x23,
            seq_idx: 0,
            seq: [0x03, 0x00, 0x03, 0x00, 0x02, 0, 0, 0],
            gc_idx: 0,
            gc: [0, 0, 0, 0, 0, 0x10, 0x0E, 0, 0xFF, 0, 0, 0, 0, 0, 0, 0],
            crtc_idx: 0,
            crtc: [0; 32],
            attr_idx: 0x20,
            attr_ff: false,
            attr: [0; 32],
            frame: 0,
            cycles_per_frame: 166_666,
            frame_cycle: 0,
            now: 0,
            ati_idx: 0,
            ati: [0; 64],
        }
    }

    // ------------------------------------------------------------- memory
    fn map_offset(&self, addr: u32) -> Option<u32> {
        match (self.gc[6] >> 2) & 3 {
            0 => Some(addr - 0xA0000),
            1 => (addr < 0xB0000).then(|| addr - 0xA0000),
            2 => (0xB0000..0xB8000).contains(&addr).then(|| addr - 0xB0000),
            _ => (addr >= 0xB8000).then(|| addr - 0xB8000),
        }
    }

    fn odd_even(&self) -> bool {
        self.seq[4] & 0x04 == 0
    }

    pub fn read(&mut self, addr: u32) -> u8 {
        let Some(off) = self.map_offset(addr) else { return 0xFF };
        let (pl_off, plane) = if self.odd_even() {
            ((off & 0xFFFE) as usize, ((off & 1) as u8) | (self.gc[4] & 2))
        } else {
            ((off & 0xFFFF) as usize, self.gc[4] & 3)
        };
        for i in 0..4 {
            self.latch[i] = self.planes[i][pl_off];
        }
        if self.gc[5] & 0x08 == 0 {
            self.latch[plane as usize & 3]
        } else {
            let cc = self.gc[2] & 0x0F;
            let dc = self.gc[7] & 0x0F;
            let mut res = 0xFFu8;
            for i in 0..4 {
                if dc & (1 << i) != 0 {
                    let want = if cc & (1 << i) != 0 { 0xFF } else { 0x00 };
                    res &= !(self.latch[i] ^ want);
                }
            }
            res
        }
    }

    pub fn write(&mut self, addr: u32, v: u8) {
        let Some(off) = self.map_offset(addr) else { return };
        let mut mask = self.seq[2] & 0x0F;
        let pl_off;
        if self.odd_even() {
            pl_off = (off & 0xFFFF & !1) as usize;
            mask &= if off & 1 != 0 { 0b1010 } else { 0b0101 };
        } else {
            pl_off = (off & 0xFFFF) as usize;
        }
        if mask == 0 {
            return;
        }
        let mode = self.gc[5] & 3;
        let bitmask = self.gc[8];
        let func = (self.gc[3] >> 3) & 3;
        let rot = self.gc[3] & 7;
        for i in 0..4 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let val = match mode {
                1 => self.latch[i],
                _ => {
                    let mut d = if mode == 0 {
                        if self.gc[1] & (1 << i) != 0 {
                            if self.gc[0] & (1 << i) != 0 { 0xFF } else { 0 }
                        } else {
                            v.rotate_right(rot as u32)
                        }
                    } else if v & (1 << i) != 0 {
                        0xFF
                    } else {
                        0
                    };
                    let l = self.latch[i];
                    d = match func {
                        1 => d & l,
                        2 => d | l,
                        3 => d ^ l,
                        _ => d,
                    };
                    (d & bitmask) | (l & !bitmask)
                }
            };
            self.planes[i][pl_off] = val;
        }
    }

    // ------------------------------------------------------------- I/O
    pub fn io_read(&mut self, port: u16) -> u8 {
        match port {
            0x3C2 => {
                // input status 0: switch sense bit 4
                0x10
            }
            0x3BA | 0x3DA => {
                self.attr_ff = false;
                self.status1()
            }
            0x3C0 => self.attr_idx,
            0x3C4 => self.seq_idx,
            0x3C5 => self.seq[(self.seq_idx & 7) as usize],
            0x3CE => self.gc_idx,
            0x3CF => self.gc[(self.gc_idx & 15) as usize],
            0x3B4 | 0x3D4 => self.crtc_idx,
            0x3B5 | 0x3D5 => {
                let i = self.crtc_idx as usize;
                match i {
                    0x0C..=0x0F => self.crtc[i],
                    0x10 | 0x11 => 0, // light pen
                    _ => 0xFF,
                }
            }
            0x1CE => self.ati_idx,
            0x1CF => self.ati[(self.ati_idx & 63) as usize],
            _ => 0xFF,
        }
    }

    pub fn io_write(&mut self, port: u16, v: u8) {
        // mono/colour CRTC address selection
        let color = self.misc & 1 != 0;
        match port {
            0x3C0 => {
                if !self.attr_ff {
                    self.attr_idx = v & 0x3F;
                } else {
                    let i = (self.attr_idx & 0x1F) as usize;
                    if i < 0x15 {
                        self.attr[i] = v;
                    }
                }
                self.attr_ff = !self.attr_ff;
            }
            0x3C2 => self.misc = v,
            0x3C4 => self.seq_idx = v,
            0x3C5 => {
                let i = (self.seq_idx & 7) as usize;
                self.seq[i] = v;
            }
            0x3CE => self.gc_idx = v,
            0x3CF => {
                let i = (self.gc_idx & 15) as usize;
                self.gc[i] = v;
            }
            0x3B4 if !color => self.crtc_idx = v,
            0x3D4 if color => self.crtc_idx = v,
            0x3B5 if !color => self.crtc_write(v),
            0x3D5 if color => self.crtc_write(v),
            0x3CA | 0x3BA | 0x3DA => {} // feature control
            0x1CE => self.ati_idx = v,
            0x1CF => self.ati[(self.ati_idx & 63) as usize] = v,
            _ => {}
        }
    }

    fn crtc_write(&mut self, v: u8) {
        let i = (self.crtc_idx & 31) as usize;
        self.crtc[i] = v;
    }

    pub fn vdisp_lines(&self) -> u32 {
        let v = self.crtc[0x12] as u32 | ((self.crtc[7] as u32 >> 1) & 1) << 8;
        if v == 0 { 200 } else { v + 1 }
    }
    fn vtotal(&self) -> u32 {
        let v = self.crtc[6] as u32 | ((self.crtc[7] as u32) & 1) << 8;
        if v < self.vdisp_lines() { if self.vdisp_lines() > 300 { 366 } else { 262 } } else { v + 2 }
    }

    fn status1(&self) -> u8 {
        let pos = self.now.saturating_sub(self.frame_cycle) % self.cycles_per_frame.max(1);
        let total = self.vtotal() as u64;
        let line = pos * total / self.cycles_per_frame.max(1);
        let vdisp = self.vdisp_lines() as u64;
        let mut vs = (self.crtc[0x10] as u64) | (((self.crtc[7] as u64) >> 2) & 1) << 8;
        if vs < vdisp || vs >= total {
            vs = vdisp + (total - vdisp) / 3;
        }
        let in_vr = line >= vs && line < vs + 3;
        let line_cycles = (self.cycles_per_frame / total).max(1);
        let in_line = pos % line_cycles;
        let hblank = in_line > line_cycles * 8 / 10;
        let mut s = 0;
        if line >= vdisp || hblank {
            s |= 1;
        }
        if in_vr {
            s |= 8;
        }
        s
    }

    /// Called by the machine at the start of each emulated frame.
    pub fn new_frame(&mut self, at_cycle: u64) {
        self.frame_cycle = at_cycle;
        self.frame += 1;
    }

    pub fn is_text(&self) -> bool {
        self.attr[0x10] & 1 == 0
    }

    // ------------------------------------------------------------- rendering
    /// Render the current screen. Returns (width, height) and fills `out`
    /// with 0x00RRGGBB pixels.
    pub fn render(&self, out: &mut Vec<u32>) -> (usize, usize) {
        let hchars = (self.crtc[1] as usize + 1).clamp(1, 132);
        let lines = (self.vdisp_lines() as usize).clamp(1, 480);
        let cga_monitor = lines <= 240;
        let dotclk_half = self.seq[1] & 0x08 != 0;
        let width = hchars * 8;
        out.clear();
        out.resize(width * lines, 0);
        // screen disabled while the attribute controller is being programmed
        if self.attr_idx & 0x20 == 0 || self.seq[1] & 0x20 != 0 {
            return (width, lines);
        }
        let mut pal = [0u32; 16];
        for (i, p) in pal.iter_mut().enumerate() {
            *p = ega_rgb(self.attr[i] & 0x3F, cga_monitor);
        }
        let maxscan = (self.crtc[9] & 0x1F) as usize + 1;
        let offset = (self.crtc[0x13] as usize) * 2;
        let start = ((self.crtc[0x0C] as usize) << 8) | self.crtc[0x0D] as usize;
        let word_mode = self.crtc[0x17] & 0x40 == 0;
        let addr_wrap_bit = if self.crtc[0x17] & 0x20 != 0 { 15 } else { 13 };
        let cga_addr = self.crtc[0x17] & 0x01 == 0;
        let herc_addr = self.crtc[0x17] & 0x02 == 0;
        let line_cmp = self.crtc[0x18] as usize | ((self.crtc[7] as usize >> 4) & 1) << 8;
        let pan = (self.attr[0x13] & 0x0F) as usize;
        let plane_en = self.attr[0x12] & 0x0F;
        let blink_on = (self.frame / 16) % 2 == 0;
        let blink_enabled = self.attr[0x10] & 0x08 != 0;
        let text = self.is_text();

        let mem_addr = |ma: usize, sl: usize| -> usize {
            let mut a = if word_mode { ((ma << 1) | ((ma >> addr_wrap_bit) & 1)) & 0xFFFF } else { ma & 0xFFFF };
            if cga_addr {
                a = (a & !(1 << 13)) | ((sl & 1) << 13);
            }
            if herc_addr {
                a = (a & !(1 << 14)) | (((sl >> 1) & 1) << 14);
            }
            a & 0xFFFF
        };

        if text {
            let cursor_pos = ((self.crtc[0x0E] as usize) << 8) | self.crtc[0x0F] as usize;
            let cur_start = (self.crtc[0x0A] & 0x1F) as usize;
            let cur_end = (self.crtc[0x0B] & 0x1F) as usize;
            let cursor_blink = (self.frame / 8) % 2 == 0;
            let map_a = (((self.seq[3] >> 2) & 3) as usize) * 0x4000;
            let map_b = ((self.seq[3] & 3) as usize) * 0x4000;
            let mut row_start = start;
            let mut row = 0usize;
            let mut sl_in_row = 0usize;
            for y in 0..lines {
                if y == line_cmp && y != 0 {
                    row_start = 0;
                    sl_in_row = 0;
                }
                let line = &mut out[y * width..(y + 1) * width];
                for c in 0..hchars {
                    let ma = row_start + c;
                    let a = mem_addr(ma, 0);
                    let ch = self.planes[0][a] as usize;
                    let at = self.planes[1][a];
                    let map = if at & 0x08 != 0 { map_a } else { map_b };
                    let mut bits = if sl_in_row < 32 { self.planes[2][(map + ch * 32 + sl_in_row) & 0xFFFF] } else { 0 };
                    let mut fg = at & 0x0F;
                    let mut bg = at >> 4;
                    if blink_enabled {
                        bg &= 7;
                        if at & 0x80 != 0 && !blink_on {
                            fg = bg;
                        }
                    }
                    if ma == cursor_pos && cursor_blink && cur_start <= cur_end && sl_in_row >= cur_start && sl_in_row <= cur_end.max(cur_start) && self.crtc[0x0A] & 0x20 == 0 {
                        bits = 0xFF;
                    }
                    let fgc = pal[(fg & plane_en) as usize];
                    let bgc = pal[(bg & plane_en) as usize];
                    let px = &mut line[c * 8..c * 8 + 8];
                    for (b, p) in px.iter_mut().enumerate() {
                        *p = if bits & (0x80 >> b) != 0 { fgc } else { bgc };
                    }
                }
                sl_in_row += 1;
                if sl_in_row >= maxscan {
                    sl_in_row = 0;
                    row += 1;
                    row_start += offset;
                }
            }
            let _ = row;
            if dotclk_half {
                // 40 column: each memory pixel is already in the 320 wide buffer
            }
            return (width, lines);
        }

        // graphics
        let interleave = self.gc[5] & 0x20 != 0;
        let mut row_start = start;
        let mut sl_in_row = 0usize;
        let mut buf = vec![0u8; width + 16];
        for y in 0..lines {
            if y == line_cmp && y != 0 {
                row_start = 0;
                sl_in_row = 0;
            }
            let line_pan = if y >= line_cmp && line_cmp != 0 { 0 } else { pan };
            // fetch one extra character for panning
            for c in 0..=hchars.min(130) {
                let a = mem_addr(row_start + c, sl_in_row);
                let px = &mut buf[c * 8..c * 8 + 8];
                if interleave {
                    let p0 = self.planes[0][a];
                    let p1 = self.planes[1][a];
                    let p2 = self.planes[2][a];
                    let p3 = self.planes[3][a];
                    for i in 0..4 {
                        let sh = 6 - 2 * i;
                        px[i] = ((p0 >> sh) & 3) | (((p2 >> sh) & 3) << 2);
                        px[i + 4] = ((p1 >> sh) & 3) | (((p3 >> sh) & 3) << 2);
                    }
                } else {
                    let p0 = self.planes[0][a];
                    let p1 = self.planes[1][a];
                    let p2 = self.planes[2][a];
                    let p3 = self.planes[3][a];
                    for (b, p) in px.iter_mut().enumerate() {
                        let s = 7 - b;
                        *p = ((p0 >> s) & 1) | (((p1 >> s) & 1) << 1) | (((p2 >> s) & 1) << 2) | (((p3 >> s) & 1) << 3);
                    }
                }
            }
            let line = &mut out[y * width..(y + 1) * width];
            let pshift = line_pan % 8;
            for (x, p) in line.iter_mut().enumerate() {
                let v = buf[x + pshift] & plane_en;
                *p = pal[v as usize];
            }
            sl_in_row += 1;
            if sl_in_row >= maxscan {
                sl_in_row = 0;
                row_start += offset;
            }
        }
        if dotclk_half {
            // memory pixels: width = hchars*8 already describes them; the
            // frontend scales the picture to the monitor
        }
        (width, lines)
    }
}
