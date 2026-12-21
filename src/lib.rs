//! Philips P3230 emulator library.
pub mod bios;
pub mod bus;
pub mod config;
pub mod cpu;
pub mod devices;
pub mod disk;
pub mod ega;
pub mod fdc;
pub mod hostfs;
pub mod keymap;
pub mod machine;
pub mod mouse;
pub mod opl;
pub mod sb;
pub mod sfx;

#[cfg(feature = "audio")]
pub mod audio;
#[cfg(feature = "gui")]
pub mod frontend;
