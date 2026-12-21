//! AT chipset devices: 8259 PIC pair, 8254 PIT, 8237 DMA, 8042 keyboard
//! controller and the MC146818 CMOS real time clock.

use std::collections::VecDeque;

// ===================================================================== PIC
#[derive(Default, Clone)]
pub struct Pic8259 {
    pub irr: u8,
    pub isr: u8,
    pub imr: u8,
    pub base: u8,
    init_step: u8,
    need_icw4: bool,
    single: bool,
    pub auto_eoi: bool,
    read_isr: bool,
}

impl Pic8259 {
    fn write(&mut self, a0: bool, v: u8) {
        if !a0 {
            if v & 0x10 != 0 {
                // ICW1
                self.init_step = 1;
                self.need_icw4 = v & 1 != 0;
                self.single = v & 2 != 0;
                self.imr = 0;
                self.isr = 0;
                self.irr = 0;
                self.auto_eoi = false;
                self.read_isr = false;
            } else if v & 0x08 == 0 {
                // OCW2
                let cmd = v >> 5;
                match cmd {
                    1 => {
                        // non specific EOI
                        if self.isr != 0 {
                            let b = self.isr.trailing_zeros();
                            self.isr &= !(1 << b);
                        }
                    }
                    3 => self.isr &= !(1 << (v & 7)),
                    _ => {}
                }
            } else {
                // OCW3
                if v & 2 != 0 {
                    self.read_isr = v & 1 != 0;
                }
            }
        } else {
            match self.init_step {
                1 => {
                    self.base = v & 0xF8;
                    self.init_step = if self.single {
                        if self.need_icw4 { 3 } else { 0 }
                    } else {
                        2
                    };
                }
                2 => self.init_step = if self.need_icw4 { 3 } else { 0 },
                3 => {
                    self.auto_eoi = v & 2 != 0;
                    self.init_step = 0;
                }
                _ => self.imr = v,
            }
        }
    }
    fn read(&self, a0: bool) -> u8 {
        if a0 {
            self.imr
        } else if self.read_isr {
            self.isr
        } else {
            self.irr
        }
    }
    /// Highest priority pending request that is not masked or blocked.
    fn pending(&self) -> Option<u8> {
        let req = self.irr & !self.imr;
        if req == 0 {
            return None;
        }
        let irq = req.trailing_zeros() as u8;
        // blocked by an in-service interrupt of equal or higher priority?
        if self.isr != 0 && self.isr.trailing_zeros() as u8 <= irq {
            return None;
        }
        Some(irq)
    }
}

#[derive(Default, Clone)]
pub struct Pic {
    pub m: Pic8259,
    pub s: Pic8259,
}

impl Pic {
    pub fn new() -> Pic {
        let mut p = Pic::default();
        p.m.base = 0x08;
        p.s.base = 0x70;
        p
    }
    pub fn raise(&mut self, irq: u8) {
        if irq < 8 {
            self.m.irr |= 1 << irq;
        } else {
            self.s.irr |= 1 << (irq - 8);
        }
    }
    pub fn lower(&mut self, irq: u8) {
        if irq < 8 {
            self.m.irr &= !(1 << irq);
        } else {
            self.s.irr &= !(1 << (irq - 8));
        }
    }
    fn cascade(&mut self) {
        if self.s.pending().is_some() {
            self.m.irr |= 4;
        } else {
            self.m.irr &= !4;
        }
    }
    pub fn has_pending(&mut self) -> bool {
        self.cascade();
        self.m.pending().is_some()
    }
    /// Interrupt acknowledge: returns the vector number.
    pub fn ack(&mut self) -> Option<u8> {
        self.cascade();
        let irq = self.m.pending()?;
        if irq == 2 {
            let sirq = self.s.pending()?;
            self.s.irr &= !(1 << sirq);
            if !self.s.auto_eoi {
                self.s.isr |= 1 << sirq;
            }
            if !self.m.auto_eoi {
                self.m.isr |= 4;
            }
            self.cascade();
            return Some(self.s.base + sirq);
        }
        self.m.irr &= !(1 << irq);
        if !self.m.auto_eoi {
            self.m.isr |= 1 << irq;
        }
        Some(self.m.base + irq)
    }
    pub fn io_read(&mut self, port: u16) -> u8 {
        self.cascade();
        match port {
            0x20 => self.m.read(false),
            0x21 => self.m.read(true),
            0xA0 => self.s.read(false),
            _ => self.s.read(true),
        }
    }
    pub fn io_write(&mut self, port: u16, v: u8) {
        match port {
            0x20 => self.m.write(false, v),
            0x21 => self.m.write(true, v),
            0xA0 => self.s.write(false, v),
            _ => self.s.write(true, v),
        }
    }
}

