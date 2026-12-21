//! Runs the SingleStepTests 80286 real mode test suite (MOO format,
//! decompressed) against the CPU core.
//! usage: cputest DIR_OR_FILE... [--verbose]

use p3230::bus::Bus;
use p3230::cpu::{AX, BP, BX, CS, CX, Cpu, DI, DS, DX, ES, SI, SP, SS, Step};
use std::collections::HashSet;

struct Regs {
    mask: u16,
    v: [u16; 14],
}

struct Test {
    name: String,
    init: (Regs, Vec<(u32, u8)>),
    fina: (Regs, Vec<(u32, u8)>),
    rmsk: Option<Regs>,
    hash: String,
    excp: Option<(u8, u32)>,
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn chunks(b: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut v = Vec::new();
    let mut o = 0;
    while o + 8 <= b.len() {
        let id = &b[o..o + 4];
        let len = u32le(b, o + 4) as usize;
        let end = (o + 8 + len).min(b.len());
        v.push((id, &b[o + 8..end]));
        o = end;
    }
    v
}

fn parse_regs(b: &[u8]) -> Regs {
    let mask = u16::from_le_bytes([b[0], b[1]]);
    let mut v = [0u16; 14];
    let mut o = 2;
    for (i, slot) in v.iter_mut().enumerate() {
        if mask & (1 << i) != 0 {
            *slot = u16::from_le_bytes([b[o], b[o + 1]]);
            o += 2;
        }
    }
    Regs { mask, v }
}

fn parse_state(b: &[u8]) -> (Regs, Vec<(u32, u8)>, Option<Regs>) {
    let mut regs = Regs { mask: 0, v: [0; 14] };
    let mut ram = Vec::new();
    let mut rmsk = None;
    for (id, d) in chunks(b) {
        match id {
            b"REGS" => regs = parse_regs(d),
            b"RMSK" => rmsk = Some(parse_regs(d)),
            b"RAM " => {
                let n = u32le(d, 0) as usize;
                for i in 0..n {
                    let o = 4 + i * 5;
                    ram.push((u32le(d, o), d[o + 4]));
                }
            }
            _ => {}
        }
    }
    (regs, ram, rmsk)
}

fn parse_file(data: &[u8]) -> (Vec<Test>, Option<Regs>) {
    let mut tests = Vec::new();
    let mut top_mask = None;
    // MOO header chunk then siblings
    for (id, d) in chunks(data) {
        match id {
            b"RMSK" => top_mask = Some(parse_regs(d)),
            b"TEST" => {
                let mut t = Test { name: String::new(), init: (Regs { mask: 0, v: [0; 14] }, vec![]), fina: (Regs { mask: 0, v: [0; 14] }, vec![]), rmsk: None, hash: String::new(), excp: None };
                for (sid, sd) in chunks(&d[4..]) {
                    match sid {
                        b"NAME" => t.name = String::from_utf8_lossy(&sd[4..]).to_string(),
                        b"INIT" => {
                            let (r, ram, _) = parse_state(sd);
                            t.init = (r, ram);
                        }
                        b"FINA" => {
                            let (r, ram, m) = parse_state(sd);
                            t.fina = (r, ram);
                            t.rmsk = m;
                        }
                        b"HASH" => t.hash = sd.iter().map(|b| format!("{:02x}", b)).collect(),
                        b"EXCP" => t.excp = Some((sd[0], u32le(sd, 1))),
                        _ => {}
                    }
                }
                tests.push(t);
            }
            _ => {}
        }
    }
    (tests, top_mask)
}

// MOO register order -> getter/setter
fn get(cpu: &Cpu, i: usize) -> u16 {
    match i {
        0 => cpu.regs[AX],
        1 => cpu.regs[BX],
        2 => cpu.regs[CX],
        3 => cpu.regs[DX],
        4 => cpu.sregs[CS].sel,
        5 => cpu.sregs[SS].sel,
        6 => cpu.sregs[DS].sel,
        7 => cpu.sregs[ES].sel,
        8 => cpu.regs[SP],
        9 => cpu.regs[BP],
        10 => cpu.regs[SI],
        11 => cpu.regs[DI],
        12 => cpu.ip,
        _ => cpu.flags,
    }
}
fn set(cpu: &mut Cpu, i: usize, v: u16) {
    match i {
        0 => cpu.regs[AX] = v,
        1 => cpu.regs[BX] = v,
        2 => cpu.regs[CX] = v,
        3 => cpu.regs[DX] = v,
        4 => cpu.set_sreg_real(CS, v),
        5 => cpu.set_sreg_real(SS, v),
        6 => cpu.set_sreg_real(DS, v),
        7 => cpu.set_sreg_real(ES, v),
        8 => cpu.regs[SP] = v,
        9 => cpu.regs[BP] = v,
        10 => cpu.regs[SI] = v,
        11 => cpu.regs[DI] = v,
        12 => cpu.ip = v,
        _ => cpu.flags = v,
    }
}
const NAMES: [&str; 14] = ["ax", "bx", "cx", "dx", "cs", "ss", "ds", "es", "sp", "bp", "si", "di", "ip", "flags"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let verbose = args.iter().any(|a| a == "--verbose");
    let revoked: HashSet<String> = std::fs::read_to_string("/tmp/sst/revocation_list.txt").unwrap_or_default().lines().map(|l| l.trim().to_string()).collect();
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    for a in args.iter().filter(|a| !a.starts_with("--")) {
        let p = std::path::PathBuf::from(a);
        if p.is_dir() {
            let mut v: Vec<_> = std::fs::read_dir(&p).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).collect();
            v.sort();
            files.extend(v);
        } else {
            files.push(p);
        }
    }
    let mut bus = Bus::new(10_000_000);
    bus.ram = vec![0; 16 << 20];
    bus.flat = true;
    let mut total_fail = 0;
    let mut total = 0;
    for f in files {
        let data = std::fs::read(&f).unwrap();
        let (tests, top_mask) = parse_file(&data);
        let mut fails = 0;
        let mut first: Option<String> = None;
        for t in &tests {
            if revoked.contains(&t.hash) {
                continue;
            }
            let mut cpu = Cpu::new();
            cpu.msw = 0xFFF0;
            for i in 0..14 {
                set(&mut cpu, i, t.init.0.v[i]);
            }
            for &(a, v) in &t.init.1 {
                bus.ram[a as usize & 0xFF_FFFF] = v;
            }
            let mut steps = 0;
            loop {
                let r = cpu.step(&mut bus);
                steps += 1;
                if cpu.halted || matches!(r, Step::Halted | Step::Shutdown) || steps > 300 {
                    break;
                }
            }
            // compare
            let mut errs = Vec::new();
            for i in 0..14 {
                let expect = if t.fina.0.mask & (1 << i) != 0 { t.fina.0.v[i] } else { t.init.0.v[i] };
                let mut m: u16 = 0xFFFF;
                if let Some(tm) = &top_mask
                    && tm.mask & (1 << i) != 0
                {
                    m &= tm.v[i];
                }
                if let Some(tm) = &t.rmsk
                    && tm.mask & (1 << i) != 0
                {
                    m &= tm.v[i];
                }
                let got = get(&cpu, i);
                if got & m != expect & m {
                    errs.push(format!("{}: got {:04X} want {:04X} (mask {:04X})", NAMES[i], got, expect, m));
                }
            }
            for &(a, v) in &t.fina.1 {
                let got = bus.ram[a as usize & 0xFF_FFFF];
                let mut ok = got == v;
                if !ok
                    && let Some((_, fa)) = t.excp
                    && (a == fa || a == fa + 1)
                {
                    // flags pushed by an exception: undefined flags masked
                    let mut m = 0xFFu8;
                    if let Some(tm) = &top_mask
                        && tm.mask & (1 << 13) != 0
                    {
                        m = if a == fa { tm.v[13] as u8 } else { (tm.v[13] >> 8) as u8 };
                    }
                    ok = got & m == v & m;
                }
                if !ok {
                    errs.push(format!("mem {:06X}: got {:02X} want {:02X}", a, got, v));
                }
            }
            // clean memory touched
            for &(a, _) in t.init.1.iter().chain(t.fina.1.iter()) {
                bus.ram[a as usize & 0xFF_FFFF] = 0;
            }
            total += 1;
            if !errs.is_empty() {
                fails += 1;
                if first.is_none() {
                    first = Some(format!("{} excp={:?} init_ip={:04X} bp={:04X} si={:04X} [{}] {}", t.name, t.excp.map(|e| e.0), t.init.0.v[12], t.init.0.v[9], t.init.0.v[10], t.hash, errs.join("; ")));
                }
                if verbose {
                    println!("  FAIL {} init={:04X?} excp={:?} {}", t.name, t.init.0.v, t.excp, errs.join("; "));
                }
            }
        }
        total_fail += fails;
        let fname = f.file_name().unwrap().to_string_lossy().to_string();
        if fails > 0 {
            println!("{:12} {:5}/{:5} failed  e.g. {}", fname, fails, tests.len(), first.unwrap_or_default());
        }
    }
    println!("total: {} tests, {} failed", total, total_fail);
}
