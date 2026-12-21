#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Philips P3230 personal computer emulator.
//!
//! 80286 at 10 MHz, 1 MB RAM, 40 MB hard disk, 5.25" 1.2 MB and 3.5" 1.44 MB
//! diskette drives, ATI EGA Wonder and Sound Blaster Pro.

use p3230::*;

use config::Config;
use machine::{CPU_HZ, Machine};
use std::path::PathBuf;

struct Args {
    config: Option<PathBuf>,
    floppy_a: Option<PathBuf>,
    floppy_b: Option<PathBuf>,
    hdd: Option<PathBuf>,
    host_dir: Option<PathBuf>,
    no_host: bool,
    headless: bool,
    seconds: f64,
    type_text: Vec<(f64, String)>,
    mouse_moves: Vec<(f64, f64, f64, u8)>,
    screenshot: Option<PathBuf>,
    dump_text: bool,
    fast: bool,
    trace: bool,
    wav: Option<PathBuf>,
}

fn usage() -> ! {
    println!(
        "Philips P3230 emulator\n\n\
         usage: p3230 [options]\n\n\
         --config FILE        settings file (default ~/P3230/p3230.toml)\n\
         --floppy-a IMAGE     diskette image in drive A: (5.25\" 1.2 MB)\n\
         --floppy-b IMAGE     diskette image in drive B: (3.5\" 1.44 MB)\n\
         --hdd IMAGE          hard disk image for C: (created when missing)\n\
         --host-dir FOLDER    host folder offered as drive D:\n\
         --no-host            do not offer a host folder\n\
         --headless           run without window (testing)\n\
         --seconds N          headless: emulated seconds to run\n\
         --type AT:TEXT       headless: type TEXT at AT seconds (^ = Enter)\n\
         --screenshot FILE    headless: save the screen as PPM at the end\n\
         --dump-text          headless: print the text screen at the end\n\
         --fast               headless: no authentic disk delays\n\
         --wav FILE           headless: record the sound output"
    );
    std::process::exit(0)
}

fn parse_args() -> Args {
    let mut a = Args {
        config: None,
        floppy_a: None,
        floppy_b: None,
        hdd: None,
        host_dir: None,
        no_host: false,
        headless: false,
        seconds: 10.0,
        type_text: Vec::new(),
        mouse_moves: Vec::new(),
        screenshot: None,
        dump_text: false,
        fast: false,
        trace: false,
        wav: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(s) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| usage());
        match s.as_str() {
            "--config" => a.config = Some(val().into()),
            "--floppy-a" | "-a" => a.floppy_a = Some(val().into()),
            "--floppy-b" | "-b" => a.floppy_b = Some(val().into()),
            "--hdd" => a.hdd = Some(val().into()),
            "--host-dir" => a.host_dir = Some(val().into()),
            "--no-host" => a.no_host = true,
            "--headless" => a.headless = true,
            "--seconds" => a.seconds = val().parse().unwrap_or(10.0),
            "--type" => {
                let v = val();
                let (t, txt) = v.split_once(':').unwrap_or(("0", &v));
                a.type_text.push((t.parse().unwrap_or(0.0), txt.replace('^', "\n")));
            }
            "--mouse" => {
                // "seconds:dx,dy,buttons" - move the mouse in headless runs
                let v = val();
                if let Some((t, rest)) = v.split_once(':') {
                    let f: Vec<&str> = rest.split(',').collect();
                    let n = |i: usize| f.get(i).and_then(|x| x.trim().parse::<f64>().ok()).unwrap_or(0.0);
                    a.mouse_moves.push((t.parse().unwrap_or(0.0), n(0), n(1), n(2) as u8));
                }
            }
            "--screenshot" => a.screenshot = Some(val().into()),
            "--dump-text" => a.dump_text = true,
            "--fast" => a.fast = true,
            "--trace" => a.trace = true,
            "--wav" => a.wav = Some(val().into()),
            "-h" | "--help" => usage(),
            other => {
                // a bare image file goes into drive A:
                if !other.starts_with('-') {
                    a.floppy_a = Some(other.into());
                } else {
                    usage();
                }
            }
        }
    }
    a
}

pub fn dump_text(m: &mut Machine) -> String {
    let e = &m.bus.ega;
    let cols = (e.crtc[1] as usize + 1).max(40);
    let rows = (m.bus.ram[0x484] as usize + 1).max(25);
    let start = ((e.crtc[0x0C] as usize) << 8) | e.crtc[0x0D] as usize;
    let mut s = String::new();
    for r in 0..rows {
        let mut line = String::new();
        for c in 0..cols {
            let a = ((start + r * cols + c) * 2) & 0xFFFF;
            let ch = e.planes[0][a];
            line.push(if (32..127).contains(&ch) { ch as char } else if ch == 0 { ' ' } else { '.' });
        }
        s.push_str(line.trim_end());
        s.push('\n');
    }
    s
}

fn save_ppm(m: &Machine, path: &std::path::Path) {
    let mut px = Vec::new();
    let (w, h) = m.bus.ega.render(&mut px);
    let mut out = format!("P6\n{} {}\n255\n", w, h).into_bytes();
    for p in px {
        out.push((p >> 16) as u8);
        out.push((p >> 8) as u8);
        out.push(p as u8);
    }
    let _ = std::fs::write(path, out);
}

fn save_wav(samples: &[f32], path: &std::path::Path) {
    let n = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + n as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + n).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&44_100u32.to_le_bytes());
    out.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&n.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    let _ = std::fs::write(path, out);
}

