//! Drawing in two steps. First the script thread lists what to draw. Then any
//! number of threads paint that list, at any size, while scripts go on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;

use rp_core::{Fit, meter};
use rp_swf::{ColorTransform, Filter, Matrix};
use tiny_skia::{
    BlendMode, Color, FillRule, Mask, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Rect,
    Transform,
};

use crate::bitmap::{self, Look};
use crate::filters::{self, Painted};
use crate::raster::{self, Outline, Source};
use crate::shapes::{self, Drawing, Part, Prepared};
use crate::stage::{Id, Kind, Player};
use crate::{TWIPS, field, geom};

/// Deeply nested objects need more stack than threads usually get.
const STACK: usize = 64 * 1024 * 1024;

/// Everything on stage at one moment.
pub struct Scene {
    size: (usize, usize),
    background: [u8; 4],
    list: List,
}

/// Views in here lead to pixels of the stage at its own size.
#[derive(Default)]
struct List {
    steps: Vec<Step>,
    masks: Vec<Area>,
    /// Number of layers in it, at any depth.
    layers: usize,
}

enum Step {
    Drawing {
        drawing: Arc<Drawing>,
        looks: Vec<Option<Look>>,
        /// Made by the first thread that needs it, for the place it is needed at.
        prepared: OnceLock<(Transform, Prepared)>,
        view: Transform,
        color: ColorTransform,
        mask: Option<usize>,
    },
    Picture {
        look: Look,
        smooth: bool,
        view: Transform,
        color: ColorTransform,
        mask: Option<usize>,
    },
    Layer(Box<Layer>),
}

/// Objects drawn on a layer of their own first, for filters and blending.
struct Layer {
    number: usize,
    steps: Vec<Step>,
    /// Left, top, right and bottom without what filters add.
    bounds: [f32; 4],
    filters: Vec<Filter>,
    kept: Arc<Mutex<Option<Box<Painted>>>>,
    color: ColorTransform,
    mode: BlendMode,
    mask: Option<usize>,
}

/// What a mask lets through.
struct Area {
    outer: Option<usize>,
    shapes: Vec<(Arc<Drawing>, Transform)>,
    soft: bool,
}

impl Scene {
    pub fn new(player: &Player, size: (usize, usize), view: Transform) -> Self {
        let mut recorder = Recorder { player, list: List::default() };
        recorder.draw(player.stage, view, ColorTransform::default(), None);
        Self { size, background: player.background, list: recorder.list }
    }

    /// Paints some whole rows of the output, starting with row `top`.
    fn paint_rows(&self, painter: &Painter, fit: Fit, width: usize, top: usize, out: &mut [u32]) {
        out.fill(0);
        let from = top.max(fit.top);
        let to = (top + out.len() / width).min(fit.top + fit.height);
        if from >= to {
            return;
        }
        let Some(mut pixels) = Pixmap::new(fit.width as u32, (to - from) as u32) else { return };
        let [r, g, b, _] = self.background;
        pixels.fill(Color::from_rgba8(r, g, b, 255));
        let mut canvas = Canvas {
            pixels: pixels.as_mut(),
            left: 0.0,
            top: (from - fit.top) as f32,
            whole: [0.0, 0.0, fit.width as f32, fit.height as f32],
            masks: HashMap::new(),
        };
        painter.paint(&self.list.steps, &mut canvas);
        let rows = out.chunks_exact_mut(width).skip(from - top);
        for (out, row) in rows.zip(pixels.pixels().chunks_exact(fit.width)) {
            for (out, pixel) in out[fit.left..].iter_mut().zip(row) {
                *out = (pixel.red() as u32) << 16 | (pixel.green() as u32) << 8 | pixel.blue() as u32;
            }
        }
    }

    fn painter(&self, fit: Fit) -> Painter<'_> {
        let place = Transform::from_scale(
            fit.width as f32 / self.size.0 as f32,
            fit.height as f32 / self.size.1 as f32,
        );
        Painter::new(&self.list, place)
    }
}

