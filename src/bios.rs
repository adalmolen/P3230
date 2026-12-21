//! Philips P3230 system BIOS and EGA BIOS (high level emulation).
//!
//! The ROM at F000 contains small x86 stubs. BIOS services call into the
//! emulator with the trap opcode `0F FF nn`; the services themselves are
//! implemented here in Rust, operating on the emulated hardware exactly like
//! a real BIOS would (BIOS data area, keyboard buffer, CMOS, EGA registers).

use crate::bus::{Bus, CONV_KB, EXT_KB};
use crate::cpu::{AX, BP, BX, CF, CS, CX, Cpu, DI, DS, DX, ES, IF, SI, SP, SS, ZF};
use crate::ega::{FONT8, FONT14};

pub const ROM_SEG: u16 = 0xF000;
const OFF_IRET: u16 = 0xFF53;
const OFF_POST: u16 = 0xE05B;
const OFF_BOOT: u16 = 0xE000;
const OFF_FONT8: u16 = 0x8000;
const OFF_FONT14: u16 = 0x9000;
const OFF_CFG: u16 = 0xE6F5;
const OFF_FDPT: u16 = 0xEFC7;
const OFF_HDPT0: u16 = 0xE401;
const OFF_HDPT1: u16 = 0xE411;
const OFF_VPT: u16 = 0xF0A4;
/// far pointer to the INT 33h user event handler (written by the BIOS)
const OFF_MOUSE_HANDLER: u16 = 0xE500;
pub const TRAP_POST: u8 = 0xF0;

#[derive(Clone, Copy, Debug)]
struct Pending {
    target: u64,
}

pub struct Bios {
    entry: [u16; 256],
    pending: Option<Pending>,
    pub last_cyl: [u32; 4],
    alt_num: u16,
    pub boot_messages: bool,
    pub authentic_disk: bool,
    beep_off_at: Option<u64>,
    e0_prefix: bool,
    e1_count: u8,
    pub booted_from: Option<u8>,
    pub want_reboot: bool,
}

// scancode -> (normal, shift, ctrl, alt)
fn key_table(sc: u8) -> Option<[u16; 4]> {
    const LET: &[u8] = b"qwertyuiop";
    const LET2: &[u8] = b"asdfghjkl";
    const LET3: &[u8] = b"zxcvbnm";
    let s = (sc as u16) << 8;
    let letter = |c: u8| -> [u16; 4] {
        let up = c.to_ascii_uppercase();
        [s | c as u16, s | up as u16, s | (up - 0x40) as u16, s]
    };
    Some(match sc {
        0x01 => [0x011B, 0x011B, 0x011B, 0x0100],
        0x02..=0x0D => {
            let n = b"1234567890-="[(sc - 2) as usize];
            let sh = b"!@#$%^&*()_+"[(sc - 2) as usize];
            let ctrl = match sc {
                0x03 => 0x0300,
                0x07 => 0x071E,
                0x0C => 0x0C1F,
                _ => 0,
            };
            [s | n as u16, s | sh as u16, ctrl, ((sc as u16) + 0x76) << 8]
        }
        0x0E => [0x0E08, 0x0E08, 0x0E7F, 0x0E00],
        0x0F => [0x0F09, 0x0F00, 0x9400, 0xA500],
        0x10..=0x19 => letter(LET[(sc - 0x10) as usize]),
        0x1A => [0x1A5B, 0x1A7B, 0x1A1B, 0x1A00],
        0x1B => [0x1B5D, 0x1B7D, 0x1B1D, 0x1B00],
        0x1C => [0x1C0D, 0x1C0D, 0x1C0A, 0x1C00],
        0x1E..=0x26 => letter(LET2[(sc - 0x1E) as usize]),
        0x27 => [0x273B, 0x273A, 0, 0x2700],
        0x28 => [0x2827, 0x2822, 0, 0x2800],
        0x29 => [0x2960, 0x297E, 0, 0x2900],
        0x2B => [0x2B5C, 0x2B7C, 0x2B1C, 0x2B00],
        0x2C..=0x32 => letter(LET3[(sc - 0x2C) as usize]),
        0x33 => [0x332C, 0x333C, 0, 0x3300],
        0x34 => [0x342E, 0x343E, 0, 0x3400],
        0x35 => [0x352F, 0x353F, 0, 0x3500],
        0x37 => [0x372A, 0x372A, 0x9600, 0x3700],
        0x39 => [0x3920, 0x3920, 0x3920, 0x3920],
        0x3B..=0x44 => {
            let i = (sc - 0x3B) as u16;
            [s, (0x54 + i) << 8, (0x5E + i) << 8, (0x68 + i) << 8]
        }
        0x57 => [0x8500, 0x8700, 0x8900, 0x8B00],
        0x58 => [0x8600, 0x8800, 0x8A00, 0x8C00],
        0x4A => [0x4A2D, 0x4A2D, 0x8E00, 0x4A00],
        0x4E => [0x4E2B, 0x4E2B, 0x9000, 0x4E00],
        _ => return None,
    })
}

// keypad: (scan, nav code, digit, ctrl code)
fn keypad(sc: u8) -> Option<(u16, u8, u16)> {
    Some(match sc {
        0x47 => (0x4700, b'7', 0x7700),
        0x48 => (0x4800, b'8', 0x8D00),
        0x49 => (0x4900, b'9', 0x8400),
        0x4B => (0x4B00, b'4', 0x7300),
        0x4C => (0x4C00, b'5', 0x8F00),
        0x4D => (0x4D00, b'6', 0x7400),
        0x4F => (0x4F00, b'1', 0x7500),
        0x50 => (0x5000, b'2', 0x9100),
        0x51 => (0x5100, b'3', 0x7600),
        0x52 => (0x5200, b'0', 0x9200),
        0x53 => (0x5300, b'.', 0x9300),
        _ => return None,
    })
}

struct ModeInfo {
    misc: u8,
    seq: [u8; 4],
    crtc: [u8; 25],
    attr: [u8; 20],
    gc: [u8; 9],
    cols: u16,
    rows: u8,
    page_size: u16,
    char_h: u8,
    text: bool,
}

fn mode_info(mode: u8) -> ModeInfo {
    const TEXT_ATTR: [u8; 20] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x14, 0x07, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x08, 0x00, 0x0F, 0x00];
    const TEXT_GC: [u8; 9] = [0, 0, 0, 0, 0, 0x10, 0x0E, 0x00, 0xFF];
    const G16_ATTR: [u8; 20] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x01, 0x00, 0x0F, 0x00];
    const G16_GC: [u8; 9] = [0, 0, 0, 0, 0, 0x00, 0x05, 0x0F, 0xFF];
    match mode {
        0 | 1 => ModeInfo {
            misc: 0xA7,
            seq: [0x0B, 0x03, 0x00, 0x03],
            crtc: [0x2D, 0x27, 0x2B, 0x2D, 0x28, 0x6D, 0x6C, 0x1F, 0x00, 0x0D, 0x0B, 0x0C, 0, 0, 0, 0, 0x5E, 0x2B, 0x5D, 0x14, 0x0F, 0x5E, 0x0A, 0xA3, 0xFF],
            attr: TEXT_ATTR,
            gc: TEXT_GC,
            cols: 40,
            rows: 25,
            page_size: 0x800,
            char_h: 14,
            text: true,
        },
        4 | 5 => ModeInfo {
            misc: 0x23,
            seq: [0x0B, 0x03, 0x00, 0x02],
            crtc: [0x37, 0x27, 0x2D, 0x37, 0x31, 0x15, 0x04, 0x11, 0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0xE1, 0x24, 0xC7, 0x14, 0x00, 0xE0, 0xF0, 0xA2, 0xFF],
            attr: [0x00, 0x13, 0x15, 0x17, 0x02, 0x04, 0x06, 0x07, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x01, 0x00, 0x03, 0x00],
            gc: [0, 0, 0, 0, 0, 0x30, 0x0F, 0x00, 0xFF],
            cols: 40,
            rows: 25,
            page_size: 0x4000,
            char_h: 8,
            text: false,
        },
        6 => ModeInfo {
            misc: 0x23,
            seq: [0x01, 0x01, 0x00, 0x06],
            crtc: [0x70, 0x4F, 0x59, 0x2D, 0x5E, 0x06, 0x04, 0x11, 0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0xE0, 0x23, 0xC7, 0x28, 0x00, 0xDF, 0xEF, 0xC2, 0xFF],
            attr: [0x00, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x17, 0x01, 0x00, 0x01, 0x00],
            gc: [0, 0, 0, 0, 0, 0x00, 0x0D, 0x00, 0xFF],
            cols: 80,
            rows: 25,
            page_size: 0x4000,
            char_h: 8,
            text: false,
        },
        0x0D => ModeInfo {
            misc: 0x23,
            seq: [0x0B, 0x0F, 0x00, 0x06],
            crtc: [0x37, 0x27, 0x2D, 0x37, 0x30, 0x14, 0x04, 0x11, 0x00, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0xE1, 0x24, 0xC7, 0x14, 0x00, 0xE0, 0xF0, 0xE3, 0xFF],
            attr: G16_ATTR,
            gc: G16_GC,
            cols: 40,
            rows: 25,
            page_size: 0x2000,
            char_h: 8,
            text: false,
        },
        0x0E => ModeInfo {
            misc: 0x23,
            seq: [0x01, 0x0F, 0x00, 0x06],
            crtc: [0x70, 0x4F, 0x59, 0x2D, 0x5E, 0x06, 0x04, 0x11, 0x00, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0xE0, 0x23, 0xC7, 0x28, 0x00, 0xDF, 0xEF, 0xE3, 0xFF],
            attr: G16_ATTR,
            gc: G16_GC,
            cols: 80,
            rows: 25,
            page_size: 0x4000,
            char_h: 8,
            text: false,
        },
        0x0F => ModeInfo {
            misc: 0xA2,
            seq: [0x01, 0x0F, 0x00, 0x06],
            crtc: [0x5B, 0x4F, 0x53, 0x37, 0x52, 0x00, 0x6C, 0x1F, 0x00, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0x5E, 0x2B, 0x5D, 0x28, 0x0F, 0x5F, 0x0A, 0xE3, 0xFF],
            attr: [0x00, 0x08, 0x00, 0x00, 0x18, 0x18, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x18, 0x00, 0x00, 0x0B, 0x00, 0x05, 0x00],
            gc: [0, 0, 0, 0, 0, 0x10, 0x07, 0x0F, 0xFF],
            cols: 80,
            rows: 25,
            page_size: 0x8000,
            char_h: 14,
            text: false,
        },
        0x10 => ModeInfo {
            misc: 0xA7,
            seq: [0x01, 0x0F, 0x00, 0x06],
            crtc: [0x5B, 0x4F, 0x53, 0x37, 0x52, 0x00, 0x6C, 0x1F, 0x00, 0x00, 0x00, 0x00, 0, 0, 0, 0, 0x5E, 0x2B, 0x5D, 0x28, 0x0F, 0x5F, 0x0A, 0xE3, 0xFF],
            attr: [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x14, 0x07, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x01, 0x00, 0x0F, 0x00],
            gc: G16_GC,
            cols: 80,
            rows: 25,
            page_size: 0x8000,
            char_h: 14,
            text: false,
        },
        _ => ModeInfo {
            // 2, 3 and 7 (mono text emulated on the colour display)
            misc: 0xA7,
            seq: [0x01, 0x03, 0x00, 0x03],
            crtc: [0x5B, 0x4F, 0x53, 0x37, 0x51, 0x5B, 0x6C, 0x1F, 0x00, 0x0D, 0x0B, 0x0C, 0, 0, 0, 0, 0x5E, 0x2B, 0x5D, 0x28, 0x0F, 0x5E, 0x0A, 0xA3, 0xFF],
            attr: TEXT_ATTR,
            gc: TEXT_GC,
            cols: 80,
            rows: 25,
            page_size: 0x1000,
            char_h: 14,
            text: true,
        },
    }
}

