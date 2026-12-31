//! Turns SWF shapes into paths and draws them.

use std::collections::HashMap;

use rp_core::meter;
use rp_swf::{Cap, ColorTransform, Edge, Fill, Gradient, Join, Layer, Matrix, Point, Shape, Spread};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Mask, Path, PathBuilder, PathSegment, PathStroker, PixmapMut, Stroke,
    Transform,
};

use crate::bitmap::{Look, Picture, Rgba};
use crate::raster::{self, Beyond, Outline, SHADES, Source};

/// Gradients are defined on a square reaching this far from its centre.
const GRADIENT_EXTENT: f32 = 16384.0;

#[derive(Default)]
pub struct Drawing {
    pub parts: Vec<Part>,
    /// Size stated in the file. It can differ a little from what is drawn.
    pub rect: Option<[f32; 4]>,
    /// Overlapping outlines add up, as in letters, instead of making holes.
    pub winding: bool,
}

/// What an area is filled with.
#[derive(Clone)]
pub enum Paint {
    Solid([u8; 4]),
    Gradient(Gradient),
    Bitmap { picture: Picture, matrix: Matrix, repeat: bool, smooth: bool },
}

/// Finds a bitmap by its number in the file.
pub type Pictures<'a> = &'a dyn Fn(u16) -> Option<Picture>;

impl Paint {
    /// `None` if it needs a bitmap that is missing or broken.
    pub fn new(fill: &Fill, pictures: Pictures) -> Option<Self> {
        Some(match fill {
            Fill::Solid(color) => Self::Solid(*color),
            Fill::Gradient(gradient) => Self::Gradient(gradient.clone()),
            Fill::Bitmap { id, matrix, repeat, smooth } => Self::Bitmap {
                picture: pictures(*id)?,
                matrix: *matrix,
                repeat: *repeat,
                smooth: *smooth,
            },
        })
    }
}

#[derive(Clone)]
pub struct Part {
    pub path: Path,
    pub fill: Paint,
    /// Set for outlines, `None` for filled areas.
    pub stroke: Option<Stroke>,
}

impl Drawing {
    pub fn new(shape: &Shape, pictures: Pictures) -> Self {
        let mut parts = Vec::new();
        for layer in &shape.layers {
            add_fills(layer, pictures, &mut parts);
            add_lines(layer, pictures, &mut parts);
        }
        let b = shape.bounds;
        let rect = [b.x_min, b.y_min, b.x_max, b.y_max].map(|n| n as f32);
        Self { parts, rect: Some(rect), winding: false }
    }

    pub fn from_parts(parts: Vec<Part>) -> Self {
        Self { parts, rect: None, winding: false }
    }

    /// Moves everything outside `grid` so that it keeps its size when all of it
    /// is scaled by `scale`. Only the inside of the grid then stretches.
    pub fn slice(&self, grid: [f32; 4], bounds: [f32; 4], scale: (f32, f32)) -> Self {
        let map = |n: f32, axis: usize, scale: f32| {
            let (low, high) = (bounds[axis], bounds[axis + 2]);
            let (from, to) = (grid[axis].clamp(low, high), grid[axis + 2].clamp(low, high));
            let new_from = low + (from - low) / scale;
            let new_to = high - (high - to) / scale;
            // Too small for the edges alone: scale everything as usual.
            if scale <= 0.0 || new_to <= new_from || to <= from {
                n
            } else if n <= from {
                low + (n - low) / scale
            } else if n >= to {
                high - (high - n) / scale
            } else {
                new_from + (n - from) * (new_to - new_from) / (to - from)
            }
        };
        let point = |p: tiny_skia::Point| (map(p.x, 0, scale.0), map(p.y, 1, scale.1));
        let warp = |part: &Part| {
            let mut path = PathBuilder::new();
            for segment in part.path.segments() {
                match segment {
                    PathSegment::MoveTo(p) => {
                        let (x, y) = point(p);
                        path.move_to(x, y);
                    }
                    PathSegment::LineTo(p) => {
                        let (x, y) = point(p);
                        path.line_to(x, y);
                    }
                    PathSegment::QuadTo(c, p) => {
                        let ((cx, cy), (x, y)) = (point(c), point(p));
                        path.quad_to(cx, cy, x, y);
                    }
                    PathSegment::CubicTo(c, d, p) => {
                        let ((cx, cy), (dx, dy), (x, y)) = (point(c), point(d), point(p));
                        path.cubic_to(cx, cy, dx, dy, x, y);
                    }
                    PathSegment::Close => path.close(),
                }
            }
            Some(Part { path: path.finish()?, ..part.clone() })
        };
        let parts = self.parts.iter().filter_map(warp).collect();
        Self { parts, rect: self.rect, winding: self.winding }
    }

