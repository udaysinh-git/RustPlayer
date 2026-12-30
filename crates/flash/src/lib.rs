//! Plays SWF files: the display list, events and drawing.

mod display;
mod events;
mod geom;
mod graphics;
mod input;
mod shapes;
mod stage;
mod system;
mod time;

use std::time::{Duration, Instant};

use rp_avm2::{Res, Vm, builtins};
use rp_core::{Error, Input, Machine, Result};
use rp_swf::{ColorTransform, Movie};
use stage::{Id, Player, host, player};
use tiny_skia::{Color, FillRule, Mask, Pixmap, Transform};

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
        events::register(&mut vm);
        geom::register(&mut vm);
        graphics::register(&mut vm);
        display::register(&mut vm);
        time::register(&mut vm);
        system::register(&mut vm);
        let functions = [builtins::FUNCTIONS, time::FUNCTIONS, system::FUNCTIONS].concat();
        vm.publish(&functions, &builtins::constants());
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

    /// Runs a frame without drawing it.
    pub fn run_scripts(&mut self, input: &Input) -> Result<()> {
        self.vm.deadline = Some(Instant::now() + TIME_LIMIT);
        let result = self.step(input);
        result.map_err(|e| Error::new(self.vm.describe(e)))?;
        stage::collect(&mut self.vm);
        Ok(())
    }

    fn step(&mut self, input: &Input) -> Res<()> {
        let vm = &mut self.vm;
        input::handle(vm, input)?;
        stage::run_frame(vm)?;
        let elapsed = 1000.0 / host(vm).frame_rate;
        time::advance(vm, elapsed)
    }

    fn draw(&mut self) {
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
    let library = stage::load(vm, movie, 0)?;
    stage::run_scripts_of(vm, library, 0)?;
    let root = stage::new_root(vm, library);
    host(vm).root = Some(root);
    system::start(vm, library);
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

    fn framebuffer(&self) -> &[u32] {
        &self.pixels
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
    let view = view.pre_concat(shapes::transform(node.matrix));
    let color = combine(color, node.color);
    // Fully see-through objects are common and cost nothing this way.
    if color.multiply[3] <= 0.0 && color.add[3] <= 0.0 {
        return;
    }
    let own = match node.mask.filter(|m| player.has(*m)) {
        Some(shape) => {
            // The mask can be anywhere on stage, so start from the top.
            let to_stage = shapes::transform(player.world(id));
            let base = view.pre_concat(to_stage.invert().unwrap_or_default());
            let above = player.node(shape).parent.map(|p| player.world(p)).unwrap_or_default();
            let place = base.pre_concat(shapes::transform(above));
            make_mask(player, shape, canvas, place, mask)
        }
        None => None,
    };
    let mask = own.as_ref().or(mask);
    if let Some(shape) = &node.shape {
        shape.draw(canvas, view, color, mask);
    }
    if let Some(graphics) = &node.graphics {
        graphics.drawing().draw(canvas, view, color, mask);
    }
    // Masks on the timeline cover the depths up to a limit.
    let mut layer: Option<(u16, Option<Mask>)> = None;
    for child in &node.children {
        let next = player.node(*child);
        if next.depth > 0 && layer.as_ref().is_some_and(|(to, _)| next.depth > *to) {
            layer = None;
        }
        if let Some(to) = next.clip_depth {
            layer = Some((to, make_mask(player, *child, canvas, view, mask)));
            continue;
        }
        let mask = layer.as_ref().and_then(|(_, m)| m.as_ref()).or(mask);
        draw(player, *child, canvas, view, color, mask);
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
    if let Some(outer) = outer {
        for (value, limit) in mask.data_mut().iter_mut().zip(outer.data()) {
            *value = (*value as u16 * *limit as u16 / 255) as u8;
        }
    }
    Some(mask)
}

fn fill_mask(player: &Player, id: Id, mask: &mut Mask, view: Transform) {
    let node = player.node(id);
    let view = view.pre_concat(shapes::transform(node.matrix));
    let mut fill = |drawing: &shapes::Drawing| {
        for part in drawing.parts.iter().filter(|p| p.stroke.is_none()) {
            mask.fill_path(&part.path, FillRule::EvenOdd, true, view);
        }
    };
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