// ===================================================================== PIT
#[derive(Clone, Default)]
pub struct PitChannel {
    pub mode: u8,
    access: u8,
    reload: u32,
    count: u32,
    latch: Option<u16>,
    latch_hi_next: bool,
    write_hi_next: bool,
    write_lo: u8,
    pub out: bool,
    counting: bool,
    pub gate: bool,
    status_latch: Option<u8>,
    null_count: bool,
    // for square wave: phase in ticks within the period
    phase: u32,
}

impl PitChannel {
    fn period(&self) -> u32 {
        if self.reload == 0 { 0x10000 } else { self.reload }
    }
    fn load(&mut self) {
        self.null_count = false;
        match self.mode {
            0 => {
                self.count = self.period();
                self.out = false;
                self.counting = true;
            }
            1 | 5 => {
                self.out = true;
                self.counting = false;
            }
            2 | 3 => {
                if !self.counting {
                    self.count = self.period();
                    self.phase = 0;
                    self.out = true;
                    self.counting = true;
                }
            }
            4 => {
                self.count = self.period();
                self.out = true;
                self.counting = true;
            }
            _ => {}
        }
    }
    /// Advance by n ticks; returns number of rising edges of OUT.
    fn advance(&mut self, n: u32) -> u32 {
        if !self.counting || n == 0 {
            return 0;
        }
        let gated = !self.gate && matches!(self.mode, 0 | 2 | 3 | 4);
        if gated {
            return 0;
        }
        let p = self.period();
        match self.mode {
            0 | 1 | 4 | 5 => {
                if self.count > n {
                    self.count -= n;
                    0
                } else {
                    let was = self.out;
                    let rem = n - self.count;
                    self.count = (0x10000 - (rem % 0x10000)) & 0xFFFF;
                    match self.mode {
                        0 | 1 => {
                            self.out = true;
                            self.counting = self.mode == 0;
                            if !was { 1 } else { 0 }
                        }
                        _ => {
                            // strobe: a short low pulse; counts as an edge
                            self.out = true;
                            self.counting = false;
                            1
                        }
                    }
                }
            }
            2 => {
                let total = self.phase + n;
                let edges = total / p;
                self.phase = total % p;
                self.count = p - self.phase;
                self.out = true;
                edges
            }
            _ => {
                let total = self.phase + n;
                let edges = total / p;
                self.phase = total % p;
                let half = p.div_ceil(2);
                self.out = self.phase < half;
                self.count = if self.out { p - 2 * self.phase } else { p - 2 * (self.phase - half) } & 0xFFFF;
                edges
            }
        }
    }
    fn read_count(&self) -> u16 {
        match self.mode {
            2 => (self.period() - self.phase) as u16,
            3 => {
                let p = self.period();
                let half = p.div_ceil(2);
                let v = if self.phase < half { p - 2 * self.phase } else { p - 2 * (self.phase - half) };
                (v & 0xFFFE) as u16
            }
            _ => self.count as u16,
        }
    }
}

#[derive(Clone)]
pub struct Pit {
    pub ch: [PitChannel; 3],
}

