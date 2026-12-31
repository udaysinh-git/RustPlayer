//! Writes SWF files.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

/// Packs values of any number of bits together.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    fn put(&mut self, value: i32, count: u32) {
        for bit in (0..count).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if let Some(last) = self.bytes.last_mut() {
                *last |= ((value >> bit & 1) as u8) << (7 - self.used % 8);
            }
            self.used += 1;
        }
    }
}

/// Bits a number needs, with one for its sign.
fn signed_size(value: i32) -> u32 {
    33 - (if value < 0 { !value } else { value }).leading_zeros()
}

/// A game made of code alone.
pub struct Program<'a> {
    /// In pixels.
    pub width: u32,
    pub height: u32,
    pub frame_rate: f64,
    pub background: [u8; 3],
    /// Compiled ActionScript 3.
    pub script: &'a [u8],
    /// The class of the main movie, with its package.
    pub class: &'a str,
}

fn tag(out: &mut Vec<u8>, code: u16, body: &[u8]) {
    if body.len() < 0x3F {
        out.extend((code << 6 | body.len() as u16).to_le_bytes());
    } else {
        out.extend((code << 6 | 0x3F).to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
    }
    out.extend(body);
}

impl Program<'_> {
    pub fn write(&self) -> Vec<u8> {
        let mut size = Bits::default();
        let edges = [0, self.width as i32 * 20, 0, self.height as i32 * 20];
        let bits = edges.into_iter().map(signed_size).max().unwrap_or(1);
        size.put(bits as i32, 5);
        edges.into_iter().for_each(|n| size.put(n, bits));
        let mut body = size.bytes;
        body.extend(((self.frame_rate.clamp(0.01, 255.0) * 256.0) as u16).to_le_bytes());
        body.extend(1u16.to_le_bytes());

        tag(&mut body, 69, &[0x08, 0, 0, 0]); // This movie has ActionScript 3.
        tag(&mut body, 9, &self.background);
        // Flags and an empty name.
        tag(&mut body, 82, &[&[0; 5], self.script].concat());
        let mut symbols = vec![1, 0, 0, 0];
        symbols.extend(self.class.as_bytes());
        symbols.push(0);
        tag(&mut body, 76, &symbols);
        tag(&mut body, 1, &[]);
        tag(&mut body, 0, &[]);

        let mut packed = ZlibEncoder::new(Vec::new(), Compression::best());
        let packed = packed.write_all(&body).and_then(|()| packed.finish());
        let (kind, content) = match packed {
            Ok(packed) => (b'C', packed),
            Err(_) => (b'F', body.clone()),
        };
        let mut file = vec![kind, b'W', b'S', 15];
        file.extend((body.len() as u32 + 8).to_le_bytes());
        file.extend(content);
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn we_can_read_what_we_write() {
        let script = [7; 100];
        let program = Program {
            width: 640,
            height: 481,
            frame_rate: 30.0,
            background: [1, 2, 3],
            script: &script,
            class: "game.Main",
        };
        let movie = crate::parse(&program.write()).unwrap();
        assert_eq!((movie.stage.x_max, movie.stage.y_max), (12_800, 9_620));
        assert_eq!((movie.frame_rate, movie.background, movie.as3), (30.0, [1, 2, 3, 255], true));
        assert_eq!(movie.scripts[0].data, script);
        assert_eq!(movie.symbols, [(0, "game.Main".to_string())]);
        assert_eq!((movie.timeline.len(), movie.damaged), (1, 0));
    }

    #[test]
    fn signs_have_room() {
        assert_eq!([0, 1, -1, 2, -2, -3].map(signed_size), [1, 2, 1, 3, 2, 3]);
    }
}
