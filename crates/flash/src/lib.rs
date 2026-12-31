//! Plays SWF files: the display list, events and drawing.

mod bitmap;
mod display;
mod events;
mod extras;
mod face;
mod field;
mod filters;
mod geom;
mod graphics;
mod input;
mod layout;
mod loader;
mod shapes;
mod sound;
mod stage;
mod system;
mod time;

use std::time::{Duration, Instant};

use rp_avm2::{Res, Vm, builtins};
use rp_core::{Error, Input, Machine, Result, meter};
use rp_swf::{ColorTransform, Matrix, Movie};
use stage::{Id, Kind, Player, host, player};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, Mask, PathBuilder, Pixmap, PixmapPaint, Rect, Transform,
};

const TWIPS: f32 = 20.0;
const MAX_STAGE: usize = 4096;
/// Longest a script may keep the player busy, as in Flash.
const TIME_LIMIT: Duration = Duration::from_secs(15);

pub struct Flash {
    vm: Vm,
    root: Id,
    view: Transform,
    canvas: Pixmap,
    pixels: Vec<u32>,
}

impl Flash {
    pub fn new(movie: Movie) -> Result<Self> {
        Self::with_saves(movie, loader::Saves::new())
    }

    /// Starts a game that finds what it saved before.
    pub fn with_saves(movie: Movie, saves: loader::Saves) -> Result<Self> {
        let size = movie.stage;
        let pixels = |min: i32, max: i32| (max as f32 - min as f32) / TWIPS;
        let width = pixels(size.x_min, size.x_max).ceil() as usize;
        let height = pixels(size.y_min, size.y_max).ceil() as usize;
        if !(1..=MAX_STAGE).contains(&width) || !(1..=MAX_STAGE).contains(&height) {
            return Err(Error::new(format!("unsupported stage size {width} x {height}")));
        }
        let canvas = Pixmap::new(width as u32, height as u32)
            .ok_or_else(|| Error::new("cannot create the stage"))?;
        let rate = if movie.frame_rate > 0.0 { movie.frame_rate.clamp(1.0, 120.0) } else { 12.0 };

        let mut vm = Vm::new();
        vm.host =
            Box::new(Player::new(width as f64, height as f64, rate as f64, movie.background));
        vm.hooks = Some(stage::HOOKS);
        host(&mut vm).saves = saves;
        events::register(&mut vm);
        geom::register(&mut vm);
        graphics::register(&mut vm);
        display::register(&mut vm);
        bitmap::register(&mut vm);
        filters::register(&mut vm);
        field::register(&mut vm);
        loader::register(&mut vm);
        sound::register(&mut vm);
        time::register(&mut vm);
        system::register(&mut vm);
        extras::register(&mut vm);
        let functions = [builtins::FUNCTIONS, time::FUNCTIONS, system::FUNCTIONS, extras::FUNCTIONS].concat();
        let constants = builtins::constants(&mut vm);
        vm.publish(&functions, &constants);
        display::start(&mut vm);
        vm.deadline = Some(Instant::now() + TIME_LIMIT);

        let root = start(&mut vm, movie).map_err(|e| Error::new(vm.describe(e)))?;
        let mut flash = Self {
            vm,
            root,
            view: Transform::from_scale(1.0 / TWIPS, 1.0 / TWIPS)
                .pre_translate(-size.x_min as f32, -size.y_min as f32),
            canvas,
            pixels: vec![0; width * height],
        };
        flash.draw();
        Ok(flash)
    }

    /// Number of objects currently on stage, including those inside sprites.
    pub fn object_count(&self) -> usize {
        let player = player(&self.vm);
        let mut pending = vec![self.root];
        let mut count = 0;
        while let Some(id) = pending.pop() {
            let children = &player.node(id).children;
            count += children.len();
            pending.extend(children);
        }
        count
    }

    /// Takes the lines printed by scripts since the last call.
    pub fn take_output(&mut self) -> Vec<String> {
        std::mem::take(&mut self.vm.output)
    }