impl Default for Pit {
    fn default() -> Self {
        Self::new()
    }
}

impl Pit {
    pub fn new() -> Pit {
        let mut p = Pit { ch: Default::default() };
        p.ch[0].gate = true;
        p.ch[1].gate = true;
        p.ch[2].gate = false;
        p
    }
    /// Advance all channels. Returns true if channel 0 produced an IRQ0 edge.
    pub fn advance(&mut self, ticks: u32) -> u32 {
        let e = self.ch[0].advance(ticks);
        self.ch[1].advance(ticks);
        self.ch[2].advance(ticks);
        e
    }
    pub fn io_write(&mut self, port: u16, v: u8) {
        let i = (port & 3) as usize;
        if i == 3 {
            let c = (v >> 6) as usize;
            if c == 3 {
                // read-back command (8254)
                for k in 0..3 {
                    if v & (2 << k) != 0 {
                        if v & 0x20 == 0 {
                            self.ch[k].latch = Some(self.ch[k].read_count());
                            self.ch[k].latch_hi_next = false;
                        }
                        if v & 0x10 == 0 {
                            let ch = &self.ch[k];
                            let st = (ch.out as u8) << 7 | (ch.null_count as u8) << 6 | ch.access << 4 | ch.mode << 1;
                            self.ch[k].status_latch = Some(st);
                        }
                    }
                }
                return;
            }
            let acc = (v >> 4) & 3;
            if acc == 0 {
                let val = self.ch[c].read_count();
                self.ch[c].latch = Some(val);
                self.ch[c].latch_hi_next = false;
                return;
            }
            let ch = &mut self.ch[c];
            ch.access = acc;
            let mut m = (v >> 1) & 7;
            if m > 5 {
                m -= 4;
            }
            ch.mode = m;
            ch.write_hi_next = false;
            ch.latch_hi_next = false;
            ch.counting = false;
            ch.null_count = true;
            ch.out = m != 0;
            return;
        }
        let ch = &mut self.ch[i];
        match ch.access {
            1 => {
                ch.reload = v as u32;
                ch.counting = false;
                ch.load();
            }
            2 => {
                ch.reload = (v as u32) << 8;
                ch.counting = false;
                ch.load();
            }
            _ => {
                if !ch.write_hi_next {
                    ch.write_lo = v;
                    ch.write_hi_next = true;
                    if ch.mode == 0 {
                        ch.counting = false;
                    }
                } else {
                    ch.write_hi_next = false;
                    ch.reload = ch.write_lo as u32 | (v as u32) << 8;
                    if ch.mode == 0 || ch.mode == 4 {
                        ch.counting = false;
                    }
                    ch.load();
                }
            }
        }
    }
    pub fn io_read(&mut self, port: u16) -> u8 {
        let i = (port & 3) as usize;
        if i == 3 {
            return 0xFF;
        }
        let ch = &mut self.ch[i];
        if let Some(s) = ch.status_latch.take() {
            return s;
        }
        let val = match ch.latch {
            Some(l) => l,
            None => ch.read_count(),
        };
        match ch.access {
            1 => {
                ch.latch = None;
                val as u8
            }
            2 => {
                ch.latch = None;
                (val >> 8) as u8
            }
            _ => {
                if !ch.latch_hi_next {
                    ch.latch_hi_next = true;
                    if ch.latch.is_none() {
                        ch.latch = Some(val);
                    }
                    val as u8
                } else {
                    ch.latch_hi_next = false;
                    ch.latch = None;
                    (val >> 8) as u8
                }
            }
        }
    }
    pub fn set_gate2(&mut self, g: bool) {
        let ch = &mut self.ch[2];
        if g && !ch.gate {
            // rising edge on the gate retriggers modes 1, 2, 3, 5
            match ch.mode {
                1 | 5 => {
                    ch.count = ch.period();
                    ch.out = ch.mode == 5;
                    if ch.mode == 1 {
                        ch.out = false;
                    }
                    ch.counting = true;
                }
                2 | 3 => {
                    ch.phase = 0;
                    ch.count = ch.period();
                    ch.out = true;
                }
                _ => {}
            }
        }
        ch.gate = g;
    }
}

