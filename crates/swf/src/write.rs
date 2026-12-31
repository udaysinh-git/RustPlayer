//! Writes SWF files.

use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use crate::shape::{Edge, Fill, Layer, Point, Shape};
use crate::{Font, Rect, Sound};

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

    /// Goes on with a whole byte.
    fn align(&mut self) {
        self.used = self.bytes.len() as u32 * 8;
    }

    fn rect(&mut self, rect: Rect) {
        let edges = [rect.x_min, rect.x_max, rect.y_min, rect.y_max];
        let size = edges.into_iter().map(signed_size).max().unwrap_or(1);
        self.put(size as i32, 5);
        edges.into_iter().for_each(|n| self.put(n, size));
        self.align();
    }

    /// An edge of a shape, from where the last one ended.
    fn edge(&mut self, from: Point, control: Option<Point>, to: Point) {
        let step = |a: Point, b: Point| [b.0 - a.0, b.1 - a.1];
        let steps: Vec<i32> = match control {
            Some(control) => [step(from, control), step(control, to)].concat(),
            None => step(from, to).into(),
        };
        let size = steps.iter().map(|n| signed_size(*n)).max().unwrap_or(2).max(2);
        if size > 17 {
            // There is no room for steps this long, so take two.
            let middle = |a: Point, b: Point| (a.0 + (b.0 - a.0) / 2, a.1 + (b.1 - a.1) / 2);
            let (first, second) = (control.map(|c| middle(from, c)), control.map(|c| middle(c, to)));
            let half = middle(first.unwrap_or(from), second.unwrap_or(to));
            self.edge(from, first, half);
            self.edge(half, second, to);
            return;
        }
        self.put(if control.is_some() { 0b10 } else { 0b11 }, 2);
        self.put(size as i32 - 2, 4);
        if control.is_none() {
            self.put(1, 1); // It can go in any direction.
        }
        steps.into_iter().for_each(|n| self.put(n, size));
    }

    /// Edges that share their styles. `sizes` has the bits that numbers of fills
    /// and lines take. Returns where the pen is afterwards.
    fn edges(&mut self, edges: &[Edge], sizes: [u32; 2], start: Point) -> Point {
        let (mut pen, mut styles) = (start, [0; 3]);
        for edge in edges {
            if edge.from == edge.to && edge.control.is_none() {
                continue;
            }
            let wanted = [edge.fill_left, edge.fill_right, edge.line];
            let changes = [pen != edge.from, styles[0] != wanted[0], styles[1] != wanted[1], styles[2] != wanted[2]];
            if changes.contains(&true) {
                self.put(changes.iter().rev().fold(0, |all, c| all << 1 | *c as i32), 6);
                if changes[0] {
                    let size = signed_size(edge.from.0).max(signed_size(edge.from.1));
                    self.put(size as i32, 5);
                    self.put(edge.from.0, size);
                    self.put(edge.from.1, size);
                }
                let all = wanted.into_iter().zip([sizes[0], sizes[0], sizes[1]]).zip(&changes[1..]);
                for ((style, size), _) in all.filter(|(_, changed)| **changed) {
                    self.put(style as i32, size);
                }
                styles = wanted;
            }
            self.edge(edge.from, edge.control, edge.to);
            pen = edge.to;
        }
        pen
    }

    /// Colours and lines of a layer. Returns the bits that their numbers take.
    fn styles(&mut self, layer: &Layer) -> [u32; 2] {
        self.align();
        let counts = [layer.fills.len(), layer.lines.len()];
        let count = |bits: &mut Self, n: usize| {
            if n < 0xFF {
                bits.bytes.push(n as u8);
            } else {
                bits.bytes.push(0xFF);
                bits.bytes.extend((n as u16).to_le_bytes());
            }
        };
        count(self, counts[0]);
        for fill in &layer.fills {
            self.bytes.push(0);
            self.bytes.extend(plain_color(fill));
        }
        count(self, counts[1]);
        for line in &layer.lines {
            self.bytes.extend(line.width.to_le_bytes());
            self.bytes.extend(plain_color(&line.fill));
        }
        self.align();
        let sizes = counts.map(|n| 32 - (n as u32).leading_zeros());
        sizes.iter().for_each(|size| self.put(*size as i32, 4));
        sizes
    }
}