    /// Takes the script errors that nothing handled.
    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut host(&mut self.vm).errors)
    }

    /// Handles input without running a frame.
    pub fn send_input(&mut self, input: &Input) -> Result<()> {
        self.vm.deadline = Some(Instant::now() + TIME_LIMIT);
        let result = input::handle(&mut self.vm, input);
        result.map_err(|e| Error::new(self.vm.describe(e)))
    }

    /// Runs a frame without drawing it.
    pub fn run_scripts(&mut self, input: &Input) -> Result<()> {
        self.vm.deadline = Some(Instant::now() + TIME_LIMIT);
        let result = self.step(input);
        result.map_err(|e| Error::new(self.vm.describe(e)))?;
        let _span = meter::part("clean up memory");
        stage::collect(&mut self.vm);
        Ok(())
    }

    fn step(&mut self, input: &Input) -> Res<()> {
        let _span = meter::part("events, timelines and sound");
        let vm = &mut self.vm;
        input::handle(vm, input)?;
        stage::run_frame(vm)?;
        let elapsed = 1000.0 / host(vm).frame_rate;
        sound::advance(vm, elapsed)?;
        time::advance(vm, elapsed)
    }

    fn draw(&mut self) {
        let _span = meter::part("draw: everything else");
        let player = player(&self.vm);
        let [r, g, b, _] = player.background;
        self.canvas.fill(Color::from_rgba8(r, g, b, 255));
        draw(player, player.stage, &mut self.canvas, self.view, ColorTransform::default(), None);
        for (out, pixel) in self.pixels.iter_mut().zip(self.canvas.pixels()) {
            *out = (pixel.red() as u32) << 16 | (pixel.green() as u32) << 8 | pixel.blue() as u32;
        }
    }
}

fn start(vm: &mut Vm, movie: Movie) -> Res<Id> {
    let domain = vm.new_domain(0);
    let library = stage::load(vm, movie, domain)?;
    stage::run_scripts_of(vm, library, 0)?;
    let root = stage::new_root(vm, library);
    host(vm).root = Some(root);
    loader::start(vm, library);
    let stage = host(vm).stage;
    host(vm).node_mut(root).parent = Some(stage);
    host(vm).node_mut(stage).children.push(root);
    Ok(root)
}

impl Machine for Flash {
    fn size(&self) -> (usize, usize) {
        (self.canvas.width() as usize, self.canvas.height() as usize)
    }

    fn frame_rate(&self) -> f64 {
        player(&self.vm).frame_rate
    }

    fn run_frame(&mut self, input: &Input) -> Result<()> {
        self.run_scripts(input)?;
        self.draw();
        Ok(())
    }

    fn skip_frame(&mut self, input: &Input) -> Result<()> {
        self.run_scripts(input)
    }

    fn handle_input(&mut self, input: &Input) -> Result<()> {
        self.send_input(input)
    }

    fn framebuffer(&self) -> &[u32] {
        &self.pixels
    }

    fn saves(&mut self, closing: bool) -> Vec<(String, Vec<u8>)> {
        if closing {
            self.vm.deadline = Some(Instant::now() + TIME_LIMIT);
            if let Err(error) = loader::save_all(&mut self.vm) {
                let error = self.vm.describe(error);
                host(&mut self.vm).errors.push(error);
            }
        }
        let player = host(&mut self.vm);
        let names = std::mem::take(&mut player.unsaved);
        let file = |name: String| player.saves.get(&name).cloned().map(|file| (name, file));
        names.into_iter().filter_map(file).collect()
    }

    fn sound(&mut self) -> Option<Box<dyn rp_core::Sound>> {
        Some(Box::new(host(&mut self.vm).mixer.output()))
    }

    fn messages(&mut self) -> Vec<String> {
        let mut all = self.take_output();
        all.extend(self.take_errors().into_iter().map(|e| format!("Script error: {e}")));
        all
    }
}

/// Draws an object and everything in it. `view` is the matrix of its parent.
fn draw(
    player: &Player,
    id: Id,
    canvas: &mut Pixmap,
    view: Transform,
    color: ColorTransform,
    mask: Option<&Mask>,
) {
    let node = player.node(id);
    if !node.visible || node.masks.is_some() {
        return;
    }
    // Fully see-through objects are common and cost nothing this way.
    let combined = combine(color, node.color);
    if combined.multiply[3] <= 0.0 && combined.add[3] <= 0.0 {
        return;
    }
    let own = match node.mask.filter(|m| player.has(*m)) {
        Some(shape) => {
            // The mask can be anywhere on stage, so start from the top.
            let inside = view.pre_concat(shapes::transform(node.local()));
            let to_stage = shapes::transform(player.world(id));
            let base = inside.pre_concat(to_stage.invert().unwrap_or_default());
            let above = player.node(shape).parent.map(|p| player.world(p)).unwrap_or_default();
            let place = base.pre_concat(shapes::transform(above));
            let _span = meter::part("draw: masks");
            make_mask(player, shape, canvas, place, mask)
        }
        None => None,
    };
    let mask = own.as_ref().or(mask);
    let view = view.pre_concat(shapes::transform(node.local()));
    // These two only make sense on top of a layer.
    let needs_layer = matches!(node.blend, "alpha" | "erase");
    let in_layer = node.parent.is_some_and(|p| player.node(p).blend != "normal");
    let blend = if needs_layer && !in_layer { "normal" } else { node.blend };
    if blend == "normal" && node.filters.is_empty() {
        draw_inside(player, id, canvas, view, combined, mask);
        return;
    }
    let mode = filters::blend_mode(blend);
    draw_layer(player, id, canvas, view, combined, mask, mode);
}

