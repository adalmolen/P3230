//! Intel 80286 CPU core.
//!
//! Implements the complete 80286 instruction set: all 8086/80186 instructions,
//! the 286 additions (PUSHA/POPA, BOUND, ENTER/LEAVE, immediate shifts,
//! IMUL imm, INS/OUTS) and the protected-mode system instructions
//! (LGDT/LIDT/LMSW/LLDT/LTR/LAR/LSL/VERR/VERW/ARPL/CLTS) plus the undocumented
//! LOADALL (0F 05) used by HIMEM.SYS on 286 machines.
//!
//! The pseudo opcode `0F FF nn` is used by the built in BIOS to call into the
//! emulator (high level emulation of BIOS services).

use crate::bus::Bus;

pub const CF: u16 = 0x0001;
pub const PF: u16 = 0x0004;
pub const AF: u16 = 0x0010;
pub const ZF: u16 = 0x0040;
pub const SF: u16 = 0x0080;
pub const TF: u16 = 0x0100;
pub const IF: u16 = 0x0200;
pub const DF: u16 = 0x0400;
pub const OF: u16 = 0x0800;
pub const IOPL: u16 = 0x3000;
pub const NT: u16 = 0x4000;

pub const AX: usize = 0;
pub const CX: usize = 1;
pub const DX: usize = 2;
pub const BX: usize = 3;
pub const SP: usize = 4;
pub const BP: usize = 5;
pub const SI: usize = 6;
pub const DI: usize = 7;

pub const ES: usize = 0;
pub const CS: usize = 1;
pub const SS: usize = 2;
pub const DS: usize = 3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Seg {
    pub sel: u16,
    pub base: u32,
    pub limit: u32,
    pub access: u8,
    pub valid: bool,
}

impl Seg {
    fn real(sel: u16) -> Seg {
        Seg { sel, base: (sel as u32) << 4, limit: 0xFFFF, access: 0x93, valid: true }
    }
}

/// A processor exception: vector number and optional error code.
#[derive(Clone, Copy, Debug)]
pub struct Fault {
    pub vector: u8,
    pub error: Option<u16>,
}

type R<T> = Result<T, Fault>;

fn gp(e: u16) -> Fault {
    Fault { vector: 13, error: Some(e) }
}
fn ss_fault(e: u16) -> Fault {
    Fault { vector: 12, error: Some(e) }
}
fn np(e: u16) -> Fault {
    Fault { vector: 11, error: Some(e) }
}
fn ts_fault(e: u16) -> Fault {
    Fault { vector: 10, error: Some(e) }
}
fn ud() -> Fault {
    Fault { vector: 6, error: None }
}
fn de() -> Fault {
    Fault { vector: 0, error: None }
}

/// Signed division as performed by the 80286, including its quirk of
/// returning -2^(n-1) for some overflowing quotients.
fn idiv286(dividend: i64, divisor: i64, bits: u32) -> Option<(i64, i64)> {
    let limit: i64 = 1 << (bits - 1);
    if divisor == 0 {
        return None;
    }
    let q = dividend / divisor;
    if -limit <= q && q < limit {
        return Some((q, dividend - q * divisor));
    }
    let d = divisor.abs();
    let r = dividend.abs() - (limit * limit + limit * d);
    let min_r = if dividend < 0 { 1 } else { 0 };
    if (dividend < 0) != (divisor < 0) && min_r <= r && r < d {
        return Some((-limit, if dividend < 0 { -r } else { r }));
    }
    None
}

/// What happened during a call to [`Cpu::step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Ok,
    Halted,
    /// BIOS high level emulation trap with the given service number.
    Trap(u8),
    /// The processor entered shutdown (triple fault).
    Shutdown,
}

#[derive(Clone, Copy)]
struct ModRm {
    md: u8,
    reg: u8,
    rm: u8,
    seg: usize,
    off: u16,
}

