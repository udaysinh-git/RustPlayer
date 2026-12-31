//! flash.display.Graphics: drawing from scripts.

use std::cell::RefCell;
use std::sync::Arc;

use rp_avm2::builtins::{arg, array, int_arg, number_arg, text_arg};
use rp_avm2::{Kind, Res, Value, Vm};
use rp_swf::{Gradient, Matrix, Spread};
use tiny_skia::{LineCap, LineJoin, Path, PathBuilder, Stroke};

use crate::geom::read_matrix;
use crate::shapes::{Drawing, Paint, Part};
use crate::stage::{Id, host};

#[derive(Clone, Copy)]
enum Step {
    Move(f32, f32),
    Line(f32, f32),
    Curve(f32, f32, f32, f32),
}

/// What a script has drawn on one object, in twips.
#[derive(Default, Clone)]
pub struct Canvas {
    done: Vec<Part>,
    fill: Option<Paint>,
    outline: Vec<Step>,
    line: Option<(Stroke, Paint)>,
    /// Lines that belong on top of the fill in progress.
    lines: Vec<(Stroke, Paint, Vec<Step>)>,
    pen: (f32, f32),
    /// All of the above ready to draw, until something changes.
    ready: RefCell<Option<Arc<Drawing>>>,
}

impl Canvas {
    pub fn drawing(&self) -> Arc<Drawing> {
        let make = || {
            let mut parts = self.done.clone();
            self.pending(&mut parts);
            Arc::new(Drawing::from_parts(parts))
        };
        self.ready.borrow_mut().get_or_insert_with(make).clone()
    }

    fn pending(&self, parts: &mut Vec<Part>) {
        if let Some(fill) = &self.fill
            && let Some(path) = build(&self.outline, true)
        {
            parts.push(Part { path, fill: fill.clone(), stroke: None });
        }
        for (stroke, fill, steps) in &self.lines {
            if let Some(path) = build(steps, false) {
                parts.push(Part { path, fill: fill.clone(), stroke: Some(stroke.clone()) });
            }
        }
    }

    /// Finishes the current fill, if any.
    fn commit(&mut self) {
        let mut parts = std::mem::take(&mut self.done);
        self.pending(&mut parts);
        self.done = parts;
        self.fill = None;
        self.outline.clear();
        self.lines.clear();
        self.new_line();
    }

    fn new_line(&mut self) {
        if let Some((stroke, fill)) = &self.line {
            let start = vec![Step::Move(self.pen.0, self.pen.1)];
            self.lines.push((stroke.clone(), fill.clone(), start));
        }
    }

    fn begin_fill(&mut self, fill: Option<Paint>) {
        self.commit();
        self.fill = fill;
        self.outline.push(Step::Move(self.pen.0, self.pen.1));
    }

    fn set_line(&mut self, line: Option<(Stroke, Paint)>) {
        self.line = line;
        if self.fill.is_none() { self.commit() } else { self.new_line() }
    }

    fn step(&mut self, step: Step) {
        self.pen = match step {
            Step::Move(x, y) | Step::Line(x, y) | Step::Curve(_, _, x, y) => (x, y),
        };
        if self.fill.is_some() {
            self.outline.push(step);
        }
        if self.line.is_some()
            && let Some((_, _, steps)) = self.lines.last_mut()
        {
            steps.push(step);
        }
    }

    fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32) {
        self.step(Step::Move(cx + rx, cy));
        self.arc(cx, cy, rx, ry, 0.0, 8);
    }

    /// Draws eighths of an ellipse, clockwise from an angle.
    fn arc(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, from: f32, eighths: usize) {
        let step = std::f32::consts::FRAC_PI_4;
        let reach = 1.0 / (step / 2.0).cos();
        for i in 0..eighths {
            let (middle, end) = (from + step * (i as f32 + 0.5), from + step * (i as f32 + 1.0));
            self.step(Step::Curve(
                cx + rx * reach * middle.cos(),
                cy + ry * reach * middle.sin(),
                cx + rx * end.cos(),
                cy + ry * end.sin(),
            ));
        }
    }

    fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, corners: [(f32, f32); 4]) {
        // Top left, top right, bottom right, bottom left.
        let quarter = std::f32::consts::FRAC_PI_2;
        let [tl, tr, br, bl] = corners.map(|(rx, ry)| (rx.min(w / 2.0), ry.min(h / 2.0)));
        self.step(Step::Move(x + w, y + h - br.1));
        self.arc(x + w - br.0, y + h - br.1, br.0, br.1, 0.0, 2);
        self.step(Step::Line(x + bl.0, y + h));
        self.arc(x + bl.0, y + h - bl.1, bl.0, bl.1, quarter, 2);
        self.step(Step::Line(x, y + tl.1));
        self.arc(x + tl.0, y + tl.1, tl.0, tl.1, quarter * 2.0, 2);
        self.step(Step::Line(x + w - tr.0, y));
        self.arc(x + w - tr.0, y + tr.1, tr.0, tr.1, quarter * 3.0, 2);
        self.step(Step::Line(x + w, y + h - br.1));
    }
}

fn build(steps: &[Step], close: bool) -> Option<Path> {
    let mut path = PathBuilder::new();
    for (index, step) in steps.iter().enumerate() {
        match *step {
            Step::Move(x, y) => {
                // Skip moves that nothing is drawn from.
                if matches!(steps.get(index + 1), None | Some(Step::Move(..))) {
                    continue;
                }
                if close {
                    path.close();
                }
                path.move_to(x, y);
            }
            Step::Line(x, y) => path.line_to(x, y),
            Step::Curve(cx, cy, x, y) => path.quad_to(cx, cy, x, y),
        }
    }
    if close {
        path.close();
    }
    path.finish()
}

fn owner(vm: &Vm, this: &Value) -> Option<Id> {
    let owner = vm.get(this.object()?).slots.first()?.object()?;
    match vm.get(owner).native {
        rp_avm2::Native::Host(id) => Some(id),
        _ => None,
    }
}

fn edit(vm: &mut Vm, this: &Value, change: impl FnOnce(&mut Canvas)) -> Res<Value> {
    if let Some(id) = owner(vm, this) {
        let canvas = host(vm).node_mut(id).graphics.get_or_insert_default();
        canvas.ready.take();
        change(canvas);
    }
    Ok(Value::Undefined)
}

/// Reads numbers given in pixels as twips.
fn twips<const N: usize>(vm: &mut Vm, args: &[Value]) -> Res<[f32; N]> {
    let mut out = [0.0; N];
    for (index, value) in out.iter_mut().enumerate() {
        let n = number_arg(vm, args, index, 0.0)?;
        // Keep far away points where the renderer can still handle them.
        *value = if n.is_nan() { 0.0 } else { (n * 20.0).clamp(-1.0e8, 1.0e8) as f32 };
    }
    Ok(out)
}

pub fn color(rgb: u32, alpha: f64) -> [u8; 4] {
    let alpha = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
    [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, alpha]
}

fn color_args(vm: &mut Vm, args: &[Value], at: usize) -> Res<[u8; 4]> {
    let rgb = int_arg(vm, args, at, 0)? as u32;
    Ok(color(rgb, number_arg(vm, args, at + 1, 1.0)?))
}

