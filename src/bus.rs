//! System bus of the P3230: memory map, I/O port decoding, timing of the
//! peripherals and audio mixing.

use crate::devices::{Cmos, Dma, Kbc, Pic, Pit};
use crate::disk::Disk;
use crate::ega::Ega;
use crate::fdc::Fdc;
use crate::hostfs::HostFs;
use crate::sb::SoundBlaster;
use crate::sfx::Sfx;

pub const CONV_KB: u32 = 640;
pub const EXT_KB: u32 = 384;
pub const AUDIO_RATE: u32 = 44100;

pub struct Bus {
    pub ram: Vec<u8>,
    pub rom: Vec<u8>,
    pub ega: Ega,
    pub pic: Pic,
    pub pit: Pit,
    pub dma: Dma,
    pub kbc: Kbc,
    pub cmos: Cmos,
    pub sb: SoundBlaster,
    pub sfx: Sfx,
    pub fdc: Fdc,
    pub mouse: crate::mouse::Mouse,
    pub serial: crate::mouse::SerialMouse,
    serial_irq_last: bool,
    pub mouse_irq_pending: bool,
    pub port61: u8,
    pub cpu_hz: u64,
    pub now: u64,
    pit_acc: u64,
    audio_acc: u64,
    spk_sum: u64,
    spk_cycles: u64,
    dc_l: f32,
    dc_prev: f32,
    pub audio: Vec<f32>,
    pub volume: f32,
    pub floppy: [Option<Disk>; 2],
    pub floppy_changed: [bool; 2],
    pub hdd: [Option<Disk>; 2],
    pub hostfs: Option<HostFs>,
    pub wake_at: Option<u64>,
    pub post_code: u8,
    pub led_floppy: [u32; 2],
    pub led_hdd: u32,
    pub reset_request: bool,
    last_kbc_obf: bool,
    /// cycles the keyboard output buffer has been full without IRQ 1 pending
    kbc_stuck: u64,
    pub turbo: bool,
    rtc_acc: u64,
    pub lpt_out: Vec<u8>,
    /// flat 16 MB memory without devices (CPU test harness)
    pub flat: bool,
    /// debugging: log data reads from the BIOS ROM fonts / EGA register writes
    pub trace_rom: bool,
    pub trace_ega: bool,
    pub trace_int10: bool,
    pub trace_int33: bool,
    pub trace_ip: (u16, u16),
    trace_lines: u32,
}

impl Bus {
    pub fn new(cpu_hz: u64) -> Bus {
        let mut ega = Ega::new();
        ega.cycles_per_frame = cpu_hz / 60;
        Bus {
            ram: vec![0; 0x100000 + EXT_KB as usize * 1024],
            rom: vec![0xFF; 0x10000],
            ega,
            pic: Pic::new(),
            pit: Pit::new(),
            dma: Dma::new(),
            kbc: Kbc::new(),
            cmos: Cmos::new(CONV_KB as u16, EXT_KB as u16, 0x24, 47, 0),
            sb: SoundBlaster::new(),
            mouse: crate::mouse::Mouse::new(),
            serial: crate::mouse::SerialMouse::new(),
            serial_irq_last: false,
            mouse_irq_pending: false,
            sfx: Sfx::new(),
            fdc: Fdc::new(),
            port61: 0,
            cpu_hz,
            now: 0,
            pit_acc: 0,
            audio_acc: 0,
            spk_sum: 0,
            spk_cycles: 0,
            dc_l: 0.0,
            dc_prev: 0.0,
            audio: Vec::with_capacity(8192),
            volume: 0.8,
            floppy: [None, None],
            floppy_changed: [true, true],
            hdd: [None, None],
            hostfs: None,
            wake_at: None,
            post_code: 0,
            led_floppy: [0; 2],
            led_hdd: 0,
            reset_request: false,
            last_kbc_obf: false,
            kbc_stuck: 0,
            turbo: false,
            rtc_acc: 0,
            lpt_out: Vec::new(),
            flat: false,
            trace_rom: std::env::var_os("P3230_TRACE_ROM").is_some(),
            trace_ega: std::env::var_os("P3230_TRACE_EGA").is_some(),
            trace_int10: std::env::var_os("P3230_TRACE_INT10").is_some(),
            trace_int33: std::env::var_os("P3230_TRACE_INT33").is_some(),
            trace_ip: (0, 0),
            trace_lines: 0,
        }
    }

