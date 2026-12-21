//! Creative Sound Blaster Pro 2 (DSP 3.02, CT1345 mixer, OPL3 FM).
//! Default resources: A220 I7 D1 (BLASTER=A220 I7 D1 T4).

use crate::opl::Opl3;
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DmaMode {
    None,
    Pcm8,
    Adpcm4,
    Adpcm3,
    Adpcm2,
    Silence,
}

pub struct SoundBlaster {
    pub base: u16,
    pub irq: u8,
    pub dma: usize,
    pub opl: Opl3,
    out: VecDeque<u8>,
    cmd: Option<u8>,
    params: Vec<u8>,
    need: usize,
    reset_latch: bool,
    pub time_constant: u8,
    block_size: u32,
    remaining: u32,
    mode: DmaMode,
    auto_init: bool,
    pub active: bool,
    paused: bool,
    speaker: bool,
    pub irq_pending: bool,
    pub irq_raise: bool,
    rate_acc: u64,
    out_l: i32,
    out_r: i32,
    stereo_toggle: bool,
    adpcm_ref: u8,
    adpcm_scale: i32,
    adpcm_first: bool,
    adpcm_buf: VecDeque<u8>,
    test_reg: u8,
    mixer_idx: u8,
    pub mixer: [u8; 256],
    silence_left: u32,
    exit_autoinit: bool,
}

impl Default for SoundBlaster {
    fn default() -> Self {
        Self::new()
    }
}

fn param_count(c: u8) -> usize {
    match c {
        0x10 | 0x38 | 0x40 | 0xE0 | 0xE4 | 0xE2 => 1,
        0x14 | 0x16 | 0x17 | 0x24 | 0x48 | 0x74 | 0x75 | 0x76 | 0x77 | 0x80 | 0x91 | 0x99 => 2,
        0x41 | 0x42 => 2,
        _ => 0,
    }
}

impl SoundBlaster {
    pub fn new() -> SoundBlaster {
        let mut sb = SoundBlaster {
            base: 0x220,
            irq: 7,
            dma: 1,
            opl: Opl3::new(),
            out: VecDeque::new(),
            cmd: None,
            params: Vec::new(),
            need: 0,
            reset_latch: false,
            time_constant: 0xA5,
            block_size: 0x7FF,
            remaining: 0,
            mode: DmaMode::None,
            auto_init: false,
            active: false,
            paused: false,
            speaker: false,
            irq_pending: false,
            irq_raise: false,
            rate_acc: 0,
            out_l: 0,
            out_r: 0,
            stereo_toggle: false,
            adpcm_ref: 0x80,
            adpcm_scale: 0,
            adpcm_first: false,
            adpcm_buf: VecDeque::new(),
            test_reg: 0,
            mixer_idx: 0,
            mixer: [0; 256],
            silence_left: 0,
            exit_autoinit: false,
        };
        sb.mixer_reset();
        sb
    }

    fn mixer_reset(&mut self) {
        self.mixer = [0; 256];
        self.mixer[0x04] = 0xDD; // voice
        self.mixer[0x0A] = 0x00; // mic
        self.mixer[0x0C] = 0x00;
        self.mixer[0x0E] = 0x00; // mono, filter on
        self.mixer[0x22] = 0xDD; // master
        self.mixer[0x26] = 0xDD; // FM
        self.mixer[0x28] = 0x00; // CD
        self.mixer[0x2E] = 0x00; // line
    }

    fn stereo(&self) -> bool {
        self.mixer[0x0E] & 0x02 != 0
    }

    pub fn rate(&self) -> u32 {
        1_000_000 / (256 - self.time_constant as u32).max(1)
    }

    fn reset(&mut self) {
        self.out.clear();
        self.out.push_back(0xAA);
        self.cmd = None;
        self.params.clear();
        self.active = false;
        self.mode = DmaMode::None;
        self.paused = false;
        self.speaker = false;
        self.irq_pending = false;
        self.out_l = 0;
        self.out_r = 0;
    }