pub struct Cpu {
    pub regs: [u16; 8],
    pub sregs: [Seg; 4],
    pub ip: u16,
    pub flags: u16,
    pub msw: u16,
    pub gdtr_base: u32,
    pub gdtr_limit: u16,
    pub idtr_base: u32,
    pub idtr_limit: u16,
    pub ldtr: Seg,
    pub tr: Seg,
    pub halted: bool,
    pub cycles: u64,
    // per instruction decode state
    seg_ovr: Option<usize>,
    rep: u8,
    ip_start: u16,
    inhibit: bool,
    in_fault: u8,
    trap_pending: Option<u8>,
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Cpu {
    pub fn new() -> Cpu {
        let mut c = Cpu {
            regs: [0; 8],
            sregs: [Seg::real(0); 4],
            ip: 0,
            flags: 0x0002,
            msw: 0xFFF0,
            gdtr_base: 0,
            gdtr_limit: 0xFFFF,
            idtr_base: 0,
            idtr_limit: 0x3FF,
            ldtr: Seg::default(),
            tr: Seg::default(),
            halted: false,
            cycles: 0,
            seg_ovr: None,
            rep: 0,
            ip_start: 0,
            inhibit: false,
            in_fault: 0,
            trap_pending: None,
        };
        c.reset();
        c
    }

    /// Processor reset: CS:IP = F000:FFF0 with CS base FF0000 like a real 286.
    pub fn reset(&mut self) {
        self.regs = [0; 8];
        for s in self.sregs.iter_mut() {
            *s = Seg::real(0);
        }
        self.sregs[CS] = Seg { sel: 0xF000, base: 0xFF0000, limit: 0xFFFF, access: 0x9B, valid: true };
        self.ip = 0xFFF0;
        self.flags = 0x0002;
        self.msw = 0xFFF0;
        self.idtr_base = 0;
        self.idtr_limit = 0x3FF;
        self.gdtr_base = 0;
        self.gdtr_limit = 0xFFFF;
        self.halted = false;
        self.inhibit = false;
        self.in_fault = 0;
    }

    #[inline]
    pub fn pmode(&self) -> bool {
        self.msw & 1 != 0
    }
    #[inline]
    fn cpl(&self) -> u16 {
        if self.pmode() { self.sregs[CS].sel & 3 } else { 0 }
    }
    #[inline]
    fn iopl(&self) -> u16 {
        (self.flags >> 12) & 3
    }

    // ---------------------------------------------------------------- registers
    #[inline]
    pub fn get_r8(&self, r: u8) -> u8 {
        let r = r as usize;
        if r < 4 { self.regs[r] as u8 } else { (self.regs[r - 4] >> 8) as u8 }
    }
    #[inline]
    pub fn set_r8(&mut self, r: u8, v: u8) {
        let r = r as usize;
        if r < 4 {
            self.regs[r] = (self.regs[r] & 0xFF00) | v as u16;
        } else {
            self.regs[r - 4] = (self.regs[r - 4] & 0x00FF) | ((v as u16) << 8);
        }
    }
    pub fn al(&self) -> u8 {
        self.regs[AX] as u8
    }
    pub fn ah(&self) -> u8 {
        (self.regs[AX] >> 8) as u8
    }
    pub fn set_al(&mut self, v: u8) {
        self.set_r8(0, v)
    }
    pub fn set_ah(&mut self, v: u8) {
        self.set_r8(4, v)
    }
    pub fn bl(&self) -> u8 {
        self.regs[BX] as u8
    }
    pub fn bh(&self) -> u8 {
        (self.regs[BX] >> 8) as u8
    }
    pub fn cl(&self) -> u8 {
        self.regs[CX] as u8
    }
    pub fn ch(&self) -> u8 {
        (self.regs[CX] >> 8) as u8
    }
    pub fn dl(&self) -> u8 {
        self.regs[DX] as u8
    }
    pub fn dh(&self) -> u8 {
        (self.regs[DX] >> 8) as u8
    }
    pub fn set_flag(&mut self, f: u16, on: bool) {
        if on {
            self.flags |= f
        } else {
            self.flags &= !f
        }
    }
    pub fn flag(&self, f: u16) -> bool {
        self.flags & f != 0
    }

    /// Store flags respecting the 286 rules (reserved bits, real mode bits 12-15 zero).
    fn write_flags(&mut self, v: u16, allow_iopl: bool, allow_if: bool) {
        let mut mask: u16 = 0x0FD5; // CF PF AF ZF SF TF IF DF OF
        if !allow_if {
            mask &= !IF;
        }
        if self.pmode() {
            mask |= NT;
            if allow_iopl {
                mask |= IOPL;
            }
        }
        self.flags = (self.flags & !mask) | (v & mask) | 2;
        if !self.pmode() {
            self.flags &= 0x0FFF;
        }
    }

    /// Load a segment register in real mode (used by the BIOS HLE).
    pub fn set_sreg_real(&mut self, s: usize, sel: u16) {
        self.sregs[s].sel = sel;
        self.sregs[s].base = (sel as u32) << 4;
        self.sregs[s].valid = true;
    }

    pub fn cs_ip_linear(&self) -> u32 {
        self.sregs[CS].base.wrapping_add(self.ip as u32)
    }

    // ---------------------------------------------------------------- memory
    #[inline]
    fn check_lim(&self, s: usize, off: u16, len: u16, write: bool) -> R<()> {
        let sg = &self.sregs[s];
        if self.pmode() {
            if !sg.valid {
                return Err(if s == SS { ss_fault(0) } else { gp(0) });
            }
            if write && (sg.access & 0x08 != 0 || sg.access & 0x02 == 0) {
                return Err(gp(0));
            }
            if !write && (sg.access & 0x0A == 0x08) {
                return Err(gp(0));
            }
        }
        let end = off as u32 + len as u32 - 1;
        let expand_down = sg.access & 0x1C == 0x14;
        let bad = if expand_down { (off as u32) <= sg.limit || end > 0xFFFF } else { end > sg.limit };
        if bad {
            return Err(if s == SS && self.pmode() { ss_fault(0) } else { gp(0) });
        }
        Ok(())
    }

    #[inline]
    fn rd8(&mut self, bus: &mut Bus, s: usize, off: u16) -> R<u8> {
        self.check_lim(s, off, 1, false)?;
        Ok(bus.read8(self.sregs[s].base.wrapping_add(off as u32)))
    }
    #[inline]
    fn rd16(&mut self, bus: &mut Bus, s: usize, off: u16) -> R<u16> {
        self.check_lim(s, off, 2, false)?;
        let b = self.sregs[s].base;
        let lo = bus.read8(b.wrapping_add(off as u32)) as u16;
        let hi = bus.read8(b.wrapping_add(off.wrapping_add(1) as u32)) as u16;
        Ok(lo | (hi << 8))
    }
    #[inline]
    fn wr8(&mut self, bus: &mut Bus, s: usize, off: u16, v: u8) -> R<()> {
        self.check_lim(s, off, 1, true)?;
        bus.write8(self.sregs[s].base.wrapping_add(off as u32), v);
        Ok(())
    }
    #[inline]
    fn wr16(&mut self, bus: &mut Bus, s: usize, off: u16, v: u16) -> R<()> {
        self.check_lim(s, off, 2, true)?;
        let b = self.sregs[s].base;
        bus.write8(b.wrapping_add(off as u32), v as u8);
        bus.write8(b.wrapping_add(off.wrapping_add(1) as u32), (v >> 8) as u8);
        Ok(())
    }

    #[inline]
    fn fetch8(&mut self, bus: &mut Bus) -> R<u8> {
        let ip = self.ip;
        let len = ip.wrapping_sub(self.ip_start) as u32;
        if len >= 10 || self.ip_start as u32 + len > self.sregs[CS].limit {
            return Err(gp(0));
        }
        self.ip = ip.wrapping_add(1);
        Ok(bus.read8(self.sregs[CS].base.wrapping_add(ip as u32)))
    }
    #[inline]
    fn fetch16(&mut self, bus: &mut Bus) -> R<u16> {
        let lo = self.fetch8(bus)? as u16;
        let hi = self.fetch8(bus)? as u16;
        Ok(lo | (hi << 8))
    }

    fn push(&mut self, bus: &mut Bus, v: u16) -> R<()> {
        let sp = self.regs[SP].wrapping_sub(2);
        self.wr16(bus, SS, sp, v)?;
        self.regs[SP] = sp;
        Ok(())
    }
    fn pop(&mut self, bus: &mut Bus) -> R<u16> {
        let sp = self.regs[SP];
        let v = self.rd16(bus, SS, sp)?;
        self.regs[SP] = sp.wrapping_add(2);
        Ok(v)
    }

    /// Push helper for the BIOS HLE (real mode only, never faults in practice).
    pub fn hle_push(&mut self, bus: &mut Bus, v: u16) {
        let _ = self.push(bus, v);
    }

    // ---------------------------------------------------------------- modrm
    fn decode_modrm(&mut self, bus: &mut Bus) -> R<ModRm> {
        let b = self.fetch8(bus)?;
        let md = b >> 6;
        let reg = (b >> 3) & 7;
        let rm = b & 7;
        let mut m = ModRm { md, reg, rm, seg: DS, off: 0 };
        if md == 3 {
            return Ok(m);
        }
        let (mut off, mut seg) = match rm {
            0 => (self.regs[BX].wrapping_add(self.regs[SI]), DS),
            1 => (self.regs[BX].wrapping_add(self.regs[DI]), DS),
            2 => (self.regs[BP].wrapping_add(self.regs[SI]), SS),
            3 => (self.regs[BP].wrapping_add(self.regs[DI]), SS),
            4 => (self.regs[SI], DS),
            5 => (self.regs[DI], DS),
            6 => (self.regs[BP], SS),
            _ => (self.regs[BX], DS),
        };
        match md {
            0 => {
                if rm == 6 {
                    off = self.fetch16(bus)?;
                    seg = DS;
                }
            }
            1 => {
                let d = self.fetch8(bus)? as i8 as i16 as u16;
                off = off.wrapping_add(d);
            }
            _ => {
                let d = self.fetch16(bus)?;
                off = off.wrapping_add(d);
            }
        }
        if let Some(o) = self.seg_ovr {
            seg = o;
        }
        m.seg = seg;
        m.off = off;
        self.cycles += 1;
        Ok(m)
    }

    fn rm8(&mut self, bus: &mut Bus, m: &ModRm) -> R<u8> {
        if m.md == 3 {
            Ok(self.get_r8(m.rm))
        } else {
            self.cycles += 3;
            self.rd8(bus, m.seg, m.off)
        }
    }
    fn rm16(&mut self, bus: &mut Bus, m: &ModRm) -> R<u16> {
        if m.md == 3 {
            Ok(self.regs[m.rm as usize])
        } else {
            self.cycles += 3;
            self.rd16(bus, m.seg, m.off)
        }
    }
    fn set_rm8(&mut self, bus: &mut Bus, m: &ModRm, v: u8) -> R<()> {
        if m.md == 3 {
            self.set_r8(m.rm, v);
            Ok(())
        } else {
            self.cycles += 2;
            self.wr8(bus, m.seg, m.off, v)
        }
    }
    fn set_rm16(&mut self, bus: &mut Bus, m: &ModRm, v: u16) -> R<()> {
        if m.md == 3 {
            self.regs[m.rm as usize] = v;
            Ok(())
        } else {
            self.cycles += 2;
            self.wr16(bus, m.seg, m.off, v)
        }
    }

    // ---------------------------------------------------------------- flags / ALU
    #[inline]
    fn set_szp(&mut self, v: u32, w: bool) {
        let (mask, sign) = if w { (0xFFFF, 0x8000) } else { (0xFF, 0x80) };
        let v = v & mask;
        self.set_flag(ZF, v == 0);
        self.set_flag(SF, v & sign != 0);
        self.set_flag(PF, (v as u8).count_ones() & 1 == 0);
    }

    fn alu(&mut self, op: u8, a: u32, b: u32, w: bool) -> u32 {
        let (mask, sign) = if w { (0xFFFFu32, 0x8000u32) } else { (0xFF, 0x80) };
        let r;
        match op {
            0 | 2 => {
                let c = if op == 2 && self.flag(CF) { 1 } else { 0 };
                let t = a + b + c;
                r = t & mask;
                self.set_flag(CF, t > mask);
                self.set_flag(AF, ((a ^ b ^ t) & 0x10) != 0);
                self.set_flag(OF, ((t ^ a) & (t ^ b) & sign) != 0);
                self.set_szp(r, w);
            }
            3 | 5 | 7 => {
                let c = if op == 3 && self.flag(CF) { 1 } else { 0 };
                let t = a.wrapping_sub(b).wrapping_sub(c);
                r = t & mask;
                self.set_flag(CF, (b + c) > a);
                self.set_flag(AF, ((a ^ b ^ t) & 0x10) != 0);
                self.set_flag(OF, ((a ^ b) & (a ^ t) & sign) != 0);
                self.set_szp(r, w);
            }
            1 | 4 | 6 => {
                r = match op {
                    1 => a | b,
                    4 => a & b,
                    _ => a ^ b,
                } & mask;
                self.set_flag(CF, false);
                self.set_flag(OF, false);
                self.set_flag(AF, false);
                self.set_szp(r, w);
            }
            _ => unreachable!(),
        }
        r
    }

    fn inc_dec(&mut self, a: u32, dec: bool, w: bool) -> u32 {
        let cf = self.flag(CF);
        let r = self.alu(if dec { 5 } else { 0 }, a, 1, w);
        self.set_flag(CF, cf);
        r
    }

    fn shift(&mut self, op: u8, a: u32, count: u8, w: bool) -> u32 {
        let count = count & 0x1F;
        if count == 0 {
            return a;
        }
        let bits: u32 = if w { 16 } else { 8 };
        let mask: u32 = if w { 0xFFFF } else { 0xFF };
        let sign: u32 = if w { 0x8000 } else { 0x80 };
        let mut r = a & mask;
        self.cycles += count as u64;
        match op {
            0 => {
                // ROL
                for _ in 0..count {
                    let hi = (r & sign) != 0;
                    r = ((r << 1) | hi as u32) & mask;
                }
                self.set_flag(CF, r & 1 != 0);
                self.set_flag(OF, ((r & sign) != 0) ^ (r & 1 != 0));
            }
            1 => {
                // ROR
                for _ in 0..count {
                    let lo = r & 1;
                    r = (r >> 1) | (lo << (bits - 1));
                }
                self.set_flag(CF, r & sign != 0);
                self.set_flag(OF, ((r ^ (r << 1)) & sign) != 0);
            }
            2 => {
                // RCL
                for _ in 0..count {
                    let c = self.flag(CF) as u32;
                    self.set_flag(CF, r & sign != 0);
                    r = ((r << 1) | c) & mask;
                }
                self.set_flag(OF, ((r & sign) != 0) ^ self.flag(CF));
            }
            3 => {
                // RCR
                for _ in 0..count {
                    let c = self.flag(CF) as u32;
                    self.set_flag(CF, r & 1 != 0);
                    r = (r >> 1) | (c << (bits - 1));
                }
                self.set_flag(OF, ((r ^ (r << 1)) & sign) != 0);
            }
            4 | 6 => {
                // SHL/SAL
                let cnt = count as u32;
                let cf = if cnt <= bits { (r >> (bits - cnt)) & 1 != 0 } else { false };
                r = if cnt < 32 { (r << cnt) & mask } else { 0 };
                self.set_flag(CF, cf);
                self.set_flag(OF, ((r & sign) != 0) ^ cf);
                self.set_flag(AF, true);
                self.set_szp(r, w);
            }
            5 => {
                // SHR
                let cnt = count as u32;
                let cf = if cnt <= bits { (r >> (cnt - 1)) & 1 != 0 } else { false };
                self.set_flag(OF, if cnt == 1 { r & sign != 0 } else { false });
                r = if cnt < 32 { r >> cnt } else { 0 };
                self.set_flag(CF, cf);
                self.set_flag(AF, true);
                self.set_szp(r, w);
            }
            _ => {
                // SAR
                let cnt = (count as u32).min(bits);
                let sv = if w { (r as u16 as i16) as i32 } else { (r as u8 as i8) as i32 };
                let cf = (sv >> (cnt - 1)) & 1 != 0;
                r = ((sv >> cnt) as u32) & mask;
                self.set_flag(CF, cf);
                self.set_flag(OF, false);
                self.set_flag(AF, true);
                self.set_szp(r, w);
            }
        }
        r
    }

    // ---------------------------------------------------------------- descriptors
    fn read_desc(&mut self, bus: &mut Bus, sel: u16) -> R<[u8; 8]> {
        let idx = (sel & !7) as u32;
        let (base, limit) = if sel & 4 != 0 {
            if !self.ldtr.valid {
                return Err(gp(sel & !3));
            }
            (self.ldtr.base, self.ldtr.limit)
        } else {
            (self.gdtr_base, self.gdtr_limit as u32)
        };
        if idx + 7 > limit {
            return Err(gp(sel & !3));
        }
        let mut d = [0u8; 8];
        for (i, b) in d.iter_mut().enumerate() {
            *b = bus.read8(base + idx + i as u32);
        }
        Ok(d)
    }

    fn desc_to_seg(sel: u16, d: &[u8; 8]) -> Seg {
        Seg {
            sel,
            limit: u16::from_le_bytes([d[0], d[1]]) as u32,
            base: d[2] as u32 | (d[3] as u32) << 8 | (d[4] as u32) << 16,
            access: d[5],
            valid: true,
        }
    }

    fn set_accessed(&mut self, bus: &mut Bus, sel: u16) {
        let idx = (sel & !7) as u32;
        let base = if sel & 4 != 0 { self.ldtr.base } else { self.gdtr_base };
        let a = bus.read8(base + idx + 5);
        if a & 1 == 0 {
            bus.write8(base + idx + 5, a | 1);
        }
    }

    /// Load a data/stack segment register (not CS).
    fn load_seg(&mut self, bus: &mut Bus, s: usize, sel: u16) -> R<()> {
        if !self.pmode() {
            self.sregs[s].sel = sel;
            self.sregs[s].base = (sel as u32) << 4;
            self.sregs[s].valid = true;
            if s == CS {
                self.sregs[s].limit = 0xFFFF;
            }
            return Ok(());
        }
        let cpl = self.cpl();
        if sel & !3 == 0 {
            if s == SS {
                return Err(gp(0));
            }
            self.sregs[s] = Seg { sel, base: 0, limit: 0, access: 0, valid: false };
            return Ok(());
        }
        let d = self.read_desc(bus, sel)?;
        let seg = Self::desc_to_seg(sel, &d);
        let a = seg.access;
        let dpl = ((a >> 5) & 3) as u16;
        let rpl = sel & 3;
        if a & 0x10 == 0 {
            return Err(gp(sel & !3));
        }
        if s == SS {
            if rpl != cpl || dpl != cpl || a & 0x08 != 0 || a & 0x02 == 0 {
                return Err(gp(sel & !3));
            }
            if a & 0x80 == 0 {
                return Err(ss_fault(sel & !3));
            }
        } else {
            if a & 0x0A == 0x08 {
                return Err(gp(sel & !3));
            }
            let conforming_code = a & 0x0C == 0x0C;
            if !conforming_code && dpl < cpl.max(rpl) {
                return Err(gp(sel & !3));
            }
            if a & 0x80 == 0 {
                return Err(np(sel & !3));
            }
        }
        self.set_accessed(bus, sel);
        self.sregs[s] = seg;
        self.sregs[s].access |= 1;
        Ok(())
    }

    /// Load CS for a far transfer to a code segment with the given privilege.
    fn load_cs_desc(&mut self, bus: &mut Bus, sel: u16, d: &[u8; 8], new_cpl: u16) {
        self.set_accessed(bus, sel);
        let mut s = Self::desc_to_seg(sel, d);
        s.sel = (sel & !3) | new_cpl;
        s.access |= 1;
        self.sregs[CS] = s;
    }

    /// Far jump or call. `call` pushes the return address.
    fn far_transfer(&mut self, bus: &mut Bus, sel: u16, off: u16, call: bool) -> R<()> {
        if !self.pmode() {
            if call {
                let cs = self.sregs[CS].sel;
                let ip = self.ip;
                self.push(bus, cs)?;
                self.push(bus, ip)?;
            }
            self.sregs[CS].sel = sel;
            self.sregs[CS].base = (sel as u32) << 4;
            self.ip = off;
            return Ok(());
        }
        if sel & !3 == 0 {
            return Err(gp(0));
        }
        let cpl = self.cpl();
        let d = self.read_desc(bus, sel)?;
        let a = d[5];
        let dpl = ((a >> 5) & 3) as u16;
        let rpl = sel & 3;
        if a & 0x10 != 0 {
            // code segment
            if a & 0x08 == 0 {
                return Err(gp(sel & !3));
            }
            if a & 0x04 != 0 {
                if dpl > cpl {
                    return Err(gp(sel & !3));
                }
            } else if rpl > cpl || dpl != cpl {
                return Err(gp(sel & !3));
            }
            if a & 0x80 == 0 {
                return Err(np(sel & !3));
            }
            let lim = u16::from_le_bytes([d[0], d[1]]);
            if off > lim {
                return Err(gp(0));
            }
            if call {
                let cs = self.sregs[CS].sel;
                let ip = self.ip;
                self.push(bus, cs)?;
                self.push(bus, ip)?;
            }
            self.load_cs_desc(bus, sel, &d, cpl);
            self.ip = off;
            return Ok(());
        }
        match a & 0x1F {
            0x04 => {
                // call gate
                if dpl < cpl || dpl < rpl {
                    return Err(gp(sel & !3));
                }
                if a & 0x80 == 0 {
                    return Err(np(sel & !3));
                }
                let goff = u16::from_le_bytes([d[0], d[1]]);
                let gsel = u16::from_le_bytes([d[2], d[3]]);
                let wcount = (d[4] & 0x1F) as u16;
                if gsel & !3 == 0 {
                    return Err(gp(0));
                }
                let cd = self.read_desc(bus, gsel)?;
                let ca = cd[5];
                let cdpl = ((ca >> 5) & 3) as u16;
                if ca & 0x18 != 0x18 || cdpl > cpl {
                    return Err(gp(gsel & !3));
                }
                if ca & 0x80 == 0 {
                    return Err(np(gsel & !3));
                }
                if call && ca & 0x04 == 0 && cdpl < cpl {
                    // inter-privilege call: switch stacks
                    let (nsp, nss) = self.tss_stack(bus, cdpl)?;
                    let old_ss = self.sregs[SS].sel;
                    let old_sp = self.regs[SP];
                    let old_ss_seg = self.sregs[SS];
                    let ret_cs = self.sregs[CS].sel;
                    let ret_ip = self.ip;
                    let mut params = Vec::with_capacity(wcount as usize);
                    for i in 0..wcount {
                        params.push(self.rd16(bus, SS, old_sp.wrapping_add(i * 2))?);
                    }
                    self.load_cs_desc(bus, gsel, &cd, cdpl);
                    if let Err(e) = self.load_seg(bus, SS, nss) {
                        self.sregs[SS] = old_ss_seg;
                        return Err(ts_fault(e.error.unwrap_or(0)));
                    }
                    self.regs[SP] = nsp;
                    self.push(bus, old_ss)?;
                    self.push(bus, old_sp)?;
                    for p in params.iter().rev() {
                        self.push(bus, *p)?;
                    }
                    self.push(bus, ret_cs)?;
                    self.push(bus, ret_ip)?;
                    self.ip = goff;
                    return Ok(());
                }
                if call {
                    let cs = self.sregs[CS].sel;
                    let ip = self.ip;
                    self.push(bus, cs)?;
                    self.push(bus, ip)?;
                }
                self.load_cs_desc(bus, gsel, &cd, cpl);
                self.ip = goff;
                Ok(())
            }
            0x01 | 0x05 => {
                // TSS or task gate
                self.task_switch(bus, sel, &d, call)
            }
            _ => Err(gp(sel & !3)),
        }
    }

    fn tss_stack(&mut self, bus: &mut Bus, pl: u16) -> R<(u16, u16)> {
        let off = 2 + pl as u32 * 4;
        if off + 3 > self.tr.limit {
            return Err(ts_fault(self.tr.sel & !3));
        }
        let b = self.tr.base;
        let sp = bus.read8(b + off) as u16 | (bus.read8(b + off + 1) as u16) << 8;
        let ss = bus.read8(b + off + 2) as u16 | (bus.read8(b + off + 3) as u16) << 8;
        Ok((sp, ss))
    }

    /// 286 task switch (used by a few protected mode programs).
    fn task_switch(&mut self, bus: &mut Bus, sel: u16, d: &[u8; 8], nest: bool) -> R<()> {
        let (tsel, td) = if d[5] & 0x1F == 0x05 {
            let s = u16::from_le_bytes([d[2], d[3]]);
            (s, self.read_desc(bus, s)?)
        } else {
            (sel, *d)
        };
        if td[5] & 0x1F != 0x01 {
            return Err(gp(tsel & !3));
        }
        // save current state
        let b = self.tr.base;
        let w = |bus: &mut Bus, o: u32, v: u16| {
            bus.write8(b + o, v as u8);
            bus.write8(b + o + 1, (v >> 8) as u8);
        };
        w(bus, 14, self.ip);
        w(bus, 16, self.flags);
        for i in 0..8 {
            w(bus, 18 + i as u32 * 2, self.regs[i]);
        }
        w(bus, 34, self.sregs[ES].sel);
        w(bus, 36, self.sregs[CS].sel);
        w(bus, 38, self.sregs[SS].sel);
        w(bus, 40, self.sregs[DS].sel);
        let old_tr = self.tr.sel;
        // load new
        let nt = Self::desc_to_seg(tsel, &td);
        let nb = nt.base;
        let r = |bus: &mut Bus, o: u32| bus.read8(nb + o) as u16 | (bus.read8(nb + o + 1) as u16) << 8;
        let ip = r(bus, 14);
        let fl = r(bus, 16);
        let mut regs = [0u16; 8];
        for (i, rg) in regs.iter_mut().enumerate() {
            *rg = r(bus, 18 + i as u32 * 2);
        }
        let es = r(bus, 34);
        let cs = r(bus, 36);
        let ss = r(bus, 38);
        let ds = r(bus, 40);
        let ldt = r(bus, 42);
        if nest {
            bus.write8(nb, old_tr as u8);
            bus.write8(nb + 1, (old_tr >> 8) as u8);
        }
        self.tr = nt;
        self.ip = ip;
        self.flags = fl | 2;
        if nest {
            self.flags |= NT;
        }
        self.regs = regs;
        self.msw |= 8; // TS
        if ldt & !3 != 0 {
            let ld = self.read_desc(bus, ldt)?;
            self.ldtr = Self::desc_to_seg(ldt, &ld);
        } else {
            self.ldtr = Seg::default();
        }
        let cd = self.read_desc(bus, cs)?;
        self.load_cs_desc(bus, cs, &cd, cs & 3);
        self.load_seg(bus, SS, ss)?;
        self.load_seg(bus, ES, es)?;
        self.load_seg(bus, DS, ds)?;
        Ok(())
    }

    fn far_return(&mut self, bus: &mut Bus, imm: u16, iret: bool) -> R<()> {
        if !self.pmode() {
            let ip = self.pop(bus)?;
            let cs = self.pop(bus)?;
            let fl = if iret { Some(self.pop(bus)?) } else { None };
            self.ip = ip;
            self.sregs[CS].sel = cs;
            self.sregs[CS].base = (cs as u32) << 4;
            if let Some(f) = fl {
                self.write_flags(f, true, true);
            }
            self.regs[SP] = self.regs[SP].wrapping_add(imm);
            return Ok(());
        }
        if iret && self.flags & NT != 0 {
            let back = bus.read8(self.tr.base) as u16 | (bus.read8(self.tr.base + 1) as u16) << 8;
            let d = self.read_desc(bus, back)?;
            return self.task_switch(bus, back, &d, false);
        }
        let cpl = self.cpl();
        let sp = self.regs[SP];
        let ip = self.rd16(bus, SS, sp)?;
        let cs = self.rd16(bus, SS, sp.wrapping_add(2))?;
        let fl = if iret { self.rd16(bus, SS, sp.wrapping_add(4))? } else { 0 };
        let rpl = cs & 3;
        if cs & !3 == 0 {
            return Err(gp(0));
        }
        if rpl < cpl {
            return Err(gp(cs & !3));
        }
        let d = self.read_desc(bus, cs)?;
        let a = d[5];
        if a & 0x18 != 0x18 {
            return Err(gp(cs & !3));
        }
        let dpl = ((a >> 5) & 3) as u16;
        if a & 0x04 != 0 {
            if dpl > rpl {
                return Err(gp(cs & !3));
            }
        } else if dpl != rpl {
            return Err(gp(cs & !3));
        }
        if a & 0x80 == 0 {
            return Err(np(cs & !3));
        }
        let frame = if iret { 6 } else { 4 };
        if rpl == cpl {
            self.load_cs_desc(bus, cs, &d, cpl);
            self.ip = ip;
            self.regs[SP] = sp.wrapping_add(frame + imm);
        } else {
            let nsp = self.rd16(bus, SS, sp.wrapping_add(frame + imm))?;
            let nss = self.rd16(bus, SS, sp.wrapping_add(frame + imm + 2))?;
            self.load_cs_desc(bus, cs, &d, rpl);
            self.ip = ip;
            self.load_seg(bus, SS, nss)?;
            self.regs[SP] = nsp.wrapping_add(imm);
            // invalidate data segments that are not accessible at the new CPL
            for s in [ES, DS] {
                let sg = self.sregs[s];
                let sdpl = ((sg.access >> 5) & 3) as u16;
                let conforming_code = sg.access & 0x0C == 0x0C;
                if sg.valid && !conforming_code && sdpl < rpl {
                    self.sregs[s] = Seg { sel: 0, base: 0, limit: 0, access: 0, valid: false };
                }
            }
        }
        if iret {
            let allow_iopl = cpl == 0;
            let allow_if = cpl <= self.iopl();
            self.write_flags(fl, allow_iopl, allow_if);
        }
        Ok(())
    }

    // ---------------------------------------------------------------- interrupts
    /// Deliver an interrupt (software, hardware or exception).
    pub fn interrupt(&mut self, bus: &mut Bus, vector: u8, error: Option<u16>, soft: bool) -> R<()> {
        self.cycles += 23;
        self.halted = false;
        if !self.pmode() {
            let base = self.idtr_base;
            let addr = base.wrapping_add(vector as u32 * 4);
            let off = bus.read8(addr) as u16 | (bus.read8(addr + 1) as u16) << 8;
            let seg = bus.read8(addr + 2) as u16 | (bus.read8(addr + 3) as u16) << 8;
            let fl = self.flags & 0x0FFF;
            self.push(bus, fl)?;
            let cs = self.sregs[CS].sel;
            self.push(bus, cs)?;
            let ip = self.ip;
            self.push(bus, ip)?;
            self.flags &= !(IF | TF);
            self.sregs[CS].sel = seg;
            self.sregs[CS].base = (seg as u32) << 4;
            self.ip = off;
            return Ok(());
        }
        let idx = vector as u32 * 8;
        let ext = if soft { 0 } else { 1 };
        if idx + 7 > self.idtr_limit as u32 {
            return Err(gp(idx as u16 + 2 + ext));
        }
        let mut g = [0u8; 8];
        for (i, b) in g.iter_mut().enumerate() {
            *b = bus.read8(self.idtr_base + idx + i as u32);
        }
        let a = g[5];
        let dpl = ((a >> 5) & 3) as u16;
        let cpl = self.cpl();
        if soft && dpl < cpl {
            return Err(gp(idx as u16 + 2));
        }
        if a & 0x80 == 0 {
            return Err(np(idx as u16 + 2 + ext));
        }
        let ty = a & 0x1F;
        if ty == 0x05 {
            let tsel = u16::from_le_bytes([g[2], g[3]]);
            let td = self.read_desc(bus, tsel)?;
            self.task_switch(bus, tsel, &td, true)?;
            if let Some(e) = error {
                self.push(bus, e)?;
            }
            return Ok(());
        }
        if ty != 0x06 && ty != 0x07 {
            return Err(gp(idx as u16 + 2 + ext));
        }
        let off = u16::from_le_bytes([g[0], g[1]]);
        let sel = u16::from_le_bytes([g[2], g[3]]);
        if sel & !3 == 0 {
            return Err(gp(ext));
        }
        let cd = self.read_desc(bus, sel)?;
        let ca = cd[5];
        let cdpl = ((ca >> 5) & 3) as u16;
        if ca & 0x18 != 0x18 || cdpl > cpl {
            return Err(gp((sel & !3) + ext));
        }
        if ca & 0x80 == 0 {
            return Err(np((sel & !3) + ext));
        }
        let old_flags = self.flags;
        if ca & 0x04 == 0 && cdpl < cpl {
            let (nsp, nss) = self.tss_stack(bus, cdpl)?;
            let old_ss = self.sregs[SS].sel;
            let old_sp = self.regs[SP];
            let old_cs = self.sregs[CS].sel;
            let old_ip = self.ip;
            self.load_cs_desc(bus, sel, &cd, cdpl);
            self.load_seg(bus, SS, nss).map_err(|e| ts_fault(e.error.unwrap_or(0)))?;
            self.regs[SP] = nsp;
            self.push(bus, old_ss)?;
            self.push(bus, old_sp)?;
            self.push(bus, old_flags)?;
            self.push(bus, old_cs)?;
            self.push(bus, old_ip)?;
        } else {
            let old_cs = self.sregs[CS].sel;
            let old_ip = self.ip;
            self.push(bus, old_flags)?;
            self.push(bus, old_cs)?;
            self.push(bus, old_ip)?;
            self.load_cs_desc(bus, sel, &cd, cpl);
        }
        if let Some(e) = error {
            self.push(bus, e)?;
        }
        self.ip = off;
        self.flags &= !(TF | NT);
        if ty == 0x06 {
            self.flags &= !IF;
        }
        Ok(())
    }

    /// Raise an exception, handling double faults and shutdown.
    fn raise(&mut self, bus: &mut Bus, f: Fault) -> Step {
        self.ip = self.ip_start;
        self.in_fault += 1;
        if self.in_fault >= 3 {
            self.in_fault = 0;
            return Step::Shutdown;
        }
        let r = self.interrupt(bus, f.vector, f.error, false);
        match r {
            Ok(()) => {
                self.in_fault = 0;
                Step::Ok
            }
            Err(_) => {
                if self.in_fault >= 2 {
                    self.in_fault = 0;
                    return Step::Shutdown;
                }
                let r2 = self.interrupt(bus, 8, Some(0), false);
                self.in_fault = 0;
                if r2.is_err() { Step::Shutdown } else { Step::Ok }
            }
        }
    }

    /// Accept a hardware interrupt if interrupts are enabled.
    pub fn irq_allowed(&self) -> bool {
        self.flags & IF != 0 && !self.inhibit
    }

    pub fn hw_interrupt(&mut self, bus: &mut Bus, vector: u8) -> Step {
        self.ip_start = self.ip;
        match self.interrupt(bus, vector, None, false) {
            Ok(()) => Step::Ok,
            Err(f) => self.raise(bus, f),
        }
    }

    // ---------------------------------------------------------------- LOADALL
    fn loadall(&mut self, bus: &mut Bus) {
        let r16 = |bus: &mut Bus, a: u32| bus.read8(a) as u16 | (bus.read8(a + 1) as u16) << 8;
        let rdesc = |bus: &mut Bus, a: u32, sel: u16| -> Seg {
            let base = bus.read8(a) as u32 | (bus.read8(a + 1) as u32) << 8 | (bus.read8(a + 2) as u32) << 16;
            let access = bus.read8(a + 3);
            let limit = r16(bus, a + 4) as u32;
            Seg { sel, base, limit, access, valid: access & 0x80 != 0 || true }
        };
        let msw = r16(bus, 0x806);
        self.msw = (self.msw & 1) | msw | 0xFFF0;
        let tr = r16(bus, 0x816);
        self.flags = r16(bus, 0x818) | 2;
        self.ip = r16(bus, 0x81A);
        let ldt = r16(bus, 0x81C);
        let ds = r16(bus, 0x81E);
        let ss = r16(bus, 0x820);
        let cs = r16(bus, 0x822);
        let es = r16(bus, 0x824);
        self.regs[DI] = r16(bus, 0x826);
        self.regs[SI] = r16(bus, 0x828);
        self.regs[BP] = r16(bus, 0x82A);
        self.regs[SP] = r16(bus, 0x82C);
        self.regs[BX] = r16(bus, 0x82E);
        self.regs[DX] = r16(bus, 0x830);
        self.regs[CX] = r16(bus, 0x832);
        self.regs[AX] = r16(bus, 0x834);
        self.sregs[ES] = rdesc(bus, 0x836, es);
        self.sregs[CS] = rdesc(bus, 0x83C, cs);
        self.sregs[SS] = rdesc(bus, 0x842, ss);
        self.sregs[DS] = rdesc(bus, 0x848, ds);
        let g = rdesc(bus, 0x84E, 0);
        self.gdtr_base = g.base;
        self.gdtr_limit = g.limit as u16;
        self.ldtr = rdesc(bus, 0x854, ldt);
        let i = rdesc(bus, 0x85A, 0);
        self.idtr_base = i.base;
        self.idtr_limit = i.limit as u16;
        self.tr = rdesc(bus, 0x860, tr);
        self.cycles += 195;
    }

    // ---------------------------------------------------------------- main step
    /// Execute one instruction.
    pub fn step(&mut self, bus: &mut Bus) -> Step {
        if self.halted {
            self.cycles += 2;
            return Step::Halted;
        }
        self.inhibit = false;
        self.ip_start = self.ip;
        self.seg_ovr = None;
        self.rep = 0;
        let tf = self.flags & TF != 0;
        self.trap_pending = None;
        let r = self.exec(bus);
        match r {
            Ok(()) => {
                if let Some(n) = self.trap_pending {
                    return Step::Trap(n);
                }
                if tf && self.flags & TF != 0 {
                    // single step trap after the instruction
                    if let Err(f) = self.interrupt(bus, 1, None, false) {
                        return self.raise(bus, f);
                    }
                }
                if self.halted { Step::Halted } else { Step::Ok }
            }
            Err(f) => self.raise(bus, f),
        }
    }

    fn string_seg(&self) -> usize {
        self.seg_ovr.unwrap_or(DS)
    }

    fn io_allowed(&self) -> R<()> {
        if self.pmode() && self.cpl() > self.iopl() {
            return Err(gp(0));
        }
        Ok(())
    }

    fn cond(&self, c: u8) -> bool {
        let f = self.flags;
        let r = match c >> 1 {
            0 => f & OF != 0,
            1 => f & CF != 0,
            2 => f & ZF != 0,
            3 => f & (CF | ZF) != 0,
            4 => f & SF != 0,
            5 => f & PF != 0,
            6 => ((f & SF != 0) as u8 ^ (f & OF != 0) as u8) != 0,
            _ => (f & ZF != 0) || (((f & SF != 0) as u8 ^ (f & OF != 0) as u8) != 0),
        };
        if c & 1 != 0 { !r } else { r }
    }

    fn exec(&mut self, bus: &mut Bus) -> R<()> {
        let mut op;
        let mut prefixes = 0;
        loop {
            op = self.fetch8(bus)?;
            match op {
                0x26 => self.seg_ovr = Some(ES),
                0x2E => self.seg_ovr = Some(CS),
                0x36 => self.seg_ovr = Some(SS),
                0x3E => self.seg_ovr = Some(DS),
                0xF0 | 0xF1 => {}
                0xF2 => self.rep = 2,
                0xF3 => self.rep = 3,
                _ => break,
            }
            prefixes += 1;
            if prefixes > 10 {
                return Err(gp(0));
            }
        }
        self.cycles += 2;
        match op {
            // ALU ops 00-3F
            0x00..=0x3F if op & 7 < 6 => {
                let aop = op >> 3;
                match op & 7 {
                    0 => {
                        let m = self.decode_modrm(bus)?;
                        let a = self.rm8(bus, &m)? as u32;
                        let b = self.get_r8(m.reg) as u32;
                        let r = self.alu(aop, a, b, false);
                        if aop != 7 {
                            self.set_rm8(bus, &m, r as u8)?;
                        }
                    }
                    1 => {
                        let m = self.decode_modrm(bus)?;
                        let a = self.rm16(bus, &m)? as u32;
                        let b = self.regs[m.reg as usize] as u32;
                        let r = self.alu(aop, a, b, true);
                        if aop != 7 {
                            self.set_rm16(bus, &m, r as u16)?;
                        }
                    }
                    2 => {
                        let m = self.decode_modrm(bus)?;
                        let b = self.rm8(bus, &m)? as u32;
                        let a = self.get_r8(m.reg) as u32;
                        let r = self.alu(aop, a, b, false);
                        if aop != 7 {
                            self.set_r8(m.reg, r as u8);
                        }
                    }
                    3 => {
                        let m = self.decode_modrm(bus)?;
                        let b = self.rm16(bus, &m)? as u32;
                        let a = self.regs[m.reg as usize] as u32;
                        let r = self.alu(aop, a, b, true);
                        if aop != 7 {
                            self.regs[m.reg as usize] = r as u16;
                        }
                    }
                    4 => {
                        let b = self.fetch8(bus)? as u32;
                        let a = self.al() as u32;
                        let r = self.alu(aop, a, b, false);
                        if aop != 7 {
                            self.set_al(r as u8);
                        }
                    }
                    _ => {
                        let b = self.fetch16(bus)? as u32;
                        let a = self.regs[AX] as u32;
                        let r = self.alu(aop, a, b, true);
                        if aop != 7 {
                            self.regs[AX] = r as u16;
                        }
                    }
                }
            }
            0x06 | 0x0E | 0x16 | 0x1E => {
                let v = self.sregs[(op >> 3) as usize].sel;
                self.push(bus, v)?;
            }
            0x07 | 0x17 | 0x1F => {
                let s = (op >> 3) as usize;
                let sp = self.regs[SP];
                let v = self.rd16(bus, SS, sp)?;
                self.load_seg(bus, s, v)?;
                self.regs[SP] = sp.wrapping_add(2);
                if s == SS {
                    self.inhibit = true;
                }
            }
            0x0F => return self.exec_0f(bus),
            0x27 | 0x2F => {
                // DAA / DAS
                let old_al = self.al();
                let old_cf = self.flag(CF);
                let mut al = old_al;
                let sub = op == 0x2F;
                let mut cf = false;
                if (al & 0x0F) > 9 || self.flag(AF) {
                    if sub {
                        cf = old_cf || al < 6;
                        al = al.wrapping_sub(6);
                    } else {
                        cf = old_cf || al > 0xF9;
                        al = al.wrapping_add(6);
                    }
                    self.set_flag(AF, true);
                } else {
                    self.set_flag(AF, false);
                }
                if old_al > 0x99 || old_cf {
                    al = if sub { al.wrapping_sub(0x60) } else { al.wrapping_add(0x60) };
                    cf = true;
                }
                self.set_flag(CF, cf);
                self.set_al(al);
                self.set_szp(al as u32, false);
            }
            0x37 | 0x3F => {
                // AAA / AAS
                if (self.al() & 0x0F) > 9 || self.flag(AF) {
                    if op == 0x37 {
                        self.regs[AX] = self.regs[AX].wrapping_add(0x106);
                    } else {
                        self.regs[AX] = self.regs[AX].wrapping_sub(6);
                        let ah = self.ah().wrapping_sub(1);
                        self.set_ah(ah);
                    }
                    self.set_flag(AF, true);
                    self.set_flag(CF, true);
                } else {
                    self.set_flag(AF, false);
                    self.set_flag(CF, false);
                }
                let al = self.al() & 0x0F;
                self.set_al(al);
            }
            0x40..=0x47 => {
                let r = (op & 7) as usize;
                self.regs[r] = self.inc_dec(self.regs[r] as u32, false, true) as u16;
            }
            0x48..=0x4F => {
                let r = (op & 7) as usize;
                self.regs[r] = self.inc_dec(self.regs[r] as u32, true, true) as u16;
            }
            0x50..=0x57 => {
                // 286: PUSH SP pushes the value before the decrement
                let v = self.regs[(op & 7) as usize];
                self.push(bus, v)?;
            }
            0x58..=0x5F => {
                let v = self.pop(bus)?;
                self.regs[(op & 7) as usize] = v;
            }
            0x60 => {
                let sp = self.regs[SP];
                for i in 0..8 {
                    let v = if i == SP { sp } else { self.regs[i] };
                    self.push(bus, v)?;
                }
                self.cycles += 15;
            }
            0x61 => {
                for i in (0..8).rev() {
                    let v = self.pop(bus)?;
                    if i != SP {
                        self.regs[i] = v;
                    }
                }
                self.cycles += 17;
            }
            0x62 => {
                let m = self.decode_modrm(bus)?;
                if m.md == 3 {
                    return Err(ud());
                }
                let lo = self.rd16(bus, m.seg, m.off)? as i16;
                let hi = self.rd16(bus, m.seg, m.off.wrapping_add(2))? as i16;
                let v = self.regs[m.reg as usize] as i16;
                if v < lo || v > hi {
                    return Err(Fault { vector: 5, error: None });
                }
            }
            0x63 => {
                if !self.pmode() {
                    return Err(ud());
                }
                let m = self.decode_modrm(bus)?;
                let d = self.rm16(bus, &m)?;
                let s = self.regs[m.reg as usize];
                if (d & 3) < (s & 3) {
                    self.set_flag(ZF, true);
                    self.set_rm16(bus, &m, (d & !3) | (s & 3))?;
                } else {
                    self.set_flag(ZF, false);
                }
            }
            0x68 => {
                let v = self.fetch16(bus)?;
                self.push(bus, v)?;
            }
            0x6A => {
                let v = self.fetch8(bus)? as i8 as i16 as u16;
                self.push(bus, v)?;
            }
            0x69 | 0x6B => {
                let m = self.decode_modrm(bus)?;
                let a = self.rm16(bus, &m)? as i16 as i32;
                let b = if op == 0x69 { self.fetch16(bus)? as i16 as i32 } else { self.fetch8(bus)? as i8 as i32 };
                let r = a * b;
                self.regs[m.reg as usize] = r as u16;
                self.set_szp(r as u32 & 0xFFFF, true);
                let of = r != (r as i16) as i32;
                self.set_flag(CF, of);
                self.set_flag(OF, of);
                self.cycles += 20;
            }
            0x6C..=0x6F => self.string_io(bus, op)?,
            0x70..=0x7F => {
                let d = self.fetch8(bus)? as i8 as i16 as u16;
                if self.cond(op & 0xF) {
                    self.ip = self.ip.wrapping_add(d);
                    self.cycles += 5;
                }
            }
            0x80..=0x83 => {
                let m = self.decode_modrm(bus)?;
                let w = op & 1 != 0;
                if w {
                    let a = self.rm16(bus, &m)? as u32;
                    let b = if op == 0x83 { self.fetch8(bus)? as i8 as i16 as u16 as u32 } else { self.fetch16(bus)? as u32 };
                    let r = self.alu(m.reg, a, b, true);
                    if m.reg != 7 {
                        self.set_rm16(bus, &m, r as u16)?;
                    }
                } else {
                    let a = self.rm8(bus, &m)? as u32;
                    let b = self.fetch8(bus)? as u32;
                    let r = self.alu(m.reg, a, b, false);
                    if m.reg != 7 {
                        self.set_rm8(bus, &m, r as u8)?;
                    }
                }
            }
            0x84 => {
                let m = self.decode_modrm(bus)?;
                let a = self.rm8(bus, &m)? as u32;
                let b = self.get_r8(m.reg) as u32;
                self.alu(4, a, b, false);
            }
            0x85 => {
                let m = self.decode_modrm(bus)?;
                let a = self.rm16(bus, &m)? as u32;
                let b = self.regs[m.reg as usize] as u32;
                self.alu(4, a, b, true);
            }
            0x86 => {
                let m = self.decode_modrm(bus)?;
                let a = self.rm8(bus, &m)?;
                let b = self.get_r8(m.reg);
                self.set_rm8(bus, &m, b)?;
                self.set_r8(m.reg, a);
            }
            0x87 => {
                let m = self.decode_modrm(bus)?;
                let a = self.rm16(bus, &m)?;
                let b = self.regs[m.reg as usize];
                self.set_rm16(bus, &m, b)?;
                self.regs[m.reg as usize] = a;
            }
            0x88 => {
                let m = self.decode_modrm(bus)?;
                let v = self.get_r8(m.reg);
                self.set_rm8(bus, &m, v)?;
            }
            0x89 => {
                let m = self.decode_modrm(bus)?;
                let v = self.regs[m.reg as usize];
                self.set_rm16(bus, &m, v)?;
            }
            0x8A => {
                let m = self.decode_modrm(bus)?;
                let v = self.rm8(bus, &m)?;
                self.set_r8(m.reg, v);
            }
            0x8B => {
                let m = self.decode_modrm(bus)?;
                let v = self.rm16(bus, &m)?;
                self.regs[m.reg as usize] = v;
            }
            0x8C => {
                let m = self.decode_modrm(bus)?;
                if m.reg > 3 {
                    return Err(ud());
                }
                let v = self.sregs[m.reg as usize].sel;
                self.set_rm16(bus, &m, v)?;
            }
            0x8D => {
                let m = self.decode_modrm(bus)?;
                if m.md == 3 {
                    return Err(ud());
                }
                self.regs[m.reg as usize] = m.off;
            }
            0x8E => {
                let m = self.decode_modrm(bus)?;
                let s = (m.reg & 3) as usize;
                if s == CS || m.reg > 3 {
                    return Err(ud());
                }
                let v = self.rm16(bus, &m)?;
                self.load_seg(bus, s, v)?;
                if s == SS {
                    self.inhibit = true;
                }
                self.cycles += 2;
            }
            0x8F => {
                let m = self.decode_modrm(bus)?;
                if m.reg != 0 {
                    return Err(ud());
                }
                let sp = self.regs[SP];
                let v = self.rd16(bus, SS, sp)?;
                self.regs[SP] = sp.wrapping_add(2);
                self.set_rm16(bus, &m, v)?;
            }
            0x90 => {}
            0x91..=0x97 => {
                let r = (op & 7) as usize;
                self.regs.swap(AX, r);
            }
            0x98 => {
                self.regs[AX] = self.al() as i8 as i16 as u16;
            }
            0x99 => {
                self.regs[DX] = if self.regs[AX] & 0x8000 != 0 { 0xFFFF } else { 0 };
            }
            0x9A => {
                let off = self.fetch16(bus)?;
                let sel = self.fetch16(bus)?;
                self.far_transfer(bus, sel, off, true)?;
                self.cycles += 13;
            }
            0x9B => {} // WAIT: no coprocessor installed
            0x9C => {
                let mut f = self.flags;
                if !self.pmode() {
                    f &= 0x0FFF;
                }
                self.push(bus, f)?;
            }
            0x9D => {
                let v = self.pop(bus)?;
                let cpl = self.cpl();
                let allow_iopl = !self.pmode() || cpl == 0;
                let allow_if = !self.pmode() || cpl <= self.iopl();
                self.write_flags(v, allow_iopl, allow_if);
            }
            0x9E => {
                let ah = self.ah() as u16;
                self.flags = (self.flags & 0xFF2A) | (ah & 0xD5) | 2;
            }
            0x9F => {
                let f = (self.flags & 0xD7) as u8 | 2;
                self.set_ah(f);
            }
            0xA0 => {
                let off = self.fetch16(bus)?;
                let s = self.string_seg();
                let v = self.rd8(bus, s, off)?;
                self.set_al(v);
                self.cycles += 3;
            }
            0xA1 => {
                let off = self.fetch16(bus)?;
                let s = self.string_seg();
                let v = self.rd16(bus, s, off)?;
                self.regs[AX] = v;
                self.cycles += 3;
            }
            0xA2 => {
                let off = self.fetch16(bus)?;
                let s = self.string_seg();
                let v = self.al();
                self.wr8(bus, s, off, v)?;
                self.cycles += 1;
            }
            0xA3 => {
                let off = self.fetch16(bus)?;
                let s = self.string_seg();
                let v = self.regs[AX];
                self.wr16(bus, s, off, v)?;
                self.cycles += 1;
            }
            0xA4..=0xA7 | 0xAA..=0xAF => self.string_op(bus, op)?,
            0xA8 => {
                let b = self.fetch8(bus)? as u32;
                let a = self.al() as u32;
                self.alu(4, a, b, false);
            }
            0xA9 => {
                let b = self.fetch16(bus)? as u32;
                let a = self.regs[AX] as u32;
                self.alu(4, a, b, true);
            }
            0xB0..=0xB7 => {
                let v = self.fetch8(bus)?;
                self.set_r8(op & 7, v);
            }
            0xB8..=0xBF => {
                let v = self.fetch16(bus)?;
                self.regs[(op & 7) as usize] = v;
            }
            0xC0 | 0xC1 | 0xD0..=0xD3 => {
                let m = self.decode_modrm(bus)?;
                let w = op & 1 != 0;
                let a = if w { self.rm16(bus, &m)? as u32 } else { self.rm8(bus, &m)? as u32 };
                let count = match op {
                    0xC0 | 0xC1 => self.fetch8(bus)?,
                    0xD0 | 0xD1 => 1,
                    _ => self.cl(),
                };
                let r = self.shift(m.reg, a, count, w);
                if w {
                    self.set_rm16(bus, &m, r as u16)?;
                } else {
                    self.set_rm8(bus, &m, r as u8)?;
                }
            }
            0xC2 | 0xC3 => {
                let imm = if op == 0xC2 { self.fetch16(bus)? } else { 0 };
                let ip = self.pop(bus)?;
                self.ip = ip;
                self.regs[SP] = self.regs[SP].wrapping_add(imm);
                self.cycles += 9;
            }
            0xC4 | 0xC5 => {
                let m = self.decode_modrm(bus)?;
                if m.md == 3 {
                    return Err(ud());
                }
                let off = self.rd16(bus, m.seg, m.off)?;
                let sel = self.rd16(bus, m.seg, m.off.wrapping_add(2))?;
                let s = if op == 0xC4 { ES } else { DS };
                self.load_seg(bus, s, sel)?;
                self.regs[m.reg as usize] = off;
                self.cycles += 5;
            }
            0xC6 => {
                let m = self.decode_modrm(bus)?;
                if m.reg != 0 {
                    return Err(ud());
                }
                let v = self.fetch8(bus)?;
                self.set_rm8(bus, &m, v)?;
            }
            0xC7 => {
                let m = self.decode_modrm(bus)?;
                if m.reg != 0 {
                    return Err(ud());
                }
                let v = self.fetch16(bus)?;
                self.set_rm16(bus, &m, v)?;
            }
            0xC8 => {
                let size = self.fetch16(bus)?;
                let level = self.fetch8(bus)? & 0x1F;
                let sp0 = self.regs[SP];
                let r = self.enter(bus, size, level);
                if r.is_err() {
                    self.regs[SP] = sp0;
                }
                r?;
            }
            0xC9 => {
                let bp = self.regs[BP];
                let v = self.rd16(bus, SS, bp)?;
                self.regs[SP] = bp.wrapping_add(2);
                self.regs[BP] = v;
            }
            0xCA | 0xCB => {
                let imm = if op == 0xCA { self.fetch16(bus)? } else { 0 };
                self.far_return(bus, imm, false)?;
                self.cycles += 13;
            }
            0xCC => {
                self.interrupt(bus, 3, None, true)?;
            }
            0xCD => {
                let n = self.fetch8(bus)?;
                self.interrupt(bus, n, None, true)?;
            }
            0xCE => {
                if self.flag(OF) {
                    self.interrupt(bus, 4, None, true)?;
                }
            }
            0xCF => {
                self.far_return(bus, 0, true)?;
                self.cycles += 15;
            }
            0xD4 => {
                let b = self.fetch8(bus)?;
                if b == 0 {
                    return Err(de());
                }
                let al = self.al();
                self.set_ah(al / b);
                self.set_al(al % b);
                self.set_szp(self.al() as u32, false);
                self.cycles += 14;
            }
            0xD5 => {
                let b = self.fetch8(bus)?;
                let al = self.al().wrapping_add(self.ah().wrapping_mul(b));
                self.regs[AX] = al as u16;
                self.set_szp(al as u32, false);
                self.cycles += 12;
            }
            0xD6 => {
                let v = if self.flag(CF) { 0xFF } else { 0 };
                self.set_al(v);
            }
            0xD7 => {
                let s = self.string_seg();
                let off = self.regs[BX].wrapping_add(self.al() as u16);
                let v = self.rd8(bus, s, off)?;
                self.set_al(v);
                self.cycles += 3;
            }
            0xD8..=0xDF => {
                // coprocessor escape: no 80287 installed
                if self.msw & 0x0C != 0 {
                    return Err(Fault { vector: 7, error: None });
                }
                let m = self.decode_modrm(bus)?;
                if m.md != 3 {
                    self.rd16(bus, m.seg, m.off)?;
                }
            }
            0xE0..=0xE3 => {
                let d = self.fetch8(bus)? as i8 as i16 as u16;
                let jump = match op {
                    0xE3 => self.regs[CX] == 0,
                    _ => {
                        self.regs[CX] = self.regs[CX].wrapping_sub(1);
                        let nz = self.regs[CX] != 0;
                        match op {
                            0xE0 => nz && !self.flag(ZF),
                            0xE1 => nz && self.flag(ZF),
                            _ => nz,
                        }
                    }
                };
                if jump {
                    self.ip = self.ip.wrapping_add(d);
                    self.cycles += 6;
                }
            }
            0xE4 => {
                let p = self.fetch8(bus)? as u16;
                self.io_allowed()?;
                let v = bus.io_read8(p);
                self.set_al(v);
                self.cycles += 3;
            }
            0xE5 => {
                let p = self.fetch8(bus)? as u16;
                self.io_allowed()?;
                self.regs[AX] = bus.io_read16(p);
                self.cycles += 3;
            }
            0xE6 => {
                let p = self.fetch8(bus)? as u16;
                self.io_allowed()?;
                bus.io_write8(p, self.al());
                self.cycles += 1;
            }
            0xE7 => {
                let p = self.fetch8(bus)? as u16;
                self.io_allowed()?;
                bus.io_write16(p, self.regs[AX]);
                self.cycles += 1;
            }
            0xE8 => {
                let d = self.fetch16(bus)?;
                let ip = self.ip;
                self.push(bus, ip)?;
                self.ip = ip.wrapping_add(d);
                self.cycles += 5;
            }
            0xE9 => {
                let d = self.fetch16(bus)?;
                self.ip = self.ip.wrapping_add(d);
                self.cycles += 5;
            }
            0xEA => {
                let off = self.fetch16(bus)?;
                let sel = self.fetch16(bus)?;
                self.far_transfer(bus, sel, off, false)?;
                self.cycles += 9;
            }
            0xEB => {
                let d = self.fetch8(bus)? as i8 as i16 as u16;
                self.ip = self.ip.wrapping_add(d);
                self.cycles += 5;
            }
            0xEC => {
                self.io_allowed()?;
                let v = bus.io_read8(self.regs[DX]);
                self.set_al(v);
                self.cycles += 3;
            }
            0xED => {
                self.io_allowed()?;
                self.regs[AX] = bus.io_read16(self.regs[DX]);
                self.cycles += 3;
            }
            0xEE => {
                self.io_allowed()?;
                bus.io_write8(self.regs[DX], self.al());
                self.cycles += 1;
            }
            0xEF => {
                self.io_allowed()?;
                bus.io_write16(self.regs[DX], self.regs[AX]);
                self.cycles += 1;
            }
            0xF4 => {
                if self.pmode() && self.cpl() != 0 {
                    return Err(gp(0));
                }
                self.halted = true;
            }
            0xF5 => {
                self.flags ^= CF;
            }
            0xF6 | 0xF7 => self.grp3(bus, op == 0xF7)?,
            0xF8 => self.set_flag(CF, false),
            0xF9 => self.set_flag(CF, true),
            0xFA => {
                self.io_allowed()?;
                self.set_flag(IF, false);
            }
            0xFB => {
                self.io_allowed()?;
                if !self.flag(IF) {
                    self.inhibit = true;
                }
                self.set_flag(IF, true);
            }
            0xFC => self.set_flag(DF, false),
            0xFD => self.set_flag(DF, true),
            0xFE => {
                let m = self.decode_modrm(bus)?;
                if m.reg > 1 {
                    return Err(ud());
                }
                let a = self.rm8(bus, &m)? as u32;
                let r = self.inc_dec(a, m.reg == 1, false);
                self.set_rm8(bus, &m, r as u8)?;
            }
            0xFF => self.grp5(bus)?,
            _ => return Err(ud()),
        }
        Ok(())
    }

    fn enter(&mut self, bus: &mut Bus, size: u16, level: u8) -> R<()> {
        let bp = self.regs[BP];
        self.push(bus, bp)?;
        let frame = self.regs[SP];
        if level > 0 {
            let mut tbp = bp;
            for _ in 1..level {
                tbp = tbp.wrapping_sub(2);
                let v = self.rd16(bus, SS, tbp)?;
                self.push(bus, v)?;
            }
            self.push(bus, frame)?;
        }
        self.regs[BP] = frame;
        self.regs[SP] = self.regs[SP].wrapping_sub(size);
        self.cycles += 11 + 4 * level as u64;
        Ok(())
    }

    fn grp3(&mut self, bus: &mut Bus, w: bool) -> R<()> {
        let m = self.decode_modrm(bus)?;
        match m.reg {
            0 | 1 => {
                if w {
                    let a = self.rm16(bus, &m)? as u32;
                    let b = self.fetch16(bus)? as u32;
                    self.alu(4, a, b, true);
                } else {
                    let a = self.rm8(bus, &m)? as u32;
                    let b = self.fetch8(bus)? as u32;
                    self.alu(4, a, b, false);
                }
            }
            2 => {
                if w {
                    let a = self.rm16(bus, &m)?;
                    self.set_rm16(bus, &m, !a)?;
                } else {
                    let a = self.rm8(bus, &m)?;
                    self.set_rm8(bus, &m, !a)?;
                }
            }
            3 => {
                if w {
                    let a = self.rm16(bus, &m)? as u32;
                    let r = self.alu(5, 0, a, true);
                    self.set_flag(CF, a != 0);
                    self.set_rm16(bus, &m, r as u16)?;
                } else {
                    let a = self.rm8(bus, &m)? as u32;
                    let r = self.alu(5, 0, a, false);
                    self.set_flag(CF, a != 0);
                    self.set_rm8(bus, &m, r as u8)?;
                }
            }
            4 => {
                if w {
                    let a = self.rm16(bus, &m)? as u32;
                    let r = a * self.regs[AX] as u32;
                    self.regs[AX] = r as u16;
                    self.regs[DX] = (r >> 16) as u16;
                    let c = r >> 16 != 0;
                    self.set_flag(CF, c);
                    self.set_flag(OF, c);
                    self.cycles += 19;
                } else {
                    let a = self.rm8(bus, &m)? as u16;
                    let r = a * self.al() as u16;
                    self.regs[AX] = r;
                    let c = r >> 8 != 0;
                    self.set_flag(CF, c);
                    self.set_flag(OF, c);
                    self.cycles += 11;
                }
            }
            5 => {
                if w {
                    let a = self.rm16(bus, &m)? as i16 as i32;
                    let r = a * (self.regs[AX] as i16 as i32);
                    self.regs[AX] = r as u16;
                    self.regs[DX] = (r >> 16) as u16;
                    let c = r != (r as i16) as i32;
                    self.set_flag(CF, c);
                    self.set_flag(OF, c);
                    self.cycles += 19;
                } else {
                    let a = self.rm8(bus, &m)? as i8 as i16;
                    let r = a * (self.al() as i8 as i16);
                    self.regs[AX] = r as u16;
                    let c = r != (r as i8) as i16;
                    self.set_flag(CF, c);
                    self.set_flag(OF, c);
                    self.cycles += 11;
                }
            }
            6 => {
                if w {
                    let d = self.rm16(bus, &m)? as u32;
                    if d == 0 {
                        return Err(de());
                    }
                    let n = ((self.regs[DX] as u32) << 16) | self.regs[AX] as u32;
                    let q = n / d;
                    if q > 0xFFFF {
                        return Err(de());
                    }
                    self.regs[AX] = q as u16;
                    self.regs[DX] = (n % d) as u16;
                    self.cycles += 20;
                } else {
                    let d = self.rm8(bus, &m)? as u16;
                    if d == 0 {
                        return Err(de());
                    }
                    let n = self.regs[AX];
                    let q = n / d;
                    if q > 0xFF {
                        return Err(de());
                    }
                    self.set_al(q as u8);
                    self.set_ah((n % d) as u8);
                    self.cycles += 12;
                }
            }
            _ => {
                if w {
                    let d = self.rm16(bus, &m)? as i16 as i32;
                    if d == 0 {
                        return Err(de());
                    }
                    let n = (((self.regs[DX] as u32) << 16) | self.regs[AX] as u32) as i32 as i64;
                    let (q, r) = idiv286(n, d as i64, 16).ok_or_else(de)?;
                    self.regs[AX] = q as u16;
                    self.regs[DX] = r as u16;
                    self.cycles += 23;
                } else {
                    let d = self.rm8(bus, &m)? as i8 as i16;
                    if d == 0 {
                        return Err(de());
                    }
                    let n = self.regs[AX] as i16 as i64;
                    let (q, r) = idiv286(n, d as i64, 8).ok_or_else(de)?;
                    self.set_al(q as u8);
                    self.set_ah(r as u8);
                    self.cycles += 15;
                }
            }
        }
        Ok(())
    }

    fn grp5(&mut self, bus: &mut Bus) -> R<()> {
        let m = self.decode_modrm(bus)?;
        match m.reg {
            0 | 1 => {
                let a = self.rm16(bus, &m)? as u32;
                let r = self.inc_dec(a, m.reg == 1, true);
                self.set_rm16(bus, &m, r as u16)?;
            }
            2 => {
                let t = self.rm16(bus, &m)?;
                let ip = self.ip;
                self.push(bus, ip)?;
                self.ip = t;
                self.cycles += 7;
            }
            3 | 5 => {
                if m.md == 3 {
                    return Err(ud());
                }
                let off = self.rd16(bus, m.seg, m.off)?;
                let sel = self.rd16(bus, m.seg, m.off.wrapping_add(2))?;
                self.far_transfer(bus, sel, off, m.reg == 3)?;
                self.cycles += 13;
            }
            4 => {
                let t = self.rm16(bus, &m)?;
                self.ip = t;
                self.cycles += 5;
            }
            6 => {
                let v = self.rm16(bus, &m)?;
                self.push(bus, v)?;
            }
            _ => return Err(ud()),
        }
        Ok(())
    }

    fn rdw(&mut self, bus: &mut Bus, s: usize, off: u16, w: bool) -> R<u32> {
        if w { Ok(self.rd16(bus, s, off)? as u32) } else { Ok(self.rd8(bus, s, off)? as u32) }
    }
    fn wrw(&mut self, bus: &mut Bus, s: usize, off: u16, v: u32, w: bool) -> R<()> {
        if w { self.wr16(bus, s, off, v as u16) } else { self.wr8(bus, s, off, v as u8) }
    }

    fn string_op(&mut self, bus: &mut Bus, op: u8) -> R<()> {
        let w = op & 1 != 0;
        let delta: u16 = if w { 2 } else { 1 };
        let src = self.string_seg();
        let rep = self.rep;
        let real = !self.pmode();
        let mut iterations = 0u32;
        loop {
            if rep != 0 && self.regs[CX] == 0 {
                break;
            }
            let df = self.flag(DF);
            let adv = |v: u16| if df { v.wrapping_sub(delta) } else { v.wrapping_add(delta) };
            let (si, di) = (self.regs[SI], self.regs[DI]);
            // on a real mode fault the 286 has already stepped the pointers
            macro_rules! tryp {
                ($e:expr, $si:expr, $di:expr) => {
                    match $e {
                        Ok(v) => v,
                        Err(f) => {
                            if real {
                                if $si {
                                    self.regs[SI] = adv(si);
                                }
                                if $di {
                                    self.regs[DI] = adv(di);
                                }
                            }
                            return Err(f);
                        }
                    }
                };
            }
            match op {
                0xA4 | 0xA5 => {
                    let v = tryp!(self.rdw(bus, src, si, w), true, false);
                    tryp!(self.wrw(bus, ES, di, v, w), true, true);
                    self.regs[SI] = adv(si);
                    self.regs[DI] = adv(di);
                    self.cycles += 4;
                }
                0xA6 | 0xA7 => {
                    let b = tryp!(self.rdw(bus, ES, di, w), false, true);
                    let a = tryp!(self.rdw(bus, src, si, w), true, true);
                    self.alu(7, a, b, w);
                    self.regs[SI] = adv(si);
                    self.regs[DI] = adv(di);
                    self.cycles += 9;
                }
                0xAA | 0xAB => {
                    let v = self.regs[AX] as u32;
                    tryp!(self.wrw(bus, ES, di, v, w), false, true);
                    self.regs[DI] = adv(di);
                    self.cycles += 3;
                }
                0xAC | 0xAD => {
                    let v = tryp!(self.rdw(bus, src, si, w), true, false);
                    if w {
                        self.regs[AX] = v as u16;
                    } else {
                        self.set_al(v as u8);
                    }
                    self.regs[SI] = adv(si);
                    self.cycles += 5;
                }
                _ => {
                    let b = tryp!(self.rdw(bus, ES, di, w), false, true);
                    let a = if w { self.regs[AX] as u32 } else { self.al() as u32 };
                    self.alu(7, a, b, w);
                    self.regs[DI] = adv(di);
                    self.cycles += 7;
                }
            }
            if rep == 0 {
                break;
            }
            self.regs[CX] = self.regs[CX].wrapping_sub(1);
            if matches!(op, 0xA6 | 0xA7 | 0xAE | 0xAF) {
                let zf = self.flag(ZF);
                if (rep == 3 && !zf) || (rep == 2 && zf) {
                    break;
                }
            }
            iterations += 1;
            if iterations >= 512 && self.regs[CX] != 0 {
                // let interrupts in: restart the instruction later
                self.ip = self.ip_start;
                break;
            }
        }
        Ok(())
    }

    fn string_io(&mut self, bus: &mut Bus, op: u8) -> R<()> {
        self.io_allowed()?;
        let w = op & 1 != 0;
        let delta: u16 = if w { 2 } else { 1 };
        let rep = self.rep != 0;
        let src = self.string_seg();
        let mut iterations = 0;
        loop {
            if rep && self.regs[CX] == 0 {
                break;
            }
            let port = self.regs[DX];
            if op < 0x6E {
                if w {
                    let v = bus.io_read16(port);
                    let di = self.regs[DI];
                    if let Err(f) = self.wr16(bus, ES, di, v) {
                        if !self.pmode() {
                            self.regs[DI] = if self.flag(DF) { di.wrapping_sub(2) } else { di.wrapping_add(2) };
                        }
                        return Err(f);
                    }
                } else {
                    let v = bus.io_read8(port);
                    self.wr8(bus, ES, self.regs[DI], v)?;
                }
                self.regs[DI] = if self.flag(DF) { self.regs[DI].wrapping_sub(delta) } else { self.regs[DI].wrapping_add(delta) };
            } else {
                if w {
                    let si = self.regs[SI];
                    let v = match self.rd16(bus, src, si) {
                        Ok(v) => v,
                        Err(f) => {
                            if !self.pmode() {
                                self.regs[SI] = if self.flag(DF) { si.wrapping_sub(2) } else { si.wrapping_add(2) };
                            }
                            return Err(f);
                        }
                    };
                    bus.io_write16(port, v);
                } else {
                    let v = self.rd8(bus, src, self.regs[SI])?;
                    bus.io_write8(port, v);
                }
                self.regs[SI] = if self.flag(DF) { self.regs[SI].wrapping_sub(delta) } else { self.regs[SI].wrapping_add(delta) };
            }
            self.cycles += 5;
            if !rep {
                break;
            }
            self.regs[CX] = self.regs[CX].wrapping_sub(1);
            iterations += 1;
            if iterations >= 512 && self.regs[CX] != 0 {
                self.ip = self.ip_start;
                break;
            }
        }
        Ok(())
    }

    fn exec_0f(&mut self, bus: &mut Bus) -> R<()> {
        let op2 = self.fetch8(bus)?;
        match op2 {
            0x00 => {
                if !self.pmode() {
                    return Err(ud());
                }
                let m = self.decode_modrm(bus)?;
                match m.reg {
                    0 => {
                        let v = self.ldtr.sel;
                        self.set_rm16(bus, &m, v)?;
                    }
                    1 => {
                        let v = self.tr.sel;
                        self.set_rm16(bus, &m, v)?;
                    }
                    2 | 3 => {
                        if self.cpl() != 0 {
                            return Err(gp(0));
                        }
                        let sel = self.rm16(bus, &m)?;
                        if m.reg == 2 {
                            if sel & !3 == 0 {
                                self.ldtr = Seg::default();
                            } else {
                                if sel & 4 != 0 {
                                    return Err(gp(sel & !3));
                                }
                                let d = self.read_desc(bus, sel)?;
                                if d[5] & 0x1F != 0x02 {
                                    return Err(gp(sel & !3));
                                }
                                if d[5] & 0x80 == 0 {
                                    return Err(np(sel & !3));
                                }
                                self.ldtr = Self::desc_to_seg(sel, &d);
                            }
                        } else {
                            if sel & 4 != 0 || sel & !3 == 0 {
                                return Err(gp(sel & !3));
                            }
                            let d = self.read_desc(bus, sel)?;
                            if d[5] & 0x1F != 0x01 {
                                return Err(gp(sel & !3));
                            }
                            if d[5] & 0x80 == 0 {
                                return Err(np(sel & !3));
                            }
                            self.tr = Self::desc_to_seg(sel, &d);
                            // mark busy
                            let a = (sel & !7) as u32 + 5;
                            let v = bus.read8(self.gdtr_base + a);
                            bus.write8(self.gdtr_base + a, v | 2);
                        }
                    }
                    4 | 5 => {
                        let sel = self.rm16(bus, &m)?;
                        let ok = if sel & !3 == 0 {
                            false
                        } else {
                            match self.read_desc(bus, sel) {
                                Ok(d) => {
                                    let a = d[5];
                                    let dpl = ((a >> 5) & 3) as u16;
                                    let conforming = a & 0x1C == 0x1C;
                                    let priv_ok = conforming || (dpl >= self.cpl() && dpl >= (sel & 3));
                                    if a & 0x10 == 0 || !priv_ok {
                                        false
                                    } else if m.reg == 4 {
                                        a & 0x08 == 0 || a & 0x02 != 0
                                    } else {
                                        a & 0x08 == 0 && a & 0x02 != 0
                                    }
                                }
                                Err(_) => false,
                            }
                        };
                        self.set_flag(ZF, ok);
                    }
                    _ => return Err(ud()),
                }
            }
            0x01 => {
                let m = self.decode_modrm(bus)?;
                match m.reg {
                    0 | 1 => {
                        if m.md == 3 {
                            return Err(ud());
                        }
                        let (lim, base) = if m.reg == 0 { (self.gdtr_limit, self.gdtr_base) } else { (self.idtr_limit, self.idtr_base) };
                        self.wr16(bus, m.seg, m.off, lim)?;
                        self.wr16(bus, m.seg, m.off.wrapping_add(2), base as u16)?;
                        self.wr16(bus, m.seg, m.off.wrapping_add(4), 0xFF00 | ((base >> 16) as u16 & 0xFF))?;
                    }
                    2 | 3 => {
                        if m.md == 3 {
                            return Err(ud());
                        }
                        if self.pmode() && self.cpl() != 0 {
                            return Err(gp(0));
                        }
                        let lim = self.rd16(bus, m.seg, m.off)?;
                        let lo = self.rd16(bus, m.seg, m.off.wrapping_add(2))? as u32;
                        let hi = self.rd8(bus, m.seg, m.off.wrapping_add(4))? as u32;
                        let base = lo | (hi << 16);
                        if m.reg == 2 {
                            self.gdtr_limit = lim;
                            self.gdtr_base = base;
                        } else {
                            self.idtr_limit = lim;
                            self.idtr_base = base;
                        }
                    }
                    4 => {
                        let v = self.msw;
                        self.set_rm16(bus, &m, v)?;
                    }
                    6 => {
                        if self.pmode() && self.cpl() != 0 {
                            return Err(gp(0));
                        }
                        let v = self.rm16(bus, &m)?;
                        // PE can be set but not cleared
                        let pe = (self.msw | v) & 1;
                        self.msw = (v & 0x000E) | pe | 0xFFF0;
                    }
                    _ => return Err(ud()),
                }
            }
            0x02 | 0x03 => {
                if !self.pmode() {
                    return Err(ud());
                }
                let m = self.decode_modrm(bus)?;
                let sel = self.rm16(bus, &m)?;
                let mut res = None;
                if sel & !3 != 0
                    && let Ok(d) = self.read_desc(bus, sel)
                {
                    let a = d[5];
                    let dpl = ((a >> 5) & 3) as u16;
                    let conforming = a & 0x1C == 0x1C;
                    let ty_ok = if a & 0x10 != 0 { true } else { matches!(a & 0x1F, 1..=7) && (op2 == 0x02 || matches!(a & 0x1F, 1..=3)) };
                    if ty_ok && (conforming || (dpl >= self.cpl() && dpl >= (sel & 3))) {
                        res = Some(if op2 == 0x02 { (a as u16) << 8 } else { u16::from_le_bytes([d[0], d[1]]) });
                    }
                }
                match res {
                    Some(v) => {
                        self.regs[m.reg as usize] = v;
                        self.set_flag(ZF, true);
                    }
                    None => self.set_flag(ZF, false),
                }
            }
            0x05 => {
                if self.pmode() && self.cpl() != 0 {
                    return Err(gp(0));
                }
                self.loadall(bus);
            }
            0x06 => {
                if self.pmode() && self.cpl() != 0 {
                    return Err(gp(0));
                }
                self.msw &= !8;
            }
            0xFF => {
                // emulator trap (BIOS HLE)
                let n = self.fetch8(bus)?;
                self.trap_pending = Some(n);
            }
            _ => return Err(ud()),
        }
        Ok(())
    }
}
