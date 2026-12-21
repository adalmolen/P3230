//! Disk images: floppy diskettes and hard disks, file or memory backed.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiskKind {
    Floppy,
    Hard,
}

pub struct Disk {
    pub path: Option<PathBuf>,
    file: Option<File>,
    pub mem: Option<Vec<u8>>,
    pub cyls: u32,
    pub heads: u32,
    pub spt: u32,
    pub size: u64,
    pub readonly: bool,
    pub kind: DiskKind,
    /// sectors written since the last time the owner looked (host drive sync)
    pub written: Vec<u32>,
    pub track_writes: bool,
}

/// Geometry for the usual PC diskette sizes.
pub fn floppy_geometry(size: u64) -> Option<(u32, u32, u32)> {
    Some(match size {
        163_840 => (40, 1, 8),
        184_320 => (40, 1, 9),
        327_680 => (40, 2, 8),
        368_640 => (40, 2, 9),
        737_280 => (80, 2, 9),
        1_228_800 => (80, 2, 15),
        1_474_560 => (80, 2, 18),
        1_720_320 => (80, 2, 21),
        2_949_120 => (80, 2, 36),
        _ => return None,
    })
}

impl Disk {
    pub fn open(path: &Path, kind: DiskKind, geometry: Option<(u32, u32, u32)>) -> std::io::Result<Disk> {
        let (file, readonly) = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => (f, false),
            Err(_) => (File::open(path)?, true),
        };
        let size = file.metadata()?.len();
        let (cyls, heads, spt) = match geometry {
            Some(g) => g,
            None => match kind {
                DiskKind::Floppy => match floppy_geometry(size) {
                    Some(g) => g,
                    None => Self::bpb_geometry(&file).unwrap_or((80, 2, 18)),
                },
                DiskKind::Hard => {
                    let spt = 17;
                    let heads = 5;
                    ((size / 512 / (spt * heads)) as u32, heads as u32, spt as u32)
                }
            },
        };
        Ok(Disk { path: Some(path.to_path_buf()), file: Some(file), mem: None, cyls, heads, spt, size, readonly, kind, written: Vec::new(), track_writes: false })
    }

    fn bpb_geometry(mut f: &File) -> Option<(u32, u32, u32)> {
        let mut b = [0u8; 512];
        f.seek(SeekFrom::Start(0)).ok()?;
        f.read_exact(&mut b).ok()?;
        let spt = u16::from_le_bytes([b[24], b[25]]) as u32;
        let heads = u16::from_le_bytes([b[26], b[27]]) as u32;
        let total = u16::from_le_bytes([b[19], b[20]]) as u32;
        if spt == 0 || heads == 0 || spt > 63 || heads > 2 || total == 0 {
            return None;
        }
        Some((total / (spt * heads), heads, spt))
    }

    pub fn from_memory(data: Vec<u8>, cyls: u32, heads: u32, spt: u32, kind: DiskKind) -> Disk {
        let size = data.len() as u64;
        Disk { path: None, file: None, mem: Some(data), cyls, heads, spt, size, readonly: false, kind, written: Vec::new(), track_writes: false }
    }

    /// Create a blank (zero filled) image file of the given size.
    pub fn create_blank(path: &Path, size: u64) -> std::io::Result<()> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let f = File::create(path)?;
        f.set_len(size)?;
        Ok(())
    }

    pub fn sectors(&self) -> u32 {
        (self.size / 512) as u32
    }

    pub fn chs_to_lba(&self, c: u32, h: u32, s: u32) -> Option<u32> {
        if s == 0 || s > self.spt || h >= self.heads {
            return None;
        }
        let lba = (c * self.heads + h) * self.spt + (s - 1);
        if lba >= self.sectors() { None } else { Some(lba) }
    }

    pub fn read(&mut self, lba: u32, buf: &mut [u8]) -> bool {
        let off = lba as u64 * 512;
        if off + buf.len() as u64 > self.size {
            return false;
        }
        if let Some(m) = &self.mem {
            buf.copy_from_slice(&m[off as usize..off as usize + buf.len()]);
            return true;
        }
        let Some(f) = self.file.as_mut() else { return false };
        f.seek(SeekFrom::Start(off)).is_ok() && f.read_exact(buf).is_ok()
    }

    pub fn write(&mut self, lba: u32, buf: &[u8]) -> bool {
        if self.readonly {
            return false;
        }
        let off = lba as u64 * 512;
        if off + buf.len() as u64 > self.size {
            return false;
        }
        if self.track_writes {
            for i in 0..(buf.len() / 512) as u32 {
                self.written.push(lba + i);
            }
        }
        if let Some(m) = &mut self.mem {
            m[off as usize..off as usize + buf.len()].copy_from_slice(buf);
            return true;
        }
        let Some(f) = self.file.as_mut() else { return false };
        f.seek(SeekFrom::Start(off)).is_ok() && f.write_all(buf).is_ok()
    }

    pub fn flush(&mut self) {
        if let Some(f) = self.file.as_mut() {
            let _ = f.flush();
        }
    }

    pub fn name(&self) -> String {
        self.path.as_ref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "(memory)".into())
    }
}

