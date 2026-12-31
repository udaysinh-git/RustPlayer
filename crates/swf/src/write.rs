//! Writes SWF files.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::shape::{Edge, Point, Shape};
use crate::{Font, Sound};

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

    /// An edge of a shape, from where the last one ended.
    fn edge(&mut self, edge: &Edge) {
        let step = |a: Point, b: Point| [b.0 - a.0, b.1 - a.1];
        let steps: Vec<i32> = match edge.control {
            Some(control) => [step(edge.from, control), step(control, edge.to)].concat(),
            None => step(edge.from, edge.to).into(),
        };
        let size = steps.iter().map(|n| signed_size(*n)).max().unwrap_or(2).clamp(2, 17);
        self.put(if edge.control.is_some() { 0b10 } else { 0b11 }, 2);
        self.put(size as i32 - 2, 4);
        if edge.control.is_none() {
            self.put(1, 1); // It can go in any direction.
        }
        steps.into_iter().for_each(|n| self.put(n, size));
    }
}

/// The edges of a letter. All of it has the same fill.
fn glyph(shape: &Shape) -> Vec<u8> {
    let mut bits = Bits::default();
    bits.put(1, 4);
    bits.put(0, 4);
    let (mut pen, mut fills) = ((0, 0), [0, 0]);
    for edge in shape.layers.iter().flat_map(|l| &l.edges) {
        if edge.from == edge.to && edge.control.is_none() {
            continue;
        }
        let wanted = [edge.fill_left.min(1), edge.fill_right.min(1)];
        let changes = [pen != edge.from, fills[0] != wanted[0], fills[1] != wanted[1]];
        if changes.contains(&true) {
            bits.put(changes.iter().rev().fold(0, |all, c| all << 1 | *c as i32), 6);
            if changes[0] {
                let size = signed_size(edge.from.0).max(signed_size(edge.from.1));
                bits.put(size as i32, 5);
                bits.put(edge.from.0, size);
                bits.put(edge.from.1, size);
            }
            for (fill, _) in wanted.into_iter().zip(&changes[1..]).filter(|(_, changed)| **changed) {
                bits.put(fill as i32, 1);
            }
            fills = wanted;
        }
        bits.edge(edge);
        pen = edge.to;
    }
    bits.put(0, 6);
    bits.bytes
}

/// The body of DefineFont3, after the character id.
fn font(font: &Font) -> Vec<u8> {
    let count = font.glyphs.len();
    // Layout, wide offsets and wide codes.
    let mut out = vec![0x8C | (font.italic as u8) << 1 | font.bold as u8, 0];
    let mut end = font.name.len().min(254);
    while !font.name.is_char_boundary(end) {
        end -= 1;
    }
    out.push(end as u8 + 1);
    out.extend(&font.name.as_bytes()[..end]);
    out.push(0);
    out.extend((count as u16).to_le_bytes());
    let glyphs: Vec<Vec<u8>> = font.glyphs.iter().map(glyph).collect();
    let mut offset = (count as u32 + 1) * 4;
    for glyph in &glyphs {
        out.extend(offset.to_le_bytes());
        offset += glyph.len() as u32;
    }
    out.extend(offset.to_le_bytes());
    out.extend(glyphs.concat());
    out.extend(font.codes.iter().flat_map(|c| c.to_le_bytes()));
    out.extend((font.ascent as u16).to_le_bytes());
    out.extend((font.descent as u16).to_le_bytes());
    out.extend((font.leading as i16).to_le_bytes());
    out.extend(font.advances.iter().flat_map(|a| a.to_le_bytes()));
    // The bounds of each letter are not used, so they are empty.
    out.extend(std::iter::repeat_n(0, count));
    let kerning = &font.kerning[..font.kerning.len().min(u16::MAX as usize)];
    out.extend((kerning.len() as u16).to_le_bytes());
    for (first, second, change) in kerning {
        out.extend(first.to_le_bytes());
        out.extend(second.to_le_bytes());
        out.extend(change.to_le_bytes());
    }
    out
}

/// A file inside the game.
pub enum Content {
    Data(Vec<u8>),
    /// A whole JPEG or PNG file.
    Picture(Vec<u8>),
    Sound(Sound),
    /// Letters have to be 20,480 units high, with a code and advance for each.
    Font(Font),
}

pub struct Asset {
    /// The class that stands for it, with its package.
    pub class: String,
    pub content: Content,
}

impl Asset {
    fn write(&self, out: &mut Vec<u8>, id: u16) {
        let id = id.to_le_bytes();
        match &self.content {
            Content::Data(data) => tag(out, 87, &[&id, &[0; 4][..], data].concat()),
            Content::Picture(data) => tag(out, 21, &[&id, &data[..]].concat()),
            Content::Sound(sound) => {
                let format = sound.format;
                let rate = [5512, 11025, 22050, 44100].iter().position(|r| *r == format.rate).unwrap_or(3) as u8;
                let flags = format.codec << 4 | rate << 2 | (format.wide as u8) << 1 | format.stereo as u8;
                tag(out, 14, &[&id, &[flags][..], &sound.samples.to_le_bytes(), &sound.data].concat());
            }
            Content::Font(content) => tag(out, 75, &[&id, &font(content)[..]].concat()),
        }
    }
}

