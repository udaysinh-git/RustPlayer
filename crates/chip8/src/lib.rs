//! CHIP-8 interpreter. Uses the common modern behaviour: shifts work on VX in
//! place, and FX55/FX65 leave I unchanged.

use rp_core::{Error, Input, Machine, Result};

const WIDTH: usize = 64;
const HEIGHT: usize = 32;
const START: usize = 0x200;
const MEMORY: usize = 0x1000;
const STEPS_PER_FRAME: usize = 11;
const ON: u32 = 0x00E8_E8E8;
const OFF: u32 = 0x0010_1010;

const FONT: [u8; 80] = [
    0xF0, 0x90, 0x90, 0x90, 0xF0, 0x20, 0x60, 0x20, 0x20, 0x70, 0xF0, 0x10, 0xF0, 0x80, 0xF0, 0xF0,
    0x10, 0xF0, 0x10, 0xF0, 0x90, 0x90, 0xF0, 0x10, 0x10, 0xF0, 0x80, 0xF0, 0x10, 0xF0, 0xF0, 0x80,
    0xF0, 0x90, 0xF0, 0xF0, 0x10, 0x20, 0x40, 0x40, 0xF0, 0x90, 0xF0, 0x90, 0xF0, 0xF0, 0x90, 0xF0,
    0x10, 0xF0, 0xF0, 0x90, 0xF0, 0x90, 0x90, 0xE0, 0x90, 0xE0, 0x90, 0xE0, 0xF0, 0x80, 0x80, 0x80,
    0xF0, 0xE0, 0x90, 0x90, 0x90, 0xE0, 0xF0, 0x80, 0xF0, 0x80, 0xF0, 0xF0, 0x80, 0xF0, 0x80, 0x80,
];

pub struct Chip8 {
    memory: [u8; MEMORY],
    v: [u8; 16],
    i: u16,
    pc: u16,
    stack: Vec<u16>,
    delay: u8,
    sound: u8,
    /// Key that FX0A saw go down and is waiting to see released.
    held: Option<u8>,
    random: u32,
    screen: Vec<u32>,
}

impl Chip8 {
    pub fn new(rom: &[u8]) -> Result<Self> {
        if rom.is_empty() || rom.len() > MEMORY - START {
            return Err(Error::new(format!(
                "a CHIP-8 game must be 1 to {} bytes, this file is {}",
                MEMORY - START,
                rom.len()
            )));
        }
        let mut memory = [0; MEMORY];
        memory[..FONT.len()].copy_from_slice(&FONT);
        memory[START..START + rom.len()].copy_from_slice(rom);
        Ok(Self {
            memory,
            v: [0; 16],
            i: 0,
            pc: START as u16,
            stack: Vec::with_capacity(16),
            delay: 0,
            sound: 0,
            held: None,
            random: 0x2545_F491,
            screen: vec![OFF; WIDTH * HEIGHT],
        })
    }

    fn read(&self, address: usize) -> u8 {
        self.memory[address % MEMORY]
    }

    fn write(&mut self, address: usize, value: u8) {
        self.memory[address % MEMORY] = value;
    }

    fn skip_if(&mut self, condition: bool) {
        if condition {
            self.pc = self.pc.wrapping_add(2);
        }
    }

    fn step(&mut self, keys: u16) -> Result<()> {
        let at = self.pc as usize;
        let op = u16::from_be_bytes([self.read(at), self.read(at + 1)]);
        self.pc = self.pc.wrapping_add(2);
        let nnn = op & 0xFFF;
        let nn = op as u8;
        let n = (op & 0xF) as usize;
        let x = (op >> 8 & 0xF) as usize;
        let y = (op >> 4 & 0xF) as usize;
        let (vx, vy) = (self.v[x], self.v[y]);

        match op >> 12 {
            0x0 if op == 0x00E0 => self.screen.fill(OFF),
            0x0 if op == 0x00EE => {
                self.pc = self
                    .stack
                    .pop()
                    .ok_or_else(|| Error::new("the game returned without a call"))?;
            }
            0x1 => self.pc = nnn,
            0x2 => {
                if self.stack.len() == 16 {
                    return Err(Error::new("the game nested too many calls"));
                }
                self.stack.push(self.pc);
                self.pc = nnn;
            }
            0x3 => self.skip_if(vx == nn),
            0x4 => self.skip_if(vx != nn),
            0x5 if n == 0 => self.skip_if(vx == vy),
            0x6 => self.v[x] = nn,
            0x7 => self.v[x] = vx.wrapping_add(nn),
            0x8 => {
                let (value, flag) = match n {
                    0x0 => (vy, None),
                    0x1 => (vx | vy, None),
                    0x2 => (vx & vy, None),
                    0x3 => (vx ^ vy, None),
                    0x4 => (vx.wrapping_add(vy), Some(vx.checked_add(vy).is_none())),
                    0x5 => (vx.wrapping_sub(vy), Some(vx >= vy)),
                    0x6 => (vx >> 1, Some(vx & 1 == 1)),
                    0x7 => (vy.wrapping_sub(vx), Some(vy >= vx)),
                    0xE => (vx << 1, Some(vx >> 7 == 1)),
                    _ => return Err(unknown(op)),
                };
                self.v[x] = value;
                if let Some(flag) = flag {
                    self.v[0xF] = flag as u8;
                }
            }
            0x9 if n == 0 => self.skip_if(vx != vy),
            0xA => self.i = nnn,
            0xB => self.pc = nnn + self.v[0] as u16,
            0xC => {
                self.random ^= self.random << 13;
                self.random ^= self.random >> 17;
                self.random ^= self.random << 5;
                self.v[x] = (self.random >> 16) as u8 & nn;
            }
            0xD => self.draw(vx, vy, n),
            0xE if nn == 0x9E => self.skip_if(keys >> (vx & 0xF) & 1 == 1),
            0xE if nn == 0xA1 => self.skip_if(keys >> (vx & 0xF) & 1 == 0),
            0xF => match nn {
                0x07 => self.v[x] = self.delay,
                0x0A => self.wait_for_key(x, keys),
                0x15 => self.delay = vx,
                0x18 => self.sound = vx,
                0x1E => self.i = self.i.wrapping_add(vx as u16),
                0x29 => self.i = (vx & 0xF) as u16 * 5,
                0x33 => {
                    let i = self.i as usize;
                    self.write(i, vx / 100);
                    self.write(i + 1, vx / 10 % 10);
                    self.write(i + 2, vx % 10);
                }
                0x55 => (0..=x).for_each(|r| self.write(self.i as usize + r, self.v[r])),
                0x65 => (0..=x).for_each(|r| self.v[r] = self.read(self.i as usize + r)),
                _ => return Err(unknown(op)),
            },
            _ => return Err(unknown(op)),
        }
        Ok(())
    }

