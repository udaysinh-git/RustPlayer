//! Turns font files into fonts for a SWF file.

use rp_swf::{Edge, Font, Layer, Point, Rect, Shape};
use ttf_parser::{Face, OutlineBuilder, name_id};

/// Height of letters in a SWF file.
const EM: f32 = 20480.0;

#[derive(Default)]
pub struct Options<'a> {
    /// What the game calls it. The name in the file if there is none.
    pub name: Option<&'a str>,
    pub bold: bool,
    pub italic: bool,
    /// Characters to include, such as `U+0020-U+007E,U+00E9`.
    pub range: Option<&'a str>,
}

/// First and last characters. Flash's fonts end at U+FFFF.
fn ranges(text: Option<&str>) -> Result<Vec<(u32, u32)>, String> {
    let Some(text) = text else { return Ok(vec![(0, 0xFFFF)]) };
    let number = |part: &str| {
        let part = part.trim();
        let digits = part.strip_prefix("U+").or(part.strip_prefix("u+")).unwrap_or(part);
        u32::from_str_radix(digits, 16).map_err(|_| format!("'{part}' in unicodeRange is not a character such as U+0041"))
    };
    let mut out = Vec::new();
    for part in text.split(',').filter(|p| !p.trim().is_empty()) {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        out.push((number(first)?, number(last)?.min(0xFFFF)));
    }
    Ok(out)
}

pub fn read(data: &[u8], options: &Options) -> Result<Font, String> {
    let face = Face::parse(data, 0).map_err(|e| format!("it is not a font we can read ({e})"))?;
    let scale = EM / face.units_per_em() as f32;
    let name = options.name.map(str::to_owned).or_else(|| {
        let family = face.names().into_iter().filter(|n| n.name_id == name_id::FAMILY);
        family.filter_map(|n| n.to_string()).next()
    });
    // Adobe's compiler takes these from the same table.
    let lines = face.tables().hhea;
    let mut font = Font {
        name: name.unwrap_or_else(|| "Font".into()),
        bold: options.bold,
        italic: options.italic,
        em: EM,
        ascent: (lines.ascender as f32 * scale).round().max(0.0),
        descent: (-(lines.descender as f32) * scale).round().max(0.0),
        leading: (lines.line_gap as f32 * scale).round(),
        ..Font::default()
    };
    let ranges = ranges(options.range)?;
    for code in 0..=u16::MAX {
        if !ranges.iter().any(|(first, last)| (*first..=*last).contains(&(code as u32))) {
            continue;
        }
        let Some(glyph) = char::from_u32(code as u32).and_then(|c| face.glyph_index(c)) else { continue };
        let mut outline = Outline { scale, pen: (0.0, 0.0), start: (0.0, 0.0), edges: Vec::new() };
        face.outline_glyph(glyph, &mut outline);
        outline.close();
        let bounds = Rect { x_min: 0, x_max: 0, y_min: 0, y_max: 0 };
        font.glyphs.push(Shape { bounds, layers: vec![Layer { edges: outline.edges, ..Layer::default() }] });
        font.codes.push(code);
        font.advances.push((face.glyph_hor_advance(glyph).unwrap_or(0) as f32 * scale) as i16);
    }
    if font.codes.is_empty() {
        return Err("it has none of the characters in unicodeRange".into());
    }
    Ok(font)
}

/// Collects the edges of a letter.
struct Outline {
    scale: f32,
    pen: (f32, f32),
    start: (f32, f32),
    edges: Vec<Edge>,
}

impl Outline {
    /// Font files point upwards, Flash points downwards.
    fn place(&self, (x, y): (f32, f32)) -> Point {
        let scaled = |n: f32| (n * self.scale).round().clamp(-32_000.0, 32_000.0) as i32;
        (scaled(x), scaled(-y))
    }

    fn add(&mut self, control: Option<(f32, f32)>, to: (f32, f32)) {
        let control = control.map(|c| self.place(c));
        let (from, end) = (self.place(self.pen), self.place(to));
        self.edges.push(Edge { from, control, to: end, fill_left: 0, fill_right: 1, line: 0 });
        self.pen = to;
    }
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        (self.pen, self.start) = ((x, y), (x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.add(None, (x, y));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.add(Some((x1, y1)), (x, y));
    }

    /// Flash has simpler curves, so this takes four of them.
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        const PARTS: u8 = 4;
        let from = self.pen;
        // Position and direction on one axis.
        let axis = |[a, b, c, d]: [f32; 4], t: f32| {
            let u = 1.0 - t;
            let position = u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
            let direction = 3.0 * (u * u * (b - a) + 2.0 * u * t * (c - b) + t * t * (d - c));
            (position, direction)
        };
        let step = 1.0 / PARTS as f32;
        for part in 0..PARTS {
            let (start, end) = (part as f32 * step, (part + 1) as f32 * step);
            let ends = [[from.0, x1, x2, x], [from.1, y1, y2, y]].map(|points| {
                let ((a, da), (b, db)) = (axis(points, start), axis(points, end));
                ((a + b) / 2.0 + (da - db) * step / 4.0, b)
            });
            let to = if part + 1 == PARTS { (x, y) } else { (ends[0].1, ends[1].1) };
            self.add(Some((ends[0].0, ends[1].0)), to);
        }
    }

    fn close(&mut self) {
        if self.pen != self.start {
            self.add(None, self.start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = include_bytes!("../../flash/fonts/LiberationSans-Regular.ttf");

    #[test]
    fn letters_are_taken_over() {
        let options = Options { name: Some("Mine"), range: Some("U+0041-U+0043, U+0020"), ..Options::default() };
        let font = read(FONT, &options).unwrap();
        assert_eq!((font.name.as_str(), &font.codes[..]), ("Mine", &[0x20, 0x41, 0x42, 0x43][..]));
        assert!(font.glyphs[0].layers[0].edges.is_empty());
        for glyph in &font.glyphs[1..] {
            let edges = &glyph.layers[0].edges;
            // Every outline ends where it started.
            let mut start = edges[0].from;
            for (index, edge) in edges.iter().enumerate() {
                match edges.get(index + 1) {
                    Some(next) if next.from == edge.to => {}
                    next => {
                        assert_eq!(edge.to, start);
                        start = next.map_or(start, |n| n.from);
                    }
                }
            }
            assert!(edges.iter().all(|e| (-16_000..=400).contains(&e.to.1)), "letters stand on the line");
        }
        assert!(font.ascent > 16_000.0 && font.descent > 2000.0);
        assert!((13_000..14_500).contains(&font.advances[1]));
    }

    #[test]
    fn mistakes_are_explained() {
        assert!(read(b"nothing", &Options::default()).is_err());
        assert!(read(FONT, &Options { range: Some("A-Z"), ..Options::default() }).is_err());
        assert!(read(FONT, &Options { range: Some("U+4E00"), ..Options::default() }).is_err());
    }

    #[test]
    fn curves_keep_their_ends() {
        let mut outline = Outline { scale: 1.0, pen: (0.0, 0.0), start: (0.0, 0.0), edges: Vec::new() };
        // A straight line written as a curve stays straight.
        outline.curve_to(100.0, 0.0, 200.0, 0.0, 300.0, 0.0);
        let edges = &outline.edges;
        assert_eq!((edges[0].from, edges[3].to, edges.len()), ((0, 0), (300, 0), 4));
        assert!(edges.iter().all(|e| e.control.is_some_and(|c| c.0 > e.from.0 && c.0 < e.to.0 && c.1 == 0)));
    }
}