    pub fn rule(&self) -> FillRule {
        if self.winding { FillRule::Winding } else { FillRule::EvenOdd }
    }

    /// True if a point, in twips, is on something drawn.
    pub fn contains(&self, x: f32, y: f32) -> bool {
        self.bounds().is_some_and(|b| x >= b[0] && y >= b[1] && x <= b[2] && y <= b[3])
            && self.parts.iter().any(|p| p.contains(x, y))
    }

    /// Left, top, right and bottom in twips.
    pub fn bounds(&self) -> Option<[f32; 4]> {
        if self.rect.is_some() {
            return self.rect;
        }
        let mut all: Option<[f32; 4]> = None;
        for part in &self.parts {
            let b = part.path.bounds();
            let edge = part.stroke.as_ref().map_or(0.0, |s| s.width / 2.0);
            let new = [b.left() - edge, b.top() - edge, b.right() + edge, b.bottom() + edge];
            all = Some(all.map_or(new, |old| merge(old, new)));
        }
        all
    }

    /// The pictures its parts are filled with, one for each part. Empty if there
    /// are none at all.
    pub fn looks(&self) -> Vec<Option<Look>> {
        let look = |part: &Part| match &part.fill {
            Paint::Bitmap { picture, .. } => Some(Look::new(&picture.borrow())),
            _ => None,
        };
        if self.parts.iter().any(|p| matches!(p.fill, Paint::Bitmap { .. })) {
            self.parts.iter().map(look).collect()
        } else {
            Vec::new()
        }
    }

    /// Works out everything that is the same for all threads that will paint
    /// this. `whole` is the area they paint: left, top, right and bottom.
    pub fn prepare(&self, view: Transform, color: ColorTransform, whole: [f32; 4]) -> Prepared {
        let scale = (view.sx * view.sy - view.kx * view.ky).abs().sqrt();
        let areas = self.parts.iter().enumerate().filter_map(|(index, part)| {
            // Most of a large level is outside the window.
            let edge = part.stroke.as_ref().map_or(0.0, |s| s.width * scale * s.miter_limit.max(1.0));
            if let Some(area) = part.path.bounds().transform(view)
                && (area.right() + edge < whole[0] - 1.0
                    || area.bottom() + edge < whole[1] - 1.0
                    || area.left() - edge > whole[2] + 1.0
                    || area.top() - edge > whole[3] + 1.0)
            {
                return None;
            }
            let _span = meter::part("draw: outlines of areas");
            let colors = match &part.fill {
                Paint::Solid(solid) => Colors::Solid(stored(apply(color, *solid))),
                Paint::Gradient(gradient) => gradient_colors(gradient, color, view)?,
                Paint::Bitmap { matrix, repeat, smooth, .. } => Colors::Picture {
                    index,
                    place: view.pre_concat(transform(*matrix)).invert()?,
                    repeat: *repeat,
                    smooth: *smooth,
                },
            };
            let outline = match &part.stroke {
                None => Outline::new(&part.path, view, whole)?,
                Some(_) if scale <= 0.0 => return None,
                Some(stroke) => {
                    // Flash never draws a line thinner than one pixel.
                    let stroke = Stroke { width: stroke.width.max(1.0 / scale), ..stroke.clone() };
                    let path = part.path.stroke(&stroke, PathStroker::compute_resolution_scale(&view))?;
                    Outline::new(&path, view, whole)?
                }
            };
            let rule = if part.stroke.is_some() { FillRule::Winding } else { self.rule() };
            Some(Area { outline, rule, colors })
        });
        Prepared { areas: areas.collect() }
    }

    /// Draws all of it on a canvas that is not part of a larger one.
    pub fn draw(&self, canvas: &mut PixmapMut, view: Transform) {
        let whole = [0.0, 0.0, canvas.width() as f32, canvas.height() as f32];
        let color = ColorTransform::default();
        self.prepare(view, color, whole).draw(canvas, (0.0, 0.0), color, None, &self.looks());
    }
}