/// Arguments of beginGradientFill and lineGradientStyle.
fn gradient(vm: &mut Vm, args: &[Value]) -> Res<Paint> {
    let kind = text_arg(vm, args, 0)?;
    let mut lists = [Vec::new(), Vec::new(), Vec::new()];
    for (index, list) in lists.iter_mut().enumerate() {
        for value in array::items(vm, &arg(args, index + 1)).unwrap_or_default() {
            list.push(vm.to_number(&value)?);
        }
    }
    let [colors, alphas, ratios] = lists;
    let matrix = match arg(args, 4) {
        Value::Object(o) => read_matrix(vm, &Value::Object(o)),
        _ => Matrix { a: 0.1220703, d: 0.1220703, ..Matrix::default() },
    };
    let spread = match args.get(5) {
        Some(v) if !v.is_nothing() => vm.to_str(v)?.to_string(),
        _ => String::new(),
    };
    let method = match args.get(6) {
        Some(v) if !v.is_nothing() => vm.to_str(v)?.to_string(),
        _ => String::new(),
    };
    let stops: Vec<_> = colors
        .iter()
        .zip(&alphas)
        .zip(&ratios)
        .take(16)
        .map(|((c, a), r)| ((*r / 255.0).clamp(0.0, 1.0) as f32, color(*c as u32, *a)))
        .collect();
    if stops.is_empty() {
        return Ok(Paint::Solid([0; 4]));
    }
    Ok(Paint::Gradient(Gradient {
        matrix,
        radial: &*kind == "radial",
        focal_point: number_arg(vm, args, 7, 0.0)? as f32,
        spread: match spread.as_str() {
            "reflect" => Spread::Reflect,
            "repeat" => Spread::Repeat,
            _ => Spread::Pad,
        },
        linear_rgb: method == "linearRGB",
        stops,
    }))
}

fn bitmap_fill(vm: &mut Vm, args: &[Value]) -> Res<Option<Paint>> {
    let Some(picture) = crate::bitmap::picture_of(vm, &arg(args, 0)) else {
        return Err(vm.type_error(2007, "Parameter bitmap must be non-null."));
    };
    let place = match arg(args, 1) {
        Value::Object(o) => read_matrix(vm, &Value::Object(o)),
        _ => Matrix::default(),
    };
    // Everything here is in twips, bitmaps are in pixels.
    let scale = Matrix { a: 20.0, d: 20.0, ..Matrix::default() };
    Ok(Some(Paint::Bitmap {
        picture,
        matrix: crate::geom::concat(place, scale),
        repeat: args.get(2).is_none_or(Value::to_bool),
        smooth: arg(args, 3).to_bool(),
    }))
}

fn draw_triangles(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let numbers = |vm: &mut Vm, value: &Value| -> Res<Vec<f64>> {
        let items = array::items(vm, value).unwrap_or_default();
        items.iter().map(|v| vm.to_number(v)).collect()
    };
    let points = numbers(vm, &arg(args, 0))?;
    let indices = numbers(vm, &arg(args, 1))?;
    let uv = numbers(vm, &arg(args, 2))?;
    let points: Vec<(f32, f32)> = points
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[x, y]| ((x * 20.0) as f32, (y * 20.0) as f32))
        .collect();
    let indices: Vec<usize> = if indices.is_empty() {
        (0..points.len()).collect()
    } else {
        indices.iter().map(|i| *i as usize).collect()
    };
    let step = if points.is_empty() { 2 } else { (uv.len() / points.len()).max(2) };
    edit(vm, this, |c| {
        let fill = c.fill.clone();
        for corner in indices.as_chunks::<3>().0 {
            let [Some(a), Some(b), Some(d)] = corner.map(|i| points.get(i).copied()) else { continue };
            // Textured triangles each stretch the bitmap in their own way.
            if let Some(Paint::Bitmap { picture, repeat, smooth, .. }) = &fill
                && let [Some(ta), Some(tb), Some(td)] =
                    corner.map(|i| Some((*uv.get(i * step)?, *uv.get(i * step + 1)?)))
            {
                let (w, h) = {
                    let surface = picture.borrow();
                    (surface.pixels.width() as f64, surface.pixels.height() as f64)
                };
                let (ux, uy) = ((tb.0 - ta.0) * w, (tb.1 - ta.1) * h);
                let (vx, vy) = ((td.0 - ta.0) * w, (td.1 - ta.1) * h);
                let det = ux * vy - vx * uy;
                if det.abs() > 1e-9 {
                    let (bx, by) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
                    let (dx, dy) = ((d.0 - a.0) as f64, (d.1 - a.1) as f64);
                    let ma = (bx * vy - dx * uy) / det;
                    let mc = (dx * ux - bx * vx) / det;
                    let mb = (by * vy - dy * uy) / det;
                    let md = (dy * ux - by * vx) / det;
                    let matrix = Matrix {
                        a: ma as f32,
                        b: mb as f32,
                        c: mc as f32,
                        d: md as f32,
                        tx: (a.0 as f64 - ma * ta.0 * w - mc * ta.1 * h) as f32,
                        ty: (a.1 as f64 - mb * ta.0 * w - md * ta.1 * h) as f32,
                    };
                    c.begin_fill(Some(Paint::Bitmap {
                        picture: picture.clone(),
                        matrix,
                        repeat: *repeat,
                        smooth: *smooth,
                    }));
                }
            } else if fill.is_some() {
                // Overlapping triangles must not cancel each other out.
                c.begin_fill(fill.clone());
            }
            c.step(Step::Move(a.0, a.1));
            for (x, y) in [b, d, a] {
                c.step(Step::Line(x, y));
            }
        }
    })
}