fn lin(seg: u16, off: u16) -> u32 {
    ((seg as u32) << 4) + off as u32
}

impl Default for Bios {
    fn default() -> Self {
        Self::new()
    }
}

impl Bios {
    pub fn new() -> Bios {
        Bios {
            entry: [OFF_IRET; 256],
            pending: None,
            last_cyl: [0; 4],
            alt_num: 0,
            boot_messages: true,
            authentic_disk: true,
            beep_off_at: None,
            e0_prefix: false,
            e1_count: 0,
            booted_from: None,
            want_reboot: false,
        }
    }

    // ================================================================ ROM
    pub fn build_rom(&mut self, bus: &mut Bus) {
        let rom = &mut bus.rom;
        rom.fill(0xFF);
        let mut p = 0x1000usize;
        let put = |rom: &mut Vec<u8>, code: &[u8], p: &mut usize| -> u16 {
            let at = *p;
            rom[at..at + code.len()].copy_from_slice(code);
            *p += code.len();
            at as u16
        };
        // generic service stubs with a wait loop
        for &n in &[0x10u8, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x40, 0x05, 0x33] {
            let code = [0xFB, 0x0F, 0xFF, n, 0xCA, 0x02, 0x00, 0xFB, 0xF4, 0xEB, 0xF5];
            self.entry[n as usize] = put(rom, &code, &mut p);
        }
        // IRQ0 timer
        self.entry[0x08] = put(rom, &[0x0F, 0xFF, 0x08, 0xCD, 0x1C, 0x50, 0xB0, 0x20, 0xE6, 0x20, 0x58, 0xCF], &mut p);
        // IRQ1 keyboard
        self.entry[0x09] = put(rom, &[0x50, 0x0F, 0xFF, 0x09, 0xB0, 0x20, 0xE6, 0x20, 0x58, 0xCF], &mut p);
        // other master IRQs
        let master_eoi = put(rom, &[0x50, 0xB0, 0x20, 0xE6, 0x20, 0x58, 0xCF], &mut p);
        for v in [0x0Au8, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F] {
            self.entry[v as usize] = master_eoi;
        }
        let slave_eoi = put(rom, &[0x50, 0xB0, 0x20, 0xE6, 0xA0, 0xE6, 0x20, 0x58, 0xCF], &mut p);
        for v in 0x72u8..=0x77 {
            self.entry[v as usize] = slave_eoi;
        }
        self.entry[0x70] = put(rom, &[0x50, 0xB0, 0x0C, 0xE6, 0x70, 0xE4, 0x71, 0xB0, 0x20, 0xE6, 0xA0, 0xE6, 0x20, 0x58, 0xCF], &mut p);
        // IRQ12: calls the INT 33h user event handler
        let h = OFF_MOUSE_HANDLER.to_le_bytes();
        self.entry[0x74] = put(
            rom,
            &[0x60, 0x1E, 0x06, 0x0F, 0xFF, 0x74, 0x72, 0x05, 0x2E, 0xFF, 0x1E, h[0], h[1], 0x0F, 0xFF, 0x75, 0x07, 0x1F, 0x61, 0x50, 0xB0, 0x20, 0xE6, 0xA0, 0xE6, 0x20, 0x58, 0xCF],
            &mut p,
        );
        self.entry[0x71] = put(rom, &[0x50, 0xB0, 0x20, 0xE6, 0xA0, 0x58, 0xCD, 0x0A, 0xCF], &mut p);
        let _ = p;
        rom[OFF_IRET as usize] = 0xCF;
        // POST entry, boot stub, reset vector
        rom[OFF_POST as usize..OFF_POST as usize + 6].copy_from_slice(&[0x0F, 0xFF, TRAP_POST, 0xF4, 0xEB, 0xFD]);
        rom[OFF_BOOT as usize..OFF_BOOT as usize + 5].copy_from_slice(&[0xCD, 0x19, 0xF4, 0xEB, 0xFD]);
        rom[0xFFF0..0xFFF5].copy_from_slice(&[0xEA, 0x5B, 0xE0, 0x00, 0xF0]);
        rom[0xFFF5..0xFFFD].copy_from_slice(b"06/15/88");
        rom[0xFFFE] = 0xFC;
        rom[0xFFFF] = 0x00;
        // fonts
        rom[OFF_FONT8 as usize..OFF_FONT8 as usize + 2048].copy_from_slice(FONT8);
        rom[0xFA6E..0xFA6E + 1024].copy_from_slice(&FONT8[..1024]);
        rom[OFF_FONT14 as usize..OFF_FONT14 as usize + 3584].copy_from_slice(FONT14);
        // configuration table for INT 15h C0h
        rom[OFF_CFG as usize..OFF_CFG as usize + 10].copy_from_slice(&[0x08, 0x00, 0xFC, 0x01, 0x00, 0x70, 0x00, 0x00, 0x00, 0x00]);
        // diskette parameter table
        rom[OFF_FDPT as usize..OFF_FDPT as usize + 11].copy_from_slice(&[0xDF, 0x02, 0x25, 0x02, 0x12, 0x1B, 0xFF, 0x6C, 0xF6, 0x0F, 0x08]);
        // copyright banner in ROM
        let banner = b"Philips P3230 BIOS (C) 1988 Philips Home Interactive Systems";
        rom[0xE010..0xE010 + banner.len()].copy_from_slice(banner);
        // video parameter dummy table
        for i in 0..88 {
            rom[OFF_VPT as usize + i] = 0;
        }
        self.write_hdpt(bus, 0);
        self.write_hdpt(bus, 1);
    }

    fn write_hdpt(&self, bus: &mut Bus, n: usize) {
        let off = if n == 0 { OFF_HDPT0 } else { OFF_HDPT1 } as usize;
        let (c, h, s) = match &bus.hdd[n] {
            Some(d) => (d.cyls, d.heads, d.spt),
            None => (0, 0, 0),
        };
        let t = &mut bus.rom[off..off + 16];
        t.fill(0);
        t[0..2].copy_from_slice(&(c as u16).to_le_bytes());
        t[2] = h as u8;
        t[5..7].copy_from_slice(&0xFFFFu16.to_le_bytes());
        t[8] = if h > 8 { 0x08 } else { 0x00 };
        t[12..14].copy_from_slice(&(c as u16).to_le_bytes());
        t[14] = s as u8;
    }

    pub fn refresh_hdpt(&self, bus: &mut Bus) {
        self.write_hdpt(bus, 0);
        self.write_hdpt(bus, 1);
    }

    fn set_vec(bus: &mut Bus, v: u8, seg: u16, off: u16) {
        let a = v as usize * 4;
        bus.ram[a..a + 2].copy_from_slice(&off.to_le_bytes());
        bus.ram[a + 2..a + 4].copy_from_slice(&seg.to_le_bytes());
    }

    fn get_vec(bus: &mut Bus, v: u8) -> (u16, u16) {
        let a = v as usize * 4;
        (u16::from_le_bytes([bus.ram[a + 2], bus.ram[a + 3]]), u16::from_le_bytes([bus.ram[a], bus.ram[a + 1]]))
    }

    /// MS-DOS (and FreeDOS) point INT 33h at an IRET while they start up,
    /// which hides the mouse driver in ROM. A real PC would load a mouse
    /// driver after that; we put our ROM driver back whenever INT 33h points
    /// at a bare IRET. A driver loaded later (MOUSE.COM, CTMOUSE) is left alone.
    pub fn keep_mouse_vector(&self, bus: &mut Bus) {
        let (seg, off) = Self::get_vec(bus, 0x33);
        if seg == ROM_SEG && off == self.entry[0x33] {
            return;
        }
        let target = lin(seg, off) as usize;
        if (seg == 0 && off == 0) || (target < 0xA0000 && bus.ram[target] == 0xCF) {
            Self::set_vec(bus, 0x33, ROM_SEG, self.entry[0x33]);
        }
    }

    /// Initialise interrupt vectors and the BIOS data area (POST work).
    pub fn init_tables(&mut self, bus: &mut Bus, warm: bool) {
        for v in 0..=0x77u16 {
            Self::set_vec(bus, v as u8, ROM_SEG, self.entry[v as usize]);
        }
        for v in 0x78..=0xFFu16 {
            Self::set_vec(bus, v as u8, 0, 0);
        }
        for v in 0x60..=0x67u8 {
            Self::set_vec(bus, v, 0, 0);
        }
        Self::set_vec(bus, 0x1D, ROM_SEG, OFF_VPT);
        Self::set_vec(bus, 0x1E, ROM_SEG, OFF_FDPT);
        Self::set_vec(bus, 0x1F, ROM_SEG, OFF_FONT8 + 1024);
        Self::set_vec(bus, 0x41, ROM_SEG, OFF_HDPT0);
        Self::set_vec(bus, 0x46, ROM_SEG, OFF_HDPT1);
        Self::set_vec(bus, 0x33, ROM_SEG, self.entry[0x33]);
        Self::set_vec(bus, 0x43, ROM_SEG, OFF_FONT14);
        // BIOS data area
        for i in 0..256 {
            bus.ram[0x400 + i] = 0;
        }
        bus.bda_write16(0x08, 0x0378); // LPT1
        let equip: u16 = 0x0001 | 0x0040 | 0x0200 | 0x4000; // floppies, 2 drives, COM1, 1 printer
        bus.bda_write16(0x00, 0x03F8); // COM1 (serial mouse)
        bus.bda_write16(0x10, equip);
        bus.bda_write16(0x13, CONV_KB as u16);
        bus.bda_write16(0x1A, 0x1E);
        bus.bda_write16(0x1C, 0x1E);
        bus.bda_write16(0x80, 0x1E);
        bus.bda_write16(0x82, 0x3E);
        bus.bda_write8(0x96, 0x10); // 101 key keyboard
        let nhd = bus.hdd.iter().filter(|d| d.is_some()).count() as u8;
        bus.bda_write8(0x75, nhd);
        bus.bda_write8(0x78, 0x14);
        bus.bda_write8(0x7C, 0x01);
        bus.bda_write8(0x87, 0x60);
        bus.bda_write8(0x88, 0xF9);
        bus.bda_write8(0x89, 0x00);
        if warm {
            bus.bda_write16(0x72, 0x1234);
        }
        // time of day from the RTC
        let t = chrono::Local::now();
        use chrono::Timelike;
        let secs = t.num_seconds_from_midnight() as f64;
        let ticks = (secs * 1_193_182.0 / 65536.0) as u32;
        bus.bda_write16(0x6C, ticks as u16);
        bus.bda_write16(0x6E, (ticks >> 16) as u16);
        // PIC initialisation like the real BIOS
        for (port, v) in [(0x20u16, 0x11u8), (0x21, 0x08), (0x21, 0x04), (0x21, 0x01), (0xA0, 0x11), (0xA1, 0x70), (0xA1, 0x02), (0xA1, 0x01), (0x21, 0xB8), (0xA1, 0x8D)] {
            bus.io_write8(port, v);
        }
        // allow IRQ5/7 for the Sound Blaster and IRQ 0,1,2,6
        bus.io_write8(0x21, 0x00);
        bus.io_write8(0xA1, 0x00);
        // PIT channel 0: 18.2 Hz
        bus.io_write8(0x43, 0x36);
        bus.io_write8(0x40, 0x00);
        bus.io_write8(0x40, 0x00);
        bus.io_write8(0x43, 0xB6);
        bus.io_write8(0x42, 0x33);
        bus.io_write8(0x42, 0x05);
        // keyboard controller self test and flush, like the real POST: any
        // byte still in the output buffer would otherwise never raise IRQ 1
        bus.kbc = crate::devices::Kbc::new();
        bus.mouse = crate::mouse::Mouse::new();
        bus.mouse_irq_pending = false;
        let buttons_ser = crate::mouse::SerialMouse::new();
        bus.serial = buttons_ser;
        bus.kbc.a20 = false;
        self.e0_prefix = false;
        self.e1_count = 0;
        self.alt_num = 0;
        self.pending = None;
    }

