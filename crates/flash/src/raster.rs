//! Fills areas. An outline is cut into straight lines once, then every thread
//! fills its own rows of the picture from the same lines.

use std::cell::RefCell;

use tiny_skia::{FillRule, Mask, Path, PathSegment, Pixmap, PixmapMut, Point, Transform};

use crate::bitmap::{Rgba, Wide};

/// How far a line may be from the curve it stands for, in pixels.
const TOLERANCE: f32 = 0.1;

/// The most lines to use for one curve.
const MAX_PIECES: f32 = 200.0;

/// Colours a gradient is made of. More than can be told apart.
pub const SHADES: usize = 1024;

struct Line {
    from: (f32, f32),
    to: (f32, f32),
}

/// The lines around an area, in pixels of the output, from top to bottom.
pub struct Outline {
    lines: Vec<Line>,
    top: f32,
    bottom: f32,
}

impl Outline {
    /// Leaves out what cannot matter inside `whole`: left, top, right and bottom.
    /// `None` if that is everything.
    pub fn new(path: &Path, view: Transform, whole: [f32; 4]) -> Option<Self> {
        let mut lines = Vec::new();
        let mut add = |a: Point, b: Point| {
            let (high, low) = (a.y.min(b.y), a.y.max(b.y));
            // Lines on the left still decide what is inside.
            let seen = high < low && low > whole[1] && high < whole[3] && a.x.min(b.x) < whole[2];
            if seen && a.is_finite() && b.is_finite() {
                lines.push(Line { from: (a.x, a.y), to: (b.x, b.y) });
            }
        };
        let map = |mut point: Point| {
            view.map_point(&mut point);
            point
        };
        let pieces = |bend: f32, factor: f32| (bend * factor / TOLERANCE).sqrt().ceil().clamp(1.0, MAX_PIECES);
        let (mut start, mut pen) = (Point::zero(), Point::zero());
        for segment in path.segments() {
            match segment {
                PathSegment::MoveTo(to) => {
                    add(pen, start);
                    pen = map(to);
                    start = pen;
                }
                PathSegment::LineTo(to) => {
                    let to = map(to);
                    add(pen, to);
                    pen = to;
                }
                PathSegment::QuadTo(c, to) => {
                    let (from, c, to) = (pen, map(c), map(to));
                    let count = pieces((from.x - 2.0 * c.x + to.x).hypot(from.y - 2.0 * c.y + to.y), 0.25);
                    for step in 1..count as u32 {
                        let t = step as f32 / count;
                        let u = 1.0 - t;
                        let at = |a: f32, b: f32, c: f32| u * u * a + 2.0 * u * t * b + t * t * c;
                        let next = Point::from_xy(at(from.x, c.x, to.x), at(from.y, c.y, to.y));
                        add(pen, next);
                        pen = next;
                    }
                    add(pen, to);
                    pen = to;
                }
                PathSegment::CubicTo(c, d, to) => {
                    let (from, c, d, to) = (pen, map(c), map(d), map(to));
                    let first = (from.x - 2.0 * c.x + d.x).hypot(from.y - 2.0 * c.y + d.y);
                    let second = (c.x - 2.0 * d.x + to.x).hypot(c.y - 2.0 * d.y + to.y);
                    let count = pieces(first.max(second), 0.75);
                    for step in 1..count as u32 {
                        let t = step as f32 / count;
                        let u = 1.0 - t;
                        let at = |a: f32, b: f32, c: f32, d: f32| {
                            u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                        };
                        let next = Point::from_xy(at(from.x, c.x, d.x, to.x), at(from.y, c.y, d.y, to.y));
                        add(pen, next);
                        pen = next;
                    }
                    add(pen, to);
                    pen = to;
                }
                PathSegment::Close => {
                    add(pen, start);
                    pen = start;
                }
            }
        }
        add(pen, start);
        lines.sort_unstable_by(|a, b| a.high().total_cmp(&b.high()));
        let top = lines.first()?.high();
        let bottom = lines.iter().map(|line| line.from.1.max(line.to.1)).fold(top, f32::max);
        Some(Self { lines, top, bottom })
    }
}

