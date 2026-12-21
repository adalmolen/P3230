//! Yamaha OPL3 (YMF262) FM synthesizer as used on the Sound Blaster Pro 2.
//! Also answers as an OPL2/AdLib at port 388h.
//!
//! The synthesis follows the documented structure of the chip: log-sin and
//! exponent tables, 8 waveforms, ADSR envelope generator with key scaling,
//! tremolo/vibrato LFOs, feedback, 2-op and 4-op connections and the
//! rhythm (percussion) mode.

const NATIVE_RATE: f64 = 49716.0;

fn tables() -> (&'static [u16; 256], &'static [u16; 256]) {
    use std::sync::OnceLock;
    static T: OnceLock<([u16; 256], [u16; 256])> = OnceLock::new();
    let t = T.get_or_init(|| {
        let mut logsin = [0u16; 256];
        let mut exp = [0u16; 256];
        for i in 0..256 {
            let s = ((i as f64 + 0.5) * std::f64::consts::PI / 512.0).sin();
            logsin[i] = (-s.log2() * 256.0).round() as u16;
            exp[i] = ((2f64.powf((255 - i) as f64 / 256.0)) * 1024.0).round() as u16;
        }
        (logsin, exp)
    });
    (&t.0, &t.1)
}

const MULT: [u32; 16] = [1, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 20, 24, 24, 30, 30];
const KSL_ROM: [u8; 16] = [0, 32, 40, 45, 48, 51, 53, 55, 56, 58, 59, 60, 61, 62, 63, 64];
const EG_INC: [[u8; 8]; 4] = [[0, 1, 0, 1, 0, 1, 0, 1], [0, 1, 0, 1, 1, 1, 0, 1], [0, 1, 1, 1, 0, 1, 1, 1], [0, 1, 1, 1, 1, 1, 1, 1]];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Env {
    Attack,
    Decay,
    Sustain,
    #[default]
    Release,
}

#[derive(Clone, Copy, Default)]
struct Op {
    am: bool,
    vib: bool,
    egt: bool,
    ksr: bool,
    mult: u8,
    ksl: u8,
    tl: u8,
    ar: u8,
    dr: u8,
    sl: u8,
    rr: u8,
    wave: u8,
    phase: u32,
    eg: i32,
    env: Env,
    key: u8, // bit0 normal key, bit1 rhythm key
    out: i32,
    prev: i32,
}

#[derive(Clone, Copy, Default)]
struct Ch {
    fnum: u16,
    block: u8,
    fb: u8,
    cnt: bool,
    left: bool,
    right: bool,
}

pub struct Opl3 {
    ops: [Op; 36],
    ch: [Ch; 18],
    pub addr: [u8; 2],
    new3: bool,
    four_op: u8,
    rhythm: u8,
    am_deep: bool,
    vib_deep: bool,
    nts: bool,
    wave_sel: bool,
    // timers
    t1_val: u8,
    t2_val: u8,
    t1_cnt: f64,
    t2_cnt: f64,
    t1_on: bool,
    t2_on: bool,
    t1_mask: bool,
    t2_mask: bool,
    status: u8,
    // generation
    eg_counter: u32,
    lfo_am_pos: u32,
    lfo_vib_pos: u32,
    noise: u32,
    frac: f64,
    prev_s: (i32, i32),
    cur_s: (i32, i32),
    pub opl2_only: bool,
    idle_samples: u32,
}

impl Default for Opl3 {
    fn default() -> Self {
        Self::new()
    }
}

fn slot_of(reg: u8) -> Option<usize> {
    const MAP: [i8; 32] = [0, 1, 2, 3, 4, 5, -1, -1, 6, 7, 8, 9, 10, 11, -1, -1, 12, 13, 14, 15, 16, 17, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1];
    let v = MAP[(reg & 0x1F) as usize];
    if v < 0 { None } else { Some(v as usize) }
}
#[allow(dead_code)]
const SLOT_CH: [usize; 18] = [0, 1, 2, 0, 1, 2, 3, 4, 5, 3, 4, 5, 6, 7, 8, 6, 7, 8];
const CH_SLOTS: [[usize; 2]; 9] = [[0, 3], [1, 4], [2, 5], [6, 9], [7, 10], [8, 11], [12, 15], [13, 16], [14, 17]];