/// Only plain colours can be written so far.
fn plain_color(fill: &Fill) -> [u8; 4] {
    if let Fill::Solid(color) = fill { *color } else { [0, 0, 0, 255] }
}

/// The body of DefineShape3, after the character id.
fn shape(shape: &Shape) -> Vec<u8> {
    let mut bits = Bits::default();
    bits.rect(shape.bounds);
    let mut pen = (0, 0);
    for (index, layer) in shape.layers.iter().enumerate() {
        if index > 0 {
            bits.put(0b01_0000, 6); // New styles.
        }
        let sizes = bits.styles(layer);
        pen = bits.edges(&layer.edges, sizes, pen);
    }
    if shape.layers.is_empty() {
        bits.styles(&Layer::default());
    }
    bits.put(0, 6);
    bits.bytes
}

/// The edges of a letter. All of it has the same fill.
fn glyph(shape: &Shape) -> Vec<u8> {
    let mut bits = Bits::default();
    bits.put(1, 4);
    bits.put(0, 4);
    let plain = |e: &Edge| Edge { fill_left: e.fill_left.min(1), fill_right: e.fill_right.min(1), line: 0, ..*e };
    let edges: Vec<Edge> = shape.layers.iter().flat_map(|l| &l.edges).map(plain).collect();
    bits.edges(&edges, [1, 0], (0, 0));
    bits.put(0, 6);
    bits.bytes
}

/// Puts something on a timeline, where it was drawn.
fn place(out: &mut Vec<u8>, id: u16) {
    // It has a character and a matrix, is at depth 1, and does not move.
    let [low, high] = id.to_le_bytes();
    tag(out, 26, &[0b110, 1, 0, low, high, 0]);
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
    /// A sprite with this shape in it, which can only have plain colours.
    Drawing(Shape),
}

pub struct Asset {
    /// The class that stands for it, with its package.
    pub class: String,
    pub content: Content,
}

impl Asset {
    /// How many numbers it needs. The class gets the last of them.
    fn count(&self) -> u16 {
        if matches!(self.content, Content::Drawing(_)) { 2 } else { 1 }
    }