    pub fn io_read(&mut self, port: u16) -> Option<u8> {
        let off = port.wrapping_sub(self.base);
        if port == 0x388 || port == 0x38A {
            return Some(self.opl.read_status());
        }
        if off >= 0x10 {
            return None;
        }
        Some(match off {
            0x0 | 0x8 => self.opl.read_status(),
            0x2 => self.opl.read_status(),
            0x1 | 0x3 | 0x9 => 0xFF,
            0x5 => self.mixer[self.mixer_idx as usize],
            0x4 => self.mixer_idx,
            0xA => self.out.pop_front().unwrap_or(0xFF),
            0xC => 0x7F, // ready for commands
            0xE => {
                self.irq_pending = false;
                if self.out.is_empty() { 0x7F } else { 0xFF }
            }
            0xF => 0xFF,
            _ => 0xFF,
        })
    }

    /// Returns false when the port does not belong to the card.
    pub fn io_write(&mut self, port: u16, v: u8) -> bool {
        match port {
            0x388 => {
                self.opl.addr[0] = v;
                return true;
            }
            0x389 => {
                self.opl.write(0, v);
                return true;
            }
            0x38A => {
                self.opl.addr[1] = v;
                return true;
            }
            0x38B => {
                self.opl.write(1, v);
                return true;
            }
            _ => {}
        }
        let off = port.wrapping_sub(self.base);
        if off >= 0x10 {
            return false;
        }
        match off {
            0x0 | 0x8 => self.opl.addr[0] = v,
            0x1 | 0x9 => self.opl.write(0, v),
            0x2 => self.opl.addr[1] = v,
            0x3 => self.opl.write(1, v),
            0x4 => self.mixer_idx = v,
            0x5 => {
                if self.mixer_idx == 0 {
                    self.mixer_reset();
                } else {
                    self.mixer[self.mixer_idx as usize] = v;
                }
            }
            0x6 => {
                if v & 1 != 0 {
                    self.reset_latch = true;
                } else if self.reset_latch {
                    self.reset_latch = false;
                    self.reset();
                }
            }
            0xC => self.dsp_write(v),
            _ => {}
        }
        true
    }

    fn dsp_write(&mut self, v: u8) {
        match self.cmd {
            None => {
                self.cmd = Some(v);
                self.params.clear();
                self.need = param_count(v);
            }
            Some(_) => self.params.push(v),
        }
        if self.params.len() >= self.need {
            let c = self.cmd.take().unwrap();
            let p = std::mem::take(&mut self.params);
            self.execute(c, &p);
        }
    }

    fn start_dma(&mut self, mode: DmaMode, auto: bool, len: Option<u32>) {
        if let Some(l) = len {
            self.block_size = l;
        }
        self.mode = mode;
        self.auto_init = auto;
        self.remaining = self.block_size + 1;
        self.active = true;
        self.paused = false;
        self.exit_autoinit = false;
        self.stereo_toggle = false;
    }

    fn execute(&mut self, c: u8, p: &[u8]) {
        let w = |p: &[u8]| p[0] as u32 | (p[1] as u32) << 8;
        match c {
            0x10 => {
                let s = (p[0] as i32 - 128) * 256;
                self.out_l = s;
                self.out_r = s;
            }
            0x14 | 0x91 => self.start_dma(DmaMode::Pcm8, false, Some(w(p))),
            0x1C | 0x90 => self.start_dma(DmaMode::Pcm8, true, None),
            0x74 | 0x75 => {
                self.adpcm_first = c == 0x75;
                self.start_dma(DmaMode::Adpcm4, false, Some(w(p)))
            }
            0x76 | 0x77 => {
                self.adpcm_first = c == 0x77;
                self.start_dma(DmaMode::Adpcm3, false, Some(w(p)))
            }
            0x16 | 0x17 => {
                self.adpcm_first = c == 0x17;
                self.start_dma(DmaMode::Adpcm2, false, Some(w(p)))
            }
            0x7D => {
                self.adpcm_first = true;
                self.start_dma(DmaMode::Adpcm4, true, None)
            }
            0x7F => {
                self.adpcm_first = true;
                self.start_dma(DmaMode::Adpcm3, true, None)
            }
            0x1F => {
                self.adpcm_first = true;
                self.start_dma(DmaMode::Adpcm2, true, None)
            }
            0x80 => {
                self.silence_left = w(p) + 1;
                self.mode = DmaMode::Silence;
                self.active = true;
                self.auto_init = false;
            }
            0x20 => self.out.push_back(0x80),
            0x24 | 0x2C | 0x98 | 0x99 => {
                // recording: we have no input, deliver silence
                let len = if p.len() >= 2 { Some(w(p)) } else { None };
                self.start_dma(DmaMode::Pcm8, c != 0x24 && c != 0x99, len);
            }
            0x40 => self.time_constant = p[0],
            0x48 => self.block_size = w(p),
            0xD0 => self.paused = true,
            0xD4 => self.paused = false,
            0xD1 => self.speaker = true,
            0xD3 => self.speaker = false,
            0xD8 => self.out.push_back(if self.speaker { 0xFF } else { 0x00 }),
            0xDA => self.exit_autoinit = true,
            0xE0 => self.out.push_back(!p[0]),
            0xE1 => {
                self.out.push_back(3);
                self.out.push_back(2);
            }
            0xE3 => {
                for b in b"COPYRIGHT (C) CREATIVE TECHNOLOGY LTD, 1992.\0" {
                    self.out.push_back(*b);
                }
            }
            0xE4 => self.test_reg = p[0],
            0xE8 => self.out.push_back(self.test_reg),
            0xF2 => {
                self.irq_pending = true;
                self.irq_raise = true;
            }
            0xF8 => self.out.push_back(0),
            0xA0 | 0xA8 => {}
            _ => {}
        }
    }