/// A drawing at one size and place, ready to paint.
pub struct Prepared {
    areas: Vec<Area>,
}

struct Area {
    outline: Outline,
    rule: FillRule,
    colors: Colors,
}

/// Like `Source`, which borrows what this owns.
enum Colors {
    Solid(Rgba),
    Gradient { shades: Vec<Rgba>, beyond: Beyond, place: Transform, focus: Option<f32> },
    /// `index` says which of the looks to use.
    Picture { index: usize, place: Transform, repeat: bool, smooth: bool },
}

impl Prepared {
    /// `corner` is where the canvas is in the output.
    pub fn draw(
        &self,
        canvas: &mut PixmapMut,
        corner: (f32, f32),
        color: ColorTransform,
        mask: Option<&Mask>,
        looks: &[Option<Look>],
    ) {
        for area in &self.areas {
            let _span = meter::part(match &area.colors {
                Colors::Solid(_) => "draw: plain areas",
                Colors::Gradient { .. } => "draw: gradients",
                Colors::Picture { .. } => "draw: areas filled with pictures",
            });
            let source = match &area.colors {
                Colors::Solid(color) => Source::Solid(*color),
                Colors::Gradient { shades, beyond, place, focus: None } => {
                    Source::Linear { shades, beyond: *beyond, place: *place }
                }
                Colors::Gradient { shades, beyond, place, focus: Some(focus) } => {
                    Source::Radial { shades, beyond: *beyond, place: *place, focus: *focus }
                }
                Colors::Picture { index, place, repeat, smooth } => {
                    let Some(look) = looks.get(*index).and_then(Option::as_ref) else { continue };
                    let (picture, opacity) = look.tinted(color);
                    let opacity = (opacity * 255.0).round() as u32;
                    Source::Picture { picture, place: *place, repeat: *repeat, smooth: *smooth, opacity }
                }
            };
            raster::fill(canvas, corner, &area.outline, area.rule, &source, mask);
        }
    }
}

impl Part {
    fn contains(&self, x: f32, y: f32) -> bool {
        let b = self.path.bounds();
        let edge = self.stroke.as_ref().map_or(0.0, |s| (s.width / 2.0).max(10.0));
        if x < b.left() - edge || x > b.right() + edge || y < b.top() - edge || y > b.bottom() + edge {
            return false;
        }
        let mut inside = false;
        let mut near = false;
        self.each_line(|from, to| {
            if (from.1 > y) != (to.1 > y)
                && x < (to.0 - from.0) * (y - from.1) / (to.1 - from.1) + from.0
            {
                inside = !inside;
            }
            if edge > 0.0 {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let length = dx * dx + dy * dy;
                let along = ((x - from.0) * dx + (y - from.1) * dy) / length.max(1e-6);
                let t = along.clamp(0.0, 1.0);
                near |= (from.0 + dx * t - x).hypot(from.1 + dy * t - y) <= edge;
            }
        });
        if self.stroke.is_some() { near } else { inside }
    }

    /// Calls `line` for every edge, with curves cut into short lines.
    fn each_line(&self, mut line: impl FnMut((f32, f32), (f32, f32))) {
        const STEPS: usize = 8;
        let (mut start, mut pen) = ((0.0, 0.0), (0.0, 0.0));
        for segment in self.path.segments() {
            match segment {
                PathSegment::MoveTo(p) => {
                    pen = (p.x, p.y);
                    start = pen;
                }
                PathSegment::LineTo(p) => {
                    line(pen, (p.x, p.y));
                    pen = (p.x, p.y);
                }
                PathSegment::QuadTo(c, p) => {
                    let from = pen;
                    for step in 1..=STEPS {
                        let t = step as f32 / STEPS as f32;
                        let u = 1.0 - t;
                        let at = |a: f32, b: f32, c: f32| u * u * a + 2.0 * u * t * b + t * t * c;
                        let next = (at(from.0, c.x, p.x), at(from.1, c.y, p.y));
                        line(pen, next);
                        pen = next;
                    }
                }
                PathSegment::CubicTo(c, d, p) => {
                    let from = pen;
                    for step in 1..=STEPS {
                        let t = step as f32 / STEPS as f32;
                        let u = 1.0 - t;
                        let at = |a: f32, b: f32, c: f32, d: f32| {
                            u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                        };
                        let next = (at(from.0, c.x, d.x, p.x), at(from.1, c.y, d.y, p.y));
                        line(pen, next);
                        pen = next;
                    }
                }
                PathSegment::Close => {
                    line(pen, start);
                    pen = start;
                }
            }
        }
    }
}