    fn write(&self, out: &mut Vec<u8>, last: u16) {
        let id = last.to_le_bytes();
        match &self.content {
            Content::Data(data) => tag(out, 87, &[&id, &[0; 4][..], data].concat()),
            Content::Picture(data) => tag(out, 21, &[&id, &data[..]].concat()),
            Content::Sound(sound) => {
                let format = sound.format;
                let rate = [5512, 11025, 22050, 44100].iter().position(|r| *r == format.rate).unwrap_or(3) as u8;
                let flags = format.codec << 4 | rate << 2 | (format.wide as u8) << 1 | format.stereo as u8;
                tag(out, 14, &[&id, &[flags][..], &sound.samples.to_le_bytes(), &sound.data].concat());
            }
            Content::Drawing(content) => {
                let inside = last - 1;
                tag(out, 32, &[&inside.to_le_bytes(), &shape(content)[..]].concat());
                // One frame with the shape in it.
                let mut sprite = [id, [1, 0]].concat();
                place(&mut sprite, inside);
                tag(&mut sprite, 1, &[]);
                tag(&mut sprite, 0, &[]);
                tag(out, 39, &sprite);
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
    /// At most 30,000.
    pub assets: &'a [Asset],
    /// What is on the stage when the game starts.
    pub stage: Option<&'a Shape>,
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
        size.rect(Rect { x_min: 0, x_max: self.width as i32 * 20, y_min: 0, y_max: self.height as i32 * 20 });
        let mut body = size.bytes;
        body.extend(((self.frame_rate.clamp(0.01, 255.0) * 256.0) as u16).to_le_bytes());
        body.extend(1u16.to_le_bytes());

        tag(&mut body, 69, &[0x08, 0, 0, 0]); // This movie has ActionScript 3.
        tag(&mut body, 9, &self.background);
        let mut last = 0;
        let mut symbols = (self.assets.len() as u16 + 1).to_le_bytes().to_vec();
        let mut link = |id: u16, class: &str| {
            symbols.extend(id.to_le_bytes());
            symbols.extend(class.as_bytes());
            symbols.push(0);
        };
        for asset in self.assets {
            last += asset.count();
            asset.write(&mut body, last);
            link(last, &asset.class);
        }
        // The main movie comes last and has the number 0.
        link(0, self.class);
        if let Some(stage) = self.stage {
            let id = last + 1;
            tag(&mut body, 32, &[&id.to_le_bytes(), &shape(stage)[..]].concat());
            place(&mut body, id);
        }
        // Flags and an empty name.
        tag(&mut body, 82, &[&[0; 5], self.script].concat());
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
            stage: None,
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
            stage: None,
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
    fn drawings_can_be_inside() {
        use crate::{Cap, Character, Command, Join, Line};

        let edge = |from, control, to, fill, line| Edge { from, control, to, fill_left: 0, fill_right: fill, line };
        let line = |width| Line { width, fill: Fill::Solid([9, 8, 7, 6]), cap: Cap::Round, join: Join::Round };
        let layers = vec![
            Layer {
                fills: vec![Fill::Solid([1, 2, 3, 4]); 300],
                lines: Vec::new(),
                edges: vec![edge((0, 0), None, (100, 0), 299, 0), edge((100, 0), None, (0, 0), 1, 0)],
            },
            Layer {
                fills: vec![Fill::Solid([5, 6, 7, 255])],
                lines: vec![line(20), line(65_000)],
                edges: vec![
                    edge((0, 0), Some((90, 40)), (50, 60), 1, 2),
                    edge((50, 60), None, (0, 0), 1, 0),
                    // Too long for one step.
                    edge((-100_000, 0), None, (100_000, 2), 0, 1),
                ],
            },
        ];
        let shape = Shape { bounds: Rect { x_min: -9, x_max: 100, y_min: 0, y_max: 60 }, layers };
        let assets = [
            Asset { class: "Data".into(), content: Content::Data(vec![1]) },
            Asset { class: "Ship".into(), content: Content::Drawing(shape.clone()) },
        ];
        let program = Program {
            width: 10,
            height: 10,
            frame_rate: 30.0,
            background: [0; 3],
            script: &[],
            class: "Main",
            assets: &assets,
            stage: Some(&shape),
        };
        let movie = crate::parse(&program.write()).unwrap();
        assert_eq!(movie.damaged, 0);
        assert_eq!(movie.symbols.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 3, 0]);
        let Character::Sprite(sprite) = &movie.characters[&3] else { panic!("a sprite") };
        for (frames, id) in [(sprite, 2), (&movie.timeline, 4)] {
            assert_eq!(frames.len(), 1);
            let Command::Place(place) = &frames[0][0] else { panic!("something is placed") };
            assert_eq!((place.character, place.depth), (Some(id), 1));
            let Character::Shape(read) = &movie.characters[&id] else { panic!("a shape") };
            assert_eq!((read.bounds, read.layers.len()), (shape.bounds, 2));
            assert_eq!(read.layers[0].fills.len(), 300);
            assert!(matches!(read.layers[0].fills[0], Fill::Solid([1, 2, 3, 4])));
            assert_eq!(read.layers[1].lines[1].width, 65_000);
            let edges = |layer: &Layer| -> Vec<_> {
                layer.edges.iter().map(|e| (e.from, e.control, e.to, e.fill_right, e.line)).collect()
            };
            assert_eq!(edges(&read.layers[0]), edges(&shape.layers[0]));
            assert_eq!(edges(&read.layers[1])[..2], edges(&shape.layers[1])[..2]);
            let long = &read.layers[1].edges[2..];
            assert!(long.windows(2).all(|pair| pair[0].to == pair[1].from) && long.len() > 1);
            assert_eq!((long[0].from, long[long.len() - 1].to), ((-100_000, 0), (100_000, 2)));
        }
    }

    #[test]
    fn signs_have_room() {
        assert_eq!([0, 1, -1, 2, -2, -3].map(signed_size), [1, 2, 1, 3, 2, 3]);
    }
}