impl Line {
    fn high(&self) -> f32 {
        self.from.1.min(self.to.1)
    }
}

/// What each pixel adds to the part of the row right of it that is covered.
/// Adding up a row from the left gives how much of each pixel is inside.
#[derive(Default)]
struct Cells {
    values: Vec<f32>,
    /// A bit for each value that was written to.
    marks: Vec<u64>,
    width: usize,
    height: usize,
}

impl Cells {
    /// Everything is zero between uses, so this only has to find the room.
    fn resize(&mut self, width: usize, height: usize) {
        (self.width, self.height) = (width, height);
        let values = (width + 2) * height;
        let marks = self.words() * height;
        if self.values.len() < values {
            self.values.resize(values, 0.0);
        }
        if self.marks.len() < marks {
            self.marks.resize(marks, 0);
        }
    }

    fn words(&self) -> usize {
        (self.width + 2).div_ceil(64)
    }

    /// Adds a line, moved so that this part of the picture starts at zero.
    fn add(&mut self, a: (f32, f32), b: (f32, f32)) {
        let right = self.width as f32;
        if a.0.min(b.0) >= right {
            return;
        }
        // What is left of the picture counts from its first pixel on.
        if a.0.max(b.0) <= 0.0 {
            self.add_inside((0.0, a.1), (0.0, b.1));
            return;
        }
        for edge in [0.0, right] {
            if (a.0 < edge) != (b.0 < edge) && a.0 != edge && b.0 != edge {
                let middle = (edge, a.1 + (b.1 - a.1) * (edge - a.0) / (b.0 - a.0));
                self.add(a, middle);
                self.add(middle, b);
                return;
            }
        }
        self.add_inside(a, b);
    }

    fn add_inside(&mut self, a: (f32, f32), b: (f32, f32)) {
        let (sign, high, low) = if a.1 < b.1 { (1.0, a, b) } else { (-1.0, b, a) };
        let bottom = low.1.min(self.height as f32);
        let start = high.1.max(0.0);
        if start >= bottom {
            return;
        }
        let right = self.width as f32;
        let slope = (low.0 - high.0) / (low.1 - high.1);
        let mut x = (high.0 + (start - high.1) * slope).clamp(0.0, right);
        let words = self.words();
        for row in start as usize..(bottom.ceil() as usize).min(self.height) {
            let height = bottom.min(row as f32 + 1.0) - start.max(row as f32);
            let next = (x + slope * height).clamp(0.0, right);
            let covered = height * sign;
            let (left, end) = if x < next { (x, next) } else { (next, x) };
            let first = left as usize;
            let last = end.ceil() as usize;
            let values = &mut self.values[row * (self.width + 2)..][..self.width + 2];
            let marks = &mut self.marks[row * words..][..words];
            let mut put = |at: usize, value: f32| {
                values[at] += value;
                marks[at / 64] |= 1 << (at % 64);
            };
            if last <= first + 1 {
                // The line stays in one pixel. On average it is this far in.
                let inside = (x + next) * 0.5 - first as f32;
                put(first, covered * (1.0 - inside));
                put(first + 1, covered * inside);
            } else {
                let step = covered / (end - left);
                let start = 1.0 - (left - first as f32);
                let mut before = 0.5 * step * start * start;
                put(first, before);
                for at in first + 1..last - 1 {
                    // Total covered in this pixel, from all of the line up to its middle.
                    let now = step * (start + (at - first) as f32 - 0.5);
                    put(at, now - before);
                    before = now;
                }
                let rest = end - (last - 1) as f32;
                let now = covered - 0.5 * step * rest * rest;
                put(last - 1, now - before);
                put(last, covered - now);
            }
            x = next;
        }
    }