// ===================================================================== DMA
#[derive(Clone, Default)]
pub struct DmaChannel {
    pub base_addr: u16,
    pub base_count: u16,
    pub addr: u16,
    pub count: u16,
    pub mode: u8,
    pub page: u8,
    pub masked: bool,
}

#[derive(Clone)]
pub struct Dma {
    pub ch: [DmaChannel; 4],
    flipflop: bool,
    pub status: u8,
    page_hi: [u8; 16],
    dma2: [u8; 32],
}

impl Default for Dma {
    fn default() -> Self {
        Self::new()
    }
}

impl Dma {
    pub fn new() -> Dma {
        let mut d = Dma { ch: Default::default(), flipflop: false, status: 0, page_hi: [0; 16], dma2: [0; 32] };
        for c in d.ch.iter_mut() {
            c.masked = true;
        }
        d
    }
    pub fn io_write(&mut self, port: u16, v: u8) {
        match port {
            0x00..=0x07 => {
                let c = (port >> 1) as usize;
                let ch = &mut self.ch[c];
                let is_count = port & 1 != 0;
                let target = if is_count { &mut ch.base_count } else { &mut ch.base_addr };
                if !self.flipflop {
                    *target = (*target & 0xFF00) | v as u16;
                } else {
                    *target = (*target & 0x00FF) | (v as u16) << 8;
                }
                if is_count {
                    ch.count = ch.base_count;
                } else {
                    ch.addr = ch.base_addr;
                }
                self.flipflop = !self.flipflop;
            }
            0x08 => {}
            0x09 => {}
            0x0A => self.ch[(v & 3) as usize].masked = v & 4 != 0,
            0x0B => self.ch[(v & 3) as usize].mode = v,
            0x0C => self.flipflop = false,
            0x0D => {
                self.flipflop = false;
                self.status = 0;
                for c in self.ch.iter_mut() {
                    c.masked = true;
                }
            }
            0x0E => {
                for c in self.ch.iter_mut() {
                    c.masked = false;
                }
            }
            0x0F => {
                for (i, c) in self.ch.iter_mut().enumerate() {
                    c.masked = v & (1 << i) != 0;
                }
            }
            0x87 => self.ch[0].page = v,
            0x83 => self.ch[1].page = v,
            0x81 => self.ch[2].page = v,
            0x82 => self.ch[3].page = v,
            0x80..=0x8F => self.page_hi[(port & 15) as usize] = v,
            0xC0..=0xDF => self.dma2[(port - 0xC0) as usize] = v,
            _ => {}
        }
    }
    pub fn io_read(&mut self, port: u16) -> u8 {
        match port {
            0x00..=0x07 => {
                let c = (port >> 1) as usize;
                let ch = &self.ch[c];
                let v = if port & 1 != 0 { ch.count } else { ch.addr };
                let r = if !self.flipflop { v as u8 } else { (v >> 8) as u8 };
                self.flipflop = !self.flipflop;
                r
            }
            0x08 => {
                let s = self.status;
                self.status &= 0xF0;
                s
            }
            0x87 => self.ch[0].page,
            0x83 => self.ch[1].page,
            0x81 => self.ch[2].page,
            0x82 => self.ch[3].page,
            0x80..=0x8F => self.page_hi[(port & 15) as usize],
            0xC0..=0xDF => self.dma2[(port - 0xC0) as usize],
            _ => 0xFF,
        }
    }
    pub fn active(&self, c: usize) -> bool {
        !self.ch[c].masked
    }
    /// Advance a channel by one byte. Returns the physical address used and
    /// whether terminal count was reached.
    pub fn next_addr(&mut self, c: usize) -> Option<(u32, bool)> {
        let ch = &mut self.ch[c];
        if ch.masked {
            return None;
        }
        let a = (ch.page as u32) << 16 | ch.addr as u32;
        if ch.mode & 0x20 != 0 {
            ch.addr = ch.addr.wrapping_sub(1);
        } else {
            ch.addr = ch.addr.wrapping_add(1);
        }
        let (n, under) = ch.count.overflowing_sub(1);
        ch.count = n;
        let tc = under;
        if tc {
            self.status |= 1 << c;
            if ch.mode & 0x10 != 0 {
                ch.addr = ch.base_addr;
                ch.count = ch.base_count;
            } else {
                ch.masked = true;
            }
        }
        Some((a, tc))
    }
}