fn line_style(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let width = number_arg(vm, args, 0, f64::NAN)?;
    if width.is_nan() {
        return edit(vm, this, |c| c.set_line(None));
    }
    let color = color_args(vm, args, 1)?;
    let word = |vm: &mut Vm, index: usize| match args.get(index) {
        Some(v) if !v.is_nothing() => vm.to_str(v).map(|s| s.to_string()),
        _ => Ok(String::new()),
    };
    let caps = word(vm, 5)?;
    let joints = word(vm, 6)?;
    let stroke = Stroke {
        width: (width.clamp(0.0, 255.0) * 20.0) as f32,
        miter_limit: number_arg(vm, args, 7, 3.0)?.max(1.0) as f32,
        line_cap: match caps.as_str() {
            "none" => LineCap::Butt,
            "square" => LineCap::Square,
            _ => LineCap::Round,
        },
        line_join: match joints.as_str() {
            "miter" => LineJoin::Miter,
            "bevel" => LineJoin::Bevel,
            _ => LineJoin::Round,
        },
        dash: None,
    };
    edit(vm, this, |c| c.set_line(Some((stroke, Paint::Solid(color)))))
}

fn draw_path(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let numbers = |vm: &mut Vm, value: &Value| -> Res<Vec<f64>> {
        let items = array::items(vm, value).unwrap_or_default();
        items.iter().map(|v| vm.to_number(v)).collect()
    };
    let commands = numbers(vm, &arg(args, 0))?;
    let data = numbers(vm, &arg(args, 1))?;
    let mut data = data.into_iter().map(|n| (n * 20.0) as f32);
    let mut steps = Vec::new();
    for command in commands {
        let mut take = || data.next();
        let step = match command as i32 {
            1 => take().zip(take()).map(|(x, y)| Step::Move(x, y)),
            2 => take().zip(take()).map(|(x, y)| Step::Line(x, y)),
            3 => {
                let control = take().zip(take());
                control.zip(take().zip(take())).map(|((a, b), (x, y))| Step::Curve(a, b, x, y))
            }
            4 | 5 => {
                take().zip(take());
                let wide = |x, y| if command == 4.0 { Step::Move(x, y) } else { Step::Line(x, y) };
                take().zip(take()).map(|(x, y)| wide(x, y))
            }
            _ => continue,
        };
        let Some(step) = step else { break };
        steps.push(step);
    }
    edit(vm, this, |c| steps.into_iter().for_each(|s| c.step(s)))
}