    // ================================================================ traps
    pub fn trap(&mut self, n: u8, cpu: &mut Cpu, bus: &mut Bus) {
        match n {
            0x08 => self.int08(bus),
            0x09 => self.int09(cpu, bus),
            0x10 => self.int10(cpu, bus),
            0x11 => cpu.regs[AX] = bus.bda_read16(0x10),
            0x12 => cpu.regs[AX] = bus.bda_read16(0x13),
            0x13 | 0x40 => self.int13(cpu, bus),
            0x14 => {
                cpu.set_ah(0x80);
                cpu.set_flag(CF, true);
            }
            0x15 => self.int15(cpu, bus),
            0x16 => self.int16(cpu, bus),
            0x17 => self.int17(cpu, bus),
            0x18 => self.int18(cpu, bus),
            0x19 => self.int19(cpu, bus),
            0x1A => self.int1a(cpu, bus),
            0x05 => {}
            0x33 => self.int33(cpu, bus),
            0x74 => self.mouse_event(cpu, bus),
            0x75 => bus.mouse.in_handler = false,
            _ => {}
        }
    }

    /// IRQ 12: prepare the call of the INT 33h user event handler.
    fn mouse_event(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        bus.mouse_irq_pending = false;
        let ms = &mut bus.mouse;
        if !ms.handler_due() {
            cpu.set_flag(CF, true);
            return;
        }
        let ev = ms.events & ms.handler_mask;
        ms.events = 0;
        ms.in_handler = true;
        let (seg, off) = ms.handler;
        cpu.regs[AX] = ev;
        cpu.regs[BX] = ms.buttons as u16;
        cpu.regs[CX] = ms.ix() as u16;
        cpu.regs[DX] = ms.iy() as u16;
        cpu.regs[SI] = ms.mickey_x as i32 as u16;
        cpu.regs[DI] = ms.mickey_y as i32 as u16;
        if bus.trace_int33 {
            eprintln!("int33 handler {:04X}:{:04X} ev={:04X} pos={},{} btn={}", seg, off, ev, cpu.regs[CX], cpu.regs[DX], cpu.regs[BX]);
        }
        let o = OFF_MOUSE_HANDLER as usize;
        bus.rom[o..o + 2].copy_from_slice(&off.to_le_bytes());
        bus.rom[o + 2..o + 4].copy_from_slice(&seg.to_le_bytes());
        cpu.set_flag(CF, false);
    }

    /// Virtual screen height of the current video mode for the mouse.
    fn mouse_height(bus: &mut Bus) -> i32 {
        match bus.bda_read8(0x49) {
            0x0F | 0x10 => 350,
            0x00..=0x03 | 0x07 => (bus.bda_read8(0x84) as i32 + 1).max(25) * 8,
            _ => 200,
        }
    }

    /// Built-in mouse driver (INT 33h).
    fn int33(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let ax = cpu.regs[AX];
        let (bx, cx, dx) = (cpu.regs[BX], cpu.regs[CX], cpu.regs[DX]);
        bus.mouse.used = true;
        if bus.trace_int33 {
            eprintln!(
                "int33 ax={:04X} bx={:04X} cx={:04X} dx={:04X} es={:04X} si={:04X} di={:04X} pos={},{} btn={}",
                ax, bx, cx, dx, cpu.sregs[ES].sel, cpu.regs[SI], cpu.regs[DI],
                bus.mouse.ix(), bus.mouse.iy(), bus.mouse.buttons
            );
        }
        match ax {
            0x00 | 0x21 => {
                let h = Self::mouse_height(bus);
                bus.mouse.reset(h);
                cpu.regs[AX] = 0xFFFF;
                cpu.regs[BX] = 2;
            }
            0x01 => bus.mouse.visible = (bus.mouse.visible + 1).min(0),
            0x02 => bus.mouse.visible -= 1,
            0x03 => {
                cpu.regs[BX] = bus.mouse.buttons as u16;
                cpu.regs[CX] = bus.mouse.ix() as u16;
                cpu.regs[DX] = bus.mouse.iy() as u16;
            }
            0x04 => {
                let ms = &mut bus.mouse;
                ms.x = (cx as i16 as i32).clamp(ms.min_x, ms.max_x) as f64;
                ms.y = (dx as i16 as i32).clamp(ms.min_y, ms.max_y) as f64;
            }
            0x05 | 0x06 => {
                let i = (bx as usize).min(2);
                let ms = &mut bus.mouse;
                let log = if ax == 5 { &mut ms.press[i] } else { &mut ms.release[i] };
                cpu.regs[BX] = log.count;
                cpu.regs[CX] = log.x as u16;
                cpu.regs[DX] = log.y as u16;
                log.count = 0;
                cpu.regs[AX] = ms.buttons as u16;
            }
            0x07 | 0x08 => {
                let (a, b) = (cx as i16 as i32, dx as i16 as i32);
                let (lo, hi) = (a.min(b), a.max(b));
                let ms = &mut bus.mouse;
                if ax == 7 {
                    ms.min_x = lo;
                    ms.max_x = hi;
                    ms.x = ms.x.clamp(lo as f64, hi as f64);
                } else {
                    ms.min_y = lo;
                    ms.max_y = hi;
                    ms.y = ms.y.clamp(lo as f64, hi as f64);
                }
            }
            0x09 => {
                bus.mouse.hot_x = bx as i16 as i32;
                bus.mouse.hot_y = cx as i16 as i32;
            }
            0x0B => {
                let ms = &mut bus.mouse;
                cpu.regs[CX] = ms.mickey_x as i32 as u16;
                cpu.regs[DX] = ms.mickey_y as i32 as u16;
                ms.mickey_x = ms.mickey_x.fract();
                ms.mickey_y = ms.mickey_y.fract();
            }
            0x0C => {
                bus.mouse.events = 0;
                bus.mouse.handler_mask = cx;
                bus.mouse.handler = (cpu.sregs[ES].sel, dx);
            }
            0x0F => {
                if cx != 0 {
                    bus.mouse.ratio_x = cx as f64;
                }
                if dx != 0 {
                    bus.mouse.ratio_y = dx as f64;
                }
            }
            0x14 => {
                let (oseg, ooff) = bus.mouse.handler;
                let omask = bus.mouse.handler_mask;
                bus.mouse.handler_mask = cx;
                bus.mouse.handler = (cpu.sregs[ES].sel, dx);
                cpu.regs[CX] = omask;
                cpu.regs[DX] = ooff;
                cpu.set_sreg_real(ES, oseg);
            }
            0x15 => cpu.regs[BX] = 0x0040,
            0x1B => {
                cpu.regs[BX] = 50;
                cpu.regs[CX] = 50;
                cpu.regs[DX] = 50;
            }
            0x1E => cpu.regs[BX] = 0,
            0x1F => {
                bus.mouse.enabled = false;
                cpu.regs[AX] = 0x001F;
                cpu.regs[BX] = 0;
                cpu.set_sreg_real(ES, 0);
            }
            0x20 => {
                bus.mouse.enabled = true;
                cpu.regs[AX] = 0x0020;
            }
            0x23 => cpu.regs[BX] = 0,
            0x24 => {
                cpu.regs[BX] = 0x0820;
                cpu.regs[CX] = 0x0400;
            }
            0x26 => {
                cpu.regs[BX] = 0;
                cpu.regs[CX] = bus.mouse.max_x as u16;
                cpu.regs[DX] = bus.mouse.max_y as u16;
            }
            _ => {}
        }
    }

    /// Make the CPU wait in the stub of service `n` until `target` cycles or
    /// the next interrupt.
    fn wait(&mut self, cpu: &mut Cpu, bus: &mut Bus, n: u8, target: Option<u64>) {
        cpu.ip = self.entry[n as usize] + 7;
        if let Some(t) = target {
            bus.wake_at = Some(t);
            self.pending = Some(Pending { target: t });
        }
    }

    fn take_pending_done(&mut self, now: u64) -> Option<bool> {
        match self.pending {
            Some(p) => {
                if now >= p.target {
                    self.pending = None;
                    Some(true)
                } else {
                    Some(false)
                }
            }
            None => None,
        }
    }

    // ---------------------------------------------------------------- INT 08
    fn int08(&mut self, bus: &mut Bus) {
        let mut t = bus.bda_read16(0x6C) as u32 | (bus.bda_read16(0x6E) as u32) << 16;
        t += 1;
        if t >= 0x1800B0 {
            t = 0;
            bus.bda_write8(0x70, 1);
        }
        bus.bda_write16(0x6C, t as u16);
        bus.bda_write16(0x6E, (t >> 16) as u16);
        let mc = bus.bda_read8(0x40);
        if mc > 0 {
            bus.bda_write8(0x40, mc - 1);
            if mc == 1 {
                let m = bus.bda_read8(0x3F);
                bus.bda_write8(0x3F, m & 0xF0);
                bus.sfx.floppy_motor = [false; 2];
            }
        }
        if let Some(t) = self.beep_off_at
            && bus.now >= t
        {
            bus.io_write8(0x61, bus.port61 & !3);
            self.beep_off_at = None;
        }
    }

    // ---------------------------------------------------------------- keyboard
    fn kb_put(bus: &mut Bus, code: u16) -> bool {
        let head = bus.bda_read16(0x1A);
        let tail = bus.bda_read16(0x1C);
        let start = bus.bda_read16(0x80);
        let end = bus.bda_read16(0x82);
        let mut nt = tail + 2;
        if nt >= end {
            nt = start;
        }
        if nt == head {
            // buffer full: beep
            return false;
        }
        bus.bda_write16(tail as u32, code);
        bus.bda_write16(0x1C, nt);
        true
    }