impl rp_core::Scene for Scene {
    fn paint(&self, width: usize, height: usize, out: &mut [u32]) {
        if width == 0 || height == 0 {
            return;
        }
        let fit = Fit::new(self.size, (width, height));
        let painter = self.painter(fit);
        let mut layers = Vec::new();
        filtered(&self.list.steps, &mut layers);
        let whole = [0.0, 0.0, fit.width as f32, fit.height as f32];

        // Leave a core for the scripts, which run at the same time.
        let cores = thread::available_parallelism().map_or(1, |n| n.get());
        let threads = (cores - 1).clamp(1, 16).min(height.div_ceil(32));
        let rows = height.div_ceil(threads * 3).max(16);
        let strips = Mutex::new(out.chunks_mut(width * rows).enumerate());
        let next_layer = AtomicUsize::new(0);
        let work = || {
            let span = meter::part("draw: everything else");
            // Strips that need one of these would have to wait for it.
            while let Some(layer) = layers.get(next_layer.fetch_add(1, Ordering::Relaxed)) {
                painter.finish(layer, whole);
            }
            loop {
                let strip = strips.lock().unwrap_or_else(PoisonError::into_inner).next();
                let Some((index, out)) = strip else { break };
                self.paint_rows(&painter, fit, width, index * rows, out);
            }
            drop(span);
            meter::flush();
        };
        thread::scope(|scope| {
            for _ in 1..threads {
                // This thread does all of the work if there can be no others.
                let _ = thread::Builder::new().stack_size(STACK).spawn_scoped(scope, work);
            }
            work();
        });
    }
}

/// Finds the layers with filters that are not inside another one of those.
fn filtered<'a>(steps: &'a [Step], found: &mut Vec<&'a Layer>) {
    for step in steps {
        match step {
            Step::Layer(layer) if layer.filters.is_empty() => filtered(&layer.steps, found),
            Step::Layer(layer) => found.push(layer),
            _ => {}
        }
    }
}

/// Draws the contents of an object on a picture right away.
pub fn draw_inside(player: &Player, id: Id, target: &mut Pixmap, view: Transform, color: ColorTransform) {
    let mut recorder = Recorder { player, list: List::default() };
    recorder.draw_inside(id, view, color, None);
    let (width, height) = (target.width() as f32, target.height() as f32);
    let mut canvas = Canvas {
        pixels: target.as_mut(),
        left: 0.0,
        top: 0.0,
        whole: [0.0, 0.0, width, height],
        masks: HashMap::new(),
    };
    Painter::new(&recorder.list, Transform::identity()).paint(&recorder.list.steps, &mut canvas);
}

struct Recorder<'a> {
    player: &'a Player,
    list: List,
}

