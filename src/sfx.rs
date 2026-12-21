//! Mechanical sounds of the machine: floppy drive motors and head steps,
//! hard disk spin and seek noise, and the power supply fan.

pub struct Sfx {
    seed: u32,
    pub floppy_motor: [bool; 2],
    motor_phase: f32,
    motor_lp: f32,
    clicks: Vec<(u32, f32, f32)>, // (delay in samples, amplitude, tone)
    voices: Vec<Voice>,
    pub hdd_spin: bool,
    spin_level: f32,
    spin_phase: f32,
    fan_lp: f32,
    pub enabled: bool,
    pub power: bool,
}

struct Voice {
    t: f32,
    amp: f32,
    tone: f32,
    lp: f32,
}

impl Default for Sfx {
    fn default() -> Self {
        Self::new()
    }
}

impl Sfx {
    pub fn new() -> Sfx {
        Sfx {
            seed: 0x1234_5678,
            floppy_motor: [false; 2],
            motor_phase: 0.0,
            motor_lp: 0.0,
            clicks: Vec::new(),
            voices: Vec::new(),
            hdd_spin: false,
            spin_level: 0.0,
            spin_phase: 0.0,
            fan_lp: 0.0,
            enabled: true,
            power: true,
        }
    }

    fn noise(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Head step sounds for a floppy seek over `tracks` tracks.
    pub fn floppy_seek(&mut self, tracks: u32) {
        let n = tracks.min(80);
        for i in 0..n.max(1) {
            // 3 ms step rate
            self.clicks.push((i * 132, 0.22, 0.35));
        }
    }

    /// Short buzz while sectors are read from a floppy.
    pub fn floppy_read(&mut self) {
        self.clicks.push((0, 0.05, 0.15));
    }

    pub fn hdd_seek(&mut self, distance: u32) {
        if distance == 0 {
            self.clicks.push((0, 0.04, 0.6));
        } else {
            let a = 0.10 + (distance as f32 / 977.0).min(1.0) * 0.12;
            self.clicks.push((0, a, 0.5));
            self.clicks.push((300 + distance.min(900) / 2, a * 0.7, 0.45));
        }
    }

    pub fn sample(&mut self, rate: f32) -> f32 {
        if !self.enabled || !self.power {
            return 0.0;
        }
        let mut out = 0.0;
        // power supply fan: soft filtered noise
        let n = self.noise();
        self.fan_lp += (n - self.fan_lp) * 0.02;
        out += self.fan_lp * 0.035;
        // floppy motor: low rumble modulated by the 300 rpm spindle
        if self.floppy_motor[0] || self.floppy_motor[1] {
            self.motor_phase += 5.0 / rate;
            if self.motor_phase > 1.0 {
                self.motor_phase -= 1.0;
            }
            let n = self.noise();
            self.motor_lp += (n - self.motor_lp) * 0.05;
            let m = 0.6 + 0.4 * (self.motor_phase * std::f32::consts::TAU).sin();
            out += self.motor_lp * 0.12 * m;
        }
        // hard disk spindle whine (3600 rpm)
        let target = if self.hdd_spin { 1.0 } else { 0.0 };
        self.spin_level += (target - self.spin_level) * 0.00002;
        if self.spin_level > 0.001 {
            self.spin_phase += 1800.0 * self.spin_level / rate;
            if self.spin_phase > 1.0 {
                self.spin_phase -= 1.0;
            }
            out += (self.spin_phase * std::f32::consts::TAU).sin() * 0.004 * self.spin_level;
        }
        // scheduled clicks
        let mut i = 0;
        while i < self.clicks.len() {
            if self.clicks[i].0 == 0 {
                let (_, amp, tone) = self.clicks.remove(i);
                self.voices.push(Voice { t: 0.0, amp, tone, lp: 0.0 });
            } else {
                self.clicks[i].0 -= 1;
                i += 1;
            }
        }
        let mut k = 0;
        while k < self.voices.len() {
            let n = self.noise();
            let v = &mut self.voices[k];
            v.lp += (n - v.lp) * v.tone;
            let env = (-v.t * 900.0).exp();
            out += v.lp * v.amp * env * 2.5;
            v.t += 1.0 / rate;
            if env < 0.001 {
                self.voices.swap_remove(k);
            } else {
                k += 1;
            }
        }
        if self.voices.len() > 64 {
            self.voices.drain(0..32);
        }
        out
    }
}
