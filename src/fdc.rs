//! NEC uPD765 / Intel 8272 compatible floppy disk controller at 3F0h,
//! IRQ 6, DMA channel 2. Used by software that programs the controller
//! directly instead of going through the BIOS.

use crate::bus::Bus;
use std::collections::VecDeque;

pub struct Fdc {
    pub dor: u8,
    cmd: Vec<u8>,
    need: usize,
    result: VecDeque<u8>,
    pub pcn: [u8; 4],
    head: [u8; 4],
    int_pending: VecDeque<(u8, u8)>,
    pub irq_at: Option<u64>,
    pub changed: [bool; 2],
    busy_until: u64,
    pub authentic: bool,
}

impl Default for Fdc {
    fn default() -> Self {
        Self::new()
    }
}

fn cmd_len(c: u8) -> usize {
    match c & 0x1F {
        0x02 | 0x05 | 0x06 | 0x09 | 0x0C | 0x11 | 0x19 | 0x1D => 9,
        0x03 => 3,
        0x04 => 2,
        0x07 => 2,
        0x08 => 1,
        0x0A => 2,
        0x0D => 6,
        0x0F => 3,
        0x10 | 0x14 | 0x0E | 0x18 => 1,
        0x12 => 2,
        0x13 => 4,
        _ => 1,
    }
}

impl Fdc {
    pub fn new() -> Fdc {
        Fdc {
            dor: 0x0C,
            cmd: Vec::new(),
            need: 0,
            result: VecDeque::new(),
            pcn: [0; 4],
            head: [0; 4],
            int_pending: VecDeque::new(),
            irq_at: None,
            changed: [true, true],
            busy_until: 0,
            authentic: true,
        }
    }

    fn msr(&self, now: u64) -> u8 {
        if now < self.busy_until {
            return 0x10;
        }
        if !self.result.is_empty() {
            0xD0
        } else if !self.cmd.is_empty() {
            0x90
        } else {
            0x80
        }
    }
}

impl Bus {
    fn fdc_irq(&mut self, delay_ms: f64) {
        let d = if self.fdc.authentic && !self.turbo { (delay_ms / 1000.0 * self.cpu_hz as f64) as u64 } else { 2000 };
        self.fdc.irq_at = Some(self.now + d.max(200));
        self.fdc.busy_until = self.now + d.max(200);
    }

    pub fn fdc_read(&mut self, port: u16) -> u8 {
        match port {
            0x3F4 => self.fdc.msr(self.now),
            0x3F5 => {
                if self.now < self.fdc.busy_until {
                    return 0;
                }
                self.fdc.result.pop_front().unwrap_or(0)
            }
            0x3F7 => {
                let d = (self.fdc.dor & 3) as usize;
                if d < 2 && (self.fdc.changed[d] || self.floppy[d].is_none()) { 0x80 } else { 0x00 }
            }
            _ => 0xFF,
        }
    }

    pub fn fdc_write(&mut self, port: u16, v: u8) {
        match port {
            0x3F2 => {
                let old = self.fdc.dor;
                self.fdc.dor = v;
                if old & 0x04 == 0 && v & 0x04 != 0 {
                    // leaving reset: interrupt with polling status for all drives
                    self.fdc.cmd.clear();
                    self.fdc.result.clear();
                    self.fdc.int_pending.clear();
                    for d in 0..4 {
                        self.fdc.int_pending.push_back((0xC0 | d, 0));
                    }
                    self.fdc_irq(0.1);
                }
                self.sfx.floppy_motor[0] = v & 0x10 != 0;
                self.sfx.floppy_motor[1] = v & 0x20 != 0;
            }
            0x3F5 => {
                if self.fdc.cmd.is_empty() {
                    self.fdc.result.clear();
                    self.fdc.need = cmd_len(v);
                }
                self.fdc.cmd.push(v);
                if self.fdc.cmd.len() >= self.fdc.need {
                    let c = std::mem::take(&mut self.fdc.cmd);
                    self.fdc_exec(&c);
                }
            }
            _ => {}
        }
    }