impl Recorder<'_> {
    /// Adds an object and everything in it. `view` is the matrix of its parent.
    fn draw(&mut self, id: Id, view: Transform, color: ColorTransform, mask: Option<usize>) {
        let player = self.player;
        let node = player.node(id);
        if !node.visible || node.masks.is_some() {
            return;
        }
        // Fully see-through objects are common and cost nothing this way.
        let combined = combine(color, node.color);
        if combined.multiply[3] <= 0.0 && combined.add[3] <= 0.0 {
            return;
        }
        let mask = match node.mask.filter(|m| player.has(*m)) {
            Some(shape) => {
                // The mask can be anywhere on stage, so start from the top.
                let inside = view.pre_concat(shapes::transform(node.local()));
                let to_stage = shapes::transform(player.world(id));
                let base = inside.pre_concat(to_stage.invert().unwrap_or_default());
                let above = player.node(shape).parent.map(|p| player.world(p)).unwrap_or_default();
                Some(self.add_mask(shape, base.pre_concat(shapes::transform(above)), mask))
            }
            None => mask,
        };
        let view = view.pre_concat(shapes::transform(node.local()));
        // These two only make sense on top of a layer.
        let needs_layer = matches!(node.blend, "alpha" | "erase");
        let in_layer = node.parent.is_some_and(|p| player.node(p).blend != "normal");
        let blend = if needs_layer && !in_layer { "normal" } else { node.blend };
        if blend == "normal" && node.filters.is_empty() {
            self.draw_inside(id, view, combined, mask);
            return;
        }
        let matrix = Matrix { a: view.sx, b: view.ky, c: view.kx, d: view.sy, tx: view.tx, ty: view.ty };
        let Some(bounds) = player.bounds(id, matrix) else { return };
        let number = self.list.layers;
        self.list.layers += 1;
        let outside = std::mem::take(&mut self.list.steps);
        self.draw_inside(id, view, ColorTransform::default(), None);
        let steps = std::mem::replace(&mut self.list.steps, outside);
        self.list.steps.push(Step::Layer(Box::new(Layer {
            number,
            steps,
            bounds,
            filters: node.filters.clone(),
            kept: node.painted.get_or_init(Arc::default).clone(),
            color: combined,
            mode: filters::blend_mode(blend),
            mask,
        })));
    }

    /// Adds the contents of an object. `view` and `color` are its own.
    fn draw_inside(&mut self, id: Id, view: Transform, color: ColorTransform, mask: Option<usize>) {
        let player = self.player;
        let node = player.node(id);
        let mask = match node.scroll {
            Some(window) => Some(self.add_window(window, view, mask)),
            None => mask,
        };
        if let Some(picture) = &node.picture {
            let look = Look::new(&picture.borrow());
            let view = view.pre_scale(TWIPS, TWIPS);
            self.list.steps.push(Step::Picture { look, smooth: node.smooth, view, color, mask });
        }
        if let Some(text) = &node.text {
            self.draw_text(text, player.focus == Some(id) && text.input, view, color, mask);
        }
        // Shapes drawn on an object with a grid stretch in a special way.
        let owner = if node.kind == Kind::Shape { node.parent.map(|p| player.node(p)) } else { None };
        let owner = owner.filter(|p| p.grid.is_some());
        let place = owner.map_or(Matrix::default(), |_| geom::invert(node.local()));
        let owner = owner.unwrap_or(node);
        let sliced = |drawing: &Drawing| {
            let (grid, m) = (geom::apply_bounds(place, owner.grid?), owner.matrix);
            let scale = (m.a.hypot(m.b), m.c.hypot(m.d));
            if (scale.0 - 1.0).abs() < 0.001 && (scale.1 - 1.0).abs() < 0.001 {
                return None;
            }
            Some(drawing.slice(grid, drawing.bounds()?, scale))
        };
        let drawings = [node.shape.clone(), node.graphics.as_ref().map(|g| g.drawing())];
        for drawing in drawings.into_iter().flatten() {
            let drawing = sliced(&drawing).map(Arc::new).unwrap_or(drawing);
            self.add_drawing(drawing, view, color, mask);
        }
        // Masks on the timeline cover the depths up to a limit.
        let mut layer: Option<(u16, usize)> = None;
        for child in &node.children {
            let next = player.node(*child);
            if next.depth > 0 && layer.is_some_and(|(to, _)| next.depth > to) {
                layer = None;
            }
            if let Some(to) = next.clip_depth {
                layer = Some((to, self.add_mask(*child, view, mask)));
                continue;
            }
            self.draw(*child, view, color, layer.map(|(_, m)| m).or(mask));
        }
    }

    fn draw_text(
        &mut self,
        text: &field::TextBox,
        focused: bool,
        view: Transform,
        color: ColorTransform,
        mask: Option<usize>,
    ) {
        if let Some(frame) = text.frame() {
            self.add_drawing(Arc::new(frame), view, color, mask);
        }
        let window =
            text.overflows().then(|| self.add_window(text.area.map(|n| n * TWIPS), view, mask));
        self.add_drawing(text.drawing(focused), view, color, window.or(mask));
    }

    fn add_drawing(
        &mut self,
        drawing: Arc<Drawing>,
        view: Transform,
        color: ColorTransform,
        mask: Option<usize>,
    ) {
        if !drawing.parts.is_empty() {
            let looks = drawing.looks();
            self.list.steps.push(Step::Drawing { drawing, looks, prepared: OnceLock::new(), view, color, mask });
        }
    }

    /// Adds a mask that lets through a rectangle: left, top, width and height.
    fn add_window(&mut self, rect: [f32; 4], view: Transform, outer: Option<usize>) -> usize {
        let rect = Rect::from_xywh(rect[0], rect[1], rect[2], rect[3]);
        let shapes = rect.map(|rect| (block(rect), view)).into_iter().collect();
        self.list.masks.push(Area { outer, shapes, soft: false });
        self.list.masks.len() - 1
    }

    /// Adds a mask the shape of an object, limited to what `outer` lets through.
    fn add_mask(&mut self, id: Id, view: Transform, outer: Option<usize>) -> usize {
        let mut shapes = Vec::new();
        self.outline(id, view, &mut shapes);
        self.list.masks.push(Area { outer, shapes, soft: true });
        self.list.masks.len() - 1
    }

    /// Collects the areas an object covers.
    fn outline(&self, id: Id, view: Transform, shapes: &mut Vec<(Arc<Drawing>, Transform)>) {
        let node = self.player.node(id);
        let view = view.pre_concat(shapes::transform(node.local()));
        // Pictures mask with their whole area.
        if node.picture.is_some()
            && let Some([l, t, r, b]) = self.player.own_bounds(id)
            && let Some(rect) = Rect::from_ltrb(l, t, r, b)
        {
            shapes.push((block(rect), view));
        }
        if let Some(text) = &node.text {
            shapes.push((text.drawing(false), view));
        }
        if let Some(shape) = &node.shape {
            shapes.push((shape.clone(), view));
        }
        if let Some(graphics) = &node.graphics {
            shapes.push((graphics.drawing(), view));
        }
        for child in &node.children {
            self.outline(*child, view, shapes);
        }
    }
}

