//! Drawings, and the text files that they are kept in.
//!
//! Each figure starts with a line `shape`. Then come its colours and a path in
//! the letters that SVG uses:
//!
//! ```text
//! RustPlayer drawing 1
//!
//! shape
//! fill #5CE1A5
//! line 2 #10182B
//! M 0 -20 L 16 20 Q 0 10 -16 20 Z
//! ```

use std::fmt::Write;

use rp_swf::{Cap, Edge, Fill, Join, Layer, Line, Point, Rect, Shape};

/// Ends the names of files with drawings.
pub const EXTENSION: &str = "rpart";
const TITLE: &str = "RustPlayer drawing 1";
/// Furthest from the middle that something can be, in pixels.
const FARTHEST: f32 = 20_000.0;
const WIDEST: f32 = 1000.0;
const TWIPS: f32 = 20.0;

/// In pixels, with y pointing down.
pub type Spot = (f32, f32);
/// Red, green, blue, alpha.
pub type Color = [u8; 4];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Move(Spot),
    Line(Spot),
    /// Bends towards the first spot and ends at the second.
    Curve(Spot, Spot),
    /// Goes back to where the last `Move` led.
    Close,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Figure {
    pub steps: Vec<Step>,
    pub fill: Option<Color>,
    /// Width in pixels, and colour.
    pub line: Option<(f32, Color)>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Drawing {
    /// Later ones are in front.
    pub figures: Vec<Figure>,
}

/// Left, top, right and bottom.
pub type Bounds = [f32; 4];

fn between(a: Spot, b: Spot, t: f32) -> Spot {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

pub fn distance(a: Spot, b: Spot) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// How far a spot is from a straight line between two others.
fn distance_to_line(spot: Spot, a: Spot, b: Spot) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 { ((spot.0 - a.0) * dx + (spot.1 - a.1) * dy) / length } else { 0.0 };
    distance(spot, between(a, b, t.clamp(0.0, 1.0)))
}

impl Figure {
    pub fn rectangle(a: Spot, b: Spot) -> Self {
        let steps = vec![Step::Move(a), Step::Line((b.0, a.1)), Step::Line(b), Step::Line((a.0, b.1)), Step::Close];
        Self { steps, ..Self::default() }
    }

    pub fn oval(a: Spot, b: Spot) -> Self {
        let middle = between(a, b, 0.5);
        let (rx, ry) = ((b.0 - a.0) / 2.0, (b.1 - a.1) / 2.0);
        let at = |eighth: f32, reach: f32| {
            let (sin, cos) = (eighth * std::f32::consts::FRAC_PI_4).sin_cos();
            (middle.0 + rx * reach * cos, middle.1 + ry * reach * sin)
        };
        // Where the lines that touch the oval at both ends of a curve meet.
        let reach = 1.0 / std::f32::consts::FRAC_PI_8.cos();
        let mut steps = vec![Step::Move(at(0.0, 1.0))];
        for part in 0..8 {
            let end = if part == 7 { at(0.0, 1.0) } else { at(part as f32 + 1.0, 1.0) };
            steps.push(Step::Curve(at(part as f32 + 0.5, reach), end));
        }
        steps.push(Step::Close);
        Self { steps, ..Self::default() }
    }

    /// A smooth line along what a hand drew. Spots closer than `tolerance` to it
    /// are left out. It closes if both ends are within `gap`.
    pub fn freehand(spots: &[Spot], tolerance: f32, gap: f32) -> Self {
        let kept = simplify(spots, tolerance);
        let (Some(first), Some(last)) = (kept.first(), kept.last()) else { return Self::default() };
        let mut steps = vec![Step::Move(*first)];
        for pair in kept.windows(2).skip(1) {
            steps.push(Step::Curve(pair[0], between(pair[0], pair[1], 0.5)));
        }
        let is_closed = kept.len() > 3 && distance(*first, *last) <= gap;
        steps.push(Step::Line(if is_closed { *first } else { *last }));
        if is_closed {
            steps.push(Step::Close);
        }
        Self { steps, ..Self::default() }
    }

    pub fn is_closed(&self) -> bool {
        self.steps.last() == Some(&Step::Close)
    }

    /// Every spot that shapes it, in the order of the steps.
    pub fn spots(&self) -> Vec<Spot> {
        let mut out = Vec::new();
        for step in &self.steps {
            match *step {
                Step::Move(to) | Step::Line(to) => out.push(to),
                Step::Curve(control, to) => out.extend([control, to]),
                Step::Close => {}
            }
        }
        out
    }

    /// Changes the spot with this number in `spots`.
    pub fn change(&mut self, mut change: impl FnMut(usize, Spot) -> Spot) {
        let mut number = 0;
        let mut next = |spot: &mut Spot| {
            let (x, y) = change(number, *spot);
            *spot = (x.clamp(-FARTHEST, FARTHEST), y.clamp(-FARTHEST, FARTHEST));
            number += 1;
        };
        for step in &mut self.steps {
            match step {
                Step::Move(to) | Step::Line(to) => next(to),
                Step::Curve(control, to) => {
                    next(control);
                    next(to);
                }
                Step::Close => {}
            }
        }
    }

    /// Straight lines that follow it closely, one list for each part.
    fn outline(&self) -> Vec<Vec<Spot>> {
        let mut out: Vec<Vec<Spot>> = Vec::new();
        for step in &self.steps {
            let start = out.last().and_then(|part| part.first()).copied().unwrap_or_default();
            let from = out.last().and_then(|part| part.last()).copied().unwrap_or_default();
            if let Step::Move(to) = step {
                out.push(vec![*to]);
                continue;
            }
            if out.is_empty() {
                out.push(vec![from]);
            }
            let Some(part) = out.last_mut() else { continue };
            match *step {
                Step::Curve(control, to) => part.extend((1..=12).map(|n| {
                    let t = n as f32 / 12.0;
                    between(between(from, control, t), between(control, to, t), t)
                })),
                Step::Line(to) => part.push(to),
                Step::Close => part.push(start),
                Step::Move(_) => {}
            }
        }
        out
    }

    /// The area it covers, without the width of its line.
    pub fn bounds(&self) -> Option<Bounds> {
        let spots = self.outline().concat();
        let first = *spots.first()?;
        Some(spots.iter().fold([first.0, first.1, first.0, first.1], |b, s| {
            [b[0].min(s.0), b[1].min(s.1), b[2].max(s.0), b[3].max(s.1)]
        }))
    }

    /// True if a spot is on it, or at most `slack` away from its line.
    pub fn is_at(&self, spot: Spot, slack: f32) -> bool {
        let outline = self.outline();
        let reach = self.line.map_or(0.0, |(width, _)| width / 2.0).max(slack);
        let is_near = |part: &Vec<Spot>| part.windows(2).any(|pair| distance_to_line(spot, pair[0], pair[1]) <= reach);
        if self.line.is_some() && outline.iter().any(is_near) {
            return true;
        }
        // Count the edges to its right.
        let crosses = |a: Spot, b: Spot| {
            (a.1 > spot.1) != (b.1 > spot.1) && spot.0 < (b.0 - a.0) * (spot.1 - a.1) / (b.1 - a.1) + a.0
        };
        let count = |part: &Vec<Spot>| (0..part.len()).filter(|i| crosses(part[*i], part[(i + 1) % part.len()])).count();
        self.fill.is_some() && outline.iter().map(count).sum::<usize>() % 2 == 1
    }

    fn layer(&self) -> Layer {
        let twips = |spot: Spot| ((spot.0 * TWIPS).round() as i32, (spot.1 * TWIPS).round() as i32);
        let fill = self.fill.is_some() as usize;
        let line = self.line.is_some() as usize;
        let mut edges: Vec<Edge> = Vec::new();
        let (mut start, mut pen): (Point, Point) = ((0, 0), (0, 0));
        let edge = |from, control, to, line| Edge { from, control, to, fill_left: 0, fill_right: fill, line };
        for step in &self.steps {
            match *step {
                Step::Move(to) => {
                    // The fill has to end where it started, even if the line does not.
                    if pen != start && fill == 1 {
                        edges.push(edge(pen, None, start, 0));
                    }
                    (start, pen) = (twips(to), twips(to));
                }
                Step::Line(to) => {
                    edges.push(edge(pen, None, twips(to), line));
                    pen = twips(to);
                }
                Step::Curve(control, to) => {
                    edges.push(edge(pen, Some(twips(control)), twips(to), line));
                    pen = twips(to);
                }
                Step::Close => {
                    if pen != start {
                        edges.push(edge(pen, None, start, line));
                    }
                    pen = start;
                }
            }
        }
        if pen != start && fill == 1 {
            edges.push(edge(pen, None, start, 0));
        }
        let width = |width: f32| (width.clamp(0.0, WIDEST) * TWIPS).round() as u16;
        Layer {
            fills: self.fill.map(Fill::Solid).into_iter().collect(),
            lines: self
                .line
                .map(|(w, color)| Line { width: width(w), fill: Fill::Solid(color), cap: Cap::Round, join: Join::Round })
                .into_iter()
                .collect(),
            edges,
        }
    }
}

/// Leaves out spots that hardly change a line.
fn simplify(spots: &[Spot], tolerance: f32) -> Vec<Spot> {
    let [first, .., last] = spots else { return spots.to_vec() };
    let mut keep = vec![false; spots.len()];
    keep[0] = true;
    keep[spots.len() - 1] = true;
    let mut waiting = vec![(0, spots.len() - 1, *first, *last)];
    while let Some((from, to, a, b)) = waiting.pop() {
        let far = (from + 1..to).map(|i| (i, distance_to_line(spots[i], a, b)));
        let Some((at, most)) = far.max_by(|x, y| x.1.total_cmp(&y.1)) else { continue };
        if most > tolerance {
            keep[at] = true;
            waiting.extend([(from, at, a, spots[at]), (at, to, spots[at], b)]);
        }
    }
    spots.iter().zip(keep).filter(|(_, keep)| *keep).map(|(spot, _)| *spot).collect()
}

fn write_number(out: &mut String, n: f32) {
    // Flash knows twentieths of a pixel, so no digits are lost.
    let n = (n as f64 * 20.0).round() / 20.0 + 0.0;
    let _ = write!(out, " {n}");
}

fn write_color(out: &mut String, [r, g, b, a]: Color) {
    let _ = write!(out, " #{r:02X}{g:02X}{b:02X}");
    if a != 255 {
        let _ = write!(out, "{a:02X}");
    }
}

fn read_color(text: &str) -> Option<Color> {
    let digits = text.strip_prefix('#').filter(|d| d.is_ascii())?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some((value << 8 | 0xFF).to_be_bytes()),
        8 => Some(value.to_be_bytes()),
        _ => None,
    }
}

