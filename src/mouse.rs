//! Mouse: the movement and buttons of the host mouse, offered two ways.
//!
//! * A built-in INT 33h mouse driver (in the BIOS), so DOS programs find a
//!   mouse without loading MOUSE.COM. The cursor is drawn by the emulator
//!   on top of the picture.
//! * A Microsoft serial mouse on COM1 (8250 UART at 3F8h, IRQ 4) for
//!   programs and drivers that talk to the hardware themselves (CTMOUSE,
//!   MOUSE.COM, Windows 3.x).

use std::collections::VecDeque;

pub const BTN_LEFT: u8 = 1;
pub const BTN_RIGHT: u8 = 2;
pub const BTN_MIDDLE: u8 = 4;

#[derive(Clone, Copy, Default)]
pub struct ButtonLog {
    pub count: u16,
    pub x: i32,
    pub y: i32,
}

/// State of the built-in INT 33h driver.
pub struct Mouse {
    /// position in virtual screen coordinates
    pub x: f64,
    pub y: f64,
    pub buttons: u8,
    pub min_x: i32,
    pub max_x: i32,
    pub min_y: i32,
    pub max_y: i32,
    /// cursor shown when 0, hidden when negative
    pub visible: i32,
    /// mickeys per 8 pixels
    pub ratio_x: f64,
    pub ratio_y: f64,
    /// motion counters for function 0Bh
    pub mickey_x: f64,
    pub mickey_y: f64,
    pub press: [ButtonLog; 3],
    pub release: [ButtonLog; 3],
    /// user event handler (function 0Ch)
    pub handler_mask: u16,
    pub handler: (u16, u16),
    /// events waiting for the user handler
    pub events: u16,
    /// a handler call is running
    pub in_handler: bool,
    pub enabled: bool,
    /// graphics cursor hot spot (function 09h)
    pub hot_x: i32,
    pub hot_y: i32,
    /// a program has called INT 33h (so the frontend shows the cursor)
    pub used: bool,
}

impl Default for Mouse {
    fn default() -> Self {
        Self::new()
    }
}

impl Mouse {
    pub fn new() -> Mouse {
        Mouse {
            x: 320.0,
            y: 100.0,
            buttons: 0,
            min_x: 0,
            max_x: 639,
            min_y: 0,
            max_y: 199,
            visible: -1,
            ratio_x: 8.0,
            ratio_y: 16.0,
            mickey_x: 0.0,
            mickey_y: 0.0,
            press: [ButtonLog::default(); 3],
            release: [ButtonLog::default(); 3],
            handler_mask: 0,
            handler: (0, 0),
            events: 0,
            in_handler: false,
            enabled: true,
            hot_x: 0,
            hot_y: 0,
            used: false,
        }
    }

    /// Function 0: reset for the given virtual screen height.
    pub fn reset(&mut self, height: i32) {
        let used = self.used;
        let buttons = self.buttons;
        *self = Mouse::new();
        self.used = used;
        self.buttons = buttons;
        self.max_y = height - 1;
        self.x = 320.0;
        self.y = (height / 2) as f64;
    }

    pub fn ix(&self) -> i32 {
        (self.x as i32).clamp(self.min_x, self.max_x)
    }

    pub fn iy(&self) -> i32 {
        (self.y as i32).clamp(self.min_y, self.max_y)
    }

    /// Host mouse moved by (mx, my) mickeys.
    pub fn motion(&mut self, mx: f64, my: f64) {
        if !self.enabled || (mx == 0.0 && my == 0.0) {
            return;
        }
        self.mickey_x += mx;
        self.mickey_y += my;
        self.x = (self.x + mx * 8.0 / self.ratio_x).clamp(self.min_x as f64, self.max_x as f64 + 0.999);
        self.y = (self.y + my * 8.0 / self.ratio_y).clamp(self.min_y as f64, self.max_y as f64 + 0.999);
        self.events |= 1;
    }