    fn int09(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let sc = bus.io_read8(0x60);
        let mut f1 = bus.bda_read8(0x17);
        let mut f2 = bus.bda_read8(0x18);
        let mut f3 = bus.bda_read8(0x96);
        if sc == 0xE0 {
            self.e0_prefix = true;
            f3 |= 0x02;
            bus.bda_write8(0x96, f3);
            return;
        }
        if sc == 0xE1 {
            self.e1_count = 2;
            return;
        }
        if self.e1_count > 0 {
            self.e1_count -= 1;
            if self.e1_count == 0 && sc == 0x45 {
                // Pause key
                f2 |= 0x08;
                bus.bda_write8(0x18, f2);
            }
            return;
        }
        if sc == 0xFA || sc == 0xFE || sc == 0x00 || sc == 0xFF {
            return;
        }
        let e0 = self.e0_prefix;
        self.e0_prefix = false;
        f3 &= !0x02;
        bus.bda_write8(0x96, f3);
        let brk = sc & 0x80 != 0;
        let k = sc & 0x7F;
        // ignore fake shifts sent by enhanced keyboards
        if e0 && (k == 0x2A || k == 0x36) {
            return;
        }
        // un-pause on any key
        if f2 & 0x08 != 0 && !brk {
            f2 &= !0x08;
            bus.bda_write8(0x18, f2);
            return;
        }
        match k {
            0x2A | 0x36 | 0x1D | 0x38 => {
                let bit = match k {
                    0x2A => 0x02,
                    0x36 => 0x01,
                    0x1D => 0x04,
                    _ => 0x08,
                };
                if brk {
                    f1 &= !bit;
                } else {
                    f1 |= bit;
                }
                if k == 0x1D {
                    let b = if e0 { 0x04 } else { 0x01 };
                    if e0 {
                        let mut f = bus.bda_read8(0x96);
                        if brk { f &= !b } else { f |= b }
                        bus.bda_write8(0x96, f);
                    } else if brk {
                        f2 &= !b;
                    } else {
                        f2 |= b;
                    }
                }
                if k == 0x38 {
                    let b = if e0 { 0x08 } else { 0x02 };
                    if e0 {
                        let mut f = bus.bda_read8(0x96);
                        if brk { f &= !b } else { f |= b }
                        bus.bda_write8(0x96, f);
                    } else if brk {
                        f2 &= !b;
                    } else {
                        f2 |= b;
                    }
                    if brk && self.alt_num > 0 {
                        let v = (self.alt_num & 0xFF) as u16;
                        Self::kb_put(bus, v);
                        self.alt_num = 0;
                    }
                    if !brk {
                        self.alt_num = 0;
                    }
                }
                bus.bda_write8(0x17, f1);
                bus.bda_write8(0x18, f2);
                return;
            }
            0x3A | 0x45 | 0x46 | 0x52 if !(k == 0x52 && (e0 || f1 & 0x20 == 0 || f1 & 0x03 != 0)) || k != 0x52 => {
                // lock keys
                let (bit, hold) = match k {
                    0x3A => (0x40, 0x40),
                    0x45 => (0x20, 0x20),
                    0x46 => (0x10, 0x10),
                    _ => (0x80, 0x80),
                };
                if k == 0x46 && f1 & 0x04 != 0 && !brk {
                    // Ctrl-Break
                    let start = bus.bda_read16(0x80);
                    bus.bda_write16(0x1A, start);
                    bus.bda_write16(0x1C, start);
                    Self::kb_put(bus, 0x0000);
                    bus.bda_write8(0x71, 0x80);
                    let _ = cpu.interrupt(bus, 0x1B, None, true);
                    return;
                }
                if k == 0x45 && f1 & 0x04 != 0 && !brk {
                    f2 |= 0x08; // Ctrl-NumLock = pause
                    bus.bda_write8(0x18, f2);
                    return;
                }
                if brk {
                    f2 &= !hold;
                } else if f2 & hold == 0 {
                    f2 |= hold;
                    f1 ^= bit;
                    if k == 0x52 {
                        // insert also produces a key code
                        Self::kb_put(bus, if e0 { 0x52E0 } else { 0x5200 });
                    }
                }
                bus.bda_write8(0x17, f1);
                bus.bda_write8(0x18, f2);
                bus.bda_write8(0x97, (f1 >> 4) & 7);
                bus.kbc.leds = (f1 >> 4) & 7;
                return;
            }
            _ => {}
        }
        if brk {
            return;
        }
        let shift = f1 & 0x03 != 0;
        let ctrl = f1 & 0x04 != 0;
        let alt = f1 & 0x08 != 0;
        // Ctrl-Alt-Del
        if ctrl && alt && k == 0x53 {
            bus.bda_write16(0x72, 0x1234);
            self.want_reboot = true;
            return;
        }
        // Print screen
        if k == 0x37 && e0 && !ctrl {
            let _ = cpu.interrupt(bus, 0x05, None, true);
            return;
        }
        // keypad keys
        if !e0 && let Some((nav, digit, ctrlc)) = keypad(k) {
            if alt {
                if digit.is_ascii_digit() {
                    self.alt_num = self.alt_num.wrapping_mul(10).wrapping_add((digit - b'0') as u16);
                }
                return;
            }
            let num = (f1 & 0x20 != 0) ^ shift;
            let code = if ctrl {
                ctrlc
            } else if num {
                nav & 0xFF00 | digit as u16
            } else {
                nav
            };
            Self::kb_put(bus, code);
            return;
        }
        if e0 {
            // grey cursor block, keypad enter and slash
            let code = match k {
                0x1C => {
                    if ctrl {
                        0xE00A
                    } else if alt {
                        0xA600
                    } else {
                        0xE00D
                    }
                }
                0x35 => {
                    if ctrl {
                        0x9500
                    } else if alt {
                        0xA400
                    } else {
                        0xE02F
                    }
                }
                _ => match keypad(k) {
                    Some((nav, _, ctrlc)) => {
                        if alt {
                            (nav + 0x5000) & 0xFF00
                        } else if ctrl {
                            ctrlc | 0xE0
                        } else {
                            nav | 0xE0
                        }
                    }
                    None => return,
                },
            };
            Self::kb_put(bus, code);
            return;
        }
        let Some(t) = key_table(k) else { return };
        let mut code = if alt {
            t[3]
        } else if ctrl {
            t[2]
        } else if shift {
            t[1]
        } else {
            t[0]
        };
        // caps lock affects letters only
        let ch = (code & 0xFF) as u8;
        if f1 & 0x40 != 0 && !alt && !ctrl && ch.is_ascii_alphabetic() {
            code = (code & 0xFF00) | if shift { ch.to_ascii_lowercase() } else { ch.to_ascii_uppercase() } as u16;
        }
        if code != 0 {
            Self::kb_put(bus, code);
        }
    }