fn read_path(words: &mut dyn Iterator<Item = &str>, steps: &mut Vec<Step>) -> Option<()> {
    while let Some(word) = words.next() {
        let mut spot = || {
            let mut number = || words.next()?.parse::<f32>().ok().filter(|n| n.abs() <= FARTHEST);
            Some((number()?, number()?))
        };
        let step = match word {
            "M" => Step::Move(spot()?),
            "L" => Step::Line(spot()?),
            "Q" => Step::Curve(spot()?, spot()?),
            "Z" => Step::Close,
            _ => return None,
        };
        if steps.is_empty() && !matches!(step, Step::Move(_)) {
            return None;
        }
        steps.push(step);
    }
    Some(())
}

impl Drawing {
    /// Reads a file. An error comes with the number of its line, from 1.
    pub fn read(text: &str) -> Result<Self, (usize, String)> {
        let mut lines = text.lines().enumerate().map(|(index, line)| (index + 1, line.trim()));
        let title = lines.find(|(_, line)| !line.is_empty());
        if title.is_none_or(|(_, line)| line != TITLE) {
            return Err((1, format!("a drawing starts with '{TITLE}'")));
        }
        let mut out = Self::default();
        for (number, line) in lines {
            let mut words = line.split_whitespace();
            let Some(first) = words.next() else { continue };
            if first == "shape" {
                out.figures.push(Figure::default());
                continue;
            }
            let Some(figure) = out.figures.last_mut() else {
                return Err((number, "expected 'shape'".into()));
            };
            let is_right = match first {
                "fill" => {
                    figure.fill = words.next().and_then(read_color);
                    figure.fill.is_some() && words.next().is_none()
                }
                "line" => {
                    let width = words.next().and_then(|w| w.parse().ok()).filter(|w| (0.0..=WIDEST).contains(w));
                    figure.line = width.zip(words.next().and_then(read_color));
                    figure.line.is_some() && words.next().is_none()
                }
                _ => read_path(&mut line.split_whitespace(), &mut figure.steps).is_some(),
            };
            if !is_right {
                return Err((number, format!("'{line}' is not part of a drawing")));
            }
        }
        Ok(out)
    }