fn block(rect: Rect) -> Arc<Drawing> {
    let path = PathBuilder::from_rect(rect);
    Arc::new(Drawing::from_parts(vec![Part { path, fill: shapes::Paint::Solid([255; 4]), stroke: None }]))
}

/// What the threads painting one list share.
struct Painter<'a> {
    masks: &'a [Area],
    /// From pixels of the stage at its own size to pixels of the output.
    place: Transform,
    /// Finished layers by number, for those with filters.
    layers: Vec<OnceLock<Option<Finished>>>,
}

struct Finished {
    pixels: Arc<Pixmap>,
    left: f32,
    top: f32,
    opacity: f32,
}

/// The part of the output one thread is working on.
struct Canvas<'a> {
    pixels: PixmapMut<'a>,
    /// Where it is in the output, in whole pixels.
    left: f32,
    top: f32,
    /// The area that will be put together from parts like this one: left, top,
    /// right and bottom.
    whole: [f32; 4],
    /// `None` for masks that let nothing through here.
    masks: HashMap<usize, Option<Mask>>,
}

impl<'a> Painter<'a> {
    fn new(list: &'a List, place: Transform) -> Self {
        Self { masks: &list.masks, place, layers: (0..list.layers).map(|_| OnceLock::new()).collect() }
    }

    fn view(&self, view: Transform, canvas: &Canvas) -> Transform {
        view.post_concat(self.place).post_translate(-canvas.left, -canvas.top)
    }