fn main() {
    let args = parse_args();
    let base = config::data_dir();
    let cfg_path = args.config.clone().unwrap_or_else(|| base.join("p3230.toml"));
    let base = cfg_path.parent().map(|p| p.to_path_buf()).unwrap_or(base);
    let mut cfg = Config::load_or_create(&cfg_path);
    if let Some(p) = &args.floppy_a {
        cfg.floppy_a = p.to_string_lossy().to_string();
    }
    if let Some(p) = &args.floppy_b {
        cfg.floppy_b = p.to_string_lossy().to_string();
    }
    if let Some(p) = &args.hdd {
        cfg.hdd = p.to_string_lossy().to_string();
    }
    if let Some(p) = &args.host_dir {
        cfg.host_dir = p.to_string_lossy().to_string();
    }
    if args.no_host {
        cfg.host_dir.clear();
    }
    let _ = std::fs::create_dir_all(base.join(&cfg.floppy_dir));

    let mut m = Machine::new();
    if let Some(p) = Config::resolve(&base, &cfg.hdd)
        && let Err(e) = m.attach_hdd(&p)
    {
        eprintln!("p3230: hard disk {}: {}", p.display(), e);
    }
    if let Some(p) = Config::resolve(&base, &cfg.host_dir) {
        match m.attach_host_dir(&p, cfg.host_write_back) {
            Ok(()) => {
                if let Some(fs) = &m.bus.hostfs
                    && !fs.skipped.is_empty()
                {
                    eprintln!("p3230: {} host files did not fit on drive D:", fs.skipped.len());
                }
            }
            Err(e) => eprintln!("p3230: host folder {}: {}", p.display(), e),
        }
    }
    for (d, f) in [(0usize, &cfg.floppy_a), (1, &cfg.floppy_b)] {
        if let Some(p) = Config::resolve(&base, f)
            && let Err(e) = m.insert_floppy(d, &p)
        {
            eprintln!("p3230: diskette {}: {}: {}", if d == 0 { "A:" } else { "B:" }, p.display(), e);
        }
    }
    m.bios.authentic_disk = cfg.authentic_disk_speed && !args.fast;
    m.bus.fdc.authentic = m.bios.authentic_disk;
    m.bus.volume = cfg.volume;
    m.bus.sfx.enabled = cfg.drive_sounds;
    m.power_on();

    if args.headless {
        let _ = args.trace;
        let total = (args.seconds * CPU_HZ as f64) as u64;
        let slice = CPU_HZ / 100;
        let mut t = 0u64;
        let mut typed: Vec<(u64, Vec<u8>)> = Vec::new();
        for (at, txt) in &args.type_text {
            let mut when = (*at * CPU_HZ as f64) as u64;
            for ch in txt.chars() {
                typed.push((when, keymap::type_char(ch)));
                when += CPU_HZ / 20;
            }
        }
        let mut recorded: Vec<f32> = Vec::new();
        let started = std::time::Instant::now();
        while t < total {
            m.run(slice);
            t += slice;
            for (when, codes) in typed.iter_mut() {
                if *when <= t && !codes.is_empty() {
                    for c in codes.drain(..) {
                        m.key(c);
                    }
                }
            }
            for &(at, dx, dy, b) in &args.mouse_moves {
                let when = (at * CPU_HZ as f64) as u64;
                if when > t - slice && when <= t {
                    m.bus.mouse.motion(dx, dy);
                    m.bus.mouse.set_buttons(b);
                    m.bus.serial.motion(dx, dy, b);
                }
            }
            m.periodic();
            if args.wav.is_some() {
                recorded.extend_from_slice(&m.bus.audio);
            }
            m.bus.audio.clear();
        }
        let el = started.elapsed().as_secs_f64();
        eprintln!("emulated {:.1}s in {:.2}s ({:.1}x), {} instructions, CS:IP={:04X}:{:04X}", args.seconds, el, args.seconds / el, m.instructions, m.cpu.sregs[cpu::CS].sel, m.cpu.ip);
        if args.trace {
            eprintln!("mode={:02X} crtc={:02X?} attr_idx={:02X} seq={:02X?} gc={:02X?}", m.bus.ram[0x449], &m.bus.ega.crtc[..25], m.bus.ega.attr_idx, m.bus.ega.seq, m.bus.ega.gc);
        }
        if args.trace {
            let _ = std::fs::write("/tmp/t/mem.bin", &m.bus.ram[..0x100000]);
            eprintln!("regs={:04X?} flags={:04X} ds={:04X} es={:04X} ss={:04X}", m.cpu.regs, m.cpu.flags, m.cpu.sregs[3].sel, m.cpu.sregs[0].sel, m.cpu.sregs[2].sel);
        }
        if args.dump_text {
            print!("{}", dump_text(&mut m));
        }
        if let Some(p) = &args.screenshot {
            save_ppm(&m, p);
        }
        if let Some(p) = &args.wav {
            save_wav(&recorded, p);
        }
        m.shutdown();
        if let Some(fs) = &m.bus.hostfs {
            for l in &fs.log {
                eprintln!("host: {}", l);
            }
        }
        return;
    }

    #[cfg(feature = "gui")]
    {
        frontend::run(m, cfg, cfg_path, base);
    }
    #[cfg(not(feature = "gui"))]
    {
        eprintln!("built without window support; use --headless");
    }
}