/// Draws an object on a layer of its own first, to apply filters and blending.
fn draw_layer(
    player: &Player,
    id: Id,
    canvas: &mut Pixmap,
    view: Transform,
    color: ColorTransform,
    mask: Option<&Mask>,
    mode: BlendMode,
) {
    let matrix = Matrix { a: view.sx, b: view.ky, c: view.kx, d: view.sy, tx: view.tx, ty: view.ty };
    let Some(bounds) = player.bounds(id, matrix) else { return };
    let list = &player.node(id).filters;
    // Filters work in pixels of the stage, whatever the size of the object.
    let zoom = player.zoom;
    let margin = list.iter().map(|f| filters::reach(f) * zoom).sum::<f32>() + 2.0;
    let left = (bounds[0] - margin).floor().max(-margin);
    let top = (bounds[1] - margin).floor().max(-margin);
    let right = (bounds[2] + margin).ceil().min(canvas.width() as f32 + margin);
    let bottom = (bounds[3] + margin).ceil().min(canvas.height() as f32 + margin);
    if right <= left || bottom <= top {
        return;
    }
    let (left, top) = (left.floor(), top.floor());
    let Some(mut layer) = Pixmap::new((right - left) as u32 + 1, (bottom - top) as u32 + 1) else {
        return;
    };
    let inside = view.post_translate(-left, -top);
    draw_inside(player, id, &mut layer, inside, ColorTransform::default(), None);
    let _span = meter::part("draw: filters and blending");
    let mut kept = player.node(id).painted.borrow_mut();
    let layer = if list.is_empty() { &layer } else { filters::apply_all(&mut kept, layer, list, zoom) };
    let tinted;
    let mut layer = layer;
    let mut opacity = color.multiply[3].clamp(0.0, 1.0);
    if color.multiply[..3] != [1.0; 3] || color.add != [0.0; 4] {
        tinted = bitmap::tint(layer, color);
        layer = &tinted;
        opacity = 1.0;
    }
    let paint = PixmapPaint { blend_mode: mode, opacity, ..PixmapPaint::default() };
    canvas.draw_pixmap(left as i32, top as i32, layer.as_ref(), &paint, Transform::identity(), mask);
}

/// Draws the contents of an object. `view` and `color` are its own.
pub(crate) fn draw_inside(
    player: &Player,
    id: Id,
    canvas: &mut Pixmap,
    view: Transform,
    color: ColorTransform,
    mask: Option<&Mask>,
) {
    let node = player.node(id);
    let window = node.scroll.and_then(|b| clip_to(b, canvas, view, mask));
    let mask = window.as_ref().or(mask);
    if let Some(picture) = &node.picture {
        draw_picture(&picture.borrow(), node.smooth, canvas, view, color, mask);
    }
    if let Some(text) = &node.text {
        draw_text(text, player.focus == Some(id) && text.input, canvas, view, color, mask);
    }
    // Shapes drawn on an object with a grid stretch in a special way.
    let owner = if node.kind == Kind::Shape { node.parent.map(|p| player.node(p)) } else { None };
    let owner = owner.filter(|p| p.grid.is_some());
    let place = owner.map_or(Matrix::default(), |_| geom::invert(node.local()));
    let owner = owner.unwrap_or(node);
    let sliced = |drawing: &shapes::Drawing| {
        let (grid, m) = (geom::apply_bounds(place, owner.grid?), owner.matrix);
        let scale = (m.a.hypot(m.b), m.c.hypot(m.d));
        if (scale.0 - 1.0).abs() < 0.001 && (scale.1 - 1.0).abs() < 0.001 {
            return None;
        }
        Some(drawing.slice(grid, drawing.bounds()?, scale))
    };
    let drawings = [node.shape.clone(), node.graphics.as_ref().map(|g| g.drawing())];
    for drawing in drawings.into_iter().flatten() {
        match sliced(&drawing) {
            Some(sliced) => sliced.draw(canvas, view, color, mask),
            None => drawing.draw(canvas, view, color, mask),
        }
    }
    // Masks on the timeline cover the depths up to a limit.
    let mut layer: Option<(u16, Option<Mask>)> = None;
    for child in &node.children {
        let next = player.node(*child);
        if next.depth > 0 && layer.as_ref().is_some_and(|(to, _)| next.depth > *to) {
            layer = None;
        }
        if let Some(to) = next.clip_depth {
            let _span = meter::part("draw: masks");
            layer = Some((to, make_mask(player, *child, canvas, view, mask)));
            continue;
        }
        let mask = layer.as_ref().and_then(|(_, m)| m.as_ref()).or(mask);
        draw(player, *child, canvas, view, color, mask);
    }
}