    fn paint(&self, steps: &[Step], canvas: &mut Canvas) {
        for step in steps {
            let (Step::Drawing { mask, .. } | Step::Picture { mask, .. }) = step else {
                if let Step::Layer(layer) = step {
                    self.paint_layer(layer, canvas);
                }
                continue;
            };
            if !self.make_mask(*mask, canvas) {
                continue;
            }
            let mask = mask.and_then(|m| canvas.masks.get(&m)?.as_ref());
            match step {
                Step::Drawing { drawing, looks, prepared, view, color, .. } => {
                    let (place, whole) = (self.place, canvas.whole);
                    let make = || drawing.prepare(view.post_concat(place), *color, whole);
                    let (known, prepared) = prepared.get_or_init(|| (place, make()));
                    // Painting one scene at two sizes is rare.
                    let own;
                    let prepared = if *known == place {
                        prepared
                    } else {
                        own = make();
                        &own
                    };
                    prepared.draw(&mut canvas.pixels, (canvas.left, canvas.top), *color, mask, looks);
                }
                Step::Picture { look, smooth, view, color, .. } => {
                    let _span = meter::part("draw: pictures");
                    let view = view.post_concat(self.place).post_translate(-canvas.left, -canvas.top);
                    draw_picture(look, *smooth, &mut canvas.pixels, view, *color, mask);
                }
                Step::Layer(_) => {}
            }
        }
    }

    fn paint_layer(&self, layer: &Layer, canvas: &mut Canvas) {
        if !self.make_mask(layer.mask, canvas) {
            return;
        }
        let own;
        let finished = if layer.filters.is_empty() {
            // Only the part that is on this canvas.
            let right = canvas.left + canvas.pixels.width() as f32;
            let bottom = canvas.top + canvas.pixels.height() as f32;
            let limits = [canvas.left, canvas.top, right, bottom];
            own = self.paint_apart(layer, 2.0, limits, Some(canvas.whole));
            own.as_ref()
        } else {
            self.finish(layer, canvas.whole)
        };
        let Some(finished) = finished else { return };
        let (x, y) = (finished.left - canvas.left, finished.top - canvas.top);
        if y >= canvas.pixels.height() as f32 || y + finished.pixels.height() as f32 <= 0.0 {
            return;
        }
        let _span = meter::part("draw: filters and blending");
        let mask = layer.mask.and_then(|m| canvas.masks.get(&m)?.as_ref());
        let paint =
            PixmapPaint { blend_mode: layer.mode, opacity: finished.opacity, ..PixmapPaint::default() };
        let pixels = Pixmap::as_ref(&finished.pixels);
        canvas.pixels.draw_pixmap(x as i32, y as i32, pixels, &paint, Transform::identity(), mask);
    }

    /// A layer with its filters applied. The first thread to ask does the work.
    fn finish(&self, layer: &Layer, whole: [f32; 4]) -> Option<&Finished> {
        let paint = || {
            // Filters work in pixels of the stage, whatever the size of the object.
            let zoom = self.place.sx;
            let margin = layer.filters.iter().map(|f| filters::reach(f) * zoom).sum::<f32>() + 2.0;
            let [left, top, right, bottom] = whole;
            let limits = [left - margin, top - margin, right + margin, bottom + margin];
            self.paint_apart(layer, margin, limits, None)
        };
        self.layers.get(layer.number)?.get_or_init(paint).as_ref()
    }

    /// Paints a layer on a canvas of its own, no larger than `limits`.
    fn paint_apart(
        &self,
        layer: &Layer,
        margin: f32,
        limits: [f32; 4],
        whole: Option<[f32; 4]>,
    ) -> Option<Finished> {
        let (place, b) = (self.place, layer.bounds);
        let left = (b[0] * place.sx - margin).max(limits[0]).floor();
        let top = (b[1] * place.sy - margin).max(limits[1]).floor();
        let right = (b[2] * place.sx + margin).min(limits[2]).ceil();
        let bottom = (b[3] * place.sy + margin).min(limits[3]).ceil();
        if right <= left || bottom <= top {
            return None;
        }
        let mut pixels = Pixmap::new((right - left) as u32, (bottom - top) as u32)?;
        let whole = whole.unwrap_or([left, top, right, bottom]);
        let mut canvas = Canvas { pixels: pixels.as_mut(), left, top, whole, masks: HashMap::new() };
        self.paint(&layer.steps, &mut canvas);
        let _span = meter::part("draw: filters and blending");
        let mut pixels = Arc::new(pixels);
        if !layer.filters.is_empty() {
            let mut kept = layer.kept.lock().unwrap_or_else(PoisonError::into_inner);
            pixels = filters::apply_all(&mut kept, pixels, &layer.filters, place.sx);
        }
        let color = layer.color;
        let mut opacity = color.multiply[3].clamp(0.0, 1.0);
        if color.multiply[..3] != [1.0; 3] || color.add != [0.0; 4] {
            pixels = Arc::new(bitmap::tint(&pixels, color));
            opacity = 1.0;
        }
        Some(Finished { pixels, left, top, opacity })
    }