    pub fn write(&self) -> String {
        let mut out = format!("{TITLE}\n");
        for figure in &self.figures {
            out.push_str("\nshape\n");
            if let Some(color) = figure.fill {
                out.push_str("fill");
                write_color(&mut out, color);
                out.push('\n');
            }
            if let Some((width, color)) = figure.line {
                out.push_str("line");
                write_number(&mut out, width);
                write_color(&mut out, color);
                out.push('\n');
            }
            for (index, step) in figure.steps.iter().enumerate() {
                // Lines of a readable length, which are also easier to compare.
                if index > 0 {
                    out.push(if index % 8 == 0 { '\n' } else { ' ' });
                }
                let (letter, spots) = match *step {
                    Step::Move(to) => ('M', vec![to]),
                    Step::Line(to) => ('L', vec![to]),
                    Step::Curve(control, to) => ('Q', vec![control, to]),
                    Step::Close => ('Z', Vec::new()),
                };
                out.push(letter);
                for (x, y) in spots {
                    write_number(&mut out, x);
                    write_number(&mut out, y);
                }
            }
            out.push('\n');
        }
        out
    }

    /// The figure in front of all others at a spot.
    pub fn figure_at(&self, spot: Spot, slack: f32) -> Option<usize> {
        self.figures.iter().rposition(|f| f.is_at(spot, slack))
    }