    /// How many DMA bytes are needed after `cycles` CPU cycles at `cpu_hz`.
    pub fn bytes_due(&mut self, cycles: u64, cpu_hz: u64) -> u32 {
        if !self.active || self.paused {
            return 0;
        }
        let rate = self.rate() as u64;
        // ADPCM produces several samples per byte
        let per_byte = match self.mode {
            DmaMode::Adpcm4 => 2,
            DmaMode::Adpcm3 => 3,
            DmaMode::Adpcm2 => 4,
            _ => 1,
        };
        self.rate_acc += cycles * rate;
        let mut n = 0;
        while self.rate_acc >= cpu_hz {
            self.rate_acc -= cpu_hz;
            if !self.adpcm_buf.is_empty() {
                let s = self.adpcm_buf.pop_front().unwrap();
                self.set_out((s as i32 - 128) * 256);
                continue;
            }
            n += 1;
            if per_byte > 1 {
                // remaining samples of this byte are emitted from adpcm_buf
            }
        }
        n
    }

    fn set_out(&mut self, s: i32) {
        if self.stereo() && self.mode == DmaMode::Pcm8 {
            if !self.stereo_toggle {
                self.out_l = s;
            } else {
                self.out_r = s;
            }
            self.stereo_toggle = !self.stereo_toggle;
        } else {
            self.out_l = s;
            self.out_r = s;
        }
    }

    fn adpcm(&mut self, sample: u8, bits: u8) -> u8 {
        const S4: [i8; 64] = [
            0, 1, 2, 3, 4, 5, 6, 7, 0, -1, -2, -3, -4, -5, -6, -7, 1, 3, 5, 7, 9, 11, 13, 15, -1, -3, -5, -7, -9, -11, -13, -15, 2, 6, 10, 14, 18, 22, 26, 30, -2, -6, -10, -14, -18, -22, -26, -30, 4, 12, 20, 28, 36, 44, 52, 60, -4, -12, -20, -28, -36, -44, -52, -60,
        ];
        const A4: [u8; 64] = [
            0, 0, 0, 0, 0, 16, 16, 16, 0, 0, 0, 0, 0, 16, 16, 16, 240, 0, 0, 0, 0, 16, 16, 16, 240, 0, 0, 0, 0, 16, 16, 16, 240, 0, 0, 0, 0, 16, 16, 16, 240, 0, 0, 0, 0, 16, 16, 16, 240, 0, 0, 0, 0, 0, 0, 0, 240, 0, 0, 0, 0, 0, 0, 0,
        ];
        const S3: [i8; 40] = [
            0, 1, 2, 3, 0, -1, -2, -3, 1, 3, 5, 7, -1, -3, -5, -7, 2, 6, 10, 14, -2, -6, -10, -14, 4, 12, 20, 28, -4, -12, -20, -28, 5, 15, 25, 35, -5, -15, -25, -35,
        ];
        const A3: [u8; 40] = [
            0, 0, 0, 8, 0, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 8, 248, 0, 0, 0, 248, 0, 0, 0,
        ];
        const S2: [i8; 24] = [0, 1, 0, -1, 1, 3, -1, -3, 2, 6, -2, -6, 4, 12, -4, -12, 8, 24, -8, -24, 6, 48, -16, -48];
        const A2: [u8; 24] = [0, 4, 0, 4, 252, 4, 252, 4, 252, 4, 252, 4, 252, 4, 252, 4, 252, 4, 252, 4, 252, 0, 252, 0];
        let (smap, amap): (&[i8], &[u8]) = match bits {
            4 => (&S4, &A4),
            3 => (&S3, &A3),
            _ => (&S2, &A2),
        };
        let idx = (sample as i32 + self.adpcm_scale).clamp(0, smap.len() as i32 - 1) as usize;
        let r = (self.adpcm_ref as i32 + smap[idx] as i32).clamp(0, 255);
        self.adpcm_ref = r as u8;
        self.adpcm_scale = (self.adpcm_scale + amap[idx] as i32) & 0xFF;
        if self.adpcm_scale > smap.len() as i32 {
            self.adpcm_scale = 0;
        }
        self.adpcm_ref
    }