fn draw_picture(
    surface: &bitmap::Surface,
    smooth: bool,
    canvas: &mut Pixmap,
    view: Transform,
    color: ColorTransform,
    mask: Option<&Mask>,
) {
    let _span = meter::part("draw: pictures");
    if bitmap::blit(&surface.pixels, canvas, view.pre_scale(TWIPS, TWIPS), smooth, color, mask) {
        return;
    }
    let quality = if smooth { FilterQuality::Bilinear } else { FilterQuality::Nearest };
    let place = view.pre_scale(TWIPS, TWIPS);
    let mut paint = PixmapPaint { quality, ..PixmapPaint::default() };
    if color.multiply[..3] == [1.0; 3] && color.add == [0.0; 4] {
        paint.opacity = color.multiply[3].clamp(0.0, 1.0);
        canvas.draw_pixmap(0, 0, surface.pixels.as_ref(), &paint, place, mask);
    } else {
        let tinted = bitmap::tint(&surface.pixels, color);
        canvas.draw_pixmap(0, 0, tinted.as_ref(), &paint, place, mask);
    }
}

fn draw_text(
    text: &field::TextBox,
    focused: bool,
    canvas: &mut Pixmap,
    view: Transform,
    color: ColorTransform,
    mask: Option<&Mask>,
) {
    let _span = meter::part("draw: text");
    if let Some(frame) = text.frame() {
        frame.draw(canvas, view, color, mask);
    }
    let window = if text.overflows() {
        clip_to(text.area.map(|n| n * TWIPS), canvas, view, mask)
    } else {
        None
    };
    text.drawing(focused).draw(canvas, view, color, window.as_ref().or(mask));
}

/// A mask that lets through a rectangle: left, top, width and height.
fn clip_to(rect: [f32; 4], canvas: &Pixmap, view: Transform, outer: Option<&Mask>) -> Option<Mask> {
    let mut mask = Mask::new(canvas.width(), canvas.height())?;
    if let Some(rect) = Rect::from_xywh(rect[0], rect[1], rect[2], rect[3]) {
        mask.fill_path(&PathBuilder::from_rect(rect), FillRule::Winding, false, view);
    }
    limit(&mut mask, outer);
    Some(mask)
}

/// Lowers a mask to what another one lets through.
fn limit(mask: &mut Mask, outer: Option<&Mask>) {
    for (value, limit) in mask.data_mut().iter_mut().zip(outer.iter().flat_map(|m| m.data())) {
        *value = (*value as u16 * *limit as u16 / 255) as u8;
    }
}

/// The area an object covers, limited to what `outer` lets through.
fn make_mask(
    player: &Player,
    id: Id,
    canvas: &Pixmap,
    view: Transform,
    outer: Option<&Mask>,
) -> Option<Mask> {
    let mut mask = Mask::new(canvas.width(), canvas.height())?;
    fill_mask(player, id, &mut mask, view);
    limit(&mut mask, outer);
    Some(mask)
}

fn fill_mask(player: &Player, id: Id, mask: &mut Mask, view: Transform) {
    let node = player.node(id);
    let view = view.pre_concat(shapes::transform(node.local()));
    let mut fill = |drawing: &shapes::Drawing| {
        for part in drawing.parts.iter().filter(|p| p.stroke.is_none()) {
            mask.fill_path(&part.path, drawing.rule(), true, view);
        }
    };
    // Pictures mask with their whole area.
    if node.picture.is_some()
        && let Some([l, t, r, b]) = player.own_bounds(id)
        && let Some(rect) = Rect::from_ltrb(l, t, r, b)
    {
        let path = PathBuilder::from_rect(rect);
        fill(&shapes::Drawing::from_parts(vec![shapes::Part {
            path,
            fill: shapes::Paint::Solid([255; 4]),
            stroke: None,
        }]));
    }
    if let Some(text) = &node.text {
        fill(&text.drawing(false));
    }
    if let Some(shape) = &node.shape {
        fill(shape);
    }
    if let Some(graphics) = &node.graphics {
        fill(&graphics.drawing());
    }
    for child in &node.children {
        fill_mask(player, *child, mask, view);
    }
}

pub(crate) fn combine(outer: ColorTransform, inner: ColorTransform) -> ColorTransform {
    let mut result = ColorTransform::default();
    for i in 0..4 {
        result.multiply[i] = outer.multiply[i] * inner.multiply[i];
        result.add[i] = outer.multiply[i] * inner.add[i] + outer.add[i];
    }
    result
}