impl Opl3 {
    pub fn new() -> Opl3 {
        tables();
        let mut o = Opl3 {
            ops: [Op::default(); 36],
            ch: [Ch::default(); 18],
            addr: [0; 2],
            new3: false,
            four_op: 0,
            rhythm: 0,
            am_deep: false,
            vib_deep: false,
            nts: false,
            wave_sel: false,
            t1_val: 0,
            t2_val: 0,
            t1_cnt: 0.0,
            t2_cnt: 0.0,
            t1_on: false,
            t2_on: false,
            t1_mask: false,
            t2_mask: false,
            status: 0,
            eg_counter: 0,
            lfo_am_pos: 0,
            lfo_vib_pos: 0,
            noise: 1,
            frac: 0.0,
            prev_s: (0, 0),
            cur_s: (0, 0),
            opl2_only: false,
            idle_samples: 0,
        };
        for op in o.ops.iter_mut() {
            op.eg = 511;
        }
        for c in o.ch.iter_mut() {
            c.left = true;
            c.right = true;
        }
        o
    }

    pub fn read_status(&self) -> u8 {
        let mut s = self.status;
        if s & 0x60 != 0 {
            s |= 0x80;
        }
        if self.opl2_only { s | 0x06 } else { s }
    }

    /// Advance timers by `us` microseconds of emulated time.
    pub fn tick_timers(&mut self, us: f64) {
        if self.t1_on {
            self.t1_cnt += us / 80.0;
            let period = (256 - self.t1_val as u32) as f64;
            while self.t1_cnt >= period {
                self.t1_cnt -= period;
                if !self.t1_mask {
                    self.status |= 0x40;
                }
            }
        }
        if self.t2_on {
            self.t2_cnt += us / 320.0;
            let period = (256 - self.t2_val as u32) as f64;
            while self.t2_cnt >= period {
                self.t2_cnt -= period;
                if !self.t2_mask {
                    self.status |= 0x20;
                }
            }
        }
    }