// ===================================================================== 8042
pub struct Kbc {
    pub out_queue: VecDeque<u8>, // controller replies (priority)
    pub kbd_queue: VecDeque<u8>, // keyboard scancodes
    pub obf: Option<u8>,
    pub cmd_byte: u8,
    pending_cmd: Option<u8>,
    kbd_pending: Option<u8>,
    pub a20: bool,
    pub reset_request: bool,
    pub kbd_enabled: bool,
    last_was_cmd: bool,
    pub delay: u32,
    pub irq: bool,
    pub leds: u8,
    last_data: u8,
}

impl Default for Kbc {
    fn default() -> Self {
        Self::new()
    }
}

impl Kbc {
    pub fn new() -> Kbc {
        Kbc {
            out_queue: VecDeque::new(),
            kbd_queue: VecDeque::new(),
            obf: None,
            cmd_byte: 0x45,
            pending_cmd: None,
            kbd_pending: None,
            a20: true,
            reset_request: false,
            kbd_enabled: true,
            last_was_cmd: false,
            last_data: 0,
            delay: 0,
            irq: false,
            leds: 0,
        }
    }
    pub fn read_status(&self) -> u8 {
        let mut s = 0x10 | 0x04; // unlocked, system flag
        if self.obf.is_some() {
            s |= 1;
        }
        if self.last_was_cmd {
            s |= 8;
        }
        s
    }
    pub fn read_data(&mut self) -> u8 {
        self.irq = false;
        match self.obf.take() {
            Some(v) => {
                self.delay = 1000;
                self.last_data = v;
                v
            }
            // the data port keeps its last value: games read it in their own
            // keyboard handler and then let the BIOS read it again
            None => self.last_data,
        }
    }
    /// Called periodically with elapsed cycles; moves the next byte into the
    /// output buffer when it is free.
    pub fn tick(&mut self, cycles: u32) {
        if self.delay > 0 {
            self.delay = self.delay.saturating_sub(cycles);
            return;
        }
        if self.obf.is_none() {
            if let Some(v) = self.out_queue.pop_front() {
                self.obf = Some(v);
                self.irq = self.cmd_byte & 1 != 0;
            } else if self.kbd_enabled && self.cmd_byte & 0x10 == 0
                && let Some(v) = self.kbd_queue.pop_front()
            {
                self.obf = Some(v);
                self.irq = self.cmd_byte & 1 != 0;
            }
        }
    }
    pub fn key(&mut self, code: u8) {
        if self.kbd_queue.len() < 64 {
            self.kbd_queue.push_back(code);
        }
    }
    pub fn write_cmd(&mut self, v: u8) {
        self.last_was_cmd = true;
        match v {
            0x20 => self.out_queue.push_back(self.cmd_byte),
            0x60 | 0xD1 | 0xD2 | 0xD3 | 0xD4 => self.pending_cmd = Some(v),
            0xA7 | 0xA8 => {}
            0xA9 => self.out_queue.push_back(0x00),
            0xAA => self.out_queue.push_back(0x55),
            0xAB => self.out_queue.push_back(0x00),
            0xAD => self.cmd_byte |= 0x10,
            0xAE => self.cmd_byte &= !0x10,
            0xC0 => self.out_queue.push_back(0x80),
            0xD0 => {
                let v = 0x01 | (self.a20 as u8) << 1 | 0xC0 | if self.obf.is_some() { 0x10 } else { 0 };
                self.out_queue.push_back(v)
            }
            0xDD => self.a20 = false,
            0xDF => self.a20 = true,
            0xE0 => self.out_queue.push_back(0x00),
            0xF0..=0xFF => {
                if v & 1 == 0 {
                    self.reset_request = true;
                }
            }
            _ => {}
        }
    }
    pub fn write_data(&mut self, v: u8) {
        self.last_was_cmd = false;
        if let Some(c) = self.pending_cmd.take() {
            match c {
                0x60 => self.cmd_byte = v,
                0xD1 => {
                    self.a20 = v & 2 != 0;
                    if v & 1 == 0 {
                        self.reset_request = true;
                    }
                }
                0xD2 | 0xD3 => self.out_queue.push_back(v),
                _ => {}
            }
            return;
        }
        // byte for the keyboard itself
        self.cmd_byte &= !0x10;
        if let Some(c) = self.kbd_pending.take() {
            if c == 0xED {
                self.leds = v;
            }
            self.out_queue.push_back(0xFA);
            return;
        }
        match v {
            0xFF => {
                self.out_queue.push_back(0xFA);
                self.out_queue.push_back(0xAA);
                self.kbd_enabled = true;
            }
            0xF5 => {
                self.kbd_enabled = false;
                self.out_queue.push_back(0xFA);
            }
            0xF4 => {
                self.kbd_enabled = true;
                self.out_queue.push_back(0xFA);
            }
            0xF6 => self.out_queue.push_back(0xFA),
            0xF2 => {
                self.out_queue.push_back(0xFA);
                self.out_queue.push_back(0xAB);
                self.out_queue.push_back(0x41);
            }
            0xEE => self.out_queue.push_back(0xEE),
            0xED | 0xF3 | 0xF0 => {
                self.kbd_pending = Some(v);
                self.out_queue.push_back(0xFA);
            }
            _ => self.out_queue.push_back(0xFA),
        }
    }
}