    pub fn shape(&self) -> Shape {
        let mut all: Option<Bounds> = None;
        for figure in &self.figures {
            let Some(b) = figure.bounds() else { continue };
            let edge = figure.line.map_or(0.0, |(width, _)| width / 2.0);
            let b = [b[0] - edge, b[1] - edge, b[2] + edge, b[3] + edge];
            all = Some(all.map_or(b, |a| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]));
        }
        let b = all.unwrap_or_default().map(|n| (n * TWIPS).round() as i32);
        Shape {
            bounds: Rect { x_min: b[0], y_min: b[1], x_max: b[2], y_max: b[3] },
            layers: self.figures.iter().map(Figure::layer).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = [255, 0, 0, 255];

    fn sample() -> Drawing {
        let mut wheel = Figure::oval((-10.0, -20.0), (30.0, 20.0));
        wheel.fill = Some(RED);
        let mut path = Figure::freehand(&[(0.0, 0.0), (5.0, 0.01), (10.0, 0.0), (10.0, 12.5)], 0.5, 1.0);
        path.line = Some((2.5, [1, 2, 3, 128]));
        Drawing { figures: vec![wheel, path] }
    }

    #[test]
    fn files_come_back_the_same() {
        let text = sample().write();
        let read = Drawing::read(&text).unwrap();
        assert_eq!(read.write(), text);
        assert_eq!((read.figures.len(), read.figures[1].line), (2, Some((2.5, [1, 2, 3, 128]))));
        assert_eq!(read.figures[1].steps, sample().figures[1].steps);
        assert!(text.contains("fill #FF0000\n") && text.contains("line 2.5 #01020380\nM 0 0 "), "{text}");
        assert_eq!(Drawing::read(&Drawing::default().write()), Ok(Drawing::default()));
    }

    #[test]
    fn mistakes_have_a_line() {
        let fails = |rest: &str| Drawing::read(&format!("{TITLE}\n{rest}")).unwrap_err().0;
        assert_eq!(Drawing::read("shape").unwrap_err().0, 1);
        assert_eq!(fails("fill #FF0000"), 2);
        assert_eq!(fails("shape\nfill red"), 3);
        assert_eq!(fails("shape\nL 1 1"), 3);
        assert_eq!(fails("shape\n\nM 1 1 L 2"), 4);
        assert_eq!(fails("shape\nM 1 1e9"), 3);
        assert_eq!(fails("shape\nM 1 NaN"), 3);
        assert_eq!(fails("shape\nline -1 #000000"), 3);
    }

    #[test]
    fn figures_are_found() {
        let drawing = sample();
        assert_eq!(drawing.figure_at((10.0, -19.0), 0.0), Some(0));
        assert_eq!(drawing.figure_at((-9.0, -19.0), 0.0), None, "corners of an oval are empty");
        assert_eq!(drawing.figure_at((5.0, 1.0), 0.0), Some(1), "lines have a width");
        assert_eq!(drawing.figure_at((12.0, 15.0), 5.0), Some(1));
        let bounds = drawing.figures[0].bounds().unwrap();
        for (is, should) in bounds.into_iter().zip([-10.0f32, -20.0, 30.0, 20.0]) {
            assert!((is - should).abs() < 0.1, "{bounds:?}");
        }
    }

    #[test]
    fn shapes_are_closed() {
        let mut open = Figure { steps: vec![Step::Move((1.0, 1.0)), Step::Line((2.0, 1.0)), Step::Line((2.0, 3.0))], ..Figure::default() };
        open.line = Some((1.0, RED));
        assert_eq!(open.layer().edges.len(), 2);
        open.fill = Some(RED);
        let edges = open.layer().edges;
        assert_eq!((edges.len(), edges[2].to, edges[2].line), (3, (20, 20), 0));
        let shape = Drawing { figures: vec![open] }.shape();
        assert_eq!((shape.bounds.x_min, shape.bounds.y_max), (10, 70));
    }

    #[test]
    fn hands_draw_smooth_lines() {
        let circle: Vec<Spot> = (0..=100).map(|n| (n as f32 * 0.0628).sin_cos()).map(|(s, c)| (c * 50.0, s * 50.0)).collect();
        let figure = Figure::freehand(&circle, 0.5, 5.0);
        assert!(figure.is_closed() && figure.steps.len() < 30, "{}", figure.steps.len());
        assert!(Figure::freehand(&[], 1.0, 1.0).steps.is_empty());
        let mut line = Figure::rectangle((0.0, 0.0), (10.0, 10.0));
        line.change(|number, (x, y)| if number == 2 { (99.0, 1e9) } else { (x, y) });
        assert_eq!(line.spots()[2], (99.0, FARTHEST));
    }
}