    fn fdc_exec(&mut self, c: &[u8]) {
        if std::env::var("FDC_DEBUG").is_ok() { eprintln!("FDC cmd {:02X?} dma2 addr={:04X} cnt={:04X} page={:02X} mode={:02X} masked={}", c, self.dma.ch[2].addr, self.dma.ch[2].count, self.dma.ch[2].page, self.dma.ch[2].mode, self.dma.ch[2].masked); }
        let op = c[0] & 0x1F;
        if op == 0x07 || op == 0x0F {
            self.fdc.int_pending.retain(|e| e.0 & 0xC0 != 0xC0);
        }
        let drive = (c.get(1).copied().unwrap_or(0) & 3) as usize;
        match op {
            0x03 => {}
            0x04 => {
                let h = (c[1] >> 2) & 1;
                let mut st3 = 0x20 | 0x08 | (h << 2) | drive as u8;
                if self.fdc.pcn[drive] == 0 {
                    st3 |= 0x10;
                }
                if drive < 2 && self.floppy[drive].as_ref().map(|d| d.readonly).unwrap_or(false) {
                    st3 |= 0x40;
                }
                self.fdc.result.push_back(st3);
            }
            0x07 => {
                let dist = self.fdc.pcn[drive] as u32;
                self.fdc.pcn[drive] = 0;
                self.fdc.int_pending.push_back((0x20 | drive as u8, 0));
                if drive < 2 {
                    self.sfx.floppy_seek(dist.max(1));
                    if self.floppy[drive].is_some() {
                        self.fdc.changed[drive] = false;
                    }
                }
                self.fdc_irq(3.0 * dist as f64 + 10.0);
            }
            0x08 => match self.fdc.int_pending.pop_front() {
                Some((st0, pcn)) => {
                    self.fdc.result.push_back(st0);
                    self.fdc.result.push_back(if st0 & 0xC0 == 0xC0 { 0 } else { pcn.max(self.fdc.pcn[(st0 & 3) as usize]) });
                }
                None => self.fdc.result.push_back(0x80),
            },
            0x0F => {
                let ncn = c[2];
                let dist = (ncn as i32 - self.fdc.pcn[drive] as i32).unsigned_abs();
                self.fdc.pcn[drive] = ncn;
                self.fdc.head[drive] = (c[1] >> 2) & 1;
                self.fdc.int_pending.push_back((0x20 | drive as u8, ncn));
                if drive < 2 {
                    if dist > 0 {
                        self.sfx.floppy_seek(dist);
                    }
                    if self.floppy[drive].is_some() {
                        self.fdc.changed[drive] = false;
                    }
                }
                self.fdc_irq(3.0 * dist as f64 + 15.0);
            }
            0x0A => {
                let h = (c[1] >> 2) & 1;
                let st0 = (h << 2) | drive as u8;
                if drive >= 2 || self.floppy[drive].is_none() {
                    self.fdc_result(st0 | 0x40, 0x01, 0, 0, h, 1, 2);
                } else {
                    let cyl = self.fdc.pcn[drive];
                    self.fdc_result(st0, 0, 0, cyl, h, 1, 2);
                }
                self.fdc_irq(20.0);
            }
            0x05 | 0x06 | 0x02 | 0x0C | 0x09 | 0x11 | 0x19 | 0x1D => self.fdc_rw(c, op == 0x05 || op == 0x09),
            0x0D => self.fdc_format(c),
            0x10 => self.fdc.result.push_back(0x80),
            0x13 | 0x12 => {}
            0x14 => self.fdc.result.push_back((c[0] & 0x80) >> 3),
            _ => self.fdc.result.push_back(0x80),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fdc_result(&mut self, st0: u8, st1: u8, st2: u8, c: u8, h: u8, r: u8, n: u8) {
        for v in [st0, st1, st2, c, h, r, n] {
            self.fdc.result.push_back(v);
        }
    }

    fn fdc_rw(&mut self, c: &[u8], write: bool) {
        let mt = c[0] & 0x80 != 0;
        let drive = (c[1] & 3) as usize;
        let mut head = ((c[1] >> 2) & 1) as u32;
        let mut cyl = c[2] as u32;
        let mut sec = c[4] as u32;
        let n = c[5];
        let eot = c[6] as u32;
        let st0b = ((head as u8) << 2) | drive as u8;
        if drive >= 2 || self.floppy[drive].is_none() {
            // drive not ready
            self.fdc_result(st0b | 0x48, 0, 0, cyl as u8, head as u8, sec as u8, n);
            self.fdc_irq(200.0);
            return;
        }
        let old_cyl = self.fdc.pcn[drive] as u32;
        let _ = old_cyl;
        let mut sectors = 0u32;
        let mut st0 = st0b;
        let mut st1 = 0u8;
        let mut tc = false;
        let mut buf = [0u8; 512];
        loop {
            let lba = self.floppy[drive].as_ref().and_then(|d| d.chs_to_lba(cyl, head, sec));
            let Some(lba) = lba else {
                st0 |= 0x40;
                st1 |= 0x04; // no data
                break;
            };
            if write {
                if self.floppy[drive].as_ref().map(|d| d.readonly).unwrap_or(true) {
                    st0 |= 0x40;
                    st1 |= 0x02;
                    break;
                }
                for b in buf.iter_mut() {
                    match self.dma.next_addr(2) {
                        Some((a, t)) => {
                            *b = self.read_phys(a);
                            tc |= t;
                        }
                        None => {
                            tc = true;
                        }
                    }
                }
                if let Some(d) = self.floppy[drive].as_mut() {
                    d.write(lba, &buf);
                }
            } else {
                if let Some(d) = self.floppy[drive].as_mut() {
                    d.read(lba, &mut buf);
                }
                for &b in buf.iter() {
                    match self.dma.next_addr(2) {
                        Some((a, t)) => {
                            self.write_phys(a, b);
                            if t {
                                tc = true;
                                break;
                            }
                        }
                        None => {
                            tc = true;
                            break;
                        }
                    }
                }
            }
            sectors += 1;
            // next sector
            if sec >= eot {
                sec = 1;
                if mt && head == 0 {
                    head = 1;
                } else {
                    if mt {
                        head = 0;
                    }
                    cyl += 1;
                    if !tc {
                        st0 |= 0x40;
                        st1 |= 0x80; // end of cylinder
                    }
                    break;
                }
            } else {
                sec += 1;
            }
            if tc || sectors > 72 {
                break;
            }
        }
        if st0 & 0x40 != 0 && st1 & 0x80 != 0 && tc {
            st0 &= !0x40;
            st1 &= !0x80;
        }
        self.fdc_result(st0, st1, 0, cyl as u8, head as u8, sec as u8, n);
        let spt = self.floppy[drive].as_ref().map(|d| d.spt).unwrap_or(18).max(1) as f64;
        self.led_floppy[drive] = 30;
        self.sfx.floppy_read();
        self.fdc_irq(100.0 + sectors as f64 * 200.0 / spt);
    }

    fn fdc_format(&mut self, c: &[u8]) {
        let drive = (c[1] & 3) as usize;
        let head = ((c[1] >> 2) & 1) as u32;
        let sc = c[3] as u32;
        let fill = c[5];
        let st0 = ((head as u8) << 2) | drive as u8;
        if drive >= 2 || self.floppy[drive].is_none() {
            self.fdc_result(st0 | 0x48, 0, 0, 0, head as u8, 1, 2);
            self.fdc_irq(100.0);
            return;
        }
        let mut last = (0u8, 0u8, 0u8, 2u8);
        for _ in 0..sc {
            let mut id = [0u8; 4];
            for b in id.iter_mut() {
                if let Some((a, _)) = self.dma.next_addr(2) {
                    *b = self.read_phys(a);
                }
            }
            last = (id[0], id[1], id[2], id[3]);
            let d = self.floppy[drive].as_mut().unwrap();
            if let Some(lba) = d.chs_to_lba(id[0] as u32, id[1] as u32 & 1, id[2] as u32) {
                d.write(lba, &[fill; 512]);
            }
        }
        self.fdc_result(st0, 0, 0, last.0, last.1, last.2, last.3);
        self.fdc_irq(400.0);
    }

    pub fn fdc_tick(&mut self) {
        if let Some(t) = self.fdc.irq_at
            && self.now >= t
        {
            self.fdc.irq_at = None;
            if self.fdc.dor & 0x08 != 0 {
                self.pic.raise(6);
            }
        }
    }
}
