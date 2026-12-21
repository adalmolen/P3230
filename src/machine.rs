//! The complete Philips P3230: CPU + bus + BIOS, power-on self test and the
//! main execution loop.

use crate::bios::{Bios, ROM_SEG, TRAP_POST};
use crate::bus::{Bus, CONV_KB, EXT_KB};
use crate::cpu::{CS, Cpu, IF, SP, SS, Step};
use crate::disk::{Disk, DiskKind};
use crate::hostfs::HostFs;
use std::path::Path;

pub const CPU_HZ: u64 = 10_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PostStage {
    PowerOn,
    Banner,
    MemCount,
    Summary,
    Floppies,
    Beep,
    Boot,
}

pub struct Machine {
    pub cpu: Cpu,
    pub bus: Bus,
    pub bios: Bios,
    post: Option<(PostStage, u64, u32)>,
    warm: bool,
    pub host_desc: String,
    last_written: usize,
    last_sync_check: u64,
    frame_cycle: u64,
    pub instructions: u64,
    /// host drive kept aside while C: has no partitions (so DOS Setup
    /// cannot mistake the host folder for drive C:)
    host_parked: Option<crate::disk::Disk>,
    /// host folder and write-back flag, to rebuild drive D: on power on
    host_dir: Option<(std::path::PathBuf, bool)>,
    powered_once: bool,
}

impl Machine {
    pub fn new() -> Machine {
        let mut bus = Bus::new(CPU_HZ);
        let mut bios = Bios::new();
        bios.build_rom(&mut bus);
        Machine {
            cpu: Cpu::new(),
            bus,
            bios,
            post: None,
            warm: false,
            host_desc: String::new(),
            last_written: 0,
            last_sync_check: 0,
            frame_cycle: 0,
            instructions: 0,
            host_parked: None,
            host_dir: None,
            powered_once: false,
        }
    }

    pub fn attach_hdd(&mut self, path: &Path) -> std::io::Result<()> {
        // 40 MB: 977 cylinders, 5 heads, 17 sectors (CMOS type 17 geometry)
        let size = 977u64 * 5 * 17 * 512;
        if !path.exists() {
            Disk::create_blank(path, size)?;
        }
        let d = Disk::open(path, DiskKind::Hard, Some((977, 5, 17)))?;
        self.bus.hdd[0] = Some(d);
        self.bios.refresh_hdpt(&mut self.bus);
        Ok(())
    }

    pub fn attach_host_dir(&mut self, dir: &Path, writeback: bool) -> std::io::Result<()> {
        let (disk, fs) = HostFs::build(dir, writeback)?;
        self.host_dir = Some((dir.to_path_buf(), writeback));
        self.host_parked = None;
        self.host_desc = format!("{} MB host folder", disk.size / (1024 * 1024));
        self.bus.hdd[1] = Some(disk);
        self.bus.hostfs = Some(fs);
        self.bios.refresh_hdpt(&mut self.bus);
        Ok(())
    }

    pub fn insert_floppy(&mut self, drive: usize, path: &Path) -> std::io::Result<()> {
        let d = Disk::open(path, DiskKind::Floppy, None)?;
        self.bus.floppy[drive] = Some(d);
        self.bus.floppy_changed[drive] = true;
        self.bus.fdc.changed[drive] = true;
        self.bus.sfx.floppy_seek(2);
        Ok(())
    }

    pub fn eject_floppy(&mut self, drive: usize) {
        if let Some(mut d) = self.bus.floppy[drive].take() {
            d.flush();
        }
        self.bus.floppy_changed[drive] = true;
        self.bus.fdc.changed[drive] = true;
    }

    pub fn floppy_name(&self, drive: usize) -> Option<String> {
        self.bus.floppy[drive].as_ref().map(|d| d.name())
    }

    /// Power on (cold boot).
    pub fn power_on(&mut self) {
        // pick up files added to the host folder since the last start
        if self.powered_once
            && let Some((dir, wb)) = self.host_dir.clone()
        {
            self.sync_host_now();
            if let Some(d) = self.host_parked.as_mut()
                && let Some(fs) = self.bus.hostfs.as_mut()
            {
                fs.sync(d);
            }
            let _ = self.attach_host_dir(&dir, wb);
        }
        self.powered_once = true;
        self.warm = false;
        self.bus.cmos.ram[0x0F] = 0;
        self.cpu.reset();
        self.bus.kbc = crate::devices::Kbc::new();
        self.bus.sb = crate::sb::SoundBlaster::new();
        self.bus.pic = crate::devices::Pic::new();
        self.bus.pit = crate::devices::Pit::new();
        self.bus.dma = crate::devices::Dma::new();
        self.bus.ram.iter_mut().for_each(|b| *b = 0);
        self.bus.sfx.power = true;
        self.post = None;
    }