// ===================================================================== CMOS
pub struct Cmos {
    pub ram: [u8; 64],
    pub index: u8,
    pub nmi_disabled: bool,
    uip_toggle: u32,
    offset_secs: i64,
    periodic_acc: u64,
}

fn bcd(v: u32) -> u8 {
    (((v / 10) << 4) | (v % 10)) as u8
}

impl Cmos {
    pub fn new(base_kb: u16, ext_kb: u16, floppy_types: u8, hd0_type: u8, hd1_type: u8) -> Cmos {
        let mut ram = [0u8; 64];
        ram[0x0A] = 0x26;
        ram[0x0B] = 0x02; // 24h, BCD
        ram[0x0D] = 0x80;
        ram[0x10] = floppy_types;
        let hd_nib0 = if hd0_type == 0 { 0 } else { 0xF };
        let hd_nib1 = if hd1_type == 0 { 0 } else { 0xF };
        ram[0x12] = (hd_nib0 << 4) | hd_nib1;
        ram[0x14] = 0b0100_0001 | if floppy_types & 0x0F != 0 { 0x40 } else { 0 } | 0x00; // floppies, EGA (00 = EGA/VGA)
        ram[0x14] = 0x41; // 2 floppy drives, display = EGA, no 287
        ram[0x15] = base_kb as u8;
        ram[0x16] = (base_kb >> 8) as u8;
        ram[0x17] = ext_kb as u8;
        ram[0x18] = (ext_kb >> 8) as u8;
        ram[0x19] = hd0_type;
        ram[0x1A] = hd1_type;
        ram[0x30] = ext_kb as u8;
        ram[0x31] = (ext_kb >> 8) as u8;
        let sum: u16 = ram[0x10..=0x2D].iter().map(|&b| b as u16).sum();
        ram[0x2E] = (sum >> 8) as u8;
        ram[0x2F] = sum as u8;
        Cmos { ram, index: 0, nmi_disabled: false, uip_toggle: 0, offset_secs: 0, periodic_acc: 0 }
    }