pub fn register(vm: &mut Vm) {
    vm.define("flash.display", "Graphics", "Object")
        .is_final()
        .slot("\0owner", Value::Null, Kind::Any)
        .method("clear", |vm, this, _| edit(vm, this, |c| *c = Canvas::default()))
        .method("beginFill", |vm, this, args| {
            let color = color_args(vm, args, 0)?;
            edit(vm, this, |c| c.begin_fill(Some(Paint::Solid(color))))
        })
        .method("beginGradientFill", |vm, this, args| {
            let fill = gradient(vm, args)?;
            edit(vm, this, |c| c.begin_fill(Some(fill)))
        })
        .method("beginBitmapFill", |vm, this, args| {
            let fill = bitmap_fill(vm, args)?;
            edit(vm, this, |c| c.begin_fill(fill))
        })
        .method("lineBitmapStyle", |vm, this, args| {
            let fill = bitmap_fill(vm, args)?;
            edit(vm, this, |c| {
                if let (Some((stroke, _)), Some(fill)) = (c.line.clone(), fill) {
                    c.set_line(Some((stroke, fill)));
                }
            })
        })
        .method("drawTriangles", draw_triangles)
        .method("endFill", |vm, this, _| edit(vm, this, Canvas::commit))
        .method("lineStyle", line_style)
        .method("lineGradientStyle", |vm, this, args| {
            let fill = gradient(vm, args)?;
            edit(vm, this, |c| {
                if let Some((stroke, _)) = c.line.clone() {
                    c.set_line(Some((stroke, fill)));
                }
            })
        })
        .method("moveTo", |vm, this, args| {
            let [x, y] = twips(vm, args)?;
            edit(vm, this, |c| c.step(Step::Move(x, y)))
        })
        .method("lineTo", |vm, this, args| {
            let [x, y] = twips(vm, args)?;
            edit(vm, this, |c| c.step(Step::Line(x, y)))
        })
        .method("curveTo", |vm, this, args| {
            let [a, b, x, y] = twips(vm, args)?;
            edit(vm, this, |c| c.step(Step::Curve(a, b, x, y)))
        })
        .method("cubicCurveTo", |vm, this, args| {
            let [ax, ay, bx, by, x, y] = twips(vm, args)?;
            edit(vm, this, |c| {
                let (px, py) = c.pen;
                let at = |t: f32, p: f32, a: f32, b: f32, q: f32| {
                    let u = 1.0 - t;
                    u * u * u * p + 3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t * q
                };
                for i in 1..=16 {
                    let t = i as f32 / 16.0;
                    c.step(Step::Line(at(t, px, ax, bx, x), at(t, py, ay, by, y)));
                }
            })
        })
        .method("drawRect", |vm, this, args| {
            let [x, y, w, h] = twips(vm, args)?;
            edit(vm, this, |c| {
                c.step(Step::Move(x, y));
                for (x, y) in [(x + w, y), (x + w, y + h), (x, y + h), (x, y)] {
                    c.step(Step::Line(x, y));
                }
            })
        })
        .method("drawRoundRect", |vm, this, args| {
            let [x, y, w, h, ew, eh] = twips(vm, args)?;
            let eh = if args.len() < 6 || arg(args, 5).is_nothing() { ew } else { eh };
            edit(vm, this, |c| c.round_rect(x, y, w, h, [(ew / 2.0, eh / 2.0); 4]))
        })
        .method("drawRoundRectComplex", |vm, this, args| {
            let [x, y, w, h, tl, tr, bl, br] = twips(vm, args)?;
            edit(vm, this, |c| c.round_rect(x, y, w, h, [tl, tr, br, bl].map(|r| (r, r))))
        })
        .method("drawCircle", |vm, this, args| {
            let [x, y, r] = twips(vm, args)?;
            edit(vm, this, |c| c.ellipse(x, y, r, r))
        })
        .method("drawEllipse", |vm, this, args| {
            let [x, y, w, h] = twips(vm, args)?;
            edit(vm, this, |c| c.ellipse(x + w / 2.0, y + h / 2.0, w / 2.0, h / 2.0))
        })
        .method("drawPath", draw_path)
        .method("copyFrom", |vm, this, args| {
            let from = owner(vm, &arg(args, 0));
            let copy = from.and_then(|id| host(vm).node(id).graphics.clone()).unwrap_or_default();
            edit(vm, this, |c| *c = *copy)
        })
        .build();
}
