//! Builds small SWF files byte by byte and plays them.

use rp_core::{Input, Machine};
use rp_flash::Flash;

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: usize,
}

impl Bits {
    fn put(&mut self, value: i32, count: usize) -> &mut Self {
        for i in (0..count).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            *self.bytes.last_mut().unwrap() |= ((value >> i & 1) as u8) << (7 - self.used % 8);
            self.used += 1;
        }
        self
    }
}

fn rect(x_max: i32, y_max: i32) -> Vec<u8> {
    Bits::default().put(16, 5).put(0, 16).put(x_max, 16).put(0, 16).put(y_max, 16).bytes.clone()
}

fn tag(code: u16, body: &[u8]) -> Vec<u8> {
    let mut out = (code << 6 | 0x3F).to_le_bytes().to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

/// A 10 x 10 pixel square with its corner at (0, 0).
fn square(id: u16, color: [u8; 3]) -> Vec<u8> {
    let mut body = id.to_le_bytes().to_vec();
    body.extend(rect(200, 200));
    body.extend([1, 0]);
    body.extend(color);
    body.push(0);
    let mut b = Bits::default();
    b.put(1, 4).put(0, 4);
    b.put(0b000100, 6).put(1, 1); // Use fill 1 on the right.
    for (vertical, delta) in [(0, 200), (1, 200), (0, -200), (1, -200)] {
        b.put(0b11, 2).put(8, 4).put(0, 1).put(vertical, 1).put(delta, 10);
    }
    b.put(0, 6);
    body.extend(b.bytes);
    tag(2, &body)
}

fn place(id: u16, depth: u16, x: i32, y: i32) -> Vec<u8> {
    let mut body = vec![0b110];
    body.extend(depth.to_le_bytes());
    body.extend(id.to_le_bytes());
    body.extend(&Bits::default().put(0, 2).put(16, 5).put(x * 20, 16).put(y * 20, 16).bytes);
    tag(26, &body)
}

fn move_to(depth: u16, x: i32, y: i32) -> Vec<u8> {
    let mut body = vec![0b101];
    body.extend(depth.to_le_bytes());
    body.extend(&Bits::default().put(0, 2).put(16, 5).put(x * 20, 16).put(y * 20, 16).bytes);
    tag(26, &body)
}

fn sprite(id: u16, tags: &[Vec<u8>]) -> Vec<u8> {
    let mut body = id.to_le_bytes().to_vec();
    body.extend([1, 0]);
    body.extend(tags.concat());
    body.extend([0, 0]);
    tag(39, &body)
}

fn show() -> Vec<u8> {
    tag(1, &[])
}

/// A 40 x 30 stage at 24 frames per second.
fn swf(tags: &[Vec<u8>]) -> Vec<u8> {
    let mut body = rect(800, 600);
    body.extend([0, 24, 1, 0]);
    body.extend(tags.concat());
    body.extend([0, 0]);
    let mut file = b"FWS\x08".to_vec();
    file.extend((body.len() as u32 + 8).to_le_bytes());
    file.extend(body);
    file
}

fn open(file: &[u8]) -> Flash {
    Flash::new(rp_swf::parse(file).unwrap()).unwrap()
}

fn step(flash: &mut Flash) {
    flash.run_frame(&Input::default()).unwrap();
}

fn pixel(flash: &Flash, x: usize, y: usize) -> u32 {
    flash.framebuffer()[y * flash.size().0 + x]
}

const RED: u32 = 0xFF0000;
const WHITE: u32 = 0xFFFFFF;

fn moving_square() -> Vec<u8> {
    swf(&[square(1, [255, 0, 0]), place(1, 1, 0, 0), show(), move_to(1, 20, 10), show()])
}

#[test]
fn draws_moves_and_loops() {
    let mut flash = open(&moving_square());
    assert_eq!(flash.size(), (40, 30));
    assert_eq!(flash.frame_rate(), 24.0);
    step(&mut flash);
    assert_eq!((pixel(&flash, 5, 5), pixel(&flash, 25, 15)), (RED, WHITE));
    assert_eq!((pixel(&flash, 9, 9), pixel(&flash, 10, 10)), (RED, WHITE));
    step(&mut flash);
    assert_eq!((pixel(&flash, 5, 5), pixel(&flash, 25, 15)), (WHITE, RED));
    step(&mut flash);
    assert_eq!((pixel(&flash, 5, 5), pixel(&flash, 25, 15)), (RED, WHITE));
}

#[test]
fn background_and_nested_sprite_positions() {
    let mut flash = open(&swf(&[
        tag(9, &[0, 0, 255]),
        square(1, [255, 0, 0]),
        sprite(2, &[place(1, 1, 10, 0), show()]),
        place(2, 1, 10, 10),
        show(),
    ]));
    step(&mut flash);
    assert_eq!(pixel(&flash, 5, 5), 0x0000FF);
    assert_eq!(pixel(&flash, 25, 15), RED);
}

#[test]
fn sprite_bombs_are_limited() {
    // Each sprite holds ten of the previous one: 10^12 squares if allowed.
    let mut tags = vec![square(1, [255, 0, 0])];
    for id in 2..14 {
        let mut inner: Vec<_> = (0..10).map(|depth| place(id - 1, depth, 0, 0)).collect();
        inner.push(show());
        tags.push(sprite(id, &inner));
    }
    tags.extend([place(13, 1, 0, 0), show()]);
    let mut flash = open(&swf(&tags));
    step(&mut flash);
    assert!((1..=50_000).contains(&flash.object_count()));
}

#[test]
fn sprite_containing_itself_is_limited() {
    let mut flash = open(&swf(&[sprite(1, &[place(1, 1, 0, 0), show()]), place(1, 1, 0, 0), show()]));
    step(&mut flash);
    assert!(flash.object_count() <= 65);
}

#[test]
fn damaged_files_never_panic() {
    let original = moving_square();
    let mut seed = 7u32;
    let mut random = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize
    };
    for round in 0..3000 {
        let mut file = original.clone();
        for _ in 0..1 + round % 4 {
            let at = 8 + random() % (file.len() - 8);
            file[at] = random() as u8;
        }
        if round % 5 == 0 {
            file.truncate(8 + random() % (file.len() - 8));
        }
        if let Ok(mut flash) = rp_swf::parse(&file).and_then(Flash::new) {
            (0..3).for_each(|_| step(&mut flash));
        }
    }
}