    /// Host pointer at virtual-screen position (vx, vy), moved (dx, dy)
    /// virtual pixels since the last frame: put the PC's pointer exactly
    /// there, so it never drifts away from the host's. The mickeys follow
    /// the host's movement, also when a program keeps re-centring the
    /// pointer to read them.
    pub fn move_to(&mut self, vx: f64, vy: f64, dx: f64, dy: f64) {
        if !self.enabled {
            return;
        }
        let nx = vx.clamp(self.min_x as f64, self.max_x as f64 + 0.999);
        let ny = vy.clamp(self.min_y as f64, self.max_y as f64 + 0.999);
        let moved = nx as i32 != self.x as i32 || ny as i32 != self.y as i32;
        self.x = nx;
        self.y = ny;
        if dx != 0.0 || dy != 0.0 {
            self.mickey_x += dx * self.ratio_x / 8.0;
            self.mickey_y += dy * self.ratio_y / 8.0;
            self.events |= 1;
        } else if moved {
            self.events |= 1;
        }
    }

    /// New button state from the host.
    pub fn set_buttons(&mut self, b: u8) {
        if !self.enabled {
            return;
        }
        let (x, y) = (self.ix(), self.iy());
        for i in 0..3 {
            let bit = 1u8 << i;
            let ev_bit = [1u16, 3, 5][i];
            if b & bit != 0 && self.buttons & bit == 0 {
                self.press[i].count = self.press[i].count.saturating_add(1);
                self.press[i].x = x;
                self.press[i].y = y;
                self.events |= 1 << ev_bit;
            } else if b & bit == 0 && self.buttons & bit != 0 {
                self.release[i].count = self.release[i].count.saturating_add(1);
                self.release[i].x = x;
                self.release[i].y = y;
                self.events |= 1 << (ev_bit + 1);
            }
        }
        self.buttons = b;
    }

    /// Events for the user handler, if one is installed.
    pub fn handler_due(&self) -> bool {
        self.enabled && !self.in_handler && self.handler_mask & self.events != 0 && self.handler != (0, 0)
    }
}

/// 8250 UART on COM1 with a Microsoft serial mouse attached.
pub struct SerialMouse {
    ier: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    dll: u8,
    dlm: u8,
    /// byte in the receive buffer register
    rbr: Option<u8>,
    /// bytes the mouse still has to send
    out: VecDeque<u8>,
    /// transmitter-empty interrupt pending
    thre: bool,
    next_byte: u64,
    /// movement and buttons not yet sent
    dx: f64,
    dy: f64,
    buttons: u8,
    sent_buttons: u8,
    pub irq: bool,
}

impl Default for SerialMouse {
    fn default() -> Self {
        Self::new()
    }
}

impl SerialMouse {
    pub fn new() -> SerialMouse {
        SerialMouse {
            ier: 0,
            lcr: 0,
            mcr: 0,
            scr: 0,
            dll: 0x60,
            dlm: 0,
            rbr: None,
            out: VecDeque::new(),
            thre: false,
            next_byte: 0,
            dx: 0.0,
            dy: 0.0,
            buttons: 0,
            sent_buttons: 0,
            irq: false,
        }
    }

    fn powered(&self) -> bool {
        // the mouse takes its power from DTR and RTS
        self.mcr & 0x03 == 0x03
    }

    pub fn motion(&mut self, mx: f64, my: f64, buttons: u8) {
        if self.powered() {
            self.dx += mx;
            self.dy += my;
            self.buttons = buttons;
        }
    }

    fn irq_line(&self) -> bool {
        let rx = self.ier & 1 != 0 && self.rbr.is_some();
        let tx = self.ier & 2 != 0 && self.thre;
        self.mcr & 0x08 != 0 && (rx || tx)
    }