/// Bits a number needs, with one for its sign.
fn signed_size(value: i32) -> u32 {
    33 - (if value < 0 { !value } else { value }).leading_zeros()
}

/// A game made of code and the files it uses.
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
    /// At most 65,534.
    pub assets: &'a [Asset],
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
        for (asset, id) in self.assets.iter().zip(1..=u16::MAX) {
            asset.write(&mut body, id);
        }
        // Flags and an empty name.
        tag(&mut body, 82, &[&[0; 5], self.script].concat());
        let mut symbols = (self.assets.len() as u16 + 1).to_le_bytes().to_vec();
        // The main movie comes last, since it has the number 0.
        let ids = (1..=self.assets.len() as u16).chain([0]);
        for (id, class) in ids.zip(self.assets.iter().map(|a| a.class.as_str()).chain([self.class])) {
            symbols.extend(id.to_le_bytes());
            symbols.extend(class.as_bytes());
            symbols.push(0);
        }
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
            assets: &[],
        };
        let movie = crate::parse(&program.write()).unwrap();
        assert_eq!((movie.stage.x_max, movie.stage.y_max), (12_800, 9_620));
        assert_eq!((movie.frame_rate, movie.background, movie.as3), (30.0, [1, 2, 3, 255], true));
        assert_eq!(movie.scripts[0].data, script);
        assert_eq!(movie.symbols, [(0, "game.Main".to_string())]);
        assert_eq!((movie.timeline.len(), movie.damaged), (1, 0));
    }

    #[test]
    fn files_can_be_inside() {
        use crate::{Character, Layer, Rect, SoundFormat};

        let edge = |from, control, to| Edge { from, control, to, fill_left: 0, fill_right: 1, line: 0 };
        let edges = vec![
            edge((100, -20_000), None, (100, 0)),
            edge((100, 0), Some((900, -7)), (3000, -20_000)),
            edge((3000, -20_000), None, (100, -20_000)),
            edge((-5, 5), None, (70, 5)),
        ];
        let bounds = Rect { x_min: 0, x_max: 0, y_min: 0, y_max: 0 };
        let shape = |edges| Shape { bounds, layers: vec![Layer { edges, ..Layer::default() }] };
        let font = Font {
            name: "Letters".into(),
            bold: true,
            em: 20480.0,
            glyphs: vec![shape(edges), shape(Vec::new())],
            codes: vec![97, 0x3B1],
            advances: vec![3000, -2],
            ascent: 16_000.0,
            descent: 4000.0,
            leading: -3.0,
            kerning: vec![(97, 0x3B1, -9)],
            ..Font::default()
        };
        let format = SoundFormat { codec: 3, rate: 22050, wide: true, stereo: false };
        let contents = [
            Content::Data(vec![5; 70]),
            Content::Picture(b"\x89PNG and so on".to_vec()),
            Content::Sound(Sound { format, samples: 2, data: vec![1, 2, 3, 4] }),
            Content::Font(font.clone()),
        ];
        let assets = contents.map(|content| Asset { class: "File".into(), content });
        let program = Program {
            width: 10,
            height: 10,
            frame_rate: 30.0,
            background: [0; 3],
            script: &[],
            class: "Main",
            assets: &assets,
        };
        let movie = crate::parse(&program.write()).unwrap();
        assert_eq!(movie.symbols.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 2, 3, 4, 0]);
        assert_eq!((movie.symbols[4].1.as_str(), movie.damaged), ("Main", 0));
        assert!(matches!(&movie.characters[&1], Character::Data(data) if *data == [5; 70]));
        let Character::Bitmap(crate::Bitmap::Photo { data, .. }) = &movie.characters[&2] else { panic!("a picture") };
        assert_eq!(data, b"\x89PNG and so on");
        let Character::Sound(sound) = &movie.characters[&3] else { panic!("a sound") };
        assert_eq!((sound.format, sound.samples, &sound.data[..]), (format, 2, &[1, 2, 3, 4][..]));
        let Character::Font(read) = &movie.characters[&4] else { panic!("a font") };
        assert_eq!((&read.name, read.bold, read.italic), (&font.name, true, false));
        assert_eq!((&read.codes, &read.advances, &read.kerning), (&font.codes, &font.advances, &font.kerning));
        assert_eq!((read.ascent, read.descent, read.leading), (16_000.0, 4000.0, -3.0));
        let points = |font: &Font| -> Vec<_> {
            let edges = font.glyphs.iter().flat_map(|g| &g.layers).flat_map(|l| &l.edges);
            edges.map(|e| (e.from, e.control, e.to, e.fill_left, e.fill_right)).collect()
        };
        assert_eq!(points(read), points(&font));
    }

    #[test]
    fn signs_have_room() {
        assert_eq!([0, 1, -1, 2, -2, -3].map(signed_size), [1, 2, 1, 3, 2, 3]);
    }
}