    /// Warm boot (Ctrl-Alt-Del).
    pub fn warm_boot(&mut self) {
        self.warm = true;
        self.bus.cmos.ram[0x0F] = 0;
        self.cpu.reset();
        self.post = None;
    }

    /// C: has a partition table with at least one partition.
    pub fn hdd_partitioned(&mut self) -> bool {
        let Some(d) = self.bus.hdd[0].as_mut() else { return false };
        let mut mbr = [0u8; 512];
        if !d.read(0, &mut mbr) || mbr[510] != 0x55 || mbr[511] != 0xAA {
            return false;
        }
        (0..4).any(|i| mbr[0x1BE + i * 16 + 4] != 0)
    }

    /// Hide the host drive while C: is not partitioned yet, so that it does
    /// not become drive C: during the MS-DOS installation.
    fn update_host_visibility(&mut self) {
        if self.bus.hostfs.is_none() {
            return;
        }
        let show = self.bus.hdd[0].is_none() || self.hdd_partitioned();
        if show && self.bus.hdd[1].is_none() {
            self.bus.hdd[1] = self.host_parked.take();
        } else if !show && self.bus.hdd[1].is_some() {
            self.host_parked = self.bus.hdd[1].take();
        }
        self.bios.refresh_hdpt(&mut self.bus);
    }

    pub fn host_hidden(&self) -> bool {
        self.host_parked.is_some()
    }

    fn start_post(&mut self) {
        self.update_host_visibility();
        self.cpu.halted = true;
        self.cpu.flags &= !IF;
        let stage = if self.warm { PostStage::Banner } else { PostStage::PowerOn };
        self.post = Some((stage, self.cpu.cycles, 0));
        self.bus.sfx.hdd_spin = true;
    }

    /// CPU reset requested by the keyboard controller or a triple fault.
    fn cpu_reset(&mut self) {
        let code = self.bus.cmos.ram[0x0F];
        self.cpu.reset();
        self.bus.kbc.a20 = false;
        match code {
            0x05 | 0x0A | 0x0B | 0x0C => {
                // return to real mode program through 0040:0067
                self.bus.cmos.ram[0x0F] = 0;
                if code == 0x05 {
                    self.bus.io_write8(0x20, 0x20);
                    self.bus.io_write8(0xA0, 0x20);
                    self.bus.kbc.out_queue.clear();
                    self.bus.kbc.obf = None;
                }
                let off = self.bus.bda_read16(0x67);
                let seg = self.bus.bda_read16(0x69);
                self.cpu.set_sreg_real(CS, seg);
                self.cpu.sregs[CS].limit = 0xFFFF;
                self.cpu.ip = off;
                if code == 0x0B || code == 0x0C {
                    // iret / retf frame on the saved stack
                    let ss = self.bus.bda_read16(0x69);
                    let _ = ss;
                }
            }
            0x04 => {
                self.bus.cmos.ram[0x0F] = 0;
                self.cpu.set_sreg_real(CS, ROM_SEG);
                self.cpu.ip = 0xE000;
            }
            _ => {
                // through the reset vector at FFFFF0: the BIOS ROM must be
                // reachable; POST switches A20 off again later
                self.bus.kbc.a20 = true;
                self.warm = self.bus.bda_read16(0x72) == 0x1234;
            }
        }
    }