    pub fn read(&mut self, port: u16) -> u8 {
        let dlab = self.lcr & 0x80 != 0;
        let v = match port & 7 {
            0 if dlab => self.dll,
            0 => self.rbr.take().unwrap_or(0),
            1 if dlab => self.dlm,
            1 => self.ier,
            2 => {
                if self.ier & 1 != 0 && self.rbr.is_some() {
                    0x04
                } else if self.ier & 2 != 0 && self.thre {
                    self.thre = false;
                    0x02
                } else {
                    0x01
                }
            }
            3 => self.lcr,
            4 => self.mcr,
            5 => 0x60 | self.rbr.is_some() as u8,
            6 => {
                if self.mcr & 0x10 != 0 {
                    // loopback
                    ((self.mcr & 0x0C) << 4) | ((self.mcr & 0x01) << 5) | ((self.mcr & 0x02) << 3)
                } else if self.powered() {
                    0x30
                } else {
                    0x00
                }
            }
            _ => self.scr,
        };
        self.irq = self.irq_line();
        v
    }

    pub fn write(&mut self, port: u16, v: u8, now: u64) {
        let dlab = self.lcr & 0x80 != 0;
        match port & 7 {
            0 if dlab => self.dll = v,
            0 => self.thre = true,
            1 if dlab => self.dlm = v,
            1 => {
                self.ier = v & 0x0F;
                if v & 2 != 0 {
                    self.thre = true;
                }
            }
            3 => self.lcr = v,
            4 => {
                let was = self.powered();
                self.mcr = v & 0x1F;
                if self.powered() && !was {
                    // mouse powers up and identifies itself
                    self.out.clear();
                    self.rbr = None;
                    self.out.push_back(b'M');
                    self.dx = 0.0;
                    self.dy = 0.0;
                    self.sent_buttons = self.buttons;
                    self.next_byte = now + 1_000_000;
                } else if !self.powered() {
                    self.out.clear();
                }
            }
            7 => self.scr = v,
            _ => {}
        }
        self.irq = self.irq_line();
    }

    /// Advance time; returns true on a rising interrupt edge.
    pub fn tick(&mut self, now: u64, cpu_hz: u64) -> bool {
        let before = self.irq;
        if self.powered() {
            if self.out.is_empty() && (self.dx.abs() >= 1.0 || self.dy.abs() >= 1.0 || self.buttons != self.sent_buttons) {
                let dx = self.dx.clamp(-127.0, 127.0) as i32;
                let dy = self.dy.clamp(-127.0, 127.0) as i32;
                self.dx -= dx as f64;
                self.dy -= dy as f64;
                let b = self.buttons;
                self.sent_buttons = b;
                let l = (b & BTN_LEFT != 0) as u8;
                let r = (b & BTN_RIGHT != 0) as u8;
                let (dxb, dyb) = (dx as u8, dy as u8);
                self.out.push_back(0x40 | (l << 5) | (r << 4) | ((dyb >> 4) & 0x0C) | ((dxb >> 6) & 0x03));
                self.out.push_back(dxb & 0x3F);
                self.out.push_back(dyb & 0x3F);
            }
            if self.rbr.is_none() && now >= self.next_byte
                && let Some(b) = self.out.pop_front()
            {
                self.rbr = Some(b);
                // 1200 baud, 7 data bits, 1 stop bit
                self.next_byte = now + cpu_hz * 9 / 1200;
            }
        }
        self.irq = self.irq_line();
        self.irq && !before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_to_follows_host_and_counts_mickeys() {
        let mut m = Mouse::new();
        m.reset(200);
        m.move_to(100.0, 50.0, 0.0, 0.0);
        assert_eq!((m.ix(), m.iy()), (100, 50));
        m.move_to(108.0, 54.0, 8.0, 4.0);
        assert_eq!((m.ix(), m.iy()), (108, 54));
        assert_eq!((m.mickey_x as i32, m.mickey_y as i32), (8, 8));
        // outside the program's range: clamped, never lost
        m.move_to(900.0, -5.0, 0.0, 0.0);
        assert_eq!((m.ix(), m.iy()), (639, 0));
    }
}
