//! Settings file (p3230.toml in the data folder).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Hard disk image for drive C: (40 MB). Created empty when missing.
    pub hdd: String,
    /// Diskette image in drive A: (5.25" 1.2 MB) at power on.
    pub floppy_a: String,
    /// Diskette image in drive B: (3.5" 1.44 MB) at power on.
    pub floppy_b: String,
    /// Host folder offered to DOS as hard disk D:. Empty = off.
    pub host_dir: String,
    /// Write changes made by DOS on D: back to the host folder.
    pub host_write_back: bool,
    /// Diskette and hard disk access at the speed of the real drives.
    pub authentic_disk_speed: bool,
    /// Drive motor, head and fan noises.
    pub drive_sounds: bool,
    /// Master volume 0.0 - 1.0.
    pub volume: f32,
    /// CRT look (scanlines, glow, curvature shading).
    pub crt_effect: bool,
    /// Window scale factor (1 = 1024x800).
    pub window_scale: f32,
    /// Folder where the file dialogs start for diskette images.
    pub floppy_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            hdd: "hdd-c.img".into(),
            floppy_a: String::new(),
            floppy_b: String::new(),
            host_dir: "HOST".into(),
            host_write_back: true,
            authentic_disk_speed: true,
            drive_sounds: true,
            volume: 0.8,
            crt_effect: true,
            window_scale: 1.0,
            floppy_dir: "floppies".into(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("P3230_HOME") {
        return PathBuf::from(d);
    }
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join("P3230")
}

impl Config {
    pub fn load_or_create(path: &Path) -> Config {
        if let Ok(s) = std::fs::read_to_string(path) {
            match toml::from_str::<Config>(&s) {
                Ok(c) => return c,
                Err(e) => eprintln!("p3230: error in {}: {}", path.display(), e),
            }
            return Config::default();
        }
        let c = Config::default();
        c.save(path);
        c
    }

    pub fn save(&self, path: &Path) {
        if let Some(p) = path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let header = "# Philips P3230 emulator settings\n# Paths are relative to this folder unless absolute.\n\n";
        if let Ok(s) = toml::to_string_pretty(self) {
            let _ = std::fs::write(path, format!("{}{}", header, s));
        }
    }

    pub fn resolve(base: &Path, p: &str) -> Option<PathBuf> {
        if p.trim().is_empty() {
            return None;
        }
        let pb = PathBuf::from(p);
        Some(if pb.is_absolute() { pb } else { base.join(pb) })
    }
}
