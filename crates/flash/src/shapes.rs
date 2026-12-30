//! Turns SWF shapes into paths and draws them.

use std::collections::HashMap;

use rp_swf::{Cap, ColorTransform, Edge, Fill, Gradient, Join, Layer, Matrix, Point, Shape, Spread};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, RadialGradient, Shader, SpreadMode, Stroke, Transform,
};

/// Gradients are defined on a square reaching this far from its centre.
const GRADIENT_EXTENT: f32 = 16384.0;

pub struct Drawing {
    parts: Vec<Part>,
}

struct Part {
    path: Path,
    fill: Fill,
    /// Set for outlines, `None` for filled areas.
    stroke: Option<Stroke>,
}

impl Drawing {
    pub fn new(shape: &Shape) -> Self {
        let mut parts = Vec::new();
        for layer in &shape.layers {
            add_fills(layer, &mut parts);
            add_lines(layer, &mut parts);
        }
        Self { parts }
    }

    pub fn draw(&self, canvas: &mut Pixmap, view: Transform, color: ColorTransform) {
        let scale = (view.sx * view.sy - view.kx * view.ky).abs().sqrt();
        for part in &self.parts {
            let Some(shader) = shader(&part.fill, color) else { continue };
            let paint = Paint { shader, ..Paint::default() };
            match &part.stroke {
                None => canvas.fill_path(&part.path, &paint, FillRule::EvenOdd, view, None),
                Some(stroke) if scale > 0.0 => {
                    // Flash never draws a line thinner than one pixel.
                    let stroke = Stroke { width: stroke.width.max(1.0 / scale), ..stroke.clone() };
                    canvas.stroke_path(&part.path, &paint, &stroke, view, None);
                }
                Some(_) => {}
            }
        }
    }
}

pub fn transform(m: Matrix) -> Transform {
    Transform::from_row(m.a, m.b, m.c, m.d, m.tx, m.ty)
}

/// An edge separates two fills. For each fill, collect the edges around it
/// (flipping those that have it on the left) and join them into outlines.
fn add_fills(layer: &Layer, parts: &mut Vec<Part>) {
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
        if let Some(path) = join_edges(edges) {
            parts.push(Part { path, fill: fill.clone(), stroke: None });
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

fn add_lines(layer: &Layer, parts: &mut Vec<Part>) {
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
        parts.push(Part { path, fill: line.fill.clone(), stroke: Some(stroke) });
    }
}

fn add_edge(path: &mut PathBuilder, edge: &Edge) {
    let (x, y) = (edge.to.0 as f32, edge.to.1 as f32);
    match edge.control {
        Some((cx, cy)) => path.quad_to(cx as f32, cy as f32, x, y),
        None => path.line_to(x, y),
    }
}

/// `None` when there is nothing to draw.
fn shader(fill: &Fill, color: ColorTransform) -> Option<Shader<'static>> {
    match fill {
        Fill::Solid(solid) => Some(Shader::SolidColor(apply(color, *solid))),
        Fill::Gradient(gradient) => gradient_shader(gradient, color),
        Fill::Bitmap => None,
    }
}

fn gradient_shader(gradient: &Gradient, color: ColorTransform) -> Option<Shader<'static>> {
    let last = apply(color, gradient.stops.last()?.1);
    let mut stops: Vec<_> = gradient.stops.iter().map(|(at, c)| (*at, apply(color, *c))).collect();
    if gradient.linear_rgb {
        stops = blend_in_linear_light(&stops);
    }
    let stops = stops.into_iter().map(|(at, c)| GradientStop::new(at, c)).collect();
    let spread = match gradient.spread {
        Spread::Pad => SpreadMode::Pad,
        Spread::Reflect => SpreadMode::Reflect,
        Spread::Repeat => SpreadMode::Repeat,
    };
    let matrix = transform(gradient.matrix);
    let shader = if gradient.radial {
        let focus = gradient.focal_point.clamp(-0.98, 0.98) * GRADIENT_EXTENT;
        RadialGradient::new(
            (focus, 0.0).into(),
            0.0,
            (0.0, 0.0).into(),
            GRADIENT_EXTENT,
            stops,
            spread,
            matrix,
        )
    } else {
        LinearGradient::new(
            (-GRADIENT_EXTENT, 0.0).into(),
            (GRADIENT_EXTENT, 0.0).into(),
            stops,
            spread,
            matrix,
        )
    };
    // A gradient squashed to nothing shows its last colour.
    Some(shader.unwrap_or(Shader::SolidColor(last)))
}

/// The renderer only blends sRGB values, so follow the linear light curve by
/// adding stops along it.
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
