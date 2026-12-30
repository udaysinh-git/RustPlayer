use rp_core::{Error, Result};

use crate::{Color, Matrix, Reader, Rect};

pub type Point = (i32, i32);

#[derive(Debug, Clone)]
pub enum Fill {
    Solid(Color),
    Gradient(Gradient),
    Bitmap { id: u16, matrix: Matrix, repeat: bool, smooth: bool },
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
    Ok(Shape { bounds, layers: read_edges(r, version, layer)? })
}

/// A letter, drawn in white so that it can be tinted.
pub fn read_glyph(r: &mut Reader) -> Result<Shape> {
    let white = Fill::Solid([255; 4]);
    let layer = Layer { fills: vec![white], ..Layer::default() };
    let layers = read_edges(r, 1, layer)?;
    let mut bounds = Rect { x_min: 0, x_max: 0, y_min: 0, y_max: 0 };
    for (x, y) in layers.iter().flat_map(|l| &l.edges).flat_map(|e| [e.from, e.to]) {
        bounds.x_min = bounds.x_min.min(x);
        bounds.x_max = bounds.x_max.max(x);
        bounds.y_min = bounds.y_min.min(y);
        bounds.y_max = bounds.y_max.max(y);
    }
    Ok(Shape { bounds, layers })
}

/// Reads shape records up to the end marker.
fn read_edges(r: &mut Reader, version: u8, mut layer: Layer) -> Result<Vec<Layer>> {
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
    Ok(layers)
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
            let id = r.u16()?;
            let matrix = r.matrix()?;
            let (repeat, smooth) = (kind & 1 == 0, kind < 0x42);
            Ok(Fill::Bitmap { id, matrix, repeat, smooth })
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
    let (cap, join, flags) = read_line_flags(r)?;
    let fill = if flags & 8 != 0 { read_fill(r, version)? } else { Fill::Solid(r.rgba()?) };
    Ok(Line { width, fill, cap, join })
}

/// End caps, corners and the raw flags of a version 2 line style.
fn read_line_flags(r: &mut Reader) -> Result<(Cap, Join, u8)> {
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
    Ok((cap, join, flags))
}

/// A shape that changes into another one.
#[derive(Debug, Clone)]
pub struct Morph {
    pub start: Shape,
    pub end: Shape,
}

/// Reads DefineMorphShape, after the character id.
pub fn read_morph(r: &mut Reader, version: u8) -> Result<Morph> {
    let (from, to) = (r.rect()?, r.rect()?);
    if version >= 2 {
        r.rect()?;
        r.rect()?;
        r.u8()?;
    }
    r.u32()?;
    let mut start = Layer::default();
    let mut end = Layer::default();
    for _ in 0..style_count(r, 2)? {
        let (a, b) = read_morph_fill(r)?;
        start.fills.push(a);
        end.fills.push(b);
    }
    for _ in 0..style_count(r, 2)? {
        let widths = (r.u16()?, r.u16()?);
        let (mut cap, mut join, mut fill) = (Cap::Round, Join::Round, None);
        if version >= 2 {
            let flags;
            (cap, join, flags) = read_line_flags(r)?;
            if flags & 8 != 0 {
                fill = Some(read_morph_fill(r)?);
            }
        }
        let (a, b) = match fill {
            Some(fills) => fills,
            None => (Fill::Solid(r.rgba()?), Fill::Solid(r.rgba()?)),
        };
        start.lines.push(Line { width: widths.0, fill: a, cap, join });
        end.lines.push(Line { width: widths.1, fill: b, cap, join });
    }
    r.align();
    let start = Shape { bounds: from, layers: read_edges(r, 1, start)? };
    r.align();
    let end = Shape { bounds: to, layers: read_edges(r, 1, end)? };
    Ok(Morph { start, end })
}