    // ------------------------------------------------------------- memory
    #[inline]
    pub fn read8(&mut self, addr: u32) -> u8 {
        let mut a = addr & 0xFF_FFFF;
        if !self.kbc.a20 {
            a &= !0x10_0000;
        }
        self.read_phys(a)
    }

    #[inline]
    pub fn read_phys(&mut self, a: u32) -> u8 {
        if self.flat {
            return self.ram[a as usize & 0xFF_FFFF];
        }
        match a {
            0..=0x9_FFFF => self.ram[a as usize],
            0xA_0000..=0xB_FFFF => self.ega.read(a),
            0xF_0000..=0xF_FFFF => {
                let o = (a & 0xFFFF) as usize;
                if self.trace_rom && (0x8000..0xE000).contains(&o) | (0xF000..0xFFF0).contains(&o) && self.trace_lines < 3000 {
                    self.trace_lines += 1;
                    eprintln!("romread {:04X}:{:04X} F000:{:04X} = {:02X}", self.trace_ip.0, self.trace_ip.1, o, self.rom[o]);
                }
                self.rom[o]
            }
            0x10_0000..=0xFE_FFFF => {
                let i = a as usize;
                if i < self.ram.len() { self.ram[i] } else { 0xFF }
            }
            0xFF_0000..=0xFF_FFFF => self.rom[(a & 0xFFFF) as usize],
            _ => 0xFF,
        }
    }

    #[inline]
    pub fn write8(&mut self, addr: u32, v: u8) {
        let mut a = addr & 0xFF_FFFF;
        if !self.kbc.a20 {
            a &= !0x10_0000;
        }
        self.write_phys(a, v)
    }

    #[inline]
    pub fn write_phys(&mut self, a: u32, v: u8) {
        if self.flat {
            self.ram[a as usize & 0xFF_FFFF] = v;
            return;
        }
        if self.trace_int33 && (0xCC..0xD0).contains(&a) {
            eprintln!("vec33 write {:05X} = {:02X} at {:04X}:{:04X}", a, v, self.trace_ip.0, self.trace_ip.1);
        }
        if self.trace_int10 && (0x10C..0x110).contains(&a) {
            eprintln!("vec43 write {:05X} = {:02X} at {:04X}:{:04X}", a, v, self.trace_ip.0, self.trace_ip.1);
        }
        match a {
            0..=0x9_FFFF => self.ram[a as usize] = v,
            0xA_0000..=0xB_FFFF => self.ega.write(a, v),
            0x10_0000..=0xFE_FFFF => {
                let i = a as usize;
                if i < self.ram.len() {
                    self.ram[i] = v;
                }
            }
            _ => {}
        }
    }

    pub fn read16(&mut self, addr: u32) -> u16 {
        self.read8(addr) as u16 | (self.read8(addr + 1) as u16) << 8
    }
    pub fn write16(&mut self, addr: u32, v: u16) {
        self.write8(addr, v as u8);
        self.write8(addr + 1, (v >> 8) as u8);
    }