    pub fn write(&mut self, bank: usize, v: u8) {
        let reg = self.addr[bank];
        let bank = if self.new3 || (bank == 1 && reg == 0x05) { bank } else { 0 };
        self.idle_samples = 0;
        if bank == 0 {
            match reg {
                0x01 => self.wave_sel = v & 0x20 != 0,
                0x02 => self.t1_val = v,
                0x03 => self.t2_val = v,
                0x04 => {
                    if v & 0x80 != 0 {
                        self.status = 0;
                        return;
                    }
                    self.t1_mask = v & 0x40 != 0;
                    self.t2_mask = v & 0x20 != 0;
                    let s1 = v & 1 != 0;
                    let s2 = v & 2 != 0;
                    if s1 && !self.t1_on {
                        self.t1_cnt = 0.0;
                    }
                    if s2 && !self.t2_on {
                        self.t2_cnt = 0.0;
                    }
                    self.t1_on = s1;
                    self.t2_on = s2;
                    return;
                }
                0x08 => self.nts = v & 0x40 != 0,
                0xBD => {
                    self.am_deep = v & 0x80 != 0;
                    self.vib_deep = v & 0x40 != 0;
                    let old = self.rhythm;
                    self.rhythm = v & 0x3F;
                    self.update_rhythm_keys(old);
                    return;
                }
                _ => {}
            }
        } else {
            match reg {
                0x04 => {
                    self.four_op = v & 0x3F;
                    return;
                }
                0x05 => {
                    self.new3 = v & 1 != 0;
                    return;
                }
                _ => {}
            }
        }
        let base_slot = bank * 18;
        let base_ch = bank * 9;
        match reg & 0xE0 {
            0x20 | 0x40 | 0x60 | 0x80 | 0xE0 => {
                let Some(s) = slot_of(reg) else { return };
                let op = &mut self.ops[base_slot + s];
                match reg & 0xE0 {
                    0x20 => {
                        op.am = v & 0x80 != 0;
                        op.vib = v & 0x40 != 0;
                        op.egt = v & 0x20 != 0;
                        op.ksr = v & 0x10 != 0;
                        op.mult = v & 0x0F;
                    }
                    0x40 => {
                        op.ksl = v >> 6;
                        op.tl = v & 0x3F;
                    }
                    0x60 => {
                        op.ar = v >> 4;
                        op.dr = v & 0x0F;
                    }
                    0x80 => {
                        op.sl = v >> 4;
                        op.rr = v & 0x0F;
                    }
                    _ => {
                        op.wave = if self.new3 { v & 7 } else if self.wave_sel { v & 3 } else { 0 };
                    }
                }
            }
            0xA0 | 0xC0 => {
                let c = (reg & 0x0F) as usize;
                if c > 8 {
                    return;
                }
                let ch = &mut self.ch[base_ch + c];
                match reg & 0xF0 {
                    0xA0 => ch.fnum = (ch.fnum & 0x300) | v as u16,
                    0xB0 => {
                        ch.fnum = (ch.fnum & 0xFF) | ((v as u16 & 3) << 8);
                        ch.block = (v >> 2) & 7;
                        let key = v & 0x20 != 0;
                        let [a, b] = CH_SLOTS[c];
                        self.set_key(base_slot + a, key, 1);
                        self.set_key(base_slot + b, key, 1);
                    }
                    0xC0 => {
                        ch.fb = (v >> 1) & 7;
                        ch.cnt = v & 1 != 0;
                        if self.new3 {
                            ch.left = v & 0x10 != 0;
                            ch.right = v & 0x20 != 0;
                        } else {
                            ch.left = true;
                            ch.right = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn set_key(&mut self, slot: usize, on: bool, bit: u8) {
        let op = &mut self.ops[slot];
        let was = op.key != 0;
        if on {
            op.key |= bit;
        } else {
            op.key &= !bit;
        }
        let now = op.key != 0;
        if !was && now {
            op.env = Env::Attack;
            op.phase = 0;
        } else if was && !now {
            op.env = Env::Release;
        }
    }

    fn update_rhythm_keys(&mut self, _old: u8) {
        let on = self.rhythm & 0x20 != 0;
        let r = self.rhythm;
        // BD: ch6 both ops, HH: slot 13 (ch7 op1), SD: slot 16 (ch7 op2),
        // TT: slot 14 (ch8 op1), CY: slot 17 (ch8 op2)
        self.set_key(12, on && r & 0x10 != 0, 2);
        self.set_key(15, on && r & 0x10 != 0, 2);
        self.set_key(13, on && r & 0x01 != 0, 2);
        self.set_key(16, on && r & 0x08 != 0, 2);
        self.set_key(14, on && r & 0x04 != 0, 2);
        self.set_key(17, on && r & 0x02 != 0, 2);
    }

    fn eg_step(&mut self, slot: usize, ch: &Ch) {
        let counter = self.eg_counter;
        let op = &mut self.ops[slot];
        let ksrv = ((ch.block as u32) << 1) | if self.nts { (ch.fnum >> 8) as u32 & 1 } else { (ch.fnum >> 9) as u32 & 1 };
        let ksr_add = if op.ksr { ksrv } else { ksrv >> 2 };
        let r = match op.env {
            Env::Attack => op.ar,
            Env::Decay => op.dr,
            Env::Sustain => {
                if op.egt {
                    0
                } else {
                    op.rr
                }
            }
            Env::Release => op.rr,
        } as u32;
        if op.env == Env::Release && op.eg >= 511 {
            op.eg = 511;
            return;
        }
        let rate = if r == 0 { 0 } else { (r * 4 + ksr_add).min(63) };
        if rate == 0 {
            return;
        }
        let rh = rate >> 2;
        let rl = (rate & 3) as usize;
        let inc: i32 = if rh < 12 {
            let shift = 12 - rh;
            if counter & ((1 << shift) - 1) != 0 {
                0
            } else {
                EG_INC[rl][((counter >> shift) & 7) as usize] as i32
            }
        } else {
            let base = EG_INC[rl][(counter & 7) as usize] as i32 + if rl == 0 { 1 } else { 0 };
            let base = if rl == 0 { 1 } else { base.max(1) };
            base << (rh - 12)
        };
        match op.env {
            Env::Attack => {
                if rate >= 60 {
                    op.eg = 0;
                } else if inc > 0 {
                    op.eg += (!op.eg * inc) >> 3;
                }
                if op.eg <= 0 {
                    op.eg = 0;
                    op.env = Env::Decay;
                }
            }
            Env::Decay => {
                op.eg += inc;
                let sl = if op.sl == 15 { 31 * 16 } else { op.sl as i32 * 16 };
                if op.eg >= sl {
                    op.eg = sl.min(511);
                    op.env = Env::Sustain;
                }
            }
            Env::Sustain | Env::Release => {
                op.eg = (op.eg + inc).min(511);
            }
        }
    }

    #[inline]
    fn wave_out(wave: u8, phase: u32, att: u32) -> i32 {
        let (logsin, exp) = tables();
        let p = phase & 0x3FF;
        let mut neg = false;
        let lvl: u32 = match wave {
            0 => {
                neg = p & 0x200 != 0;
                if p & 0x100 != 0 { logsin[(!p & 0xFF) as usize] as u32 } else { logsin[(p & 0xFF) as usize] as u32 }
            }
            1 => {
                if p & 0x200 != 0 {
                    0x1000
                } else if p & 0x100 != 0 {
                    logsin[(!p & 0xFF) as usize] as u32
                } else {
                    logsin[(p & 0xFF) as usize] as u32
                }
            }
            2 => {
                if p & 0x100 != 0 { logsin[(!p & 0xFF) as usize] as u32 } else { logsin[(p & 0xFF) as usize] as u32 }
            }
            3 => {
                if p & 0x100 != 0 { 0x1000 } else { logsin[(p & 0xFF) as usize] as u32 }
            }
            4 => {
                if p & 0x200 != 0 {
                    0x1000
                } else {
                    neg = p & 0x100 != 0;
                    let q = p << 1;
                    if q & 0x100 != 0 { logsin[(!q & 0xFF) as usize] as u32 } else { logsin[(q & 0xFF) as usize] as u32 }
                }
            }
            5 => {
                if p & 0x200 != 0 {
                    0x1000
                } else {
                    let q = p << 1;
                    if q & 0x100 != 0 { logsin[(!q & 0xFF) as usize] as u32 } else { logsin[(q & 0xFF) as usize] as u32 }
                }
            }
            6 => {
                neg = p & 0x200 != 0;
                0
            }
            _ => {
                neg = p & 0x200 != 0;
                let q = if neg { (!p) & 0x1FF } else { p & 0x1FF };
                q << 3
            }
        };
        let total = lvl + (att << 3);
        if total >= 0x1000 {
            return 0;
        }
        let v = ((exp[(total & 0xFF) as usize] as u32) << 1) >> (total >> 8);
        if neg { -(v as i32) - 1 } else { v as i32 }
    }

    fn op_atten(&self, slot: usize, ch: &Ch, am: u32) -> u32 {
        let op = &self.ops[slot];
        let mut att = op.eg as u32 + (op.tl as u32) * 4;
        if op.ksl != 0 {
            let k = (KSL_ROM[(ch.fnum >> 6) as usize] as i32) * 4 - (8 - ch.block as i32) * 32;
            if k > 0 {
                let sh = [8, 1, 2, 0][op.ksl as usize];
                att += (k as u32) >> sh;
            }
        }
        if op.am {
            att += am;
        }
        att.min(511)
    }

    fn phase_inc(&self, slot: usize, ch: &Ch, vib: i32) -> u32 {
        let op = &self.ops[slot];
        let mut f = ch.fnum as i32;
        if op.vib {
            let range = (f >> 7) & 7;
            let d = (range * vib) >> if self.vib_deep { 0 } else { 1 };
            f += d;
        }
        ((((f.max(0) as u32) << ch.block) >> 1) * MULT[op.mult as usize]) >> 1
    }

    /// Run one native (49716 Hz) sample. Returns (left, right).
    fn native_sample(&mut self) -> (i32, i32) {
        self.eg_counter = self.eg_counter.wrapping_add(1);
        // LFOs
        self.lfo_am_pos = (self.lfo_am_pos + 1) % (210 * 64);
        let amp = self.lfo_am_pos / 64;
        let tri = if amp < 105 { amp } else { 210 - amp };
        let am = if self.am_deep { tri >> 2 } else { tri >> 4 };
        self.lfo_vib_pos = (self.lfo_vib_pos + 1) & 0x1FFF;
        let vp = (self.lfo_vib_pos >> 10) & 7;
        let vib: i32 = match vp {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 1,
            4 => 0,
            5 => -1,
            6 => -2,
            _ => -1,
        };
        // noise
        let nb = ((self.noise >> 14) ^ self.noise) & 1;
        self.noise = (self.noise >> 1) | (nb << 22);

        let mut l = 0i32;
        let mut r = 0i32;
        let banks = if self.new3 { 2 } else { 1 };
        for bank in 0..banks {
            let mut skip = [false; 9];
            for c in 0..9 {
                if skip[c] {
                    continue;
                }
                let ci = bank * 9 + c;
                let ch = self.ch[ci];
                if bank == 0 && self.rhythm & 0x20 != 0 && c >= 6 {
                    let (o6, o7, o8) = self.rhythm_channels(am, vib);
                    for (k, val) in [o6, o7, o8].iter().enumerate() {
                        let cc = self.ch[6 + k];
                        if cc.left {
                            l += val;
                        }
                        if cc.right {
                            r += val;
                        }
                    }
                    break;
                }
                let four = self.new3 && c < 3 && self.four_op & (1 << (c + bank * 3)) != 0;
                let out = if four {
                    skip[c + 3] = true;
                    let ch2 = self.ch[ci + 3];
                    let sl = [CH_SLOTS[c][0], CH_SLOTS[c][1], CH_SLOTS[c + 3][0], CH_SLOTS[c + 3][1]].map(|x| x + bank * 18);
                    self.run_4op(&sl, &ch, &ch2, am, vib)
                } else {
                    let [a, b] = CH_SLOTS[c];
                    self.run_2op(a + bank * 18, b + bank * 18, &ch, am, vib)
                };
                if ch.left {
                    l += out;
                }
                if ch.right {
                    r += out;
                }
            }
        }
        (l, r)
    }

    fn calc_op(&mut self, slot: usize, ch: &Ch, am: u32, vib: i32, modulation: i32) -> i32 {
        self.eg_step(slot, ch);
        let inc = self.phase_inc(slot, ch, vib);
        let att = self.op_atten(slot, ch, am);
        let op = &mut self.ops[slot];
        let ph = (op.phase >> 9) as i32 + modulation;
        op.phase = op.phase.wrapping_add(inc) & 0x7FFFF;
        let o = Self::wave_out(op.wave, ph as u32, att);
        op.prev = op.out;
        op.out = o;
        o
    }

    fn run_2op(&mut self, a: usize, b: usize, ch: &Ch, am: u32, vib: i32) -> i32 {
        if self.ops[a].eg >= 511 && self.ops[b].eg >= 511 && self.ops[a].key == 0 && self.ops[b].key == 0 {
            return 0;
        }
        let fbm = if ch.fb != 0 { (self.ops[a].out + self.ops[a].prev) >> (9 - ch.fb) } else { 0 };
        let o1 = self.calc_op(a, ch, am, vib, fbm);
        if ch.cnt {
            let o2 = self.calc_op(b, ch, am, vib, 0);
            o1 + o2
        } else {
            self.calc_op(b, ch, am, vib, o1)
        }
    }

    fn run_4op(&mut self, s: &[usize; 4], ch: &Ch, ch2: &Ch, am: u32, vib: i32) -> i32 {
        let fbm = if ch.fb != 0 { (self.ops[s[0]].out + self.ops[s[0]].prev) >> (9 - ch.fb) } else { 0 };
        match (ch.cnt, ch2.cnt) {
            (false, false) => {
                let o1 = self.calc_op(s[0], ch, am, vib, fbm);
                let o2 = self.calc_op(s[1], ch, am, vib, o1);
                let o3 = self.calc_op(s[2], ch, am, vib, o2);
                self.calc_op(s[3], ch, am, vib, o3)
            }
            (true, false) => {
                let o1 = self.calc_op(s[0], ch, am, vib, fbm);
                let o2 = self.calc_op(s[1], ch, am, vib, 0);
                let o3 = self.calc_op(s[2], ch, am, vib, o2);
                o1 + self.calc_op(s[3], ch, am, vib, o3)
            }
            (false, true) => {
                let o1 = self.calc_op(s[0], ch, am, vib, fbm);
                let o2 = self.calc_op(s[1], ch, am, vib, o1);
                let o3 = self.calc_op(s[2], ch, am, vib, 0);
                o2 + self.calc_op(s[3], ch, am, vib, o3)
            }
            (true, true) => {
                let o1 = self.calc_op(s[0], ch, am, vib, fbm);
                let o2 = self.calc_op(s[1], ch, am, vib, 0);
                let o3 = self.calc_op(s[2], ch, am, vib, o2);
                let o4 = self.calc_op(s[3], ch, am, vib, 0);
                o1 + o3 + o4
            }
        }
    }

    fn rhythm_channels(&mut self, am: u32, vib: i32) -> (i32, i32, i32) {
        let ch6 = self.ch[6];
        let ch7 = self.ch[7];
        let ch8 = self.ch[8];
        // bass drum: normal 2 op channel (ignores CNT for output: FM)
        let bd = {
            let fbm = if ch6.fb != 0 { (self.ops[12].out + self.ops[12].prev) >> (9 - ch6.fb) } else { 0 };
            let o1 = self.calc_op(12, &ch6, am, vib, fbm);
            if ch6.cnt { self.calc_op(15, &ch6, am, vib, 0) } else { self.calc_op(15, &ch6, am, vib, o1) }
        };
        // phases for the noise based instruments
        let hh_phase = self.ops[13].phase >> 9;
        let tc_phase = self.ops[17].phase >> 9;
        let b = |v: u32, n: u32| (v >> n) & 1;
        let rm_xor = (b(hh_phase, 2) ^ b(hh_phase, 7)) | (b(hh_phase, 3) ^ b(tc_phase, 5)) | (b(tc_phase, 3) ^ b(tc_phase, 5));
        let noise = self.noise & 1;
        // advance phase/envelopes and compute outputs with forced phases
        let special = |s: &mut Self, slot: usize, ch: &Ch, ph: u32| -> i32 {
            s.eg_step(slot, ch);
            let inc = s.phase_inc(slot, ch, vib);
            let att = s.op_atten(slot, ch, am);
            let op = &mut s.ops[slot];
            op.phase = op.phase.wrapping_add(inc) & 0x7FFFF;
            let o = Self::wave_out(op.wave, ph, att);
            op.prev = op.out;
            op.out = o;
            o
        };
        let hh_ph = (rm_xor << 9) | if (rm_xor ^ noise) != 0 { 0xD0 } else { 0x34 };
        let hh = special(self, 13, &ch7, hh_ph);
        let hb8 = b(hh_phase, 8);
        let sd_ph = (hb8 << 9) | ((hb8 ^ noise) << 8);
        let sd = special(self, 16, &ch7, sd_ph);
        let tt = self.calc_op(14, &ch8, am, vib, 0);
        let cy_ph = (rm_xor << 9) | 0x80;
        let cy = special(self, 17, &ch8, cy_ph);
        (bd * 2, (hh + sd) * 2, (tt + cy) * 2)
    }

    /// Produce one sample at the given output rate (linear interpolation).
    pub fn sample(&mut self, out_rate: f64) -> (i32, i32) {
        if self.idle_samples > 200_000 {
            return (0, 0);
        }
        self.frac += NATIVE_RATE / out_rate;
        while self.frac >= 1.0 {
            self.frac -= 1.0;
            self.prev_s = self.cur_s;
            self.cur_s = self.native_sample();
            if self.cur_s == (0, 0) && self.ops.iter().all(|o| o.eg >= 511) {
                self.idle_samples += 1;
            } else {
                self.idle_samples = 0;
            }
        }
        let t = self.frac;
        let l = self.prev_s.0 as f64 + (self.cur_s.0 - self.prev_s.0) as f64 * t;
        let r = self.prev_s.1 as f64 + (self.cur_s.1 - self.prev_s.1) as f64 * t;
        (l as i32, r as i32)
    }
}