    /// Feed one byte fetched by DMA (None when the DMA channel is masked).
    pub fn dma_byte(&mut self, b: Option<u8>) {
        if self.mode == DmaMode::Silence {
            self.set_out(0);
            self.silence_left = self.silence_left.saturating_sub(1);
            if self.silence_left == 0 {
                self.active = false;
                self.mode = DmaMode::None;
                self.irq_pending = true;
                self.irq_raise = true;
            }
            return;
        }
        let Some(b) = b else { return };
        match self.mode {
            DmaMode::Pcm8 => {
                let s = if self.speaker || true { (b as i32 - 128) * 256 } else { 0 };
                self.set_out(s);
            }
            DmaMode::Adpcm4 | DmaMode::Adpcm3 | DmaMode::Adpcm2 => {
                if self.adpcm_first {
                    self.adpcm_first = false;
                    self.adpcm_ref = b;
                    self.adpcm_scale = 0;
                    self.set_out((b as i32 - 128) * 256);
                } else {
                    let samples: Vec<u8> = match self.mode {
                        DmaMode::Adpcm4 => vec![self.adpcm(b >> 4, 4), self.adpcm(b & 15, 4)],
                        DmaMode::Adpcm3 => vec![self.adpcm(b >> 5, 3), self.adpcm((b >> 2) & 7, 3), self.adpcm((b & 3) << 1, 3)],
                        _ => vec![self.adpcm(b >> 6, 2), self.adpcm((b >> 4) & 3, 2), self.adpcm((b >> 2) & 3, 2), self.adpcm(b & 3, 2)],
                    };
                    self.set_out((samples[0] as i32 - 128) * 256);
                    for s in &samples[1..] {
                        self.adpcm_buf.push_back(*s);
                    }
                }
            }
            _ => {}
        }
        self.remaining = self.remaining.saturating_sub(1);
        if self.remaining == 0 {
            self.irq_pending = true;
            self.irq_raise = true;
            if self.auto_init && !self.exit_autoinit {
                self.remaining = self.block_size + 1;
            } else {
                self.active = false;
                self.mode = DmaMode::None;
            }
        }
    }

    pub fn dma_active(&self) -> bool {
        self.active && !self.paused && self.mode != DmaMode::Silence
    }
    pub fn silence_mode(&self) -> bool {
        self.mode == DmaMode::Silence
    }

    fn vol(v: u8, left: bool) -> f32 {
        let n = if left { v >> 4 } else { v & 0x0F };
        // CT1345 volumes use odd steps 1..15
        (n as f32 / 15.0).powf(1.6)
    }

    /// Mixed output sample (signed, roughly 16 bit range).
    pub fn sample(&mut self, out_rate: f64) -> (f32, f32) {
        let (fl, fr) = self.opl.sample(out_rate);
        let m = self.mixer[0x22];
        let vv = self.mixer[0x04];
        let fm = self.mixer[0x26];
        let ml = Self::vol(m, true);
        let mr = Self::vol(m, false);
        let (dl, dr) = if self.speaker { (self.out_l as f32, self.out_r as f32) } else { (0.0, 0.0) };
        let l = (dl * Self::vol(vv, true) + fl as f32 * 2.0 * Self::vol(fm, true)) * ml;
        let r = (dr * Self::vol(vv, false) + fr as f32 * 2.0 * Self::vol(fm, false)) * mr;
        (l, r)
    }
}