    fn post_tick(&mut self) {
        let Some((stage, t0, n)) = self.post else { return };
        let now = self.cpu.cycles;
        let ms = (now - t0) * 1000 / CPU_HZ;
        let fast = self.bus.turbo;
        let next = |m: &mut Machine, s: PostStage| m.post = Some((s, m.cpu.cycles, 0));
        match stage {
            PostStage::PowerOn => {
                if ms > 600 || fast {
                    self.bios.init_tables(&mut self.bus, self.warm);
                    self.bios.set_mode(&mut self.bus, 0x03);
                    next(self, PostStage::Banner);
                }
            }
            PostStage::Banner => {
                if self.warm {
                    self.bios.init_tables(&mut self.bus, true);
                    self.bios.set_mode(&mut self.bus, 0x03);
                }
                let b = &mut self.bios;
                let bus = &mut self.bus;
                b.put_text(bus, 1, 2, "\u{1}", 0x0F);
                b.put_text(bus, 1, 4, "PHILIPS", 0x0B);
                b.put_text(bus, 1, 12, "P3230 Personal Computer", 0x0F);
                b.put_text(bus, 2, 4, "BIOS Version 3.21   (C) Copyright Philips 1987, 1988", 0x07);
                b.put_text(bus, 3, 4, "80286 CPU at 10 MHz, 1 wait state", 0x07);
                b.put_text(bus, 5, 4, "Memory Test :      KB", 0x07);
                b.goto(bus, 5, 18);
                next(self, if self.warm { PostStage::Summary } else { PostStage::MemCount });
            }
            PostStage::MemCount => {
                let total = CONV_KB + EXT_KB;
                let kb = ((ms as u32) / 20 * 16).min(total);
                let s = format!("{:5} KB", kb);
                self.bios.put_text(&mut self.bus, 5, 18, &s, 0x07);
                if kb >= total || fast {
                    let s = format!("{:5} KB OK", total);
                    self.bios.put_text(&mut self.bus, 5, 18, &s, 0x07);
                    next(self, PostStage::Summary);
                } else {
                    self.post = Some((stage, t0, n));
                }
            }
            PostStage::Summary => {
                if ms < 250 && !fast {
                    return;
                }
                let lines = self.summary_lines();
                for (i, l) in lines.iter().enumerate() {
                    self.bios.put_text(&mut self.bus, 7 + i as u32, 4, l, 0x07);
                }
                next(self, PostStage::Floppies);
            }
            PostStage::Floppies => {
                // the BIOS seeks both floppy drives
                match n {
                    0 => {
                        self.bus.sfx.floppy_motor[0] = true;
                        self.bus.led_floppy[0] = 25;
                        self.bus.sfx.floppy_seek(4);
                        self.post = Some((stage, t0, 1));
                    }
                    1 if ms > 500 || fast => {
                        self.bus.sfx.floppy_motor[0] = false;
                        self.bus.sfx.floppy_motor[1] = true;
                        self.bus.led_floppy[1] = 25;
                        self.bus.sfx.floppy_seek(4);
                        self.post = Some((stage, t0, 2));
                    }
                    2 if ms > 1000 || fast => {
                        self.bus.sfx.floppy_motor[1] = false;
                        next(self, PostStage::Beep);
                    }
                    _ => {}
                }
            }
            PostStage::Beep => {
                if n == 0 {
                    self.bus.io_write8(0x43, 0xB6);
                    self.bus.io_write8(0x42, 0xA9);
                    self.bus.io_write8(0x42, 0x04);
                    self.bus.io_write8(0x61, self.bus.port61 | 3);
                    self.post = Some((stage, t0, 1));
                } else if ms > 120 || fast {
                    self.bus.io_write8(0x61, self.bus.port61 & !3);
                    next(self, PostStage::Boot);
                }
            }
            PostStage::Boot => {
                if ms < 300 && !fast {
                    return;
                }
                let row = 8 + self.summary_lines().len() as u32;
                self.bios.goto(&mut self.bus, row, 0);
                self.post = None;
                self.bus.bda_write16(0x72, 0);
                self.cpu.halted = false;
                self.cpu.set_sreg_real(CS, ROM_SEG);
                self.cpu.ip = 0xE000;
                self.cpu.set_sreg_real(SS, 0x0030);
                self.cpu.regs[SP] = 0x0100;
                self.cpu.flags |= IF;
            }
        }
    }

    fn summary_lines(&self) -> Vec<String> {
        let mut v = vec![
            format!("Base Memory     : {} KB", CONV_KB),
            format!("Extended Memory : {} KB", EXT_KB),
            "Display Adapter : ATI EGA Wonder, 256 KB".to_string(),
            "Diskette A:     : 1.2 MB  5\u{AC}\"".to_string(),
            "Diskette B:     : 1.44 MB 3\u{AB}\"".to_string(),
        ];
        match &self.bus.hdd[0] {
            Some(d) => v.push(format!("Fixed Disk C:   : {} MB  ({} cyl, {} heads, {} sectors)", d.size / 1_048_576, d.cyls, d.heads, d.spt)),
            None => v.push("Fixed Disk C:   : none".into()),
        }
        if self.bus.hdd[1].is_some() {
            v.push(format!("Fixed Disk D:   : {}", self.host_desc));
        } else if self.host_parked.is_some() {
            v.push("Fixed Disk D:   : host folder (after C: is partitioned)".into());
        }
        v.push("Sound           : Sound Blaster Pro 2  A220 I7 D1".into());
        v.push("Mouse           : serial mouse COM1, driver in ROM".into());
        v
    }