    /// Gets a mask ready for use on a canvas. False if it lets nothing through.
    fn make_mask(&self, number: Option<usize>, canvas: &mut Canvas) -> bool {
        let Some(number) = number else { return true };
        if let Some(known) = canvas.masks.get(&number) {
            return known.is_some();
        }
        let area = &self.masks[number];
        let mut made = None;
        if self.make_mask(area.outer, canvas) {
            let _span = meter::part("draw: masks");
            made = Mask::new(canvas.pixels.width(), canvas.pixels.height());
            if let Some(mask) = &mut made {
                for (drawing, view) in &area.shapes {
                    let rule = if area.soft { drawing.rule() } else { FillRule::Winding };
                    let view = self.view(*view, canvas);
                    for part in drawing.parts.iter().filter(|p| p.stroke.is_none()) {
                        mask.fill_path(&part.path, rule, area.soft, view);
                    }
                }
                if let Some(Some(outer)) = area.outer.map(|m| canvas.masks.get(&m).and_then(Option::as_ref)) {
                    for (value, limit) in mask.data_mut().iter_mut().zip(outer.data()) {
                        *value = (*value as u16 * *limit as u16 / 255) as u8;
                    }
                }
            }
            made = made.filter(|m| m.data().iter().any(|n| *n != 0));
        }
        let useful = made.is_some();
        canvas.masks.insert(number, made);
        useful
    }
}

fn draw_picture(
    look: &Look,
    smooth: bool,
    canvas: &mut PixmapMut,
    view: Transform,
    color: ColorTransform,
    mask: Option<&Mask>,
) {
    if bitmap::blit(&look.pixels, canvas, view, smooth, color, mask) {
        return;
    }
    let (width, height) = (canvas.width() as f32, canvas.height() as f32);
    let Some(rect) = Rect::from_xywh(0.0, 0.0, look.pixels.width() as f32, look.pixels.height() as f32) else {
        return;
    };
    let Some(area) = rect.transform(view) else { return };
    if area.right() <= 0.0 || area.bottom() <= 0.0 || area.left() >= width || area.top() >= height {
        return;
    }
    let outline = Outline::new(&PathBuilder::from_rect(rect), view, [0.0, 0.0, width, height]);
    let (Some(outline), Some(place)) = (outline, view.invert()) else { return };
    let (picture, opacity) = look.tinted(color);
    let opacity = (opacity * 255.0).round() as u32;
    let source = Source::Picture { picture, place, repeat: false, smooth, opacity };
    raster::fill(canvas, (0.0, 0.0), &outline, FillRule::Winding, &source, mask);
}