/// Write a freshly formatted (FAT12) blank diskette image.
pub fn create_formatted_floppy(path: &Path, size: u64) -> std::io::Result<()> {
    let (cyls, heads, spt) = floppy_geometry(size).ok_or_else(|| std::io::Error::other("unsupported floppy size"))?;
    let total = cyls * heads * spt;
    let (spc, root, media, spf) = match size {
        368_640 => (2u8, 112u16, 0xFDu8, 2u16),
        737_280 => (2, 112, 0xF9, 3),
        1_228_800 => (1, 224, 0xF9, 7),
        1_474_560 => (1, 224, 0xF0, 9),
        _ => (1, 224, 0xF0, 9),
    };
    let mut img = vec![0u8; size as usize];
    let b = &mut img[0..512];
    b[0] = 0xEB;
    b[1] = 0x3C;
    b[2] = 0x90;
    b[3..11].copy_from_slice(b"MSDOS5.0");
    b[11..13].copy_from_slice(&512u16.to_le_bytes());
    b[13] = spc;
    b[14..16].copy_from_slice(&1u16.to_le_bytes());
    b[16] = 2;
    b[17..19].copy_from_slice(&root.to_le_bytes());
    b[19..21].copy_from_slice(&(total as u16).to_le_bytes());
    b[21] = media;
    b[22..24].copy_from_slice(&spf.to_le_bytes());
    b[24..26].copy_from_slice(&(spt as u16).to_le_bytes());
    b[26..28].copy_from_slice(&(heads as u16).to_le_bytes());
    b[36] = 0x00;
    b[38] = 0x29;
    b[39..43].copy_from_slice(&0x1987_3230u32.to_le_bytes());
    b[43..54].copy_from_slice(b"NO NAME    ");
    b[54..62].copy_from_slice(b"FAT12   ");
    // boot code: print a message and wait for a key, then reboot
    let msg = b"\r\nNon-System disk or disk error\r\nReplace and press any key when ready\r\n\0";
    let code: [u8; 20] = [
        0x31, 0xC0, 0x8E, 0xD8, // xor ax,ax; mov ds,ax
        0xBE, 0x00, 0x00, // mov si, msg (patched)
        0xAC, // lodsb
        0x08, 0xC0, // or al,al
        0x74, 0x06, // jz +6
        0xB4, 0x0E, // mov ah,0e
        0xCD, 0x10, // int 10
        0xEB, 0xF5, // jmp lodsb
        0x90, 0x90,
    ];
    let code_off = 0x3E;
    b[code_off..code_off + code.len()].copy_from_slice(&code);
    // after printing: wait key, int 19
    let tail: [u8; 6] = [0x31, 0xC0, 0xCD, 0x16, 0xCD, 0x19];
    let tail_off = code_off + 18;
    b[tail_off..tail_off + 6].copy_from_slice(&tail);
    let msg_off = tail_off + 6;
    b[msg_off..msg_off + msg.len()].copy_from_slice(msg);
    let addr = 0x7C00 + msg_off as u16;
    b[code_off + 5..code_off + 7].copy_from_slice(&addr.to_le_bytes());
    b[510] = 0x55;
    b[511] = 0xAA;
    for f in 0..2 {
        let o = 512 + f * spf as usize * 512;
        img[o] = media;
        img[o + 1] = 0xFF;
        img[o + 2] = 0xFF;
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(path, img)
}