    /// Run the machine for the given number of CPU cycles.
    pub fn run(&mut self, cycles: u64) {
        let target = self.cpu.cycles + cycles;
        while self.cpu.cycles < target {
            if self.post.is_some() {
                let before = self.cpu.cycles;
                self.cpu.cycles += 200;
                self.bus.tick(200, self.cpu.cycles);
                if self.cpu.cycles / 100_000 != before / 100_000 {
                    self.post_tick();
                }
                self.frame_check();
                continue;
            }
            // hardware interrupts
            if self.cpu.irq_allowed() && self.bus.pic.has_pending() {
                if let Some(v) = self.bus.pic.ack() {
                    self.cpu.halted = false;
                    if let Step::Shutdown = self.cpu.hw_interrupt(&mut self.bus, v) {
                        self.cpu_reset();
                    }
                }
            }
            let before = self.cpu.cycles;
            self.bus.now = before;
            if self.bus.trace_rom || self.bus.trace_ega || self.bus.trace_int10 || self.bus.trace_int33 {
                self.bus.trace_ip = (self.cpu.sregs[CS].sel, self.cpu.ip);
            }
            let r = self.cpu.step(&mut self.bus);
            match r {
                Step::Ok => self.instructions += 1,
                Step::Halted => {
                    // idle until the next interrupt
                    self.cpu.cycles += 40;
                }
                Step::Trap(n) => {
                    if n == TRAP_POST {
                        self.post_entry();
                    } else {
                        self.bios.trap(n, &mut self.cpu, &mut self.bus);
                        if self.bios.want_reboot {
                            self.bios.want_reboot = false;
                            self.warm_boot();
                        }
                    }
                }
                Step::Shutdown => self.cpu_reset(),
            }
            let dt = self.cpu.cycles - before;
            self.bus.tick(dt, self.cpu.cycles);
            if let Some(w) = self.bus.wake_at
                && self.cpu.cycles >= w
            {
                self.bus.wake_at = None;
                self.cpu.halted = false;
            }
            if self.bus.reset_request {
                self.bus.reset_request = false;
                self.cpu_reset();
            }
            self.frame_check();
        }
    }

    fn frame_check(&mut self) {
        let fc = CPU_HZ / 60;
        if self.cpu.cycles >= self.frame_cycle + fc {
            self.frame_cycle = self.cpu.cycles - (self.cpu.cycles % fc);
            self.bus.ega.new_frame(self.frame_cycle);
        }
    }

    fn post_entry(&mut self) {
        // reset vector: either a shutdown return or a real POST
        let code = self.bus.cmos.ram[0x0F];
        if matches!(code, 0x05 | 0x0A | 0x04) {
            self.cpu_reset();
            return;
        }
        self.start_post();
    }

    /// Housekeeping: write host drive changes back once DOS is idle.
    pub fn periodic(&mut self) {
        self.bios.keep_mouse_vector(&mut self.bus);
        let now = self.cpu.cycles;
        if now - self.last_sync_check < CPU_HZ {
            return;
        }
        self.last_sync_check = now;
        let Some(d) = self.bus.hdd[1].as_mut() else { return };
        let n = d.written.len();
        if n > 0 && n == self.last_written {
            if let Some(fs) = self.bus.hostfs.as_mut() {
                fs.sync(d);
            }
            self.last_written = 0;
        } else {
            self.last_written = n;
        }
    }

    pub fn sync_host_now(&mut self) {
        if let (Some(d), Some(fs)) = (self.bus.hdd[1].as_mut(), self.bus.hostfs.as_mut()) {
            fs.sync(d);
        }
        self.last_written = 0;
    }

    pub fn shutdown(&mut self) {
        self.sync_host_now();
        for d in self.bus.floppy.iter_mut().flatten() {
            d.flush();
        }
        if let Some(d) = self.bus.hdd[0].as_mut() {
            d.flush();
        }
    }

    pub fn key(&mut self, code: u8) {
        self.bus.kbc.key(code);
    }

    pub fn in_post(&self) -> bool {
        self.post.is_some()
    }
}

impl Default for Machine {
    fn default() -> Self {
        Self::new()
    }
}
