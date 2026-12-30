//! Reads SWF files. Input is untrusted: every read is bounds checked and
//! sizes are capped before memory is reserved.

mod reader;
mod shape;

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use reader::Reader;
use rp_core::{Error, Result};
pub use shape::{Cap, Edge, Fill, Gradient, Join, Layer, Line, Point, Shape, Spread};

/// Largest movie we will unpack, so a small file cannot fill up memory.
const MAX_UNPACKED: usize = 128 * 1024 * 1024;
const MAX_FRAMES: usize = u16::MAX as usize;

/// Red, green, blue, alpha.
pub type Color = [u8; 4];

/// In twips, 1/20 of a pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
}

/// `x' = a*x + c*y + tx`, `y' = b*x + d*y + ty`
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Matrix {
    fn default() -> Self {
        Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 }
    }
}

/// Applied to colours in the 0 to 1 range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorTransform {
    pub multiply: [f32; 4],
    pub add: [f32; 4],
}

impl Default for ColorTransform {
    fn default() -> Self {
        Self { multiply: [1.0; 4], add: [0.0; 4] }
    }
}

#[derive(Debug, Clone)]
pub struct Place {
    pub depth: u16,
    /// Changes the object already at this depth instead of adding one.
    pub is_move: bool,
    pub character: Option<u16>,
    pub matrix: Option<Matrix>,
    pub color: Option<ColorTransform>,
    /// Set when this object is a mask for the depths up to this one.
    pub clip_depth: Option<u16>,
    pub name: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Command {
    Place(Place),
    Remove(u16),
    /// Names the frame it is in.
    Label(String),
}

/// Display list changes for each frame.
pub type Timeline = Vec<Vec<Command>>;

#[derive(Debug, Clone)]
pub enum Character {
    Shape(Shape),
    Sprite(Timeline),
}

#[derive(Debug, Clone)]
pub struct Script {
    /// Runs only once something it defines is used.
    pub lazy: bool,
    /// Frame of the main timeline that contains it.
    pub frame: usize,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Movie {
    pub version: u8,
    /// Unpacked size in bytes.
    pub size: usize,
    /// The file asks for ActionScript 3.
    pub as3: bool,
    pub stage: Rect,
    pub frame_rate: f32,
    pub background: Color,
    pub characters: HashMap<u16, Character>,
    pub timeline: Timeline,
    /// ActionScript 3 code, in file order.
    pub scripts: Vec<Script>,
    /// Character id and class name. Id 0 is the main movie.
    pub symbols: Vec<(u16, String)>,
    /// Tag codes we do not handle yet, with how often each appears.
    pub unsupported: BTreeMap<u16, usize>,
    /// Main timeline frame being read.
    frame: usize,
    /// Tags that were skipped because their contents were broken.
    pub damaged: usize,
}

pub fn is_swf(file: &[u8]) -> bool {
    matches!(file.get(..3), Some(b"FWS" | b"CWS" | b"ZWS"))
}

pub fn parse(file: &[u8]) -> Result<Movie> {
    let (version, body) = unpack(file)?;
    let mut r = Reader::new(&body);
    let stage = r.rect()?;
    let frame_rate = r.u16()? as f32 / 256.0;
    r.u16()?; // Declared frame count. We count the real frames instead.
    let mut movie = Movie {
        version,
        size: body.len() + 8,
        as3: false,
        stage,
        frame_rate,
        background: [255; 4],
        characters: HashMap::new(),
        timeline: Vec::new(),
        scripts: Vec::new(),
        symbols: Vec::new(),
        unsupported: BTreeMap::new(),
        frame: 0,
        damaged: 0,
    };
    movie.timeline = read_timeline(&mut r, &mut movie, false);
    Ok(movie)
}

/// Returns the SWF version and the unpacked data after the 8 byte header.
fn unpack(file: &[u8]) -> Result<(u8, Vec<u8>)> {
    if !is_swf(file) {
        return Err(Error::new("this is not a SWF file"));
    }
    let mut r = Reader::new(file);
    let signature = r.bytes(3)?[0];
    let version = r.u8()?;
    let size = (r.u32()? as usize).saturating_sub(8);
    if size > MAX_UNPACKED {
        return Err(Error::new("this SWF is too large to open"));
    }
    let broken = |e: &dyn std::fmt::Display| Error::new(format!("cannot unpack this SWF: {e}"));
    let mut body = Vec::new();
    match signature {
        b'F' => body.extend_from_slice(&file[8..file.len().min(8 + size)]),
        b'C' => {
            flate2::read::ZlibDecoder::new(&file[8..])
                .take(size as u64)
                .read_to_end(&mut body)
                .map_err(|e| broken(&e))?;
        }
        _ => {
            r.u32()?; // Packed size.
            let mut packed = r.bytes(file.len() - 12)?;
            let options = lzma_rs::decompress::Options {
                unpacked_size: lzma_rs::decompress::UnpackedSize::UseProvided(Some(size as u64)),
                memlimit: Some(MAX_UNPACKED),
                allow_incomplete: false,
            };
            lzma_rs::lzma_decompress_with_options(&mut packed, &mut body, &options)
                .map_err(|e| broken(&format!("{e:?}")))?;
        }
    }
    Ok((version, body))
}

fn read_timeline(r: &mut Reader, movie: &mut Movie, in_sprite: bool) -> Timeline {
    let mut frames = Vec::new();
    let mut commands = Vec::new();
    // A file that stops early still plays up to that point, as in Flash Player.
    while let Ok((code, body)) = read_tag(r) {
        if code == 0 || frames.len() == MAX_FRAMES {
            break;
        }
        if code == 1 {
            frames.push(std::mem::take(&mut commands));
            if !in_sprite {
                movie.frame += 1;
            }
        } else if read_tag_body(code, body, movie, &mut commands, in_sprite).is_err() {
            movie.damaged += 1;
        }
    }
    if !commands.is_empty() && frames.len() < MAX_FRAMES {
        frames.push(commands);
    }
    frames
}

fn read_tag<'a>(r: &mut Reader<'a>) -> Result<(u16, &'a [u8])> {
    let header = r.u16()?;
    let mut length = (header & 0x3F) as usize;
    if length == 0x3F {
        length = r.u32()? as usize;
    }
    Ok((header >> 6, r.bytes(length)?))
}

fn read_tag_body(
    code: u16,
    body: &[u8],
    movie: &mut Movie,
    commands: &mut Vec<Command>,
    in_sprite: bool,
) -> Result<()> {
    let mut r = Reader::new(body);
    let r = &mut r;
    match code {
        2 | 22 | 32 | 83 if !in_sprite => {
            let version = match code {
                2 => 1,
                22 => 2,
                32 => 3,
                _ => 4,
            };
            let id = r.u16()?;
            let shape = shape::read_shape(r, version)?;
            movie.characters.entry(id).or_insert(Character::Shape(shape));
        }
        // Sprites cannot contain definitions, so this never nests deeper.
        39 if !in_sprite => {
            let id = r.u16()?;
            r.u16()?;
            let timeline = read_timeline(r, movie, true);
            movie.characters.entry(id).or_insert(Character::Sprite(timeline));
        }
        4 => {
            let character = Some(r.u16()?);
            let depth = r.u16()?;
            let matrix = Some(r.matrix()?);
            let color = if r.is_empty() { None } else { Some(r.color_transform(false)?) };
            commands.push(Command::Place(Place {
                depth,
                is_move: false,
                character,
                matrix,
                color,
                clip_depth: None,
                name: None,
            }));
        }
        26 | 70 => commands.push(Command::Place(read_place(r, code == 70)?)),
        5 => {
            r.u16()?;
            commands.push(Command::Remove(r.u16()?));
        }
        28 => commands.push(Command::Remove(r.u16()?)),
        43 => commands.push(Command::Label(r.string()?)),
        9 => movie.background = r.rgb()?,
        72 => movie.scripts.push(Script { lazy: false, frame: movie.frame, data: body.to_vec() }),
        82 => {
            let lazy = r.u32()? & 1 != 0;
            r.string()?;
            movie.scripts.push(Script { lazy, frame: movie.frame, data: r.rest().to_vec() });
        }
        76 => {
            for _ in 0..r.u16()? {
                let id = r.u16()?;
                movie.symbols.push((id, r.string()?));
            }
        }
        // Metadata, labels, debug info and names that do not affect drawing.
        69 => movie.as3 = r.u8()? & 8 != 0,
        24 | 41 | 56 | 58 | 63 | 64 | 65 | 77 | 86 => {}
        _ => *movie.unsupported.entry(code).or_default() += 1,
    }
    Ok(())
}

fn read_place(r: &mut Reader, version3: bool) -> Result<Place> {
    let flags = r.u8()?;
    let has = |bit: u8| flags >> bit & 1 == 1;
    let extra = if version3 { r.u8()? } else { 0 };
    let depth = r.u16()?;
    if extra & 0x08 != 0 || (extra & 0x10 != 0 && has(1)) {
        r.string()?;
    }
    let character = if has(1) { Some(r.u16()?) } else { None };
    let matrix = if has(2) { Some(r.matrix()?) } else { None };
    let color = if has(3) { Some(r.color_transform(true)?) } else { None };
    if has(4) {
        r.u16()?;
    }
    let name = if has(5) { Some(r.string()?) } else { None };
    let clip_depth = if has(6) { Some(r.u16()?) } else { None };
    Ok(Place { depth, is_move: has(0), character, matrix, color, clip_depth, name })
}

pub fn tag_name(code: u16) -> &'static str {
    match code {
        6 | 8 | 20 | 21 | 35 | 36 | 90 => "bitmap images",
        7 | 17 | 23 | 34 => "buttons",
        10 | 11 | 13 | 33 | 37 | 48 | 60 | 62 | 73 | 74 | 75 | 88 | 91 => "text and fonts",
        12 | 59 => "ActionScript 1 or 2",
        72 | 82 => "ActionScript 3",
        14 | 15 | 18 | 19 | 45 | 89 => "sound",
        46 | 84 => "morph shapes",
        61 => "video",
        _ => "other",
    }
}
