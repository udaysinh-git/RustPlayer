//! Fonts: those inside SWF files, and four that come with the player for text
//! that asks for a font from the system.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rp_swf::Font;
use tiny_skia::{Path, PathBuilder};

use crate::shapes::Drawing;

pub struct Glyph {
    /// In the units of the font.
    pub path: Option<Path>,
    pub advance: f32,
}

enum Source {
    Swf(Rc<Font>, HashMap<u16, usize>),
    System(Box<ttf_parser::Face<'static>>),
}

pub struct Face {
    source: Source,
    pub name: String,
    pub bold: bool,
    pub italic: bool,
    pub em: f32,
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
    glyphs: RefCell<HashMap<char, Option<Rc<Glyph>>>>,
}

impl Face {
    pub fn from_swf(font: Rc<Font>) -> Rc<Self> {
        let codes = font.codes.iter().enumerate().map(|(index, code)| (*code, index)).collect();
        let (mut ascent, mut descent) = (font.ascent, font.descent);
        if ascent == 0.0 && descent == 0.0 {
            (ascent, descent) = (font.em * 0.9, font.em * 0.2);
        }
        Rc::new(Self {
            name: font.name.clone(),
            bold: font.bold,
            italic: font.italic,
            em: font.em,
            ascent,
            descent,
            leading: font.leading,
            glyphs: RefCell::default(),
            source: Source::Swf(font, codes),
        })
    }

    fn from_file(name: &str, bold: bool, data: &'static [u8]) -> Option<Rc<Self>> {
        let face = ttf_parser::Face::parse(data, 0).ok()?;
        Some(Rc::new(Self {
            name: name.into(),
            bold,
            italic: false,
            em: face.units_per_em() as f32,
            ascent: face.ascender() as f32,
            descent: -face.descender() as f32,
            leading: 0.0,
            glyphs: RefCell::default(),
            source: Source::System(Box::new(face)),
        }))
    }

    pub fn has(&self, c: char) -> bool {
        self.glyph(c).is_some()
    }

    pub fn glyph(&self, c: char) -> Option<Rc<Glyph>> {
        if let Some(known) = self.glyphs.borrow().get(&c) {
            return known.clone();
        }
        let glyph = self.load(c).map(Rc::new);
        self.glyphs.borrow_mut().insert(c, glyph.clone());
        glyph
    }

    fn load(&self, c: char) -> Option<Glyph> {
        match &self.source {
            Source::Swf(font, codes) => {
                let index = *codes.get(&u16::try_from(c as u32).ok()?)?;
                let advance = match font.advances.get(index) {
                    Some(advance) => *advance as f32,
                    None => font.glyphs[index].bounds.x_max as f32,
                };
                Some(Glyph { path: glyph_path(font, index), advance })
            }
            Source::System(face) => {
                let id = face.glyph_index(c)?;
                let mut outline = Outline(PathBuilder::new());
                face.outline_glyph(id, &mut outline);
                let advance = face.glyph_hor_advance(id).unwrap_or(0) as f32;
                Some(Glyph { path: outline.0.finish(), advance })
            }
        }
    }

    /// Outline and character of a glyph of a font from a SWF file.
    pub fn numbered(&self, index: usize) -> (Option<Path>, Option<char>) {
        match &self.source {
            Source::Swf(font, _) => {
                let code = font.codes.get(index).and_then(|c| char::from_u32(*c as u32));
                (glyph_path(font, index), code)
            }
            Source::System(_) => (None, None),
        }
    }

    pub fn kerning(&self, a: char, b: char) -> f32 {
        match &self.source {
            Source::Swf(font, _) => font
                .kerning
                .iter()
                .find(|(x, y, _)| *x as u32 == a as u32 && *y as u32 == b as u32)
                .map_or(0.0, |k| k.2 as f32),
            Source::System(_) => 0.0,
        }
    }
}

fn glyph_path(font: &Font, index: usize) -> Option<Path> {
    let drawing = Drawing::new(font.glyphs.get(index)?, &|_| None);
    drawing.parts.into_iter().next().map(|p| p.path)
}

/// Font files point upwards, Flash points downwards.
struct Outline(PathBuilder);

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, -y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, -y1, x, -y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, -y1, x2, -y2, x, -y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

thread_local! {
    static SYSTEM: Vec<Rc<Face>> = [
        ("sans", false, include_bytes!("../fonts/LiberationSans-Regular.ttf").as_slice()),
        ("sans", true, include_bytes!("../fonts/LiberationSans-Bold.ttf").as_slice()),
        ("serif", false, include_bytes!("../fonts/LiberationSerif-Regular.ttf").as_slice()),
        ("mono", false, include_bytes!("../fonts/LiberationMono-Regular.ttf").as_slice()),
    ]
    .into_iter()
    .filter_map(|(name, bold, data)| Face::from_file(name, bold, data))
    .collect();
}

/// The closest font that comes with the player.
pub fn system(name: &str, bold: bool) -> Option<Rc<Face>> {
    let lower = name.to_ascii_lowercase();
    let any = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let wanted = if any(&["courier", "mono", "typewriter", "consol"]) {
        "mono"
    } else if any(&["times", "serif", "georgia", "garamond"]) && !any(&["sans"]) {
        "serif"
    } else {
        "sans"
    };
    SYSTEM.with(|faces| {
        let mut named = faces.iter().filter(|f| f.name == wanted);
        let first = named.clone().next();
        named.find(|f| f.bold == bold).or(first).cloned()
    })
}