pub fn merge(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

pub fn transform(m: Matrix) -> Transform {
    Transform::from_row(m.a, m.b, m.c, m.d, m.tx, m.ty)
}

/// An edge separates two fills. For each fill, collect the edges around it
/// (flipping those that have it on the left) and join them into outlines.
fn add_fills(layer: &Layer, pictures: Pictures, parts: &mut Vec<Part>) {
    let mut by_fill: Vec<Vec<Edge>> = vec![Vec::new(); layer.fills.len() + 1];
    for edge in &layer.edges {
        if edge.fill_left == edge.fill_right {
            continue;
        }
        if let Some(edges) = by_fill.get_mut(edge.fill_right) {
            edges.push(*edge);
        }
        if let Some(edges) = by_fill.get_mut(edge.fill_left) {
            edges.push(Edge { from: edge.to, to: edge.from, ..*edge });
        }
    }
    for (fill, edges) in layer.fills.iter().zip(&by_fill[1..]) {
        if let (Some(path), Some(fill)) = (join_edges(edges), Paint::new(fill, pictures)) {
            parts.push(Part { path, fill, stroke: None });
        }
    }
}

fn join_edges(edges: &[Edge]) -> Option<Path> {
    let mut starts: HashMap<Point, Vec<usize>> = HashMap::new();
    for (index, edge) in edges.iter().enumerate().rev() {
        starts.entry(edge.from).or_default().push(index);
    }
    let mut used = vec![false; edges.len()];
    let mut path = PathBuilder::new();
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }
        path.move_to(edges[first].from.0 as f32, edges[first].from.1 as f32);
        let mut current = first;
        loop {
            used[current] = true;
            add_edge(&mut path, &edges[current]);
            if edges[current].to == edges[first].from {
                break;
            }
            let Some(candidates) = starts.get_mut(&edges[current].to) else { break };
            while candidates.last().is_some_and(|&next| used[next]) {
                candidates.pop();
            }
            match candidates.pop() {
                Some(next) => current = next,
                None => break,
            }
        }
        path.close();
    }
    path.finish()
}