fn read_morph_fill(r: &mut Reader) -> Result<(Fill, Fill)> {
    let kind = r.u8()?;
    match kind {
        0x00 => Ok((Fill::Solid(r.rgba()?), Fill::Solid(r.rgba()?))),
        0x10 | 0x12 | 0x13 => {
            let (from, to) = (r.matrix()?, r.matrix()?);
            let mut stops = (Vec::new(), Vec::new());
            for _ in 0..r.u8()? & 0xF {
                stops.0.push((r.u8()? as f32 / 255.0, r.rgba()?));
                stops.1.push((r.u8()? as f32 / 255.0, r.rgba()?));
            }
            let make = |matrix, stops| {
                Fill::Gradient(Gradient {
                    matrix,
                    radial: kind != 0x10,
                    focal_point: 0.0,
                    spread: Spread::Pad,
                    linear_rgb: false,
                    stops,
                })
            };
            Ok((make(from, stops.0), make(to, stops.1)))
        }
        0x40..=0x43 => {
            let id = r.u16()?;
            let (from, to) = (r.matrix()?, r.matrix()?);
            let (repeat, smooth) = (kind & 1 == 0, kind < 0x42);
            let make = |matrix| Fill::Bitmap { id, matrix, repeat, smooth };
            Ok((make(from), make(to)))
        }
        _ => Err(Error::new(format!("unknown fill type {kind:#04x}"))),
    }
}

impl Morph {
    /// The shape part of the way, from 0 at the start to 1 at the end.
    pub fn at(&self, t: f32) -> Shape {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let whole = |a: i32, b: i32| mix(a as f32, b as f32).round() as i32;
        let point = |a: Point, b: Point| (whole(a.0, b.0), whole(a.1, b.1));
        let color = |a: Color, b: Color| -> Color {
            std::array::from_fn(|i| mix(a[i] as f32, b[i] as f32).round() as u8)
        };
        let matrix = |a: Matrix, b: Matrix| Matrix {
            a: mix(a.a, b.a),
            b: mix(a.b, b.b),
            c: mix(a.c, b.c),
            d: mix(a.d, b.d),
            tx: mix(a.tx, b.tx),
            ty: mix(a.ty, b.ty),
        };
        let fill = |a: &Fill, b: &Fill| match (a, b) {
            (Fill::Solid(a), Fill::Solid(b)) => Fill::Solid(color(*a, *b)),
            (Fill::Gradient(a), Fill::Gradient(b)) => Fill::Gradient(Gradient {
                matrix: matrix(a.matrix, b.matrix),
                stops: a
                    .stops
                    .iter()
                    .zip(&b.stops)
                    .map(|(a, b)| (mix(a.0, b.0), color(a.1, b.1)))
                    .collect(),
                ..a.clone()
            }),
            (Fill::Bitmap { id, matrix: a, repeat, smooth }, Fill::Bitmap { matrix: b, .. }) => {
                Fill::Bitmap { id: *id, matrix: matrix(*a, *b), repeat: *repeat, smooth: *smooth }
            }
            _ => a.clone(),
        };
        // Only the start says which styles an edge has.
        let ends: Vec<Edge> = self.end.layers.iter().flat_map(|l| l.edges.clone()).collect();
        let mut ends = ends.into_iter();
        let mut layers = Vec::new();
        for (index, layer) in self.start.layers.iter().enumerate() {
            let other = self.end.layers.get(index).unwrap_or(layer);
            let mut edges = Vec::new();
            for (a, b) in layer.edges.iter().zip(&mut ends) {
                let middle = |e: &Edge| {
                    let half = |a: i32, b: i32| ((a as i64 + b as i64) / 2) as i32;
                    e.control.unwrap_or((half(e.from.0, e.to.0), half(e.from.1, e.to.1)))
                };
                let curved = a.control.is_some() || b.control.is_some();
                edges.push(Edge {
                    from: point(a.from, b.from),
                    control: curved.then(|| point(middle(a), middle(&b))),
                    to: point(a.to, b.to),
                    ..*a
                });
            }
            layers.push(Layer {
                fills: layer.fills.iter().zip(&other.fills).map(|(a, b)| fill(a, b)).collect(),
                lines: layer
                    .lines
                    .iter()
                    .zip(&other.lines)
                    .map(|(a, b)| Line {
                        width: mix(a.width as f32, b.width as f32).round() as u16,
                        fill: fill(&a.fill, &b.fill),
                        ..a.clone()
                    })
                    .collect(),
                edges,
            });
        }
        let (a, b) = (self.start.bounds, self.end.bounds);
        let bounds = Rect {
            x_min: whole(a.x_min, b.x_min),
            x_max: whole(a.x_max, b.x_max),
            y_min: whole(a.y_min, b.y_min),
            y_max: whole(a.y_max, b.y_max),
        };
        Shape { bounds, layers }
    }
}