    /// Goes through a row and clears it. Calls `run` with the pixels from one
    /// position to another that are covered equally, out of 255.
    fn take_row(&mut self, row: usize, rule: FillRule, mut run: impl FnMut(usize, usize, u32)) {
        let words = self.words();
        let values = &mut self.values[row * (self.width + 2)..][..self.width + 2];
        let (mut sum, mut cover, mut from) = (0.0f32, 0, 0);
        for (index, word) in self.marks[row * words..][..words].iter_mut().enumerate() {
            let mut left = std::mem::take(word);
            while left != 0 {
                let at = index * 64 + left.trailing_zeros() as usize;
                left &= left - 1;
                sum += std::mem::take(&mut values[at]);
                let next = match rule {
                    FillRule::Winding => sum.abs().min(1.0),
                    FillRule::EvenOdd => {
                        let sum = sum.abs();
                        let part = sum - (sum * 0.5) as i32 as f32 * 2.0;
                        if part > 1.0 { 2.0 - part } else { part }
                    }
                };
                let next = (next * 255.0 + 0.5) as u32;
                if next == cover {
                    continue;
                }
                let end = at.min(self.width);
                if cover > 0 && end > from {
                    run(from, end, cover);
                }
                (from, cover) = (end, next);
            }
        }
        if cover > 0 && from < self.width {
            run(from, self.width, cover);
        }
    }
}

/// How a gradient goes on after its end.
#[derive(Clone, Copy)]
pub enum Beyond {
    Stay,
    Mirror,
    Repeat,
}