    // ------------------------------------------------------------- I/O
    pub fn io_read8(&mut self, port: u16) -> u8 {
        if self.flat {
            return 0xFF;
        }
        match port {
            0x00..=0x0F | 0x80..=0x8F | 0xC0..=0xDF => self.dma.io_read(port),
            0x20 | 0x21 | 0xA0 | 0xA1 => self.pic.io_read(port),
            0x40..=0x43 => self.pit.io_read(port),
            0x60 => {
                let v = self.kbc.read_data();
                self.pic.lower(1);
                v
            }
            0x61 => {
                let refresh = ((self.now * 1_000_000 / self.cpu_hz.max(1)) / 15) & 1;
                let out2 = self.pit.ch[2].out as u8;
                (self.port61 & 0x0F) | (refresh as u8) << 4 | out2 << 5
            }
            0x64 => self.kbc.read_status(),
            0x71 => self.cmos.read_data(),
            0x1CE | 0x1CF | 0x3B0..=0x3DF => self.ega.io_read(port),
            0x3F0..=0x3F7 => self.fdc_read(port),
            0x3F8..=0x3FF => self.serial.read(port),
            0x201 => 0xF0, // game port: no joystick, buttons released
            0x220..=0x22F | 0x388..=0x38B => self.sb.io_read(port).unwrap_or(0xFF),
            0x378..=0x37A => match port {
                0x379 => 0xDF,
                _ => 0,
            },
            0xF0..=0xFF => 0xFF, // no 80287
            _ => 0xFF,
        }
    }

    pub fn io_write8(&mut self, port: u16, v: u8) {
        if self.flat {
            return;
        }
        if self.trace_ega && matches!(port, 0x3C4 | 0x3C5 | 0x3CE | 0x3CF) && self.trace_lines < 6000 {
            self.trace_lines += 1;
            eprintln!("egaout {:04X}:{:04X} {:03X} = {:02X}", self.trace_ip.0, self.trace_ip.1, port, v);
        }
        match port {
            0x00..=0x0F | 0x81..=0x8F | 0xC0..=0xDF => self.dma.io_write(port, v),
            0x80 => self.post_code = v,
            0x20 | 0x21 | 0xA0 | 0xA1 => self.pic.io_write(port, v),
            0x40..=0x43 => self.pit.io_write(port, v),
            0x60 => self.kbc.write_data(v),
            0x61 => {
                self.port61 = v;
                self.pit.set_gate2(v & 1 != 0);
            }
            0x64 => self.kbc.write_cmd(v),
            0x70 => self.cmos.write_index(v),
            0x71 => self.cmos.write_data(v),
            0x1CE | 0x1CF | 0x3B0..=0x3DF => self.ega.io_write(port, v),
            0x220..=0x22F | 0x388..=0x38B => {
                self.sb.io_write(port, v);
            }
            0x3F0..=0x3F7 => self.fdc_write(port, v),
            0x3F8..=0x3FF => {
                let now = self.now;
                self.serial.write(port, v, now)
            }
            0x378 => {
                if self.lpt_out.len() < 1 << 20 {
                    self.lpt_out.push(v)
                }
            }
            _ => {}
        }
    }

    pub fn io_read16(&mut self, port: u16) -> u16 {
        self.io_read8(port) as u16 | (self.io_read8(port.wrapping_add(1)) as u16) << 8
    }
    pub fn io_write16(&mut self, port: u16, v: u16) {
        self.io_write8(port, v as u8);
        self.io_write8(port.wrapping_add(1), (v >> 8) as u8);
    }

    // ------------------------------------------------------------- timing
    fn speaker_level(&self) -> bool {
        self.port61 & 2 != 0 && self.pit.ch[2].out
    }