    fn int16(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let ah = cpu.ah();
        match ah {
            0x00 | 0x10 => {
                let head = bus.bda_read16(0x1A);
                let tail = bus.bda_read16(0x1C);
                if head == tail {
                    self.wait(cpu, bus, 0x16, None);
                    return;
                }
                let mut code = bus.bda_read16(head as u32);
                let mut nh = head + 2;
                if nh >= bus.bda_read16(0x82) {
                    nh = bus.bda_read16(0x80);
                }
                bus.bda_write16(0x1A, nh);
                if ah == 0x00 {
                    if code & 0xFF == 0xE0 && code >> 8 != 0 {
                        code &= 0xFF00;
                    }
                    if code & 0xFF == 0xE0 {
                        code = (code & 0xFF00) | 0x0D;
                    }
                }
                cpu.regs[AX] = code;
            }
            0x01 | 0x11 => {
                let head = bus.bda_read16(0x1A);
                let tail = bus.bda_read16(0x1C);
                if head == tail {
                    cpu.set_flag(ZF, true);
                } else {
                    let mut code = bus.bda_read16(head as u32);
                    if ah == 0x01 && code & 0xFF == 0xE0 && code >> 8 != 0 {
                        code &= 0xFF00;
                    }
                    cpu.regs[AX] = code;
                    cpu.set_flag(ZF, false);
                }
            }
            0x02 => {
                let f = bus.bda_read8(0x17);
                cpu.set_al(f);
            }
            0x12 => {
                let f1 = bus.bda_read8(0x17);
                let f2 = bus.bda_read8(0x18);
                let f3 = bus.bda_read8(0x96);
                let hi = (f2 & 0x73) | (f3 & 0x0C) | if f2 & 0x04 != 0 { 0x80 } else { 0 };
                cpu.regs[AX] = ((hi as u16) << 8) | f1 as u16;
            }
            0x03 => {}
            0x05 => {
                let ok = Self::kb_put(bus, cpu.regs[CX]);
                cpu.set_al(if ok { 0 } else { 1 });
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- video
    fn vmode(bus: &mut Bus) -> u8 {
        bus.bda_read8(0x49) & 0x7F
    }
    fn is_text_mode(mode: u8) -> bool {
        matches!(mode, 0..=3 | 7)
    }
    fn vram_base(mode: u8) -> u32 {
        match mode {
            7 => 0xB0000,
            0..=6 => 0xB8000,
            _ => 0xA0000,
        }
    }

    pub fn set_mode(&mut self, bus: &mut Bus, mode_al: u8) {
        let mode = mode_al & 0x7F;
        let mode = match mode {
            0..=7 | 0x0D..=0x10 => mode,
            _ => 3,
        };
        let mi = mode_info(mode);
        let e = &mut bus.ega;
        e.misc = if mode == 7 { mi.misc & !1 } else { mi.misc };
        e.seq[0] = 0x03;
        e.seq[1..5].copy_from_slice(&mi.seq);
        e.crtc[..25].copy_from_slice(&mi.crtc);
        for i in 0..20 {
            e.attr[i] = mi.attr[i];
        }
        e.gc[..9].copy_from_slice(&mi.gc);
        if mode == 7 {
            e.gc[6] = 0x0A;
        }
        e.attr_idx = 0x20;
        let clear = mode_al & 0x80 == 0;
        if mi.text {
            if clear {
                for i in (0..0x8000).step_by(2) {
                    e.planes[0][i] = 0x20;
                    e.planes[1][i] = 0x07;
                }
            }
            // load the 8x14 ROM font into map 0 of plane 2
            for c in 0..256 {
                for l in 0..32 {
                    e.planes[2][c * 32 + l] = if l < 14 { FONT14[c * 14 + l] } else { 0 };
                }
            }
        } else if clear {
            for p in 0..4 {
                e.planes[p].fill(0);
            }
        }
        bus.bda_write8(0x49, mode);
        bus.bda_write16(0x4A, mi.cols);
        bus.bda_write16(0x4C, mi.page_size);
        bus.bda_write16(0x4E, 0);
        for i in 0..8 {
            bus.bda_write16(0x50 + i * 2, 0);
        }
        bus.bda_write16(0x60, 0x0B0C);
        bus.bda_write8(0x62, 0);
        bus.bda_write16(0x63, if mode == 7 { 0x3B4 } else { 0x3D4 });
        bus.bda_write8(0x65, if mi.text { 0x29 } else { 0x1E });
        bus.bda_write8(0x66, 0x30);
        bus.bda_write8(0x84, mi.rows - 1);
        bus.bda_write8(0x85, mi.char_h);
        let mut info = bus.bda_read8(0x87) & 0x7F;
        if !clear {
            info |= 0x80;
        }
        bus.bda_write8(0x87, info);
        // equipment word video bits: EGA = 00 (80 col colour reported as 10 for mode 7 mono)
        let mut eq = bus.bda_read16(0x10) & !0x30;
        if mode == 7 {
            eq |= 0x30;
        }
        bus.bda_write16(0x10, eq);
        // graphics font pointer
        let font_off = if mi.char_h == 14 { OFF_FONT14 } else { OFF_FONT8 };
        Self::set_vec(bus, 0x43, ROM_SEG, font_off);
        Self::set_vec(bus, 0x1F, ROM_SEG, OFF_FONT8 + 1024);
        self.set_cursor_shape(bus, 0x06, 0x07);
        bus.bda_write16(0x60, 0x0607);
        self.update_cursor(bus, 0);
    }

    fn set_cursor_shape(&mut self, bus: &mut Bus, start: u8, end: u8) {
        let ch = bus.bda_read8(0x85);
        let (mut s, mut e) = (start, end);
        if start & 0x20 == 0 && ch > 8 && start <= 7 && end <= 7 {
            // CGA style cursor emulation
            if end >= 6 && start >= 6 {
                s = ch - 3;
                e = ch - 2;
            } else if start < end && end >= 6 {
                s = start.min(ch - 2);
                e = ch - 2;
            } else if start <= 2 && end <= 3 {
                e = end;
            } else {
                s = start * ch / 8;
                e = end * ch / 8;
            }
        }
        bus.ega.crtc[0x0A] = s & 0x3F;
        bus.ega.crtc[0x0B] = e;
    }

    fn update_cursor(&mut self, bus: &mut Bus, page: u8) {
        if page != bus.bda_read8(0x62) {
            return;
        }
        let pos = bus.bda_read16(0x50 + page as u32 * 2);
        let row = (pos >> 8) as u32;
        let col = (pos & 0xFF) as u32;
        let cols = bus.bda_read16(0x4A) as u32;
        let start = bus.bda_read16(0x4E) as u32 / 2;
        let loc = start + row * cols + col;
        bus.ega.crtc[0x0E] = (loc >> 8) as u8;
        bus.ega.crtc[0x0F] = loc as u8;
    }

    fn cursor(bus: &mut Bus, page: u8) -> (u32, u32) {
        let pos = bus.bda_read16(0x50 + (page & 7) as u32 * 2);
        ((pos >> 8) as u32, (pos & 0xFF) as u32)
    }

    fn set_cursor(&mut self, bus: &mut Bus, page: u8, row: u32, col: u32) {
        bus.bda_write16(0x50 + (page & 7) as u32 * 2, ((row as u16) << 8) | col as u16);
        self.update_cursor(bus, page);
    }

    fn font_ptr(bus: &mut Bus) -> u32 {
        let (s, o) = Self::get_vec(bus, 0x43);
        lin(s, o)
    }

    fn text_addr(bus: &mut Bus, page: u8, row: u32, col: u32) -> u32 {
        let mode = Self::vmode(bus);
        let cols = bus.bda_read16(0x4A) as u32;
        let psize = bus.bda_read16(0x4C) as u32;
        Self::vram_base(mode) + page as u32 * psize + (row * cols + col) * 2
    }

    /// Plot a graphics character cell.
    fn gfx_char(&mut self, bus: &mut Bus, page: u8, row: u32, col: u32, ch: u8, color: u8) {
        let mode = Self::vmode(bus);
        let cols = bus.bda_read16(0x4A) as u32;
        let chh = bus.bda_read8(0x85) as u32;
        let font = Self::font_ptr(bus);
        let fh = if chh == 0 { 8 } else { chh };
        let mut glyph = [0u8; 16];
        // Only the CGA-compatible modes 4-6 take characters 80h-FFh from the
        // INT 1Fh table; in the EGA modes the INT 43h table holds all 256
        // characters (programs like Sierra's AGI rely on that, and DISPLAY.SYS
        // may leave INT 1Fh pointing at its own table).
        if fh == 8 && ch >= 128 && matches!(mode, 4..=6) {
            let (s, o) = Self::get_vec(bus, 0x1F);
            let base = lin(s, o);
            for (i, g) in glyph.iter_mut().take(8).enumerate() {
                *g = bus.read8(base + (ch as u32 - 128) * 8 + i as u32);
            }
        } else {
            for (i, g) in glyph.iter_mut().take(fh as usize).enumerate() {
                *g = bus.read8(font + ch as u32 * fh + i as u32);
            }
        }
        let xor = color & 0x80 != 0;
        match mode {
            4 | 5 => {
                for (i, &g) in glyph.iter().take(8).enumerate() {
                    let y = row * 8 + i as u32;
                    let base = 0xB8000 + (y & 1) * 0x2000 + (y >> 1) * 80 + col * 2;
                    let mut word: u16 = 0;
                    for b in 0..8 {
                        if g & (0x80 >> b) != 0 {
                            word |= ((color & 3) as u16) << (14 - b * 2);
                        }
                    }
                    let hi = (word >> 8) as u8;
                    let lo = word as u8;
                    if xor {
                        let a = bus.read8(base) ^ hi;
                        let b2 = bus.read8(base + 1) ^ lo;
                        bus.write8(base, a);
                        bus.write8(base + 1, b2);
                    } else {
                        bus.write8(base, hi);
                        bus.write8(base + 1, lo);
                    }
                }
            }
            6 => {
                for (i, &g) in glyph.iter().take(8).enumerate() {
                    let y = row * 8 + i as u32;
                    let a = 0xB8000 + (y & 1) * 0x2000 + (y >> 1) * 80 + col;
                    let v = if color & 1 != 0 { g } else { 0 };
                    if xor {
                        let o = bus.read8(a);
                        bus.write8(a, o ^ v);
                    } else {
                        bus.write8(a, v);
                    }
                }
            }
            _ => {
                let psize = bus.bda_read16(0x4C) as usize;
                let e = &mut bus.ega;
                for (i, &g) in glyph.iter().take(fh as usize).enumerate() {
                    let off = page as usize * psize + (row as usize * fh as usize + i) * cols as usize + col as usize;
                    let off = off & 0xFFFF;
                    for p in 0..4 {
                        let bitv = if color & (1 << p) != 0 { g } else { 0 };
                        if xor {
                            e.planes[p][off] ^= bitv;
                        } else {
                            e.planes[p][off] = bitv;
                        }
                    }
                }
            }
        }
    }

    fn write_char(&mut self, bus: &mut Bus, page: u8, row: u32, col: u32, ch: u8, attr: Option<u8>) {
        let mode = Self::vmode(bus);
        if Self::is_text_mode(mode) {
            let a = Self::text_addr(bus, page, row, col);
            bus.write8(a, ch);
            if let Some(at) = attr {
                bus.write8(a + 1, at);
            }
        } else {
            self.gfx_char(bus, page, row, col, ch, attr.unwrap_or(0x0F));
        }
    }

    fn scroll(&mut self, bus: &mut Bus, up: bool, lines: u32, attr: u8, r1: u32, c1: u32, r2: u32, c2: u32) {
        let mode = Self::vmode(bus);
        let cols = bus.bda_read16(0x4A) as u32;
        let rows = bus.bda_read8(0x84) as u32 + 1;
        let r2 = r2.min(rows - 1);
        let c2 = c2.min(cols - 1);
        if r1 > r2 || c1 > c2 {
            return;
        }
        let height = r2 - r1 + 1;
        let n = if lines == 0 || lines > height { height } else { lines };
        let page = if Self::is_text_mode(mode) { bus.bda_read8(0x62) } else { 0 };
        if Self::is_text_mode(mode) {
            for i in 0..height {
                let dst_row = if up { r1 + i } else { r2 - i };
                let src_row = if up { dst_row + n } else { dst_row.wrapping_sub(n) };
                let in_range = if up { src_row <= r2 } else { src_row >= r1 && src_row <= r2 && dst_row >= n };
                for c in c1..=c2 {
                    let d = Self::text_addr(bus, page, dst_row, c);
                    if in_range && n < height {
                        let s = Self::text_addr(bus, page, src_row, c);
                        let ch = bus.read8(s);
                        let at = bus.read8(s + 1);
                        bus.write8(d, ch);
                        bus.write8(d + 1, at);
                    } else {
                        bus.write8(d, 0x20);
                        bus.write8(d + 1, attr);
                    }
                }
            }
            return;
        }
        // graphics modes: move pixel rows
        let chh = if mode >= 0x0F { bus.bda_read8(0x85).max(8) as u32 } else { 8 };
        match mode {
            4..=6 => {
                let bpc = if mode == 6 { 1 } else { 2 };
                for i in 0..height {
                    let dst_row = if up { r1 + i } else { r2 - i };
                    let src_row = if up { dst_row + n } else { dst_row.wrapping_sub(n) };
                    let valid = n < height && if up { src_row <= r2 } else { src_row >= r1 && dst_row >= n };
                    for l in 0..8 {
                        let yd = dst_row * 8 + l;
                        let ys = src_row.wrapping_mul(8) + l;
                        for x in c1 * bpc..(c2 + 1) * bpc {
                            let ad = 0xB8000 + (yd & 1) * 0x2000 + (yd >> 1) * 80 + x;
                            let v = if valid {
                                let as_ = 0xB8000 + (ys & 1) * 0x2000 + (ys >> 1) * 80 + x;
                                bus.read8(as_)
                            } else if mode == 6 {
                                if attr & 1 != 0 { 0xFF } else { 0 }
                            } else {
                                let c = attr & 3;
                                c | c << 2 | c << 4 | c << 6
                            };
                            bus.write8(ad, v);
                        }
                    }
                }
            }
            _ => {
                let e = &mut bus.ega;
                for i in 0..height {
                    let dst_row = if up { r1 + i } else { r2 - i };
                    let src_row = if up { dst_row + n } else { dst_row.wrapping_sub(n) };
                    let valid = n < height && if up { src_row <= r2 } else { src_row >= r1 && dst_row >= n };
                    for l in 0..chh {
                        let yd = dst_row * chh + l;
                        let ys = src_row.wrapping_mul(chh) + l;
                        for x in c1..=c2 {
                            let ad = ((yd * cols + x) & 0xFFFF) as usize;
                            for p in 0..4 {
                                e.planes[p][ad] = if valid {
                                    e.planes[p][((ys * cols + x) & 0xFFFF) as usize]
                                } else if attr & (1 << p) != 0 {
                                    0xFF
                                } else {
                                    0
                                };
                            }
                        }
                    }
                }
            }
        }
    }

    fn beep(&mut self, bus: &mut Bus) {
        bus.io_write8(0x43, 0xB6);
        bus.io_write8(0x42, 0x33);
        bus.io_write8(0x42, 0x05);
        bus.io_write8(0x61, bus.port61 | 3);
        self.beep_off_at = Some(bus.now + bus.cpu_hz / 5);
    }

    pub fn teletype(&mut self, bus: &mut Bus, ch: u8, attr: u8) {
        let page = bus.bda_read8(0x62);
        let mode = Self::vmode(bus);
        let page = if Self::is_text_mode(mode) { page } else { 0 };
        let (mut row, mut col) = Self::cursor(bus, page);
        let cols = bus.bda_read16(0x4A) as u32;
        let rows = bus.bda_read8(0x84) as u32 + 1;
        match ch {
            7 => self.beep(bus),
            8 => col = col.saturating_sub(1),
            10 => row += 1,
            13 => col = 0,
            _ => {
                let a = if Self::is_text_mode(mode) { None } else { Some(attr) };
                self.write_char(bus, page, row, col, ch, a);
                col += 1;
                if col >= cols {
                    col = 0;
                    row += 1;
                }
            }
        }
        if row >= rows {
            row = rows - 1;
            let fill = if Self::is_text_mode(mode) {
                let a = Self::text_addr(bus, page, row, cols - 1);
                bus.read8(a + 1)
            } else {
                0
            };
            self.scroll(bus, true, 1, fill, 0, 0, rows - 1, cols - 1);
        }
        self.set_cursor(bus, page, row, col);
    }

    fn put_pixel(bus: &mut Bus, x: u32, y: u32, color: u8, page: u8) {
        let mode = Self::vmode(bus);
        let cols = bus.bda_read16(0x4A) as u32;
        match mode {
            4 | 5 => {
                let a = 0xB8000 + (y & 1) * 0x2000 + (y >> 1) * 80 + x / 4;
                let sh = 6 - (x & 3) * 2;
                let mut v = bus.read8(a);
                if color & 0x80 != 0 {
                    v ^= (color & 3) << sh;
                } else {
                    v = (v & !(3 << sh)) | ((color & 3) << sh);
                }
                bus.write8(a, v);
            }
            6 => {
                let a = 0xB8000 + (y & 1) * 0x2000 + (y >> 1) * 80 + x / 8;
                let bit = 0x80 >> (x & 7);
                let mut v = bus.read8(a);
                if color & 0x80 != 0 {
                    if color & 1 != 0 {
                        v ^= bit;
                    }
                } else if color & 1 != 0 {
                    v |= bit;
                } else {
                    v &= !bit;
                }
                bus.write8(a, v);
            }
            0x0D..=0x10 => {
                let psize = bus.bda_read16(0x4C) as u32;
                let off = ((page as u32 * psize + y * cols + x / 8) & 0xFFFF) as usize;
                let bit = 0x80u8 >> (x & 7);
                for p in 0..4 {
                    let on = color & (1 << p) != 0;
                    let pl = &mut bus.ega.planes[p][off];
                    if color & 0x80 != 0 {
                        if on {
                            *pl ^= bit;
                        }
                    } else if on {
                        *pl |= bit;
                    } else {
                        *pl &= !bit;
                    }
                }
            }
            _ => {}
        }
    }

    fn get_pixel(bus: &mut Bus, x: u32, y: u32, page: u8) -> u8 {
        let mode = Self::vmode(bus);
        let cols = bus.bda_read16(0x4A) as u32;
        match mode {
            4 | 5 => {
                let a = 0xB8000 + (y & 1) * 0x2000 + (y >> 1) * 80 + x / 4;
                (bus.read8(a) >> (6 - (x & 3) * 2)) & 3
            }
            6 => {
                let a = 0xB8000 + (y & 1) * 0x2000 + (y >> 1) * 80 + x / 8;
                (bus.read8(a) >> (7 - (x & 7))) & 1
            }
            0x0D..=0x10 => {
                let psize = bus.bda_read16(0x4C) as u32;
                let off = ((page as u32 * psize + y * cols + x / 8) & 0xFFFF) as usize;
                let sh = 7 - (x & 7);
                let mut v = 0;
                for p in 0..4 {
                    v |= ((bus.ega.planes[p][off] >> sh) & 1) << p;
                }
                v
            }
            _ => 0,
        }
    }

    fn load_font(bus: &mut Bus, src: &[u8], height: usize, first: usize, count: usize, block: u8) {
        let map = ((block & 3) as usize) * 0x4000;
        for c in 0..count {
            let code = first + c;
            if code > 255 {
                break;
            }
            for l in 0..32 {
                bus.ega.planes[2][(map + code * 32 + l) & 0xFFFF] = if l < height { src[c * height + l] } else { 0 };
            }
        }
    }

    fn recalc_text_rows(&mut self, bus: &mut Bus, height: u8) {
        let lines = bus.ega.vdisp_lines();
        let rows = (lines / height as u32).max(1);
        bus.ega.crtc[0x09] = (bus.ega.crtc[0x09] & 0xE0) | (height - 1);
        bus.bda_write8(0x85, height);
        bus.bda_write8(0x84, (rows - 1) as u8);
        let cols = bus.bda_read16(0x4A);
        bus.bda_write16(0x4C, ((rows as u16 * cols * 2) + 255) & !255);
        bus.ega.crtc[0x0A] = height.saturating_sub(2);
        bus.ega.crtc[0x0B] = height.saturating_sub(1);
        bus.ega.crtc[0x14] = height - 1;
    }

    fn int10(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let ah = cpu.ah();
        let al = cpu.al();
        if bus.trace_int10 && (ah != 0x0E || Self::vmode(bus) >= 4) {
            let (s43, o43) = Self::get_vec(bus, 0x43);
            let (s1f, o1f) = Self::get_vec(bus, 0x1F);
            eprintln!(
                "int10 {:04X}:{:04X} ax={:04X} bx={:04X} cx={:04X} dx={:04X} es={:04X} bp={:04X} mode={:02X} i43={:04X}:{:04X} i1f={:04X}:{:04X}",
                cpu.sregs[CS].sel, cpu.ip, cpu.regs[AX], cpu.regs[BX], cpu.regs[CX], cpu.regs[DX],
                cpu.sregs[ES].sel, cpu.regs[BP], Self::vmode(bus), s43, o43, s1f, o1f
            );
        }
        match ah {
            0x00 => self.set_mode(bus, al),
            0x01 => {
                let (s, e) = (cpu.ch(), cpu.cl());
                bus.bda_write16(0x60, ((s as u16) << 8) | e as u16);
                self.set_cursor_shape(bus, s, e);
            }
            0x02 => {
                let page = cpu.bh() & 7;
                self.set_cursor(bus, page, cpu.dh() as u32, cpu.dl() as u32);
            }
            0x03 => {
                let page = cpu.bh() & 7;
                let (r, c) = Self::cursor(bus, page);
                cpu.regs[DX] = ((r as u16) << 8) | c as u16;
                cpu.regs[CX] = bus.bda_read16(0x60);
            }
            0x04 => cpu.set_ah(0), // light pen not triggered
            0x05 => {
                let page = al & 7;
                let psize = bus.bda_read16(0x4C) as u32;
                let start = page as u32 * psize;
                bus.bda_write8(0x62, page);
                bus.bda_write16(0x4E, start as u16);
                let mode = Self::vmode(bus);
                let crtc_start = if Self::is_text_mode(mode) { start / 2 } else { start };
                bus.ega.crtc[0x0C] = (crtc_start >> 8) as u8;
                bus.ega.crtc[0x0D] = crtc_start as u8;
                self.update_cursor(bus, page);
            }
            0x06 | 0x07 => {
                let (r1, c1, r2, c2) = (cpu.ch() as u32, cpu.cl() as u32, cpu.dh() as u32, cpu.dl() as u32);
                self.scroll(bus, ah == 0x06, al as u32, cpu.bh(), r1, c1, r2, c2);
            }
            0x08 => {
                let page = cpu.bh() & 7;
                let (r, c) = Self::cursor(bus, page);
                let mode = Self::vmode(bus);
                if Self::is_text_mode(mode) {
                    let a = Self::text_addr(bus, page, r, c);
                    let ch = bus.read8(a);
                    let at = bus.read8(a + 1);
                    cpu.regs[AX] = ((at as u16) << 8) | ch as u16;
                } else {
                    cpu.regs[AX] = 0;
                }
            }
            0x09 | 0x0A => {
                let mode = Self::vmode(bus);
                let page = if Self::is_text_mode(mode) { cpu.bh() & 7 } else { cpu.bh() & 7 };
                let (r, c) = Self::cursor(bus, page);
                let cols = bus.bda_read16(0x4A) as u32;
                let count = cpu.regs[CX] as u32;
                let attr = if ah == 0x09 || !Self::is_text_mode(mode) { Some(cpu.bl()) } else { None };
                let mut row = r;
                let mut col = c;
                for _ in 0..count.min(4000) {
                    self.write_char(bus, page, row, col, al, attr);
                    col += 1;
                    if col >= cols {
                        col = 0;
                        row += 1;
                        if row > bus.bda_read8(0x84) as u32 {
                            break;
                        }
                    }
                }
            }
            0x0B => {
                let bh = cpu.bh();
                let bl = cpu.bl();
                if bh == 0 {
                    // background / border
                    let c = (bl & 0x07) | ((bl & 0x10) >> 1);
                    let c6 = (c & 7) | if c & 8 != 0 { 0x10 } else { 0 };
                    bus.ega.attr[0x11] = c6;
                    let mode = Self::vmode(bus);
                    if !Self::is_text_mode(mode) {
                        bus.ega.attr[0] = c6;
                    }
                    if matches!(mode, 4 | 5) {
                        let pal = bus.bda_read8(0x66) & 0x20;
                        let inten = if bl & 0x10 != 0 { 0x10 } else { 0 };
                        let base = if pal != 0 { [3u8, 5, 7] } else { [2, 4, 6] };
                        for i in 0..3 {
                            bus.ega.attr[i + 1] = base[i] | inten;
                        }
                    }
                    let v = (bus.bda_read8(0x66) & 0xE0) | (bl & 0x1F);
                    bus.bda_write8(0x66, v);
                } else {
                    let pal = bl & 1;
                    let inten = bus.bda_read8(0x66) & 0x10;
                    let base = if pal != 0 { [3u8, 5, 7] } else { [2, 4, 6] };
                    for i in 0..3 {
                        bus.ega.attr[i + 1] = base[i] | inten;
                    }
                    let v = (bus.bda_read8(0x66) & !0x20) | (pal << 5);
                    bus.bda_write8(0x66, v);
                }
            }
            0x0C => Self::put_pixel(bus, cpu.regs[CX] as u32, cpu.regs[DX] as u32, al, cpu.bh()),
            0x0D => {
                let v = Self::get_pixel(bus, cpu.regs[CX] as u32, cpu.regs[DX] as u32, cpu.bh());
                cpu.set_al(v);
            }
            0x0E => {
                let at = cpu.bl();
                self.teletype(bus, al, at);
            }
            0x0F => {
                let mode = bus.bda_read8(0x49) | (bus.bda_read8(0x87) & 0x80);
                cpu.set_al(mode);
                let cols = bus.bda_read16(0x4A) as u8;
                cpu.set_ah(cols);
                let page = bus.bda_read8(0x62);
                cpu.regs[BX] = (cpu.regs[BX] & 0x00FF) | ((page as u16) << 8);
            }
            0x10 => match al {
                0x00 => {
                    let i = (cpu.bl() & 0x1F) as usize;
                    if i < 16 {
                        bus.ega.attr[i] = cpu.bh() & 0x3F;
                    }
                }
                0x01 => bus.ega.attr[0x11] = cpu.bh(),
                0x02 => {
                    let a = lin(cpu.sregs[ES].sel, cpu.regs[DX]);
                    for i in 0..16 {
                        bus.ega.attr[i] = bus.read8(a + i as u32) & 0x3F;
                    }
                    bus.ega.attr[0x11] = bus.read8(a + 16);
                }
                0x03 => {
                    if cpu.bl() == 0 {
                        bus.ega.attr[0x10] &= !0x08;
                        let v = bus.bda_read8(0x65) & !0x20;
                        bus.bda_write8(0x65, v);
                    } else {
                        bus.ega.attr[0x10] |= 0x08;
                        let v = bus.bda_read8(0x65) | 0x20;
                        bus.bda_write8(0x65, v);
                    }
                }
                _ => {}
            },
            0x11 => self.int10_font(cpu, bus),
            0x12 => match cpu.bl() {
                0x10 => {
                    cpu.regs[BX] = 0x0003; // colour, 256K
                    cpu.regs[CX] = 0x0009; // no feature bits, switches = enhanced colour display
                }
                0x20 => {}
                _ => {}
            },
            0x13 => {
                let page = cpu.bh() & 7;
                let mut row = cpu.dh() as u32;
                let mut col = cpu.dl() as u32;
                let mut a = lin(cpu.sregs[ES].sel, cpu.regs[BP]);
                let cols = bus.bda_read16(0x4A) as u32;
                let rows = bus.bda_read8(0x84) as u32 + 1;
                let (sr, sc) = Self::cursor(bus, page);
                let mut attr = cpu.bl();
                for _ in 0..cpu.regs[CX] {
                    let ch = bus.read8(a);
                    a += 1;
                    if al & 2 != 0 {
                        attr = bus.read8(a);
                        a += 1;
                    }
                    match ch {
                        7 | 8 | 10 | 13 => {
                            self.set_cursor(bus, page, row, col);
                            self.teletype(bus, ch, attr);
                            let (r, c) = Self::cursor(bus, page);
                            row = r;
                            col = c;
                        }
                        _ => {
                            self.write_char(bus, page, row, col, ch, Some(attr));
                            col += 1;
                            if col >= cols {
                                col = 0;
                                row += 1;
                                if row >= rows {
                                    self.scroll(bus, true, 1, 0x07, 0, 0, rows - 1, cols - 1);
                                    row = rows - 1;
                                }
                            }
                        }
                    }
                }
                if al & 1 != 0 {
                    self.set_cursor(bus, page, row, col);
                } else {
                    self.set_cursor(bus, page, sr, sc);
                }
            }
            0x1A => {} // VGA display combination: not supported by EGA
            0xFE => {} // TopView: no change
            _ => {}
        }
    }

    fn int10_font(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let al = cpu.al();
        match al {
            0x00 | 0x10 => {
                let h = cpu.bh() as usize;
                let count = cpu.regs[CX] as usize;
                let a = lin(cpu.sregs[ES].sel, cpu.regs[BP]);
                let mut buf = vec![0u8; h * count];
                for (i, b) in buf.iter_mut().enumerate() {
                    *b = bus.read8(a + i as u32);
                }
                Self::load_font(bus, &buf, h, cpu.regs[DX] as usize, count, cpu.bl());
                if al == 0x10 && h > 0 {
                    self.recalc_text_rows(bus, h as u8);
                }
            }
            0x01 | 0x11 => {
                Self::load_font(bus, FONT14, 14, 0, 256, cpu.bl());
                if al == 0x11 {
                    self.recalc_text_rows(bus, 14);
                }
            }
            0x02 | 0x12 => {
                Self::load_font(bus, FONT8, 8, 0, 256, cpu.bl());
                if al == 0x12 {
                    self.recalc_text_rows(bus, 8);
                }
            }
            0x03 => bus.ega.seq[3] = cpu.bl(),
            0x20 => Self::set_vec(bus, 0x1F, cpu.sregs[ES].sel, cpu.regs[BP]),
            0x21 | 0x22 | 0x23 => {
                let (seg, off, h) = match al {
                    0x21 => (cpu.sregs[ES].sel, cpu.regs[BP], cpu.regs[CX] as u8),
                    0x22 => (ROM_SEG, OFF_FONT14, 14),
                    _ => (ROM_SEG, OFF_FONT8, 8),
                };
                Self::set_vec(bus, 0x43, seg, off);
                bus.bda_write8(0x85, h);
                let rows = match cpu.bl() {
                    0 => cpu.dl(),
                    1 => 14,
                    3 => 43,
                    _ => 25,
                };
                bus.bda_write8(0x84, rows.saturating_sub(1));
            }
            0x30 => {
                let (seg, off) = match cpu.bh() {
                    0 => Self::get_vec(bus, 0x1F),
                    1 => Self::get_vec(bus, 0x43),
                    2 | 5 | 6 | 7 => (ROM_SEG, OFF_FONT14),
                    3 => (ROM_SEG, OFF_FONT8),
                    4 => (ROM_SEG, OFF_FONT8 + 1024),
                    _ => (ROM_SEG, OFF_FONT14),
                };
                cpu.set_sreg_real(ES, seg);
                cpu.regs[BP] = off;
                cpu.regs[CX] = bus.bda_read8(0x85) as u16;
                let rows = bus.bda_read8(0x84);
                cpu.regs[DX] = (cpu.regs[DX] & 0xFF00) | rows as u16;
            }
            _ => {}
        }
    }

    /// Print a string through the teletype service (used by POST).
    pub fn print(&mut self, bus: &mut Bus, s: &str, attr: u8) {
        for ch in s.bytes() {
            self.teletype_attr(bus, ch, attr);
        }
    }

    /// Teletype that also sets the attribute in text modes.
    pub fn teletype_attr(&mut self, bus: &mut Bus, ch: u8, attr: u8) {
        if ch >= 32 {
            let page = bus.bda_read8(0x62);
            let (r, c) = Self::cursor(bus, page);
            let a = Self::text_addr(bus, page, r, c);
            bus.write8(a + 1, attr);
        }
        self.teletype(bus, ch, attr);
    }

    pub fn put_text(&mut self, bus: &mut Bus, row: u32, col: u32, s: &str, attr: u8) {
        for (i, ch) in s.chars().enumerate() {
            self.write_char(bus, 0, row, col + i as u32, ch as u32 as u8, Some(attr));
        }
    }

    pub fn goto(&mut self, bus: &mut Bus, row: u32, col: u32) {
        self.set_cursor(bus, 0, row, col);
    }

    // ---------------------------------------------------------------- disks
    fn disk_status_set(bus: &mut Bus, drive: u8, status: u8) {
        if drive & 0x80 != 0 {
            bus.bda_write8(0x74, status);
        } else {
            bus.bda_write8(0x41, status);
        }
    }

    fn drive_type(bus: &Bus, d: usize) -> u8 {
        // A: = 5.25" 1.2 MB, B: = 3.5" 1.44 MB
        let _ = bus;
        if d == 0 { 2 } else { 4 }
    }

    /// Time a disk operation should take (authentic speed), in cycles.
    fn disk_delay(&mut self, bus: &mut Bus, drive: u8, cyl: u32, count: u32, write: bool) -> u64 {
        let hz = bus.cpu_hz as f64;
        let idx = if drive & 0x80 != 0 { 2 + (drive & 1) as usize } else { (drive & 1) as usize };
        let dist = (cyl as i64 - self.last_cyl[idx] as i64).unsigned_abs() as u32;
        self.last_cyl[idx] = cyl;
        let ms;
        if drive & 0x80 == 0 {
            let d = (drive & 1) as usize;
            let spt = bus.floppy[d].as_ref().map(|x| x.spt).unwrap_or(18).max(1);
            let rpm = if d == 0 { 360.0 } else { 300.0 };
            let rev_ms = 60_000.0 / rpm;
            let mut t = 0.0;
            // motor spin up
            let motor_on = bus.bda_read8(0x3F) & (1 << d) != 0;
            if !motor_on {
                t += 400.0;
            }
            let mo = (bus.bda_read8(0x3F) & 0xF0) | (1 << d);
            bus.bda_write8(0x3F, mo);
            bus.bda_write8(0x40, 37); // ~2 seconds
            bus.sfx.floppy_motor[d] = true;
            if dist > 0 {
                t += dist as f64 * if d == 0 { 6.0 } else { 3.0 } + 15.0;
                bus.sfx.floppy_seek(dist);
            }
            t += rev_ms / 2.0 + count as f64 * rev_ms / spt as f64;
            if write {
                t += rev_ms / 2.0;
            }
            bus.sfx.floppy_read();
            bus.led_floppy[d] = 30;
            ms = t;
        } else {
            let mut t = 0.0;
            if dist > 0 {
                t += 6.0 + 22.0 * ((dist as f64) / 977.0).sqrt();
            }
            if dist > 0 || count > 2 {
                bus.sfx.hdd_seek(dist);
            }
            t += 8.3 + count as f64 * 1.0;
            bus.led_hdd = 8;
            ms = if drive & 1 == 1 { t * 0.5 } else { t };
        }
        if !self.authentic_disk || bus.turbo {
            return 0;
        }
        (ms / 1000.0 * hz) as u64
    }

    fn int13(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let ah = cpu.ah();
        let dl = cpu.dl();
        let is_hd = dl & 0x80 != 0;
        let unit = (dl & 0x7F) as usize;
        let present = if is_hd { unit < 2 && bus.hdd[unit].is_some() } else { unit < 2 };
        let debug = std::env::var_os("P3230_INT13_DEBUG").is_some();
        if debug {
            eprintln!("int13 ax={:04X} bx={:04X} cx={:04X} dx={:04X} es={:04X}", cpu.regs[0], cpu.regs[3], cpu.regs[1], cpu.regs[2], cpu.sregs[0].sel);
        }
        let finish = move |cpu: &mut Cpu, bus: &mut Bus, status: u8| {
            if debug && status != 0 {
                eprintln!("int13   -> status {:02X}", status);
            }
            cpu.set_ah(status);
            cpu.set_flag(CF, status != 0);
            Self::disk_status_set(bus, dl, status);
        };
        if !present && ah != 0x00 && ah != 0x01 {
            if !is_hd && ah == 0x08 {
                // unknown unit: return 0 drives
            }
            finish(cpu, bus, if is_hd { 0x01 } else { 0x80 });
            if is_hd && ah == 0x15 {
                cpu.set_ah(0);
                cpu.set_flag(CF, false);
            }
            return;
        }
        match ah {
            0x00 | 0x0D => {
                if is_hd {
                    self.last_cyl[2 + (unit & 1)] = 0;
                } else if unit < 2 {
                    self.last_cyl[unit] = 0;
                }
                finish(cpu, bus, 0)
            }
            0x01 => {
                let st = if is_hd { bus.bda_read8(0x74) } else { bus.bda_read8(0x41) };
                cpu.set_al(st);
                cpu.set_ah(st);
                cpu.set_flag(CF, st != 0);
            }
            0x02 | 0x03 | 0x04 => {
                let count = cpu.al() as u32;
                let cyl = cpu.ch() as u32 | ((cpu.cl() as u32 & 0xC0) << 2);
                let sec = (cpu.cl() & 0x3F) as u32;
                let head = cpu.dh() as u32;
                // floppy change line
                if !is_hd {
                    if bus.floppy[unit].is_none() {
                        cpu.set_al(0);
                        finish(cpu, bus, 0x80);
                        return;
                    }
                    if bus.floppy_changed[unit] {
                        bus.floppy_changed[unit] = false;
                        cpu.set_al(0);
                        finish(cpu, bus, 0x06);
                        return;
                    }
                }
                // authentic timing: first call schedules, second performs
                match self.take_pending_done(bus.now) {
                    None => {
                        let d = self.disk_delay(bus, dl, cyl, count, ah == 0x03);
                        if d > 0 {
                            let t = bus.now + d;
                            self.wait(cpu, bus, 0x13, Some(t));
                            return;
                        }
                    }
                    Some(false) => {
                        self.wait(cpu, bus, 0x13, None);
                        return;
                    }
                    Some(true) => {}
                }
                let disk = if is_hd { bus.hdd[unit].as_mut() } else { bus.floppy[unit].as_mut() };
                let Some(disk) = disk else {
                    finish(cpu, bus, 0x80);
                    return;
                };
                if count == 0 {
                    finish(cpu, bus, 0x01);
                    return;
                }
                let Some(lba) = disk.chs_to_lba(cyl, head, sec) else {
                    cpu.set_al(0);
                    finish(cpu, bus, 0x04);
                    return;
                };
                let total = disk.sectors();
                let n = count.min(total - lba);
                let mut buf = vec![0u8; n as usize * 512];
                let mut status = 0u8;
                let mut done = n;
                let ptr = lin(cpu.sregs[ES].sel, cpu.regs[BX]);
                match ah {
                    0x02 => {
                        if !disk.read(lba, &mut buf) {
                            status = 0x04;
                            done = 0;
                        }
                    }
                    0x03 => {
                        if disk.readonly {
                            status = 0x03;
                            done = 0;
                        } else {
                            for (i, b) in buf.iter_mut().enumerate() {
                                *b = bus.read8(ptr.wrapping_add(i as u32));
                            }
                            let disk = if is_hd { bus.hdd[unit].as_mut() } else { bus.floppy[unit].as_mut() };
                            if !disk.map(|d| d.write(lba, &buf)).unwrap_or(false) {
                                status = 0x04;
                                done = 0;
                            }
                        }
                    }
                    _ => {}
                }
                if ah == 0x02 && status == 0 {
                    for (i, b) in buf.iter().enumerate() {
                        bus.write8(ptr.wrapping_add(i as u32), *b);
                    }
                }
                if n < count && status == 0 {
                    status = 0x04;
                }
                cpu.set_al(done as u8);
                finish(cpu, bus, status);
            }
            0x05 => {
                // format track
                if !is_hd {
                    if bus.floppy[unit].is_none() {
                        finish(cpu, bus, 0x80);
                        return;
                    }
                    let cyl = cpu.ch() as u32;
                    let head = cpu.dh() as u32;
                    match self.take_pending_done(bus.now) {
                        None => {
                            let d = self.disk_delay(bus, dl, cyl, 18, true);
                            if d > 0 {
                                let t = bus.now + d;
                                self.wait(cpu, bus, 0x13, Some(t));
                                return;
                            }
                        }
                        Some(false) => {
                            self.wait(cpu, bus, 0x13, None);
                            return;
                        }
                        Some(true) => {}
                    }
                    let d = bus.floppy[unit].as_mut().unwrap();
                    if d.readonly {
                        finish(cpu, bus, 0x03);
                        return;
                    }
                    let spt = d.spt;
                    if let Some(lba) = d.chs_to_lba(cyl, head, 1) {
                        let buf = vec![0xF6u8; spt as usize * 512];
                        d.write(lba, &buf);
                    }
                }
                finish(cpu, bus, 0)
            }
            0x08 => {
                if is_hd {
                    let d = bus.hdd[unit].as_ref().unwrap();
                    let maxc = d.cyls.saturating_sub(1).min(1023);
                    let n = bus.hdd.iter().filter(|x| x.is_some()).count() as u16;
                    cpu.regs[CX] = (((maxc & 0xFF) as u16) << 8) | (((maxc >> 2) & 0xC0) as u16) | (d.spt as u16 & 0x3F);
                    cpu.regs[DX] = (((d.heads - 1) as u16) << 8) | n;
                } else {
                    let t = Self::drive_type(bus, unit);
                    let (c, h, s) = match t {
                        2 => (80u16, 2u16, 15u16),
                        _ => (80, 2, 18),
                    };
                    cpu.regs[BX] = (cpu.regs[BX] & 0xFF00) | t as u16;
                    cpu.regs[CX] = ((c - 1) << 8) | s;
                    cpu.regs[DX] = ((h - 1) << 8) | 2;
                    cpu.set_sreg_real(ES, ROM_SEG);
                    cpu.regs[DI] = OFF_FDPT;
                    cpu.set_ah(0);
                    cpu.set_flag(CF, false);
                    return;
                }
                finish(cpu, bus, 0)
            }
            0x09 | 0x0C | 0x10 | 0x11 | 0x14 | 0x0A | 0x0B => finish(cpu, bus, 0),
            0x15 => {
                if is_hd {
                    let s = bus.hdd[unit].as_ref().map(|d| d.cyls * d.heads * d.spt).unwrap_or(0);
                    cpu.regs[CX] = (s >> 16) as u16;
                    cpu.regs[DX] = s as u16;
                    cpu.set_ah(3);
                } else {
                    cpu.set_ah(2);
                }
                cpu.set_flag(CF, false);
            }
            0x16 => {
                if is_hd {
                    finish(cpu, bus, 0x01);
                } else if bus.floppy_changed[unit] || bus.floppy[unit].is_none() {
                    if bus.floppy[unit].is_some() {
                        bus.floppy_changed[unit] = false;
                    }
                    cpu.set_ah(0x06);
                    cpu.set_flag(CF, true);
                } else {
                    cpu.set_ah(0);
                    cpu.set_flag(CF, false);
                }
            }
            0x17 => finish(cpu, bus, 0),
            0x18 => {
                cpu.set_sreg_real(ES, ROM_SEG);
                cpu.regs[DI] = OFF_FDPT;
                finish(cpu, bus, 0)
            }
            _ => finish(cpu, bus, 0x01),
        }
    }

    // ---------------------------------------------------------------- INT 15
    fn int15(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let ah = cpu.ah();
        let unsupported = |cpu: &mut Cpu| {
            cpu.set_ah(0x86);
            cpu.set_flag(CF, true);
        };
        match ah {
            0x4F => cpu.set_flag(CF, true),
            0x80 | 0x81 | 0x82 | 0x85 | 0x90 | 0x91 => {
                cpu.set_ah(0);
                cpu.set_flag(CF, false);
            }
            0x86 => {
                let us = ((cpu.regs[CX] as u64) << 16) | cpu.regs[DX] as u64;
                match self.take_pending_done(bus.now) {
                    None => {
                        let t = bus.now + us * bus.cpu_hz / 1_000_000;
                        self.wait(cpu, bus, 0x15, Some(t));
                        return;
                    }
                    Some(false) => {
                        self.wait(cpu, bus, 0x15, None);
                        return;
                    }
                    Some(true) => {}
                }
                cpu.set_ah(0);
                cpu.set_flag(CF, false);
            }
            0x87 => {
                let gdt = lin(cpu.sregs[ES].sel, cpu.regs[SI]);
                let words = cpu.regs[CX] as u32;
                let rd24 = |bus: &mut Bus, a: u32| bus.read8(a) as u32 | (bus.read8(a + 1) as u32) << 8 | (bus.read8(a + 2) as u32) << 16;
                let src = rd24(bus, gdt + 0x12);
                let dst = rd24(bus, gdt + 0x1A);
                for i in 0..words * 2 {
                    let v = bus.read_phys(src + i);
                    bus.write_phys(dst + i, v);
                }
                cpu.set_ah(0);
                cpu.set_flag(CF, false);
                cpu.set_flag(ZF, true);
            }
            0x88 => {
                cpu.regs[AX] = EXT_KB as u16;
                cpu.set_flag(CF, false);
            }
            0xC0 => {
                cpu.set_sreg_real(ES, ROM_SEG);
                cpu.regs[BX] = OFF_CFG;
                cpu.set_ah(0);
                cpu.set_flag(CF, false);
            }
            _ => unsupported(cpu),
        }
    }

    fn int17(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        match cpu.ah() {
            0x00 => {
                bus.io_write8(0x378, cpu.al());
                cpu.set_ah(0x90);
            }
            _ => cpu.set_ah(0x90),
        }
    }

    // ---------------------------------------------------------------- INT 1A
    fn int1a(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let bcd_read = |bus: &mut Bus, idx: u8| -> u8 {
            bus.cmos.write_index(idx);
            bus.cmos.read_data()
        };
        match cpu.ah() {
            0x00 => {
                cpu.regs[CX] = bus.bda_read16(0x6E);
                cpu.regs[DX] = bus.bda_read16(0x6C);
                let f = bus.bda_read8(0x70);
                cpu.set_al(f);
                bus.bda_write8(0x70, 0);
            }
            0x01 => {
                bus.bda_write16(0x6E, cpu.regs[CX]);
                bus.bda_write16(0x6C, cpu.regs[DX]);
                bus.bda_write8(0x70, 0);
            }
            0x02 => {
                let h = bcd_read(bus, 4);
                let m = bcd_read(bus, 2);
                let s = bcd_read(bus, 0);
                cpu.regs[CX] = ((h as u16) << 8) | m as u16;
                cpu.regs[DX] = (s as u16) << 8;
                cpu.set_flag(CF, false);
            }
            0x03 => {
                for (idx, v) in [(4u8, cpu.ch()), (2, cpu.cl()), (0, cpu.dh())] {
                    bus.cmos.write_index(idx);
                    bus.cmos.write_data(v);
                }
                cpu.set_flag(CF, false);
            }
            0x04 => {
                let c = bcd_read(bus, 0x32);
                let y = bcd_read(bus, 9);
                let m = bcd_read(bus, 8);
                let d = bcd_read(bus, 7);
                cpu.regs[CX] = ((c as u16) << 8) | y as u16;
                cpu.regs[DX] = ((m as u16) << 8) | d as u16;
                cpu.set_flag(CF, false);
            }
            0x05 => {
                for (idx, v) in [(9u8, cpu.cl()), (8, cpu.dh()), (7, cpu.dl())] {
                    bus.cmos.write_index(idx);
                    bus.cmos.write_data(v);
                }
                cpu.set_flag(CF, false);
            }
            _ => cpu.set_flag(CF, true),
        }
    }

    // ---------------------------------------------------------------- boot
    fn int18(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        match self.take_pending_done(u64::MAX) {
            Some(_) => {}
            None => {
                self.print(bus, "\r\nNo boot device available.\r\n", 0x07);
                self.print(bus, "Insert a system diskette in drive A: and press any key\r\n", 0x07);
                self.pending = Some(Pending { target: 0 });
                // wait for a key
                let start = bus.bda_read16(0x80);
                bus.bda_write16(0x1A, start);
                bus.bda_write16(0x1C, start);
            }
        }
        let head = bus.bda_read16(0x1A);
        let tail = bus.bda_read16(0x1C);
        if head == tail {
            self.pending = Some(Pending { target: 0 });
            self.wait(cpu, bus, 0x18, None);
            return;
        }
        self.pending = None;
        bus.bda_write16(0x1A, tail);
        // retry the bootstrap
        cpu.set_sreg_real(CS, ROM_SEG);
        cpu.ip = OFF_BOOT;
    }

    fn int19(&mut self, cpu: &mut Cpu, bus: &mut Bus) {
        let mut sector = vec![0u8; 512];
        let mut boot_drive = None;
        if let Some(d) = bus.floppy[0].as_mut()
            && d.read(0, &mut sector)
        {
            boot_drive = Some(0x00u8);
            bus.floppy_changed[0] = false;
            bus.sfx.floppy_motor[0] = true;
            bus.sfx.floppy_seek(1);
            bus.led_floppy[0] = 40;
            bus.bda_write8(0x40, 37);
            bus.bda_write8(0x3F, 1);
        }
        if boot_drive.is_none()
            && let Some(d) = bus.hdd[0].as_mut()
            && d.read(0, &mut sector)
            && sector[510] == 0x55
            && sector[511] == 0xAA
        {
            boot_drive = Some(0x80);
            bus.led_hdd = 10;
        }
        let Some(drv) = boot_drive else {
            // INT 18h
            let _ = cpu.interrupt(bus, 0x18, None, true);
            return;
        };
        self.booted_from = Some(drv);
        for (i, b) in sector.iter().enumerate() {
            bus.write8(0x7C00 + i as u32, *b);
        }
        cpu.regs = [0; 8];
        cpu.regs[DX] = drv as u16;
        cpu.regs[SP] = 0x7C00;
        cpu.set_sreg_real(SS, 0);
        cpu.set_sreg_real(DS, 0);
        cpu.set_sreg_real(ES, 0);
        cpu.set_sreg_real(CS, 0);
        cpu.ip = 0x7C00;
        cpu.flags |= IF;
    }
}