    fn wait_for_key(&mut self, x: usize, keys: u16) {
        match self.held {
            Some(key) if keys >> key & 1 == 0 => {
                self.v[x] = key;
                self.held = None;
                return;
            }
            None if keys != 0 => self.held = Some(keys.trailing_zeros() as u8),
            _ => {}
        }
        self.pc = self.pc.wrapping_sub(2);
    }

    fn draw(&mut self, x: u8, y: u8, rows: usize) {
        let (left, top) = (x as usize % WIDTH, y as usize % HEIGHT);
        let mut collided = false;
        for row in 0..rows.min(HEIGHT - top) {
            let bits = self.read(self.i as usize + row);
            for column in 0..8.min(WIDTH - left) {
                if bits >> (7 - column) & 1 == 1 {
                    let pixel = &mut self.screen[(top + row) * WIDTH + left + column];
                    collided |= *pixel == ON;
                    *pixel = if *pixel == ON { OFF } else { ON };
                }
            }
        }
        self.v[0xF] = collided as u8;
    }
}

fn unknown(op: u16) -> Error {
    Error::new(format!("unknown CHIP-8 instruction {op:04X}"))
}

impl Machine for Chip8 {
    fn size(&self) -> (usize, usize) {
        (WIDTH, HEIGHT)
    }

    fn frame_rate(&self) -> f64 {
        60.0
    }

    fn run_frame(&mut self, input: &Input) -> Result<()> {
        for _ in 0..STEPS_PER_FRAME {
            self.step(input.keypad)?;
        }
        self.delay = self.delay.saturating_sub(1);
        self.sound = self.sound.saturating_sub(1);
        Ok(())
    }

    fn framebuffer(&self) -> &[u32] {
        &self.screen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(rom: &[u8], frames: usize) -> Chip8 {
        let mut chip = Chip8::new(rom).unwrap();
        for _ in 0..frames {
            chip.run_frame(&Input::default()).unwrap();
        }
        chip
    }

    #[test]
    fn draws_a_font_digit() {
        // V0 = 0, I = digit 0, draw at (0, 0), then loop forever.
        let chip = run(&[0x60, 0, 0xF0, 0x29, 0xD0, 0x05, 0x12, 0x06], 1);
        let row = |y: usize| -> Vec<bool> {
            (0..5).map(|x| chip.screen[y * WIDTH + x] == ON).collect()
        };
        assert_eq!(row(0), [true, true, true, true, false]);
        assert_eq!(row(1), [true, false, false, true, false]);
    }

    #[test]
    fn carry_flag_wins_when_vf_is_the_target() {
        let chip = run(&[0x6F, 0xFF, 0x61, 0x02, 0x8F, 0x14, 0x12, 0x06], 1);
        assert_eq!(chip.v[0xF], 1);
    }

    #[test]
    fn waits_for_press_and_release() {
        let mut chip = Chip8::new(&[0xF3, 0x0A, 0x12, 0x02]).unwrap();
        chip.run_frame(&Input { keypad: 1 << 7, ..Input::default() }).unwrap();
        assert_eq!(chip.v[3], 0);
        chip.run_frame(&Input::default()).unwrap();
        assert_eq!(chip.v[3], 7);
    }

    #[test]
    fn bad_games_report_errors() {
        assert!(Chip8::new(&[]).is_err());
        assert!(Chip8::new(&[0; 4000]).is_err());
        let endless_calls = [0x22, 0x00];
        let mut chip = Chip8::new(&endless_calls).unwrap();
        assert!((0..3).any(|_| chip.run_frame(&Input::default()).is_err()));
    }

    #[test]
    fn random_bytes_never_panic() {
        let mut seed = 1u32;
        for _ in 0..500 {
            let rom: Vec<u8> = (0..256)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect();
            let mut chip = Chip8::new(&rom).unwrap();
            for _ in 0..30 {
                if chip.run_frame(&Input { keypad: seed as u16, ..Input::default() }).is_err() {
                    break;
                }
            }
        }
    }
}