    fn now(&self) -> chrono::NaiveDateTime {
        chrono::Local::now().naive_local() + chrono::Duration::seconds(self.offset_secs)
    }

    pub fn write_index(&mut self, v: u8) {
        self.index = v & 0x3F;
        self.nmi_disabled = v & 0x80 != 0;
    }

    pub fn read_data(&mut self) -> u8 {
        use chrono::{Datelike, Timelike};
        let t = self.now();
        let i = self.index as usize;
        let bin = self.ram[0x0B] & 0x04 != 0;
        let enc = |v: u32| if bin { v as u8 } else { bcd(v) };
        match i {
            0x00 => enc(t.second()),
            0x02 => enc(t.minute()),
            0x04 => {
                if self.ram[0x0B] & 0x02 != 0 {
                    enc(t.hour())
                } else {
                    let h = t.hour() % 12;
                    let h = if h == 0 { 12 } else { h };
                    enc(h) | if t.hour() >= 12 { 0x80 } else { 0 }
                }
            }
            0x06 => enc(t.weekday().number_from_sunday()),
            0x07 => enc(t.day()),
            0x08 => enc(t.month()),
            0x09 => enc((t.year() % 100) as u32),
            0x32 => enc((t.year() / 100) as u32),
            0x0A => {
                // update in progress flag toggles now and then
                self.uip_toggle = self.uip_toggle.wrapping_add(1);
                let uip = if self.uip_toggle % 64 == 0 { 0x80 } else { 0 };
                (self.ram[0x0A] & 0x7F) | uip
            }
            0x0C => {
                let v = self.ram[0x0C];
                self.ram[0x0C] = 0;
                v
            }
            _ => self.ram[i],
        }
    }

    pub fn write_data(&mut self, v: u8) {
        use chrono::{Datelike, Timelike};
        let i = self.index as usize;
        let bin = self.ram[0x0B] & 0x04 != 0;
        let dec = |v: u8| if bin { v as u32 } else { ((v >> 4) * 10 + (v & 15)) as u32 };
        match i {
            0x00 | 0x02 | 0x04 | 0x07 | 0x08 | 0x09 => {
                // the guest sets the clock: keep an offset to host time
                let t = self.now();
                let val = dec(v & if i == 4 { 0x7F } else { 0xFF });
                let nt = match i {
                    0x00 => t.with_second(val.min(59)),
                    0x02 => t.with_minute(val.min(59)),
                    0x04 => t.with_hour(val.min(23)),
                    0x07 => t.with_day(val.max(1)),
                    0x08 => t.with_month(val.clamp(1, 12)),
                    _ => t.with_year((t.year() / 100) * 100 + val as i32),
                };
                if let Some(nt) = nt {
                    let host = chrono::Local::now().naive_local();
                    self.offset_secs = (nt - host).num_seconds();
                }
            }
            0x0C | 0x0D => {}
            _ => self.ram[i] = v,
        }
    }

    /// Periodic interrupt support. Returns true when IRQ8 should fire.
    pub fn tick(&mut self, micros: u64) -> bool {
        if self.ram[0x0B] & 0x40 == 0 {
            return false;
        }
        let rate = self.ram[0x0A] & 0x0F;
        if rate == 0 {
            return false;
        }
        let rate = if rate < 3 { rate + 7 } else { rate };
        let period_us = (1_000_000u64 << (rate - 1)) / 32768;
        self.periodic_acc += micros;
        if self.periodic_acc >= period_us {
            self.periodic_acc %= period_us.max(1);
            self.ram[0x0C] |= 0xC0;
            return true;
        }
        false
    }
}