fn add_lines(layer: &Layer, pictures: Pictures, parts: &mut Vec<Part>) {
    let mut by_line: Vec<Vec<Edge>> = vec![Vec::new(); layer.lines.len() + 1];
    for edge in &layer.edges {
        if let Some(edges) = by_line.get_mut(edge.line) {
            edges.push(*edge);
        }
    }
    for (line, edges) in layer.lines.iter().zip(&by_line[1..]) {
        let mut path = PathBuilder::new();
        let mut start = None;
        let mut pen = None;
        for edge in edges {
            if pen != Some(edge.from) {
                path.move_to(edge.from.0 as f32, edge.from.1 as f32);
                start = Some(edge.from);
            }
            add_edge(&mut path, edge);
            pen = Some(edge.to);
            if pen == start {
                path.close();
                pen = None;
            }
        }
        let Some(path) = path.finish() else { continue };
        let mut stroke = Stroke {
            width: line.width as f32,
            line_cap: match line.cap {
                Cap::Round => LineCap::Round,
                Cap::None => LineCap::Butt,
                Cap::Square => LineCap::Square,
            },
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        match line.join {
            Join::Round => {}
            Join::Bevel => stroke.line_join = LineJoin::Bevel,
            Join::Miter(limit) => {
                stroke.line_join = LineJoin::Miter;
                stroke.miter_limit = limit.max(1.0);
            }
        }
        if let Some(fill) = Paint::new(&line.fill, pictures) {
            parts.push(Part { path, fill, stroke: Some(stroke) });
        }
    }
}

fn add_edge(path: &mut PathBuilder, edge: &Edge) {
    let (x, y) = (edge.to.0 as f32, edge.to.1 as f32);
    match edge.control {
        Some((cx, cy)) => path.quad_to(cx as f32, cy as f32, x, y),
        None => path.line_to(x, y),
    }
}

/// A colour as it is kept in pictures.
fn stored(color: Color) -> Rgba {
    let color = color.premultiply().to_color_u8();
    [color.red(), color.green(), color.blue(), color.alpha()]
}

fn gradient_colors(gradient: &Gradient, color: ColorTransform, view: Transform) -> Option<Colors> {
    let last = apply(color, gradient.stops.last()?.1);
    let mut stops: Vec<_> = gradient.stops.iter().map(|(at, c)| (*at, apply(color, *c))).collect();
    if gradient.linear_rgb {
        stops = blend_in_linear_light(&stops);
    }
    let place = transform(gradient.matrix).pre_scale(GRADIENT_EXTENT, GRADIENT_EXTENT);
    // A gradient squashed to nothing shows its last colour.
    let Some(place) = view.pre_concat(place).invert() else { return Some(Colors::Solid(stored(last))) };
    let beyond = match gradient.spread {
        Spread::Pad => Beyond::Stay,
        Spread::Reflect => Beyond::Mirror,
        Spread::Repeat => Beyond::Repeat,
    };
    let focus = gradient.radial.then(|| gradient.focal_point.clamp(-0.98, 0.98));
    Some(Colors::Gradient { shades: shades(&stops), beyond, place, focus })
}

/// The colours from the start of a gradient to its end.
fn shades(stops: &[(f32, Color)]) -> Vec<Rgba> {
    let mut next = 0;
    let shade = |index: usize| {
        let at = index as f32 / (SHADES - 1) as f32;
        while stops.get(next).is_some_and(|(stop, _)| *stop <= at) {
            next += 1;
        }
        let (Some((from, a)), Some((to, b))) = (stops.get(next.wrapping_sub(1)), stops.get(next)) else {
            // Before the first one, or after the last.
            return stored(stops[next.min(stops.len() - 1)].1);
        };
        let mix = |a: f32, b: f32| (a + (b - a) * (at - from) / (to - from)).clamp(0.0, 1.0);
        let mixed =
            Color::from_rgba(mix(a.red(), b.red()), mix(a.green(), b.green()), mix(a.blue(), b.blue()), mix(a.alpha(), b.alpha()));
        stored(mixed.unwrap_or(*a))
    };
    (0..SHADES).map(shade).collect()
}

/// The colours between two stops are mixed as sRGB values, so follow the linear
/// light curve by adding stops along it.
fn blend_in_linear_light(stops: &[(f32, Color)]) -> Vec<(f32, Color)> {
    const STEPS: usize = 16;
    let mut out = Vec::with_capacity(stops.len() * STEPS);
    for pair in stops.windows(2) {
        let [(from, a), (to, b)] = [pair[0], pair[1]];
        out.push((from, a));
        if to <= from {
            continue;
        }
        for step in 1..STEPS {
            let t = step as f32 / STEPS as f32;
            let mix = |a: f32, b: f32| a + (b - a) * t;
            let curve = |a, b| to_srgb(mix(to_linear(a), to_linear(b))).clamp(0.0, 1.0);
            let color = Color::from_rgba(
                curve(a.red(), b.red()),
                curve(a.green(), b.green()),
                curve(a.blue(), b.blue()),
                mix(a.alpha(), b.alpha()).clamp(0.0, 1.0),
            );
            out.push((mix(from, to), color.unwrap_or(a)));
        }
    }
    out.extend(stops.last());
    out
}

fn to_linear(value: f32) -> f32 {
    if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
}

fn to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 }
}

fn apply(transform: ColorTransform, color: [u8; 4]) -> Color {
    let channel = |i: usize| {
        (color[i] as f32 / 255.0 * transform.multiply[i] + transform.add[i]).clamp(0.0, 1.0)
    };
    Color::from_rgba(channel(0), channel(1), channel(2), channel(3)).unwrap_or(Color::TRANSPARENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_light_is_brighter_in_the_middle() {
        let stops = [(0.0, Color::BLACK), (1.0, Color::WHITE)];
        let blended = blend_in_linear_light(&stops);
        assert_eq!((blended[0], blended[16]), (stops[0], stops[1]));
        assert_eq!(blended[8].0, 0.5);
        assert!((blended[8].1.red() - 0.735).abs() < 0.01);
    }
}