pub fn combine(outer: ColorTransform, inner: ColorTransform) -> ColorTransform {
    let mut result = ColorTransform::default();
    for i in 0..4 {
        result.multiply[i] = outer.multiply[i] * inner.multiply[i];
        result.add[i] = outer.multiply[i] * inner.add[i] + outer.add[i];
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use rp_core::Scene as _;

    fn scene() -> Scene {
        let circle = |x: f32, y: f32, size: f32, color: [u8; 4]| {
            let path = PathBuilder::from_circle(x, y, size).unwrap();
            Arc::new(Drawing::from_parts(vec![Part { path, fill: shapes::Paint::Solid(color), stroke: None }]))
        };
        let color = ColorTransform::default();
        let step = |drawing: Arc<Drawing>, mask: Option<usize>| Step::Drawing {
            looks: drawing.looks(),
            prepared: OnceLock::new(),
            drawing,
            view: Transform::identity(),
            color,
            mask,
        };
        let mut picture = Pixmap::new(16, 16).unwrap();
        picture.fill(Color::from_rgba8(20, 200, 40, 255));
        let layer = |number: usize, filters: Vec<Filter>, mode: BlendMode, x: f32| {
            Step::Layer(Box::new(Layer {
                number,
                steps: vec![step(circle(x, 50.0, 30.0, [250, 60, 10, 255]), None)],
                bounds: [x - 30.0, 20.0, x + 30.0, 80.0],
                filters,
                kept: Arc::default(),
                color,
                mode,
                mask: None,
            }))
        };
        let blur = Filter::Blur { x: 9.0, y: 9.0, quality: 2 };
        let steps = vec![
            step(circle(40.0, 50.0, 45.0, [30, 60, 220, 255]), None),
            step(circle(100.0, 50.0, 45.0, [0, 0, 0, 255]), Some(1)),
            Step::Picture {
                look: Look { pixels: Arc::new(picture), tinted: OnceLock::new() },
                smooth: true,
                view: Transform::from_row(2.0, 1.0, -1.0, 2.0, 130.0, 10.0),
                color,
                mask: None,
            },
            layer(0, vec![blur], BlendMode::SourceOver, 60.0),
            layer(1, Vec::new(), BlendMode::Multiply, 90.0),
        ];
        let masks = vec![
            Area {
                outer: None,
                shapes: vec![(circle(100.0, 40.0, 30.0, [0; 4]), Transform::identity())],
                soft: true,
            },
            Area {
                outer: Some(0),
                shapes: vec![(block(Rect::from_xywh(90.0, 0.0, 40.0, 90.0).unwrap()), Transform::identity())],
                soft: false,
            },
        ];
        Scene { size: (160, 100), background: [255; 4], list: List { steps, masks, layers: 2 } }
    }

    #[test]
    fn strips_look_like_one_picture() {
        let scene = scene();
        for (width, height) in [(160, 100), (400, 250), (333, 500)] {
            let mut parts = vec![1; width * height];
            scene.paint(width, height, &mut parts);
            let mut whole = vec![1; width * height];
            let fit = Fit::new(scene.size, (width, height));
            scene.paint_rows(&scene.painter(fit), fit, width, 0, &mut whole);
            // Curves cut by the edge of a strip are approximated in shorter pieces,
            // which moves their outline by up to one of the 4 rows of samples in a
            // pixel, a difference of 64.
            let gap = |a: u32, b: u32| {
                let pairs = a.to_be_bytes().into_iter().zip(b.to_be_bytes());
                pairs.map(|(a, b)| a.abs_diff(b)).max().unwrap_or(0)
            };
            let gaps: Vec<u8> = parts.iter().zip(&whole).map(|(a, b)| gap(*a, *b)).collect();
            let place = |at: usize| (at % width, at / width, gaps[at]);
            let wrong: Vec<_> = (0..gaps.len()).filter(|at| gaps[*at] > 66).map(place).collect();
            assert!(wrong.is_empty(), "{} at {width} x {height}: {:?}", wrong.len(), &wrong[..wrong.len().min(40)]);
            assert!(gaps.iter().filter(|gap| **gap > 8).count() * 50 < gaps.len());
            // The background, and the bars around it if the shape is different.
            assert_eq!(parts[fit.top * width + fit.left], 0xFF_FFFF);
            assert_eq!(parts[0], if fit.top + fit.left > 0 { 0 } else { 0xFF_FFFF });
        }
    }
}