    /// Advance all peripherals by `dt` CPU cycles (now = current cycle count).
    pub fn tick(&mut self, dt: u64, now: u64) {
        self.now = now;
        self.ega.now = now;
        // PIT at 1.193182 MHz
        self.pit_acc += dt * 1_193_182;
        if self.pit_acc >= self.cpu_hz {
            let ticks = self.pit_acc / self.cpu_hz;
            self.pit_acc %= self.cpu_hz;
            if self.pit.advance(ticks as u32) > 0 {
                self.pic.raise(0);
            }
        }
        self.fdc_tick();
        // serial mouse on COM1 (IRQ 4)
        self.serial.tick(now, self.cpu_hz);
        let sl = self.serial.irq;
        if sl && !self.serial_irq_last {
            self.pic.raise(4);
        }
        self.serial_irq_last = sl;
        // built-in mouse driver: IRQ 12 calls the program's event handler
        if !self.mouse_irq_pending && self.mouse.handler_due() {
            self.mouse_irq_pending = true;
            self.pic.raise(12);
        }
        // keyboard controller
        self.kbc.tick(dt as u32);
        let obf = self.kbc.obf.is_some();
        if obf && !self.last_kbc_obf && self.kbc.irq {
            self.pic.raise(1);
        }
        // Safety net: a byte left in the output buffer while the PIC was
        // being re-initialised loses its edge and would silence the keyboard
        // for good. Raise IRQ 1 again after 50 ms if nothing is pending.
        let m = &self.pic.m;
        if obf && self.kbc.irq && m.imr & 2 == 0 && (m.irr | m.isr) & 2 == 0 {
            self.kbc_stuck += dt;
            if self.kbc_stuck > self.cpu_hz / 20 {
                self.kbc_stuck = 0;
                self.pic.raise(1);
            }
        } else {
            self.kbc_stuck = 0;
        }
        self.last_kbc_obf = obf;
        if self.kbc.reset_request {
            self.kbc.reset_request = false;
            self.reset_request = true;
        }
        // RTC periodic interrupt and OPL timers (in microseconds)
        self.rtc_acc += dt * 1_000_000;
        if self.rtc_acc >= self.cpu_hz * 50 {
            let us = self.rtc_acc / self.cpu_hz;
            self.rtc_acc %= self.cpu_hz;
            if self.cmos.tick(us) {
                self.pic.raise(8);
            }
            self.sb.opl.tick_timers(us as f64);
        }
        // Sound Blaster DMA
        let n = self.sb.bytes_due(dt, self.cpu_hz);
        for _ in 0..n {
            if self.sb.silence_mode() {
                self.sb.dma_byte(None);
            } else {
                let ch = self.sb.dma;
                match self.dma.next_addr(ch) {
                    Some((a, _tc)) => {
                        let b = self.read_phys(a);
                        self.sb.dma_byte(Some(b));
                    }
                    None => self.sb.dma_byte(None),
                }
            }
        }
        if self.sb.irq_raise {
            self.sb.irq_raise = false;
            self.pic.raise(self.sb.irq);
        }
        // speaker integration and audio sample generation
        if self.speaker_level() {
            self.spk_sum += dt;
        }
        self.spk_cycles += dt;
        self.audio_acc += dt * AUDIO_RATE as u64;
        while self.audio_acc >= self.cpu_hz {
            self.audio_acc -= self.cpu_hz;
            self.gen_sample();
        }
    }

    fn gen_sample(&mut self) {
        let spk = if self.spk_cycles > 0 { self.spk_sum as f32 / self.spk_cycles as f32 } else { 0.0 };
        self.spk_sum = 0;
        self.spk_cycles = 0;
        // DC blocking high pass for the speaker
        let x = spk * 0.25;
        let y = x - self.dc_prev + 0.995 * self.dc_l;
        self.dc_prev = x;
        self.dc_l = y;
        let (sl, sr) = self.sb.sample(AUDIO_RATE as f64);
        let fx = self.sfx.sample(AUDIO_RATE as f32);
        let mut l = y + sl / 32768.0 * 0.7 + fx;
        let mut r = y + sr / 32768.0 * 0.7 + fx;
        l *= self.volume;
        r *= self.volume;
        let soft = |v: f32| if v.abs() < 0.8 { v } else { v.signum() * (0.8 + (v.abs() - 0.8).min(1.0) * 0.2) };
        if self.audio.len() < 44100 * 2 {
            self.audio.push(soft(l));
            self.audio.push(soft(r));
        }
    }

    // ------------------------------------------------------------- helpers
    pub fn bda_read8(&mut self, off: u32) -> u8 {
        self.ram[(0x400 + off) as usize]
    }
    pub fn bda_write8(&mut self, off: u32, v: u8) {
        self.ram[(0x400 + off) as usize] = v;
    }
    pub fn bda_read16(&mut self, off: u32) -> u16 {
        let a = (0x400 + off) as usize;
        u16::from_le_bytes([self.ram[a], self.ram[a + 1]])
    }
    pub fn bda_write16(&mut self, off: u32, v: u16) {
        let a = (0x400 + off) as usize;
        self.ram[a..a + 2].copy_from_slice(&v.to_le_bytes());
    }
}
