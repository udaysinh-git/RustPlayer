use rp_core::{Error, Result};

use crate::{Color, Matrix, Reader, Rect};

pub type Point = (i32, i32);

#[derive(Debug, Clone)]
pub enum Fill {
    Solid(Color),
    Gradient(Gradient),
    /// Bitmap fills are recognised but not drawn yet.
    Bitmap,
}

#[derive(Debug, Clone)]
pub struct Gradient {
    pub matrix: Matrix,
    pub radial: bool,
    /// Position of the bright spot in a radial gradient, -1 to 1.
    pub focal_point: f32,
    pub spread: Spread,
    /// Blend between stops in linear light instead of plain sRGB values.
    pub linear_rgb: bool,
    /// Position from 0 to 1, then colour.
    pub stops: Vec<(f32, Color)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spread {
    Pad,
    Reflect,
    Repeat,
}

#[derive(Debug, Clone)]
pub struct Line {
    pub width: u16,
    pub fill: Fill,
    pub cap: Cap,
    pub join: Join,
}

#[derive(Debug, Clone, Copy)]
pub enum Cap {
    Round,
    None,
    Square,
}

#[derive(Debug, Clone, Copy)]
pub enum Join {
    Round,
    Bevel,
    Miter(f32),
}

/// A straight or curved edge in twips. Style numbers start at 1, 0 means none.
#[derive(Debug, Clone, Copy)]
pub struct Edge {
    pub from: Point,
    pub control: Option<Point>,
    pub to: Point,
    pub fill_left: usize,
    pub fill_right: usize,
    pub line: usize,
}

/// Edges sharing one set of styles. Later layers are drawn on top.
#[derive(Debug, Clone, Default)]
pub struct Layer {
    pub fills: Vec<Fill>,
    pub lines: Vec<Line>,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone)]
pub struct Shape {
    pub bounds: Rect,
    pub layers: Vec<Layer>,
}

/// Reads the body of DefineShape 1 to 4, after the character id.
pub fn read_shape(r: &mut Reader, version: u8) -> Result<Shape> {
    let bounds = r.rect()?;
    if version >= 4 {
        r.rect()?;
        r.u8()?;
    }
    let mut layer = Layer::default();
    read_styles(r, version, &mut layer)?;
    let mut fill_bits = r.ub(4)?;
    let mut line_bits = r.ub(4)?;
    let mut layers = Vec::new();
    let mut pen: Point = (0, 0);
    let (mut fill_left, mut fill_right, mut line) = (0, 0, 0);

    loop {
        if r.flag()? {
            let straight = r.flag()?;
            let bits = r.ub(4)? + 2;
            let from = pen;
            let mut control = None;
            if !straight {
                pen = offset(pen, r.sb(bits)?, r.sb(bits)?);
                control = Some(pen);
                pen = offset(pen, r.sb(bits)?, r.sb(bits)?);
            } else if r.flag()? {
                pen = offset(pen, r.sb(bits)?, r.sb(bits)?);
            } else if r.flag()? {
                pen = offset(pen, 0, r.sb(bits)?);
            } else {
                pen = offset(pen, r.sb(bits)?, 0);
            }
            layer.edges.push(Edge { from, control, to: pen, fill_left, fill_right, line });
            continue;
        }

        let flags = r.ub(5)?;
        if flags == 0 {
            break;
        }
        let new_styles = flags & 16 != 0 && version >= 2;
        if new_styles {
            (fill_left, fill_right, line) = (0, 0, 0);
        }
        if flags & 1 != 0 {
            let bits = r.ub(5)?;
            pen = (r.sb(bits)?, r.sb(bits)?);
        }
        if flags & 2 != 0 {
            fill_left = r.ub(fill_bits)? as usize;
        }
        if flags & 4 != 0 {
            fill_right = r.ub(fill_bits)? as usize;
        }
        if flags & 8 != 0 {
            line = r.ub(line_bits)? as usize;
        }
        if new_styles {
            layers.push(std::mem::take(&mut layer));
            read_styles(r, version, &mut layer)?;
            fill_bits = r.ub(4)?;
            line_bits = r.ub(4)?;
        }
    }
    layers.push(layer);
    Ok(Shape { bounds, layers })
}

fn offset(point: Point, dx: i32, dy: i32) -> Point {
    (point.0.saturating_add(dx), point.1.saturating_add(dy))
}

fn read_styles(r: &mut Reader, version: u8, layer: &mut Layer) -> Result<()> {
    r.align();
    for _ in 0..style_count(r, version)? {
        layer.fills.push(read_fill(r, version)?);
    }
    for _ in 0..style_count(r, version)? {
        layer.lines.push(read_line(r, version)?);
    }
    r.align();
    Ok(())
}

fn style_count(r: &mut Reader, version: u8) -> Result<u16> {
    match r.u8()? {
        0xFF if version >= 2 => r.u16(),
        count => Ok(count as u16),
    }
}

fn read_color(r: &mut Reader, version: u8) -> Result<Color> {
    if version >= 3 { r.rgba() } else { r.rgb() }
}

fn read_fill(r: &mut Reader, version: u8) -> Result<Fill> {
    let kind = r.u8()?;
    match kind {
        0x00 => Ok(Fill::Solid(read_color(r, version)?)),
        0x10 | 0x12 | 0x13 => {
            let matrix = r.matrix()?;
            let header = r.u8()?;
            let spread = match header >> 6 {
                1 => Spread::Reflect,
                2 => Spread::Repeat,
                _ => Spread::Pad,
            };
            let mut stops = Vec::new();
            for _ in 0..header & 0xF {
                stops.push((r.u8()? as f32 / 255.0, read_color(r, version)?));
            }
            let focal_point =
                if kind == 0x13 { r.u16()? as i16 as f32 / 256.0 } else { 0.0 };
            Ok(Fill::Gradient(Gradient {
                matrix,
                radial: kind != 0x10,
                focal_point,
                spread,
                linear_rgb: header >> 4 & 3 == 1,
                stops,
            }))
        }
        0x40..=0x43 => {
            r.u16()?;
            r.matrix()?;
            Ok(Fill::Bitmap)
        }
        _ => Err(Error::new(format!("unknown fill type {kind:#04x}"))),
    }
}

fn read_line(r: &mut Reader, version: u8) -> Result<Line> {
    let width = r.u16()?;
    if version < 4 {
        let fill = Fill::Solid(read_color(r, version)?);
        return Ok(Line { width, fill, cap: Cap::Round, join: Join::Round });
    }
    let flags = r.u8()?;
    r.u8()?; // Pixel hinting and the end cap, which we draw the same as the start cap.
    let cap = match flags >> 6 {
        1 => Cap::None,
        2 => Cap::Square,
        _ => Cap::Round,
    };
    let join = match flags >> 4 & 3 {
        1 => Join::Bevel,
        2 => Join::Miter(r.u16()? as f32 / 256.0),
        _ => Join::Round,
    };
    let fill = if flags & 8 != 0 { read_fill(r, version)? } else { Fill::Solid(r.rgba()?) };
    Ok(Line { width, fill, cap, join })
}