/// Where the colours of an area come from. `place` leads from pixels of the
/// output to the picture, or to a gradient that reaches from -1 to 1.
pub enum Source<'a> {
    Solid(Rgba),
    Linear { shades: &'a [Rgba], beyond: Beyond, place: Transform },
    Radial { shades: &'a [Rgba], beyond: Beyond, place: Transform, focus: f32 },
    Picture { picture: &'a Pixmap, place: Transform, repeat: bool, smooth: bool, opacity: u32 },
}

/// Fills an area. `left` and `top` say where the canvas is in the output.
pub fn fill(
    canvas: &mut PixmapMut,
    (left, top): (f32, f32),
    outline: &Outline,
    rule: FillRule,
    source: &Source,
    mask: Option<&Mask>,
) {
    thread_local! {
        static CELLS: RefCell<Cells> = RefCell::default();
    }
    let (width, height) = (canvas.width() as usize, canvas.height() as usize);
    let rows = (outline.top - top).max(0.0) as usize..((outline.bottom - top).max(0.0).ceil() as usize).min(height);
    if rows.is_empty() {
        return;
    }
    let pixels = canvas.data_mut().as_chunks_mut::<4>().0;
    CELLS.with_borrow_mut(|cells| {
        cells.resize(width, height);
        for line in &outline.lines {
            if line.high() - top >= height as f32 {
                break;
            }
            let (from, to) = (line.from, line.to);
            if from.1.max(to.1) > top {
                cells.add((from.0 - left, from.1 - top), (to.0 - left, to.1 - top));
            }
        }
        for row in rows {
            let out = &mut pixels[row * width..][..width];
            let mask = mask.map(|mask| &mask.data()[row * width..][..width]);
            cells.take_row(row, rule, |from, to, cover| {
                let mask = mask.map(|mask| &mask[from..to]);
                source.paint(&mut out[from..to], (left + from as f32, top + row as f32), cover, mask);
            });
        }
    });
}

/// Colours that are worked out before they are put on the picture. The second
/// step is much faster for several pixels at a time.
const BATCH: usize = 32;

/// Puts four colours on the pixels below them. Written so that the compiler
/// can do all sixteen channels at once.
#[inline(always)]
fn blend(out: &mut [Rgba; 4], colors: &[Rgba; 4]) {
    let above: [u8; 16] = std::array::from_fn(|i| colors[i / 4][i % 4]);
    let left: [u16; 16] = std::array::from_fn(|i| 255 - above[i | 3] as u16);
    let below: [u16; 16] = std::array::from_fn(|i| out[i / 4][i % 4] as u16);
    let kept: [u16; 16] = std::array::from_fn(|i| below[i] * left[i] + 128);
    let mixed: [u8; 16] = std::array::from_fn(|i| above[i].saturating_add(((kept[i] + (kept[i] >> 8)) >> 8) as u8));
    *out = std::array::from_fn(|i| std::array::from_fn(|n| mixed[i * 4 + n]));
}

fn blend_row(out: &mut [Rgba], colors: &[Rgba]) {
    let (out, rest) = out.as_chunks_mut::<4>();
    let (colors, last) = colors.as_chunks::<4>();
    for (out, colors) in out.iter_mut().zip(colors) {
        blend(out, colors);
    }
    for (out, color) in rest.iter_mut().zip(last) {
        *out = Wide::new(*color).over(Wide::new(*out)).pixel();
    }
}

/// Covers a row of pixels with the colours that `make` gives, a few at a time.
#[inline(always)]
fn put_row(out: &mut [Rgba], cover: u32, mask: Option<&[u8]>, mut make: impl FnMut(&mut [Rgba])) {
    let mut colors = [[0; 4]; BATCH];
    for (index, out) in out.chunks_mut(BATCH).enumerate() {
        let colors = &mut colors[..out.len()];
        make(colors);
        match mask {
            None if cover == 255 => {}
            None => {
                let cover = cover as u16;
                for channel in colors.as_flattened_mut() {
                    let n = *channel as u16 * cover + 128;
                    *channel = ((n + (n >> 8)) >> 8) as u8;
                }
            }
            Some(mask) => {
                for (color, mask) in colors.iter_mut().zip(&mask[index * BATCH..]) {
                    *color = Wide::new(*color).share((cover * *mask as u32 + 127) / 255).pixel();
                }
            }
        }
        blend_row(out, colors);
    }
}

/// Four pixels between others: for each, mixes the two above and the two below
/// by `across`, and the results by `down`, both of 256.
#[inline(always)]
fn between(around: &[[Rgba; 4]; 4], across: [u16; 4], down: [u16; 4]) -> [Rgba; 4] {
    let wide = |corner: &[Rgba; 4]| -> [u16; 16] { std::array::from_fn(|i| corner[i / 4][i % 4] as u16) };
    let mix = |a: [u16; 16], b: [u16; 16], part: [u16; 4]| -> [u16; 16] {
        let part: [u16; 16] = std::array::from_fn(|i| part[i / 4]);
        std::array::from_fn(|i| (a[i] * (256 - part[i]) + b[i] * part[i] + 128) >> 8)
    };
    let above = mix(wide(&around[0]), wide(&around[1]), across);
    let below = mix(wide(&around[2]), wide(&around[3]), across);
    let mixed = mix(above, below, down);
    std::array::from_fn(|i| std::array::from_fn(|n| mixed[i * 4 + n] as u8))
}

impl Source<'_> {
    /// Paints a row of pixels. `at` is the corner of the first one in the output.
    fn paint(&self, out: &mut [Rgba], at: (f32, f32), cover: u32, mask: Option<&[u8]>) {
        let start = |place: &Transform| {
            let (x, y) = (at.0 as f64 + 0.5, at.1 as f64 + 0.5);
            (
                place.sx as f64 * x + place.kx as f64 * y + place.tx as f64,
                place.ky as f64 * x + place.sy as f64 * y + place.ty as f64,
            )
        };
        match self {
            Source::Solid(color) => {
                if mask.is_some() {
                    return put_row(out, cover, mask, |colors| colors.fill(*color));
                }
                let color = Wide::new(*color).share(cover);
                match color.alpha() {
                    255 => out.fill(color.pixel()),
                    _ => {
                        let colors = [color.pixel(); BATCH];
                        out.chunks_mut(BATCH).for_each(|out| blend_row(out, &colors[..out.len()]));
                    }
                }
            }
            Source::Linear { shades, beyond, place } => {
                // Positions in parts of 2^32 of a shade.
                let fixed = |n: f64| (n * (SHADES as u64 * (1 << 31)) as f64) as i64;
                let mut at = fixed(start(place).0 + 1.0);
                let step = fixed(place.sx as f64);
                let last = SHADES as i64 - 1;
                let shade = |at: i64| {
                    let at = at >> 32;
                    let index = match beyond {
                        Beyond::Stay => at.clamp(0, last),
                        Beyond::Repeat => at & last,
                        Beyond::Mirror if at & (last + 1) != 0 => last - (at & last),
                        Beyond::Mirror => at & last,
                    };
                    shades[index as usize]
                };
                if (step * out.len() as i64).abs() < 1 << 32 {
                    // Runs along the row, so all of it looks the same.
                    let middle = shade(at + step * (out.len() / 2) as i64);
                    return Source::Solid(middle).paint(out, (0.0, 0.0), cover, mask);
                }
                put_row(out, cover, mask, |colors| {
                    for color in colors {
                        *color = shade(at);
                        at = at.wrapping_add(step);
                    }
                });
            }
            Source::Radial { shades, beyond, place, focus } => {
                let (x, y) = start(place);
                let (mut x, mut y) = (x as f32 - focus, y as f32);
                let last = SHADES as f32 - 1.0;
                put_row(out, cover, mask, |colors| {
                    // How far each is on the way from the focus to the circle.
                    let spots: [(f32, f32); BATCH] =
                        std::array::from_fn(|i| (x + i as f32 * place.sx, y + i as f32 * place.ky));
                    let ways: [f32; BATCH] = if *focus == 0.0 {
                        spots.map(|(x, y)| (x * x + y * y).sqrt())
                    } else {
                        spots.map(|(x, y)| {
                            let square = x * x + y * y;
                            let away = (square - focus * focus * y * y).max(0.0).sqrt() - focus * x;
                            if away > 0.0 { square / away } else { 0.0 }
                        })
                    };
                    let ways = match beyond {
                        Beyond::Stay => ways,
                        Beyond::Repeat => ways.map(|way| way.rem_euclid(1.0)),
                        Beyond::Mirror => ways.map(|way| 1.0 - (way.rem_euclid(2.0) - 1.0).abs()),
                    };
                    let indexes = ways.map(|way| (way * last + 0.5).clamp(0.0, last) as i32);
                    for (color, index) in colors.iter_mut().zip(indexes) {
                        *color = shades[index as usize];
                    }
                    x += BATCH as f32 * place.sx;
                    y += BATCH as f32 * place.ky;
                });
            }
            Source::Picture { picture, place, repeat, smooth, opacity } => {
                let pixels = picture.data().as_chunks::<4>().0;
                let size = (picture.width() as i64, picture.height() as i64);
                let wide = size.0 as usize;
                let wrap = |n: i64, size: i64| {
                    if (0..size).contains(&n) {
                        n as usize
                    } else if *repeat {
                        n.rem_euclid(size) as usize
                    } else {
                        n.clamp(0, size - 1) as usize
                    }
                };
                // Positions in parts of 65536 of a pixel.
                let fixed = |n: f64| (n * 65536.0) as i64;
                let (x, y) = start(place);
                let (mut x, mut y) = (fixed(x), fixed(y));
                let step = (fixed(place.sx as f64), fixed(place.ky as f64));
                let cover = (cover * opacity + 127) / 255;
                if !smooth {
                    return put_row(out, cover, mask, |colors| {
                        for color in colors {
                            *color = pixels[wrap(y >> 16, size.1) * wide + wrap(x >> 16, size.0)];
                            x += step.0;
                            y += step.1;
                        }
                    });
                }
                x -= 32768;
                y -= 32768;
                put_row(out, cover, mask, |colors| {
                    for colors in colors.chunks_mut(4) {
                        let mut around = [[[0; 4]; 4]; 4];
                        let (mut across, mut down) = ([0; 4], [0; 4]);
                        for ((i, across), down) in across.iter_mut().enumerate().zip(&mut down).take(colors.len()) {
                            let (column, row) = (x >> 16, y >> 16);
                            *across = (x >> 8 & 255) as u16;
                            *down = (y >> 8 & 255) as u16;
                            x += step.0;
                            y += step.1;
                            let inside = (0..size.0 - 1).contains(&column) && (0..size.1 - 1).contains(&row);
                            let (above, below) = if inside {
                                let at = row as usize * wide + column as usize;
                                ([pixels[at], pixels[at + 1]], [pixels[at + wide], pixels[at + wide + 1]])
                            } else {
                                let (left, right) = (wrap(column, size.0), wrap(column + 1, size.0));
                                let (top, bottom) = (wrap(row, size.1) * wide, wrap(row + 1, size.1) * wide);
                                (
                                    [pixels[top + left], pixels[top + right]],
                                    [pixels[bottom + left], pixels[bottom + right]],
                                )
                            };
                            around[0][i] = above[0];
                            around[1][i] = above[1];
                            around[2][i] = below[0];
                            around[3][i] = below[1];
                        }
                        let made = between(&around, across, down);
                        colors.copy_from_slice(&made[..colors.len()]);
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::{Color, Paint, PathBuilder, Shader};

    fn blobs(count: u32) -> Path {
        let mut seed = 7u32;
        let mut random = |size: f32| {
            seed = seed.wrapping_mul(0x9E37_79B1).wrapping_add(0x7F4A_7C15);
            (seed >> 8) as f32 / (1 << 24) as f32 * size - 10.0
        };
        let mut path = PathBuilder::new();
        for _ in 0..count {
            path.move_to(random(120.0), random(100.0));
            path.line_to(random(120.0), random(100.0));
            path.quad_to(random(120.0), random(100.0), random(120.0), random(100.0));
            path.cubic_to(random(120.0), random(100.0), random(120.0), random(100.0), random(120.0), random(100.0));
            path.close();
        }
        path.finish().unwrap()
    }

    fn draw(path: &Path, rule: FillRule, view: Transform) -> Pixmap {
        let mut out = Pixmap::new(100, 80).unwrap();
        let outline = Outline::new(path, view, [0.0, 0.0, 100.0, 80.0]).unwrap();
        fill(&mut out.as_mut(), (0.0, 0.0), &outline, rule, &Source::Solid([255; 4]), None);
        out
    }

    #[test]
    fn areas_look_like_those_of_another_renderer() {
        for (count, view) in [(1, Transform::identity()), (3, Transform::from_row(0.7, 0.3, -0.4, 1.3, 9.0, -8.0))] {
            for rule in [FillRule::EvenOdd, FillRule::Winding] {
                let path = blobs(count);
                let ours = draw(&path, rule, view);
                let mut theirs = Pixmap::new(100, 80).unwrap();
                let paint = Paint { shader: Shader::SolidColor(Color::WHITE), ..Paint::default() };
                theirs.fill_path(&path, &paint, rule, view, None);
                // The other one takes 4 samples in each direction, and pixels
                // where lines cross are a matter of taste.
                let far = ours.data().iter().zip(theirs.data()).filter(|(a, b)| a.abs_diff(**b) > 70).count();
                assert!(far < 4 * 60, "{far} of {count} {rule:?}");
            }
        }
    }

    #[test]
    fn covers_the_exact_part_of_a_pixel() {
        let path = PathBuilder::from_rect(tiny_skia::Rect::from_ltrb(-5.0, 10.25, 20.5, 12.0).unwrap());
        let out = draw(&path, FillRule::EvenOdd, Transform::identity());
        let alpha = |x: usize, y: usize| out.data()[(y * 100 + x) * 4 + 3];
        assert_eq!([alpha(0, 10), alpha(19, 10), alpha(20, 10), alpha(21, 10)], [191, 191, 96, 0]);
        assert_eq!([alpha(0, 11), alpha(19, 11), alpha(20, 11), alpha(21, 11)], [255, 255, 128, 0]);
        assert_eq!([alpha(0, 9), alpha(0, 12)], [0, 0]);
    }

    #[test]
    fn slanted_lines_cover_half() {
        let mut path = PathBuilder::new();
        path.move_to(0.0, 0.0);
        path.line_to(100.0, 80.0);
        path.line_to(0.0, 80.0);
        path.close();
        let out = draw(&path.finish().unwrap(), FillRule::Winding, Transform::identity());
        let total: u64 = out.data().iter().map(|n| *n as u64).sum();
        let half = 100 * 80 * 4 * 255 / 2;
        assert!(total.abs_diff(half) < half / 500, "{total} of {half}");
    }
}
